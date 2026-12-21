use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, atomic::AtomicBool},
};

use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::{BackgroundSource, CursorEvents, ProjectConfiguration, RecordingMeta, XY};
use cap_rendering::{
    DecodedFrame, DecodedSegmentFrames, FrameRenderer, ProjectRecordingsMeta, ProjectUniforms,
    RenderVideoConstants, RendererLayers, ZoomTransformTimeline,
};

fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn create_studio_project(path: &Path, size: &str, color_expr: &str) {
    fs::create_dir_all(path).unwrap();
    let status = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("{color_expr}=size={size}:rate=15:duration=1"),
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-preset",
            "ultrafast",
            "-threads",
            "1",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        status.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Shared Render Context Test",
            "display": { "path": "display.mp4", "fps": 15 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn write_wallpaper(path: &Path, seed: u8, width: u32, height: u32) {
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([
            ((x * 3) as u8).wrapping_add(seed),
            ((y * 5) as u8).wrapping_add(seed.wrapping_mul(2)),
            ((x ^ y) as u8).wrapping_add(seed.wrapping_mul(3)),
            255,
        ])
    });
    img.save(path).unwrap();
}

fn framemd5(video_path: &Path) -> Vec<String> {
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(video_path)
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
        .map(str::to_string)
        .collect()
}

fn project_with_wallpaper(wallpaper: &Path, blur: f64, text: Option<&str>) -> ProjectConfiguration {
    let mut config = ProjectConfiguration::default();
    config.background.source = BackgroundSource::Wallpaper {
        path: Some(wallpaper.to_string_lossy().into_owned()),
    };
    config.background.blur = blur;
    config.background.padding = 12.0;
    config.background.rounding = 10.0;
    config.background.shadow = 40.0;
    if let Some(content) = text {
        config.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{ "recordingClip": 0, "start": 0.0, "end": 1.0, "timescale": 1.0 }],
                "zoomSegments": [],
                "textSegments": [{ "start": 0.0, "end": 1.0, "content": content, "enabled": true }]
            }))
            .unwrap(),
        );
    }
    config
}

async fn warm_editor_preview(
    constants: &RenderVideoConstants,
    config: &ProjectConfiguration,
    preview_resolution: XY<u32>,
) {
    let project = Arc::new(config.clone());
    let cursor = CursorEvents::default();
    let mut zoom = ZoomTransformTimeline::new(
        &[],
        None,
        &cursor,
        project.screen_movement_spring,
        1.0,
        None,
    );
    zoom.ensure_precomputed_until(1.0 / 15.0);
    let screen = constants.options.screen_size;
    let pixels = vec![128u8; (screen.x * screen.y * 4) as usize];
    let segment_frames = DecodedSegmentFrames {
        screen_size: screen,
        screen_frame: Some(DecodedFrame::new(pixels, screen.x, screen.y)),
        camera_frame: None,
        segment_time: 0.0,
        recording_time: 0.0,
        segment_has_camera: false,
        display_placeholder: false,
    };
    let uniforms = ProjectUniforms::new(
        constants,
        &project,
        0,
        15,
        preview_resolution,
        &cursor,
        &segment_frames,
        1.0,
        &zoom,
    );
    let mut renderer = FrameRenderer::new(constants);
    let mut layers = RendererLayers::new_for_editor(
        &constants.device,
        &constants.queue,
        constants.is_software_adapter,
        &constants._adapter.get_info(),
    );
    let _ = renderer
        .render_immediate(segment_frames, uniforms, &cursor, true, &mut layers)
        .await
        .unwrap();
}

