//! The viewer's on-canvas outline and handles on Windows, drawn by the
//! shell under the workspace in the viewer's slot (`pm_shell::transport`'s
//! gizmo) as macOS draws them in shape layers over the picture: set on the
//! main thread whenever the gizmo changes, so a drag's box follows the
//! pointer at the pointer's pace however long the engine takes to draw the
//! picture under it. Guides and safe areas stay in the engine's overlay.
use pm_engine_service::OverlayLine;
use pm_shell::transport::{GizmoDraw, GizmoShape};

/// Where the lines go: the composition's rectangle in the viewer view's
/// coordinates (points, top-left origin), and that view's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The composition's top-left corner and size in the viewer view (pt).
    pub origin: [f64; 2],
    pub size: [f64; 2],
    /// The viewer view's size (pt).
    pub view: [f64; 2],
}

/// What a mark is: a square or a circle `size` points across, or a stroke
/// to another place in the composition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Square,
    Circle,
    /// A stroke to here (the composition's unit square), `width` points wide.
    To([f32; 2]),
    /// A solid arrow tip at `at`, `size` points long, pointing along this
    /// direction on screen (x right, y down): a 3D Move axis's tip.
    Arrow([f32; 2]),
}
/// A mark of the gizmo that keeps its size on screen whatever the zoom
/// (viewer-chrome.md): a handle, the rotation knob, the anchor's rings, the
/// box's keyline. `at` is in the composition's unit square, as lines are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub shape: Shape,
    pub at: [f32; 2],
    /// Across (a square's side, a circle's diameter), in points.
    pub size: f32,
    pub fill: Option<[f32; 4]>,
    pub stroke: Option<[f32; 4]>,
    pub width: f32,
    /// Drawn under the lines (a keyline), else over them.
    pub under: bool,
}

/// An extended-linear colour as sRGB, straight alpha (the shell draws
/// sRGB; macOS's layers take extended linear Display P3).
fn srgb(c: [f32; 4]) -> [f32; 4] {
    let encode = |v: f32| {
        let v = v.clamp(0., 1.);
        if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1. / 2.4) - 0.055 }
    };
    [encode(c[0]), encode(c[1]), encode(c[2]), c[3]]
}

/// What the gizmo draws, bottom to top: keylines under the lines, the lines
/// (1 pt, grouped by colour), then the marks over them, in the viewer
/// view's points (y down).
pub fn drawing(lines: &[OverlayLine], marks: &[Mark], at: Placement) -> Vec<GizmoShape> {
    let mut shapes: Vec<GizmoShape> = vec![];
    let mut push = |fill: Option<[f32; 4]>, stroke: Option<[f32; 4]>, width: f32, draw: GizmoDraw| {
        let (fill, stroke) = (fill.map(srgb), stroke.map(srgb));
        match shapes.iter_mut().find(|s| s.fill == fill && s.stroke == stroke && s.width == width) {
            Some(shape) => shape.draws.push(draw),
            None => shapes.push(GizmoShape { fill, stroke, width, draws: vec![draw] }),
        }
    };
    let place = |p: [f32; 2]| {
        (
            (at.origin[0] + f64::from(p[0]) * at.size[0]) as f32,
            (at.origin[1] + f64::from(p[1]) * at.size[1]) as f32,
        )
    };
    let mut add = |under: bool, push: &mut dyn FnMut(Option<[f32; 4]>, Option<[f32; 4]>, f32, GizmoDraw)| {
        for mark in marks.iter().filter(|m| m.under == under) {
            let (x, y) = place(mark.at);
            if !(x.is_finite() && y.is_finite()) {
                continue;
            }
            let half = mark.size / 2.;
            let rect = [x - half, y - half, mark.size, mark.size];
            let draw = match mark.shape {
                Shape::Square => GizmoDraw::Rect(rect),
                Shape::Circle => GizmoDraw::Ellipse(rect),
                Shape::To(to) => {
                    let (x1, y1) = place(to);
                    if !(x1.is_finite() && y1.is_finite()) {
                        continue;
                    }
                    GizmoDraw::Line([x, y, x1, y1])
                }
                Shape::Arrow([dx, dy]) => {
                    let l = dx.hypot(dy);
                    if !(l > 0. && l.is_finite()) {
                        continue;
                    }
                    let (ux, uy) = (dx / l, dy / l);
                    let s = mark.size;
                    let (bx, by) = (x - ux * s, y - uy * s);
                    let (px, py) = (-uy * half, ux * half);
                    GizmoDraw::Triangle([x, y, bx + px, by + py, bx - px, by - py])
                }
            };
            push(mark.fill, mark.stroke, mark.width, draw);
        }
    };
    add(true, &mut push);
    for line in lines {
        let (a, b) = (place([line.ends[0], line.ends[1]]), place([line.ends[2], line.ends[3]]));
        if [a.0, a.1, b.0, b.1].iter().all(|v| v.is_finite()) {
            push(None, Some(line.color), 1., GizmoDraw::Line([a.0, a.1, b.0, b.1]));
        }
    }
    add(false, &mut push);
    shapes
}

/// The gizmo the shell draws for an editor window.
pub struct GizmoLayer;
impl GizmoLayer {
    pub fn set(&mut self, host: &pm_shell::Host, lines: &[OverlayLine], marks: &[Mark], at: Placement) {
        host.set_gizmo(drawing(lines, marks, at));
    }
    pub fn clear(&mut self, host: &pm_shell::Host) {
        host.set_gizmo(vec![]);
    }
}
