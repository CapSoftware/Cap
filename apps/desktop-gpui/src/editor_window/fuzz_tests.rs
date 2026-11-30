//! Random input against the editor. Most runs drive the timeline as the
//! ready editor shows it (the body the timeline tests mount, with keys going
//! to the ready handler): presses, drags aimed at real segments and their
//! edges, wheel and pinch gestures, shortcuts, undo/redo storms, tab
//! switches, theme flips, seeks and track toggles, over a project with a
//! segment on every track, a two-hour three-clip project and a blank one.
//! One shape drives the whole window instead, for resizes past the minimum
//! and theme flips across every panel. After every step each timeline
//! segment must keep finite times in order.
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
    /// The whole window over the every-track project.
    Shell,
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
        Shape::EveryTrack | Shape::Shell => (30., vec![30.]),
        Shape::Long => (7200., vec![2400., 2400., 2400.]),
        Shape::Blank => (10., vec![10.]),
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
        Shape::Blank => serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 10.0 }
        ]),
        Shape::EveryTrack | Shape::Shell => serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 30.0 }
        ]),
    };
    serde_json::from_value(serde_json::json!({
        "timeline": { "segments": segments, "zoomSegments": [] }
    }))
    .unwrap()
}

/// The timeline as the ready editor mounts it, with keys going to the ready
/// handler, as the timeline tests do.
struct TimelineView {
    editor: Entity<EditorWindow>,
    _driver: TransportDriver,
    _project: tempfile::TempDir,
}

impl Render for TimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_width = f32::from(window.viewport_size().width);
        self.editor.update(cx, |editor, cx| {
            editor.sync_appearance(window, cx);
            div()
                .size_full()
                .flex()
                .flex_col()
                .track_focus(&editor.focus)
                .on_key_down(cx.listener(EditorWindow::on_ready_key))
                .on_key_up(cx.listener(|editor, event: &gpui::KeyUpEvent, _, cx| {
                    editor.crop_key_up(event, cx);
                }))
                .child(editor.render_timeline_body(viewport_width, cx))
        })
    }
}

struct ShellRig {
    _driver: TransportDriver,
    _project: tempfile::TempDir,
}
struct FuzzRig(std::sync::Mutex<Vec<ShellRig>>);
impl gpui::Global for FuzzRig {}

fn load(
    editor: &mut EditorWindow,
    shape: Shape,
    handle: TransportHandle,
    window: &mut Window,
    cx: &mut Context<EditorWindow>,
) {
    let config = config(shape);
    editor.set_summary(summary(shape, &config), window, cx);
    editor.set_project(config, window, cx);
    editor.transport = Some(handle);
    editor.total = editor.summary().map_or(10., |summary| summary.duration);
    window.focus(&editor.focus, cx);
}

fn open(
    cx: &mut gpui::TestAppContext,
    shape: Shape,
) -> (Entity<EditorWindow>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::session::RecordingSession::init(cx);
        ui::bind_text_input_keys(cx);
    });
    let project = tempfile::tempdir().unwrap();
    let path: std::path::PathBuf = project.path().into();
    let (handle, driver, _) = transport();
    let (editor, cx) = if matches!(shape, Shape::Shell) {
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            let mut editor = EditorWindow::new(path.clone(), window, cx);
            load(&mut editor, shape, handle, window, cx);
            editor
        });
        cx.update(|_, cx| {
            if !cx.has_global::<FuzzRig>() {
                cx.set_global(FuzzRig(std::sync::Mutex::new(Vec::new())));
            }
            cx.global::<FuzzRig>().0.lock().unwrap().push(ShellRig {
                _driver: driver,
                _project: project,
            });
        });
        (editor, cx)
    } else {
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let editor = cx.new(|cx| {
                let mut editor = EditorWindow::new(path.clone(), window, cx);
                load(&mut editor, shape, handle, window, cx);
                editor
            });
            TimelineView {
                editor,
                _driver: driver,
                _project: project,
            }
        });
        (view.read_with(cx, |view, _| view.editor.clone()), cx)
    };
    if !matches!(shape, Shape::Blank) {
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
    (editor, cx)
}

