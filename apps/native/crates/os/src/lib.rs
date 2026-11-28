//! The operating-system calls the app's crates make beyond std, with one
//! meaning on macOS and on Windows: file identity and stamps, advisory
//! locks, owner-only modes, volumes, processes, the host's name and the
//! user's folders. Unix delegates to std's extensions and libc; Windows to
//! Win32.

#[cfg(windows)]
pub mod beneath;
pub mod dirs;
pub mod fs;
pub mod process;
pub mod random;
pub mod volume;
