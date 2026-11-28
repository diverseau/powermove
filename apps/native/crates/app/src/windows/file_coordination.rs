//! Project writes and the Recycle Bin on Windows. Windows has no file
//! coordination: a program presenting a file holds it open, and a save
//! that meets a sharing violation reports it. So every write goes ahead at
//! once, uncoordinated (`work(false)`).
use pm_kernel::project_io::{SharedWriteCoordinator, TrashHook, WriteCoordinator};
use std::path::Path;
use std::sync::Arc;

/// The kernel's write coordinator: none to wait for on Windows.
pub fn system() -> SharedWriteCoordinator {
    SharedWriteCoordinator(Arc::new(System))
}

struct System;
impl WriteCoordinator for System {
    fn coordinate(&self, _path: &Path, work: &mut dyn FnMut(bool)) {
        work(false);
    }
}

/// The person's Recycle Bin, where the kernel puts versions of a project a
/// save no longer needs instead of deleting them. An error where the volume
/// has none (a network share): the kernel then leaves the file and lists it.
/// The Recycle Bin keeps no path to hand back, so the answer is where the
/// file was.
pub fn trash() -> TrashHook {
    TrashHook(Arc::new(|path: &Path| {
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            SHFILEOPSTRUCTW, SHFileOperationW,
        };
        let absolute = std::path::absolute(path)?;
        // A volume without a Recycle Bin (a network share) would delete
        // outright: refused, so the kernel leaves the file where it is.
        // (A file larger than the bin's limit is still deleted; project
        // versions are far below it.)
        if !has_recycle_bin(&absolute) {
            return Err(std::io::Error::other("This volume has no Recycle Bin"));
        }
        // Double-NUL-terminated, as the operation takes a list.
        let from: Vec<u16> = absolute
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain([0, 0])
            .collect();
        let mut operation = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: the list outlives the call; no window is shown.
        let result = unsafe { SHFileOperationW(&mut operation) };
        if result != 0 || operation.fAnyOperationsAborted != 0 {
            return Err(std::io::Error::other(format!(
                "The file couldn’t be moved to the Recycle Bin ({result})"
            )));
        }
        Ok(path.to_owned())
    }))
}

fn has_recycle_bin(path: &Path) -> bool {
    use windows_sys::Win32::{
        Storage::FileSystem::GetVolumePathNameW,
        UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW},
    };
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    let mut root = [0u16; 512];
    // SAFETY: NUL-terminated input, an output buffer of the length given.
    unsafe {
        if GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) == 0 {
            return false;
        }
        let mut info = SHQUERYRBINFO {
            cbSize: size_of::<SHQUERYRBINFO>() as u32,
            i64Size: 0,
            i64NumItems: 0,
        };
        SHQueryRecycleBinW(root.as_ptr(), &mut info) == 0
    }
}
