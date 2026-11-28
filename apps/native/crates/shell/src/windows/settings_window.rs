//! Settings as a window of its own on Windows: the sections in a drawn
//! sidebar beside the page, sized and tiled as the AppKit window is
//! (`settings_model.rs` holds what both share).

pub use crate::settings_model::*;

/// The page's side inset: the header's tile and the cards start here.
pub fn page_inset() -> f64 {
    st().page_inset as f64
}

/// The section Settings was last left on: it opens where it was.
pub fn remembered_section() -> Option<String> {
    std::fs::read_to_string(section_file()?)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
pub fn remember_section(id: &str) {
    if let Some(path) = section_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, id);
    }
}
fn section_file() -> Option<std::path::PathBuf> {
    Some(
        pm_os::dirs::local_application_support()?
            .join("Powermove")
            .join("settings-section"),
    )
}
