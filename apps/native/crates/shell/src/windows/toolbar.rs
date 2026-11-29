//! The editor window's toolbar on Windows, drawn in GPUI where macOS has an
//! `NSToolbar`, in `TOOLBAR_ORDER`'s places: the window buttons at the
//! leading edge (macOS's, on the system's own caption hit areas, so a drag,
//! a double click, Snap and the snap layouts are Windows'), Home and the
//! project's cells, the tools, Add, the task pill, Agent, Export, Panels and
//! Settings. A click sends the command its AppKit item sends; what the items
//! show is the host's `Chrome`.
use crate::native::{Chrome, Host};
use crate::symbol::{Weight, symbol};
use crate::{ADD, SHAPES};
use gpui::{prelude::*, *};
use pm_design::Tokens;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

/// The tool segments: command, symbol, label (macOS's `TOOLS`).
const TOOLS: [(&str, &str, &str); 5] = [
    ("toolSelect", "cursorarrow", "Select (V)"),
    ("toolAnchor", "scope", "Anchor (Y)"),
    ("toolShape", "square.on.circle", "Shape (Q)"),
    ("toolPen", "pencil.tip", "Pen (G)"),
    ("toolText", "textformat", "Text (Ctrl+T)"),
];
/// A tool segment's width; the Shape segment adds its menu indicator.
const TOOL_SEGMENT: f32 = 34.;
const SEGMENT_MENU_INDICATOR: f32 = 10.;
/// The window buttons: 12 pt circles 8 pt apart, the first 20 pt in.
const LIGHT: f32 = 12.;
const LIGHT_GAP: f32 = 8.;
const LIGHT_LEADING: f32 = 20.;
/// Where the strip starts, clear of the window buttons (macOS's
/// `TAB_LEADING`).
const STRIP_LEADING: f32 = 92.;
/// A bordered item's capsule: its height and an icon item's width.
const ITEM: f32 = 36.;
const ITEM_GAP: f32 = 8.;
/// A trailing group's distance from the window's edge.
const TRAILING: f32 = 12.;
/// Close, minimise and zoom: fill, rim and mark (sRGB).
const LIGHTS: [(u32, u32, u32); 3] = [
    (0xff5f57, 0xe0443e, 0x4d0000),
    (0xfebc2e, 0xdea123, 0x995700),
    (0x28c840, 0x1aab29, 0x006500),
];

/// What an item's click sends: a command and its arguments.
type Send = Rc<dyn Fn(&str, Vec<serde_json::Value>)>;

fn rgba_of(rgb: u32, alpha: f32) -> Rgba {
    gpui::rgba(pm_design::with_alpha(rgb, alpha))
}

/// The items the keyboard reaches, in the bar's order (macOS's
/// `toolbar_controls`): Home, the project and its pages, the tools, Add,
/// Agent, Export, Panels and Settings.
fn focus_order() -> Vec<String> {
    let mut ids = vec!["home".to_owned(), "project".to_owned()];
    ids.extend((0..8).map(|i| format!("page{i}")));
    ids.extend((0..TOOLS.len()).map(|i| format!("tool{i}")));
    ids.extend(["add", "agent", "export", "panelLibrary", "settings"].map(str::to_owned));
    ids
}

/// The items' keyboard focus as the bar is drawn: each item's handle (kept
/// by the host across frames) and which items the bar shows now.
struct Keys {
    handles: HashMap<String, FocusHandle>,
    shown: RefCell<Vec<String>>,
    ring: u32,
}
impl Keys {
    /// `el` as item `id`: it takes the keyboard, and with it from a key
    /// shows the neutral focus ring round its `radius`.
    fn item(&self, el: Stateful<Div>, id: &str, radius: f32, window: &Window) -> Stateful<Div> {
        let Some(handle) = self.handles.get(id) else {
            return el;
        };
        self.shown.borrow_mut().push(id.to_owned());
        let ring = handle.is_focused(window) && window.last_input_was_keyboard();
        el.relative().track_focus(handle).when(ring, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(-3.))
                    .left(px(-3.))
                    .right(px(-3.))
                    .bottom(px(-3.))
                    .rounded(px(radius + 3.))
                    .border_2()
                    .border_color(rgb(self.ring)),
            )
        })
    }
}

