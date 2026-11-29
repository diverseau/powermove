//! The Windows editor window host: what `native.rs` is on macOS, over GPUI
//! and Win32 instead of AppKit. The window's chrome (the toolbar, its tabs,
//! menus and the palette) is drawn by GPUI in the window itself; keys are
//! read before GPUI dispatches them, resolved against the keymap (Ctrl is
//! the keymap's `ctrl`, the Windows twin of every `cmd` row) and sent to the
//! editor as commands, as AppKit's key monitor does.

use crate::keyboard::{Class, Effect, Key, Resolver};
pub use crate::native_model::{
    ADD, ADD_3D, AgentStatus, Command, ExportActivity, ExtensionAddMenuItem, ExtensionMenuItem,
    ExtensionMenuSection, ExtensionToolbarItem, ExtensionToolbarMod, MenuEntry, MenuState,
    PROJECT_MENU_RECENT, SHAPES, TaskStatus, document_subtitle, opens_in_place,
    project_menu_entries, zoom_limit,
};
pub(crate) use crate::native_model::NativePanelGeometry;
use crate::transient::Choice;
use pm_design::{Accessibility, Scheme, Tokens};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

/// Prints once per name what this build does not do on Windows yet, so the
/// gaps show in a run's log rather than as silence.
pub(crate) fn not_yet(what: &str) {
    thread_local! {
        static SAID: RefCell<std::collections::HashSet<String>> = RefCell::default();
    }
    SAID.with(|s| {
        if s.borrow_mut().insert(what.to_owned()) {
            eprintln!("pm-shell (Windows): {what} is not available yet");
        }
    });
}

/// The system's accessibility settings: Windows' animation, contrast and
/// transparency switches. Development builds may force them as on macOS
/// (`PM_NATIVE_ACCESSIBILITY=reduce-motion,…`).
pub fn settings() -> Accessibility {
    let forced = if cfg!(debug_assertions) {
        std::env::var("PM_NATIVE_ACCESSIBILITY").unwrap_or_default()
    } else {
        String::new()
    };
    let on = |name: &str| forced.split(',').any(|f| f.trim() == name);
    Accessibility {
        reduce_transparency: on("reduce-transparency") || !system::transparency_effects(),
        increase_contrast: on("increase-contrast") || system::high_contrast(),
        reduce_motion: on("reduce-motion") || !system::client_area_animation(),
    }
}

/// The light or dark scheme apps are asked to use
/// (`HKCU\…\Themes\Personalize\AppsUseLightTheme`).
pub fn system_scheme() -> Scheme {
    // The app's own choice (Settings › Appearance) wins over the system's.
    match gpui_windows::appearance_override() {
        Some(gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight) => {
            return Scheme::Light;
        }
        Some(_) => return Scheme::Dark,
        None => {}
    }
    if system::apps_use_light_theme() {
        Scheme::Light
    } else {
        Scheme::Dark
    }
}

/// The system accent colour (0xRRGGBB) for `scheme`: Windows has one accent
/// for both.
pub fn system_accent(_scheme: Scheme) -> Option<u32> {
    system::accent_color()
}

mod system {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SystemParametersInfoW,
    };

    pub fn client_area_animation() -> bool {
        let mut on = 1i32;
        // SAFETY: the out parameter is a BOOL.
        let ok = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut on as *mut i32).cast(), 0)
        };
        ok == 0 || on != 0
    }

    pub fn high_contrast() -> bool {
        use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
        let mut hc: HIGHCONTRASTW = unsafe { std::mem::zeroed() };
        hc.cbSize = std::mem::size_of::<HIGHCONTRASTW>() as u32;
        // SAFETY: the out parameter is a HIGHCONTRASTW of the stated size.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                hc.cbSize,
                (&mut hc as *mut HIGHCONTRASTW).cast(),
                0,
            )
        };
        ok != 0 && hc.dwFlags & HCF_HIGHCONTRASTON != 0
    }

    fn personalize(name: &str) -> Option<u32> {
        windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
            .ok()?
            .get_u32(name)
            .ok()
    }

    pub fn transparency_effects() -> bool {
        personalize("EnableTransparency").is_none_or(|v| v != 0)
    }

    pub fn apps_use_light_theme() -> bool {
        personalize("AppsUseLightTheme").is_some_and(|v| v != 0)
    }

    /// DWM's colourization colour, `0xAARRGGBB`.
    pub fn accent_color() -> Option<u32> {
        use windows_sys::Win32::Graphics::Dwm::DwmGetColorizationColor;
        let (mut color, mut opaque) = (0u32, 0i32);
        // SAFETY: both out parameters are local.
        if unsafe { DwmGetColorizationColor(&mut color, &mut opaque) } < 0 {
            return None;
        }
        Some(color & 0x00FF_FFFF)
    }
}

// Window bookkeeping, as AppKit's window numbers are on macOS: each editor
// window's session id, its host and its command route.
thread_local! {
    static HOSTS: RefCell<HashMap<gpui::WindowId, std::rc::Weak<RefCell<Host>>>> =
        RefCell::new(HashMap::new());
    static WINDOW_IDS: RefCell<HashMap<gpui::WindowId, u64>> = RefCell::new(HashMap::new());
    static FRONT: Cell<Option<gpui::WindowId>> = const { Cell::new(None) };
    static RESTORE_TAB_INDEX: RefCell<HashMap<u64, usize>> = RefCell::new(HashMap::new());
}
static RESTORE_ARRANGING: AtomicBool = AtomicBool::new(false);
static FRONT_RESTORING: AtomicU64 = AtomicU64::new(0);

