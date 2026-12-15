use cap_enc_ffmpeg::{
    fragmented_audio::FragmentedAudioFile,
    progressive_sink::{progressive_marker_path, progressive_part_path, read_ready_marker},
    remux::{
        get_media_duration, open_input_without_rate_analysis, probe_video_can_decode,
        probe_video_seek_points,
    },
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
use tempfile::TempDir;

struct SegmentSpec {
    frames: u32,
    audio_blocks: Option<usize>,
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
    for (position, byte) in luma.iter_mut().enumerate() {
        *byte = ((position as u32 / 23 + index * 11) % 251) as u8;
    }
    frame.data_mut(1).fill(128);
    frame
}

fn record_display(project: &Path, index: u32, frames: u32) {
    let display_dir = project.join(format!("content/segments/segment-{index}/display"));
    let mut encoder = SegmentedVideoEncoder::init_write_behind(
        display_dir,
        video_info(),
        SegmentedVideoEncoderConfig {
            segment_duration: Duration::from_secs(2),
            progressive_output: true,
            ..Default::default()
        },
        true,
    )
    .unwrap();
    for frame in 0..frames {
        encoder
            .queue_frame(
                video_frame(frame),
                Duration::from_nanos(u64::from(frame) * 33_333_333),
            )
            .unwrap();
    }
    encoder.finish().unwrap();
}

fn record_audio(project: &Path, index: u32, blocks: usize) {
    let segment_dir = project.join(format!("content/segments/segment-{index}"));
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

fn write_project_config(project: &Path, durations: &[f64]) {
    let mut config = ProjectConfiguration::for_new_project();
    config.timeline = Some(TimelineConfiguration {
        segments: durations
            .iter()
            .enumerate()
            .map(|(index, duration)| TimelineSegment {
                recording_clip: index as u32,
                start: 0.0,
                end: *duration,
                timescale: 1.0,
                name: None,
                speed_audio_mode: None,
                hide_cursor: None,
                voice_eq: None,
                volume: None,
            })
            .collect(),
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
    config.write(project).unwrap();
}

fn write_recording_meta(project: &Path, specs: &[SegmentSpec], status: StudioRecordingStatus) {
    let segments = specs
        .iter()
        .enumerate()
        .map(|(index, spec)| MultipleSegment {
            display: VideoMeta {
                path: RelativePathBuf::from(format!("content/segments/segment-{index}/display")),
                fps: 30,
                start_time: Some(0.0),
                device_id: None,
            },
            camera: None,
            mic: spec.audio_blocks.map(|_| AudioMeta {
                path: RelativePathBuf::from(format!(
                    "content/segments/segment-{index}/audio-input.m4a"
                )),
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
        })
        .collect();
    let meta = RecordingMeta {
        platform: None,
        project_path: project.to_path_buf(),
        pretty_name: "Progressive fixture".into(),
        sharing: None,
        upload: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments,
                cursors: Cursors::default(),
                status: Some(status),
                cursor_shape_version: 0,
                audio_only: false,
                blank: false,
            },
        })),
    };
    meta.save_for_project().unwrap();
}

fn build_project(specs: &[SegmentSpec]) -> TempDir {
    ffmpeg::init().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path();
    fs::create_dir_all(project.join("content/segments")).unwrap();
    let mut durations = Vec::new();
    for (index, spec) in specs.iter().enumerate() {
        record_display(project, index as u32, spec.frames);
        if let Some(blocks) = spec.audio_blocks {
            record_audio(project, index as u32, blocks);
        }
        durations.push(f64::from(spec.frames) / 30.0);
    }
    write_project_config(project, &durations);
    write_recording_meta(project, specs, StudioRecordingStatus::NeedsRemux);
    directory
}

fn display_path(project: &Path, index: usize) -> PathBuf {
    project.join(format!("content/segments/segment-{index}/display.mp4"))
}

fn segment_path(project: &Path, index: usize) -> PathBuf {
    project.join(format!("content/segments/segment-{index}"))
}

fn assert_audio_valid(path: &Path) {
    let input = open_input_without_rate_analysis(path).unwrap();
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .expect("audio stream");
    assert_eq!(stream.parameters().id(), ffmpeg::codec::Id::AAC);
    assert!(input.duration() > 0);
    assert!(get_media_duration(path).unwrap() > Duration::from_millis(500));
}

#[test]
fn progressive_recording_finalizes_in_place_without_rewriting_display() {
    let directory = build_project(&[SegmentSpec {
        frames: 90,
        audio_blocks: Some(80),
    }]);
    let project = directory.path();
    let display = display_path(project, 0);
    let audio = segment_path(project, 0).join("audio-input.m4a");
    let display_before = fs::read(&display).unwrap();
    assert!(read_ready_marker(&display).is_some());
    assert!(display_before.len() > 1000);

    let started = Instant::now();
    assert!(RecoveryManager::remux_if_needed(project).unwrap());
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "progressive finalize took {elapsed:?}"
    );
    assert_eq!(fs::read(&display).unwrap(), display_before);
    assert!(!segment_path(project, 0).join("display").exists());
    assert!(!progressive_marker_path(&display).exists());
    assert!(!progressive_part_path(&display).exists());
    assert!(probe_video_can_decode(&display).unwrap());
    probe_video_seek_points(&display, 8).unwrap();
    assert_audio_valid(&audio);
    assert!(
        !segment_path(project, 0)
            .read_dir()
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains("progressive"))
    );

    let meta = RecordingMeta::load_for_project(project).unwrap();
    let studio = meta.studio_meta().unwrap();
    assert!(matches!(studio.status(), StudioRecordingStatus::Complete));
    let StudioRecordingMeta::MultipleSegments { inner } = studio else {
        panic!("expected multiple segments");
    };
    assert_eq!(
        inner.segments[0].display.path.as_str(),
        "content/segments/segment-0/display.mp4"
    );
    assert_eq!(
        inner.segments[0].mic.as_ref().unwrap().path.as_str(),
        "content/segments/segment-0/audio-input.m4a"
    );
    let config = ProjectConfiguration::load(project).unwrap();
    let timeline = config.timeline.unwrap();
    assert!((timeline.segments[0].end - 3.0).abs() < 0.2);
    assert!(!RecoveryManager::remux_if_needed(project).unwrap());
}

