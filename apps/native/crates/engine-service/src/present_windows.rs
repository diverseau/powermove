//! The viewer's picture on Windows: a DirectComposition layer under the
//! window's GPUI content (`gpui_windows::composition_layers`), presented by
//! a wgpu swap chain on the engine's own DirectX 12 device. It is what the
//! `CAMetalLayer` below the GPUI view is on macOS: the shell places and
//! sizes the layer, the engine's render thread draws and presents into it,
//! and no frame passes through GPUI.
//!
//! The swap chain is scRGB (`Rgba16Float`, extended linear Rec. 709, 1.0 is
//! 80 nits): `viewer.wgsl` draws the frame there, SDR white at the display's
//! SDR white level, light above it as the display's headroom allows.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use anyhow::{Context, Result};
use windows::{
    Win32::Graphics::DirectComposition::{IDCompositionDevice, IDCompositionVisual},
    core::Interface,
};

/// A COM pointer moved to the render thread. DirectComposition's objects
/// may be used from any thread; GPUI's thread and the render thread only
/// meet in `IDCompositionDevice::Commit`, which DirectComposition serializes.
struct Com<T>(T);
// SAFETY: see the type comment.
unsafe impl<T> Send for Com<T> {}
// SAFETY: see the type comment.
unsafe impl<T> Sync for Com<T> {}

/// The shell's viewer layer: a composition visual the engine presents to.
/// Cloning shares it (a viewer and its output binding hold one each).
#[derive(Clone)]
pub struct ViewerLayer(Arc<Inner>);

struct Inner {
    visual: Com<IDCompositionVisual>,
    device: Com<IDCompositionDevice>,
    /// The size the shell asks frames at, in pixels (`drawableSize`).
    drawable: Mutex<(u32, u32)>,
    /// The display's SDR white in scRGB (its SDR white level over 80 nits).
    white: AtomicU32,
    /// Rises each time the drawable size changes: an output binding
    /// publishes the viewer's new output when it sees it move.
    revision: AtomicU64,
    surface: Mutex<Option<Swap>>,
    observers: Mutex<Vec<Box<dyn Fn() + Send + Sync>>>,
}

/// The layer's swap chain, made on the engine's device.
struct Swap {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    size: (u32, u32),
}

impl ViewerLayer {
    /// The layer over `visual` (an `IDCompositionVisual`) of the composition
    /// `device` (its `IDCompositionDevice`), both borrowed and retained here.
    ///
    /// # Safety
    /// Both pointers are live COM objects of those interfaces.
    pub unsafe fn from_visual(
        visual: *mut core::ffi::c_void,
        device: *mut core::ffi::c_void,
    ) -> Self {
        // SAFETY: the caller's pointers are live; `to_owned` adds a reference.
        let (visual, device) = unsafe {
            (
                IDCompositionVisual::from_raw_borrowed(&visual)
                    .expect("a composition visual")
                    .to_owned(),
                IDCompositionDevice::from_raw_borrowed(&device)
                    .expect("a composition device")
                    .to_owned(),
            )
        };
        Self(Arc::new(Inner {
            visual: Com(visual),
            device: Com(device),
            drawable: Mutex::new((1, 1)),
            white: AtomicU32::new(1f32.to_bits()),
            revision: AtomicU64::new(0),
            surface: Mutex::new(None),
            observers: Mutex::new(Vec::new()),
        }))
    }

    /// Whether `self` and `other` are the same layer.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// An identity for the layer (its presenter key).
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// The size frames are drawn at, in pixels.
    pub fn drawable_size(&self) -> (u32, u32) {
        *self.0.drawable.lock().unwrap()
    }
    /// Sets the size frames are drawn at (the shell, as the viewer's slot or
    /// the window's scale changes); observers hear of it at once.
    pub fn set_drawable_size(&self, width: u32, height: u32) {
        let size = (width.max(1), height.max(1));
        let changed = {
            let mut drawable = self.0.drawable.lock().unwrap();
            std::mem::replace(&mut *drawable, size) != size
        };
        if changed {
            self.0.revision.fetch_add(1, Ordering::AcqRel);
            for observer in self.0.observers.lock().unwrap().iter() {
                observer();
            }
        }
    }
    /// Calls `f` whenever the drawable size changes.
    pub(crate) fn observe(&self, f: Box<dyn Fn() + Send + Sync>) {
        self.0.observers.lock().unwrap().push(f);
    }

