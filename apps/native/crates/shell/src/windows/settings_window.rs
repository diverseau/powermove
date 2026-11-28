//! Settings as a window of its own on Windows: the sections in a drawn
//! sidebar beside the page, sized and tiled as the AppKit window is
//! (`settings_model.rs` holds what both share).

pub use crate::settings_model::*;

/// The page's side inset: the header's tile and the cards start here.
pub fn page_inset() -> f64 {
    st().page_inset as f64
}

/// The section Settings was last left on: it opens where it was.
pub fn remembered_section() -> Option<String> {
    std::fs::read_to_string(section_file()?)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}
pub fn remember_section(id: &str) {
    if let Some(path) = section_file() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, id);
    }
}
fn section_file() -> Option<std::path::PathBuf> {
    Some(
        pm_os::dirs::local_application_support()?
            .join("Powermove")
            .join("settings-section"),
    )
}

use crate::text::{TextEvent, TextField, TextKind};
use gpui::{prelude::*, *};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
};

/// What Settings' GPUI window is known by (macOS: its content `NSView`).
pub type View = AnyWindowHandle;

/// The window `w` is, for its chrome to draw in.
pub fn gpui_view(w: &Window) -> Option<View> {
    Some(w.window_handle())
}

thread_local! {
    static CHROME_WINDOW: Cell<Option<isize>> = const { Cell::new(None) };
}

/// Whether `window` is the Settings window.
pub fn is_settings(window: &crate::native::NativeWindow) -> bool {
    CHROME_WINDOW.with(Cell::get) == Some(window.hwnd())
}

/// Settings' chrome on Windows: the sidebar (search, the account, each
/// group's sections with their tiles) and the page's back and forward,
/// drawn in GPUI beside the page as the AppKit window frames it.
pub struct SettingsChrome {
    window: View,
    sender: async_channel::Sender<Event>,
    sections: RefCell<Vec<Section>>,
    active: RefCell<String>,
    query: RefCell<String>,
    search: RefCell<Option<Entity<TextField>>>,
    focus_search: Cell<bool>,
    hover: Cell<Option<usize>>,
    tiles: RefCell<HashMap<(String, bool), Option<Arc<Image>>>>,
}

