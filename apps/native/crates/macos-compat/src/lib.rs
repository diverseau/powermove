//! The platform-neutral parts of `gpui_macos` the app calls, for the other
//! platforms: the app names this crate `gpui_macos` off macOS, so shared
//! code keeps its calls. Only what means the same everywhere is here (the
//! opt-in launch trace and input-to-photon probe, received drops); calls
//! that take an AppKit window are gated in the app instead.
use std::path::{Path, PathBuf};

/// P-LAUNCH-TRACE, as on macOS (`PM_LAUNCH_TRACE=<file>`). Presented times
/// are not reported here: a milestone marks the moment it is reached.
#[path = "../../../vendor/gpui-ce/crates/gpui_apple/src/launch.rs"]
#[allow(dead_code)]
pub mod launch;

#[cfg(windows)]
pub mod child_window;

/// P-FEEL's input notes. The probe draws its lines where frames reach the
/// glass, which only the macOS backend reports; elsewhere it stays off.
pub mod feel {
    use std::sync::OnceLock;
    use std::time::Instant;

    /// Seconds since the process first asked, a monotonic clock.
    pub fn now() -> f64 {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_secs_f64()
    }
    pub fn enabled() -> bool {
        false
    }
    pub fn note(_input: f64, _kind: &'static str) {}
    pub fn note_now(_kind: &'static str) {}
    pub fn observe(_frame: fn(f32), _input: fn(u8)) {}
}

/// Files a drop delivered as promises the platform wrote for the app. Off
/// macOS a drop hands over the files themselves: no drop is received.
#[derive(Clone, Debug)]
pub struct ReceivedDrop(());
impl ReceivedDrop {
    pub fn for_paths(_paths: &[PathBuf]) -> Option<Self> {
        None
    }
    pub fn owns(&self, _path: &Path) -> bool {
        false
    }
    pub fn keep(&self, _paths: &[PathBuf]) {}
}

/// Removes what earlier drops left in `root`'s incoming folder.
pub fn clear_incoming_drops(root: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(root.join(".incoming")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Offscreen capture windows (macOS only).
pub fn allow_offscreen_windows() {}

/// The split cursor is a system one here.
pub fn split_cursor_is_custom() -> bool {
    false
}
