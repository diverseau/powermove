//! Opens a window with the Windows platform: a smoke test for the backend.
use std::rc::Rc;

use gpui::{App, Application, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size};

struct Hello;

impl Render for Hello {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .justify_center()
            .items_center()
            .bg(rgb(0x1e1e1e))
            .text_xl()
            .text_color(rgb(0xffffff))
            .child("Powermove on Windows")
            .child(div().size_16().rounded_xl().bg(rgb(0x0a84ff)))
    }
}

fn main() {
    let platform = gpui_ce_windows::WindowsPlatform::new(false).expect("Windows platform");
    Application::with_platform(Rc::new(platform)).run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(480.), px(320.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Hello),
        )
        .unwrap();
    });
}
