//! Extension pages on Windows, over WebView2 (macOS: `mac.rs`, over
//! WKWebView). The app drives this host as it drives the macOS one.
//!
//! One shared rendering page per window, as on macOS: a WebView2 in a child
//! window of the editor's, covering its content, transparent, and clipped
//! (`SetWindowRgn`) to the panel bodies it shows. The page places each panel's
//! contribution root at its body (`panel_layout`, as the macOS page does) and
//! paints the panel ground and its rounded lower corners itself. Input,
//! focus, IME and accessibility are the web view's own, in its own window.
//!
//! Page→app messages use the same `pmcompat://host/<capability>/…` channel
//! (`transport::Channel`): `call` and the held `events` poll come through
//! WebView2's `WebResourceRequested` (the poll holds a deferral), `canvas`
//! and `font` serve bytes. WebView2 lets no page of an opaque origin reach a
//! custom scheme, so where macOS loads the page from a string (an opaque
//! origin), the page here is the channel's own (`page`, served once), of the
//! origin `pmcompat://host`. A Store extension's page is still kept from
//! every other page's storage: each runs in a private WebView2 profile of
//! its own. Every other navigation, new window, download, permission and
//! script dialog is refused.
//!
//! Not yet on Windows: per-panel renderers and their snapshots (macOS keeps
//! a warm web view per panel), `ui.modal` sheets, viewer-stage overlays and
//! page captures.
use crate::{contract::Panels, *};
#[path = "sheet_windows.rs"]
mod sheet;
use ::windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            CombineRgn, CreateRectRgn, DeleteObject, HGDIOBJ, HRGN, RGN_OR, SetWindowRgn,
        },
        System::{Com::IStream, LibraryLoader::GetModuleHandleW},
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::SHCreateMemStream,
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GetAncestor,
                GetClientRect, HWND_BOTTOM, IsWindow, PostMessageW, RegisterClassW, SW_HIDE,
                SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetParent, SetWindowPos,
                ShowWindow, WINDOW_EX_STYLE, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
                WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_DISABLED,
                WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, w},
};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::Arc,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CapturePreviewCompletedHandler,
    CoreWebView2CustomSchemeRegistration,
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, DownloadStartingEventHandler,
    ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, ProcessFailedEventHandler, WebResourceRequestedEventHandler,
};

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

/// Each Store extension's own storage, kept across hosts. On Windows each
/// Store extension's pages run in a WebView2 profile of their own, in
/// private mode: nothing they store outlives the app, as macOS's
/// nonpersistent data stores.
#[derive(Default)]
pub struct StoreDataStores {}

/// One bounded cache shared by the compatibility realms of a window.
#[derive(Clone, Default)]
pub struct PanelSnapshotCache {}

pub const WARM_PANEL_LIMIT: usize = 2;

/// The page's origin: the channel's (see the module's note).
const ORIGIN: &str = "pmcompat://host";

/// Why a visual reply's window did not open (WebView2 is missing).
pub const UNAVAILABLE: &str = "Visualizations need the Microsoft Edge WebView2 Runtime";

/// The main thread's token, as `objc2::MainThreadMarker` is on macOS: the
/// page host is made and driven on the UI thread.
#[derive(Clone, Copy, Debug)]
pub struct MainThreadMarker(());
impl MainThreadMarker {
    pub fn new() -> Option<Self> {
        Some(Self(()))
    }
}

/// The `events` poll the page holds open: answered when an event is sent.
struct Pending {
    args: ICoreWebView2WebResourceRequestedEventArgs,
    deferral: ICoreWebView2Deferral,
    after: u64,
}

/// A panel's last paint, captured for a build revision.
struct Snapshot {
    revision: u64,
    done: bool,
    image: Option<(Rect, Arc<[u8]>)>,
}

/// The web view, once WebView2 has made it.
struct View {
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
    environment: ICoreWebView2Environment,
}

struct Shared {
    trust: Trust,
    handler: Rc<dyn SyncHandler>,
    channel: RefCell<Channel>,
    panels: RefCell<Panels>,
    pending: RefCell<Option<Pending>>,
    ready: Cell<bool>,
    closed: Cell<bool>,
    geometry_dirty: Cell<bool>,
    /// Each panel's placement in the page: its generation, rect and whether
    /// the page has painted it there.
    layouts: RefCell<BTreeMap<String, (u64, Rect, bool)>>,
    visibility_sequence: Cell<u64>,
    layout_sequence: Cell<u64>,
    canvases: RefCell<crate::canvas::CanvasResources>,
    /// Faces the page may load by key (`font` route).
    fonts: RefCell<BTreeMap<String, Arc<[u8]>>>,
    /// Each rebuilt panel's last paint (`panel_build_snapshot`).
    snapshots: RefCell<BTreeMap<String, Snapshot>>,
    view: RefCell<Option<View>>,
    /// The page's document, until the web view has loaded it.
    document: RefCell<Option<String>>,
    /// The page's WebView2 profile, which its ui.modal sheets share.
    profile: String,
    private: bool,
    /// The editor's window the page shows in, which its sheets stand on.
    owner: Cell<Option<HWND>>,
    dark: Cell<bool>,
    /// The page's open ui.modal sheets.
    sheets: RefCell<Vec<HWND>>,
}

/// Events a page fires by itself while it is off screen, not input.
fn passes_detached(event: &str) -> bool {
    matches!(
        event,
        "focus"
            | "blur"
            | "focusin"
            | "focusout"
            | "selectionchange"
            | "scroll"
            | "visibilitychange"
            | "pagehide"
            | "pageshow"
            | "resize"
    )
}

