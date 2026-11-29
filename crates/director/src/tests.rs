use cap_project::{
    CursorClickEvent, CursorEvents, CursorMoveEvent, KeyPressEvent, KeyboardEvents,
    ProjectConfiguration,
};

use crate::compile::{CompileOptions, compile};
use crate::geometry::Rect;
use crate::plan::{Beat, BeatSheet, Look, Pace, Shot};
use crate::signals::{
    GrayFrame, MomentKind, SignalInput, Signals, VisualSample, analyze, visual_samples,
};

fn moves(points: &[(f64, f64, f64)]) -> Vec<CursorMoveEvent> {
    points
        .iter()
        .map(|(t, x, y)| CursorMoveEvent {
            active_modifiers: Vec::new(),
            cursor_id: "0".to_string(),
            time_ms: t * 1000.0,
            x: *x,
            y: *y,
        })
        .collect()
}

fn click(t: f64) -> [CursorClickEvent; 2] {
    let event = |time: f64, down: bool| CursorClickEvent {
        active_modifiers: Vec::new(),
        cursor_num: 0,
        cursor_id: "0".to_string(),
        time_ms: time * 1000.0,
        down,
    };
    [event(t, true), event(t + 0.08, false)]
}

fn keys(start: f64, text: &str, step: f64) -> Vec<KeyPressEvent> {
    text.chars()
        .enumerate()
        .flat_map(|(index, character)| {
            let t = start + index as f64 * step;
            let key = if character == ' ' {
                "Space".to_string()
            } else {
                character.to_string()
            };
            [
                KeyPressEvent {
                    key: key.clone(),
                    key_code: key.clone(),
                    time_ms: t * 1000.0,
                    down: true,
                },
                KeyPressEvent {
                    key: key.clone(),
                    key_code: key,
                    time_ms: (t + 0.04) * 1000.0,
                    down: false,
                },
            ]
        })
        .collect()
}

fn change(t: f64, rect: Rect) -> VisualSample {
    VisualSample {
        t,
        amount: (rect.area() as f32).max(0.001),
        rect: Some(rect),
        mask: Vec::new(),
        detail: Vec::new(),
    }
}

fn sample_signals() -> Signals {
    let mut path = Vec::new();
    for step in 0..=10 {
        let t = 2.0 + f64::from(step) * 0.08;
        path.push((
            t,
            0.1 + f64::from(step) * 0.03,
            0.1 + f64::from(step) * 0.02,
        ));
    }
    for step in 0..=10 {
        let t = 12.0 + f64::from(step) * 0.08;
        path.push((
            t,
            0.4 + f64::from(step) * 0.03,
            0.3 + f64::from(step) * 0.04,
        ));
    }
    let cursor = CursorEvents {
        moves: moves(&path),
        clicks: [click(2.9), click(12.9)].concat(),
    };
    let keyboard = KeyboardEvents {
        presses: keys(3.4, "hello world", 0.25),
    };
    let mut visual = Vec::new();
    for step in 0..12 {
        visual.push(change(
            3.4 + f64::from(step) * 0.1,
            Rect::new(0.35, 0.28, 0.2, 0.05),
        ));
    }
    for step in 0..6 {
        visual.push(change(
            13.0 + f64::from(step) * 0.1,
            Rect::new(0.6, 0.5, 0.25, 0.3),
        ));
    }
    analyze(&[SignalInput {
        clip: 0,
        duration: 20.0,
        frame_width: 3200,
        frame_height: 2000,
        cursor: &cursor,
        keyboard: &keyboard,
        luma: Some(0.9),
        visual: &visual,
        elements: &[],
    }])
}

#[test]
fn visual_samples_report_where_the_screen_changed() {
    let blank = GrayFrame {
        t: 0.0,
        width: 10,
        height: 10,
        data: vec![0; 100],
    };
    let mut data = vec![0; 100];
    for y in 2..5 {
        for x in 6..9 {
            data[y * 10 + x] = 200;
        }
    }
    let changed = GrayFrame {
        t: 0.1,
        width: 10,
        height: 10,
        data,
    };
    let samples = visual_samples(&[blank, changed]);
    assert_eq!(samples.len(), 1);
    let rect = samples[0].rect.expect("a changed box");
    assert!((rect.x - 0.6).abs() < 1e-9 && (rect.y - 0.2).abs() < 1e-9);
    assert!((rect.w - 0.3).abs() < 1e-9 && (rect.h - 0.3).abs() < 1e-9);
    assert!((samples[0].amount - 0.09).abs() < 1e-6);
}

