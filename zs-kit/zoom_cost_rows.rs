// Private probe, never in the repo. Times the zoom timeline on a paced Manual-only project with a
// style crop (the second cost row) through
// the crate's public surface, so the same file builds on a commit from before zoom speeds
// existed. Prints one COST line per run: nanoseconds per 8 ms step to build the timeline
// (construct plus precompute) and nanoseconds per frame to sample it.
use super::*;
use cap_project::{CursorMoveEvent, ZoomSegment};
use std::time::Instant;

const DURATION: f64 = 120.0;
const SCREEN: XY<u32> = XY { x: 1920, y: 1080 };

fn project() -> ProjectConfiguration {
    // Manual zooms only, every other one with a fast move in so the project
    // has a speed, 0.6 s apart so each pair is joined and waits for the
    // pointer, under a style crop that covers the whole timeline.
    let segments: Vec<serde_json::Value> = (0..38)
        .map(|index| {
            let start = f64::from(index) * 3.0 + 0.5;
            let spot = if index % 2 == 0 {
                (0.3, 0.7)
            } else {
                (0.7, 0.3)
            };
            let mut segment = serde_json::json!({
                "start": start, "end": start + 2.4, "amount": 2.0,
                "mode": { "manual": { "x": spot.0, "y": spot.1 } }
            });
            if index % 2 == 0 {
                segment["inSpeed"] = serde_json::json!(2.0);
            }
            segment
        })
        .collect();
    let zoom_segments: Vec<ZoomSegment> =
        serde_json::from_value(serde_json::Value::Array(segments)).expect("zoom segments");
    let mut background =
        serde_json::to_value(cap_project::BackgroundConfiguration::default()).expect("background");
    background["crop"] =
        serde_json::json!({ "position": { "x": 0, "y": 0 }, "size": { "x": 1280, "y": 1080 } });
    let mut project = ProjectConfiguration::default();
    project.screen_motion_version = cap_project::SCREEN_MOTION_VERSION;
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

fn cursor() -> CursorEvents {
    let moves = (0..(DURATION * 60.0) as usize)
        .map(|i| CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "default".to_string(),
            time_ms: i as f64 * 1000.0 / 60.0,
            x: ((i as f64 * 0.0011).sin() + 1.0) / 2.0,
            y: ((i as f64 * 0.0007).cos() + 1.0) / 2.0,
        })
        .collect();
    CursorEvents {
        moves,
        clicks: Vec::new(),
    }
}

#[test]
fn zoom_cost_rows() {
    let project = project();
    let cursor = cursor();
    let rounds = 200;
    let frames = (DURATION * 60.0) as u32;
    let steps = (DURATION * 125.0) as f64 + 2.0;
    let mut build = Vec::with_capacity(rounds);
    let mut sample = Vec::with_capacity(rounds);
    let mut check = 0.0f64;
    for _ in 0..rounds {
        let start = Instant::now();
        let mut timeline = ZoomTransformTimeline::from_project(&project, &cursor, DURATION, SCREEN);
        timeline.precompute();
        build.push(start.elapsed().as_secs_f64() * 1e9 / steps);
        let timeline = std::hint::black_box(timeline);
        let start = Instant::now();
        for frame in 0..frames {
            check += std::hint::black_box(timeline.sample(frame as f32 / 60.0)).t;
        }
        sample.push(start.elapsed().as_secs_f64() * 1e9 / f64::from(frames));
    }
    let stats = |values: &mut Vec<f64>| {
        values.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let p95 = values[(values.len() as f64 * 0.95) as usize - 1];
        (mean, values[values.len() / 2], p95)
    };
    let (build_mean, build_median, build_p95) = stats(&mut build);
    let (sample_mean, sample_median, sample_p95) = stats(&mut sample);
    println!(
        "COST rounds={rounds} build_ns_per_step mean={build_mean:.2} median={build_median:.2} p95={build_p95:.2} sample_ns_per_frame mean={sample_mean:.3} median={sample_median:.3} p95={sample_p95:.3} check={check}"
    );
}
