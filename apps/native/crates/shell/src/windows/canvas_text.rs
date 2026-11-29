//! The P-TEXT canvas slot on Windows: what the invisible `NSTextView` over
//! the viewer is on macOS. A Canvas field, drawn transparent over the text
//! the engine paints, owns typing, IME composition and the clipboard; the
//! host reads its value and selection and draws frame, caret and selection
//! from the engine's own layout. The editor window renders the slot of its
//! window (`element`), so the field holds the keyboard there.
use crate::text::{TextEvent, TextField, TextKind};
use gpui::{prelude::*, *};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::{Rc, Weak},
};


struct Slot {
    field: Entity<TextField>,
    window: WindowId,
    /// Where the text stands and the viewer that clips it, window points.
    place: Cell<Option<(Bounds<Pixels>, Bounds<Pixels>)>>,
    events: RefCell<VecDeque<TextEvent>>,
    wake: RefCell<Option<Rc<dyn Fn()>>>,
    /// The field as it last stood, read without the app.
    mirror: RefCell<Mirror>,
}
#[derive(Default)]
struct Mirror {
    value: String,
    selection: (usize, usize),
    marked: Option<(usize, usize)>,
    focused: bool,
    /// The misspelled words of `value` once checked (UTF-16 ranges).
    misspelled: Option<Vec<(usize, usize)>>,
}
impl Slot {
    fn sync(&self, cx: &App) {
        let field = self.field.read(cx);
        let value = field.editing_text();
        let mut mirror = self.mirror.borrow_mut();
        let misspelled = mirror.misspelled.take().filter(|_| mirror.value == value);
        *mirror = Mirror {
            value,
            selection: field.selection_utf16(cx),
            marked: field.composition_utf16(cx),
            focused: field.has_keyboard(),
            misspelled,
        };
    }
}

thread_local! {
    static SLOTS: RefCell<Vec<Weak<Slot>>> = const { RefCell::new(Vec::new()) };
}

/// One editing session's slot; dropping it takes the field away.
pub struct CanvasText {
    slot: Rc<Slot>,
    _events: Subscription,
    _changes: Subscription,
}

