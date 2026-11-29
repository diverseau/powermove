//! The menu bar on Windows: macOS's menus (`crate::menu::menus`), drawn as
//! a menu that cascades from the toolbar. A lone Alt press or F10 opens it,
//! as either shows a Windows menu bar; the rows dim, check and rename as
//! `validateMenuItem` has them on macOS, and the submenus AppKit fills as
//! they open (Panels, Workspace, Open Recent) are filled from the window's
//! `MenuState`. AppKit's own roles become their Windows actions; those
//! Windows has no counterpart for (Services, Hide, Spelling, Writing Tools,
//! the tab overview) are left out.
use crate::menu::{self, Item};
use crate::native::{MenuState, NativeWindow};
use crate::popup_menu::{Anchor, MenuItem};
use gpui::{AnyWindowHandle, App};
use serde_json::Value;
use std::{cell::Cell, rc::Rc};

/// What a row does when chosen.
#[derive(Clone, Debug)]
enum Action {
    /// A menu bar command with its arguments (`act:`).
    Command(String, Vec<Value>),
    /// A row built as its menu opens, by its command alone (`actNamed:`).
    Named(String),
    Quit,
    Minimize,
    Zoom,
    FullScreen,
    About,
    Emoji,
    /// A title or a submenu's row: opens, does nothing itself.
    Open,
}

/// A row before it is numbered.
struct Node {
    label: String,
    action: Action,
    enabled: bool,
    checked: bool,
    shortcut: Option<String>,
    children: Vec<Node>,
}
impl Node {
    fn separator() -> Self {
        Self::new("", Action::Open)
    }
    fn new(label: impl Into<String>, action: Action) -> Self {
        Self {
            label: label.into(),
            action,
            enabled: true,
            checked: false,
            shortcut: None,
            children: vec![],
        }
    }
    fn is_separator(&self) -> bool {
        self.label.is_empty()
    }
}

/// Menus whose rows dim when their command cannot run now (macOS's
/// `STATEFUL_MENUS`, with the display-only menus).
const STATEFUL_MENUS: [&str; 4] = ["Edit", "Composition", "Playback", "View"];

/// What Windows does for an AppKit role, `None` for a role it has no
/// counterpart for, with the key Windows shows for it.
fn role(role: &str) -> Option<(Action, Option<&'static str>)> {
    Some(match role {
        "orderFrontStandardAboutPanel:" => (Action::About, None),
        menu::QUIT_ACTION => (Action::Quit, Some("ctrl-q")),
        "performMiniaturize:" => (Action::Minimize, None),
        "performZoom:" => (Action::Zoom, None),
        "toggleFullScreen:" => (Action::FullScreen, Some("f11")),
        "orderFrontCharacterPalette:" => (Action::Emoji, Some("win-.")),
        _ => return None,
    })
}

/// A menu bar chord (`Command+Shift+S`, `cmd+shift+s`) as the menu's
/// `cmd-shift-s`.
fn chord(chord: &str) -> Option<String> {
    if chord.is_empty() {
        return None;
    }
    // A literal plus is a trailing `+` (`cmd+shift++`).
    let (body, plus) = match chord.strip_suffix("++") {
        Some(b) => (b, true),
        None => (chord, false),
    };
    let mut parts: Vec<String> = vec![];
    let mut key = String::new();
    for part in body.split('+') {
        match part.to_ascii_lowercase().as_str() {
            "commandorcontrol" | "command" | "cmd" => parts.push("cmd".into()),
            "control" | "ctrl" => parts.push("ctrl".into()),
            "alt" | "option" | "opt" => parts.push("alt".into()),
            "shift" => parts.push("shift".into()),
            k => key = k.to_owned(),
        }
    }
    if plus {
        key = "+".into();
    }
    // The menu writes a minus key by name: `-` separates its parts.
    if key == "-" {
        key = "minus".into();
    }
    parts.push(key);
    Some(parts.join("-"))
}

