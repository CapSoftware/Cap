use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};

use cap_export::{
    ExporterBase,
    mp4::{
        CachedExportOptions, ExportCompression, Mp4ExportSettings, PrepareOutcome, PrepareProgress,
    },
    segment_cache::SegmentCache,
};
use cap_project::{ProjectConfiguration, TimelineConfiguration, TimelineSegment, XY};

fn run_ffmpeg(args: &[&str]) -> String {
    let output = Command::new("ffmpeg").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "ffmpeg {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run_ffprobe(args: &[&str]) -> serde_json::Value {
    let output = Command::new("ffprobe").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "ffprobe {:?} failed:\n{}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn assert_zero_warning_decode(path: &Path) {
    let output = Command::new("ffmpeg")
        .args(["-v", "warning", "-xerror", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stderr.trim().is_empty(),
        "decode of {} had warnings or errors (status {:?}):\n{}",
        path.display(),
        output.status,
        stderr
    );
}

fn framemd5(path: &Path) -> String {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-f",
            "framemd5",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "framemd5 failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, PartialEq)]
struct MediaProbe {
    width: u64,
    height: u64,
    video_frames: usize,
    keyframe_indices: Vec<usize>,
    video_duration_secs: f64,
    color_space: String,
    color_primaries: String,
    color_transfer: String,
    color_range: String,
    audio_frames: Option<usize>,
    audio_duration_secs: Option<f64>,
}

fn probe_media(path: &Path) -> MediaProbe {
    let streams = run_ffprobe(&[
        "-v",
        "error",
        "-show_streams",
        "-of",
        "json",
        path.to_str().unwrap(),
    ]);
    let stream_list = streams["streams"].as_array().unwrap();
    let video = stream_list
        .iter()
        .find(|s| s["codec_type"] == "video")
        .expect("video stream");
    let audio = stream_list.iter().find(|s| s["codec_type"] == "audio");

    let packets = run_ffprobe(&[
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "packet=pts,dts,flags",
        "-of",
        "json",
        path.to_str().unwrap(),
    ]);
    let pkt_list = packets["packets"].as_array().unwrap();
    let mut keyframe_indices = Vec::new();
    for (idx, pkt) in pkt_list.iter().enumerate() {
        let pts = pkt["pts"].as_i64().unwrap();
        let dts = pkt["dts"].as_i64().unwrap();
        assert_eq!(pts, dts, "unexpected B-frame reorder at packet {idx}");
        if pkt["flags"].as_str().unwrap_or("").contains('K') {
            keyframe_indices.push(idx);
        }
    }

    let audio_frames = audio.and_then(|a| {
        a["nb_frames"]
            .as_str()
            .and_then(|s| s.parse::<usize>().ok())
    });
    let audio_duration_secs =
        audio.and_then(|a| a["duration"].as_str().and_then(|s| s.parse::<f64>().ok()));

    MediaProbe {
        width: video["width"].as_u64().unwrap(),
        height: video["height"].as_u64().unwrap(),
        video_frames: pkt_list.len(),
        keyframe_indices,
        video_duration_secs: video["duration"].as_str().unwrap().parse::<f64>().unwrap(),
        color_space: video["color_space"].as_str().unwrap_or("").to_string(),
        color_primaries: video["color_primaries"].as_str().unwrap_or("").to_string(),
        color_transfer: video["color_transfer"].as_str().unwrap_or("").to_string(),
        color_range: video["color_range"].as_str().unwrap_or("").to_string(),
        audio_frames,
        audio_duration_secs,
    }
}

fn create_synthetic_project(dir: &Path, duration_secs: u32, fps: u32, pattern: &str) {
    fs::create_dir_all(dir.join("content/segments/segment-0")).unwrap();
    let display = dir.join("content/segments/segment-0/display.mp4");
    let audio = dir.join("content/segments/segment-0/audio-input.ogg");
    let src = format!("{pattern}=size=320x180:rate={fps}:duration={duration_secs}");
    run_ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &src,
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-pix_fmt",
        "yuv420p",
        "-g",
        &fps.to_string(),
        display.to_str().unwrap(),
    ]);
    let sine = format!("sine=frequency=440:sample_rate=48000:duration={duration_secs}");
    run_ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &sine,
        "-ac",
        "2",
        "-c:a",
        "libopus",
        audio.to_str().unwrap(),
    ]);
    fs::write(
        dir.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Segment cache test",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": fps },
                "mic": { "path": "content/segments/segment-0/audio-input.ogg", "start_time": 0.0 }
            }],
            "cursors": {},
            "status": { "status": "Complete" }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn default_config(duration_secs: f64) -> ProjectConfiguration {
    ProjectConfiguration {
        timeline: Some(TimelineConfiguration {
            segments: vec![TimelineSegment {
                recording_clip: 0,
                timescale: 1.0,
                start: 0.0,
                end: duration_secs,
                ..Default::default()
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
        }),
        ..Default::default()
    }
}

fn test_settings(fps: u32, compression: ExportCompression) -> Mp4ExportSettings {
    Mp4ExportSettings {
        fps,
        resolution_base: XY::new(320, 180),
        compression,
        custom_bpp: None,
        force_ffmpeg_decoder: true,
        optimize_filesize: false,
    }
}

async fn build_mp4_base(
    project: &Path,
    output: &Path,
    config: ProjectConfiguration,
    cancellation: Arc<AtomicBool>,
) -> cap_export::Mp4ExporterBase {
    Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(config)
            .with_output_path(output.to_path_buf())
            .with_force_ffmpeg_decoder(true)
            .build_for_mp4(cancellation),
    )
    .await
    .unwrap()
}

fn assert_probes_match(expected: &MediaProbe, actual: &MediaProbe, label: &str) {
    assert_eq!(actual.width, expected.width, "{label} width");
    assert_eq!(actual.height, expected.height, "{label} height");
    assert_eq!(
        actual.video_frames, expected.video_frames,
        "{label} video frames"
    );
    assert_eq!(
        actual.keyframe_indices, expected.keyframe_indices,
        "{label} keyframes"
    );
    assert!(
        (actual.video_duration_secs - expected.video_duration_secs).abs() < 0.05,
        "{label} video duration: {} vs {}",
        actual.video_duration_secs,
        expected.video_duration_secs
    );
    assert_eq!(
        actual.color_space, expected.color_space,
        "{label} color_space"
    );
    assert_eq!(
        actual.color_primaries, expected.color_primaries,
        "{label} color_primaries"
    );
    assert_eq!(
        actual.color_transfer, expected.color_transfer,
        "{label} color_transfer"
    );
    assert_eq!(
        actual.color_range, expected.color_range,
        "{label} color_range"
    );
    assert_eq!(
        actual.audio_frames, expected.audio_frames,
        "{label} audio_frames"
    );
    if let (Some(e), Some(a)) = (expected.audio_duration_secs, actual.audio_duration_secs) {
        assert!((a - e).abs() < 0.05, "{label} audio duration: {a} vs {e}");
    }
}

fn cached_segments(cache_dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(cache_dir)
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("vseg"))
        .collect();
    files.sort();
    files
}

