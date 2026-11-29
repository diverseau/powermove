//! The macOS controls drawn by GPUI on Windows: push buttons, checkboxes,
//! radio buttons, switches, segmented controls, sliders, pop-ups, search
//! and text fields and colour wells, in AppKit's shapes and sizes, with the
//! AppKit-hosting `NativeControl`'s API and the values it sends.
use crate::text::{TextEvent, TextField, TextKind};
use gpui::{prelude::*, *};
use serde_json::{Value, json};
use std::rc::Rc;

pub(crate) const SEGMENT_MENU_INDICATOR: f64 = 12.;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Popup,
    /// A kit pop-up bezel whose searchable menu is supplied by its panel.
    PopupTrigger,
    Checkbox,
    /// One radio button; its group is the caller's.
    Radio,
    Switch,
    Push,
    /// `options` are the segments; the value is the selected index.
    Segmented,
    /// A slider. Its one option is its range (`{"min","max","step","log"}`).
    Slider,
    /// A search field: `label` is its placeholder, the value its text.
    Search,
    /// A plain one-line field.
    Text,
    /// A colour well: the value is `#rrggbb`.
    Well,
}
/// A slider's value range. A logarithmic one moves its track in ln(value).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub log: bool,
}
impl Range {
    /// From the slider's single option (`{"min","max","step","log"}`).
    pub fn of(options: &[Value]) -> Self {
        let o = options.first().cloned().unwrap_or(Value::Null);
        let n = |k: &str, d: f64| o[k].as_f64().filter(|v| v.is_finite()).unwrap_or(d);
        let (min, max) = (n("min", 0.), n("max", 1.));
        let log = o["log"] == true && min > 0. && max > min;
        Self {
            min,
            max: max.max(min),
            step: n("step", 0.).max(0.),
            log,
        }
    }
    fn position(self, value: f64) -> f64 {
        let v = value.clamp(self.min, self.max);
        if self.log { v.ln() } else { v }
    }
    fn value(self, position: f64) -> f64 {
        let v = if self.log { position.exp() } else { position };
        let v = if self.step > 0. {
            (v / self.step).round() * self.step
        } else {
            let digits = 2 - v.abs().max(1e-9).log10().floor() as i32;
            let scale = 10f64.powi(digits.max(0));
            (v * scale).round() / scale
        };
        v.clamp(self.min, self.max)
    }
    /// The track's fraction (0–1) for `value`.
    fn fraction(self, value: f64) -> f64 {
        let (lo, hi) = (self.position(self.min), self.position(self.max));
        if hi <= lo {
            0.
        } else {
            (self.position(value) - lo) / (hi - lo)
        }
    }
    fn at_fraction(self, fraction: f64) -> f64 {
        let (lo, hi) = (self.position(self.min), self.position(self.max));
        self.value(lo + fraction.clamp(0., 1.) * (hi - lo))
    }
    fn nudge(self, value: f64, up: bool) -> f64 {
        let sign = if up { 1. } else { -1. };
        if self.log {
            let span = (self.max.ln() - self.min.ln()) / 20.;
            return self
                .value((self.position(value) + sign * span).clamp(self.min.ln(), self.max.ln()));
        }
        let step = if self.step > 0. {
            self.step
        } else {
            (self.max - self.min) / 20.
        };
        self.value((value + sign * step).clamp(self.min, self.max))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct BuildSnapshot {
    pub revision: Option<u64>,
    pub ready: Option<f32>,
    /// A row filters its label and snapshot together; standalone controls filter here.
    pub filter: Option<Filter>,
}
/// Shared boundary for live GPUI content and build snapshots.
pub(crate) fn reveal_paint(build: Option<BuildSnapshot>) -> (Vec<Filter>, f32) {
    let filters = build
        .and_then(|b| b.filter)
        .filter(|f| !f.is_identity())
        .into_iter()
        .collect();
    let alpha = if build.is_some_and(|b| b.revision.is_none() && b.ready.is_none()) {
        0.
    } else {
        1.
    };
    (filters, alpha)
}
/// Build snapshots of hosted views: GPUI draws the controls itself on
/// Windows, so there is never a native view to capture.
#[derive(Default)]
pub(crate) struct BuildPixels;
impl BuildPixels {
    pub(crate) fn texture(&self, _revision: Option<u64>) -> Option<std::sync::Arc<RenderImage>> {
        None
    }
    pub(crate) fn captured(&self) -> bool {
        false
    }
    pub(crate) fn attempted(&self, _revision: u64) -> bool {
        true
    }
}

fn row_value(option: &Value) -> &Value {
    option.get("v").unwrap_or(option)
}
fn row_title(option: &Value) -> SharedString {
    option
        .get("label")
        .and_then(Value::as_str)
        .or_else(|| option.as_str())
        .unwrap_or("")
        .to_owned()
        .into()
}

pub struct ControlSpec<'a> {
    pub kind: Kind,
    pub label: &'a str,
    pub identifier: &'a str,
    pub value: &'a Value,
    pub options: Vec<Value>,
    pub disabled: bool,
    pub default: bool,
    pub destructive: bool,
    pub inline: bool,
    pub quiet: bool,
    pub pull: bool,
    pub tint: Option<u32>,
    pub symbol: Option<&'a str>,
    pub glass: bool,
    pub well: bool,
}

/// Lists a pop-up's rows when its menu opens.
pub type RowSource = Rc<dyn Fn() -> Vec<Value>>;

/// The size AppKit draws a control at.
#[derive(Clone, Copy, PartialEq)]
enum Size {
    Small,
    Regular,
    ExtraLarge,
}

pub struct NativeControl {
    kind: Kind,
    tokens: pm_design::Tokens,
    label: SharedString,
    identifier: SharedString,
    value: Value,
    options: Vec<Value>,
    disabled: bool,
    default: bool,
    destructive: bool,
    inline: bool,
    quiet: bool,
    pull: bool,
    tint: Option<u32>,
    symbol: Option<SharedString>,
    glass: bool,
    well: bool,
    build: Option<BuildSnapshot>,
    width: f32,
    height: f32,
    least: f32,
    /// Fills a slot that may be narrower than `width`.
    pub fill: bool,
    stretch: bool,
    size: Size,
    /// A pop-up's own title, shown instead of its selected row.
    display: Option<SharedString>,
    rows: Option<RowSource>,
    menu_open: bool,
    /// The menu this control drew open (a pop-up's rows).
    menu_shown: bool,
    busy: bool,
    borderless: bool,
    header_well: bool,
    /// A slider's value while it is dragged: sent when the button releases.
    dragging: Option<f64>,
    host_revision: Option<u64>,
    host_set: Option<String>,
    /// Where the slider was last laid out, for the pointer's place on it.
    slider_bounds: Option<Bounds<Pixels>>,
    focus: FocusHandle,
    focus_pending: bool,
    field: Option<Entity<TextField>>,
    /// How opaque the control draws (a code field drawn by its view is 0).
    pub alpha: f32,
    leading_image: Option<std::sync::Arc<RenderImage>>,
    /// Keys the panel forwards (`key`), handled on the control's own turn.
    keys: async_channel::Sender<String>,
    /// Set by `&self` calls, applied at the next render.
    pending_clear: std::cell::Cell<bool>,
    pending_focus: std::cell::Cell<bool>,
    pending_placeholder: std::cell::RefCell<Option<String>>,
    /// Whether the control had the keyboard at its last render.
    had_focus: std::cell::Cell<bool>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<Value> for NativeControl {}

impl NativeControl {
    pub fn new(
        spec: ControlSpec<'_>,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ControlSpec {
            kind,
            label,
            identifier,
            value,
            options,
            disabled,
            default,
            destructive,
            inline,
            quiet,
            pull,
            tint,
            symbol,
            glass,
            well,
        } = spec;
        let m = t.metrics;
        let mut subscriptions = vec![];
        let (keys, typed) = async_channel::unbounded::<String>();
        cx.spawn(async move |this, cx| {
            while let Ok(key) = typed.recv().await {
                if this.update(cx, |this, cx| this.key_now(&key, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let field = matches!(kind, Kind::Search | Kind::Text).then(|| {
            let text = value.as_str().unwrap_or("");
            let field = cx.new(|cx| {
                let mut f = TextField::new(TextKind::Primary, label, text, t.clone(), window, cx);
                f.set_placeholder(label);
                f.set_bare(true);
                f.set_escape_cancels(kind == Kind::Search);
                f
            });
            let digits = symbol == Some("code");
            subscriptions.push(cx.subscribe(&field, move |this, field, event: &TextEvent, cx| {
                match event {
                    TextEvent::Changed(text) => {
                        let text = if digits {
                            let kept: String =
                                text.chars().filter(char::is_ascii_digit).take(6).collect();
                            if &kept != text {
                                field.update(cx, |f, cx| f.replace_text(&kept, cx));
                            }
                            kept
                        } else {
                            text.clone()
                        };
                        this.value = json!(text);
                        cx.emit(json!(text));
                    }
                    TextEvent::Committed(_) if this.kind == Kind::Text => {
                        cx.emit(json!({"key": "Enter"}));
                    }
                    TextEvent::Cancelled => {
                        this.value = json!("");
                        field.update(cx, |f, cx| f.replace_text("", cx));
                        cx.emit(json!(""));
                        cx.emit(json!({"key": "Escape"}));
                    }
                    TextEvent::Key("tab" | "backtab") => cx.emit(json!({"key": "Tab"})),
                    _ => {}
                }
            }));
            field
        });
        let label_width = |text: &str| text.chars().count() as f32 * t.typography.body * 0.56;
        let width = match kind {
            Kind::Popup | Kind::PopupTrigger if !inline => m.value_column,
            Kind::Popup | Kind::PopupTrigger => label_width(label) + 2. * m.gap + 12.,
            Kind::Slider | Kind::Search | Kind::Text => m.value_column,
            Kind::Push => (label_width(label) + 2. * 10.
                + if symbol.is_some() { 20. } else { 0. })
            .max(m.hit),
            Kind::Checkbox | Kind::Radio => (label_width(label) + 22.).max(m.hit),
            Kind::Switch => 38f32.max(m.hit),
            Kind::Segmented => {
                options
                    .iter()
                    .map(|o| label_width(&row_title(o)) + 2. * 10.)
                    .sum::<f32>()
                    .max(m.hit)
            }
            Kind::Well => 44.,
        };
        let height = if well { m.field } else { m.control };
        Self {
            kind,
            tokens: t.clone(),
            label: label.to_owned().into(),
            identifier: identifier.to_owned().into(),
            value: value.clone(),
            options,
            disabled,
            default,
            destructive,
            inline,
            quiet,
            pull,
            tint,
            symbol: symbol.map(|s| s.to_owned().into()),
            glass,
            well,
            build: None,
            width,
            height,
            least: if matches!(kind, Kind::Popup | Kind::PopupTrigger) && !inline {
                m.value_column
            } else {
                0.
            },
            fill: matches!(kind, Kind::Search | Kind::Text),
            stretch: well && matches!(kind, Kind::Popup | Kind::PopupTrigger),
            size: Size::Regular,
            display: None,
            rows: None,
            menu_open: false,
            menu_shown: false,
            busy: false,
            borderless: false,
            header_well: false,
            dragging: None,
            host_revision: None,
            host_set: None,
            slider_bounds: None,
            focus: cx.focus_handle().tab_stop(true),
            focus_pending: false,
            field,
            alpha: 1.,
            leading_image: None,
            keys,
            pending_clear: Default::default(),
            pending_focus: Default::default(),
            pending_placeholder: Default::default(),
            had_focus: Default::default(),
            _subscriptions: subscriptions,
        }
    }
    pub fn set_build_snapshot(&mut self, build: Option<BuildSnapshot>) -> bool {
        let build = build.filter(|b| b.ready.unwrap_or(0.) < 1.);
        if self.build == build {
            return false;
        }
        self.build = build;
        true
    }
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    pub fn width(&self) -> f32 {
        self.width
    }
    pub fn height(&self) -> f32 {
        self.height
    }
    /// Puts the keyboard in a field, with its text selected.
    pub fn focus(&self) {
        self.pending_focus.set(true);
    }
    pub fn set_tab_index(&mut self, index: isize) {
        self.focus = self.focus.clone().tab_stop(index >= 0).tab_index(index.max(0));
    }
    /// A search field the height of the kit's header buttons.
    pub fn header_search(
        label: &str,
        id: &str,
        value: &str,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut control = Self::new(
            ControlSpec {
                kind: Kind::Search,
                label,
                identifier: id,
                value: &Value::String(value.to_owned()),
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: Some("⌘F"),
                glass: false,
                well: false,
            },
            t,
            window,
            cx,
        );
        control.size = Size::ExtraLarge;
        control.height = t.metrics.control + 4.;
        control
    }
    pub fn use_header_well(&mut self) {
        self.header_well = true;
        self.borderless = true;
    }
    /// A text the view's host set replaces the field's text even while it
    /// is typed in, once per revision.
    pub fn host_text(&mut self, text: &str, revision: u64) {
        if self.host_revision.replace(revision) != Some(revision) {
            self.host_set = Some(text.to_owned());
        }
    }
    pub fn clear_search(&self) {
        self.pending_clear.set(true);
    }
    pub fn focus_on_paint(&mut self) {
        self.focus_pending = true;
    }
    pub fn set_height(&mut self, height: f32) {
        self.height = height;
    }
    pub fn borderless(&mut self) {
        self.borderless = true;
    }
    pub fn describe(&self, _label: &str) {}
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }
    pub fn placeholder(&self, text: &str) {
        *self.pending_placeholder.borrow_mut() = Some(text.to_owned());
    }
    pub fn is_popup(&self) -> bool {
        self.kind == Kind::Popup
    }
    pub fn is_search(&self) -> bool {
        self.kind == Kind::Search
    }
    pub fn prominent(&mut self, width: f32) {
        if self.kind == Kind::Push {
            self.size = Size::ExtraLarge;
            self.height = self.tokens.metrics.control + 12.;
            self.width = width;
        }
    }
    pub fn small(&mut self) {
        if self.kind == Kind::Push {
            self.size = Size::Small;
            self.height = (self.tokens.metrics.control - 6.).max(18.);
            self.width = self.label.chars().count() as f32 * self.tokens.typography.body * 0.5
                + 2. * 8.;
        }
    }
    pub fn wide(&mut self, width: f32) {
        if self.kind == Kind::Push {
            self.size = Size::ExtraLarge;
            self.height = self.tokens.metrics.control + 12.;
            self.width = width;
        }
    }
    /// An image before the title (a sign-in provider's mark).
    pub fn set_leading_image(&mut self, image: &std::sync::Arc<RenderImage>) {
        self.leading_image = Some(image.clone());
    }
    pub fn extra_large(&mut self) {
        if self.kind == Kind::Push {
            self.size = Size::ExtraLarge;
            self.height = self.tokens.metrics.control + 12.;
        }
    }
    pub fn stretches(&self) -> bool {
        self.stretch
    }
    pub fn stretch(&mut self) {
        if self.kind == Kind::Segmented {
            self.stretch = true;
        }
    }
    pub fn focused(&self) -> bool {
        self.had_focus.get()
    }
    pub fn keep(&self, _window: &Window) {}
    /// Full Keyboard Access: the panel's focus ring sits on this control and
    /// forwards its keys. Returns whether the key was the control's.
    pub fn key(&self, key: &str) -> bool {
        let takes = !self.disabled
            && match self.kind {
                Kind::Popup => matches!(key, "space" | "enter" | "down" | "up"),
                Kind::Push | Kind::PopupTrigger => matches!(key, "space" | "enter"),
                Kind::Switch | Kind::Checkbox => key == "space",
                Kind::Segmented => matches!(key, "left" | "right"),
                Kind::Slider => matches!(key, "left" | "right" | "up" | "down"),
                _ => false,
            };
        if takes {
            let _ = self.keys.try_send(key.to_owned());
        }
        takes
    }
    fn key_now(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        if self.disabled {
            return false;
        }
        match self.kind {
            Kind::Popup if matches!(key, "space" | "enter" | "down" | "up") => {
                self.menu_shown = true;
                cx.notify();
                true
            }
            Kind::Push | Kind::PopupTrigger if matches!(key, "space" | "enter") => {
                cx.emit(Value::Null);
                true
            }
            Kind::Switch | Kind::Checkbox if key == "space" => {
                self.toggle(cx);
                true
            }
            Kind::Segmented if matches!(key, "left" | "right") => {
                let count = self.options.len() as i64;
                let current = self.value.as_i64().unwrap_or(-1);
                let next = if key == "right" {
                    (current + 1).min(count - 1)
                } else {
                    (current - 1).max(0)
                };
                if next != current && next >= 0 {
                    self.value = json!(next);
                    cx.emit(json!(next));
                    cx.notify();
                }
                true
            }
            Kind::Slider if matches!(key, "left" | "right" | "up" | "down") => {
                let range = Range::of(&self.options);
                let now = self.value.as_f64().unwrap_or(range.min);
                let next = range.nudge(now, matches!(key, "right" | "up"));
                if next != now {
                    self.value = json!(next);
                    cx.emit(json!(next));
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }
    fn toggle(&mut self, cx: &mut Context<Self>) {
        let on = self.value != Value::Bool(true);
        self.value = json!(on);
        cx.emit(json!(on));
        cx.notify();
    }
    pub fn retitle(&mut self, title: &str, cx: &mut Context<Self>) {
        if self.kind != Kind::Push || self.label == title {
            return;
        }
        self.label = title.to_owned().into();
        self.width = (title.chars().count() as f32 * self.tokens.typography.body * 0.56 + 20.)
            .max(self.height);
        cx.notify();
    }
    pub fn popup_width(&mut self, width: Option<f32>, minimum: Option<f32>) {
        if self.kind == Kind::Popup {
            self.width = width
                .unwrap_or(self.width)
                .max(minimum.unwrap_or(0.))
                .max(self.height);
        }
    }
    pub fn menu_open(&mut self, open: bool) {
        self.menu_open = open;
    }
    pub fn display(&mut self, title: Option<&str>) {
        self.display = title.map(|t| t.to_owned().into());
    }
    pub fn fill_rows(&mut self, source: Option<RowSource>) {
        self.rows = source;
    }
    pub fn update(
        &mut self,
        value: &Value,
        options: &[Value],
        disabled: bool,
        cx: &mut Context<Self>,
    ) {
        if self.dragging.is_none() {
            match (&self.field, self.kind) {
                // The field owns its text while the keyboard is in it.
                (Some(field), _) => {
                    let text = value.as_str().unwrap_or("").to_owned();
                    if !field.read(cx).has_keyboard() && field.read(cx).value() != text {
                        field.update(cx, |f, cx| f.replace_text(&text, cx));
                    }
                }
                _ => self.value = value.clone(),
            }
        }
        if self.options.as_slice() != options {
            self.options = options.to_vec();
        }
        self.disabled = disabled;
        cx.notify();
    }

    /// The title a closed pop-up shows.
    fn popup_title(&self) -> SharedString {
        if let Some(title) = &self.display {
            return title.clone();
        }
        if self.pull {
            return self
                .options
                .iter()
                .find(|o| row_value(o) == &self.value)
                .map(row_title)
                .unwrap_or_else(|| self.value.as_str().unwrap_or("").to_owned().into());
        }
        self.options
            .iter()
            .find(|o| row_value(o) == &self.value)
            .map(row_title)
            .unwrap_or_else(|| self.label.clone())
    }
}

/// An ink at `alpha` over the window, as `kit::ink`.
fn ink(rgb: u32, alpha: f32) -> Rgba {
    crate::kit::ink(rgb, alpha)
}

impl NativeControl {
    fn bezel(&self, pressed: bool) -> Div {
        let t = &self.tokens;
        let c = &t.colors;
        let accent = self.tint.or((self.default).then_some(c.accent));
        let radius = match self.size {
            Size::Small => self.height / 2.,
            _ if self.glass => self.height / 2.,
            _ => t.metrics.control_radius,
        };
        let enabled = !self.disabled;
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(t.space.xs))
            .h(px(self.height))
            .rounded(px(radius))
            .when_some(accent.filter(|_| enabled), |d, accent| {
                d.bg(rgb(accent)).text_color(rgb(c.selected_text))
            })
            .when(accent.is_none() || !enabled, |d| {
                d.bg(ink(c.text, if pressed { 0.2 } else { 0.1 }))
                    .text_color(rgb(if self.destructive {
                        0xff453a
                    } else {
                        c.text
                    }))
            })
            .shadow(vec![BoxShadow {
                color: ink(0, 0.12).into(),
                offset: point(px(0.), px(0.5)),
                blur_radius: px(1.),
                spread_radius: px(0.),
                inset: false,
            }])
    }

    fn render_push(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let width = self.width;
        let fill = self.fill;
        self.bezel(false)
            .id(self.identifier.clone())
            .when(!fill, |d| d.w(px(width)))
            .when(fill, |d| d.w_full())
            .px(px(10.))
            .text_size(px(match self.size {
                Size::Small => t.typography.body - 1.,
                Size::Regular => t.typography.body,
                Size::ExtraLarge => t.typography.body + 1.,
            }))
            .when(!self.disabled, |d| {
                d.hover_style(|s| s.opacity(0.92))
                    .active(|s| s.opacity(0.8))
                    .cursor_pointer()
            })
            .when(self.disabled, |d| d.opacity(0.45))
            .children(self.leading_image.clone().map(|image| {
                img(ImageSource::Render(image))
                    .size(px(16.))
                    .flex_none()
            }))
            .children(self.symbol.clone().filter(|_| !self.busy).map(|name| {
                crate::symbol::symbol(
                    &name,
                    t.typography.body + 2.,
                    crate::symbol::Weight::Regular,
                    t.colors.text,
                    window,
                )
            }))
            .child(if self.busy {
                SharedString::from("…")
            } else {
                self.label.clone()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.disabled && !this.busy {
                    cx.emit(Value::Null);
                }
            }))
            .into_any_element()
    }

    fn render_check(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let on = self.value == Value::Bool(true);
        let radio = self.kind == Kind::Radio;
        let side = 14.;
        let mark = div()
            .flex_none()
            .size(px(side))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if radio { side / 2. } else { 3.5 }))
            .when(on, |d| d.bg(rgb(c.accent)))
            .when(!on, |d| {
                d.bg(ink(c.text, 0.08)).border_1().border_color(ink(c.text, 0.25))
            })
            .when(on && radio, |d| {
                d.child(div().size(px(6.)).rounded_full().bg(rgb(0xffffff)))
            })
            .when(on && !radio, |d| {
                d.text_color(rgb(0xffffff))
                    .text_size(px(11.))
                    .child("✓")
            });
        div()
            .id(self.identifier.clone())
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(self.height))
            .text_size(px(t.typography.body))
            .text_color(rgb(c.text))
            .when(self.disabled, |d| d.opacity(0.45))
            .child(mark)
            .when(!self.label.is_empty(), |d| d.child(self.label.clone()))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.disabled {
                    return;
                }
                if this.kind == Kind::Radio {
                    this.value = json!(true);
                    cx.emit(json!(true));
                    cx.notify();
                } else {
                    this.toggle(cx);
                }
            }))
            .into_any_element()
    }