impl Shared {
    fn send(&self, event: Value) -> Result<()> {
        let generation = self.channel.borrow().generation;
        self.channel.borrow_mut().send(generation, event)?;
        let pending = self.pending.borrow_mut().take();
        if let Some(pending) = pending {
            let response = self.channel.borrow_mut().poll(pending.after);
            match response {
                Ok(Some(value)) => {
                    self.answer(&pending.args, Some(&json_bytes(&value)), "application/json");
                    // SAFETY: the deferral of this request, completed once.
                    let _ = unsafe { pending.deferral.Complete() };
                }
                Ok(None) => *self.pending.borrow_mut() = Some(pending),
                Err(_) => {
                    self.answer(&pending.args, None, "");
                    let _ = unsafe { pending.deferral.Complete() };
                }
            }
        }
        Ok(())
    }
    /// Answers a page request: `bytes`, or a failure when `None`.
    fn answer(
        &self,
        args: &ICoreWebView2WebResourceRequestedEventArgs,
        bytes: Option<&[u8]>,
        mime: &str,
    ) {
        let view = self.view.borrow();
        let Some(view) = view.as_ref() else { return };
        let (status, reason, headers) = match bytes {
            Some(_) => (
                200,
                w!("OK"),
                format!(
                    "Content-Type: {mime}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store"
                ),
            ),
            None => (404, w!("Not Found"), "Cache-Control: no-store".to_owned()),
        };
        // SAFETY: a memory stream over a copy of `bytes`, owned by the response.
        let stream: Option<IStream> = bytes.and_then(|b| unsafe { SHCreateMemStream(Some(b)) });
        let response = unsafe {
            view.environment.CreateWebResourceResponse(
                stream.as_ref(),
                status,
                reason,
                &HSTRING::from(headers),
            )
        };
        if let Ok(response) = response {
            let _ = unsafe { args.SetResponse(&response) };
        }
    }
    fn queue_document(&self) -> Result<()> {
        let slots: Vec<_> = self
            .panels
            .borrow()
            .items
            .values()
            .map(|panel| (panel.spec.clone(), panel.slot.clone()))
            .collect();
        for (spec, slot) in slots {
            self.send(json!({"kind":"create","panel":spec.id,"label":spec.label}))?;
            self.send(json!({"kind":"slot","panel":spec.id,"slot":slot}))?;
        }
        Ok(())
    }
    /// A `call` from the page (macOS: `Shared::handle`), less the per-panel
    /// renderers' and snapshots' messages, which a Windows page answers but
    /// nothing here waits on.
    fn handle(&self, payload: &str) -> Result<Value> {
        let m: Value = serde_json::from_str(payload).map_err(|_| Error::InvalidRequest)?;
        let generation = m["generation"].as_u64().ok_or(Error::InvalidRequest)?;
        if generation != self.channel.borrow().generation || self.closed.get() {
            return Err(Error::StaleGeneration);
        }
        let id = m["panel"].as_u64().ok_or(Error::InvalidRequest)?;
        let kind = m["kind"].as_str().ok_or(Error::InvalidRequest)?;
        match kind {
            "ready" => {
                if self.ready.get() {
                    return Err(Error::InvalidRequest);
                }
                if self.trust.is_store() && m["payload"]["origin"] != ORIGIN {
                    self.closed.set(true);
                    self.handler
                        .event(HostEvent::Failure("compat_store_origin_not_opaque"));
                    return Err(Error::Forbidden);
                }
                self.ready.set(true);
                self.layouts.borrow_mut().clear();
                self.queue_document()?;
                self.geometry_dirty.set(true);
                self.handler.event(HostEvent::Ready { generation });
                return Ok(Value::Null);
            }
            "failure" => {
                let why: String = m["payload"].to_string().chars().take(600).collect();
                eprintln!("extension page stopped: {why}");
                self.handler
                    .event(HostEvent::Failure("compat_applier_stopped"));
                return Ok(Value::Null);
            }
            // The macOS host's renderers and snapshots; nothing here waits.
            "overscan_dirty"
            | "overscan_cleared"
            | "overscan_ready"
            | "panel_slot_ready"
            | "panel_theme_applied"
            | "panel_visibility_applied" => return Ok(Value::Null),
            "dock_content" => {
                let payload = &m["payload"];
                if let (Some(id), Some(height)) = (
                    payload["id"].as_str().filter(|id| id.len() <= 256),
                    payload["height"]
                        .as_f64()
                        .filter(|h| h.is_finite() && *h > 0.),
                ) {
                    self.handler.event(HostEvent::DockContent {
                        id: id.into(),
                        height,
                    });
                }
                return Ok(Value::Null);
            }
            "dock_scroll" | "dock_reveal" => {
                let payload = &m["payload"];
                if let Some(id) = payload["id"].as_str().filter(|id| id.len() <= 256) {
                    if kind == "dock_scroll" {
                        if let Some(delta) = payload["delta"].as_f64().filter(|v| v.is_finite()) {
                            self.handler.event(HostEvent::DockScroll {
                                id: id.into(),
                                delta,
                            });
                        }
                    } else if let (Some(top), Some(height)) =
                        (payload["top"].as_f64(), payload["height"].as_f64())
                        && top.is_finite()
                        && height.is_finite()
                    {
                        self.handler.event(HostEvent::DockReveal {
                            id: id.into(),
                            top,
                            height,
                        });
                    }
                }
                return Ok(Value::Null);
            }
            "panel_layout_applied" => {
                let payload = &m["payload"];
                let id = payload["id"].as_str().ok_or(Error::InvalidRequest)?;
                let generation = payload["generation"]
                    .as_u64()
                    .ok_or(Error::InvalidRequest)?;
                if let Some(layout) = self.layouts.borrow_mut().get_mut(id)
                    && layout.0 == generation
                    && !layout.2
                {
                    layout.2 = true;
                    self.geometry_dirty.set(true);
                    self.handler.event(HostEvent::GeometryChanged);
                }
                return Ok(Value::Null);
            }
            "fonts_loaded" => {
                let keys = m["payload"]["keys"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| k.as_str().map(str::to_owned))
                    .filter(|k| self.fonts.borrow().contains_key(k))
                    .collect();
                self.handler.event(HostEvent::FontsLoaded(keys));
                return Ok(Value::Null);
            }
            _ => {}
        }
        if !self.panels.borrow().items.contains_key(&id) {
            return Err(Error::UnknownPanel);
        }
        let payload = m["payload"].clone();
        match kind {
            "canvas_applied" => {
                let resource = payload["resource"].as_u64().ok_or(Error::InvalidRequest)?;
                self.canvases.borrow_mut().remove(resource)?;
                if payload["failed"] == true {
                    self.handler
                        .event(HostEvent::Failure("compat_canvas_frame_unavailable"));
                }
                Ok(Value::Null)
            }
            "remote_dom" => {
                // Hidden pages still acknowledge DOM/layout; only input needs
                // a slot (macOS: PM-509).
                if payload["kind"] == "event"
                    && !payload["event"].as_str().is_some_and(passes_detached)
                    && self.panels.borrow().items[&id].slot.is_none()
                {
                    eprintln!(
                        "extension page: input refused while hidden: {}",
                        payload["event"]
                    );
                    return Err(Error::Forbidden);
                }
                self.handler.remote_dom(payload)?;
                Ok(Value::Null)
            }
            _ => Err(Error::InvalidRequest),
        }
    }
    /// A page request on the channel's scheme.
    fn request(&self, args: &ICoreWebView2WebResourceRequestedEventArgs) {
        let uri = unsafe { args.Request() }.ok().and_then(|request| {
            let mut uri = PWSTR::null();
            // SAFETY: WebView2 allocates the string; `take_pwstr` frees it.
            unsafe { request.Uri(&mut uri) }.ok()?;
            Some(take_pwstr(uri))
        });
        let route = uri.as_deref().map_or(Err(Error::InvalidRequest), |uri| {
            self.channel.borrow().route(uri)
        });
        match route {
            Ok((route, None)) if route == "page" => {
                let document = self.document.borrow_mut().take();
                match document {
                    Some(html) => {
                        self.answer(args, Some(html.as_bytes()), "text/html; charset=utf-8")
                    }
                    None => self.answer(args, None, ""),
                }
            }
            Ok((route, Some(q))) if route == "canvas" => {
                let resource = q
                    .parse::<u64>()
                    .ok()
                    .and_then(|id| self.canvases.borrow().get(id).ok());
                match resource {
                    Some((bytes, mime)) => self.answer(args, Some(&bytes), &mime),
                    None => self.answer(args, None, ""),
                }
            }
            Ok((route, Some(q))) if route == "font" => {
                let bytes = self.fonts.borrow().get(&q).cloned();
                match bytes {
                    Some(bytes) => self.answer(args, Some(&bytes), "font/sfnt"),
                    None => self.answer(args, None, ""),
                }
            }
            Ok((route, Some(q))) if route == "call" => {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.handle(&q)))
                        .unwrap_or(Err(Error::InvalidRequest));
                let value = match result {
                    Ok(v) => json!({"ok":true,"value":v}),
                    Err(e) => json!({"ok":false,"error":e.to_string()}),
                };
                self.answer(args, Some(&json_bytes(&value)), "application/json");
            }
            Ok((route, Some(q))) if route == "events" => {
                let Some(after) = q.parse::<u64>().ok() else {
                    return self.answer(args, None, "");
                };
                let polled = self.channel.borrow_mut().poll(after);
                match polled {
                    Ok(Some(v)) => self.answer(args, Some(&json_bytes(&v)), "application/json"),
                    Ok(None) => {
                        // There is exactly one held poll per rendering document.
                        if self.pending.borrow().is_some() {
                            return self.answer(args, None, "");
                        }
                        match unsafe { args.GetDeferral() } {
                            Ok(deferral) => {
                                *self.pending.borrow_mut() = Some(Pending {
                                    args: args.clone(),
                                    deferral,
                                    after,
                                })
                            }
                            Err(_) => self.answer(args, None, ""),
                        }
                    }
                    Err(_) => self.answer(args, None, ""),
                }
            }
            _ => self.answer(args, None, ""),
        }
    }
}

