//! Random input against the whole editor: presses, drags and wheel gestures
//! anywhere in the window, shortcuts, theme flips, resizes down past the
//! minimum, tab switches, seeks and undo/redo storms, over a project with a
//! segment on every track, a two-hour three-clip project and a blank one.
//! After every step each timeline segment must keep finite times in order.
//!
//! `CAP_FUZZ_SEEDS` (default 4) and `CAP_FUZZ_STEPS` (default 250) scale it.

use super::*;
use crate::editor_side_panel::PanelTab;
use gpui::{ScrollDelta, ScrollWheelEvent, TouchPhase, VisualTestContext};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, Debug)]
enum Shape {
    EveryTrack,
    Long,
    Blank,
    /// A real blank project with a real `EditorInstance`, as File > New opens
    /// it, so edits, undo and seeks run through the live engine.
    RealBlank,
    /// The same with a segment on every track.
    RealEveryTrack,
}

impl Shape {
    fn real(self) -> bool {
        matches!(self, Shape::RealBlank | Shape::RealEveryTrack)
    }
}

struct Rig {
    _driver: TransportDriver,
    _project: tempfile::TempDir,
    _runtime: Option<tokio::runtime::Runtime>,
}

/// A real blank project and its engine, or `None` where this machine cannot
/// start one (no GPU adapter).
fn real_project(
    dir: &std::path::Path,
) -> Option<(
    std::path::PathBuf,
    ProjectSummary,
    ProjectConfiguration,
    Arc<EditorInstance>,
    tokio::runtime::Runtime,
)> {
    let path = dir.join("fuzz.cap");
    cap_export::audio_project::create_blank_project(&path, "Fuzz").unwrap();
    let summary = preflight(&path).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let audio = Arc::new(cap_editor::AudioOutput::new_headless(Box::new(|_, _| {})));
    let instance = runtime
        .block_on(EditorInstance::new_with_audio_output(
            path.clone(),
            |_| {},
            Box::new(|_, _| {}),
            None,
            audio,
        ))
        .map_err(|error| eprintln!("fuzz: no editor engine here, skipping: {error}"))
        .ok()?;
    let config = instance.project_config.1.borrow().clone();
    Some((path, summary, config, instance, runtime))
}

const TRACKS: [TrackKind; 11] = [
    TrackKind::Zoom,
    TrackKind::Scene,
    TrackKind::Mask,
    TrackKind::Text,
    TrackKind::Caption,
    TrackKind::Keyboard,
    TrackKind::Audio,
    TrackKind::Style,
    TrackKind::Image,
    TrackKind::Shape,
    TrackKind::ThreeD,
];

const KEYS: [&str; 40] = [
    "space",
    "left",
    "right",
    "shift-left",
    "shift-right",
    "up",
    "down",
    "home",
    "end",
    "escape",
    "enter",
    "tab",
    "shift-tab",
    "delete",
    "backspace",
    "s",
    "c",
    "k",
    "m",
    "z",
    "ctrl-z",
    "ctrl-shift-z",
    "ctrl-y",
    "cmd-z",
    "cmd-shift-z",
    "ctrl-a",
    "ctrl-c",
    "ctrl-v",
    "ctrl-d",
    "ctrl-x",
    "ctrl-=",
    "ctrl--",
    "cmd-=",
    "cmd--",
    "=",
    "-",
    "1",
    "5",
    "alt-left",
    "shift-delete",
];

fn summary(shape: Shape, config: &ProjectConfiguration) -> ProjectSummary {
    let (duration, clips): (f64, Vec<f64>) = match shape {
        Shape::EveryTrack => (30., vec![30.]),
        Shape::Long => (7200., vec![2400., 2400., 2400.]),
        Shape::Blank | Shape::RealBlank | Shape::RealEveryTrack => (10., vec![10.]),
    };
    ProjectSummary {
        platform: None,
        blank: matches!(shape, Shape::Blank),
        has_keyboard_capture: false,
        recordings: Arc::new(ProjectRecordingsMeta {
            segments: Vec::new(),
        }),
        pretty_name: "Fuzz".into(),
        timeline: TimelineModel::build(config, false, false),
        duration,
        has_camera: !matches!(shape, Shape::Blank),
        has_cursor_data: true,
        recorded_cursor_family: None,
        recording_clips: clips.len(),
        multiple_clips: clips.len() > 1,
        clip_display_durations: clips,
        recording_duration: duration,
        has_microphone: true,
        has_system_audio: false,
        mic_channels: Some(1),
        recorded_fps: Vec::new(),
    }
}

