use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    sync::Arc,
    time::Instant,
};

use cap_audio::{AudioData, DecodedAudio};
use cap_editor::{AudioRenderer, SegmentAudioTimingRepair, audio_segment_from_decoded};
use cap_project::ProjectConfiguration;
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

fn audio(freq: f32, seconds: f64, channels: u16) -> Arc<DecodedAudio> {
    let frames = (seconds * f64::from(AudioData::SAMPLE_RATE)) as usize;
    let mut samples = Vec::with_capacity(frames * usize::from(channels));
    for frame in 0..frames {
        let t = frame as f32 / AudioData::SAMPLE_RATE as f32;
        let value = (2.0 * std::f32::consts::PI * freq * t).sin() * 0.45;
        for channel in 0..channels {
            samples.push(if channel == 0 { value } else { value * 0.8 });
        }
    }
    Arc::new(DecodedAudio::from(Arc::new(AudioData::from_raw_f32(
        samples, channels,
    ))))
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

#[test]
#[ignore = "benchmark; run with --release --ignored --nocapture"]
fn benchmark_audio_render_chunks() {
    let _ = ffmpeg::init();
    let seconds = 60.0;
    let mic = audio(220.0, seconds, 1);
    let system = audio(330.0, seconds, 2);
    let segments = vec![audio_segment_from_decoded(
        Some(mic),
        Some(system),
        SegmentAudioTimingRepair::default(),
    )];
    let project: ProjectConfiguration = serde_json::from_value(json!({
        "timeline": {
            "segments": [{"recordingClip": 0, "start": 0.0, "end": seconds, "timescale": 1.0}],
            "zoomSegments": [],
            "audioSegments": [],
        }
    }))
    .expect("project");
    let mut renderer = AudioRenderer::new(segments.clone());
    renderer.set_playhead(0.0, &project);

    let started = Instant::now();
    let mut chunk_us = Vec::new();
    let mut chunk_allocs = Vec::new();
    let mut samples = Vec::new();
    let mut blocks = 0usize;
    while let Some((written, block)) = {
        let started = Instant::now();
        let (result, allocs) = count_allocs(|| renderer.render_frame_raw(1024, &project));
        chunk_us.push(started.elapsed().as_secs_f64() * 1e6);
        chunk_allocs.push(allocs);
        if result.is_some() {
            blocks += 1;
        }
        result
    } {
        samples.extend_from_slice(&block[..written * 2]);
    }
    let total_ms = started.elapsed().as_secs_f64() * 1e3;

    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    for sample in &samples {
        digest ^= u64::from(sample.to_bits());
        digest = digest.wrapping_mul(0x0100_0000_01b3);
    }

    chunk_us.sort_by(f64::total_cmp);
    chunk_allocs.sort_unstable();
    let mean = chunk_us.iter().sum::<f64>() / chunk_us.len() as f64;
    println!(
        "audio chunks blocks={blocks} samples={} total_ms={total_ms:.1} mean_us={mean:.2} p50_us={:.2} p95_us={:.2} p99_us={:.2} allocs_p50={} allocs_max={} digest={digest:016x}",
        samples.len(),
        percentile(&chunk_us, 0.5),
        percentile(&chunk_us, 0.95),
        percentile(&chunk_us, 0.99),
        chunk_allocs[chunk_allocs.len() / 2],
        chunk_allocs.last().copied().unwrap_or(0)
    );
}