    /// The display's SDR white in scRGB units (1 on an SDR display).
    pub fn sdr_white(&self) -> f32 {
        f32::from_bits(self.0.white.load(Ordering::Acquire))
    }
    pub fn set_sdr_white(&self, white: f32) {
        self.0
            .white
            .store(white.max(1.).to_bits(), Ordering::Release);
    }

    /// The next drawable at the drawable size, on `gpu`'s device: the swap
    /// chain is made (again) for a new device or size. `None` when the
    /// swap chain has no image to give now (a window minimized or occluded).
    pub(crate) fn next_drawable(&self, gpu: &pm_gpu::Gpu) -> Result<Option<Drawable>> {
        let size = self.drawable_size();
        let mut swap = self.0.surface.lock().unwrap();
        if swap.as_ref().is_some_and(|s| s.device != gpu.device) {
            *swap = None;
        }
        if swap.is_none() {
            let instance = gpu
                .instance
                .as_ref()
                .context("the engine's device has no instance to present with")?;
            // SAFETY: the visual is retained by this layer, which outlives
            // the surface (it is dropped with the layer's `Swap`).
            let surface = unsafe {
                instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CompositionVisual(
                    self.0.visual.0.as_raw(),
                ))
            }
            .context("a swap chain for the viewer's layer")?;
            *swap = Some(Swap {
                surface,
                device: gpu.device.clone(),
                size: (0, 0),
            });
        }
        let swap = swap.as_mut().unwrap();
        if swap.size != size {
            swap.surface.configure(
                &gpu.device,
                &wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    format: wgpu::TextureFormat::Rgba16Float,
                    width: size.0,
                    height: size.1,
                    present_mode: wgpu::PresentMode::Fifo,
                    desired_maximum_frame_latency: 2,
                    alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                    view_formats: vec![],
                    color_space: wgpu::SurfaceColorSpace::ExtendedSrgbLinear,
                },
            );
            swap.size = size;
            // The visual's content changed: compose it.
            // SAFETY: a live device; Commit is thread-safe.
            let _ = unsafe { self.0.device.0.Commit() };
        }
        let texture = match swap.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t)
            | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                swap.size = (0, 0);
                return Ok(None);
            }
            _ => return Ok(None),
        };
        let view = texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Some(Drawable {
            width: size.0,
            height: size.1,
            view,
            texture: Mutex::new(Some(texture)),
        }))
    }
}

/// One swap chain image to draw a frame into and present.
pub struct Drawable {
    pub width: u32,
    pub height: u32,
    pub view: wgpu::TextureView,
    texture: Mutex<Option<wgpu::SurfaceTexture>>,
}
impl Drawable {
    pub(crate) fn texture(&self) -> Option<wgpu::Texture> {
        self.texture
            .lock()
            .unwrap()
            .as_ref()
            .map(|t| t.texture.clone())
    }
}

/// The present pass: `viewer.wgsl` from the engine's frame to a drawable.
pub(crate) struct Presenter {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    display: wgpu::Buffer,
}

