//! The system's cryptographic random source: `/dev/urandom` on Unix, the
//! preferred BCrypt generator on Windows.

use std::io;

/// Fills `out` with random bytes from the system source.
#[cfg(unix)]
pub fn fill(out: &mut [u8]) -> io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(out)
}

/// Fills `out` with random bytes from the system source.
#[cfg(windows)]
pub fn fill(out: &mut [u8]) -> io::Result<()> {
    use windows_sys::Win32::Security::Cryptography::{
        BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
    };
    for chunk in out.chunks_mut(u32::MAX as usize) {
        // SAFETY: writes `chunk.len()` bytes into the chunk; a null algorithm
        // handle with the system-preferred flag picks the default generator.
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "BCryptGenRandom failed: {status:#x}"
            )));
        }
    }
    Ok(())
}
