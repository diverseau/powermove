//! Viewer surfaces on Windows: wgpu textures on the engine's DirectX 12
//! device. The viewer presents them in the same process (a swap chain under
//! the window's content), so nothing is shared across processes as the
//! macOS IOSurfaces are.

use pm_protocol::common::Size;
use pm_protocol::interop::{SurfaceFormat, SurfaceRequest};

use super::BridgeOutError;

/// What reads a surface's pixels back on the CPU (tests and diagnostics):
/// the texture, and the device and queue it lives on.
pub struct SharedSurface {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    bytes_per_pixel: u32,
}

impl SharedSurface {
    /// Bytes per row of what [`Self::read`] returns: rows are tightly packed
    /// up to wgpu's copy alignment.
    pub fn bytes_per_row(&self) -> u32 {
        let row = self.texture.width() * self.bytes_per_pixel;
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
    }

    /// Copies the texture to a buffer and reads it (the GPU work that wrote
    /// it is ordered before the copy on the same queue).
    pub fn read(&self) -> Vec<u8> {
        let bpr = self.bytes_per_row();
        let height = self.texture.height();
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer surface readback"),
            size: u64::from(bpr) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bpr),
                    rows_per_image: Some(height),
                },
            },
            self.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let bytes = slice
            .get_mapped_range()
            .map(|view| view.to_vec())
            .unwrap_or_default();
        buffer.unmap();
        bytes
    }
}

/// One viewer surface: the wgpu texture and its view.
pub struct ExportedSurface {
    pub shared: SharedSurface,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: Size,
    pub format: SurfaceFormat,
}

/// The wgpu format of a viewer surface format.
pub fn wgpu_format(format: SurfaceFormat) -> Result<wgpu::TextureFormat, BridgeOutError> {
    match format {
        SurfaceFormat::Bgra8Unorm => Ok(wgpu::TextureFormat::Bgra8Unorm),
        SurfaceFormat::Rgba16Float => Ok(wgpu::TextureFormat::Rgba16Float),
        other => Err(BridgeOutError::Format(other)),
    }
}

impl ExportedSurface {
    /// Creates a render-target texture of the request's size and format on
    /// `device`. `queue` is the device's, for CPU reads.
    pub fn create_on(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        request: &SurfaceRequest,
    ) -> Result<Self, BridgeOutError> {
        let Size { width, height } = request.size;
        if width == 0 || height == 0 || width > 16384 || height > 16384 {
            return Err(BridgeOutError::Size(request.size));
        }
        let format = wgpu_format(request.format)?;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewer pool surface"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            // COPY_DST: the viewer uploads a disk-rendered frame into it.
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            shared: SharedSurface {
                device: device.clone(),
                queue: queue.clone(),
                texture: texture.clone(),
                bytes_per_pixel: request.format.bytes_per_pixel() as u32,
            },
            texture,
            view,
            size: request.size,
            format: request.format,
        })
    }
}