#[test]
fn a_click_followed_by_typing_is_one_moment() {
    let signals = sample_signals();
    let actions: Vec<_> = signals
        .moments
        .iter()
        .filter(|moment| matches!(moment.kind, MomentKind::Click | MomentKind::Type))
        .collect();
    assert_eq!(actions.len(), 2, "{:#?}", signals.moments);
    assert_eq!(actions[0].kind, MomentKind::Type);
    assert_eq!(actions[0].text.as_deref(), Some("hello world"));
    assert!(actions[0].start < 2.9 && actions[0].start >= 2.0);
    assert!(actions[0].end >= 4.4 && actions[0].end < 12.0);
    assert_eq!(actions[1].kind, MomentKind::Click);
    assert!(actions[1].focus.contains(0.7, 0.7));
}

#[test]
fn dead_time_between_actions_is_idle() {
    let signals = sample_signals();
    let idle = &signals.clips[0].idle;
    assert!(
        idle.iter().any(|span| span.start < 7.5 && span.end > 11.0),
        "{idle:?}"
    );
}

#[test]
fn compiling_cuts_dead_time_and_speeds_typing() {
    let signals = sample_signals();
    let ids: Vec<u32> = signals
        .moments
        .iter()
        .filter(|moment| matches!(moment.kind, MomentKind::Click | MomentKind::Type))
        .map(|moment| moment.id)
        .collect();
    let sheet = BeatSheet {
        title: None,
        look: Look::default(),
        beats: vec![
            Beat::Card {
                text: "Say hello".to_string(),
                subtext: None,
                seconds: Some(2.0),
            },
            Beat::Clip {
                moments: vec![ids[0]],
                shot: Shot::Closeup,
                focus: None,
                pace: Pace::Auto,
                caption: None,
            },
            Beat::Clip {
                moments: vec![ids[1]],
                shot: Shot::Element,
                focus: None,
                pace: Pace::Auto,
                caption: None,
            },
        ],
    };
    let compiled = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect("compiles");
    let timeline = compiled.config.timeline.expect("timeline");
    assert!(compiled.duration < 12.0, "{}", compiled.duration);
    assert!(
        (timeline.duration() - compiled.duration).abs() < 1e-6,
        "{} vs {}",
        timeline.duration(),
        compiled.duration
    );
    assert!(
        timeline
            .segments
            .iter()
            .any(|segment| segment.timescale > 1.0)
    );
    assert_eq!(timeline.text_segments.len(), 1);

    let names: Vec<_> = compiled.shots.iter().map(|shot| shot.shot).collect();
    assert_eq!(names, ["opening", "card", "closeup", "element"]);
    let holds = timeline.hold_windows();
    assert_eq!(holds.len(), 1);
    assert!(holds[0].0 < 1.0 && (holds[0].0 - 1.0).abs() < 1e-6);
    assert!((holds[0].1 - 3.0).abs() < 1e-9);
    assert_eq!(timeline.camera3d_segments.len(), 3);
    let closeup = &compiled.shots[2];
    let zooms = &timeline.zoom_segments;
    assert!(!zooms.is_empty());
    assert!((zooms[0].start - closeup.start).abs() < 1e-9);
    assert!((zooms[zooms.len() - 1].end - closeup.end).abs() < 1e-9);
    assert!(zooms[0].instant_animation && zooms[zooms.len() - 1].instant_animation);
    for pair in zooms.windows(2) {
        assert!((pair[0].end - pair[1].start).abs() < 1e-9);
    }
    for zoom in zooms {
        assert!(zoom.amount > 1.0 && zoom.amount <= 2.6 + 1e-9, "{zoom:?}");
        let cap_project::ZoomMode::Manual { x, y } = zoom.mode else {
            panic!("a zoom the engine aims by itself: {zoom:?}");
        };
        assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
    }
    for shot in compiled.shots.iter().filter(|shot| shot.shot != "card") {
        let cut_shot = shot.shot == "element";
        let least = if cut_shot { 2.2 } else { 1.0 };
        assert!(shot.end - shot.start >= least - 1e-6, "{shot:?}");
    }

    let style = &timeline.style_segments[0];
    assert!((style.start - compiled.shots[3].start).abs() < 1e-9);
    let crop = style
        .overrides
        .background
        .as_ref()
        .and_then(|background| background.crop.as_ref())
        .expect("element shots crop");
    assert!(crop.size.x >= 380 && crop.position.x + crop.size.x <= 3200);
    assert!(crop.size.y % 2 == 0 && crop.position.y + crop.size.y <= 2000);
}

#[test]
fn every_resting_camera_keeps_pushing_in() {
    let signals = sample_signals();
    let sheet = crate::heuristic::plan(&signals);
    let compiled = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect("compiles");
    let timeline = compiled.config.timeline.expect("timeline");
    for camera in &timeline.camera3d_segments {
        let zoom = &camera.tracks.zoom;
        assert!(zoom.len() >= 2, "a camera with no motion: {camera:?}");
        let (first, last) = (&zoom[0], &zoom[zoom.len() - 1]);
        assert!((last.time - (camera.end - camera.start)).abs() < 1e-6);
        assert!(last.value < first.value || zoom.len() > 2, "{zoom:?}");
        for pair in zoom.windows(2) {
            assert!(pair[1].time > pair[0].time, "{zoom:?}");
        }
    }
}