/// All of a memory stream's bytes.
fn read_stream(stream: &IStream) -> Option<Vec<u8>> {
    use ::windows::Win32::System::Com::STREAM_SEEK_SET;
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    // SAFETY: reads into a local buffer of the given size.
    unsafe {
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        loop {
            let mut read = 0u32;
            stream
                .Read(chunk.as_mut_ptr().cast(), chunk.len() as u32, Some(&mut read))
                .ok()
                .ok()?;
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
    }
    Some(bytes)
}
/// `rect` (points, at `scale` pixels each) of a PNG, as a PNG; pixels of
/// the colour `ground` cleared (the panel ground is the app's to draw, so
/// only the panel's controls are left).
fn crop_png(png: &[u8], rect: Rect, scale: f64, ground: Option<[u8; 4]>) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let channels = info.color_type.samples();
    let (width, height) = (info.width as f64, info.height as f64);
    let x0 = (rect.x * scale).floor().clamp(0., width) as usize;
    let y0 = (rect.y * scale).floor().clamp(0., height) as usize;
    let x1 = ((rect.x + rect.w) * scale).ceil().clamp(0., width) as usize;
    let y1 = ((rect.y + rect.h) * scale).ceil().clamp(0., height) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let mut cropped = Vec::with_capacity((x1 - x0) * (y1 - y0) * channels);
    for row in pixels.chunks(info.line_size).skip(y0).take(y1 - y0) {
        cropped.extend_from_slice(&row[x0 * channels..x1 * channels]);
    }
    if let Some(ground) = ground
        && channels == 4
    {
        for pixel in cropped.chunks_mut(4) {
            if pixel.iter().zip(ground).all(|(a, b)| a.abs_diff(b) <= 2) {
                pixel.fill(0);
            }
        }
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, (x1 - x0) as u32, (y1 - y0) as u32);
    encoder.set_color(info.color_type);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().ok()?.write_image_data(&cropped).ok()?;
    Some(out)
}
fn json_bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("JSON value")
}
fn take_pwstr(value: PWSTR) -> String {
    if value.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated string WebView2 allocated with CoTaskMemAlloc.
    let text = unsafe { value.to_string() }.unwrap_or_default();
    unsafe { ::windows::Win32::System::Com::CoTaskMemFree(Some(value.as_ptr().cast())) };
    text
}
fn random_token() -> Result<String> {
    let mut bytes = [0u8; 32];
    pm_os_random(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
/// The system's random bytes (`BCryptGenRandom` behind `ProcessPrng`).
fn pm_os_random(bytes: &mut [u8]) -> Result<()> {
    #[link(name = "bcryptprimitives", kind = "raw-dylib")]
    unsafe extern "system" {
        fn ProcessPrng(data: *mut u8, len: usize) -> i32;
    }
    // SAFETY: writes `bytes.len()` bytes into the slice; documented never to fail.
    if unsafe { ProcessPrng(bytes.as_mut_ptr(), bytes.len()) } == 0 {
        return Err(Error::Unsupported("compat_entropy_unavailable"));
    }
    Ok(())
}

/// The window class of the page's container and of the parking window.
fn window_class() -> PCWSTR {
    thread_local! {
        static REGISTERED: Cell<bool> = const { Cell::new(false) };
    }
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: the default procedure for this window's messages.
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
    let name = w!("PMCompatPage");
    if !REGISTERED.with(|r| r.replace(true)) {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: unsafe { GetModuleHandleW(None) }.unwrap_or_default().into(),
            lpszClassName: name,
            ..Default::default()
        };
        // SAFETY: a static class name and procedure.
        unsafe { RegisterClassW(&class) };
    }
    name
}
/// Where a page waits while no window shows it: a hidden top-level window
/// of the process (an export's page runs there for its job). It is disabled:
/// a web view focusing itself in it never activates a window.
fn parking() -> HWND {
    thread_local! {
        static PARKING: Cell<isize> = const { Cell::new(0) };
    }
    let existing = PARKING.with(Cell::get);
    if existing != 0 && unsafe { IsWindow(Some(HWND(existing as _))) }.as_bool() {
        return HWND(existing as _);
    }
    // SAFETY: a plain hidden pop-up of a registered class; never activated.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            window_class(),
            w!("Powermove extension pages"),
            WS_POPUP | WS_DISABLED,
            -32000,
            -32000,
            1,
            1,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap_or_default();
    PARKING.with(|p| p.set(hwnd.0 as isize));
    hwnd
}
fn scale_of(hwnd: HWND) -> f64 {
    // SAFETY: a plain query; a stale handle answers 0.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1. } else { f64::from(dpi) / 96. }
}

/// The browser environment all pages share: one browser process, and
/// pmcompat registered as a secure scheme with an authority.
pub(crate) fn environment(then: Box<dyn FnOnce(Option<ICoreWebView2Environment>)>) {
    thread_local! {
        static ENVIRONMENT: RefCell<Option<ICoreWebView2Environment>> = const { RefCell::new(None) };
        static WAITING: RefCell<Option<Vec<Box<dyn FnOnce(Option<ICoreWebView2Environment>)>>>> =
            const { RefCell::new(None) };
    }
    if let Some(environment) = ENVIRONMENT.with(|e| e.borrow().clone()) {
        return then(Some(environment));
    }
    let first = WAITING.with(|w| {
        let mut w = w.borrow_mut();
        let first = w.is_none();
        w.get_or_insert_with(Vec::new).push(then);
        first
    });
    if !first {
        return;
    }
    let finish = |environment: Option<ICoreWebView2Environment>| {
        if let Some(environment) = &environment {
            ENVIRONMENT.with(|e| *e.borrow_mut() = Some(environment.clone()));
        }
        for then in WAITING
            .with(|w| w.borrow_mut().take())
            .into_iter()
            .flatten()
        {
            then(environment.clone());
        }
    };
    let options = CoreWebView2EnvironmentOptions::default();
    let scheme = CoreWebView2CustomSchemeRegistration::new("pmcompat".into());
    // SAFETY: the options are this thread's, set before they are handed out.
    unsafe {
        scheme.set_treat_as_secure(true);
        scheme.set_has_authority_component(true);
        scheme.set_allowed_origins(vec!["*".into()]);
        options.set_scheme_registrations(vec![Some(scheme.into())]);
        // A page parked out of sight (an export's) keeps working, as the
        // macOS host's background job keeps WebKit's.
        options.set_additional_browser_arguments(
            "--disable-features=CalculateNativeWinOcclusion".into(),
        );
    }
    let folder = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Powermove")
        .join("WebView2");
    let handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |result, environment| {
            finish(result.ok().and(environment));
            Ok(())
        },
    ));
    let options: ICoreWebView2EnvironmentOptions = options.into();
    // SAFETY: the folder string outlives the call; the handler is retained.
    let started = unsafe {
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(folder.as_os_str()),
            &options,
            &handler,
        )
    };
    if started.is_err() {
        eprintln!("WebView2 could not start: {started:?}");
        finish(None);
    }
}

