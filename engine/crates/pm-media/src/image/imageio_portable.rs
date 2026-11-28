//! ImageIO's interface off macOS (`imageio.rs` is the macOS reader): the
//! `image` crate reads headers, animation frames (GIF, APNG, animated WebP)
//! and TGA; stills go through the native readers (`super::read`); moxcms
//! converts ICC-tagged stills into extended linear sRGB where ColorSync does
//! on macOS, relative colorimetric, keeping values outside 0..1.
//!
//! Not read yet: HEIF/HEIC and PSD (ImageIO formats with no reader here),
//! and gain maps (the SDR base is what every reader returns).

use super::{
    Animation, ImageBackend, ImageColor, ImageFormat, Rgba, StillImage, pool_rgba, raster,
};
use crate::error::{MediaError, Result};
use crate::frame::{Layout, PlaneFormat};
use crate::pool::FramePool;
use image::{AnimationDecoder, ImageDecoder};
use pm_protocol::color::{AlphaMode, Transfer, may_unpremultiply};
use std::path::Path;

fn image_err(e: image::ImageError) -> MediaError {
    MediaError::Image(e.to_string())
}

fn cms_err(e: moxcms::CmsError) -> MediaError {
    MediaError::Image(format!("ICC: {e}"))
}

/// Converts a still tagged with an ICC profile that is neither equivalent to
/// sRGB nor Display P3 through moxcms, relative colorimetric, into extended
/// linear sRGB in float, as `imageio.rs` does through ColorSync: the color is
/// taken out of its alpha reading first, converted as opaque color, and
/// premultiplied again in linear light. The result is premultiplied linear
/// light with Rec.709 primaries and no profile; `Opaque` reads every alpha
/// as 1.
pub fn convert_to_linear_srgb(
    still: &StillImage,
    pool: &FramePool,
    alpha: AlphaMode,
) -> Result<StillImage> {
    let Some(profile) = still.color.icc.as_ref() else {
        return Err(MediaError::invalid("the still has no ICC profile"));
    };
    let f = &still.frame;
    if f.format.layout != Layout::Rgba {
        return Err(MediaError::unsupported("ICC conversion of planar stills"));
    }
    let (w, h) = (f.format.width, f.format.height);
    let stored = rgba_unit(f)?;
    // The color to convert (straight, stored encoding), the alpha to keep,
    // and whether the pixel is premultiplied again after conversion.
    let mut color = Vec::with_capacity(w * h * 3);
    let mut alphas = Vec::with_capacity(w * h);
    let mut kept = Vec::with_capacity(w * h);
    for px in stored.chunks_exact(4) {
        let a = px[3];
        let (rgb, a, premultiply) = match alpha {
            AlphaMode::Opaque => ([px[0], px[1], px[2]], 1.0, false),
            AlphaMode::Straight => ([px[0], px[1], px[2]], a, true),
            AlphaMode::Premultiplied | AlphaMode::PremultipliedWithColor { .. } => {
                let matte = match alpha {
                    AlphaMode::PremultipliedWithColor { matte } => matte.map(|m| m as f32),
                    _ => [0.0; 3],
                };
                let removed = [0, 1, 2].map(|c| px[c] - (1.0 - a) * matte[c]);
                if may_unpremultiply(f64::from(a)) {
                    (removed.map(|v| v / a), a, true)
                } else {
                    (removed, a, false)
                }
            }
        };
        color.extend_from_slice(&rgb);
        alphas.push(a);
        kept.push(!premultiply);
    }
    let src = moxcms::ColorProfile::new_from_slice(profile).map_err(cms_err)?;
    let mut dst = moxcms::ColorProfile::new_srgb();
    // An empty curve is the identity: linear light.
    for trc in [&mut dst.red_trc, &mut dst.green_trc, &mut dst.blue_trc] {
        *trc = Some(moxcms::ToneReprCurve::Lut(Vec::new()));
    }
    let options = moxcms::TransformOptions {
        rendering_intent: moxcms::RenderingIntent::RelativeColorimetric,
        allow_use_cicp_transfer: false,
        ..Default::default()
    };
    let (input, layout) = match src.color_space {
        moxcms::DataColorSpace::Gray => (
            color.chunks_exact(3).map(|p| p[0]).collect::<Vec<f32>>(),
            moxcms::Layout::Gray,
        ),
        moxcms::DataColorSpace::Rgb => (color, moxcms::Layout::Rgb),
        other => {
            return Err(MediaError::unsupported(format!(
                "an ICC profile in {other:?} on an RGB still"
            )));
        }
    };
    let transform = src
        .create_transform_f32(layout, &dst, moxcms::Layout::Rgb, options)
        .map_err(cms_err)?;
    let mut linear = vec![0f32; w * h * 3];
    transform.transform(&input, &mut linear).map_err(cms_err)?;
    let mut out = Vec::with_capacity(w * h * 4);
    for (i, rgb) in linear.chunks_exact(3).enumerate() {
        let a = alphas[i];
        let k = if kept[i] { 1.0 } else { a };
        out.extend_from_slice(&[rgb[0] * k, rgb[1] * k, rgb[2] * k, a]);
    }
    let opaque = matches!(alpha, AlphaMode::Opaque);
    let frame = pool_rgba(
        pool,
        w,
        h,
        Rgba::F32(&out),
        !opaque,
        32,
        format!("moxcms extended linear sRGB from {}", f.format.label),
    )?;
    Ok(StillImage {
        frame,
        format: still.format,
        backend: still.backend,
        bit_depth: 32,
        float: true,
        color: ImageColor::plain(
            Transfer::Linear,
            if opaque {
                AlphaMode::Opaque
            } else {
                AlphaMode::Premultiplied
            },
        ),
        orientation: still.orientation,
        oriented: still.oriented,
    })
}