/// The rows of `items` (a menu titled `title`), dimmed, checked and named
/// for `state`. A menu's rows open their submenus; a submenu's rows never
/// do (New ▸ 3D's rows are `new3d` with arguments).
fn rows(title: &str, items: Vec<Item>, state: &MenuState, sheet: bool, top: bool) -> Vec<Node> {
    let stateful = STATEFUL_MENUS.contains(&title) || menu::DISPLAY_ONLY.contains(&title);
    let mut out = vec![];
    for item in items {
        if item.label.is_empty() {
            out.push(Node::separator());
            continue;
        }
        if let Some(r) = item.role {
            let Some((action, key)) = role(r) else {
                continue;
            };
            let mut node = Node::new(item.label.clone(), action);
            node.shortcut = key.map(str::to_owned).or_else(|| chord(&item.chord));
            // A sheet holds the window's own commands (HIG).
            node.enabled = !sheet || matches!(node.action, Action::Quit | Action::About);
            out.push(node);
            continue;
        }
        let name = item.command.as_str();
        let mut node = Node::new(
            item.label.clone(),
            Action::Command(item.command.clone(), item.args.clone()),
        );
        node.shortcut = chord(&item.chord);
        if let Some(children) = top.then(|| submenu(name, state, sheet)).flatten() {
            node.action = Action::Open;
            node.shortcut = None;
            node.enabled = children.iter().any(|c| !c.is_separator() && c.enabled);
            node.children = children;
            out.push(node);
            continue;
        }
        // HIG: toggles read as the action they perform.
        match name {
            "toggleSidebar" => {
                node.label = if state.sidebar { "Hide Sidebar" } else { "Show Sidebar" }.into()
            }
            "toggleInspector" => {
                node.label = if state.inspector { "Hide Inspector" } else { "Show Inspector" }.into()
            }
            n if n.starts_with("tool") => node.checked = n == state.tool,
            n => node.checked = state.checked.contains(n),
        }
        let history = ["contextUndo", "contextRedo"].iter().position(|&n| n == name);
        let workspace = history.is_some_and(|i| !sheet && state.workspace_history[i]);
        if let Some(index) = history {
            node.label = if sheet {
                ["Undo", "Redo"][index].to_owned()
            } else if workspace {
                format!("{} Move Panel", ["Undo", "Redo"][index])
            } else {
                crate::native::history_title(index)
            };
        }
        let beside = !sheet || menu::runs_beside_sheet(name, false);
        node.enabled = beside && (workspace || !(stateful && state.disabled.contains(name)));
        out.push(node);
    }
    out
}

/// The rows of the submenu a menu bar row named `name` opens, `None` for a
/// plain row.
fn submenu(name: &str, state: &MenuState, sheet: bool) -> Option<Vec<Node>> {
    let named = |label: &str, command: String| {
        let mut node = Node::new(label, Action::Named(command.clone()));
        node.enabled = !sheet || menu::runs_beside_sheet(&command, false);
        node
    };
    let fixed = |title: &str, items: Vec<Item>| rows(title, items, state, sheet, false);
    Some(match name {
        "tools" => fixed("tools", menu::tools()),
        "timelineTools" => fixed("timelineTools", menu::timeline_tools()),
        "newFile" => fixed("newFile", menu::new_file()),
        "newLayers" => fixed("newLayers", menu::new_layers()),
        "new3d" => fixed("new3d", menu::new3d()),
        "view3d" => fixed("view3d", menu::view3d()),
        "panels" => state
            .panels
            .iter()
            .map(|(id, title)| Node {
                checked: state.open.contains(id),
                ..named(title, format!("panel:toggle:{id}"))
            })
            .collect(),
        "openRecent" => state
            .recent
            .iter()
            .map(|(id, title)| named(title, format!("openRecentProject:{id}")))
            .collect(),
        "workspaces" => {
            // Built-ins, then saved workspaces (the current one checked),
            // then Save, Edit, Delete and Reset (`workspace_menu`).
            let mut items = vec![];
            let mut builtin = true;
            for (id, title, b) in &state.workspaces {
                if builtin && !b {
                    items.push(Node::separator());
                }
                builtin = *b;
                items.push(Node {
                    checked: *id == state.workspace,
                    ..named(title, format!("workspace:{id}"))
                });
            }
            items.push(Node::separator());
            items.push(named("Save Workspace…", "layout:save".into()));
            items.push(named("Edit Workspace JSON…", "layout:edit".into()));
            let saved: Vec<Node> = state
                .workspaces
                .iter()
                .filter(|w| !w.2)
                .map(|(id, title, _)| named(title, format!("layout:delete:{id}")))
                .collect();
            let mut delete = Node::new("Delete Workspace", Action::Open);
            delete.enabled = !saved.is_empty() && !sheet;
            delete.children = saved;
            items.push(delete);
            items.push(named("Reset Workspace", "layout:reset".into()));
            items
        }
        _ => return None,
    })
}

/// Drops separators a left-out row leaves leading, trailing or doubled.
fn tidy(nodes: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = vec![];
    for mut node in nodes {
        if node.is_separator() && out.last().is_none_or(Node::is_separator) {
            continue;
        }
        node.children = tidy(std::mem::take(&mut node.children));
        out.push(node);
    }
    while out.last().is_some_and(Node::is_separator) {
        out.pop();
    }
    out
}

/// The menus as the bar's rows: one per title, cascading.
fn bar(state: &MenuState, sheet: bool) -> Vec<Node> {
    menu::menus()
        .into_iter()
        .map(|(title, items)| {
            let mut node = Node::new(title, Action::Open);
            node.children = tidy(rows(title, items, state, sheet, true));
            node
        })
        .collect()
}

/// Numbers `nodes` in preorder, as the menu answers, with each row's action.
fn number(nodes: Vec<Node>, next: &mut usize, actions: &mut Vec<Action>) -> Vec<MenuItem> {
    nodes
        .into_iter()
        .map(|node| {
            let index = *next;
            *next += 1;
            actions.push(node.action);
            let separator = node.label.is_empty();
            MenuItem {
                label: node.label,
                index,
                enabled: node.enabled,
                checked: node.checked,
                header: false,
                separator,
                shortcut: node.shortcut,
                children: number(node.children, next, actions),
            }
        })
        .collect()
}