/// The toolbar over the top `metrics.toolbar` of `window`.
pub fn element(host: &Rc<RefCell<Host>>, window: &mut Window, cx: &mut App) -> AnyElement {
    let (t, chrome) = {
        let h = host.borrow();
        (h.tokens.clone(), h.chrome.clone())
    };
    let keys = Keys {
        handles: {
            let h = host.borrow();
            let mut handles = h.toolbar_focus.borrow_mut();
            for id in focus_order() {
                handles.entry(id).or_insert_with(|| cx.focus_handle());
            }
            handles.clone()
        },
        shown: RefCell::default(),
        ring: t.colors.focus,
    };
    let chrome = chrome.borrow();
    // A menu open from the bar (or a region pick over the window), or a
    // window it owns (a sheet, the Agent popover), takes the keys, not the
    // window's look.
    let active = window.is_window_active()
        || crate::native::NativeWindow::of(window).is_some_and(|n| n.holds_keys())
        || crate::popup_menu::is_open()
        || crate::picker_menu::is_open()
        || crate::region_pick::is_open();
    let send: Send = {
        let host = host.clone();
        Rc::new(move |name: &str, args| host.borrow().send_command(name, args))
    };
    // On Home or a page the document's controls step aside; the strip
    // stays (macOS's `restyle_aside`).
    let aside = chrome.home || chrome.pages.1.is_some();
    let centre = div()
        .flex()
        .items_center()
        .gap(px(ITEM_GAP))
        .when(!aside, |d| {
            d.child(tools(&t, &chrome, &send, &keys, window))
                .child(add(&t, &send, &keys, window))
        });
    let mut trailing = div().flex().items_center().gap(px(ITEM_GAP));
    if let Some(task) = chrome.task.as_ref().filter(|task| !task.title.is_empty()) {
        trailing = trailing
            .child(task_pill(&t, task))
            .child(div().w(px(ITEM_GAP)));
    }
    if chrome.agent_button.0 {
        trailing = trailing.child(icon_item(
            &t,
            "agent",
            "sparkles",
            "Agent",
            chrome.agent_button.1,
            &send,
            &keys,
            window,
        ));
    }
    if !aside {
        trailing = trailing
            .child(export(&t, &chrome, &send, &keys, window))
            .child(div().w(px(ITEM_GAP)))
            .child(icon_item(
                &t,
                "panelLibrary",
                "square.grid.2x2",
                "Panels",
                false,
                &send,
                &keys,
                window,
            ));
    }
    trailing = trailing.child(icon_item(
        &t,
        "settings",
        "gearshape",
        "Settings",
        false,
        &send,
        &keys,
        window,
    ));
    let strip = strip(&t, &chrome, active, &send, &keys, window);
    // Tab's order: the items drawn this frame, in the bar's order.
    let shown = keys.shown.into_inner();
    *host.borrow().toolbar_order.borrow_mut() = focus_order()
        .into_iter()
        .filter(|id| shown.contains(id))
        .filter_map(|id| keys.handles.get(&id).cloned())
        .collect();
    div()
        .id("pm-toolbar")
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(t.metrics.toolbar))
        .flex()
        .items_center()
        // The bar's free space moves the window, as a title bar does.
        .window_control_area(WindowControlArea::Drag)
        .child(lights(active, window))
        .child(div().w(px(STRIP_LEADING)).flex_none())
        .child(strip)
        .child(div().flex_1())
        .child(centre)
        .child(div().flex_1())
        .child(trailing.mr(px(TRAILING)))
        .into_any_element()
}

/// Close, minimise and zoom, as macOS draws them: grey while the window is
/// not active, their marks under the pointer.
fn lights(active: bool, window: &Window) -> AnyElement {
    let maximized = window.is_maximized();
    let areas = [
        WindowControlArea::Close,
        WindowControlArea::Min,
        WindowControlArea::Max,
    ];
    let mut row = div()
        .id("pm-window-buttons")
        .group("pm-window-buttons")
        .absolute()
        .left(px(LIGHT_LEADING - LIGHT_GAP / 2.))
        .top_0()
        .h_full()
        .flex()
        .items_center();
    for (i, area) in areas.into_iter().enumerate() {
        let (fill, rim, mark) = LIGHTS[i];
        let (fill, rim) = if active {
            (fill, rim)
        } else {
            (0x4d4d4d, 0x454545)
        };
        let glyph = canvas(
            |_, _, _| {},
            move |bounds, _, window, _| paint_light_mark(i, maximized, bounds, mark, window),
        )
        .size_full();
        row = row.child(
            // The hit area reaches half the gap each side, as AppKit's does.
            div()
                .id(("pm-window-button", i))
                .window_control_area(area)
                .occlude()
                .p(px(LIGHT_GAP / 2.))
                .child(
                    div()
                        .size(px(LIGHT))
                        .rounded_full()
                        .bg(rgb(fill))
                        .border(px(0.5))
                        .border_color(rgb(rim))
                        .child(
                            div()
                                .size_full()
                                .opacity(0.)
                                .group_hover_style("pm-window-buttons", |s| s.opacity(1.))
                                .child(glyph),
                        ),
                ),
        );
    }
    row.into_any_element()
}

