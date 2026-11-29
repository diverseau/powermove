//! The searchable menus on Windows (the field menu a control opens, the
//! Add menu, the command palette), drawn as macOS's are over the shared
//! [`Picker`] model: a search field over the rows, the query narrowing and
//! lighting its best match, sections as headers (or flyouts in a grouped
//! menu), each row its label, detail line and check. A chosen row's
//! command goes to the window's command channel; a menu closed with
//! nothing chosen sends its `dismiss` command.
use crate::native::{Command, defer};
use crate::text::{TextEvent, TextField, TextKind};
use crate::transient::{Choice, Picker, PickerRow};
use gpui::{prelude::*, *};
use pm_design::Tokens;
use std::{cell::RefCell, rc::Rc};

/// Where a menu opens and how it reads.
pub struct Spec {
    pub choices: Vec<Choice>,
    /// Under this rectangle (the owner's points), else the palette's place:
    /// centred near the top of the owner.
    pub anchor: Option<crate::layout::Rect>,
    /// The most rows listed at once; the search narrows the rest.
    pub page: Option<usize>,
    pub dismiss: Option<String>,
    pub placeholder: String,
    /// Sections fold into flyouts while nothing is typed (the Add menu).
    pub grouped: bool,
    /// The width the menu takes (a composer's picker), else its anchor's
    /// or the palette's.
    pub width: Option<f32>,
    /// The palette's recently run commands: listed first, and the chosen
    /// one remembered.
    pub recents: Option<Rc<RefCell<Vec<String>>>>,
}

struct Open {
    window: AnyWindowHandle,
    view: WeakEntity<PickerView>,
}
thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

const ROW: f32 = 24.;
const DETAIL_ROW: f32 = 38.;
const INSET: f32 = 6.;
const PALETTE_WIDTH: f32 = 560.;
const MENU_WIDTH: f32 = 280.;
const LISTED: usize = 12;

/// Whether a searchable menu is open.
pub fn is_open() -> bool {
    OPEN.with(|o| o.borrow().is_some())
}

