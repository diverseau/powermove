//! Extension pages on Windows. The app drives this host as it drives the
//! WKWebView one on macOS; until WebView2 backs it, a page reports that it
//! cannot open and nothing is drawn.
use crate::*;

/// A deferred call: a sheet's begin, or its cancellation.
pub type SheetCall = Box<dyn FnOnce()>;
/// How the app begins a sheet (`(parent, sheet, begin, cancel)`, by window
/// handle), and forgets one that has not begun.
#[derive(Clone, Copy)]
pub struct SheetGate {
    pub begin: fn(isize, isize, SheetCall, SheetCall) -> bool,
    pub forget: fn(isize),
}
static SHEET_GATE: std::sync::OnceLock<SheetGate> = std::sync::OnceLock::new();
/// Sets the [`SheetGate`] every extension sheet goes through.
pub fn set_sheet_gate(gate: SheetGate) {
    let _ = SHEET_GATE.set(gate);
}

/// Each Store extension's own storage, kept across hosts.
#[derive(Default)]
pub struct StoreDataStores {}

/// One bounded cache shared by the compatibility realms of a window.
#[derive(Clone, Default)]
pub struct PanelSnapshotCache {}

pub const WARM_PANEL_LIMIT: usize = 2;

/// Why a page does not open yet.
pub const UNAVAILABLE: &str = "Extension pages need WebView2 on Windows (not yet connected)";

/// The extension page host (macOS: `MacDomHost`, over WKWebView).
pub struct WebDomHost {}
