//! A second launch on Windows: the browser opening a `powermove://` link (the
//! sign-in and billing returns), Explorer opening a project, the shortcut
//! clicked again. The Powermove already running on the profile takes what it
//! was given, as LaunchServices hands a running Mac app its URLs, and the new
//! process ends. Each running app listens on a message-only window named for
//! its profile; a launch finds it and sends its URLs in a `WM_COPYDATA`.
use std::{cell::RefCell, path::Path, sync::OnceLock};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW},
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, FindWindowExW,
        GetWindowThreadProcessId, HWND_MESSAGE, RegisterClassW, SMTO_ABORTIFHUNG,
        SendMessageTimeoutW, WM_COPYDATA, WNDCLASSW,
    },
};

const CLASS: &str = "Powermove.Links";
/// The message's tag ("PMLK"): anything else sent to the window is not ours.
const TAG: usize = 0x504d_4c4b;

/// The profile this app runs on (`serve`), and the links its launch was given.
static CLAIMED: OnceLock<(Vec<u16>, Vec<String>)> = OnceLock::new();

thread_local! {
    static SINK: RefCell<Option<Box<dyn Fn(Vec<String>)>>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn name(profile: &Path) -> Vec<u16> {
    wide(&format!("Powermove {}", profile.to_string_lossy().to_lowercase()))
}

/// Hands `urls` (none: the app is only asked to come forward) to the app
/// already running on `profile`, true when one took them.
pub fn forward(profile: &Path, urls: &[String]) -> bool {
    let class = wide(CLASS);
    let name = name(profile);
    // SAFETY: plain Win32 calls; `data` and `body` outlive the synchronous send.
    unsafe {
        let target = FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), class.as_ptr(), name.as_ptr());
        if !target.is_null() {
            // The browser or Explorer gave this launch the foreground: the app
            // may take it to show what it was sent.
            let mut pid = 0;
            GetWindowThreadProcessId(target, &mut pid);
            AllowSetForegroundWindow(pid);
            let body: Vec<u16> = urls.join("\n").encode_utf16().collect();
            let data = COPYDATASTRUCT {
                dwData: TAG,
                cbData: (body.len() * 2) as u32,
                lpData: body.as_ptr() as *mut _,
            };
            let mut taken = 0;
            if SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                0,
                &raw const data as LPARAM,
                SMTO_ABORTIFHUNG,
                5000,
                &mut taken,
            ) != 0
                && taken != 0
            {
                return true;
            }
        }
    }
    false
}

/// This app runs on `profile`: `listen` serves it, and delivers `urls`, the
/// links this launch was given.
pub fn serve(profile: &Path, urls: Vec<String>) {
    let _ = CLAIMED.set((name(profile), urls));
}

/// Serves the profile (`serve`) on this (the main) thread: each second launch's
/// URLs go to `sink`, the first being this launch's own. Nothing when the app
/// serves no profile.
pub fn listen(sink: impl Fn(Vec<String>) + 'static) {
    let Some((name, urls)) = CLAIMED.get() else {
        return;
    };
    SINK.with(|s| *s.borrow_mut() = Some(Box::new(sink)));
    if !urls.is_empty() {
        deliver(urls.clone());
    }
    let class = wide(CLASS);
    // SAFETY: registers a class whose procedure is `receive` and makes a
    // message-only window of it; both live as long as the app.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(receive);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if window.is_null() {
            eprintln!("links from a second launch won't reach this app");
        }
    }
}

fn deliver(urls: Vec<String>) {
    SINK.with(|s| {
        if let Some(sink) = &*s.borrow() {
            sink(urls);
        }
    });
}

unsafe extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_COPYDATA {
        // SAFETY: WM_COPYDATA's lparam is a COPYDATASTRUCT valid for the call.
        let data = unsafe { &*(l as *const COPYDATASTRUCT) };
        if data.dwData == TAG {
            let text = if data.lpData.is_null() || data.cbData < 2 {
                String::new()
            } else {
                // SAFETY: `cbData` bytes of UTF-16 at `lpData`, copied out here.
                String::from_utf16_lossy(unsafe {
                    std::slice::from_raw_parts(data.lpData as *const u16, data.cbData as usize / 2)
                })
            };
            deliver(text.split('\n').filter(|u| !u.is_empty()).map(str::to_owned).collect());
            return 1;
        }
    }
    // SAFETY: everything else gets the default handling.
    unsafe { DefWindowProcW(window, message, w, l) }
}
