//! The Windows platform layer: file dialogs, the clipboard, the shell and
//! the quit route, with `platform.rs`'s interface. A file dialog runs on its
//! own thread, owned by the window it was asked for (which it disables, as a
//! sheet holds its window): no modal loop runs inside a GPUI callback.
use std::path::{Path, PathBuf};
use std::rc::Rc;
use windows::Win32::{
    Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, WPARAM},
    System::{
        Com::{CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree},
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
            IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT},
        Threading::GetCurrentThreadId,
    },
    UI::{
        Shell::{
            Common::COMDLG_FILTERSPEC, DragQueryFileW, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST,
            FOS_FORCEFILESYSTEM, FOS_FORCESHOWHIDDEN, FOS_PICKFOLDERS, FileOpenDialog,
            FileSaveDialog, HDROP, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
            SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
        },
        WindowsAndMessaging::{EnumThreadWindows, FlashWindow, PostMessageW, WM_CLOSE},
    },
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR};

/// A window (macOS: its `NSWindow`).
pub use pm_shell::NativeWindow;
pub type NSWindow = NativeWindow;
/// Shared handles, as `Retained` holds AppKit's objects on macOS.
pub type Retained<T> = Rc<T>;
/// The GPU device the app's layers start with: the engine keeps its own.
pub type GpuDevice = ();

/// A window's background under its GPUI content (macOS's names).
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum WindowBackground {
    #[default]
    Opaque,
    Transparent,
    Blurred,
}
/// `macos_window_background`, setting the Windows background it means.
pub trait WindowOptionsExt {
    fn macos_window_background(self, background: WindowBackground) -> Self;
}
impl WindowOptionsExt for gpui::WindowOptions {
    fn macos_window_background(mut self, background: WindowBackground) -> Self {
        self.windows_window_background = match background {
            WindowBackground::Opaque => gpui::WindowsWindowBackground::Opaque,
            WindowBackground::Transparent => gpui::WindowsWindowBackground::Transparent,
            WindowBackground::Blurred => gpui::WindowsWindowBackground::Blurred,
        };
        self
    }
}

static TERMINATE: std::sync::OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
    std::sync::OnceLock::new();
static TERMINATE_HEARD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Call first in `main`: Ctrl+C, Ctrl+Break and the console closing (a
/// launch from a terminal), logoff and shutdown run the quit path
/// ([`terminations`]) instead of killing the process mid-write.
pub fn route_sigterm() {
    TERMINATE.get_or_init(|| async_channel::bounded(1));
    unsafe extern "system" fn handler(_kind: u32) -> windows_sys::core::BOOL {
        if !TERMINATE_HEARD.load(std::sync::atomic::Ordering::Acquire) {
            // No window yet, so nothing is open to close.
            crate::quit_limit::stop_jobs_and_exit(0);
        }
        crate::quit_limit::signalled();
        if let Some((tx, _)) = TERMINATE.get() {
            let _ = tx.try_send(());
        }
        1
    }
    // SAFETY: installs a handler that only touches atomics and a channel.
    unsafe {
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(handler), 1);
    }
}

/// Terminations from [`route_sigterm`], for the quit coordinator.
pub fn terminations() -> async_channel::Receiver<()> {
    TERMINATE_HEARD.store(true, std::sync::atomic::Ordering::Release);
    TERMINATE
        .get_or_init(|| async_channel::bounded(1))
        .1
        .clone()
}

/// The threads running a dialog now, for [`end_all_sheets`].
static DIALOGS: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// What a dialog asks for.
#[derive(Default, Clone)]
struct Ask {
    save: bool,
    files: bool,
    folders: bool,
    multiple: bool,
    hidden: bool,
    title: Option<String>,
    prompt: Option<String>,
    name: Option<String>,
    start: Option<PathBuf>,
    extensions: Vec<String>,
}

/// Runs `ask` on its own thread, owned by `window`; `None` when dismissed.
fn dialog(window: &NSWindow, ask: Ask) -> async_channel::Receiver<Option<Vec<PathBuf>>> {
    let (tx, rx) = async_channel::bounded(1);
    let owner = window.hwnd();
    let _ = std::thread::Builder::new()
        .name("pm-file-dialog".into())
        .spawn(move || {
            // SAFETY: this thread's own apartment, for the dialog's COM objects.
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let me = unsafe { GetCurrentThreadId() };
            DIALOGS.lock().unwrap().push(me);
            let chosen = show(HWND(owner as _), &ask).ok().flatten();
            DIALOGS.lock().unwrap().retain(|t| *t != me);
            let _ = tx.try_send(chosen);
        });
    rx
}

