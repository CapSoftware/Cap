use std::{
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use cap_enc_ffmpeg::{
    h264::H264Encoder,
    mp4::MP4File,
    segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig},
};
use cap_export::tracks::{
    TrackExportError, TrackExportSettings, TrackKind, TrackProgress, VideoTrackMethod,
    export_tracks_reencode_only, export_tracks_with_report,
};
use cap_media_info::VideoInfo;
use cap_project::ProjectConfiguration;

fn run_ffmpeg(args: &[&str], output: &Path) {
    let result = Command::new("ffmpeg")
        .args(["-nostdin", "-y", "-v", "error"])
        .args(args)
        .arg(output)
        .output()
        .expect("ffmpeg must be available in PATH");
    assert!(
        result.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn generate_h264(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    duration_secs: u32,
    b_frames: u32,
    gop: u32,
) {
    let size = format!("{width}x{height}");
    let filter = format!("testsrc2=size={size}:rate={fps}:duration={duration_secs}");
    let bf = b_frames.to_string();
    let g = gop.to_string();
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            &filter,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-bf",
            &bf,
            "-g",
            &g,
            "-keyint_min",
            &g,
            "-sc_threshold",
            "0",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
        ],
        path,
    );
}

fn generate_audio(path: &Path, duration_secs: u32) {
    let filter = format!("sine=frequency=440:sample_rate=48000:duration={duration_secs}");
    run_ffmpeg(
        &[
            "-f", "lavfi", "-i", &filter, "-c:a", "aac", "-b:a", "128k", "-ac", "2",
        ],
        path,
    );
}

