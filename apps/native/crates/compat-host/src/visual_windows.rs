//! The viewer for an agent's visual reply (`publish_visual_reply`), on
//! Windows (macOS: `visual.rs`, the same calls): one window per reply, its
//! page under the reply's Content Security Policy, a private WebView2
//! profile that keeps nothing, no bridge to the app, and no navigation past
//! the document it was given.
use crate::windows::{environment, lock_down};
use ::windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC, HGDIOBJ},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::Input::KeyboardAndMouse::EnableWindow,
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow},
            WindowsAndMessaging::{
                CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, GetClientRect,
                GetForegroundWindow, GetWindowRect, IsWindow, MINMAXINFO, RegisterClassW,
                SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE, WM_DESTROY,
                WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_MOVE, WM_SIZE, WNDCLASSW,
                WS_OVERLAPPEDWINDOW,
            },
        },
    },
    core::{HSTRING, Interface, w},
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
};

/// A viewer, by reply: its window, its web view once made, and its ground.
struct Viewer {
    reply: String,
    window: HWND,
    controller: Option<ICoreWebView2Controller>,
    ground: (u8, u8, u8),
}
thread_local! {
    static OPEN: RefCell<Vec<Viewer>> = const { RefCell::new(Vec::new()) };
}
/// The content's smallest size, in points (macOS: `setContentMinSize`).
const MIN: (f64, f64) = (320., 160.);
const STYLE: ::windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE = WS_OVERLAPPEDWINDOW;

fn with_viewer<T>(window: HWND, f: impl FnOnce(&mut Viewer) -> T) -> Option<T> {
    OPEN.with_borrow_mut(|open| open.iter_mut().find(|v| v.window == window).map(f))
}
fn dpi(window: Option<HWND>) -> u32 {
    // SAFETY: plain queries; a stale handle answers 0.
    let dpi = window.map_or(0, |w| unsafe { GetDpiForWindow(w) });
    if dpi == 0 { unsafe { GetDpiForSystem() } } else { dpi }
}
/// The window's size for a content of `w`×`h` points at `dpi`.
fn frame(w: f64, h: f64, dpi: u32) -> (i32, i32) {
    let scale = f64::from(dpi) / 96.;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: (w * scale).round() as i32,
        bottom: (h * scale).round() as i32,
    };
    // SAFETY: adjusts a local rect.
    let _ = unsafe { AdjustWindowRectExForDpi(&mut rect, STYLE, false, WINDOW_EX_STYLE(0), dpi) };
    (rect.right - rect.left, rect.bottom - rect.top)
}
fn fit(window: HWND) {
    let controller = with_viewer(window, |v| v.controller.clone()).flatten();
    if let Some(controller) = controller {
        let mut rect = RECT::default();
        // SAFETY: a plain query; the controller is this window's.
        unsafe {
            let _ = GetClientRect(window, &mut rect);
            let _ = controller.SetBounds(rect);
        }
    }
}