fn settle(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn point_in(rng: &mut Rng, cx: &mut VisualTestContext) -> Point<Pixels> {
    let size = cx.update(|window, _| window.viewport_size());
    point(size.width * rng.unit(), size.height * rng.unit())
}

/// A point over a segment (its body or within a few px of an edge), found by
/// hovering, or a random point when none turns up.
fn aim(rng: &mut Rng, editor: &Entity<EditorWindow>, cx: &mut VisualTestContext) -> Point<Pixels> {
    for _ in 0..24 {
        let at = point_in(rng, cx);
        cx.simulate_mouse_move(at, None, gpui::Modifiers::default());
        if editor.read_with(cx, |editor, _| editor.hovered_segment.is_some()) {
            // Walk sideways to land on an edge's handle half the time.
            if rng.below(2) == 0 {
                let dir = if rng.below(2) == 0 { -1. } else { 1. };
                let mut edge = at;
                for _ in 0..120 {
                    let next = point(edge.x + px(dir * 3.), edge.y);
                    cx.simulate_mouse_move(next, None, gpui::Modifiers::default());
                    if editor.read_with(cx, |editor, _| editor.hovered_segment.is_none()) {
                        break;
                    }
                    edge = next;
                }
                cx.simulate_mouse_move(edge, None, gpui::Modifiers::default());
                return edge;
            }
            return at;
        }
    }
    point_in(rng, cx)
}

fn modifiers(rng: &mut Rng) -> gpui::Modifiers {
    gpui::Modifiers {
        shift: rng.below(6) == 0,
        control: rng.below(8) == 0,
        alt: rng.below(10) == 0,
        platform: rng.below(8) == 0,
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

fn step(
    rng: &mut Rng,
    shape: Shape,
    editor: &Entity<EditorWindow>,
    cx: &mut VisualTestContext,
) -> String {
    match rng.below(100) {
        // A drag from a segment or an edge: press, a few moves, release.
        0..=34 => {
            let from = aim(rng, editor, cx);
            let size = cx.update(|window, _| window.viewport_size());
            let to = point(
                from.x + size.width * (rng.unit() - 0.5) * 0.6,
                from.y + size.height * (rng.unit() - 0.5) * 0.3,
            );
            let mods = modifiers(rng);
            cx.simulate_mouse_down(from, MouseButton::Left, mods);
            let moves = 1 + rng.below(8);
            for i in 1..=moves {
                let t = i as f32 / moves as f32;
                let at = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
                cx.simulate_mouse_move(at, Some(MouseButton::Left), mods);
            }
            if rng.below(12) != 0 {
                cx.simulate_mouse_up(to, MouseButton::Left, mods);
            }
            format!("drag {from:?} -> {to:?} {mods:?}")
        }
        35..=49 => {
            let at = if rng.below(3) == 0 {
                point_in(rng, cx)
            } else {
                aim(rng, editor, cx)
            };
            let mods = modifiers(rng);
            if rng.below(5) == 0 {
                cx.simulate_mouse_down(at, MouseButton::Right, mods);
                cx.simulate_mouse_up(at, MouseButton::Right, mods);
                format!("right click {at:?}")
            } else {
                cx.simulate_click(at, mods);
                format!("click {at:?} {mods:?}")
            }
        }
        50..=57 => {
            let at = point_in(rng, cx);
            let mods = modifiers(rng);
            let dx = (rng.unit() - 0.5) * 800.;
            let dy = (rng.unit() - 0.5) * 800.;
            cx.simulate_event(ScrollWheelEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                modifiers: mods,
                touch_phase: TouchPhase::Moved,
            });
            format!("wheel {at:?} {dx:.0},{dy:.0} {mods:?}")
        }
        58..=79 => {
            let key = *rng.pick(&KEYS);
            cx.simulate_keystrokes(key);
            format!("key {key}")
        }
        80..=82 => {
            let (theme, label) = match rng.below(3) {
                0 => (crate::store::AppTheme::Dark, "dark"),
                1 => (crate::store::AppTheme::Light, "light"),
                _ => (crate::store::AppTheme::System, "system"),
            };
            cx.update(|_, cx| crate::theme::set_preference(theme, cx));
            format!("theme {label}")
        }
        83..=85 => {
            let (w, h) = match rng.below(4) {
                0 => (EDITOR_WIDTH, EDITOR_HEIGHT),
                1 => (EDITOR_WIDTH * 0.55, EDITOR_HEIGHT * 0.55),
                2 => (2560., 1600.),
                _ => (600. + rng.unit() * 1900., 400. + rng.unit() * 1100.),
            };
            // The timeline view keeps its height for its rows.
            let h = if matches!(shape, Shape::Shell) {
                h
            } else {
                h.max(520.)
            };
            cx.simulate_resize(gpui::size(px(w), px(h)));
            format!("resize {w:.0}x{h:.0}")
        }
        86..=88 => {
            let tab = *rng.pick(&PanelTab::ALL);
            editor.update_in(cx, |editor, window, cx| {
                editor.switch_panel_tab(tab, window, cx);
                window.focus(&editor.focus, cx);
            });
            format!("panel {tab:?}")
        }
        89..=90 => {
            let index = rng.below(7) as usize;
            editor.update_in(cx, |editor, window, cx| {
                editor.select_sidebar_tab(index, window, cx);
                window.focus(&editor.focus, cx);
            });
            format!("sidebar {index}")
        }
        91..=93 => {
            let duration = editor.read_with(cx, |editor, _| {
                editor.summary().map_or(10., |summary| summary.duration)
            });
            let t = f64::from(rng.unit()) * duration * 1.2 - duration * 0.1;
            editor.update(cx, |editor, cx| editor.seek_to_time(t, cx));
            format!("seek {t:.2}")
        }
        94..=97 => {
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
    let (editor, cx) = open(cx, shape);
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
        let action = step(&mut rng, shape, &editor, cx);
        log.push(action);
        let (_, _, drag, _) = snapshot(&editor, cx);
        dragging += usize::from(drag);
        settle(cx);
        let at = format!(
            "{shape:?} seed {seed} step {i}; last steps: {:?}",
            &log[log.len().saturating_sub(6)..]
        );
        check_timeline(&editor, cx, &at);
        let (timeline, history, _, selection) = snapshot(&editor, cx);
        changed += usize::from(timeline != last);
        selected += usize::from(selection);
        peak_history = peak_history.max(history);
        last = timeline;
    }
    let end = point_in(&mut rng, cx);
    cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_keystrokes("escape");
    settle(cx);
    check_timeline(&editor, cx, &format!("{shape:?} seed {seed} end"));
    let segments = last.matches("\"start\"").count();
    println!(
        "fuzz {shape:?} seed {seed}: {steps} steps, timeline changed on {changed}, drag active on {dragging}, selection on {selected}, peak history {peak_history}, {segments} timed objects at the end"
    );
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
fuzz!(fuzz_whole_window, Shape::Shell, 4);