#[tokio::test]
async fn shared_render_context_matches_cold_export_bit_exact() {
    if !ffmpeg_available() {
        eprintln!("ffmpeg unavailable; skipping");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let project_a = dir.path().join("project_a.cap");
    let project_b = dir.path().join("project_b.cap");
    create_studio_project(&project_a, "320x180", "testsrc2");
    create_studio_project(&project_b, "160x90", "smptebars");

    let wp1 = dir.path().join("wp1.png");
    let wp2 = dir.path().join("wp2.png");
    write_wallpaper(&wp1, 15, 256, 144);
    write_wallpaper(&wp2, 120, 256, 144);

    let recording_meta = RecordingMeta::load_for_project(&project_a).unwrap();
    let studio_meta = recording_meta.studio_meta().unwrap().clone();
    let editor_recordings =
        Arc::new(ProjectRecordingsMeta::new(&recording_meta.project_path, &studio_meta).unwrap());
    let Ok(editor_constants) = RenderVideoConstants::new(
        &editor_recordings.segments,
        recording_meta.clone(),
        studio_meta.clone(),
    )
    .await
    else {
        eprintln!("no wgpu adapter; skipping");
        return;
    };
    let editor_constants = Arc::new(editor_constants);

    let config_wp1 = project_with_wallpaper(&wp1, 12.0, Some("Warm Reuse"));
    warm_editor_preview(&editor_constants, &config_wp1, XY::new(320, 180)).await;

    let compare_frames = |path: PathBuf,
                          config: ProjectConfiguration,
                          resolution: XY<u32>,
                          constants: Arc<RenderVideoConstants>,
                          recordings: Arc<ProjectRecordingsMeta>| async move {
        let cold_base = Box::pin(
            ExporterBase::builder(path.clone())
                .with_config(config.clone())
                .keep_playback_audio()
                .build_video_only(),
        )
        .await
        .unwrap();
        let warm_base = Box::pin(
            ExporterBase::builder(path)
                .with_config(config)
                .keep_playback_audio()
                .with_shared_render_context(constants, recordings)
                .build_video_only(),
        )
        .await
        .unwrap();

        let frames = [0, 3, 7, 14];
        let cold_frames = Box::pin(cold_base.render_timeline_frames(&frames, 15, resolution))
            .await
            .unwrap();
        let warm_frames = Box::pin(warm_base.render_timeline_frames(&frames, 15, resolution))
            .await
            .unwrap();

        assert_eq!(warm_frames.len(), cold_frames.len());
        for (warm, cold) in warm_frames.iter().zip(&cold_frames) {
            assert_eq!(warm.width, cold.width);
            assert_eq!(warm.height, cold.height);
            assert_eq!(warm.padded_bytes_per_row, cold.padded_bytes_per_row);
            assert_eq!(warm.data.as_slice(), cold.data.as_slice());
        }
    };

    Box::pin(compare_frames(
        project_a.clone(),
        config_wp1.clone(),
        XY::new(640, 360),
        Arc::clone(&editor_constants),
        Arc::clone(&editor_recordings),
    ))
    .await;
    Box::pin(compare_frames(
        project_a.clone(),
        config_wp1.clone(),
        XY::new(960, 540),
        Arc::clone(&editor_constants),
        Arc::clone(&editor_recordings),
    ))
    .await;

    let config_wp2 = project_with_wallpaper(&wp2, 0.0, Some("Different BG"));
    Box::pin(compare_frames(
        project_a.clone(),
        config_wp2.clone(),
        XY::new(640, 360),
        Arc::clone(&editor_constants),
        Arc::clone(&editor_recordings),
    ))
    .await;

    write_wallpaper(&wp2, 210, 192, 108);
    Box::pin(compare_frames(
        project_a.clone(),
        config_wp2,
        XY::new(640, 360),
        Arc::clone(&editor_constants),
        Arc::clone(&editor_recordings),
    ))
    .await;

    Box::pin(compare_frames(
        project_b.clone(),
        config_wp1.clone(),
        XY::new(480, 270),
        Arc::clone(&editor_constants),
        Arc::clone(&editor_recordings),
    ))
    .await;

    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(640, 360),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let cold_mp4 = dir.path().join("cold.mp4");
    let warm_mp4 = dir.path().join("warm.mp4");

    let cold_base = Box::pin(
        ExporterBase::builder(project_a.clone())
            .with_config(config_wp1.clone())
            .with_output_path(cold_mp4.clone())
            .keep_playback_audio()
            .build_for_mp4(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    Box::pin(settings.export_prepared(cold_base, |_| true))
        .await
        .unwrap();

    let warm_base = Box::pin(
        ExporterBase::builder(project_a)
            .with_config(config_wp1)
            .with_output_path(warm_mp4.clone())
            .keep_playback_audio()
            .with_shared_render_context(
                Arc::clone(&editor_constants),
                Arc::clone(&editor_recordings),
            )
            .build_for_mp4(Arc::new(AtomicBool::new(false))),
    )
    .await
    .unwrap();
    Box::pin(settings.export_prepared(warm_base, |_| true))
        .await
        .unwrap();

    let cold_hashes = framemd5(&cold_mp4);
    let warm_hashes = framemd5(&warm_mp4);
    assert_eq!(cold_hashes.len(), 15);
    assert_eq!(warm_hashes, cold_hashes);

    assert_eq!(editor_constants.options.screen_size, XY::new(320, 180));
    assert!(editor_constants.audio_levels().is_none());
}

#[tokio::test]
async fn destroyed_shared_device_falls_back_cleanly_to_fresh_device() {
    if !ffmpeg_available() {
        eprintln!("ffmpeg unavailable; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project.cap");
    create_studio_project(&project, "160x90", "testsrc2");

    let recording_meta = RecordingMeta::load_for_project(&project).unwrap();
    let studio_meta = recording_meta.studio_meta().unwrap().clone();
    let recordings =
        Arc::new(ProjectRecordingsMeta::new(&recording_meta.project_path, &studio_meta).unwrap());
    let Ok(constants) =
        RenderVideoConstants::new(&recordings.segments, recording_meta, studio_meta).await
    else {
        eprintln!("no wgpu adapter; skipping");
        return;
    };
    let constants = Arc::new(constants);
    constants.device.destroy();

    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(ProjectConfiguration::default())
            .keep_playback_audio()
            .with_shared_render_context(constants, recordings)
            .build_video_only(),
    )
    .await
    .unwrap();
    let frames = Box::pin(base.render_timeline_frames(&[0], 15, XY::new(320, 180)))
        .await
        .unwrap();
    assert_eq!(frames.len(), 1);
    assert_eq!((frames[0].width, frames[0].height), (320, 180));
}
