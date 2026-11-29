//! Powermove is a Windows (GUI) program: opening it never opens a console
//! window. Its helpers and the tools it runs (engine jobs, FFmpeg, agent
//! runtimes, git) are console programs, and each would open a console
//! window of its own; given a console here they share it instead. So, first
//! thing: the console of whatever started Powermove (a terminal keeps its
//! logs), else one with no window (Windows 11 24H2's `AllocConsoleWithOptions`;
//! older Windows goes without). Standard handles that were already set (a
//! pipe or a file the launcher redirected to) stay as they were.
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

#[repr(C)]
struct AllocConsoleOptions {
    mode: i32,
    use_show_window: i32,
    show_window: u16,
}
/// `ALLOC_CONSOLE_MODE_NO_WINDOW`.
const NO_WINDOW: i32 = 2;

pub fn share() {
    let streams: [STD_HANDLE; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    // SAFETY: plain queries of this process's standard handles.
    let kept: Vec<(STD_HANDLE, HANDLE)> = streams
        .iter()
        .map(|&s| (s, unsafe { GetStdHandle(s) }))
        .filter(|(_, h)| !h.is_null() && *h != INVALID_HANDLE_VALUE)
        .collect();
    // SAFETY: attaches to, or makes, this process's console; the function
    // looked up is called with the signature kernel32 documents for it.
    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            let kernel = GetModuleHandleW(windows_sys::w!("kernel32.dll"));
            if let Some(alloc) = GetProcAddress(kernel, windows_sys::s!("AllocConsoleWithOptions")) {
                type Alloc = unsafe extern "system" fn(*const AllocConsoleOptions, *mut i32) -> i32;
                let alloc: Alloc = std::mem::transmute(alloc);
                let options = AllocConsoleOptions { mode: NO_WINDOW, use_show_window: 0, show_window: 0 };
                let mut result = 0;
                alloc(&options, &mut result);
            }
        }
        for (stream, handle) in kept {
            SetStdHandle(stream, handle);
        }
    }
}
