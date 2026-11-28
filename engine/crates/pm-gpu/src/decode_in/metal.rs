//! Decode import on Metal: CoreVideo buffers through `CVMetalTextureCache`,
//! pool slots as linear textures over the decoder's memory (see the module
//! documentation in `mod.rs`).

use super::{ImportError, Result, plane_format};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{
    MTLBuffer, MTLDevice, MTLPixelFormat, MTLResourceOptions, MTLStorageMode, MTLTexture,
    MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};
use pm_media::apple::cf::*;
use pm_media::frame::{DecodedFrame, PixelFormat, Pixels, PlaneFormat};
use std::ptr::NonNull;
use std::sync::Arc;

fn plane_formats(f: PlaneFormat) -> (MTLPixelFormat, wgpu::TextureFormat) {
    let m = match f {
        PlaneFormat::R8 => MTLPixelFormat::R8Unorm,
        PlaneFormat::Rg8 => MTLPixelFormat::RG8Unorm,
        PlaneFormat::R16 => MTLPixelFormat::R16Unorm,
        PlaneFormat::Rg16 => MTLPixelFormat::RG16Unorm,
        PlaneFormat::Rgba8 => MTLPixelFormat::RGBA8Unorm,
        PlaneFormat::Rgba16 => MTLPixelFormat::RGBA16Unorm,
        PlaneFormat::Rgba16Float => MTLPixelFormat::RGBA16Float,
        PlaneFormat::Rgba32Float => MTLPixelFormat::RGBA32Float,
    };
    (m, plane_format(f))
}

/// An `MTLBuffer` over one pool slot, cached on the slot.
struct SlotBuffer(Retained<ProtocolObject<dyn MTLBuffer>>);

// Metal buffers are thread-safe objects.
unsafe impl Send for SlotBuffer {}
unsafe impl Sync for SlotBuffer {}

pub(super) struct Backend {
    device: wgpu::Device,
    mtl: Retained<ProtocolObject<dyn MTLDevice>>,
    /// Identifies the device for slot wrapper caching.
    device_id: u64,
    cache: Cf,
}

impl Backend {
    pub(super) fn new(device: &wgpu::Device) -> Result<Backend> {
        let mtl = unsafe {
            let hal = device
                .as_hal::<wgpu_hal::api::Metal>()
                .ok_or(ImportError::NotMetal)?;
            hal.raw_device().clone()
        };
        let device_id = mtl.registryID();
        let mut cache: CVMetalTextureCacheRef = std::ptr::null_mut();
        let st = unsafe {
            CVMetalTextureCacheCreate(
                kCFAllocatorDefault,
                std::ptr::null(),
                Retained::as_ptr(&mtl) as *mut std::ffi::c_void,
                std::ptr::null(),
                &mut cache,
            )
        };
        if st != 0 {
            return Err(ImportError::CoreVideo {
                what: "CVMetalTextureCacheCreate".into(),
                status: st,
            });
        }
        let cache = unsafe { Cf::from_create(cache as CFTypeRef) }.unwrap();
        Ok(Backend {
            device: device.clone(),
            mtl,
            device_id,
            cache,
        })
    }

