// Private probe, never in the repo. Wall time of ZoomTransformTimeline::from_project alone (no
// precompute) on a worst realistic project: one hour, 200 zooms with speeds, most gaps joined,
// a pointer event every 8 ms, one style crop over the whole timeline. Prints one COST line per
// run in milliseconds: the "build" field is the BoxMiddle project, the "sample" field the
// TimeWeighted one (median of three constructions each).
use super::*;
use cap_project::{CursorMoveEvent, ZoomSegment};
use std::time::Instant;

const DURATION: f64 = 3600.0;
const SCREEN: XY<u32> = XY { x: 1920, y: 1080 };
const ZOOMS: usize = 200;
const CROP_WIDTH: f64 = 1280.0 / 1920.0;
const SPOTS: [(f64, f64); 4] = [(0.3, 0.3), (0.7, 0.6), (0.4, 0.7), (0.65, 0.35)];
const GAPS: [f64; 6] = [0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
const RATES: [f64; 3] = [0.5, 1.0, 2.0];

fn spans() -> Vec<(f64, f64)> {
    let step = DURATION / ZOOMS as f64;
    (0..ZOOMS)
        .map(|index| {
            let start = index as f64 * step + 0.5;
            (start, start + step - GAPS[index % GAPS.len()])
        })
        .collect()
}

fn project(motion_version: u32) -> ProjectConfiguration {
    let segments: Vec<serde_json::Value> = spans()
        .iter()
        .enumerate()
        .map(|(index, (start, end))| {
            let spot = SPOTS[index % SPOTS.len()];
            let mode = if index % 3 == 2 {
                serde_json::json!("auto")
            } else {
                serde_json::json!({ "manual": { "x": spot.0, "y": spot.1 } })
            };
            serde_json::json!({
                "start": start, "end": end, "amount": 2.0, "mode": mode,
                "inSpeed": RATES[index % 3], "outSpeed": RATES[(index + 1) % 3]
            })
        })
        .collect();
    let zoom_segments: Vec<ZoomSegment> =
        serde_json::from_value(serde_json::Value::Array(segments)).expect("zoom segments");
    let mut background =
        serde_json::to_value(cap_project::BackgroundConfiguration::default()).expect("background");
    background["crop"] =
        serde_json::json!({ "position": { "x": 0, "y": 0 }, "size": { "x": 1280, "y": 1080 } });
    let mut project = ProjectConfiguration::default();
    project.screen_motion_version = motion_version;
    let mut timeline: cap_project::TimelineConfiguration =
        serde_json::from_value(serde_json::json!({
            "segments": [{ "start": 0.0, "end": DURATION, "timescale": 1.0 }],
            "zoomSegments": [],
            "styleSegments": [{
                "start": 0.0, "end": DURATION, "track": 0,
                "overrides": { "background": background }
            }]
        }))
        .expect("timeline");
    assert_eq!(timeline.style_segments.len(), 1, "style segment");
    timeline.zoom_segments = zoom_segments;
    project.timeline = Some(timeline);
    project
}

// Near each zoom's spot through the zoom and most of the gap after it, then across to the next
// zoom's spot in the gap's last 15%, one event every 8 ms, in raw screen coordinates.
fn cursor() -> CursorEvents {
    let spans = spans();
    let raw = |spot: (f64, f64)| (spot.0 * CROP_WIDTH, spot.1);
    let mut zoom = 0;
    let moves = (0..(DURATION * 125.0) as usize)
        .map(|index| {
            let secs = index as f64 * 0.008;
            while zoom + 1 < spans.len() && secs >= spans[zoom + 1].0 {
                zoom += 1;
            }
            let here = raw(SPOTS[zoom % SPOTS.len()]);
            let next = raw(SPOTS[(zoom + 1) % SPOTS.len()]);
            let (ends, starts) = (
                spans[zoom].1,
                spans.get(zoom + 1).map_or(f64::MAX, |span| span.0),
            );
            let leaves = ends + (starts - ends) * 0.85;
            let share = ((secs - leaves) / (starts - leaves)).clamp(0.0, 1.0);
            let wobble = (secs * 3.1).sin() * 0.01;
            CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "default".to_string(),
                time_ms: secs * 1000.0,
                x: here.0 + (next.0 - here.0) * share + wobble,
                y: here.1 + (next.1 - here.1) * share + wobble * 0.5,
            }
        })
        .collect();
    CursorEvents {
        moves,
        clicks: Vec::new(),
    }
}

fn constructor_ms(project: &ProjectConfiguration, cursor: &CursorEvents) -> f64 {
    let mut runs: Vec<f64> = (0..3)
        .map(|_| {
            let start = Instant::now();
            let timeline = ZoomTransformTimeline::from_project(project, cursor, DURATION, SCREEN);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(timeline);
            elapsed
        })
        .collect();
    runs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    runs[1]
}

#[test]
fn zoom_cost_rows() {
    let cursor = cursor();
    assert_eq!(cursor.moves.len(), 450_000);
    let box_middle = project(0);
    let time_weighted = project(cap_project::SCREEN_MOTION_VERSION);
    let box_ms = constructor_ms(&box_middle, &cursor);
    let weighted_ms = constructor_ms(&time_weighted, &cursor);
    println!(
        "COST rounds=3 build_ns_per_step mean={box_ms:.3} median={box_ms:.3} p95={box_ms:.3} sample_ns_per_frame mean={weighted_ms:.3} median={weighted_ms:.3} p95={weighted_ms:.3} check=0"
    );
}