fn show(owner: HWND, ask: &Ask) -> windows::core::Result<Option<Vec<PathBuf>>> {
    // SAFETY: COM calls on objects this thread created; strings outlive the calls.
    unsafe {
        let dialog: IFileDialog = if ask.save {
            CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_ALL)?.cast()?
        } else {
            CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_ALL)?.cast()?
        };
        let mut options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM;
        if !ask.save {
            options |= FOS_FILEMUSTEXIST;
            if ask.folders && !ask.files {
                options |= FOS_PICKFOLDERS;
            }
            if ask.multiple {
                options |= FOS_ALLOWMULTISELECT;
            }
        }
        if ask.hidden {
            options |= FOS_FORCESHOWHIDDEN;
        }
        dialog.SetOptions(options)?;
        if let Some(title) = &ask.title {
            dialog.SetTitle(&HSTRING::from(title.as_str()))?;
        }
        if let Some(prompt) = &ask.prompt {
            dialog.SetOkButtonLabel(&HSTRING::from(prompt.as_str()))?;
        }
        if let Some(name) = &ask.name {
            dialog.SetFileName(&HSTRING::from(name.as_str()))?;
        }
        if let Some(start) = &ask.start
            && let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(
                &HSTRING::from(start.as_os_str()),
                None,
            )
        {
            let _ = dialog.SetFolder(&item);
        }
        // Folder pickers take no file types.
        let pattern: Vec<HSTRING>;
        let label = HSTRING::from(match ask.extensions.len() {
            0 => "All files",
            _ => "Supported files",
        });
        if !(ask.folders && !ask.files) && !ask.extensions.is_empty() {
            let spec = ask
                .extensions
                .iter()
                .map(|e| format!("*.{e}"))
                .collect::<Vec<_>>()
                .join(";");
            pattern = vec![HSTRING::from(spec)];
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(label.as_ptr()),
                pszSpec: PCWSTR(pattern[0].as_ptr()),
            }])?;
            if ask.save
                && let Some(first) = ask.extensions.first()
            {
                dialog.SetDefaultExtension(&HSTRING::from(first.as_str()))?;
            }
        }
        if dialog.Show(Some(owner)).is_err() {
            return Ok(None);
        }
        let path_of = |item: IShellItem| -> windows::core::Result<PathBuf> {
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(name.to_string().unwrap_or_default());
            CoTaskMemFree(Some(name.0 as _));
            Ok(path)
        };
        if ask.save || !ask.multiple {
            return Ok(Some(vec![path_of(dialog.GetResult()?)?]));
        }
        let open: IFileOpenDialog = dialog.cast()?;
        let results = open.GetResults()?;
        let mut paths = vec![];
        for i in 0..results.GetCount()? {
            paths.push(path_of(results.GetItemAt(i)?)?);
        }
        Ok(Some(paths))
    }
}

fn one(rx: async_channel::Receiver<Option<Vec<PathBuf>>>) -> async_channel::Receiver<Option<PathBuf>> {
    let (tx, out) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let path = rx.recv_blocking().ok().flatten().and_then(|p| p.into_iter().next());
        let _ = tx.try_send(path);
    });
    out
}
fn many(rx: async_channel::Receiver<Option<Vec<PathBuf>>>) -> async_channel::Receiver<Vec<PathBuf>> {
    let (tx, out) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let _ = tx.try_send(rx.recv_blocking().ok().flatten().unwrap_or_default());
    });
    out
}

/// An open dialog that takes `.cube` files.
pub fn lut_file(window: &NSWindow) -> async_channel::Receiver<Option<PathBuf>> {
    typed_file(window, "Choose a .cube or .3dl LUT", &["cube", "3dl"])
}

/// Import CDL…'s open dialog: an ASC CDL file.
pub fn cdl_file(window: &NSWindow) -> async_channel::Receiver<Option<PathBuf>> {
    typed_file(
        window,
        "Choose an ASC CDL (.cc, .cdl or .ccc)",
        &["cc", "cdl", "ccc"],
    )
}

fn typed_file(
    window: &NSWindow,
    message: &str,
    types: &[&str],
) -> async_channel::Receiver<Option<PathBuf>> {
    one(dialog(
        window,
        Ask {
            files: true,
            title: Some(message.into()),
            extensions: types.iter().map(|t| t.to_string()).collect(),
            ..Ask::default()
        },
    ))
}

/// Ends every dialog still up (each answered as if dismissed), so a quit no
/// longer waits behind one.
pub fn end_all_sheets() {
    unsafe extern "system" fn close(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: a window of the dialog's thread, asked to close.
        let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        BOOL(1)
    }
    for thread in DIALOGS.lock().unwrap().iter() {
        // SAFETY: enumerates the dialog thread's top-level windows.
        let _ = unsafe { EnumThreadWindows(*thread, Some(close), LPARAM(0)) };
    }
}
pub fn paths(window: &NSWindow, save: bool) -> async_channel::Receiver<Option<PathBuf>> {
    paths_named(window, save, "Project.pmv")
}
pub fn paths_named(
    window: &NSWindow,
    save: bool,
    name: &str,
) -> async_channel::Receiver<Option<PathBuf>> {
    paths_named_in(window, save, name, None)
}
/// [`paths_named`], the dialog starting in `start` when given.
pub fn paths_named_in(
    window: &NSWindow,
    save: bool,
    name: &str,
    start: Option<&Path>,
) -> async_channel::Receiver<Option<PathBuf>> {
    one(dialog(
        window,
        Ask {
            save,
            files: true,
            name: save.then(|| name.to_owned()),
            start: start.map(Path::to_path_buf),
            ..Ask::default()
        },
    ))
}