pub fn set_restore_arranging(arranging: bool) {
    RESTORE_ARRANGING.store(arranging, Ordering::Release);
}
pub fn restore_arranging() -> bool {
    RESTORE_ARRANGING.load(Ordering::Acquire)
}
pub fn set_front_restoring(id: Option<u64>) {
    FRONT_RESTORING.store(id.unwrap_or(0), Ordering::Release);
}
/// The front window still opening its restored project, if one is.
pub fn front_restoring() -> Option<u64> {
    Some(FRONT_RESTORING.load(Ordering::Acquire)).filter(|id| *id != 0)
}
/// The session id of the editor window in front.
pub fn front_window_id() -> Option<u64> {
    let front = FRONT.with(Cell::get)?;
    WINDOW_IDS.with(|m| m.borrow().get(&front).copied())
}
pub fn live_window_ids() -> Vec<u64> {
    WINDOW_IDS.with(|m| m.borrow().values().copied().filter(|id| *id != 0).collect())
}
/// A restored window's place in its group's strip.
pub fn restore_tab_index(id: u64, index: usize) {
    RESTORE_TAB_INDEX.with(|m| m.borrow_mut().insert(id, index));
}
/// A restored tab joins its leader's group at its saved place, hidden
/// behind the tab that shows (the front one is brought forward after).
pub(crate) fn join_restored_tab(leader: u64, member: u64) {
    let (Some(lead), Some(own)) = (host_of_session(leader), host_of_session(member)) else {
        return;
    };
    let (lead, own) = (lead.borrow().window.hwnd(), own.borrow().window.hwnd());
    let index_of = |id: u64| RESTORE_TAB_INDEX.with(|m| m.borrow().get(&id).copied().unwrap_or(0));
    let mine = index_of(member);
    let before = crate::tab_group::group_of(lead)
        .into_iter()
        .filter_map(host_of_hwnd)
        .filter(|h| index_of(h.borrow().session_id.get()) <= mine)
        .count();
    crate::tab_group::join(lead, own, Some(before), false);
}
fn host_of_session(id: u64) -> Option<Rc<RefCell<Host>>> {
    hosts().into_iter().find(|h| h.borrow().session_id.get() == id)
}
fn host_of_hwnd(hwnd: isize) -> Option<Rc<RefCell<Host>>> {
    hosts().into_iter().find(|h| h.borrow().window.hwnd() == hwnd)
}
/// A tab in the strip: its window, title, edited state, and whether its
/// window shows a project (Home is never a tab).
#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub window: isize,
    pub title: String,
    pub edited: bool,
    /// The project's file, when it has one.
    pub file: Option<String>,
}
/// Whether another tab's different title starts and ends as `title` does, so
/// cutting both in the middle would show the same text.
fn alike_ends(title: &str, tabs: &[Tab]) -> bool {
    const ENDS: usize = 8;
    let ends = |t: &str| {
        let chars: Vec<char> = t.chars().collect();
        let n = chars.len();
        (
            chars[..ENDS.min(n)].iter().collect::<String>(),
            chars[n.saturating_sub(ENDS)..].iter().collect::<String>(),
        )
    };
    let mine = ends(title);
    tabs.iter().any(|t| t.title != title && ends(&t.title) == mine)
}
/// What a tab shows when its name would read like another tab's however it
/// is cut: the name from the word where the two part, after an ellipsis.
/// `None`: the name as it is.
fn distinct_title(title: &str, tabs: &[Tab]) -> Option<String> {
    if !alike_ends(title, tabs) {
        return None;
    }
    let chars: Vec<char> = title.chars().collect();
    let shared = tabs
        .iter()
        .filter(|t| t.title != title && alike_ends(&t.title, tabs))
        .map(|t| chars.iter().zip(t.title.chars()).take_while(|(a, b)| **a == *b).count())
        .max()?;
    // Back to the start of the word where they part.
    let start = chars[..shared.min(chars.len())]
        .iter()
        .rposition(|c| c.is_whitespace())
        .map_or(0, |i| i + 1);
    (start > 0).then(|| format!("…{}", chars[start..].iter().collect::<String>()))
}
/// What a tab's cell says (macOS's `tab_label`): names that read alike show
/// from where they part; a name another tab has exactly leads with what
/// tells the two apart (its file's name, or its folder's when those match
/// too); projects of the library named alike are numbered after the first.
pub fn tab_label(tab: &Tab, tabs: &[Tab]) -> String {
    if let Some(distinct) = distinct_title(&tab.title, tabs) {
        return distinct;
    }
    let twins: Vec<&Tab> = tabs
        .iter()
        .filter(|t| t.window != tab.window && t.title == tab.title)
        .collect();
    if twins.is_empty() {
        return tab.title.clone();
    }
    let path = |t: &Tab| t.file.as_deref().map(std::path::PathBuf::from);
    let stem = |t: &Tab| path(t).and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()));
    let folder = |t: &Tab| {
        path(t).and_then(|p| p.parent().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()))
    };
    let hint = match stem(tab) {
        Some(own) if twins.iter().all(|t| stem(t).as_deref() != Some(own.as_str())) => Some(own),
        _ => folder(tab).filter(|own| twins.iter().all(|t| folder(t).as_deref() != Some(own.as_str()))),
    };
    match hint {
        Some(hint) => format!("{hint} · {}", tab.title),
        None => {
            let place = tabs
                .iter()
                .filter(|t| t.title == tab.title)
                .position(|t| t.window == tab.window)
                .unwrap_or(0);
            if place == 0 { tab.title.clone() } else { format!("{} ({})", tab.title, place + 1) }
        }
    }
}
/// A tab's tooltip: its whole name, and where the project is.
pub fn tab_tooltip(tab: &Tab) -> String {
    match &tab.file {
        Some(file) => format!("{}\n{file}", tab.title),
        None => format!("{}\nLibrary", tab.title),
    }
}
/// The tabs of `hwnd`'s group, in order (Tabs mode, more than one project).
pub fn strip_tabs(hwnd: isize) -> Vec<Tab> {
    if !crate::tabs_mode() {
        return Vec::new();
    }
    let tabs: Vec<Tab> = crate::tab_group::group_of(hwnd)
        .into_iter()
        .filter_map(|w| {
            let host = host_of_hwnd(w)?;
            let host = host.borrow();
            let chrome = host.chrome.borrow();
            let title = chrome.document.0.clone();
            (!title.is_empty() && title != "Home").then(|| Tab {
                window: w,
                title,
                edited: chrome.edited,
                file: chrome.file.clone(),
            })
        })
        .collect();
    if tabs.len() > 1 { tabs } else { Vec::new() }
}
/// Sends `name` to the editor window `hwnd`, as its own chrome would.
pub fn route(hwnd: isize, name: &str) {
    if let Some(host) = host_of_hwnd(hwnd) {
        host.borrow().send_command(name, vec![]);
    }
}
/// The editor window whose tab strip lies under `at` (screen points), other
/// than those of `from`'s group: a torn-off tab let go there joins it.
pub fn strip_under(at: (f64, f64), from: isize) -> Option<isize> {
    let ours = crate::tab_group::group_of(from);
    hosts().into_iter().find_map(|host| {
        let host = host.borrow();
        let w = host.window.hwnd();
        let [x, y, width, _] = host.frame.get();
        let strip = host.tokens.metrics.toolbar as f64;
        (!ours.contains(&w)
            && host.window.is_visible()
            && (x..x + width).contains(&at.0)
            && (y..y + strip).contains(&at.1))
        .then_some(w)
    })
}
/// Brings the restored window `id` in front.
pub fn bring_session_window(id: u64) {
    let window = WINDOW_IDS.with(|m| {
        m.borrow()
            .iter()
            .find(|(_, v)| **v == id)
            .map(|(w, _)| *w)
    });
    let host = window.and_then(|w| HOSTS.with(|h| h.borrow().get(&w).and_then(|h| h.upgrade())));
    if let Some(host) = host {
        let _ = host.borrow().sender.try_send(Command {
            name: "activateWindow".into(),
            args: vec![],
            token: None,
        });
    }
}
/// The bounds of the editor window in front, for cascading a new one:
/// `[x, y, width, height]` in screen points, top-left.
pub fn editor_frame() -> Option<[f64; 4]> {
    let front = FRONT.with(Cell::get)?;
    let host = HOSTS.with(|h| h.borrow().get(&front).and_then(|h| h.upgrade()))?;
    let frame = host.borrow().frame.get();
    Some(frame)
}

/// Registers the menu bar's commands. Windows draws the menu in the
/// window's title bar (`crate::view`), from `crate::menu::menus`.
pub fn install_menus() {}
/// The app's accent follows the system's on Windows.
pub fn install_accent() {}
/// Windows identifies the app by its executable and its AppUserModelID.
pub fn install_identity() {
    use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    let id: Vec<u16> = "Powermove.Powermove\0".encode_utf16().collect();
    // SAFETY: a NUL-terminated wide string.
    unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
}
/// The app's appearance follows `t` (light or dark) in every window.
pub fn app_appearance(_t: &Tokens) {}

/// The Edit menu's Undo and Redo, named by the front project's history.
pub fn history_titles(undo: Option<&str>, redo: Option<&str>) {
    PROJECT_HISTORY.with(|h| *h.borrow_mut() = [undo.map(str::to_owned), redo.map(str::to_owned)]);
}
thread_local! {
    static PROJECT_HISTORY: RefCell<[Option<String>; 2]> = const { RefCell::new([None, None]) };
}
/// The Edit menu's Undo (`index` 0) or Redo (1) title.
pub(crate) fn history_title(index: usize) -> String {
    let verb = ["Undo", "Redo"][index];
    PROJECT_HISTORY.with(|h| {
        h.borrow()[index]
            .as_deref()
            .map_or_else(|| verb.to_owned(), |label| format!("{verb} {label}"))
    })
}

/// A text editor's own undo: Windows fields keep their history inside the
/// GPUI element, so the window's context undo never passes through.
pub fn composer_passes(_name: &str) -> bool {
    false
}
/// Hands keys typed into a field that is closing over to it (macOS replays
/// them); GPUI fields have them already.
pub fn flush_typing() {}
/// Sends `name` (`command/arg/…`) to the editor in front, as a menu item.
pub fn send_menu_command(name: &str) {
    let mut parts = name.split('/');
    let command = Command {
        name: parts.next().unwrap_or_default().into(),
        args: parts.map(serde_json::Value::from).collect(),
        token: None,
    };
    let Some(front) = FRONT.with(Cell::get) else {
        return;
    };
    if let Some(host) = HOSTS.with(|h| h.borrow().get(&front).and_then(|h| h.upgrade())) {
        let _ = host.borrow().sender.try_send(command);
    }
}
/// Checkmarks for View ▸ 3D: the drawn menu asks `on` as it opens.
pub fn check_view3d(_on: &dyn Fn(&str, &str) -> bool) {}

/// A top-level window by its Win32 handle, with its GPUI handle (macOS: the
/// `NSWindow` a host keeps).
#[derive(Clone, Copy, Debug)]
pub struct NativeWindow {
    hwnd: isize,
    handle: Option<gpui::AnyWindowHandle>,
}
impl PartialEq for NativeWindow {
    fn eq(&self, other: &Self) -> bool {
        self.hwnd == other.hwnd
    }
}
impl NativeWindow {
    /// The window behind a GPUI window.
    pub fn of(window: &gpui::Window) -> Option<Self> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        Some(Self {
            hwnd: raw.hwnd.get(),
            handle: Some(window.window_handle()),
        })
    }
    /// A window known only by its handle (a dialog's owner).
    pub fn from_hwnd(hwnd: isize) -> Self {
        Self { hwnd, handle: None }
    }
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }
    pub fn handle(&self) -> Option<gpui::AnyWindowHandle> {
        self.handle
    }
    /// Shown on screen and not minimized.
    pub fn is_visible(&self) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
        let hwnd = self.hwnd as *mut core::ffi::c_void;
        // SAFETY: plain queries; a stale handle answers false.
        unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 }
    }
    /// Whether the app's active window is this one or one it owns (its
    /// sheet, the Agent popover, the colour panel): the window still looks
    /// active then, as a main window does on macOS while its panel is key.
    pub fn holds_keys(&self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow};
        // SAFETY: plain queries up the owner chain; it ends at a null owner.
        let mut at = unsafe { GetActiveWindow() } as isize;
        while at != 0 {
            if at == self.hwnd {
                return true;
            }
            at = unsafe { GetWindow(at as _, GW_OWNER) } as isize;
        }
        false
    }
}

