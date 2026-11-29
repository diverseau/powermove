//! Sheets on Windows: a window owned by the editor that asked (disabled
//! while it shows, as a sheet holds its window), centred under the
//! editor's toolbar. The alert is NSAlert's compact anatomy: the app's icon,
//! the message in bold, the informative text, then the buttons — side by
//! side when two fit, else stacked, the default rightmost or first.
use crate::native::{NativeWindow, defer};
use gpui::{prelude::*, *};
use pm_design::Tokens;
use std::cell::RefCell;

/// A button of an alert, with the keys that press it.
#[derive(Clone, Debug, Default)]
pub struct AlertButton {
    pub label: String,
    /// Return presses it.
    pub default: bool,
    /// Escape presses it.
    pub escape: bool,
    /// Ctrl+D presses it (macOS: Command-D, Don't Save).
    pub command_d: bool,
    pub destructive: bool,
}
/// A text field under an alert's text (NSAlert's accessory view).
#[derive(Clone, Debug, Default)]
pub struct AlertField {
    pub value: String,
    pub label: String,
    pub numeric: bool,
}
/// What an alert says and offers, buttons in NSAlert order (first rightmost).
#[derive(Clone, Debug, Default)]
pub struct AlertSpec {
    pub message: String,
    pub informative: String,
    pub buttons: Vec<AlertButton>,
    pub critical: bool,
    /// The suppression checkbox's title (NSAlert's `showsSuppressionButton`).
    pub suppression: Option<String>,
    pub field: Option<AlertField>,
}
/// How an alert was answered: the button (none when ended without one), the
/// suppression checkbox, and the field's text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AlertAnswer {
    pub choice: Option<usize>,
    pub suppressed: bool,
    pub text: String,
}

struct Open {
    parent: isize,
    sheet: Option<AnyWindowHandle>,
    answer: async_channel::Sender<AlertAnswer>,
}
thread_local! {
    static OPEN: RefCell<Vec<Open>> = const { RefCell::new(Vec::new()) };
}

/// Shows `spec` as a sheet on `parent`; answers the chosen button's index,
/// or no choice when the sheet is ended without one ([`end`]).
pub fn alert(parent: &NativeWindow, spec: AlertSpec) -> async_channel::Receiver<AlertAnswer> {
    let (tx, rx) = async_channel::bounded(1);
    let parent = *parent;
    OPEN.with(|o| {
        o.borrow_mut().push(Open {
            parent: parent.hwnd(),
            sheet: None,
            answer: tx.clone(),
        })
    });
    defer(move |cx| {
        let opened = open(parent, spec, tx.clone(), cx);
        if let Some(handle) = opened {
            take_keys(handle, cx);
        }
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            match opened {
                Some(handle) => {
                    if let Some(entry) = o.iter_mut().find(|e| e.answer.same_channel(&tx)) {
                        entry.sheet = Some(handle);
                    }
                }
                None => {
                    o.retain(|e| !e.answer.same_channel(&tx));
                    let _ = tx.try_send(AlertAnswer::default());
                }
            }
        });
    });
    rx
}

/// Whether `parent` shows a sheet.
pub fn attached(parent: &NativeWindow) -> bool {
    OPEN.with(|o| o.borrow().iter().any(|e| e.parent == parent.hwnd()))
}

/// Ends `parent`'s sheets, each answered as if dismissed; returns whether
/// any was showing.
pub fn end(parent: &NativeWindow) -> bool {
    end_where(|e| e.parent == parent.hwnd())
}
/// Ends every sheet, so a quit no longer waits behind one.
pub fn end_all() {
    end_where(|_| true);
}
fn end_where(which: impl Fn(&Open) -> bool) -> bool {
    let ended: Vec<Open> = OPEN.with(|o| {
        let mut o = o.borrow_mut();
        let (ended, kept) = o.drain(..).partition(|e| which(e));
        *o = kept;
        ended
    });
    let any = !ended.is_empty();
    for entry in ended {
        let _ = entry.answer.try_send(AlertAnswer::default());
        if let Some(sheet) = entry.sheet {
            defer(move |cx| {
                let _ = sheet.update(cx, |_, window, _| window.remove_window());
            });
        }
    }
    any
}

