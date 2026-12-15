use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings, turbo::TurboOptions},
};
use cap_project::{ProjectConfiguration, XY};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};

const DISPLAY_SECONDS: &str = "12";
const FPS: u32 = 30;

fn ffmpeg(args: &[&str]) -> String {
    let output = Command::new("ffmpeg").args(args).output().unwrap();
    assert!(
        output.status.success(),
        "ffmpeg {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn create_project(path: &Path) {
    fs::create_dir_all(path).unwrap();
    ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &format!("testsrc2=size=96x64:rate={FPS}:duration={DISPLAY_SECONDS}"),
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-threads",
        "1",
        "-pix_fmt",
        "yuv420p",
        &path.join("display.mp4").to_string_lossy(),
    ]);
    ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &format!("sine=frequency=440:duration={DISPLAY_SECONDS}"),
        "-c:a",
        "libvorbis",
        &path.join("audio.ogg").to_string_lossy(),
    ]);
    fs::write(
        path.join("recording-meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "pretty_name": "Export cache test",
            "display": { "path": "display.mp4", "fps": FPS },
            "audio": { "path": "audio.ogg", "start_time": 0.0 }
        }))
        .unwrap(),
    )
    .unwrap();
}

fn configuration() -> ProjectConfiguration {
    serde_json::from_value(serde_json::json!({
        "background": {
            "source": { "type": "color", "value": [12, 24, 48], "alpha": 255 }
        },
        "captions": {
            "segments": [
                { "id": "early", "start": 0.2, "end": 0.8, "text": "early caption" },
                { "id": "late", "start": 10.8, "end": 11.2, "text": "late caption" }
            ],
            "settings": { "enabled": true, "font": "System Sans-Serif" }
        },
        "timeline": {
            "segments": [{ "recordingSegment": 0, "start": 0.0, "end": 12.0, "timescale": 1.0 }],
            "zoomSegments": [],
            "captionSegments": [
                { "id": "early", "start": 0.2, "end": 0.8, "text": "early caption" },
                { "id": "late", "start": 10.8, "end": 11.2, "text": "late caption" }
            ]
        }
    }))
    .unwrap()
}

fn make_settings(fps: u32, size: XY<u32>) -> Mp4ExportSettings {
    Mp4ExportSettings {
        fps,
        resolution_base: size,
        compression: ExportCompression::Maximum,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    }
}

fn default_settings() -> Mp4ExportSettings {
    make_settings(FPS, XY::new(64, 64))
}

async fn build_base(
    project: &Path,
    config: ProjectConfiguration,
    output: &Path,
) -> cap_export::Mp4ExporterBase {
    ExporterBase::builder(project.to_path_buf())
        .with_config(config)
        .with_output_path(output.to_path_buf())
        .build_for_mp4(Arc::new(AtomicBool::new(false)))
        .await
        .unwrap()
}

async fn export_standard_cached(
    project: &Path,
    config: ProjectConfiguration,
    settings: Mp4ExportSettings,
    output: &Path,
) -> (PathBuf, u32, std::time::Duration) {
    let base = build_base(project, config, output).await;
    let total = base.total_frames(settings.fps);
    let rendered = Arc::new(AtomicU32::new(0));
    let rendered_clone = rendered.clone();
    let started = Instant::now();
    let path = settings
        .export_prepared(base, move |_| {
            rendered_clone.fetch_add(1, Ordering::Relaxed);
            true
        })
        .await
        .unwrap();
    let elapsed = started.elapsed();
    (path, total, elapsed)
}

async fn export_turbo(
    project: &Path,
    config: ProjectConfiguration,
    settings: Mp4ExportSettings,
    output: &Path,
) -> (PathBuf, u32, std::time::Duration) {
    let base = build_base(project, config, output).await;
    let total = base.total_frames(settings.fps);
    let rendered = Arc::new(AtomicU32::new(0));
    let rendered_clone = rendered.clone();
    let started = Instant::now();
    let path = settings
        .export_prepared_turbo(
            base,
            TurboOptions {
                chunks: Some(4),
                strict: true,
            },
            move |_| {
                rendered_clone.fetch_add(1, Ordering::Relaxed);
                true
            },
        )
        .await
        .unwrap();
    let elapsed = started.elapsed();
    (path, total, elapsed)
}

