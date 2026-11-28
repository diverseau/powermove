//! The transport feed on Windows, as `install` is on macOS: the display
//! link paces the viewer, the output binding publishes the viewer slot's
//! size, and each tick sets what the shell's transport overlay draws (the
//! playhead, the timecodes and the skimmer) — a frame of the overlay alone
//! when it changed, never a frame of the panels while playing (S3).
use super::{
    ExtensionNotice, Slot, failures_line, layer_failure_source, placeholder_kept,
    record_layer_failures, scrub_shown, shown_at,
};
use crate::playhead::{Playhead, Skimmer};
use crate::session::Controller;
use crate::viewer_layer::ViewerLayerExt;
use gpui::*;
use pm_shell::transport::{Label, Transport};
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// The timecode's box: exactly the width of `00:00:00:00` in the timecode
/// font (tabular digits, so every time fits), the slot the timeline's
/// readout keeps for it.
pub fn timecode_slot(t: &pm_design::Tokens) -> Slot {
    let size = t.typography.timecode;
    // Measured by the transport's window once per size; until then the
    // system face's tabular digits (0.55 em) and colons (0.27 em).
    let text = CLOCK.with(|c| c.get().filter(|(at, _)| *at == size).map(|(_, w)| w))
        .unwrap_or(size * (8. * 0.55 + 3. * 0.27));
    Slot {
        w: text.ceil() + t.metrics.border,
        h: (size * t.typography.dense_leading).ceil(),
    }
}
thread_local! {
    /// `00:00:00:00`'s measured width, by timecode size.
    static CLOCK: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
}
/// Measures the timecode in `window`'s text system, for every slot after.
fn measure_clock(t: &pm_design::Tokens, window: &Window) -> Slot {
    let size = t.typography.timecode;
    let width = pm_shell::transport::text_width("00:00:00:00", size, 500, window);
    CLOCK.with(|c| c.set(Some((size, width))));
    timecode_slot(t)
}

/// A `width` pt outline just outside the composition frame, shown only
/// when the comp cannot be told from the surround.
#[derive(Default)]
pub struct FrameOutline;
impl FrameOutline {
    pub fn show(&mut self, host: &pm_shell::Host, visible: bool, color: u32, width: f32) {
        host.viewer_outline.set(visible.then_some((color, width)));
    }
}

/// The picture a project's viewer shows from when its viewer is bound until
/// its first real frame (PM-384): the frame the viewer last showed for it.
struct Placeholder {
    image: Arc<RenderImage>,
    doc_id: u64,
}
impl Placeholder {
    fn over(poster: &std::path::Path, doc_id: u64) -> Option<Self> {
        let image = image::open(poster).ok()?.to_rgba8();
        let image = pm_shell::symbol::picture(image.width(), image.height(), image.into_raw())?;
        Some(Self { image, doc_id })
    }
}

/// Shows `shown` and the placeholder in `host`'s overlay, and asks for a
/// frame of it when either changed.
fn present(
    host: &pm_shell::Host,
    shown: &Transport,
    placeholder: Option<&Arc<RenderImage>>,
    cx: &mut App,
) {
    let mut changed = host.set_transport(shown.clone());
    let mut picture = host.viewer_placeholder.borrow_mut();
    if picture.as_ref().map(Arc::as_ptr) != placeholder.map(Arc::as_ptr) {
        *picture = placeholder.cloned();
        changed = true;
    }
    drop(picture);
    if changed && let Some(window) = host.window.handle() {
        let _ = window.update(cx, |_, window, _| window.refresh());
    }
}