async fn prepare(
    project: &Path,
    config: ProjectConfiguration,
    settings: Mp4ExportSettings,
    options: &CachedExportOptions,
) -> PrepareOutcome {
    let base = build_mp4_base(
        project,
        &project.with_extension("unused.mp4"),
        config,
        Default::default(),
    )
    .await;
    Box::pin(settings.prepare_segments(base, options.clone(), |_| true))
        .await
        .unwrap()
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn cached_turbo_export_stitches_prepared_segments_and_keeps_cold_exports_parallel() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_synthetic_project(&project, 8, 15, "testsrc2");
    let cache_dir = dir.path().join("cache");
    let cache = SegmentCache::open(cache_dir.clone(), 128 * 1024 * 1024).unwrap();
    let config = default_config(8.0);
    let settings = test_settings(15, ExportCompression::Maximum);
    let opts = CachedExportOptions { cache, turbo: true };

    let fresh_out = dir.path().join("fresh_turbo.mp4");
    let base = build_mp4_base(&project, &fresh_out, config.clone(), Default::default()).await;
    let fresh_path = Box::pin(settings.export_prepared_turbo(
        base,
        cap_export::mp4::turbo::TurboOptions::default(),
        |_| true,
    ))
    .await
    .unwrap();
    let fresh_probe = probe_media(&fresh_path);
    assert_eq!(fresh_probe.video_frames, 120);
    assert_eq!(fresh_probe.keyframe_indices, vec![0, 30, 60, 90]);

    let export = |name: &str, config: ProjectConfiguration| {
        let out = dir.path().join(name);
        let (project, opts) = (project.clone(), opts.clone());
        async move {
            let base = build_mp4_base(&project, &out, config, Default::default()).await;
            let frames = Arc::new(Mutex::new(Vec::new()));
            let reported = Arc::clone(&frames);
            let path = Box::pin(settings.export_prepared_cached(base, opts, move |frame| {
                reported.lock().unwrap().push(frame);
                true
            }))
            .await
            .unwrap();
            assert_zero_warning_decode(&path);
            let frames = frames.lock().unwrap();
            assert!(frames.windows(2).all(|pair| pair[1] > pair[0]));
            assert_eq!(*frames.last().unwrap(), 119);
            path
        }
    };

    let cold_path = export("cold.mp4", config.clone()).await;
    assert_eq!(framemd5(&cold_path), framemd5(&fresh_path));
    assert!(cached_segments(&cache_dir).is_empty());

    assert_eq!(
        prepare(&project, config.clone(), settings, &opts).await,
        PrepareOutcome::Ready
    );
    assert_eq!(cached_segments(&cache_dir).len(), 4);

    let full_path = export("full.mp4", config.clone()).await;
    assert_probes_match(&fresh_probe, &probe_media(&full_path), "full_turbo");
    let size = |path: &Path| fs::metadata(path).unwrap().len() as f64;
    let growth = (size(&full_path) / size(&fresh_path) - 1.0).abs();
    assert!(growth <= 0.05, "stitched size differs by {growth:.3}");

    let mut edited = config;
    edited.timeline.as_mut().unwrap().text_segments.push(
        serde_json::from_value(serde_json::json!({
            "start": 2.3,
            "end": 3.7,
            "content": "Edited middle"
        }))
        .unwrap(),
    );
    let partial_path = export("partial.mp4", edited).await;
    assert_probes_match(&fresh_probe, &probe_media(&partial_path), "partial_turbo");
    assert_eq!(cached_segments(&cache_dir).len(), 5);

    let (full, partial) = (framemd5(&full_path), framemd5(&partial_path));
    let (full, partial): (Vec<&str>, Vec<&str>) =
        (full.lines().collect(), partial.lines().collect());
    assert_eq!(partial[..30], full[..30]);
    assert_ne!(partial[30..60], full[30..60]);
    assert_eq!(partial[60..], full[60..]);
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn cached_export_standard_stitch_and_size_parity_all_qualities() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_synthetic_project(&project, 6, 15, "testsrc2");
    let config = default_config(6.0);

    for compression in [
        ExportCompression::Web,
        ExportCompression::Social,
        ExportCompression::Maximum,
    ] {
        let cache = SegmentCache::open(
            dir.path().join(format!("cache-{compression:?}")),
            128 * 1024 * 1024,
        )
        .unwrap();
        let settings = test_settings(15, compression);

        let fresh_out = dir.path().join(format!("fresh-{compression:?}.mp4"));
        let base = build_mp4_base(&project, &fresh_out, config.clone(), Default::default()).await;
        let fresh_path = Box::pin(settings.export_prepared(base, |_| true))
            .await
            .unwrap();
        assert_zero_warning_decode(&fresh_path);
        let fresh_probe = probe_media(&fresh_path);
        let fresh_size = fs::metadata(&fresh_path).unwrap().len() as f64;

        let opts = CachedExportOptions {
            cache: cache.clone(),
            turbo: false,
        };
        let probe_options = CachedExportOptions {
            cache: SegmentCache::open(
                dir.path().join(format!("probe-{compression:?}")),
                128 * 1024 * 1024,
            )
            .unwrap(),
            turbo: false,
        };
        let supported = prepare(&project, config.clone(), settings, &probe_options).await
            == PrepareOutcome::Ready;

        let cold_out = dir.path().join(format!("cold-{compression:?}.mp4"));
        let base = build_mp4_base(&project, &cold_out, config.clone(), Default::default()).await;
        let cold_path = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
            .await
            .unwrap();
        assert_zero_warning_decode(&cold_path);
        assert_probes_match(&fresh_probe, &probe_media(&cold_path), "cold_std");
        let cache_dir = dir.path().join(format!("cache-{compression:?}"));
        if !supported {
            assert!(cached_segments(&cache_dir).is_empty());
            continue;
        }

        let full_out = dir.path().join(format!("full-{compression:?}.mp4"));
        let base = build_mp4_base(&project, &full_out, config.clone(), Default::default()).await;
        let full_path = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
            .await
            .unwrap();
        assert_zero_warning_decode(&full_path);
        assert_probes_match(&fresh_probe, &probe_media(&full_path), "full_std");

        let vseg_files = cached_segments(&cache_dir);
        assert_eq!(vseg_files.len(), 3, "expected 3 cached segments");
        fs::remove_file(&vseg_files[1]).unwrap();

        let partial_out = dir.path().join(format!("partial-{compression:?}.mp4"));
        let base = build_mp4_base(&project, &partial_out, config.clone(), Default::default()).await;
        let partial_path = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
            .await
            .unwrap();
        assert_zero_warning_decode(&partial_path);
        assert_probes_match(&fresh_probe, &probe_media(&partial_path), "partial_std");

        for (name, path) in [
            ("cold", &cold_path),
            ("full", &full_path),
            ("partial", &partial_path),
        ] {
            let size = fs::metadata(path).unwrap().len() as f64;
            let pct_diff = ((size - fresh_size).abs() / fresh_size) * 100.0;
            assert!(
                pct_diff <= 3.0,
                "{compression:?} {name} size {size} vs fresh {fresh_size} ({pct_diff:.2}% > 3%)"
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn prepare_segments_cancellation_preserves_finished_segments() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_synthetic_project(&project, 8, 15, "testsrc2");
    let cache_dir = dir.path().join("cache");
    let cache = SegmentCache::open(cache_dir.clone(), 128 * 1024 * 1024).unwrap();
    let config = default_config(8.0);
    let settings = test_settings(15, ExportCompression::Web);
    let opts = CachedExportOptions {
        cache: cache.clone(),
        turbo: true,
    };

    let stop_time = Arc::new(Mutex::new(None::<Instant>));
    let stop_time_cb = Arc::clone(&stop_time);
    let out = dir.path().join("unused.mp4");
    let base = build_mp4_base(&project, &out, config.clone(), Default::default()).await;
    let outcome =
        Box::pin(
            settings.prepare_segments(base, opts.clone(), move |p: PrepareProgress| {
                assert_eq!(p.total_frames, 120);
                if p.ready_frames >= 30 {
                    *stop_time_cb.lock().unwrap() = Some(Instant::now());
                    return false;
                }
                true
            }),
        )
        .await
        .unwrap();
    assert_eq!(outcome, PrepareOutcome::Stopped);
    assert!(!out.exists(), "prepare_segments must not write output file");
    let elapsed = stop_time.lock().unwrap().unwrap().elapsed();
    assert!(
        elapsed.as_millis() < 500,
        "prepare_segments took {}ms to stop after callback returned false",
        elapsed.as_millis()
    );

    assert!(
        !cached_segments(&cache_dir).is_empty(),
        "expected at least 1 completed segment to survive cancellation"
    );

    let first_reported = Arc::new(AtomicU32::new(u32::MAX));
    let first_cb = Arc::clone(&first_reported);
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancel_cb = Arc::clone(&cancel_flag);
    let base = build_mp4_base(&project, &out, config.clone(), cancel_flag.clone()).await;
    let outcome = Box::pin(settings.prepare_segments(base, opts.clone(), move |p| {
        let _ = first_cb.compare_exchange(
            u32::MAX,
            p.ready_frames,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        if p.ready_frames >= 60 {
            cancel_cb.store(true, Ordering::Relaxed);
        }
        true
    }))
    .await
    .unwrap();
    assert_eq!(outcome, PrepareOutcome::Stopped);
    assert!(
        first_reported.load(Ordering::Relaxed) >= 30,
        "expected resumed prepare_segments to start with already-cached segment frames"
    );

    let base = build_mp4_base(&project, &out, config.clone(), Default::default()).await;
    let outcome = Box::pin(settings.prepare_segments(base, opts.clone(), |_| true))
        .await
        .unwrap();
    assert_eq!(outcome, PrepareOutcome::Ready);

    let final_out = dir.path().join("final.mp4");
    let base = build_mp4_base(&project, &final_out, config, Default::default()).await;
    let exported = Box::pin(settings.export_prepared_cached(base, opts, |_| true))
        .await
        .unwrap();
    assert_zero_warning_decode(&exported);
    assert_eq!(probe_media(&exported).video_frames, 120);
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn cached_export_resilience_corrupt_truncated_evicted_replaced_concurrent_and_unsupported() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_synthetic_project(&project, 8, 15, "testsrc2");
    let cache_dir = dir.path().join("cache");
    let cache = SegmentCache::open(cache_dir.clone(), 128 * 1024 * 1024).unwrap();
    let config = default_config(8.0);
    let settings = test_settings(15, ExportCompression::Web);
    let opts = CachedExportOptions {
        cache: cache.clone(),
        turbo: true,
    };

    let mut unsupported_settings = settings;
    unsupported_settings.optimize_filesize = true;
    let base = build_mp4_base(
        &project,
        &dir.path().join("unsupported.mp4"),
        config.clone(),
        Default::default(),
    )
    .await;
    assert_eq!(
        Box::pin(unsupported_settings.prepare_segments(base, opts.clone(), |_| true))
            .await
            .unwrap(),
        PrepareOutcome::Unsupported
    );
    let base = build_mp4_base(
        &project,
        &dir.path().join("unsupported_export.mp4"),
        config.clone(),
        Default::default(),
    )
    .await;
    let unsupported_out =
        Box::pin(unsupported_settings.export_prepared_cached(base, opts.clone(), |_| true))
            .await
            .unwrap();
    assert_zero_warning_decode(&unsupported_out);

    assert_eq!(
        prepare(&project, config.clone(), settings, &opts).await,
        PrepareOutcome::Ready
    );
    let segments = cached_segments(&cache_dir);
    assert_eq!(segments.len(), 4);

    let out1 = dir.path().join("ok1.mp4");
    let base = build_mp4_base(&project, &out1, config.clone(), Default::default()).await;
    let out1 = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
        .await
        .unwrap();
    assert_zero_warning_decode(&out1);
    let out1_probe = probe_media(&out1);
    let original_md5 = framemd5(&out1);

    let damaged = [("corrupt", 0), ("truncated", 1), ("evicted", 2)];
    for (damage, index) in damaged {
        let segment = &segments[index];
        let mut bytes = fs::read(segment).unwrap();
        match damage {
            "corrupt" => {
                *bytes.last_mut().unwrap() ^= 0xFF;
                fs::write(segment, &bytes).unwrap();
            }
            "truncated" => fs::write(segment, &bytes[..bytes.len() / 2]).unwrap(),
            _ => fs::remove_file(segment).unwrap(),
        }

        let dest = dir.path().join(format!("{damage}_existing.mp4"));
        fs::write(&dest, b"keep-me").unwrap();
        let base = build_mp4_base(&project, &dest, config.clone(), Default::default()).await;
        let err = Box::pin(settings.export_prepared_cached(base, opts.clone(), |frame| frame < 10))
            .await
            .unwrap_err();
        assert_eq!(err, "Export cancelled");
        assert_eq!(fs::read(&dest).unwrap(), b"keep-me");

        let out = dir.path().join(format!("{damage}.mp4"));
        let base = build_mp4_base(&project, &out, config.clone(), Default::default()).await;
        let out = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
            .await
            .unwrap();
        assert_zero_warning_decode(&out);
        assert_probes_match(&out1_probe, &probe_media(&out), damage);
        assert_eq!(cached_segments(&cache_dir), segments, "{damage}");
    }

    let recovered = dir.path().join("recovered.mp4");
    let base = build_mp4_base(&project, &recovered, config.clone(), Default::default()).await;
    let recovered = Box::pin(settings.export_prepared_cached(base, opts.clone(), |_| true))
        .await
        .unwrap();
    let recovered_md5 = framemd5(&recovered);

    let tiny_cache = SegmentCache::open(dir.path().join("tiny_cache"), 1).unwrap();
    let tiny_opts = CachedExportOptions {
        cache: tiny_cache,
        turbo: false,
    };
    let out_tiny = dir.path().join("tiny_budget.mp4");
    let base = build_mp4_base(&project, &out_tiny, config.clone(), Default::default()).await;
    let out_tiny = Box::pin(settings.export_prepared_cached(base, tiny_opts, |_| true))
        .await
        .unwrap();
    assert_zero_warning_decode(&out_tiny);
    assert_probes_match(&out1_probe, &probe_media(&out_tiny), "tiny_budget");

    let out_c1 = dir.path().join("concurrent_1.mp4");
    let out_c2 = dir.path().join("concurrent_2.mp4");
    let base1 = build_mp4_base(&project, &out_c1, config.clone(), Default::default()).await;
    let base2 = build_mp4_base(&project, &out_c2, config.clone(), Default::default()).await;
    let (res1, res2) = tokio::join!(
        Box::pin(settings.export_prepared_cached(base1, opts.clone(), |_| true)),
        Box::pin(settings.export_prepared_cached(base2, opts.clone(), |_| true)),
    );
    for path in [res1.unwrap(), res2.unwrap()] {
        assert_zero_warning_decode(&path);
        assert_eq!(framemd5(&path), recovered_md5);
    }

    let display_path = project.join("content/segments/segment-0/display.mp4");
    let original_len = fs::metadata(&display_path).unwrap().len();
    let alt_path = dir.path().join("alt_display.mp4");
    run_ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "smptebars=size=320x180:rate=15:duration=8",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-crf",
        "35",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "15",
        alt_path.to_str().unwrap(),
    ]);
    let mut alt_bytes = fs::read(&alt_path).unwrap();
    assert!(
        (alt_bytes.len() as u64) <= original_len,
        "alt video ({}) must fit inside original len ({original_len}) to pad to exact same size",
        alt_bytes.len()
    );
    alt_bytes.resize(original_len as usize, 0);
    fs::write(&display_path, &alt_bytes).unwrap();
    assert_eq!(fs::metadata(&display_path).unwrap().len(), original_len);

    let out_replaced = dir.path().join("replaced.mp4");
    let base = build_mp4_base(&project, &out_replaced, config, Default::default()).await;
    let out_replaced = Box::pin(settings.export_prepared_cached(base, opts, |_| true))
        .await
        .unwrap();
    assert_zero_warning_decode(&out_replaced);
    assert_ne!(
        framemd5(&out_replaced),
        original_md5,
        "replacing source file with same byte size must invalidate segment cache"
    );
}
