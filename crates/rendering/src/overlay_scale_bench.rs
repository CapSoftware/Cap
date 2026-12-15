use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use cap_project::{
    Camera3DSegment, CursorEvents, ImageSegment, MaskSegment, ProjectConfiguration, RecordingMeta,
    ShapeAnimation, ShapeKind, ShapeSegment, TextSegment, TimelineConfiguration, XY,
};

use crate::{
    DecodedSegmentFrames, FrameRenderStageTimings, ProjectUniforms, RenderOptions,
    RenderVideoConstants, RendererLayers, ZoomTransformTimeline, decoder::DecodedFrame,
};

struct CountingAlloc;

static ALLOC_COUNT: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

struct AllocationSnapshot {
    count: u64,
    bytes: u64,
}

fn allocation_snapshot() -> AllocationSnapshot {
    AllocationSnapshot {
        count: ALLOC_COUNT.load(Ordering::Relaxed),
        bytes: ALLOC_BYTES.load(Ordering::Relaxed),
    }
}

fn reset_allocation_snapshot() {
    ALLOC_COUNT.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
}

fn timeline_with(edit: impl FnOnce(&mut TimelineConfiguration)) -> TimelineConfiguration {
    let mut timeline: TimelineConfiguration =
        serde_json::from_value(serde_json::json!({"segments": [], "zoomSegments": []})).unwrap();
    edit(&mut timeline);
    timeline
}

fn text_segments(count: usize, active: usize) -> Vec<TextSegment> {
    let template: TextSegment = serde_json::from_value(serde_json::json!({
        "start": 0.0,
        "end": 3600.0,
        "content": "Overlay",
        "fontSize": 48.0,
        "animationIn": "none",
        "animationOut": "none",
        "fadeDuration": 0.0
    }))
    .unwrap();
    (0..count)
        .map(|index| {
            let mut segment = template.clone();
            segment.track = ((index * 97) % 4) as u32;
            segment.content = format!("Overlay {index}: one line");
            if index >= active {
                segment.start = 4000.0 + index as f64;
                segment.end = segment.start + 4.0;
            }
            segment
        })
        .collect()
}

fn shape_segments(count: usize) -> Vec<ShapeSegment> {
    (0..count)
        .map(|index| {
            let mut shape = ShapeSegment::default();
            shape.start = 0.0;
            shape.end = 3600.0;
            shape.track = ((index * 31) % 4) as u32;
            shape.kind = if index % 3 == 0 {
                ShapeKind::Rectangle
            } else {
                ShapeKind::Ellipse
            };
            shape.from = XY::new(0.1 + (index % 20) as f64 * 0.02, 0.2);
            shape.to = XY::new(0.12 + (index % 20) as f64 * 0.02, 0.24);
            shape.animation_in = ShapeAnimation::None;
            shape.animation_out = ShapeAnimation::None;
            shape.fill = index % 2 == 0;
            shape
        })
        .collect()
}

fn mask_segments(count: usize) -> Vec<MaskSegment> {
    let template: MaskSegment = serde_json::from_value(serde_json::json!({
        "start": 0.0,
        "end": 3600.0,
        "maskType": "sensitive",
        "center": {"x": 0.5, "y": 0.5},
        "size": {"x": 0.2, "y": 0.2},
        "feather": 0.1,
        "pixelation": 18.0,
        "fadeDuration": 0.0
    }))
    .unwrap();
    (0..count)
        .map(|index| {
            let mut mask = template.clone();
            mask.track = ((index * 53) % 4) as u32;
            mask.center = XY::new(0.2 + (index % 10) as f64 * 0.07, 0.3);
            mask
        })
        .collect()
}

fn image_segments(count: usize, visible: usize) -> Vec<ImageSegment> {
    (0..count)
        .map(|index| {
            let mut image = ImageSegment {
                start: 0.0,
                end: 3600.0,
                track: ((index * 17) % 4) as u32,
                path: format!("file_{}.png", index % 50),
                center: XY::new(0.2 + (index % 8) as f64 * 0.08, 0.5),
                size: XY::new(0.12, 0.12),
                rounding: 10.0,
                ..Default::default()
            };
            if index >= visible {
                image.start = 4000.0 + index as f64;
                image.end = image.start + 4.0;
            }
            image
        })
        .collect()
}

fn camera3d_segments(count: usize) -> Vec<Camera3DSegment> {
    let template: Camera3DSegment = serde_json::from_value(serde_json::json!({
        "start": 0.0,
        "end": 3600.0,
        "properties": {"tiltX": 12.0, "tiltY": -8.0, "zoom": 1.35, "fov": 60.0},
        "blur": {"mode": "radial", "strength": 4.0, "falloff": 0.4}
    }))
    .unwrap();
    (0..count)
        .map(|index| {
            let mut segment = template.clone();
            if index + 1 < count {
                segment.start = 1000.0 + index as f64;
                segment.end = 2000.0 + index as f64;
            }
            segment
        })
        .collect()
}

