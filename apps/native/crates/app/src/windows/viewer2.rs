//! Viewer 2 on Windows: the View menu's Viewer section (shown by the drawn
//! menu bar, its checks following the focused editor) and the popout
//! viewer, a window of its own whose composition layer the engine presents
//! to through its own display link and output binding, as macOS's popout
//! has its own CAMetalLayer. Studio 3D's extra panes are the same viewer
//! embedded under an editor's content.
use super::{Action, CHANNELS, GUIDE_TOGGLES, MEDIA_MODES, OutputMode, PaneInput, guide_checked, proxies_checked};
use crate::session::Controller;
use gpui::{App, AppContext as _, WeakEntity};
use gpui_windows::composition_layers::ContentLayer;
use pm_engine_service::{Channels, MediaMode, ViewerLayer};
use pm_shell::NativeWindow;
use pm_shell::popup_menu::MenuItem;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

/// What the Viewer section's checks show: the focused editor's state.
#[derive(Clone, Copy)]
struct Checks {
    output: OutputMode,
    media: MediaMode,
    channels: Channels,
    rulers: bool,
    grid: bool,
    safe: bool,
    guides: bool,
    popout: bool,
    skimming: bool,
    audio_skimming: bool,
}

thread_local! {
    static CONTROLLERS: RefCell<Vec<WeakEntity<Controller>>> = const { RefCell::new(Vec::new()) };
    static CHECKS: Cell<Option<Checks>> = const { Cell::new(None) };
}

pub fn install(entity: &gpui::Entity<Controller>, _cx: &mut App) {
    let weak = entity.downgrade();
    CONTROLLERS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|w| w.upgrade().is_some());
        c.push(weak);
    });
}

/// The controller owning the active window (an editor or its popout),
/// else the first live one.
fn focused(cx: &mut App) -> Option<gpui::Entity<Controller>> {
    let live: Vec<_> = CONTROLLERS.with(|c| c.borrow().iter().filter_map(|w| w.upgrade()).collect());
    live.iter()
        .find(|c| {
            let v = c.read(cx);
            v.host.borrow().is_key() || v.popout.as_ref().is_some_and(|p| p.is_active(cx))
        })
        .or(live.first())
        .cloned()
}

/// Runs a Viewer-section action on the focused editor.
pub fn act(action: Action, cx: &mut App) {
    if let Some(c) = focused(cx) {
        c.update(cx, |v, cx| v.viewer_action(action, cx));
    }
}

