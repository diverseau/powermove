//! P-CHILD on Windows: what `gpui_macos::child_window` does with AppKit's
//! child windows and sheets, in Win32's terms. An owned window already
//! stays above its owner, hides with it and minimizes with it, so most of
//! AppKit's bookkeeping has nothing to do here.
use pm_shell::NativeWindow;
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWLP_HWNDPARENT, SW_SHOW, SW_SHOWNA, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
};

/// A deferred call: a sheet's begin, or its cancellation.
pub type SheetCall = Box<dyn FnOnce()>;

fn hwnd(window: &NativeWindow) -> windows_sys::Win32::Foundation::HWND {
    window.hwnd() as _
}

/// Brings `window`'s owned windows up with it: Win32 keeps owned windows
/// above their owner, so nothing is left to raise.
pub fn raise_if_active(_window: &NativeWindow) {}

/// `child` stands above `parent` and goes with it.
pub fn attach(child: &NativeWindow, parent: &NativeWindow) {
    // SAFETY: sets the owner of our own top-level window.
    unsafe { SetWindowLongPtrW(hwnd(child), GWLP_HWNDPARENT, parent.hwnd()) };
}

/// Shows `window`, giving it the keyboard when `key`.
pub fn show(window: &NativeWindow, key: bool) {
    // The background test mode: nothing takes the front, and a window the
    // app makes itself (not GPUI's) is cloaked as GPUI's are.
    let key = key && !pm_shell::background();
    if pm_shell::background() {
        let on: i32 = 1;
        // SAFETY: a BOOL-sized attribute of our own window.
        unsafe {
            DwmSetWindowAttribute(
                hwnd(window),
                DWMWA_CLOAK as u32,
                (&raw const on).cast(),
                std::mem::size_of_val(&on) as u32,
            );
        }
    }
    // SAFETY: shows our own window.
    unsafe {
        ShowWindow(hwnd(window), if key { SW_SHOW } else { SW_SHOWNA });
        if key {
            SetForegroundWindow(hwnd(window));
        }
    }
}

/// An ordinary window forward (only while the app is active: Windows
/// refuses a background app the foreground anyway).
pub fn present(window: &NativeWindow, key: bool) {
    show(window, key);
}

/// Begins `sheet` on `parent` now: Windows sheets are owned dialogs and
/// need no wait for the app to become active.
pub fn sheet(_parent: isize, _sheet: isize, begin: SheetCall, _cancel: SheetCall) -> bool {
    begin();
    true
}

/// Forgets a sheet that has not begun (every sheet begins at once here).
pub fn forget_sheet(_sheet: isize) {}

/// Whether a sheet waits to begin on `owner` (never on Windows).
pub fn sheet_pending(_owner: &NativeWindow) -> bool {
    false
}

/// The lane launcher's development hold: sheets begin at once here.
pub fn hold_sheets_while_inactive<T>(_stage: T) {}