fn project_with(edit: impl FnOnce(&mut TimelineConfiguration)) -> Arc<ProjectConfiguration> {
    let mut project = ProjectConfiguration::default();
    project.timeline = Some(timeline_with(edit));
    Arc::new(project)
}

async fn bench_constants(path: &Path) -> RenderVideoConstants {
    let mut metadata: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "overlay-scale-bench",
        "display": {"path": "display.mp4", "fps": 30},
        "camera": null,
        "audio": null,
        "cursor": null
    }))
    .unwrap();
    metadata.project_path = path.to_path_buf();
    let studio = metadata.studio_meta().unwrap().clone();
    RenderVideoConstants::new_with_options(
        RenderOptions {
            screen_size: XY::new(1920, 1080),
            camera_size: None,
            preserve_screen_alpha: false,
        },
        metadata,
        studio,
    )
    .await
    .unwrap()
}

fn frame_stubs(size: XY<u32>) -> DecodedSegmentFrames {
    DecodedSegmentFrames {
        screen_size: size,
        screen_frame: Some(DecodedFrame::new(Vec::new(), size.x, size.y)),
        camera_frame: None,
        segment_time: 0.0,
        recording_time: 0.0,
        segment_has_camera: false,
        display_placeholder: false,
    }
}

fn zero_timings() -> FrameRenderStageTimings {
    FrameRenderStageTimings {
        prepare_duration: Duration::ZERO,
        background_prepare_duration: Duration::ZERO,
        background_blur_prepare_duration: Duration::ZERO,
        display_prepare_duration: Duration::ZERO,
        cursor_prepare_duration: Duration::ZERO,
        camera_prepare_duration: Duration::ZERO,
        camera_only_prepare_duration: Duration::ZERO,
        camera_blur_prepare_duration: Duration::ZERO,
        text_prepare_duration: Duration::ZERO,
        captions_prepare_duration: Duration::ZERO,
        keyboard_prepare_duration: Duration::ZERO,
        layer_render_duration: Duration::ZERO,
        finish_duration: Duration::ZERO,
        finish_wait_previous_duration: Duration::ZERO,
        finish_resize_duration: Duration::ZERO,
        finish_submit_readback_duration: Duration::ZERO,
        immediate_flush_duration: Duration::ZERO,
    }
}