/// Closes the open menu, as if dismissed.
pub fn close() {
    if let Some(open) = OPEN.with(|o| o.borrow_mut().take()) {
        defer(move |cx| {
            let _ = open.view.update(cx, |v, _| v.dismissed());
            let _ = open.window.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// Opens `spec` over `owner`; chosen commands go to `sender`.
pub fn open(owner: AnyWindowHandle, spec: Spec, sender: async_channel::Sender<Command>) {
    close();
    defer(move |cx| {
        let _ = show(owner, spec, sender, cx);
    });
}

/// Replaces the open menu's rows in place, the query kept; false when no
/// menu is open.
pub fn update(choices: Vec<Choice>, dismiss: Option<String>) -> bool {
    let Some(view) = OPEN.with(|o| o.borrow().as_ref().map(|o| o.view.clone())) else {
        return false;
    };
    defer(move |cx| {
        let _ = view.update(cx, |v, cx| {
            if dismiss.is_some() {
                v.dismiss = dismiss;
            }
            v.picker.replace_choices(choices);
            let query = v.picker.query.clone();
            v.picker.search(query);
            cx.notify();
        });
    });
    true
}

fn show(owner: AnyWindowHandle, spec: Spec, sender: async_channel::Sender<Command>, cx: &mut App) -> Option<()> {
    let tokens = crate::macos::tokens();
    let (frame, screen, under) = owner
        .update(cx, |_, w, cx| {
            let screen = w.display(cx).map(|d| d.visible_bounds()).unwrap_or_else(|| w.bounds());
            let under = crate::native::NativeWindow::of(w).map(|n| n.hwnd());
            (w.bounds(), screen, under)
        })
        .ok()?;
    let palette = spec.anchor.is_none();
    let width = spec.width.unwrap_or_else(|| match spec.anchor {
        Some(a) => a.w.max(MENU_WIDTH),
        None => PALETTE_WIDTH,
    });
    // The panel's top-left in screen points.
    let at = match spec.anchor {
        Some(a) => frame.origin + point(px(a.x), px(a.y + a.h + tokens.space.xs)),
        None => frame.origin + point((frame.size.width - px(width)) / 2., px(tokens.metrics.toolbar + 12.)),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(screen)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        windows_window_background: WindowsWindowBackground::Transparent,
        ..Default::default()
    };
    let recents = spec.recents.clone();
    let mut picker = Picker {
        recents: recents.as_ref().map(|r| r.borrow().clone()).unwrap_or_default(),
        choices: spec.choices,
        page: spec.page,
        grouped: spec.grouped,
        open: true,
        ..Default::default()
    };
    picker.search(String::new());
    let window = cx
        .open_window(options, move |window, cx| {
            let origin = at - screen.origin;
            let view = cx.new(|cx| {
                let search = cx.new(|cx| {
                    let mut field = TextField::new(TextKind::Primary, &spec.placeholder, "", tokens.clone(), window, cx);
                    field.set_placeholder(&spec.placeholder);
                    field.set_bare(true);
                    field.set_escape_cancels(true);
                    field
                });
                let changed = cx.subscribe(&search, |this: &mut PickerView, _, event: &TextEvent, cx| match event {
                    TextEvent::Changed(text) => {
                        this.picker.search(text.clone());
                        cx.notify();
                    }
                    TextEvent::Committed(_) => this.key("enter", cx),
                    TextEvent::Cancelled => this.key("escape", cx),
                    _ => {}
                });
                search.update(cx, |f, cx| f.begin_editing(cx));
                PickerView {
                    tokens,
                    under,
                    picker,
                    search,
                    sender,
                    dismiss: spec.dismiss,
                    picked: false,
                    origin,
                    width,
                    palette,
                    recents,
                    focus: cx.focus_handle(),
                    _changed: changed,
                }
            });
            view.update(cx, |_, cx| {
                cx.observe_window_activation(window, |v, window, cx| {
                    if !window.is_window_active() {
                        v.finish(window, cx);
                    }
                })
                .detach();
            });
            view
        })
        .ok()?;
    let view = window.update(cx, |_, _, cx| cx.entity().downgrade()).ok()?;
    OPEN.with(|o| *o.borrow_mut() = Some(Open { window: window.into(), view }));
    Some(())
}

struct PickerView {
    tokens: Tokens,
    /// The window the panel opened over, which its glass bends.
    under: Option<isize>,
    picker: Picker,
    search: Entity<TextField>,
    sender: async_channel::Sender<Command>,
    dismiss: Option<String>,
    picked: bool,
    /// The panel's top-left in the overlay.
    origin: Point<Pixels>,
    width: f32,
    palette: bool,
    recents: Option<Rc<RefCell<Vec<String>>>>,
    focus: FocusHandle,
    _changed: Subscription,
}

impl PickerView {
    fn send(&self, name: &str) {
        let (command, args) = crate::menu::split_palette_command(name);
        let _ = self.sender.try_send(Command {
            name: command.to_owned(),
            args,
            token: None,
        });
    }
    /// Closed with nothing chosen: the one who asked hears so.
    fn dismissed(&mut self) {
        if !std::mem::take(&mut self.picked)
            && let Some(name) = self.dismiss.take()
        {
            self.send(&name);
        }
    }
    fn finish(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.dismissed();
        OPEN.with(|o| {
            let mut o = o.borrow_mut();
            if o.as_ref().is_some_and(|open| open.window == window.window_handle()) {
                *o = None;
            }
        });
        window.remove_window();
    }
    fn chose(&mut self, command: String, cx: &mut Context<Self>) {
        if let Some(recents) = &self.recents {
            crate::transient::remember_command(&mut recents.borrow_mut(), &command);
        }
        self.send(&command);
        if !self.picker.open {
            self.picked = true;
            close_window(cx);
        }
        cx.notify();
    }
    fn key(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.picker.navigate(key) {
            Some(command) => self.chose(command, cx),
            None if !self.picker.open => close_window(cx),
            None => cx.notify(),
        }
    }
    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(choice) = self.picker.choices.get(index) else {
            return;
        };
        if choice.informational {
            return;
        }
        self.picker.open = choice.stays;
        let command = choice.command.clone();
        self.chose(command, cx);
    }

    fn row(&self, place: usize, row: PickerRow, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let lit = self.picker.lit() == Some(place);
        match row {
            PickerRow::Category(index) | PickerRow::Provider(index) => {
                let choice = &self.picker.choices[index];
                let flyout = matches!(row, PickerRow::Category(_));
                let label = if flyout {
                    choice.category.clone()
                } else {
                    self.picker.provider_summary(index)
                };
                div()
                    .id(("picker-header", place))
                    .h(px(ROW))
                    .mx(px(INSET))
                    .px(px(8.))
                    .rounded(px(t.metrics.control_radius))
                    .flex()
                    .items_center()
                    .text_size(px(t.typography.label))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if lit && flyout { c.selected_text } else { c.secondary }))
                    .when(lit && flyout, |d| d.bg(rgb(c.accent)))
                    .child(div().flex_1().child(label))
                    .when(flyout, |d| {
                        d.child(crate::symbol::symbol(
                            "chevron.right",
                            t.typography.label,
                            crate::symbol::Weight::Semibold,
                            if lit { c.selected_text } else { c.secondary },
                            window,
                        ))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.picker.point(Some(place)) {
                                cx.notify();
                            }
                        }))
                    })
                    .into_any_element()
            }
            PickerRow::Choice(index) => self.choice_row(("picker-row", place), index, lit, Some(place), window, cx),
        }
    }

    fn choice_row(
        &self,
        id: (&'static str, usize),
        index: usize,
        lit: bool,
        place: Option<usize>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let choice = &self.picker.choices[index];
        if choice.informational {
            return div()
                .px(px(INSET + 8.))
                .py(px(4.))
                .text_size(px(t.typography.label))
                .text_color(rgb(c.muted))
                .child(choice.label.clone())
                .into_any_element();
        }
        let ink = if lit { c.selected_text } else { c.text };
        let quiet = if lit { c.selected_text } else { c.secondary };
        let label = choice.display_label(&self.picker.query);
        let detail = (!choice.detail.is_empty()).then(|| choice.detail.clone());
        let shortcut = self
            .palette
            .then(|| crate::menu::chord_for(crate::menu::split_palette_command(&choice.command).0))
            .flatten()
            .map(|chord| crate::popup_menu::shortcut_label(&chord));
        let mut title = div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(label);
        if let Some(family) = &choice.font {
            title = title.font_family(SharedString::from(family.clone()));
        }
        div()
            .id(id)
            .h(px(if detail.is_some() { DETAIL_ROW } else { ROW }))
            .mx(px(INSET))
            .px(px(8.))
            .rounded(px(t.metrics.control_radius))
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(t.typography.body))
            .text_color(rgb(ink))
            .when(lit, |d| d.bg(rgb(c.accent)))
            .children(choice.checked.map(|on| {
                div().w(px(14.)).flex_none().when(on, |d| {
                    d.child(crate::symbol::symbol(
                        "checkmark",
                        t.typography.body - 2.,
                        crate::symbol::Weight::Semibold,
                        ink,
                        window,
                    ))
                })
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(title)
                    .children(detail.map(|d| {
                        div()
                            .text_size(px(t.typography.label))
                            .text_color(rgb(quiet))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(d)
                    })),
            )
            .children(shortcut.map(|s| div().text_color(rgb(quiet)).child(s)))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                let moved = match place {
                    Some(place) => this.picker.point(Some(place)),
                    None => false,
                };
                if moved {
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(index, cx)))
            .into_any_element()
    }
}