impl CanvasText {
    /// A slot in `window` holding `initial`.
    pub fn new(initial: &str, window: &mut Window, cx: &mut App) -> Self {
        let tokens = crate::macos::tokens();
        let field = cx.new(|cx| {
            let mut field = TextField::new(TextKind::Canvas, "Edit text on canvas", initial, tokens, window, cx);
            field.set_bare(true);
            field
        });
        let slot = Rc::new(Slot {
            field: field.clone(),
            window: window.window_handle().window_id(),
            place: Cell::new(None),
            events: RefCell::default(),
            wake: RefCell::default(),
            mirror: RefCell::default(),
        });
        slot.sync(cx);
        let weak = Rc::downgrade(&slot);
        let changes = cx.observe(&field, move |_, cx| {
            if let Some(slot) = weak.upgrade() {
                slot.sync(cx);
            }
        });
        let weak = Rc::downgrade(&slot);
        let events = cx.subscribe(&field, move |_, event: &TextEvent, cx| {
            let Some(slot) = weak.upgrade() else {
                return;
            };
            slot.sync(cx);
            slot.events.borrow_mut().push_back(event.clone());
            let wake = slot.wake.borrow().clone();
            if let Some(wake) = wake {
                wake();
            }
        });
        SLOTS.with(|s| {
            let mut s = s.borrow_mut();
            s.retain(|w| w.upgrade().is_some());
            s.push(Rc::downgrade(&slot));
        });
        window.refresh();
        Self { slot, _events: events, _changes: changes }
    }
    fn update(&self, f: impl FnOnce(&mut TextField, &mut Context<TextField>) + 'static) {
        let field = self.slot.field.clone();
        crate::defer(move |cx| field.update(cx, f));
    }
    pub fn value(&self) -> String {
        self.slot.mirror.borrow().value.clone()
    }
    pub fn selection(&self) -> (usize, usize) {
        self.slot.mirror.borrow().selection
    }
    pub fn set_selection(&self, start: usize, end: usize) {
        self.update(move |f, cx| f.set_selection_utf16(start, end, cx));
    }
    /// An outside change while editing; never interrupts a composition.
    pub fn replace_value(&self, value: &str) {
        if self.composing() {
            return;
        }
        let value = value.to_owned();
        self.update(move |f, cx| f.replace_text(&value, cx));
    }
    pub fn composing(&self) -> bool {
        self.marked_range().is_some()
    }
    pub fn marked_range(&self) -> Option<(usize, usize)> {
        self.slot.mirror.borrow().marked
    }
    pub fn focused(&self) -> bool {
        self.slot.mirror.borrow().focused
    }
    pub fn focus(&self) {
        self.update(|f, cx| f.begin_editing(cx));
    }
    pub fn set_font(&self, family: &str, _points: f64) {
        let family = family.to_owned();
        self.update(move |f, _| f.set_code(&family));
    }
    pub fn place(&self, bounds: Bounds<Pixels>, clip: Bounds<Pixels>) {
        if self.slot.place.replace(Some((bounds, clip))) != Some((bounds, clip)) {
            self.refresh();
        }
    }
    /// The misspelled words, as UTF-16 ranges (none while composing:
    /// the input method's text is not yet a word).
    pub fn misspelled(&self) -> Vec<(usize, usize)> {
        if self.composing() {
            return Vec::new();
        }
        let mut mirror = self.slot.mirror.borrow_mut();
        let value = mirror.value.clone();
        mirror.misspelled.get_or_insert_with(|| crate::spelling::misspelled(&value)).clone()
    }
    /// The text's context menu at the pointer on `word` (UTF-16, selected
    /// first), with spelling guesses on top when it is misspelled, then
    /// Ignore and Learn Spelling, then Cut, Copy and Paste, as AppKit's.
    pub fn context_menu(&self, word: (usize, usize)) {
        use crate::popup_menu::{Anchor, MenuItem, show};
        self.set_selection(word.0, word.1);
        let value = self.value();
        let text = crate::spelling::utf16_slice(&value, word.0, word.1);
        let wrong = word.1 > word.0 && self.misspelled().contains(&word);
        let guesses = if wrong { crate::spelling::guesses(&text) } else { Vec::new() };
        enum Pick {
            Guess(String),
            Ignore,
            Learn,
            Edit(Box<dyn Action>),
        }
        let mut items = Vec::new();
        let mut picks: Vec<Option<Pick>> = Vec::new();
        let mut row = |items: &mut Vec<MenuItem>, label: &str, pick: Option<Pick>| {
            items.push(MenuItem {
                label: label.into(),
                index: picks.len(),
                enabled: pick.is_some(),
                ..Default::default()
            });
            picks.push(pick);
        };
        let separator = |items: &mut Vec<MenuItem>, picks_len: usize| {
            items.push(MenuItem { separator: true, index: picks_len, ..Default::default() });
        };
        if wrong {
            if guesses.is_empty() {
                row(&mut items, "No Guesses Found", None);
            }
            for guess in guesses {
                row(&mut items, &guess.clone(), Some(Pick::Guess(guess)));
            }
            separator(&mut items, usize::MAX);
            row(&mut items, "Ignore Spelling", Some(Pick::Ignore));
            row(&mut items, "Learn Spelling", Some(Pick::Learn));
            separator(&mut items, usize::MAX);
        }
        use gpui_elements::editable_text::actions;
        let selected = word.1 > word.0;
        row(&mut items, "Cut", selected.then(|| Pick::Edit(Box::new(actions::Cut))));
        row(&mut items, "Copy", selected.then(|| Pick::Edit(Box::new(actions::Copy))));
        row(&mut items, "Paste", Some(Pick::Edit(Box::new(actions::Paste))));
        let (id, field, slot) = (self.slot.window, self.slot.field.clone(), Rc::downgrade(&self.slot));
        crate::defer(move |cx| {
            let Some(window) = cx.windows().into_iter().find(|w| w.window_id() == id) else {
                return;
            };
            let Ok(at) = window.update(cx, |_, window, _| window.mouse_position()) else {
                return;
            };
            show(window, items, Anchor::Point(at), move |choice, cx| {
                let Some(pick) = choice.and_then(|i| picks.into_iter().nth(i)).flatten() else {
                    return;
                };
                match pick {
                    Pick::Guess(guess) => {
                        field.update(cx, |f, cx| f.replace_utf16(word.0, word.1, &guess, cx));
                    }
                    Pick::Ignore | Pick::Learn => {
                        if matches!(pick, Pick::Learn) {
                            crate::spelling::learn(&text);
                        } else {
                            crate::spelling::ignore(&text);
                        }
                        // Checked again on the next draw.
                        if let Some(slot) = slot.upgrade() {
                            slot.mirror.borrow_mut().misspelled = None;
                            let wake = slot.wake.borrow().clone();
                            if let Some(wake) = wake {
                                wake();
                            }
                        }
                    }
                    Pick::Edit(action) => {
                        let focus = field.read(cx).focus(cx);
                        let _ = window.update(cx, |_, window, cx| {
                            window.focus(&focus, cx);
                            window.dispatch_action(action, cx);
                        });
                    }
                }
            });
        });
    }
    pub fn take_events(&self) -> Vec<TextEvent> {
        self.slot.events.borrow_mut().drain(..).collect()
    }
    pub fn on_event(&self, wake: Rc<dyn Fn()>) {
        *self.slot.wake.borrow_mut() = Some(wake);
    }
    fn refresh(&self) {
        let id = self.slot.window;
        crate::defer(move |cx| {
            if let Some(window) = cx.windows().into_iter().find(|w| w.window_id() == id) {
                let _ = window.update(cx, |_, window, _| window.refresh());
            }
        });
    }
}

impl Drop for CanvasText {
    fn drop(&mut self) {
        self.slot.place.set(None);
        self.refresh();
    }
}

/// The open slot of `window`, laid over its text, transparent: the editor
/// renders it last so the field has the keyboard and the input method's
/// window opens at the text.
pub fn element(window: &Window) -> Option<AnyElement> {
    let id = window.window_handle().window_id();
    let slot = SLOTS.with(|s| s.borrow().iter().filter_map(Weak::upgrade).find(|s| s.window == id))?;
    let (bounds, clip) = slot.place.get().unwrap_or_else(|| {
        let hidden = Bounds::new(point(px(-10_000.), px(-10_000.)), size(px(1.), px(1.)));
        (hidden, hidden)
    });
    let _ = clip;
    Some(
        div()
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .w(bounds.size.width.max(px(1.)))
            .h(bounds.size.height.max(px(1.)))
            .opacity(0.)
            .child(slot.field.clone())
            .into_any_element(),
    )
}
