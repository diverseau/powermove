//! Liquid Glass's refraction on Windows (`glass.hlsl`): a surface over
//! another window of the app (a menu or the palette over the editor) bends
//! what that window shows under it, as macOS 26's glass bends what is behind
//! it. DWM's host backdrop, the frost under every glass surface here
//! (`backdrop`), arrives already blurred, with nothing left to bend; the
//! window under the surface is the app's own, so its last frame
//! (`gpui_windows::frame_backdrop`) is: frosted lightly, its colour kept,
//! drawn from further in near the rim and lit along it, on GPUI's device,
//! and painted as a surface under the surface's wash. Where that frame is
//! clear (the viewer's picture, a web view, the desktop) the host's frost
//! shows through.
use gpui::{Bounds, DevicePixels, Pixels, Window, WindowsScreenCaptureFrame};
use pm_wave::{ID3D11Device, Isolated, compile};
use std::{cell::RefCell, sync::Arc};
use windows_061::Win32::{
    Foundation::{HWND, POINT},
    Graphics::{
        Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
        Direct3D11::*,
        Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
        Gdi::{ClientToScreen, ScreenToClient},
    },
};

/// What the glass is made of: its constants, as `glass.hlsl` reads them.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Params {
    size: [f32; 2],
    origin: [f32; 2],
    source: [f32; 2],
    radius: f32,
    lens: f32,
    bend: f32,
    sigma: f32,
    saturation: f32,
    rim: f32,
    density: f32,
    margin: f32,
    pad: [f32; 2],
}

/// Liquid Glass's regular variant, in points: the band near the rim that
/// bends, how far its edge draws from, the frost, the colour kept (as the
/// host's glass keeps it, `Material::GLASS`) and the rim's light.
const LENS: f32 = 16.;
const BEND: f32 = 0.55;
const FROST: f32 = 6.;
const SATURATION: f32 = 1.8;
const RIM: f32 = 0.8;

/// An output's lease: free again once no picture holds it.
#[derive(Debug)]
struct Lease;

/// A frame of glass, kept from reuse while it is held.
#[derive(Clone)]
pub struct Picture {
    surface: WindowsScreenCaptureFrame,
    _lease: Arc<Lease>,
}
impl Picture {
    pub fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        window.paint_surface(bounds, self.surface.clone());
    }
}

struct Target {
    size: (u32, u32),
    texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
    lease: Arc<Lease>,
}

struct Renderer {
    device: ID3D11Device,
    state: Isolated,
    vertex: ID3D11VertexShader,
    across: ID3D11PixelShader,
    down: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    uniforms: ID3D11Buffer,
    /// The source's view, by the source texture it was made for.
    source: Option<(ID3D11Texture2D, ID3D11ShaderResourceView)>,
    scratch: Vec<Target>,
    outputs: Vec<Target>,
}

fn err(e: windows_061::core::Error) -> String {
    e.message().to_string()
}

impl Renderer {
    fn new(device: &ID3D11Device) -> Result<Self, String> {
        let source = include_str!("glass.hlsl");
        let vs = compile(source, "glass_vertex", "vs_5_0")?;
        let across = compile(source, "glass_across", "ps_5_0")?;
        let down = compile(source, "glass_down", "ps_5_0")?;
        let (mut vertex, mut ps_across, mut ps_down) = (None, None, None);
        let (mut sampler, mut rasterizer, mut uniforms) = (None, None, None);
        unsafe {
            device.CreateVertexShader(&vs, None, Some(&mut vertex)).map_err(err)?;
            device.CreatePixelShader(&across, None, Some(&mut ps_across)).map_err(err)?;
            device.CreatePixelShader(&down, None, Some(&mut ps_down)).map_err(err)?;
            // Outside the source is clear: the host's frost shows there.
            device
                .CreateSamplerState(
                    &D3D11_SAMPLER_DESC {
                        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                        AddressU: D3D11_TEXTURE_ADDRESS_BORDER,
                        AddressV: D3D11_TEXTURE_ADDRESS_BORDER,
                        AddressW: D3D11_TEXTURE_ADDRESS_BORDER,
                        MaxAnisotropy: 1,
                        ComparisonFunc: D3D11_COMPARISON_NEVER,
                        BorderColor: [0.; 4],
                        MaxLOD: f32::MAX,
                        ..Default::default()
                    },
                    Some(&mut sampler),
                )
                .map_err(err)?;
            device
                .CreateRasterizerState(
                    &D3D11_RASTERIZER_DESC {
                        FillMode: D3D11_FILL_SOLID,
                        CullMode: D3D11_CULL_NONE,
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    },
                    Some(&mut rasterizer),
                )
                .map_err(err)?;
            device
                .CreateBuffer(
                    &D3D11_BUFFER_DESC {
                        ByteWidth: std::mem::size_of::<Params>() as u32,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut uniforms),
                )
                .map_err(err)?;
        }
        Ok(Self {
            device: device.clone(),
            state: Isolated::new(device)?,
            vertex: vertex.ok_or("no vertex shader")?,
            across: ps_across.ok_or("no pixel shader")?,
            down: ps_down.ok_or("no pixel shader")?,
            sampler: sampler.ok_or("no sampler")?,
            rasterizer: rasterizer.ok_or("no rasterizer state")?,
            uniforms: uniforms.ok_or("no uniforms")?,
            source: None,
            scratch: Vec::new(),
            outputs: Vec::new(),
        })
    }

