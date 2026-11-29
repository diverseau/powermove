//! Window ▸ Workspace's two sheets on Windows, laid out as macOS's
//! (`workspace_sheet`, `definition_sheet`): Save Workspace (a heading, one
//! sentence, a labelled name field) and Workspace Definition (a heading, a
//! monospaced editor and an error line), each over a separator and Cancel
//! and the accent default button, trailing.
use crate::native::Command;
use crate::text::{TextField, TextKind};
use gpui::{prelude::*, *};
use pm_design::Tokens;

/// What the sheet asks for.
enum Ask {
    /// A name for a copy of the workspace (`layout:save:{name}`); the
    /// placeholder is the name an empty field saves.
    Name { placeholder: String },
    /// The workspace's definition (`layout:define` with the text and the
    /// definition it started from).
    Definition { original: String },
}

struct WorkspaceSheet {
    tokens: Tokens,
    ask: Ask,
    field: Entity<TextField>,
    /// Why Apply was refused, over the buttons.
    error: String,
    end: crate::sheet::SheetEnd,
    sender: async_channel::Sender<Command>,
}

fn heading_h(t: &Tokens) -> f32 {
    (t.typography.heading * t.typography.dense_leading).ceil()
}
fn reading_h(t: &Tokens) -> f32 {
    (t.typography.reading * t.typography.reading_leading * 2.).ceil()
}
fn footer_h(t: &Tokens) -> f32 {
    t.metrics.control + t.metrics.inset * 2.
}

/// Save Workspace on `parent`: a name for a copy of `workspace`.
pub fn save(parent: &crate::native::NativeWindow, workspace: &str, sender: async_channel::Sender<Command>) {
    let t = crate::macos::tokens();
    let m = t.metrics;
    let pad = m.inset * 2.;
    let row = m.control + m.gap;
    let height = pad + heading_h(&t) + m.gap + reading_h(&t) + m.inset + row + pad + footer_h(&t);
    let placeholder = format!("{workspace} Copy");
    crate::sheet::view(parent, m.sheet_width, move |_| height, move |end, window, cx| {
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Form, "Workspace Name", "", t.clone(), window, cx);
            field.set_placeholder(&placeholder);
            field.set_fill(true);
            field.begin_editing(cx);
            field
        });
        WorkspaceSheet {
            tokens: t,
            ask: Ask::Name { placeholder },
            field,
            error: String::new(),
            end,
            sender,
        }
    });
}

/// Edit Workspace JSON… on `parent`: the active workspace's definition.
pub fn define(parent: &crate::native::NativeWindow, json: &str, sender: async_channel::Sender<Command>) {
    let t = crate::macos::tokens();
    let m = t.metrics;
    let pad = m.inset * 2.;
    let height = pad + heading_h(&t) + m.gap + m.palette_height + m.gap + reading_h(&t) + footer_h(&t);
    let original = json.to_owned();
    crate::sheet::view(parent, m.sheet_width_wide, move |_| height, move |end, window, cx| {
        let field = cx.new(|cx| {
            let mut field =
                TextField::new(TextKind::Multiline, "Workspace definition", &original, t.clone(), window, cx);
            field.code_editor(pm_design::MONO_FONT);
            field.begin_editing(cx);
            field
        });
        WorkspaceSheet {
            tokens: t,
            ask: Ask::Definition { original },
            field,
            error: String::new(),
            end,
            sender,
        }
    });
}