/// The `NSWindow` calls shared code makes, with their Win32 meaning, so a
/// host's window answers as on macOS.
#[allow(non_snake_case)]
impl NativeWindow {
    /// The active window of the app (it takes the keyboard).
    pub fn isKeyWindow(&self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
        // SAFETY: a plain query.
        unsafe { GetActiveWindow() as isize == self.hwnd }
    }
    /// Shown on screen (minimized windows are shown too, as AppKit's).
    pub fn isVisible(&self) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        // SAFETY: a plain query; a stale handle answers false.
        unsafe { IsWindowVisible(self.hwnd as _) != 0 }
    }
    /// The window's sheet, while it shows one (the window itself stands
    /// for it: [`Self::endSheet`] ends whatever sheet it holds).
    pub fn attachedSheet(&self) -> Option<std::rc::Rc<NativeWindow>> {
        crate::sheet::attached(self).then(|| std::rc::Rc::new(*self))
    }
    /// Ends the window's sheets, each answered as dismissed.
    pub fn endSheet(&self, _sheet: &NativeWindow) {
        crate::sheet::end(self);
    }
    pub fn endSheet_returnCode(&self, sheet: &NativeWindow, _code: isize) {
        self.endSheet(sheet);
    }
    /// Brings the window forward and gives it the keyboard.
    pub fn makeKeyAndOrderFront(&self, _sender: Option<&()>) {
        bring_forward(self);
    }
    pub fn makeKeyWindow(&self) {
        bring_forward(self);
    }
    /// Hides the window.
    pub fn orderOut(&self, _sender: Option<&()>) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        // SAFETY: the window's own handle.
        unsafe { ShowWindow(self.hwnd as _, SW_HIDE) };
    }
    /// The window that owns this one (a sheet's or a panel's editor).
    pub fn parentWindow(&self) -> Option<std::rc::Rc<NativeWindow>> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow};
        // SAFETY: a plain query.
        let owner = unsafe { GetWindow(self.hwnd as _, GW_OWNER) } as isize;
        (owner != 0).then(|| std::rc::Rc::new(NativeWindow::from_hwnd(owner)))
    }
    /// The window's title.
    pub fn title(&self) -> String {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, GetWindowTextW};
        // SAFETY: the buffer holds the length asked for and its terminator.
        unsafe {
            let len = GetWindowTextLengthW(self.hwnd as _).max(0) as usize;
            let mut buf = vec![0u16; len + 1];
            let n = GetWindowTextW(self.hwnd as _, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
            String::from_utf16_lossy(&buf[..n])
        }
    }
    /// The window's identity across the system (`windowNumber`).
    pub fn windowNumber(&self) -> isize {
        self.hwnd
    }
    /// GPUI keeps keyboard focus inside its windows: there is no separate
    /// responder to hand back.
    pub fn firstResponder(&self) -> Option<Rc<()>> {
        None
    }
    pub fn makeFirstResponder(&self, _responder: Option<&()>) -> bool {
        true
    }
    /// An owned window leaves with `orderOut`; Win32 has no child list.
    pub fn removeChildWindow(&self, _child: &NativeWindow) {}
}

/// Whether `window` shows on screen (not minimized).
pub fn window_shown(window: &NativeWindow) -> bool {
    window.is_visible()
}

/// Every editor window's host, front first.
fn hosts() -> Vec<Rc<RefCell<Host>>> {
    let front = FRONT.with(Cell::get);
    let mut all: Vec<_> = HOSTS.with(|h| {
        h.borrow()
            .iter()
            .filter_map(|(id, host)| host.upgrade().map(|host| (*id, host)))
            .collect()
    });
    all.sort_by_key(|(id, _)| Some(*id) != front);
    all.into_iter().map(|(_, h)| h).collect()
}

/// What an editor window's chrome needs, kept by its host: the toolbar's
/// state, the document's title, and the keys and commands it routes.
pub struct Host {
    pub window: Rc<NativeWindow>,
    window_id: gpui::WindowId,
    /// The window's bounds in screen points `[x, y, width, height]`,
    /// top-left, as of its last frame.
    pub frame: Cell<[f64; 4]>,
    pub fullscreen: Cell<bool>,
    pub key: Cell<bool>,
    /// The viewer's slot in the window's content points (top-left).
    pub viewer_rect: Rc<Cell<Option<crate::layout::Rect>>>,
    pub viewer_split: Cell<u8>,
    pub viewer_tiles: Rc<RefCell<Vec<crate::layout::Rect>>>,
    pub viewer_corners: Cell<[bool; 2]>,
    pub splitter_focus: bool,
    pub keyboard_control_focus: Cell<bool>,
    pub keyboard_navigated: Cell<bool>,
    pub extension_toolbar_context: Cell<bool>,
    pub canvas_focus: Cell<bool>,
    pub studio_flying: Rc<Cell<bool>>,
    pub viewer_crop: Rc<Cell<Option<[u32; 4]>>>,
    /// The viewer's layer under the window's content, and its placement.
    pub viewer: crate::viewer_slot::ViewerSlot,
    /// The playhead, timecode and skimmer drawn over the content.
    pub transport: RefCell<crate::transport::Transport>,
    /// The next frame repaints the transport alone: the workspace under it
    /// is drawn from its cache.
    pub transport_only: Cell<bool>,
    /// The outline just outside the composition frame (colour, width in
    /// points), when the comp cannot be told from the surround.
    pub viewer_outline: Cell<Option<(u32, f32)>>,
    /// The viewer's outline and handles, in the viewer slot's points.
    pub gizmo: RefCell<Vec<crate::transport::GizmoShape>>,
    /// The picture standing in for the viewer's first frame (the frame it
    /// last showed), fitted into the viewer's frame.
    pub viewer_placeholder: RefCell<Option<std::sync::Arc<gpui::RenderImage>>>,
    pub tokens: Tokens,
    /// Commands contributed at runtime, listed in the palette after built-ins.
    pub contributed_choices: Vec<Choice>,
    /// The palette's recently run commands, listed first.
    palette_recents: Rc<RefCell<Vec<String>>>,
    /// The composition flowchart is the open searchable menu.
    flowchart: Cell<bool>,
    pub native_panels: Rc<RefCell<Vec<(String, crate::layout::Rect)>>>,
    pub native_panel_clips: Rc<RefCell<Vec<(String, crate::layout::Rect)>>>,
    pub native_panel_fades: Rc<RefCell<Vec<(String, [f64; 2])>>>,
    pub native_style: Option<Rc<dyn Fn(&Tokens)>>,
    pub native_pending: Option<Rc<dyn Fn() -> bool>>,
    /// The extension pages' accessibility trees (AppKit views on macOS).
    pub native_accessibility: Vec<()>,
    pub native_present: Option<Rc<dyn Fn(f64, f64) -> bool>>,
    pub restored_project: Option<(String, bool)>,
    pub restored_front: bool,
    pub restored_pages: Vec<String>,
    pub restored_name: Option<String>,
    /// The toolbar's state, read by the drawn chrome.
    pub chrome: Rc<RefCell<Chrome>>,
    sender: async_channel::Sender<Command>,
    resolver: Resolver,
    contributed: Vec<crate::keyboard::Binding>,
    recording: bool,
    next_token: u64,
    pointer: Cell<(f32, f32)>,
    menu_state: RefCell<Option<MenuState>>,
    /// The toolbar's keyboard focus: each item's handle by its id, and the
    /// items in the bar's order as last drawn (`crate::toolbar`).
    pub(crate) toolbar_focus: RefCell<HashMap<String, gpui::FocusHandle>>,
    pub(crate) toolbar_order: RefCell<Vec<gpui::FocusHandle>>,
    session_id: Cell<u64>,
}

/// The drawn toolbar's state (what the AppKit toolbar's items show on
/// macOS).
#[derive(Default)]
pub struct Chrome {
    pub document: (String, String),
    pub edited: bool,
    pub home: bool,
    pub pages: (Vec<(String, String)>, Option<usize>),
    pub tool: String,
    pub shape: String,
    pub export: Option<ExportActivity>,
    pub agent: AgentStatus,
    pub agent_button: (bool, bool),
    pub task: Option<TaskStatus>,
    pub receiving_drops: usize,
    pub attention: bool,
    pub extension_items: Vec<ExtensionToolbarItem>,
    pub extension_mods: Vec<ExtensionToolbarMod>,
    pub add_items: Vec<ExtensionAddMenuItem>,
    pub agent_launcher: Option<crate::agent_launcher::Snapshot>,
    /// A context menu the window shows: its rows and where (content points).
    pub menu: Option<(Vec<MenuEntry>, f32, f32, Option<String>)>,
    pub agent_undo: Option<(u64, u64)>,
    pub agent_effect_frames: u64,
    /// The project's file, when it has one (macOS's represented URL).
    pub file: Option<String>,
}