/// While held, Windows does not throttle the process (EcoQoS), so a project
/// that is opening keeps going when the window is behind others.
pub struct Busy(());
static BUSY: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
fn throttle(allowed: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        ProcessPowerThrottling, SetProcessInformation,
    };
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // SAFETY: a state struct of the size given; an empty control mask hands
    // the decision back to the system.
    unsafe {
        let state = if allowed {
            PROCESS_POWER_THROTTLING_STATE {
                ControlMask: 0,
                ..state
            }
        } else {
            state
        };
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            &state as *const _ as *const _,
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}
impl Busy {
    pub fn begin(_reason: &str) -> Self {
        if BUSY.fetch_add(1, std::sync::atomic::Ordering::AcqRel) == 0 {
            throttle(false);
        }
        Self(())
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        if BUSY.fetch_sub(1, std::sync::atomic::Ordering::AcqRel) == 1 {
            throttle(true);
        }
    }
}

fn shell_open(target: &str) -> bool {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (verb, target) = (wide("open"), wide(target));
    // SAFETY: NUL-terminated strings that outlive the call.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

/// Hands a web link to the default browser.
pub fn open_url(url: &str) -> bool {
    // A development or lane build never opens anything in the person's
    // browser (or another app): it says what it would have opened.
    if !opens_urls(cfg!(debug_assertions), pm_compat_runner::store_install::lane_launch()) {
        eprintln!("Powermove (development build) would open: {url}");
        // The fake URL opener: reviews read what would have opened here.
        if let Some(log) = std::env::var_os("PM_FAKE_URL_LOG") {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
            {
                let _ = writeln!(file, "{url}");
            }
        }
        return true;
    }
    // Web links only: ShellExecute would also run a path or another scheme.
    match url::Url::parse(url) {
        Ok(parsed) if matches!(parsed.scheme(), "https" | "http" | "mailto") => shell_open(url),
        _ => false,
    }
}

/// Only a release build that no lane launched opens URLs.
pub(crate) fn opens_urls(debug: bool, lane: bool) -> bool {
    !debug && !lane
}

/// Import Media: several items at once, filtered to `extensions` when it has any.
pub fn import_paths(
    window: &NSWindow,
    folders: bool,
    multiple: bool,
    extensions: &[&str],
) -> async_channel::Receiver<Vec<PathBuf>> {
    choose_paths(window, folders, multiple, extensions, "Import")
}
/// Import Media's dialog: media files, several at once. (The Windows dialog
/// picks files or folders, not both: a folder of frames is dropped instead.)
pub fn import_media_paths(
    window: &NSWindow,
    extensions: &[&str],
) -> async_channel::Receiver<Vec<PathBuf>> {
    open_panel(window, true, false, true, extensions, "Import")
}

#[cfg(debug_assertions)]
thread_local! {
    static REVIEW_ANSWER: std::cell::RefCell<Option<Vec<PathBuf>>> =
        const { std::cell::RefCell::new(None) };
}
/// Development builds: the next open dialog answers `paths` without showing.
#[cfg(debug_assertions)]
pub fn answer_next_open_panel(paths: Vec<PathBuf>) {
    REVIEW_ANSWER.with(|a| *a.borrow_mut() = Some(paths));
}

/// Files for the Agent panel's Add Attachments.
pub fn attach_paths(window: &NSWindow) -> async_channel::Receiver<Vec<PathBuf>> {
    choose_paths(window, false, true, &[], "Attach")
}

/// An open dialog whose default button reads `prompt`.
pub fn choose_paths(
    window: &NSWindow,
    folders: bool,
    multiple: bool,
    extensions: &[&str],
    prompt: &str,
) -> async_channel::Receiver<Vec<PathBuf>> {
    open_panel(window, !folders, folders, multiple, extensions, prompt)
}

fn open_panel(
    window: &NSWindow,
    files: bool,
    folders: bool,
    multiple: bool,
    extensions: &[&str],
    prompt: &str,
) -> async_channel::Receiver<Vec<PathBuf>> {
    #[cfg(debug_assertions)]
    if let Some(paths) = REVIEW_ANSWER.with(|a| a.borrow_mut().take()) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = tx.try_send(paths);
        return rx;
    }
    many(dialog(
        window,
        Ask {
            files,
            folders,
            multiple,
            prompt: Some(prompt.into()),
            extensions: extensions.iter().map(|e| e.to_string()).collect(),
            ..Ask::default()
        },
    ))
}