    fn render_switch(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.tokens.colors;
        let on = self.value == Value::Bool(true);
        let (w, h) = (32., 18.);
        let knob = h - 4.;
        div()
            .id(self.identifier.clone())
            .flex()
            .items_center()
            .h(px(self.height))
            .when(self.disabled, |d| d.opacity(0.45))
            .child(
                div()
                    .relative()
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(h / 2.))
                    .bg(if on { rgb(c.accent) } else { ink(c.text, 0.18) })
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .left(px(if on { w - knob - 2. } else { 2. }))
                            .size(px(knob))
                            .rounded_full()
                            .bg(rgb(0xffffff))
                            .shadow(vec![BoxShadow {
                                color: ink(0, 0.3).into(),
                                offset: point(px(0.), px(0.5)),
                                blur_radius: px(1.5),
                                spread_radius: px(0.),
                                inset: false,
                            }]),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.disabled {
                    this.toggle(cx);
                }
            }))
            .into_any_element()
    }

    fn render_segmented(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let selected = self.value.as_i64();
        let height = if self.well {
            t.metrics.field - 2.
        } else {
            self.height
        };
        let radius = if self.glass {
            height / 2.
        } else {
            t.metrics.control_radius
        };
        let inner = t.radius.nested(radius, 2.);
        let mut row = div()
            .id(self.identifier.clone())
            .flex()
            .items_center()
            .h(px(height))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(radius))
            .bg(ink(c.text, 0.08))
            .when(self.stretch || self.fill, |d| d.w_full())
            .when(!(self.stretch || self.fill), |d| d.w(px(self.width)))
            .when(self.disabled, |d| d.opacity(0.45))
            .text_size(px(t.typography.body))
            .text_color(rgb(c.text));
        for (i, option) in self.options.iter().enumerate() {
            let on = selected == Some(i as i64);
            let symbol = option.get("symbol").and_then(Value::as_str);
            let title = row_title(option);
            row = row.child(
                div()
                    .id(i)
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(8.))
                    .rounded(px(inner))
                    .when(on, |d| {
                        d.bg(rgb(c.raised)).shadow(vec![BoxShadow {
                            color: ink(0, 0.15).into(),
                            offset: point(px(0.), px(0.5)),
                            blur_radius: px(1.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                    })
                    .map(|d| match symbol {
                        Some(s) => d.child(crate::symbol::symbol(
                            s,
                            14.,
                            crate::symbol::Weight::Regular,
                            c.text,
                            window,
                        )),
                        None => d.child(title),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.disabled {
                            return;
                        }
                        this.value = json!(i);
                        cx.emit(json!(i));
                        cx.notify();
                    })),
            );
        }
        row.into_any_element()
    }

    fn render_slider(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let range = Range::of(&self.options);
        let value = self
            .dragging
            .unwrap_or_else(|| self.value.as_f64().unwrap_or(range.min));
        let fraction = range.fraction(value) as f32;
        let knob = 18.;
        let entity = cx.entity().downgrade();
        div()
            .id(self.identifier.clone())
            .relative()
            .h(px(self.height))
            .when(self.fill, |d| d.w_full())
            .when(!self.fill, |d| d.w(px(self.width)))
            .when(self.disabled, |d| d.opacity(0.45))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let track_h = px(4.);
                        let inset = px(knob / 2.);
                        let track = Bounds::new(
                            point(
                                bounds.origin.x + inset,
                                bounds.center().y - track_h / 2.,
                            ),
                            size(bounds.size.width - inset * 2., track_h),
                        );
                        window.paint_quad(fill(track, ink(0x808080, 0.35)).corner_radii(px(2.)));
                        let mut done = track;
                        done.size.width = track.size.width * fraction;
                        window.paint_quad(
                            fill(done, rgb(c_accent(&entity))).corner_radii(px(2.)),
                        );
                        let x = track.origin.x + track.size.width * fraction - px(knob / 2.);
                        let knob_bounds = Bounds::new(
                            point(x, bounds.center().y - px(knob / 2.)),
                            size(px(knob), px(knob)),
                        );
                        let mut shadow = knob_bounds;
                        shadow.origin.y += px(0.5);
                        window.paint_quad(
                            fill(shadow.dilate(px(0.5)), ink(0, 0.25))
                                .corner_radii(px(knob / 2. + 0.5)),
                        );
                        window.paint_quad(
                            fill(knob_bounds, rgb(0xffffff)).corner_radii(px(knob / 2.)),
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    if this.disabled {
                        return;
                    }
                    let _ = window;
                    this.drag_to(e.position, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if this.dragging.is_some() && e.pressed_button == Some(MouseButton::Left) {
                    this.drag_to(e.position, cx);
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.release(cx)),
            )
            .into_any_element()
    }
    fn drag_to(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(bounds) = self.slider_bounds else {
            return;
        };
        let inset = 9.;
        let x = f32::from(at.x - bounds.origin.x) - inset;
        let width = (f32::from(bounds.size.width) - 2. * inset).max(1.);
        let range = Range::of(&self.options);
        self.dragging = Some(range.at_fraction((x / width) as f64));
        cx.notify();
    }
    fn release(&mut self, cx: &mut Context<Self>) {
        if let Some(value) = self.dragging.take() {
            self.value = json!(value);
            cx.emit(json!(value));
            cx.notify();
        }
    }

    fn render_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let borderless = self.inline || self.borderless || self.stretch;
        let title = self.popup_title();
        let trigger = self.kind == Kind::PopupTrigger;
        let pressed = self.menu_open || self.menu_shown;
        let width = self.width;
        let stretch = self.stretch || self.fill;
        let button = div()
            .id(self.identifier.clone())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(t.space.xs))
            .h(px(if self.stretch { t.metrics.field } else { self.height }))
            .px(px(if borderless { t.metrics.gap } else { 8. }))
            .rounded(px(if self.stretch {
                t.metrics.inner_radius
            } else {
                t.metrics.control_radius
            }))
            .when(stretch, |d| d.w_full())
            .when(!stretch, |d| d.w(px(width)))
            .when(!borderless, |d| d.bg(ink(c.text, if pressed { 0.16 } else { 0.1 })))
            .when(borderless && pressed, |d| d.bg(ink(c.text, 0.1)))
            .when(!self.disabled, |d| d.hover_style(|s| s.opacity(0.9)).cursor_pointer())
            .when(self.disabled, |d| d.opacity(0.45))
            .text_size(px(t.typography.body))
            .text_color(rgb(if self.quiet { c.secondary } else { c.text }))
            .child(div().min_w(px(0.)).truncate().child(title))
            .child(
                div()
                    .flex_none()
                    .text_size(px(t.typography.body - 3.))
                    .text_color(rgb(c.secondary))
                    .child(if self.pull { "⌄" } else { "⌃⌄" }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.disabled {
                    return;
                }
                if trigger {
                    cx.emit(Value::Null);
                    return;
                }
                if let Some(rows) = this.rows.clone() {
                    let listed = rows();
                    if !listed.is_empty() {
                        this.options = listed;
                    }
                }
                this.menu_shown = !this.menu_shown;
                cx.notify();
            }));
        let menu = self.menu_shown.then(|| self.render_menu(window, cx));
        div()
            .relative()
            .when(stretch, |d| d.w_full())
            .child(button)
            .children(menu)
            .into_any_element()
    }

    fn render_menu(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let checks = self.options.iter().any(|o| o.get("checked").is_some());
        let mut list = div()
            .id("menu")
            .flex()
            .flex_col()
            .min_w(px(self.width))
            .max_h(px(480.))
            .overflow_y_scroll()
            .p(px(5.))
            .rounded(px(t.radius.md + 5.))
            .bg(rgb(c.floating))
            .border_1()
            .border_color(ink(c.text, 0.1))
            .shadow(vec![BoxShadow {
                color: ink(0, 0.25).into(),
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(0.),
                inset: false,
            }])
            .text_size(px(t.typography.body))
            .text_color(rgb(c.text));
        for (i, option) in self.options.iter().enumerate() {
            let label = row_title(option);
            if label.is_empty() && option.get("v").is_none() && !option.is_string() {
                list = list.child(div().h(px(1.)).my(px(4.)).mx(px(6.)).bg(ink(c.text, 0.1)));
                continue;
            }
            let on = if checks {
                option.get("checked") == Some(&Value::Bool(true))
            } else {
                row_value(option) == &self.value
            };
            let disabled = option.get("disabled") == Some(&Value::Bool(true));
            let value = row_value(option).clone();
            let detail = option.get("detail").and_then(Value::as_str).map(str::to_owned);
            list = list.child(
                div()
                    .id(i)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(t.radius.md))
                    .when(!disabled, |d| {
                        let accent = c.accent;
                        d.hover_style(move |s| s.bg(rgb(accent)).text_color(rgb(0xffffff)))
                    })
                    .when(disabled, |d| d.opacity(0.4))
                    .child(div().w(px(12.)).flex_none().when(on, |d| d.child("✓")))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(label)
                            .children(detail.map(|d| {
                                div()
                                    .text_size(px(t.typography.body - 2.))
                                    .opacity(0.7)
                                    .child(d)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
                        this.menu_shown = false;
                        if !checks {
                            this.value = value.clone();
                        }
                        cx.emit(value.clone());
                        cx.notify();
                    })),
            );
        }
        deferred(
            anchored()
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .occlude()
                        .mt(px(self.height + 2.))
                        .child(list)
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.menu_shown = false;
                            cx.notify();
                        })),
                ),
        )
        .priority_auto()
        .into_any_element()
    }

    fn render_well(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.tokens.colors;
        let colour = self
            .value
            .as_str()
            .and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok())
            .unwrap_or(0);
        div()
            .id(self.identifier.clone())
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(self.height))
            .w(px(self.width))
            .px(px(3.))
            .rounded(px(self.tokens.metrics.control_radius))
            .bg(ink(c.text, 0.1))
            .when(self.disabled, |d| d.opacity(0.45))
            .child(div().flex_1().h(px(self.height - 8.)).rounded(px(3.)).bg(rgb(colour)))
            .child(
                div()
                    .text_size(px(9.))
                    .text_color(rgb(c.secondary))
                    .child("⌄"),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if this.disabled {
                    return;
                }
                let current = this
                    .value
                    .as_str()
                    .and_then(|s| u32::from_str_radix(s.trim_start_matches('#'), 16).ok())
                    .unwrap_or(0);
                if let Some(chosen) = choose_colour(current) {
                    let hex = format!("#{chosen:06x}");
                    this.value = json!(hex);
                    cx.emit(json!(hex));
                    cx.notify();
                }
            }))
            .into_any_element()
    }

    fn render_field(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let field = self.field.clone().expect("a field control has a field");
        if std::mem::take(&mut self.focus_pending) {
            field.update(cx, |f, cx| f.begin_editing_selecting_all(cx));
        }
        let search = self.kind == Kind::Search;
        let empty = field.read(cx).value().is_empty() && !field.read(cx).has_keyboard();
        let hint = self.symbol.clone().filter(|_| search && empty);
        let _ = window;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.xs))
            .h(px(self.height))
            .when(self.fill, |d| d.w_full())
            .when(!self.fill, |d| d.w(px(self.width)))
            .px(px(if self.borderless { 0. } else { 8. }))
            .when(!self.borderless, |d| {
                d.rounded(px(if search {
                    self.height / 2.
                } else {
                    t.metrics.inner_radius
                }))
                .bg(ink(c.text, 0.08))
                .border_1()
                .border_color(ink(c.text, 0.1))
            })
            .when(self.disabled, |d| d.opacity(0.45))
            .when(search, |d| {
                d.child(div().flex_none().child(crate::symbol::symbol(
                    "magnifyingglass",
                    13.,
                    crate::symbol::Weight::Regular,
                    c.secondary,
                    window,
                )))
            })
            .child(div().flex_1().min_w(px(0.)).child(field))
            .children(hint.map(|hint| {
                div()
                    .flex_none()
                    .text_color(rgb(c.faint))
                    .child(hint.replace('⌘', "Ctrl+"))
            }))
            .into_any_element()
    }
}