impl Host {
    /// Installs the host in `w`: commands from its chrome and keys reach the
    /// returned receiver, as macOS's toolbar and key monitor do.
    pub fn install(
        w: &mut gpui::Window,
        t: Tokens,
        cx: &mut gpui::App,
    ) -> (Rc<RefCell<Self>>, async_channel::Receiver<Command>) {
        let (sender, receiver) = async_channel::unbounded();
        let window_id = w.window_handle().window_id();
        let window = Rc::new(NativeWindow::of(w).unwrap_or(NativeWindow::from_hwnd(0)));
        let host = Rc::new(RefCell::new(Host {
            window,
            window_id,
            frame: Cell::new(frame_of(w)),
            fullscreen: Cell::new(w.is_fullscreen()),
            key: Cell::new(w.is_window_active()),
            viewer_rect: Rc::default(),
            viewer_split: Cell::new(0),
            viewer_tiles: Rc::default(),
            viewer_corners: Cell::new([false; 2]),
            splitter_focus: false,
            keyboard_control_focus: Cell::new(false),
            keyboard_navigated: Cell::new(false),
            extension_toolbar_context: Cell::new(false),
            canvas_focus: Cell::new(true),
            studio_flying: Rc::default(),
            viewer_crop: Rc::default(),
            viewer: Default::default(),
            transport: Default::default(),
            transport_only: Cell::new(false),
            viewer_outline: Cell::new(None),
            gizmo: RefCell::new(Vec::new()),
            viewer_placeholder: RefCell::new(None),
            tokens: t,
            contributed_choices: vec![],
            palette_recents: Rc::default(),
            flowchart: Cell::new(false),
            native_panels: Rc::default(),
            native_panel_clips: Rc::default(),
            native_panel_fades: Rc::default(),
            native_style: None,
            native_pending: None,
            native_accessibility: vec![],
            native_present: None,
            restored_project: None,
            restored_front: false,
            restored_pages: vec![],
            restored_name: None,
            chrome: Rc::default(),
            sender,
            resolver: Resolver::with(crate::keymap::current()),
            contributed: vec![],
            recording: false,
            next_token: 0,
            pointer: Cell::new((0., 0.)),
            menu_state: RefCell::new(None),
            toolbar_focus: RefCell::default(),
            toolbar_order: RefCell::default(),
            session_id: Cell::new(0),
        }));
        HOSTS.with(|h| h.borrow_mut().insert(window_id, Rc::downgrade(&host)));
        WINDOW_IDS.with(|m| m.borrow_mut().insert(window_id, 0));
        FRONT.with(|f| f.set(Some(window_id)));
        // Keys: resolved against the keymap before GPUI dispatches them.
        let weak = Rc::downgrade(&host);
        cx.intercept_keystrokes(move |event, window, cx| {
            let Some(host) = weak.upgrade() else {
                return;
            };
            if window.window_handle().window_id() != window_id {
                return;
            }
            let Ok(mut h) = host.try_borrow_mut() else {
                return;
            };
            if h.key_down(&event.keystroke, window, cx) {
                cx.stop_propagation();
            }
        })
        .detach();
        (host, receiver)
    }

    /// A key pressed in this window: true when the keymap took it.
    fn key_down(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut gpui::Window,
        _cx: &mut gpui::App,
    ) -> bool {
        crate::menu_bar::key_pressed();
        // A toolbar item with the keyboard presses on Return or Space
        // (GPUI's keyboard click), never the editor's play.
        if self.toolbar_focused(window).is_some()
            && matches!(keystroke.key.as_str(), "enter" | "space")
            && !keystroke.modifiers.modified()
        {
            return false;
        }
        let chord = chord(keystroke);
        // F10 opens the menu bar, as in every Windows app.
        if chord == "f10" && !self.recording {
            self.open_menu_bar(window);
            return true;
        }
        if self.recording {
            self.recording = false;
            let _ = self.sender.try_send(Command {
                name: "shortcuts.recorded".into(),
                args: vec![serde_json::Value::from(chord)],
                token: None,
            });
            return true;
        }
        let field = crate::typing::expecting() || crate::text::has_field_focus(window);
        let shift = keystroke.modifiers.shift;
        let send = |name: &str| {
            let _ = self.sender.try_send(Command { name: name.into(), args: vec![], token: None });
        };
        // Ctrl+Tab shows the next project tab, as in v1, when the window has
        // tabs; else, like Ctrl+F6, it moves between panels (macOS's key
        // monitor).
        if matches!(chord.as_str(), "ctrl+tab" | "ctrl+shift+tab")
            && crate::tabs_mode()
            && crate::tab_group::group_of(self.window.hwnd()).len() > 1
        {
            crate::tab_group::step(self.window.hwnd(), if shift { -1 } else { 1 });
            return true;
        }
        if matches!(chord.as_str(), "ctrl+f6" | "ctrl+shift+f6" | "ctrl+tab" | "ctrl+shift+tab") {
            send(if shift { "shellPanelPrevious" } else { "shellPanelNext" });
            return true;
        }
        // Tab moves the keyboard through the window and its toolbar; on the
        // composition canvas it opens the composition flowchart instead.
        let canvas_tab = chord == "tab" && self.composition_canvas_focused();
        if matches!(chord.as_str(), "tab" | "shift+tab") && !field && !canvas_tab {
            send(if shift { "shellFocusPrevious" } else { "shellFocusNext" });
            return true;
        }
        self.next_token += 1;
        let token = self.next_token;
        let effects = self.resolver.submit(Key {
            token,
            chord,
            field,
            repeat: false,
            up: false,
            compat: false,
        });
        let mut took = false;
        for effect in effects {
            match effect {
                Effect::Dispatch {
                    token,
                    command,
                    args,
                    class,
                } => {
                    took = true;
                    crate::telemetry::command(&command, pm_telemetry::Via::Shortcut);
                    let _ = self.sender.try_send(Command {
                        name: command,
                        args,
                        token: (class != Class::NeverDeclines).then_some(token),
                    });
                }
                Effect::Consumed(_) => took = true,
                Effect::Replay(_) => {}
            }
        }
        took
    }