/// Ends a sheet shown with [`view`]; ending it twice is harmless.
#[derive(Clone)]
pub struct SheetEnd(async_channel::Sender<AlertAnswer>);
impl SheetEnd {
    pub fn end(&self) {
        let tx = self.0.clone();
        end_where(move |e| e.answer.same_channel(&tx));
    }
}

/// Shows a view as a sheet on `parent`: `width` wide and as tall as
/// `height` measures with the parent's text system; `build` makes the view,
/// given the [`SheetEnd`] that closes it. Returns false (showing nothing)
/// when `parent` already holds a sheet.
pub fn view<V: Render + 'static>(
    parent: &NativeWindow,
    width: f32,
    height: impl FnOnce(&Window) -> f32 + 'static,
    build: impl FnOnce(SheetEnd, &mut Window, &mut Context<V>) -> V + 'static,
) -> bool {
    if attached(parent) {
        return false;
    }
    let (tx, _) = async_channel::bounded(1);
    let parent = *parent;
    OPEN.with(|o| {
        o.borrow_mut().push(Open {
            parent: parent.hwnd(),
            sheet: None,
            answer: tx.clone(),
        })
    });
    defer(move |cx| {
        let opened = (|| {
            let parent_handle = parent.handle()?;
            let (frame, height) = parent_handle.update(cx, |_, w, _| (w.bounds(), height(w))).ok()?;
            let end = SheetEnd(tx.clone());
            cx.open_window(options(parent_handle, frame, width, height), move |window, cx| {
                crate::backdrop::glass_window(window, &crate::macos::tokens());
                let close = end.clone();
                window.on_window_should_close(cx, move |_, _| {
                    let tx = close.0.clone();
                    OPEN.with(|o| o.borrow_mut().retain(|e| !e.answer.same_channel(&tx)));
                    true
                });
                cx.new(|cx| build(end, window, cx))
            })
            .ok()
            .map(AnyWindowHandle::from)
        })();
        if let Some(handle) = opened {
            take_keys(handle, cx);
        }
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            match opened {
                Some(handle) => {
                    if let Some(entry) = o.iter_mut().find(|e| e.answer.same_channel(&tx)) {
                        entry.sheet = Some(handle);
                    }
                }
                None => o.retain(|e| !e.answer.same_channel(&tx)),
            }
        });
    });
    true
}

/// The sheet takes the keyboard, as a sheet does: its window comes in
/// front of the one it holds (whose menu, closing, may have handed it
/// back), without GPUI's `activate`, whose synthetic Alt would read as the
/// menu bar's.
fn take_keys(handle: AnyWindowHandle, cx: &mut App) {
    if gpui_windows::background() {
        return;
    }
    // Once it is on screen: a window not yet shown cannot come forward.
    let _ = handle.update(cx, |_, window, _| {
        window.on_next_frame(|window, _| {
            let Some(native) = NativeWindow::of(window) else {
                return;
            };
            let hwnd = native.hwnd() as *mut core::ffi::c_void;
            // SAFETY: a live window of this thread; this app is in front.
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd);
            }
        });
    });
}

/// A sheet's window: owned by `parent` (so it holds it), centred under its
/// toolbar, as a sheet drops from it.
fn options(parent: AnyWindowHandle, frame: Bounds<Pixels>, width: f32, height: f32) -> WindowOptions {
    let toolbar = crate::macos::tokens().metrics.toolbar;
    let origin = point(
        frame.origin.x + (frame.size.width - px(width)) / 2.,
        frame.origin.y + px(toolbar),
    );
    WindowOptions {
        parent: Some(parent),
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            origin,
            size(px(width), px(height)),
        ))),
        titlebar: None,
        is_resizable: false,
        is_minimizable: false,
        is_movable: false,
        focus: true,
        show: true,
        // Clear, over the sheet's Liquid Glass (`backdrop::glass_window`).
        windows_window_background: WindowsWindowBackground::Transparent,
        ..WindowOptions::new().kind(WindowKind::Dialog)
    }
}

const WIDTH: f32 = 260.;
const PAD: f32 = 20.;
const ICON: f32 = 64.;
const BUTTON: f32 = 28.;
const GAP: f32 = 8.;