impl Presenter {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let source = format!(
            "const SDR_MIN: f32 = {:?};\nconst SDR_MAX: f32 = {:?};\n{}",
            pm_color::delivery::SDR_MIN,
            pm_color::delivery::SDR_MAX,
            include_str!("viewer.wgsl")
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("viewer present"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("viewer present"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                uniform(1),
                uniform(2),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewer present"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("viewer present"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            layout,
            display: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("viewer present display"),
                size: 16,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    /// Encodes the present pass from `source` into `target` with `params`,
    /// SDR white at `white`. Each pass has its own parameter buffer, so two
    /// passes of one frame (a capture drawn without the SDR clip) keep
    /// their own; queue writes land before the frame's commands.
    pub(crate) fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        source: &wgpu::TextureView,
        target: &wgpu::TextureView,
        params: &crate::OverlayParams,
        white: f32,
    ) {
        let params_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer present params"),
            size: size_of::<crate::OverlayParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // SAFETY: `OverlayParams` is `repr(C)` plain data.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (params as *const crate::OverlayParams).cast::<u8>(),
                size_of::<crate::OverlayParams>(),
            )
        };
        queue.write_buffer(&params_buffer, 0, bytes);
        let display = [white, 0., 0., 0.];
        let display_bytes: Vec<u8> = display.iter().flat_map(|v| v.to_ne_bytes()).collect();
        queue.write_buffer(&self.display, 0, &display_bytes);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("viewer present"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: params_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.display.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("viewer present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// A frame read back: half-float RGBA rows, `row` bytes apart.
pub struct Readback {
    pub(crate) buffer: wgpu::Buffer,
    pub(crate) row: u32,
    pub(crate) device: wgpu::Device,
}
impl Readback {
    /// Copies `texture` (Rgba16Float, `width` × `height`) into a new buffer
    /// in `encoder`.
    pub(crate) fn encode(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Self {
        let row = (width * 8).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewer readback"),
            size: u64::from(row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        Self {
            buffer,
            row,
            device: device.clone(),
        }
    }
    /// The pixels as packed half floats, `width` × `height` × 4 (the GPU
    /// work that wrote them has completed).
    pub(crate) fn halves(&self, width: u32, height: u32) -> Vec<u16> {
        let slice = self.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let Ok(mapped) = slice.get_mapped_range() else {
            return vec![];
        };
        let mut out = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height as usize {
            let start = y * self.row as usize;
            let row = &mapped[start..start + width as usize * 8];
            out.extend(row.chunks_exact(2).map(|b| u16::from_ne_bytes([b[0], b[1]])));
        }
        drop(mapped);
        self.buffer.unmap();
        out
    }
}

/// A frame's command buffer and where it goes: submitted with the frame
/// (`Submission::submit`), waited on by `complete`.
pub struct Command {
    pub(crate) buffer: Mutex<Option<wgpu::CommandBuffer>>,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) index: Mutex<Option<wgpu::SubmissionIndex>>,
}
impl Command {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, buffer: wgpu::CommandBuffer) -> Self {
        Self {
            buffer: Mutex::new(Some(buffer)),
            device: device.clone(),
            queue: queue.clone(),
            index: Mutex::new(None),
        }
    }
    /// Submits the frame's work (once).
    pub(crate) fn commit(&self) -> Option<wgpu::SubmissionIndex> {
        let buffer = self.buffer.lock().unwrap().take()?;
        let index = self.queue.submit([buffer]);
        *self.index.lock().unwrap() = Some(index.clone());
        Some(index)
    }
    /// Waits until the frame's work is done; false when the device is lost.
    pub(crate) fn wait(&self) -> bool {
        let index = self.index.lock().unwrap().clone();
        let poll = match index {
            Some(index) => wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            },
            None => wgpu::PollType::wait_indefinitely(),
        };
        self.device.poll(poll).is_ok()
    }
}

/// What the completion thread does for one submitted frame: present its
/// drawable (at its due time, when it has one), then wait for its work and
/// report.
pub(crate) struct Completion {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) index: Option<wgpu::SubmissionIndex>,
    pub(crate) present: Option<(wgpu::SurfaceTexture, Option<f64>)>,
    /// Told when it was presented (host seconds).
    pub(crate) presented: Box<dyn FnOnce(f64) + Send>,
    /// Told when its work is done, and whether it succeeded.
    pub(crate) done: Box<dyn FnOnce(bool) + Send>,
}

/// Hands `job` to the process's completion thread. Frames are presented in
/// the order they were submitted. A due frame is presented just before its
/// time: DXGI shows a present at the vertical blank after it, so it shows
/// on the blank it was planned for.
pub(crate) fn complete(job: Completion) {
    static JOBS: std::sync::OnceLock<std::sync::mpsc::Sender<Completion>> =
        std::sync::OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Completion>();
        std::thread::Builder::new()
            .name("pm viewer completion".into())
            .spawn(move || {
                for job in rx {
                    if let Some((texture, due)) = job.present {
                        if let Some(due) = due {
                            // A blank's worth early: the present lands on it.
                            let wait = due - crate::trace::now() - 0.004;
                            if wait > 0. && wait < 0.5 {
                                std::thread::sleep(std::time::Duration::from_secs_f64(wait));
                            }
                        }
                        job.queue.present(texture);
                        (job.presented)(crate::trace::now());
                    }
                    let poll = match job.index {
                        Some(index) => wgpu::PollType::Wait {
                            submission_index: Some(index),
                            timeout: None,
                        },
                        None => wgpu::PollType::wait_indefinitely(),
                    };
                    let ok = job.device.poll(poll).is_ok();
                    (job.done)(ok);
                }
            })
            .expect("the viewer completion thread");
        tx
    });
    let _ = jobs.send(job);
}

impl Drawable {
    /// The swap chain image, for the completion thread to present.
    pub(crate) fn take(&self) -> Option<wgpu::SurfaceTexture> {
        self.texture.lock().unwrap().take()
    }
}
