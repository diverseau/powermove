//! The timeline playhead on Windows, as macOS's CALayers draw it: pm-design's
//! `playhead` (the accent hairline with a `panel` halo, under a pin resting
//! on the foot of the ruler), plus a motion trail whose width follows the
//! head's measured speed through a critically damped spring (v1's
//! playhead), and the Value Graph's readouts on the head. It sets what the
//! shell's transport overlay draws (`pm_shell::transport`), in window
//! points, y down.
use pm_shell::transport::{Head, Label, Mark, Skim, Trail as TrailShape};
use std::time::Instant;

/// v1's trail: width per point/second of head speed, spring response (s),
/// widest trail (pt) and its opacity at the head.
const TRAIL_GAIN: f64 = 0.3;
const TRAIL_RESPONSE: f64 = 0.15;
const TRAIL_MAX: f64 = 150.;
const TRAIL_ALPHA: f32 = 0.22;

/// The trail's width (pt, signed by direction) as a critically damped spring
/// toward the head's measured speed. Closed form, so uneven ticks stay stable.
#[derive(Default)]
struct Trail {
    at: Option<(f64, Instant)>,
    width: f64,
    velocity: f64,
}
impl Trail {
    fn step(&mut self, x: f64, now: Instant) -> f64 {
        let Some((last, then)) = self.at.replace((x, now)) else {
            return 0.;
        };
        let dt = now.duration_since(then).as_secs_f64().min(0.25);
        if dt <= 0. {
            return self.width;
        }
        let target = (TRAIL_GAIN * (x - last) / dt).clamp(-TRAIL_MAX, TRAIL_MAX);
        let omega = 2. / TRAIL_RESPONSE;
        let decay = (-omega * dt).exp();
        let error = self.width - target;
        let b = self.velocity + omega * error;
        self.width = target + (error + b * dt) * decay;
        self.velocity = (self.velocity - omega * b * dt) * decay;
        if self.width.abs() < 0.5 && target.abs() < 0.5 {
            (self.width, self.velocity) = (0., 0.);
        }
        self.width
    }
    fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Default)]
pub struct Playhead {
    spring: Trail,
    head: Option<Head>,
    marks: Vec<Mark>,
}
impl Playhead {
    pub fn new() -> Self {
        Self::default()
    }
    /// Place the line (`line` pt wide, `tall` pt up from `foot`, window y,
    /// at `x`) and the trail over the tracks below the ruler, right of
    /// `tracks_left`. The trail's speed is `travel`, the head's time in
    /// points (seconds × zoom), as v1: scrolling the view is not the head
    /// moving.
    #[allow(clippy::too_many_arguments)]
    pub fn place(
        &mut self,
        x: f64,
        travel: f64,
        tracks_left: f64,
        foot: f64,
        line: f64,
        tall: f64,
        ruler: f64,
        moving: bool,
        t: &pm_design::Tokens,
    ) {
        // As the paused timeline: the pin's point rests `head_foot` above
        // the foot of the ruler and the line starts just inside the pin.
        let p = t.playhead();
        let (d, head_foot) = (p.head as f64, p.head_foot as f64);
        let above = (ruler - head_foot - 1.).clamp(0., tall);
        let line_tall = tall - above;
        let width = if moving && !t.accessibility.reduce_motion {
            self.spring.step(travel, Instant::now())
        } else {
            self.spring.reset();
            0.
        };
        let span = width.abs();
        let trail = (span >= 0.5)
            .then(|| {
                // The glow stays over the tracks, never across the layer names.
                let left = if width > 0. { x - span } else { x };
                let (left, span) = (left.max(tracks_left), span - (tracks_left - left).max(0.));
                let high = (tall - ruler).max(0.);
                (span >= 0.5).then(|| TrailShape {
                    bounds: [left as f32, (foot - high) as f32, span as f32, high as f32],
                    rightward: width > 0.,
                    alpha: TRAIL_ALPHA,
                })
            })
            .flatten();
        self.head = Some(Head {
            x: x as f32,
            top: (foot - line_tall) as f32,
            bottom: foot as f32,
            width: line as f32,
            pin: d as f32,
            color: p.color,
            halo: p.halo.0,
            halo_alpha: p.halo.1 as f32,
            halo_radius: t.metrics.border,
            trail,
        });
    }
    /// The Value Graph's readouts on the head (v1 drawGraphTime): a 6 pt dot
    /// on each curve in its ink and its value right of the head, in the
    /// smallest type with tabular digits (`marks` in window points).
    pub fn marks(&mut self, marks: &[pm_panel_timeline::graph_render::Mark], t: &pm_design::Tokens) {
        let size = t.typography.minimum;
        let tall = (size * t.typography.dense_leading).ceil();
        self.marks = marks
            .iter()
            .map(|m| Mark {
                x: m.x as f32,
                y: m.y as f32,
                color: m.color,
                // The line box's top sits an ascent above the baseline.
                label: m.label.map(|baseline| Label {
                    text: m.text.clone(),
                    bounds: [m.x as f32 + 7., baseline as f32 - size, 120., tall],
                    size,
                    weight: 500,
                    color: m.color,
                    ground: None,
                }),
            })
            .collect();
    }
    /// Scrolled out of the tracks: the line goes, its trail and readouts
    /// with it.
    pub fn hide(&mut self) {
        self.head = None;
        self.spring.reset();
        self.marks.clear();
    }
    /// What the overlay draws of the head now.
    pub fn shown(&self) -> (Option<Head>, Vec<Mark>) {
        (self.head.clone(), self.marks.clone())
    }
}

/// The timeline's skimmer, as the head: a hairline of text ink down the
/// ruler and tracks and its timecode in a chip on the ruler.
#[derive(Default)]
pub struct Skimmer(Option<Skim>);
impl Skimmer {
    pub fn new() -> Self {
        Self::default()
    }
    /// Places it at `x` over a timeline body from `top` to `bottom` (window
    /// points, y down).
    pub fn place(&mut self, x: f64, top: f64, bottom: f64, code: &str, t: &pm_design::Tokens) {
        let m = t.metrics;
        self.0 = Some(Skim {
            x: x as f32,
            top: top as f32,
            bottom: bottom as f32,
            code: code.to_owned(),
            size: t.typography.minimum,
            border: m.border,
            gap: m.gap,
            radius: m.control_radius,
            text: t.colors.text,
            floating: t.colors.floating,
            separator: t.colors.separator,
        });
    }
    pub fn hide(&mut self) {
        self.0 = None;
    }
    pub fn shown(&self) -> Option<Skim> {
        self.0.clone()
    }
}