/// The mark inside window button `i`: ×, −, or zoom's two arrowheads
/// (pointing in once maximised).
fn paint_light_mark(
    i: usize,
    maximized: bool,
    bounds: Bounds<Pixels>,
    color: u32,
    window: &mut Window,
) {
    let c = bounds.center();
    let s = f32::from(bounds.size.width);
    let at = |x: f32, y: f32| point(c.x + px(x * s), c.y + px(y * s));
    let ink = rgba_of(color, 0.85);
    let stroke = |from: Point<Pixels>, to: Point<Pixels>, window: &mut Window| {
        let mut path = PathBuilder::stroke(px(1.1));
        path.move_to(from);
        path.line_to(to);
        if let Ok(path) = path.build() {
            window.paint_path(path, ink);
        }
    };
    match i {
        0 => {
            stroke(at(-0.22, -0.22), at(0.22, 0.22), window);
            stroke(at(0.22, -0.22), at(-0.22, 0.22), window);
        }
        1 => stroke(at(-0.27, 0.), at(0.27, 0.), window),
        _ => {
            let (near, far) = if maximized { (0.05, 0.3) } else { (0.3, 0.05) };
            for sign in [-1f32, 1.] {
                let mut path = PathBuilder::fill();
                path.move_to(at(sign * near, sign * near));
                path.line_to(at(sign * near, sign * far));
                path.line_to(at(sign * far, sign * near));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            }
        }
    }
}

/// Home and the window's cells: the project, then its pages (the Store,
/// Settings). The cell showing has the soft pill.
fn strip(
    t: &Tokens,
    chrome: &Chrome,
    active: bool,
    send: &Send,
    keys: &Keys,
    window: &Window,
) -> AnyElement {
    let ink = pm_design::tab::ink(t.scheme);
    let fill = if active {
        pm_design::tab::FILL
    } else {
        pm_design::tab::FILL_INACTIVE
    };
    let (pages, shown) = &chrome.pages;
    let project_shown = !chrome.home && shown.is_none();
    let cell = |id: ElementId, selected: bool| {
        div()
            .id(id)
            .occlude()
            .h(px(t.metrics.control))
            .flex()
            .items_center()
            .rounded(px(8.))
            .text_size(px(t.typography.label))
            .text_color(rgb(if selected {
                t.colors.text
            } else {
                t.colors.secondary
            }))
            .when(selected, |d| d.bg(rgba_of(ink, fill)))
            .when(!selected, |d| {
                d.hover_style(|s| s.bg(rgba_of(ink, pm_design::tab::FILL_HOVER)))
            })
    };
    let mut row = div().flex().items_center().gap(px(pm_design::tab::GAP));
    let home = send.clone();
    row = row.child(
        keys.item(cell("pm-tab-home".into(), chrome.home), "home", 8., window)
            .w(px(t.metrics.control + 4.))
            .justify_center()
            .tooltip(crate::kit::tooltip(t, "Home"))
            .on_click(move |_, _, _| home("home", vec![]))
            .child(symbol(
                "house",
                t.metrics.symbol_toolbar,
                Weight::Medium,
                t.colors.text,
                window,
            )),
    );
    let own = crate::native::NativeWindow::of(window).map_or(0, |n| n.hwnd());
    let tabs = crate::native::strip_tabs(own);
    let title = chrome.document.0.clone();
    if !tabs.is_empty() {
        row = window_tabs(row, t, &tabs, own, project_shown, &cell, send, keys, window);
    } else if !title.is_empty() && title != "Home" {
        let open = send.clone();
        let mut project = keys
            .item(
                cell("pm-tab-project".into(), project_shown),
                "project",
                8.,
                window,
            )
            .px(px(pm_design::tab::PAD))
            .min_w(px(pm_design::tab::MIN))
            .max_w(px(pm_design::tab::MAX))
            .gap(px(6.))
            .on_click(move |_, _, _| open("leaveHome", vec![]));
        if chrome.edited {
            project = project.child(
                div()
                    .flex_none()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(t.colors.secondary)),
            );
        }
        row = row.child(project.child(div().truncate().child(title)));
    }
    for (index, (_, page)) in pages.iter().enumerate() {
        let selected = *shown == Some(index);
        let group = SharedString::from(format!("pm-page-{index}"));
        let (open, close) = (send.clone(), send.clone());
        row = row.child(
            keys.item(
                cell(("pm-tab-page", index).into(), selected),
                &format!("page{index}"),
                8.,
                window,
            )
            .group(group.clone())
            .relative()
            .px(px(pm_design::tab::PAD))
            .min_w(px(pm_design::tab::MIN))
            .max_w(px(pm_design::tab::MAX))
            .on_click(move |_, _, _| open(&format!("showPage:{index}"), vec![]))
            .child(div().truncate().child(page.clone()))
            .child(
                div()
                    .id(("pm-tab-page-close", index))
                    .absolute()
                    .right(px(pm_design::tab::CLOSE_PAD))
                    .size(px(pm_design::tab::CLOSE))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.)
                    .group_hover_style(group, |s| s.opacity(1.))
                    .hover_style(|s| s.bg(rgba_of(ink, pm_design::tab::FILL)))
                    .child(symbol(
                        "xmark",
                        9.,
                        Weight::Semibold,
                        t.colors.secondary,
                        window,
                    ))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        close(&format!("closePage:{index}"), vec![]);
                    }),
            ),
        );
    }
    row.into_any_element()
}

