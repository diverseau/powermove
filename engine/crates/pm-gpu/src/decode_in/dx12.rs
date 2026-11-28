//! Decode import on DirectX 12. A discrete GPU cannot sample the decoder's
//! memory as Metal does on unified memory, so each plane is copied once: the
//! rows go into an upload buffer and a copy queue of the importer's own (the
//! GPU's copy engine, beside wgpu's direct queue) writes them into a
//! default-heap texture, which wgpu then wraps through
//! `wgpu_hal::dx12::Device::texture_from_raw`.
//!
//! The import waits for its copy before returning, so wgpu never sees a
//! texture still being written. Resources used on a copy queue decay to
//! `COMMON` once its work completes, and textures are implicitly promoted
//! from `COMMON` to the shader resource states wgpu reads them in.

use super::{ImportError, Result, plane_format};
use pm_media::frame::{DecodedFrame, PixelFormat, Pixels, PlaneFormat};
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

fn dxgi_format(f: PlaneFormat) -> DXGI_FORMAT {
    match f {
        PlaneFormat::R8 => DXGI_FORMAT_R8_UNORM,
        PlaneFormat::Rg8 => DXGI_FORMAT_R8G8_UNORM,
        PlaneFormat::R16 => DXGI_FORMAT_R16_UNORM,
        PlaneFormat::Rg16 => DXGI_FORMAT_R16G16_UNORM,
        PlaneFormat::Rgba8 => DXGI_FORMAT_R8G8B8A8_UNORM,
        PlaneFormat::Rgba16 => DXGI_FORMAT_R16G16B16A16_UNORM,
        PlaneFormat::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
        PlaneFormat::Rgba32Float => DXGI_FORMAT_R32G32B32A32_FLOAT,
    }
}

fn dx(what: &str) -> impl FnOnce(windows::core::Error) -> ImportError + '_ {
    move |e| ImportError::Dx12(format!("{what}: {e}"))
}

/// The copy queue and the one command list it records into.
struct Copier {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    value: u64,
}

pub(super) struct Backend {
    device: wgpu::Device,
    raw: ID3D12Device,
    copier: Mutex<Copier>,
}

// D3D12 devices, queues and fences are free-threaded; the allocator and the
// command list are only touched under the `copier` lock.
unsafe impl Send for Backend {}
unsafe impl Sync for Backend {}

