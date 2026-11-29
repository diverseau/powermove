use std::sync::OnceLock;

use gpui_util::ResultExt;
use windows::{
    UI::{
        Color,
        ViewManagement::{UIColorType, UISettings},
    },
    Win32::{Foundation::*, Graphics::Dwm::*, UI::WindowsAndMessaging::*},
    core::BOOL,
};

use crate::*;
use gpui::*;

pub(crate) trait HiLoWord {
    fn hiword(&self) -> u16;
    fn loword(&self) -> u16;
    fn signed_hiword(&self) -> i16;
    fn signed_loword(&self) -> i16;
}

impl HiLoWord for WPARAM {
    fn hiword(&self) -> u16 {
        ((self.0 >> 16) & 0xFFFF) as u16
    }

    fn loword(&self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    fn signed_hiword(&self) -> i16 {
        ((self.0 >> 16) & 0xFFFF) as i16
    }

    fn signed_loword(&self) -> i16 {
        (self.0 & 0xFFFF) as i16
    }
}

impl HiLoWord for LPARAM {
    fn hiword(&self) -> u16 {
        ((self.0 >> 16) & 0xFFFF) as u16
    }

    fn loword(&self) -> u16 {
        (self.0 & 0xFFFF) as u16
    }

    fn signed_hiword(&self) -> i16 {
        ((self.0 >> 16) & 0xFFFF) as i16
    }

    fn signed_loword(&self) -> i16 {
        (self.0 & 0xFFFF) as i16
    }
}

pub(crate) unsafe fn get_window_long(hwnd: HWND, nindex: WINDOW_LONG_PTR_INDEX) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        GetWindowLongPtrW(hwnd, nindex)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        GetWindowLongW(hwnd, nindex) as isize
    }
}

pub(crate) unsafe fn set_window_long(
    hwnd: HWND,
    nindex: WINDOW_LONG_PTR_INDEX,
    dwnewlong: isize,
) -> isize {
    #[cfg(target_pointer_width = "64")]
    unsafe {
        SetWindowLongPtrW(hwnd, nindex, dwnewlong)
    }
    #[cfg(target_pointer_width = "32")]
    unsafe {
        SetWindowLongW(hwnd, nindex, dwnewlong as i32) as isize
    }
}

pub(crate) fn windows_credentials_target_name(url: &str) -> String {
    format!("zed:url={}", url)
}

pub(crate) fn load_cursor(style: CursorStyle) -> Option<HCURSOR> {
    static ARROW: OnceLock<SafeCursor> = OnceLock::new();
    static IBEAM: OnceLock<SafeCursor> = OnceLock::new();
    static CROSS: OnceLock<SafeCursor> = OnceLock::new();
    static HAND: OnceLock<SafeCursor> = OnceLock::new();
    static SIZEWE: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENS: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENWSE: OnceLock<SafeCursor> = OnceLock::new();
    static SIZENESW: OnceLock<SafeCursor> = OnceLock::new();
    static NO: OnceLock<SafeCursor> = OnceLock::new();
    static SIZEALL: OnceLock<SafeCursor> = OnceLock::new();
    let (lock, name) = match style {
        // Powermove's cursors; Split, Rotate and the zooms have no system one.
        CursorStyle::Move => (&SIZEALL, IDC_SIZEALL),
        CursorStyle::IBeam | CursorStyle::IBeamCursorForVerticalLayout => (&IBEAM, IDC_IBEAM),
        CursorStyle::Crosshair => (&CROSS, IDC_CROSS),
        CursorStyle::PointingHand | CursorStyle::DragLink => (&HAND, IDC_HAND),
        CursorStyle::ResizeLeft
        | CursorStyle::ResizeRight
        | CursorStyle::ResizeLeftRight
        | CursorStyle::ResizeColumn => (&SIZEWE, IDC_SIZEWE),
        CursorStyle::ResizeUp
        | CursorStyle::ResizeDown
        | CursorStyle::ResizeUpDown
        | CursorStyle::ResizeRow => (&SIZENS, IDC_SIZENS),
        CursorStyle::ResizeUpLeftDownRight => (&SIZENWSE, IDC_SIZENWSE),
        CursorStyle::ResizeUpRightDownLeft => (&SIZENESW, IDC_SIZENESW),
        CursorStyle::ResizeUpLeft | CursorStyle::ResizeDownRight => (&SIZENWSE, IDC_SIZENWSE),
        CursorStyle::ResizeUpRight | CursorStyle::ResizeDownLeft => (&SIZENESW, IDC_SIZENESW),
        CursorStyle::OperationNotAllowed => (&NO, IDC_NO),
        _ => (&ARROW, IDC_ARROW),
    };
    Some(
        *(*lock.get_or_init(|| {
            HCURSOR(
                unsafe { LoadImageW(None, name, IMAGE_CURSOR, 0, 0, LR_DEFAULTSIZE | LR_SHARED) }
                    .log_err()
                    .unwrap_or_default()
                    .0,
            )
            .into()
        })),
    )
}

/// This function is used to configure the dark mode for the window built-in title bar.
pub(crate) fn configure_dwm_dark_mode(hwnd: HWND, appearance: WindowAppearance) {
    let dark_mode_enabled: BOOL = match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => true.into(),
        WindowAppearance::Light | WindowAppearance::VibrantLight => false.into(),
    };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_mode_enabled as *const _ as _,
            std::mem::size_of::<BOOL>() as u32,
        )
        .log_err();
    }
}