/// A window tab dragged along the strip (macOS's `track_tab`).
struct TabDrag {
    /// The dragged tab's window and its place in the strip.
    window: isize,
    from: usize,
    start: Point<Pixels>,
    at: Point<Pixels>,
    /// Past `TAB_DRAG_SLOP`: the tab travels (a click otherwise).
    moving: bool,
}
thread_local! {
    static TAB_DRAG: RefCell<Option<TabDrag>> = const { RefCell::new(None) };
    /// The tab cells as last laid out, for where a drag lands.
    static TAB_CELLS: RefCell<Vec<Rc<Cell<Bounds<Pixels>>>>> = const { RefCell::new(Vec::new()) };
    /// A drag just ended on a tab: its click is not a selection.
    static TAB_DRAGGED: Cell<bool> = const { Cell::new(false) };
}
/// How far the pointer travels on a tab before it is a drag, not a click.
const TAB_DRAG_SLOP: f32 = 4.;
/// How far above or below the strip a dragged tab tears off into a window.
const TAB_TEAR: f32 = 36.;

impl TabDrag {
    fn by(&self) -> Point<Pixels> {
        self.at - self.start
    }
    fn torn(&self, count: usize) -> bool {
        self.by().y.abs() > px(TAB_TEAR) && count > 1
    }
    /// Where the tab would land: it passes a neighbour once its leading
    /// edge passes that tab's middle (tabs are as wide as their titles).
    fn landing(&self, cells: &[Bounds<Pixels>]) -> usize {
        let Some(own) = cells.get(self.from) else {
            return self.from;
        };
        let left = own.left() + self.by().x;
        let right = left + own.size.width;
        cells
            .iter()
            .enumerate()
            .filter(|(i, c)| {
                let middle = c.center().x;
                (*i < self.from && middle <= left) || (*i > self.from && middle < right)
            })
            .count()
    }
}

