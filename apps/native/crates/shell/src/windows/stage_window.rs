//! The Welcome in a real window, on Windows (macOS: `stage/native_window.rs`,
//! with the same calls). Once the wave has drawn the window on the stage, a
//! titled window takes its place on the same rectangle: close and minimize,
//! a fixed size. It holds the same lit ground and step
//! (`Stage::window_content`) and stands just above the stage (topmost, over
//! the topmost stage) while the stage's lights go down. Minimizing it takes
//! the stage down with it; the stage comes back under it when it returns.
//! Once the stage has gone (`stage_left`) it is an ordinary window, not
//! topmost, behind other apps when the person switches to them. It stays
//! cloaked until its ground has drawn, so the hand-over from the stage's
//! drawing of the window never shows a frame without it.
use crate::stage::Stage;
use crate::welcome_view::WelcomeView;
use gpui::{prelude::*, *};
use std::{cell::RefCell, rc::Rc, time::Duration};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect},
    },
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART, GetWindowRect, HWND_NOTOPMOST,
            HWND_TOPMOST, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowPos, ShowWindow, WINEVENT_OUTOFCONTEXT,
        },
    },
};

/// The hand-off: the window eases out and settles a few points
/// (`stage::WINDOW_OUT`).
const OUT_SECONDS: f64 = 0.32;
const OUT_SETTLE: f64 = 8.;

/// What the window's close button does: true closes the window.
pub type OnClose = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

pub struct NativeWelcome {
    stage: Entity<Stage>,
    /// 0: cloaked until the ground draws; 1: the ground drew, shown on the
    /// next frame; 2: shown.
    shown: u8,
    follow: Option<Follow>,
}

/// The stage follows the window's minimize: a hook on this thread's
/// message loop while the stage stands.
struct Follow {
    hook: HWINEVENTHOOK,
    window: isize,
}
thread_local! {
    /// Welcome windows and the stage under each.
    static FOLLOWING: RefCell<Vec<(isize, isize)>> = const { RefCell::new(Vec::new()) };
}
impl Drop for Follow {
    fn drop(&mut self) {
        FOLLOWING.with(|f| f.borrow_mut().retain(|(w, _)| *w != self.window));
        // SAFETY: the hook this value installed, unhooked once.
        unsafe { UnhookWinEvent(self.hook) };
    }
}
fn follow_minimize(window: isize, stage: isize) -> Option<Follow> {
    unsafe extern "system" fn minimized(
        _: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        let Some(stage) = FOLLOWING.with(|f| {
            f.borrow()
                .iter()
                .find(|(w, _)| *w == hwnd as isize)
                .map(|(_, s)| *s)
        }) else {
            return;
        };
        // SAFETY: windows of this process, on its UI thread.
        unsafe {
            if event == EVENT_SYSTEM_MINIMIZESTART {
                ShowWindow(stage as HWND, SW_HIDE);
            } else {
                ShowWindow(stage as HWND, SW_SHOWNA);
                // Back under the window.
                topmost(hwnd as isize, true);
            }
        }
    }
    FOLLOWING.with(|f| f.borrow_mut().push((window, stage)));
    // SAFETY: an out-of-context hook for this process, delivered on this
    // thread's message loop; `Follow` unhooks it.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_MINIMIZESTART,
            EVENT_SYSTEM_MINIMIZEEND,
            std::ptr::null_mut(),
            Some(minimized),
            std::process::id(),
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.is_null() {
        FOLLOWING.with(|f| f.borrow_mut().retain(|(w, _)| *w != window));
        return None;
    }
    Some(Follow { hook, window })
}

/// Over the topmost band (above the stage, raised last), or back in the
/// normal one; never activated.
fn topmost(hwnd: isize, on: bool) {
    // SAFETY: a window of this process.
    unsafe {
        SetWindowPos(
            hwnd as HWND,
            if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}
fn cloak(hwnd: isize, on: bool) {
    let value: i32 = on.into();
    // SAFETY: a window of this process; a BOOL-sized attribute.
    unsafe {
        DwmSetWindowAttribute(
            hwnd as HWND,
            DWMWA_CLOAK as u32,
            (&raw const value).cast(),
            std::mem::size_of_val(&value) as u32,
        );
    }
}

/// The stage has gone: the window stops following it and becomes an
/// ordinary window. It is not brought forward.
pub fn stage_left(handle: AnyWindowHandle, cx: &mut App) {
    let Some(handle) = handle.downcast::<NativeWelcome>() else {
        return;
    };
    let _ = handle.update(cx, |view, window, _| {
        view.follow = None;
        if let Some(hwnd) = ns_window(window) {
            topmost(hwnd, false);
        }
    });
}

impl Render for NativeWelcome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (content, drawn) = self
            .stage
            .update(cx, |stage, cx| stage.window_content(window, cx));
        match self.shown {
            0 if drawn => {
                // Shown once this frame (the first with its ground) is up.
                self.shown = 1;
                window.request_animation_frame();
            }
            1 => {
                self.shown = 2;
                // Hidden runs keep every window cloaked.
                if !crate::background()
                    && let Some(hwnd) = ns_window(window)
                {
                    cloak(hwnd, false);
                }
                self.stage.update(cx, |stage, cx| stage.native_shown(cx));
                // Its step moves from pending to current: one more frame.
                window.request_animation_frame();
            }
            _ => {}
        }
        content
    }
}

