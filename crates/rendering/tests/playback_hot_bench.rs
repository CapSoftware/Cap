use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    sync::Arc,
    time::Instant,
};

use cap_project::{
    CursorClickEvent, CursorEvents, CursorMoveEvent, ProjectConfiguration, RecordingMeta, XY,
};
use cap_rendering::{
    DecodedSegmentFrames, FrameRenderer, PrecomputedCursorTimeline, ProjectUniforms, RenderOptions,
    RenderVideoConstants, RendererLayers, ZoomTransformTimeline, decoder::DecodedFrame,
};
use serde_json::json;

struct CountingAlloc;

thread_local! {
    static TRACKING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACKING.with(|tracking| {
            if tracking.get() {
                ALLOCS.with(|allocs| allocs.set(allocs.get() + 1));
            }
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        TRACKING.with(|tracking| {
            if tracking.get() {
                ALLOCS.with(|allocs| allocs.set(allocs.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn count_allocs<T>(f: impl FnOnce() -> T) -> (T, usize) {
    ALLOCS.with(|allocs| allocs.set(0));
    TRACKING.with(|tracking| tracking.set(true));
    let value = f();
    TRACKING.with(|tracking| tracking.set(false));
    (value, ALLOCS.with(Cell::get))
}

fn begin_alloc_count() {
    ALLOCS.with(|allocs| allocs.set(0));
    TRACKING.with(|tracking| tracking.set(true));
}

fn end_alloc_count() -> usize {
    TRACKING.with(|tracking| tracking.set(false));
    ALLOCS.with(Cell::get)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

const FPS: u32 = 60;
const DURATION: f64 = 60.0;
const SCREEN: XY<u32> = XY { x: 1920, y: 1080 };

fn cursor_events() -> CursorEvents {
    let moves = (0..7200)
        .map(|index| {
            let t = index as f64 / 120.0;
            CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "primary".to_string(),
                time_ms: t * 1000.0,
                x: (0.5 + 0.32 * (t * 0.9).sin() * (t * 0.17).cos()).clamp(0.02, 0.98),
                y: (0.5 + 0.30 * (t * 1.3).cos() * (t * 0.23).sin()).clamp(0.02, 0.98),
            }
        })
        .collect();
    let clicks = (1..44)
        .flat_map(|index| {
            let t = 0.7 + f64::from(index - 1) * 1.37;
            [true, false]
                .into_iter()
                .enumerate()
                .map(move |(offset, down)| CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_num: 0,
                    cursor_id: "primary".to_string(),
                    time_ms: t * 1000.0 + if offset == 0 { 0.0 } else { 80.0 },
                    down,
                })
        })
        .collect();
    CursorEvents { clicks, moves }
}

fn project() -> ProjectConfiguration {
    let caption_segments: Vec<_> = (0..25)
        .map(|index| {
            let start = 0.5 + f64::from(index) * 2.1;
            let text = "Today I want to walk you through the new export flow";
            let words: Vec<_> = text
                .split_whitespace()
                .enumerate()
                .map(|(word_index, word)| {
                    let unit = 1.7 / 10.0;
                    json!({
                        "text": word,
                        "start": start + word_index as f64 * unit,
                        "end": start + (word_index as f64 + 1.0) * unit - 0.015,
                    })
                })
                .collect();
            json!({
                "id": format!("caption-{index}"),
                "start": start,
                "end": start + 1.8,
                "text": text,
                "words": words,
            })
        })
        .collect();
    let keyboard_segments: Vec<_> = (0..16)
        .map(|index| {
            let start = 0.3 + f64::from(index) * 3.6;
            let texts = [
                "cargo test --release",
                "git status",
                "npm run dev",
                "export video",
            ];
            let text = texts[index as usize % texts.len()];
            let keys: Vec<_> = text
                .chars()
                .enumerate()
                .map(|(key_index, ch)| {
                    json!({"key": ch.to_string(), "timeOffset": key_index as f64 * 140.0})
                })
                .collect();
            json!({
                "id": format!("kb-manual-{index}"),
                "start": start,
                "end": start + 2.8,
                "displayText": text,
                "keys": keys,
            })
        })
        .collect();
    let zoom_segments: Vec<_> = (0..6)
        .map(|index| {
            let start = 4.0 + f64::from(index) * 10.0;
            json!({
                "start": start,
                "end": start + 3.5,
                "amount": 1.35 + f64::from(index % 3) * 0.05,
                "mode": {"manual": {"x": 0.38, "y": 0.42}},
            })
        })
        .collect();
    let text_segments: Vec<_> = (0..4)
        .map(|index| {
            let start = 2.0 + f64::from(index) * 15.0;
            json!({
                "start": start,
                "end": start + 4.0,
                "content": "Playback hot path",
                "center": {"x": 0.5, "y": 0.12},
                "size": {"x": 0.35, "y": 0.12},
                "strokeWidth": 2.0,
                "shadow": 0.4,
                "backgroundStyle": "highlight",
            })
        })
        .collect();

    serde_json::from_value(json!({
        "background": {
            "source": {"type": "color", "value": [30, 34, 42], "alpha": 255},
            "padding": 8.0,
            "rounding": 5.5,
        },
        "cursor": {"type": "circle", "ripple": {"enabled": true}},
        "screenMotionBlur": 0.8,
        "captions": {
            "segments": caption_segments,
            "settings": {"enabled": true},
            "sourceTimed": true,
        },
        "keyboard": {"settings": {"enabled": true, "style": "macos", "theme": "dark"}},
        "timeline": {
            "segments": [{"recordingClip": 0, "start": 0.0, "end": DURATION, "timescale": 1.0}],
            "zoomSegments": zoom_segments,
            "sceneSegments": [],
            "maskSegments": [],
            "textSegments": text_segments,
            "captionSegments": caption_segments,
            "keyboardSegments": keyboard_segments,
            "audioSegments": [],
            "camera3dSegments": [],
        },
    }))
    .expect("project")
}

fn decoded_frame(source: &Arc<Vec<u8>>, time: f32) -> DecodedSegmentFrames {
    DecodedSegmentFrames {
        screen_size: SCREEN,
        screen_frame: Some(DecodedFrame::new_with_arc(
            Arc::clone(source),
            SCREEN.x,
            SCREEN.y,
        )),
        camera_frame: None,
        segment_time: time,
        recording_time: time,
        segment_has_camera: false,
        display_placeholder: false,
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
async fn benchmark_playback_hot_path() {
    let recording_meta: RecordingMeta = serde_json::from_value(json!({
        "pretty_name": "playback-hot-1080p60",
        "display": {"path": "display.mp4", "fps": FPS},
        "camera": null,
        "audio": null,
        "cursor": null,
    }))
    .unwrap();
    let meta = recording_meta.studio_meta().unwrap().clone();
    let mut constants = RenderVideoConstants::new_with_options(
        RenderOptions {
            screen_size: SCREEN,
            camera_size: None,
            preserve_screen_alpha: false,
        },
        recording_meta,
        meta,
    )
    .await
    .expect("graphics device");
    constants.options.screen_size = SCREEN;
    println!("adapter={}", constants._adapter.get_info().name);

    let project = Arc::new(project());
    let events = cursor_events();
    let cursor = PrecomputedCursorTimeline::new(
        &events,
        Some(
            cap_rendering::spring_mass_damper::SpringMassDamperSimulationConfig {
                tension: project.cursor.tension,
                mass: project.cursor.mass,
                friction: project.cursor.friction,
            },
        ),
        Some(project.cursor.click_spring_config()),
    );
    let mut zoom = ZoomTransformTimeline::from_project(&project, &events, DURATION, SCREEN);
    zoom.precompute();

    let pixel = (0..SCREEN.x * SCREEN.y)
        .flat_map(|index| {
            let x = index % SCREEN.x;
            let y = index / SCREEN.x;
            [(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255]
        })
        .collect::<Vec<_>>();
    let sources: Vec<Arc<Vec<u8>>> = (0..4).map(|_| Arc::new(pixel.clone())).collect();

    let uniform_frames = 600u32;
    let mut uniform_us = Vec::with_capacity(uniform_frames as usize);
    let mut uniform_allocs = Vec::with_capacity(uniform_frames as usize);
    for index in 0..uniform_frames {
        let frame_number = 15 + index * 5;
        let time = frame_number as f32 / FPS as f32;
        let frames = decoded_frame(&sources[index as usize % sources.len()], time);
        let started = Instant::now();
        let (uniforms, allocs) = count_allocs(|| {
            ProjectUniforms::new_with_precomputed_cursor(
                &constants,
                &project,
                frame_number,
                FPS,
                SCREEN,
                &events,
                &frames,
                DURATION,
                &zoom,
                &cursor,
            )
        });
        let elapsed = started.elapsed().as_secs_f64() * 1e6;
        black_box(uniforms);
        uniform_us.push(elapsed);
        uniform_allocs.push(allocs);
    }
    uniform_us.sort_by(f64::total_cmp);
    uniform_allocs.sort_unstable();
    println!(
        "uniforms us p50={:.1} p95={:.1} allocs p50={} max={}",
        percentile(&uniform_us, 0.5),
        percentile(&uniform_us, 0.95),
        uniform_allocs[uniform_allocs.len() / 2],
        uniform_allocs.last().copied().unwrap_or(0)
    );

    let mut renderer = FrameRenderer::new(&constants);
    let mut layers = RendererLayers::new_for_editor(
        &constants.device,
        &constants.queue,
        constants.is_software_adapter,
        &constants._adapter.get_info(),
    );
    let render_frames = 180u32;
    let mut total_ms = Vec::with_capacity(render_frames as usize);
    let mut prepare_us = Vec::with_capacity(render_frames as usize);
    let mut display_us = Vec::with_capacity(render_frames as usize);
    let mut cursor_us = Vec::with_capacity(render_frames as usize);
    let mut text_us = Vec::with_capacity(render_frames as usize);
    let mut captions_us = Vec::with_capacity(render_frames as usize);
    let mut keyboard_us = Vec::with_capacity(render_frames as usize);
    let mut layer_render_us = Vec::with_capacity(render_frames as usize);
    let mut finish_us = Vec::with_capacity(render_frames as usize);
    let mut render_allocs = Vec::with_capacity(render_frames as usize);
    for index in 0..render_frames {
        let frame_number = 2340 + index;
        let time = frame_number as f32 / FPS as f32;
        let frames = decoded_frame(&sources[index as usize % sources.len()], time);
        let uniforms = ProjectUniforms::new_with_precomputed_cursor(
            &constants,
            &project,
            frame_number,
            FPS,
            SCREEN,
            &events,
            &frames,
            DURATION,
            &zoom,
            &cursor,
        );
        let started = Instant::now();
        begin_alloc_count();
        let result = renderer
            .render_immediate_with_timings(frames, uniforms, &events, true, &mut layers)
            .await;
        let allocs = end_alloc_count();
        let elapsed = started.elapsed();
        let (frame, timings) = result.expect("render");
        black_box(&frame);
        let us = |d: std::time::Duration| d.as_secs_f64() * 1e6;
        total_ms.push(elapsed.as_secs_f64() * 1e3);
        prepare_us.push(us(timings.prepare_duration));
        display_us.push(us(timings.display_prepare_duration));
        cursor_us.push(us(timings.cursor_prepare_duration));
        text_us.push(us(timings.text_prepare_duration));
        captions_us.push(us(timings.captions_prepare_duration));
        keyboard_us.push(us(timings.keyboard_prepare_duration));
        layer_render_us.push(us(timings.layer_render_duration));
        finish_us.push(us(timings.finish_duration));
        render_allocs.push(allocs);
    }
    let report = |name: &str, values: &mut Vec<f64>| {
        values.sort_by(f64::total_cmp);
        println!(
            "{name} us p50={:.1} p95={:.1}",
            percentile(values, 0.5),
            percentile(values, 0.95)
        );
    };
    report("render total ms", &mut total_ms);
    report("prepare", &mut prepare_us);
    report("display", &mut display_us);
    report("cursor", &mut cursor_us);
    report("text", &mut text_us);
    report("captions", &mut captions_us);
    report("keyboard", &mut keyboard_us);
    report("layers", &mut layer_render_us);
    report("finish", &mut finish_us);
    let _ = &renderer;
    let mut steady_allocs: Vec<usize> = render_allocs.into_iter().skip(32).collect();
    steady_allocs.sort_unstable();
    println!(
        "render allocs/frame p50={} p95={} max={}",
        steady_allocs[steady_allocs.len() / 2],
        steady_allocs[steady_allocs.len() * 95 / 100],
        steady_allocs.last().copied().unwrap_or(0)
    );
}