/// The View menu's Viewer section as menu rows, each row's index naming
/// its action in the returned list (submenus numbered in preorder).
pub fn view_section() -> (Vec<MenuItem>, Vec<Option<Action>>) {
    let checks = CHECKS.with(Cell::get);
    let on = |action: Action| {
        let Some(c) = checks else { return false };
        match action {
            Action::Output(mode) => mode == c.output,
            Action::Media(mode) => mode == c.media,
            Action::Channels(mode) => mode == c.channels,
            Action::Rulers => c.rulers,
            Action::Grid => c.grid,
            Action::LockGuides | Action::Snapping => guide_checked(
                action,
                pm_shell::viewer_preference("PowermoveGuidesLocked", false),
                pm_shell::viewer_preference("PowermoveViewerSnapping", true),
            ),
            Action::ToggleProxies => proxies_checked(c.media),
            Action::SafeAreas => c.safe,
            Action::Guides => c.guides,
            Action::Popout => c.popout,
            Action::Skimming => c.skimming,
            Action::AudioSkimming => c.audio_skimming,
            _ => false,
        }
    };
    let mut actions: Vec<Option<Action>> = vec![];
    let mut row = |label: &str, action: Option<Action>, children: Vec<MenuItem>, shortcut: Option<&str>| {
        let index = actions.len();
        actions.push(action);
        MenuItem {
            label: label.into(),
            index,
            enabled: true,
            checked: action.is_some_and(on),
            header: false,
            separator: false,
            shortcut: shortcut.map(str::to_owned),
            children,
        }
    };
    let mut items = vec![];
    let output = OutputMode::ALL.iter().map(|m| row(m.label(), Some(Action::Output(*m)), vec![], None)).collect();
    items.push(row("Viewer Output", None, output, None));
    let media = MEDIA_MODES.iter().map(|(m, label)| row(label, Some(Action::Media(*m)), vec![], None)).collect();
    items.push(row("Viewer Media", None, media, None));
    let channels = CHANNELS.iter().map(|(m, label, _)| row(label, Some(Action::Channels(*m)), vec![], None)).collect();
    items.push(row("Channels", None, channels, None));
    for (label, action) in [
        ("Toggle Proxies", Action::ToggleProxies),
        ("Show Rulers", Action::Rulers),
        ("Show Grid", Action::Grid),
        ("Clear Guides", Action::ClearGuides),
        GUIDE_TOGGLES[0],
        GUIDE_TOGGLES[1],
        ("Show Safe Areas", Action::SafeAreas),
        ("Show Guides", Action::Guides),
        ("Popout Viewer", Action::Popout),
        ("Render Selection", Action::RenderSelection),
        ("Keep Rendered", Action::KeepRendered),
        ("Delete Rendered Frames", Action::DeleteRendered),
    ] {
        items.push(row(label, Some(action), vec![], None));
    }
    let skim = vec![
        row("Skimming", Some(Action::Skimming), vec![], Some("alt-s")),
        row("Audio Skimming", Some(Action::AudioSkimming), vec![], Some("alt-shift-s")),
    ];
    items.push(row("Skimming", None, skim, None));
    items.push(row("Apply LUT…", Some(Action::ApplyLut), vec![], None));
    items.push(row("Interpret Footage…", Some(Action::InterpretFootage), vec![], None));
    let mut interpret = vec![row("As the File Says", Some(Action::Interpret(None)), vec![], None)];
    for (index, log) in crate::colour::CAMERA_LOGS.iter().enumerate() {
        interpret.push(row(log.label, Some(Action::Interpret(Some(index))), vec![], None));
    }
    interpret.push(row("Crop to Clean Aperture", Some(Action::CleanAperture), vec![], None));
    items.push(row("Interpret Selection As", None, interpret, None));
    (items, actions)
}

/// Checkmarks follow the focused controller's state.
pub fn update_checks(
    output: OutputMode,
    media: MediaMode,
    channels: Channels,
    [rulers, grid]: [bool; 2],
    safe: bool,
    guides: bool,
    popout: bool,
) {
    CHECKS.with(|c| {
        let (skimming, audio_skimming) = c.get().map_or((false, false), |c| (c.skimming, c.audio_skimming));
        c.set(Some(Checks {
            output,
            media,
            channels,
            rulers,
            grid,
            safe,
            guides,
            popout,
            skimming,
            audio_skimming,
        }))
    });
}

/// Checkmarks of View ▸ Skimming.
pub fn update_skim_checks(skimming: bool, audio: bool) {
    CHECKS.with(|c| {
        if let Some(mut checks) = c.get() {
            checks.skimming = skimming;
            checks.audio_skimming = audio;
            c.set(Some(checks));
        }
    });
}

/// Where a popout's or pane's layer stands and what it hears.
struct Slot {
    content: ContentLayer,
    layer: ViewerLayer,
    /// The pane's frame in its window's points, `[x, y, w, h]`.
    frame: Cell<Option<[f64; 4]>>,
    input: RefCell<Option<async_channel::Sender<PaneInput>>>,
}
impl Slot {
    /// Places the layer at `frame` (window points) and sizes its drawable.
    fn place(&self, frame: [f64; 4], scale: f64) {
        let [x, y, w, h] = frame;
        self.content
            .set_frame((x * scale) as f32, (y * scale) as f32, (w * scale) as f32, (h * scale) as f32);
        self.content.commit();
        self.layer
            .set_drawable_size((w * scale).round().max(1.) as u32, (h * scale).round().max(1.) as u32);
        self.frame.set(Some(frame));
    }
}

