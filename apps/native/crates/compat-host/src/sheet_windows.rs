//! ui.modal sheets on Windows (macOS: `Bridge::make_modal`): the page opens
//! `about:blank#pm-modal=<frame>` and moves the modal's DOM into it. Here
//! that window is a WebView2 the host makes in a window of its own, owned
//! by the editor's and centred on it, which takes the editor's input while
//! it is open, as a sheet does. Its title and buttons are drawn in its
//! document with the app's button styles (macOS draws them natively); a
//! button clicks its twin in the realm's DOM, so the action runs where the
//! extension defined it.
use super::{lock_down, parking, take_pwstr};
use ::windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_CLOAK, DWMWA_CLOAKED, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
                DwmGetWindowAttribute, DwmSetWindowAttribute,
            },
            Gdi::{CreateSolidBrush, DeleteObject, FillRect, HDC, HGDIOBJ},
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::MARGINS,
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::EnableWindow,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GetAncestor,
                GetClientRect, GetForegroundWindow, GetWindowRect, IsWindow, RegisterClassW,
                SW_SHOWNOACTIVATE, SetForegroundWindow, ShowWindow, WM_CLOSE, WM_DESTROY,
                WM_ERASEBKGND, WM_NCCALCSIZE, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN,
                WS_EX_DLGMODALFRAME, WS_POPUP, WS_THICKFRAME,
            },
        },
    },
    core::{HSTRING, Interface, PWSTR, w},
};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    WindowCloseRequestedEventHandler,
};

/// The sheet's size in points (macOS: padding, title, body, buttons).
const BODY: f64 = 280.;
const HEIGHT: f64 = 20. + 20. + 12. + BODY + 16. + 32. + 20.;
/// At most this many sheets per page (macOS: 8).
pub(super) const LIMIT: usize = 8;

/// An open sheet: its window, the editor's it stands on, its web view.
struct Sheet {
    window: HWND,
    owner: HWND,
    controller: Option<ICoreWebView2Controller>,
    ground: (u8, u8, u8),
}
thread_local! {
    static OPEN: RefCell<Vec<Sheet>> = const { RefCell::new(Vec::new()) };
}
fn with_sheet<T>(window: HWND, f: impl FnOnce(&mut Sheet) -> T) -> Option<T> {
    OPEN.with_borrow_mut(|open| open.iter_mut().find(|s| s.window == window).map(f))
}
fn fit(window: HWND) {
    if let Some(Some(controller)) = with_sheet(window, |s| s.controller.clone()) {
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
        // The whole window is its content; the frame stays only for its
        // shadow, rounded corners and resizing edges.
        WM_NCCALCSIZE if wp.0 != 0 => return LRESULT(0),
        WM_SIZE => fit(window),
        WM_ERASEBKGND => {
            if let Some((r, g, b)) = with_sheet(window, |s| s.ground) {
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
        // A sheet has no close button; the page closes it.
        WM_CLOSE => return LRESULT(0),
        WM_DESTROY => {
            let sheet = OPEN.with_borrow_mut(|open| {
                let at = open.iter().position(|s| s.window == window)?;
                Some(open.remove(at))
            });
            if let Some(sheet) = sheet {
                if let Some(controller) = sheet.controller {
                    // SAFETY: this sheet's controller, closed once.
                    let _ = unsafe { controller.Close() };
                }
                // The editor takes input again once its last sheet has gone.
                let others = OPEN.with_borrow(|open| open.iter().any(|s| s.owner == sheet.owner));
                if !others {
                    // SAFETY: the app's own window.
                    unsafe {
                        let _ = EnableWindow(sheet.owner, true);
                    }
                }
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
    let name = w!("PMCompatSheet");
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
fn cloaked(window: HWND) -> bool {
    let mut value = 0u32;
    // SAFETY: a DWORD-sized attribute into a local.
    unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut value).cast(),
            std::mem::size_of_val(&value) as u32,
        )
    }
    .is_ok()
        && value != 0
}
fn set_bool(window: HWND, attribute: ::windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE, on: i32) {
    // SAFETY: a 4-byte attribute of our own window.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            attribute,
            (&raw const on).cast(),
            std::mem::size_of_val(&on) as u32,
        )
    };
}

/// Closes a sheet (the page's `child.close()`, or its page going).
pub(super) fn close(window: HWND) {
    // SAFETY: a window of this module; a closed one is skipped.
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            return;
        }
        if GetForegroundWindow() == window
            && let Some(owner) = with_sheet(window, |s| s.owner)
        {
            let _ = EnableWindow(owner, true);
            let _ = SetForegroundWindow(owner);
        }
        let _ = DestroyWindow(window);
    }
}

/// What a sheet is made with: the page's environment and profile (a
/// `window.open` target must share them), the window it stands on, and
/// whether the app is dark.
pub(super) struct Make<'a> {
    pub environment: &'a ICoreWebView2Environment,
    pub profile: &'a str,
    pub private: bool,
    pub owner: Option<HWND>,
    pub dark: bool,
}

