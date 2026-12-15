use cap_project::{
    CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration, ProjectHistory,
    TimelineConfiguration, caption_text_from_words, synchronize_captions,
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    hint::black_box,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

struct CountingAllocator;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static DEALLOCS: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static PEAK_BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed)
                + layout.size() as u64;
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        DEALLOCS.fetch_add(1, Ordering::Relaxed);
        LIVE_BYTES.fetch_sub(layout.size() as u64, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
            let live = LIVE_BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed)
                + layout.size() as u64;
            PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            ALLOC_BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
            let new_size = new_size as u64;
            let old_size = layout.size() as u64;
            if new_size >= old_size {
                let grow = new_size - old_size;
                let live = LIVE_BYTES.fetch_add(grow, Ordering::Relaxed) + grow;
                PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(old_size - new_size, Ordering::Relaxed);
            }
        }
        next
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

#[derive(Clone, Copy, Default)]
struct Counters {
    allocs: u64,
    alloc_bytes: u64,
    deallocs: u64,
    peak_bytes: u64,
}

fn reset_counters() {
    ALLOCS.store(0, Ordering::Relaxed);
    ALLOC_BYTES.store(0, Ordering::Relaxed);
    DEALLOCS.store(0, Ordering::Relaxed);
    PEAK_BYTES.store(0, Ordering::Relaxed);
}

fn take_counters() -> Counters {
    Counters {
        allocs: ALLOCS.swap(0, Ordering::Relaxed),
        alloc_bytes: ALLOC_BYTES.swap(0, Ordering::Relaxed),
        deallocs: DEALLOCS.swap(0, Ordering::Relaxed),
        peak_bytes: PEAK_BYTES.swap(0, Ordering::Relaxed),
    }
}

fn rss_bytes() -> u64 {
    let pid = std::process::id().to_string();
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .expect("ps rss");
    let rss_kb: u64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    rss_kb * 1024
}

fn sync_words(text: &str, existing: &[CaptionWord], start: f64, end: f64) -> Vec<CaptionWord> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Vec::new();
    }
    if existing.len() == tokens.len() {
        return existing
            .iter()
            .zip(&tokens)
            .map(|(word, token)| CaptionWord {
                text: (*token).to_string(),
                start: word.start,
                end: word.end,
            })
            .collect();
    }
    let duration = (end - start).max(0.0);
    let step = duration / tokens.len() as f64;
    tokens
        .iter()
        .enumerate()
        .map(|(index, token)| {
            let word_start = start + step * index as f64;
            let word_end = if index == tokens.len() - 1 {
                end
            } else {
                start + step * (index + 1) as f64
            };
            CaptionWord {
                text: (*token).to_string(),
                start: word_start as f32,
                end: word_end as f32,
            }
        })
        .collect()
}

fn fixture(captions: usize, words_per_caption: usize) -> (ProjectConfiguration, [f64; 1]) {
    let caption_duration = 0.06f32;
    let spacing = 0.07f32;
    let source_segments: Vec<CaptionSegment> = (0..captions)
        .map(|index| {
            let start = index as f32 * spacing;
            let end = start + caption_duration;
            let words_out: Vec<CaptionWord> = (0..words_per_caption)
                .map(|word| {
                    let word_start =
                        start + word as f32 * (caption_duration / words_per_caption as f32);
                    CaptionWord {
                        text: format!("word{word}"),
                        start: word_start,
                        end: word_start + 0.004,
                    }
                })
                .collect();
            let text = caption_text_from_words(&words_out);
            let words = words_out.into();
            CaptionSegment {
                id: format!("caption-{index}").into(),
                start,
                end,
                text: text.into(),
                words,
                recording_clip: None,
            }
        })
        .collect();
    let duration = captions as f64 * spacing as f64 + 10.0;
    let timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
        "segments": [{
            "recordingSegment": 0,
            "start": 0.0,
            "end": duration,
            "timescale": 1.0
        }],
        "zoomSegments": []
    }))
    .expect("timeline fixture");
    let mut project = ProjectConfiguration {
        timeline: Some(timeline.into()),
        captions: Some(
            CaptionsData {
                segments: source_segments.into(),
                source_timed: true,
                ..Default::default()
            }
            .into(),
        ),
        ..Default::default()
    };
    let durations = [duration + 30.0];
    synchronize_captions(&mut project, &durations);
    (project, durations)
}

