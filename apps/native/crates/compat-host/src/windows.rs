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

/// The main thread's token, as `objc2::MainThreadMarker` is on macOS: the
/// page host is made and driven on the UI thread.
#[derive(Clone, Copy, Debug)]
pub struct MainThreadMarker(());
impl MainThreadMarker {
    pub fn new() -> Option<Self> {
        Some(Self(()))
    }
}

fn unavailable<T>() -> Result<T> {
    Err(Error::Unsupported(UNAVAILABLE))
}

impl WebDomHost {
    pub fn new_remote_dom(
        _mtm: MainThreadMarker,
        _trust: Trust,
        _handler: std::rc::Rc<dyn SyncHandler>,
        _stores: &mut StoreDataStores,
        _page_bundle: &str,
    ) -> Result<Self> {
        unavailable()
    }
    pub fn new_store_remote_dom(
        _mtm: MainThreadMarker,
        _session: &pm_store_host::adapter::StoreSession,
        _handler: std::rc::Rc<dyn SyncHandler>,
        _stores: &mut StoreDataStores,
        _page_bundle: &str,
    ) -> Result<Self> {
        unavailable()
    }
    /// The page's accessibility tree (an AppKit view on macOS).
    pub fn accessibility_view(&self) {}
    pub fn add_fonts(&mut self, _faces: &[PageFace]) -> Result<()> {
        unavailable()
    }
    pub fn capture_rect_png(&self, _rect: Rect) -> Result<CaptureTicket<Vec<u8>>> {
        unavailable()
    }
    pub fn read_contribution(&self, _panel: &str) -> Result<CaptureTicket<serde_json::Value>> {
        unavailable()
    }
    pub fn composition_dirty(&self) -> bool {
        false
    }
    pub fn begin_background_job(&mut self, _park: bool) -> Result<()> {
        unavailable()
    }
    pub fn end_background_job(&mut self) {}
    pub fn warm_panels(&self) -> Vec<(String, std::time::Instant)> {
        Vec::new()
    }
    pub fn evict_warm_panel(&mut self, _id: &str) {}
    pub fn next_panel_expiry(&self) -> Option<std::time::Instant> {
        None
    }
    pub fn service_panel_renderers(&mut self) {}
    /// A panel's last paint while it is rebuilt (an `NSImage` on macOS).
    pub fn panel_build_snapshot(
        &mut self,
        _id: &str,
        _revision: u64,
        _live_alpha: f32,
    ) -> (bool, Option<(Rect, ())>) {
        (false, None)
    }
    pub fn finish_panel_build(&mut self, _id: &str) {}
    pub fn forget_panel_snapshot(&mut self, _id: &str) {}
    pub fn panel_layout_applied(&self, _id: &str, _rect: Rect) -> bool {
        true
    }
    pub fn present_canvas(&mut self, _panel: PanelId, _frame: &CanvasFrame) -> Result<()> {
        unavailable()
    }
    pub fn present_dock_panel_renderers(
        &mut self,
        _placements: &[(String, Rect, Rect)],
        _fades: &[(String, [f64; 2])],
        _fill: Option<[f64; 4]>,
        _radius: f64,
    ) -> bool {
        false
    }
    pub fn present(&mut self, _viewport: Rect) -> Result<()> {
        unavailable()
    }
    pub fn set_content_regions(&mut self, _content: Option<Vec<Rect>>) -> Result<()> {
        Ok(())
    }
    pub fn set_regions_with_transparent_overlays(
        &mut self,
        _panels: Vec<Rect>,
        _overlays: Vec<Rect>,
    ) -> Result<()> {
        Ok(())
    }
    pub fn set_panel_document_revision(&mut self, _revision: Option<(u64, u64)>) {}
    pub fn update_renderer_style(&mut self, _css: &str, _scheme: pm_design::Scheme) {}
}

impl DomPanelHost for WebDomHost {
    fn generation(&self) -> Generation {
        0
    }
    fn create(&mut self, _panel: PanelSpec) -> Result<()> {
        unavailable()
    }
    fn attach(&mut self, _panel: PanelId, _slot: PanelSlot) -> Result<()> {
        unavailable()
    }
    fn detach(&mut self, _panel: PanelId) -> Result<()> {
        Ok(())
    }
    fn destroy(&mut self, _panel: PanelId) -> Result<()> {
        Ok(())
    }
    fn apply(&mut self, _generation: Generation, _panel: PanelId, _batch: serde_json::Value) -> Result<()> {
        unavailable()
    }
    fn focus(&mut self, _panel: PanelId, _node: Option<u64>) -> Result<()> {
        Ok(())
    }
}
