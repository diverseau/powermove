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

/// The person's computer as the app's text names it: "this Mac", and on
/// Windows "this PC".
pub const THIS_COMPUTER: &str = if cfg!(windows) { "this PC" } else { "this Mac" };

/// The app that shows files: Finder, and on Windows File Explorer.
pub const FILE_MANAGER: &str = if cfg!(windows) { "File Explorer" } else { "Finder" };
/// The command that shows a file where it is, in [`FILE_MANAGER`].
pub const SHOW_IN_FILES: &str = if cfg!(windows) {
    "Show in File Explorer"
} else {
    "Show in Finder"
};

/// `$mac` on macOS, `$pc` on Windows: a line that names the computer, both
/// written out so each reads as it is shown.
#[macro_export]
macro_rules! mac_or_pc {
    ($mac:expr, $pc:expr $(,)?) => {
        if cfg!(windows) { $pc } else { $mac }
    };
}