/// Tabs mode: the strip's tabs are the windows of this window's group, as
/// macOS's `sync_tab_strip`. A tab selects its window (its own steps out of
/// Home or a page); its close button, the middle button or its menu close
/// it; dragged it reorders, torn off the strip it becomes a window, let go
/// on another window's strip it joins that window.
#[allow(clippy::too_many_arguments)]
fn window_tabs(
    mut row: Div,
    t: &Tokens,
    tabs: &[crate::native::Tab],
    own: isize,
    project_shown: bool,
    cell: &dyn Fn(ElementId, bool) -> Stateful<Div>,
    send: &Send,
    keys: &Keys,
    window: &Window,
) -> Div {
    let ink = pm_design::tab::ink(t.scheme);
    let cells: Vec<Rc<Cell<Bounds<Pixels>>>> = tabs.iter().map(|_| Rc::default()).collect();
    let laid: Vec<Bounds<Pixels>> = TAB_CELLS.with(|c| c.borrow().iter().map(|b| b.get()).collect());
    TAB_CELLS.with(|c| *c.borrow_mut() = cells.clone());
    // Where the dragged tab is, and how the others make room for it.
    let drag = TAB_DRAG.with(|d| {
        d.borrow().as_ref().filter(|d| d.moving).map(|d| {
            let landing = d.landing(&laid);
            let room = laid.get(d.from).map_or(px(0.), |c| c.size.width + px(pm_design::tab::GAP));
            (d.from, d.by(), d.torn(tabs.len()), landing, room)
        })
    });
    for (index, tab) in tabs.iter().enumerate() {
        let selected = project_shown && tab.window == own;
        let shift = match drag {
            Some((from, by, _, _, _)) if from == index => by.x,
            Some((from, _, false, to, room)) if from < index && index <= to => -room,
            Some((from, _, false, to, room)) if to <= index && index < from => room,
            _ => px(0.),
        };
        let lifted = drag.is_some_and(|d| d.0 == index);
        let faded = drag.is_some_and(|d| d.0 == index && d.2);
        let group = SharedString::from(format!("pm-wtab-{index}"));
        let base = cell(("pm-wtab", index).into(), selected || lifted);
        let base = if tab.window == own { keys.item(base, "project", 8., window) } else { base };
        let (w, title) = (tab.window, crate::native::tab_label(tab, tabs));
        let tip = crate::native::tab_tooltip(tab);
        let file = tab.file.clone();
        let (open, close, middle, menu) = (send.clone(), w, w, w);
        let edited = tab.edited;
        let mut el = base
            .group(group.clone())
            .relative()
            .left(shift)
            .when(faded, |d| d.opacity(0.45))
            .px(px(pm_design::tab::PAD))
            .min_w(px(pm_design::tab::MIN))
            .max_w(px(pm_design::tab::MAX))
            .gap(px(6.))
            .tooltip(crate::kit::tooltip(t, &tip))
            .child(measure(&cells[index]))
            .on_mouse_down(MouseButton::Left, move |e, window, _| {
                TAB_DRAG.with(|d| {
                    *d.borrow_mut() = Some(TabDrag {
                        window: w,
                        from: index,
                        start: e.position,
                        at: e.position,
                        moving: false,
                    })
                });
                window.refresh();
            })
            .on_click(move |_, _, _| {
                if TAB_DRAGGED.with(|d| d.replace(false)) {
                    return;
                }
                if w == own {
                    open("leaveHome", vec![]);
                } else {
                    crate::tab_group::select(w);
                    crate::native::route(w, "leaveHome");
                }
            })
            .on_mouse_up(MouseButton::Middle, move |_, _, _| {
                close_tab(middle);
            })
            .on_mouse_down(MouseButton::Right, move |e, window, _| {
                tab_menu(menu, own, file.clone(), e.position, window);
            });
        if edited {
            el = el.child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(t.colors.secondary)));
        }
        el = el.child(div().truncate().child(title)).child(
            div()
                .id(("pm-wtab-close", index))
                .absolute()
                .right(px(pm_design::tab::CLOSE_PAD))
                .size(px(pm_design::tab::CLOSE))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .opacity(0.)
                .group_hover_style(group, |s| s.opacity(1.))
                .hover_style(|s| s.bg(rgba_of(ink, pm_design::tab::FILL)))
                .tooltip(crate::kit::tooltip(t, "Close Project"))
                .child(symbol("xmark", 9., Weight::Semibold, t.colors.secondary, window))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    close_tab(close);
                }),
        );
        // The travelling tab draws over its neighbours.
        row = if lifted {
            row.child(deferred(el))
        } else {
            row.child(el)
        };
    }
    // While the pointer is down on a tab, the window's every move and
    // release are the drag's, wherever the pointer goes.
    if TAB_DRAG.with(|d| d.borrow().is_some()) {
        let count = tabs.len();
        let windows: Vec<isize> = tabs.iter().map(|t| t.window).collect();
        row = row.child(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, _| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }
                        let moved = TAB_DRAG.with(|d| {
                            let mut d = d.borrow_mut();
                            let Some(d) = d.as_mut() else {
                                return false;
                            };
                            d.at = e.position;
                            let by = d.by();
                            if !d.moving
                                && (by.x.abs() > px(TAB_DRAG_SLOP) || by.y.abs() > px(TAB_TEAR))
                            {
                                d.moving = true;
                            }
                            d.moving
                        });
                        if moved {
                            window.refresh();
                        }
                    });
                    let windows = windows.clone();
                    window.on_mouse_event(move |e: &MouseUpEvent, phase, window, _| {
                        if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                            return;
                        }
                        let Some(mut d) = TAB_DRAG.with(|d| d.borrow_mut().take()) else {
                            return;
                        };
                        d.at = e.position;
                        window.refresh();
                        if !d.moving {
                            return;
                        }
                        TAB_DRAGGED.with(|f| f.set(true));
                        drop_tab(&d, count, &windows, window);
                    });
                },
            )
            .absolute()
            .size_0(),
        );
    }
    row
}