fn config(shape: Shape) -> ProjectConfiguration {
    let segments = match shape {
        Shape::Long => serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 2400.0 },
            { "recordingSegment": 1, "timescale": 1.5, "start": 0.0, "end": 2400.0 },
            { "recordingSegment": 2, "timescale": 1.0, "start": 100.0, "end": 2400.0 }
        ]),
        Shape::Blank | Shape::RealBlank | Shape::RealEveryTrack => serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
        ]),
        Shape::EveryTrack => serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }
        ]),
    };
    serde_json::from_value(serde_json::json!({
        "timeline": { "segments": segments, "zoomSegments": [] }
    }))
    .unwrap()
}

fn open(
    cx: &mut gpui::TestAppContext,
    shape: Shape,
) -> Option<(Entity<EditorWindow>, &mut VisualTestContext)> {
    cx.update(|cx| {
        crate::session::RecordingSession::init(cx);
        if !cx.has_global::<FuzzTokio>() {
            gpui_tokio::init(cx);
            cx.set_global(FuzzTokio);
        }
    });
    let project = tempfile::tempdir().unwrap();
    let (handle, driver, _) = transport();
    let (path, loaded, runtime) = if shape.real() {
        let (path, summary, config, instance, runtime) = real_project(project.path())?;
        (path, Some((summary, config, instance)), Some(runtime))
    } else {
        (project.path().into(), None, None)
    };
    let rig = Rig {
        _driver: driver,
        _project: project,
        _runtime: runtime,
    };
    let (editor, cx) = cx.add_window_view(move |window, cx| {
        let mut editor = EditorWindow::new(path.clone(), window, cx);
        match loaded {
            Some((summary, config, instance)) => {
                editor.set_summary(summary, window, cx);
                editor.set_project(config, window, cx);
                editor.set_instance(instance);
            }
            None => {
                let config = config(shape);
                editor.set_summary(summary(shape, &config), window, cx);
                editor.set_project(config, window, cx);
            }
        }
        editor.transport = Some(handle);
        window.focus(&editor.focus, cx);
        editor
    });
    // Keep the transport's far end and the project directory alive with the
    // window.
    cx.update(|_, cx| {
        if !cx.has_global::<FuzzRig>() {
            cx.set_global(FuzzRig(std::sync::Mutex::new(Vec::new())));
        }
        cx.global::<FuzzRig>().0.lock().unwrap().push(rig);
    });
    if shape.real() {
        assert!(editor.read_with(cx, |editor, _| editor.project_ready()));
    }
    if matches!(
        shape,
        Shape::EveryTrack | Shape::Long | Shape::RealEveryTrack
    ) {
        let span = if matches!(shape, Shape::Long) {
            900.
        } else {
            2.5
        };
        editor.update_in(cx, |editor, window, cx| {
            for (i, kind) in TRACKS.iter().enumerate() {
                editor.toggle_track(*kind, true, window, cx);
                let start = i as f64 * span * 0.2;
                editor.create_gap_segment(*kind, start, start + span, window, cx);
            }
        });
    }
    settle(cx);
    Some((editor, cx))
}

struct FuzzTokio;
impl gpui::Global for FuzzTokio {}

struct FuzzRig(std::sync::Mutex<Vec<Rig>>);
impl gpui::Global for FuzzRig {}

