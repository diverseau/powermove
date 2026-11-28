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
}
impl Slot {
    fn sync(&self, cx: &App) {
        let field = self.field.read(cx);
        *self.mirror.borrow_mut() = Mirror {
            value: field.editing_text(),
            selection: field.selection_utf16(cx),
            marked: field.composition_utf16(cx),
            focused: field.has_keyboard(),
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