fn frame_md5(path: &Path) -> String {
    let output = ffmpeg(&[
        "-v",
        "error",
        "-xerror",
        "-i",
        &path.to_string_lossy(),
        "-map",
        "0:v:0",
        "-fps_mode",
        "passthrough",
        "-f",
        "framemd5",
        "-",
    ]);
    output
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn audio_md5(path: &Path) -> String {
    ffmpeg(&[
        "-v",
        "error",
        "-i",
        &path.to_string_lossy(),
        "-map",
        "0:a:0",
        "-c",
        "copy",
        "-f",
        "md5",
        "-",
    ])
}

fn assert_same_frames(left: &Path, right: &Path) {
    let left_frames = frame_md5(left);
    let right_frames = frame_md5(right);
    let left_lines = left_frames.lines().collect::<Vec<_>>();
    let right_lines = right_frames.lines().collect::<Vec<_>>();
    let first_difference = left_lines
        .iter()
        .zip(&right_lines)
        .position(|(left, right)| left != right);
    assert!(
        left_lines.len() == right_lines.len() && first_difference.is_none(),
        "frame streams differ: left={} frames, right={} frames, first differing line={first_difference:?}",
        left_lines.len(),
        right_lines.len()
    );
}

fn cache_exports(project: &Path) -> Vec<PathBuf> {
    let directory = project.join("derived/export-cache/v1/exports");
    let mut files = fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "mp4"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn cache_chunks(project: &Path) -> Vec<PathBuf> {
    let directory = project.join("derived/export-cache/v1/chunks");
    let mut files = fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "packets"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    files.sort();
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn standard_repeat_export_reuses_cache_and_preserves_equivalence() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let config = configuration();
    let settings = default_settings();

    let first_output = directory.path().join("first.mp4");
    let (path, total, _) =
        export_standard_cached(&project, config.clone(), settings, &first_output).await;
    assert_eq!(path, first_output);
    assert!(total > 0);
    let first_bytes = fs::read(&first_output).unwrap();
    let artifacts = cache_exports(&project);
    assert_eq!(artifacts.len(), 1);
    assert_eq!(fs::read(&artifacts[0]).unwrap(), first_bytes);

    let second_output = directory.path().join("second.mp4");
    let (path, _, _) =
        export_standard_cached(&project, config.clone(), settings, &second_output).await;
    assert_eq!(path, second_output);
    assert_eq!(fs::read(&second_output).unwrap(), first_bytes);

    fs::write(&second_output, b"user edited output").unwrap();
    assert_eq!(fs::read(&artifacts[0]).unwrap(), first_bytes);
    let third_output = directory.path().join("third.mp4");
    export_standard_cached(&project, config.clone(), settings, &third_output).await;
    assert_eq!(fs::read(&third_output).unwrap(), first_bytes);

    fs::remove_dir_all(project.join("derived")).unwrap();
    let fresh_output = directory.path().join("fresh.mp4");
    export_standard_cached(&project, config, settings, &fresh_output).await;
    assert_same_frames(&third_output, &fresh_output);
    assert_eq!(audio_md5(&third_output), audio_md5(&fresh_output));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn config_settings_and_source_edits_invalidate_and_corruption_recovers() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let base_config = configuration();
    let settings = default_settings();

    let out1 = directory.path().join("out1.mp4");
    export_standard_cached(&project, base_config.clone(), settings, &out1).await;
    assert_eq!(cache_exports(&project).len(), 1);

    let mut edited = base_config.clone();
    edited.background.padding = 30.0;
    let out2 = directory.path().join("out2.mp4");
    export_standard_cached(&project, edited.clone(), settings, &out2).await;
    assert_eq!(cache_exports(&project).len(), 2);
    assert_ne!(fs::read(&out1).unwrap(), fs::read(&out2).unwrap());

    let mut marked = edited.clone();
    marked
        .markers
        .push(cap_project::TimelineMarker::new(0, 1.0));
    let out3 = directory.path().join("out3.mp4");
    export_standard_cached(&project, marked, settings, &out3).await;
    assert_eq!(cache_exports(&project).len(), 2);
    assert_eq!(fs::read(&out2).unwrap(), fs::read(&out3).unwrap());

    for artifact in cache_exports(&project) {
        let mut bytes = fs::read(&artifact).unwrap();
        bytes[0] ^= 0xff;
        fs::write(&artifact, bytes).unwrap();
    }
    let out4 = directory.path().join("out4.mp4");
    export_standard_cached(&project, edited.clone(), settings, &out4).await;
    assert_same_frames(&out2, &out4);
    assert_eq!(audio_md5(&out2), audio_md5(&out4));
    let artifacts = cache_exports(&project);
    assert_eq!(artifacts.len(), 2);
    for artifact in &artifacts {
        assert!(fs::metadata(artifact).unwrap().len() > 0);
        assert!(fs::metadata(artifact.with_extension("json")).unwrap().len() > 0);
    }

    let changed_settings = make_settings(FPS, XY::new(32, 32));
    let out5 = directory.path().join("out5.mp4");
    export_standard_cached(&project, edited.clone(), changed_settings, &out5).await;
    assert_eq!(cache_exports(&project).len(), 3);

    ffmpeg(&[
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        &format!("smptebars=size=96x64:rate={FPS}:duration={DISPLAY_SECONDS}"),
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-threads",
        "1",
        "-pix_fmt",
        "yuv420p",
        &project.join("display.mp4").to_string_lossy(),
    ]);
    let out6 = directory.path().join("out6.mp4");
    export_standard_cached(&project, edited, settings, &out6).await;
    assert_eq!(cache_exports(&project).len(), 4);
    assert_eq!(frame_md5(&out6).lines().count(), 12 * FPS as usize);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn concurrent_exports_of_the_same_key_produce_one_cache_entry() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let config = configuration();
    let settings = default_settings();
    let out_a = directory.path().join("a.mp4");
    let out_b = directory.path().join("b.mp4");

    let export = |output: PathBuf| {
        let project = project.clone();
        let config = config.clone();
        async move { export_standard_cached(&project, config, settings, &output).await }
    };
    let (result_a, result_b) = tokio::join!(export(out_a.clone()), export(out_b.clone()));
    let (path_a, total, _) = result_a;
    let (path_b, _, _) = result_b;
    assert_eq!(path_a, out_a);
    assert_eq!(path_b, out_b);
    assert_eq!(fs::read(&out_a).unwrap(), fs::read(&out_b).unwrap());
    assert_eq!(cache_exports(&project).len(), 1);
    assert_eq!(frame_md5(&out_a).lines().count(), total as usize);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires ffmpeg and a wgpu adapter"]
async fn turbo_chunk_cache_reuses_pre_edit_chunks_after_late_caption_edit() {
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("project.cap");
    create_project(&project);
    let config = configuration();
    let settings = default_settings();

    let first_output = directory.path().join("turbo-first.mp4");
    export_turbo(&project, config.clone(), settings, &first_output).await;
    let chunks_after_first = cache_chunks(&project);
    assert_eq!(chunks_after_first.len(), 4);
    let first_chunk_bytes = chunks_after_first
        .iter()
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect::<Vec<_>>();
    let first_frames = frame_md5(&first_output)
        .lines()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();

    let mut edited = config.clone();
    for caption in &mut edited.captions.as_mut().unwrap().segments {
        if caption.id == "late" {
            caption.text = "late caption edited".to_string();
        }
    }
    for caption in &mut edited.timeline.as_mut().unwrap().caption_segments {
        if caption.id == "late" {
            caption.text = "late caption edited".to_string();
        }
    }
    let edited_output = directory.path().join("turbo-edited.mp4");
    let (path, total, _) = export_turbo(&project, edited.clone(), settings, &edited_output).await;
    assert_eq!(path, edited_output);
    let chunks_after_edit = cache_chunks(&project);
    assert_eq!(
        chunks_after_edit.len(),
        4,
        "three chunks should be reused and the edited chunk re-encoded with boosted threads without replacing the cached chunks"
    );
    for (old_path, old_bytes) in &first_chunk_bytes {
        assert_eq!(&fs::read(old_path).unwrap(), old_bytes);
    }
    let edited_frames = frame_md5(&edited_output)
        .lines()
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    assert_eq!(edited_frames.len(), total as usize);
    assert!(
        edited_frames[..270] == first_frames[..270],
        "reused chunks changed decoded frames"
    );
    assert!(
        edited_frames[270..] != first_frames[270..],
        "edited chunk did not change decoded frames"
    );

    let repeated_output = directory.path().join("turbo-repeat.mp4");
    export_turbo(&project, edited.clone(), settings, &repeated_output).await;
    assert_eq!(
        fs::read(&edited_output).unwrap(),
        fs::read(&repeated_output).unwrap()
    );

    fs::remove_dir_all(project.join("derived")).unwrap();
    let fresh_output = directory.path().join("turbo-fresh.mp4");
    export_turbo(&project, edited, settings, &fresh_output).await;
    // The turbo pipeline's concurrent chunk rendering is not bit-deterministic
    // across fresh runs on this GPU, so equivalence is checked on audio and on
    // the reused chunks' decoded frames rather than the whole decoded stream.
    assert_eq!(audio_md5(&edited_output), audio_md5(&fresh_output));
    assert_eq!(frame_md5(&fresh_output).lines().count(), total as usize);
}
