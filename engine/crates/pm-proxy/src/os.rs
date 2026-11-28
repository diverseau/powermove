//! Process control and volume facts on every platform: pausing a transcoder
//! (SIGSTOP/SIGCONT; NtSuspendProcess/NtResumeProcess on Windows), free disk
//! space, and staging a frame under a numbered name.

use std::path::Path;
use std::process::Child;

/// Pauses (`true`) or resumes (`false`) `child`.
#[cfg(unix)]
pub fn pause(child: &Child, pause: bool) -> std::io::Result<()> {
    let signal = if pause { libc::SIGSTOP } else { libc::SIGCONT };
    // SAFETY: the pid belongs to this child, and the signal is SIGSTOP or SIGCONT.
    if unsafe { libc::kill(child.id() as i32, signal) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub fn pause(child: &Child, pause: bool) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    type Call = unsafe extern "system" fn(*mut std::ffi::c_void) -> i32;
    let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
    let name: &[u8] = if pause {
        b"NtSuspendProcess\0"
    } else {
        b"NtResumeProcess\0"
    };
    // SAFETY: ntdll is mapped into every process; both exports take a
    // process handle and return an NTSTATUS. The child's handle is live.
    let status = unsafe {
        let module = GetModuleHandleW(ntdll.as_ptr());
        let Some(call) = GetProcAddress(module, name.as_ptr()) else {
            return Err(std::io::Error::other("ntdll has no process suspension"));
        };
        let call: Call = std::mem::transmute(call);
        call(child.as_raw_handle())
    };
    if status < 0 {
        return Err(std::io::Error::other(format!(
            "process suspension failed: NTSTATUS {status:#x}"
        )));
    }
    Ok(())
}

/// (available, capacity) on the volume containing `path`.
#[cfg(unix)]
#[allow(clippy::useless_conversion)] // fsblkcnt_t differs between Darwin and Linux.
pub fn free_bytes(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::other("NUL in store path"))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL terminated; stat points to writable storage.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: successful statvfs initializes the result.
    let stat = unsafe { stat.assume_init() };
    Ok((
        u64::from(stat.f_bavail).saturating_mul(stat.f_frsize),
        u64::from(stat.f_blocks).saturating_mul(stat.f_frsize),
    ))
}

#[cfg(windows)]
pub fn free_bytes(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut available, mut capacity) = (0u64, 0u64);
    // SAFETY: a NUL-terminated path and two writable counters.
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            &mut capacity,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error());
    }
    Ok((available, capacity))
}

/// `link` names `original`'s frame: a symbolic link on Unix; on Windows a
/// hard link (no privilege needed on one volume), else a copy.
pub fn stage_frame(original: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(original, link)
    }
    #[cfg(windows)]
    {
        std::fs::hard_link(original, link).or_else(|_| std::fs::copy(original, link).map(|_| ()))
    }
}
