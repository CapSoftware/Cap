use cap_project::{
    BackgroundConfiguration, CaptionSegment, CaptionTrackSegment, CaptionWord, CaptionsData,
    ProjectConfiguration, ProjectStyleCache, StyleOverrides, StyleSegment,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Instant,
};

struct CountingAllocator;

static COUNT_ALLOCS: AtomicBool = AtomicBool::new(false);
static ALLOCATION_COUNT: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_ALLOCS.load(Ordering::Relaxed) {
            ALLOCATION_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if COUNT_ALLOCS.load(Ordering::Relaxed) {
            ALLOCATION_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

fn measure_allocs<T>(f: impl FnOnce() -> T) -> (T, u64) {
    ALLOCATION_COUNT.store(0, Ordering::Relaxed);
    COUNT_ALLOCS.store(true, Ordering::Relaxed);
    let result = f();
    COUNT_ALLOCS.store(false, Ordering::Relaxed);
    (result, ALLOCATION_COUNT.load(Ordering::Relaxed))
}

fn heavy_project(style_count: usize) -> ProjectConfiguration {
    let caption_count = 10_000usize;
    let caption_segments: Vec<CaptionTrackSegment> = (0..caption_count)
        .map(|index| {
            let start = index as f64 * 0.36;
            CaptionTrackSegment {
                id: format!("caption-{index}"),
                start,
                end: start + 0.35,
                text: "the quick brown fox jumps over the lazy dog".to_string(),
                words: (0..8)
                    .map(|word| CaptionWord {
                        text: format!("word{word}"),
                        start: (start + word as f64 * 0.04) as f32,
                        end: (start + word as f64 * 0.04 + 0.03) as f32,
                    })
                    .collect(),
                fade_duration_override: None,
                linger_duration_override: None,
                position_override: None,
                color_override: None,
                background_color_override: None,
                font_size_override: None,
            }
        })
        .collect();
    let captions = CaptionsData {
        segments: caption_segments
            .iter()
            .map(|segment| CaptionSegment {
                id: segment.id.clone(),
                start: segment.start as f32,
                end: segment.end as f32,
                text: segment.text.clone(),
                words: segment.words.clone(),
                recording_clip: None,
            })
            .collect(),
        source_timed: true,
        ..Default::default()
    };
    let mut project = ProjectConfiguration {
        captions: Some(captions),
        ..Default::default()
    };
    let timeline = project.timeline.get_or_insert_with(|| {
        serde_json::from_value(serde_json::json!({
            "segments": [{"start": 0.0, "end": 3600.0, "timescale": 1.0}],
            "zoomSegments": []
        }))
        .unwrap()
    });
    timeline.caption_segments = caption_segments;
    timeline.style_segments = (0..style_count)
        .map(|index| {
            let start = index as f64 * 0.25;
            let cursor =
                cap_project::CursorConfiguration::default().with_size(90 + (index % 80) as u32);
            StyleSegment {
                start,
                end: start + 300.0,
                track: (index % 4) as u32,
                enabled: true,
                name: format!("style-{index}"),
                overrides: StyleOverrides {
                    background: Some(BackgroundConfiguration {
                        padding: (index % 60) as f64,
                        ..Default::default()
                    }),
                    camera: Some(cap_project::Camera {
                        size: 20.0 + (index % 50) as f32,
                        ..Default::default()
                    }),
                    cursor: Some(cursor),
                    camera_only_padding: Some((index % 30) as f64),
                },
            }
        })
        .collect();
    project.camera.hide = false;
    project
}

fn bench_ns(
    label: &str,
    st: usize,
    iterations: usize,
    samples: usize,
    mut f: impl FnMut() -> u64,
) -> f64 {
    let mut warmup_sink = 0u64;
    for _ in 0..3 {
        warmup_sink = warmup_sink.wrapping_add(f());
    }
    let mut results = Vec::with_capacity(samples);
    let mut sink = warmup_sink;
    for _ in 0..samples {
        let started = Instant::now();
        let mut sample_sink = 0u64;
        for _ in 0..iterations {
            sample_sink = sample_sink.wrapping_add(f());
        }
        sink = sink.wrapping_add(sample_sink);
        results.push(started.elapsed().as_nanos() as f64 / iterations as f64);
    }
    results.sort_by(f64::total_cmp);
    let median = results[results.len() / 2];
    println!(
        "STYLE_BENCH {label} st={st} min_ns={:.1} median_ns={median:.1} sink={sink}",
        results[0]
    );
    median
}

fn main() {
    let time = 100.25;
    for style_count in [10usize, 100, 1000] {
        let base = heavy_project(style_count);
        let serialized = serde_json::to_vec(&base).map_or(0, |v| v.len());
        let snapshot = std::sync::Arc::new(base.clone());
        cap_project::register_project_snapshot(&snapshot);
        let cache = ProjectStyleCache::default();
        let _ = cache.resolve_view(&snapshot, time);
        let iterations = if style_count >= 1000 { 3 } else { 200 };
        let legacy_style_at_ns = bench_ns("legacy_style_at", style_count, iterations, 3, || {
            black_box(black_box(&base).style_at(black_box(time)))
                .background
                .padding
                .to_bits()
        });
        let legacy_resolve_ns = bench_ns("legacy_resolve", style_count, iterations, 3, || {
            black_box(ProjectStyleCache::default().resolve(black_box(&snapshot), black_box(time)))
                .background
                .padding
                .to_bits()
        });
        let (_, view_allocs) = measure_allocs(|| {
            let mut sink = 0u64;
            for _ in 0..100 {
                let view = black_box(&snapshot).style_view_at(black_box(time));
                sink = sink.wrapping_add(view.background().padding.to_bits());
                sink = sink.wrapping_add(view.camera().size.to_bits() as u64);
                sink = sink.wrapping_add(view.cursor().size as u64);
            }
            sink
        });
        let (_, resolve_view_allocs) = measure_allocs(|| {
            let mut sink = 0u64;
            for _ in 0..100 {
                let view = cache.resolve_view(black_box(&snapshot), black_box(time));
                sink = sink.wrapping_add(view.background().padding.to_bits());
            }
            sink
        });
        let style_view_ns = bench_ns("style_view_at", style_count, 10_000, 7, || {
            black_box(&snapshot)
                .style_view_at(black_box(time))
                .background()
                .padding
                .to_bits()
        });
        let resolve_view_ns = bench_ns("resolve_view", style_count, 10_000, 7, || {
            cache
                .resolve_view(black_box(&snapshot), black_box(time))
                .background()
                .padding
                .to_bits()
        });
        let cursor_ns = bench_ns("cursor_at", style_count, 10_000, 7, || {
            black_box(&snapshot).cursor_at(black_box(time)).size as u64
        });
        let padding_ns = bench_ns("camera_only_padding_at", style_count, 10_000, 7, || {
            black_box(&snapshot)
                .camera_only_padding_at(black_box(time))
                .to_bits()
        });
        let requires_ns = bench_ns("requires_camera", style_count, 10_000, 7, || {
            u64::from(black_box(&snapshot).requires_camera())
        });
        println!(
            "STYLE_SUMMARY {}",
            serde_json::json!({
                "st": style_count,
                "serialized_bytes": serialized,
                "legacy_style_at_ns": legacy_style_at_ns,
                "legacy_resolve_ns": legacy_resolve_ns,
                "style_view_at_ns": style_view_ns,
                "resolve_view_ns": resolve_view_ns,
                "cursor_at_ns": cursor_ns,
                "camera_only_padding_at_ns": padding_ns,
                "requires_camera_ns": requires_ns,
                "style_view_at_allocs_per_call": view_allocs as f64 / 100.0,
                "resolve_view_allocs_per_call": resolve_view_allocs as f64 / 100.0,
            })
        );
    }
}