    fn target(&self, size: (u32, u32)) -> Option<Target> {
        let (mut texture, mut rtv, mut srv) = (None, None, None);
        unsafe {
            self.device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: size.0,
                        Height: size.1,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0)
                            as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    },
                    None,
                    Some(&mut texture),
                )
                .ok()?;
            let texture = texture?;
            self.device.CreateRenderTargetView(&texture, None, Some(&mut rtv)).ok()?;
            self.device.CreateShaderResourceView(&texture, None, Some(&mut srv)).ok()?;
            Some(Target { size, texture, rtv: rtv?, srv: srv?, lease: Arc::new(Lease) })
        }
    }

    /// A free target of `size` in `pool` (at most three of a size, six in
    /// all, sizes no longer drawn going first).
    fn lease(&mut self, scratch: bool, size: (u32, u32)) -> Option<usize> {
        let pool = if scratch { &self.scratch } else { &self.outputs };
        if let Some(i) =
            pool.iter().position(|t| t.size == size && Arc::strong_count(&t.lease) == 1)
        {
            return Some(i);
        }
        if pool.iter().filter(|t| t.size == size).count() >= 3 {
            return None;
        }
        let target = self.target(size)?;
        let pool = if scratch { &mut self.scratch } else { &mut self.outputs };
        if pool.len() >= 6
            && let Some(i) =
                pool.iter().position(|t| t.size != size && Arc::strong_count(&t.lease) == 1)
        {
            pool.remove(i);
        }
        pool.push(target);
        Some(pool.len() - 1)
    }

    fn view(&mut self, source: &ID3D11Texture2D) -> Option<ID3D11ShaderResourceView> {
        if let Some((texture, view)) = &self.source
            && texture == source
        {
            return Some(view.clone());
        }
        let mut view = None;
        unsafe { self.device.CreateShaderResourceView(source, None, Some(&mut view)).ok()? };
        let view = view?;
        self.source = Some((source.clone(), view.clone()));
        Some(view)
    }

    fn render(&mut self, source: &ID3D11Texture2D, mut params: Params) -> Option<Picture> {
        let size = (params.size[0] as u32, params.size[1] as u32);
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { source.GetDesc(&mut desc) };
        params.source = [desc.Width as f32, desc.Height as f32];
        params.margin = (params.sigma * 3.).ceil() + 2.;
        let scratch_size = (size.0, size.1 + 2 * params.margin as u32);
        let source_view = self.view(source)?;
        let s = self.lease(true, scratch_size)?;
        let o = self.lease(false, size)?;
        let (scratch, output) = (&self.scratch[s], &self.outputs[o]);
        let viewport = |(w, h): (u32, u32)| D3D11_VIEWPORT {
            TopLeftX: 0.,
            TopLeftY: 0.,
            Width: w as f32,
            Height: h as f32,
            MinDepth: 0.,
            MaxDepth: 1.,
        };
        self.state
            .run(&self.device, |ctx| unsafe {
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.RSSetState(&self.rasterizer);
                ctx.UpdateSubresource(&self.uniforms, 0, None, (&raw const params).cast(), 0, 0);
                ctx.VSSetShader(&self.vertex, None);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.uniforms.clone())]));
                ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                // Across, into the scratch.
                ctx.RSSetViewports(Some(&[viewport(scratch_size)]));
                ctx.OMSetRenderTargets(Some(&[Some(scratch.rtv.clone())]), None);
                ctx.PSSetShader(&self.across, None);
                ctx.PSSetShaderResources(0, Some(&[Some(source_view.clone()), None]));
                ctx.Draw(4, 0);
                // Down, bent, lit, into the output.
                ctx.RSSetViewports(Some(&[viewport(size)]));
                ctx.OMSetRenderTargets(Some(&[Some(output.rtv.clone())]), None);
                ctx.PSSetShader(&self.down, None);
                ctx.PSSetShaderResources(0, Some(&[None, Some(scratch.srv.clone())]));
                ctx.Draw(4, 0);
                ctx.PSSetShaderResources(0, Some(&[None, None]));
            })
            .ok()?;
        Some(Picture {
            surface: WindowsScreenCaptureFrame::from_texture(
                output.texture.clone(),
                gpui::size(DevicePixels(size.0 as i32), DevicePixels(size.1 as i32)),
            ),
            _lease: output.lease.clone(),
        })
    }
}

