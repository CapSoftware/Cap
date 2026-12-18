use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::{ProjectConfiguration, XY};
use std::{fs, path::Path, process::Command};

fn create_project(path: &Path) {
    fs::create_dir_all(path).unwrap();
    let video = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=10:duration=1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-threads",
            "1",
        ])
        .arg(path.join("display.mp4"))
        .output()
        .unwrap();
    assert!(
        video.status.success(),
        "{}",
        String::from_utf8_lossy(&video.stderr)
    );
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "MP4 output path",
            "display": { "path": "display.mp4", "fps": 10 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn settings() -> Mp4ExportSettings {
    Mp4ExportSettings {
        fps: 10,
        resolution_base: XY::new(64, 64),
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    }
}

async fn export(project: &Path, output: &Path) -> Result<std::path::PathBuf, String> {
    let base = Box::pin(
        ExporterBase::builder(project.to_path_buf())
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.to_path_buf())
            .build(),
    )
    .await
    .unwrap();
    Box::pin(settings().export(base, |_| true)).await
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn mp4_export_returns_the_path_it_wrote() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);

    for requested in ["export.gif", "export.webm", "export"] {
        let written = export(&project, &directory.path().join(requested))
            .await
            .unwrap();
        assert_eq!(written, directory.path().join("export.mp4"), "{requested}");
        assert!(written.is_file(), "{requested}");
        assert!(!directory.path().join(requested).exists(), "{requested}");
        fs::remove_file(&written).unwrap();
    }
}

fn assert_rendered(output: &Path, total: u32) {
    let decoded = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(output)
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
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    let frames = String::from_utf8(decoded.stdout).unwrap();
    assert_eq!(
        frames.lines().filter(|line| !line.starts_with('#')).count(),
        total as usize
    );
}

fn export_reserved(project: &Path, output: &Path) {
    fs::write(output, b"").unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let base = Box::pin(
            ExporterBase::builder(project.to_owned())
                .with_config(ProjectConfiguration::default())
                .with_reserved_output(output.to_owned(), output.to_owned(), true)
                .build_for_mp4(Default::default()),
        )
        .await
        .unwrap();
        let total = base.total_frames(settings().fps);
        let (tx, rx) = std::sync::mpsc::channel();
        let path = Box::pin(settings().export_prepared(base, move |frame| tx.send(frame).is_ok()))
            .await
            .unwrap();
        assert_eq!(path, output);
        let frames = rx.try_iter().collect::<Vec<_>>();
        assert!(frames.ends_with(&(0..total).collect::<Vec<_>>()));
        assert_rendered(&path, total);
    });
}

