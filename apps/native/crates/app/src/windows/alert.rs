//! Every alert the app shows, on Windows: its copy, its buttons and their
//! keys, and the sheet that answers with the chosen button's action
//! (`pm_shell::sheet`, drawn as NSAlert's compact anatomy). Ending a sheet
//! without a choice answers `None`, so a dismissed alert never chooses
//! anything.
use crate::platform::NSWindow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The key that presses a button, besides Return on the default one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    None,
    Escape,
    /// Ctrl+D on Windows.
    CommandD,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button<A> {
    pub label: std::borrow::Cow<'static, str>,
    pub action: A,
    /// Return presses it.
    pub default: bool,
    pub key: Key,
    pub destructive: bool,
}
impl<A> Button<A> {
    pub fn new(label: impl Into<std::borrow::Cow<'static, str>>, action: A) -> Self {
        Self {
            label: label.into(),
            action,
            default: false,
            key: Key::None,
            destructive: false,
        }
    }
    pub fn default(mut self) -> Self {
        self.default = true;
        self
    }
    pub fn cancel(mut self) -> Self {
        self.key = Key::Escape;
        self
    }
    pub fn key(mut self, key: Key) -> Self {
        self.key = key;
        self
    }
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert<A> {
    pub message: String,
    pub informative: String,
    /// NSAlert order: the first is rightmost.
    pub buttons: Vec<Button<A>>,
    pub critical: bool,
    /// Asks nothing (OK, Show in File Explorer): closing its window or
    /// quitting dismisses it instead of being refused (`dismiss_notice`).
    pub notice: bool,
}

/// What an alert adds under its text (macOS: NSAlert's suppression button
/// and accessory view). The handles read the answer once the alert ends.
#[derive(Default)]
pub struct Accessory {
    suppression: Option<(String, Rc<Cell<bool>>)>,
    field: Option<(pm_shell::sheet::AlertField, Rc<RefCell<String>>)>,
}
impl Accessory {
    /// A checkbox titled `label`; reads whether it was on.
    pub fn suppression(&mut self, label: &str) -> Rc<Cell<bool>> {
        let on = Rc::new(Cell::new(false));
        self.suppression = Some((label.into(), on.clone()));
        on
    }
    /// A text field holding `value`, which takes the keyboard; reads its text.
    pub fn field(&mut self, value: &str, label: &str, numeric: bool) -> Rc<RefCell<String>> {
        let text = Rc::new(RefCell::new(value.to_owned()));
        self.field = Some((
            pm_shell::sheet::AlertField {
                value: value.into(),
                label: label.into(),
                numeric,
            },
            text.clone(),
        ));
        text
    }
}

impl<A> Alert<A> {
    pub fn new(
        message: impl Into<String>,
        informative: impl Into<String>,
        buttons: Vec<Button<A>>,
    ) -> Self {
        Self {
            message: message.into(),
            informative: informative.into(),
            buttons,
            critical: false,
            notice: false,
        }
    }
    pub fn notice(mut self) -> Self {
        self.notice = true;
        self
    }
    pub fn critical(mut self) -> Self {
        self.critical = true;
        self
    }
    #[cfg(test)]
    pub fn labels(&self) -> Vec<&str> {
        self.buttons.iter().map(|b| b.label.as_ref()).collect()
    }
}
impl<A: Clone + 'static> Alert<A> {
    /// Shows the alert as a sheet on `window`. Main thread only.
    pub fn sheet(&self, window: &NSWindow) -> async_channel::Receiver<Option<A>> {
        self.sheet_with(window, |_| {})
    }
    /// A background event can ask only after its editor is in front.
    pub fn background_sheet(
        self,
        window: &NSWindow,
        cx: &gpui::App,
    ) -> async_channel::Receiver<Option<A>> {
        if can_attach_background_sheet(window) {
            return self.sheet(window);
        }
        let window = *window;
        let (tx, rx) = async_channel::bounded(1);
        cx.spawn(async move |cx| {
            while !tx.is_closed() {
                if !window.is_visible() && !is_window(&window) {
                    break;
                }
                if can_attach_background_sheet(&window) {
                    let answer = self.sheet(&window).recv().await.ok().flatten();
                    let _ = tx.try_send(answer);
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
            }
        })
        .detach();
        rx
    }
    /// As `sheet`, after `configure` adds to the alert (a checkbox, a field).
    pub fn sheet_with(
        &self,
        window: &NSWindow,
        configure: impl FnOnce(&mut Accessory),
    ) -> async_channel::Receiver<Option<A>> {
        let buttons = keyed(&self.buttons);
        let mut accessory = Accessory::default();
        configure(&mut accessory);
        let spec = pm_shell::sheet::AlertSpec {
            message: self.message.clone(),
            informative: self.informative.clone(),
            buttons: buttons
                .iter()
                .map(|b| pm_shell::sheet::AlertButton {
                    label: b.label.to_string(),
                    default: b.default,
                    escape: b.key == Key::Escape,
                    command_d: b.key == Key::CommandD,
                    destructive: b.destructive,
                })
                .collect(),
            critical: self.critical,
            suppression: accessory.suppression.as_ref().map(|(l, _)| l.clone()),
            field: accessory.field.as_ref().map(|(f, _)| f.clone()),
        };
        if self.notice {
            NOTICES.with(|n| n.borrow_mut().push(window.hwnd()));
        }
        let answer = pm_shell::sheet::alert(window, spec);
        let actions: Vec<A> = buttons.iter().map(|b| b.action.clone()).collect();
        let (tx, rx) = async_channel::bounded(1);
        let hwnd = window.hwnd();
        let notice = self.notice;
        pm_shell::defer(move |cx| {
            cx.spawn(async move |_| {
                let answered = answer.recv().await.unwrap_or_default();
                if notice {
                    NOTICES.with(|n| {
                        let mut n = n.borrow_mut();
                        if let Some(i) = n.iter().position(|w| *w == hwnd) {
                            n.remove(i);
                        }
                    });
                }
                if let Some((_, on)) = &accessory.suppression {
                    on.set(answered.suppressed);
                }
                if let Some((_, text)) = &accessory.field {
                    *text.borrow_mut() = answered.text.clone();
                }
                let _ = tx.try_send(answered.choice.and_then(|i| actions.get(i).cloned()));
            })
            .detach();
        });
        rx
    }
}

fn is_window(window: &NSWindow) -> bool {
    // SAFETY: a plain query; a destroyed window answers false.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(window.hwnd() as _) != 0 }
}

/// A sheet comes forward with its window, so a background event asks only
/// once its editor is in front, shown, and free of another sheet.
pub fn can_attach_background_sheet(window: &NSWindow) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    // SAFETY: a plain query.
    let front = unsafe { GetForegroundWindow() } as isize;
    background_sheet_allowed(
        front != 0,
        front == window.hwnd(),
        window.is_visible(),
        pm_shell::sheet::attached(window),
    )
}

