//! What kind of volume a path is on.

use std::path::Path;

/// Whether `path` is on a volume only this computer writes (`MNT_LOCAL`;
/// not a network share on Windows), where an advisory lock is the whole
/// truth. `path` must exist.
pub fn is_local(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: valid path and output storage, read only on success.
        unsafe {
            libc::statfs(c.as_ptr(), stat.as_mut_ptr()) == 0
                && stat.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        use windows_sys::Win32::System::WindowsProgramming::DRIVE_REMOTE;
        let Some(root) = volume_root(path) else {
            return false;
        };
        // SAFETY: a NUL-terminated wide path.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        kind != DRIVE_REMOTE && !path_is_unc(path)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        true
    }
}

/// Whether the volume `path` is on is mounted read-only. `path` must exist.
pub fn is_read_only(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return true;
        };
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        // SAFETY: valid path and output storage, initialized only on success.
        unsafe {
            libc::statvfs(c.as_ptr(), stat.as_mut_ptr()) != 0
                || stat.assume_init().f_flag & libc::ST_RDONLY as libc::c_ulong != 0
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;
        const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;
        let Some(root) = volume_root(path) else {
            return true;
        };
        let mut flags = 0u32;
        // SAFETY: a NUL-terminated root and storage for the flags; the other
        // answers are not asked for.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                std::ptr::null_mut(),
                0,
            )
        };
        ok == 0 || flags & FILE_READ_ONLY_VOLUME != 0
    }
}

/// Whether a sync client's file provider keeps `path` (macOS: a
/// `com.apple.file-provider` attribute; Windows: a cloud files placeholder,
/// as OneDrive and Dropbox make).
pub fn is_provided(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(p) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: a valid C path; the first call sizes the list, the second
        // fills a buffer of that size.
        unsafe {
            let size = libc::listxattr(p.as_ptr(), std::ptr::null_mut(), 0, 0);
            if size <= 0 {
                return false;
            }
            let mut buf = vec![0u8; size as usize];
            let n = libc::listxattr(p.as_ptr(), buf.as_mut_ptr().cast(), buf.len(), 0);
            n > 0
                && buf[..n as usize]
                    .split(|b| *b == 0)
                    .any(|k| k.starts_with(b"com.apple.file-provider"))
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_PINNED, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_UNPINNED, GetFileAttributesW,
            INVALID_FILE_ATTRIBUTES,
        };
        let wide = crate::fs::wide(path);
        // SAFETY: a NUL-terminated wide path.
        let attributes = unsafe { GetFileAttributesW(wide.as_ptr()) };
        attributes != INVALID_FILE_ATTRIBUTES
            && attributes
                & (FILE_ATTRIBUTE_PINNED
                    | FILE_ATTRIBUTE_UNPINNED
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        false
    }
}

/// The root of the volume `path` is on (`C:\`, `\\server\share\`, a mount
/// folder), NUL-terminated.
#[cfg(windows)]
fn volume_root(path: &Path) -> Option<Vec<u16>> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let wide = crate::fs::wide(path);
    let mut root = vec![0u16; 1024];
    // SAFETY: a NUL-terminated path and a buffer of the stated length.
    if unsafe { GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let len = root.iter().position(|c| *c == 0)?;
    root.truncate(len + 1);
    Some(root)
}

#[cfg(windows)]
fn path_is_unc(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(
        path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
    )
}