fn framemd5_lines(path: &Path) -> Vec<String> {
    let result = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-xerror", "-i"])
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
        result.status.success(),
        "framemd5 decode failed for {}: {}",
        path.display(),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.is_empty(),
        "unexpected stderr decoding {}: {}",
        path.display(),
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn framemd5_hashes(path: &Path) -> Vec<String> {
    framemd5_lines(path)
        .into_iter()
        .map(|line| line.rsplit(',').next().unwrap().trim().to_owned())
        .collect()
}

fn assert_clean_decode_no_warnings(path: &Path) {
    let result = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "warning", "-xerror", "-i"])
        .arg(path)
        .args([
            "-fps_mode",
            "passthrough",
            "-enc_time_base",
            "demux",
            "-f",
            "null",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "clean decode failed for {}: {}",
        path.display(),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.is_empty(),
        "expected zero FFmpeg warnings decoding {}, got:\n{}",
        path.display(),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn ffprobe_stream_field(path: &Path, field: &str) -> String {
    let entry = format!("stream={field}");
    let result = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            &entry,
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn ffprobe_avg_fps(path: &Path) -> f64 {
    let raw = ffprobe_stream_field(path, "avg_frame_rate");
    let (num, den) = raw
        .split_once('/')
        .expect("expected rational avg_frame_rate");
    let num: f64 = num.parse().unwrap();
    let den: f64 = den.parse().unwrap();
    assert!(den > 0.0, "invalid avg_frame_rate denominator in {raw}");
    num / den
}

fn ffprobe_format_duration(path: &Path) -> f64 {
    let result = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "ffprobe duration failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn assert_monotonic_dts_and_valid_pts(path: &Path) {
    let mut input = ffmpeg::format::input(path).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let mut prev_dts: Option<i64> = None;
    let mut count = 0usize;
    for (stream, packet) in input.packets() {
        if stream.index() != index {
            continue;
        }
        let dts = packet.dts().expect("video packet missing DTS");
        let pts = packet.pts().expect("video packet missing PTS");
        assert!(pts >= dts, "PTS ({pts}) < DTS ({dts}) at packet {count}");
        if let Some(prev) = prev_dts {
            assert!(
                dts > prev,
                "non-monotonic DTS: {dts} <= {prev} at packet {count}"
            );
        }
        prev_dts = Some(dts);
        count += 1;
    }
    assert!(count > 0, "expected video packets in {}", path.display());
}

fn assert_faststart(path: &Path) {
    let bytes = fs::read(path).unwrap();
    let mut offset = 0usize;
    let mut moov = None;
    let mut mdat = None;
    let mut box_index = 0usize;
    while offset + 8 <= bytes.len() {
        let size = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as u64;
        let kind = &bytes[offset + 4..offset + 8];
        let actual_size = if size == 1 {
            u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().unwrap()) as usize
        } else if size == 0 {
            bytes.len() - offset
        } else {
            size as usize
        };
        assert!(actual_size >= 8 && offset + actual_size <= bytes.len());
        if kind == b"moov" {
            moov = Some(box_index);
        } else if kind == b"mdat" {
            mdat = Some(box_index);
        }
        offset += actual_size;
        box_index += 1;
    }
    assert!(
        moov.unwrap() < mdat.unwrap(),
        "expected faststart (moov before mdat) in {}",
        path.display()
    );
}

fn write_meta(project: &Path, meta: serde_json::Value) {
    fs::write(
        project.join("recording-meta.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
    fs::write(project.join("project-config.json"), b"{}").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn uncut_screen_and_camera_stream_copy_matches_source_framemd5_bit_for_bit() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("studio.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let camera = seg_dir.join("camera.mp4");
    let mic = seg_dir.join("audio-input.m4a");
    generate_h264(&display, 320, 240, 30, 2, 0, 30);
    generate_h264(&camera, 160, 120, 30, 2, 0, 30);
    generate_audio(&mic, 2);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Uncut Studio",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 },
                "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": 30, "start_time": 0.0 },
                "mic": { "path": "content/segments/segment-0/audio-input.m4a", "start_time": 0.0 }
            }]
        }),
    );

    let out_dir = dir.path().join("exported");
    let mut progress_log: Vec<TrackProgress> = Vec::new();
    let report = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen, TrackKind::Camera, TrackKind::Microphone],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |progress| progress_log.push(progress),
    )
    .await
    .unwrap();

    assert_eq!(
        report.video_methods,
        vec![
            (TrackKind::Screen, VideoTrackMethod::StreamCopy),
            (TrackKind::Camera, VideoTrackMethod::StreamCopy),
        ]
    );
    assert_eq!(
        report.files,
        vec![
            out_dir.join("Screen.mp4"),
            out_dir.join("Camera.mp4"),
            out_dir.join("Microphone.wav"),
        ]
    );

    let screen_out = out_dir.join("Screen.mp4");
    let camera_out = out_dir.join("Camera.mp4");
    let mic_out = out_dir.join("Microphone.wav");

    assert_eq!(framemd5_lines(&display), framemd5_lines(&screen_out));
    assert_eq!(framemd5_lines(&camera), framemd5_lines(&camera_out));
    assert_clean_decode_no_warnings(&screen_out);
    assert_clean_decode_no_warnings(&camera_out);
    assert_monotonic_dts_and_valid_pts(&screen_out);
    assert_monotonic_dts_and_valid_pts(&camera_out);
    assert_faststart(&screen_out);
    assert_faststart(&camera_out);
    assert_eq!(ffprobe_stream_field(&screen_out, "color_space"), "bt709");
    assert_eq!(ffprobe_stream_field(&camera_out, "color_space"), "bt709");

    let screen_dur = ffprobe_format_duration(&screen_out);
    let camera_dur = ffprobe_format_duration(&camera_out);
    let mic_dur = ffprobe_format_duration(&mic_out);
    assert!((screen_dur - 2.0).abs() < 0.05, "screen_dur={screen_dur}");
    assert!((camera_dur - 2.0).abs() < 0.05, "camera_dur={camera_dur}");
    assert!(
        (screen_dur - mic_dur).abs() < 0.05,
        "A/V duration drift: screen={screen_dur} mic={mic_dur}"
    );

    assert_eq!(progress_log.first().unwrap().done, 0);
    assert_eq!(
        progress_log.last().unwrap().done,
        progress_log.last().unwrap().total
    );
    assert!(
        progress_log
            .windows(2)
            .all(|pair| pair[0].done <= pair[1].done)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn trimmed_keyframe_aligned_and_multi_clip_exports_stream_copy_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("trimmed.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    generate_h264(&display, 320, 240, 30, 3, 0, 30);
    let source_hashes = framemd5_hashes(&display);
    assert_eq!(source_hashes.len(), 90);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Trimmed Multi-Clip",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.5, "timescale": 1.0 },
                { "recordingSegment": 0, "start": 2.0, "end": 3.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();

    let out_dir = dir.path().join("exported");
    let report = export_tracks_with_report(
        project,
        Some(config),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(
        report.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );

    let screen_out = out_dir.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_out);
    assert_monotonic_dts_and_valid_pts(&screen_out);
    let dur = ffprobe_format_duration(&screen_out);
    assert!((dur - 2.5).abs() < 0.05, "dur={dur}");

    let out_hashes = framemd5_hashes(&screen_out);
    let mut expected_hashes = source_hashes[0..45].to_vec();
    expected_hashes.extend_from_slice(&source_hashes[60..90]);
    assert_eq!(out_hashes, expected_hashes);
}

#[tokio::test(flavor = "multi_thread")]
async fn bframe_streams_copy_losslessly_and_fall_back_on_mid_gop_end_cut() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("bframes.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    generate_h264(&display, 320, 240, 30, 3, 2, 30);
    assert_eq!(ffprobe_stream_field(&display, "has_b_frames"), "2");
    let source_hashes = framemd5_hashes(&display);
    assert_eq!(source_hashes.len(), 90);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "B-Frames",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let uncut_dir = dir.path().join("out-uncut");
    let uncut = export_tracks_with_report(
        project.clone(),
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        uncut_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        uncut.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let uncut_out = uncut_dir.join("Screen.mp4");
    assert_clean_decode_no_warnings(&uncut_out);
    assert_monotonic_dts_and_valid_pts(&uncut_out);
    assert_eq!(framemd5_lines(&display), framemd5_lines(&uncut_out));

    let multi_config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 },
                { "recordingSegment": 0, "start": 2.0, "end": 3.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let multi_dir = dir.path().join("out-multi");
    let multi = export_tracks_with_report(
        project.clone(),
        Some(multi_config),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        multi_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        multi.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let multi_out = multi_dir.join("Screen.mp4");
    assert_clean_decode_no_warnings(&multi_out);
    assert_monotonic_dts_and_valid_pts(&multi_out);
    let multi_dur = ffprobe_format_duration(&multi_out);
    assert!((multi_dur - 2.0).abs() < 0.05, "multi_dur={multi_dur}");
    let mut expected_multi = source_hashes[0..30].to_vec();
    expected_multi.extend_from_slice(&source_hashes[60..90]);
    assert_eq!(framemd5_hashes(&multi_out), expected_multi);

    let mid_gop_end_config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.5, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let fallback_dir = dir.path().join("out-mid-gop-end");
    let fallback = export_tracks_with_report(
        project,
        Some(mid_gop_end_config),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        fallback_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        fallback.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&fallback_dir.join("Screen.mp4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn fragmented_studio_segment_stream_copies_to_progressive_mp4() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fragmented.cap");
    let display_dir = project.join("content/segments/segment-0/display");
    fs::create_dir_all(&display_dir).unwrap();

    ffmpeg::init().unwrap();
    let mut encoder = SegmentedVideoEncoder::init(
        display_dir.clone(),
        VideoInfo {
            pixel_format: cap_media_info::Pixel::NV12,
            width: 160,
            height: 120,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        },
        SegmentedVideoEncoderConfig::default(),
    )
    .unwrap();
    for index in 0..60u64 {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 160, 120);
        frame.data_mut(0).fill(32 + (index * 3) as u8);
        frame.data_mut(1).fill(128);
        encoder
            .queue_frame(
                frame,
                std::time::Duration::from_micros(index * 1_000_000 / 30),
            )
            .unwrap();
    }
    encoder.finish().unwrap();

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Fragmented Studio",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let out_dir = dir.path().join("exported");
    let report = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(
        report.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let screen_out = out_dir.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_out);
    assert_monotonic_dts_and_valid_pts(&screen_out);
    assert_faststart(&screen_out);
    assert_eq!(framemd5_hashes(&screen_out).len(), 60);
    let dur = ffprobe_format_duration(&screen_out);
    assert!((dur - 2.0).abs() < 0.05, "dur={dur}");
}

#[tokio::test(flavor = "multi_thread")]
async fn non_eligible_timelines_and_per_track_fallback_succeed_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fallback.cap");
    let seg0 = project.join("content/segments/segment-0");
    let seg1 = project.join("content/segments/segment-1");
    fs::create_dir_all(&seg0).unwrap();
    fs::create_dir_all(&seg1).unwrap();

    let display0 = seg0.join("display.mp4");
    let camera0 = seg0.join("camera.mp4");
    let display1 = seg1.join("display.mp4");
    generate_h264(&display0, 320, 240, 30, 2, 0, 30);
    generate_h264(&camera0, 160, 120, 30, 2, 0, 30);
    generate_h264(&display1, 160, 120, 30, 1, 0, 30);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Fallback Cases",
            "segments": [
                {
                    "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.25 },
                    "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": 30, "start_time": 0.0 }
                },
                {
                    "display": { "path": "content/segments/segment-1/display.mp4", "fps": 30, "start_time": 0.0 }
                }
            ]
        }),
    );

    let speed_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 2.0, "timescale": 2.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let speed_dir = dir.path().join("out-speed");
    let speed = export_tracks_with_report(
        project.clone(),
        Some(speed_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        speed_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        speed.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&speed_dir.join("Screen.mp4"));
    assert!((ffprobe_format_duration(&speed_dir.join("Screen.mp4")) - 1.0).abs() < 0.1);

    let mid_gop_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.5, "end": 2.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let mid_dir = dir.path().join("out-mid");
    let mid = export_tracks_with_report(
        project.clone(),
        Some(mid_gop_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        mid_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        mid.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&mid_dir.join("Screen.mp4"));

    let mismatch_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 },
                { "recordingSegment": 1, "start": 0.0, "end": 1.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let mismatch_dir = dir.path().join("out-mismatch");
    let mismatch = export_tracks_with_report(
        project.clone(),
        Some(mismatch_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        mismatch_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        mismatch.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&mismatch_dir.join("Screen.mp4"));

    let hold_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 }
            ],
            "zoomSegments": [],
            "textSegments": [{
                "start": 0.5,
                "end": 1.0,
                "enabled": true,
                "layout": "fullscreen",
                "content": "Hold"
            }]
        }
    }))
    .unwrap();
    let hold_dir = dir.path().join("out-hold");
    let hold = export_tracks_with_report(
        project.clone(),
        Some(hold_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        hold_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        hold.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&hold_dir.join("Screen.mp4"));
    assert!((ffprobe_format_duration(&hold_dir.join("Screen.mp4")) - 1.5).abs() < 0.1);

    let mixed_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.5, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let mixed_dir = dir.path().join("out-mixed");
    let mixed = export_tracks_with_report(
        project.clone(),
        Some(mixed_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen, TrackKind::Camera],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        mixed_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        mixed.video_methods,
        vec![
            (TrackKind::Screen, VideoTrackMethod::StreamCopy),
            (TrackKind::Camera, VideoTrackMethod::Reencode),
        ]
    );
    assert_clean_decode_no_warnings(&mixed_dir.join("Screen.mp4"));
    assert_clean_decode_no_warnings(&mixed_dir.join("Camera.mp4"));

    let cancel = Arc::new(AtomicBool::new(true));
    let cancelled_dir = dir.path().join("out-cancelled");
    let cancelled = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        cancelled_dir.clone(),
        cancel.clone(),
        |_| {},
    )
    .await;
    assert!(cancel.load(Ordering::Relaxed));
    assert_eq!(cancelled.unwrap_err(), TrackExportError::Cancelled);
    assert!(!cancelled_dir.join("Screen.mp4").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn hevc_hvc1_uncut_stream_copies_losslessly() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("hevc.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let encode = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30:duration=2",
            "-c:v",
            "libx265",
            "-tag:v",
            "hvc1",
            "-x265-params",
            "log-level=error:keyint=30:open-gop=0",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&display)
        .output()
        .unwrap();
    if !encode.status.success() {
        return;
    }

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "HEVC Stream Copy",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let out_dir = dir.path().join("exported");
    let report = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();

    assert_eq!(
        report.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let screen_out = out_dir.join("Screen.mp4");
    assert_eq!(ffprobe_stream_field(&screen_out, "codec_name"), "hevc");
    assert_eq!(
        ffprobe_stream_field(&screen_out, "codec_tag_string"),
        "hvc1"
    );
    assert_clean_decode_no_warnings(&screen_out);
    assert_monotonic_dts_and_valid_pts(&screen_out);
    assert_eq!(framemd5_lines(&display), framemd5_lines(&screen_out));
}

#[tokio::test(flavor = "multi_thread")]
async fn multi_segment_transitions_reordered_clips_and_missing_camera_work_correctly() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("multi.cap");
    let seg0 = project.join("content/segments/segment-0");
    let seg1 = project.join("content/segments/segment-1");
    fs::create_dir_all(&seg0).unwrap();
    fs::create_dir_all(&seg1).unwrap();

    let display0 = seg0.join("display.mp4");
    let camera0 = seg0.join("camera.mp4");
    let display1 = seg1.join("display.mp4");
    generate_h264(&display0, 320, 240, 30, 2, 0, 30);
    generate_h264(&camera0, 160, 120, 30, 2, 0, 30);
    generate_h264(&display1, 320, 240, 30, 2, 0, 30);

    let hashes0 = framemd5_hashes(&display0);
    let hashes1 = framemd5_hashes(&display1);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Multi-Segment",
            "segments": [
                {
                    "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 },
                    "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": 30, "start_time": 0.0 }
                },
                {
                    "display": { "path": "content/segments/segment-1/display.mp4", "fps": 30, "start_time": 0.0 }
                }
            ]
        }),
    );

    let concat_dir = dir.path().join("out-concat");
    let concat = export_tracks_with_report(
        project.clone(),
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen, TrackKind::Camera],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        concat_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        concat.video_methods,
        vec![
            (TrackKind::Screen, VideoTrackMethod::StreamCopy),
            (TrackKind::Camera, VideoTrackMethod::Reencode),
        ]
    );
    let mut expected_concat = hashes0.clone();
    expected_concat.extend_from_slice(&hashes1);
    assert_eq!(
        framemd5_hashes(&concat_dir.join("Screen.mp4")),
        expected_concat
    );
    assert_clean_decode_no_warnings(&concat_dir.join("Screen.mp4"));
    assert_clean_decode_no_warnings(&concat_dir.join("Camera.mp4"));
    assert!((ffprobe_format_duration(&concat_dir.join("Screen.mp4")) - 4.0).abs() < 0.05);
    assert!((ffprobe_format_duration(&concat_dir.join("Camera.mp4")) - 4.0).abs() < 0.1);

    let transition_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 2.0, "timescale": 1.0 },
                { "recordingSegment": 1, "start": 0.0, "end": 2.0, "timescale": 1.0 }
            ],
            "transitions": [
                { "segmentIndex": 1, "type": "cross-fade", "duration": 0.5 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let trans_dir = dir.path().join("out-transition");
    let trans = export_tracks_with_report(
        project.clone(),
        Some(transition_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        trans_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        trans.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let mut expected_trans = hashes0[0..45].to_vec();
    expected_trans.extend_from_slice(&hashes1);
    assert_eq!(
        framemd5_hashes(&trans_dir.join("Screen.mp4")),
        expected_trans
    );
    assert!((ffprobe_format_duration(&trans_dir.join("Screen.mp4")) - 3.5).abs() < 0.05);

    let reordered_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 1.0, "end": 2.0, "timescale": 1.0 },
                { "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();
    let reorder_dir = dir.path().join("out-reorder");
    let reorder = export_tracks_with_report(
        project.clone(),
        Some(reordered_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        reorder_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        reorder.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let mut expected_reorder = hashes0[30..60].to_vec();
    expected_reorder.extend_from_slice(&hashes0[0..30]);
    assert_eq!(
        framemd5_hashes(&reorder_dir.join("Screen.mp4")),
        expected_reorder
    );
    assert_monotonic_dts_and_valid_pts(&reorder_dir.join("Screen.mp4"));

    let tail_cfg: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 }
            ],
            "zoomSegments": [],
            "styleSegments": [{
                "start": 1.0,
                "end": 1.5,
                "enabled": true,
                "overrides": {}
            }]
        }
    }))
    .unwrap();
    let tail_dir = dir.path().join("out-tail");
    let tail = export_tracks_with_report(
        project,
        Some(tail_cfg),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        tail_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        tail.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&tail_dir.join("Screen.mp4"));
    assert!((ffprobe_format_duration(&tail_dir.join("Screen.mp4")) - 1.5).abs() < 0.1);
}