#[test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
fn reserved_mp4_leaves_project_thumbnails_untouched() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let output = directory.path().join("reserved.mp4");
    let screenshots = project.join("screenshots");
    let thumbnail = screenshots.join("display.jpg");
    export_reserved(&project, &output);
    assert!(!screenshots.exists());

    let victim = directory.path().join("unrelated");
    fs::write(&victim, b"original").unwrap();
    fs::create_dir(&screenshots).unwrap();
    fs::hard_link(&victim, &thumbnail).unwrap();
    export_reserved(&project, &output);
    assert_eq!(fs::read(&victim).unwrap(), b"original");
    assert_eq!(fs::read(&thumbnail).unwrap(), b"original");
    fs::remove_file(&thumbnail).unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&victim, &thumbnail).unwrap();
        export_reserved(&project, &output);
        assert_eq!(fs::read_link(&thumbnail).unwrap(), victim);
        assert_eq!(fs::read(&victim).unwrap(), b"original");
        fs::remove_file(&thumbnail).unwrap();

        fs::remove_dir(&screenshots).unwrap();
        let outside = directory.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, &screenshots).unwrap();
        export_reserved(&project, &output);
        assert_eq!(fs::read_link(&screenshots).unwrap(), outside);
        assert!(!outside.join("display.jpg").exists());
        fs::remove_file(&screenshots).unwrap();
    }

    // Dropping each runtime drains the detached screenshot writer before checking its effects.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(export(&project, &directory.path().join("ordinary.mp4")))
        .unwrap();
    image::open(thumbnail).unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn mp4_progress_cancellation_wins_over_hardware_failure() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    for cancel in [true, false] {
        let output = directory.path().join(format!("export-{cancel}.mp4"));
        fs::write(&output, b"").unwrap();
        let mut base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(ProjectConfiguration::default())
                .with_reserved_output(output.clone(), output.clone(), false)
                .build_for_mp4(Default::default()),
        )
        .await
        .unwrap();
        assert!(!base.uses_streaming_audio());
        let total = base.total_frames(settings().fps);
        base.fail_video_encoder_at(1);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut cancel_once = cancel;
        let result = Box::pin(settings().export_prepared(base, move |frame| {
            tx.send(frame).unwrap();
            frame != 1 || !std::mem::take(&mut cancel_once)
        }))
        .await;
        let frames = rx.try_iter().collect::<Vec<_>>();
        if cancel {
            assert_eq!(result, Err("Export cancelled".into()));
            assert_eq!(frames, [0, 1]);
        } else {
            assert_eq!(result.unwrap(), output);
            assert_rendered(&output, total);
            assert_eq!(frames.iter().filter(|&&frame| frame == 0).count(), 2);
            assert!(frames.ends_with(&(0..total).collect::<Vec<_>>()));
        }
    }
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn mp4_cancellation_never_leaves_a_partial_or_replaces_a_previous_export() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let output = directory.path().join("export.mp4");

    for existing in [false, true] {
        if existing {
            fs::write(&output, b"previous").unwrap();
        }
        let base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(ProjectConfiguration::default())
                .with_output_path(output.clone())
                .build(),
        )
        .await
        .unwrap();
        let result = Box::pin(settings().export(base, |frame| frame < 2)).await;
        assert_eq!(result, Err("Export cancelled".into()));
        if existing {
            assert_eq!(fs::read(&output).unwrap(), b"previous");
        } else {
            assert!(!output.exists());
        }
        assert_eq!(
            fs::read_dir(directory.path()).unwrap().count(),
            1 + usize::from(existing)
        );
    }
    assert_eq!(export(&project, &output).await.unwrap(), output);
    assert_rendered(&output, 10);
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn trimmed_mp4_reloads_music_after_a_video_encoder_retry() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let tone = project.join("tone.wav");
    assert!(
        Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=20"])
            .arg(&tone)
            .status()
            .unwrap()
            .success()
    );
    fs::write(
        project.join("recording-meta.json"),
        r#"{"pretty_name":"Trim","display":{"path":"display.mp4","fps":10},"audio":{"path":"tone.wav"}}"#,
    )
    .unwrap();
    let mut config = ProjectConfiguration::default();
    config.audio.mute = true;
    config.timeline = Some(
        serde_json::from_value(serde_json::json!({
            "segments": [{"recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 1.0}],
            "zoomSegments": [],
            "audioSegments": [{"path": "tone.wav", "start": 0.5, "end": 1.0}]
        }))
        .unwrap(),
    );
    let output = directory.path().join("trim.mp4");
    let mut base = Box::pin(
        ExporterBase::builder(project)
            .with_config(config)
            .with_output_path(output.clone())
            .build_for_mp4(Default::default()),
    )
    .await
    .unwrap();
    assert!(base.uses_streaming_audio());
    base.fail_video_encoder_at(1);
    let (tx, rx) = std::sync::mpsc::channel();
    Box::pin(settings().export_prepared(base, move |frame| tx.send(frame).is_ok()))
        .await
        .unwrap();
    assert_eq!(rx.try_iter().filter(|&frame| frame == 0).count(), 2);
    assert_rendered(&output, 10);
    let audio = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(output)
        .args([
            "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "s16le", "-",
        ])
        .output()
        .unwrap();
    assert!(audio.status.success());
    let levels: Vec<_> = audio
        .stdout
        .chunks_exact(2)
        .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs())
        .collect();
    assert!(levels.len() >= 48_000);
    assert!(levels[..18_000].iter().all(|&level| level <= 8));
    assert!(levels[30_000..42_000].iter().any(|&level| level > 256));
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn mp4_does_not_replace_a_file_created_while_encoding() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let output = directory.path().join("export.mp4");
    let base = Box::pin(
        ExporterBase::builder(project)
            .with_config(ProjectConfiguration::default())
            .with_output_path(output.clone())
            .build(),
    )
    .await
    .unwrap();
    let destination = output.clone();
    let result = Box::pin(settings().export(base, move |frame| {
        if frame == 2 {
            fs::write(&destination, b"appeared").unwrap();
        }
        true
    }))
    .await;
    assert!(result.is_err());
    assert_eq!(fs::read(&output).unwrap(), b"appeared");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
}

