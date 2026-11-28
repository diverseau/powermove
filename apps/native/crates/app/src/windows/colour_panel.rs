//! S035 native colour choice on Windows: the system colour dialog, and an
//! eyedropper over the whole screen. Values come back as `#RRGGBB`, and only
//! the final colour is written, so one choice is one Undo step.
use crate::platform::{NSWindow, Retained};

/// `0xRRGGBB` as `#RRGGBB`.
pub fn hex(rgb: u32) -> Option<String> {
    Some(format!("#{:06X}", rgb & 0x00ff_ffff))
}
/// COLORREF is 0x00BBGGRR.
fn bgr(c: u32) -> u32 {
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

/// The dialog's sixteen custom colours, kept for the session.
static CUSTOM: std::sync::Mutex<[u32; 16]> = std::sync::Mutex::new([0x00ff_ffff; 16]);

/// Shows the colour dialog over the editor window that asked; resolves when
/// the person closes it, with the colour if they chose one.
pub fn choose(
    initial: Option<u32>,
    parent: Option<Retained<NSWindow>>,
) -> async_channel::Receiver<Option<String>> {
    let (tx, rx) = async_channel::bounded(1);
    let owner = parent.map_or(0, |p| p.hwnd());
    // The dialog runs its own loop, on its own thread (never in a GPUI
    // callback), owned by the editor window, which it disables meanwhile.
    let _ = std::thread::Builder::new()
        .name("pm-colour-dialog".into())
        .spawn(move || {
            use windows_sys::Win32::UI::Controls::Dialogs::{
                CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW,
            };
            let mut custom = *CUSTOM.lock().unwrap();
            // SAFETY: a zeroed CHOOSECOLORW with its size, owner, colour and
            // custom colours set; all outlive the modal call.
            let chosen = unsafe {
                let mut cc: CHOOSECOLORW = std::mem::zeroed();
                cc.lStructSize = size_of::<CHOOSECOLORW>() as u32;
                cc.hwndOwner = owner as _;
                cc.rgbResult = bgr(initial.unwrap_or(0xffffff));
                cc.lpCustColors = custom.as_mut_ptr();
                cc.Flags = CC_FULLOPEN | CC_RGBINIT;
                (ChooseColorW(&mut cc) != 0).then(|| bgr(cc.rgbResult))
            };
            *CUSTOM.lock().unwrap() = custom;
            // An unchanged colour writes nothing, as the panel closing does.
            let _ = tx.try_send(chosen.filter(|c| Some(*c) != initial).and_then(hex));
        });
    rx
}

/// The eyedropper: the next click anywhere on screen picks that pixel's
/// colour; Escape or a right click gives `None`.
pub fn sample() -> async_channel::Receiver<Option<String>> {
    let (tx, rx) = async_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("pm-eyedropper".into())
        .spawn(move || {
            let _ = tx.try_send(eyedropper::run().and_then(hex));
        });
    rx
}

mod eyedropper {
    //! A nearly transparent window over every display catches the click; the
    //! pixel is read from the screen under it.
    use std::cell::Cell;
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{GetDC, GetPixel, ReleaseDC},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::VK_ESCAPE,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
                GetMessageW, GetSystemMetrics, IDC_CROSS, LWA_ALPHA, LoadCursorW, MSG,
                PostQuitMessage, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
                SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, SetForegroundWindow,
                SetLayeredWindowAttributes, ShowWindow, TranslateMessage, WM_KEYDOWN,
                WM_LBUTTONDOWN, WM_RBUTTONDOWN, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    };

    thread_local! {
        static PICKED: Cell<Option<Option<u32>>> = const { Cell::new(None) };
    }

    unsafe extern "system" fn proc(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let finish = |picked: Option<u32>| {
            PICKED.with(|p| p.set(Some(picked)));
            // SAFETY: this thread's own window and loop.
            unsafe {
                DestroyWindow(window);
                PostQuitMessage(0);
            }
        };
        match message {
            WM_LBUTTONDOWN => {
                let mut at = unsafe { std::mem::zeroed() };
                // SAFETY: the screen DC is released after the one read.
                let colour = unsafe {
                    GetCursorPos(&mut at);
                    // Hidden first, so the pixel is the screen's, not ours.
                    ShowWindow(window, 0);
                    let screen = GetDC(std::ptr::null_mut());
                    let pixel = GetPixel(screen, at.x, at.y);
                    ReleaseDC(std::ptr::null_mut(), screen);
                    pixel
                };
                finish((colour != u32::MAX).then(|| super::bgr(colour)));
                0
            }
            WM_RBUTTONDOWN => {
                finish(None);
                0
            }
            WM_KEYDOWN if w == VK_ESCAPE as usize => {
                finish(None);
                0
            }
            // SAFETY: the default handling for everything else.
            _ => unsafe { DefWindowProcW(window, message, w, l) },
        }
    }

    pub fn run() -> Option<u32> {
        let class: Vec<u16> = "PowermoveEyedropper\0".encode_utf16().collect();
        // SAFETY: a window class and window of this thread, with its own loop.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance,
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);
            let window = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if window.is_null() {
                return None;
            }
            // Alpha 1 of 255: invisible, but it still takes the clicks.
            SetLayeredWindowAttributes(window, 0, 1, LWA_ALPHA);
            ShowWindow(window, SW_SHOW);
            SetForegroundWindow(window);
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        PICKED.with(|p| p.take()).flatten()
    }
}

/// A colour well's click: the two native ways to choose, as a menu at the pointer.
/// `done` runs once, only if a colour was chosen.
pub fn menu(
    window: &mut gpui::Window,
    initial: Option<u32>,
    cx: &mut gpui::App,
    done: impl FnOnce(String, &mut gpui::App) + 'static,
) {
    let options = [
        serde_json::json!({"label":"Colors…"}),
        serde_json::json!({"label":"Sample from Screen"}),
    ];
    let parent = crate::platform::ns_window(window);
    crate::v4_native::menu(window, &options, cx, move |index, cx| {
        let chosen = match index {
            Some(0) => choose(initial, parent),
            Some(1) => sample(),
            _ => return,
        };
        cx.spawn(async move |cx| {
            if let Ok(Some(colour)) = chosen.recv().await {
                cx.update(|cx| done(colour, cx));
            }
        })
        .detach();
    });
}

/// Installed families, for the font menu.
pub fn font_families() -> Vec<String> {
    pm_text::registry::DirectWriteRegistry::try_new()
        .map(|registry| registry.family_names())
        .unwrap_or_default()
}
