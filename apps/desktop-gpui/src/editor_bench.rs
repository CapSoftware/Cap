//! Needs a clip of at least 30 s so the `follow` scenario does not run off the
//! end. Run from `apps/desktop-gpui`:
//!   CAP_GPUI_AUTO_EDITOR=<studio .cap> CAP_GPUI_AUTO_TIMELINE_BENCH=1 \
//!     CAP_GPUI_NO_MENUS=1 CAP_GPUI_NO_TRAY=1 CAP_GPUI_MUTE_AUDIO=1 \
//!     cargo run --release

use std::time::{Duration, Instant};

use gpui::{AsyncApp, Context, Window, WindowHandle, point, px};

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

#[derive(Clone, Copy)]
enum Scenario {
    Tick,
    TickZoomedOut,
    Hover,
    Follow,
    Clean,
    CaptionDownload,
    TickFields,
    LaneHover,
}

impl Scenario {
    fn label(self) -> &'static str {
        match self {
            Self::Tick => "tick",
            Self::TickZoomedOut => "tick-zoomed-out",
            Self::Hover => "hover",
            Self::Follow => "follow",
            Self::Clean => "clean",
            Self::CaptionDownload => "caption-download",
            Self::TickFields => "tick-fields",
            Self::LaneHover => "lane-hover",
        }
    }

    fn prepare(self, view: &mut EditorWindow, window: &mut Window, cx: &mut Context<EditorWindow>) {
        match self {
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
        }
    }

    fn step(
        self,
        iteration: usize,
        view: &mut EditorWindow,
        window: &mut Window,
        cx: &mut Context<EditorWindow>,
    ) {
        match self {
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

fn seed_selection_fixture(
    view: &mut EditorWindow,
    window: &mut Window,
    cx: &mut Context<EditorWindow>,
    track: TrackKind,
    count: usize,
) {
    if view.playing {
        view.stop_for_measurement(cx);
    }
    let total = view.total_duration().max(10.);
    view.sidebar.style_target = None;
    view.sidebar.tab = SidebarTab::Background;
    view.sidebar.scroll.set_offset(point(px(0.), px(0.)));
    match track {
        TrackKind::Caption => {
            if let Some(captions) = view.project.captions.as_mut() {
                captions.settings.enabled = true;
            } else {
                let mut captions: cap_project::CaptionsData =
                    serde_json::from_value(serde_json::json!({ "settings": { "enabled": true } }))
                        .unwrap();
                captions.settings.enabled = true;
                view.project.captions = Some(captions);
            }
            if let Some(keyboard) = view.project.keyboard.as_mut() {
                keyboard.settings.enabled = false;
            }
            if let Some(timeline) = view.project.timeline.as_mut() {
                timeline.keyboard_segments.clear();
                let step = total / count as f64;
                timeline.caption_segments = (0..count)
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
            }
        }
        TrackKind::Keyboard => {
            let mut keyboard: cap_project::KeyboardData =
                serde_json::from_value(serde_json::json!({ "settings": { "enabled": true } }))
                    .unwrap();
            keyboard.settings.enabled = true;
            view.project.keyboard = Some(keyboard);
            if let Some(captions) = view.project.captions.as_mut() {
                captions.settings.enabled = false;
            }
            if let Some(timeline) = view.project.timeline.as_mut() {
                timeline.caption_segments.clear();
                let step = total / count as f64;
                timeline.keyboard_segments = (0..count)
                    .map(|index| cap_project::KeyboardTrackSegment {
                        id: format!("bench-{index}"),
                        start: index as f64 * step,
                        end: (index as f64 + 0.85) * step,
                        display_text: "a".into(),
                        keys: Vec::new(),
                        fade_duration_override: None,
                        position_override: None,
                        color_override: None,
                        background_color_override: None,
                        font_size_override: None,
                        uppercase_override: None,
                    })
                    .collect();
            }
        }
        _ => {}
    }
    view.selection = Some(crate::editor_edits::Selection {
        track,
        indices: (0..count).collect(),
    });
    view.timeline = editor_timeline::TimelineModel::build(&view.project, false, false);
    cx.notify();
    window.refresh();
}

fn seed_style_controls_fixture(
    view: &mut EditorWindow,
    window: &mut Window,
    cx: &mut Context<EditorWindow>,
) {
    if view.playing {
        view.stop_for_measurement(cx);
    }
    let Some(timeline) = view.project.timeline.as_mut() else {
        return;
    };
    timeline.segments = (0..30)
        .map(|index| cap_project::TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: index as f64,
            end: index as f64 + 1.0,
            ..Default::default()
        })
        .collect();
    timeline.caption_segments = (0..400)
        .map(|index| cap_project::CaptionTrackSegment {
            id: format!("bench-{index}"),
            start: index as f64 * 0.25,
            end: index as f64 * 0.25 + 0.2,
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
    let mut background = view.project.background.clone();
    background.padding = 77.5;
    timeline.style_segments = vec![cap_project::StyleSegment {
        overrides: cap_project::StyleOverrides {
            background: Some(background),
            ..Default::default()
        },
        ..Default::default()
    }];
    view.selection = None;
    view.sidebar.style_target = Some((0, crate::editor_sidebar::StyleGroup::Background));
    cx.notify();
    window.refresh();
}

fn seed_keyboard_paint_fixture(
    view: &mut EditorWindow,
    window: &mut Window,
    cx: &mut Context<EditorWindow>,
) {
    if view.playing {
        view.stop_for_measurement(cx);
    }
    let mut keyboard: cap_project::KeyboardData =
        serde_json::from_value(serde_json::json!({ "settings": { "enabled": true } })).unwrap();
    keyboard.settings.enabled = true;
    view.project.keyboard = Some(keyboard);
    if let Some(timeline) = view.project.timeline.as_mut() {
        timeline.caption_segments.clear();
        let total = timeline.duration().max(10.);
        let step = total / 3000.;
        timeline.keyboard_segments = (0..3000)
            .map(|index| cap_project::KeyboardTrackSegment {
                id: format!("bench-{index}"),
                start: index as f64 * step,
                end: (index as f64 + 0.85) * step,
                display_text: "a".into(),
                keys: Vec::new(),
                fade_duration_override: None,
                position_override: None,
                color_override: None,
                background_color_override: None,
                font_size_override: None,
                uppercase_override: None,
            })
            .collect();
    }
    view.selection = None;
    view.sidebar.style_target = None;
    view.timeline = editor_timeline::TimelineModel::build(&view.project, false, false);
    cx.notify();
    window.refresh();
}

async fn run_selection_bench(handle: WindowHandle<EditorWindow>, cx: &mut AsyncApp) {
    let started = Instant::now();
    loop {
        let ready = handle
            .update(cx, |view, _, _| {
                view.latest_frame.is_some() && view.bench_editor_ready()
            })
            .unwrap_or(false);
        if ready {
            break;
        }
        if started.elapsed() > READY_TIMEOUT {
            eprintln!("selection-bench: editor never became ready");
            std::process::exit(1);
        }
        cx.background_executor().timer(READY_POLL).await;
    }
    cx.update(|cx| {
        cx.activate(true);
        handle
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    });

    const CASES: [(TrackKind, usize); 4] = [
        (TrackKind::Caption, 300),
        (TrackKind::Caption, 3000),
        (TrackKind::Keyboard, 300),
        (TrackKind::Keyboard, 3000),
    ];
    for (track, count) in CASES {
        if handle
            .update(cx, |view, window, cx| {
                seed_selection_fixture(view, window, cx, track, count)
            })
            .is_err()
        {
            eprintln!("selection-bench: the editor window closed");
            std::process::exit(1);
        }
        for _ in 0..3 {
            let _ = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx));
        }
        let mut prepare_us = Vec::new();
        let mut draw_us = Vec::new();
        let mut cards = 0usize;
        let mut fields = 0usize;
        for iteration in 0..2 + 12 {
            let Ok((elapsed, view_fields)) = handle.update(cx, |view, window, cx| {
                let started = Instant::now();
                view.prepare_sidebar_fields(window, cx);
                (started.elapsed(), view.fields.len())
            }) else {
                eprintln!("selection-bench: the editor window closed");
                std::process::exit(1);
            };
            let Some(draw_elapsed) = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx))
            else {
                eprintln!("selection-bench: the editor window closed");
                std::process::exit(1);
            };
            let built = handle
                .update(cx, |view, _, _| view.bench_selection_cards_built())
                .unwrap_or(0);
            fields = view_fields;
            cards = built;
            if iteration >= 2 {
                prepare_us.push(elapsed.as_secs_f64() * 1e6);
                draw_us.push(draw_elapsed.as_secs_f64() * 1e6);
            }
        }
        let label = format!(
            "{}-{count}-select-all",
            match track {
                TrackKind::Caption => "captions",
                TrackKind::Keyboard => "keyboard",
                _ => "segments",
            }
        );
        draw_bench::report(
            "selection-bench",
            &format!("{label}-prepare-fields"),
            &mut prepare_us,
        );
        draw_bench::report("selection-bench", &format!("{label}-draw"), &mut draw_us);
        println!(
            "selection-bench: {label} selected={count} fields={fields} cards_built_per_frame={cards}"
        );

        if handle
            .update(cx, |view, window, cx| {
                view.sidebar.scroll.set_offset(point(px(0.), px(-50_000.)));
                cx.notify();
                window.refresh();
            })
            .is_err()
        {
            eprintln!("selection-bench: the editor window closed");
            std::process::exit(1);
        }
        let _ = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx));
        let mut scroll_prepare_us = Vec::new();
        let mut scroll_draw_us = Vec::new();
        for _ in 0..8 {
            let Ok(elapsed) = handle.update(cx, |view, window, cx| {
                let started = Instant::now();
                view.prepare_sidebar_fields(window, cx);
                started.elapsed()
            }) else {
                eprintln!("selection-bench: the editor window closed");
                std::process::exit(1);
            };
            let Some(draw_elapsed) = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx))
            else {
                eprintln!("selection-bench: the editor window closed");
                std::process::exit(1);
            };
            scroll_prepare_us.push(elapsed.as_secs_f64() * 1e6);
            scroll_draw_us.push(draw_elapsed.as_secs_f64() * 1e6);
        }
        let scrolled_cards = handle
            .update(cx, |view, _, _| view.bench_selection_cards_built())
            .unwrap_or(0);
        let scrolled_fields = handle
            .update(cx, |view, _, _| view.fields.len())
            .unwrap_or(0);
        draw_bench::report(
            "selection-bench",
            &format!("{label}-scroll-end-prepare-fields"),
            &mut scroll_prepare_us,
        );
        draw_bench::report(
            "selection-bench",
            &format!("{label}-scroll-end-draw"),
            &mut scroll_draw_us,
        );
        println!(
            "selection-bench: {label} scroll-end fields={scrolled_fields} cards_built_per_frame={scrolled_cards}"
        );
    }

    if handle
        .update(cx, |view, window, cx| {
            seed_style_controls_fixture(view, window, cx)
        })
        .is_err()
    {
        eprintln!("selection-bench: the editor window closed");
        std::process::exit(1);
    }
    let mut style_samples = Vec::new();
    for _ in 0..8 {
        let Ok(elapsed) = handle.update(cx, |view, _, _| {
            let started = Instant::now();
            for _ in 0..1000 {
                std::hint::black_box(view.with_style_controls(|view| {
                    std::hint::black_box(view.project.background.padding)
                }));
            }
            started.elapsed()
        }) else {
            eprintln!("selection-bench: the editor window closed");
            std::process::exit(1);
        };
        style_samples.push(elapsed.as_secs_f64() * 1e6 / 1000.);
    }
    style_samples.sort_by(f64::total_cmp);
    println!(
        "selection-bench: style-controls 1000-calls caption=400 clips=30 median_us_per_call={:.3} median_micros_per_1000={:.1}",
        style_samples[style_samples.len() / 2],
        style_samples[style_samples.len() / 2] * 1000.
    );

    if handle
        .update(cx, |view, window, cx| {
            seed_keyboard_paint_fixture(view, window, cx)
        })
        .is_err()
    {
        eprintln!("selection-bench: the editor window closed");
        std::process::exit(1);
    }
    for _ in 0..3 {
        let _ = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx));
    }
    let mut zoom_draw_us = Vec::new();
    for iteration in 0..16 {
        let total = handle
            .update(cx, |view, _, _| view.total_duration())
            .unwrap_or(30.);
        let seconds = if iteration % 2 == 0 {
            total
        } else {
            (total * 0.5).max(3.)
        };
        let Ok(()) = handle.update(cx, |view, window, cx| {
            view.bench_zoom_to(seconds, cx);
            window.refresh();
        }) else {
            eprintln!("selection-bench: the editor window closed");
            std::process::exit(1);
        };
        let Some(elapsed) = cx.update(|cx| draw_bench::timed_draw(handle.into(), cx)) else {
            eprintln!("selection-bench: the editor window closed");
            std::process::exit(1);
        };
        if iteration >= 4 {
            zoom_draw_us.push(elapsed.as_secs_f64() * 1e6);
        }
    }
    draw_bench::report(
        "selection-bench",
        "keyboard-3000-zoom-paint",
        &mut zoom_draw_us,
    );
    let hover_hit_us = {
        let mut samples = Vec::new();
        for iteration in 0..40 {
            let Ok(elapsed) = handle.update(cx, |view, window, _| {
                let viewport_width = f32::from(window.viewport_size().width);
                let x = editor_timeline::content_left()
                    + editor_timeline::content_width(viewport_width) * (iteration as f32 / 40.);
                let secs_per_pixel = view.secs_per_pixel(viewport_width);
                let started = Instant::now();
                let hit = view.bench_keyboard_hit_test(
                    f64::from(x - editor_timeline::content_left()),
                    secs_per_pixel,
                );
                std::hint::black_box(hit);
                started.elapsed()
            }) else {
                eprintln!("selection-bench: the editor window closed");
                std::process::exit(1);
            };
            if iteration >= 4 {
                samples.push(elapsed.as_secs_f64() * 1e6);
            }
        }
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    };
    println!("selection-bench: keyboard-3000-hit-test median_us={hover_hit_us:.2}");
    std::process::exit(0);
}

