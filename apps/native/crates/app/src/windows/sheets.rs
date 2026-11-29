//! App surfaces' sheets on Windows, in the Settings anatomy of macOS's
//! AppKit sheets (`sheet_layout`): a title, then cards of rows on one text
//! column, each row its title over its notes with its control at the
//! trailing edge, and the buttons at the trailing edge under the form.
//! [`Sheet`] gathers a sheet as `sheet_layout::native::Sheet` does; it is
//! drawn in GPUI on a [`pm_shell::sheet::view`] sheet. As on macOS,
//! controls only send their stable ids; the caller reads values and
//! validates on its own turn.
use crate::dialogs::{NativePiece, Surface, sheet_layout::SheetLayout};
use crate::platform::NSWindow;
use gpui::{prelude::*, *};
use pm_design::Tokens;
use pm_shell::kit::ink;
use pm_shell::text::{TextEvent, TextField, TextKind};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

/// A row's trailing control.
#[derive(Clone)]
enum Control {
    Text { secure: bool, placeholder: Option<String> },
    Number { unit: String },
    /// A size's two number fields and their `×`.
    Pair { ids: [String; 2], unit: String },
    Popup(Vec<String>),
    Toggle,
    Swatch,
    /// A label showing the row's value (`OpenSheet::set_text` rewrites it).
    Value,
}

#[derive(Clone)]
struct Note {
    /// The field whose description it is (`OpenSheet::describe`).
    key: Option<String>,
    text: String,
    color: u32,
}

#[derive(Clone)]
enum Item {
    /// Text on the text column outside the cards: the title, a heading, a
    /// line of introduction or warning.
    Line { note: Note, size: f32, medium: bool },
    Row { id: String, label: String, control: Control, notes: Vec<Note> },
    /// A multi-line editor, a card of its own, `lines` high.
    Editor { id: String, lines: usize },
}

#[derive(Clone)]
struct SheetButton {
    id: String,
    label: String,
    default: bool,
    cancel: bool,
}

/// A sheet gathered as the caller names its rows, laid out when shown.
/// Control keys are stable field/action ids, never translated labels.
pub struct Sheet {
    title: String,
    tokens: Tokens,
    pub layout: SheetLayout,
    items: Vec<Item>,
    buttons: Vec<SheetButton>,
    order: Vec<String>,
    leading: Option<String>,
    form: Form,
}