#[tokio::test(flavor = "multi_thread")]
async fn rotated_video_falls_back_to_reencode() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("rotated.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let raw = seg_dir.join("raw.mp4");
    generate_h264(&raw, 160, 120, 30, 1, 0, 30);
    let display = seg_dir.join("display.mp4");
    run_ffmpeg(
        &[
            "-display_rotation",
            "90",
            "-i",
            raw.to_str().unwrap(),
            "-c",
            "copy",
        ],
        &display,
    );
    fs::remove_file(&raw).unwrap();

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Rotated",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let out_dir = dir.path().join("exported");
    let report = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&out_dir.join("Screen.mp4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn open_gop_trimmed_start_falls_back_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("open-gop.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let encode = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30:duration=3",
            "-c:v",
            "libx265",
            "-tag:v",
            "hvc1",
            "-x265-params",
            "log-level=error:keyint=30:min-keyint=30:scenecut=0:open-gop=1:bframes=2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&display)
        .output()
        .unwrap();
    if !encode.status.success() {
        return;
    }

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "Open GOP",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                { "recordingSegment": 0, "start": 1.0, "end": 3.0, "timescale": 1.0 }
            ],
            "zoomSegments": []
        }
    }))
    .unwrap();

    let out_dir = dir.path().join("exported");
    let report = export_tracks_with_report(
        project,
        Some(config),
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_dir.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    assert_clean_decode_no_warnings(&out_dir.join("Screen.mp4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn fps_mismatch_falls_back_to_reencode_with_requested_rate_and_per_track_independence() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("fps-mismatch.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let camera = seg_dir.join("camera.mp4");
    generate_h264(&display, 160, 120, 30, 2, 0, 30);
    generate_h264(&camera, 160, 120, 60, 2, 0, 60);

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "FPS Mismatch",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 30, "start_time": 0.0 },
                "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": 60, "start_time": 0.0 }
            }]
        }),
    );

    let out_30 = dir.path().join("out-30");
    let report_30 = export_tracks_with_report(
        project.clone(),
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen, TrackKind::Camera],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_30.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_30.video_methods,
        vec![
            (TrackKind::Screen, VideoTrackMethod::StreamCopy),
            (TrackKind::Camera, VideoTrackMethod::Reencode),
        ]
    );
    assert_eq!(
        framemd5_lines(&display),
        framemd5_lines(&out_30.join("Screen.mp4"))
    );
    let cam_30 = out_30.join("Camera.mp4");
    assert_clean_decode_no_warnings(&cam_30);
    let cam_30_fps = ffprobe_avg_fps(&cam_30);
    assert!((cam_30_fps - 30.0).abs() < 0.5, "cam_30_fps={cam_30_fps}");
    let cam_30_frames = framemd5_hashes(&cam_30).len();
    assert!(
        (58..=62).contains(&cam_30_frames),
        "cam_30_frames={cam_30_frames}"
    );

    let out_60 = dir.path().join("out-60");
    let report_60 = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen, TrackKind::Camera],
            fps: 60,
            force_ffmpeg_decoder: true,
        },
        out_60.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_60.video_methods,
        vec![
            (TrackKind::Screen, VideoTrackMethod::Reencode),
            (TrackKind::Camera, VideoTrackMethod::StreamCopy),
        ]
    );
    assert_eq!(
        framemd5_lines(&camera),
        framemd5_lines(&out_60.join("Camera.mp4"))
    );
    let screen_60 = out_60.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_60);
    let screen_60_fps = ffprobe_avg_fps(&screen_60);
    assert!(
        (screen_60_fps - 60.0).abs() < 0.5,
        "screen_60_fps={screen_60_fps}"
    );
    let screen_60_frames = framemd5_hashes(&screen_60).len();
    assert!(
        (118..=122).contains(&screen_60_frames),
        "screen_60_frames={screen_60_frames}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn vfr_recording_stream_copies_at_nominal_fps_and_reencodes_at_different_fps() {
    ffmpeg::init().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("vfr-60.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let input = VideoInfo::from_raw_ffmpeg(ffmpeg::format::Pixel::NV12, 160, 120, 60);
    let mut mp4 = MP4File::init(
        "screen",
        display.clone(),
        false,
        |output| H264Encoder::builder(input).build(output),
        |_| None,
    )
    .unwrap();
    let mut timestamps = Vec::new();
    for i in 0..30u64 {
        timestamps.push(std::time::Duration::from_nanos(i * 1_000_000_000 / 60));
    }
    for i in 0..30u64 {
        timestamps.push(std::time::Duration::from_nanos(
            1_000_000_000 + i * 1_000_000_000 / 60,
        ));
    }
    timestamps.push(std::time::Duration::from_nanos(1_983_333_333));
    for (index, timestamp) in timestamps.into_iter().enumerate() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 160, 120);
        frame.data_mut(0).fill(32 + ((index * 3) % 180) as u8);
        frame.data_mut(1).fill(128);
        mp4.queue_video_frame(frame, timestamp).unwrap();
    }
    mp4.finish().unwrap().video_finish.unwrap();

    let src_avg_fps = ffprobe_avg_fps(&display);
    assert!(
        src_avg_fps < 35.0,
        "expected VFR average rate well below nominal 60fps, got {src_avg_fps}"
    );

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "VFR 60fps",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 60, "start_time": 0.0 }
            }]
        }),
    );

    let out_60 = dir.path().join("out-60");
    let report_60 = export_tracks_with_report(
        project.clone(),
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 60,
            force_ffmpeg_decoder: true,
        },
        out_60.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_60.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    let screen_60 = out_60.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_60);
    assert_eq!(framemd5_lines(&display), framemd5_lines(&screen_60));

    let out_30 = dir.path().join("out-30");
    let report_30 = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_30.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_30.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    let screen_30 = out_30.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_30);
    let screen_30_fps = ffprobe_avg_fps(&screen_30);
    assert!(
        (screen_30_fps - 30.0).abs() < 0.5,
        "screen_30_fps={screen_30_fps}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn fractional_ntsc_rate_stream_copies_within_tolerance_and_falls_back_on_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("ntsc.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    run_ffmpeg(
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x120:rate=30000/1001:duration=2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-bf",
            "0",
            "-g",
            "30",
            "-keyint_min",
            "30",
            "-sc_threshold",
            "0",
        ],
        &display,
    );
    let src_fps = ffprobe_avg_fps(&display);
    assert!(
        (src_fps - (30_000.0 / 1001.0)).abs() < 0.05,
        "src_fps={src_fps}"
    );

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "NTSC 29.97",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 0, "start_time": 0.0 }
            }]
        }),
    );

    let out_30 = dir.path().join("out-30");
    let report_30 = export_tracks_with_report(
        project.clone(),
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 30,
            force_ffmpeg_decoder: true,
        },
        out_30.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_30.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
    );
    assert_eq!(
        framemd5_lines(&display),
        framemd5_lines(&out_30.join("Screen.mp4"))
    );

    let out_24 = dir.path().join("out-24");
    let report_24 = export_tracks_with_report(
        project,
        None,
        TrackExportSettings {
            tracks: vec![TrackKind::Screen],
            fps: 24,
            force_ffmpeg_decoder: true,
        },
        out_24.clone(),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(
        report_24.video_methods,
        vec![(TrackKind::Screen, VideoTrackMethod::Reencode)]
    );
    let screen_24 = out_24.join("Screen.mp4");
    assert_clean_decode_no_warnings(&screen_24);
    let screen_24_fps = ffprobe_avg_fps(&screen_24);
    assert!(
        (screen_24_fps - 24.0).abs() < 0.5,
        "screen_24_fps={screen_24_fps}"
    );
}

