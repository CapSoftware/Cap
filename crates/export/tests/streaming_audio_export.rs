use cap_editor::ExportAudioRenderer;
use cap_export::{
    ExporterBase,
    mp4::{ExportCompression, Mp4ExportSettings},
};
use cap_project::{
    AudioMeta, AudioTrackSegment, MultipleSegment, MultipleSegments, ProjectConfiguration,
    RecordingMeta, StudioRecordingMeta, VideoMeta, XY,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use tempfile::TempDir;

fn run_ffmpeg(args: &[String], label: &str) {
    let output = Command::new("ffmpeg")
        .args(["-y"])
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("{label}: failed to run ffmpeg: {error}"));
    assert!(
        output.status.success(),
        "{label} ffmpeg failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn generate_segment_files(directory: &Path, secs: u32, mic_freq: u32, system_freq: u32) {
    fs::create_dir_all(directory).unwrap();
    run_ffmpeg(
        &[
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("testsrc=duration={secs}:size=320x240:rate=15"),
            "-an".into(),
            "-c:v".into(),
            "libx264".into(),
            "-preset".into(),
            "ultrafast".into(),
            "-crf".into(),
            "35".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            directory.join("display.mp4").to_string_lossy().into_owned(),
        ],
        "display",
    );
    run_ffmpeg(
        &[
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("sine=frequency={mic_freq}:sample_rate=48000:duration={secs}"),
            "-ac".into(),
            "1".into(),
            "-c:a".into(),
            "libvorbis".into(),
            "-q:a".into(),
            "4".into(),
            directory.join("mic.ogg").to_string_lossy().into_owned(),
        ],
        "mic",
    );
    run_ffmpeg(
        &[
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            format!("sine=frequency={system_freq}:sample_rate=48000:duration={secs}"),
            "-ac".into(),
            "2".into(),
            "-c:a".into(),
            "libvorbis".into(),
            "-q:a".into(),
            "4".into(),
            directory.join("system.ogg").to_string_lossy().into_owned(),
        ],
        "system",
    );
}

fn segment_files(directory: &Path) -> [PathBuf; 3] {
    [
        directory.join("display.mp4"),
        directory.join("mic.ogg"),
        directory.join("system.ogg"),
    ]
}

fn create_project(
    project_dir: &Path,
    secs: u32,
    timeline: &[(u32, f64, f64)],
    reuse: bool,
    corrupt_unused_mic: bool,
) {
    let start = Instant::now();
    let marker = project_dir.join(".streaming-bench-secs");
    let ready = reuse
        && fs::read_to_string(&marker).is_ok_and(|contents| contents.trim() == secs.to_string())
        && (0..3).all(|index| {
            segment_files(&project_dir.join(format!("content/segments/segment-{index}")))
                .iter()
                .all(|file| file.exists())
        });
    if !ready {
        for (index, (mic_freq, system_freq)) in
            [(440, 220), (660, 330), (880, 550)].iter().enumerate()
        {
            generate_segment_files(
                &project_dir.join(format!("content/segments/segment-{index}")),
                secs,
                *mic_freq,
                *system_freq,
            );
        }
        if corrupt_unused_mic {
            fs::write(
                project_dir.join("content/segments/segment-2/mic.ogg"),
                b"this is not an ogg file at all, just garbage bytes for corruption",
            )
            .unwrap();
        }
        fs::write(&marker, secs.to_string()).unwrap();
    }
    println!("fixture ready in {:?}", start.elapsed());
    let meta_segments = (0..3)
        .map(|index| {
            serde_json::json!({
                "display": {
                    "path": format!("content/segments/segment-{index}/display.mp4"),
                    "fps": 15
                },
                "mic": { "path": format!("content/segments/segment-{index}/mic.ogg") },
                "system_audio": { "path": format!("content/segments/segment-{index}/system.ogg") }
            })
        })
        .collect::<Vec<_>>();
    fs::write(
        project_dir.join("recording-meta.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "pretty_name": "Streaming audio bench",
            "segments": meta_segments
        }))
        .unwrap(),
    )
    .unwrap();
    let timeline_segments = timeline
        .iter()
        .map(|(clip, start, end)| {
            serde_json::json!({
                "recordingSegment": clip,
                "start": start,
                "end": end,
                "timescale": 1.0
            })
        })
        .collect::<Vec<_>>();
    let project_config = serde_json::json!({
        "background": {
            "source": { "type": "color", "value": [30, 30, 46] },
            "blur": 0.0,
            "padding": 0.0,
            "rounding": 0.0,
            "inset": 0,
            "shadow": 50.0
        },
        "camera": { "hide": true, "mirror": false, "position": {}, "rounding": 100.0, "shadow": 40.0, "size": 30.0 },
        "audio": { "mute": false },
        "cursor": { "hideWhenIdle": false, "size": 100, "type": "pointer", "tension": 170.0, "mass": 1.0, "friction": 18.0, "raw": false },
        "hotkeys": { "show": true },
        "timeline": {
            "segments": timeline_segments,
            "zoomSegments": []
        }
    });
    fs::write(
        project_dir.join("project-config.json"),
        serde_json::to_string_pretty(&project_config).unwrap(),
    )
    .unwrap();
}