/// A drag let go: torn off, the tab's window stands alone where the pointer
/// is, or joins the window whose strip is there; else it takes its new
/// place in the strip.
fn drop_tab(d: &TabDrag, count: usize, windows: &[isize], window: &Window) {
    let origin = window.bounds().origin;
    let screen = (
        f64::from(f32::from(origin.x + d.at.x)),
        f64::from(f32::from(origin.y + d.at.y)),
    );
    if d.by().y.abs() > px(TAB_TEAR) || d.by().x.abs() > px(TAB_DRAG_SLOP) {
        if let Some(into) = crate::native::strip_under(screen, d.window) {
            crate::tab_group::join(into, d.window, None, true);
            return;
        }
    }
    if d.torn(count) {
        // Where the pointer let go, in screen pixels.
        let scale = window.scale_factor();
        let at = windows_sys::Win32::Foundation::POINT {
            x: (screen.0 as f32 * scale) as i32,
            y: (screen.1 as f32 * scale) as i32,
        };
        crate::tab_group::detach(d.window, Some(at));
        return;
    }
    let laid: Vec<Bounds<Pixels>> = TAB_CELLS.with(|c| c.borrow().iter().map(|b| b.get()).collect());
    let to = d.landing(&laid);
    if to != d.from
        && let Some(&neighbour) = windows.get(to)
    {
        let group = crate::tab_group::group_of(d.window);
        if let Some(dest) = group.iter().position(|w| *w == neighbour) {
            crate::tab_group::move_to(d.window, dest);
        }
    }
}

/// Closes the tab of window `w`, as its close button does (a tab with
/// unsaved edits comes forward first, so its question shows).
fn close_tab(w: isize) {
    crate::native::request_close(&crate::native::NativeWindow::from_hwnd(w));
}

/// A tab's menu (macOS's): where the project is (its file in File
/// Explorer and its path, or the project in Home), Rename…, Close Tab,
/// Close Other Tabs, Move Tab Left / Right, Move Tab to New Window.
fn tab_menu(w: isize, own: isize, file: Option<String>, at: Point<Pixels>, window: &Window) {
    let mut items = match &file {
        Some(_) => vec![
            row(6, "Show in File Explorer", false, false),
            row(7, "Copy Path", false, false),
        ],
        None => vec![row(8, "Show in Home", false, false)],
    };
    items.extend([
        row(0, "Rename…", false, false),
        row(usize::MAX, "", false, true),
        row(1, "Close Tab", false, false),
        row(2, "Close Other Tabs", false, false),
        row(usize::MAX, "", false, true),
        row(3, "Move Tab Left", false, false),
        row(4, "Move Tab Right", false, false),
        row(5, "Move Tab to New Window", false, false),
    ]);
    crate::popup_menu::show(
        window.window_handle(),
        items,
        crate::popup_menu::Anchor::Point(at),
        move |choice, cx| match choice {
            Some(6) => {
                if let Some(file) = &file {
                    // File Explorer, the file selected (a window program:
                    // no console opens).
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(format!("/select,{file}"))
                        .spawn();
                }
            }
            Some(7) => {
                if let Some(file) = file {
                    cx.write_to_clipboard(ClipboardItem::new_string(file));
                }
            }
            Some(8) => {
                if w != own {
                    crate::tab_group::select(w);
                }
                crate::native::route(w, "home");
            }
            Some(0) => {
                if w != own {
                    crate::tab_group::select(w);
                }
                crate::native::route(w, "renameProject");
            }
            Some(1) => close_tab(w),
            Some(2) => {
                for other in crate::tab_group::group_of(w).into_iter().filter(|o| *o != w) {
                    close_tab(other);
                }
            }
            Some(3) => crate::tab_group::move_by(w, -1),
            Some(4) => crate::tab_group::move_by(w, 1),
            Some(5) => crate::tab_group::detach(w, None),
            _ => {}
        },
    );
}