/// The window behind a GPUI window (the name is macOS's, the shared glue's).
pub fn ns_window(window: &Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).ok()?.as_raw() else {
        return None;
    };
    Some(raw.hwnd.get())
}

/// Opens the Welcome's real window on `bounds` over the stage window
/// `stage_window`, holding `card` (made by `card` in the new window, so its
/// controls live there). It opens cloaked; `show` puts it up, and it is
/// uncloaked once its ground draws.
pub fn open(
    stage: Entity<Stage>,
    stage_window: Option<isize>,
    bounds: Bounds<Pixels>,
    card: impl FnOnce(&mut Window, &mut App) -> Entity<WelcomeView> + 'static,
    on_close: OnClose,
    cx: &mut App,
) -> anyhow::Result<WindowHandle<NativeWelcome>> {
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Welcome to Powermove".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            focus: false,
            show: false,
            kind: WindowKind::Normal,
            is_movable: true,
            is_resizable: false,
            is_minimizable: true,
            ..Default::default()
        },
        move |window, cx| {
            let mut follow = None;
            if let Some(hwnd) = ns_window(window) {
                cloak(hwnd, true);
                if let Some(stage) = stage_window {
                    follow = follow_minimize(hwnd, stage);
                }
            }
            let card = card(window, cx);
            let handle = window.window_handle();
            stage.update(cx, |stage, cx| {
                stage.host_natively(handle, card.clone(), cx)
            });
            card.update(cx, |card, cx| card.hold_focus(window, cx));
            window.on_window_should_close(cx, move |window, cx| on_close(window, cx));
            cx.new(|cx| {
                // The stage holds the step and its change: this window
                // draws again whenever it changes.
                cx.observe(&stage, |_, _, cx| cx.notify()).detach();
                NativeWelcome {
                    stage,
                    shown: 0,
                    follow,
                }
            })
        },
    )
}

/// Puts the window up over the stage and gives it the keys (macOS's
/// `makeKeyAndOrderFront`), still cloaked until its ground draws.
pub fn show(handle: AnyWindowHandle, cx: &mut App) {
    let _ = handle.update(cx, |_, window, _| {
        window.set_visible(true);
        if let Some(hwnd) = ns_window(window) {
            topmost(hwnd, true);
        }
        window.refresh();
    });
}

/// Whether the window lies wholly off every display (a capture's).
pub fn off_every_display(handle: AnyWindowHandle, cx: &mut App) -> bool {
    handle
        .update(cx, |_, window, _| {
            let Some(hwnd) = ns_window(window) else {
                return false;
            };
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: a window of this process; the rect is written locally.
            unsafe {
                GetWindowRect(hwnd as HWND, &mut rect) != 0
                    && MonitorFromRect(&rect, MONITOR_DEFAULTTONULL).is_null()
            }
        })
        .unwrap_or(false)
}

/// The hand-off: the window settles a few points down, then closes.
/// Windows has no alpha for a window outside layered ones, which GPUI's
/// composition swap chain cannot be: where macOS fades the window as it
/// settles, it slides and goes.
pub fn ease_out(handle: AnyWindowHandle, cx: &mut App) {
    let start = handle
        .update(cx, |_, window, _| {
            let hwnd = ns_window(window)?;
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: a window of this process; the rect is written locally.
            (unsafe { GetWindowRect(hwnd as HWND, &mut rect) } != 0)
                .then_some((hwnd, rect, window.scale_factor()))
        })
        .ok()
        .flatten();
    cx.spawn(async move |cx| {
        const STEPS: u32 = 10;
        for step in 1..=STEPS {
            cx.background_executor()
                .timer(Duration::from_secs_f64(OUT_SECONDS / f64::from(STEPS)))
                .await;
            let Some((hwnd, rect, scale)) = start else {
                break;
            };
            let k = f64::from(step) / f64::from(STEPS);
            // An ease-in: slow to leave, quick to go.
            let settle = (OUT_SETTLE * k * k * f64::from(scale)).round() as i32;
            // SAFETY: a window of this process (gone: the call fails).
            unsafe {
                SetWindowPos(
                    hwnd as HWND,
                    std::ptr::null_mut(),
                    rect.left,
                    rect.top + settle,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        }
        cx.update(|cx| {
            if handle.update(cx, |_, window, _| window.remove_window()).is_err() {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                });
            }
        });
    })
    .detach();
}