/// The popout window's content: the viewer fills it; GPUI draws nothing
/// over it.
struct PopoutRoot {
    slot: Option<Rc<Slot>>,
}
impl gpui::Render for PopoutRoot {
    fn render(&mut self, window: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{Styled as _, canvas};
        let size = window.viewport_size();
        if let Some(slot) = &self.slot {
            slot.place(
            [0., 0., f32::from(size.width) as f64, f32::from(size.height) as f64],
            window.scale_factor() as f64,
            );
        }
        canvas(|_, _, _| {}, |_, _, _, _| {}).size_full()
    }
}

/// A second viewer on the same engine device, following the editor's
/// publications and transport. It has no audio (the editor's viewer owns
/// the audio device) and its own display link and output binding.
pub struct Popout {
    pub window: Rc<NativeWindow>,
    handle: Option<gpui::AnyWindowHandle>,
    slot: Rc<Slot>,
    pub layer: ViewerLayer,
    pub viewer: Rc<RefCell<Option<pm_engine_service::Viewer>>>,
    pub output: Rc<Cell<Option<pm_engine_service::Output>>>,
    binding: Option<pm_engine_service::layers::OutputBinding>,
    link: Option<pm_engine_service::layers::DisplayLink>,
    /// Last transport state mirrored from the editor: (playing, media ticks).
    pub mirrored: Option<(bool, i64)>,
    /// A pane inside the editor window (Studio 3D views), not a window.
    embedded: bool,
    /// The pane's camera and preview pull-down (drawn by the pane's owner).
    pub menu: Option<()>,
}

fn layer_over(hwnd: isize) -> anyhow::Result<(ContentLayer, ViewerLayer)> {
    let content = ContentLayer::below_content(hwnd)
        .ok_or_else(|| anyhow::anyhow!("the window composes without DirectComposition"))?;
    // SAFETY: the content layer keeps both COM objects alive; the viewer
    // layer takes references of its own.
    let layer = unsafe { ViewerLayer::from_visual(content.visual_ptr(), content.device_ptr()) };
    Ok((content, layer))
}