impl Sheet {
    pub fn new(title: &str, tokens: &Tokens, wide: bool) -> Self {
        Self {
            title: title.into(),
            tokens: tokens.clone(),
            layout: SheetLayout::resolve(tokens, wide),
            items: vec![],
            buttons: vec![],
            order: vec![],
            leading: None,
            form: Form::default(),
        }
    }
    fn keyed_line(&mut self, key: Option<String>, text: &str, size: f64, rgb: u32) {
        self.items.push(Item::Line {
            note: Note { key, text: text.into(), color: rgb },
            size: size as f32,
            medium: false,
        });
    }
    /// A line on the text column, outside the cards.
    pub fn line(&mut self, text: &str, size: f64, rgb: u32) {
        self.keyed_line(None, text, size, rgb);
    }
    /// A quiet heading over the card of rows that follows it.
    pub fn heading(&mut self, text: &str) {
        let (size, rgb) = (self.tokens.typography.label, self.tokens.colors.secondary);
        self.items.push(Item::Line {
            note: Note { key: None, text: text.into(), color: rgb },
            size,
            medium: true,
        });
    }
    fn keyed_note(&mut self, key: Option<String>, text: &str, rgb: u32) {
        let note = Note { key, text: text.into(), color: rgb };
        match self.items.last_mut() {
            Some(Item::Row { notes, .. }) => notes.push(note),
            _ => {
                let size = self.tokens.typography.label as f64;
                self.keyed_line(note.key, &note.text, size, rgb)
            }
        }
    }
    /// A note under the last row's title: its description, or what is
    /// wrong with its value.
    pub fn note(&mut self, text: &str, _reserve: &str, rgb: u32) {
        self.keyed_note(None, text, rgb);
    }
    fn row(&mut self, id: &str, label: &str, control: Control, enabled: bool) {
        if !enabled {
            self.form.disabled.insert(id.into());
        }
        self.items.push(Item::Row { id: id.into(), label: label.into(), control, notes: vec![] });
    }
    pub fn text(&mut self, id: &str, label: &str, value: &str, secure: bool, enabled: bool) {
        self.form.values.insert(id.into(), value.into());
        self.row(id, label, Control::Text { secure, placeholder: None }, enabled);
    }
    /// The last text field's placeholder.
    pub fn placeholder(&mut self, text: &str) {
        if let Some(Item::Row { control: Control::Text { placeholder, .. }, .. }) = self.items.last_mut() {
            *placeholder = Some(text.into());
        }
    }
    pub fn editor(&mut self, id: &str, _label: &str, value: &str, lines: usize) {
        self.form.values.insert(id.into(), value.into());
        self.items.push(Item::Editor { id: id.into(), lines });
    }
    pub fn number(&mut self, id: &str, label: &str, value: &str, unit: &str, enabled: bool) {
        self.form.values.insert(id.into(), value.into());
        self.row(id, label, Control::Number { unit: unit.into() }, enabled);
    }
    pub fn pair(&mut self, label: &str, fields: [(&str, &str, &str); 2], unit: &str, enabled: bool) {
        for (id, _, value) in fields {
            self.form.values.insert(id.into(), value.into());
            if !enabled {
                self.form.disabled.insert(id.into());
            }
        }
        let ids = [fields[0].0.to_owned(), fields[1].0.to_owned()];
        self.row(&ids[0].clone(), label, Control::Pair { ids, unit: unit.into() }, enabled);
    }
    pub fn popup(&mut self, id: &str, label: &str, items: &[String], selected: usize, enabled: bool) {
        self.form.selected.insert(id.into(), selected);
        self.row(id, label, Control::Popup(items.to_vec()), enabled);
    }
    pub fn toggle(&mut self, id: &str, label: &str, on: bool, enabled: bool) {
        self.form.values.insert(id.into(), on.to_string());
        self.row(id, label, Control::Toggle, enabled);
    }
    pub fn swatch(&mut self, id: &str, label: &str, rgb: Option<u32>) {
        if let Some(hex) = rgb.and_then(crate::colour_panel::hex) {
            self.form.values.insert(id.into(), hex);
        }
        self.row(id, label, Control::Swatch, true);
    }
    /// A row whose trailing edge shows `text` (a computed value).
    pub fn value(&mut self, id: &str, label: &str, text: &str) {
        self.form.values.insert(id.into(), text.into());
        self.row(id, label, Control::Value, true);
    }
    pub fn button(&mut self, id: &str, label: &str, enabled: bool, default: bool, cancel: bool) {
        if !enabled {
            self.form.disabled.insert(id.into());
        }
        self.buttons.push(SheetButton { id: id.into(), label: label.into(), default, cancel });
    }
    /// The buttons' order at the trailing edge, and the one at the leading.
    pub fn footer(&mut self, order: &[&str], leading: Option<&str>) {
        self.order = order.iter().map(|s| (*s).to_owned()).collect();
        self.leading = leading.map(str::to_owned);
    }
}

/// A sheet and (on macOS) its fields' description lines; here the sheet
/// keeps them.
pub type SheetParts = (Sheet, ());

/// `#RGB` or `#RRGGBB`. Anything else leaves a well unseeded.
pub fn hex_colour(hex: &str) -> Option<u32> {
    let digits = hex.strip_prefix('#')?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    match digits.len() {
        6 => Some(value),
        3 => {
            let (r, g, b) = ((value >> 8) & 15, (value >> 4) & 15, value & 15);
            Some(r * 0x110000 + g * 0x1100 + b * 0x11)
        }
        _ => None,
    }
}

/// The lines an expression's editor shows before it scrolls.
const EXPRESSION_LINES: usize = 7;

