//! Text fields on Windows: GPUI's editable text (IME, selection, clipboard,
//! undo) in the wells the macOS fields are drawn in, with the AppKit field's
//! API and events (`TextKind`, `TextEvent`).
use gpui::{prelude::*, *};
use gpui_elements::editable_text::{
    self as editable, EditableTextState, StringStorage, TextChanged,
    actions::{DEFAULT_INPUT_CONTEXT, default_bindings},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Primary,
    Multiline,
    DenseText,
    DenseNumber,
    /// A form's text field (Settings): a bordered, rounded field shown at
    /// all times, as System Settings has it.
    Form,
    /// A form's number field: as `Form`, the value right-aligned.
    FormNumber,
    /// On-canvas text: the field owns typing and IME while the host draws
    /// the text from its own layout.
    Canvas,
    /// A message composer: Return submits, Shift-Return starts a new line.
    Composer,
}
impl TextKind {
    fn dense(self) -> bool {
        matches!(self, Self::DenseText | Self::DenseNumber)
    }
    fn multiline(self) -> bool {
        matches!(self, Self::Multiline | Self::Composer | Self::Canvas)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextEvent {
    Changed(String),
    Committed(String),
    Cancelled,
    /// Canvas only: the selected UTF-16 range changed.
    Selection { start: usize, end: usize },
    /// An editing chord the host handles (`tab`, `backtab`, `escape`, …).
    Key(&'static str),
    /// Canvas only: the editor lost the keyboard.
    Blurred,
    /// Return in a composer, with the text as typed.
    Submitted(String),
}

thread_local! {
    /// Every live field's keyboard focus, so the window's key routing can
    /// tell when typing belongs to a field (`has_field_focus`).
    static FIELDS: RefCell<Vec<WeakFocusHandle>> = const { RefCell::new(Vec::new()) };
}

/// Whether a text field has the keyboard in `window`.
pub(crate) fn has_field_focus(window: &Window) -> bool {
    FIELDS.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|h| h.upgrade().is_some());
        f.iter()
            .filter_map(WeakFocusHandle::upgrade)
            .any(|h| h.is_focused(window))
    })
}