impl Popout {
    pub fn open(title: &str, cx: &mut App) -> anyhow::Result<(Self, async_channel::Receiver<()>)> {
        use gpui::{Bounds, WindowBounds, WindowOptions, point, px, size};
        // Bottom-right of the screen: a fully covered editor viewer gets its
        // frames back slowly, which stalls the shared worker.
        let display = cx.primary_display();
        let visible = display.as_ref().map(|d| d.visible_bounds());
        let (w, h) = (px(640.), px(360.));
        let origin = visible.map_or(point(px(160.), px(160.)), |v| {
            point(v.origin.x + v.size.width - w, v.origin.y + v.size.height - h)
        });
        let (closed, rx) = async_channel::bounded(1);
        let shared: Rc<RefCell<Option<Rc<Slot>>>> = Rc::default();
        let made = shared.clone();
        let failure: Rc<RefCell<Option<anyhow::Error>>> = Rc::default();
        let failed = failure.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, size(w, h)))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(title.to_owned().into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            ..Default::default()
        };
        let handle = cx.open_window(options, move |window, cx| {
            let hwnd = NativeWindow::of(window).map_or(0, |w| w.hwnd());
            let slot = match layer_over(hwnd) {
                Ok((content, layer)) => Rc::new(Slot {
                    content,
                    layer,
                    frame: Cell::new(None),
                    input: RefCell::new(None),
                }),
                Err(e) => {
                    *failed.borrow_mut() = Some(e);
                    window.remove_window();
                    return cx.new(|_| PopoutRoot { slot: None });
                }
            };
            *made.borrow_mut() = Some(slot.clone());
            window.on_window_should_close(cx, move |_, _| {
                let _ = closed.try_send(());
                true
            });
            cx.new(|_| PopoutRoot { slot: Some(slot) })
        })?;
        if let Some(e) = failure.borrow_mut().take() {
            return Err(e);
        }
        let slot = shared.borrow_mut().take().ok_or_else(|| anyhow::anyhow!("the popout window did not open"))?;
        let window = handle
            .update(cx, |_, w, _| NativeWindow::of(w))
            .ok()
            .flatten()
            .ok_or_else(|| anyhow::anyhow!("the popout window has no handle"))?;
        Ok((
            Self {
                window: Rc::new(window),
                handle: Some(handle.into()),
                layer: slot.layer.clone(),
                slot,
                viewer: Default::default(),
                output: Default::default(),
                binding: None,
                link: None,
                mirrored: None,
                embedded: false,
                menu: None,
            },
            rx,
        ))
    }
    /// A pane under `window`'s content: one of the Studio 3D views, with its
    /// own layer, display link and viewer.
    pub fn embed(window: &NativeWindow) -> anyhow::Result<Self> {
        let (content, layer) = layer_over(window.hwnd())?;
        content.hide();
        content.commit();
        let slot = Rc::new(Slot {
            content,
            layer: layer.clone(),
            frame: Cell::new(None),
            input: RefCell::new(None),
        });
        Ok(Self {
            window: Rc::new(*window),
            handle: None,
            slot,
            layer,
            viewer: Default::default(),
            output: Default::default(),
            binding: None,
            link: None,
            mirrored: None,
            embedded: true,
            menu: None,
        })
    }
    /// Whether the popout's window is the active one.
    pub fn is_active(&self, cx: &App) -> bool {
        self.handle
            .and_then(|h| h.window_id().into())
            .is_some_and(|id: gpui::WindowId| cx.active_window().is_some_and(|w| w.window_id() == id))
    }
    /// Takes an embedded pane off screen until it is placed again.
    pub fn hide(&self) {
        if self.slot.frame.take().is_some() {
            self.slot.content.hide();
            self.slot.content.commit();
        }
    }
    /// Places an embedded pane: `[x, y, w, h]` in content points, top-left
    /// origin, as the shell lays out the viewer.
    pub fn place(&self, rect: [f64; 4], _tile: [f64; 4]) {
        if self.slot.frame.get() != Some(rect) {
            use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
            // SAFETY: a plain query; a stale handle answers 0.
            let dpi = unsafe { GetDpiForWindow(self.window.hwnd() as _) };
            self.slot.place(rect, dpi.max(96) as f64 / 96.);
        }
    }
    /// The pane's frame in its window's points, while placed.
    pub fn frame(&self) -> Option<[f64; 4]> {
        self.slot.frame.get()
    }
    /// Where an embedded pane's pointer input goes (its owner feeds it).
    pub fn listen(&self, input: async_channel::Sender<PaneInput>) {
        *self.slot.input.borrow_mut() = Some(input);
    }
    /// Sends pointer input at window point `at` to the pane's listener, in
    /// its normalized points; false when `at` is outside the pane.
    pub fn pointer(&self, at: [f64; 2], kind: fn([f64; 2]) -> PaneInput) -> bool {
        let (Some([x, y, w, h]), Some(tx)) = (self.slot.frame.get(), self.slot.input.borrow().clone()) else {
            return false;
        };
        let uv = [(at[0] - x) / w.max(1.), (at[1] - y) / h.max(1.)];
        if !(0. ..=1.).contains(&uv[0]) || !(0. ..=1.).contains(&uv[1]) {
            return false;
        }
        let _ = tx.try_send(kind(uv));
        true
    }
    /// Binds output/display-link feeds to the current viewer (call after
    /// creating or replacing it).
    pub fn bind(&mut self, viewer: pm_engine_service::Viewer, hz: f64) {
        if let Some(old) = self.viewer.borrow_mut().replace(viewer) {
            old.retire();
        }
        self.mirrored = None;
        let placed = self.viewer.clone();
        let output = self.output.clone();
        let binding = pm_engine_service::layers::OutputBinding::new(
            self.window.hwnd(),
            self.layer.clone(),
            Rc::new(move |o| {
                output.set(Some(o));
                if let Some(v) = &*placed.borrow() {
                    let _ = v.configure(o);
                }
            }),
        );
        binding.sync();
        self.binding = Some(binding);
        if self.link.is_none() {
            let ticks = self.viewer.clone();
            self.link = Some(pm_engine_service::layers::DisplayLink::new(
                self.window.hwnd(),
                hz,
                Rc::new(move |target, interval| {
                    if let Some(v) = &*ticks.borrow() {
                        let _ = v.display_tick(target, interval);
                    }
                }),
            ));
        }
    }
    /// Publishes a drawable size the layer took since the binding last looked.
    pub fn poll(&self) {
        if let Some(binding) = &self.binding {
            binding.poll();
        }
    }
    pub fn initial_output(&self) -> pm_engine_service::Output {
        let (width, height) = self.layer.drawable_size();
        pm_engine_service::layers::screen_output(self.window.hwnd(), width, height).map_or(
            pm_engine_service::Output {
                width,
                height,
                display: 0,
                headroom: 1.,
                crop: None,
            },
            |(o, _)| o,
        )
    }
    pub fn set_link_paused(&self, paused: bool) {
        if let Some(link) = &self.link {
            link.set_paused(paused);
        }
    }
    /// Stops feeds and retires the viewer; the window closes if still open.
    pub fn shutdown(mut self) {
        self.binding.take();
        self.link.take();
        if let Some(v) = self.viewer.borrow_mut().take() {
            v.retire();
        }
        if let Some(handle) = self.handle.take() {
            pm_shell::defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }
}

