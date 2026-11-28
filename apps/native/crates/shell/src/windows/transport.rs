//! The transport overlay on Windows: the timeline's playhead (line, pin,
//! motion trail and the Value Graph's readouts), its timecode, the viewer
//! bar's time and the skimmer, drawn over the editor's content as macOS
//! draws them in CALayers over the GPUI view. The playback loop sets what
//! shows ([`Transport`]); the editor paints it on top each frame, and a
//! change asks for a frame of the overlay alone (the workspace under it
//! stays cached).
use gpui::*;
use std::sync::Arc;

/// A line of tabular-digit text in a box (window points, top-left).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Label {
    pub text: String,
    pub bounds: [f32; 4],
    pub size: f32,
    pub weight: u16,
    pub color: u32,
    /// The box's ground, when it has one.
    pub ground: Option<u32>,
}

/// The playhead: its line `width` wide at `x` from `top` to `bottom`, the
/// pin `pin` square standing on the line's top, and its halo.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Head {
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
    pub width: f32,
    pub pin: f32,
    pub color: u32,
    pub halo: u32,
    pub halo_alpha: f32,
    pub halo_radius: f32,
    pub trail: Option<Trail>,
}

/// The motion trail behind a moving head: clear at its far end, `alpha`
/// of the head's colour at the head.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trail {
    pub bounds: [f32; 4],
    /// The head is at the trail's right end (moving right).
    pub rightward: bool,
    pub alpha: f32,
}

/// A Value Graph readout on the head: a 6 pt dot in the curve's ink and,
/// when it has one, its value right of the head.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mark {
    pub x: f32,
    pub y: f32,
    pub color: u32,
    pub label: Option<Label>,
}

/// The skimmer at `x` over a timeline body from `top` to `bottom` (window
/// points): a hairline of text ink the body's height, and its timecode in
/// a chip on the ruler right of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skim {
    pub x: f32,
    pub top: f32,
    pub bottom: f32,
    pub code: String,
    /// The timecode's size (the smallest type).
    pub size: f32,
    pub border: f32,
    pub gap: f32,
    pub radius: f32,
    pub text: u32,
    pub floating: u32,
    pub separator: u32,
}

/// What the overlay shows now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transport {
    pub timecode: Option<Label>,
    pub viewer_time: Option<Label>,
    pub head: Option<Head>,
    pub marks: Vec<Mark>,
    pub skimmer: Option<Skim>,
}

use crate::kit::ink as rgba;

/// `b` filled with `background`, its corners `radius` round.
fn fill(b: Bounds<Pixels>, background: impl Into<Background>) -> PaintQuad {
    PaintQuad {
        background: background.into(),
        ..PaintQuad::new(b)
    }
}
fn rounded(quad: PaintQuad, radius: f32) -> PaintQuad {
    PaintQuad {
        corner_radii: Corners::all(px(radius)),
        ..quad
    }
}

fn bounds([x, y, w, h]: [f32; 4]) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w.max(0.)), px(h.max(0.))))
}

/// The system font with tabular digits, as the timecode's
/// `monospacedDigitSystemFont`.
pub fn digits(weight: u16) -> Font {
    Font {
        weight: FontWeight(weight as f32),
        features: FontFeatures(Arc::new(vec![("tnum".into(), 1)])),
        ..font(".SystemUIFont")
    }
}

/// The width of `text` in [`digits`] at `size`.
pub fn text_width(text: &str, size: f32, weight: u16, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: digits(weight),
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(SharedString::from(text.to_owned()), px(size), &[run])
            .width(),
    )
}

