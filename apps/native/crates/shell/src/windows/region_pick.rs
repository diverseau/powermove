//! Select part of the screen for the agent (v1's composer, PM-399), as on
//! macOS: a crosshair over a window's content; dragging draws the box over
//! a light wash, releasing answers it, Escape cancels. A click without a
//! drag answers a box of no size at that point (the composition or panel
//! there). The overlay is a clear window owned by the editor, over its
//! content; it takes the keys while it is up, so Escape reaches it.
//!
//! The box is in the window's content, in top-left points.
use crate::native::{NativeWindow, defer};
use gpui::{prelude::*, *};
use std::cell::RefCell;

/// The box, in the window's content (top-left points), or `None` (Escape).
pub type Picked = Option<(f64, f64, f64, f64)>;

struct Picking {
    /// The editor's window (`NativeWindow::hwnd`).
    parent: isize,
    /// The overlay, once open.
    overlay: Option<AnyWindowHandle>,
    tx: async_channel::Sender<Picked>,
}

thread_local! {
    /// The pick in progress (one at a time), kept until it answers.
    static PICKING: RefCell<Option<Picking>> = const { RefCell::new(None) };
}

/// Answers the pick in progress with `picked` and takes its overlay down;
/// whether there was one.
fn finish(picked: Picked) -> bool {
    let Some(picking) = PICKING.with(|p| p.borrow_mut().take()) else {
        return false;
    };
    let _ = picking.tx.try_send(picked);
    if let Some(overlay) = picking.overlay {
        // On the next turn: the caller may be inside the overlay's own
        // update, or an editor's.
        defer(move |cx| {
            let _ = overlay.update(cx, |_, window, _| window.remove_window());
        });
    }
    true
}

/// Ends a pick in progress: true when one was.
pub fn cancel() -> bool {
    finish(None)
}

/// Ends the pick over `window`, if one is in progress there.
pub fn cancel_over(window: &NativeWindow) -> bool {
    let over = PICKING.with(|p| p.borrow().as_ref().is_some_and(|p| p.parent == window.hwnd()));
    over && finish(None)
}

/// Whether a pick is in progress (its overlay holds the keys, but the
/// editor still reads as active).
pub fn is_open() -> bool {
    PICKING.with(|p| p.borrow().is_some())
}

/// Starts a pick over `window`'s content; the receiver gets the box once.
/// A pick already in progress is cancelled first.
pub fn pick(window: &NativeWindow) -> async_channel::Receiver<Picked> {
    let (tx, rx) = async_channel::bounded(1);
    cancel();
    let Some(parent) = window.handle().filter(|_| window.is_visible()) else {
        let _ = tx.try_send(None);
        return rx;
    };
    PICKING.with(|p| {
        *p.borrow_mut() = Some(Picking {
            parent: window.hwnd(),
            overlay: None,
            tx: tx.clone(),
        })
    });
    defer(move |cx| {
        let opened = open(parent, cx);
        let ours = PICKING.with(|p| {
            let mut p = p.borrow_mut();
            match p.as_mut().filter(|p| p.tx.same_channel(&tx)) {
                Some(picking) => {
                    picking.overlay = opened;
                    true
                }
                None => false,
            }
        });
        match (opened, ours) {
            // Nothing to draw over: answered as Escape is.
            (None, true) => {
                finish(None);
            }
            // Cancelled while it opened.
            (Some(overlay), false) => {
                let _ = overlay.update(cx, |_, window, _| window.remove_window());
            }
            _ => {}
        }
    });
    rx
}

fn open(parent: AnyWindowHandle, cx: &mut App) -> Option<AnyWindowHandle> {
    let frame = parent.update(cx, |_, w, _| w.bounds()).ok()?;
    if frame.size.width <= px(0.) || frame.size.height <= px(0.) {
        return None;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(frame)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        parent: Some(parent),
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        windows_window_background: WindowsWindowBackground::Transparent,
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let view = cx.new(|cx| Overlay {
            focus: cx.focus_handle(),
            start: None,
            end: None,
        });
        let focus = view.read(cx).focus.clone();
        focus.focus(window, cx);
        // Another app or window taking the front ends the pick.
        view.update(cx, |_, cx| {
            cx.observe_window_activation(window, |_, window, _| {
                if !window.is_window_active() {
                    cancel();
                }
            })
            .detach();
        });
        view
    })
    .ok()
    .map(AnyWindowHandle::from)
}

struct Overlay {
    focus: FocusHandle,
    start: Option<Point<Pixels>>,
    end: Option<Point<Pixels>>,
}
impl Overlay {
    /// The box dragged so far; a click, not a drag, is a box of no size
    /// where it was.
    fn rect(&self) -> Option<Bounds<Pixels>> {
        let (a, b) = (self.start?, self.end?);
        let (w, h) = ((a.x - b.x).abs(), (a.y - b.y).abs());
        Some(if w < px(3.) && h < px(3.) {
            Bounds::new(a, size(px(0.), px(0.)))
        } else {
            Bounds::new(point(a.x.min(b.x), a.y.min(b.y)), size(w, h))
        })
    }
}
impl Render for Overlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Dim enough to read over a dark editor as well as a light one.
        let wash = gpui::rgba(pm_design::with_alpha(0x000000, 0.35));
        let full = window.viewport_size();
        let piece = |x: Pixels, y: Pixels, w: Pixels, h: Pixels| {
            div().absolute().left(x).top(y).w(w.max(px(0.))).h(h.max(px(0.))).bg(wash)
        };
        let mut root = div()
            .id("region-pick")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .cursor(CursorStyle::Crosshair)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, _, _| {
                if e.keystroke.key == "escape" {
                    cancel();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.start = Some(e.position);
                    this.end = Some(e.position);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.start.is_some() && e.pressed_button == Some(MouseButton::Left) {
                    this.end = Some(e.position);
                    cx.notify();
                }
            }))
            // Every release: the overlay is the whole window, and a drag's
            // release need not find it hovered.
            .on_mouse_up_all({
                let this = cx.entity().downgrade();
                move |e: &MouseUpEvent, phase, _, _, cx| {
                    if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                        return;
                    }
                    let picked = this.update(cx, |this, _| {
                        this.start?;
                        this.end = Some(e.position);
                        Some(this.rect().map(|r| {
                            (
                                f64::from(f32::from(r.origin.x)),
                                f64::from(f32::from(r.origin.y)),
                                f64::from(f32::from(r.size.width)),
                                f64::from(f32::from(r.size.height)),
                            )
                        }))
                    });
                    if let Ok(Some(picked)) = picked {
                        finish(picked);
                    }
                }
            });
        match self.rect().filter(|r| r.size.width > px(0.) && r.size.height > px(0.)) {
            // The wash round the box, which stays clear, edged in white.
            Some(r) => {
                let (left, top, right, bottom) = (r.left(), r.top(), r.right(), r.bottom());
                root = root
                    .child(piece(px(0.), px(0.), full.width, top))
                    .child(piece(px(0.), bottom, full.width, full.height - bottom))
                    .child(piece(px(0.), top, left, r.size.height))
                    .child(piece(right, top, full.width - right, r.size.height))
                    .child(
                        div()
                            .absolute()
                            .left(left)
                            .top(top)
                            .w(r.size.width)
                            .h(r.size.height)
                            .border_1()
                            .border_color(gpui::rgba(pm_design::with_alpha(0xffffff, 0.9))),
                    );
            }
            None => root = root.child(piece(px(0.), px(0.), full.width, full.height)),
        }
        root
    }
}