/// `Surface` forms: labelled controls in spec order and its footer buttons.
/// A multi-value number field makes one field per value: `{id}.0`, `{id}.1`.
pub fn from_surface(surface: &Surface, tokens: &Tokens) -> SheetParts {
    let mut sheet = Sheet::new(&surface.title, tokens, surface.expression_editor);
    if let Some(line) = &surface.line {
        sheet.line(line, tokens.typography.body.into(), tokens.colors.secondary);
    }
    for field in &surface.fields {
        let value = field.values.first().map_or("", String::as_str);
        if let Some(group) = surface.groups.iter().find(|g| g.fields.first() == Some(&field.id.as_str())) {
            sheet.heading(group.title);
        }
        match field.piece {
            NativePiece::NumberField if field.values.len() == 2 => {
                let (a, b) = (format!("{}.0", field.id), format!("{}.1", field.id));
                sheet.pair(
                    &field.label,
                    [(&a, "Width", &field.values[0]), (&b, "Height", &field.values[1])],
                    &field.unit,
                    field.enabled,
                );
            }
            NativePiece::NumberField => sheet.number(&field.id, &field.label, value, &field.unit, field.enabled),
            NativePiece::ColourWell => sheet.swatch(&field.id, &field.label, hex_colour(value)),
            NativePiece::PopUpButton => {
                sheet.popup(&field.id, &field.label, &field.values, field.selected, field.enabled)
            }
            NativePiece::Checkbox => sheet.toggle(&field.id, &field.label, value == "true", field.enabled),
            _ if surface.expression_editor => sheet.editor(&field.id, &field.label, value, EXPRESSION_LINES),
            _ => sheet.text(&field.id, &field.label, value, field.secure, field.enabled),
        }
        if let Some(placeholder) = field.placeholder {
            sheet.placeholder(placeholder);
        }
        if let Some(text) = &field.description {
            let rgb = if field.warning { tokens.colors.warning } else { tokens.colors.muted };
            if surface.expression_editor {
                // Under an expression, on the text column: what the parser
                // makes of what is typed, then the names it can use.
                let (status, bad) = crate::expression_sheet::status(value);
                sheet.keyed_line(
                    Some(field.id.clone()),
                    &status,
                    tokens.typography.label.into(),
                    if bad { tokens.colors.danger } else { rgb },
                );
                sheet.line(text, tokens.typography.minimum.into(), tokens.colors.muted);
            } else {
                sheet.keyed_note(Some(field.id.clone()), text, rgb);
            }
        }
        if let Some(error) = field.error {
            sheet.note(error, error, tokens.colors.danger);
        }
    }
    if let Some(warning) = &surface.warning {
        sheet.line(warning, tokens.typography.minimum.into(), tokens.colors.warning);
    }
    let mut order = Vec::new();
    for button in &surface.buttons {
        sheet.button(button.id, button.label, button.enabled, button.default, button.label == "Cancel");
        order.push(button.id);
    }
    sheet.footer(&order, None);
    (sheet, ())
}

/// What the sheet's controls hold and what changes while it is open,
/// shared between the sheet's view and its [`OpenSheet`].
#[derive(Default)]
struct Form {
    /// Each field's text, a switch's `true` or `false`, a well's `#RRGGBB`,
    /// a value row's text.
    values: BTreeMap<String, String>,
    selected: BTreeMap<String, usize>,
    /// Description lines rewritten while the sheet is open, by field.
    descriptions: BTreeMap<String, (String, u32)>,
    /// An editor's underlined character (where a parser stopped).
    marks: BTreeMap<String, (usize, u32)>,
    disabled: BTreeSet<String>,
    footer_message: Option<(String, u32)>,
    sheet_keys: bool,
    /// Values set by the caller, for the view's fields to take.
    pushed: Vec<(String, String)>,
    view: Option<WeakEntity<FormView>>,
}

/// A presented sheet and its stream of control ids.
pub struct OpenSheet {
    form: Rc<RefCell<Form>>,
    end: Rc<RefCell<Option<pm_shell::sheet::SheetEnd>>>,
    /// What each colour well showed when the sheet opened.
    seeded: BTreeMap<String, String>,
    pub actions: async_channel::Receiver<String>,
}

