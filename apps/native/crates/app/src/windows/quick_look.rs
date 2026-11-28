//! Space on the Project panel's selection, as Quick Look is on macOS: a
//! preview window over the original files, the arrow keys moving through
//! the selection, Space or Escape closing it. Pictures show in the window;
//! a file it cannot draw opens in its own app instead.
use gpui::{prelude::*, *};
use std::{cell::RefCell, path::PathBuf};

thread_local! {
    static OPEN: RefCell<Option<WindowHandle<Preview>>> = const { RefCell::new(None) };
}

const PICTURES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "svg", "ico"];

fn drawable(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| PICTURES.contains(&e.to_ascii_lowercase().as_str()))
}

fn showing() -> bool {
    OPEN.with(|o| o.borrow().is_some())
}

/// Space on the selection: the preview of `files` (path and the name the
/// Project shows; closed again if it is showing). Files that are gone are
/// left out; none left, nothing opens.
pub fn toggle(files: Vec<(PathBuf, String)>) {
    if showing() {
        hide();
    } else {
        show(files);
    }
}

fn hide() {
    if let Some(window) = OPEN.with(|o| o.borrow_mut().take()) {
        pm_shell::defer(move |cx| {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        });
    }
}

/// Clicking an attachment toggles its own preview or replaces the open one.
pub fn show(files: Vec<(PathBuf, String)>) {
    show_at(files, 0);
}

/// The preview over `files`, starting at `initial_index`. Showing the item
/// already shown closes it; a sibling replaces it.
pub fn show_at(files: Vec<(PathBuf, String)>, initial_index: usize) {
    let mut index = 0;
    let mut kept = Vec::with_capacity(files.len());
    for (i, file) in files.into_iter().enumerate() {
        if file.0.exists() {
            if i == initial_index {
                index = kept.len();
            }
            kept.push(file);
        }
    }
    if kept.is_empty() {
        return;
    }
    if let Some(window) = OPEN.with(|o| *o.borrow()) {
        let same = kept[index].0.clone();
        pm_shell::defer(move |cx| {
            let shown = window
                .update(cx, |p, _, cx| {
                    if p.files.get(p.index).is_some_and(|f| f.0 == same) {
                        return true;
                    }
                    p.files = kept;
                    p.index = index;
                    cx.notify();
                    false
                })
                .unwrap_or(false);
            if shown {
                hide();
            }
        });
        return;
    }
    if !kept.iter().any(|(p, _)| drawable(p)) {
        crate::platform::open_url(&kept[index].0.to_string_lossy());
        return;
    }
    pm_shell::defer(move |cx| {
        let display = cx.primary_display();
        let (w, h) = (px(720.), px(540.));
        let bounds = display.map_or(Bounds::new(point(px(200.), px(150.)), size(w, h)), |d| {
            Bounds::centered_at(d.visible_bounds().center(), size(w, h))
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(kept[index].1.clone().into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            ..Default::default()
        };
        let opened = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| Preview {
                files: kept,
                index,
                focus: cx.focus_handle(),
            });
            let focus = view.read(cx).focus.clone();
            focus.focus(window, cx);
            window.on_window_should_close(cx, |_, _| {
                OPEN.with(|o| o.borrow_mut().take());
                true
            });
            view
        });
        if let Ok(window) = opened {
            OPEN.with(|o| *o.borrow_mut() = Some(window));
        }
    });
}

struct Preview {
    files: Vec<(PathBuf, String)>,
    index: usize,
    focus: FocusHandle,
}

impl Preview {
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.files.len() as isize;
        self.index = (self.index as isize + by).rem_euclid(count) as usize;
        window.set_window_title(&self.files[self.index].1);
        cx.notify();
    }
}

impl Render for Preview {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = pm_shell::tokens();
        let c = &t.colors;
        let (path, name) = self.files[self.index].clone();
        let body = if drawable(&path) {
            img(path.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(t.space.md))
                .text_color(rgb(c.secondary))
                .text_size(px(t.typography.body))
                .child(name)
                .child(
                    div()
                        .id("open-in-app")
                        .px(px(t.space.md))
                        .py(px(t.space.xs))
                        .rounded(px(t.metrics.control_radius))
                        .bg(rgb(c.fill))
                        .text_color(rgb(c.text))
                        .cursor_pointer()
                        .child("Open")
                        .on_click(move |_, _, _| {
                            crate::platform::open_url(&path.to_string_lossy());
                        }),
                )
                .into_any_element()
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(c.window))
            .font_family(".SystemUIFont")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                match e.keystroke.key.as_str() {
                    "left" | "up" => this.step(-1, window, cx),
                    "right" | "down" => this.step(1, window, cx),
                    "space" | "escape" => {
                        OPEN.with(|o| o.borrow_mut().take());
                        window.remove_window();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(body)
    }
}
