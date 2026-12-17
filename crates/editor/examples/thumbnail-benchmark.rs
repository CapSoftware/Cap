use std::{hint::black_box, sync::Arc, time::Duration};

use cap_project::{
    CaptionSegment, CaptionSettings, CaptionWord, CaptionsData, ClipConfiguration,
    CursorClickEvent, CursorEvents, CursorMoveEvent, ProjectConfiguration, TimelineConfiguration,
    TimelineSegment,
};
use cap_rendering::{PrecomputedCursorTimeline, ZoomTransformTimeline};

const HOUR_SECS: f64 = 3600.0;
const THUMBNAIL_UNTIL_SECS: f32 = 1.0 / 30.0;

fn cpu_now() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let result = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(result, 0);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

fn cpu_elapsed(started: Duration) -> Duration {
    cpu_now().saturating_sub(started)
}

fn synthetic_cursor() -> CursorEvents {
    let moves = (0..216_000u32)
        .map(|index| {
            let time_ms = f64::from(index) * 1000.0 / 60.0;
            let phase = time_ms / 1000.0;
            CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "primary".to_string(),
                time_ms,
                x: 0.5 + 0.35 * (phase * 0.7).sin(),
                y: 0.5 + 0.3 * (phase * 1.1).cos(),
            }
        })
        .collect();
    let clicks = (1..1800u32)
        .flat_map(|index| {
            let time_ms = f64::from(index) * 2000.0 + 125.0;
            [
                CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_num: 1,
                    cursor_id: "primary".to_string(),
                    time_ms,
                    down: true,
                },
                CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_num: 1,
                    cursor_id: "primary".to_string(),
                    time_ms: time_ms + 80.0,
                    down: false,
                },
            ]
        })
        .collect();
    CursorEvents { moves, clicks }
}

fn caption_project(cursor: cap_project::CursorConfiguration) -> ProjectConfiguration {
    let captions = (0..7200u32)
        .map(|index| {
            let start = index as f32 * 0.5;
            let words = (0..5)
                .map(|word| {
                    let word_start = start + word as f32 * 0.1;
                    CaptionWord {
                        text: format!("caption{index}word{word}"),
                        start: word_start,
                        end: word_start + 0.1,
                    }
                })
                .collect::<Vec<_>>();
            CaptionSegment {
                id: format!("caption-{index}"),
                start,
                end: start + 0.5,
                text: format!("caption {index} synthetic transcript words"),
                words,
                recording_clip: None,
            }
        })
        .collect();
    let timeline = TimelineConfiguration {
        segments: vec![TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.0,
            end: HOUR_SECS,
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: None,
            voice_eq: None,
        }],
        transitions: Vec::new(),
        zoom_segments: Vec::new(),
        scene_segments: Vec::new(),
        mask_segments: Vec::new(),
        text_segments: Vec::new(),
        caption_segments: Vec::new(),
        keyboard_segments: Vec::new(),
        audio_segments: Vec::new(),
        style_segments: Vec::new(),
        image_segments: Vec::new(),
        shape_segments: Vec::new(),
        camera3d_segments: Vec::new(),
    };
    let mut project = ProjectConfiguration::for_new_project();
    project.cursor = cursor;
    project.timeline = Some(timeline);
    project.clips = vec![ClipConfiguration {
        index: 0,
        offsets: Default::default(),
        offsets_auto_calculated: true,
    }];
    project.captions = Some(CaptionsData {
        segments: captions,
        settings: CaptionSettings::default(),
        source_timed: false,
    });
    project
}

fn signature(project: &mut ProjectConfiguration) -> Vec<u8> {
    let markers = std::mem::take(&mut project.markers);
    let result = serde_json::to_vec(project).unwrap();
    project.markers = markers;
    result
}

fn median_duration(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn us(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000_000.0
}

fn same_samples(
    full: &PrecomputedCursorTimeline,
    windowed: &PrecomputedCursorTimeline,
    times: impl IntoIterator<Item = f32> + Clone,
) -> bool {
    times.into_iter().all(
        |time| match (full.interpolate(time), windowed.interpolate(time)) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.position.coord.x.to_bits() == b.position.coord.x.to_bits()
                    && a.position.coord.y.to_bits() == b.position.coord.y.to_bits()
                    && a.velocity.x.to_bits() == b.velocity.x.to_bits()
                    && a.velocity.y.to_bits() == b.velocity.y.to_bits()
                    && a.cursor_id == b.cursor_id
            }
            _ => false,
        },
    )
}