/// The editable text's keys (arrows, word moves, clipboard, undo), bound
/// once for every field.
fn bind_keys(cx: &mut App) {
    thread_local! { static BOUND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if !BOUND.replace(true) {
        cx.bind_keys(default_bindings().as_keybindings(Some(DEFAULT_INPUT_CONTEXT)));
    }
}

/// Whether `window` can host a field: every GPUI window can on Windows.
pub fn available(_window: &Window) -> bool {
    true
}

pub struct TextField {
    build: Option<crate::native_control::BuildSnapshot>,
    state: Entity<EditableTextState>,
    kind: TextKind,
    /// The committed value (what the field shows at rest).
    value: String,
    placeholder: SharedString,
    label: SharedString,
    unit: Option<SharedString>,
    tokens: pm_design::Tokens,
    submitted: Option<String>,
    composer_epoch: Option<u64>,
    composer_optimistic: bool,
    host_value: u64,
    fill: bool,
    bare: bool,
    inline_name: bool,
    code: Option<String>,
    ink: Option<u32>,
    escape_cancels: bool,
    tab_inserts: bool,
    paste: Option<Rc<dyn Fn() -> bool>>,
    /// The text as it stands in the editor.
    editing: String,
    /// Set while the host replaces the text, so the change is not echoed.
    quiet: bool,
    /// Whether the field had the keyboard at the last frame: losing it
    /// commits the edit.
    had_keyboard: bool,
    /// The window the field was last drawn in, which its focus goes to.
    shown_in: Option<AnyWindowHandle>,
    /// Focus asked for before the field was first drawn (a sheet's field,
    /// made while the window behind it is active), with its selection end.
    pending_focus: Option<Option<usize>>,
    /// A secure field's text (`NSSecureTextField`): the editor holds a
    /// bullet for each of its characters, so neither the screen nor a copy
    /// shows it.
    secret: Option<String>,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<TextEvent> for TextField {}

impl TextField {
    pub fn new(
        kind: TextKind,
        label: &str,
        value: &str,
        tokens: pm_design::Tokens,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        bind_keys(cx);
        let state = cx.new(|cx| EditableTextState::new(StringStorage::from(value), cx));
        let focus = state.read(cx).focus_handle(cx);
        FIELDS.with(|f| f.borrow_mut().push(focus.downgrade()));
        let changed = cx.subscribe(&state, |this, state, _: &TextChanged, cx| {
            if this.quiet {
                return;
            }
            if this.secret.is_some() && !this.fold_secret(&state, cx) {
                return;
            }
            let text = this.text(cx);
            this.editing = text.clone();
            if this.kind == TextKind::Composer {
                this.value = text.clone();
            }
            cx.emit(TextEvent::Changed(text));
            cx.notify();
        });
        let mut subscriptions = vec![changed];
        if kind == TextKind::Canvas {
            // The host draws the selection from its own layout: it hears
            // each move, in UTF-16 units.
            let last = std::cell::Cell::new((usize::MAX, usize::MAX));
            subscriptions.push(cx.observe(&state, move |_, state, cx| {
                let state = state.read(cx);
                let (start, end) = utf16_range(state.as_str(), state.selection_bytes());
                if last.replace((start, end)) != (start, end) {
                    cx.emit(TextEvent::Selection { start, end });
                }
                // Its observers read the selection and composition anew.
                cx.notify();
            }));
        }
        Self {
            build: None,
            state,
            kind,
            value: value.into(),
            placeholder: SharedString::default(),
            label: label.to_owned().into(),
            unit: None,
            tokens,
            submitted: None,
            composer_epoch: None,
            composer_optimistic: false,
            host_value: 0,
            fill: false,
            bare: false,
            inline_name: false,
            code: None,
            ink: None,
            escape_cancels: false,
            tab_inserts: false,
            paste: None,
            editing: value.into(),
            quiet: false,
            had_keyboard: false,
            shown_in: None,
            pending_focus: None,
            secret: None,
            _subscriptions: subscriptions,
        }
    }
    fn text(&self, cx: &App) -> String {
        match &self.secret {
            Some(secret) => secret.clone(),
            None => self.state.read(cx).as_str().to_owned(),
        }
    }
    /// Makes this a secure field: what is typed shows as bullets.
    pub fn set_secure(&mut self, cx: &mut Context<Self>) {
        if self.secret.is_none() {
            let text = self.text(cx);
            self.secret = Some(String::new());
            self.set_text_quietly(&text, cx);
        }
    }
    /// A secure field's edit: folds what the editor now holds into the
    /// secret and puts bullets back in its place; whether the secret
    /// changed.
    fn fold_secret(&mut self, state: &Entity<EditableTextState>, cx: &mut Context<Self>) -> bool {
        let Some(secret) = self.secret.as_mut() else {
            return false;
        };
        let (shown, caret) = {
            let s = state.read(cx);
            let text = s.as_str();
            let caret = text[..s.selection_bytes().start.min(text.len())].chars().count();
            (text.to_owned(), caret)
        };
        let Some(folded) = fold_secret(secret, &shown, caret) else {
            return false;
        };
        *secret = folded;
        if shown.chars().any(|c| c != BULLET) {
            let count = secret.chars().count();
            let bullets: String = std::iter::repeat_n(BULLET, count).collect();
            let caret = caret.min(count) * BULLET.len_utf8();
            self.quiet = true;
            state.update(cx, |s, cx| {
                s.emplace(&bullets, cx);
                s.move_to(caret, cx);
            });
            self.quiet = false;
        }
        true
    }
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
    /// The editor's focus (the canvas slot's menu hands it the keyboard
    /// back before a Cut, Copy or Paste).
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.focus_handle(cx)
    }
    pub fn code_editor(&mut self, family: &str) {
        self.set_code(family);
        self.fill = true;
    }
    /// Source text in `family` (the mono face); Tab indents.
    pub fn set_code(&mut self, family: &str) {
        self.code = Some(family.into());
        self.tab_inserts = true;
    }
    pub fn set_ink(&mut self, ink: Option<u32>) {
        self.ink = ink;
    }
    pub fn set_fill(&mut self, fill: bool) {
        self.fill = fill;
    }
    pub fn set_escape_cancels(&mut self, cancels: bool) {
        self.escape_cancels = cancels;
    }
    pub fn set_bare(&mut self, bare: bool) {
        self.bare = bare;
    }
    pub fn set_inline_name(&mut self, inline: bool) {
        self.inline_name = inline;
    }
    pub fn set_unit(&mut self, unit: Option<SharedString>) {
        self.unit = unit;
    }
    /// A form number field's stepper: the arrow keys step it on Windows.
    pub fn set_stepper(&mut self, _on: bool) {}
    pub fn snapshot_pending(&self) -> bool {
        false
    }
    pub fn set_build_snapshot(
        &mut self,
        build: Option<crate::native_control::BuildSnapshot>,
    ) -> bool {
        let build = build.filter(|b| b.ready.unwrap_or(0.) < 1. && self.kind != TextKind::Canvas);
        if self.build == build {
            return false;
        }
        self.build = build;
        true
    }
    pub fn set_paste_handler(&mut self, handler: Rc<dyn Fn() -> bool>) {
        self.paste = Some(handler);
    }
    pub fn set_placeholder(&mut self, text: &str) {
        if self.placeholder != text {
            self.placeholder = text.to_owned().into();
        }
    }
    pub fn keep(&self, _window: &Window) {}
    pub fn set_label(&self, _label: &str) {}
    pub fn set_host_navigation(&self, _enabled: bool) {}
    pub fn value(&self) -> &str {
        &self.value
    }
    /// Whether this field is accepting typed text: it has the keyboard.
    pub fn is_editing(&self) -> bool {
        self.had_keyboard
    }
    /// The text as it stands in the editor, typed but not yet committed.
    pub fn editing_text(&self) -> String {
        self.editing.clone()
    }
    pub fn replace_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.set_text_quietly(value, cx);
        self.value = value.into();
        cx.notify();
    }
    fn set_text_quietly(&mut self, value: &str, cx: &mut Context<Self>) {
        self.quiet = true;
        let shown = match &mut self.secret {
            Some(secret) => {
                *secret = value.to_owned();
                std::iter::repeat_n(BULLET, value.chars().count()).collect()
            }
            None => value.to_owned(),
        };
        self.state.update(cx, |s, cx| {
            s.emplace(&shown, cx);
            s.move_to(shown.len(), cx);
        });
        self.editing = value.into();
        self.quiet = false;
    }
    pub fn has_keyboard(&self) -> bool {
        self.had_keyboard
    }
    pub fn begin_editing(&mut self, cx: &mut Context<Self>) {
        if self.had_keyboard {
            return;
        }
        self.focus_on_next_frame(None, cx);
    }
    fn focus_on_next_frame(&mut self, select_to: Option<usize>, cx: &mut Context<Self>) {
        // Not drawn yet: it takes the keyboard in its own window when it is.
        let Some(window) = self.shown_in else {
            self.pending_focus = Some(select_to);
            cx.notify();
            return;
        };
        let focus = self.focus_handle(cx);
        let state = self.state.clone();
        let _ = window.update(cx, move |_, window, cx| {
            window.focus(&focus, cx);
            state.update(cx, |s, cx| match select_to {
                Some(end) => {
                    s.move_to(0, cx);
                    s.select_to(end, cx);
                }
                None => {}
            });
        });
        cx.notify();
    }
    pub fn blur(&mut self, cx: &mut Context<Self>) {
        if let Some(window) = cx.active_window() {
            let _ = window.update(cx, |_, window, cx| window.blur(cx));
        }
        cx.notify();
    }
    pub fn begin_editing_selecting_all(&mut self, cx: &mut Context<Self>) {
        self.focus_on_next_frame(Some(usize::MAX), cx);
    }
    /// Selects a UTF-16 prefix, leaving a filename extension intact.
    pub fn begin_editing_selecting_to(&mut self, end: usize, cx: &mut Context<Self>) {
        let text = self.state.read(cx).as_str().to_owned();
        let mut units = 0;
        let byte = text
            .char_indices()
            .find(|(_, c)| {
                units += c.len_utf16();
                units > end
            })
            .map_or(text.len(), |(i, _)| i);
        self.focus_on_next_frame(Some(byte), cx);
    }
    pub fn set_tokens(&mut self, tokens: pm_design::Tokens) {
        self.tokens = tokens;
    }
    pub fn set_value_from_host(&mut self, value: &str, revision: u64, cx: &mut Context<Self>) {
        if revision > self.host_value {
            self.host_value = revision;
            if self.had_keyboard && self.text(cx) != value {
                self.replace_text(value, cx);
                return;
            }
        }
        self.set_value(value, cx);
    }
    pub fn composer_submission(&mut self) -> Option<String> {
        let text = self.value.clone();
        self.submitted = Some(text.clone());
        Some(text)
    }
    pub fn composer_epoch(&self) -> Option<u64> {
        self.composer_epoch
    }
    pub fn set_composer_value(
        &mut self,
        value: &str,
        epoch: u64,
        sending: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let previous = self.composer_epoch.replace(epoch);
        let editing = self.text(cx);
        if let Some(sending) = sending {
            if !self.composer_optimistic && editing == sending {
                self.composer_optimistic = true;
                self.replace_text(value, cx);
            }
            return;
        }
        if std::mem::take(&mut self.composer_optimistic) {
            self.submitted = None;
            if editing.is_empty() {
                self.replace_text(value, cx);
            } else {
                cx.emit(TextEvent::Changed(editing));
            }
            return;
        }
        if !self.had_keyboard {
            if self.value != value {
                self.replace_text(value, cx);
            }
            self.submitted = None;
            return;
        }
        if !previous.is_some_and(|previous| previous < epoch) {
            return;
        }
        let Some(sent) = self.submitted.take() else {
            if editing.is_empty() && !value.is_empty() {
                self.replace_text(value, cx);
            }
            return;
        };
        if editing == sent {
            self.replace_text(value, cx);
        } else {
            let draft = if value.is_empty() {
                editing.strip_prefix(&sent).unwrap_or(&editing).to_owned()
            } else {
                editing.clone()
            };
            self.replace_text(&draft, cx);
            cx.emit(TextEvent::Changed(draft));
        }
    }
    /// Canvas: the selection in UTF-16 units.
    pub fn selection_utf16(&self, cx: &App) -> (usize, usize) {
        let state = self.state.read(cx);
        utf16_range(state.as_str(), state.selection_bytes())
    }
    /// Canvas: selects `start..end` (UTF-16 units; the caret at `end`).
    pub fn set_selection_utf16(&mut self, start: usize, end: usize, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let (start, end) = (byte_offset(s.as_str(), start), byte_offset(s.as_str(), end));
            s.move_to(start, cx);
            if end != start {
                s.select_to(end, cx);
            }
        });
    }
    /// Canvas: puts `text` over the UTF-16 range `start..end`, as typing
    /// it would (a spelling guess chosen from the menu), the caret after it.
    pub fn replace_utf16(&mut self, start: usize, end: usize, text: &str, cx: &mut Context<Self>) {
        let value = self.text(cx);
        let (a, b) = (byte_offset(&value, start), byte_offset(&value, end));
        let edited = format!("{}{text}{}", &value[..a], &value[b.max(a)..]);
        self.set_text_quietly(&edited, cx);
        let caret = a + text.len();
        self.state.update(cx, |s, cx| s.move_to(caret, cx));
        cx.emit(TextEvent::Changed(edited));
        cx.notify();
    }
    /// Canvas: the range an input method is composing, in UTF-16 units.
    pub fn composition_utf16(&self, cx: &App) -> Option<(usize, usize)> {
        let state = self.state.read(cx);
        state.composition_bytes().map(|r| utf16_range(state.as_str(), r))
    }
    pub fn set_value(&mut self, value: &str, cx: &mut Context<Self>) {
        if value.is_empty()
            && let Some(sent) = self.submitted.take()
            && self.text(cx) == sent
        {
            self.replace_text("", cx);
            return;
        }
        // The field owns its text while the keyboard is in it.
        if !self.had_keyboard && self.value != value {
            self.replace_text(value, cx);
        }
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let text = self.text(cx);
        self.value = text.clone();
        cx.emit(TextEvent::Committed(text));
    }
    fn on_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.kind {
            TextKind::Composer => {
                let shift = window.modifiers().shift || window.modifiers().alt;
                if shift {
                    self.state.update(cx, |s, cx| {
                        s.replace_text_in_range(None, "\n", window, cx);
                    });
                } else {
                    let text = self.text(cx);
                    self.submitted = Some(text.clone());
                    cx.emit(TextEvent::Submitted(text));
                }
            }
            TextKind::Multiline | TextKind::Canvas => {
                self.state.update(cx, |s, cx| {
                    s.replace_text_in_range(None, "\n", window, cx);
                });
            }
            _ => {
                self.commit(cx);
                window.blur(cx);
            }
        }
        cx.notify();
    }
    fn on_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.kind {
            TextKind::Composer => cx.emit(TextEvent::Key("escape")),
            TextKind::Canvas => cx.emit(TextEvent::Key("commit")),
            _ if self.escape_cancels => {
                let value = self.value.clone();
                self.set_text_quietly(&value, cx);
                cx.emit(TextEvent::Cancelled);
                window.blur(cx);
            }
            _ => {
                self.commit(cx);
                window.blur(cx);
            }
        }
        cx.notify();
    }
    fn on_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_inserts {
            self.state.update(cx, |s, cx| {
                s.replace_text_in_range(None, "\t", window, cx);
            });
            return;
        }
        let back = window.modifiers().shift;
        if self.kind.multiline() {
            cx.emit(TextEvent::Key(if back { "backtab" } else { "tab" }));
        } else {
            self.commit(cx);
            if back {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
        }
    }
}