/// The extension page host (macOS: `MacDomHost`, over WKWebView).
pub struct WebDomHost {
    shared: Rc<Shared>,
    /// The page's own child window: in the editor's window, or parked.
    container: HWND,
    /// The window the page shows in (`install_in`), and whether the page
    /// has moved there yet.
    window: Option<HWND>,
    adopted: bool,
    /// The panel bodies the page shows, as last presented.
    placements: Vec<(String, Rect, Rect)>,
    /// Where the page draws outside its panels: an extension's drawing on
    /// the viewer stage.
    content: Option<Vec<Rect>>,
    /// The clip the container has (points).
    region: Option<Vec<Rect>>,
    /// The panel ground and its lower corners' radius, as the page paints them.
    ground: Option<([f64; 4], f64)>,
    shown: bool,
    jobs: usize,
    /// Panels being rebuilt: masked out while the app draws their build.
    building: std::collections::BTreeSet<String>,
}

impl WebDomHost {
    pub fn new_store_remote_dom(
        mtm: MainThreadMarker,
        session: &pm_store_host::adapter::StoreSession,
        handler: Rc<dyn SyncHandler>,
        stores: &mut StoreDataStores,
        page_bundle: &str,
    ) -> Result<Self> {
        let permissions = session
            .grants
            .iter()
            .filter_map(|p| serde_json::to_value(p).ok()?.as_str().map(str::to_owned))
            .collect();
        let trust = Trust::Store {
            extension: session.data_store.extension.as_str().into(),
            permissions,
        };
        Self::new_remote_dom(mtm, trust, handler, stores, page_bundle)
    }
    /// A dedicated WebView2 document running the production applier bundle.
    pub fn new_remote_dom(
        _mtm: MainThreadMarker,
        trust: Trust,
        handler: Rc<dyn SyncHandler>,
        _stores: &mut StoreDataStores,
        page_bundle: &str,
    ) -> Result<Self> {
        let profile = match &trust {
            Trust::Trusted => "trusted".to_owned(),
            // Profile names: letters, digits and a few marks.
            Trust::Store { extension, .. } => format!(
                "store-{}",
                extension
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                    .take(48)
                    .collect::<String>()
            ),
        };
        let private = trust.is_store();
        let token = random_token()?;
        let shared = Rc::new(Shared {
            trust: trust.clone(),
            handler,
            channel: RefCell::new(Channel::new(token, 1)),
            panels: RefCell::new(Panels::default()),
            pending: RefCell::new(None),
            ready: Cell::new(false),
            closed: Cell::new(false),
            geometry_dirty: Cell::new(true),
            layouts: RefCell::default(),
            visibility_sequence: Cell::new(0),
            layout_sequence: Cell::new(0),
            canvases: RefCell::new(crate::canvas::CanvasResources::default()),
            fonts: RefCell::default(),
            snapshots: RefCell::default(),
            view: RefCell::new(None),
            document: RefCell::new(None),
            profile: profile.clone(),
            private,
            owner: Cell::new(None),
            dark: Cell::new(false),
            sheets: RefCell::default(),
        });
        // SAFETY: a child of the parking window, of a registered class.
        let container = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                window_class(),
                w!("Extension panels"),
                WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                Some(parking()),
                None,
                None,
                None,
            )
        }
        .map_err(|_| Error::Unsupported("compat_gui_session_unavailable"))?;
        let applier = format!(
            "{page_bundle}\n{}\n{REMOTE_DOM_SHELL}",
            include_str!("panel-layout.js")
        );
        let (html, address) = {
            let c = shared.channel.borrow();
            let nonce = random_token()?;
            let html = transport::page(&c.base(), &nonce, c.generation, &applier, &trust);
            (html, format!("{}page", c.base()))
        };
        *shared.document.borrow_mut() = Some(html);
        let weak = Rc::downgrade(&shared);
        environment(Box::new(move |environment| {
            let (Some(environment), Some(shared)) = (environment, weak.upgrade()) else {
                if let Some(shared) = weak.upgrade() {
                    shared
                        .handler
                        .event(HostEvent::Failure("compat_gui_session_unavailable"));
                }
                return;
            };
            if shared.closed.get() {
                return;
            }
            if let Err(error) =
                make_view(&shared, environment, container, &profile, private, address)
            {
                eprintln!("an extension page could not start: {error:?}");
                shared
                    .handler
                    .event(HostEvent::Failure("compat_gui_session_unavailable"));
            }
        }));
        Ok(Self {
            shared,
            container,
            window: None,
            adopted: false,
            placements: Vec::new(),
            content: None,
            region: None,
            ground: None,
            shown: false,
            jobs: 0,
            building: Default::default(),
        })
    }

    /// Shows the page in `window` (the editor's), under nothing of the
    /// window's own: GPUI draws through its composition swap chain, which a
    /// child window always covers, so the page is clipped to what it shows.
    /// The page moves there once it has loaded: WebView2 focuses a view as
    /// it is made and as it navigates, which would activate the editor's
    /// window.
    pub fn install_in(&mut self, window: isize) {
        let window = HWND(window as _);
        if self.window != Some(window) {
            self.window = Some(window);
            self.adopted = false;
        }
        self.adopt();
    }
    fn adopt(&mut self) {
        let Some(window) = self.window.filter(|_| !self.adopted) else {
            return;
        };
        if self.shared.view.borrow().is_none() || !self.shared.ready.get() {
            return;
        }
        self.adopted = true;
        self.shared.owner.set(Some(window));
        // SAFETY: windows of this thread.
        unsafe {
            let _ = SetParent(self.container, Some(window));
            // Below the window's other children (the viewer's, tool tips).
            let _ = SetWindowPos(
                self.container,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        if let Some(view) = self.shared.view.borrow().as_ref() {
            let _ = unsafe { view.controller.NotifyParentWindowPositionChanged() };
        }
        self.shared.geometry_dirty.set(true);
    }

    /// The page's accessibility tree (an AppKit view on macOS): the web
    /// view's own, in its window.
    pub fn accessibility_view(&self) {}
    pub fn add_fonts(&mut self, faces: &[PageFace]) -> Result<()> {
        let mut added = vec![];
        for face in faces {
            let key = face.key();
            if self.shared.fonts.borrow().contains_key(&key) {
                continue;
            }
            self.shared
                .fonts
                .borrow_mut()
                .insert(key.clone(), face.bytes.clone());
            added.push(json!({"family":face.family,"weight":face.weight,
                "style":if face.italic {"italic"} else {"normal"},"key":key}));
        }
        if added.is_empty() {
            return Ok(());
        }
        self.shared.send(json!({"kind":"fonts","faces":added}))
    }
    /// The page's pixels in `rect` (window points), as WebView2 draws them:
    /// its whole view, cropped (macOS: a WKWebView snapshot of the rect).
    pub fn capture_rect_png(&self, rect: Rect) -> Result<CaptureTicket<Vec<u8>>> {
        let (sender, ticket) = crate::capture::ticket();
        self.capture(
            rect,
            None,
            Box::new(move |png| {
                let _ = sender.try_send(png);
            }),
        )?;
        Ok(ticket)
    }
    /// Captures `rect`, its pixels of the panel ground `ground` (0-255 RGBA)
    /// cleared, and hands the PNG to `then` (on this thread).
    fn capture(
        &self,
        rect: Rect,
        ground: Option<[u8; 4]>,
        then: Box<dyn FnOnce(Result<Vec<u8>>)>,
    ) -> Result<()> {
        if !(rect.w > 0. && rect.h > 0.) {
            return Err(Error::InvalidRequest);
        }
        if !self.shared.ready.get() || !self.adopted {
            return Err(Error::Backpressure);
        }
        let view = self.shared.view.borrow();
        let Some(view) = view.as_ref() else {
            return Err(Error::Backpressure);
        };
        let generation = self.generation();
        let scale = self.window.map_or(1., scale_of);
        // SAFETY: an empty memory stream WebView2 writes the PNG into.
        let stream: IStream = unsafe { SHCreateMemStream(None) }
            .ok_or(Error::Unsupported("compat_capture_unavailable"))?;
        let shared = Rc::downgrade(&self.shared);
        let written = stream.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            let current = shared.upgrade().is_some_and(|s| {
                !s.closed.get() && s.channel.borrow().generation == generation
            });
            then(if !current {
                Err(Error::StaleGeneration)
            } else if result.is_err() {
                Err(Error::Unsupported("WebView2 capture failed"))
            } else {
                read_stream(&written)
                    .and_then(|png| crop_png(&png, rect, scale, ground))
                    .ok_or(Error::Unsupported("WebView2 capture failed"))
            });
            Ok(())
        }));
        // SAFETY: the stream and handler are retained by WebView2 until done.
        unsafe {
            view.web.CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &handler,
            )
        }
        .map_err(|_| Error::Unsupported("compat_capture_unavailable"))
    }
    pub fn read_contribution(&self, panel: &str) -> Result<CaptureTicket<Value>> {
        let generation = self.generation();
        if !self.shared.ready.get() {
            return Err(Error::Backpressure);
        }
        if panel.len() > 512 {
            return Err(Error::InvalidRequest);
        }
        let id = serde_json::to_string(panel).map_err(|_| Error::InvalidRequest)?;
        let source = READ_CONTRIBUTION.replace("$ID", &id);
        let (sender, ticket) = crate::capture::ticket();
        let view = self.shared.view.borrow();
        let Some(view) = view.as_ref() else {
            return Err(Error::Backpressure);
        };
        let shared = Rc::downgrade(&self.shared);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |result, json| {
            let current = shared
                .upgrade()
                .is_some_and(|s| !s.closed.get() && s.channel.borrow().generation == generation);
            let value = if !current {
                Err(Error::StaleGeneration)
            } else if result.is_err() {
                Err(Error::InvalidRequest)
            } else {
                // The script returns JSON text, which ExecuteScript encodes
                // as a JSON string.
                serde_json::from_str::<String>(&json)
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .ok_or(Error::InvalidRequest)
            };
            let _ = sender.try_send(value);
            Ok(())
        }));
        // SAFETY: the script string outlives the call; the handler is retained.
        unsafe { view.web.ExecuteScript(&HSTRING::from(source), &handler) }
            .map_err(|_| Error::InvalidRequest)?;
        Ok(ticket)
    }
    pub fn composition_dirty(&self) -> bool {
        self.shared.geometry_dirty.get()
    }
    /// Keeps the page working while no editor shows it: parked out of sight
    /// (`park`), its web view stays visible to the browser.
    pub fn begin_background_job(&mut self, park: bool) -> Result<()> {
        self.jobs += 1;
        if park && self.window.is_none() {
            let parking = parking();
            // SAFETY: the process's own parking window: shown far off screen,
            // never activated.
            unsafe {
                let _ = ShowWindow(parking, SW_SHOWNOACTIVATE);
                let _ = ShowWindow(self.container, SW_SHOWNOACTIVATE);
            }
            if let Some(view) = self.shared.view.borrow().as_ref() {
                let _ = unsafe { view.controller.SetIsVisible(true) };
            }
        }
        Ok(())
    }
    pub fn end_background_job(&mut self) {
        self.jobs = self.jobs.saturating_sub(1);
    }
    pub fn warm_panels(&self) -> Vec<(String, std::time::Instant)> {
        Vec::new()
    }
    pub fn evict_warm_panel(&mut self, _id: &str) {}
    pub fn next_panel_expiry(&self) -> Option<std::time::Instant> {
        None
    }
    pub fn service_panel_renderers(&mut self) {}
    /// A panel's last paint while it is rebuilt (an `NSImage` on macOS, a
    /// PNG here, its panel ground cleared): whether the capture for
    /// `revision` is done, and the image. While it builds the panel's page is
    /// masked out, so the app's build animation shows where it was (a child
    /// window has no alpha to fade it by `live_alpha`).
    pub fn panel_build_snapshot(
        &mut self,
        id: &str,
        revision: u64,
        _live_alpha: f32,
    ) -> (bool, Option<(Rect, Arc<[u8]>)>) {
        if self.building.insert(id.to_owned()) {
            self.shared.geometry_dirty.set(true);
        }
        let current = self
            .shared
            .snapshots
            .borrow()
            .get(id)
            .is_some_and(|s| s.revision == revision);
        if !current {
            let body = self.shared.layouts.borrow().get(id).map(|(_, rect, _)| *rect);
            let image = self.shared.snapshots.borrow_mut().remove(id).and_then(|s| s.image);
            self.shared.snapshots.borrow_mut().insert(
                id.to_owned(),
                Snapshot {
                    revision,
                    done: body.is_none(),
                    image,
                },
            );
            if let Some(body) = body {
                let ground = self.ground.map(|(fill, _)| fill.map(|c| (c * 255.).round() as u8));
                let shared = Rc::downgrade(&self.shared);
                let key = id.to_owned();
                let started = self.capture(
                    body,
                    ground,
                    Box::new(move |png| {
                        let Some(shared) = shared.upgrade() else { return };
                        if let Some(snapshot) = shared.snapshots.borrow_mut().get_mut(&key)
                            && snapshot.revision == revision
                        {
                            snapshot.done = true;
                            snapshot.image = png.ok().map(|png| (body, Arc::from(png)));
                        }
                        shared.geometry_dirty.set(true);
                        shared.handler.event(HostEvent::GeometryChanged);
                    }),
                );
                if started.is_err()
                    && let Some(snapshot) = self.shared.snapshots.borrow_mut().get_mut(id)
                {
                    snapshot.done = true;
                }
            }
        }
        let snapshots = self.shared.snapshots.borrow();
        let snapshot = snapshots.get(id);
        (
            snapshot.is_some_and(|s| s.done),
            snapshot.and_then(|s| s.image.clone()),
        )
    }
    pub fn finish_panel_build(&mut self, id: &str) {
        if self.building.remove(id) {
            self.shared.geometry_dirty.set(true);
        }
    }
    pub fn forget_panel_snapshot(&mut self, id: &str) {
        self.shared.snapshots.borrow_mut().remove(id);
        self.finish_panel_build(id);
    }
    pub fn panel_layout_applied(&self, id: &str, rect: Rect) -> bool {
        self.shared
            .layouts
            .borrow()
            .get(id)
            .is_some_and(|(_, r, applied)| *applied && *r == rect)
    }
    /// Keep the caller's frame on Backpressure; the page releases resources only
    /// after decoding and replacing its bitmap.
    pub fn present_canvas(&mut self, panel: PanelId, frame: &CanvasFrame) -> Result<()> {
        self.check(frame.generation, panel)?;
        if !self.shared.ready.get() {
            return Err(Error::Backpressure);
        }
        let resource = self.shared.canvases.borrow_mut().insert(frame)?;
        let result = self.shared.send(json!({"kind":"canvas","panel":panel,
            "node":frame.node,"dom_sequence":frame.dom_sequence,"resource":resource,
            "width":frame.width,"height":frame.height}));
        if result.is_err() {
            self.shared.canvases.borrow_mut().remove(resource)?;
        }
        result
    }
    /// The docks' panels in the shared page: each placed at its body
    /// (`panel_layout`), the page clipped to their clips, their ground and
    /// lower corners painted by the page. Whether anything changed.
    pub fn present_dock_panel_renderers(
        &mut self,
        placements: &[(String, Rect, Rect)],
        _fades: &[(String, [f64; 2])],
        fill: Option<[f64; 4]>,
        radius: f64,
    ) -> bool {
        let shown: Vec<_> = placements
            .iter()
            .filter(|(_, _, clip)| clip.w > 0. && clip.h > 0.)
            .cloned()
            .collect();
        let ground = fill.map(|fill| (fill, radius));
        let mut changed = false;
        if ground != self.ground && self.shared.ready.get() && self.shared.view.borrow().is_some() {
            self.ground = ground;
            self.paint_ground();
            changed = true;
        }
        let layouts_differ = self.shared.ready.get()
            && shown.iter().any(|(id, body, _)| {
                self.shared
                    .layouts
                    .borrow()
                    .get(id)
                    .is_none_or(|(_, r, _)| r != body)
            })
            || self.shared.layouts.borrow().len() != shown.len();
        if shown != self.placements || layouts_differ {
            self.placements = shown;
            let bodies = self
                .placements
                .iter()
                .map(|(id, body, _)| (id.clone(), *body))
                .collect();
            if self.place_panels(bodies).is_ok() {
                changed = true;
            }
            self.shared.geometry_dirty.set(true);
        }
        changed
    }
    /// Sends each panel's body to the page (macOS: `MacDomHost::place_panels`).
    fn place_panels(&mut self, panels: Vec<(String, Rect)>) -> Result<()> {
        if !self.shared.ready.get() {
            return Ok(());
        }
        let mut layouts = self.shared.layouts.borrow().clone();
        let active: Vec<String> = panels.iter().map(|(id, _)| id.clone()).collect();
        let before = layouts.len();
        layouts.retain(|id, _| active.contains(id));
        let retired = layouts.len() != before;
        let mut changed = vec![];
        for (id, rect) in panels {
            if !rect.valid() {
                return Err(Error::InvalidGeometry);
            }
            if layouts.get(&id).is_some_and(|(_, old, _)| *old == rect) {
                continue;
            }
            let generation = self.shared.layout_sequence.get() + 1;
            self.shared.layout_sequence.set(generation);
            layouts.insert(id.clone(), (generation, rect, false));
            changed.push(json!({"id":id,"generation":generation,"rect":rect}));
        }
        if retired || !changed.is_empty() {
            let visibility = self.shared.visibility_sequence.get() + 1;
            self.shared.send(json!({"kind":"panel_layout","panel":0,
                "placements":changed,"active":active,"sequence":visibility}))?;
            self.shared.visibility_sequence.set(visibility);
        }
        *self.shared.layouts.borrow_mut() = layouts;
        Ok(())
    }
    /// The panel ground and its lower corners, painted under each panel's
    /// contribution in the page (macOS draws them natively under the page).
    fn paint_ground(&self) {
        let css = match self.ground {
            Some(([r, g, b, a], radius)) if a > 0. => format!(
                "[data-pm-contribution]:not([data-pm-overscan]){{background-color:rgba({},{},{},{a})!important;border-radius:0 0 {radius}px {radius}px!important}}",
                (r * 255.).round(),
                (g * 255.).round(),
                (b * 255.).round(),
            ),
            _ => String::new(),
        };
        let script = format!(
            "(()=>{{let s=document.getElementById('pm-windows-ground');if(!s){{s=document.createElement('style');s.id='pm-windows-ground';document.head.append(s)}}s.textContent={}}})()",
            serde_json::to_string(&css).unwrap_or_default()
        );
        if let Some(view) = self.shared.view.borrow().as_ref() {
            // SAFETY: the script string outlives the call.
            let _ = unsafe { view.web.ExecuteScript(&HSTRING::from(script), None) };
        }
    }
    /// Places the page's window over the editor window's content and clips
    /// it to the panels it shows.
    pub fn present(&mut self, viewport: Rect) -> Result<()> {
        if viewport.x != 0. || viewport.y != 0. || !viewport.valid() {
            return Err(Error::InvalidGeometry);
        }
        self.adopt();
        self.shared.geometry_dirty.set(false);
        let Some(window) = self.window.filter(|_| self.adopted) else {
            return Ok(());
        };
        let mut client = RECT::default();
        // SAFETY: a plain query into a local rect.
        unsafe {
            let _ = GetClientRect(window, &mut client);
        }
        let (w, h) = (client.right - client.left, client.bottom - client.top);
        let scale = scale_of(window);
        let clips: Vec<Rect> = self
            .placements
            .iter()
            .filter(|(id, body, _)| {
                self.panel_layout_applied(id, *body) && !self.building.contains(id)
            })
            .map(|(_, _, clip)| clip.intersection(viewport))
            .chain(
                self.content
                    .iter()
                    .flatten()
                    .map(|r| r.intersection(viewport)),
            )
            .filter(|r| r.w > 0. && r.h > 0.)
            .collect();
        let view = self.shared.view.borrow();
        // Shown once ready, and clipped to the panels whose layout the page
        // has drawn (none at first): a hidden web view draws no frames, and
        // the page acknowledges a layout from its next frame.
        let show = view.is_some() && self.shared.ready.get();
        // SAFETY: this host's container, a child of `window`.
        unsafe {
            let _ = SetWindowPos(
                self.container,
                None,
                0,
                0,
                w,
                h,
                SWP_NOACTIVATE | ::windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
            );
        }
        if let Some(view) = view.as_ref() {
            let _ = unsafe {
                view.controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                })
            };
        }
        if self.region.as_ref() != Some(&clips) {
            set_region(self.container, &clips, scale);
            self.region = Some(clips);
        }
        if show != self.shown {
            self.shown = show;
            // SAFETY: this host's container.
            unsafe {
                let _ = ShowWindow(
                    self.container,
                    if show { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
            }
            if let Some(view) = view.as_ref() {
                let _ = unsafe { view.controller.SetIsVisible(show || self.jobs > 0) };
            }
        }
        Ok(())
    }
    pub fn set_content_regions(&mut self, content: Option<Vec<Rect>>) -> Result<()> {
        if let Some(c) = &content
            && (c.len() > 256 || c.iter().any(|r| !r.valid()))
        {
            return Err(Error::InvalidGeometry);
        }
        if self.content != content {
            self.content = content;
            self.shared.geometry_dirty.set(true);
        }
        Ok(())
    }
    /// The page's clip is its panels' and its content regions' (macOS also
    /// keeps the panels' fill regions; here the page paints its ground).
    pub fn set_regions_with_transparent_overlays(
        &mut self,
        panels: Vec<Rect>,
        overlays: Vec<Rect>,
    ) -> Result<()> {
        if self
            .shared
            .panels
            .borrow_mut()
            .set_regions_with_transparent_overlays(panels, overlays)?
        {
            self.shared.geometry_dirty.set(true);
        }
        Ok(())
    }
    pub fn set_panel_document_revision(&mut self, _revision: Option<(u64, u64)>) {}
    pub fn update_renderer_style(&mut self, css: &str, scheme: pm_design::Scheme) {
        self.shared.dark.set(scheme == pm_design::Scheme::Dark);
        let _ = self.shared.send(json!({
            "kind": "theme",
            "css": css,
            "snapshot_revision": Value::Null,
            "scheme": if scheme == pm_design::Scheme::Dark { "dark" } else { "light" },
        }));
    }
    fn check(&self, generation: Generation, panel: PanelId) -> Result<()> {
        if generation != self.generation() || self.shared.closed.get() {
            return Err(Error::StaleGeneration);
        }
        if !self.shared.panels.borrow().items.contains_key(&panel) {
            return Err(Error::UnknownPanel);
        }
        Ok(())
    }
}