fn background_sheet_allowed(app_active: bool, key: bool, shown: bool, attached: bool) -> bool {
    app_active && key && shown && !attached
}

thread_local! {
    /// Windows showing an alert that asks nothing (`Alert::notice`).
    static NOTICES: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
}

/// Ends `window`'s sheet when it is an alert that asks nothing, as if
/// dismissed; returns whether the window is now free of sheets.
pub fn dismiss_notice(window: &NSWindow) -> bool {
    if !pm_shell::sheet::attached(window) {
        return true;
    }
    let notice = NOTICES.with(|n| n.borrow().contains(&window.hwnd()));
    if notice {
        pm_shell::sheet::end(window);
    }
    !pm_shell::sheet::attached(window)
}

/// A one-button alert as a sheet on the front window.
pub fn note(message: &str, informative: &str) {
    let Some(window) = pm_shell::front_native_window() else {
        return;
    };
    let _ = Alert::new(message, informative, vec![Button::new("OK", ()).default()])
        .notice()
        .sheet(&window);
}

/// The buttons with their keys as every alert answers them (HIG): Return
/// presses the default (the first when none is marked), and Escape the choice
/// that changes nothing: the button marked so, else a lone button, else one
/// titled Cancel.
fn keyed<A: Clone>(buttons: &[Button<A>]) -> Vec<Button<A>> {
    let mut out = buttons.to_vec();
    if !out.iter().any(|b| b.default)
        && let Some(first) = out.first_mut()
    {
        first.default = true;
    }
    if !out.iter().any(|b| b.key == Key::Escape) {
        let lone = out.len() == 1;
        if let Some(b) = out
            .iter_mut()
            .find(|b| b.key == Key::None && (lone || b.label == "Cancel"))
        {
            b.key = Key::Escape;
        }
    }
    out
}
