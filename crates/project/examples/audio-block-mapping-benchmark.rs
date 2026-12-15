#![allow(clippy::needless_range_loop)]
use cap_project::{
    ClipTransition, ClipTransitionType, TimelineConfiguration, TimelineFrameMapping,
};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    error::Error,
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

#[path = "../../editor/src/join_fade.rs"]
#[allow(dead_code)]
mod join_fade;

struct CountingAllocator;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn timeline(
    segments_count: usize,
    with_transitions: bool,
) -> Result<TimelineConfiguration, Box<dyn Error>> {
    let clip_seconds = 3_600.0 / segments_count as f64;
    let segments: Vec<_> = (0..segments_count)
        .map(|index| {
            json!({
                "start": 0.0,
                "end": clip_seconds,
                "timescale": 1.0,
                "recordingSegment": index % 3,
            })
        })
        .collect();
    let text_segments: Vec<_> = (0..8)
        .map(|index| {
            let start = index as f64 * 420.0 + 60.0;
            json!({"start": start, "end": start + 1.5, "layout": "fullscreen"})
        })
        .collect();
    let mut timeline: TimelineConfiguration = serde_json::from_value(json!({
        "segments": segments,
        "zoomSegments": [],
        "textSegments": text_segments,
    }))?;
    if with_transitions {
        timeline.transitions = (1..segments_count)
            .filter(|index| index % 10 == 0)
            .map(|index| ClipTransition {
                segment_index: index as u32,
                kind: ClipTransitionType::CrossFade,
                duration: 0.25,
            })
            .collect();
    }
    Ok(timeline)
}

fn run_block(timeline: &TimelineConfiguration, time: f64, block_samples: usize) {
    let holds = black_box(timeline.hold_windows());
    let joins = black_box(join_fade::hard_cut_joins(timeline, 48_000));
    let mut mapping_time = time;
    let mut remaining = block_samples;
    let mut chunks = 0;
    while remaining > 0 && chunks < 64 {
        let Some(mapping) = black_box(timeline.get_frame_mapping(black_box(mapping_time))) else {
            break;
        };
        let output_end = match mapping {
            TimelineFrameMapping::Single { output_end, .. }
            | TimelineFrameMapping::Transition { output_end, .. }
            | TimelineFrameMapping::Hold { output_end, .. } => output_end,
        };
        let end_samples = (output_end * 48_000.0).round() as usize;
        let start_samples = (mapping_time * 48_000.0).round() as usize;
        let span = end_samples.saturating_sub(start_samples).max(1);
        let chunk = span.min(remaining);
        remaining = remaining.saturating_sub(chunk);
        mapping_time += chunk as f64 / 48_000.0;
        chunks += 1;
    }
    black_box(timeline.video_duration());
    black_box(timeline.duration());
    black_box((holds, joins, chunks));
}

fn main() -> Result<(), Box<dyn Error>> {
    let samples = std::env::args()
        .nth(1)
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(1_000);
    let block_samples = 4_096usize;
    println!("segments,transitions,block,ns_per_block,allocs_per_block");
    for segments in [1_000usize, 5_000, 10_000] {
        for with_transitions in [false, true] {
            let timeline = timeline(segments, with_transitions)?;
            let total = timeline.duration();
            let times: Vec<f64> = (0..samples)
                .map(|index| total * index as f64 / samples as f64)
                .collect();
            for block in &times {
                run_block(&timeline, *block, block_samples);
            }
            for sample in 0..5 {
                let allocations_before = ALLOCATIONS.load(Ordering::Relaxed);
                let started = Instant::now();
                for block in &times {
                    run_block(&timeline, *block, block_samples);
                }
                let elapsed_ns = started.elapsed().as_nanos() as f64 / times.len() as f64;
                let allocations = ALLOCATIONS.load(Ordering::Relaxed) - allocations_before;
                println!(
                    "{segments},{with_transitions},{sample},{elapsed_ns:.3},{:.3}",
                    allocations as f64 / times.len() as f64
                );
            }
        }
    }
    Ok(())
}