impl OpenSheet {
    pub fn present((mut sheet, ()): SheetParts, owner: &NSWindow, first: Option<&str>) -> Self {
        let (tx, actions) = async_channel::unbounded();
        let seeded = sheet
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Row { id, control: Control::Swatch, .. } => {
                    Some((id.clone(), sheet.form.values.get(id)?.clone()))
                }
                _ => None,
            })
            .collect();
        let form = Rc::new(RefCell::new(std::mem::take(&mut sheet.form)));
        let end = Rc::new(RefCell::new(None));
        let shared = form.clone();
        let ended = end.clone();
        let first = first.map(str::to_owned);
        let cancelled = tx.clone();
        let l = sheet.layout;
        // A first guess: the sheet fits itself to its form once laid out.
        let guess = (2. * l.inset + 60. + sheet.items.len() as f64 * l.row) as f32;
        let shown = pm_shell::sheet::view(owner, l.width as f32, move |_| guess, move |end, window, cx| {
            *ended.borrow_mut() = Some(end.clone());
            FormView::new(sheet, shared, tx, end, first, window, cx)
        });
        // Never shown (the window holds a sheet): the loop hears Cancel.
        if !shown {
            let _ = cancelled.try_send("cancel".into());
        }
        Self { form, end, seeded, actions }
    }
    /// Sends the sheet's Return and Escape actions from its text fields.
    pub fn use_sheet_keys(&self) {
        self.form.borrow_mut().sheet_keys = true;
    }
    fn refresh(&self) {
        let view = self.form.borrow().view.clone();
        if let Some(view) = view {
            pm_shell::defer(move |cx| {
                let _ = view.update(cx, |v, cx| v.take_pushed(cx));
            });
        }
    }
    /// Rewrites a field's description line.
    pub fn describe(&self, id: &str, text: &str, rgb: u32) {
        self.form.borrow_mut().descriptions.insert(id.into(), (text.into(), rgb));
        self.refresh();
    }
    /// Underlines the character at `offset` of a multi-line editor in `rgb`:
    /// where a parser stopped. `None` clears it.
    pub fn mark(&self, id: &str, offset: Option<usize>, rgb: u32) {
        {
            let mut form = self.form.borrow_mut();
            match offset {
                Some(at) => form.marks.insert(id.into(), (at, rgb)),
                None => form.marks.remove(id),
            };
        }
        self.refresh();
    }
    pub fn text(&self, id: &str) -> String {
        self.form.borrow().values.get(id).cloned().unwrap_or_default()
    }
    pub fn popup(&self, id: &str) -> Option<usize> {
        self.form.borrow().selected.get(id).copied()
    }
    pub fn select(&self, id: &str, index: usize) {
        self.form.borrow_mut().selected.insert(id.into(), index);
        self.refresh();
    }
    pub fn set_text(&self, id: &str, value: &str) {
        {
            let mut form = self.form.borrow_mut();
            form.values.insert(id.into(), value.into());
            form.pushed.push((id.into(), value.into()));
        }
        self.refresh();
    }
    pub fn enable(&self, id: &str, enabled: bool) {
        {
            let mut form = self.form.borrow_mut();
            if enabled {
                form.disabled.remove(id);
            } else {
                form.disabled.insert(id.into());
            }
        }
        self.refresh();
    }
    /// A validation message between the rows and the buttons; empty clears it.
    pub fn set_footer_message(&self, text: &str, rgb: u32) {
        self.form.borrow_mut().footer_message = (!text.is_empty()).then(|| (text.into(), rgb));
        self.refresh();
    }
    /// The well's colour as `#RRGGBB`, only once the person has changed it.
    pub fn changed_colour(&self, id: &str) -> Option<String> {
        let colour = self.form.borrow().values.get(id)?.clone();
        (self.seeded.get(id) != Some(&colour)).then_some(colour)
    }
    pub fn close(&self) {
        if let Some(end) = self.end.borrow().as_ref() {
            end.end();
        }
    }
}

struct FormView {
    sheet: Sheet,
    form: Rc<RefCell<Form>>,
    tx: async_channel::Sender<String>,
    fields: BTreeMap<String, Entity<TextField>>,
    focus: FocusHandle,
    /// The form's laid-out height, which the sheet's window takes.
    fitted: Rc<std::cell::Cell<f32>>,
    _end: pm_shell::sheet::SheetEnd,
    _subscriptions: Vec<Subscription>,
}

