use cap_enc_ffmpeg::{
    fragmented_audio::FragmentedAudioFile,
    remux::{get_media_duration, probe_video_can_decode},
    segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig},
};
use cap_media_info::{AudioInfo, Pixel, VideoInfo};
use cap_project::{
    AudioMeta, Cursors, MultipleSegment, MultipleSegments, ProjectConfiguration, RecordingMeta,
    RecordingMetaInner, StudioRecordingMeta, StudioRecordingStatus, TimelineConfiguration,
    TimelineSegment, VideoMeta,
};
use cap_recording::recovery::RecoveryManager;
use ffmpeg::{
    ChannelLayout, Rational,
    format::{Sample, sample::Type},
};
use relative_path::RelativePathBuf;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Usage {
    wall_ms: f64,
    user_ms: f64,
    sys_ms: f64,
    in_bytes: u64,
    out_bytes: u64,
}

fn timeval_ms(tv: libc::timeval) -> f64 {
    tv.tv_sec as f64 * 1000.0 + tv.tv_usec as f64 / 1000.0
}

fn rusage() -> (f64, f64, u64, u64) {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe {
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
    }
    (
        timeval_ms(usage.ru_utime),
        timeval_ms(usage.ru_stime),
        usage.ru_inblock as u64 * 512,
        usage.ru_oublock as u64 * 512,
    )
}

fn measure(label: &str, run: impl FnOnce() -> anyhow::Result<bool>) -> anyhow::Result<Usage> {
    let (user0, sys0, in0, out0) = rusage();
    let started = Instant::now();
    let changed = run()?;
    let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    let (user1, sys1, in1, out1) = rusage();
    anyhow::ensure!(changed, "{label} did not finalize the recording");
    Ok(Usage {
        wall_ms,
        user_ms: user1 - user0,
        sys_ms: sys1 - sys0,
        in_bytes: in1.saturating_sub(in0),
        out_bytes: out1.saturating_sub(out0),
    })
}

fn video_info() -> VideoInfo {
    VideoInfo {
        pixel_format: Pixel::NV12,
        width: 320,
        height: 240,
        time_base: Rational(1, 1_000_000),
        frame_rate: Rational(30, 1),
    }
}

fn video_frame(index: u32) -> ffmpeg::frame::Video {
    let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 320, 240);
    let luma = frame.data_mut(0);
    let mut state = 0x9e37_79b9u32 ^ index.wrapping_mul(0x85eb_ca6b);
    for byte in luma.iter_mut() {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state >> 24) as u8;
    }
    let chroma = frame.data_mut(1);
    for (position, byte) in chroma.iter_mut().enumerate() {
        *byte = ((position as u32 / 31 + index * 7) % 251) as u8;
    }
    frame
}

fn record_audio(segment_dir: &Path, blocks: usize) {
    let encoder_path = segment_dir.join("audio-input.m4a");
    let mut encoder = FragmentedAudioFile::init(
        encoder_path,
        AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1),
    )
    .unwrap();
    for block in 0..blocks {
        let mut frame =
            ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), 1024, ChannelLayout::MONO);
        frame.set_rate(48_000);
        frame.set_pts(Some((block * 1024) as i64));
        for (index, value) in frame.data_mut(0)[..4096].chunks_exact_mut(4).enumerate() {
            let position = (block * 1024) as f32 + index as f32;
            let sample = (position * std::f32::consts::TAU * 440.0 / 48_000.0).sin() * 0.25;
            value.copy_from_slice(&sample.to_ne_bytes());
        }
        encoder
            .queue_frame(
                frame,
                Duration::from_secs_f64(block as f64 * 1024.0 / 48_000.0),
            )
            .unwrap();
    }
    encoder.finish().unwrap().unwrap();
}