fn settle(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn point_in(rng: &mut Rng, cx: &mut VisualTestContext) -> Point<Pixels> {
    let size = cx.update(|window, _| window.viewport_size());
    // Half the presses land in the lower half, where the timeline is.
    let lower = rng.below(2) == 0;
    let y = if lower {
        0.5 + rng.unit() * 0.5
    } else {
        rng.unit()
    };
    point(size.width * rng.unit(), size.height * y)
}

fn modifiers(rng: &mut Rng) -> gpui::Modifiers {
    gpui::Modifiers {
        shift: rng.below(5) == 0,
        control: rng.below(6) == 0,
        alt: rng.below(8) == 0,
        platform: rng.below(6) == 0,
        function: false,
    }
}

/// Every segment-like object (a `start` and an `end`) in the timeline has
/// finite times with the start first.
fn check_timeline(editor: &Entity<EditorWindow>, cx: &mut VisualTestContext, at: &str) {
    let timeline = editor.read_with(cx, |editor, _| editor.project.timeline.clone());
    let Some(timeline) = timeline else { return };
    let value = serde_json::to_value(&timeline).unwrap();
    fn walk(value: &serde_json::Value, path: &str, at: &str) {
        match value {
            serde_json::Value::Object(map) => {
                if let (Some(start), Some(end)) = (map.get("start"), map.get("end")) {
                    let (Some(start), Some(end)) = (start.as_f64(), end.as_f64()) else {
                        panic!("{at}: {path} has a non-numeric start or end: {map:?}");
                    };
                    assert!(
                        start.is_finite() && end.is_finite() && start <= end + 1e-9,
                        "{at}: {path} start {start} end {end}"
                    );
                }
                for (key, child) in map {
                    walk(child, &format!("{path}.{key}"), at);
                }
            }
            serde_json::Value::Array(items) => {
                for (i, child) in items.iter().enumerate() {
                    walk(child, &format!("{path}[{i}]"), at);
                }
            }
            _ => {}
        }
    }
    walk(&value, "timeline", at);
}

fn step(rng: &mut Rng, editor: &Entity<EditorWindow>, cx: &mut VisualTestContext) -> String {
    match rng.below(100) {
        // A drag: press, a few moves, release.
        0..=27 => {
            let from = point_in(rng, cx);
            let to = point_in(rng, cx);
            let mods = modifiers(rng);
            cx.simulate_mouse_move(from, None, mods);
            cx.simulate_mouse_down(from, MouseButton::Left, mods);
            let moves = 1 + rng.below(6);
            for i in 1..=moves {
                let t = i as f32 / moves as f32;
                let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                cx.simulate_mouse_move(at, Some(MouseButton::Left), mods);
            }
            if rng.below(10) != 0 {
                cx.simulate_mouse_up(to, MouseButton::Left, mods);
            }
            format!("drag {from:?} -> {to:?} {mods:?}")
        }
        28..=45 => {
            let at = point_in(rng, cx);
            let mods = modifiers(rng);
            if rng.below(4) == 0 {
                cx.simulate_mouse_move(at, None, mods);
                cx.simulate_mouse_down(at, MouseButton::Right, mods);
                cx.simulate_mouse_up(at, MouseButton::Right, mods);
                format!("right click {at:?}")
            } else {
                cx.simulate_click(at, mods);
                format!("click {at:?} {mods:?}")
            }
        }
        46..=55 => {
            let at = point_in(rng, cx);
            let mods = modifiers(rng);
            let dx = (rng.unit() - 0.5) * 600.;
            let dy = (rng.unit() - 0.5) * 600.;
            cx.simulate_event(ScrollWheelEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: mods,
                touch_phase: TouchPhase::Moved,
            });
            format!("wheel {at:?} {dx:.0},{dy:.0} {mods:?}")
        }
        56..=75 => {
            let key = *rng.pick(&KEYS);
            cx.simulate_keystrokes(key);
            format!("key {key}")
        }
        76..=79 => {
            let (theme, label) = match rng.below(3) {
                0 => (crate::store::AppTheme::Dark, "dark"),
                1 => (crate::store::AppTheme::Light, "light"),
                _ => (crate::store::AppTheme::System, "system"),
            };
            cx.update(|_, cx| crate::theme::set_preference(theme, cx));
            format!("theme {label}")
        }
        80..=83 => {
            let (w, h) = match rng.below(4) {
                0 => (EDITOR_WIDTH, EDITOR_HEIGHT),
                1 => (EDITOR_WIDTH * 0.55, EDITOR_HEIGHT * 0.55),
                2 => (2560., 1600.),
                _ => (600. + rng.unit() * 1900., 400. + rng.unit() * 1100.),
            };
            cx.simulate_resize(gpui::size(px(w), px(h)));
            format!("resize {w:.0}x{h:.0}")
        }
        84..=87 => {
            let tab = *rng.pick(&PanelTab::ALL);
            editor.update_in(cx, |editor, window, cx| {
                editor.switch_panel_tab(tab, window, cx);
                window.focus(&editor.focus, cx);
            });
            format!("panel {tab:?}")
        }
        88..=90 => {
            let index = rng.below(7) as usize;
            editor.update_in(cx, |editor, window, cx| {
                editor.select_sidebar_tab(index, window, cx)
            });
            format!("sidebar {index}")
        }
        91..=94 => {
            let duration = editor.read_with(cx, |editor, _| {
                editor.summary().map_or(10., |summary| summary.duration)
            });
            let t = f64::from(rng.unit()) * duration * 1.2 - duration * 0.1;
            editor.update(cx, |editor, cx| editor.seek_to_time(t, cx));
            format!("seek {t:.2}")
        }
        95..=97 => {
            let n = 1 + rng.below(12);
            let key = if rng.below(3) == 0 {
                "ctrl-shift-z"
            } else {
                "ctrl-z"
            };
            for _ in 0..n {
                cx.simulate_keystrokes(key);
            }
            format!("{key} x{n}")
        }
        _ => {
            let kind = *rng.pick(&TRACKS);
            let on = rng.below(3) != 0;
            editor.update_in(cx, |editor, window, cx| {
                editor.toggle_track(kind, on, window, cx)
            });
            format!("track {kind:?} {on}")
        }
    }
}