/// Each display's work area in screen pixels, `[x, y, w, h]`, and its
/// whole frame.
fn displays() -> Vec<([i32; 4], [i32; 4])> {
    use windows_sys::Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO},
    };
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        // SAFETY: `data` is the Vec below, alive for the enumeration.
        let out = unsafe { &mut *(data as *mut Vec<([i32; 4], [i32; 4])>) };
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = size_of::<MONITORINFO>() as u32;
        // SAFETY: a monitor the enumeration handed over; info sized.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            let rect = |r: RECT| [r.left, r.top, r.right - r.left, r.bottom - r.top];
            out.push((rect(info.rcWork), rect(info.rcMonitor)));
        }
        1
    }
    let mut out: Vec<([i32; 4], [i32; 4])> = vec![];
    // SAFETY: the callback only writes the Vec passed as its data.
    unsafe {
        EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(each), &mut out as *mut _ as LPARAM)
    };
    out
}

/// Moves a window onto display `index`, centred in its work area
/// (automation: display moves).
pub fn move_to_screen(window: &NativeWindow, index: usize) -> anyhow::Result<()> {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos},
    };
    let all = displays();
    let Some(&([x, y, w, h], _)) = all.get(index) else {
        anyhow::bail!("no screen {index} ({} screens)", all.len());
    };
    let hwnd = window.hwnd() as _;
    let mut r: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: the window's own handle and a RECT to fill.
    unsafe { GetWindowRect(hwnd, &mut r) };
    let (ww, wh) = ((r.right - r.left).min(w), (r.bottom - r.top).min(h));
    // SAFETY: as above.
    unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x + (w - ww) / 2, y + (h - wh) / 2, ww, wh, SWP_NOZORDER | SWP_NOACTIVATE) };
    Ok(())
}

/// Displays with their frames and output facts (automation).
pub fn screens() -> Vec<serde_json::Value> {
    displays()
        .into_iter()
        .map(|(_, frame)| serde_json::json!({ "frame": frame }))
        .collect()
}