impl SettingsChrome {
    pub fn install(window: View, sender: async_channel::Sender<Event>) -> Option<Self> {
        Some(Self {
            window,
            sender,
            sections: RefCell::default(),
            active: RefCell::default(),
            query: RefCell::default(),
            search: RefCell::default(),
            focus_search: Cell::new(false),
            hover: Cell::new(None),
            tiles: RefCell::default(),
        })
    }
    fn refresh(&self) {
        let window = self.window;
        crate::defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.refresh());
        });
    }
    /// The sidebar lists `sections`, `active` selected.
    pub fn show(&self, sections: &[Section], active: &str) {
        *self.sections.borrow_mut() = sections.to_vec();
        *self.active.borrow_mut() = active.to_owned();
        self.refresh();
    }
    /// The search field reads `text` (the panel's query).
    pub fn set_search(&self, text: &str) {
        if *self.query.borrow() == text {
            return;
        }
        *self.query.borrow_mut() = text.to_owned();
        if let Some(field) = self.search.borrow().clone() {
            let text = text.to_owned();
            crate::defer(move |cx| field.update(cx, |f, cx| f.set_value(&text, cx)));
        }
    }
    pub fn focus_search(&self) {
        self.focus_search.set(true);
        self.refresh();
    }
    pub fn update_sidebar_appearance(&self) {
        self.tiles.borrow_mut().clear();
        self.refresh();
    }
    /// A check of the window as built (`PM_NATIVE_SETTINGS_PROBE`).
    pub fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "sections": self.sections.borrow().iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
            "active": *self.active.borrow(),
            "query": *self.query.borrow(),
        })
    }
    fn tile(&self, id: &str, dark: bool, scale: f32) -> Option<Arc<Image>> {
        self.tiles
            .borrow_mut()
            .entry((id.to_owned(), dark))
            .or_insert_with(|| {
                tile_png(id, dark, st().sidebar_tile as f64, scale as f64)
                    .map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)))
            })
            .clone()
    }
    fn send(&self, event: Event) {
        let _ = self.sender.try_send(event);
    }

    /// The sidebar, `sidebar_width` wide, the window's full height.
    pub fn sidebar(self: &Rc<Self>, window: &mut Window, cx: &mut App) -> AnyElement {
        if let Some(native) = crate::native::NativeWindow::of(window) {
            CHROME_WINDOW.with(|c| c.set(Some(native.hwnd())));
        }
        let t = crate::macos::tokens();
        let s = st();
        let ts = crate::scale().text_size;
        let c = &t.colors;
        let dark = t.scheme == pm_design::Scheme::Dark;
        let scale = window.scale_factor();
        let search = self.search_field(window, cx);
        if self.focus_search.take() {
            search.update(cx, |f, cx| f.begin_editing(cx));
        }
        let tile = s.sidebar_tile as f64;
        let tile_inset = s.tile_inset();
        let gap = t.metrics.list_gap;
        let active = self.active.borrow().clone();
        let mut list = div().flex().flex_col().px(px(s.sidebar_inset));
        for (i, row) in rows(&self.sections.borrow()).into_iter().enumerate() {
            list = match row {
                Row::Gap => list.child(div().h(px(t.space.md))),
                Row::Header(name) => list.child(
                    div()
                        .h(px(s.header_height))
                        .flex()
                        .items_end()
                        .pb(px(t.space.xs))
                        .pl(px(tile_inset))
                        .text_size(px(ts.xs))
                        .font_weight(FontWeight(s.group_weight))
                        .text_color(rgb(c.secondary))
                        .child(name),
                ),
                Row::Section(section) => {
                    let selected = section.id == active;
                    let hovered = self.hover.get() == Some(i) && !selected;
                    let account = section.id == "account";
                    let height = if account { s.account_row } else { s.sidebar_row };
                    let ink = if selected {
                        c.selected_text
                    } else if section.dim {
                        c.muted
                    } else {
                        c.text
                    };
                    let (tw, th) = tile_size(tile);
                    let icon = div()
                        .w(px(tw as f32))
                        .h(px(th as f32))
                        .ml(px(-(tile_margin(tile) as f32)))
                        .mr(px(-(tile_margin(tile) as f32)))
                        .flex_none()
                        .when(section.dim, |d| d.opacity(0.45))
                        .children(self.tile(&section.id, dark, scale).map(|i| img(i).size_full()));
                    let labels = if account {
                        let name = section.account_name.clone().unwrap_or_else(|| "Sign In".into());
                        let email = section
                            .account_email
                            .clone()
                            .filter(|e| !e.is_empty() && Some(e) != section.account_name.as_ref())
                            .unwrap_or_else(|| "Account".into());
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(ts.base))
                                    .font_weight(FontWeight(s.account_weight))
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(name),
                            )
                            .when(section.account_name.is_some(), |d| {
                                d.child(
                                    div()
                                        .text_size(px(ts.xs))
                                        .text_color(rgb(if selected { c.selected_text } else { c.secondary }))
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .child(email),
                                )
                            })
                    } else {
                        div()
                            .min_w_0()
                            .text_size(px(ts.base))
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(section.title.clone())
                    };
                    let id = section.id.clone();
                    let chrome = self.clone();
                    let hover_chrome = self.clone();
                    list.child(
                        div()
                            .id(("settings-section", i))
                            .h(px(height + gap))
                            .py(px(gap / 2.))
                            .child(
                                div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(t.space.md))
                                    .px(px(tile_inset))
                                    .rounded(px(if account { height / 2. } else { s.selection_radius() }))
                                    .text_color(rgb(ink))
                                    .when(selected, |d| d.bg(rgb(c.accent)))
                                    .when(hovered, |d| d.bg(crate::kit::ink(c.text, s.hover_opacity * 0.12)))
                                    .child(icon)
                                    .child(labels),
                            )
                            .on_hover(move |on, _, _| {
                                if *on || hover_chrome.hover.get() == Some(i) {
                                    hover_chrome.hover.set(on.then_some(i));
                                    hover_chrome.refresh();
                                }
                            })
                            .on_click(move |_, _, _| chrome.send(Event::Select(id.clone()))),
                    )
                }
            };
        }
        div()
            .w(px(s.sidebar))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(c.panel_secondary))
            .border_r_1()
            .border_color(rgb(c.separator))
            .font_family(".SystemUIFont")
            .child(
                div().px(px(s.sidebar_inset)).pt(px(t.metrics.titlebar)).pb(px(t.space.sm)).child(
                    div()
                        .h(px(t.metrics.field))
                        .px(px(t.space.sm))
                        .flex()
                        .items_center()
                        .gap(px(t.space.xs))
                        .rounded(px(t.metrics.control_radius))
                        .bg(rgb(c.field))
                        .child(crate::symbol::symbol(
                            "magnifyingglass",
                            t.typography.label,
                            crate::symbol::Weight::Regular,
                            c.muted,
                            window,
                        ))
                        .child(div().flex_1().child(search)),
                ),
            )
            .child(div().id("settings-sidebar").flex_1().overflow_y_scroll().child(list))
            .into_any_element()
    }

    /// Back and forward, at the page's top leading corner.
    pub fn history_buttons(self: &Rc<Self>, can: (bool, bool), window: &mut Window) -> AnyElement {
        let t = crate::macos::tokens();
        let c = &t.colors;
        let mut row = div().flex().gap(px(2.));
        for (id, symbol, on, event) in [
            ("settings-back", "chevron.left", can.0, Event::Back),
            ("settings-forward", "chevron.right", can.1, Event::Forward),
        ] {
            let chrome = self.clone();
            row = row.child(
                div()
                    .id(id)
                    .size(px(t.metrics.hit))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(t.metrics.control_radius))
                    .when(on, |d| d.hover(|d| d.bg(crate::kit::ink(c.text, 0.08))))
                    .child(crate::symbol::symbol(
                        symbol,
                        t.typography.title,
                        crate::symbol::Weight::Semibold,
                        if on { c.secondary } else { c.faint },
                        window,
                    ))
                    .when(on, |d| d.on_click(move |_, _, _| chrome.send(event.clone()))),
            );
        }
        row.into_any_element()
    }

    fn search_field(&self, window: &mut Window, cx: &mut App) -> Entity<TextField> {
        if let Some(field) = self.search.borrow().clone() {
            return field;
        }
        let tokens = crate::macos::tokens();
        let query = self.query.borrow().clone();
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Primary, "Search", &query, tokens, window, cx);
            field.set_placeholder("Search");
            field.set_bare(true);
            field.set_escape_cancels(true);
            field
        });
        let sender = self.sender.clone();
        cx.subscribe(&field, move |_, event: &TextEvent, _| {
            let _ = match event {
                TextEvent::Changed(text) | TextEvent::Committed(text) => {
                    sender.try_send(Event::Search(text.clone()))
                }
                TextEvent::Cancelled => sender.try_send(Event::Escape),
                _ => Ok(()),
            };
        })
        .detach();
        *self.search.borrow_mut() = Some(field.clone());
        field
    }
}