/// Liquid Glass on the bar: lifted by a soft shadow, its rim catching the
/// light along the top.
fn lift(t: &Tokens) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: rgba_of(0, 0.18).into(),
            offset: point(px(0.), px(1.)),
            blur_radius: px(4.),
            spread_radius: px(0.),
            inset: false,
        },
        crate::backdrop::glass_rim(t),
    ]
}

/// A bordered item's capsule, its glass ground.
fn capsule(t: &Tokens, id: impl Into<ElementId>) -> Stateful<Div> {
    let ink = pm_design::tab::ink(t.scheme);
    div()
        .id(id.into())
        .occlude()
        .h(px(ITEM))
        .flex()
        .items_center()
        .rounded(px(ITEM / 2.))
        .bg(rgba_of(ink, t.translucency.hover))
        .border(px(0.5))
        .border_color(rgba_of(ink, t.translucency.edge))
        .shadow(lift(t))
}

/// A menu row of `label`, enabled.
fn row(index: usize, label: &str, checked: bool, separator: bool) -> crate::popup_menu::MenuItem {
    crate::popup_menu::MenuItem {
        label: label.into(),
        index,
        enabled: true,
        checked,
        header: false,
        separator,
        shortcut: None,
        children: vec![],
    }
}

/// The tools: one segmented capsule, the current tool's segment lit. The
/// Shape segment lists its variants on a right click.
fn tools(t: &Tokens, chrome: &Chrome, send: &Send, keys: &Keys, window: &Window) -> AnyElement {
    let ink = pm_design::tab::ink(t.scheme);
    let mut segments = capsule(t, "pm-tools").px(px(3.));
    for (i, (command, glyph, label)) in TOOLS.iter().enumerate() {
        let selected = chrome.tool == *command;
        let shape = *command == "toolShape";
        let width = TOOL_SEGMENT + if shape { SEGMENT_MENU_INDICATOR } else { 0. };
        let click = send.clone();
        let mut segment = keys
            .item(
                div().id(("pm-tool", i)),
                &format!("tool{i}"),
                (ITEM - 6.) / 2.,
                window,
            )
            .w(px(width))
            .h(px(ITEM - 6.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.))
            .rounded(px((ITEM - 6.) / 2.))
            .when(selected, |d| d.bg(rgba_of(ink, t.translucency.selected)))
            .when(!selected, |d| {
                d.hover_style(|s| s.bg(rgba_of(ink, t.translucency.hover)))
            })
            .tooltip(crate::kit::tooltip(t, *label))
            .on_click(move |event, _, _| {
                // A double click on Anchor centres the anchor (macOS's
                // `toolbar_click_command`).
                let name = if *command == "toolAnchor" && event.click_count() == 2 {
                    "centerAnchor"
                } else {
                    command
                };
                click(name, vec![]);
            })
            .child(symbol(
                glyph,
                t.metrics.symbol_toolbar,
                Weight::Medium,
                t.colors.text,
                window,
            ));
        if shape {
            let placed = Rc::new(Cell::new(Bounds::default()));
            let (at, current, menu) = (placed.clone(), chrome.shape.clone(), send.clone());
            segment = segment
                .child(measure(&placed))
                .child(symbol(
                    "chevron.down",
                    7.,
                    Weight::Semibold,
                    t.colors.secondary,
                    window,
                ))
                .on_mouse_down(MouseButton::Right, move |_, window, _| {
                    let rows = SHAPES
                        .iter()
                        .enumerate()
                        .map(|(i, (variant, label, _))| row(i, label, *variant == current, false))
                        .collect();
                    let menu = menu.clone();
                    crate::popup_menu::show(
                        window.window_handle(),
                        rows,
                        crate::popup_menu::Anchor::Below(at.get()),
                        move |chosen, _| {
                            if let Some((variant, ..)) = chosen.and_then(|i| SHAPES.get(i)) {
                                menu("toolShape", vec![serde_json::Value::from(*variant)]);
                            }
                        },
                    );
                });
        }
        segments = segments.child(segment);
    }
    segments.into_any_element()
}

