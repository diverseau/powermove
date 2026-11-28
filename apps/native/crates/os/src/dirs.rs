//! The user's folders.

use std::path::PathBuf;

/// The user's home folder, from their account (not the environment) where
/// the system keeps one.
pub fn home() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        // SAFETY: getpwuid returns a pointer to static storage or null; the
        // directory is copied out before anything else is called.
        unsafe {
            let entry = libc::getpwuid(libc::getuid());
            (!entry.is_null() && !(*entry).pw_dir.is_null()).then(|| {
                use std::os::unix::ffi::OsStrExt;
                PathBuf::from(std::ffi::OsStr::from_bytes(
                    std::ffi::CStr::from_ptr((*entry).pw_dir).to_bytes(),
                ))
            })
        }
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
    }
    #[cfg(windows)]
    {
        known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Profile)
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
    }
}

/// Where apps keep their own data for this user: `~/Library/Application
/// Support` on macOS, the roaming application data folder on Windows.
pub fn application_support() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    return home().map(|h| h.join("Library/Application Support"));
    #[cfg(windows)]
    return known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_RoamingAppData)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from));
    #[cfg(not(any(target_os = "macos", windows)))]
    return std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| h.join(".local/share")));
}

/// Data that stays on this computer (locks, caches that must survive the
/// system's cleaning): Application Support on macOS, the local application
/// data folder on Windows.
pub fn local_application_support() -> Option<PathBuf> {
    #[cfg(windows)]
    return known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    #[cfg(not(windows))]
    return application_support();
}

#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut path = std::ptr::null_mut();
    // SAFETY: the returned string is read up to its NUL, then freed.
    unsafe {
        if SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path) != 0 || path.is_null() {
            if !path.is_null() {
                CoTaskMemFree(path.cast());
            }
            return None;
        }
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        let folder = std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Some(PathBuf::from(folder))
    }
}