/// This process's bundle identifier: the app's id on Windows.
pub fn bundle_id() -> Option<String> {
    Some("computer.iterative.powermove".into())
}

/// The open dialog for v4 extensions (`dialogs.openFolder`, `dialogs.openFiles`).
#[allow(clippy::too_many_arguments)]
pub fn ext_open_dialog(
    window: &NSWindow,
    files: bool,
    folders: bool,
    multiple: bool,
    show_hidden: bool,
    extensions: &[String],
    title: Option<&str>,
    message: Option<&str>,
    default_path: Option<&Path>,
) -> async_channel::Receiver<Option<Vec<PathBuf>>> {
    dialog(
        window,
        Ask {
            files,
            folders,
            multiple,
            hidden: show_hidden,
            title: title
                .filter(|s| !s.is_empty())
                .or(message.filter(|s| !s.is_empty()))
                .map(str::to_owned),
            start: default_path.map(Path::to_path_buf),
            extensions: extensions.to_vec(),
            ..Ask::default()
        },
    )
}

/// The save dialog for v4 extensions (`dialogs.saveFile`).
pub fn ext_save_dialog(
    window: &NSWindow,
    title: Option<&str>,
    message: Option<&str>,
    default_path: Option<&Path>,
    default_name: Option<&str>,
    extensions: &[String],
) -> async_channel::Receiver<Option<PathBuf>> {
    one(dialog(
        window,
        Ask {
            save: true,
            files: true,
            title: title
                .filter(|s| !s.is_empty())
                .or(message.filter(|s| !s.is_empty()))
                .map(str::to_owned),
            name: default_name.filter(|s| !s.is_empty()).map(str::to_owned),
            start: default_path.map(Path::to_path_buf),
            extensions: extensions.to_vec(),
            ..Ask::default()
        },
    ))
}

/// Whether the file's own type, by its extension's registered perceived type,
/// is an image, movie or sound.
fn media_type(path: &Path) -> bool {
    use windows_sys::Win32::UI::Shell::{
        AssocGetPerceivedType,
        Common::{PERCEIVED_TYPE_AUDIO, PERCEIVED_TYPE_IMAGE, PERCEIVED_TYPE_VIDEO},
    };
    let Some(extension) = path.extension() else {
        return false;
    };
    let extension: Vec<u16> = format!(".{}", extension.to_string_lossy())
        .encode_utf16()
        .chain([0])
        .collect();
    let mut kind = 0;
    let mut flags = 0;
    // SAFETY: a NUL-terminated extension and out-pointers to locals.
    let found = unsafe {
        AssocGetPerceivedType(extension.as_ptr(), &mut kind, &mut flags, std::ptr::null_mut())
    };
    found == 0 && matches!(kind, PERCEIVED_TYPE_IMAGE | PERCEIVED_TYPE_VIDEO | PERCEIVED_TYPE_AUDIO)
}
/// A file an agent's reply names, made safe to show: every link resolved, a
/// regular file that is not a program, whose registered type is an image,
/// movie or sound. Disk work: never on the main thread.
pub fn media_document(path: &Path) -> Result<PathBuf, &'static str> {
    const MOVED: &str = "That file couldn’t be found. It may have moved.";
    const REFUSED: &str = "That file isn’t an image, video or sound, so it wasn’t opened.";
    let resolved = std::fs::canonicalize(path).map_err(|_| MOVED)?;
    let metadata = std::fs::symlink_metadata(&resolved).map_err(|_| MOVED)?;
    if !metadata.is_file() || !media_type(&resolved) {
        return Err(REFUSED);
    }
    Ok(resolved)
}
/// Opens a checked media file ([`media_document`]) in the default app for
/// its type.
pub fn open_document(path: &Path) -> bool {
    media_type(path) && shell_open(&path.to_string_lossy())
}
/// Selects `path` in File Explorer.
pub fn reveal(path: &Path) {
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems};
    let path = path.to_path_buf();
    // Explorer can take its time; never on the main thread.
    let _ = std::thread::Builder::new()
        .name("pm-reveal".into())
        .spawn(move || unsafe {
            // SAFETY: an ITEMIDLIST this thread creates and frees.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let list = ILCreateFromPathW(&HSTRING::from(path.as_os_str()));
            if list.is_null() {
                return;
            }
            let _ = SHOpenFolderAndSelectItems(list, None, 0);
            ILFree(Some(list));
        });
}
pub fn history_labels(undo: Option<&str>, redo: Option<&str>) {
    pm_shell::history_titles(undo, redo);
}

// ---- The clipboard.

