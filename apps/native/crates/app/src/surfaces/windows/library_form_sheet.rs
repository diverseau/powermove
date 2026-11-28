//! The New Project sheet on Windows, row for row as the AppKit one is, in
//! the GPUI form the shared `Sheet` builder draws.
use crate::sheets::{OpenSheet, Sheet};

/// The aspect Link's state for the form's current lock (macOS also sets its
/// symbol and tip; the Windows row is a switch named for what it does).
pub fn show_link(open: &OpenSheet, form: &super::form::NewProjectForm) {
    open.set_text("link", &(form.linked == Some(true)).to_string());
}

/// S018's fields; publication and validation stay NewProjectForm's.
pub fn new_project_sheet(form: &super::form::NewProjectForm, tokens: &pm_design::Tokens, _mtm: ()) -> Sheet {
    use super::form::*;
    let errors = form.validation();
    let enabled = !form.submitting;
    let mut sheet = Sheet::new(SHEET_TITLE, tokens, false);
    sheet.text("name", "Name", &form.name, false, enabled);
    if let Some(error) = errors.name {
        sheet.note(error, error, tokens.colors.danger);
    }
    let mut presets: Vec<String> = pm_builtins::RESOLUTIONS.iter().map(|(label, _, _)| (*label).to_owned()).collect();
    presets.push(CUSTOM_PRESET.to_owned());
    let custom = presets.len() - 1;
    sheet.popup(
        "resolution",
        "Resolution",
        &presets,
        form.preset.filter(|p| *p < custom).unwrap_or(custom),
        enabled,
    );
    // `1920 × 1080`: a size reports when its editing ends.
    sheet.pair(
        "Size",
        [("width", "Width", &form.width), ("height", "Height", &form.height)],
        "",
        enabled,
    );
    let (_, label, _) = form.link_presentation();
    if form.linked.is_some() {
        sheet.toggle("link", label, form.linked == Some(true), enabled);
    }
    if let Some(error) = errors.size {
        sheet.note(error, error, tokens.colors.danger);
    }
    sheet.number("fps", "Frame Rate", &form.fps, "fps", enabled);
    if let Some(error) = errors.fps {
        sheet.note(error, error, tokens.colors.danger);
    }
    sheet.number("duration", "Duration", &form.duration, "s", enabled);
    if let Some(error) = errors.duration {
        sheet.note(error, error, tokens.colors.danger);
    }
    sheet.swatch("background", "Background", crate::sheets::hex_colour(&form.background));
    let (label, create, cancel) = form.buttons();
    sheet.button("cancel", "Cancel", cancel, false, true);
    sheet.button("create", label, create, true, false);
    sheet.footer(&["cancel", "create"], None);
    sheet
}
