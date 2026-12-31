//! Needs a clip of at least 30 s so the `follow` scenario does not run off the
//! end. Run from `apps/desktop-gpui`:
//!   CAP_GPUI_AUTO_EDITOR=<studio .cap> CAP_GPUI_AUTO_TIMELINE_BENCH=1 \
//!     CAP_GPUI_NO_MENUS=1 CAP_GPUI_NO_TRAY=1 CAP_GPUI_MUTE_AUDIO=1 \
//!     cargo run --release

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use gpui::{AsyncApp, Context, MouseButton, MouseDownEvent, Window, WindowHandle, point, px};

use crate::{
    draw_bench,
    editor_panels::FieldKey,
    editor_sidebar::SidebarTab,
    editor_timeline::{self, TrackKind},
    editor_window::EditorWindow,
};

const WARMUP_FRAMES: usize = 60;
const MEASURED_FRAMES: usize = 300;
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
const READY_POLL: Duration = Duration::from_millis(50);
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const FOLLOW_ZOOM_SECS: f64 = 20.0;
const FOLLOW_START_FRACTION: f64 = 0.82;
/// A generated transcript for a few minutes of speech, every segment of which
/// has been selected once, so each has its three sidebar fields.
const SEEDED_CAPTION_SEGMENTS: usize = 300;
const SEEDED_KEYSTROKES: usize = 3000;

thread_local! {
    static DRAG_HANDLE_X: Cell<f32> = const { Cell::new(0.) };
}

fn zoom_anchor(duration: f64, seconds: Option<&str>, fraction: Option<&str>) -> f64 {
    if let Some(time) = seconds
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|time| time.is_finite() && *time >= 0.)
    {
        return time.min(duration);
    }
    let fraction = fraction
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .unwrap_or(0.49);
    duration * fraction.clamp(0., 1.)
}

#[derive(Clone, Copy)]
enum Scenario {
    Zoom,
    Tick,
    TickZoomedOut,
    Hover,
    Follow,
    Clean,
    CaptionDownload,
    TickFields,
    LaneHover,
    SegmentDrag,
}