/// The container's clip: the union of `clips` (points), in device pixels.
fn set_region(container: HWND, clips: &[Rect], scale: f64) {
    // SAFETY: regions made and combined here; `SetWindowRgn` owns the last.
    unsafe {
        let region: HRGN = CreateRectRgn(0, 0, 0, 0);
        for clip in clips {
            let part = CreateRectRgn(
                (clip.x * scale).floor() as i32,
                (clip.y * scale).floor() as i32,
                ((clip.x + clip.w) * scale).ceil() as i32,
                ((clip.y + clip.h) * scale).ceil() as i32,
            );
            CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
            let _ = DeleteObject(HGDIOBJ(part.0));
        }
        SetWindowRgn(container, Some(region), true);
    }
}

/// Makes the web view in `container` and loads the page.
fn make_view(
    shared: &Rc<Shared>,
    environment: ICoreWebView2Environment,
    container: HWND,
    profile: &str,
    private: bool,
    address: String,
) -> ::windows::core::Result<()> {
    let environment10: ICoreWebView2Environment10 = environment.cast()?;
    // SAFETY: COM calls on this thread's environment.
    let options = unsafe { environment10.CreateCoreWebView2ControllerOptions() }?;
    unsafe {
        options.SetProfileName(&HSTRING::from(profile))?;
        options.SetIsInPrivateModeEnabled(private)?;
    }
    let weak = Rc::downgrade(shared);
    let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
        move |result, controller| {
            let (Some(shared), Some(controller)) = (weak.upgrade(), controller) else {
                return Ok(());
            };
            result?;
            if shared.closed.get() {
                let _ = unsafe { controller.Close() };
                return Ok(());
            }
            if let Err(error) = configure(&shared, &environment, &controller, &address) {
                eprintln!("an extension page could not start: {error:?}");
                let _ = unsafe { controller.Close() };
                shared
                    .handler
                    .event(HostEvent::Failure("compat_gui_session_unavailable"));
            }
            Ok(())
        },
    ));
    // SAFETY: `container` is this host's window; the handler is retained.
    unsafe { environment10.CreateCoreWebView2ControllerWithOptions(container, &options, &handler) }
}

