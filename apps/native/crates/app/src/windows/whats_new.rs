//! What's New on Windows: the macOS sheet's two layouts, drawn in GPUI on a
//! [`pm_shell::sheet::view`] sheet with the same geometry.
use super::{
    APP_TILE, CARD_RADIUS, FOOTER_HEIGHT, HERO_HEIGHT, HERO_OVERLAP, ICON_BOX, ICON_GAP,
    ROW_PAD_X, ROW_PAD_Y, SHEET_WIDTH, SIDE_INSET, TITLE_INSET, WhatsNewContent,
};
use crate::platform::NSWindow;
use gpui::{prelude::*, *};
use pm_design::{Colors, Ink, Scheme, Tokens};
use pm_shell::kit::ink;
use pm_shell::sheet::{SheetEnd, wrapped_height};
use std::sync::Arc;

/// Text lines sit 1.3 × their size apart, as the sheet measures them.
const LEADING: f32 = 1.3;

struct Row {
    y: f32,
    height: f32,
    title_h: f32,
    sub_h: f32,
}
struct Layout {
    header_y: f32,
    title_h: f32,
    summary_h: f32,
    badge_w: f32,
    card_y: f32,
    card_h: f32,
    rows: Vec<Row>,
    footer_y: f32,
    total_h: f32,
}

fn line_width(text: &str, size: f32, weight: FontWeight, window: &Window) -> f32 {
    let run = TextRun {
        len: text.len(),
        font: Font {
            weight,
            ..font(".SystemUIFont")
        },
        color: black(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    let line = window
        .text_system()
        .shape_line(SharedString::from(text.to_owned()), px(size), &[run]);
    f32::from(line.width()).ceil()
}

fn line_height(size: f32) -> f32 {
    (size * LEADING).ceil()
}

/// The macOS sheet's `measure`, against GPUI's text shaping.
fn measure(content: &WhatsNewContent, t: &Tokens, has_image: bool, window: &Window) -> Layout {
    let ts = &t.text_size;
    let wh = |text: &str, size: f32, weight: FontWeight, width: f32| {
        wrapped_height(text, size, weight, width, window).ceil()
    };
    let card_w = (SHEET_WIDTH - 2. * SIDE_INSET) as f32;
    let copy_w = card_w - (2. * ROW_PAD_X + ICON_BOX + ICON_GAP) as f32;
    let badge_w = line_width(&content.version_badge, ts.xs, FontWeight::MEDIUM, window) + 16.;
    let (header_y, title_h, summary_h, card_y);
    if has_image {
        header_y = (HERO_HEIGHT - HERO_OVERLAP) as f32;
        let text_w = card_w - 2. * TITLE_INSET as f32;
        title_h = wh(&content.title, ts.x2l - 1., FontWeight::SEMIBOLD, text_w);
        summary_h = wh(&content.summary, ts.sm, FontWeight::NORMAL, text_w);
        card_y = header_y + line_height(ts.xs) + 4. + title_h + 6. + summary_h + 14.;
    } else {
        header_y = 22.;
        let text_w = card_w - 2. * TITLE_INSET as f32 - APP_TILE as f32 - 10. - badge_w - 12.;
        title_h = wh(&content.title, ts.xl - 1., FontWeight::SEMIBOLD, text_w);
        summary_h = wh(&content.summary, ts.xs, FontWeight::MEDIUM, text_w);
        card_y = header_y + (APP_TILE as f32).max(title_h + 2. + summary_h) + 14.;
    }
    let mut rows = Vec::with_capacity(content.highlights.len());
    let mut row_y = 0.;
    for item in &content.highlights {
        let title_h = wh(&item.title, ts.sm, FontWeight::MEDIUM, copy_w);
        let sub_h = wh(&item.subtitle, ts.xs, FontWeight::NORMAL, copy_w);
        let copy_h = title_h + if sub_h > 0. { 2. + sub_h } else { 0. };
        let height = (copy_h.max(ICON_BOX as f32) + 2. * ROW_PAD_Y as f32).ceil();
        rows.push(Row {
            y: row_y,
            height,
            title_h,
            sub_h,
        });
        row_y += height;
    }
    let footer_y = card_y + row_y + 16.;
    Layout {
        header_y,
        title_h,
        summary_h,
        badge_w,
        card_y,
        card_h: row_y,
        rows,
        footer_y,
        total_h: (footer_y + FOOTER_HEIGHT as f32 + SIDE_INSET as f32).ceil(),
    }
}

fn cover_picture(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    pm_shell::symbol::picture(image.width(), image.height(), image.into_raw())
}

/// Presents the What's New sheet attached to `owner`.
pub fn present(owner: &NSWindow, content: WhatsNewContent, tokens: &Tokens) {
    let cover = content.cover_image.as_deref().and_then(cover_picture);
    let has_image = cover.is_some();
    let measured = content.clone();
    let t = tokens.clone();
    let tokens = tokens.clone();
    pm_shell::sheet::view(
        owner,
        SHEET_WIDTH as f32,
        move |window| measure(&measured, &t, has_image, window).total_h,
        move |end, window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window, cx);
            WhatsNew {
                layout: measure(&content, &tokens, has_image, window),
                content,
                tokens,
                cover,
                focus,
                end,
            }
        },
    );
}

