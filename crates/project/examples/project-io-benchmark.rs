use cap_project::{
    CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration, RecordingMeta,
    TimelineConfiguration, derive_caption_track_segments,
};
use std::{
    hint::black_box,
    io::Write,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
fn process_cpu_time() -> Option<f64> {
    #[repr(C)]
    struct Timespec {
        seconds: i64,
        nanoseconds: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(clock_id: i32, time: *mut Timespec) -> i32;
    }
    let mut time = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    let result = unsafe { clock_gettime(12, &mut time) };
    (result == 0).then(|| time.seconds as f64 + time.nanoseconds as f64 / 1e9)
}

#[cfg(not(target_os = "macos"))]
fn process_cpu_time() -> Option<f64> {
    None
}

fn fixture() -> ProjectConfiguration {
    let captions = CaptionsData {
        source_timed: true,
        segments: (0..10_000)
            .map(|index| {
                let start = index as f32 * 0.12;
                CaptionSegment {
                    id: format!("caption-{index}"),
                    start,
                    end: start + 0.12,
                    text: format!("Caption {index} with café and 字"),
                    words: (0..8)
                        .map(|word| CaptionWord {
                            text: format!("word{word}"),
                            start: start + word as f32 * 0.015,
                            end: start + (word + 1) as f32 * 0.015,
                        })
                        .collect(),
                    recording_clip: None,
                }
            })
            .collect(),
        ..Default::default()
    };
    let mut timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
        "segments": [{"recordingSegment": 0, "start": 0.0, "end": 1200.0, "timescale": 1.0}],
        "zoomSegments": (0..10_000).map(|i| serde_json::json!({
            "start": i as f64 * 0.1, "end": i as f64 * 0.1 + 0.08,
            "amount": 1.5, "mode": "auto"
        })).collect::<Vec<_>>(),
        "textSegments": (0..10_000).map(|i| serde_json::json!({
            "start": i as f64 * 0.1, "end": i as f64 * 0.1 + 0.08,
            "content": format!("Overlay text number {i}"),
            "fontSize": 42.0
        })).collect::<Vec<_>>(),
        "shapeSegments": (0..10_000).map(|i| serde_json::json!({
            "start": i as f64 * 0.1, "end": i as f64 * 0.1 + 0.08,
            "kind": "arrow", "number": (i % 10) as u32
        })).collect::<Vec<_>>(),
        "keyboardSegments": (0..10_000).map(|i| serde_json::json!({
            "id": format!("key-{i}"),
            "start": i as f64 * 0.1, "end": i as f64 * 0.1 + 0.08,
            "displayText": format!("K{i}"),
            "keys": [{"key": "K", "timeOffset": 0.0}]
        })).collect::<Vec<_>>(),
        "sceneSegments": [], "maskSegments": [], "audioSegments": []
    }))
    .unwrap();
    timeline.caption_segments =
        derive_caption_track_segments(&captions.segments, &timeline, &[1200.0]);
    ProjectConfiguration {
        captions: Some(captions),
        timeline: Some(timeline),
        ..Default::default()
    }
}

#[derive(serde::Deserialize)]
struct LegacyMigrationKeys {
    #[serde(
        rename = "screenMotionBlur",
        default,
        deserialize_with = "legacy_key_present"
    )]
    _screen_motion_blur: bool,
    #[serde(rename = "camera", default)]
    _camera: Option<LegacyCameraKeys>,
    #[serde(rename = "aspectRatioExact", default)]
    aspect_ratio_exact: Option<serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct LegacyCameraKeys {
    #[serde(rename = "zoom_size", default, deserialize_with = "legacy_key_present")]
    _zoom_size: bool,
    #[serde(
        rename = "advanced_shadow",
        default,
        deserialize_with = "legacy_key_present"
    )]
    _advanced_shadow: bool,
    #[serde(
        rename = "rounding_type",
        default,
        deserialize_with = "legacy_key_present"
    )]
    _rounding_type: bool,
}

fn legacy_key_present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    <serde::de::IgnoredAny as serde::Deserialize>::deserialize(deserializer).map(|_| true)
}

fn legacy_load(project_path: &std::path::Path) -> ProjectConfiguration {
    let text = String::from_utf8(std::fs::read(project_path.join("project-config.json")).unwrap())
        .unwrap();
    let keys = serde_json::from_str::<LegacyMigrationKeys>(&text).ok();
    let mut config: ProjectConfiguration = serde_json::from_str(&text).unwrap();
    if let Some(exact) = keys
        .and_then(|keys| keys.aspect_ratio_exact)
        .and_then(|value| serde_json::from_value(value).ok())
    {
        config.aspect_ratio = Some(exact);
    }
    config
}

fn legacy_write_buffered(config: &ProjectConfiguration, project_path: &std::path::Path) {
    let path = project_path.join("project-config.json");
    let temp = project_path.join(".legacy-project-config.tmp");
    let text = config.to_file_json().unwrap();
    let mut file = std::fs::File::create(&temp).unwrap();
    file.write_all(text.as_bytes()).unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::fs::rename(&temp, &path).unwrap();
}

