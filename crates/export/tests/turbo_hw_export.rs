use cap_editor::create_segments_without_audio;
#[cfg(target_os = "macos")]
use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings, turbo::TurboOptions},
};
use cap_project::{
    BackgroundBlurMode, GlideDirection, ProjectConfiguration, RecordingMeta, TimelineConfiguration,
    TimelineSegment, XY, ZoomMode, ZoomSegment,
};
use cap_rendering::{
    FrameWindows, Nv12RenderedFrame, ProjectRecordingsMeta, RenderSegment, RenderVideoConstants,
    render_video_to_channel_nv12,
};
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicBool;
use std::{fs, path::Path, process::Command, sync::Arc};

fn create_studio_project(path: &Path, width: u32, height: u32, fps: u32, duration_secs: u32) {
    fs::create_dir_all(path).unwrap();
    let display = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc2=size={width}x{height}:rate={fps}:duration={duration_secs}"),
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "1",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        display.status.success(),
        "{}",
        String::from_utf8_lossy(&display.stderr)
    );

    let camera = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("smptebars=size=320x240:rate={fps}:duration={duration_secs}"),
            "-vf",
            "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "1",
        ])
        .arg(path.join("camera.mp4"))
        .output()
        .unwrap();
    assert!(
        camera.status.success(),
        "{}",
        String::from_utf8_lossy(&camera.stderr)
    );

    let audio = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=440:duration={duration_secs}"),
        ])
        .arg(path.join("mic.wav"))
        .output()
        .unwrap();
    assert!(
        audio.status.success(),
        "{}",
        String::from_utf8_lossy(&audio.stderr)
    );

    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Turbo HW Export Test",
            "display": { "path": "display.mp4", "fps": fps },
            "camera": { "path": "camera.mp4", "fps": fps },
            "audio": { "path": "mic.wav" }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn nv12_bytes(frame: &Nv12RenderedFrame) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    if let Some(surface) = &frame.surface {
        return surface
            .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                let width = frame.width as usize;
                let height = frame.height as usize;
                let mut out = Vec::with_capacity(width * height * 3 / 2);
                for row in 0..height {
                    out.extend_from_slice(&y_plane[row * y_stride..row * y_stride + width]);
                }
                for row in 0..(height / 2) {
                    out.extend_from_slice(&uv_plane[row * uv_stride..row * uv_stride + width]);
                }
                out
            })
            .unwrap();
    }
    let width = frame.width as usize;
    let height = frame.height as usize;
    let y_stride = frame.y_stride as usize;
    let mut out = Vec::with_capacity(width * height * 3 / 2);
    for row in 0..height {
        out.extend_from_slice(&frame.data[row * y_stride..row * y_stride + width]);
    }
    let uv_offset = y_stride * height;
    for row in 0..(height / 2) {
        out.extend_from_slice(&frame.data[uv_offset + row * width..uv_offset + (row + 1) * width]);
    }
    out
}

