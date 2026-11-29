//! Menus on Windows, drawn as macOS draws them: a rounded panel of 22 pt
//! rows with a checkmark column, section headers, separators, the command's
//! key at the trailing edge and submenus that cascade beside their row.
//! The menu tracks as AppKit's does: an invisible window over the editor's
//! display holds every panel, takes the keyboard, and a click outside the
//! menu closes it unchosen.
use crate::native::defer;
use gpui::{prelude::*, *};
use pm_design::Tokens;

/// One row of a menu. `index` is the row's preorder index, which a choice
/// answers.
#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    pub label: String,
    pub index: usize,
    pub enabled: bool,
    pub checked: bool,
    pub header: bool,
    pub separator: bool,
    /// The menu bar's chord for the row's command (`cmd-shift-s`).
    pub shortcut: Option<String>,
    pub children: Vec<MenuItem>,
}

/// Where the menu opens, in the parent window's points: at a point (the
/// pointer), or hanging from a control below or above it, at least as wide.
#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    Point(Point<Pixels>),
    Below(Bounds<Pixels>),
    Above(Bounds<Pixels>),
}

type Choose = Box<dyn FnOnce(Option<usize>, &mut App)>;

thread_local! {
    /// Menus open now: their window takes the keys, but the window they
    /// belong to still reads as active, as under a macOS menu.
    static OPEN_MENUS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// Whether a menu is open.
pub fn is_open() -> bool {
    OPEN_MENUS.with(|o| o.get() > 0)
}

/// Opens `items` over `parent` at `anchor`; `choose` gets the chosen row's
/// index, or `None` when the menu closes without a choice.
pub fn show(
    parent: AnyWindowHandle,
    items: Vec<MenuItem>,
    anchor: Anchor,
    choose: impl FnOnce(Option<usize>, &mut App) + 'static,
) {
    let choose: Choose = Box::new(choose);
    defer(move |cx| {
        if open(parent, items, anchor, choose, cx).is_none() {
            // The parent went away: nothing was shown.
        }
    });
}

const ROW: f32 = 22.;
const SEPARATOR: f32 = 11.;
const INSET: f32 = 5.;
const CHECK: f32 = 20.;

/// `cmd-shift-s`, or the accelerator `CommandOrControl+Shift+S`, as Windows
/// writes it: `Ctrl+Shift+S`.
pub fn shortcut_label(chord: &str) -> String {
    let separator = if chord.contains('+') { '+' } else { '-' };
    let mut parts: Vec<&str> = chord.split(separator).collect();
    // A trailing separator is the key itself (`Ctrl++`).
    if parts.len() > 1 && parts.last() == Some(&"") {
        parts.pop();
        parts.pop();
        parts.push(if separator == '+' { "+" } else { "-" });
    }
    parts.retain(|p| !p.is_empty());
    let Some((key, modifiers)) = parts.split_last() else {
        return String::new();
    };
    let mut out: Vec<String> = Vec::new();
    for name in ["Win", "Ctrl", "Alt", "Shift"] {
        let held = modifiers.iter().any(|x| {
            let x = x.to_ascii_lowercase();
            match name {
                "Win" => matches!(x.as_str(), "win" | "super" | "meta"),
                "Ctrl" => matches!(
                    x.as_str(),
                    "ctrl" | "control" | "cmd" | "command" | "cmdorctrl" | "commandorcontrol"
                ),
                "Alt" => matches!(x.as_str(), "alt" | "opt" | "option"),
                _ => x == "shift",
            }
        });
        if held {
            out.push(name.into());
        }
    }
    let lower = key.to_ascii_lowercase();
    let key = match lower.as_str() {
        "backspace" => "Backspace".to_owned(),
        "delete" => "Del".to_owned(),
        "enter" => "Enter".to_owned(),
        "escape" => "Esc".to_owned(),
        "minus" => "-".to_owned(),
        "plus" => "+".to_owned(),
        "esc" => "Esc".to_owned(),
        "space" => "Space".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "tab" => "Tab".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PgUp".to_owned(),
        "pagedown" => "PgDn".to_owned(),
        k => k.to_uppercase(),
    };
    out.push(key);
    out.join("+")
}

fn row_height(item: &MenuItem) -> f32 {
    if item.separator { SEPARATOR } else { ROW }
}

fn panel_size(items: &[MenuItem], min_width: f32, window: &Window, tokens: &Tokens) -> Size<Pixels> {
    let text = window.text_system();
    let measure = |s: &str, size: f32| -> f32 {
        if s.is_empty() {
            return 0.;
        }
        let run = TextRun {
            len: s.len(),
            font: font(".SystemUIFont"),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
            letter_spacing: None,
        };
        f32::from(
            text.shape_line(SharedString::from(s.to_owned()), px(size), &[run])
                .width,
        )
    };
    let body = tokens.typography.body;
    let width = items
        .iter()
        .map(|i| {
            let shortcut = i.shortcut.as_deref().map(shortcut_label).unwrap_or_default();
            CHECK
                + measure(&i.label, body)
                + if shortcut.is_empty() { 0. } else { 24. + measure(&shortcut, body) }
                + if i.children.is_empty() { 0. } else { 24. }
                + 14.
        })
        .fold(min_width, f32::max)
        .min(420.);
    let height = 2. * INSET + items.iter().map(row_height).sum::<f32>();
    size(px(width.ceil()), px(height))
}

fn open(
    parent: AnyWindowHandle,
    items: Vec<MenuItem>,
    anchor: Anchor,
    choose: Choose,
    cx: &mut App,
) -> Option<()> {
    let tokens = crate::macos::tokens();
    // The parent's frame and display, and the menu's size, as it shapes text.
    let (frame, screen, menu, under) = parent
        .update(cx, |_, w, cx| {
            let min = match anchor {
                Anchor::Below(b) | Anchor::Above(b) => f32::from(b.size.width),
                Anchor::Point(_) => 0.,
            };
            // A tooltip up over the parent steps aside (`kit::Tip`).
            w.refresh();
            let screen = w
                .display(cx)
                .map(|d| d.visible_bounds())
                .unwrap_or_else(|| w.bounds());
            let under = crate::native::NativeWindow::of(w).map(|n| n.hwnd());
            (w.bounds(), screen, panel_size(&items, min, w, &tokens), under)
        })
        .ok()?;
    let gap = tokens.space.xs;
    // The menu's top-left in screen points.
    let mut at = match anchor {
        Anchor::Point(p) => frame.origin + p,
        Anchor::Below(b) => frame.origin + point(b.left(), b.bottom() + px(gap)),
        Anchor::Above(b) => frame.origin + point(b.left(), b.top() - px(gap) - menu.height),
    };
    // Kept on the display, as AppKit keeps a menu.
    at.x = at.x.min(screen.right() - menu.width).max(screen.left());
    at.y = at.y.min(screen.bottom() - menu.height).max(screen.top());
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
    cx.open_window(options, move |window, cx| {
        OPEN_MENUS.with(|o| o.set(o.get() + 1));
        let origin = at - screen.origin;
        let view = cx.new(|cx| Tracking {
            focus: cx.focus_handle(),
            tokens,
            under,
            panels: vec![Panel {
                items,
                origin,
                size: menu,
                hovered: None,
            }],
            choose: Some(choose),
        });
        let focus = view.read(cx).focus.clone();
        focus.focus(window, cx);
        // Another app or window taking the front closes the menu.
        view.update(cx, |_, cx| {
            cx.observe_window_activation(window, |v, window, cx| {
                if !window.is_window_active() {
                    v.finish(None, window, cx);
                }
            })
            .detach();
        });
        view
    })
    .ok()
    .map(|_| ())
}

struct Panel {
    items: Vec<MenuItem>,
    origin: Point<Pixels>,
    size: Size<Pixels>,
    hovered: Option<usize>,
}

struct Tracking {
    focus: FocusHandle,
    tokens: Tokens,
    /// The window the menu opened from, which its glass bends.
    under: Option<isize>,
    /// The menu, then each open submenu.
    panels: Vec<Panel>,
    choose: Option<Choose>,
}
impl Drop for Tracking {
    fn drop(&mut self) {
        OPEN_MENUS.with(|o| o.set(o.get().saturating_sub(1)));
    }
}
impl Tracking {
    fn finish(&mut self, choice: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(choose) = self.choose.take() {
            window.remove_window();
            cx.defer(move |cx| choose(choice, cx));
        }
    }
    /// Hovering row `row` of panel `level`: its submenu opens, deeper ones close.
    fn hover(&mut self, level: usize, row: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.panels.truncate(level + 1);
        self.panels[level].hovered = row;
        if let Some(row) = row {
            let panel = &self.panels[level];
            let item = &panel.items[row];
            if item.enabled && !item.children.is_empty() {
                let y = panel.origin.y
                    + px(INSET + panel.items[..row].iter().map(row_height).sum::<f32>());
                let size = panel_size(&item.children, 0., window, &self.tokens);
                let bounds = window.bounds();
                let mut origin = point(panel.origin.x + panel.size.width - px(3.), y - px(INSET));
                if origin.x + size.width > bounds.size.width {
                    origin.x = panel.origin.x - size.width + px(3.);
                }
                origin.y = origin.y.min(bounds.size.height - size.height).max(px(0.));
                let children = item.children.clone();
                self.panels.push(Panel {
                    items: children,
                    origin,
                    size,
                    hovered: None,
                });
            }
        }
        cx.notify();
    }
    fn activate(&mut self, level: usize, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let item = &self.panels[level].items[row];
        if !item.enabled || item.header || item.separator {
            return;
        }
        if item.children.is_empty() {
            let index = item.index;
            self.finish(Some(index), window, cx);
        } else {
            self.hover(level, Some(row), window, cx);
            self.step(level + 1, 1, cx);
        }
    }
    /// Moves the highlight in panel `level` by `by` rows, skipping what
    /// cannot be chosen.
    fn step(&mut self, level: usize, by: isize, cx: &mut Context<Self>) {
        let Some(panel) = self.panels.get_mut(level) else {
            return;
        };
        let n = panel.items.len() as isize;
        let mut at = panel.hovered.map_or(if by > 0 { -1 } else { n }, |h| h as isize);
        for _ in 0..n {
            at = (at + by).rem_euclid(n);
            let item = &panel.items[at as usize];
            if item.enabled && !item.header && !item.separator {
                panel.hovered = Some(at as usize);
                break;
            }
        }
        cx.notify();
    }
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let level = self.panels.len() - 1;
        match event.keystroke.key.as_str() {
            "escape" => {
                if level == 0 {
                    self.finish(None, window, cx);
                } else {
                    self.panels.truncate(level);
                    cx.notify();
                }
            }
            "down" => self.step(level, 1, cx),
            "up" => self.step(level, -1, cx),
            "left" if level > 0 => {
                self.panels.truncate(level);
                cx.notify();
            }
            "right" | "enter" | "space" => {
                if let Some(row) = self.panels[level].hovered {
                    let opens = !self.panels[level].items[row].children.is_empty();
                    if event.keystroke.key != "right" || opens {
                        self.activate(level, row, window, cx);
                    }
                }
            }
            _ => {}
        }
    }
    fn render_panel(&self, level: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.tokens;
        let c = &t.colors;
        let panel = &self.panels[level];
        let rows = panel.items.iter().enumerate().map(|(row, item)| {
            if item.separator {
                return div()
                    .h(px(SEPARATOR))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .child(div().h(px(1.)).w_full().bg(crate::kit::ink(c.text, 0.1)))
                    .into_any_element();
            }
            if item.header {
                return div()
                    .h(px(ROW))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .text_size(px(t.typography.body - 2.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(c.secondary))
                    .child(item.label.clone())
                    .into_any_element();
            }
            let lit = panel.hovered == Some(row) && item.enabled;
            let ink = if !item.enabled {
                c.muted
            } else if lit {
                c.selected_text
            } else {
                c.text
            };
            let shortcut = item.shortcut.as_deref().map(shortcut_label);
            div()
                .id(("menu-row", level * 10_000 + row))
                .h(px(ROW))
                .mx(px(INSET))
                .px(px(5.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .text_size(px(t.typography.body))
                .text_color(rgb(ink))
                .when(lit, |d| d.bg(rgb(c.accent)))
                .child(div().w(px(CHECK - 5.)).flex_none().when(item.checked, |d| {
                    d.child(crate::symbol::symbol(
                        "checkmark",
                        t.typography.body - 2.,
                        crate::symbol::Weight::Semibold,
                        ink,
                        window,
                    ))
                }))
                .child(div().flex_1().whitespace_nowrap().child(item.label.clone()))
                .children(shortcut.map(|s| {
                    div()
                        .pl(px(24.))
                        .text_color(rgb(if lit { c.selected_text } else { c.secondary }))
                        .child(s)
                }))
                .when(!item.children.is_empty(), |d| {
                    d.child(div().pl(px(12.)).child(crate::symbol::symbol(
                        "chevron.right",
                        t.typography.body - 3.,
                        crate::symbol::Weight::Semibold,
                        ink,
                        window,
                    )))
                })
                .on_mouse_move(cx.listener(move |this, _, window, cx| {
                    if this.panels.get(level).is_some_and(|p| p.hovered != Some(row))
                        || this.panels.len() > level + 1
                            && this.panels[level].hovered != Some(row)
                    {
                        this.hover(level, Some(row), window, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.activate(level, row, window, cx)))
                .into_any_element()
        });
        div()
            .id(("menu-panel", level))
            .absolute()
            .left(panel.origin.x)
            .top(panel.origin.y)
            .w(panel.size.width)
            .h(panel.size.height)
            .py(px(INSET))
            .rounded(px(t.radius.md + INSET / 2.))
            .child(crate::backdrop::glass_ground(t, self.under, t.radius.md + INSET / 2.))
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
                crate::backdrop::glass_rim(t),
            ])
            .font_family(".SystemUIFont")
            // A click inside a panel never reaches the closing backdrop.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }
}
impl Render for Tracking {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panels: Vec<AnyElement> = (0..self.panels.len())
            .map(|level| self.render_panel(level, window, cx))
            .collect();
        // Liquid Glass under each panel, as a macOS 26 menu has.
        let radius = self.tokens.radius.md + INSET / 2.;
        let regions: Vec<_> = self
            .panels
            .iter()
            .map(|p| crate::backdrop::Region {
                x: f32::from(p.origin.x),
                y: f32::from(p.origin.y),
                w: f32::from(p.size.width),
                h: f32::from(p.size.height),
                radius,
            })
            .collect();
        crate::backdrop::glass_regions(window, &self.tokens, &regions);
        div()
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.on_key(e, window, cx)))
            // Outside every panel: the menu closes unchosen.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.finish(None, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.finish(None, window, cx)),
            )
            .children(panels)
    }
}

/// The shell's menu entries as menu rows, each numbered in preorder, with
/// the entries in that order (an index's command).
pub fn from_entries(entries: &[crate::MenuEntry]) -> (Vec<MenuItem>, Vec<crate::MenuEntry>) {
    fn walk(
        entries: &[crate::MenuEntry],
        next: &mut usize,
        flat: &mut Vec<crate::MenuEntry>,
    ) -> Vec<MenuItem> {
        entries
            .iter()
            .map(|e| {
                let index = *next;
                *next += 1;
                flat.push(e.clone());
                let separator = e.label.is_empty() && e.command.is_empty() && e.children.is_empty();
                MenuItem {
                    label: e.label.clone(),
                    index,
                    enabled: e.enabled,
                    checked: e.checked,
                    header: e.header,
                    separator,
                    shortcut: e.shortcut.clone(),
                    children: walk(&e.children, next, flat),
                }
            })
            .collect()
    }
    let mut flat = Vec::new();
    let items = walk(entries, &mut 0, &mut flat);
    (items, flat)
}

#[cfg(test)]
mod tests {
    use super::shortcut_label;

    #[test]
    fn chords_read_as_windows_writes_them() {
        assert_eq!(shortcut_label("cmd-shift-s"), "Ctrl+Shift+S");
        assert_eq!(shortcut_label("CommandOrControl+Shift+C"), "Ctrl+Shift+C");
        assert_eq!(shortcut_label("CommandOrControl+,"), "Ctrl+,");
        assert_eq!(shortcut_label("Cmd+G"), "Ctrl+G");
        assert_eq!(shortcut_label("CommandOrControl+Alt+N"), "Ctrl+Alt+N");
        assert_eq!(shortcut_label("Ctrl++"), "Ctrl++");
        assert_eq!(shortcut_label("cmd-minus"), "Ctrl+-");
        assert_eq!(shortcut_label("Backspace"), "Backspace");
    }
}