fn meta_for(dir: &std::path::Path) -> RecordingMeta {
    let mut meta: RecordingMeta = serde_json::from_value(serde_json::json!({
        "pretty_name": "Project IO benchmark",
        "display": {"path": "content/display.mp4", "fps": 30},
        "camera": null,
        "audio": null,
        "cursor": null,
    }))
    .unwrap();
    meta.project_path = dir.to_path_buf();
    meta
}

fn median(samples: &mut [Duration]) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

fn bench(name: &str, iterations: usize, bytes_per_call: Option<u64>, mut run: impl FnMut()) {
    for _ in 0..2 {
        run();
    }
    let mut walls = Vec::new();
    let mut cpus = Vec::new();
    for _ in 0..7 {
        let cpu_start = process_cpu_time();
        let start = Instant::now();
        run();
        let wall = start.elapsed();
        let cpu = cpu_start
            .zip(process_cpu_time())
            .map(|(start, end)| Duration::from_secs_f64((end - start).max(0.0)));
        walls.push(wall);
        if let Some(cpu) = cpu {
            cpus.push(cpu);
        }
    }
    let wall_median = median(&mut walls);
    let cpu_median = (!cpus.is_empty()).then(|| median(&mut cpus));
    let bytes = bytes_per_call.map(|bytes| {
        serde_json::json!({"bytes_per_call": bytes, "bytes_total": bytes * iterations as u64})
    });
    println!(
        "BENCH {}",
        serde_json::json!({
            "name": name,
            "iterations": iterations,
            "wall_median_ms": wall_median.as_secs_f64() * 1000.0,
            "wall_min_ms": walls.iter().min().unwrap().as_secs_f64() * 1000.0,
            "wall_max_ms": walls.iter().max().unwrap().as_secs_f64() * 1000.0,
            "cpu_median_ms": cpu_median.map(|cpu| cpu.as_secs_f64() * 1000.0),
            "bytes": bytes,
        })
    );
}

fn main() {
    let config = fixture();
    let directory = tempfile::tempdir().unwrap();
    let json = config.to_file_json().unwrap();
    println!(
        "FIXTURE {}",
        serde_json::json!({
            "file_bytes": json.len(),
            "captions": config.captions.as_ref().unwrap().segments.len(),
            "caption_words": config.captions.as_ref().unwrap().segments.iter().map(|s| s.words.len()).sum::<usize>(),
            "caption_track": config.timeline.as_ref().unwrap().caption_segments.len(),
            "keyboard": config.timeline.as_ref().unwrap().keyboard_segments.len(),
            "zoom": config.timeline.as_ref().unwrap().zoom_segments.len(),
            "text": config.timeline.as_ref().unwrap().text_segments.len(),
            "shape": config.timeline.as_ref().unwrap().shape_segments.len(),
        })
    );
    config.write(directory.path()).unwrap();
    let path = directory.path().join("project-config.json");
    let on_disk = std::fs::metadata(&path).unwrap().len();
    let meta = meta_for(directory.path());
    meta.save_for_project().unwrap();

    {
        let legacy_dir = tempfile::tempdir().unwrap();
        legacy_write_buffered(&config, legacy_dir.path());
        assert_eq!(
            std::fs::read(legacy_dir.path().join("project-config.json")).unwrap(),
            std::fs::read(&path).unwrap(),
            "streaming save must write the same bytes"
        );
    }
    bench("save_write", 5, Some(on_disk), || {
        config.write(directory.path()).unwrap();
    });
    bench("save_write_legacy_buffered", 5, Some(on_disk), || {
        legacy_write_buffered(&config, directory.path());
    });
    bench("save_to_file_json", 7, Some(on_disk), || {
        let text = config.to_file_json().unwrap();
        assert!(black_box(text.len()) > 0);
    });
    bench("open_load", 7, Some(on_disk), || {
        let loaded = ProjectConfiguration::load(directory.path()).unwrap();
        assert_eq!(
            loaded.timeline.as_ref().unwrap().caption_segments.len(),
            10_000
        );
        black_box(loaded);
    });
    bench("open_load_legacy_two_pass", 7, Some(on_disk), || {
        let loaded = legacy_load(directory.path());
        assert_eq!(
            loaded.timeline.as_ref().unwrap().caption_segments.len(),
            10_000
        );
        black_box(loaded);
    });
    bench("meta_load", 7, None, || {
        black_box(RecordingMeta::load_for_project(directory.path()).unwrap());
    });
    bench("meta_project_config", 7, Some(on_disk), || {
        black_box(meta.project_config());
    });
    bench("meta_save", 7, None, || {
        meta.save_for_project().unwrap();
    });
    let mut signature_config = config.clone();
    bench("thumbnail_signature_baseline", 5, Some(on_disk), || {
        let markers = std::mem::take(&mut signature_config.markers);
        let signature = serde_json::to_vec(&signature_config).unwrap();
        signature_config.markers = markers;
        assert!(black_box(signature.len()) > 0);
    });
}