    pub fn focus_canvas(&mut self) {
        self.canvas_focus.set(true);
    }
    /// macOS moves the keyboard into its `NSToolbar` here; the drawn
    /// toolbar takes GPUI focus instead (`toolbar_entry`).
    pub fn focus_toolbar(&self, _reverse: bool) -> bool {
        false
    }
    /// Tab past the window's last stop (or Shift-Tab past its first): the
    /// toolbar's first (or last) item.
    pub fn toolbar_entry(&self, reverse: bool) -> Option<gpui::FocusHandle> {
        let order = self.toolbar_order.borrow();
        if reverse { order.last() } else { order.first() }.cloned()
    }
    /// The toolbar item with the keyboard in `window`, by its place.
    pub fn toolbar_focused(&self, window: &gpui::Window) -> Option<usize> {
        self.toolbar_order.borrow().iter().position(|h| h.is_focused(window))
    }
    /// Tab within the toolbar: the next item (`Some(Some)`), or out of it at
    /// either end (`Some(None)`); `None` when no item has the keyboard.
    pub fn toolbar_step(
        &self,
        window: &gpui::Window,
        reverse: bool,
    ) -> Option<Option<gpui::FocusHandle>> {
        let at = self.toolbar_focused(window)?;
        let order = self.toolbar_order.borrow();
        let next = if reverse { at.checked_sub(1) } else { Some(at + 1) };
        Some(next.and_then(|i| order.get(i).cloned()))
    }
    pub fn smoke_validate(&self) {}
    pub fn set_home_title(&self) {
        self.chrome.borrow_mut().document = ("Home".into(), String::new());
    }
    pub fn shown_project_name(&self) -> Option<String> {
        let chrome = self.chrome.borrow();
        (!chrome.home && !chrome.document.0.is_empty()).then(|| chrome.document.0.clone())
    }
    pub fn set_attention(&self, on: bool) {
        self.chrome.borrow_mut().attention = on;
    }
    pub fn tab_shown(&self) -> bool {
        true
    }
    pub fn set_document_metadata(
        &self,
        title: &str,
        subtitle: &str,
        edited: bool,
        path: Option<&std::path::Path>,
    ) {
        let mut chrome = self.chrome.borrow_mut();
        let changed = chrome.document.0 != title || chrome.edited != edited;
        chrome.document = (title.into(), subtitle.into());
        chrome.edited = edited;
        chrome.file = path.map(|p| p.to_string_lossy().into_owned());
        // Its tab in the strip of the window its group shows reads anew.
        if changed && crate::tab_group::group_of(self.window.hwnd()).len() > 1 {
            defer(|cx| cx.refresh_windows());
        }
    }
    pub fn sync_tabs(&self) {}
    pub fn set_pages(&self, pages: Vec<(String, String)>, shown: Option<usize>) {
        self.chrome.borrow_mut().pages = (pages, shown);
    }
    pub fn shown_page(&self) -> Option<String> {
        let chrome = self.chrome.borrow();
        let (pages, shown) = &chrome.pages;
        shown.and_then(|i| pages.get(i)).map(|(id, _)| id.clone())
    }
    pub fn set_home(&self, home: bool) {
        self.chrome.borrow_mut().home = home;
    }
    pub fn sidebar_width(&self) -> f32 {
        self.tokens.metrics.sidebar
    }
    pub fn review_resize(&self, _dw: f64, _dh: f64) {}
    pub fn review_popup(&self, _action: &str, _value: &str) {}
    pub fn review_tab(&self, _action: &str, _index: usize) {}
    pub fn view_tree(&self) -> String {
        String::new()
    }
    pub fn document_title(&self) -> (String, String) {
        self.chrome.borrow().document.clone()
    }
    pub fn update_tokens(&mut self, t: Tokens) {
        self.tokens = t;
        if let Some(style) = &self.native_style {
            style(&self.tokens);
        }
    }
    pub fn replayed(&mut self, token: u64) {
        let _ = self.resolver.replayed(token);
    }
    pub fn flush_typing(_host: &Rc<RefCell<Self>>) {}
    pub(crate) fn shell_owns_history(&self) -> bool {
        !crate::typing::expecting()
    }
    pub fn resolve(&mut self, token: u64, handled: bool) {
        let effects = self.resolver.resolve(token, handled);
        for effect in effects {
            if let Effect::Dispatch { command, args, .. } = effect {
                let _ = self.sender.try_send(Command {
                    name: command,
                    args,
                    token: None,
                });
            }
        }
    }
    /// The document's size, zoom (fitted when none) and pan the viewer's
    /// layer is placed for, from the next frame.
    pub fn viewer_transform(&mut self, dimensions: [f64; 2], zoom: Option<f64>, pan: [f64; 2]) {
        self.viewer.transform.set(Some((dimensions, zoom, pan)));
    }
    /// macOS scales a cached raster while navigating; the layer here is
    /// placed live each frame.
    pub fn defer_viewer_raster(&mut self, _active: bool) {}
    pub fn place_cached_viewer(&mut self) {}
    pub fn reveal_viewer_raster(&mut self) {}
    pub fn viewer_zoom_limit(&self, dimensions: [f64; 2]) -> f64 {
        let scale = self.viewer.scale.get();
        zoom_limit(dimensions, if scale > 0. { scale } else { 1. })
    }
    /// The viewer layer's composition visual and device and its identity
    /// (see [`crate::viewer_slot::ViewerSlot::visual`]).
    pub fn viewer_visual(&self) -> Option<(*mut core::ffi::c_void, *mut core::ffi::c_void, usize)> {
        self.viewer.visual(self.window.hwnd())
    }
    /// A fresh viewer layer in place of the current one.
    pub fn renew_viewer_visual(&self) {
        self.viewer.renew(self.window.hwnd());
    }
    /// Shows the viewer's gizmo from the next frame, asking for that frame
    /// (the workspace drawn from its cache).
    pub fn set_gizmo(&self, shapes: Vec<crate::transport::GizmoShape>) {
        {
            let mut shown = self.gizmo.borrow_mut();
            if *shown == shapes {
                return;
            }
            *shown = shapes;
        }
        self.transport_only.set(true);
        if let Some(window) = self.window.handle() {
            defer(move |cx| {
                let _ = window.update(cx, |_, window, _| window.refresh());
            });
        }
    }
    /// Shows `transport` over the content from the next frame; returns
    /// whether it changed (the caller asks for that frame).
    pub fn set_transport(&self, transport: crate::transport::Transport) -> bool {
        let mut shown = self.transport.borrow_mut();
        if *shown == transport {
            return false;
        }
        *shown = transport;
        self.transport_only.set(true);
        true
    }
    pub fn add_bindings(&mut self, bindings: impl IntoIterator<Item = crate::keyboard::Binding>) {
        self.contributed.extend(bindings);
        self.rebuild_bindings(crate::keymap::current());
    }
    fn rebuild_bindings(&mut self, base: Vec<crate::keyboard::Binding>) {
        self.resolver.bindings = base;
        self.resolver
            .bindings
            .extend(self.contributed.iter().cloned());
        self.resolver
            .bindings
            .sort_by_key(|b| std::cmp::Reverse(b.priority));
    }
    pub fn set_keymap(&mut self, table: Vec<crate::keyboard::Binding>) {
        crate::keymap::set_current(table.clone());
        self.rebuild_bindings(table);
    }
    pub fn record_next_key(&mut self, on: bool) {
        self.recording = on;
    }
    pub fn set_contributed_bindings(
        &mut self,
        owner: &str,
        bindings: impl IntoIterator<Item = crate::keyboard::Binding>,
    ) {
        self.contributed.retain(|b| !b.id.starts_with(owner));
        self.add_bindings(bindings);
    }
    pub fn set_viewer_label(&self, _label: &str) {}
    /// Where the pointer was last seen, in the window content's points.
    pub fn pointer(&self) -> (f32, f32) {
        self.pointer.get()
    }
    pub(crate) fn set_pointer(&self, at: (f32, f32)) {
        self.pointer.set(at);
    }
    /// The drawn toolbar's height: content starts below it.
    pub fn toolbar_inset(&self) -> f32 {
        self.tokens.metrics.toolbar
    }
    pub(crate) fn stage_native_panels(&self, geometry: &NativePanelGeometry) {
        *self.native_panels.borrow_mut() = geometry.bodies.clone();
        *self.native_panel_clips.borrow_mut() = geometry.clips.clone();
        *self.native_panel_fades.borrow_mut() = geometry.fades.clone();
    }
    /// The extension pages follow the panels staged this frame (macOS: in
    /// the compositor's `present`, with the same closure).
    pub(crate) fn present_native(&self, w: &gpui::Window) {
        if let Some(present) = &self.native_present {
            let size = w.viewport_size();
            present(f64::from(size.width), f64::from(size.height));
        }
    }
    pub fn frame(&self) -> [f64; 4] {
        self.frame.get()
    }
    /// Places the viewer's layer for the slot laid out in this frame.
    pub(crate) fn place_viewer(&self, w: &gpui::Window) {
        self.viewer
            .place(self.viewer_rect.get(), w.scale_factor() as f64, &self.viewer_crop);
    }
    pub(crate) fn note_frame(&self, w: &gpui::Window) {
        let frame = frame_of(w);
        // The shown tab moved or resized: its hidden tabs follow.
        if self.frame.replace(frame) != frame {
            crate::tab_group::follow(self.window.hwnd());
        }
        self.fullscreen.set(w.is_fullscreen());
        let active = w.is_window_active();
        self.key.set(active);
        if active {
            FRONT.with(|f| f.set(Some(self.window_id)));
        }
    }
    pub fn persist_other_tabs(&self) {}
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen.get()
    }
    pub fn is_key(&self) -> bool {
        self.key.get()
    }
    pub fn set_window_id(&self, id: u64) {
        self.session_id.set(id);
        WINDOW_IDS.with(|m| m.borrow_mut().insert(self.window_id, id));
    }
    pub fn page_ids(&self) -> Vec<String> {
        self.chrome
            .borrow()
            .pages
            .0
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }
    pub fn tab_index(&self) -> usize {
        let group = crate::tab_group::group_of(self.window.hwnd());
        if group.len() > 1 {
            return group.iter().position(|w| *w == self.window.hwnd()).unwrap_or(0);
        }
        RESTORE_TAB_INDEX.with(|m| {
            m.borrow()
                .get(&self.session_id.get())
                .copied()
                .unwrap_or(0)
        })
    }
    pub fn tab_leader(&self) -> Option<u64> {
        let first = *crate::tab_group::group_of(self.window.hwnd()).first()?;
        if first == self.window.hwnd() {
            return None;
        }
        host_of_hwnd(first).map(|h| h.borrow().session_id.get())
    }
    pub fn apply_frame(&self, frame: [f64; 4], fullscreen: bool) {
        self.frame.set(frame);
        self.fullscreen.set(fullscreen);
    }
    pub fn cascade_from(&self, from: [f64; 4]) {
        self.frame.set([from[0] + 24., from[1] + 24., from[2], from[3]]);
    }
    /// A new tab of `leader`'s group (New Tab, a project opened in Tabs
    /// mode): it shows in the leader's frame once its window is up.
    pub fn join_tabs(&self, leader: u64) {
        let own = self.window.hwnd();
        crate::defer(move |_| {
            if let Some(lead) = host_of_session(leader) {
                let lead = lead.borrow().window.hwnd();
                crate::tab_group::join(lead, own, None, true);
            }
        });
    }
    pub fn tab_info(&self) -> (usize, bool) {
        let count = crate::tab_group::group_of(self.window.hwnd()).len();
        (count, count > 1)
    }
    pub fn publish_menu_state(&self, state: &MenuState) {
        *self.menu_state.borrow_mut() = Some(state.clone());
        self.chrome.borrow_mut().tool = state.tool.clone();
    }
    pub fn menu_state(&self) -> Option<MenuState> {
        self.menu_state.borrow().clone()
    }
    pub fn select_shape(&self, variant: &str) {
        self.chrome.borrow_mut().shape = variant.into();
    }
    pub fn select_tool(&self, command: &str) {
        self.chrome.borrow_mut().tool = command.into();
    }
    /// The command palette: every menu command, the panels, effects,
    /// layers and workspaces, searched as on macOS.
    pub fn open_palette(&mut self, state: &MenuState) {
        if crate::picker_menu::is_open() {
            crate::picker_menu::close();
            return;
        }
        let mut choices: Vec<Choice> = crate::menu::palette_rows()
            .into_iter()
            .map(|(title, command, label)| Choice::new(label, command).within(title))
            .map(Choice::with_after_effects_terms)
            .collect();
        choices.retain(|c| {
            !state
                .disabled
                .contains(crate::menu::split_palette_command(&c.command).0)
        });
        choices.push(Choice::new("Render Pending", "renderPending").within("Export"));
        for (id, title) in &state.panels {
            let open = state.open.contains(id);
            if open && !crate::layout::closable(id) {
                continue;
            }
            choices.push(
                Choice::new(
                    format!("{} {title}", if open { "Hide" } else { "Show" }),
                    format!("panel:toggle:{id}"),
                )
                .within("Panels"),
            );
        }
        choices.extend(self.contributed_choices.iter().cloned().map(|c| {
            if c.category.is_empty() {
                c.within("Extensions")
            } else {
                c
            }
        }));
        choices.extend(state.palette_effects.iter().map(|(id, name)| {
            Choice::new(
                format!("Effect · {name}"),
                crate::menu::palette_command("palette.addEffect", &[serde_json::json!(id)]),
            )
            .within("Effect")
            .on_search()
        }));
        choices.extend(state.palette_layers.iter().map(|(id, name)| {
            Choice::new(
                name.clone(),
                crate::menu::palette_command("palette.selectLayer", &[serde_json::json!(id)]),
            )
            .within("Layer")
            .on_search()
        }));
        for (id, name, _) in &state.workspaces {
            choices.push(Choice::new(name.clone(), format!("workspace:{id}")).within("Workspace"));
        }
        for (label, command) in [
            ("Edit Workspace JSON…", "layout:edit"),
            ("Save Workspace…", "layout:save"),
            ("Reset Workspace", "layout:reset"),
        ] {
            choices.push(Choice::new(label, command).within("Workspace"));
        }
        self.open_searchable(None, choices, None, None, None, "Search commands", false, None, true);
    }
    pub fn context_menu(&self, items: &[MenuEntry], x: f32, y: f32) {
        self.context_menu_with_completion(items, x, y, None);
    }
    pub fn context_menu_with_completion(
        &self,
        items: &[MenuEntry],
        x: f32,
        y: f32,
        completion: Option<String>,
    ) {
        let sender = self.sender.clone();
        let send = move |name: String| {
            let _ = sender.try_send(Command {
                name,
                args: vec![],
                token: None,
            });
        };
        let Some(parent) = self.window.handle().filter(|_| !items.is_empty()) else {
            if let Some(name) = completion {
                send(name);
            }
            return;
        };
        let (rows, flat) = crate::popup_menu::from_entries(items);
        crate::popup_menu::show(
            parent,
            rows,
            crate::popup_menu::Anchor::Point(gpui::point(gpui::px(x), gpui::px(y))),
            move |choice, _| {
                if let Some(entry) = choice.and_then(|i| flat.get(i)) {
                    send(entry.command.clone());
                }
                if let Some(name) = completion {
                    send(name);
                }
            },
        );
    }
    pub fn prompt_workspace_name(&self, workspace: &str) {
        crate::workspace_sheet::save(&self.window, workspace, self.sender.clone());
    }
    pub fn edit_workspace_definition(&self, json: &str) {
        crate::workspace_sheet::define(&self.window, json, self.sender.clone());
    }
    pub fn on_release(&self, _token: u64, _name: &str, _args: Vec<serde_json::Value>) -> bool {
        false
    }
    /// The menu bar (`crate::menu_bar`), hanging under the toolbar's
    /// leading edge.
    pub fn open_menu_bar(&self, window: &gpui::Window) {
        let sender = self.sender.clone();
        let send = std::rc::Rc::new(move |name: &str, args| {
            let _ = sender.try_send(Command { name: name.into(), args, token: None });
        });
        let anchor = crate::popup_menu::Anchor::Point(gpui::point(
            gpui::px(12.),
            gpui::px(self.tokens.metrics.toolbar - 4.),
        ));
        let state = self.menu_state().unwrap_or_default();
        crate::menu_bar::open(window.window_handle(), self.window.clone(), anchor, &state, send);
    }
    pub fn send_command(&self, name: &str, args: Vec<serde_json::Value>) {
        let _ = self.sender.try_send(Command {
            name: name.into(),
            args,
            token: None,
        });
    }
    pub fn dismiss_transients(&self) {
        self.chrome.borrow_mut().menu = None;
    }
    /// The command palette (`field` false) or the field menu.
    pub fn popup(&mut self, field: bool) {
        if !field {
            if let Some(state) = self.menu_state() {
                self.open_palette(&state);
            }
            return;
        }
        if crate::picker_menu::is_open() {
            crate::picker_menu::close();
            return;
        }
        let choices = ["Position", "Scale", "Rotation", "Opacity"]
            .iter()
            .map(|n| Choice::new(*n, format!("field:{n}")))
            .collect();
        self.open_searchable(None, choices, None, None, None, "Search fields", false, None, false);
    }
    /// Opens the field menu under `anchor` (in `owner`'s content points,
    /// the editor window's when `None`); `dismiss` is sent if it closes
    /// with nothing chosen.
    #[allow(clippy::too_many_arguments)]
    pub fn open_menu(
        &mut self,
        owner: Option<Rc<NativeWindow>>,
        choices: Vec<Choice>,
        anchor: Option<crate::layout::Rect>,
        _other_triggers: Vec<crate::layout::Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        composer: Option<(crate::transient::ComposerPicker, bool)>,
    ) {
        let width = composer.map(|(picker, _)| picker.width());
        self.open_searchable(owner, choices, anchor, page, dismiss, placeholder, false, width, false);
    }
    pub fn open_add_menu(&mut self, choices: Vec<Choice>, anchor: Option<crate::layout::Rect>) {
        let anchor = anchor.map(|mut anchor| {
            anchor.x += (anchor.w - ADD_MENU_WIDTH) / 2.;
            anchor.w = ADD_MENU_WIDTH;
            anchor
        });
        self.open_searchable(None, choices, anchor, None, None, "Search…", true, Some(ADD_MENU_WIDTH), false);
    }
    #[allow(clippy::too_many_arguments)]
    fn open_searchable(
        &mut self,
        owner: Option<Rc<NativeWindow>>,
        choices: Vec<Choice>,
        anchor: Option<crate::layout::Rect>,
        page: Option<usize>,
        dismiss: Option<String>,
        placeholder: &str,
        grouped: bool,
        width: Option<f32>,
        palette: bool,
    ) {
        let owner = owner.unwrap_or_else(|| self.window.clone());
        let Some(handle) = owner.handle().or_else(|| self.window.handle()) else {
            return;
        };
        crate::picker_menu::open(
            handle,
            crate::picker_menu::Spec {
                choices,
                anchor,
                page,
                dismiss,
                placeholder: placeholder.to_owned(),
                grouped,
                width,
                recents: palette.then(|| self.palette_recents.clone()),
            },
            self.sender.clone(),
        );
    }
    /// The composer pill's menus (the model picker, the reasoning menu)
    /// above `anchor`: on Windows the searchable menu lists the same rows,
    /// a chosen row answering `agentPick:i` as on macOS.
    pub fn open_chooser(
        &mut self,
        owner: Option<Rc<NativeWindow>>,
        anchor: crate::layout::Rect,
        spec: crate::ChooserSpec,
        dismiss: Option<String>,
    ) {
        let placeholder = if spec.placeholder.is_empty() {
            "Search models".to_owned()
        } else {
            spec.placeholder.clone()
        };
        let width = Some(crate::transient::ComposerPicker::Model.width());
        self.open_searchable(owner, chooser_choices(&spec), Some(anchor), None, dismiss, &placeholder, false, width, false);
    }
    /// Replaces the open chooser's rows; `false` when none is open.
    pub fn update_chooser(&mut self, spec: crate::ChooserSpec, dismiss: Option<String>) -> bool {
        crate::picker_menu::update(chooser_choices(&spec), dismiss)
    }
    /// Shows the agent's undo outcome on its toolbar item.
    pub fn finish_agent_undo(&mut self, _document: Option<u64>, _version: u64, title: &'static str, retry: bool) -> bool {
        let mut chrome = self.chrome.borrow_mut();
        chrome.agent.undo_feedback = Some(title);
        chrome.agent.undo_available = retry;
        true
    }
    /// Whether the composition canvas has the keyboard (Tab replays there).
    pub fn composition_canvas_focused(&self) -> bool {
        self.canvas_focus.get()
    }
    pub fn close_flowchart(&mut self) {
        if self.flowchart.take() {
            crate::picker_menu::close();
        }
    }
    pub fn flowchart_open(&self) -> bool {
        self.flowchart.get() && crate::picker_menu::is_open()
    }
    /// The composition flowchart over the viewer: where the composition is
    /// nested, and what it contains; a row opens that composition.
    pub fn toggle_flowchart(&mut self, rows: Vec<crate::FlowchartRow>, document: u64) -> bool {
        if self.flowchart_open() {
            self.close_flowchart();
            return true;
        }
        let mut heading = String::new();
        let mut choices = vec![];
        for row in rows {
            match row {
                crate::FlowchartRow::Heading(text) => heading = text,
                crate::FlowchartRow::Empty(text) => {
                    let mut c = Choice::new(text, "").within(heading.clone());
                    c.informational = true;
                    choices.push(c);
                }
                crate::FlowchartRow::Composition { id, name, current } => choices.push(
                    Choice::new(
                        name,
                        crate::menu::palette_command(
                            "composition.open",
                            &[serde_json::json!(id), serde_json::json!(document)],
                        ),
                    )
                    .within(heading.clone())
                    .checked(current),
                ),
            }
        }
        let Some([x, y, _, _]) = self.viewer.frame() else {
            return false;
        };
        let anchor = crate::layout::Rect {
            x: x + 12.,
            y,
            w: self.tokens.metrics.popover_width,
            h: 0.,
        };
        self.flowchart.set(true);
        self.open_searchable(None, choices, Some(anchor), None, None, "Search compositions", false, None, false);
        true
    }
    /// The model picker's section state lives beside the profile on macOS;
    /// on Windows every section starts open.
    pub fn set_model_picker_profile(&mut self, _profile: &std::path::Path) {}
    /// Replaces the open field menu's rows in place, the query kept;
    /// `false` when no menu is open any more.
    pub fn update_menu(&mut self, choices: Vec<Choice>, _search: Option<bool>, dismiss: Option<String>) -> bool {
        crate::picker_menu::update(choices, dismiss)
    }
    pub fn system(&self, name: &str) -> bool {
        match name {
            "quit" => {
                quit();
                true
            }
            "closeWindow" | "closeTab" => {
                let _ = self.sender.try_send(Command {
                    name: format!("window.{name}"),
                    args: vec![],
                    token: None,
                });
                true
            }
            "nextTab" | "previousTab" => {
                crate::tab_group::step(self.window.hwnd(), if name == "nextTab" { 1 } else { -1 });
                true
            }
            "moveTabToNewWindow" => {
                crate::tab_group::detach(self.window.hwnd(), None);
                true
            }
            "mergeAllWindows" => {
                let all: Vec<isize> = hosts().iter().map(|h| h.borrow().window.hwnd()).collect();
                crate::tab_group::merge(self.window.hwnd(), &all);
                true
            }
            _ => false,
        }
    }
    pub fn set_export_progress(&mut self, activity: Option<ExportActivity>) {
        self.chrome.borrow_mut().export = activity;
    }
    pub fn set_agent_launcher(&mut self, snapshot: crate::agent_launcher::Snapshot) {
        self.chrome.borrow_mut().agent_launcher = Some(snapshot);
    }
    pub fn set_agent_button_context(&self, has_project: bool, panel_visible: bool) {
        self.chrome.borrow_mut().agent_button = (has_project, panel_visible);
    }
    pub fn set_extension_toolbar(&mut self, items: &[ExtensionToolbarItem]) {
        self.chrome.borrow_mut().extension_items = items.to_vec();
    }
    pub fn set_extension_toolbar_mods(&mut self, mods: &[ExtensionToolbarMod]) {
        self.chrome.borrow_mut().extension_mods = mods.to_vec();
    }
    pub fn set_extension_add_items(&mut self, entries: &[ExtensionAddMenuItem]) {
        self.chrome.borrow_mut().add_items = entries.to_vec();
    }
    pub fn agent_effect_frames(&self) -> u64 {
        self.chrome.borrow().agent_effect_frames
    }
    pub fn set_agent_status(&mut self, status: AgentStatus) {
        self.chrome.borrow_mut().agent = status;
    }
    pub fn begin_agent_undo(&mut self, document: Option<u64>) -> Option<u64> {
        let document = document?;
        let mut chrome = self.chrome.borrow_mut();
        let version = chrome.agent_undo.map_or(1, |(_, v)| v + 1);
        chrome.agent_undo = Some((document, version));
        Some(version)
    }
    pub fn agent_undo_pending(&self, document: Option<u64>, version: u64) -> bool {
        self.chrome.borrow().agent_undo == document.map(|d| (d, version))
    }
    pub fn set_task(&mut self, status: Option<TaskStatus>) {
        self.chrome.borrow_mut().task = status;
    }
    pub fn set_receiving_drops(&mut self, pending: usize) {
        self.chrome.borrow_mut().receiving_drops = pending;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // A closed tab: its neighbour shows in its place.
        crate::tab_group::leave(self.window.hwnd(), false);
        let id = self.window_id;
        HOSTS.with(|h| h.borrow_mut().remove(&id));
        WINDOW_IDS.with(|m| m.borrow_mut().remove(&id));
        FRONT.with(|f| {
            if f.get() == Some(id) {
                f.set(None);
            }
        });
    }
}