/// What a secure field shows for each character, as macOS's.
const BULLET: char = '\u{2022}';

/// `secret` after an edit that left its editor showing `shown` (bullets,
/// and whatever was just typed) with the caret at character `caret`: what
/// was typed or pasted is one run, ending at the caret, over what had been
/// selected; a deletion starts at the caret. `None`: nothing changed.
fn fold_secret(secret: &str, shown: &str, caret: usize) -> Option<String> {
    let shown: Vec<char> = shown.chars().collect();
    let mut chars: Vec<char> = secret.chars().collect();
    let had = chars.len();
    let typed: Vec<usize> = (0..shown.len()).filter(|&i| shown[i] != BULLET).collect();
    match (typed.first(), typed.last()) {
        (Some(&first), Some(&last)) => {
            let kept = shown.len() - (last + 1 - first);
            let end = (first + had.saturating_sub(kept)).min(had);
            chars.splice(first.min(had)..end, shown[first..=last].iter().copied());
        }
        _ if shown.len() < had => {
            let at = caret.min(shown.len());
            chars.drain(at..at + (had - shown.len()));
        }
        // Bullets coming back (an undo): they stand for themselves.
        _ if shown.len() > had => {
            let added = shown.len() - had;
            let at = caret.saturating_sub(added).min(had);
            chars.splice(at..at, std::iter::repeat_n(BULLET, added));
        }
        _ => return None,
    }
    Some(chars.into_iter().collect())
}