/// Opens the sheet `args` asks for (`about:blank#pm-modal=<frame>`): its
/// window, at once, and its web view, handed to the page when made. `None`
/// when it is not a sheet's address; the request is then the caller's.
pub(super) fn open(
    args: &ICoreWebView2NewWindowRequestedEventArgs,
    make: Make,
) -> Option<::windows::core::Result<HWND>> {
    let mut uri = PWSTR::null();
    // SAFETY: WebView2 allocates the string; `take_pwstr` frees it.
    let _ = unsafe { args.Uri(&mut uri) };
    let uri = take_pwstr(uri);
    let frame = uri.strip_prefix("about:blank#pm-modal=")?;
    let frame: Value = url::form_urlencoded::parse(format!("f={frame}").as_bytes())
        .next()
        .and_then(|(_, text)| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    Some(make_sheet(args, make, frame))
}

fn make_sheet(
    args: &ICoreWebView2NewWindowRequestedEventArgs,
    make: Make,
    frame: Value,
) -> ::windows::core::Result<HWND> {
    let owner = make
        .owner
        // SAFETY: plain queries.
        .map(|o| unsafe { GetAncestor(o, GA_ROOT) })
        .filter(|o| !o.is_invalid());
    let dpi = owner.map_or(96, |o| unsafe { GetDpiForWindow(o) }).max(96);
    let scale = f64::from(dpi) / 96.;
    let width = frame["width"].as_f64().unwrap_or(420.).clamp(240., 1200.);
    let (w, h) = ((width * scale).round() as i32, (HEIGHT * scale).round() as i32);
    // Centred across the editor, a third of the way down (a sheet hangs
    // from the toolbar on macOS).
    let (x, y) = owner.map_or((0, 0), |owner| {
        let mut rect = RECT::default();
        // SAFETY: a plain query into a local rect.
        unsafe {
            let _ = GetWindowRect(owner, &mut rect);
        }
        (
            rect.left + (rect.right - rect.left - w) / 2,
            rect.top + ((rect.bottom - rect.top - h) / 3).max(0),
        )
    });
    // SAFETY: a hidden window of a registered class, owned by the editor's
    // (or, with no editor, the hidden parking window: never shown).
    let window = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME,
            class(),
            &HSTRING::from(frame["title"].as_str().unwrap_or_default()),
            WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            Some(owner.unwrap_or_else(parking)),
            None,
            None,
            None,
        )
    }?;
    set_bool(window, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
    if make.dark {
        set_bool(window, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    }
    // SAFETY: our own window; a one-pixel frame keeps the system shadow.
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(
            window,
            &MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            },
        );
    }
    // A cloaked editor (a background run) gets a cloaked sheet.
    if owner.is_some_and(cloaked) {
        set_bool(window, DWMWA_CLOAK, 1);
    }
    let ground = if make.dark { (0x2a, 0x2a, 0x2c) } else { (0xf6, 0xf6, 0xf6) };
    OPEN.with_borrow_mut(|open| {
        open.push(Sheet {
            window,
            owner: owner.unwrap_or_default(),
            controller: None,
            ground,
        })
    });
    // WebView2 focuses a view as it is made and loads: the sheet takes no
    // input until it has loaded, so it never comes forward by itself.
    // SAFETY: our own window.
    unsafe {
        let _ = EnableWindow(window, false);
    }
    // SAFETY: the request's deferral, completed when the view is handed over.
    let deferral = unsafe { args.GetDeferral() }?;
    let environment: ICoreWebView2Environment10 = make.environment.cast()?;
    // SAFETY: COM calls on this thread's environment.
    let options = unsafe { environment.CreateCoreWebView2ControllerOptions() }?;
    unsafe {
        options.SetProfileName(&HSTRING::from(make.profile))?;
        options.SetIsInPrivateModeEnabled(make.private)?;
    }
    let args = args.clone();
    let shown = owner.is_some();
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let made = result.and_then(|()| {
                let controller = controller.ok_or(::windows::core::Error::empty())?;
                if with_sheet(window, |_| ()).is_none() {
                    // SAFETY: a controller nobody else has.
                    let _ = unsafe { controller.Close() };
                    return Err(::windows::core::Error::empty());
                }
                configure(window, &controller, ground, &frame)?;
                // SAFETY: hands the view to the page's `window.open`.
                unsafe { args.SetNewWindow(&controller.CoreWebView2()?) }?;
                with_sheet(window, |s| s.controller = Some(controller));
                fit(window);
                Ok(())
            });
            if made.is_err() {
                // `window.open` answers null; no browser window of its own.
                let _ = unsafe { args.SetHandled(true) };
                close(window);
            } else if shown {
                show(window);
            }
            // SAFETY: completed once.
            let _ = unsafe { deferral.Complete() };
            Ok(())
        },
    ));
    // SAFETY: our own window; the handler is retained.
    unsafe { environment.CreateCoreWebView2ControllerWithOptions(window, &options, &handler) }?;
    Ok(window)
}

