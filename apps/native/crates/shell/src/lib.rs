//! Shell contracts run headlessly; AppKit/GPUI presentation is macOS-only.
pub mod agent_launcher;
/// Settings › General › "Open projects in": Separate windows (the default,
/// owner 2026-11-25) or Tabs. The app sets it from the setting at launch and
/// whenever it changes; the next project opened follows it.
static TABS_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Projects open as tabs of the window in use (else each in a window of its own).
pub fn tabs_mode() -> bool {
    TABS_MODE.load(std::sync::atomic::Ordering::Relaxed)
}
/// Development builds: a review's Open Projects In (`--open tabs:on`),
/// over the profile's setting.
static REVIEW_TABS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
pub fn review_tabs() -> Option<bool> {
    match REVIEW_TABS.load(std::sync::atomic::Ordering::Relaxed) {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}
pub fn set_review_tabs(tabs: bool) {
    REVIEW_TABS.store(if tabs { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    set_tabs_mode(tabs);
}
/// The background test mode (`PM_NATIVE_BACKGROUND`): windows stay cloaked
/// and nothing the app shows takes the front.
#[cfg(windows)]
pub fn background() -> bool {
    gpui_windows::background()
}
/// Sets the mode for the projects opened from now on.
pub fn set_tabs_mode(tabs: bool) {
    TABS_MODE.store(tabs, std::sync::atomic::Ordering::Relaxed);
}
pub mod input;
pub mod drag;
pub mod agent_menu;
pub mod area;
pub mod brand;
pub mod ease;
pub mod grade;
pub mod integration;
pub mod keyboard;
pub mod keymap;
pub mod kit;
pub mod layout;
#[cfg_attr(windows, path = "windows/host.rs")]
mod macos;
/// The tokens that do not change with the appearance (sizes, text steps,
/// ink steps, fixed art colours): readable on any thread, without AppKit.
pub fn scale() -> &'static pm_design::Tokens {
    static SCALE: std::sync::OnceLock<pm_design::Tokens> = std::sync::OnceLock::new();
    SCALE.get_or_init(|| pm_design::Tokens::new(pm_design::Scheme::Dark, Default::default()))
}
pub mod menu;
pub mod menu_input;
pub mod motion;
pub mod pill;
#[cfg(target_os = "macos")]
pub mod slot_stage;
#[cfg_attr(windows, path = "windows/native.rs")]
mod native;
pub mod agent_chooser_model;
mod native_model;
#[cfg_attr(windows, path = "windows/native_control.rs")]
pub mod native_control;
pub mod scopes;
pub mod session;
#[cfg_attr(windows, path = "windows/region_pick.rs")]
pub mod region_pick;
mod settings_model;
#[cfg_attr(windows, path = "windows/settings_window.rs")]
pub mod settings_window;
pub mod icons;
pub mod symbol;
pub mod telemetry;
#[cfg_attr(windows, path = "windows/text.rs")]
pub mod text;
pub mod theme;
pub mod transient;
pub mod typing;
pub mod view;
pub mod welcome;
pub mod welcome_view;
pub mod workspace;
pub use macos::open_editor_tab;
pub use native::{
    composer_passes, front_restoring, restore_arranging, set_front_restoring, window_shown,
};
pub use agent_chooser_model::Spec as ChooserSpec;
pub use native::{
    ExtensionAddMenuItem, ExtensionMenuItem, ExtensionMenuSection, ExtensionToolbarItem,
    ExtensionToolbarMod, install_menus,
};
#[cfg(target_os = "macos")]
pub use native::{
    bring_forward, quit_blocker_window, set_extension_menus, set_quit_hook, show_in_tab_group,
};
#[cfg(windows)]
pub use native::{
    NativeWindow, app_activations, app_activity, bring_forward, defer, front_native_window, quit,
    quit_blocker_window, set_quit_hook, show_in_tab_group, terminate,
};
pub(crate) use macos::open_settings;
pub use macos::{
    Finish, Gate, OpenUrls, left_button_held, open_editor, run, run_gated, run_integrated, smoke,
    tokens,
};
#[cfg(target_os = "macos")]
pub use macos::run_with_device;
#[cfg(debug_assertions)]
pub use macos::capture_app;
pub use native::{
    ADD, AgentStatus, Command, ExportActivity, Host, MenuEntry, SHAPES, TaskStatus, check_view3d,
    document_subtitle, flush_typing, front_window_id, history_titles, live_window_ids,
    opens_in_place, project_menu_entries, send_menu_command, system_accent, zoom_limit,
};
pub use native_model::FlowchartRow;
#[cfg(windows)]
pub use native::{
    agent_menu_windows, apply_tabs_mode, extension_menus, popover_frame, request_close, resize_from_top,
    set_extension_menus, set_viewer_preference, viewer_preference, window_backdrop,
};
#[cfg(target_os = "macos")]
pub use native::{
    accent_color, agent_menu_windows, apply_tabs_mode, capture_agent_picker,
    check_palette_typing, editor_window_tabbing, native_color, popover_frame, request_close,
    resize_from_top, set_viewer_preference, viewer_preference, viewer_slot, viewer_window,
    window_backdrop,
};

#[cfg(all(test, target_os = "macos"))]
mod utility_capture_tests;

// Keep pure model and headless dock regressions available under `cargo test --lib`.
// The standalone native-window harnesses are intentionally separate.
#[cfg(test)]
extern crate self as pm_shell;
#[cfg(test)]
#[path = "../tests/models.rs"]
mod regression_models;
#[cfg(test)]
#[path = "../tests/shell2.rs"]
mod regression_shell2;
#[cfg(test)]
#[path = "../tests/shell3.rs"]
mod regression_shell3;
#[cfg(test)]
#[path = "../tests/docking_electron.rs"]
mod regression_docking_electron;
#[cfg(test)]
#[path = "../tests/docking_main.rs"]
mod regression_docking_main;
#[cfg(test)]
#[path = "../tests/docking_feel.rs"]
mod regression_docking_feel;
#[cfg(test)]
#[path = "../tests/dock_scroll.rs"]
mod regression_dock_scroll;
#[cfg(windows)]
#[path = "windows/sheet.rs"]
pub mod sheet;
#[cfg(windows)]
#[path = "windows/popup_menu.rs"]
pub mod popup_menu;
#[cfg(windows)]
#[path = "windows/canvas_text.rs"]
pub mod canvas_text;
#[cfg(windows)]
#[path = "windows/spelling.rs"]
pub mod spelling;
#[cfg(windows)]
#[path = "windows/tab_group.rs"]
pub mod tab_group;
#[cfg(windows)]
#[path = "windows/picker_menu.rs"]
pub mod picker_menu;
#[cfg(windows)]
#[path = "windows/toolbar.rs"]
pub mod toolbar;
#[cfg(windows)]
#[path = "windows/menu_bar.rs"]
pub mod menu_bar;
#[cfg(windows)]
#[path = "windows/workspace_sheet.rs"]
mod workspace_sheet;
#[cfg(windows)]
#[path = "windows/backdrop.rs"]
pub mod backdrop;
#[cfg(windows)]
#[path = "windows/glass.rs"]
mod glass;
#[cfg(windows)]
#[path = "windows/links.rs"]
pub mod links;
#[cfg(windows)]
#[path = "windows/transport.rs"]
pub mod transport;
#[cfg(windows)]
#[path = "windows/viewer.rs"]
pub mod viewer_slot;
pub mod stage;
pub mod wave;