impl Backend {
    pub(super) fn new(device: &wgpu::Device) -> Result<Backend> {
        let raw = unsafe {
            device
                .as_hal::<wgpu_hal::api::Dx12>()
                .ok_or(ImportError::NotMetal)?
                .raw_device()
                .clone()
        };
        let copier = unsafe {
            let queue: ID3D12CommandQueue = raw
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_COPY,
                    ..Default::default()
                })
                .map_err(dx("copy queue"))?;
            let allocator: ID3D12CommandAllocator = raw
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
                .map_err(dx("copy allocator"))?;
            let list: ID3D12GraphicsCommandList = raw
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)
                .map_err(dx("copy list"))?;
            list.Close().map_err(dx("close copy list"))?;
            let fence: ID3D12Fence = raw
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(dx("copy fence"))?;
            Copier {
                queue,
                allocator,
                list,
                fence,
                value: 0,
            }
        };
        Ok(Backend {
            device: device.clone(),
            raw,
            copier: Mutex::new(copier),
        })
    }

    fn committed(
        &self,
        heap: D3D12_HEAP_TYPE,
        desc: &D3D12_RESOURCE_DESC,
        state: D3D12_RESOURCE_STATES,
        what: &str,
    ) -> Result<ID3D12Resource> {
        let props = D3D12_HEAP_PROPERTIES {
            Type: heap,
            ..Default::default()
        };
        let mut resource: Option<ID3D12Resource> = None;
        unsafe {
            self.raw
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    desc,
                    state,
                    None,
                    &mut resource,
                )
                .map_err(dx(what))?;
        }
        resource.ok_or_else(|| ImportError::Dx12(format!("{what}: no resource")))
    }

    fn wrap(&self, raw: ID3D12Resource, format: wgpu::TextureFormat, w: u32, h: u32) -> wgpu::Texture {
        let size = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        unsafe {
            let hal = wgpu_hal::dx12::Device::texture_from_raw(
                raw,
                format,
                wgpu::TextureDimension::D2,
                size,
                1,
                1,
            );
            self.device.create_texture_from_hal::<wgpu_hal::api::Dx12>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("decoded plane"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        }
    }

    /// The planes of `frame` as textures. They are copies, so never aliased.
    pub(super) fn import(
        &self,
        frame: &DecodedFrame,
        f: &Arc<PixelFormat>,
        _aliased: bool,
    ) -> Result<(Vec<wgpu::Texture>, bool)> {
        let Pixels::Pool(pf) = &frame.pixels;
        // One texture per plane and where each plane's rows go in the upload
        // buffer (rows 256-byte aligned, planes 512-byte aligned).
        let mut planes = Vec::with_capacity(f.planes.len());
        let mut total = 0u64;
        for (i, p) in f.planes.iter().enumerate() {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: p.width as u64,
                Height: p.height as u32,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: dxgi_format(p.format),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..Default::default()
            };
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut rows = 0u32;
            let mut row_bytes = 0u64;
            let mut bytes = 0u64;
            unsafe {
                self.raw.GetCopyableFootprints(
                    &desc,
                    0,
                    1,
                    total,
                    Some(&mut footprint),
                    Some(&mut rows),
                    Some(&mut row_bytes),
                    Some(&mut bytes),
                );
            }
            let texture = self.committed(
                D3D12_HEAP_TYPE_DEFAULT,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                &format!("plane {i} texture"),
            )?;
            total = footprint.Offset + bytes;
            planes.push((texture, footprint, rows, row_bytes));
        }
        let upload = self.committed(
            D3D12_HEAP_TYPE_UPLOAD,
            &D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: total.max(1),
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_UNKNOWN,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: D3D12_RESOURCE_FLAG_NONE,
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_GENERIC_READ,
            "upload buffer",
        )?;
        unsafe {
            let mut mapped = std::ptr::null_mut();
            upload
                .Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut mapped))
                .map_err(dx("map upload buffer"))?;
            let dst = mapped as *mut u8;
            for ((_, footprint, rows, row_bytes), pl) in planes.iter().zip(&pf.planes) {
                let src = pl.ptr();
                let pitch = footprint.Footprint.RowPitch as usize;
                for r in 0..*rows as usize {
                    std::ptr::copy_nonoverlapping(
                        src.add(r * pl.stride),
                        dst.add(footprint.Offset as usize + r * pitch),
                        *row_bytes as usize,
                    );
                }
            }
            upload.Unmap(0, None);
        }
        {
            let mut c = self.copier.lock().unwrap();
            unsafe {
                c.allocator.Reset().map_err(dx("reset copy allocator"))?;
                c.list
                    .Reset(&c.allocator, None)
                    .map_err(dx("reset copy list"))?;
                for (texture, footprint, _, _) in &planes {
                    let dst = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(texture.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            SubresourceIndex: 0,
                        },
                    };
                    let src = D3D12_TEXTURE_COPY_LOCATION {
                        pResource: ManuallyDrop::new(Some(upload.clone())),
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                            PlacedFootprint: *footprint,
                        },
                    };
                    c.list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
                    drop(ManuallyDrop::into_inner(dst.pResource));
                    drop(ManuallyDrop::into_inner(src.pResource));
                }
                c.list.Close().map_err(dx("close copy list"))?;
                let list = c.list.cast::<ID3D12CommandList>().map_err(dx("copy list"))?;
                c.queue.ExecuteCommandLists(&[Some(list)]);
                c.value += 1;
                c.queue
                    .Signal(&c.fence, c.value)
                    .map_err(dx("signal copy fence"))?;
                // A null event blocks until the fence reaches the value.
                c.fence
                    .SetEventOnCompletion(c.value, HANDLE::default())
                    .map_err(dx("wait for copy"))?;
            }
        }
        let textures = f
            .planes
            .iter()
            .zip(planes)
            .map(|(p, (texture, ..))| {
                self.wrap(texture, plane_format(p.format), p.width as u32, p.height as u32)
            })
            .collect();
        Ok((textures, false))
    }

    /// Nothing is cached between imports.
    pub(super) fn flush(&self) {}
}