#[test]
fn progressive_multi_segment_recording_finalizes_in_place() {
    let directory = build_project(&[
        SegmentSpec {
            frames: 60,
            audio_blocks: Some(60),
        },
        SegmentSpec {
            frames: 45,
            audio_blocks: Some(40),
        },
    ]);
    let project = directory.path();
    let first = fs::read(display_path(project, 0)).unwrap();
    let second = fs::read(display_path(project, 1)).unwrap();
    assert!(RecoveryManager::remux_if_needed(project).unwrap());
    assert_eq!(fs::read(display_path(project, 0)).unwrap(), first);
    assert_eq!(fs::read(display_path(project, 1)).unwrap(), second);
    assert!(probe_video_can_decode(&display_path(project, 0)).unwrap());
    assert!(probe_video_can_decode(&display_path(project, 1)).unwrap());
    assert_audio_valid(&segment_path(project, 0).join("audio-input.m4a"));
    assert_audio_valid(&segment_path(project, 1).join("audio-input.m4a"));
    for index in 0..2 {
        assert!(!segment_path(project, index).join("display").exists());
    }
    let meta = RecordingMeta::load_for_project(project).unwrap();
    assert!(matches!(
        meta.studio_meta().unwrap().status(),
        StudioRecordingStatus::Complete
    ));
}