fn add_microphone(project: &Path) {
    let audio = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
        .arg(project.join("mic.wav"))
        .output()
        .unwrap();
    assert!(
        audio.status.success(),
        "{}",
        String::from_utf8_lossy(&audio.stderr)
    );
    let metadata = project.join("recording-meta.json");
    let mut meta: serde_json::Value =
        serde_json::from_slice(&fs::read(&metadata).unwrap()).unwrap();
    meta["audio"] = serde_json::json!({"path": "mic.wav"});
    fs::write(metadata, serde_json::to_vec(&meta).unwrap()).unwrap();
}

fn decoded_audio_frames(output: &Path) -> String {
    let decoded = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-i"])
        .arg(output)
        .args(["-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "framemd5", "-"])
        .output()
        .unwrap();
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    let frames = String::from_utf8(decoded.stdout).unwrap();
    assert!(frames.lines().any(|line| !line.starts_with('#')));
    frames
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn recording_only_mp4_matches_full_audio_across_cuts_and_overwrites() {
    assert_streamed_mp4_audio(serde_json::json!([])).await;
}

#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn mixed_mp4_matches_full_audio_across_cuts_and_overwrites() {
    assert_streamed_mp4_audio(serde_json::json!([{
        "path": "mic.wav", "start": 0.13, "end": 0.79, "trimStart": 0.08,
        "volumeDb": -9.0, "fadeIn": 0.05, "fadeOut": 0.08
    }]))
    .await;
}

async fn assert_streamed_mp4_audio(audio_segments: serde_json::Value) {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    add_microphone(&project);
    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": {
            "segments": [
                {"recordingSegment": 0, "start": 0.003, "end": 0.297, "timescale": 1.0},
                {"recordingSegment": 0, "start": 0.328, "end": 0.613, "timescale": 1.0},
                {"recordingSegment": 0, "start": 0.716, "end": 0.989, "timescale": 1.0}
            ],
            "zoomSegments": [],
            "audioSegments": audio_segments
        }
    }))
    .unwrap();
    let settings = Mp4ExportSettings {
        fps: 29,
        ..settings()
    };
    let build = |path| {
        ExporterBase::builder(project.clone())
            .with_config(config.clone())
            .with_output_path(path)
    };
    let reference = Box::pin(build(directory.path().join("full.mp4")).build())
        .await
        .unwrap();
    let reference = Box::pin(settings.export(reference, |_| true))
        .await
        .unwrap();
    let expected = decoded_audio_frames(&reference);
    let output = directory.path().join("streamed.mp4");
    for _ in 0..2 {
        let base = Box::pin(build(output.clone()).build_for_mp4(Default::default()))
            .await
            .unwrap();
        assert!(base.uses_streaming_audio());
        Box::pin(settings.export_prepared(base, |_| true))
            .await
            .unwrap();
        assert_eq!(decoded_audio_frames(&output), expected);
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn turbo_fallback_keeps_the_previous_mp4_until_success() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    add_microphone(&project);
    let output = directory.path().join("previous.mp4");
    fs::write(&output, b"previous").unwrap();

    for strict in [true, false] {
        let mut base = Box::pin(
            ExporterBase::builder(project.clone())
                .with_config(ProjectConfiguration::default())
                .with_output_path(output.clone())
                .build_for_mp4(Default::default()),
        )
        .await
        .unwrap();
        assert!(base.uses_streaming_audio());
        let total = base.total_frames(settings().fps);
        base.fail_turbo_chunk(1);
        let destination = output.clone();
        let result = Box::pin(settings().export_prepared_turbo(
            base,
            cap_export::mp4::turbo::TurboOptions {
                chunks: Some(2),
                strict,
            },
            move |_| {
                assert_eq!(fs::read(&destination).unwrap(), b"previous");
                true
            },
        ))
        .await;
        if strict {
            assert_eq!(result, Err("Injected turbo chunk failure".into()));
            assert_eq!(fs::read(&output).unwrap(), b"previous");
        } else {
            assert_eq!(result.unwrap(), output);
            assert_rendered(&output, total);
            let audio = Command::new("ffmpeg")
                .args(["-v", "error", "-xerror", "-i"])
                .arg(&output)
                .args(["-map", "0:a:0", "-f", "s16le", "-"])
                .output()
                .unwrap();
            assert!(
                audio.status.success(),
                "{}",
                String::from_utf8_lossy(&audio.stderr)
            );
            assert!(
                audio.stdout.chunks_exact(2).any(|sample| {
                    i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > 256
                })
            );
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 2);
    }
}