fn run(shape: Shape, seed: u64, steps: usize, cx: &mut gpui::TestAppContext) {
    let Some((editor, cx)) = open(cx, shape) else {
        return;
    };
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut log = Vec::new();
    let snapshot = |editor: &Entity<EditorWindow>, cx: &mut VisualTestContext| {
        editor.read_with(cx, |editor, _| {
            (
                serde_json::to_string(&editor.project.timeline).unwrap_or_default(),
                editor.history.entry_count(),
                editor.drag.is_some(),
                editor.selection.is_some(),
            )
        })
    };
    let (mut last, _, _, _) = snapshot(&editor, cx);
    let (mut changed, mut dragging, mut selected, mut peak_history) = (0, 0, 0, 0);
    for i in 0..steps {
        let action = step(&mut rng, &editor, cx);
        log.push(action);
        settle(cx);
        let at = format!(
            "{shape:?} seed {seed} step {i}; last steps: {:?}",
            &log[log.len().saturating_sub(6)..]
        );
        check_timeline(&editor, cx, &at);
        let (timeline, history, drag, selection) = snapshot(&editor, cx);
        changed += usize::from(timeline != last);
        dragging += usize::from(drag);
        selected += usize::from(selection);
        peak_history = peak_history.max(history);
        last = timeline;
    }
    let segments = last.matches("\"start\"").count();
    println!(
        "fuzz {shape:?} seed {seed}: {steps} steps, timeline changed on {changed}, drag held on {dragging}, selection on {selected}, peak history {peak_history}, {segments} timed objects at the end"
    );
    // Leave nothing held: release the mouse and let animations finish.
    let end = point_in(&mut rng, cx);
    cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_keystrokes("escape");
    settle(cx);
    check_timeline(&editor, cx, &format!("{shape:?} seed {seed} end"));
}

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

macro_rules! fuzz {
    ($name:ident, $shape:expr, $offset:expr) => {
        #[gpui::test]
        fn $name(cx: &mut gpui::TestAppContext) {
            let seeds = env("CAP_FUZZ_SEEDS", 4);
            let steps = env("CAP_FUZZ_STEPS", 250) as usize;
            let first = env("CAP_FUZZ_FIRST_SEED", 1);
            for seed in first..first + seeds {
                run($shape, seed * 31 + $offset, steps, cx);
            }
        }
    };
}

fuzz!(fuzz_every_track, Shape::EveryTrack, 1);
fuzz!(fuzz_long_project, Shape::Long, 2);
fuzz!(fuzz_blank_project, Shape::Blank, 3);
fuzz!(fuzz_real_blank_project, Shape::RealBlank, 4);
fuzz!(fuzz_real_project_every_track, Shape::RealEveryTrack, 5);