#[test]
fn corrupt_progressive_display_falls_back_to_fragment_remux() {
    let directory = build_project(&[SegmentSpec {
        frames: 60,
        audio_blocks: Some(60),
    }]);
    let project = directory.path();
    let display = display_path(project, 0);
    fs::write(&display, b"truncated progressive output").unwrap();
    fs::write(progressive_part_path(&display), b"partial part").unwrap();
    assert!(RecoveryManager::remux_if_needed(project).unwrap());
    assert!(!progressive_part_path(&display).exists());
    assert!(!progressive_marker_path(&display).exists());
    assert!(probe_video_can_decode(&display).unwrap());
    probe_video_seek_points(&display, 8).unwrap();
    assert!(get_media_duration(&display).unwrap() > Duration::from_secs(1));
    assert_audio_valid(&segment_path(project, 0).join("audio-input.m4a"));
    assert!(!segment_path(project, 0).join("display").exists());
    let meta = RecordingMeta::load_for_project(project).unwrap();
    assert!(matches!(
        meta.studio_meta().unwrap().status(),
        StudioRecordingStatus::Complete
    ));
}

#[test]
fn missing_marker_or_mixed_segments_falls_back_for_every_segment() {
    let directory = build_project(&[
        SegmentSpec {
            frames: 45,
            audio_blocks: Some(30),
        },
        SegmentSpec {
            frames: 45,
            audio_blocks: Some(30),
        },
    ]);
    let project = directory.path();
    let second = display_path(project, 1);
    fs::remove_file(progressive_marker_path(&second)).unwrap();
    let first_before = fs::read(display_path(project, 0)).unwrap();
    assert!(RecoveryManager::remux_if_needed(project).unwrap());
    assert!(
        fs::read(display_path(project, 0)).unwrap() != first_before,
        "fallback finalization remuxes every segment from fragments"
    );
    for index in 0..2 {
        let display = display_path(project, index);
        assert!(probe_video_can_decode(&display).unwrap());
        assert_audio_valid(&segment_path(project, index).join("audio-input.m4a"));
        assert!(!segment_path(project, index).join("display").exists());
        assert!(!progressive_marker_path(&display).exists());
    }
}

#[test]
fn crash_during_recording_recovers_from_fragments_ignoring_partial_output() {
    let directory = build_project(&[SegmentSpec {
        frames: 75,
        audio_blocks: Some(50),
    }]);
    let project = directory.path();
    let display = display_path(project, 0);
    let marker = progressive_marker_path(&display);
    fs::remove_file(&marker).unwrap();
    fs::remove_file(&display).unwrap();
    fs::write(progressive_part_path(&display), vec![0u8; 4096]).unwrap();
    write_recording_meta(
        project,
        &[SegmentSpec {
            frames: 75,
            audio_blocks: Some(50),
        }],
        StudioRecordingStatus::InProgress,
    );
    let incomplete = RecoveryManager::inspect_recording(project).expect("incomplete recording");
    RecoveryManager::recover(&incomplete).expect("fragment recovery");
    assert!(!progressive_part_path(&display).exists());
    assert!(probe_video_can_decode(&display).unwrap());
    probe_video_seek_points(&display, 8).unwrap();
    assert_audio_valid(&segment_path(project, 0).join("audio-input.m4a"));
    let meta = RecordingMeta::load_for_project(project).unwrap();
    assert!(matches!(
        meta.studio_meta().unwrap().status(),
        StudioRecordingStatus::Complete
    ));
}

#[test]
fn non_progressive_needs_remux_project_keeps_using_the_existing_path() {
    let directory = build_project(&[SegmentSpec {
        frames: 45,
        audio_blocks: None,
    }]);
    let project = directory.path();
    let display = display_path(project, 0);
    fs::remove_file(progressive_marker_path(&display)).unwrap();
    fs::remove_file(&display).unwrap();
    assert!(RecoveryManager::remux_if_needed(project).unwrap());
    assert!(probe_video_can_decode(&display).unwrap());
    assert!(!segment_path(project, 0).join("display").exists());
}
