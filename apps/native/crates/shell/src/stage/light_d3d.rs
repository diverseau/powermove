//! The mark's light pass on Direct3D 11 (`light.hlsl`), the Windows twin of
//! `light.rs`'s Metal renderer: one draw into a texture on GPUI's device,
//! shown as a surface. The immediate context runs in order, so nothing waits.
use super::{DOMAIN, FIELD, Light, mark_field};
use gpui::{Bounds, DevicePixels, Pixels, Window, WindowsScreenCaptureFrame, size};
use pm_wave::{ID3D11Device, Isolated, compile};
use std::sync::Arc;
use windows_061::Win32::Graphics::{
    Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP,
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32_FLOAT, DXGI_SAMPLE_DESC},
};

/// An output's lease: free again once no picture holds it.
#[derive(Debug)]
struct OutputHandle;

/// A frame of the mark, kept from reuse while it is held.
#[derive(Clone)]
pub struct Picture {
    surface: WindowsScreenCaptureFrame,
    _lease: Arc<OutputHandle>,
}
impl Picture {
    pub fn paint(&self, window: &mut Window, bounds: Bounds<Pixels>) {
        window.paint_surface(bounds, self.surface.clone());
    }
    /// The picture read back: its width and BGRA rows (tests).
    #[cfg(test)]
    pub(crate) fn read_bgra(&self) -> (u64, Vec<u8>) {
        let texture = self.surface.texture();
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { texture.GetDesc(&mut desc) };
        let (w, h) = (desc.Width, desc.Height);
        let device = unsafe { texture.GetDevice() }.unwrap();
        let ctx = unsafe { device.GetImmediateContext() }.unwrap();
        let mut staging = None;
        unsafe {
            device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        ..desc
                    },
                    None,
                    Some(&mut staging),
                )
                .unwrap();
        }
        let staging = staging.unwrap();
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe {
            ctx.CopyResource(&staging, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).unwrap();
            for y in 0..h as usize {
                std::ptr::copy_nonoverlapping(
                    mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize),
                    px.as_mut_ptr().add(y * w as usize * 4),
                    w as usize * 4,
                );
            }
            ctx.Unmap(&staging, 0);
        }
        (u64::from(w), px)
    }
}

struct Output {
    size: (u32, u32),
    texture: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    handle: Arc<OutputHandle>,
}

pub struct LightRenderer {
    device: ID3D11Device,
    state: Isolated,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    uniforms: ID3D11Buffer,
    field: ID3D11ShaderResourceView,
    /// Outputs by size, each free again once GPUI lets go of it.
    outputs: Vec<Output>,
}
fn err(e: windows_061::core::Error) -> String {
    e.message().to_string()
}
impl LightRenderer {
    /// Compiles the shader and makes the mark's field (a worker's job).
    pub fn new(device: &ID3D11Device) -> Result<Self, String> {
        let source = include_str!("light.hlsl");
        let vs = compile(source, "light_vertex", "vs_5_0")?;
        let ps = compile(source, "light_fragment", "ps_5_0")?;
        let values = mark_field(FIELD.0, FIELD.1);
        let (mut vertex, mut pixel, mut sampler, mut rasterizer, mut uniforms) =
            (None, None, None, None, None);
        let (mut field, mut view) = (None, None);
        unsafe {
            device
                .CreateVertexShader(&vs, None, Some(&mut vertex))
                .map_err(err)?;
            device
                .CreatePixelShader(&ps, None, Some(&mut pixel))
                .map_err(err)?;
            device
                .CreateSamplerState(
                    &D3D11_SAMPLER_DESC {
                        Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                        AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                        AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                        MaxAnisotropy: 1,
                        ComparisonFunc: D3D11_COMPARISON_NEVER,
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
                        ByteWidth: std::mem::size_of::<Light>() as u32,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut uniforms),
                )
                .map_err(err)?;
            device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: FIELD.0 as u32,
                        Height: FIELD.1 as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_R32_FLOAT,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_IMMUTABLE,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: 0,
                    },
                    Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: values.as_ptr().cast(),
                        SysMemPitch: (FIELD.0 * 4) as u32,
                        SysMemSlicePitch: 0,
                    }),
                    Some(&mut field),
                )
                .map_err(err)?;
            device
                .CreateShaderResourceView(field.as_ref().ok_or("no field")?, None, Some(&mut view))
                .map_err(err)?;
        }
        Ok(Self {
            device: device.clone(),
            state: Isolated::new(device)?,
            vertex: vertex.ok_or("no vertex shader")?,
            pixel: pixel.ok_or("no pixel shader")?,
            sampler: sampler.ok_or("no sampler")?,
            rasterizer: rasterizer.ok_or("no rasterizer state")?,
            uniforms: uniforms.ok_or("no uniforms")?,
            field: view.ok_or("no field view")?,
            outputs: Vec::new(),
        })
    }
    fn output(&self, size: (u32, u32)) -> Option<Output> {
        let mut texture = None;
        let mut rtv = None;
        unsafe {
            self.device
                .CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: size.0,
                        Height: size.1,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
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
            self.device
                .CreateRenderTargetView(texture.as_ref()?, None, Some(&mut rtv))
                .ok()?;
        }
        Some(Output {
            size,
            texture: texture?,
            rtv: rtv?,
            handle: Arc::new(OutputHandle),
        })
    }
    /// The mark for `light` at its size; the texture is free again once
    /// GPUI lets go of it. `None` while every output is still in use.
    pub fn render(&mut self, mut light: Light) -> Option<Picture> {
        let size = (light.size[0].round() as u32, light.size[1].round() as u32);
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        let free = self
            .outputs
            .iter()
            .position(|o| o.size == size && Arc::strong_count(&o.handle) == 1);
        let index = match free {
            Some(i) => i,
            None if self.outputs.iter().filter(|o| o.size == size).count() < 3 => {
                // Outputs of a size no longer drawn go first.
                if self.outputs.len() >= 6
                    && let Some(i) = self
                        .outputs
                        .iter()
                        .position(|o| o.size != size && Arc::strong_count(&o.handle) == 1)
                {
                    self.outputs.remove(i);
                }
                let output = self.output(size)?;
                self.outputs.push(output);
                self.outputs.len() - 1
            }
            None => return None,
        };
        light.domain = DOMAIN;
        let output = &self.outputs[index];
        self.state
            .run(&self.device, |ctx| unsafe {
                ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
                ctx.RSSetState(&self.rasterizer);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.,
                    TopLeftY: 0.,
                    Width: size.0 as f32,
                    Height: size.1 as f32,
                    MinDepth: 0.,
                    MaxDepth: 1.,
                }]));
                ctx.OMSetRenderTargets(Some(&[Some(output.rtv.clone())]), None);
                ctx.UpdateSubresource(&self.uniforms, 0, None, (&raw const light).cast(), 0, 0);
                ctx.VSSetShader(&self.vertex, None);
                ctx.PSSetShader(&self.pixel, None);
                ctx.PSSetConstantBuffers(0, Some(&[Some(self.uniforms.clone())]));
                ctx.PSSetShaderResources(0, Some(&[Some(self.field.clone())]));
                ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                ctx.Draw(4, 0);
            })
            .ok()?;
        Some(Picture {
            surface: WindowsScreenCaptureFrame::from_texture(
                output.texture.clone(),
                size_of(size),
            ),
            _lease: output.handle.clone(),
        })
    }
}
fn size_of((w, h): (u32, u32)) -> gpui::Size<DevicePixels> {
    size(DevicePixels(w as i32), DevicePixels(h as i32))
}
