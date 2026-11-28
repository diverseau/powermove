//! Select part of the screen for the agent: on Windows the pick is not
//! drawn yet, so it answers as Escape does (no box).

/// The box, in the window's content (top-left points), or `None` (Escape).
pub type Picked = Option<(f64, f64, f64, f64)>;

/// Ends a pick in progress: true when one was.
pub fn cancel() -> bool {
    false
}

/// Starts a pick over `window`'s content.
pub fn pick(_window: &crate::native::NativeWindow) -> async_channel::Receiver<Picked> {
    crate::native::not_yet("Select part of the screen");
    let (tx, rx) = async_channel::bounded(1);
    let _ = tx.try_send(None);
    rx
}

/// Ends a pick over `window` (none runs on Windows yet).
pub fn cancel_over(_window: &crate::native::NativeWindow) -> bool {
    false
}
