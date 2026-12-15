use cap_project::{
    CaptionSegment, CaptionSettings, CaptionTrackSegment, CaptionWord, CaptionsData,
    KeyPressDisplay, KeyboardTrackSegment, ProjectConfiguration, TimelineConfiguration,
    TimelineSegment, ZoomSegment,
};
use serde_json::json;
use std::{hint::black_box, process::Command, time::Instant};

pub fn heavy_project(
    captions: usize,
    words_per_caption: usize,
    keyboards: usize,
) -> ProjectConfiguration {
    let caption_segments: Vec<CaptionSegment> = (0..captions)
        .map(|index| {
            let start = index as f32 * 0.07;
            let words: Vec<CaptionWord> = (0..words_per_caption)
                .map(|word| {
                    let word_start = start + word as f32 * (0.06 / words_per_caption as f32);
                    CaptionWord {
                        text: format!("word-{index}-{word}"),
                        start: word_start,
                        end: word_start + 0.006,
                    }
                })
                .collect();
            CaptionSegment {
                id: format!("caption-{index}").into(),
                start,
                end: start + 0.06,
                text: format!("caption text number {index} with several spoken words").into(),
                words: words.into(),
                recording_clip: None,
            }
        })
        .collect();
    let timeline_caption_segments: Vec<CaptionTrackSegment> = caption_segments
        .iter()
        .map(|segment| CaptionTrackSegment {
            id: format!("{}::edl0", segment.id).into(),
            start: f64::from(segment.start),
            end: f64::from(segment.end),
            text: segment.text.clone(),
            words: segment.words.clone(),
            fade_duration_override: None,
            linger_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
        })
        .collect();
    let keyboard_segments: Vec<KeyboardTrackSegment> = (0..keyboards)
        .map(|index| {
            let start = index as f64 * 0.04;
            KeyboardTrackSegment {
                id: format!("kb-{index}"),
                start,
                end: start + 0.02,
                display_text: format!("Key{index}"),
                keys: vec![KeyPressDisplay {
                    key: format!("K{index}"),
                    time_offset: 0.0,
                }],
                fade_duration_override: None,
                position_override: None,
                color_override: None,
                background_color_override: None,
                font_size_override: None,
                uppercase_override: None,
            }
        })
        .collect();
    let timeline = TimelineConfiguration {
        segments: vec![TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.0,
            end: (captions as f64 * 0.07).max(10.0),
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: None,
            voice_eq: None,
        }],
        transitions: Vec::new(),
        zoom_segments: vec![
            serde_json::from_value::<ZoomSegment>(json!({
                "start": 1.0,
                "end": 3.0,
                "amount": 1.5,
                "mode": "auto",
            }))
            .expect("zoom fixture"),
        ],
        scene_segments: Vec::new(),
        mask_segments: Vec::new(),
        text_segments: Vec::new(),
        caption_segments: timeline_caption_segments.into(),
        keyboard_segments: keyboard_segments.into(),
        audio_segments: Vec::new(),
        style_segments: Vec::new(),
        image_segments: Vec::new(),
        shape_segments: Vec::new(),
        camera3d_segments: Vec::new(),
    };
    let captions = CaptionsData {
        segments: caption_segments.into(),
        settings: CaptionSettings::default(),
        source_timed: true,
    };
    ProjectConfiguration {
        timeline: Some(timeline.into()),
        captions: Some(captions.into()),
        ..Default::default()
    }
}

pub fn rss_bytes() -> u64 {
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

pub fn sample_clone_with_drop(project: &ProjectConfiguration, target_ns: u64) -> (usize, f64) {
    for _ in 0..5 {
        black_box(black_box(project).clone());
    }
    let start = Instant::now();
    black_box(black_box(project).clone());
    let single = start.elapsed().as_nanos().max(1) as u64;
    let iterations = (target_ns / single).clamp(10, 2_000_000) as usize;
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(black_box(project).clone());
    }
    let elapsed = start.elapsed().as_nanos() as f64;
    (iterations, elapsed / iterations as f64)
}

pub fn sample_clone_without_drop(project: &ProjectConfiguration, target_ns: u64) -> (usize, f64) {
    for _ in 0..5 {
        black_box(black_box(project).clone());
    }
    let start = Instant::now();
    black_box(black_box(project).clone());
    let single = start.elapsed().as_nanos().max(1) as u64;
    let batch = if single < 100_000 { 20_000 } else { 5 };
    let batches = ((target_ns / (single * batch as u64)).clamp(1, 50)) as usize;
    let mut total_ns = 0u64;
    for _ in 0..batches {
        let mut copies = Vec::with_capacity(batch);
        let start = Instant::now();
        for _ in 0..batch {
            copies.push(project.clone());
        }
        total_ns += start.elapsed().as_nanos() as u64;
        black_box(&copies);
    }
    let ops = batch * batches;
    (ops, total_ns as f64 / ops as f64)
}

fn main() {
    let captions: usize = std::env::args()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000);
    let words: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(8);
    let keyboards: usize = std::env::args()
        .nth(3)
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000);

    let project = heavy_project(captions, words, keyboards);
    let serialized_bytes = serde_json::to_vec(&project).map(|v| v.len()).unwrap_or(0);
    println!(
        "fixture captions={captions} words={} keyboards={keyboards} serialized_bytes={serialized_bytes}",
        captions * words
    );

    let retained_only = std::env::var("BENCH_RETAINED")
        .map(|value| value == "1")
        .unwrap_or(false);
    if retained_only {
        let rss_before = rss_bytes();
        let held: Vec<_> = (0..100).map(|_| project.clone()).collect();
        black_box(&held);
        let rss_after = rss_bytes();
        println!(
            "clone_retained count=100 rss_before_bytes={rss_before} rss_after_bytes={rss_after} delta_bytes={}",
            rss_after.saturating_sub(rss_before)
        );
        black_box(held);
        return;
    }

    let (iters, ns) = sample_clone_with_drop(&project, 300_000_000);
    println!(
        "clone_with_drop iterations={iters} ns_per_op={ns:.1} us_per_op={:.3}",
        ns / 1000.0
    );
    let (iters, ns) = sample_clone_without_drop(&project, 300_000_000);
    println!(
        "clone_only iterations={iters} ns_per_op={ns:.1} us_per_op={:.3}",
        ns / 1000.0
    );
}