/// The clipboard, open while held (closed on drop).
struct Clipboard;
impl Clipboard {
    fn open() -> Option<Self> {
        // Another app may hold it for a moment.
        for _ in 0..10 {
            // SAFETY: opened without an owner window, closed on drop.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Some(Clipboard);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }
    /// The bytes of `format`, if present.
    fn bytes(&self, format: u32) -> Option<Vec<u8>> {
        // SAFETY: the clipboard is open; the global is locked while copied.
        unsafe {
            let handle = GetClipboardData(format).ok()?;
            let global = HGLOBAL(handle.0);
            let size = GlobalSize(global);
            let data = GlobalLock(global) as *const u8;
            if data.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(data, size).to_vec();
            let _ = GlobalUnlock(global);
            Some(bytes)
        }
    }
    fn text(&self) -> Option<String> {
        let bytes = self.bytes(CF_UNICODETEXT.0 as u32)?;
        let wide: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|c| *c != 0)
            .collect();
        Some(String::from_utf16_lossy(&wide))
    }
    fn files(&self) -> Vec<PathBuf> {
        // SAFETY: the clipboard is open; the HDROP stays valid while it is.
        unsafe {
            let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) else {
                return vec![];
            };
            let drop = HDROP(handle.0);
            let count = DragQueryFileW(drop, u32::MAX, None);
            (0..count)
                .filter_map(|i| {
                    let len = DragQueryFileW(drop, i, None) as usize;
                    let mut name = vec![0u16; len + 1];
                    let got = DragQueryFileW(drop, i, Some(&mut name)) as usize;
                    (got > 0).then(|| PathBuf::from(String::from_utf16_lossy(&name[..got])))
                })
                .collect()
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened by `Clipboard::open`.
        let _ = unsafe { CloseClipboard() };
    }
}
fn registered(name: &str) -> u32 {
    // SAFETY: a NUL-terminated name.
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}
fn available(format: u32) -> bool {
    // SAFETY: no preconditions.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

#[cfg(debug_assertions)]
thread_local! {
    static REVIEW_BOARD: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}
/// Development builds: Paste reads nothing from the system clipboard while a
/// review names its own (Windows has one clipboard), so a review never reads
/// or overwrites what the person has copied.
#[cfg(debug_assertions)]
pub fn review_pasteboard(name: Option<String>) {
    REVIEW_BOARD.with(|b| *b.borrow_mut() = name);
}
fn reviewing() -> bool {
    #[cfg(debug_assertions)]
    return REVIEW_BOARD.with(|b| b.borrow().is_some());
    #[cfg(not(debug_assertions))]
    false
}

/// `navigator.clipboard`'s text for extensions; called from the realm's thread.
pub fn text_clipboard() -> pm_compat_runner::TextClipboard {
    let reviewing = reviewing();
    std::sync::Arc::new(move |write: Option<&str>| {
        if reviewing {
            return Ok(String::new());
        }
        let board = Clipboard::open().ok_or("The clipboard is in use by another app")?;
        match write {
            Some(text) => {
                let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
                // SAFETY: a moveable global filled while locked, handed to the
                // clipboard (which then owns it).
                unsafe {
                    let _ = EmptyClipboard();
                    let global = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)
                        .map_err(|_| "The text could not be put on the clipboard")?;
                    let data = GlobalLock(global) as *mut u16;
                    std::ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
                    let _ = GlobalUnlock(global);
                    SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(global.0)))
                        .map_err(|_| "The text could not be put on the clipboard")?;
                }
                Ok(String::new())
            }
            None => Ok(board.text().unwrap_or_default()),
        }
    })
}
/// Puts `text` on the clipboard (Copy Setup, Copy Report).
pub fn copy_text(text: &str) {
    let _ = text_clipboard()(Some(text));
}
/// What Paste finds for the importer on the clipboard.
#[derive(Debug, PartialEq)]
pub enum PastedMedia {
    /// Files copied in File Explorer.
    Files(Vec<PathBuf>),
    /// A copied picture in the clipboard's own encoding: PNG, else a
    /// device-independent bitmap (as BMP file bytes).
    Image { data: Vec<u8>, png: bool },
}
fn picture(board: &Clipboard) -> Option<(Vec<u8>, bool)> {
    if let Some(png) = board.bytes(registered("PNG")).filter(|d| !d.is_empty()) {
        return Some((png, true));
    }
    board.bytes(CF_DIB.0 as u32).and_then(|dib| dib_to_bmp(&dib)).map(|bmp| (bmp, false))
}
/// A packed DIB with the file header that makes it a BMP.
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    let bits = u16::from_le_bytes(dib[14..16].try_into().ok()?) as usize;
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let used = u32::from_le_bytes(dib[32..36].try_into().ok()?) as usize;
    let palette = match (used, bits) {
        (0, b) if b <= 8 => (1 << b) * 4,
        (n, _) => n * 4,
    };
    // BI_BITFIELDS keeps three masks after a 40-byte header.
    let masks = if compression == 3 && header == 40 { 12 } else { 0 };
    let offset = 14 + header + masks + palette;
    let mut bmp = Vec::with_capacity(14 + dib.len());
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0; 4]);
    bmp.extend_from_slice(&(offset as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}
fn read_media(board: &Clipboard) -> Option<PastedMedia> {
    let files = board.files();
    if !files.is_empty() {
        return Some(PastedMedia::Files(files));
    }
    picture(board).map(|(data, png)| PastedMedia::Image { data, png })
}
/// Main thread, once per paste. Files win over picture data.
pub fn pasteboard_media() -> Option<PastedMedia> {
    if reviewing() {
        return None;
    }
    read_media(&Clipboard::open()?)
}
pub(crate) enum AgentPaste {
    Files(Vec<PathBuf>),
    Image { board: String, change_count: isize },
}
impl AgentPaste {
    pub(crate) fn into_media(self) -> Result<PastedMedia, String> {
        match self {
            Self::Files(paths) => Ok(PastedMedia::Files(paths)),
            Self::Image { change_count, .. } => {
                let changed =
                    || "The clipboard changed before the image could be attached.".to_owned();
                // SAFETY: no preconditions.
                if unsafe { GetClipboardSequenceNumber() } as isize != change_count {
                    return Err(changed());
                }
                let board = Clipboard::open().ok_or("The clipboard is in use by another app")?;
                let (data, png) = picture(&board).ok_or("The pasted image could not be read.")?;
                drop(board);
                if unsafe { GetClipboardSequenceNumber() } as isize != change_count {
                    return Err(changed());
                }
                Ok(PastedMedia::Image { data, png })
            }
        }
    }
}
/// Agent paste accepts copied pictures/files and existing textual file paths.
pub(crate) fn agent_pasteboard() -> Option<AgentPaste> {
    if reviewing() {
        return None;
    }
    let board = Clipboard::open()?;
    let files = board.files();
    if !files.is_empty() {
        return Some(AgentPaste::Files(files));
    }
    // Only what is advertised here: the picture is read on the worker.
    if available(registered("PNG")) || available(CF_DIB.0 as u32) {
        return Some(AgentPaste::Image {
            board: String::new(),
            // SAFETY: no preconditions.
            change_count: unsafe { GetClipboardSequenceNumber() } as isize,
        });
    }
    let text = board.text()?;
    crate::media::agent_pasted_path(&text).map(|p| AgentPaste::Files(vec![p]))
}
/// A copied bitmap (the `png: false` picture, BMP bytes here) as the PNG the
/// importer keeps. Any thread.
pub fn tiff_to_png(bitmap: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bitmap).ok()?;
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}
fn html_format() -> u32 {
    registered("HTML Format")
}
/// Whether Paste can handle the clipboard without reading image bytes.
pub fn has_pasteboard_content() -> bool {
    if reviewing() {
        return false;
    }
    available(CF_HDROP.0 as u32)
        || available(registered("PNG"))
        || available(CF_DIB.0 as u32)
        || available(html_format()) && pasteboard_figma().is_some()
}
/// The same answer for the menus' state, asked on every frame: the
/// clipboard's types are kept by its sequence number; Figma's HTML is read
/// every time it decides, since a writer can replace it.
pub fn has_pasteboard_content_per_frame() -> bool {
    thread_local! {
        static KNOWN: std::cell::Cell<Option<(u32, bool, bool)>> = const { std::cell::Cell::new(None) };
    }
    if reviewing() {
        return false;
    }
    // SAFETY: no preconditions.
    let count = unsafe { GetClipboardSequenceNumber() };
    let (files_or_images, html) = match KNOWN.with(|k| k.get()).filter(|k| k.0 == count) {
        Some((_, a, b)) => (a, b),
        None => {
            let a = available(CF_HDROP.0 as u32)
                || available(registered("PNG"))
                || available(CF_DIB.0 as u32);
            let b = available(html_format());
            KNOWN.with(|k| k.set(Some((count, a, b))));
            (a, b)
        }
    };
    files_or_images || html && pasteboard_figma().is_some()
}
/// The clipboard's HTML and PNG, for Figma paste.
pub fn pasteboard_figma() -> Option<(String, Option<Vec<u8>>)> {
    if reviewing() {
        return None;
    }
    let board = Clipboard::open()?;
    let raw = board.bytes(html_format())?;
    let html = String::from_utf8_lossy(&raw);
    // "HTML Format" is a header of offsets, then the document.
    let start = html
        .lines()
        .find_map(|l| l.strip_prefix("StartHTML:"))
        .and_then(|n| n.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let html = html
        .get(start..)
        .unwrap_or(&html)
        .trim_end_matches('\0')
        .to_owned();
    if !html.contains("(figma)") {
        return None;
    }
    let png = board.bytes(registered("PNG"));
    Some((html, png))
}

// ---- Quitting.

/// The quit route (macOS: the application delegate that intercepts
/// termination): Quit and Ctrl+Q reach the quit coordinator, and once the
/// quit is allowed the run loop ends.
pub struct QuitDelegate {
    sender: async_channel::Sender<()>,
    allowed: std::cell::Cell<bool>,
}
pub fn quit_guard() -> (Retained<QuitDelegate>, async_channel::Receiver<()>) {
    let (sender, rx) = async_channel::bounded(1);
    (
        Rc::new(QuitDelegate {
            sender,
            allowed: std::cell::Cell::new(false),
        }),
        rx,
    )
}
impl QuitDelegate {
    /// Quit or Ctrl+Q (`pm_shell::set_quit_hook`): to the quit coordinator;
    /// once the quit is allowed, the app ends.
    pub fn chosen(&self) {
        if self.allowed.get() {
            pm_shell::terminate();
            return;
        }
        let _ = self.sender.try_send(());
    }
    pub fn allow(&self) {
        self.allowed.set(true);
    }
    /// Windows has no Quit Apple Event waiting on the outcome.
    pub fn resolve_quit_events(&self, _cancelled: bool) {}
}

/// Development builds only: `--save-dir <dir>` (`PM_NATIVE_REVIEW_SAVE_DIR`)
/// answers the export destination with `<dir>/<suggested name>` and shows no
/// dialog.
fn review_destination(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("PM_NATIVE_REVIEW_SAVE_DIR").filter(|_| cfg!(debug_assertions))?;
    let name = PathBuf::from(name).file_name()?.to_owned();
    Some(PathBuf::from(dir).join(name))
}
/// Development review launches choose export destinations without a dialog.
pub fn reviewing_saves() -> bool {
    review_destination("x").is_some()
}
thread_local! {
    /// Where this session last exported to.
    static LAST_EXPORT_FOLDER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}
pub fn last_export_folder() -> Option<PathBuf> {
    LAST_EXPORT_FOLDER.with(|last| last.borrow().clone())
}
/// Remembers where an export went, for the next one's dialog.
pub fn exported_to(destination: &Path) {
    if let Some(folder) = destination.parent() {
        LAST_EXPORT_FOLDER.with(|l| *l.borrow_mut() = Some(folder.to_path_buf()));
    }
}
pub fn export_destination_in(
    window: &NSWindow,
    folder: bool,
    name: &str,
    directory: Option<&Path>,
) -> async_channel::Receiver<Option<PathBuf>> {
    if let Some(path) = review_destination(name) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = tx.try_send(Some(path));
        return rx;
    }
    if !folder {
        return paths_named_in(window, true, name, directory);
    }
    // The suggestion is authored by the Export model, never a pathname.
    let name = PathBuf::from(name).file_name().map(|s| s.to_owned());
    let chosen = one(dialog(
        window,
        Ask {
            folders: true,
            start: directory.map(Path::to_path_buf),
            ..Ask::default()
        },
    ));
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let path = chosen.recv_blocking().ok().flatten();
        let _ = tx.try_send(path.zip(name).map(|(parent, name)| parent.join(name)));
    });
    rx
}

