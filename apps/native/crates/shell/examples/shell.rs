//! Opens the shell's editor window on its own, with no app integration:
//! a check that the window, its chrome and its layout come up.
fn main() -> anyhow::Result<()> {
    pm_shell::run()
}
