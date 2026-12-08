// Private probe, never in the repo. Renders every frame of projects whose zooms all have default
// speeds through the real frame renderer and prints one hash per frame, so two commits can be
// compared frame for frame. Uses only the crate's public surface and JSON for the segments, so
// the same file builds on a commit from before zoom speeds existed.
use super::*;
use cap_project::{BackgroundSource, CursorMoveEvent, ZoomSegment};
use std::io::Write;

const SCREEN: XY<u32> = XY { x: 160, y: 90 };
const OUTPUT: XY<u32> = XY { x: 640, y: 360 };
const FPS: u32 = 60;
const DURATION: f64 = 12.0;

async fn constants() -> RenderVideoConstants {
    let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "zoom-rows",
        "display": { "path": "display.mp4", "fps": FPS },
        "camera": null, "audio": null, "cursor": null
    }))
    .expect("metadata");
    let meta = recording_meta
        .studio_meta()
        .expect("studio metadata")
        .clone();
    RenderVideoConstants::new_with_options(
        RenderOptions {
            screen_size: SCREEN,
            camera_size: None,
            preserve_screen_alpha: false,
        },
        recording_meta,
        meta,
    )
    .await
    .expect("render constants")
}

/// A white screen with blocks of different colours off centre, so a change in zoom amount or in
/// where the zoom is centred changes pixels.
fn frames(time: f32) -> DecodedSegmentFrames {
    let mut data = Vec::with_capacity((SCREEN.x * SCREEN.y * 4) as usize);
    for y in 0..SCREEN.y {
        for x in 0..SCREEN.x {
            let pixel: [u8; 4] = if (70..90).contains(&x) && (35..55).contains(&y) {
                [0, 0, 0, 255]
            } else if (12..40).contains(&x) && (8..26).contains(&y) {
                [220, 30, 30, 255]
            } else if (118..150).contains(&x) && (60..82).contains(&y) {
                [30, 160, 60, 255]
            } else if (x / 8 + y / 8) % 2 == 0 {
                [255, 255, 255, 255]
            } else {
                [232, 236, 244, 255]
            };
            data.extend_from_slice(&pixel);
        }
    }
    DecodedSegmentFrames {
        screen_size: SCREEN,
        screen_frame: Some(DecodedFrame::new(data, SCREEN.x, SCREEN.y)),
        camera_frame: None,
        segment_time: time,
        recording_time: time,
        segment_has_camera: false,
        display_placeholder: false,
    }
}

fn zoom_segments() -> Vec<ZoomSegment> {
    serde_json::from_value(serde_json::json!([
        { "start": 0.6, "end": 2.4, "amount": 2.0, "mode": "auto" },
        { "start": 2.4, "end": 3.4, "amount": 1.6, "mode": { "manual": { "x": 0.3, "y": 0.7 } } },
        { "start": 4.2, "end": 5.4, "amount": 2.2, "mode": "auto", "instantAnimation": true },
        { "start": 5.9, "end": 7.1, "amount": 1.8, "mode": { "manual": { "x": 0.8, "y": 0.2 } } },
        { "start": 7.5, "end": 8.3, "amount": 2.5, "mode": { "manual": { "x": 0.1, "y": 0.9 } },
          "instantAnimation": true },
        { "start": 8.35, "end": 10.5, "amount": 1.7, "mode": "auto" }
    ]))
    .expect("zoom segments")
}

fn cursor() -> CursorEvents {
    let moves = (0..(DURATION * 60.0) as usize)
        .map(|i| CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "default".to_string(),
            time_ms: i as f64 * 1000.0 / 60.0,
            x: ((i as f64 * 0.011).sin() + 1.0) / 2.0,
            y: ((i as f64 * 0.007).cos() + 1.0) / 2.0,
        })
        .collect();
    CursorEvents {
        moves,
        clicks: Vec::new(),
    }
}