impl FormView {
    fn new(
        sheet: Sheet,
        form: Rc<RefCell<Form>>,
        tx: async_channel::Sender<String>,
        end: pm_shell::sheet::SheetEnd,
        first: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        form.borrow_mut().view = Some(cx.entity().downgrade());
        let mut fields = BTreeMap::new();
        let mut subscriptions = Vec::new();
        let mut wanted: Vec<(String, String, TextKind, Option<String>, Option<String>)> = vec![];
        // Fields whose text never shows (`NSSecureTextField`: an API key).
        let mut secure_ids = std::collections::HashSet::new();
        for item in &sheet.items {
            match item {
                Item::Row { id, label, control, .. } => match control {
                    Control::Text { placeholder, secure } => {
                        if *secure {
                            secure_ids.insert(id.clone());
                        }
                        wanted.push((id.clone(), label.clone(), TextKind::Form, placeholder.clone(), None))
                    }
                    Control::Number { unit } => {
                        wanted.push((id.clone(), label.clone(), TextKind::FormNumber, None, Some(unit.clone())))
                    }
                    Control::Pair { ids, .. } => {
                        for (id, name) in ids.iter().zip(["Width", "Height"]) {
                            wanted.push((id.clone(), name.into(), TextKind::FormNumber, None, None));
                        }
                    }
                    _ => {}
                },
                Item::Editor { id, .. } => wanted.push((id.clone(), String::new(), TextKind::Multiline, None, None)),
                Item::Line { .. } => {}
            }
        }
        for (id, label, kind, placeholder, unit) in wanted {
            let value = form.borrow().values.get(&id).cloned().unwrap_or_default();
            let tokens = sheet.tokens.clone();
            let secure = secure_ids.contains(&id);
            let field = cx.new(|cx| {
                let mut field = TextField::new(kind, &label, &value, tokens, window, cx);
                if secure {
                    field.set_secure(cx);
                }
                field.set_fill(true);
                if let Some(p) = &placeholder {
                    field.set_placeholder(p);
                }
                if let Some(u) = unit.filter(|u| !u.is_empty()) {
                    field.set_unit(Some(u.into()));
                }
                field
            });
            let key = id.clone();
            subscriptions.push(cx.subscribe(&field, move |this: &mut Self, _, event: &TextEvent, _| {
                match event {
                    TextEvent::Changed(text) => {
                        this.form.borrow_mut().values.insert(key.clone(), text.clone());
                        let _ = this.tx.try_send(format!("changed:{key}"));
                    }
                    TextEvent::Committed(text) => {
                        this.form.borrow_mut().values.insert(key.clone(), text.clone());
                        if this.form.borrow().sheet_keys {
                            let _ = this.tx.try_send("apply".into());
                        } else {
                            this.press_default();
                        }
                    }
                    TextEvent::Cancelled => {
                        let _ = this.tx.try_send("cancel".into());
                    }
                    _ => {}
                }
            }));
            fields.insert(id, field);
        }
        let focus = cx.focus_handle();
        match first.as_deref().and_then(|id| fields.get(id)) {
            Some(field) => field.update(cx, |f, cx| f.begin_editing_selecting_all(cx)),
            None => focus.focus(window, cx),
        }
        Self {
            sheet,
            form,
            tx,
            fields,
            focus,
            fitted: Rc::default(),
            _end: end,
            _subscriptions: subscriptions,
        }
    }

    /// Takes the values the caller set into their fields, and redraws.
    fn take_pushed(&mut self, cx: &mut Context<Self>) {
        let pushed = std::mem::take(&mut self.form.borrow_mut().pushed);
        for (id, value) in pushed {
            if let Some(field) = self.fields.get(&id) {
                field.update(cx, |f, cx| f.set_value(&value, cx));
            }
        }
        cx.notify();
    }

    fn enabled(&self, id: &str) -> bool {
        !self.form.borrow().disabled.contains(id)
    }

    /// Return: the default button, when it is enabled.
    fn press_default(&self) {
        if let Some(b) = self.sheet.buttons.iter().find(|b| b.default)
            && self.enabled(&b.id)
        {
            let _ = self.tx.try_send(b.id.clone());
        }
    }

    fn label(&self, text: &str, size: f32, color: u32) -> Div {
        div()
            .text_size(px(size))
            .line_height(px((size * 1.3).ceil()))
            .text_color(rgb(color))
            .child(text.to_owned())
    }

    /// A note's text, as the caller last described it.
    fn note_text(&self, note: &Note) -> (String, u32) {
        note.key
            .as_ref()
            .and_then(|k| self.form.borrow().descriptions.get(k).cloned())
            .unwrap_or((note.text.clone(), note.color))
    }