#[test]
fn an_empty_window_is_never_shown_whole() {
    let mut signals = sample_signals();
    for moment in &mut signals.moments {
        moment.fill = 0.08;
        moment.content = Some(Rect::new(0.3, 0.3, 0.4, 0.3));
    }
    let id = signals
        .moments
        .iter()
        .find(|moment| moment.kind == MomentKind::Click)
        .expect("a click")
        .id;
    let sheet = BeatSheet {
        title: None,
        look: Look::default(),
        beats: vec![Beat::Clip {
            moments: vec![id],
            shot: Shot::Wide,
            focus: None,
            pace: Pace::Auto,
            caption: None,
        }],
    };
    let compiled = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect("compiles");
    assert_eq!(compiled.shots[0].shot, "closeup");
    assert_eq!(compiled.notes.len(), 1);
    let timeline = compiled.config.timeline.expect("timeline");
    assert!(timeline.camera3d_segments.is_empty());
    let zoom = &timeline.zoom_segments[0];
    assert!(zoom.amount > 1.04, "{}", zoom.amount);
    let cap_project::ZoomMode::Manual { x, y } = zoom.mode else {
        panic!("a zoom the engine aims by itself: {zoom:?}");
    };
    let middle = |travel: f32| {
        let half = 0.5 / zoom.amount;
        f64::from(travel) * (1.0 - 2.0 * half) + half
    };
    let half = 0.5 / zoom.amount;
    assert!((middle(x) - 0.5).abs() < half, "{x}");
    assert!((middle(y) - 0.45).abs() < half, "{y}");
}

#[test]
fn unknown_moments_are_refused() {
    let signals = sample_signals();
    let sheet = BeatSheet {
        title: None,
        look: Look::default(),
        beats: vec![Beat::Clip {
            moments: vec![99],
            shot: Shot::Auto,
            focus: None,
            pace: Pace::Auto,
            caption: None,
        }],
    };
    let error = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect_err("unknown moment");
    assert!(error.contains("99"));
}

#[test]
fn the_heuristic_plan_keeps_actions_in_order() {
    let signals = sample_signals();
    let sheet = crate::heuristic::plan(&signals);
    assert_eq!(sheet.beats.len(), 2);
    let compiled = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect("compiles");
    assert_eq!(compiled.shots[0].shot, "closeup");
    assert!(
        compiled
            .shots
            .windows(2)
            .all(|pair| pair[0].end <= pair[1].start + 1e-9)
    );
}

#[test]
fn beat_sheets_read_the_documented_json() {
    let sheet = BeatSheet::from_json(
        r##"{
            "title": "Hello",
            "look": { "theme": "dark", "backdrop": ["#101014", "#22223a"], "motion": "cinematic" },
            "beats": [
                { "type": "card", "text": "One line" },
                { "type": "clip", "moments": [1, 2], "shot": "element",
                  "focus": { "x": 0.1, "y": 0.2, "w": 0.4, "h": 0.3 } },
                { "type": "clip", "moments": [3] }
            ]
        }"##,
    )
    .expect("parses");
    assert_eq!(sheet.beats.len(), 3);
    assert!(sheet.look.music);
    assert!(matches!(
        sheet.beats[2],
        Beat::Clip {
            shot: Shot::Auto,
            pace: Pace::Auto,
            ..
        }
    ));
}

#[test]
fn rects_grow_to_an_aspect_inside_the_frame() {
    let rect = Rect::new(0.8, 0.8, 0.15, 0.1).with_aspect(16.0 / 9.0, 1.6);
    assert!(rect.right() <= 1.0 + 1e-9 && rect.bottom() <= 1.0 + 1e-9);
    let pixel_aspect = rect.w * 3200.0 / (rect.h * 2000.0);
    assert!((pixel_aspect - 16.0 / 9.0).abs() < 1e-6);
}

#[test]
fn a_moment_is_shown_once() {
    let signals = sample_signals();
    let id = signals
        .moments
        .iter()
        .find(|moment| moment.kind == MomentKind::Click)
        .expect("a click")
        .id;
    let clip = || Beat::Clip {
        moments: vec![id],
        shot: Shot::Wide,
        focus: None,
        pace: Pace::Auto,
        caption: None,
    };
    let sheet = BeatSheet {
        title: None,
        look: Look::default(),
        beats: vec![clip(), clip()],
    };
    let compiled = compile(
        &ProjectConfiguration::default(),
        &signals,
        &sheet,
        &CompileOptions::default(),
    )
    .expect("compiles");
    assert_eq!(compiled.shots.len(), 1);
}
