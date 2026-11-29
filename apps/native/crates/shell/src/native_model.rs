//! The shell's platform-free command, menu and panel-geometry types, shared
//! by the macOS host (`native.rs`) and the Windows one (`windows/native.rs`).

/// A row of the composition flowchart.
#[derive(Clone, Debug)]
pub enum FlowchartRow {
    Heading(String),
    Empty(String),
    Composition {
        id: String,
        name: String,
        current: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Command {
    pub name: String,
    pub args: Vec<serde_json::Value>,
    pub token: Option<u64>,
}
/// A context-menu row. An empty label is a separator.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuEntry {
    pub label: String,
    pub command: String,
    /// Shows a checkmark (current state, e.g. the panel's dock).
    pub checked: bool,
    pub enabled: bool,
    pub children: Vec<MenuEntry>,
    /// A section's title (the keyframe menu's "Keyframe"): no action.
    pub header: bool,
    /// The key the menu bar shows for the row's command (`menu::chord_for`).
    pub shortcut: Option<String>,
}
impl MenuEntry {
    pub fn item(label: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            command: command.into(),
            checked: false,
            enabled: true,
            children: vec![],
            header: false,
            shortcut: None,
        }
    }
    /// A section's title row.
    pub fn header(label: impl Into<String>) -> Self {
        Self {
            header: true,
            enabled: false,
            ..Self::item(label, "")
        }
    }
    pub fn submenu(label: impl Into<String>, children: Vec<MenuEntry>) -> Self {
        Self {
            enabled: !children.is_empty(),
            children,
            ..Self::item(label, "")
        }
    }
    pub fn separator() -> Self {
        Self::default()
    }
    pub fn checked(mut self, on: bool) -> Self {
        self.checked = on;
        self
    }
}
/// Snapshot of an editor window's shell state for menus, toolbar and palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuState {
    /// Window ▸ Panels: id and title.
    pub panels: Vec<(String, String)>,
    /// Active composition layers offered by the command palette (shared:
    /// equal lists compare by pointer, every frame).
    pub palette_layers: crate::integration::Names,
    pub palette_effects: crate::integration::Names,
    pub open: Vec<String>,
    /// Window ▸ Workspace: id, name, built-in (built-ins first).
    pub workspaces: Vec<(String, String, bool)>,
    pub workspace: String,
    pub sidebar: bool,
    pub inspector: bool,
    pub tool: String,
    /// Commands that cannot run now: menu rows dim, the palette omits them.
    pub disabled: std::collections::BTreeSet<String>,
    /// Local workspace history (undo, redo) while the shell owns focus.
    pub workspace_history: [bool; 2],
    /// Why Add Default Transition is disabled at the current cut.
    pub transition_refusal: Option<String>,
    /// Toggles that are on: their menu rows carry a checkmark.
    pub checked: std::collections::BTreeSet<String>,
    /// Recent projects (library id, name), newest first: the project
    /// name's menu lists them.
    pub recent: Vec<(String, String)>,
}
#[derive(Clone, Default)]
pub(crate) struct NativePanelGeometry {
    pub bodies: Vec<(String, crate::layout::Rect)>,
    pub clips: Vec<(String, crate::layout::Rect)>,
    pub fades: Vec<(String, [f64; 2])>,
}
/// The export activity shown in the toolbar. An absent activity means idle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExportActivity {
    pub percent: Option<u8>,
    pub count: usize,
}

impl ExportActivity {
    pub(crate) fn title(self) -> String {
        match (self.percent, self.count) {
            (Some(percent), _) => format!("Exporting {percent}%"),
            (None, count) if count > 1 => format!("Exporting ({count})…"),
            (None, _) => "Exporting…".into(),
        }
    }

    pub(crate) fn tooltip(self) -> String {
        let progress = match self.percent {
            Some(percent) => format!("Exporting · {percent}%"),
            None => "Exporting…".into(),
        };
        let count = if self.count > 1 {
            format!(" · {} exports", self.count)
        } else {
            String::new()
        };
        format!("{progress}{count} — Click to view Export")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtensionToolbarMod {
    pub target: String,
    pub hidden: Option<bool>,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub tooltip: Option<String>,
    pub badge: Option<String>,
    pub order: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionAddMenuItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub section: Option<String>,
    pub tooltip: Option<String>,
    pub command: String,
}

/// Layer 1: a window toolbar item contributed by a v4 extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionToolbarItem {
    pub id: String,
    pub label: String,
    pub icon: Option<String>,
    pub tooltip: String,
    pub active: bool,
    pub badge: Option<String>,
    pub command: String,
    pub zone: String,
    pub order: i32,
    pub variant: String,
    pub disabled: bool,
    pub menu: Vec<ExtensionMenuItem>,
}

/// Layer 1: a macOS menu bar item contributed by a v4 extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionMenuItem {
    pub separator: bool,
    pub label: String,
    pub icon: Option<String>,
    pub key: Option<String>,
    pub checked: bool,
    pub disabled: bool,
    pub command: Option<String>,
    pub submenu: Vec<ExtensionMenuItem>,
}

/// Layer 1: a group of menu items targeting a top-level macOS menu name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionMenuSection {
    pub menu_name: String,
    pub items: Vec<ExtensionMenuItem>,
}

/// Status for the co-editing chip, project tab and Agent tooltip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentStatus {
    pub working: bool,
    pub attention: bool,
    pub unread: bool,
    pub failed: bool,
    /// `m:ss` of the run in view, for the tooltip.
    pub elapsed: Option<String>,
    pub background: usize,
    pub progress: Option<String>,
    pub additional_runs: usize,
    pub paused: bool,
    pub held: bool,
    pub undo_document: Option<u64>,
    pub undo_available: bool,
    pub undo_feedback: Option<&'static str>,
}