    fn popup(&self, id: &str, items: &[String], window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.sheet.tokens;
        let c = &t.colors;
        let enabled = self.enabled(id);
        let selected = self.form.borrow().selected.get(id).copied().unwrap_or(0);
        let label = items.get(selected).cloned().unwrap_or_default();
        let key = id.to_owned();
        let rows: Vec<String> = items.to_vec();
        div()
            .id(SharedString::from(format!("popup-{id}")))
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(self.sheet.layout.field as f32))
            .max_w(px(self.sheet.layout.value_column as f32))
            .pl(px(9.))
            .pr(px(5.))
            .rounded(px(t.metrics.control_radius))
            .bg(ink(c.text, 0.08))
            .border(px(t.metrics.border))
            .border_color(ink(c.text, 0.1))
            .text_size(px(t.typography.title))
            .text_color(rgb(c.text))
            .when(!enabled, |d| d.opacity(0.45))
            .child(div().flex_1().overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(pm_shell::symbol::symbol(
                "chevron.up.chevron.down",
                10.,
                pm_shell::symbol::Weight::Semibold,
                c.secondary,
                window,
            ))
            .when(enabled, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                    let items = rows
                        .iter()
                        .enumerate()
                        .map(|(index, label)| pm_shell::popup_menu::MenuItem {
                            label: label.clone(),
                            index,
                            enabled: true,
                            checked: index == selected,
                            header: false,
                            separator: false,
                            shortcut: None,
                            children: vec![],
                        })
                        .collect();
                    let form = this.form.clone();
                    let tx = this.tx.clone();
                    let view = cx.entity().downgrade();
                    let key = key.clone();
                    pm_shell::popup_menu::show(
                        window.window_handle(),
                        items,
                        pm_shell::popup_menu::Anchor::Point(window.mouse_position()),
                        move |choice, cx| {
                            if let Some(index) = choice {
                                form.borrow_mut().selected.insert(key.clone(), index);
                                let _ = tx.try_send(key.clone());
                                let _ = view.update(cx, |_, cx| cx.notify());
                            }
                        },
                    );
                }))
            })
            .into_any_element()
    }

    /// A switch (the system's), read back as `true` or `false`.
    fn toggle(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let c = &self.sheet.tokens.colors;
        let enabled = self.enabled(id);
        let on = self.form.borrow().values.get(id).is_some_and(|v| v == "true");
        let key = id.to_owned();
        let (w, h) = (32., 18.);
        div()
            .id(SharedString::from(format!("toggle-{id}")))
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(h / 2.))
            .bg(if on { ink(c.accent, 1.) } else { ink(c.text, 0.12) })
            .when(!enabled, |d| d.opacity(0.45))
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(if on { w - h + 1. } else { 1. }))
                    .size(px(h - 2.))
                    .rounded(px((h - 2.) / 2.))
                    .bg(rgb(0xffffff))
                    .shadow(vec![BoxShadow {
                        color: hsla(0., 0., 0., 0.25).into(),
                        offset: point(px(0.), px(0.5)),
                        blur_radius: px(1.5),
                        spread_radius: px(0.),
                        inset: false,
                    }]),
            )
            .when(enabled, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                    let next = !this.form.borrow().values.get(&key).is_some_and(|v| v == "true");
                    this.form.borrow_mut().values.insert(key.clone(), next.to_string());
                    let _ = this.tx.try_send(key.clone());
                    cx.notify();
                }))
            })
            .into_any_element()
    }

    /// A colour well: the colour in a bordered swatch; a click opens the
    /// system colour dialog.
    fn swatch(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.sheet.tokens;
        let c = &t.colors;
        let enabled = self.enabled(id);
        let colour = self.form.borrow().values.get(id).and_then(|v| hex_colour(v));
        let key = id.to_owned();
        div()
            .id(SharedString::from(format!("well-{id}")))
            .w(px(44.))
            .h(px(self.sheet.layout.field as f32 - 2.))
            .p(px(3.))
            .rounded(px(t.metrics.control_radius))
            .bg(ink(c.text, 0.08))
            .border(px(t.metrics.border))
            .border_color(ink(c.text, 0.12))
            .when(!enabled, |d| d.opacity(0.45))
            .child(
                div()
                    .size_full()
                    .rounded(px((t.metrics.control_radius - 3.).max(2.)))
                    .bg(rgb(colour.unwrap_or(0xffffff))),
            )
            .when(enabled, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                    let owner = crate::platform::ns_window(window);
                    let current = this.form.borrow().values.get(&key).and_then(|v| hex_colour(v));
                    let chosen = crate::colour_panel::choose(current, owner);
                    let key = key.clone();
                    cx.spawn(async move |this, cx| {
                        if let Ok(Some(hex)) = chosen.recv().await {
                            let _ = this.update(cx, |this, cx| {
                                this.form.borrow_mut().values.insert(key.clone(), hex);
                                let _ = this.tx.try_send(key);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                }))
            })
            .into_any_element()
    }

    /// A footer button: the default in the accent, the others quiet.
    fn button(&self, b: &SheetButton, cx: &mut Context<Self>) -> AnyElement {
        let t = &self.sheet.tokens;
        let c = &t.colors;
        let enabled = self.enabled(&b.id);
        let id = b.id.clone();
        div()
            .id(SharedString::from(format!("button-{id}")))
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(2. * self.sheet.layout.row as f32))
            .h(px(self.sheet.layout.field as f32))
            .px(px(14.))
            .rounded(px(t.metrics.control_radius))
            .text_size(px(t.typography.title))
            .when(b.default && enabled, |d| d.bg(rgb(c.accent)).text_color(rgb(c.selected_text)))
            .when(!(b.default && enabled), |d| d.bg(ink(c.text, 0.1)).text_color(rgb(c.text)))
            .when(!enabled, |d| d.opacity(0.45))
            .child(b.label.clone())
            .when(enabled, |d| {
                d.cursor_pointer().on_click(cx.listener(move |this, _, _, _| {
                    let _ = this.tx.try_send(id.clone());
                }))
            })
            .into_any_element()
    }

    /// A row's trailing control.
    fn control(&self, id: &str, control: &Control, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let l = self.sheet.layout;
        let t = &self.sheet.tokens;
        let field_box = |id: &str, width: f64| {
            self.fields.get(id).map(|e| {
                div()
                    .w(px(width as f32))
                    .h(px(l.field as f32))
                    .child(e.clone())
                    .into_any_element()
            })
        };
        Some(match control {
            Control::Text { .. } => field_box(id, l.text_width())?,
            Control::Number { .. } => field_box(id, l.number_width())?,
            Control::Pair { ids, unit } => div()
                .flex()
                .items_center()
                .children(field_box(&ids[0], l.number_width()))
                .child(
                    div()
                        .w(px(l.cross_width() as f32))
                        .text_center()
                        .text_color(rgb(t.colors.muted))
                        .child("×"),
                )
                .children(field_box(&ids[1], l.number_width()))
                .children((!unit.is_empty()).then(|| {
                    self.label(unit, t.typography.label, t.colors.muted).ml(px(l.gap as f32))
                }))
                .into_any_element(),
            Control::Popup(items) => self.popup(id, items, window, cx),
            Control::Toggle => self.toggle(id, cx),
            Control::Swatch => self.swatch(id, cx),
            Control::Value => {
                let text = self.form.borrow().values.get(id).cloned().unwrap_or_default();
                self.label(&text, t.typography.body, t.colors.text).into_any_element()
            }
        })
    }
}