/// The samples of a packed RGBA frame as 0..1 RGBA (integers over their
/// maximum code; floats as stored).
pub fn rgba_unit(f: &crate::frame::DecodedFrame) -> Result<Vec<f32>> {
    let (w, h) = (f.format.width, f.format.height);
    let format = f.format.planes[0].format;
    let max = ((1u32 << f.format.bits.clamp(1, 16)) - 1) as f32;
    f.with_planes(|pl| {
        let p = &pl[0];
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // SAFETY: the plane holds `height` rows of `stride` bytes.
            let row = |n: usize| unsafe { std::slice::from_raw_parts(p.ptr.add(y * p.stride), n) };
            match format {
                PlaneFormat::Rgba8 => out.extend(row(w * 4).iter().map(|&v| f32::from(v) / max)),
                PlaneFormat::Rgba16 => out.extend(
                    row(w * 8)
                        .chunks_exact(2)
                        .map(|c| f32::from(u16::from_le_bytes([c[0], c[1]])) / max),
                ),
                PlaneFormat::Rgba16Float => out.extend(
                    row(w * 8)
                        .chunks_exact(2)
                        .map(|c| half::f16::from_bits(u16::from_le_bytes([c[0], c[1]])).to_f32()),
                ),
                _ => out.extend(
                    row(w * 16)
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])),
                ),
            }
        }
        out
    })
}

fn decoder(path: &Path) -> Result<Box<dyn ImageDecoder>> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    Ok(Box::new(reader.into_decoder().map_err(image_err)?))
}

/// The pixel size an image is drawn at (after its orientation), read from
/// its header without decoding it.
pub fn pixel_size(path: &Path) -> Result<(u32, u32)> {
    let mut d = decoder(path)?;
    let (w, h) = d.dimensions();
    // Orientations 5–8 turn the picture a quarter.
    Ok(match d.orientation().map(|o| o.to_exif()) {
        Ok(5..=8) => (h, w),
        _ => (w, h),
    })
}

/// The bytes a whole decode of the image at `path` holds at most, from its
/// header (pixel size and bits per sample: 8-bit RGBA, 16-bit or half RGBA,
/// float RGBA), without decoding it.
pub fn decoded_bytes_estimate(path: &Path) -> Result<usize> {
    let (w, h) = pixel_size(path)?;
    let d = decoder(path)?;
    let ct = d.color_type();
    let sample = usize::from(ct.bytes_per_pixel() / ct.channel_count()).max(1);
    Ok(w as usize * h as usize * 4 * sample)
}

/// [`decoded_bytes_estimate`] of the preview [`read_preview`] makes at
/// `edge` (its longest side), never more than the whole image's.
pub fn preview_bytes_estimate(path: &Path, edge: u32) -> Result<usize> {
    let whole = decoded_bytes_estimate(path)?;
    let (w, h) = pixel_size(path)?;
    let ratio = (f64::from(edge) / f64::from(w.max(h).max(1))).min(1.0);
    Ok((whole as f64 * ratio * ratio).ceil() as usize)
}

fn sniffed(path: &Path) -> Result<ImageFormat> {
    use std::io::Read;
    let mut head = [0u8; 64];
    let n = std::fs::File::open(path)?.read(&mut head)?;
    Ok(super::sniff(&head[..n]))
}

/// An animated GIF, APNG or WebP's composited frames (RGBA8) with their
/// delays; None for anything else.
fn frames(path: &Path) -> Result<Option<Vec<image::Frame>>> {
    let open = || -> Result<_> { Ok(std::io::BufReader::new(std::fs::File::open(path)?)) };
    let frames = match sniffed(path)? {
        ImageFormat::Gif => image::codecs::gif::GifDecoder::new(open()?)
            .map_err(image_err)?
            .into_frames(),
        ImageFormat::Png => {
            let d = image::codecs::png::PngDecoder::new(open()?).map_err(image_err)?;
            if !d.is_apng().map_err(image_err)? {
                return Ok(None);
            }
            d.apng().map_err(image_err)?.into_frames()
        }
        ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(open()?).map_err(image_err)?;
            if !d.has_animation() {
                return Ok(None);
            }
            d.into_frames()
        }
        _ => return Ok(None),
    };
    Ok(Some(frames.collect_frames().map_err(image_err)?))
}