/// Add: the `+` and its menu (media, then the layers a command makes),
/// hanging under the button as a toolbar item's menu drops.
fn add(t: &Tokens, send: &Send, keys: &Keys, window: &Window) -> AnyElement {
    let placed = Rc::new(Cell::new(Bounds::default()));
    let (at, send) = (placed.clone(), send.clone());
    let open = Rc::new(move |window: &mut Window| {
        let rows = ADD
            .iter()
            .enumerate()
            .map(|(i, (command, label))| row(i, label, false, command.is_empty()))
            .collect();
        let send = send.clone();
        crate::popup_menu::show(
            window.window_handle(),
            rows,
            crate::popup_menu::Anchor::Below(at.get()),
            move |chosen, _| {
                if let Some((command, _)) = chosen.and_then(|i| ADD.get(i)) {
                    send(command, vec![]);
                }
            },
        );
    });
    let (pressed, keyed) = (open.clone(), open);
    keys.item(capsule(t, "pm-add"), "add", ITEM / 2., window)
        .px(px(12.))
        .gap(px(4.))
        .hover_style(|s| s.opacity(0.9))
        .tooltip(crate::kit::tooltip(t, "Add Layer or Media"))
        .child(measure(&placed))
        // The menu drops on the press, as a toolbar item's does; Return or
        // Space opens it from the keyboard.
        .on_mouse_down(MouseButton::Left, move |_, window, _| pressed(window))
        .on_click(move |event, window, _| {
            if matches!(event, ClickEvent::Keyboard(_)) {
                keyed(window);
            }
        })
        .child(symbol(
            "plus",
            t.metrics.symbol_toolbar,
            Weight::Medium,
            t.colors.text,
            window,
        ))
        .child(symbol(
            "chevron.down",
            7.,
            Weight::Semibold,
            t.colors.secondary,
            window,
        ))
        .into_any_element()
}

/// A plain bordered item: a symbol on a capsule; `on` lights it.
fn icon_item(
    t: &Tokens,
    command: &'static str,
    glyph: &str,
    label: &'static str,
    on: bool,
    send: &Send,
    keys: &Keys,
    window: &Window,
) -> AnyElement {
    let ink = pm_design::tab::ink(t.scheme);
    let send = send.clone();
    keys.item(capsule(t, command), command, ITEM / 2., window)
        .w(px(ITEM))
        .justify_center()
        .when(on, |d| d.bg(rgba_of(ink, t.translucency.selected)))
        .hover_style(|s| s.bg(rgba_of(ink, t.translucency.selected)))
        .tooltip(crate::kit::tooltip(t, label))
        .on_click(move |_, _, _| send(command, vec![]))
        .child(symbol(
            glyph,
            t.metrics.symbol_toolbar,
            Weight::Medium,
            t.colors.text,
            window,
        ))
        .into_any_element()
}

/// Export: the bar's one prominent item, in the accent, with its title (the
/// share done while an export runs).
fn export(t: &Tokens, chrome: &Chrome, send: &Send, keys: &Keys, window: &Window) -> AnyElement {
    let send = send.clone();
    let title = chrome
        .export
        .map(|a| a.title())
        .unwrap_or_else(|| "Export".into());
    keys.item(div().id("export"), "export", ITEM / 2., window)
        .occlude()
        .h(px(ITEM))
        .px(px(14.))
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(px(ITEM / 2.))
        .bg(rgb(t.colors.accent))
        .shadow(lift(t))
        .hover_style(|s| s.opacity(0.9))
        .text_size(px(t.typography.label))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(t.colors.selected_text))
        .on_click(move |_, _, _| send("export", vec![]))
        .child(symbol(
            "square.and.arrow.up",
            t.metrics.symbol_toolbar,
            Weight::Semibold,
            t.colors.selected_text,
            window,
        ))
        .child(title)
        .into_any_element()
}

/// The task pill while media imports: its title and the share done.
fn task_pill(t: &Tokens, task: &crate::TaskStatus) -> AnyElement {
    let label = match task.progress {
        Some(p) if !task.finished => format!("{} · {}%", task.title, (p * 100.).round() as u32),
        _ => task.title.clone(),
    };
    capsule(t, "pm-task")
        .px(px(14.))
        .text_size(px(t.typography.label))
        .text_color(rgb(t.colors.secondary))
        .child(label)
        .into_any_element()
}

/// Records its parent's bounds (window points) as it is laid out: where a
/// menu hangs from.
fn measure(into: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let into = into.clone();
    canvas(move |bounds, _, _| into.set(bounds), |_, _, _, _| {})
        .absolute()
        .size_full()
}