fn build_fixture(
    root: &Path,
    seconds: u64,
    fps: u32,
    with_progressive: bool,
) -> anyhow::Result<f64> {
    ffmpeg::init()?;
    let segment_dir = root.join("content/segments/segment-0");
    let display_dir = segment_dir.join("display");
    fs::create_dir_all(&display_dir)?;
    let mut encoder = SegmentedVideoEncoder::init_write_behind(
        display_dir,
        VideoInfo {
            frame_rate: Rational(fps as i32, 1),
            ..video_info()
        },
        SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            progressive_output: with_progressive,
            ..Default::default()
        },
        true,
    )?;
    let frames = seconds * u64::from(fps);
    for frame in 0..frames {
        encoder.queue_frame(
            video_frame(frame as u32),
            Duration::from_nanos(frame * 1_000_000_000 / u64::from(fps)),
        )?;
    }
    let finish_started = Instant::now();
    encoder.finish()?;
    let encoder_finish_ms = finish_started.elapsed().as_secs_f64() * 1000.0;
    drop(encoder);
    record_audio(&segment_dir, (seconds * 48_000 / 1024) as usize);
    let mut config = ProjectConfiguration::for_new_project();
    config.timeline = Some(TimelineConfiguration {
        segments: vec![TimelineSegment {
            recording_clip: 0,
            start: 0.0,
            end: seconds as f64,
            timescale: 1.0,
            name: None,
            speed_audio_mode: None,
            hide_cursor: None,
            voice_eq: None,
            volume: None,
        }],
        transitions: Vec::new(),
        zoom_segments: Vec::new(),
        scene_segments: Vec::new(),
        style_segments: Vec::new(),
        image_segments: Vec::new(),
        shape_segments: Vec::new(),
        mask_segments: Vec::new(),
        text_segments: Vec::new(),
        caption_segments: Vec::new(),
        keyboard_segments: Vec::new(),
        audio_segments: Vec::new(),
        camera3d_segments: Vec::new(),
    });
    config.write(root)?;
    let meta = RecordingMeta {
        platform: None,
        project_path: root.to_path_buf(),
        pretty_name: "Progressive stop benchmark".into(),
        sharing: None,
        upload: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: vec![MultipleSegment {
                    display: VideoMeta {
                        path: RelativePathBuf::from("content/segments/segment-0/display"),
                        fps,
                        start_time: Some(0.0),
                        device_id: None,
                    },
                    camera: None,
                    mic: Some(AudioMeta {
                        path: RelativePathBuf::from("content/segments/segment-0/audio-input.m4a"),
                        start_time: Some(0.0),
                        device_id: None,
                        gap_summary: None,
                        digital_silence_ms: None,
                    }),
                    system_audio: None,
                    cursor: None,
                    keyboard: None,
                    display_notch: None,
                    audio_only: false,
                    cursor_shape_version: None,
                }],
                cursors: Cursors::default(),
                status: Some(StudioRecordingStatus::NeedsRemux),
                cursor_shape_version: 0,
                audio_only: false,
                blank: false,
            },
        })),
    };
    meta.save_for_project()?;
    Ok(encoder_finish_ms)
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn directory_bytes(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => directory_bytes(&entry.path()),
            _ => entry.metadata().map_or(0, |metadata| metadata.len()),
        })
        .sum()
}