/// The height a text takes in the alert's column, shaped as `window` shapes it.
fn text_height(text: &str, size: f32, bold: bool, window: &Window) -> f32 {
    let weight = if bold { FontWeight::BOLD } else { FontWeight::NORMAL };
    wrapped_height(text, size, weight, WIDTH - 2. * PAD, window)
}
/// The height `text` takes wrapped at `width` in the system font, lines
/// 1.3 × `size` apart, shaped as `window` shapes it (a sheet's measure).
pub fn wrapped_height(text: &str, size: f32, weight: FontWeight, width: f32, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let font = Font {
        weight,
        ..font(".SystemUIFont")
    };
    let run = TextRun {
        len: text.len(),
        font,
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let line = px(size * 1.3);
    window
        .text_system()
        .shape_text(SharedString::from(text.to_owned()), px(size), &[run], Some(px(width)), None)
        .map(|shaped| f32::from(shaped.size(line).height))
        .unwrap_or(f32::from(line))
}

/// Buttons side by side when there are two (or one), stacked otherwise.
fn side_by_side(spec: &AlertSpec) -> bool {
    spec.buttons.len() <= 2 && spec.buttons.iter().all(|b| b.label.chars().count() <= 14)
}

fn open(
    parent: NativeWindow,
    spec: AlertSpec,
    answer: async_channel::Sender<AlertAnswer>,
    cx: &mut App,
) -> Option<AnyWindowHandle> {
    let parent_handle = parent.handle()?;
    let tokens = crate::macos::tokens();
    let body = tokens.typography.body;
    let rows = if side_by_side(&spec) { 1 } else { spec.buttons.len().max(1) };
    let (frame, text) = parent_handle
        .update(cx, |_, w, _| {
            let informative = if spec.informative.is_empty() {
                0.
            } else {
                6. + text_height(&spec.informative, body - 2., false, w)
            };
            (w.bounds(), text_height(&spec.message, body, true, w) + informative)
        })
        .ok()?;
    let accessories = spec.field.as_ref().map_or(0., |_| 12. + tokens.metrics.field)
        + spec.suppression.as_ref().map_or(0., |_| 12. + 18.);
    let height = PAD
        + ICON
        + 12.
        + text
        + accessories
        + 18.
        + rows as f32 * BUTTON
        + (rows.saturating_sub(1)) as f32 * GAP
        + 16.;
    cx.open_window(options(parent_handle, frame, WIDTH, height), move |window, cx| {
        crate::backdrop::glass_window(window, &tokens);
        let field = spec.field.clone().map(|f| {
            let kind = if f.numeric {
                crate::text::TextKind::FormNumber
            } else {
                crate::text::TextKind::Form
            };
            let tokens = tokens.clone();
            cx.new(|cx| {
                let mut field =
                    crate::text::TextField::new(kind, &f.label, &f.value, tokens, window, cx);
                field.set_fill(true);
                field.begin_editing_selecting_all(cx);
                field
            })
        });
        let view = cx.new(|cx| AlertView {
            focus: cx.focus_handle(),
            tokens,
            spec,
            answer,
            suppressed: false,
            field,
        });
        let close = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if let Some(view) = close.upgrade() {
                view.update(cx, |v, cx| v.answered(None, cx));
            }
            true
        });
        if view.read(cx).field.is_none() {
            view.read(cx).focus.clone().focus(window, cx);
        }
        view
    })
    .ok()
    .map(|handle| handle.into())
}