/// `w`'s bounds in screen points, `[x, y, width, height]`.
fn frame_of(w: &gpui::Window) -> [f64; 4] {
    let b = w.bounds();
    [
        f32::from(b.origin.x) as f64,
        f32::from(b.origin.y) as f64,
        f32::from(b.size.width) as f64,
        f32::from(b.size.height) as f64,
    ]
}

/// A keystroke as the keymap writes chords: modifiers in the table's order
/// (`ctrl`, `alt`, `shift`, `cmd` for the Windows key), then the key.
pub(crate) fn chord(k: &gpui::Keystroke) -> String {
    let mut out = String::new();
    let m = &k.modifiers;
    if m.platform {
        out.push_str("cmd+");
    }
    if m.control {
        out.push_str("ctrl+");
    }
    if m.alt {
        out.push_str("alt+");
    }
    if m.shift {
        out.push_str("shift+");
    }
    let key = match k.key.as_str() {
        "space" => " ",
        "backspace" => "backspace",
        key => key,
    };
    out.push_str(key);
    out
}

thread_local! {
    /// Where Quit and Ctrl+Q go once the app's quit coordinator is up
    /// ([`set_quit_hook`]); before it, the app ends at once.
    static QUIT_HOOK: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        const { std::cell::RefCell::new(None) };
}
/// From now on Quit and Ctrl+Q call `hook` (the quit coordinator).
pub fn set_quit_hook(hook: impl Fn() + 'static) {
    QUIT_HOOK.with(|h| *h.borrow_mut() = Some(std::rc::Rc::new(hook)));
}
/// Quit's action: the quit coordinator when it is up, else [`terminate`].
pub fn quit() {
    match QUIT_HOOK.with(|h| h.borrow().clone()) {
        Some(hook) => hook(),
        None => terminate(),
    }
}
/// Main thread: ends the run loop, as `terminate:` does on macOS.
pub fn terminate() {
    // SAFETY: posts WM_QUIT to the calling (main) thread's queue.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) };
}