fn main() -> anyhow::Result<()> {
    let mut seconds = 300u64;
    let mut fps = 30u32;
    let mut fixture_root: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seconds" => seconds = args.next().unwrap_or_default().parse()?,
            "--fps" => fps = args.next().unwrap_or_default().parse()?,
            "--keep" => {
                fixture_root = Some(
                    args.next()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| std::env::temp_dir().join("cap-progressive-bench")),
                );
            }
            other => anyhow::bail!("Unknown argument: {other}"),
        }
    }
    anyhow::ensure!(seconds > 0 && fps > 0, "seconds and fps must be positive");

    let keep_fixture = fixture_root.is_some();
    let workspace = match fixture_root {
        Some(root) => {
            if root.exists() {
                fs::remove_dir_all(&root)?;
            }
            fs::create_dir_all(&root)?;
            root
        }
        None => tempfile::tempdir()?.keep(),
    };
    let progressive_project = workspace.join("progressive");
    let old_project = workspace.join("old");
    let fixture_started = Instant::now();
    let encoder_finish_ms = build_fixture(&progressive_project, seconds, fps, true)?;
    let fixture_build_ms = fixture_started.elapsed().as_secs_f64() * 1000.0;

    copy_dir(&progressive_project, &old_project)?;
    let old_display = old_project.join("content/segments/segment-0/display.mp4");
    let old_marker = old_project.join("content/segments/segment-0/display.progressive.json");
    let _ = fs::remove_file(&old_display);
    let _ = fs::remove_file(old_marker);

    let fragment_dir = progressive_project.join("content/segments/segment-0/display");
    let fragment_bytes = directory_bytes(&fragment_dir);
    let audio_bytes =
        fs::metadata(progressive_project.join("content/segments/segment-0/audio-input.m4a"))?.len();
    let progressive_bytes =
        fs::metadata(progressive_project.join("content/segments/segment-0/display.mp4"))?.len();

    let old = measure("old finalization", || {
        Ok(RecoveryManager::remux_if_needed(&old_project)?)
    })?;
    let progressive = measure("progressive finalization", || {
        Ok(RecoveryManager::remux_if_needed(&progressive_project)?)
    })?;

    let old_output = old_project.join("content/segments/segment-0/display.mp4");
    let progressive_output = progressive_project.join("content/segments/segment-0/display.mp4");
    let old_duration = get_media_duration(&old_output).unwrap_or_default();
    let progressive_duration = get_media_duration(&progressive_output).unwrap_or_default();
    let old_decodes = probe_video_can_decode(&old_output).unwrap_or(false);
    let progressive_decodes = probe_video_can_decode(&progressive_output).unwrap_or(false);
    anyhow::ensure!(
        old_decodes && progressive_decodes,
        "both outputs must decode"
    );
    anyhow::ensure!(
        old_duration.abs_diff(progressive_duration) < Duration::from_millis(100),
        "durations differ: old={old_duration:?} progressive={progressive_duration:?}"
    );
    let old_output_bytes = fs::metadata(&old_output)?.len();
    let progressive_output_bytes = fs::metadata(&progressive_output)?.len();

    println!(
        "{}",
        serde_json::json!({
            "fixture": {
                "seconds": seconds,
                "fps": fps,
                "buildMs": fixture_build_ms,
                "fragmentBytes": fragment_bytes,
                "audioBytes": audio_bytes,
                "progressiveBytes": progressive_bytes,
                "encoderFinishMs": encoder_finish_ms,
            },
            "old": {
                "wallMs": old.wall_ms,
                "userMs": old.user_ms,
                "sysMs": old.sys_ms,
                "inBlockBytes": old.in_bytes,
                "outBlockBytes": old.out_bytes,
                "outputBytes": old_output_bytes,
                "durationSeconds": old_duration.as_secs_f64(),
            },
            "progressive": {
                "wallMs": progressive.wall_ms,
                "userMs": progressive.user_ms,
                "sysMs": progressive.sys_ms,
                "inBlockBytes": progressive.in_bytes,
                "outBlockBytes": progressive.out_bytes,
                "outputBytes": progressive_output_bytes,
                "durationSeconds": progressive_duration.as_secs_f64(),
                "totalStopMs": progressive.wall_ms + encoder_finish_ms,
            },
            "speedup": old.wall_ms / progressive.wall_ms.max(0.001),
            "totalStopSpeedup": old.wall_ms / (progressive.wall_ms + encoder_finish_ms).max(0.001),
            "outputEquivalence": {
                "bothDecode": old_decodes && progressive_decodes,
                "durationDeltaMs": (old_duration.as_secs_f64() - progressive_duration.as_secs_f64()).abs() * 1000.0,
            }
        })
    );
    if !keep_fixture {
        let _ = fs::remove_dir_all(&workspace);
    }
    Ok(())
}