impl Scenario {
    fn label(self) -> &'static str {
        match self {
            Self::Zoom => "zoom",
            Self::Tick => "tick",
            Self::TickZoomedOut => "tick-zoomed-out",
            Self::Hover => "hover",
            Self::Follow => "follow",
            Self::Clean => "clean",
            Self::CaptionDownload => "caption-download",
            Self::TickFields => "tick-fields",
            Self::LaneHover => "lane-hover",
            Self::SegmentDrag => "segment-drag",
        }
    }

    fn prepare(self, view: &mut EditorWindow, window: &mut Window, cx: &mut Context<EditorWindow>) {
        match self {
            Self::Zoom => {
                view.stop_for_measurement(cx);
                let duration = view.total_duration();
                let anchor = zoom_anchor(
                    duration,
                    std::env::var("CAP_GPUI_AUTO_SEEK_TIME").ok().as_deref(),
                    std::env::var("CAP_GPUI_AUTO_SEEK").ok().as_deref(),
                );
                view.seek_to_time(anchor, cx);
                view.bench_zoom_to(editor_timeline::zoom_out_limit(duration), cx);
            }
            Self::Tick => {
                if !view.playing {
                    view.toggle_play(window, cx);
                }
            }
            Self::TickZoomedOut => {
                view.bench_zoom_to(view.total_duration(), cx);
                if !view.playing {
                    view.toggle_play(window, cx);
                }
            }
            Self::Hover => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                view.bench_zoom_to(view.total_duration(), cx);
                view.seek_fraction(0., window, cx);
            }
            Self::Follow => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                view.bench_zoom_to(FOLLOW_ZOOM_SECS, cx);
                view.seek_fraction(FOLLOW_START_FRACTION, window, cx);
                view.toggle_play(window, cx);
            }
            Self::Clean | Self::LaneHover => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                view.bench_zoom_to(view.total_duration(), cx);
            }
            Self::CaptionDownload => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                view.sidebar.tab = SidebarTab::Captions;
                cx.notify();
            }
            Self::TickFields => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                view.sidebar.tab = SidebarTab::Background;
                seed_caption_fields(view, window, cx);
                cx.notify();
                view.toggle_play(window, cx);
            }
            Self::SegmentDrag => {
                if view.playing {
                    view.stop_for_measurement(cx);
                }
                let index = view
                    .bench_seed_segment_drag(SEEDED_KEYSTROKES, SEEDED_CAPTION_SEGMENTS, cx)
                    .expect("timeline-bench: the fixture has no timeline to seed a drag");
                let (start, end) = view
                    .bench_zoom_segment(index)
                    .expect("timeline-bench: the seeded zoom is missing");
                view.seek_to_time(end, cx);
                view.bench_zoom_to(((end - start) * 4.0).max(8.0), cx);
                let (lane, x) = view
                    .bench_zoom_end_handle(index, window.viewport_size().width.into())
                    .expect("timeline-bench: the seeded zoom's end is off screen");
                let event = MouseDownEvent {
                    button: MouseButton::Left,
                    position: point(px(x), px(0.)),
                    click_count: 1,
                    ..Default::default()
                };
                view.track_mouse_down(TrackKind::Zoom, lane, &event, window, cx);
                view.drag_mouse_move(x - 6., true, window, cx);
                DRAG_HANDLE_X.set(x);
            }
        }
    }

    /// Scenarios whose step is an input handler doing real work, so the
    /// step is timed together with the draw it causes.
    fn times_step(self) -> bool {
        matches!(self, Self::SegmentDrag)
    }

    fn step(
        self,
        iteration: usize,
        view: &mut EditorWindow,
        window: &mut Window,
        cx: &mut Context<EditorWindow>,
    ) {
        match self {
            Self::Zoom => {
                let progress = iteration as f64 / (WARMUP_FRAMES + MEASURED_FRAMES - 1) as f64;
                let widest = crate::editor_timeline::zoom_out_limit(view.total_duration());
                let seconds = widest * (3.0 / widest).powf(progress);
                view.bench_zoom_to(seconds, cx);
            }
            Self::Tick | Self::TickZoomedOut | Self::Follow | Self::TickFields => {
                view.invalidate_playback_chrome(window, cx)
            }
            Self::Hover => {
                let viewport_width: f32 = window.viewport_size().width.into();
                let fraction = iteration as f32 / (WARMUP_FRAMES + MEASURED_FRAMES) as f32;
                let x = editor_timeline::content_left()
                    + editor_timeline::content_width(viewport_width) * fraction;
                view.timeline_hover(x, window, cx);
            }
            Self::Clean => {}
            Self::LaneHover => {
                let lane = if iteration.is_multiple_of(2) {
                    TrackKind::Clip
                } else {
                    TrackKind::Zoom
                };
                view.bench_hover_lane(lane, window, cx);
            }
            Self::CaptionDownload if self.control(iteration) => cx.notify(),
            Self::CaptionDownload => view.repaint_caption_download(cx),
            Self::SegmentDrag => {
                let offset = (iteration as f32 * 0.2).sin().abs() * 60.;
                view.drag_mouse_move(DRAG_HANDLE_X.get() - 6. - offset, true, window, cx);
            }
        }
    }

    /// Frames interleaved with the measured ones as an in-process reference:
    /// a whole-editor notify, which is what a download tick used to cost.
    fn control(self, iteration: usize) -> bool {
        matches!(self, Self::CaptionDownload) && iteration % 2 == 1
    }
}

/// In memory only: the segments are never saved, and the fields are created
/// the way selecting each segment in turn would create them.
fn seed_caption_fields(
    view: &mut EditorWindow,
    window: &mut Window,
    cx: &mut Context<EditorWindow>,
) {
    let step = view.total_duration() / SEEDED_CAPTION_SEGMENTS as f64;
    let Some(timeline) = view.project.timeline.as_mut() else {
        panic!("timeline-bench: the fixture has no timeline to seed caption fields");
    };
    timeline.caption_segments = (0..SEEDED_CAPTION_SEGMENTS)
        .map(|index| cap_project::CaptionTrackSegment {
            id: format!("bench-{index}"),
            start: index as f64 * step,
            end: (index as f64 + 0.8) * step,
            text: format!("Caption line {index} with a handful of words"),
            words: Vec::new(),
            fade_duration_override: None,
            linger_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
        })
        .collect();
    for index in 0..SEEDED_CAPTION_SEGMENTS {
        for key in [
            FieldKey::CaptionText(index),
            FieldKey::CaptionStart(index),
            FieldKey::CaptionEnd(index),
        ] {
            view.ensure_field(key, window, cx);
        }
    }
    assert!(
        view.fields.len() >= SEEDED_CAPTION_SEGMENTS * 3,
        "timeline-bench: only {} caption fields were seeded",
        view.fields.len()
    );
}