/// A development lane launched in the background (macOS only).
pub fn would_hold() -> bool {
    false
}
/// Ends `window`'s sheet as if dismissed (it answers nothing). On Windows a
/// sheet is known by the window it belongs to.
pub fn end_sheet(window: &NSWindow, _sheet: &NSWindow) {
    pm_shell::sheet::end(window);
}
/// Shows the app's windows again after a quit hid them.
pub fn show_app() {
    use windows::Win32::UI::WindowsAndMessaging::{SW_SHOWNA, ShowWindow};
    unsafe extern "system" fn show(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: one of this thread's top-level windows.
        let _ = unsafe { ShowWindow(window, SW_SHOWNA) };
        BOOL(1)
    }
    for hidden in HIDDEN.with(|h| std::mem::take(&mut *h.borrow_mut())) {
        let _ = unsafe { show(HWND(hidden as _), LPARAM(0)) };
    }
}
/// Hides every window of the app (a quit that goes on without them).
pub fn hide_app() {
    use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_HIDE, ShowWindow};
    unsafe extern "system" fn hide(window: HWND, _: LPARAM) -> BOOL {
        // SAFETY: one of this thread's top-level windows.
        unsafe {
            if IsWindowVisible(window).as_bool() {
                HIDDEN.with(|h| h.borrow_mut().push(window.0 as isize));
                let _ = ShowWindow(window, SW_HIDE);
            }
        }
        BOOL(1)
    }
    // SAFETY: enumerates this (main) thread's windows.
    let _ = unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(hide), LPARAM(0)) };
}
thread_local! {
    /// Windows a quit hid, shown again if it is cancelled.
    static HIDDEN: std::cell::RefCell<Vec<isize>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// The Win32 window behind a GPUI window.
pub fn ns_window(window: &gpui::Window) -> Option<Retained<NSWindow>> {
    NativeWindow::of(window).map(Rc::new)
}

/// Flashes the taskbar button once when Powermove isn't the active app (a
/// long export finishing in the background); nothing when it is.
pub fn request_attention() {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
    };
    unsafe extern "system" fn first(window: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` points at the caller's local.
        unsafe {
            if IsWindowVisible(window).as_bool() {
                *(found.0 as *mut isize) = window.0 as isize;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    // SAFETY: plain window calls on this (main) thread's windows.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        if pid == std::process::id() {
            return;
        }
        let mut found: isize = 0;
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(first),
            LPARAM(&mut found as *mut isize as isize),
        );
        if found != 0 {
            let _ = FlashWindow(HWND(found as _), true);
        }
    }
}

/// How [`local_time`] writes a moment, in the user's locale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimeText {
    /// "11:12 PM"
    Clock,
    /// "Nov 14"
    Day,
    /// "Nov 14, 11:12 PM"
    DayClock,
    /// The locale's medium date and short time: "14 Nov 2026, 11:12 PM".
    Medium,
}
/// A moment (Unix milliseconds) as local time, written as `kind` says.
pub fn local_time(at_ms: f64, kind: TimeText) -> String {
    use windows_sys::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        Globalization::{
            GetDateFormatEx, GetTimeFormatEx, TIME_NOSECONDS,
        },
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
    let ticks = (at_ms * 10_000.) as i64 + UNIX_EPOCH_TICKS;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    // SAFETY: plain conversions and formatting into local buffers.
    unsafe {
        let (mut utc, mut local): (SYSTEMTIME, SYSTEMTIME) = (std::mem::zeroed(), std::mem::zeroed());
        if FileTimeToSystemTime(&file, &mut utc) == 0
            || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0
        {
            return String::new();
        }
        let date = |format: Option<&str>, flags: u32| {
            let format = format.map(wide);
            let mut out = [0u16; 128];
            let n = GetDateFormatEx(
                std::ptr::null(),
                flags,
                &local,
                format.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
                out.as_mut_ptr(),
                out.len() as i32,
                std::ptr::null(),
            );
            String::from_utf16_lossy(&out[..(n.max(1) - 1) as usize])
        };
        let clock = || {
            let mut out = [0u16; 64];
            let n = GetTimeFormatEx(
                std::ptr::null(),
                TIME_NOSECONDS,
                &local,
                std::ptr::null(),
                out.as_mut_ptr(),
                out.len() as i32,
            );
            String::from_utf16_lossy(&out[..(n.max(1) - 1) as usize])
        };
        match kind {
            TimeText::Clock => clock(),
            TimeText::Day => date(Some("MMM d"), 0),
            TimeText::DayClock => format!("{}, {}", date(Some("MMM d"), 0), clock()),
            TimeText::Medium => {
                format!("{}, {}", date(Some("d MMM yyyy"), 0), clock())
            }
        }
    }
}


/// Whether a mouse button is held now.
pub fn mouse_buttons_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
    // SAFETY: plain queries; the high bit means held.
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|&k| unsafe { GetAsyncKeyState(k as i32) } as u16 & 0x8000 != 0)
}
/// Whether Powermove is the active app (the foreground window is ours).
pub fn app_is_active() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let mut pid = 0;
    // SAFETY: plain queries into a local.
    unsafe {
        let front = GetForegroundWindow();
        !front.is_null() && {
            GetWindowThreadProcessId(front, &mut pid);
            pid == GetCurrentProcessId()
        }
    }
}
/// Whether a screen reader (Narrator, NVDA, JAWS) is running.
pub fn screen_reader_on() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETSCREENREADER, SystemParametersInfoW};
    let mut on = 0i32;
    // SAFETY: writes the local flag.
    unsafe { SystemParametersInfoW(SPI_GETSCREENREADER, 0, (&raw mut on).cast(), 0) };
    on != 0
}
/// The app's active window.
pub fn key_window() -> Option<Retained<NSWindow>> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: a plain query.
    let front = unsafe { GetForegroundWindow() };
    (!front.is_null() && app_is_active()).then(|| Rc::new(NativeWindow::from_hwnd(front as isize)))
}
/// The event being handled's timestamp (none on Windows: callers use now).
pub fn current_event_time() -> Option<f64> {
    None
}
/// Brings the app forward.
pub fn activate_app() {
    if let Some(window) = pm_shell::front_native_window() {
        pm_shell::bring_forward(&window);
    }
}
thread_local! {
    static MAIN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Marks this thread as the app's main one (called once at launch).
pub fn mark_main_thread() {
    MAIN.with(|m| m.set(true));
}
/// Whether this is the main thread.
pub fn on_main_thread() -> bool {
    MAIN.with(std::cell::Cell::get)
}
/// The app's build number (none outside a packaged build).
pub fn bundle_version() -> String {
    option_env!("PM_BUILD_NUMBER").unwrap_or_default().to_owned()
}
/// The process's CPU time so far, user and kernel, in seconds.
pub fn process_cpu_seconds() -> f64 {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: writes the locals for our own process.
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) };
    let seconds = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 10_000_000.;
    seconds(kernel) + seconds(user)
}