/// Rows gathered into a card, ended by a line or an editor.
fn card(rows: &mut Vec<AnyElement>, t: &Tokens, gap: f32) -> Option<Div> {
    (!rows.is_empty()).then(|| {
        div()
            .mt(px(gap))
            .flex()
            .flex_col()
            .rounded(px(t.metrics.group_radius))
            .bg(rgb(t.colors.fill))
            .children(std::mem::take(rows))
    })
}

impl Render for FormView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.sheet.tokens.clone();
        let c = &t.colors;
        let l = self.sheet.layout;
        let (pad, gap) = (l.pad as f32, l.gap as f32);
        let mut column = div().flex().flex_col().w_full().p(px(l.inset as f32)).child(
            self.label(&self.sheet.title, t.typography.heading, c.text)
                .px(px(pad))
                .font_weight(FontWeight::SEMIBOLD),
        );
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut after_line = true;
        let items = self.sheet.items.clone();
        for (index, item) in items.iter().enumerate() {
            match item {
                Item::Line { note, size, medium } => {
                    let closed = card(&mut rows, &t, gap);
                    let space = if closed.is_some() {
                        pad
                    } else if index == 0 {
                        // Under the sheet's title.
                        t.space.md
                    } else if after_line {
                        t.space.xs
                    } else {
                        0.
                    };
                    let (text, color) = self.note_text(note);
                    column = column.children(closed).child(
                        self.label(&text, *size, color)
                            .px(px(pad))
                            .mt(px(space))
                            .when(*medium, |d| d.font_weight(FontWeight::MEDIUM)),
                    );
                    after_line = true;
                }
                Item::Editor { id, lines } => {
                    let high = *lines as f32 * (t.typography.body * 1.3).ceil() + 2. * gap;
                    column = column.children(card(&mut rows, &t, gap)).children(self.fields.get(id).map(|e| {
                        div()
                            .mt(px(gap))
                            .h(px(high))
                            .rounded(px(t.metrics.group_radius))
                            .bg(rgb(c.fill))
                            .p(px(gap))
                            .child(e.clone())
                    }));
                    after_line = false;
                }
                Item::Row { id, label, control, notes } => {
                    let mut copy = div().flex().flex_col().flex_1().min_w_0().child(
                        self.label(label, t.typography.title, c.text).whitespace_nowrap().text_ellipsis(),
                    );
                    for note in notes {
                        let (text, color) = self.note_text(note);
                        copy = copy.child(self.label(&text, t.typography.label, color).mt(px(t.metrics.border)));
                    }
                    let control = self.control(id, control, window, cx);
                    let first = rows.is_empty();
                    rows.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(gap))
                            .min_h(px(l.row as f32))
                            .py(px(gap))
                            .mx(px(pad))
                            .when(!first, |d| {
                                d.border_t(px(1. / window.scale_factor())).border_color(rgb(c.separator))
                            })
                            .child(copy)
                            .children(control)
                            .into_any_element(),
                    );
                    after_line = false;
                }
            }
        }
        column = column.children(card(&mut rows, &t, gap));
        if let Some((text, color)) = self.form.borrow().footer_message.clone() {
            column = column.child(self.label(&text, t.typography.label, color).px(px(pad)).mt(px(t.space.md)));
        }
        let order: Vec<SheetButton> = if self.sheet.order.is_empty() {
            self.sheet.buttons.clone()
        } else {
            self.sheet
                .order
                .iter()
                .filter_map(|id| self.sheet.buttons.iter().find(|b| &b.id == id).cloned())
                .collect()
        };
        let leading = self
            .sheet
            .leading
            .as_ref()
            .and_then(|id| self.sheet.buttons.iter().find(|b| &b.id == id).cloned());
        let trailing: Vec<AnyElement> = order.iter().map(|b| self.button(b, cx)).collect();
        let leading = leading.map(|b| self.button(&b, cx));
        column = column.child(
            div()
                .mt(px(t.space.xl))
                .flex()
                .items_center()
                .gap(px(t.space.md))
                .children(leading)
                .child(div().flex_1())
                .children(trailing),
        );
        // The sheet's window takes the form's laid-out height.
        let fitted = self.fitted.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let height = f32::from(bounds.size.height).ceil();
                if (fitted.get() - height).abs() > 0.5 {
                    fitted.set(height);
                    let width = window.viewport_size().width;
                    window.resize(size(width, px(height)));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let cancels = self.sheet.buttons.iter().find(|b| b.cancel).map(|b| b.id.clone());
        let editor = self.sheet.items.iter().any(|i| matches!(i, Item::Editor { .. }));
        div()
            .track_focus(&self.focus)
            .size_full()
            // The sheet's own colour washed over its Liquid Glass, as the
            // menus lay theirs; solid under Reduce Transparency.
            .bg(rgba(pm_design::with_alpha(
                c.panel_secondary,
                if t.accessibility.reduce_transparency { 1. } else { t.translucency.glass_menu },
            )))
            .text_color(rgb(c.text))
            .font_family(".SystemUIFont")
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, _| {
                let k = &e.keystroke;
                match k.key.as_str() {
                    // Return is a new line in an editor: its sheet applies
                    // on Ctrl+Return.
                    "enter" if !editor || k.modifiers.control => this.press_default(),
                    "escape" => {
                        let _ = this.tx.try_send(cancels.clone().unwrap_or_else(|| "cancel".into()));
                    }
                    _ => {}
                }
            }))
            // Out of flow, so the form's own height (not the window's) is
            // what `measure` reads.
            .child(div().absolute().top_0().left_0().w_full().child(column).child(measure))
    }
}