/// The `Context` borrow inside a paint closure can't reach the tokens; the
/// slider's fill is the system accent.
fn c_accent(_entity: &WeakEntity<NativeControl>) -> u32 {
    crate::native::system_accent(pm_design::Scheme::Dark).unwrap_or(0x0a84ff)
}

/// The system colour dialog, starting at `current` (0xRRGGBB).
fn choose_colour(current: u32) -> Option<u32> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
    };
    thread_local! { static CUSTOM: std::cell::RefCell<[u32; 16]> = const { std::cell::RefCell::new([0x00ff_ffff; 16]) }; }
    let bgr = |c: u32| ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff);
    CUSTOM.with(|custom| {
        let mut custom = custom.borrow_mut();
        let mut cc: CHOOSECOLORW = unsafe { std::mem::zeroed() };
        cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
        cc.rgbResult = bgr(current);
        cc.lpCustColors = custom.as_mut_ptr();
        cc.Flags = CC_FULLOPEN | CC_RGBINIT;
        // SAFETY: a zeroed CHOOSECOLORW with its size, colour and custom
        // colours set; the dialog is modal on this thread.
        (unsafe { ChooseColorW(&mut cc) } != 0).then(|| bgr(cc.rgbResult))
    })
}

impl Render for NativeControl {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (filters, alpha) = reveal_paint(self.build);
        if let Some(field) = self.field.clone() {
            if let Some(text) = self.host_set.take() {
                field.update(cx, |f, cx| f.replace_text(&text, cx));
                self.value = json!(text);
            }
            if self.pending_clear.take() {
                field.update(cx, |f, cx| f.replace_text("", cx));
            }
            if let Some(text) = self.pending_placeholder.take() {
                field.update(cx, |f, _| f.set_placeholder(&text));
            }
            if self.pending_focus.take() {
                self.focus_pending = true;
            }
            self.had_focus.set(field.read(cx).has_keyboard());
        } else {
            self.had_focus.set(self.focus.is_focused(window));
        }
        let body = match self.kind {
            Kind::Push => self.render_push(window, cx),
            Kind::Checkbox | Kind::Radio => self.render_check(cx),
            Kind::Switch => self.render_switch(cx),
            Kind::Segmented => self.render_segmented(window, cx),
            Kind::Slider => self.render_slider(cx),
            Kind::Popup | Kind::PopupTrigger => self.render_popup(window, cx),
            Kind::Search | Kind::Text => self.render_field(window, cx),
            Kind::Well => self.render_well(cx),
        };
        let entity = cx.entity().downgrade();
        let slider = self.kind == Kind::Slider;
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let key = e.keystroke.key.clone();
                if this.key_now(&key, cx) {
                    cx.stop_propagation();
                }
            }))
            .filter(filters)
            .opacity(alpha * self.alpha)
            .relative()
            .when(self.fill || self.stretch, |d| d.w_full())
            .child(body)
            .when(slider, |d| {
                d.child(
                    canvas(
                        move |bounds, _, cx| {
                            let _ = entity.update(cx, |this, _| this.slider_bounds = Some(bounds));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
            })
    }
}

pub fn occlude_native_overlay(_bounds: Bounds<Pixels>, _window: &Window) {}
/// GPUI draws every control in the frame on Windows: nothing native lies
/// over the content to occlude.
pub fn native_occlusion_backdrop() -> AnyElement {
    div().into_any_element()
}
