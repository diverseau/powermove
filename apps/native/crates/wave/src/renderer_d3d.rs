//! Offscreen Direct3D 11 renderer, the Windows twin of `renderer.rs` (Metal).
//! No window, swap chain, display capture, or UI thread required. It draws on
//! the device it is given (GPUI's, so GPUI can sample its frames) inside its
//! own device-context state: the immediate context's state GPUI set is
//! swapped out for each call and back after, untouched.
//!
//! Direct3D 11's immediate context runs commands in order, so where Metal
//! signals and waits on events, nothing is needed here: a frame drawn before
//! GPUI's draw that samples it is finished when that draw reads it.
use crate::{
    Front, Point, Rect, ValidationError, WaveStyle,
    style::oklab,
    timeline::{Particle, rim_lumps},
};
use image::RgbaImage;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use windows::Win32::Graphics::{
    Direct3D::{
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
        Fxc::{D3DCOMPILE_IEEE_STRICTNESS, D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile},
        ID3DBlob,
    },
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
};
use windows::core::{Interface, PCSTR};

pub use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};

struct TextureAllocation {
    texture: ID3D11Texture2D,
    srv: ID3D11ShaderResourceView,
    rtv: ID3D11RenderTargetView,
    width: u32,
    height: u32,
    count: Arc<AtomicUsize>,
}
impl std::fmt::Debug for TextureAllocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextureAllocation")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}
impl Drop for TextureAllocation {
    fn drop(&mut self) {
        self.count.fetch_sub(1, Ordering::Relaxed);
    }
}
/// A rendered picture. Retain it until every GPU consumer has drawn from it.
#[derive(Debug)]
pub struct WaveFrame {
    allocation: Arc<TextureAllocation>,
}
impl WaveFrame {
    pub fn texture(&self) -> &ID3D11Texture2D {
        &self.allocation.texture
    }
    pub fn size(&self) -> (u32, u32) {
        (self.allocation.width, self.allocation.height)
    }
    /// Test/export readback; never used by the live element's frame loop.
    pub fn read_image(&self) -> Result<RgbaImage, String> {
        let (w, h) = self.size();
        let device = unsafe { self.texture().GetDevice() }.map_err(|e| e.to_string())?;
        let ctx = unsafe { device.GetImmediateContext() }.map_err(|e| e.to_string())?;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut staging = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut staging)) }
            .map_err(|e| e.to_string())?;
        let staging = staging.ok_or("no staging texture")?;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        unsafe {
            ctx.CopyResource(&staging, self.texture());
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| e.to_string())?;
            let row = w as usize * 4;
            // SAFETY: a mapped staging texture exposes RowPitch * height readable bytes.
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize),
                    pixels.as_mut_ptr().add(y * row),
                    row,
                );
            }
            ctx.Unmap(&staging, 0);
        }
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        RgbaImage::from_raw(w, h, pixels).ok_or_else(|| "invalid frame size".into())
    }
}
struct Snapshots {
    screens: [Arc<TextureAllocation>; 6],
    particles: Vec<Particle>,
    width: u32,
    height: u32,
    style: WaveStyle,
    same: bool,
}
/// A picture already on GPUI's device (a GPUI snapshot taken without
/// reading it back), BGRA8, display-encoded sRGB.
pub struct GpuPicture<'a> {
    pub texture: &'a ID3D11Texture2D,
}
struct Pipeline {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
}
/// Prepared immutable screenshots, cached blur levels and a small output pool.
/// All textures are display-encoded sRGB in B8G8R8A8_UNORM, as GPUI draws.
pub struct WaveRenderer {
    device: ID3D11Device,
    state: Isolated,
    main: Pipeline,
    copy: Pipeline,
    blur: Pipeline,
    dots: Pipeline,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    blend: ID3D11BlendState,
    uniforms: ID3D11Buffer,
    filter: ID3D11Buffer,
    dot_list: ID3D11Buffer,
    dot_params: ID3D11Buffer,
    snapshots: Option<Snapshots>,
    outputs: Vec<Arc<TextureAllocation>>,
    count: Arc<AtomicUsize>,
}
fn err(e: windows::core::Error) -> String {
    e.message().to_string()
}
/// HLSL `source`'s `entry` compiled for `target` (`vs_5_0`, `ps_5_0`), with
/// IEEE strictness: the shaders are ports whose results must not drift.
pub fn compile(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let entry = std::ffi::CString::new(entry).unwrap();
    let target = std::ffi::CString::new(target).unwrap();
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr().cast()),
            PCSTR(target.as_ptr().cast()),
            D3DCOMPILE_IEEE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    let blob = |b: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
    };
    match (result, code) {
        (Ok(()), Some(code)) => Ok(blob(&code)),
        (r, _) => Err(format!(
            "{entry:?}: {}",
            errors.map_or_else(
                || r.err().map_or_else(String::new, err),
                |e| String::from_utf8_lossy(&blob(&e)).into_owned()
            )
        )),
    }
}
/// A device-context state of one's own: work done in it on the immediate
/// context leaves the state GPUI set there as it was.
pub struct Isolated(ID3DDeviceContextState);
impl Isolated {
    pub fn new(device: &ID3D11Device) -> Result<Self, String> {
        let device1: ID3D11Device1 = device.cast().map_err(err)?;
        let mut state = None;
        unsafe {
            device1.CreateDeviceContextState(
                0,
                &[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0],
                D3D11_SDK_VERSION,
                &ID3D11Device::IID,
                None,
                Some(&mut state),
            )
        }
        .map_err(err)?;
        Ok(Self(state.ok_or("no device context state")?))
    }
    /// Runs `draw` on `device`'s immediate context in this state, then
    /// restores the one it found.
    pub fn run<T>(
        &self,
        device: &ID3D11Device,
        draw: impl FnOnce(&ID3D11DeviceContext) -> T,
    ) -> Result<T, String> {
        let ctx = unsafe { device.GetImmediateContext() }.map_err(err)?;
        let ctx1: ID3D11DeviceContext1 = ctx.cast().map_err(err)?;
        let mut previous = None;
        unsafe { ctx1.SwapDeviceContextState(&self.0, Some(&mut previous)) };
        let result = draw(&ctx);
        unsafe {
            // Nothing of ours stays bound: a texture released while bound
            // would live on in this state until its next use.
            ctx.ClearState();
            if let Some(previous) = previous {
                ctx1.SwapDeviceContextState(&previous, None);
            }
        }
        Ok(result)
    }
}
fn buffer(device: &ID3D11Device, bytes: u32) -> Result<ID3D11Buffer, String> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes,
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
        ..Default::default()
    };
    let mut b = None;
    unsafe { device.CreateBuffer(&desc, None, Some(&mut b)) }.map_err(err)?;
    b.ok_or_else(|| "no buffer".into())
}
impl WaveRenderer {
    /// Compiles the shaders (tens of milliseconds): make it off the main
    /// thread, as `pm_shell::wave` does. Device calls are free-threaded.
    pub fn new(device: &ID3D11Device) -> Result<Self, String> {
        let pipeline = |vertex: &str, pixel: &str| -> Result<Pipeline, String> {
            let vs = compile(include_str!("wave.hlsl"), vertex, "vs_5_0")?;
            let ps = compile(include_str!("wave.hlsl"), pixel, "ps_5_0")?;
            let (mut v, mut p) = (None, None);
            unsafe {
                device
                    .CreateVertexShader(&vs, None, Some(&mut v))
                    .map_err(err)?;
                device.CreatePixelShader(&ps, None, Some(&mut p)).map_err(err)?;
            }
            Ok(Pipeline {
                vertex: v.ok_or("no vertex shader")?,
                pixel: p.ok_or("no pixel shader")?,
            })
        };
        let sampler = {
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MinLOD: 0.,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut s = None;
            unsafe { device.CreateSamplerState(&desc, Some(&mut s)) }.map_err(err)?;
            s.ok_or("no sampler")?
        };
        let rasterizer = {
            let desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut r = None;
            unsafe { device.CreateRasterizerState(&desc, Some(&mut r)) }.map_err(err)?;
            r.ok_or("no rasterizer state")?
        };
        // The particles: premultiplied over the frame (One, OneMinusSourceAlpha).
        let blend = {
            let mut desc = D3D11_BLEND_DESC::default();
            let t = &mut desc.RenderTarget[0];
            t.BlendEnable = true.into();
            t.SrcBlend = D3D11_BLEND_ONE;
            t.SrcBlendAlpha = D3D11_BLEND_ONE;
            t.DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
            t.DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA;
            t.BlendOp = D3D11_BLEND_OP_ADD;
            t.BlendOpAlpha = D3D11_BLEND_OP_ADD;
            t.RenderTargetWriteMask = D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8;
            let mut b = None;
            unsafe { device.CreateBlendState(&desc, Some(&mut b)) }.map_err(err)?;
            b.ok_or("no blend state")?
        };
        Ok(Self {
            device: device.clone(),
            state: Isolated::new(device)?,
            main: pipeline("wave_vertex", "wave_fragment")?,
            copy: pipeline("wave_vertex", "wave_copy")?,
            blur: pipeline("wave_vertex", "wave_blur")?,
            dots: pipeline("wave_dot_vertex", "wave_dot_fragment")?,
            sampler,
            rasterizer,
            blend,
            uniforms: buffer(device, 1024)?,
            filter: buffer(device, 16)?,
            dot_list: buffer(device, 4096)?,
            dot_params: buffer(device, 16)?,
            snapshots: None,
            outputs: Vec::with_capacity(3),
            count: Arc::default(),
        })
    }
    pub fn texture_count(&self) -> usize {
        self.count.load(Ordering::Relaxed)
    }
    /// Releases screenshots and reusable outputs. In-flight frames keep their leases.
    pub fn release(&mut self) {
        self.snapshots = None;
        self.outputs.clear();
    }
    pub fn is_prepared(&self) -> bool {
        self.snapshots.is_some()
    }
    fn texture(&self, w: u32, h: u32, mips: bool) -> Result<Arc<TextureAllocation>, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: if mips { w.max(h).ilog2() + 1 } else { 1 },
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: if mips {
                D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32
            } else {
                0
            },
        };
        let (mut t, mut srv, mut rtv) = (None, None, None);
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut t))
                .map_err(err)?;
            let t = t.as_ref().ok_or("no texture")?;
            self.device
                .CreateShaderResourceView(t, None, Some(&mut srv))
                .map_err(err)?;
            self.device
                .CreateRenderTargetView(t, None, Some(&mut rtv))
                .map_err(err)?;
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(TextureAllocation {
            texture: t.unwrap(),
            srv: srv.ok_or("no shader resource view")?,
            rtv: rtv.ok_or("no render target view")?,
            width: w,
            height: h,
            count: self.count.clone(),
        }))
    }
    /// Runs `draw` on the immediate context in the renderer's own state,
    /// restoring the caller's after.
    fn with_context<T>(&self, draw: impl FnOnce(&ID3D11DeviceContext) -> T) -> Result<T, String> {
        self.state.run(&self.device, |ctx| {
            unsafe {
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.RSSetState(&self.rasterizer);
                ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            }
            draw(ctx)
        })
    }
    fn target(ctx: &ID3D11DeviceContext, target: &TextureAllocation) {
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(target.rtv.clone())]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.,
                TopLeftY: 0.,
                Width: target.width as f32,
                Height: target.height as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
        }
    }
    fn filter(
        &self,
        ctx: &ID3D11DeviceContext,
        input: &TextureAllocation,
        target: &TextureAllocation,
        pipeline: &Pipeline,
        params: [f32; 4],
    ) {
        unsafe {
            // Unbound first: `input` was the last pass's target, or will be the next one's.
            ctx.PSSetShaderResources(0, Some(&[None]));
            Self::target(ctx, target);
            ctx.UpdateSubresource(&self.filter, 0, None, params.as_ptr().cast(), 0, 0);
            ctx.VSSetShader(&pipeline.vertex, None);
            ctx.PSSetShader(&pipeline.pixel, None);
            ctx.PSSetConstantBuffers(1, Some(&[Some(self.filter.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(input.srv.clone())]));
            ctx.Draw(4, 0);
            ctx.PSSetShaderResources(0, Some(&[None]));
        }
    }
    fn blurred(
        &self,
        ctx: &ID3D11DeviceContext,
        sharp: &TextureAllocation,
        width_pt: f64,
        sigma: f64,
    ) -> Result<Arc<TextureAllocation>, String> {
        let (w, h) = (sharp.width, sharp.height);
        let sigma_px = sigma * f64::from(w) / width_pt;
        let factor = (sigma_px / 5.).round().max(1.);
        let dw = (f64::from(w) / factor).round().max(1.) as u32;
        let dh = (f64::from(h) / factor).round().max(1.) as u32;
        let small = self.texture(dw, dh, false)?;
        let tmp = self.texture(dw, dh, false)?;
        let size = [dw as f32, dh as f32];
        let sigma = (sigma_px / factor).max(0.01) as f32;
        self.filter(
            ctx,
            sharp,
            &small,
            &self.copy,
            [size[0], size[1], factor.log2() as f32, 0.],
        );
        self.filter(ctx, &small, &tmp, &self.blur, [size[0], size[1], sigma, 0.]);
        self.filter(ctx, &tmp, &small, &self.blur, [size[0], size[1], sigma, 1.]);
        Ok(small)
    }
    fn screen(
        &self,
        ctx: &ID3D11DeviceContext,
        sharp: Arc<TextureAllocation>,
        width_pt: f64,
        style: &WaveStyle,
    ) -> Result<[Arc<TextureAllocation>; 3], String> {
        unsafe { ctx.GenerateMips(&sharp.srv) };
        let near = self.blurred(ctx, &sharp, width_pt, 7.)?;
        let far = self.blurred(ctx, &sharp, width_pt, style.blur.max(7.))?;
        Ok([sharp, near, far])
    }
    fn finish_prepare(
        &mut self,
        screens: [Arc<TextureAllocation>; 6],
        width: u32,
        height: u32,
        style: &WaveStyle,
        same: bool,
    ) -> Result<(), String> {
        for _ in 0..3 {
            let output = self.texture(width, height, false)?;
            self.outputs.push(output);
        }
        self.snapshots = Some(Snapshots {
            screens,
            particles: (0..style.particle_count.round() as usize)
                .map(|i| Particle::new(i, style))
                .collect(),
            width,
            height,
            style: style.clone(),
            same,
        });
        Ok(())
    }
    /// Upload pictures once. The live frame loop never captures or reads pixels back.
    pub fn prepare(
        &mut self,
        from: &RgbaImage,
        to: Option<&RgbaImage>,
        width_pt: f64,
        style: &WaveStyle,
    ) -> Result<(), String> {
        style.validate().map_err(|e| e.to_string())?;
        if from.width() == 0 || from.height() == 0 || !width_pt.is_finite() || width_pt <= 0. {
            return Err("invalid screenshot size".into());
        }
        if let Some(to) = to
            && to.dimensions() != from.dimensions()
        {
            return Err("screenshots must have equal dimensions".into());
        }
        self.release();
        let screens = self.with_context(|ctx| -> Result<_, String> {
            let screen = |image: &RgbaImage| -> Result<[Arc<TextureAllocation>; 3], String> {
                let sharp = self.texture(image.width(), image.height(), true)?;
                let mut pixels = image.as_raw().clone();
                for p in pixels.chunks_exact_mut(4) {
                    p.swap(0, 2);
                }
                unsafe {
                    ctx.UpdateSubresource(
                        &sharp.texture,
                        0,
                        None,
                        pixels.as_ptr().cast(),
                        image.width() * 4,
                        0,
                    );
                }
                self.screen(ctx, sharp, width_pt, style)
            };
            let [a, b, c] = screen(from)?;
            let [d, e, f] = match to {
                Some(to) => screen(to)?,
                None => [a.clone(), b.clone(), c.clone()],
            };
            Ok([a, b, c, d, e, f])
        })??;
        self.finish_prepare(screens, from.width(), from.height(), style, to.is_none())
    }
    /// Pictures already on the GPU (`GpuPicture`), prepared without a CPU
    /// wait or upload: each is copied into the mipmapped screen and blurred.
    /// Frames rendered after it see the result.
    pub fn prepare_gpu(
        &mut self,
        from: GpuPicture<'_>,
        to: Option<GpuPicture<'_>>,
        width_pt: f64,
        style: &WaveStyle,
    ) -> Result<(), String> {
        style.validate().map_err(|e| e.to_string())?;
        let size = |t: &ID3D11Texture2D| {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { t.GetDesc(&mut desc) };
            (desc.Width, desc.Height)
        };
        let (w, h) = size(from.texture);
        if w == 0 || h == 0 || !width_pt.is_finite() || width_pt <= 0. {
            return Err("invalid picture size".into());
        }
        if let Some(to) = &to
            && size(to.texture) != (w, h)
        {
            return Err("pictures must have equal dimensions".into());
        }
        self.release();
        let screens = self.with_context(|ctx| -> Result<_, String> {
            let screen = |picture: &GpuPicture<'_>| -> Result<[Arc<TextureAllocation>; 3], String> {
                let sharp = self.texture(w, h, true)?;
                unsafe {
                    ctx.CopySubresourceRegion(&sharp.texture, 0, 0, 0, 0, picture.texture, 0, None)
                };
                self.screen(ctx, sharp, width_pt, style)
            };
            let [a, b, c] = screen(&from)?;
            let [d, e, f] = match &to {
                Some(to) => screen(to)?,
                None => [a.clone(), b.clone(), c.clone()],
            };
            Ok([a, b, c, d, e, f])
        })??;
        self.finish_prepare(screens, w, h, style, to.is_none())
    }
    /// One full-image pass, followed by the original's small particle pass.
    /// Output leases prevent mutation while GPUI retains a frame.
    pub fn render(
        &mut self,
        progress: f64,
        source: Rect,
        width_pt: f64,
        height_pt: f64,
        focus: Option<Point>,
        reduced_motion: bool,
    ) -> Result<WaveFrame, String> {
        source.validate().map_err(|e| e.to_string())?;
        if !progress.is_finite()
            || !width_pt.is_finite()
            || !height_pt.is_finite()
            || width_pt <= 0.
            || height_pt <= 0.
            || focus.is_some_and(|p| !p.x.is_finite() || !p.y.is_finite())
        {
            return Err(ValidationError("invalid frame geometry or progress").to_string());
        }
        let snapshots = self
            .snapshots
            .as_ref()
            .ok_or("prepare screenshots before rendering")?;
        let s = &snapshots.style;
        let p = progress.clamp(0., 1.);
        let output = if let Some(t) = self.outputs.iter().find(|t| Arc::strong_count(t) == 1) {
            t.clone()
        } else {
            return Err("all wave output textures are still in use".into());
        };
        let mut u = [0f32; 256];
        u[0] = width_pt as f32;
        u[1] = height_pt as f32;
        u[2] = snapshots.width as f32;
        u[3] = snapshots.height as f32;
        let f = Front::at(p, source, width_pt, height_pt, s, focus);
        u[4..23].copy_from_slice(&f.uniforms());
        u[23] = if f.has_cleared { 0. } else { 1. };
        u[24] = if p >= 1. || f.launched { 1. } else { 0. };
        u[25] = if f.energy > 0. || f.gravity > 0. {
            1.
        } else {
            0.
        };
        u[26] = if p > 0. && p < 1. { 1. } else { 0. };
        u[27] = if snapshots.same { 1. } else { 0. };
        u[28] = 1.;
        u[29] = 1.;
        u[30] = s.amplitude as f32;
        u[31] = s.lens_width as f32;
        u[32] = s.aberration as f32;
        u[33] = if f.energy > 0. {
            s.blur.max(7.) as f32
        } else {
            0.
        };
        u[34] = s.blur_ahead as f32;
        u[35] = s.blur_behind as f32;
        u[36] = 7.;
        let palette = s.palette.colors();
        for (i, c) in palette.colors[..palette.count].iter().enumerate() {
            u[37 + i * 3..40 + i * 3].copy_from_slice(&oklab(*c));
        }
        u[64] = palette.count as f32;
        u[65..68].copy_from_slice(&oklab(palette.ahead));
        u[68..71].copy_from_slice(&oklab(palette.behind));
        u[71..82].copy_from_slice(
            &[
                s.lead,
                s.tail,
                s.strength,
                s.rim_width,
                s.rim_softness,
                s.corner_radius,
                s.rim_unevenness,
                s.rim_pulse,
                s.hairline_width,
                s.hairline_opacity,
                s.hairline_white,
            ]
            .map(|v| v as f32),
        );
        u[82..103].copy_from_slice(&rim_lumps(
            p * s.duration(),
            width_pt,
            height_pt,
            s.corner_radius,
            s.rim_pulse,
        ));
        // Dedicated shader branch gives a pure crossfade and exact endpoints.
        u[103] = if reduced_motion { p as f32 } else { -1. };
        let mut dots = [[0f32; 4]; 256];
        let mut n = 0;
        if !reduced_motion && p > 0. && p < 1. {
            for part in &snapshots.particles {
                let at = part.at(&f, source, s);
                if at[2].fract() > 0.002 && n < dots.len() {
                    dots[n] = at;
                    n += 1;
                }
            }
        }
        let scale = snapshots.width as f64 / width_pt;
        let params = [
            width_pt as f32,
            height_pt as f32,
            ((s.particle_size + 1.) * scale).ceil() as f32 + 2.,
            scale as f32,
        ];
        let screens: Vec<Option<ID3D11ShaderResourceView>> = snapshots
            .screens
            .iter()
            .map(|t| Some(t.srv.clone()))
            .collect();
        self.with_context(|ctx| unsafe {
            Self::target(ctx, &output);
            ctx.UpdateSubresource(&self.uniforms, 0, None, u.as_ptr().cast(), 0, 0);
            let uniforms = [Some(self.uniforms.clone())];
            ctx.VSSetShader(&self.main.vertex, None);
            ctx.PSSetShader(&self.main.pixel, None);
            ctx.PSSetConstantBuffers(0, Some(&uniforms));
            ctx.PSSetShaderResources(0, Some(&screens));
            ctx.Draw(4, 0);
            if n > 0 {
                ctx.UpdateSubresource(&self.dot_list, 0, None, dots.as_ptr().cast(), 0, 0);
                ctx.UpdateSubresource(&self.dot_params, 0, None, params.as_ptr().cast(), 0, 0);
                ctx.VSSetShader(&self.dots.vertex, None);
                ctx.PSSetShader(&self.dots.pixel, None);
                ctx.VSSetConstantBuffers(0, Some(&uniforms));
                ctx.VSSetConstantBuffers(2, Some(&[Some(self.dot_list.clone())]));
                ctx.VSSetConstantBuffers(3, Some(&[Some(self.dot_params.clone())]));
                ctx.OMSetBlendState(&self.blend, None, 0xffff_ffff);
                ctx.DrawInstanced(4, n as u32, 0, 0);
            }
        })?;
        Ok(WaveFrame { allocation: output })
    }
}

/// A Direct3D 11 device of the default adapter, for tests and offscreen
/// renders without a window.
pub fn default_device() -> Result<ID3D11Device, String> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            None,
            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(err)?;
    device.ok_or_else(|| "no Direct3D 11 device".into())
}