pub(crate) async fn run(handle: WindowHandle<EditorWindow>, cx: &mut AsyncApp) {
    let scenarios: &[Scenario] = match std::env::var("CAP_GPUI_AUTO_TIMELINE_BENCH").as_deref() {
        Ok("1") => &[
            Scenario::Tick,
            Scenario::TickZoomedOut,
            Scenario::Hover,
            Scenario::Follow,
            Scenario::Clean,
            Scenario::CaptionDownload,
            Scenario::TickFields,
            Scenario::LaneHover,
            Scenario::SegmentDrag,
        ],
        Ok("zoom") => &[Scenario::Zoom],
        _ => return,
    };

    let started = Instant::now();
    loop {
        let ready = handle
            .update(cx, |view, _, _| {
                let (mic, system) = view.has_waveforms();
                view.latest_frame.is_some()
                    && (mic || system || view.has_imported_waveforms())
                    && view.imported_waveforms_settled()
            })
            .unwrap_or(false);
        if ready {
            println!(
                "timeline-bench: benchmark-readiness-wait-ms {:.3}",
                started.elapsed().as_secs_f64() * 1000.
            );
            break;
        }
        if started.elapsed() > READY_TIMEOUT {
            eprintln!(
                "timeline-bench: no rendered frame and waveforms within {}s",
                READY_TIMEOUT.as_secs()
            );
            std::process::exit(1);
        }
        cx.background_executor().timer(READY_POLL).await;
    }

    let Ok(header) = handle.update(cx, |view, window, _| {
        let viewport_width: f32 = window.viewport_size().width.into();
        let content_width = editor_timeline::content_width(viewport_width);
        let (mic, system) = view.has_waveforms();
        format!(
            "timeline-bench: viewport {viewport_width:.0}px, content {content_width:.0}px, \
             clip {:.1}s, mic {mic}, system {system}, imported {}, target {} samples/path",
            view.total_duration(),
            view.has_imported_waveforms(),
            editor_timeline::waveform_sample_count(f64::from(content_width)),
        )
    }) else {
        eprintln!("timeline-bench: the editor window closed");
        std::process::exit(1);
    };
    println!("{header}");

    for &scenario in scenarios {
        if handle
            .update(cx, |view, window, cx| scenario.prepare(view, window, cx))
            .is_err()
        {
            eprintln!("timeline-bench: the editor window closed");
            std::process::exit(1);
        }

        let mut draw_us = Vec::with_capacity(MEASURED_FRAMES);
        let mut step_us = Vec::with_capacity(MEASURED_FRAMES);
        let mut control_us = Vec::new();
        let mut built = 0;
        let mut reused = 0;
        for iteration in 0..WARMUP_FRAMES + MEASURED_FRAMES {
            cx.background_executor().timer(FRAME_INTERVAL).await;
            // The step gets its own update so the notifies it queues for
            // observers (each editor section observes the editor) are flushed
            // into the timed draw instead of the next, untimed, frame.
            let step_started = Instant::now();
            let before = handle
                .update(cx, |view, window, cx| {
                    scenario.step(iteration, view, window, cx);
                    view.waveform_cache_stats()
                })
                .ok();
            let step_elapsed = step_started.elapsed();
            let elapsed = cx.update(|cx| {
                let before = before?;
                let elapsed = draw_bench::timed_draw(handle.into(), cx)?;
                let after = handle
                    .update(cx, |view, _, _| view.waveform_cache_stats())
                    .ok()?;
                Some((
                    elapsed,
                    after.builds.saturating_sub(before.builds),
                    after.hits.saturating_sub(before.hits),
                ))
            });
            if iteration >= WARMUP_FRAMES
                && let Some((elapsed, draw_built, draw_reused)) = elapsed
            {
                if scenario.control(iteration) {
                    control_us.push(elapsed.as_secs_f64() * 1e6);
                    continue;
                }
                if scenario.times_step() {
                    step_us.push(step_elapsed.as_secs_f64() * 1e6);
                    draw_us.push((step_elapsed + elapsed).as_secs_f64() * 1e6);
                } else {
                    draw_us.push(elapsed.as_secs_f64() * 1e6);
                }
                built += draw_built;
                reused += draw_reused;
            }
        }

        if draw_us.len() + control_us.len() < MEASURED_FRAMES {
            eprintln!(
                "timeline-bench: only {} of {MEASURED_FRAMES} {} draws completed",
                draw_us.len() + control_us.len(),
                scenario.label()
            );
            std::process::exit(1);
        }
        draw_bench::report("timeline-bench", scenario.label(), &mut draw_us);
        if !step_us.is_empty() {
            let label = format!("{}-input", scenario.label());
            draw_bench::report("timeline-bench", &label, &mut step_us);
            if handle
                .update(cx, |view, window, cx| {
                    view.drag_mouse_up(window, cx);
                    view.pending_save().borrow_mut().discard();
                })
                .is_err()
            {
                eprintln!("timeline-bench: the editor window closed");
                std::process::exit(1);
            }
        }
        if !control_us.is_empty() {
            let label = format!("{}-full-notify", scenario.label());
            draw_bench::report("timeline-bench", &label, &mut control_us);
        }
        println!(
            "timeline-bench: {} waveform paths built {built} / reused {reused} in {} timed draws",
            scenario.label(),
            draw_us.len()
        );
    }

    if !scenarios
        .iter()
        .any(|scenario| matches!(scenario, Scenario::TickFields))
    {
        std::process::exit(0);
    }

    // The visible case models the production sidebar on the Captions tab with
    // caption 0 selected. `TickFields` seeds the fields without changing the
    // tab, so set that state explicitly before either sync loop.
    let Ok(()) = handle.update(cx, |view, _, cx| {
        view.sidebar.tab = SidebarTab::Captions;
        view.selection = Some(crate::editor_edits::Selection::single(
            editor_timeline::TrackKind::Caption,
            0,
        ));
        cx.notify();
    }) else {
        eprintln!("timeline-bench: the editor window closed");
        std::process::exit(1);
    };

    // The per-render field sync on its own, with the seeded fields in place.
    let mut sync_us = Vec::with_capacity(MEASURED_FRAMES);
    for iteration in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        let Ok((elapsed, fields)) = handle.update(cx, |view, window, cx| {
            if view.playing {
                view.stop_for_measurement(cx);
            }
            let started = Instant::now();
            view.sync_fields(window, cx);
            (started.elapsed(), view.fields.len())
        }) else {
            eprintln!("timeline-bench: the editor window closed");
            std::process::exit(1);
        };
        if iteration == 0 {
            println!("timeline-bench: sync-fields over {fields} fields");
        }
        if iteration >= WARMUP_FRAMES {
            sync_us.push(elapsed.as_secs_f64() * 1e6);
        }
    }
    draw_bench::report("timeline-bench", "sync-fields", &mut sync_us);

    // The production path over the same seeded state: the Captions tab with
    // caption 0 selected makes `prepare_sidebar_fields` list exactly these
    // three keys (`TrackKind::Caption`'s arm), so this is what a render now
    // syncs. The
    // all-fields case above is the faithful old path. The keys are written out
    // rather than derived by calling `prepare_sidebar_fields` because that
    // call would also time key derivation and field creation, not the sync.
    let visible = [
        FieldKey::CaptionText(0),
        FieldKey::CaptionStart(0),
        FieldKey::CaptionEnd(0),
    ];
    let Ok(missing) = handle.update(cx, |view, _, _| {
        visible
            .iter()
            .filter(|key| !view.fields.contains_key(key))
            .count()
    }) else {
        eprintln!("timeline-bench: the editor window closed");
        std::process::exit(1);
    };
    assert_eq!(
        missing, 0,
        "timeline-bench: the visible caption fields were not seeded"
    );
    let mut visible_sync_us = Vec::with_capacity(MEASURED_FRAMES);
    for iteration in 0..WARMUP_FRAMES + MEASURED_FRAMES {
        let Ok(elapsed) = handle.update(cx, |view, window, cx| {
            if view.playing {
                view.stop_for_measurement(cx);
            }
            let started = Instant::now();
            view.sync_visible_fields(&visible, window, cx);
            started.elapsed()
        }) else {
            eprintln!("timeline-bench: the editor window closed");
            std::process::exit(1);
        };
        if iteration >= WARMUP_FRAMES {
            visible_sync_us.push(elapsed.as_secs_f64() * 1e6);
        }
    }
    println!(
        "timeline-bench: sync-visible-fields over {} fields",
        visible.len()
    );
    draw_bench::report(
        "timeline-bench",
        "sync-visible-fields",
        &mut visible_sync_us,
    );

    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::zoom_anchor;

    #[test]
    fn invalid_zoom_seeks_fall_back_to_the_fraction_then_the_default() {
        assert_eq!(zoom_anchor(1500., None, None), 735.);
        for invalid in ["", "-1", "NaN", "inf", "bad"] {
            assert_eq!(zoom_anchor(100., Some(invalid), None), 49.);
            assert_eq!(zoom_anchor(100., Some(invalid), Some("0.5")), 50.);
        }
        for invalid in ["", "NaN", "inf", "bad"] {
            assert_eq!(zoom_anchor(100., None, Some(invalid)), 49.);
        }
    }

    #[test]
    fn zoom_prefers_an_explicit_time_and_bounds_the_target() {
        assert_eq!(zoom_anchor(100., Some("70"), Some("0.2")), 70.);
        assert_eq!(zoom_anchor(100., Some("0"), Some("0.5")), 0.);
        assert_eq!(zoom_anchor(100., Some("120"), None), 100.);
        assert_eq!(zoom_anchor(100., None, Some("0.5")), 50.);
        assert_eq!(zoom_anchor(100., None, Some("-1")), 0.);
        assert_eq!(zoom_anchor(100., None, Some("2")), 100.);
    }
}