fn report(
    name: &str,
    frames: u64,
    durations: &mut [Duration],
    allocations: AllocationSnapshot,
    scans: u64,
    io: (u64, u64),
    extra: serde_json::Value,
) {
    durations.sort_by_key(|duration| *duration);
    let median = durations[durations.len() / 2].as_secs_f64() * 1e6;
    let p95 = durations[durations.len() * 95 / 100].as_secs_f64() * 1e6;
    let mut value = serde_json::json!({
        "case": name,
        "frames": frames,
        "median_us": median,
        "p95_us": p95,
        "allocs_per_frame": allocations.count as f64 / frames as f64,
        "alloc_bytes_per_frame": allocations.bytes as f64 / frames as f64,
        "segment_scans_per_frame": scans as f64 / frames as f64,
        "file_version_reads_per_frame": io.0 as f64 / frames as f64,
        "metadata_tasks_per_frame": io.1 as f64 / frames as f64,
    });
    if let (Some(target), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    println!("OVERLAY_BENCH {value}");
}

fn bench_uniforms(
    constants: &RenderVideoConstants,
    name: &str,
    project: &Arc<ProjectConfiguration>,
    frames: u64,
    events: &CursorEvents,
    zoom: &ZoomTransformTimeline,
    stubs: &DecodedSegmentFrames,
) {
    let size = XY::new(1920u32, 1080u32);
    let make = |frame_number: u32| {
        ProjectUniforms::new(
            black_box(constants),
            black_box(project),
            frame_number,
            30,
            size,
            events,
            stubs,
            3600.0,
            zoom,
        )
    };
    for frame in 0..2 {
        let uniforms = make(30 + frame);
        black_box(&uniforms);
    }
    crate::overlay_probe::reset_scans();
    crate::layers::image::reset_image_io_counts();
    reset_allocation_snapshot();
    let mut durations = Vec::with_capacity(frames as usize);
    for index in 0..frames {
        let frame_number = 30 + index as u32;
        let start = Instant::now();
        let uniforms = make(frame_number);
        durations.push(start.elapsed());
        black_box(&uniforms);
    }
    report(
        name,
        frames,
        &mut durations,
        allocation_snapshot(),
        crate::overlay_probe::scan_count(),
        crate::layers::image::image_io_counts(),
        serde_json::json!({}),
    );
}

async fn bench_overlay_layers(
    constants: &RenderVideoConstants,
    layers: &mut RendererLayers,
    name: &str,
    project: &Arc<ProjectConfiguration>,
    frames: u64,
    events: &CursorEvents,
    zoom: &ZoomTransformTimeline,
    stubs: &DecodedSegmentFrames,
) {
    let size = XY::new(1920u32, 1080u32);
    let uniforms = ProjectUniforms::new(
        constants, project, 30, 30, size, events, stubs, 3600.0, zoom,
    );
    let mut timings = zero_timings();
    {
        layers
            .prepare_frame_overlays(constants, &uniforms, stubs, &mut timings)
            .await;
        for _ in 0..1 {
            layers
                .prepare_frame_overlays(constants, &uniforms, stubs, &mut timings)
                .await;
        }
        crate::overlay_probe::reset_scans();
        crate::layers::image::reset_image_io_counts();
        reset_allocation_snapshot();
        let mut durations = Vec::with_capacity(frames as usize);
        for _ in 0..frames {
            let start = Instant::now();
            layers
                .prepare_frame_overlays(constants, &uniforms, stubs, &mut timings)
                .await;
            durations.push(start.elapsed());
        }
        report(
            name,
            frames,
            &mut durations,
            allocation_snapshot(),
            crate::overlay_probe::scan_count(),
            crate::layers::image::image_io_counts(),
            serde_json::json!({}),
        );
    }
}

#[test]
#[ignore = "overlay scaling benchmark; run in release with --ignored --nocapture --test-threads=1"]
fn overlay_scale_benchmark() {
    let directory = tempfile::tempdir().unwrap();
    for index in 0..50 {
        image::RgbaImage::from_pixel(2, 2, image::Rgba([(index * 5) as u8, 40, 200, 255]))
            .save(directory.path().join(format!("file_{index}.png")))
            .unwrap();
    }
    let size = XY::new(1920u32, 1080u32);
    let stubs = frame_stubs(size);
    let events = CursorEvents::default();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    runtime.block_on(async {
        let constants = bench_constants(directory.path()).await;
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);

        let projects: Vec<(&str, Arc<ProjectConfiguration>, u64)> = vec![
            ("base_empty", project_with(|_| {}), 40),
            (
                "uniforms_text_10k_dense",
                project_with(|timeline| timeline.text_segments = text_segments(10_000, 10_000)),
                40,
            ),
            (
                "uniforms_text_10k_sparse_4",
                project_with(|timeline| timeline.text_segments = text_segments(10_000, 4)),
                40,
            ),
            (
                "uniforms_shapes_10k_dense",
                project_with(|timeline| timeline.shape_segments = shape_segments(10_000)),
                40,
            ),
            (
                "uniforms_masks_10k_dense",
                project_with(|timeline| timeline.mask_segments = mask_segments(10_000)),
                40,
            ),
            (
                "uniforms_images_1k_20_visible",
                project_with(|timeline| timeline.image_segments = image_segments(1_000, 20)),
                40,
            ),
            (
                "uniforms_camera3d_1k_active_last",
                project_with(|timeline| timeline.camera3d_segments = camera3d_segments(1_000)),
                40,
            ),
            (
                "uniforms_combined_10k_text_10k_shape_10k_mask_1k_image_1k_camera",
                project_with(|timeline| {
                    timeline.text_segments = text_segments(10_000, 10_000);
                    timeline.shape_segments = shape_segments(10_000);
                    timeline.mask_segments = mask_segments(10_000);
                    timeline.image_segments = image_segments(1_000, 20);
                    timeline.camera3d_segments = camera3d_segments(1_000);
                }),
                40,
            ),
        ];

        for (name, project, frames) in &projects {
            let mut zoom = ZoomTransformTimeline::from_project(project, &events, 3600.0, size);
            zoom.ensure_precomputed_until(60.0);
            bench_uniforms(&constants, name, project, *frames, &events, &zoom, &stubs);
        }

        let layer_projects: Vec<(&str, Arc<ProjectConfiguration>, u64)> = vec![
            (
                "layer_text_10k_dense",
                project_with(|timeline| timeline.text_segments = text_segments(10_000, 10_000)),
                2,
            ),
            (
                "layer_shapes_10k_dense",
                project_with(|timeline| timeline.shape_segments = shape_segments(10_000)),
                30,
            ),
            (
                "layer_images_1k_50_files_20_visible",
                project_with(|timeline| timeline.image_segments = image_segments(1_000, 20)),
                30,
            ),
        ];

        for (name, project, frames) in &layer_projects {
            let mut zoom = ZoomTransformTimeline::from_project(project, &events, 3600.0, size);
            zoom.ensure_precomputed_until(60.0);
            bench_overlay_layers(
                &constants,
                &mut layers,
                name,
                project,
                *frames,
                &events,
                &zoom,
                &stubs,
            )
            .await;
        }
    });
}