impl WorkspaceSheet {
    fn text(&self, cx: &App) -> String {
        let field = self.field.read(cx);
        if field.is_editing() { field.editing_text() } else { field.value().to_owned() }
    }
    fn send(&self, name: String, args: Vec<serde_json::Value>) {
        let _ = self.sender.try_send(Command { name, args, token: None });
    }
    /// Save or Apply: Apply ends the sheet only when its text is a usable
    /// definition (else the reason shows, and nothing changes).
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        match &self.ask {
            Ask::Name { placeholder } => {
                let name = if text.trim().is_empty() { placeholder.clone() } else { text };
                self.send(format!("layout:save:{name}"), vec![]);
            }
            Ask::Definition { original } => {
                if let Err(why) = crate::workspace::check_definition(&text) {
                    self.error = why;
                    cx.notify();
                    return;
                }
                self.send("layout:define".into(), vec![text.into(), original.clone().into()]);
            }
        }
        self.end.end();
        window.remove_window();
    }
    fn cancel(&mut self, window: &mut Window) {
        self.end.end();
        window.remove_window();
    }
    fn button(&self, label: &'static str, default: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let t = &self.tokens;
        let c = &t.colors;
        div()
            .id(label)
            .w(px(t.metrics.control * 3.))
            .h(px(t.metrics.control))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t.metrics.control_radius))
            .text_size(px(t.typography.body))
            .when(default, |d| d.bg(rgb(c.accent)).text_color(rgb(c.selected_text)))
            .when(!default, |d| d.bg(crate::kit::ink(c.text, 0.1)).text_color(rgb(c.text)))
            .hover_style(|s| s.opacity(0.92))
            .active_style(|s| s.opacity(0.8))
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                if default {
                    this.confirm(window, cx);
                } else {
                    this.cancel(window);
                }
            }))
    }
}

impl Render for WorkspaceSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.tokens.clone();
        let (m, ty, c) = (t.metrics, t.typography, &t.colors);
        let pad = m.inset * 2.;
        let (title, confirm) = match self.ask {
            Ask::Name { .. } => ("Save Workspace", "Save"),
            Ask::Definition { .. } => ("Workspace Definition", "Apply"),
        };
        let body = match self.ask {
            Ask::Name { .. } => div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .mt(px(m.gap))
                        .h(px(reading_h(&t)))
                        .text_size(px(ty.reading))
                        .text_color(rgb(c.secondary))
                        .child("Saved workspaces are available in every project from Window ▸ Workspace."),
                )
                .child(
                    div()
                        .mt(px(m.inset))
                        .h(px(m.control + m.gap))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .w(relative(1. / 3.))
                                .text_size(px(ty.reading))
                                .text_color(rgb(c.secondary))
                                .child("Name"),
                        )
                        .child(div().w(relative(2. / 3.)).h(px(m.control)).child(self.field.clone())),
                ),
            Ask::Definition { .. } => div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .mt(px(m.gap))
                        .h(px(m.palette_height))
                        .rounded(px(m.control_radius))
                        .overflow_hidden()
                        .bg(rgb(c.field))
                        .child(self.field.clone()),
                )
                .child(
                    div()
                        .mt(px(m.gap))
                        .h(px(reading_h(&t)))
                        .text_size(px(ty.reading))
                        .text_color(rgb(c.danger))
                        .child(self.error.clone()),
                ),
        };
        let definition = matches!(self.ask, Ask::Definition { .. });
        // The window takes the sheet's laid-out height: a dialog's frame
        // can leave the height it opened at short.
        let measure = canvas(
            |bounds, window, _| {
                let height = f32::from(bounds.size.height).ceil();
                let shown = window.viewport_size();
                if (f32::from(shown.height) - height).abs() > 0.5 {
                    window.resize(size(shown.width, px(height)));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let column = div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .flex()
            .flex_col()
            .text_color(rgb(c.text))
            .font_family(pm_design::TEXT_FONT)
            // Return saves a name; in the editor Return types a newline and
            // Ctrl+Return applies. Escape cancels.
            .capture_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                let k = &e.keystroke;
                match k.key.as_str() {
                    "escape" => this.cancel(window),
                    "enter" if !definition || k.modifiers.control => this.confirm(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .px(px(pad))
                    .pt(px(pad))
                    .child(
                        div()
                            .h(px(heading_h(&t)))
                            .text_size(px(ty.heading))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(body),
            )
            .child(div().h(px(m.border)).w_full().bg(rgb(c.separator)))
            .child(
                div()
                    .h(px(footer_h(&t)))
                    .px(px(pad))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(m.inset))
                    .child(self.button("Cancel", false, cx))
                    .child(self.button(confirm, true, cx)),
            )
            .child(measure);
        div().size_full().bg(crate::backdrop::glass_fill(&t)).child(column)
    }
}