thread_local! {
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
    /// The last glass made, by what it was made of: a surface that draws
    /// again over an unchanged window shows the same picture.
    static LAST: RefCell<Vec<((isize, u64, Params), Picture)>> = const { RefCell::new(Vec::new()) };
}

/// The glass for `bounds` (this window's points, corners `radius`) over
/// window `under` (the one the surface stands on). `None` while that window
/// has no frame copied yet (it is asked for one: the surface draws again
/// soon) or the GPU path is unavailable; the host's frost alone shows then.
pub fn picture(
    window: &mut Window,
    under: isize,
    bounds: Bounds<Pixels>,
    radius: f32,
) -> Option<Picture> {
    let Some((source, serial)) = gpui_windows::frame_backdrop(under) else {
        window.request_animation_frame();
        return None;
    };
    let here = crate::native::NativeWindow::of(window)?.hwnd();
    let scale = window.scale_factor();
    // The surface's top-left in the window under it, device pixels.
    let mut at = POINT {
        x: (f32::from(bounds.origin.x) * scale).round() as i32,
        y: (f32::from(bounds.origin.y) * scale).round() as i32,
    };
    // SAFETY: plain coordinate conversions between our own windows.
    unsafe {
        let _ = ClientToScreen(HWND(here as _), &mut at);
        let _ = ScreenToClient(HWND(under as _), &mut at);
    }
    let w = (f32::from(bounds.size.width) * scale).round();
    let h = (f32::from(bounds.size.height) * scale).round();
    let params = Params {
        size: [w, h],
        origin: [at.x as f32, at.y as f32],
        radius: radius * scale,
        lens: (LENS * scale).min(w.min(h) / 2.),
        bend: BEND,
        sigma: FROST * scale,
        saturation: SATURATION,
        rim: RIM,
        density: scale,
        ..Default::default()
    };
    let key = (under, serial, params);
    if let Some(picture) =
        LAST.with_borrow(|last| last.iter().find(|(k, _)| *k == key).map(|(_, p)| p.clone()))
    {
        return Some(picture);
    }
    let picture = RENDERER.with_borrow_mut(|renderer| {
        if renderer.is_none() {
            let device = unsafe { source.GetDevice() }.ok()?;
            match Renderer::new(&device) {
                Ok(made) => *renderer = Some(made),
                Err(error) => {
                    eprintln!("pm-shell: glass unavailable: {error}");
                    return None;
                }
            }
        }
        renderer.as_mut()?.render(&source, params)
    })?;
    LAST.with_borrow_mut(|last| {
        // A few surfaces at once (a menu and its submenus).
        last.retain(|(k, _)| k.0 == under && k.1 == serial);
        last.truncate(4);
        last.push((key, picture.clone()));
    });
    Some(picture)
}