/// Puts the sheet up and takes the editor's input (macOS: `beginSheet`),
/// through the app's sheet gate.
fn show(window: HWND) {
    let Some(owner) = with_sheet(window, |s| s.owner) else {
        return;
    };
    let begin: super::SheetCall = Box::new(move || {
        // SAFETY: windows of this process.
        unsafe {
            if !IsWindow(Some(window)).as_bool() {
                return;
            }
            let front = GetForegroundWindow() == owner;
            let _ = EnableWindow(owner, false);
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            // Made in a hidden window, the view thinks itself hidden (and
            // draws nothing) until told otherwise.
            if let Some(Some(controller)) = with_sheet(window, |s| s.controller.clone()) {
                let _ = controller.SetIsVisible(false);
                let _ = controller.SetIsVisible(true);
            }
            if front {
                let _ = SetForegroundWindow(window);
            }
        }
    });
    let cancel: super::SheetCall = Box::new(move || close(window));
    match super::SHEET_GATE.get() {
        Some(gate) => {
            (gate.begin)(owner.0 as isize, window.0 as isize, begin, cancel);
        }
        None => begin(),
    }
}

fn configure(
    window: HWND,
    controller: &ICoreWebView2Controller,
    (r, g, b): (u8, u8, u8),
    frame: &Value,
) -> ::windows::core::Result<()> {
    // SAFETY: COM calls on this sheet's controller and web view.
    unsafe {
        controller
            .cast::<ICoreWebView2Controller2>()?
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: r, G: g, B: b })?;
        if let Ok(controller4) = controller.cast::<ICoreWebView2Controller4>() {
            controller4.SetAllowExternalDrop(false)?;
        }
        let web = controller.CoreWebView2()?;
        lock_down(&web, false)?;
        let mut token = 0i64;
        // Only the sheet's own blank document.
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut uri = PWSTR::null();
                    let _ = args.Uri(&mut uri);
                    let uri = take_pwstr(uri);
                    if uri != "about:blank" && !uri.starts_with("about:blank#pm-modal=") {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let chrome = chrome(frame);
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |sender, _| {
                let _ = EnableWindow(window, true);
                if let Some(web) = sender {
                    let _ = web.ExecuteScript(&HSTRING::from(chrome.as_str()), None);
                }
                if GetForegroundWindow() == window
                    && let Some(Some(controller)) = with_sheet(window, |s| s.controller.clone())
                {
                    let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
                Ok(())
            })),
            &mut token,
        )?;
        // The page's `child.close()`.
        web.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                close(window);
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// The sheet's title and buttons, in its document (outside its body, which
/// the page watches): buttons right-aligned, the primary one last and on
/// Return; each clicks its twin in the modal's DOM.
fn chrome(frame: &Value) -> String {
    let mut actions: Vec<Value> = frame["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, a)| {
            serde_json::json!({
                "label": a["label"].as_str().unwrap_or("OK"),
                "pri": a["pri"] == true,
                "tag": i,
            })
        })
        .collect();
    if actions.is_empty() {
        actions.push(serde_json::json!({"label":"Close","pri":true,"tag":-1}));
    }
    let title = serde_json::to_string(frame["title"].as_str().unwrap_or_default())
        .unwrap_or_default();
    let actions = serde_json::to_string(&actions).unwrap_or_default();
    format!(
        "(()=>{{if(document.getElementById('pm-sheet-chrome'))return;\
const run=t=>(t>=0?document.querySelector('[data-pm-modal-action=\"'+t+'\"]'):document.querySelector('[data-pm-modal-dismiss]'))?.click();\
const s=document.createElement('style');s.id='pm-sheet-chrome';\
s.textContent='html[data-pm-modal-doc]{{height:100%}}html[data-pm-modal-doc] body{{margin:0;padding:52px 20px 68px!important;height:100%;box-sizing:border-box;overflow:auto}}#pm-sheet-title{{position:fixed;top:20px;left:20px;right:20px;font-weight:600;font-size:13px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}}#pm-sheet-actions{{position:fixed;bottom:20px;right:20px;display:flex;gap:12px}}#pm-sheet-actions button{{min-width:80px}}#pm-sheet-actions .pm-button--primary{{color:var(--pm-selected-text)}}';\
document.head.append(s);\
const t=document.createElement('div');t.id='pm-sheet-title';t.textContent={title};\
const a=document.createElement('div');a.id='pm-sheet-actions';const acts={actions};\
for(const x of acts){{const b=document.createElement('button');b.type='button';b.className='pm-button'+(x.pri?' pm-button--primary':'');b.textContent=x.label;b.onclick=()=>run(x.tag);a.append(b)}}\
document.documentElement.append(t,a);\
document.addEventListener('keydown',e=>{{if(e.key!=='Enter'||e.defaultPrevented||e.target instanceof HTMLTextAreaElement||e.target?.isContentEditable)return;const p=acts.find(x=>x.pri);if(p){{e.preventDefault();run(p.tag)}}}})}})()"
    )
}