/// The page's settings and policies, then its document.
fn configure(
    shared: &Rc<Shared>,
    environment: &ICoreWebView2Environment,
    controller: &ICoreWebView2Controller,
    address: &str,
) -> ::windows::core::Result<()> {
    // SAFETY: COM calls on the controller and its web view, on this thread.
    unsafe {
        let web = controller.CoreWebView2()?;
        // Transparent: the panel grounds are the page's own, and nothing is
        // drawn where no panel is.
        controller
            .cast::<ICoreWebView2Controller2>()?
            .SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
                A: 0,
                R: 0,
                G: 0,
                B: 0,
            })?;
        // Files dropped on the window go to its own drop targets (macOS:
        // `refuse_drags`).
        if let Ok(controller4) = controller.cast::<ICoreWebView2Controller4>() {
            controller4.SetAllowExternalDrop(false)?;
        }
        lock_down(&web, true)?;
        let mut token = 0i64;
        web.AddWebResourceRequestedFilter(
            w!("pmcompat://*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
        )?;
        let weak = Rc::downgrade(shared);
        web.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let (Some(shared), Some(args)) = (weak.upgrade(), args) {
                    shared.request(&args);
                }
                Ok(())
            })),
            &mut token,
        )?;
        // Only the host's own document: every other navigation is refused.
        let weak = Rc::downgrade(shared);
        let page = address.to_owned();
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let (Some(shared), Some(args)) = (weak.upgrade(), args) {
                    let mut uri = PWSTR::null();
                    let _ = args.Uri(&mut uri);
                    let uri = take_pwstr(uri);
                    let own = uri == page;
                    if !own || shared.ready.get() {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(shared);
        let opener = environment.clone();
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let opened = weak
                    .upgrade()
                    .filter(|s| {
                        // SAFETY: plain queries.
                        s.sheets
                            .borrow_mut()
                            .retain(|w| IsWindow(Some(*w)).as_bool());
                        !s.trust.is_store() && s.sheets.borrow().len() < sheet::LIMIT
                    })
                    .and_then(|s| {
                        let made = sheet::open(
                            &args,
                            sheet::Make {
                                environment: &opener,
                                profile: &s.profile,
                                private: s.private,
                                owner: s.owner.get(),
                                dark: s.dark.get(),
                            },
                        )?;
                        Some((s, made))
                    });
                match opened {
                    Some((shared, Ok(window))) => shared.sheets.borrow_mut().push(window),
                    _ => args.SetHandled(true)?,
                }
                Ok(())
            })),
            &mut token,
        )?;
        let weak = Rc::downgrade(shared);
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, _| {
                if let Some(shared) = weak.upgrade() {
                    shared.handler.event(HostEvent::ProcessTerminated);
                }
                Ok(())
            })),
            &mut token,
        )?;
        // The app's own shortcuts reach the editor window while the page
        // has the keys, as AppKit's key equivalents reach the menu: any key
        // with Ctrl or Alt and the function keys, but the page's editing
        // keys (Ctrl+A/C/V/X/Y/Z).
        let parent = container_parent(controller);
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let mut key = 0u32;
                let mut lparam = 0i32;
                args.KeyEventKind(&mut kind)?;
                args.VirtualKey(&mut key)?;
                args.KeyEventLParam(&mut lparam)?;
                if !forwards(key) {
                    return Ok(());
                }
                let message = match kind {
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN => WM_KEYDOWN,
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_UP => WM_KEYUP,
                    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN => WM_SYSKEYDOWN,
                    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_UP => WM_SYSKEYUP,
                    _ => return Ok(()),
                };
                if let Some(window) = parent() {
                    let _ = PostMessageW(
                        Some(window),
                        message,
                        WPARAM(key as usize),
                        LPARAM(lparam as isize),
                    );
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        controller.SetIsVisible(false)?;
        web.Navigate(&HSTRING::from(address))?;
        *shared.view.borrow_mut() = Some(View {
            controller: controller.clone(),
            web,
            environment: environment.clone(),
        });
    }
    shared.geometry_dirty.set(true);
    shared.handler.event(HostEvent::GeometryChanged);
    Ok(())
}
/// What every web view of the app refuses (the macOS hosts' delegates):
/// subframe navigations, new windows, permissions, downloads, script
/// dialogs, the browser's own menus and keys, autofill, swipes.
///
/// `opens_windows`: the caller handles `window.open` itself (a page's
/// ui.modal sheets); otherwise every new window is refused.
pub(crate) unsafe fn lock_down(
    web: &ICoreWebView2,
    opens_windows: bool,
) -> ::windows::core::Result<()> {
    // SAFETY: COM calls on this thread's web view.
    unsafe {
        let settings = web.Settings()?;
        settings.SetAreDevToolsEnabled(cfg!(debug_assertions))?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetIsStatusBarEnabled(false)?;
        settings.SetIsZoomControlEnabled(false)?;
        settings.SetIsBuiltInErrorPageEnabled(false)?;
        if let Ok(settings3) = settings.cast::<ICoreWebView2Settings3>() {
            // The app's shortcuts, not the browser's (reload, find, print).
            settings3.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            settings4.SetIsPasswordAutosaveEnabled(false)?;
            settings4.SetIsGeneralAutofillEnabled(false)?;
        }
        if let Ok(settings6) = settings.cast::<ICoreWebView2Settings6>() {
            settings6.SetIsSwipeNavigationEnabled(false)?;
        }
        let mut token = 0i64;
        web.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        if !opens_windows {
            web.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        web.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        if let Ok(web4) = web.cast::<ICoreWebView2_4>() {
            web4.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(|_, args| {
                    if let Some(args) = args {
                        args.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
    }
    Ok(())
}
/// The top-level window the page is in, when it is in one.
fn container_parent(controller: &ICoreWebView2Controller) -> impl Fn() -> Option<HWND> + use<> {
    let controller = controller.clone();
    move || {
        let mut container = HWND::default();
        // SAFETY: plain queries on this thread's controller and windows.
        unsafe {
            controller.ParentWindow(&mut container).ok()?;
            let root = GetAncestor(container, GA_ROOT);
            (!root.is_invalid() && root != parking()).then_some(root)
        }
    }
}
/// Whether a key the page did not take as text goes to the app.
fn forwards(key: u32) -> bool {
    use ::windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_F1, VK_F24, VK_MENU,
    };
    // SAFETY: plain key-state queries of this thread's input.
    let down = |vk: u16| unsafe { GetKeyState(i32::from(vk)) } < 0;
    let (ctrl, alt) = (down(VK_CONTROL.0), down(VK_MENU.0));
    let function = (u32::from(VK_F1.0)..=u32::from(VK_F24.0)).contains(&key);
    // The page's own: its editing keys (with Shift too: Ctrl+Shift+Z redoes).
    let editing =
        ctrl && !alt && matches!(char::from_u32(key), Some('A' | 'C' | 'V' | 'X' | 'Y' | 'Z'));
    // Modifier keys alone travel with the keys they modify.
    let modifier = matches!(key, 0x10..=0x12 | 0xA0..=0xA5);
    !modifier && (function || (ctrl || alt) && !editing)
}

impl DomPanelHost for WebDomHost {
    fn generation(&self) -> Generation {
        self.shared.channel.borrow().generation
    }
    fn create(&mut self, panel: PanelSpec) -> Result<()> {
        if !self.shared.panels.borrow().items.is_empty() {
            return Err(Error::DuplicatePanel);
        }
        if self.shared.ready.get() {
            self.shared
                .send(json!({"kind":"create","panel":panel.id,"label":panel.label}))?;
        }
        self.shared.panels.borrow_mut().create(panel)
    }
    fn attach(&mut self, id: PanelId, slot: PanelSlot) -> Result<()> {
        self.check(self.generation(), id)?;
        if !slot.bounds.valid() || !slot.clip.valid() {
            return Err(Error::InvalidGeometry);
        }
        if self.shared.panels.borrow().items[&id].slot.as_ref() == Some(&slot) {
            return Ok(());
        }
        if self.shared.ready.get() {
            self.shared
                .send(json!({"kind":"slot","panel":id,"slot":slot}))?;
        }
        let mut panels = self.shared.panels.borrow_mut();
        panels.get(id)?.slot = Some(slot);
        self.shared.geometry_dirty.set(true);
        Ok(())
    }
    fn detach(&mut self, id: PanelId) -> Result<()> {
        self.check(self.generation(), id)?;
        if self.shared.ready.get() {
            self.shared
                .send(json!({"kind":"slot","panel":id,"slot":Value::Null}))?;
        }
        let mut panels = self.shared.panels.borrow_mut();
        panels.get(id)?.slot = None;
        self.shared.geometry_dirty.set(true);
        Ok(())
    }
    fn destroy(&mut self, id: PanelId) -> Result<()> {
        self.check(self.generation(), id)?;
        if self.shared.ready.get() {
            self.shared.send(json!({"kind":"destroy","panel":id}))?;
        }
        self.shared.panels.borrow_mut().items.remove(&id);
        self.shared.geometry_dirty.set(true);
        Ok(())
    }
    fn apply(&mut self, g: Generation, id: PanelId, batch: Value) -> Result<()> {
        self.check(g, id)?;
        if !self.shared.ready.get() {
            return Err(Error::Backpressure);
        }
        self.shared
            .send(json!({"kind":"batch","panel":id,"batch":batch}))
    }
    fn focus(&mut self, id: PanelId, node: Option<u64>) -> Result<()> {
        self.check(self.generation(), id)?;
        if !self.shared.ready.get() {
            return Err(Error::Backpressure);
        }
        if self.shared.panels.borrow().items[&id].slot.is_none() {
            return Err(Error::Forbidden);
        }
        if let Some(view) = self.shared.view.borrow().as_ref() {
            let _ = unsafe {
                view.controller
                    .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
            };
        }
        self.shared
            .send(json!({"kind":"focus","panel":id,"node":node}))
    }
}

impl Drop for WebDomHost {
    fn drop(&mut self) {
        self.shared.closed.set(true);
        for window in self.shared.sheets.borrow_mut().drain(..) {
            sheet::close(window);
        }
        if let Some(pending) = self.shared.pending.borrow_mut().take() {
            let _ = unsafe { pending.deferral.Complete() };
        }
        if let Some(view) = self.shared.view.borrow_mut().take() {
            // SAFETY: this host's controller, closed once.
            let _ = unsafe { view.controller.Close() };
        }
        // SAFETY: this host's container window.
        unsafe {
            if IsWindow(Some(self.container)).as_bool() {
                let _ = DestroyWindow(self.container);
            }
        }
    }
}

/// `read_contribution`'s script (macOS's): the panel's text (even off
/// screen) and controls (role, label, value, state, panel-relative bounds),
/// capped.
const READ_CONTRIBUTION: &str = r#"(()=>{const root=document.querySelector('[data-pm-contribution='+JSON.stringify($ID)+']');if(!root)throw Error('no such panel');const box=root.getBoundingClientRect();const text=(root.textContent||'').replace(/\s+/g,' ').trim().slice(0,20000);const controls=[];for(const el of root.querySelectorAll('button,a[href],input,select,textarea,[role=button],[role=checkbox],[role=switch],[role=slider],[role=tab],[role=menuitem],[contenteditable=""],[contenteditable=true]')){if(controls.length>=200)break;const type=(el.getAttribute('type')||'').toLowerCase();if(type==='password'||type==='file'||type==='hidden')continue;const r=el.getBoundingClientRect();if(r.width===0&&r.height===0)continue;const tag=el.tagName;const role=el.getAttribute('role')||(tag==='A'?'link':tag==='SELECT'?'combobox':tag==='TEXTAREA'?'textbox':tag==='INPUT'?(type==='checkbox'?'checkbox':type==='radio'?'radio':type==='range'?'slider':'textbox'):el.isContentEditable?'textbox':'button');const label=(el.getAttribute('aria-label')||(el.labels&&el.labels[0]&&el.labels[0].textContent)||(tag==='INPUT'||tag==='SELECT'||tag==='TEXTAREA'?'':el.textContent)||el.getAttribute('placeholder')||el.getAttribute('title')||el.getAttribute('name')||'').trim().slice(0,200);const c={role,label};if((tag==='INPUT'||tag==='TEXTAREA'||tag==='SELECT')&&type!=='checkbox'&&type!=='radio')c.value=String(el.value).slice(0,500);if(type==='checkbox'||type==='radio')c.checked=!!el.checked;if(el.disabled||el.getAttribute('aria-disabled')==='true')c.disabled=true;if(tag==='SELECT')c.options=Array.from(el.options).slice(0,100).map(o=>o.text);c.bounds={x:Math.round(r.left-box.left),y:Math.round(r.top-box.top),width:Math.round(r.width),height:Math.round(r.height)};controls.push(c);}return JSON.stringify({text,controls});})()"#;