fn main() {
    let cursor = Arc::new(synthetic_cursor());
    let new_project_cursor = ProjectConfiguration::for_new_project().cursor;
    let project = caption_project(new_project_cursor.clone());
    let root = tempfile::tempdir().unwrap();
    let root_path = root.path().to_path_buf();
    project.write(&root_path).unwrap();
    let config_path = root_path.join("project-config.json");
    let config_size = std::fs::metadata(&config_path).unwrap().len();
    println!(
        "fixture: 1h / 216000 cursor moves / {} clicks / 7200 captions / project-config.json {} bytes",
        cursor.clicks.len(),
        config_size
    );

    let mut before_load = Vec::new();
    let mut after_load = Vec::new();
    let mut before_signature = Vec::new();
    let mut after_signature = Vec::new();
    for iteration in 0..5 {
        let started = cpu_now();
        let mut loaded = ProjectConfiguration::load(&root_path).unwrap();
        let load_time = cpu_elapsed(started);
        let started = cpu_now();
        let loaded_signature = signature(&mut loaded);
        let signature_time = cpu_elapsed(started);
        if iteration > 0 {
            before_load.push(load_time);
            before_signature.push(signature_time);
        }
        black_box(loaded_signature);

        let started = cpu_now();
        let (mut loaded, source) = ProjectConfiguration::load_with_source(&root_path).unwrap();
        let load_time = cpu_elapsed(started);
        let started = cpu_now();
        let loaded_signature = signature(&mut loaded);
        let signature_time = cpu_elapsed(started);
        if iteration > 0 {
            after_load.push(load_time);
            after_signature.push(signature_time);
        }
        black_box(loaded_signature);
        black_box(source);
    }
    let signature_bytes = {
        let mut project = ProjectConfiguration::load(&root_path).unwrap();
        signature(&mut project)
    };
    let before_load_sig =
        median_duration(before_load.clone()) + median_duration(before_signature.clone());
    let after_load_sig =
        median_duration(after_load.clone()) + median_duration(after_signature.clone());
    println!(
        "project load + signature (thread CPU time): BEFORE {:.3} ms (load {:.3} + signature {:.3}), AFTER {:.3} ms (load_with_source {:.3} + signature {:.3})",
        before_load_sig.as_secs_f64() * 1000.0,
        median_duration(before_load).as_secs_f64() * 1000.0,
        median_duration(before_signature).as_secs_f64() * 1000.0,
        after_load_sig.as_secs_f64() * 1000.0,
        median_duration(after_load).as_secs_f64() * 1000.0,
        median_duration(after_signature).as_secs_f64() * 1000.0,
    );

    let (_, source_snapshot) = ProjectConfiguration::load_with_source(&root_path).unwrap();
    let mut before_save_checks = Vec::new();
    let mut after_save_checks = Vec::new();
    for _ in 0..5 {
        let started = cpu_now();
        for _ in 0..2 {
            let mut current = ProjectConfiguration::load(&root_path).unwrap();
            let current_signature = signature(&mut current);
            assert_eq!(current_signature, signature_bytes);
            black_box(current_signature);
        }
        before_save_checks.push(cpu_elapsed(started));

        let started = cpu_now();
        for _ in 0..2 {
            let current = std::fs::read(&config_path).unwrap();
            assert_eq!(current, source_snapshot);
            black_box(current);
        }
        after_save_checks.push(cpu_elapsed(started));
    }
    let before_save = median_duration(before_save_checks);
    let after_save = median_duration(after_save_checks);
    println!(
        "save validation (2 checks, thread CPU time): BEFORE {:.3} ms (2x load+signature), AFTER {:.3} ms (2x raw file read+compare)",
        before_save.as_secs_f64() * 1000.0,
        after_save.as_secs_f64() * 1000.0,
    );

    let frame_rgb: Vec<u8> = (0..640 * 640 * 3).map(|i| (i % 251) as u8).collect();
    let started = cpu_now();
    for _ in 0..5 {
        let mut encoded = std::io::Cursor::new(Vec::new());
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 75)
            .encode(&frame_rgb, 640, 640, image::ExtendedColorType::Rgb8)
            .unwrap();
        black_box(encoded.into_inner());
    }
    let jpeg_encode = cpu_elapsed(started) / 5;
    let started = cpu_now();
    for _ in 0..5 {
        let temp = root_path.join("preview-config-bench.json");
        std::fs::write(&temp, &signature_bytes).unwrap();
        black_box(std::fs::metadata(&temp).unwrap().len());
    }
    let signature_write = cpu_elapsed(started) / 5;
    println!(
        "shared fixed costs (thread CPU time): 640x640 JPEG encode {:.3} ms, write preview-config bytes {:.3} ms",
        jpeg_encode.as_secs_f64() * 1000.0,
        signature_write.as_secs_f64() * 1000.0,
    );

    let zoom_started = cpu_now();
    let mut zoom = ZoomTransformTimeline::from_project_for_clip(
        &project,
        &cursor,
        HOUR_SECS,
        cap_project::XY::new(1920, 1080),
        None,
        0,
    );
    zoom.ensure_precomputed_until(THUMBNAIL_UNTIL_SECS);
    let zoom_build = cpu_elapsed(zoom_started);
    println!(
        "zoom timeline + ensure(1/30) (thread CPU time): {:.3} ms",
        zoom_build.as_secs_f64() * 1000.0
    );

    let hover = Vec::new();
    let mut plain = ProjectConfiguration::default().cursor;
    plain.interaction_anchors = false;
    plain.hover_anchors = false;
    let mut trailing_full = None;
    for (variant_index, (label, cursor_config)) in [
        (
            "trailing + interaction anchors (new-project default)",
            new_project_cursor,
        ),
        (
            "on-pointer + interaction anchors (saved project default)",
            ProjectConfiguration::default().cursor,
        ),
        ("on-pointer + plain spring", plain),
    ]
    .into_iter()
    .enumerate()
    {
        let mut variant = project.clone();
        variant.cursor = cursor_config;

        let started = cpu_now();
        let full = PrecomputedCursorTimeline::from_project(&cursor, &hover, &variant);
        let full_build = cpu_elapsed(started);
        let full_query_started = cpu_now();
        for time in [0.0f32, 1.0 / 120.0, 1.0 / 60.0, 1.0 / 30.0] {
            black_box(full.interpolate(time));
        }
        let full_queries = cpu_elapsed(full_query_started);
        let mut windowed_samples = Vec::new();
        for _ in 0..50 {
            let started = cpu_now();
            let windowed = PrecomputedCursorTimeline::from_project_until(
                &cursor,
                &hover,
                &variant,
                THUMBNAIL_UNTIL_SECS,
            );
            windowed_samples.push(cpu_elapsed(started));
            black_box(&windowed);
        }
        let windowed_build = median_duration(windowed_samples);
        let windowed = PrecomputedCursorTimeline::from_project_until(
            &cursor,
            &hover,
            &variant,
            THUMBNAIL_UNTIL_SECS,
        );
        let identical = same_samples(
            &full,
            &windowed,
            [0.0f32, 1.0 / 120.0, 1.0 / 60.0, 1.0 / 30.0],
        );
        if variant_index == 0 {
            trailing_full = Some((full_build, full));
        }
        let speedup = full_build.as_secs_f64() / windowed_build.as_secs_f64();
        println!(
            "cursor timeline [{label}] (thread CPU time): BEFORE {:.3} ms, AFTER {:.3} ms, speedup {:.0}x, byte-identical queries up to 1/30s = {identical}",
            full_build.as_secs_f64() * 1000.0,
            windowed_build.as_secs_f64() * 1000.0,
            speedup,
        );
        println!(
            "  full query latency: {:.3} us; full 60 Hz simulation horizon {:.1} min (~{} 60 Hz events), windowed simulated events ~= {}",
            us(full_queries),
            HOUR_SECS / 60.0,
            (HOUR_SECS * 60.0) as usize,
            (f64::from(THUMBNAIL_UNTIL_SECS) * 60.0).ceil() as usize + 2,
        );
    }

    let (cursor_full_median, full_trailing) = trailing_full.unwrap();
    let mut windowed_trailing_times = Vec::new();
    for _ in 0..100 {
        let started = cpu_now();
        let timeline = PrecomputedCursorTimeline::from_project_until(
            &cursor,
            &hover,
            &project,
            THUMBNAIL_UNTIL_SECS,
        );
        windowed_trailing_times.push(cpu_elapsed(started));
        black_box(timeline);
    }
    let cursor_windowed = median_duration(windowed_trailing_times);
    println!(
        "headline new-project trailing cursor timeline (thread CPU time): BEFORE {:.3} s, AFTER {:.3} ms, speedup {:.0}x",
        cursor_full_median.as_secs_f64(),
        cursor_windowed.as_secs_f64() * 1000.0,
        cursor_full_median.as_secs_f64() / cursor_windowed.as_secs_f64(),
    );
    let before_total = before_load_sig
        + before_save
        + jpeg_encode
        + signature_write
        + zoom_build
        + cursor_full_median;
    let after_total =
        after_load_sig + after_save + jpeg_encode + signature_write + zoom_build + cursor_windowed;
    println!(
        "thumbnail preparation total (load/signature + zoom + cursor timeline + save validation + fixed encode/write, thread CPU time): BEFORE {:.3} s, AFTER {:.3} ms, speedup {:.0}x",
        before_total.as_secs_f64(),
        after_total.as_secs_f64() * 1000.0,
        before_total.as_secs_f64() / after_total.as_secs_f64(),
    );
    let headline_identical = identical_until_bound(&full_trailing, &project, &cursor, &hover);
    println!("headline windowed timeline byte-identical up to 1/30s: {headline_identical}");
    black_box(full_trailing);
}

fn identical_until_bound(
    full: &PrecomputedCursorTimeline,
    project: &ProjectConfiguration,
    cursor: &CursorEvents,
    hover: &[f64],
) -> bool {
    let windowed =
        PrecomputedCursorTimeline::from_project_until(cursor, hover, project, THUMBNAIL_UNTIL_SECS);
    same_samples(
        full,
        &windowed,
        [0.0f32, 1.0 / 120.0, 1.0 / 60.0, 1.0 / 30.0],
    )
}
