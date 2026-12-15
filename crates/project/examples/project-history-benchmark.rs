use cap_project::{
    CaptionSegment, CaptionSettings, CaptionTrackSegment, CaptionWord, CaptionsData,
    KeyPressDisplay, KeyboardTrackSegment, ProjectConfiguration, ProjectHistory,
    TimelineConfiguration, TimelineSegment, ZoomSegment,
};
use serde_json::json;
use std::{hint::black_box, process::Command, sync::Arc, time::Instant};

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

fn main() {
    let mode = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "history".to_string());
    let captions: usize = std::env::args()
        .nth(2)
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000);
    let words: usize = std::env::args()
        .nth(3)
        .and_then(|value| value.parse().ok())
        .unwrap_or(8);
    let keyboards: usize = std::env::args()
        .nth(4)
        .and_then(|value| value.parse().ok())
        .unwrap_or(10_000);
    let project = heavy_project(captions, words, keyboards);
    let serialized_bytes = serde_json::to_vec(&project).map(|v| v.len()).unwrap_or(0);
    println!(
        "fixture captions={captions} words={} keyboards={keyboards} serialized_bytes={serialized_bytes}",
        captions * words
    );

    if mode == "history" {
        let mut history = ProjectHistory::new(project.clone());
        let rss_before = rss_bytes();
        let start = Instant::now();
        for _ in 0..100 {
            history.record(&project);
        }
        let elapsed = start.elapsed();
        let rss_after = rss_bytes();
        println!(
            "history_record_x100 total_ns={} total_ms={:.6} per_record_us={:.3} rss_before_bytes={rss_before} rss_after_bytes={rss_after} delta_bytes={}",
            elapsed.as_nanos(),
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1_000_000.0 / 100.0,
            rss_after.saturating_sub(rss_before),
        );
        assert!(history.can_undo());
        assert_eq!(history.entry_count(), 100);
        black_box(history);
        return;
    }

    if mode == "tick" {
        let mut project = project;
        let mut history = ProjectHistory::new(project.clone());
        let mut pending: Option<Arc<ProjectConfiguration>> = None;
        let ticks = 100usize;
        let rss_before = rss_bytes();
        let start = Instant::now();
        for tick in 0..ticks {
            project.timeline.as_mut().unwrap().zoom_segments[0].amount += 0.0001;
            history.record(&project);
            let mut published = project.clone();
            published.screen_enhancement = Default::default();
            let published = Arc::new(published);
            black_box(&published);
            pending = Some(Arc::new(project.clone()));
            let snapshot = pending.clone();
            black_box(&snapshot);
            assert!(
                (published.timeline.as_ref().unwrap().zoom_segments[0].amount
                    - ((tick + 1) as f64 * 0.0001 + 1.5))
                    .abs()
                    < 1e-6
            );
        }
        let elapsed = start.elapsed();
        let rss_after = rss_bytes();
        println!(
            "edit_tick_x{ticks} total_ns={} total_ms={:.6} per_tick_us={:.3} rss_before_bytes={rss_before} rss_after_bytes={rss_after} delta_bytes={}",
            elapsed.as_nanos(),
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1_000_000.0 / ticks as f64,
            rss_after.saturating_sub(rss_before),
        );
        assert!(
            (project.timeline.as_ref().unwrap().zoom_segments[0].amount
                - (1.5 + ticks as f64 * 0.0001))
                .abs()
                < 1e-6
        );
        black_box((history, pending));
        return;
    }

    panic!("unknown mode {mode}; use history or tick");
}