fn framemd5(video: &Path) -> Vec<String> {
    let output = Command::new("ffmpeg")
        .args(["-v", "warning", "-xerror", "-i"])
        .arg(video)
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
        "ffmpeg decode warnings/errors: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "unexpected ffmpeg decode warnings: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn preroll_zero_with_camera_blur_off_matches_preroll_30_bit_exact() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    let (width, height, fps, duration_secs) = (320, 180, 60, 2);
    create_studio_project(&project, width, height, fps, duration_secs);

    let mut config = ProjectConfiguration::default();
    config.camera.hide = false;
    config.camera.background_blur.mode = BackgroundBlurMode::Off;
    config.timeline = Some(TimelineConfiguration {
        segments: vec![TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.0,
            end: duration_secs as f64,
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: None,
            voice_eq: None,
        }],
        transitions: vec![],
        zoom_segments: vec![ZoomSegment {
            start: 0.4,
            end: 1.6,
            amount: 1.5,
            mode: ZoomMode::Manual { x: 0.35, y: 0.4 },
            glide_direction: GlideDirection::None,
            glide_speed: 0.0,
            instant_animation: false,
            edge_snap_ratio: 0.0,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
        }],
        scene_segments: vec![],
        mask_segments: vec![],
        text_segments: vec![],
        caption_segments: vec![],
        keyboard_segments: vec![],
        audio_segments: vec![],
        style_segments: vec![],
        image_segments: vec![],
        shape_segments: vec![],
        camera3d_segments: vec![],
    });

    let recording_meta = RecordingMeta::load_for_project(&project).unwrap();
    let studio_meta = recording_meta.studio_meta().unwrap().clone();
    let recordings =
        Arc::new(ProjectRecordingsMeta::new(&recording_meta.project_path, &studio_meta).unwrap());
    let constants = Arc::new(
        RenderVideoConstants::new(
            &recordings.segments,
            recording_meta.clone(),
            studio_meta.clone(),
        )
        .await
        .unwrap(),
    );

    let render_window = |start: u32, end: u32| {
        let constants = constants.clone();
        let config = config.clone();
        let recording_meta = recording_meta.clone();
        let studio_meta = studio_meta.clone();
        let recordings = recordings.clone();
        async move {
            let segments = create_segments_without_audio(&recording_meta, &studio_meta, false)
                .await
                .unwrap();
            let render_segments = segments
                .iter()
                .map(|s| RenderSegment {
                    cursor: s.cursor.clone(),
                    hover_changes: s.hover_changes.clone(),
                    keyboard: s.keyboard.clone(),
                    decoders: s.decoders.clone(),
                    render_display: true,
                })
                .collect();
            let (tx, mut rx) = tokio::sync::mpsc::channel::<(Nv12RenderedFrame, u32)>(8);
            let collect = tokio::spawn(async move {
                let mut frames = Vec::new();
                while let Some((frame, _)) = rx.recv().await {
                    frames.push((frame.frame_number, nv12_bytes(&frame)));
                }
                frames
            });
            render_video_to_channel_nv12(
                &constants,
                &config,
                tx,
                &recording_meta,
                &studio_meta,
                render_segments,
                fps,
                XY::new(width, height),
                &recordings,
                Some(FrameWindows::new(std::iter::once(start..end).collect())),
                None,
                None,
            )
            .await
            .unwrap();
            collect.await.unwrap()
        }
    };

    let without_preroll = render_window(60, 120).await;
    let with_preroll_30 = render_window(30, 120)
        .await
        .into_iter()
        .filter(|(frame_number, _)| *frame_number >= 60)
        .collect::<Vec<_>>();
    assert_eq!(without_preroll.len(), 60);
    assert_eq!(with_preroll_30.len(), 60);
    assert_eq!(
        without_preroll, with_preroll_30,
        "rendered NV12 frames with preroll=0 must be byte-exact with preroll=30 when camera blur is off"
    );

    let encode_raw_md5 = |frames: &[(u32, Vec<u8>)], label: &str| {
        let raw_path = dir.path().join(format!("{label}.nv12"));
        let mp4_path = dir.path().join(format!("{label}.mp4"));
        let mut raw = Vec::new();
        for (_, bytes) in frames {
            raw.extend_from_slice(bytes);
        }
        fs::write(&raw_path, raw).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-y",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "nv12",
                "-s",
                &format!("{width}x{height}"),
                "-r",
                &fps.to_string(),
                "-i",
            ])
            .arg(&raw_path)
            .args([
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-threads", "1",
            ])
            .arg(&mp4_path)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        framemd5(&mp4_path)
    };

    assert_eq!(
        encode_raw_md5(&without_preroll, "preroll0"),
        encode_raw_md5(&with_preroll_30, "preroll30"),
        "framemd5 must be bit-exact between preroll=0 and preroll=30 with camera blur off"
    );
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn turbo_hw_videotoolbox_multichunk_export_and_optimize_filesize_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    let (width, height, fps, duration_secs) = (1280, 720, 60, 3);
    create_studio_project(&project, width, height, fps, duration_secs);

    let mut config = ProjectConfiguration::default();
    config.camera.hide = true;
    config.timeline = Some(TimelineConfiguration {
        segments: vec![TimelineSegment {
            recording_clip: 0,
            timescale: 1.0,
            start: 0.0,
            end: duration_secs as f64,
            name: None,
            speed_audio_mode: None,
            volume: None,
            hide_cursor: None,
            voice_eq: None,
        }],
        transitions: vec![],
        zoom_segments: vec![],
        scene_segments: vec![],
        mask_segments: vec![],
        text_segments: vec![],
        caption_segments: vec![],
        keyboard_segments: vec![],
        audio_segments: vec![],
        style_segments: vec![],
        image_segments: vec![],
        shape_segments: vec![],
        camera3d_segments: vec![],
    });

    let hw_output = dir.path().join("turbo-hw.mp4");
    let hw_base = Box::pin(
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_output_path(hw_output.clone())
            .build_for_mp4(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    let hw_settings = Mp4ExportSettings {
        fps,
        resolution_base: XY::new(width, height),
        compression: ExportCompression::Social,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let hw_path = Box::pin(hw_settings.export_prepared_turbo_with_hardware(
        hw_base,
        TurboOptions {
            chunks: Some(3),
            strict: true,
        },
        Some(true),
        |_| true,
    ))
    .await
    .unwrap();
    assert_eq!(hw_path, hw_output);

    let hw_frames = framemd5(&hw_path);
    assert_eq!(hw_frames.len(), (fps * duration_secs) as usize);

    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,profile,has_b_frames,color_space,color_transfer,color_primaries,color_range,nb_frames,duration",
            "-of",
            "default=nw=1",
        ])
        .arg(&hw_path)
        .output()
        .unwrap();
    assert!(probe.status.success());
    let stream_info = String::from_utf8(probe.stdout).unwrap();
    assert!(stream_info.contains("codec_name=h264"), "{stream_info}");
    assert!(stream_info.contains("profile=Main"), "{stream_info}");
    assert!(stream_info.contains("has_b_frames=0"), "{stream_info}");
    assert!(stream_info.contains("color_space=bt709"), "{stream_info}");
    assert!(
        stream_info.contains("color_transfer=bt709"),
        "{stream_info}"
    );
    assert!(
        stream_info.contains("color_primaries=bt709"),
        "{stream_info}"
    );
    assert!(stream_info.contains("color_range=tv"), "{stream_info}");
    assert!(stream_info.contains("nb_frames=180"), "{stream_info}");

    let packets = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_packets",
            "-show_entries",
            "packet=pts,dts,flags",
            "-of",
            "csv=p=0",
        ])
        .arg(&hw_path)
        .output()
        .unwrap();
    assert!(packets.status.success());
    let packet_lines = String::from_utf8(packets.stdout).unwrap();
    let mut prev_dts: Option<i64> = None;
    let mut count = 0usize;
    for (index, line) in packet_lines.lines().enumerate() {
        let mut fields = line.split(',');
        let pts: i64 = fields.next().unwrap().parse().unwrap();
        let dts: i64 = fields.next().unwrap().parse().unwrap();
        let flags = fields.next().unwrap();
        assert_eq!(pts, dts, "packet {index}: pts {pts} != dts {dts}");
        if let Some(prev) = prev_dts {
            assert!(
                dts > prev,
                "packet {index}: non-monotonic dts {dts} <= {prev}"
            );
        }
        prev_dts = Some(dts);
        if matches!(index, 0 | 60 | 120) {
            assert!(
                flags.starts_with('K'),
                "chunk seam packet {index} must be an IDR keyframe, got {flags}"
            );
        }
        count += 1;
    }
    assert_eq!(count, 180);

    let sw_output = dir.path().join("turbo-optimize-filesize.mp4");
    let sw_base = Box::pin(
        ExporterBase::builder(project)
            .with_config(config)
            .with_output_path(sw_output.clone())
            .build_for_mp4(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    let sw_settings = Mp4ExportSettings {
        optimize_filesize: true,
        ..hw_settings
    };
    let sw_path = Box::pin(sw_settings.export_prepared_turbo_with_hardware(
        sw_base,
        TurboOptions {
            chunks: Some(3),
            strict: true,
        },
        Some(true),
        |_| true,
    ))
    .await
    .unwrap();
    assert_eq!(sw_path, sw_output);
    assert_eq!(framemd5(&sw_path).len(), 180);

    let sw_probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,profile,nb_frames",
            "-of",
            "default=nw=1",
        ])
        .arg(&sw_path)
        .output()
        .unwrap();
    assert!(sw_probe.status.success());
    let sw_info = String::from_utf8(sw_probe.stdout).unwrap();
    assert!(sw_info.contains("codec_name=h264"), "{sw_info}");
    assert!(sw_info.contains("profile=High"), "{sw_info}");
    assert!(sw_info.contains("nb_frames=180"), "{sw_info}");
}