fn median_ms(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

fn assert_packet_payloads_prefix_equal(source: &Path, output: &Path) -> usize {
    let read_payloads = |path: &Path| -> Vec<Vec<u8>> {
        let mut input = ffmpeg::format::input(path).unwrap();
        let index = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .unwrap()
            .index();
        input
            .packets()
            .filter_map(|(stream, packet)| {
                (stream.index() == index).then(|| packet.data().unwrap().to_vec())
            })
            .collect()
    };
    let src = read_payloads(source);
    let out = read_payloads(output);
    assert!(
        !out.is_empty() && out.len() <= src.len(),
        "unexpected packet count: out={} src={}",
        out.len(),
        src.len()
    );
    for (index, (a, b)) in src.iter().zip(out.iter()).enumerate() {
        assert_eq!(a, b, "packet payload mismatch at packet {index}");
    }
    out.len()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "release performance benchmark"]
async fn benchmark_tracks_stream_copy_vs_reencode() {
    use std::time::Instant;

    let rounds: usize = std::env::var("CAP_BENCH_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let duration_secs: u32 = std::env::var("CAP_BENCH_DURATION_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30);

    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("bench-4k-1080p.cap");
    let seg_dir = project.join("content/segments/segment-0");
    fs::create_dir_all(&seg_dir).unwrap();

    let display = seg_dir.join("display.mp4");
    let camera = seg_dir.join("camera.mp4");

    let encoder = if cfg!(target_os = "macos") {
        "h264_videotoolbox"
    } else {
        "libx264"
    };
    let screen_filter = format!("testsrc2=size=3840x2160:rate=60:duration={duration_secs}");
    let cam_filter = format!("testsrc2=size=1920x1080:rate=30:duration={duration_secs}");
    let mut screen_args = vec![
        "-f",
        "lavfi",
        "-i",
        &screen_filter,
        "-c:v",
        encoder,
        "-b:v",
        "25M",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "60",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-color_range",
        "tv",
    ];
    let mut cam_args = vec![
        "-f",
        "lavfi",
        "-i",
        &cam_filter,
        "-c:v",
        encoder,
        "-b:v",
        "8M",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "30",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-color_range",
        "tv",
    ];
    if encoder == "h264_videotoolbox" {
        screen_args.extend_from_slice(&["-allow_sw", "1"]);
        cam_args.extend_from_slice(&["-allow_sw", "1"]);
    }
    let gen_start = Instant::now();
    run_ffmpeg(&screen_args, &display);
    run_ffmpeg(&cam_args, &camera);
    let display_mb = fs::metadata(&display).unwrap().len() as f64 / (1024.0 * 1024.0);
    let camera_mb = fs::metadata(&camera).unwrap().len() as f64 / (1024.0 * 1024.0);
    println!(
        "Generated {duration_secs}s fixture in {:.2}s: Screen 4K60 ({display_mb:.1} MB) + Camera 1080p30 ({camera_mb:.1} MB)",
        gen_start.elapsed().as_secs_f64()
    );

    write_meta(
        &project,
        serde_json::json!({
            "pretty_name": "4K60 + 1080p30 Benchmark",
            "segments": [{
                "display": { "path": "content/segments/segment-0/display.mp4", "fps": 60, "start_time": 0.0 },
                "camera": { "path": "content/segments/segment-0/camera.mp4", "fps": 30, "start_time": 0.0 }
            }]
        }),
    );

    let mut reencode_ms = Vec::with_capacity(rounds);
    let mut stream_copy_ms = Vec::with_capacity(rounds);

    for round in 0..rounds {
        let copy_first = round % 2 == 1;
        let order = if copy_first {
            [true, false]
        } else {
            [false, true]
        };
        for is_copy in order {
            let out_dir = dir.path().join(format!(
                "out-{round}-{}",
                if is_copy { "copy" } else { "reencode" }
            ));
            let settings = TrackExportSettings {
                tracks: vec![TrackKind::Screen, TrackKind::Camera],
                fps: 60,
                force_ffmpeg_decoder: false,
            };
            let start = Instant::now();
            let report = if is_copy {
                export_tracks_with_report(
                    project.clone(),
                    None,
                    settings,
                    out_dir.clone(),
                    Arc::new(AtomicBool::new(false)),
                    |_| {},
                )
                .await
                .unwrap()
            } else {
                export_tracks_reencode_only(
                    project.clone(),
                    None,
                    settings,
                    out_dir.clone(),
                    Arc::new(AtomicBool::new(false)),
                    |_| {},
                )
                .await
                .unwrap()
            };
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if is_copy {
                assert_eq!(
                    report.video_methods,
                    vec![
                        (TrackKind::Screen, VideoTrackMethod::StreamCopy),
                        (TrackKind::Camera, VideoTrackMethod::Reencode),
                    ]
                );
                if round == 0 {
                    let screen_pkts =
                        assert_packet_payloads_prefix_equal(&display, &out_dir.join("Screen.mp4"));
                    assert_eq!(screen_pkts, (duration_secs * 60) as usize);
                    assert_clean_decode_no_warnings(&out_dir.join("Screen.mp4"));
                    assert_clean_decode_no_warnings(&out_dir.join("Camera.mp4"));
                    assert_faststart(&out_dir.join("Screen.mp4"));
                    println!(
                        "Verified bit-exact Screen packet payloads: Screen={screen_pkts} pkts"
                    );
                }
                stream_copy_ms.push(elapsed);
                println!("Round {} [stream-copy]: {elapsed:.2} ms", round + 1);
            } else {
                assert_eq!(
                    report.video_methods,
                    vec![
                        (TrackKind::Screen, VideoTrackMethod::Reencode),
                        (TrackKind::Camera, VideoTrackMethod::Reencode),
                    ]
                );
                reencode_ms.push(elapsed);
                println!("Round {} [re-encode]:   {elapsed:.2} ms", round + 1);
            }
            let _ = fs::remove_dir_all(&out_dir);
        }
    }

    let med_reencode = median_ms(reencode_ms.clone());
    let med_copy = median_ms(stream_copy_ms.clone());
    println!(
        "=== 4K60+1080p30 {duration_secs}s SUMMARY ===\n  re-encode rounds (ms): {reencode_ms:?}\n  stream-copy rounds (ms): {stream_copy_ms:?}\n  median re-encode: {med_reencode:.2} ms\n  median stream-copy: {med_copy:.2} ms\n  speedup: {:.1}x",
        med_reencode / med_copy
    );

    if let Ok(real_path) = std::env::var("CAP_BENCH_RECORDING") {
        let real_project = std::path::PathBuf::from(real_path);
        let mut real_reencode_ms = Vec::with_capacity(rounds);
        let mut real_copy_ms = Vec::with_capacity(rounds);
        for round in 0..rounds {
            let copy_first = round % 2 == 1;
            let order = if copy_first {
                [true, false]
            } else {
                [false, true]
            };
            for is_copy in order {
                let out_dir = dir.path().join(format!(
                    "real-{round}-{}",
                    if is_copy { "copy" } else { "reencode" }
                ));
                let settings = TrackExportSettings {
                    tracks: vec![TrackKind::Screen],
                    fps: 60,
                    force_ffmpeg_decoder: false,
                };
                let start = Instant::now();
                let report = if is_copy {
                    export_tracks_with_report(
                        real_project.clone(),
                        None,
                        settings,
                        out_dir.clone(),
                        Arc::new(AtomicBool::new(false)),
                        |_| {},
                    )
                    .await
                    .unwrap()
                } else {
                    export_tracks_reencode_only(
                        real_project.clone(),
                        None,
                        settings,
                        out_dir.clone(),
                        Arc::new(AtomicBool::new(false)),
                        |_| {},
                    )
                    .await
                    .unwrap()
                };
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if is_copy {
                    assert_eq!(
                        report.video_methods,
                        vec![(TrackKind::Screen, VideoTrackMethod::StreamCopy)]
                    );
                    if round == 0 {
                        let src = real_project.join("content/segments/segment-0/display.mp4");
                        let pkts =
                            assert_packet_payloads_prefix_equal(&src, &out_dir.join("Screen.mp4"));
                        assert_clean_decode_no_warnings(&out_dir.join("Screen.mp4"));
                        assert_faststart(&out_dir.join("Screen.mp4"));
                        let out_dur = ffprobe_format_duration(&out_dir.join("Screen.mp4"));
                        println!(
                            "Real recording verified bit-exact: {pkts} packets, duration={out_dur:.3}s"
                        );
                    }
                    real_copy_ms.push(elapsed);
                    println!("Real Round {} [stream-copy]: {elapsed:.2} ms", round + 1);
                } else {
                    real_reencode_ms.push(elapsed);
                    println!("Real Round {} [re-encode]:   {elapsed:.2} ms", round + 1);
                }
                let _ = fs::remove_dir_all(&out_dir);
            }
        }
        let med_re = median_ms(real_reencode_ms.clone());
        let med_cp = median_ms(real_copy_ms.clone());
        println!(
            "=== REAL RECORDING SUMMARY ===\n  re-encode rounds (ms): {real_reencode_ms:?}\n  stream-copy rounds (ms): {real_copy_ms:?}\n  median re-encode: {med_re:.2} ms\n  median stream-copy: {med_cp:.2} ms\n  speedup: {:.1}x",
            med_re / med_cp
        );
    }
}