fn close_window(cx: &mut Context<PickerView>) {
    let window = OPEN.with(|o| o.borrow_mut().take().map(|o| o.window));
    if let Some(window) = window {
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        });
    }
}

impl Render for PickerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.clone();
        let c = &t.colors;
        let (rows, unlisted) = self.picker.rows_and_unlisted();
        let listed = self.picker.page.unwrap_or(LISTED).min(LISTED);
        let shown: Vec<AnyElement> = rows
            .iter()
            .enumerate()
            .map(|(place, row)| self.row(place, *row, window, cx))
            .collect();
        let empty = rows.is_empty();
        let list_height = (listed as f32 * ROW).max(ROW);
        let note = self
            .picker
            .note()
            .map(str::to_owned)
            .or_else(|| (unlisted > 0).then(|| format!("{unlisted} more — keep typing to narrow")));
        // A grouped menu's open section: its rows beside the menu.
        let flyout: Vec<usize> = self.picker.submenu_choices();
        let flyout_lit = self.picker.submenu.and_then(|m| m.lit());
        let flyout_rows: Vec<AnyElement> = flyout
            .iter()
            .enumerate()
            .map(|(i, &index)| self.choice_row(("picker-flyout", i), index, flyout_lit == Some(i), None, window, cx))
            .collect();
        // Liquid Glass under each panel, as macOS 26 gives the palette.
        let glass = crate::backdrop::GlassFrame::default();
        let radius = t.radius.md + INSET / 2.;
        let under = self.under;
        let panel_style = |d: Div| {
            d.rounded(px(radius))
                .child(crate::backdrop::glass_ground(&t, under, radius))
                .border_1()
                .border_color(crate::kit::ink(c.text, 0.12))
                .shadow(vec![
                    BoxShadow {
                        color: crate::kit::ink(0, 0.25).into(),
                        offset: point(px(0.), px(8.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    },
                    crate::backdrop::glass_rim(&t),
                ])
                .child(glass.mark(radius))
        };
        let panel = panel_style(div())
            .id("picker-panel")
            .absolute()
            .left(self.origin.x)
            .top(self.origin.y)
            .w(px(self.width))
            .flex()
            .flex_col()
            .font_family(".SystemUIFont")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(t.metrics.field + 8.))
                    .px(px(INSET + 8.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(crate::kit::ink(c.text, 0.08))
                    .child(self.search.clone()),
            )
            .child(
                div()
                    .id("picker-rows")
                    .max_h(px(list_height + 2. * INSET))
                    .py(px(INSET))
                    .overflow_y_scroll()
                    .on_mouse_move(cx.listener(|_, _, _, _| {}))
                    .when(empty, |d| {
                        d.child(
                            div()
                                .h(px(ROW))
                                .px(px(INSET + 8.))
                                .text_color(rgb(c.muted))
                                .text_size(px(t.typography.body))
                                .child("No Results"),
                        )
                    })
                    .children(shown),
            )
            .children(note.map(|n| {
                div()
                    .px(px(INSET + 8.))
                    .pb(px(INSET))
                    .text_size(px(t.typography.label))
                    .text_color(rgb(c.muted))
                    .child(n)
            }));
        let flyout_panel = (!flyout_rows.is_empty()).then(|| {
            panel_style(div())
                .absolute()
                .left(self.origin.x + px(self.width - 3.))
                .top(self.origin.y + px(t.metrics.field + 8.))
                .w(px(MENU_WIDTH))
                .py(px(INSET))
                .flex()
                .flex_col()
                .font_family(".SystemUIFont")
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(flyout_rows)
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let key = e.keystroke.key.as_str();
                if matches!(key, "up" | "down" | "home" | "end" | "left" | "right" | "enter" | "escape")
                    && !(matches!(key, "left" | "right") && !this.picker.query.is_empty() && this.picker.submenu.is_none())
                {
                    let key = key.to_owned();
                    this.key(&key, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.finish(window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, window, cx| this.finish(window, cx)))
            .child(panel)
            .children(flyout_panel)
            .child(glass.apply(&t))
    }
}