/// Frame count and delays; None for a single image.
pub fn animation(path: &Path) -> Result<Option<Animation>> {
    let Some(frames) = frames(path)? else {
        return Ok(None);
    };
    if frames.len() < 2 {
        return Ok(None);
    }
    let delays = frames
        .iter()
        .map(|f| {
            let (n, d) = f.delay().numer_denom_ms();
            f64::from(n) / f64::from(d.max(1)) / 1000.0
        })
        .collect();
    Ok(Some(Animation {
        frames: frames.len(),
        delays,
        loop_count: None,
    }))
}

pub fn read_frame(
    path: &Path,
    index: usize,
    pool: &FramePool,
    format: ImageFormat,
) -> Result<StillImage> {
    if let Some(frames) = frames(path)? {
        let n = frames.len();
        let frame = frames
            .into_iter()
            .nth(index)
            .ok_or_else(|| MediaError::invalid(format!("frame {index} of {n}")))?;
        let buf = frame.into_buffer();
        let (w, h) = (buf.width() as usize, buf.height() as usize);
        return Ok(StillImage {
            frame: pool_rgba(
                pool,
                w,
                h,
                Rgba::U8(buf.as_raw()),
                false,
                8,
                format!("{format:?} frame {index}").to_lowercase(),
            )?,
            format,
            backend: ImageBackend::ImageCrate,
            bit_depth: 8,
            float: false,
            color: ImageColor::plain(Transfer::DisplayE, AlphaMode::Straight),
            orientation: 1,
            oriented: true,
        });
    }
    if index > 0 {
        return Err(MediaError::invalid(format!("frame {index} of 1")));
    }
    match format {
        ImageFormat::Heif | ImageFormat::Psd => Err(MediaError::unsupported(format!(
            "{format:?} stills are not read on this platform yet"
        ))),
        _ => raster::read(path, pool, format),
    }
}

/// [`read_frame`] of a still's first frame. Gain maps are not applied: the
/// SDR base is read either way.
pub fn read_still(
    path: &Path,
    pool: &FramePool,
    format: ImageFormat,
    _hdr: bool,
) -> Result<StillImage> {
    read_frame(path, 0, pool, format)
}

/// Gain maps are not read on this platform.
pub fn has_gain_map(_path: &Path) -> Result<bool> {
    Ok(false)
}

/// A viewer-sized image: the still as its reader decodes it, reduced by area
/// averaging so its longest side is at most `max_edge`, in the same sample
/// type. Planar stills (AVIF) are returned whole.
pub fn read_preview(path: &Path, pool: &FramePool, max_edge: u32) -> Result<StillImage> {
    let still = super::read_with(path, pool, super::Rendition::SdrBase)?;
    let f = &still.frame;
    let (w, h) = (f.format.width, f.format.height);
    let edge = max_edge.max(1) as usize;
    if f.format.layout != Layout::Rgba || w.max(h) <= edge {
        return Ok(still);
    }
    let scale = edge as f64 / w.max(h) as f64;
    let (ow, oh) = (
        ((w as f64 * scale).round() as usize).max(1),
        ((h as f64 * scale).round() as usize).max(1),
    );
    let src = rgba_unit(f)?;
    let mut out = vec![0f32; ow * oh * 4];
    for oy in 0..oh {
        let (y0, y1) = (oy * h / oh, ((oy + 1) * h / oh).max(oy * h / oh + 1));
        for ox in 0..ow {
            let (x0, x1) = (ox * w / ow, ((ox + 1) * w / ow).max(ox * w / ow + 1));
            let mut sum = [0f32; 4];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 4;
                    for c in 0..4 {
                        sum[c] += src[i + c];
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f32;
            let o = (oy * ow + ox) * 4;
            for c in 0..4 {
                out[o + c] = sum[c] / n;
            }
        }
    }
    let premultiplied = matches!(
        still.color.alpha,
        AlphaMode::Premultiplied | AlphaMode::PremultipliedWithColor { .. }
    );
    let label = format!("{} preview", f.format.label);
    let bits = f.format.bits;
    let frame = match f.format.planes[0].format {
        PlaneFormat::Rgba8 => {
            let px: Vec<u8> = out.iter().map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8).collect();
            pool_rgba(pool, ow, oh, Rgba::U8(&px), premultiplied, bits, label)?
        }
        PlaneFormat::Rgba16 => {
            let max = ((1u32 << bits.clamp(1, 16)) - 1) as f32;
            let px: Vec<u16> = out.iter().map(|v| (v * max).round().clamp(0.0, max) as u16).collect();
            pool_rgba(pool, ow, oh, Rgba::U16(&px), premultiplied, bits, label)?
        }
        PlaneFormat::Rgba16Float => {
            let px: Vec<u16> = out.iter().map(|v| half::f16::from_f32(*v).to_bits()).collect();
            pool_rgba(pool, ow, oh, Rgba::F16(&px), premultiplied, bits, label)?
        }
        _ => pool_rgba(pool, ow, oh, Rgba::F32(&out), premultiplied, bits, label)?,
    };
    Ok(StillImage { frame, ..still })
}