fn project(early: bool, motion_version: u32) -> ProjectConfiguration {
    let mut project = ProjectConfiguration::default();
    project.background.source = BackgroundSource::Color {
        value: [0, 0, 255],
        alpha: 255,
    };
    project.background.padding = 0.0;
    project.background.rounding = 0.0;
    project.background.shadow = 0.0;
    project.cursor.hide = true;
    project.screen_motion_version = motion_version;
    project.screen_movement_spring.start_zooms_early = early;
    let mut timeline: cap_project::TimelineConfiguration =
        serde_json::from_value(serde_json::json!({
            "segments": [{ "start": 0.0, "end": DURATION, "timescale": 1.0 }],
            "zoomSegments": []
        }))
        .expect("timeline");
    timeline.zoom_segments = zoom_segments();
    project.timeline = Some(timeline);
    project
}

fn fnv(hash: u64, word: u64) -> u64 {
    (hash ^ word).wrapping_mul(0x0100_0000_01b3)
}

fn frame_hash(frame: &RenderedFrame) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for y in 0..frame.height {
        let start = (y * frame.padded_bytes_per_row) as usize;
        for byte in &frame.data[start..start + (frame.width * 4) as usize] {
            hash = fnv(hash, u64::from(*byte));
        }
    }
    hash
}

#[tokio::test]
async fn zoom_frame_rows() {
    let constants = constants().await;
    let mut renderer = FrameRenderer::new(&constants);
    let mut layers = RendererLayers::new(&constants.device, &constants.queue);
    let cursor = cursor();
    let mut out = std::env::var_os("ZOOM_ROWS_OUT")
        .map(|path| std::fs::File::create(path).expect("rows file"));
    let mut emit = |line: String| {
        println!("{line}");
        if let Some(out) = out.as_mut() {
            writeln!(out, "{line}").expect("rows file");
        }
    };
    let frame_count = (DURATION * f64::from(FPS)) as u32;
    for early in [false, true] {
        for motion_version in [0, cap_project::SCREEN_MOTION_VERSION] {
            let project = project(early, motion_version);
            let shared = Arc::new(project.clone());
            let mut zoom = ZoomTransformTimeline::from_project(&project, &cursor, DURATION, SCREEN);
            zoom.precompute();
            let variant = format!("early={early} motion={motion_version}");

            let mut samples = 0xcbf2_9ce4_8422_2325u64;
            let mut snapped = 0u32;
            for fps in [24.0f64, 30.0, 60.0] {
                let mut frame = 0.0f64;
                while frame / fps <= DURATION {
                    let secs = (frame / fps) as f32;
                    let sample = zoom.sample(secs);
                    for value in [
                        sample.t,
                        sample.bounds.top_left.x,
                        sample.bounds.top_left.y,
                        sample.bounds.bottom_right.x,
                        sample.bounds.bottom_right.y,
                    ] {
                        samples = fnv(samples, value.to_bits());
                    }
                    let previous = ((frame - 1.0).max(0.0) / fps) as f32;
                    if zoom.snapped_within(previous, secs) {
                        snapped += 1;
                        samples = fnv(samples, frame as u64);
                    }
                    frame += 1.0;
                }
            }
            emit(format!("ROW-SAMPLES {variant} hash={samples} cut_frames={snapped}"));

            let mut all = 0xcbf2_9ce4_8422_2325u64;
            let mut zoomed = 0u32;
            for frame_number in 0..frame_count {
                let time = frame_number as f32 / FPS as f32;
                if zoom.sample(time).display_amount() > 1.01 {
                    zoomed += 1;
                }
                let frames = frames(time);
                let uniforms = ProjectUniforms::new(
                    &constants,
                    &shared,
                    frame_number,
                    FPS,
                    OUTPUT,
                    &cursor,
                    &frames,
                    DURATION,
                    &zoom,
                );
                let frame = renderer
                    .render_immediate(frames, uniforms, &cursor, true, &mut layers)
                    .await
                    .expect("rendered frame");
                let hash = frame_hash(&frame);
                all = fnv(all, hash);
                emit(format!("ROW-FRAME {variant} frame={frame_number} hash={hash}"));
            }
            emit(format!(
                "ROW-ALL {variant} frames={frame_count} zoomed_frames={zoomed} hash={all}"
            ));
            assert!(zoomed > frame_count / 3, "{variant}: the fixture barely zooms");
        }
    }
}