#[inline]
pub(crate) fn logical_point(x: f32, y: f32, scale_factor: f32) -> Point<Pixels> {
    Point {
        x: px(x / scale_factor),
        y: px(y / scale_factor),
    }
}

// https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/apply-windows-themes
/// The app's own appearance when it sets one (POWERMOVE P-APPEARANCE):
/// 0 follows the system, 1 is light, 2 is dark.
static APPEARANCE_OVERRIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// The appearance the app chose ([`set_appearance_override`]), if any.
pub fn appearance_override() -> Option<WindowAppearance> {
    match APPEARANCE_OVERRIDE.load(std::sync::atomic::Ordering::Acquire) {
        1 => Some(WindowAppearance::Light),
        2 => Some(WindowAppearance::Dark),
        _ => None,
    }
}

/// Main thread: every window takes `appearance` (or the system's again for
/// `None`), as an app's `NSAppearance` does on macOS. Each window hears it
/// as it hears the system's theme change, on its next message.
pub fn set_appearance_override(appearance: Option<WindowAppearance>) {
    use windows::Win32::{
        System::Threading::GetCurrentThreadId,
        UI::WindowsAndMessaging::{EnumThreadWindows, PostMessageW, WM_SETTINGCHANGE},
    };
    let value = match appearance {
        None => 0,
        Some(WindowAppearance::Light | WindowAppearance::VibrantLight) => 1,
        Some(WindowAppearance::Dark | WindowAppearance::VibrantDark) => 2,
    };
    APPEARANCE_OVERRIDE.store(value, std::sync::atomic::Ordering::Release);
    static AREA: &[u16] = &[
        b'I' as u16, b'm' as u16, b'm' as u16, b'e' as u16, b'r' as u16, b's' as u16,
        b'i' as u16, b'v' as u16, b'e' as u16, b'C' as u16, b'o' as u16, b'l' as u16,
        b'o' as u16, b'r' as u16, b'S' as u16, b'e' as u16, b't' as u16, 0,
    ];
    unsafe extern "system" fn post(window: HWND, _: LPARAM) -> windows::core::BOOL {
        // SAFETY: a static NUL-terminated area name, as the system sends.
        let _ = unsafe {
            PostMessageW(Some(window), WM_SETTINGCHANGE, WPARAM(0), LPARAM(AREA.as_ptr() as isize))
        };
        windows::core::BOOL(1)
    }
    // SAFETY: enumerates this thread's top-level windows.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(post), LPARAM(0)) };
}

#[inline]
pub(crate) fn system_appearance() -> Result<WindowAppearance> {
    if let Some(appearance) = appearance_override() {
        return Ok(appearance);
    }
    let ui_settings = UISettings::new()?;
    let foreground_color = ui_settings.GetColorValue(UIColorType::Foreground)?;
    // If the foreground is light, then is_color_light will evaluate to true,
    // meaning Dark mode is enabled.
    if is_color_light(&foreground_color) {
        Ok(WindowAppearance::Dark)
    } else {
        Ok(WindowAppearance::Light)
    }
}

#[inline(always)]
fn is_color_light(color: &Color) -> bool {
    ((5 * color.G as u32) + (2 * color.R as u32) + color.B as u32) > (8 * 128)
}

/// Powermove (P-WINDOWS): development builds started with
/// `PM_NATIVE_BACKGROUND=1` run out of sight, for tests while the person
/// uses the computer: every window is cloaked (DWM still draws it, for a
/// capture, but it is not on screen and takes no input) and none is ever
/// brought forward or activated.
pub fn background() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        (cfg!(debug_assertions) || cfg!(feature = "background-mode"))
            && std::env::var("PM_NATIVE_BACKGROUND").as_deref() == Ok("1")
    })
}

/// Powermove (P-WINDOWS): in a background run, anything that brings a window
/// of this process forward anyway (a web view focusing itself, a system
/// dialog) hands the foreground straight back to the window that had it.
pub(crate) fn guard_foreground() {
    use std::cell::Cell;
    use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    thread_local! {
        /// The last foreground window of another process.
        static THEIRS: Cell<isize> = const { Cell::new(0) };
    }
    unsafe extern "system" fn foreground(
        _: HWINEVENTHOOK,
        _: u32,
        hwnd: HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        let mut pid = 0;
        // SAFETY: plain queries; a stale handle answers 0.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid != std::process::id() {
            THEIRS.with(|t| t.set(hwnd.0 as isize));
            return;
        }
        let theirs = HWND(THEIRS.with(Cell::get) as _);
        if !theirs.is_invalid() {
            log::warn!("background run: a window came forward; giving the foreground back");
            // SAFETY: this process is the foreground one, so it may set it.
            unsafe {
                let _ = SetForegroundWindow(theirs);
            }
        }
    }
    // SAFETY: a plain query.
    THEIRS.with(|t| t.set(unsafe { GetForegroundWindow() }.0 as isize));
    // SAFETY: an out-of-context hook, delivered on this thread's message
    // loop; it lasts as long as the process.
    unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        );
    }
}
