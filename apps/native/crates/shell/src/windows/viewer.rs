//! The viewer's slot on Windows: a composition layer under the window's
//! GPUI content (`gpui_windows::composition_layers`), placed each frame
//! where the viewer's slot was laid out, zoomed and panned as macOS places
//! its CAMetalLayer. The engine presents to the layer's visual; the slot
//! sets the size its frames are drawn at and the crop of a canvas larger
//! than the slot.
use crate::native_model::zoom_limit;
use gpui_windows::composition_layers::ContentLayer;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// The viewer layer's frame in a `slot` points wide and high, for a canvas
/// zoomed to `canvas` points, centred on the slot and moved by `pan` (points,
/// y down), as `[x, y, width, height]` in the slot (y down), plus, when part
/// of the canvas lies outside the slot, the drawable's window onto the whole
/// canvas in device pixels: `[x, y, canvas width, canvas height]` (macOS's
/// `viewer_window`).
pub fn viewer_window(
    slot: [f64; 2],
    canvas: [f64; 2],
    scale: f64,
    pan: [f64; 2],
) -> ([f64; 4], Option<[u32; 4]>) {
    let start = [
        (slot[0] - canvas[0]) / 2. + pan[0],
        (slot[1] - canvas[1]) / 2. + pan[1],
    ];
    // A canvas panned wholly out keeps a sliver at its nearest edge (the
    // slot clips it), so the window is never empty.
    let span = |axis: usize| {
        let (lo, hi) = (start[axis], start[axis] + canvas[axis]);
        let (mut a, mut b) = (0f64.clamp(lo, hi), slot[axis].clamp(lo, hi));
        let least = canvas[axis].min(1.);
        if b - a < least {
            if a + least <= hi {
                b = a + least;
            } else {
                a = b - least;
            }
        }
        (a, b)
    };
    let ((x0, x1), (y0, y1)) = (span(0), span(1));
    let frame = [x0, y0, x1 - x0, y1 - y0];
    const FIT_EPSILON: f64 = 1e-6;
    if x0 <= start[0] + FIT_EPSILON
        && y0 <= start[1] + FIT_EPSILON
        && (x1 - x0 - canvas[0]).abs() <= FIT_EPSILON
        && (y1 - y0 - canvas[1]).abs() <= FIT_EPSILON
    {
        return (frame, None);
    }
    let px = |v: f64| (v * scale).round().max(1.) as u32;
    let (cw, ch) = (px(canvas[0]), px(canvas[1]));
    let (w, h) = (px(x1 - x0).min(cw), px(y1 - y0).min(ch));
    let at = |v: f64, room: u32| ((v * scale + 1e-6).floor().max(0.) as u32).min(room);
    (
        frame,
        Some([at(x0 - start[0], cw - w), at(y0 - start[1], ch - h), cw, ch]),
    )
}

/// The canvas a viewer slot `r` shows (points) and its pan, for the
/// document's `dimensions` at `zoom` (fitted when none), capped at what the
/// display can show.
pub fn slot_canvas(
    slot: [f64; 2],
    transform: Option<([f64; 2], Option<f64>, [f64; 2])>,
    scale: f64,
) -> ([f64; 2], [f64; 2]) {
    match transform {
        Some((dimensions, zoom, pan)) => {
            let fit = (slot[0] / dimensions[0]).min(slot[1] / dimensions[1]);
            let zoom = zoom.unwrap_or(fit).min(zoom_limit(dimensions, scale));
            ([dimensions[0] * zoom, dimensions[1] * zoom], pan)
        }
        None => (slot, [0., 0.]),
    }
}

/// Where the viewer's layer last stood: its frame in client pixels and its
/// drawable size.
type Placed = ([f32; 4], (u32, u32));

/// An editor window's viewer layer and its placement.
#[derive(Default)]
pub struct ViewerSlot {
    layer: RefCell<Option<ContentLayer>>,
    pub transform: Cell<Option<([f64; 2], Option<f64>, [f64; 2])>>,
    /// Hears the drawable size the layer takes, and each new crop (the
    /// app's viewer layer).
    sized: RefCell<Option<Rc<dyn Fn(u32, u32)>>>,
    placed: Cell<Option<Placed>>,
    pub scale: Cell<f64>,
}

impl ViewerSlot {
    /// The layer's composition visual and device (borrowed COM pointers)
    /// and its identity, made on first ask and again when the window's tree
    /// was made again (a lost device).
    pub fn visual(&self, hwnd: isize) -> Option<(*mut core::ffi::c_void, *mut core::ffi::c_void, usize)> {
        let mut layer = self.layer.borrow_mut();
        if layer.as_ref().is_none_or(|l| !l.is_current()) {
            *layer = ContentLayer::below_content(hwnd);
            self.placed.set(None);
        }
        layer
            .as_ref()
            .map(|l| (l.visual_ptr(), l.device_ptr(), l.visual_ptr() as usize))
    }
    /// A fresh layer in place of the current one (a closed document leaves
    /// no drawables behind).
    pub fn renew(&self, hwnd: isize) {
        self.layer.borrow_mut().take();
        let _ = self.visual(hwnd);
    }
    /// The layer's frame in window points, as last placed.
    pub fn frame(&self) -> Option<[f32; 4]> {
        let scale = self.scale.get() as f32;
        let (p, _) = self.placed.get()?;
        (scale > 0.).then(|| [p[0] / scale, p[1] / scale, p[2] / scale, p[3] / scale])
    }
    pub fn on_sized(&self, f: Rc<dyn Fn(u32, u32)>) {
        *self.sized.borrow_mut() = Some(f);
        self.placed.set(None);
    }
    /// Places the layer in the slot `rect` (window points, top-left) at
    /// `scale`, or hides it when there is no slot; `crop` hears the
    /// drawable's window onto a canvas larger than the slot.
    pub fn place(
        &self,
        rect: Option<crate::layout::Rect>,
        scale: f64,
        crop: &Cell<Option<[u32; 4]>>,
    ) {
        self.scale.set(scale);
        let layer = self.layer.borrow();
        let Some(layer) = layer.as_ref() else {
            return;
        };
        let Some(r) = rect else {
            if self.placed.take().is_some() {
                layer.hide();
                layer.commit();
            }
            return;
        };
        let slot = [r.w as f64, r.h as f64];
        let (canvas, pan) = slot_canvas(slot, self.transform.get(), scale);
        let (frame, window) = viewer_window(slot, canvas, scale, pan);
        let pixels = [
            ((r.x as f64 + frame[0]) * scale) as f32,
            ((r.y as f64 + frame[1]) * scale) as f32,
            (frame[2] * scale) as f32,
            (frame[3] * scale) as f32,
        ];
        let drawable = (
            (frame[2] * scale).round().max(1.) as u32,
            (frame[3] * scale).round().max(1.) as u32,
        );
        let placed = (pixels, drawable);
        let last = self.placed.replace(Some(placed));
        if last == Some(placed) {
            return;
        }
        // The crop first: the app hears the size (and a new crop) after.
        let cropped = crop.replace(window) != window;
        layer.set_frame(pixels[0], pixels[1], pixels[2], pixels[3]);
        layer.commit();
        if (cropped || last.is_none_or(|(_, size)| size != drawable))
            && let Some(sized) = self.sized.borrow().clone()
        {
            sized(drawable.0, drawable.1);
        }
    }
}