fn paint_label(label: &Label, window: &mut Window, cx: &mut App) {
    let b = bounds(label.bounds);
    if let Some(ground) = label.ground {
        window.paint_quad(fill(b, rgba(ground, 1.)));
    }
    if label.text.is_empty() {
        return;
    }
    let run = TextRun {
        len: label.text.len(),
        font: digits(label.weight),
        color: gpui::rgb_to_hsla(rgba(label.color, 1.)),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let line = window
        .text_system()
        .shape_line(SharedString::from(label.text.clone()), px(label.size), &[run]);
    let _ = line.paint(b.origin, b.size.height, TextAlign::Left, None, window, cx);
}

/// v1's playhead pin, `d` square with its top-left at `x`, `y`: a flat
/// top, straight sides down to its shoulders, then a point at the bottom
/// centre.
fn pin(x: f32, y: f32, d: f32) -> Option<Path<Pixels>> {
    let shoulder = d * (6. / 11.);
    let mut path = PathBuilder::fill();
    path.move_to(point(px(x), px(y)));
    path.line_to(point(px(x + d), px(y)));
    path.line_to(point(px(x + d), px(y + shoulder)));
    path.line_to(point(px(x + d / 2.), px(y + d)));
    path.line_to(point(px(x), px(y + shoulder)));
    path.close();
    path.build().ok()
}

/// `image` fitted into the viewer's `frame` (its aspect kept), inside the
/// viewer's `slot` (window points).
pub fn paint_placeholder(image: &Arc<RenderImage>, frame: [f32; 4], slot: [f32; 4], window: &mut Window) {
    let size = image.size(0);
    let (iw, ih) = (size.width.0 as f32, size.height.0 as f32);
    if iw <= 0. || ih <= 0. {
        return;
    }
    let [x, y, w, h] = frame;
    let fit = (w / iw).min(h / ih);
    let (dw, dh) = (iw * fit, ih * fit);
    let at = bounds([x + (w - dw) / 2., y + (h - dh) / 2., dw, dh]);
    window.with_content_mask(Some(ContentMask { bounds: bounds(slot), ..Default::default() }), |window| {
        let _ = window.paint_image(at, at, Corners::default(), 0., image.clone(), 0, false);
    });
}

/// A `width` outline just outside the composition `frame`, inside the
/// viewer's `slot` (window points).
pub fn paint_outline(frame: [f32; 4], slot: [f32; 4], color: u32, width: f32, window: &mut Window) {
    let [x, y, w, h] = frame;
    window.with_content_mask(Some(ContentMask { bounds: bounds(slot), ..Default::default() }), |window| {
        window.paint_quad(PaintQuad {
            border_widths: Edges::all(px(width)),
            border_color: rgba(color, 1.).into(),
            ..PaintQuad::new(bounds([x - width, y - width, w + 2. * width, h + 2. * width]))
        });
    });
}

/// Paints `t` (window points), over whatever is under it.
pub fn paint(t: &Transport, window: &mut Window, cx: &mut App) {
    if let Some(head) = &t.head {
        if let Some(trail) = &head.trail {
            let (from, to) = (rgba(head.color, 0.), rgba(head.color, trail.alpha));
            let (a, b) = if trail.rightward { (from, to) } else { (to, from) };
            window.paint_quad(fill(
                bounds(trail.bounds),
                linear_gradient(90., linear_color_stop(a, 0.), linear_color_stop(b, 1.)),
            ));
        }
        let tall = head.bottom - head.top;
        // The halo: the panel's ink a radius each side, so the line reads
        // over strips of any hue (the CALayer's shadow).
        if head.halo_alpha > 0. && head.halo_radius > 0. {
            let r = head.halo_radius;
            window.paint_quad(rounded(
                fill(
                    bounds([head.x - head.width / 2. - r, head.top, head.width + 2. * r, tall]),
                    rgba(head.halo, head.halo_alpha * 0.6),
                ),
                r,
            ));
        }
        window.paint_quad(fill(
            bounds([head.x - head.width / 2., head.top, head.width, tall]),
            rgba(head.color, 1.),
        ));
        if let Some(path) = pin(head.x - head.pin / 2., head.top - head.pin + 1., head.pin) {
            window.paint_path(path, rgba(head.color, 1.));
        }
    }
    for mark in &t.marks {
        window.paint_quad(rounded(
            fill(bounds([mark.x - 3., mark.y - 3., 6., 6.]), rgba(mark.color, 1.)),
            3.,
        ));
        if let Some(label) = &mark.label {
            paint_label(label, window, cx);
        }
    }
    if let Some(skim) = &t.skimmer {
        paint_skim(skim, window, cx);
    }
    for label in [&t.timecode, &t.viewer_time].into_iter().flatten() {
        paint_label(label, window, cx);
    }
}

/// As the panel's chip was: the text's line (GPUI's default leading), half
/// a gap each side, a hairline border.
fn paint_skim(s: &Skim, window: &mut Window, cx: &mut App) {
    let b = s.border;
    window.paint_quad(fill(
        bounds([s.x - b / 2., s.top, b, (s.bottom - s.top).max(0.)]),
        rgba(s.text, 0x99 as f32 / 255.),
    ));
    let width = text_width(&s.code, s.size, 400, window).ceil();
    let line_tall = (s.size * 1.618).round();
    let text_tall = (s.size * 1.2).ceil();
    let chip = [s.x + 2. * b, s.top + b, width + s.gap + 2. * b, line_tall + 2. * b];
    window.paint_quad(PaintQuad {
        border_widths: Edges::all(px(b)),
        border_color: rgba(s.separator, 1.).into(),
        ..rounded(fill(bounds(chip), rgba(s.floating, 1.)), s.radius)
    });
    paint_label(
        &Label {
            text: s.code.clone(),
            bounds: [
                chip[0] + b + s.gap / 2.,
                chip[1] + b + (line_tall - text_tall) / 2.,
                width,
                text_tall,
            ],
            size: s.size,
            weight: 400,
            color: s.text,
            ground: None,
        },
        window,
        cx,
    );
}
