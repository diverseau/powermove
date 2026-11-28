//! The first run on the stage, on Windows. The stage's film is drawn by the
//! wave renderer, which has no Direct3D backend yet: `open` says so and the
//! first run shows its steps in the Welcome window instead, as it does on
//! macOS when the stage cannot open. Help › Replay Intro has nothing to
//! replay until then.
use pm_shell::welcome::Frame;
use pm_shell::welcome_view::OnAction;
use std::rc::Rc;

/// A sound the film's cue sheet reached (macOS: `stage::OnSound`).
pub type OnSound = Rc<dyn Fn(&str, &mut gpui::App)>;

/// The stage and the card on it (never made on Windows yet).
#[derive(Clone)]
pub struct StageWindow(());

impl StageWindow {
    pub fn activate(&self, _cx: &mut gpui::App) {}
    pub fn set_frame(&self, _frame: Frame, _cx: &mut gpui::App) {}
    pub fn hand_off(&self, _cx: &mut gpui::App) {}
}

pub fn open(
    _frame: Frame,
    _on_action: OnAction,
    _intro: bool,
    _quits: bool,
    _on_sound: OnSound,
    _cx: &mut gpui::App,
) -> anyhow::Result<StageWindow> {
    anyhow::bail!("the stage's film needs the wave renderer, not yet on Direct3D")
}

/// The intro again (Help › Replay Intro, `--replay-onboarding`).
pub fn replay(_cx: &mut gpui::App) {
    eprintln!("The Welcome intro is not on Windows yet");
}