struct WhatsNew {
    content: WhatsNewContent,
    tokens: Tokens,
    cover: Option<Arc<RenderImage>>,
    layout: Layout,
    focus: FocusHandle,
    end: SheetEnd,
}

/// Text at `size` and `weight`, its lines 1.3 × apart.
fn text(s: &str, size: f32, weight: FontWeight, color: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * LEADING))
        .font_weight(weight)
        .text_color(rgb(color))
        .child(s.to_owned())
}

fn at(x: f32, y: f32, w: f32, h: f32) -> Div {
    div().absolute().left(px(x)).top(px(y)).w(px(w)).h(px(h))
}

/// The version pill: `fill` and `edge` around `ink`-coloured digits.
fn pill(label: &str, size: f32, rect: Bounds<f32>, fill: Rgba, edge: Rgba, color: u32, alpha: f32) -> Div {
    at(rect.origin.x, rect.origin.y, rect.size.width, rect.size.height)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(fill)
        .border(px(0.5))
        .border_color(edge)
        .text_size(px(size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink(color, alpha))
        .child(label.to_owned())
}

impl Render for WhatsNew {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.tokens;
        let ts = &t.text_size;
        let c = &t.colors;
        let marks = Ink::new();
        let dark = t.scheme == Scheme::Dark;
        let l = &self.layout;
        let width = SHEET_WIDTH as f32;
        let card_x = SIDE_INSET as f32;
        let card_w = width - 2. * card_x;
        let badge_h = line_height(ts.xs) + 6.;
        let mut sheet = div()
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(c.window))
            .font_family(".SystemUIFont")
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, _| {
                if matches!(e.keystroke.key.as_str(), "enter" | "escape") {
                    this.end.end();
                }
            }));

        if let Some(cover) = self.cover.clone() {
            // Full-bleed cover, melting into the sheet through the macOS
            // fade's stops (0, .04, .36, .82, 1 at 0, .36, .58, .80, 1).
            let hero = HERO_HEIGHT as f32;
            sheet = sheet.child(
                at(0., 0., width, hero)
                    .child(img(ImageSource::Render(cover)).size_full().object_fit(ObjectFit::Fill)),
            );
            let stops = [(0.0, 0.0), (0.36, 0.04), (0.58, 0.36), (0.80, 0.82), (1.0, 1.0)];
            for pair in stops.windows(2) {
                let ((y0, a0), (y1, a1)) = (pair[0], pair[1]);
                sheet = sheet.child(at(0., hero * y0, width, hero * (y1 - y0) + 0.5).bg(
                    linear_gradient(
                        180.,
                        linear_color_stop(ink(c.window, a0), 0.),
                        linear_color_stop(ink(c.window, a1), 1.),
                    ),
                ));
            }
            let night = Colors::of(Scheme::Dark);
            sheet = sheet.child(pill(
                &self.content.version_badge,
                ts.xs,
                Bounds {
                    origin: point(width - 14. - l.badge_w, 14.),
                    size: size(l.badge_w, badge_h),
                },
                ink(night.window, 0.62),
                ink(night.text, 0.16),
                night.text,
                0.9,
            ));
            let tx = card_x + TITLE_INSET as f32;
            let tw = card_w - 2. * TITLE_INSET as f32;
            let kicker_h = line_height(ts.xs);
            let mut y = l.header_y;
            sheet = sheet.child(
                at(tx, y, tw, kicker_h).child(text("What’s New", ts.xs, FontWeight::MEDIUM, c.muted)),
            );
            y += kicker_h + 4.;
            sheet = sheet.child(at(tx, y, tw, l.title_h).child(text(
                &self.content.title,
                ts.x2l - 1.,
                FontWeight::SEMIBOLD,
                c.text,
            )));
            y += l.title_h + 6.;
            sheet = sheet.child(at(tx, y, tw, l.summary_h).child(text(
                &self.content.summary,
                ts.sm,
                FontWeight::NORMAL,
                c.secondary,
            )));
        } else {
            let tile = APP_TILE as f32;
            let hx = card_x + TITLE_INSET as f32;
            let hy = l.header_y;
            sheet = sheet.child(at(hx, hy, tile, tile).child(pm_shell::brand::app_icon(
                tile,
                dark,
                window.scale_factor(),
            )));
            let pill_x = card_x + card_w - TITLE_INSET as f32 - l.badge_w;
            sheet = sheet.child(pill(
                &self.content.version_badge,
                ts.xs,
                Bounds {
                    origin: point(pill_x, hy + (tile - badge_h) / 2.),
                    size: size(l.badge_w, badge_h),
                },
                ink(c.panel, 1.),
                ink(c.text, marks.edge),
                c.muted,
                1.,
            ));
            let tx = hx + tile + 10.;
            let tw = pill_x - 12. - tx;
            let ty = hy + ((tile - (l.title_h + 2. + l.summary_h)) / 2.).max(0.);
            sheet = sheet
                .child(at(tx, ty, tw, l.title_h).child(text(
                    &self.content.title,
                    ts.xl - 1.,
                    FontWeight::SEMIBOLD,
                    c.text,
                )))
                .child(at(tx, ty + l.title_h + 2., tw, l.summary_h).child(text(
                    &self.content.summary,
                    ts.xs,
                    FontWeight::MEDIUM,
                    c.muted,
                )));
        }

        // The grouped highlights card (`FormGroup`).
        sheet = sheet.child(
            at(card_x, l.card_y, card_w, l.card_h)
                .rounded(px(CARD_RADIUS as f32))
                .bg(rgb(c.panel))
                .border(px(0.5))
                .border_color(ink(c.text, if dark { 0.08 } else { 0.09 })),
        );
        let well_x = card_x + ROW_PAD_X as f32;
        let copy_x = well_x + (ICON_BOX + ICON_GAP) as f32;
        let copy_w = card_x + card_w - ROW_PAD_X as f32 - copy_x;
        let icon = ICON_BOX as f32;
        for (i, (item, row)) in self.content.highlights.iter().zip(&l.rows).enumerate() {
            let ry = l.card_y + row.y;
            if i > 0 {
                sheet = sheet.child(at(copy_x, ry, copy_w, 0.5).bg(ink(c.text, marks.well)));
            }
            let symbol = pm_shell::symbol::symbol(
                &item.symbol,
                15.,
                pm_shell::symbol::Weight::Regular,
                c.secondary,
                window,
            );
            sheet = sheet.child(
                at(well_x, ry + (row.height - icon) / 2., icon, icon)
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(ink(c.text, marks.well))
                    .border(px(0.5))
                    .border_color(ink(c.text, marks.edge))
                    .child(symbol),
            );
            let block = row.title_h + if row.sub_h > 0. { 2. + row.sub_h } else { 0. };
            let cy = ry + (row.height - block) / 2.;
            sheet = sheet.child(at(copy_x, cy, copy_w, row.title_h).child(text(
                &item.title,
                ts.sm,
                FontWeight::MEDIUM,
                c.text,
            )));
            if row.sub_h > 0. {
                sheet = sheet.child(at(copy_x, cy + row.title_h + 2., copy_w, row.sub_h).child(
                    text(&item.subtitle, ts.xs, FontWeight::NORMAL, c.muted),
                ));
            }
        }

        // Footer: the quiet `Release Notes ↗` on the left, the accent
        // `Continue` push button (Return, Escape) on the right.
        let footer = FOOTER_HEIGHT as f32;
        let notes = "Release Notes ↗";
        let notes_w = line_width(notes, ts.sm, FontWeight::NORMAL, window) + 8.;
        let url = self.content.releases_url.clone();
        sheet = sheet.child(
            at(card_x + TITLE_INSET as f32 - 2., l.footer_y + 2., notes_w, footer - 4.)
                .id("whats-new-notes")
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(ts.sm))
                .text_color(rgb(c.muted))
                .active(|s| s.opacity(0.6))
                .child(notes)
                .on_click(move |_, _, _| {
                    crate::platform::open_url(&url);
                }),
        );
        // A push button's frame holds a 22pt bezel inset 6pt each side.
        let frame_w = (line_width("Continue", ts.sm, FontWeight::MEDIUM, window) + 32.).max(88.);
        let end = self.end.clone();
        sheet.child(
            at(width - card_x - frame_w + 6., l.footer_y + (footer - 22.) / 2., frame_w - 12., 22.)
                .id("whats-new-continue")
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.metrics.control_radius))
                .bg(rgb(c.accent))
                .text_color(rgb(c.selected_text))
                .text_size(px(ts.sm))
                .cursor_pointer()
                .active(|s| s.opacity(0.85))
                .child("Continue")
                .on_click(move |_, _, _| end.end()),
        )
    }
}