fn studio_meta(segments: usize, audio: bool) -> StudioRecordingMeta {
    StudioRecordingMeta::MultipleSegments {
        inner: MultipleSegments {
            segments: (0..segments)
                .map(|_| MultipleSegment {
                    display: VideoMeta {
                        path: "display.mp4".into(),
                        fps: 15,
                        start_time: None,
                        device_id: None,
                    },
                    camera: None,
                    mic: audio.then(|| AudioMeta {
                        path: "mic.ogg".into(),
                        start_time: None,
                        device_id: None,
                        gap_summary: None,
                        digital_silence_ms: None,
                    }),
                    system_audio: audio.then(|| AudioMeta {
                        path: "system.ogg".into(),
                        start_time: None,
                        device_id: None,
                        gap_summary: None,
                        digital_silence_ms: None,
                    }),
                    cursor: None,
                    keyboard: None,
                    display_notch: None,
                    audio_only: false,
                    cursor_shape_version: None,
                })
                .collect(),
            cursors: Default::default(),
            status: None,
            cursor_shape_version: 0,
            audio_only: false,
            blank: false,
        },
    }
}

fn env_secs(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

async fn export_project(project_dir: &Path, output: &Path) -> Result<PathBuf, String> {
    let _ = fs::remove_file(output);
    let start = Instant::now();
    let base = ExporterBase::builder(project_dir.to_path_buf())
        .with_output_path(output.to_path_buf())
        .build()
        .await
        .map_err(|error| format!("build: {error}"))?;
    let total_frames = base.total_frames(15);
    println!("exporting {total_frames} frames");
    let settings = Mp4ExportSettings {
        fps: 15,
        resolution_base: XY::new(320, 240),
        compression: ExportCompression::Potato,
        custom_bpp: None,
        force_ffmpeg_decoder: false,
        optimize_filesize: false,
    };
    let output = settings
        .export(base, move |frame| {
            if frame % 1500 == 0 {
                println!("frame {frame}/{total_frames}");
            }
            true
        })
        .await
        .map_err(|error| format!("export: {error}"))?;
    println!("export elapsed {:?}", start.elapsed());
    Ok(output)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn export_three_segment_studio_project() {
    let secs = env_secs("CAP_STREAMING_BENCH_SEG_SECS", 200);
    let bench_dir = std::env::var("CAP_STREAMING_BENCH_DIR")
        .ok()
        .map(PathBuf::from);
    let (project_dir, _temp) = match &bench_dir {
        Some(dir) => {
            fs::create_dir_all(dir).unwrap();
            (dir.clone(), None)
        }
        None => {
            let temp = TempDir::new().unwrap();
            let dir = temp.path().join("project.cap");
            (dir, Some(temp))
        }
    };
    let timeline = [
        (0, 0.0, f64::from(secs)),
        (1, 0.0, f64::from(secs)),
        (2, 0.0, f64::from(secs)),
    ];
    create_project(&project_dir, secs, &timeline, bench_dir.is_some(), false);
    let recording = RecordingMeta::load_for_project(&project_dir).unwrap();
    let studio = recording.studio_meta().unwrap().clone();
    let config = ProjectConfiguration::load(&project_dir).unwrap();
    let eligible_main = ExportAudioRenderer::eligible(&config, &studio);
    let eligible_eight = ExportAudioRenderer::eligible(&config, &studio_meta(8, true));
    let eligible_zero = ExportAudioRenderer::eligible(&config, &studio_meta(3, false));
    println!(
        "ELIGIBLE_MAIN={eligible_main} ELIGIBLE_EIGHT_SEGMENTS={eligible_eight} ELIGIBLE_ZERO_SOURCES={eligible_zero}"
    );
    assert!(!eligible_zero);
    let mut slow = config.clone();
    slow.timeline.as_mut().unwrap().segments[0].timescale = 0.5;
    assert!(!ExportAudioRenderer::eligible(&slow, &studio));
    let mut with_audio_segment = config.clone();
    with_audio_segment
        .timeline
        .as_mut()
        .unwrap()
        .audio_segments
        .push(AudioTrackSegment {
            start: 0.0,
            end: 1.0,
            track: 0,
            path: "music.ogg".into(),
            name: None,
            enabled: true,
            trim_start: 0.0,
            volume_db: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            duration: Some(1.0),
        });
    assert!(!ExportAudioRenderer::eligible(&with_audio_segment, &studio));
    if std::env::var_os("CAP_EXPECT_STREAMING").is_some() {
        assert!(
            eligible_main,
            "expected three-segment project to be eligible"
        );
        assert!(
            eligible_eight,
            "expected eight-segment project to be eligible"
        );
    }
    let output = std::env::var("CAP_STREAMING_BENCH_OUTPUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| project_dir.join("exported.mp4"));
    let written = export_project(&project_dir, &output).await.unwrap();
    assert!(written.exists());
    assert!(fs::metadata(&written).unwrap().len() > 0);
    println!("OUTPUT={}", written.display());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn export_with_only_first_segment_in_timeline() {
    let secs = env_secs("CAP_STREAMING_SMALL_SECS", 6);
    let temp = TempDir::new().unwrap();
    let project_dir = temp.path().join("project.cap");
    create_project(&project_dir, secs, &[(0, 0.0, 4.0)], false, false);
    let written = export_project(&project_dir, &temp.path().join("exported.mp4")).await;
    match &written {
        Ok(path) => println!(
            "ONLY_FIRST_SEGMENT_OK output={} bytes={}",
            path.display(),
            fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        ),
        Err(error) => println!("ONLY_FIRST_SEGMENT_ERR {error}"),
    }
    assert!(written.is_ok(), "only-first-segment export failed");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn export_with_corrupt_unused_segment_mic_reports_outcome() {
    let secs = env_secs("CAP_STREAMING_SMALL_SECS", 6);
    let temp = TempDir::new().unwrap();
    let project_dir = temp.path().join("project.cap");
    create_project(&project_dir, secs, &[(0, 0.0, 4.0)], false, true);
    let written = export_project(&project_dir, &temp.path().join("exported.mp4")).await;
    match &written {
        Ok(path) => println!("CORRUPT_UNUSED_RESULT=ok output={}", path.display()),
        Err(error) => println!("CORRUPT_UNUSED_RESULT=err {error}"),
    }
}