/// The most lines a multi-line field grows to before it scrolls.
const MULTILINE_MOST: usize = 6;

impl Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle(cx);
        self.shown_in = Some(window.window_handle());
        if let Some(select_to) = self.pending_focus.take() {
            window.focus(&focus, cx);
            if let Some(end) = select_to {
                self.state.update(cx, |s, cx| {
                    s.move_to(0, cx);
                    s.select_to(end, cx);
                });
            }
        }
        let keyboard = focus.is_focused(window);
        if self.had_keyboard && !keyboard {
            // Leaving the field commits it (a canvas tells its host).
            if self.kind == TextKind::Canvas {
                cx.emit(TextEvent::Blurred);
            } else {
                self.commit(cx);
            }
        }
        if keyboard && !self.had_keyboard {
            crate::typing::field_ready();
        }
        self.had_keyboard = keyboard;
        let t = &self.tokens;
        let build = self.build;
        let (filters, alpha) = crate::native_control::reveal_paint(build);
        let bare = self.bare;
        let single = !self.kind.multiline() && !self.fill;
        let form = matches!(self.kind, TextKind::Form | TextKind::FormNumber);
        let editing = keyboard && build.is_none();
        let text = self.text(cx);
        let lines = (text.lines().count().max(1)).min(MULTILINE_MOST) as f32;
        let line = (t.typography.body * 1.3).ceil();
        let height = if self.kind == TextKind::Composer {
            let lines = lines.min(t.metrics.composer_max_lines);
            (lines * t.typography.body * 1.5 + 14.).max(t.metrics.hit)
        } else if self.inline_name {
            f32::from(window.line_height())
        } else if bare {
            (t.typography.body * 1.35).ceil()
        } else if self.kind == TextKind::Multiline {
            (lines * line + 6.).max(t.metrics.field)
        } else {
            t.metrics.field
        };
        let ring = BoxShadow {
            color: crate::kit::ink(t.colors.focus, 1.).into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(t.metrics.border),
            inset: true,
        };
        let colour = |rgb: u32| -> Hsla { rgb_to_hsla(gpui::rgb(rgb)) };
        let element = if self.kind.multiline() || self.fill {
            editable::text_area("text")
        } else {
            editable::text_input("text")
        }
        .state(self.state.downgrade())
        .placeholder(self.placeholder.clone())
        .placeholder_color(colour(if self.kind == TextKind::Composer {
            t.colors.faint
        } else {
            t.colors.muted
        }))
        .caret_color(colour(t.colors.text))
        .selection_color(rgb_to_hsla(crate::kit::ink(t.colors.accent, 0.35)))
        .caret_blink_interval_500ms()
        .flex_1()
        .min_w(px(0.))
        .when(single, |e| e.whitespace_nowrap().overflow_x_scroll())
        .when(!single, |e| e.h_full().overflow_y_scroll())
        .when(self.kind == TextKind::FormNumber, |e| e.text_right());
        let well = div()
            .id("text-well")
            .relative()
            .flex()
            .items_center()
            .w_full()
            .when(self.fill, |d| d.h_full())
            .when(!self.fill, |d| d.h(px(height)))
            .pl(px(if bare { 0. } else { t.metrics.gap }))
            .pr(px(if bare {
                0.
            } else if self.unit.is_some() {
                t.space.xs
            } else {
                t.metrics.gap
            }))
            .when(!bare, |d| {
                d.rounded(px(if single {
                    t.metrics.inner_radius
                } else {
                    t.metrics.control_radius
                }))
                .bg(crate::kit::ink(t.colors.text, t.translucency.hover))
                .when(!editing, |d| {
                    let over = crate::kit::ink(t.colors.text, t.translucency.selected);
                    d.hover_style(move |s| s.bg(over))
                })
                .when(editing || form, |d| {
                    d.shadow(vec![BoxShadow {
                        color: if editing {
                            ring.color
                        } else {
                            crate::kit::ink(t.colors.text, t.translucency.hover).into()
                        },
                        ..ring.clone()
                    }])
                })
            })
            .text_color(rgb(self.ink.filter(|_| !editing).unwrap_or(t.colors.text)))
            .text_size(px(t.typography.body))
            .font_family(match &self.code {
                Some(_) => pm_design::MONO_FONT,
                None => pm_design::TEXT_FONT,
            })
            .capture_action(cx.listener(|this, _: &editable::actions::Enter, window, cx| {
                this.on_enter(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &editable::actions::Escape, window, cx| {
                this.on_escape(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &editable::actions::Tab, window, cx| {
                this.on_tab(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &editable::actions::Paste, _, cx| {
                if this.paste.as_ref().is_some_and(|paste| paste()) {
                    cx.stop_propagation();
                }
            }))
            .child(element)
            .children(
                self.unit
                    .clone()
                    .filter(|_| !editing || form)
                    .map(|unit| {
                        div()
                            .flex_none()
                            .ml(px(t.space.hair))
                            .text_color(rgb(t.colors.muted))
                            .child(unit)
                    }),
            );
        div()
            .filter(filters)
            .opacity(alpha)
            .w_full()
            .when(self.fill, |d| d.h_full())
            .child(well)
    }
}

/// A UTF-8 byte range as UTF-16 units.
fn utf16_range(text: &str, bytes: std::ops::Range<usize>) -> (usize, usize) {
    let units = |b: usize| text.get(..b.min(text.len())).map_or(0, |t| t.encode_utf16().count());
    (units(bytes.start), units(bytes.end))
}
/// A UTF-16 offset as a UTF-8 byte offset on a character boundary.
fn byte_offset(text: &str, units: usize) -> usize {
    let mut counted = 0;
    for (byte, c) in text.char_indices() {
        if counted >= units {
            return byte;
        }
        counted += c.len_utf16();
    }
    text.len()
}