unsafe extern "system" fn proc(window: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => fit(window),
        WM_MOVE => {
            if let Some(Some(controller)) = with_viewer(window, |v| v.controller.clone()) {
                // SAFETY: this window's controller.
                let _ = unsafe { controller.NotifyParentWindowPositionChanged() };
            }
        }
        WM_DPICHANGED => {
            // SAFETY: Windows passes the suggested frame for the new DPI.
            let rect = unsafe { &*(lp.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(
                    window,
                    None,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            return LRESULT(0);
        }
        WM_GETMINMAXINFO => {
            let (w, h) = frame(MIN.0, MIN.1, dpi(Some(window)));
            // SAFETY: Windows passes the window's MINMAXINFO to fill.
            let info = unsafe { &mut *(lp.0 as *mut MINMAXINFO) };
            info.ptMinTrackSize.x = w;
            info.ptMinTrackSize.y = h;
            return LRESULT(0);
        }
        // The reply's ground until its page draws.
        WM_ERASEBKGND => {
            if let Some((r, g, b)) = with_viewer(window, |v| v.ground) {
                let mut rect = RECT::default();
                // SAFETY: the DC Windows passes; the brush is made and freed here.
                unsafe {
                    let _ = GetClientRect(window, &mut rect);
                    let brush = CreateSolidBrush(COLORREF(
                        u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16,
                    ));
                    FillRect(HDC(wp.0 as _), &rect, brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                return LRESULT(1);
            }
        }
        // A closed viewer gives its web view (and its browser process) back now.
        WM_DESTROY => {
            let viewer = OPEN.with_borrow_mut(|open| {
                let at = open.iter().position(|v| v.window == window)?;
                Some(open.remove(at))
            });
            if let Some(controller) = viewer.and_then(|v| v.controller) {
                // SAFETY: this window's controller, closed once.
                let _ = unsafe { controller.Close() };
            }
        }
        _ => {}
    }
    // SAFETY: the default procedure for everything else.
    unsafe { DefWindowProcW(window, msg, wp, lp) }
}
fn class() -> ::windows::core::PCWSTR {
    thread_local! {
        static REGISTERED: Cell<bool> = const { Cell::new(false) };
    }
    let name = w!("PMVisualReply");
    if !REGISTERED.with(|r| r.replace(true)) {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: unsafe { GetModuleHandleW(None) }.unwrap_or_default().into(),
            lpszClassName: name,
            ..Default::default()
        };
        // SAFETY: a static class name and procedure.
        unsafe { RegisterClassW(&class) };
    }
    name
}

/// The viewer for reply `reply` (`document`, titled `title`, `height` points
/// tall) centred on `parent`; a reply already showing is returned instead of
/// opening twice. It isn't shown: the caller presents it through the app's
/// window policy (P-CHILD), so it never comes forward while Powermove is in
/// the background. Main thread only.
pub fn show(
    parent: Option<isize>,
    reply: &str,
    title: &str,
    document: &str,
    height: f64,
    dark: bool,
) -> isize {
    let shown = OPEN.with_borrow_mut(|open| {
        // SAFETY: plain queries.
        open.retain(|v| unsafe { IsWindow(Some(v.window)) }.as_bool());
        open.iter().find(|v| v.reply == reply).map(|v| v.window)
    });
    if let Some(window) = shown {
        return window.0 as isize;
    }
    let parent = parent.map(|p| HWND(p as _));
    let dpi = dpi(parent);
    let (w, h) = frame(720., height.clamp(MIN.1, 900.), dpi);
    let (x, y) = match parent {
        Some(parent) => {
            let mut rect = RECT::default();
            // SAFETY: a plain query into a local rect.
            unsafe {
                let _ = GetWindowRect(parent, &mut rect);
            }
            (
                rect.left + (rect.right - rect.left - w) / 2,
                rect.top + (rect.bottom - rect.top - h) / 2,
            )
        }
        None => (CW_USEDEFAULT, CW_USEDEFAULT),
    };
    // Owned by the editor: above it, minimized and hidden with it.
    // SAFETY: a window of a registered class, made hidden.
    let Ok(window) = (unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class(),
            &HSTRING::from(title),
            STYLE,
            x,
            y,
            w,
            h,
            parent,
            None,
            None,
            None,
        )
    }) else {
        return 0;
    };
    if dark {
        let on: i32 = 1;
        // SAFETY: a BOOL-sized attribute of our own window.
        let _ = unsafe {
            DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const on).cast(),
                std::mem::size_of_val(&on) as u32,
            )
        };
    }
    let ground = if dark { (0x20, 0x20, 0x22) } else { (0xff, 0xff, 0xff) };
    OPEN.with_borrow_mut(|open| {
        open.push(Viewer {
            reply: reply.into(),
            window,
            controller: None,
            ground,
        })
    });
    // WebView2 focuses a view as it is made and loads, which would bring the
    // window forward: it takes no input until its page has loaded.
    // SAFETY: our own window.
    unsafe {
        let _ = EnableWindow(window, false);
    }
    let document = Rc::new(document.to_owned());
    environment(Box::new(move |environment| {
        let made = environment.and_then(|environment| make(window, environment, ground, document).ok());
        if made.is_none() {
            // SAFETY: our own window.
            unsafe {
                let _ = EnableWindow(window, true);
            }
        }
    }));
    window.0 as isize
}

fn make(
    window: HWND,
    environment: ICoreWebView2Environment,
    ground: (u8, u8, u8),
    document: Rc<String>,
) -> ::windows::core::Result<()> {
    let environment: ICoreWebView2Environment10 = environment.cast()?;
    // SAFETY: COM calls on this thread's environment.
    let options = unsafe { environment.CreateCoreWebView2ControllerOptions() }?;
    unsafe {
        options.SetProfileName(w!("visual"))?;
        options.SetIsInPrivateModeEnabled(true)?;
    }
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let Some(controller) = controller else {
                unsafe {
                    let _ = EnableWindow(window, true);
                }
                return result;
            };
            // Closed while its web view was made.
            if with_viewer(window, |_| ()).is_none() {
                let _ = unsafe { controller.Close() };
                return Ok(());
            }
            if let Err(error) = configure(window, &controller, ground, &document) {
                eprintln!("a visual reply could not open: {error:?}");
                let _ = unsafe { controller.Close() };
                unsafe {
                    let _ = EnableWindow(window, true);
                }
                return Ok(());
            }
            with_viewer(window, |v| v.controller = Some(controller));
            fit(window);
            Ok(())
        },
    ));
    // SAFETY: our own window; the handler is retained.
    unsafe { environment.CreateCoreWebView2ControllerWithOptions(window, &options, &handler) }
}

fn configure(
    window: HWND,
    controller: &ICoreWebView2Controller,
    (r, g, b): (u8, u8, u8),
    document: &str,
) -> ::windows::core::Result<()> {
    // SAFETY: COM calls on this window's controller and web view.
    unsafe {
        controller
            .cast::<ICoreWebView2Controller2>()?
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b })?;
        if let Ok(controller4) = controller.cast::<ICoreWebView2Controller4>() {
            controller4.SetAllowExternalDrop(false)?;
        }
        let web = controller.CoreWebView2()?;
        lock_down(&web, false)?;
        // No bridge to the app.
        let settings = web.Settings()?;
        settings.SetIsWebMessageEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        let mut token = 0i64;
        // Only the document it was given, once (fragment links stay in it
        // and start no navigation).
        let first = Cell::new(true);
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args
                    && !first.replace(false)
                {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, _| {
                let _ = EnableWindow(window, true);
                if GetForegroundWindow() == window
                    && let Some(Some(controller)) = with_viewer(window, |v| v.controller.clone())
                {
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.NavigateToString(&HSTRING::from(document))?;
    }
    Ok(())
}