thread_local! {
    static ACTIVITY: std::cell::RefCell<Vec<async_channel::Sender<bool>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}
/// Main thread: `true` each time Powermove becomes the active app (one of its
/// windows comes to the front from another app's), `false` when another
/// app's does, as AppKit's `NSApplicationDidBecomeActiveNotification` and
/// `…DidResignActive…`.
pub fn app_activity() -> async_channel::Receiver<bool> {
    let (tx, rx) = async_channel::unbounded();
    ACTIVITY.with(|a| a.borrow_mut().push(tx));
    watch_foreground();
    rx
}
/// Main thread: installs the foreground hook behind [`app_activity`] once.
pub(crate) fn watch_foreground() {
    use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EVENT_SYSTEM_FOREGROUND, GetWindowThreadProcessId, WINEVENT_OUTOFCONTEXT,
    };
    unsafe extern "system" fn foreground(
        _: HWINEVENTHOOK,
        _: u32,
        window: windows_sys::Win32::Foundation::HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        let mut pid = 0;
        // SAFETY: a window handle from the event; the pid is written to a local.
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
        let ours = pid == std::process::id();
        let was = ACTIVE.with(|a| a.replace(ours));
        // A window of ours came forward or went back: the editors redraw,
        // since one may look active through a window it owns.
        if ours || was {
            defer(|cx| cx.refresh_windows());
        }
        if ours != was {
            ACTIVITY.with(|a| {
                a.borrow_mut().retain(|tx| {
                    let _ = tx.try_send(ours);
                    !tx.is_closed()
                })
            });
        }
    }
    thread_local! {
        static HOOKED: Cell<bool> = const { Cell::new(false) };
    }
    if !HOOKED.with(|h| h.replace(true)) {
        // SAFETY: an out-of-context hook delivered on this thread's message
        // loop, kept for the process.
        unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                std::ptr::null_mut(),
                Some(foreground),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            );
        }
    }
}
/// Main thread: a message each time Powermove becomes the active app.
pub fn app_activations() -> async_channel::Receiver<()> {
    let activity = app_activity();
    let (tx, rx) = async_channel::unbounded();
    std::thread::Builder::new()
        .name("pm-activations".into())
        .spawn(move || {
            while let Ok(active) = activity.recv_blocking() {
                if active && tx.send_blocking(()).is_err() {
                    break;
                }
            }
        })
        .ok();
    rx
}