    fn wrap(
        &self,
        raw: Retained<ProtocolObject<dyn MTLTexture>>,
        format: wgpu::TextureFormat,
        w: u32,
        h: u32,
        keep: Box<dyn FnOnce() + Send + Sync>,
    ) -> wgpu::Texture {
        unsafe {
            let hal = wgpu_hal::metal::Device::texture_from_raw(
                raw,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu_hal::CopyExtent {
                    width: w,
                    height: h,
                    depth: 1,
                },
                Some(keep),
            );
            self.device.create_texture_from_hal::<wgpu_hal::api::Metal>(
                hal,
                &wgpu::TextureDescriptor {
                    label: Some("decoded plane"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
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

    /// The planes of `frame` as textures, and whether every one was checked
    /// to alias the decoder's output.
    pub(super) fn import(
        &self,
        frame: &DecodedFrame,
        f: &Arc<PixelFormat>,
        mut aliased: bool,
    ) -> Result<(Vec<wgpu::Texture>, bool)> {
        let mut textures = Vec::with_capacity(f.planes.len());
        match &frame.pixels {
            Pixels::CoreVideo(pb) => {
                let planar = unsafe { CVPixelBufferIsPlanar(pb.as_mut_ptr()) } != 0;
                let surface = unsafe { CVPixelBufferGetIOSurface(pb.as_mut_ptr()) }
                    as *const std::ffi::c_void;
                for (i, p) in f.planes.iter().enumerate() {
                    let (mf, wf) = plane_formats(p.format);
                    let mut t: CVMetalTextureRef = std::ptr::null_mut();
                    let st = unsafe {
                        CVMetalTextureCacheCreateTextureFromImage(
                            kCFAllocatorDefault,
                            self.cache.as_mut_ptr(),
                            pb.as_mut_ptr(),
                            std::ptr::null(),
                            mf.0,
                            p.width,
                            p.height,
                            if planar { i } else { 0 },
                            &mut t,
                        )
                    };
                    if st != 0 || t.is_null() {
                        return Err(ImportError::CoreVideo {
                            what: format!("texture from image, plane {i}"),
                            status: st,
                        });
                    }
                    let cvt = unsafe { Cf::from_create(t as CFTypeRef) }.unwrap();
                    let raw = unsafe {
                        let mt = CVMetalTextureGetTexture(cvt.as_mut_ptr());
                        Retained::retain(mt as *mut ProtocolObject<dyn MTLTexture>).ok_or_else(
                            || ImportError::Metal("CVMetalTextureGetTexture returned null".into()),
                        )?
                    };
                    let tex_surface = raw
                        .iosurface()
                        .map(|s| Retained::as_ptr(&s) as *const std::ffi::c_void);
                    let plane_ok = !planar || raw.iosurfacePlane() == i;
                    aliased &= !surface.is_null() && tex_surface == Some(surface) && plane_ok;
                    let keep_frame = frame.clone();
                    let keep = Box::new(move || {
                        drop(cvt);
                        drop(keep_frame);
                    });
                    textures.push(self.wrap(raw, wf, p.width as u32, p.height as u32, keep));
                }
            }
            Pixels::Pool(pf) => {
                for (i, (p, pl)) in f.planes.iter().zip(&pf.planes).enumerate() {
                    let (mf, wf) = plane_formats(p.format);
                    let handle = pl.slot.gpu_handle(self.device_id, || {
                        let ptr = NonNull::new(pl.slot.ptr() as *mut std::ffi::c_void).unwrap();
                        let buf = unsafe {
                            self.mtl
                                .newBufferWithBytesNoCopy_length_options_deallocator(
                                    ptr,
                                    pl.slot.len(),
                                    MTLResourceOptions::StorageModeShared,
                                    None,
                                )
                        }
                        .ok_or_else(|| {
                            pm_media::MediaError::invalid("newBufferWithBytesNoCopy failed")
                        })?;
                        Ok(Arc::new(SlotBuffer(buf)))
                    })?;
                    let buf = handle
                        .downcast_ref::<SlotBuffer>()
                        .ok_or_else(|| ImportError::Metal("slot handle type".into()))?;
                    let align = self.mtl.minimumLinearTextureAlignmentForPixelFormat(mf);
                    if pl.offset % align != 0 || pl.stride % align != 0 {
                        return Err(ImportError::Alignment {
                            plane: i,
                            offset: pl.offset,
                            stride: pl.stride,
                            align,
                        });
                    }
                    let raw = unsafe {
                        let td = MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(mf, p.width, p.height, false);
                        td.setStorageMode(MTLStorageMode::Shared);
                        td.setUsage(MTLTextureUsage::ShaderRead);
                        buf.0
                            .newTextureWithDescriptor_offset_bytesPerRow(&td, pl.offset, pl.stride)
                            .ok_or_else(|| {
                                ImportError::Metal(format!("linear texture for plane {i}"))
                            })?
                    };
                    let tex_ptr = raw
                        .buffer()
                        .map(|b| b.contents().as_ptr() as usize + raw.bufferOffset())
                        .unwrap_or(0);
                    aliased &= tex_ptr == pl.decoder_ptr;
                    let keep_frame = frame.clone();
                    let keep_handle = handle.clone();
                    let keep = Box::new(move || {
                        drop(keep_handle);
                        drop(keep_frame);
                    });
                    textures.push(self.wrap(raw, wf, p.width as u32, p.height as u32, keep));
                }
            }
        }
        Ok((textures, aliased))
    }

    /// Releases CoreVideo's texture cache entries no longer in use.
    pub(super) fn flush(&self) {
        unsafe { CVMetalTextureCacheFlush(self.cache.as_mut_ptr(), 0) }
    }
}
