//! What the readers and workers need from the OS, on every platform:
//! positional reads, page-aligned allocation, and thread priority.

#[cfg(unix)]
pub use std::os::unix::fs::FileExt;

/// `pread` on Windows: `seek_read` until the buffer is full. Windows also
/// moves the file cursor, which no reader here relies on.
#[cfg(windows)]
pub trait FileExt {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> std::io::Result<()>;
    fn write_all_at(&self, buf: &[u8], offset: u64) -> std::io::Result<()>;
}

#[cfg(windows)]
impl FileExt for std::fs::File {
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        use std::os::windows::fs::FileExt as _;
        while !buf.is_empty() {
            match self.seek_read(buf, offset) {
                Ok(0) => {
                    return Err(Error::new(
                        ErrorKind::UnexpectedEof,
                        "failed to fill whole buffer",
                    ));
                }
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn write_all_at(&self, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        use std::os::windows::fs::FileExt as _;
        while !buf.is_empty() {
            match self.seek_write(buf, offset) {
                Ok(0) => {
                    return Err(Error::new(ErrorKind::WriteZero, "failed to write whole buffer"));
                }
                Ok(n) => {
                    buf = &buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// `len` bytes aligned to `align`, or null; freed with [`free_aligned`].
pub unsafe fn alloc_aligned(len: usize, align: usize) -> *mut u8 {
    #[cfg(unix)]
    unsafe {
        let mut p: *mut libc::c_void = std::ptr::null_mut();
        if libc::posix_memalign(&mut p, align, len) != 0 {
            return std::ptr::null_mut();
        }
        p as *mut u8
    }
    #[cfg(windows)]
    unsafe {
        libc::aligned_malloc(len, align) as *mut u8
    }
}

pub unsafe fn free_aligned(p: *mut u8) {
    #[cfg(unix)]
    unsafe {
        libc::free(p as *mut libc::c_void)
    }
    #[cfg(windows)]
    unsafe {
        libc::aligned_free(p as *mut libc::c_void)
    }
}

/// How urgent a worker thread's work is (macOS quality-of-service classes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qos {
    /// Frames someone is waiting to see (scrubbing, playback).
    UserInteractive,
    /// Long-running background work (content hashes).
    Utility,
}

/// Sets the calling thread's priority for `qos`: its QoS class on macOS; on
/// Windows above normal for interactive work and background mode (lower CPU
/// and I/O priority) for utility work.
pub fn set_thread_qos(qos: Qos) {
    #[cfg(target_os = "macos")]
    unsafe {
        libc::pthread_set_qos_class_self_np(
            match qos {
                Qos::UserInteractive => libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
                Qos::Utility => libc::qos_class_t::QOS_CLASS_UTILITY,
            },
            0,
        );
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
            THREAD_PRIORITY_ABOVE_NORMAL,
        };
        SetThreadPriority(
            GetCurrentThread(),
            match qos {
                Qos::UserInteractive => THREAD_PRIORITY_ABOVE_NORMAL,
                Qos::Utility => THREAD_MODE_BACKGROUND_BEGIN,
            },
        );
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = qos;
}