impl AgentStatus {
    pub const UNDOING: &'static str = "Undoing…";
    pub const UNDONE: &'static str = "Undone";
    pub fn tooltip(&self) -> String {
        if self.attention {
            "Agent needs your answer".into()
        } else if self.failed {
            "Agent run failed".into()
        } else if self.unread {
            "Agent finished · unread reply".into()
        } else if self.working {
            match &self.elapsed {
                Some(e) => format!("Agent is working · {e}"),
                None => "Agent is working".into(),
            }
        } else {
            "Ask the Agent".into()
        }
    }
}

/// The toolbar's task pill (v1's TaskPill, which showed imports): a ring
/// filling with the share done and its percentage, a turning arc while the
/// share is unknown, a check and "Done" once it ends; its menu says what
/// runs and offers Cancel.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TaskStatus {
    /// "Importing 3 of 12"; empty: no task, the pill hides.
    pub title: String,
    /// The file being read.
    pub detail: String,
    /// The share done (0 to 1), when known.
    pub progress: Option<f32>,
    pub finished: bool,
    /// The Cancel row's label and command, while it can be cancelled.
    pub cancel: Option<(String, String)>,
}

impl TaskStatus {
    /// The pill's own text: the share done, or "Done".
    pub fn pill(&self) -> String {
        if self.finished {
            "Done".into()
        } else {
            self.progress
                .map(|p| format!("{}%", (p.clamp(0., 1.) * 100.).round() as u32))
                .unwrap_or_default()
        }
    }
    /// What VoiceOver and the tooltip say.
    pub fn spoken(&self) -> String {
        if self.finished {
            return "Tasks finished".into();
        }
        match self.progress {
            Some(_) => format!("{}, {}", self.title, self.pill()),
            None => self.title.clone(),
        }
    }
}

/// Toolbar subtitle for a document: `Saving…` while a save runs, else
/// `Edited` when there are unsaved changes, else nothing.
pub fn document_subtitle(edited: bool, saving: bool) -> &'static str {
    if saving {
        "Saving…"
    } else if edited {
        "Edited"
    } else {
        ""
    }
}

/// The Shape tool's variants: id, menu label, symbol.
pub const SHAPES: [(&str, &str, &str); 5] = [
    ("rect", "Rectangle", "square"),
    ("rounded", "Rounded Rectangle", "app"),
    ("ellipse", "Ellipse", "circle"),
    ("polygon", "Polygon", "hexagon"),
    ("star", "Star", "star"),
];

/// The toolbar's Add menu, as v1's "+" beside the tools: media, then the
/// layers that are made by a command, not drawn with a tool. An empty row
/// is a separator.
pub const ADD: [(&str, &str); 6] = [
    ("import", "Import Media…"),
    ("", ""),
    ("newSolid", "New Solid"),
    ("newCamera", "New Camera"),
    ("newAdjustment", "New Adjustment Layer"),
    ("newNull", "New Null Object"),
];

/// Additional rows shown in the toolbar's `+` menu when 3D mode is active
/// (Blender-style lights + the Shift+A 3D Add menu).
pub const ADD_3D: [(&str, &str); 7] = [
    ("", ""),
    ("new3d:point", "Point Light"),
    ("new3d:sun", "Sun Light"),
    ("new3d:spot", "Spot Light"),
    ("new3d:area", "Area Light"),
    ("", ""),
    ("studio.addMenu", "Add 3D Object… (⇧A)"),
];

/// The project name's menu in the bar (one project per window): Home, Open,
/// New Project, a new window, Recent (names only, the one shown left out),
/// Rename, Show in Finder and Close Project, which closes to Home.
pub fn project_menu_entries(current: &str, recent: &[(String, String)]) -> Vec<MenuEntry> {
    let mut items = vec![
        MenuEntry::item("Home", "projects"),
        MenuEntry::item("Open…", "open"),
        MenuEntry::item("New Project", "newProject"),
        MenuEntry::item("New Window", "newWindow"),
    ];
    let others: Vec<&(String, String)> = recent
        .iter()
        .filter(|(_, name)| name != current)
        .take(PROJECT_MENU_RECENT)
        .collect();
    if !others.is_empty() {
        items.push(MenuEntry::separator());
        items.push(MenuEntry {
            enabled: false,
            ..MenuEntry::item("Recent", "")
        });
        for (id, name) in others {
            items.push(MenuEntry::item(
                name.clone(),
                format!("openRecentProject:{id}"),
            ));
        }
    }
    items.extend([
        MenuEntry::separator(),
        MenuEntry::item("Rename Project…", "renameProject"),
        MenuEntry::item(if cfg!(windows) { "Show in File Explorer" } else { "Show in Finder" }, "revealProject"),
        MenuEntry::separator(),
        MenuEntry::item("Close Project", "closeProject"),
    ]);
    items
}

/// A command the shell carries out inside the key press that asked for it
/// (see `Host::effects`): the command palette, so typing straight after its
/// shortcut is never lost.
pub fn opens_in_place(command: &str) -> bool {
    command == "palette"
}

/// The highest zoom whose layer stays inside Metal's largest drawable.
pub fn zoom_limit(dimensions: [f64; 2], backing: f64) -> f64 {
    8192. / dimensions[0].max(dimensions[1]) / backing
}
/// How many recent projects the name's menu lists.
pub const PROJECT_MENU_RECENT: usize = 5;