fn legacy_caption_signature(project: &ProjectConfiguration) -> u64 {
    let Some(captions) = project.captions.as_ref() else {
        return 0;
    };
    let Some(timeline) = project.timeline.as_ref() else {
        return 0;
    };
    let mut hasher = DefaultHasher::new();
    captions.source_timed.hash(&mut hasher);
    for segment in &captions.segments {
        segment.id.hash(&mut hasher);
        segment.start.to_bits().hash(&mut hasher);
        segment.end.to_bits().hash(&mut hasher);
        segment.text.hash(&mut hasher);
        for word in &segment.words {
            word.text.hash(&mut hasher);
            word.start.to_bits().hash(&mut hasher);
            word.end.to_bits().hash(&mut hasher);
        }
    }
    for segment in &timeline.segments {
        segment.start.to_bits().hash(&mut hasher);
        segment.end.to_bits().hash(&mut hasher);
        segment.timescale.to_bits().hash(&mut hasher);
        segment.recording_clip.hash(&mut hasher);
    }
    for transition in &timeline.transitions {
        transition.segment_index.hash(&mut hasher);
        format!("{:?}", transition.kind).hash(&mut hasher);
        transition.duration.to_bits().hash(&mut hasher);
    }
    for (start, end) in timeline.hold_windows() {
        start.to_bits().hash(&mut hasher);
        end.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

fn report_line(
    name: &str,
    iterations: usize,
    elapsed: std::time::Duration,
    counters: Counters,
    rss_delta: i64,
) {
    let iterations_u = iterations.max(1) as f64;
    println!(
        "{name:24} iters={iterations:5} us_per_op={:.3} allocs_per_op={:.1} alloc_bytes_per_op={:.0} deallocs_per_op={:.1} peak_bytes={} rss_delta_bytes={rss_delta}",
        elapsed.as_secs_f64() * 1_000_000.0 / iterations_u,
        counters.allocs as f64 / iterations_u,
        counters.alloc_bytes as f64 / iterations_u,
        counters.deallocs as f64 / iterations_u,
        counters.peak_bytes,
    );
}

fn publish_tick(
    project: &mut ProjectConfiguration,
    history: &mut ProjectHistory,
    durations: &[f64],
    published: &mut Arc<ProjectConfiguration>,
) {
    synchronize_captions(project, durations);
    history.record(project);
    *published = Arc::new(project.clone());
    black_box(&*published);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let captions: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(10_000);
    let words_per_caption: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(8);
    let iterations: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(60);
    let (base, durations) = fixture(captions, words_per_caption);
    let durations = &durations[..];
    let track = &base.timeline.as_ref().unwrap().caption_segments;
    let total_words: usize = track.iter().map(|segment| segment.words.len()).sum();
    let mut track_hasher = DefaultHasher::new();
    serde_json::to_vec(track)
        .expect("serialize track")
        .hash(&mut track_hasher);
    let serialized_project_bytes = serde_json::to_vec(&base).map(|v| v.len()).unwrap_or(0);
    println!(
        "fixture captions={captions} words_per_caption={words_per_caption} total_words={total_words} track_segments={} serialized_bytes={serialized_project_bytes} track_fingerprint={}",
        track.len(),
        track_hasher.finish(),
    );

    {
        let mut project = base.clone();
        let iterations = iterations * 20;
        let rss_before = rss_bytes();
        reset_counters();
        let start = Instant::now();
        for _ in 0..iterations {
            let cloned = project.clone();
            black_box(&cloned);
            drop(cloned);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        let rss_after = rss_bytes();
        report_line(
            "clone_drop",
            iterations,
            elapsed,
            counters,
            rss_after as i64 - rss_before as i64,
        );
        black_box(&mut project);
    }

    {
        let mut project = base.clone();
        let history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let rss_before = rss_bytes();
        reset_counters();
        let start = Instant::now();
        for _ in 0..iterations {
            synchronize_captions(black_box(&mut project), black_box(durations));
            black_box(&project.timeline.as_ref().unwrap().caption_segments);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        let rss_after = rss_bytes();
        report_line(
            "sync_unchanged",
            iterations,
            elapsed,
            counters,
            rss_after as i64 - rss_before as i64,
        );
        black_box((&history, &mut published));
    }

    {
        let project = base.clone();
        let history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        reset_counters();
        let start = Instant::now();
        for _ in 0..iterations {
            black_box(legacy_caption_signature(black_box(&project)));
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        report_line("legacy_signature_hash", iterations, elapsed, counters, 0);
        black_box((&history, &mut published));
    }

    {
        let mut project = base.clone();
        let mut history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let texts: Vec<String> = (0..iterations)
            .map(|index| format!("edited caption text {index}"))
            .collect();
        let index = captions / 2;
        let rss_before = rss_bytes();
        reset_counters();
        let start = Instant::now();
        for text in &texts {
            project.timeline.as_mut().unwrap().caption_segments[index].text = text.clone().into();
            let captions_ref = project.captions.as_mut().unwrap();
            let segment = &mut captions_ref.segments[index];
            segment.text = text.clone().into();
            let words = sync_words(
                text,
                &segment.words,
                f64::from(segment.start),
                f64::from(segment.end),
            );
            segment.words = words.into();
            publish_tick(&mut project, &mut history, durations, &mut published);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        let rss_after = rss_bytes();
        report_line(
            "caption_text_edit",
            iterations,
            elapsed,
            counters,
            rss_after as i64 - rss_before as i64,
        );
        black_box((&history, &mut published));
    }

    {
        let mut project = base.clone();
        let mut history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let words: Vec<String> = (0..iterations)
            .map(|index| format!("corrected{index}"))
            .collect();
        let rss_before = rss_bytes();
        reset_counters();
        let start = Instant::now();
        for (iteration, word_text) in words.iter().enumerate() {
            let index = (captions / 3 + iteration) % captions;
            let captions_ref = project.captions.as_mut().unwrap();
            let segment = &mut captions_ref.segments[index];
            segment.words[3].text = word_text.clone();
            segment.text = caption_text_from_words(&segment.words).into();
            publish_tick(&mut project, &mut history, durations, &mut published);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        let rss_after = rss_bytes();
        report_line(
            "single_word_edit",
            iterations,
            elapsed,
            counters,
            rss_after as i64 - rss_before as i64,
        );
        black_box((&history, &mut published));
    }

    {
        let mut project = base.clone();
        let mut history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let index = captions / 2;
        let base_start = project.timeline.as_ref().unwrap().caption_segments[index].start;
        let base_end = project.timeline.as_ref().unwrap().caption_segments[index].end;
        history.pause();
        reset_counters();
        let start = Instant::now();
        for tick in 0..iterations {
            let shift = (tick % 2) as f64 * 0.002;
            let timeline = project.timeline.as_mut().unwrap();
            timeline.caption_segments[index].start = base_start + shift;
            timeline.caption_segments[index].end = base_end + shift;
            history.record(&project);
            published = Arc::new(project.clone());
            black_box(&published);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        report_line("caption_drag_tick", iterations, elapsed, counters, 0);
        black_box((&history, &mut published));
    }

    {
        let mut project = base.clone();
        let mut history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let index = captions / 2;
        let base_start = project.timeline.as_ref().unwrap().caption_segments[index].start;
        let base_end = project.timeline.as_ref().unwrap().caption_segments[index].end;
        let source_start = project.captions.as_ref().unwrap().segments[index].start;
        let source_end = project.captions.as_ref().unwrap().segments[index].end;
        reset_counters();
        let start = Instant::now();
        for tick in 0..iterations {
            let shift = (tick % 2) as f64 * 0.002;
            {
                let timeline = project.timeline.as_mut().unwrap();
                timeline.caption_segments[index].start = base_start + shift;
                timeline.caption_segments[index].end = base_end + shift;
            }
            {
                let captions_ref = project.captions.as_mut().unwrap();
                let segment = &mut captions_ref.segments[index];
                segment.start = source_start + shift as f32;
                segment.end = source_end + shift as f32;
            }
            publish_tick(&mut project, &mut history, durations, &mut published);
        }
        let elapsed = start.elapsed();
        let counters = take_counters();
        report_line("caption_timing_edit", iterations, elapsed, counters, 0);
        black_box((&history, &mut published));
    }

    {
        let mut project = base.clone();
        let mut history = ProjectHistory::new(base.clone());
        let mut published = Arc::new(base.clone());
        let duration = durations[0];
        let extra_start = duration - 5.0;
        let mut add_elapsed = std::time::Duration::ZERO;
        let mut remove_elapsed = std::time::Duration::ZERO;
        let mut add_counters = Counters::default();
        let mut remove_counters = Counters::default();
        let side = 100.0f32;
        for iteration in 0..iterations {
            let new_caption = CaptionSegment {
                id: format!("caption-added-{iteration}").into(),
                start: extra_start as f32,
                end: extra_start as f32 + 0.06,
                text: format!("added caption number {iteration}").into(),
                words: (0..words_per_caption)
                    .map(|word| CaptionWord {
                        text: format!("added{word}"),
                        start: extra_start as f32 + word as f32 * 0.006,
                        end: extra_start as f32 + word as f32 * 0.006 + 0.004,
                    })
                    .collect::<Vec<_>>()
                    .into(),
                recording_clip: None,
            };
            reset_counters();
            let start = Instant::now();
            let captions_ref = project.captions.as_mut().unwrap();
            let add_index = captions_ref
                .segments
                .partition_point(|segment| segment.start <= side);
            captions_ref.segments.insert(add_index, new_caption);
            publish_tick(&mut project, &mut history, durations, &mut published);
            add_elapsed += start.elapsed();
            let counters = take_counters();
            add_counters.allocs += counters.allocs;
            add_counters.alloc_bytes += counters.alloc_bytes;
            add_counters.deallocs += counters.deallocs;
            add_counters.peak_bytes = add_counters.peak_bytes.max(counters.peak_bytes);

            reset_counters();
            let start = Instant::now();
            let captions_ref = project.captions.as_mut().unwrap();
            captions_ref.segments.remove(add_index);
            publish_tick(&mut project, &mut history, durations, &mut published);
            remove_elapsed += start.elapsed();
            let counters = take_counters();
            remove_counters.allocs += counters.allocs;
            remove_counters.alloc_bytes += counters.alloc_bytes;
            remove_counters.deallocs += counters.deallocs;
            remove_counters.peak_bytes = remove_counters.peak_bytes.max(counters.peak_bytes);
        }
        report_line("add_caption", iterations, add_elapsed, add_counters, 0);
        report_line(
            "remove_caption",
            iterations,
            remove_elapsed,
            remove_counters,
            0,
        );
        black_box((&history, &mut published));
    }
}