thread_local! {
    static APP: std::cell::RefCell<Option<gpui::AsyncApp>> = const { std::cell::RefCell::new(None) };
}
/// Keeps the app for [`defer`]; set once, as the app starts.
pub(crate) fn set_app(cx: &gpui::App) {
    APP.with(|a| *a.borrow_mut() = Some(cx.to_async()));
}
/// Main thread: runs `f` with the app on the run loop's next turn, outside
/// whatever app code is running now (as a block AppKit performs later). For
/// calls that come without an `App`: a sheet, a menu, a window's state.
pub fn defer(f: impl FnOnce(&mut gpui::App) + 'static) {
    APP.with(|a| {
        if let Some(app) = a.borrow().as_ref() {
            app.spawn(async move |cx| cx.update(f)).detach();
        }
    });
}

/// The front editor window, for a sheet that names none (`alert::note`).
pub fn front_native_window() -> Option<NativeWindow> {
    hosts().first().map(|host| *host.borrow().window)
}

/// Brings `window` to the front, restored if minimized, and makes it the
/// active window.
pub fn bring_forward(window: &NativeWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    // A background tab comes forward in its group's frame.
    if crate::tab_group::group_of(window.hwnd()).len() > 1 && !window.is_visible() {
        crate::tab_group::select(window.hwnd());
        return;
    }
    let hwnd = window.hwnd() as *mut core::ffi::c_void;
    // SAFETY: plain window calls on a handle of this process.
    unsafe {
        if crate::background() {
            ShowWindow(hwnd, windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE);
            return;
        }
        ShowWindow(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
        SetForegroundWindow(hwnd);
    }
}
/// Selects the window's tab in its group (a lone window just shows).
pub fn show_in_tab_group(window: &NativeWindow) {
    crate::tab_group::select(window.hwnd());
}
/// An editor window that shows a sheet, the front one first, with the sheet
/// (known on Windows by its window).
pub fn quit_blocker_window() -> Option<(Rc<NativeWindow>, Rc<NativeWindow>)> {
    hosts().into_iter().find_map(|host| {
        let window = host.borrow().window.clone();
        crate::sheet::attached(&window).then(|| (window.clone(), window))
    })
}

/// The Add menu's width (macOS's `ADD_MENU_WIDTH`).
const ADD_MENU_WIDTH: f32 = 228.;

/// The chooser's rows as searchable choices: the harnesses, then each
/// heading's models (or the reasoning levels), the actions at the foot.
fn chooser_choices(spec: &crate::ChooserSpec) -> Vec<Choice> {
    use crate::agent_chooser_model::{Menu, Part};
    let mut heading = String::new();
    let mut out = vec![];
    for (i, row) in spec.rows.iter().enumerate() {
        let mut choice = Choice::new(row.label.clone(), format!("agentPick:{i}")).stays(row.stays);
        match row.part {
            Some(Part::Heading) => {
                heading = row.label.clone();
                continue;
            }
            Some(Part::Harness) if spec.menu == Menu::Models => choice = choice.within("Agent").checked(row.checked),
            Some(Part::Model) if spec.menu == Menu::Models => {
                choice = choice.within(heading.clone()).checked(row.checked);
                if !row.detail.is_empty() {
                    choice = choice.detail(row.detail.clone());
                } else if !heading.is_empty() {
                    choice = choice.detail(heading.clone());
                }
            }
            Some(Part::Effort) => choice = choice.checked(row.checked),
            Some(Part::Status) => choice.informational = true,
            Some(Part::Action | Part::Add) if spec.menu == Menu::Models => {}
            _ => continue,
        }
        if row.disabled {
            choice.informational = true;
        }
        out.push(choice);
    }
    out
}

/// A popover's frame (the Agent popover, undo's confirmation): rounded by
/// the system's own corner, its shadow from DWM, over the material macOS
/// gives a popover (`Popover`, appearance-based).
pub fn popover_frame(w: &gpui::Window, t: &Tokens) {
    window_backdrop(w, t);
}
/// A window over the behind-window material (the editor, the panel
/// library, Settings), as macOS's `UnderWindowBackground`: AppKit's
/// backdrop chain under its content (`backdrop`), which tints it with
/// `Tokens::ground`; none under Reduce Transparency. The system's rounded
/// corners.
pub fn window_backdrop(w: &gpui::Window, t: &Tokens) {
    round_corners(w);
    let Some(native) = NativeWindow::of(w) else {
        return;
    };
    let material = (!t.accessibility.reduce_transparency)
        .then(|| crate::backdrop::Material::for_scheme(t.scheme));
    if let Err(error) = crate::backdrop::set(native.hwnd(), material) {
        eprintln!("pm-shell: the window's material could not be set: {error}");
    }
}
fn round_corners(w: &gpui::Window) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    let Some(native) = NativeWindow::of(w) else {
        return;
    };
    let preference = DWMWCP_ROUND;
    // SAFETY: sets an attribute of our own window from a local value.
    unsafe {
        DwmSetWindowAttribute(
            native.hwnd() as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const preference).cast(),
            std::mem::size_of_val(&preference) as u32,
        )
    };
}
/// Resizes `w` to `height` (at most `tallest`), its top edge kept.
pub fn resize_from_top(w: &gpui::Window, height: f32, tallest: f32, _cx: &mut gpui::App) {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetWindowPos,
        },
    };
    let Some(native) = NativeWindow::of(w) else {
        return;
    };
    let height = height.min(tallest).max(1.);
    if (f32::from(w.viewport_size().height) - height).abs() < 0.5 {
        return;
    }
    let hwnd = native.hwnd() as _;
    let (mut frame, mut client) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, RECT { left: 0, top: 0, right: 0, bottom: 0 });
    // SAFETY: reads and sizes our own window; its top-left stays.
    unsafe {
        GetWindowRect(hwnd, &mut frame);
        GetClientRect(hwnd, &mut client);
        let target = (height * w.scale_factor()).round() as i32;
        let frame_h = (frame.bottom - frame.top) + target - client.bottom;
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            frame.right - frame.left,
            frame_h,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}
/// Tabs or separate windows (Settings › General): projects opened from now
/// on join the front window's tab group (`crate::tab_group`) or open in
/// windows of their own.
pub fn apply_tabs_mode(tabs: bool) {
    crate::set_tabs_mode(tabs);
}
/// Closes `window` as its close button would (the app may still refuse).
pub fn request_close(window: &NativeWindow) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    // SAFETY: posts to our own window; a stale handle fails harmlessly.
    unsafe { PostMessageW(window.hwnd() as _, WM_CLOSE, 0, 0) };
}
thread_local! {
    static EXTENSION_MENUS: RefCell<Vec<ExtensionMenuSection>> = const { RefCell::new(Vec::new()) };
}
/// The extensions' menu sections, for the drawn menu bar.
pub fn set_extension_menus(sections: &[ExtensionMenuSection]) {
    EXTENSION_MENUS.with(|m| *m.borrow_mut() = sections.to_vec());
}
pub fn extension_menus() -> Vec<ExtensionMenuSection> {
    EXTENSION_MENUS.with(|m| m.borrow().clone())
}
/// The windows the Agent's menus belong to: `window` and its owner.
pub fn agent_menu_windows(window: &NativeWindow) -> Vec<usize> {
    let mut keys = vec![window.hwnd() as usize];
    if let Some(parent) = window.parentWindow() {
        keys.push(parent.hwnd() as usize);
    }
    keys
}
fn viewer_preferences_file() -> Option<std::path::PathBuf> {
    Some(
        pm_os::dirs::local_application_support()?
            .join("Powermove")
            .join("viewer-preferences.json"),
    )
}
fn viewer_preferences() -> serde_json::Map<String, serde_json::Value> {
    viewer_preferences_file()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
/// A viewer preference (View ▸ Show …), `default` until it is set.
pub fn viewer_preference(key: &str, default: bool) -> bool {
    viewer_preferences().get(key).and_then(serde_json::Value::as_bool).unwrap_or(default)
}
pub fn set_viewer_preference(key: &str, value: bool) {
    let Some(path) = viewer_preferences_file() else {
        return;
    };
    let mut all = viewer_preferences();
    all.insert(key.to_owned(), value.into());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, serde_json::to_vec(&all).unwrap_or_default());
}