thread_local! {
    /// Alt went down alone and nothing has been pressed since: its release
    /// opens the menu bar.
    static ALT_ALONE: Cell<bool> = const { Cell::new(false) };
}
/// The keys held changed to `alt`, `others` (any other modifier held);
/// true when that is a lone Alt released, which opens the menu bar.
pub fn modifiers_changed(alt: bool, others: bool) -> bool {
    ALT_ALONE.with(|a| {
        if alt && !others {
            a.set(true);
            false
        } else {
            let opens = a.get() && !alt && !others;
            a.set(false);
            opens
        }
    })
}
/// A key went down: an Alt held with it was a chord, not the menu bar's.
pub fn key_pressed() {
    ALT_ALONE.with(|a| a.set(false));
}

/// Opens the menu bar over `parent` (the editor window `native`) at
/// `anchor`, its rows as `state` has them; a sheet on the window dims what
/// it holds. A command goes to `send`.
pub fn open(
    parent: AnyWindowHandle,
    native: Rc<NativeWindow>,
    anchor: Anchor,
    state: &MenuState,
    send: Rc<dyn Fn(&str, Vec<Value>)>,
) {
    if crate::popup_menu::is_open() {
        return;
    }
    let sheet = crate::sheet::attached(&native);
    let mut actions = vec![];
    let items = number(bar(state, sheet), &mut 0, &mut actions);
    crate::popup_menu::show(parent, items, anchor, move |chosen, cx| {
        let Some(action) = chosen.and_then(|i| actions.get(i)).cloned() else {
            return;
        };
        act(parent, &native, action, &*send, cx);
    });
}

fn act(
    parent: AnyWindowHandle,
    native: &NativeWindow,
    action: Action,
    send: &dyn Fn(&str, Vec<Value>),
    cx: &mut App,
) {
    let window = |cx: &mut App, f: fn(&mut gpui::Window)| {
        let _ = parent.update(cx, |_, window, _| f(window));
    };
    match action {
        Action::Command(name, args) => {
            crate::telemetry::command(&name, pm_telemetry::Via::Menu);
            send(&name, args);
        }
        Action::Named(name) => {
            crate::telemetry::command(&name, pm_telemetry::Via::Menu);
            send(&name, vec![]);
        }
        Action::Quit => crate::native::quit(),
        Action::Minimize => window(cx, |w| w.minimize_window()),
        Action::Zoom => window(cx, |w| w.zoom_window()),
        Action::FullScreen => window(cx, |w| w.toggle_fullscreen()),
        Action::About => about(native),
        Action::Emoji => emoji_panel(),
        Action::Open => {}
    }
}

/// About Powermove: the app's name and version, as AppKit's standard panel
/// shows them.
fn about(native: &NativeWindow) {
    let answer = crate::sheet::alert(
        native,
        crate::sheet::AlertSpec {
            message: "Powermove".into(),
            informative: format!("Version {}", env!("CARGO_PKG_VERSION")),
            buttons: vec![crate::sheet::AlertButton {
                label: "OK".into(),
                default: true,
                escape: true,
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    drop(answer);
}

/// Windows' emoji panel (Win+.), macOS's Character Viewer.
fn emoji_panel() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_LWIN,
        VK_OEM_PERIOD,
    };
    let key = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(VK_LWIN, false),
        key(VK_OEM_PERIOD, false),
        key(VK_OEM_PERIOD, true),
        key(VK_LWIN, true),
    ];
    // SAFETY: a valid array of keyboard inputs, its length and element size.
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_read_as_the_menus_parts() {
        assert_eq!(chord("Command+Shift+S").as_deref(), Some("cmd-shift-s"));
        assert_eq!(chord("cmd+shift++").as_deref(), Some("cmd-shift-+"));
        assert_eq!(chord("cmd+-").as_deref(), Some("cmd-minus"));
        assert_eq!(chord("`").as_deref(), Some("`"));
        assert_eq!(chord(""), None);
    }

    #[test]
    fn left_out_roles_leave_no_stray_separators() {
        let bar = bar(&MenuState::default(), false);
        for title in &bar {
            let rows = &title.children;
            assert!(!rows.first().is_some_and(Node::is_separator), "{}", title.label);
            assert!(!rows.last().is_some_and(Node::is_separator), "{}", title.label);
            assert!(
                !rows.windows(2).any(|w| w[0].is_separator() && w[1].is_separator()),
                "{}",
                title.label
            );
        }
        let app = &bar[0].children;
        assert!(app.iter().all(|r| r.label != "Services" && r.label != "Hide Powermove"));
        assert!(matches!(app.last().unwrap().action, Action::Quit));
    }

    #[test]
    fn a_lone_alt_opens_the_bar_and_a_chord_does_not() {
        assert!(!modifiers_changed(true, false));
        assert!(modifiers_changed(false, false));
        assert!(!modifiers_changed(true, false));
        key_pressed();
        assert!(!modifiers_changed(false, false));
        assert!(!modifiers_changed(true, false));
        assert!(!modifiers_changed(true, true));
        assert!(!modifiers_changed(false, false));
    }
}