pub fn install(entity: &Entity<Controller>, cx: &mut App) {
    let host = entity.read(cx).host.clone();
    let hwnd = host.borrow().window.hwnd();
    let window = host.borrow().window.handle();
    let mut playhead = Playhead::new();
    let mut skimmer = Skimmer::new();
    let (tx, rx) = async_channel::bounded(1);
    // Home placing or lifting its cover moves the playhead without a tick.
    let wake = tx.clone();
    entity.update(cx, |v, _| v.playback_wake = Some(wake));
    let size_wake = tx.clone();
    let ticks = Rc::new(RefCell::new(None));
    let pending = ticks.clone();
    let tick_tx = tx.clone();
    let hz = std::env::var("PM_NATIVE_VERIFY_HZ")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120.);
    let link = pm_engine_service::layers::DisplayLink::new(
        hwnd,
        hz,
        Rc::new(move |target, interval| {
            *pending.borrow_mut() = Some((target, interval));
            let _ = tick_tx.try_send(());
        }),
    );
    let notifications = entity.read(cx).engine.notifications();
    cx.spawn(async move |_| {
        while notifications.recv().await.is_ok() {
            if tx.send(()).await.is_err() {
                break;
            }
        }
    })
    .detach();
    let current = Rc::new(RefCell::new(None::<pm_engine_service::Viewer>));
    let placed = current.clone();
    let main_output = entity.read(cx).main_output.clone();
    let crop = host.borrow().viewer_crop.clone();
    let crop_read = crop.clone();
    let publish_output: Rc<dyn Fn(pm_engine_service::Output)> = Rc::new(move |output| {
        // Zoomed past its pane, the drawable is a window onto the canvas.
        let output = pm_engine_service::Output {
            crop: crop_read.get().map(
                |[x, y, canvas_width, canvas_height]| pm_engine_service::Crop {
                    x,
                    y,
                    canvas_width,
                    canvas_height,
                },
            ),
            ..output
        };
        main_output.set(Some(output));
        if let Some(v) = &*placed.borrow() {
            let _ = v.configure(output);
        }
    });
    let main_output = entity.read(cx).main_output.clone();
    // A project owns this binding and its layer. Home must not keep the
    // old layer's drawables alive through the window-lifetime feed.
    let mut binding = None::<pm_engine_service::layers::OutputBinding>;
    let mut bound_layer = None;
    let mut last_crop = None;
    let weak = entity.downgrade();
    // The viewer's last status line shown (an error, or what a frame leaves
    // out): set when it changes, cleared only while no other message
    // replaced it.
    let mut shown = None::<String>;
    let mut extension_notice = ExtensionNotice::default();
    let mut studio_status = None;
    let mut measured = None::<(f32, Slot)>;
    let mut last_playing_event = None::<bool>;
    // The display link's next vsync (host seconds): where a playing playhead
    // and timecode will be seen, rather than where the last sample stood.
    let mut vsync = None::<f64>;
    let mut placeholder = None::<Placeholder>;
    let mut overlay = Transport::default();
    cx.spawn(async move |cx| {
        loop {
            if rx.recv().await.is_err() {
                break;
            }
            let alive = weak.update(cx, |v, cx| {
                let Some(viewer) = &v.viewer else {
                    link.set_paused(true);
                    *current.borrow_mut() = None;
                    binding = None;
                    placeholder = None;
                    // A closed project (Home stays in the window) leaves no playhead.
                    playhead.hide();
                    skimmer.hide();
                    overlay = Transport::default();
                    present(&host.borrow(), &overlay, None, cx);
                    return;
                };
                let new_viewer = current.borrow().as_ref().map(|v| v.identity()) != Some(viewer.identity());
                let layer = host.borrow().viewer_layer();
                if new_viewer || bound_layer != Some(layer.id()) {
                    bound_layer = Some(layer.id());
                    *current.borrow_mut() = Some(viewer.clone());
                    // The slot's new size (or crop) wakes the feed to publish it.
                    let sized = layer.clone();
                    let wake = size_wake.clone();
                    host.borrow().viewer.on_sized(Rc::new(move |width, height| {
                        sized.set_drawable_size(width, height);
                        let _ = wake.try_send(());
                    }));
                    let fresh = pm_engine_service::layers::OutputBinding::new(
                        hwnd,
                        layer.clone(),
                        publish_output.clone(),
                    );
                    fresh.sync();
                    binding = Some(fresh);
                    // The opening project's last picture stands in until its
                    // first frame, also across a viewer bound again for the
                    // same document before that frame (PM-384).
                    let doc = v.published.as_ref().map(|p| p.snapshot.doc_id);
                    let poster = v.viewer_poster.take();
                    if !placeholder_kept(placeholder.as_ref().map(|p| p.doc_id), poster.is_some(), doc) {
                        placeholder = poster.zip(doc).and_then(|(poster, doc)| Placeholder::over(&poster, doc));
                    }
                    crate::diag::line(serde_json::json!({"placeholder": placeholder.is_some()}));
                    if std::env::var_os("PM_ENGINE_TRACE").is_some() {
                        let _ = viewer.command(pm_protocol::clock::TransportCommand::SetLoop {
                            range: Some(pm_protocol::common::TickRange {
                                start: pm_protocol::common::Ticks::ZERO,
                                end: pm_protocol::common::Ticks::new(
                                    (v.duration() * pm_protocol::common::TICKS_PER_SECOND as f64) as i64,
                                )
                                .unwrap_or(pm_protocol::common::Ticks::from_whole_seconds(1)),
                            }),
                        });
                    }
                }
                if let Some(binding) = &binding {
                    binding.poll();
                }
                // A new crop alone (a pan) publishes the output again with it.
                if crop.get() != last_crop {
                    last_crop = crop.get();
                    if let Some(output) = main_output.get() {
                        publish_output(output);
                    }
                }
                if let Some((target, interval)) = ticks.borrow_mut().take() {
                    vsync = Some(target);
                    let _ = viewer.display_tick(target, interval);
                }
                let status = viewer.status();
                if status.frame.as_ref().is_some_and(|f| {
                    v.published.as_ref().is_some_and(|p| f.stamp.doc_id == p.snapshot.doc_id)
                        && f.gpu_ok
                        && f.completion_host_seconds.is_some()
                }) {
                    v.pro_media.first_frame_ready();
                }
                if status.frame.as_ref().is_some_and(|frame| {
                    frame.gpu_ok
                        && !frame.stand_ins
                        && viewer.stamp().is_some_and(|stamp| {
                            frame.stamp.generation == stamp.generation
                                && frame.stamp.revision == stamp.revision
                                && frame.stamp.doc_id == stamp.doc_id
                        })
                }) {
                    host.borrow_mut().reveal_viewer_raster();
                }
                let next_studio_status = (status.refine_progress, status.export_estimate.clone());
                if studio_status.as_ref() != Some(&next_studio_status) {
                    studio_status = Some(next_studio_status);
                    v.update_builtins(cx);
                }
                v.tell_presented(status.frame.as_ref());
                v.watch_still(status.frame.as_ref(), cx);
                // The front window's restored project is on screen: the
                // other restored windows open theirs now.
                if status.frame.as_ref().is_some_and(|f| {
                    v.published.as_ref().is_some_and(|p| p.snapshot.doc_id == f.stamp.doc_id)
                }) {
                    v.release_front();
                }
                if placeholder.as_ref().is_some_and(|p| {
                    status.frame.as_ref().is_some_and(|f| f.stamp.doc_id == p.doc_id)
                }) {
                    placeholder = None;
                    crate::diag::line(serde_json::json!({"placeholder": "first frame"}));
                }
                if !status.layer_failures.is_empty() {
                    let contributions = v.extensions.host.as_ref().and_then(|host| host.contributions());
                    record_layer_failures(&mut v.errors.borrow_mut(), &status.layer_failures, |failure| {
                        layer_failure_source(failure, v.published.as_deref(), contributions.as_deref())
                    });
                }
                // Run through the audio-start wait too: its vsync phase places the start.
                link.set_paused(!status.wants_display);
                // One readable line; a longer report goes to Window ▸ Error Log.
                let line = status
                    .error
                    .as_ref()
                    .map(|e| {
                        let (first, rest) = e.split_once('\n').unwrap_or((e, ""));
                        if rest.trim().is_empty() {
                            format!("Viewer: {first}")
                        } else {
                            crate::error_log::shared(cx).borrow_mut().push("Viewer", e);
                            format!("Viewer: {first} Details are in Window ▸ Error Log.")
                        }
                    })
                    .or_else(|| extension_notice.line(&status))
                    .or_else(|| failures_line(&status, v.published.as_deref()))
                    .or_else(|| status.notice());
                if line != shown {
                    // Layers newly left out (or back): Properties marks them.
                    v.update_builtins(cx);
                    match &line {
                        Some(text) => {
                            v.message = text.clone();
                            cx.notify();
                        }
                        None if shown.as_ref() == Some(&v.message) => {
                            v.message.clear();
                            cx.notify();
                        }
                        None => {}
                    }
                    shown = line;
                }
                v.tick_builtins(cx);
                if let Some(clock) = status.clock {
                    v.watch_run(&clock);
                    v.sync_popout(&clock);
                    v.sync_studio_pane_clock(&clock);
                }
                v.sync_studio_panes(cx);
                if let Some(clock) = status.clock {
                    // Shuttling is a run too: the live timecode shows at every speed.
                    let playing = status.wants_display && clock.state != pm_protocol::clock::TransportState::Stopped;
                    let playing_now = v.playing();
                    if last_playing_event != Some(playing_now) {
                        last_playing_event = Some(playing_now);
                        if let Some(runtime) = &v.builtins.runtime {
                            let seconds = clock.media_time.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64;
                            runtime.emit_event(
                                "playback",
                                &serde_json::json!({
                                    "playing": playing_now,
                                    "time": seconds,
                                    "rate": clock.rate.num as f64 / clock.rate.den.max(1) as f64,
                                }),
                            );
                        }
                    }
                    // Playing, the head and timecode show the time at the vsync this
                    // tick lands on; scrubbing the ruler, where the pointer asked
                    // (PM-310). Never before the sample itself.
                    let clock = scrub_shown(clock, playing, v.builtins.scrubbing.then_some(v.builtins.scrub_time).flatten());
                    let at = shown_at(&clock, vsync, playing);
                    let head_time = clock.media_time_at(at);
                    let rate = v.rate;
                    let label = pm_time::timecode::TimecodeFormat::for_rate(rate).format(rate.frame_of(head_time.get()));
                    let tokens = v.host.borrow().tokens.clone();
                    let metrics = tokens.metrics;
                    let geometry = v.builtins.timeline_place;
                    let seconds = head_time.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64;
                    // Playing, the timeline pages to keep its head in sight (v1).
                    if playing && let Some(t) = &v.builtins.timeline {
                        t.update(cx, |t, cx| t.follow_playhead(seconds, cx));
                    }
                    let (pps, scroll_time, column) = v.builtins.timeline.as_ref().map_or((100., 0., 0.), |t| t.read(cx).time_mapping());
                    // The playhead ends where the tracks do, above the bottom bar.
                    let bar = v.builtins.timeline.as_ref().map_or(0., |t| t.read(cx).bar_height()) as f32;
                    let offset = column + (seconds - scroll_time) * pps;
                    let viewer_bar = v.builtins.viewer_place;
                    let head_shown = geometry.is_some_and(|(r, _)| offset >= column && offset <= r.w as f64);
                    // Measured once per timecode size, never per tick.
                    if measured.as_ref().is_none_or(|(size, _)| *size != tokens.typography.timecode)
                        && let Some(window) = window
                        && let Ok(slot) = window.update(cx, |_, w, _| measure_clock(&tokens, w))
                    {
                        measured = Some((tokens.typography.timecode, slot));
                    }
                    let (slot_w, slot_h) = measured.as_ref().map_or((0., 0.), |(_, s)| (s.w, s.h));
                    let text = |bounds: [f32; 4]| Label {
                        text: label.clone(),
                        bounds,
                        size: tokens.typography.timecode,
                        weight: 500,
                        // The text ink, as the paused readout (the accent marks the playhead alone).
                        color: tokens.colors.text,
                        ground: None,
                    };
                    // The time is the overlay's paused too: only the open time
                    // field takes its place.
                    let timecode = geometry.and_then(|(r, _)| {
                        v.builtins
                            .views
                            .get("timeline")?
                            .read(cx)
                            .timeline_timecode_bounds(px(r.x + r.w), px(slot_w))
                    });
                    overlay.timecode = timecode.map(|b| {
                        text([f32::from(b.left()), f32::from(b.center().y) - slot_h / 2., slot_w, slot_h])
                    });
                    // With a timeline on screen its head shows the time: the viewer shows none.
                    overlay.viewer_time = viewer_bar
                        .filter(|_| playing && geometry.is_none() && v.timeline_shown != Some(true))
                        .map(|b| text([b.x + metrics.inset, b.y + (metrics.header - slot_h) / 2., slot_w, slot_h]));
                    match geometry {
                        Some((r, y)) if head_shown => {
                            let foot = bar.max(metrics.inset);
                            let tall = (r.h - y - foot).max(0.) as f64;
                            playhead.place(
                                r.x as f64 + offset,
                                seconds * pps,
                                r.x as f64 + column,
                                (r.y + r.h - foot) as f64,
                                metrics.playhead as f64,
                                tall,
                                metrics.ruler as f64,
                                playing,
                                &tokens,
                            );
                            // The Value Graph's readouts ride on the head (v1).
                            let marks = v.builtins.timeline.as_ref().map(|t| t.read(cx).graph_marks(seconds)).unwrap_or_default();
                            playhead.marks(&marks, &tokens);
                        }
                        _ => playhead.hide(),
                    }
                    // The skimmer, as the head: a scroll under a resting pointer
                    // moves the time under it with no panel draw.
                    let skim = v.builtins.timeline.as_ref().and_then(|t| t.read(cx).skimmer_mark());
                    match (geometry, skim) {
                        (Some((r, y)), Some((x, code))) => {
                            skimmer.place(r.x as f64 + x, (r.y + y) as f64, (r.y + r.h) as f64, &code, &tokens)
                        }
                        _ => skimmer.hide(),
                    }
                } else if v.builtins.timeline_place.is_none() {
                    // No clock yet (or none any more): still nothing of a
                    // timeline that is not on screen.
                    overlay.timecode = None;
                    playhead.hide();
                    skimmer.hide();
                }
                (overlay.head, overlay.marks) = playhead.shown();
                overlay.skimmer = skimmer.shown();
                // Shown only once the viewer's ghost is gone: while the panel
                // shows its ghost (the same picture, at its own size), both
                // would show, or neither when the ghost went early.
                let picture = placeholder
                    .as_ref()
                    .filter(|_| !crate::panels::ghost_shows(v, "viewer"))
                    .map(|p| &p.image);
                present(&host.borrow(), &overlay, picture, cx);
            });
            if alive.is_err() {
                break;
            }
        }
    })
    .detach();
}