struct AlertView {
    focus: FocusHandle,
    tokens: Tokens,
    spec: AlertSpec,
    answer: async_channel::Sender<AlertAnswer>,
    suppressed: bool,
    field: Option<Entity<crate::text::TextField>>,
}
impl AlertView {
    fn answered(&self, choice: Option<usize>, cx: &App) {
        let text = self
            .field
            .as_ref()
            .map(|f| f.read(cx).value().to_owned())
            .unwrap_or_default();
        let _ = self.answer.try_send(AlertAnswer {
            choice,
            suppressed: self.suppressed,
            text,
        });
        OPEN.with(|o| o.borrow_mut().retain(|e| !e.answer.same_channel(&self.answer)));
    }
    fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.answered(Some(index), cx);
        window.remove_window();
    }
    fn button(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        let b = &self.spec.buttons[index];
        let ink = crate::kit::ink;
        div()
            .id(("alert-button", index))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .h(px(BUTTON))
            .rounded(px(t.metrics.control_radius))
            .text_size(px(t.typography.body))
            .when(b.default, |d| d.bg(rgb(c.accent)).text_color(rgb(c.selected_text)))
            .when(!b.default, |d| {
                d.bg(ink(c.text, 0.1)).text_color(rgb(if b.destructive { c.danger } else { c.text }))
            })
            .hover(|s| s.opacity(0.92))
            .active(|s| s.opacity(0.8))
            .cursor_pointer()
            .child(b.label.clone())
            .on_click(cx.listener(move |this, _, window, cx| this.choose(index, window, cx)))
    }
}
impl Render for AlertView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.clone();
        let c = &t.colors;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let scale = window.scale_factor();
        // NSAlert order: the first button is rightmost when side by side,
        // topmost when stacked.
        let order: Vec<usize> = if side_by_side(&self.spec) {
            (0..self.spec.buttons.len()).rev().collect()
        } else {
            (0..self.spec.buttons.len()).collect()
        };
        let buttons: Vec<_> = order.into_iter().map(|i| self.button(i, cx)).collect();
        let icon = div()
            .relative()
            .size(px(ICON))
            .child(crate::brand::app_icon(ICON, dark, scale))
            .when(self.spec.critical, |d| {
                d.child(div().absolute().right(px(-2.)).bottom(px(-2.)).child(
                    crate::symbol::symbol(
                        "exclamationmark.triangle.fill",
                        26.,
                        crate::symbol::Weight::Regular,
                        c.warning,
                        window,
                    ),
                ))
            });
        // The window takes the alert's laid-out height: its text wraps as
        // shaped, which the estimate it opened at can miss.
        let measure = canvas(
            |bounds, window, _| {
                let height = f32::from(bounds.size.height).ceil();
                let shown = window.viewport_size();
                if (f32::from(shown.height) - height).abs() > 0.5 {
                    window.resize(size(shown.width, px(height)));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let column = div()
            .track_focus(&self.focus)
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .px(px(PAD))
            .pt(px(PAD))
            .pb(px(16.))
            .text_color(rgb(c.text))
            .font_family(".SystemUIFont")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                let pick = this.spec.buttons.iter().position(|b| match k.key.as_str() {
                    "enter" => b.default,
                    "escape" => b.escape,
                    "d" if k.modifiers.control => b.command_d,
                    _ => false,
                });
                if let Some(index) = pick {
                    this.choose(index, window, cx);
                }
            }))
            .child(icon)
            .child(
                div()
                    .mt(px(12.))
                    .w_full()
                    .text_center()
                    .text_size(px(t.typography.body))
                    .font_weight(FontWeight::BOLD)
                    .child(self.spec.message.clone()),
            )
            .when(!self.spec.informative.is_empty(), |d| {
                d.child(
                    div()
                        .mt(px(6.))
                        .w_full()
                        .text_center()
                        .text_size(px(t.typography.body - 2.))
                        .child(self.spec.informative.clone()),
                )
            })
            .children(self.field.clone().map(|field| {
                div().mt(px(12.)).w_full().h(px(t.metrics.field)).child(field)
            }))
            .children(self.spec.suppression.clone().map(|label| {
                let on = self.suppressed;
                div()
                    .id("alert-suppression")
                    .mt(px(12.))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(t.typography.body - 2.))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(t.radius.xs))
                            .when(on, |d| d.bg(rgb(c.accent)))
                            .when(!on, |d| {
                                d.border_1().border_color(crate::kit::ink(c.text, 0.35))
                            })
                            .when(on, |d| {
                                d.child(crate::symbol::symbol(
                                    "checkmark",
                                    10.,
                                    crate::symbol::Weight::Semibold,
                                    c.selected_text,
                                    window,
                                ))
                            }),
                    )
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.suppressed = !this.suppressed;
                        cx.notify();
                    }))
            }))
            .child(
                div()
                    .mt(px(18.))
                    .w_full()
                    .flex()
                    .gap(px(GAP))
                    .when(!side_by_side(&self.spec), |d| d.flex_col())
                    .children(buttons),
            )
            .child(measure);
        div().size_full().bg(crate::backdrop::glass_fill(&t)).child(column)
    }
}