pub(crate) async fn run(handle: WindowHandle<EditorWindow>, cx: &mut AsyncApp) {
    if std::env::var("CAP_GPUI_AUTO_SELECTION_BENCH").is_ok_and(|value| value == "1") {
        run_selection_bench(handle, cx).await;
        return;
    }
    if !std::env::var("CAP_GPUI_AUTO_TIMELINE_BENCH").is_ok_and(|value| value == "1") {
        return;
    }

    let started = Instant::now();
    loop {
        let ready = handle
            .update(cx, |view, _, _| {
                let (mic, system) = view.has_waveforms();
                view.latest_frame.is_some() && (mic || system) && view.imported_waveforms_settled()
            })
            .unwrap_or(false);
        if ready {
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

    for scenario in [
        Scenario::Tick,
        Scenario::TickZoomedOut,
        Scenario::Hover,
        Scenario::Follow,
        Scenario::Clean,
        Scenario::CaptionDownload,
        Scenario::TickFields,
        Scenario::LaneHover,
    ] {
        if handle
            .update(cx, |view, window, cx| scenario.prepare(view, window, cx))
            .is_err()
        {
            eprintln!("timeline-bench: the editor window closed");
            std::process::exit(1);
        }

        let mut draw_us = Vec::with_capacity(MEASURED_FRAMES);
        let mut control_us = Vec::new();
        let mut built = 0;
        let mut reused = 0;
        for iteration in 0..WARMUP_FRAMES + MEASURED_FRAMES {
            cx.background_executor().timer(FRAME_INTERVAL).await;
            // The step gets its own update so the notifies it queues for
            // observers (each editor section observes the editor) are flushed
            // into the timed draw instead of the next, untimed, frame.
            let before = handle
                .update(cx, |view, window, cx| {
                    scenario.step(iteration, view, window, cx);
                    view.waveform_cache_stats()
                })
                .ok();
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
                draw_us.push(elapsed.as_secs_f64() * 1e6);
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
