use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use cap_project::{
    AUDIO_ONLY_CANVAS_ENCODERS, AUDIO_ONLY_CANVAS_FPS, AUDIO_ONLY_CANVAS_HEIGHT,
    AUDIO_ONLY_CANVAS_WIDTH, AudioMeta, Cursors, MultipleSegment, MultipleSegments, Platform,
    RecordingMeta, RecordingMetaInner, StudioRecordingMeta, StudioRecordingStatus, VideoMeta,
};

const SEGMENT_DIR: &str = "content/segments/segment-0";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioProjectSources {
    pub microphone: Option<PathBuf>,
    pub system_audio: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum AudioProjectError {
    #[error("Choose at least one audio file")]
    NoSources,
    #[error("{} already exists", .0.display())]
    Exists(PathBuf),
    #[error("Could not read {}: {reason}", path.display())]
    Unreadable { path: PathBuf, reason: String },
    #[error("{0}")]
    Io(String),
    #[error("Could not write the project's placeholder video: {0}")]
    Placeholder(String),
}

/// Creates `project_path` as an audio-only Studio project from `sources` and
/// returns its metadata. The files are hard-linked when they share a volume
/// with the project and copied otherwise, so the project stays whole when the
/// originals are deleted. Nothing is left behind when a step fails.
pub fn create_audio_only_project(
    project_path: &Path,
    pretty_name: &str,
    sources: &AudioProjectSources,
) -> Result<RecordingMeta, AudioProjectError> {
    let _ = ffmpeg::init();
    let tracks = [
        (sources.microphone.as_deref(), "audio-input"),
        (sources.system_audio.as_deref(), "system_audio"),
    ];
    if tracks.iter().all(|(source, _)| source.is_none()) {
        return Err(AudioProjectError::NoSources);
    }
    let duration = tracks
        .iter()
        .filter_map(|(source, _)| *source)
        .map(audio_duration)
        .try_fold(Duration::ZERO, |longest, duration| {
            duration.map(|duration| longest.max(duration))
        })?;

    if let Some(parent) = project_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
    }
    // Claimed exclusively before cleanup is armed, so a failure here can only
    // ever remove a folder this call created.
    match std::fs::create_dir(project_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(AudioProjectError::Exists(project_path.to_path_buf()));
        }
        Err(error) => return Err(io(project_path, error)),
    }
    let mut cleanup = RemoveOnDrop(Some(project_path.to_path_buf()));
    let segment_dir = project_path.join(SEGMENT_DIR);
    std::fs::create_dir_all(&segment_dir).map_err(|error| io(&segment_dir, error))?;

    let mut audio = [None, None];
    for (slot, (source, stem)) in audio.iter_mut().zip(tracks) {
        let Some(source) = source else {
            continue;
        };
        let extension = source
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("m4a")
            .to_ascii_lowercase();
        let name = format!("{stem}.{extension}");
        link_or_copy(source, &segment_dir.join(&name))?;
        *slot = Some(AudioMeta {
            path: format!("{SEGMENT_DIR}/{name}").into(),
            start_time: Some(0.0),
            device_id: None,
            gap_summary: None,
            digital_silence_ms: None,
        });
    }
    let [mic, system_audio] = audio;

    write_placeholder(&segment_dir.join("display.mp4"), duration)?;

    let meta = RecordingMeta {
        platform: Some(Platform::default()),
        project_path: project_path.to_path_buf(),
        pretty_name: pretty_name.to_string(),
        sharing: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: vec![MultipleSegment {
                    display: VideoMeta {
                        path: format!("{SEGMENT_DIR}/display.mp4").into(),
                        fps: AUDIO_ONLY_CANVAS_FPS,
                        start_time: Some(0.0),
                        device_id: None,
                    },
                    camera: None,
                    mic,
                    system_audio,
                    cursor: None,
                    keyboard: None,
                    display_notch: None,
                    audio_only: false,
                    cursor_shape_version: None,
                }],
                cursors: Cursors::default(),
                status: Some(StudioRecordingStatus::Complete),
                cursor_shape_version: cap_project::CURSOR_SHAPE_VERSION,
                audio_only: true,
                blank: false,
            },
        })),
        upload: None,
    };
    cap_project::ProjectConfiguration::for_new_project()
        .write(project_path)
        .map_err(|error| io(project_path, error))?;
    meta.save_for_project()
        .map_err(|error| AudioProjectError::Io(format!("Could not save the project: {error:?}")))?;
    cleanup.0 = None;
    Ok(meta)
}

/// How long a blank project can run: its placeholder is two black frames,
/// so the length costs nothing on disk.
pub const BLANK_PROJECT_LENGTH: Duration = Duration::from_secs(10 * 60);
/// How long a new blank project's clip starts out; it can be dragged out to
/// [`BLANK_PROJECT_LENGTH`].
pub const BLANK_PROJECT_CLIP: Duration = Duration::from_secs(15);

/// Creates `project_path` as an empty Studio project: no recording, just an
/// animated background and a clip to lay music, keys, text and images over.
/// Nothing is left behind when a step fails.
pub fn create_blank_project(
    project_path: &Path,
    pretty_name: &str,
) -> Result<RecordingMeta, AudioProjectError> {
    let _ = ffmpeg::init();
    if let Some(parent) = project_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| io(parent, error))?;
    }
    match std::fs::create_dir(project_path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(AudioProjectError::Exists(project_path.to_path_buf()));
        }
        Err(error) => return Err(io(project_path, error)),
    }
    let mut cleanup = RemoveOnDrop(Some(project_path.to_path_buf()));
    let segment_dir = project_path.join(SEGMENT_DIR);
    std::fs::create_dir_all(&segment_dir).map_err(|error| io(&segment_dir, error))?;
    write_placeholder(&segment_dir.join("display.mp4"), BLANK_PROJECT_LENGTH)?;

    let meta = RecordingMeta {
        platform: Some(Platform::default()),
        project_path: project_path.to_path_buf(),
        pretty_name: pretty_name.to_string(),
        sharing: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: vec![MultipleSegment {
                    display: VideoMeta {
                        path: format!("{SEGMENT_DIR}/display.mp4").into(),
                        fps: AUDIO_ONLY_CANVAS_FPS,
                        start_time: Some(0.0),
                        device_id: None,
                    },
                    camera: None,
                    mic: None,
                    system_audio: None,
                    cursor: None,
                    keyboard: None,
                    display_notch: None,
                    audio_only: false,
                    cursor_shape_version: None,
                }],
                cursors: Cursors::default(),
                status: Some(StudioRecordingStatus::Complete),
                cursor_shape_version: cap_project::CURSOR_SHAPE_VERSION,
                audio_only: false,
                blank: true,
            },
        })),
        upload: None,
    };
    blank_project_config()
        .write(project_path)
        .map_err(|error| io(project_path, error))?;
    meta.save_for_project()
        .map_err(|error| AudioProjectError::Io(format!("Could not save the project: {error:?}")))?;
    cleanup.0 = None;
    Ok(meta)
}

/// A blank project starts on a moving background with one short clip, and
/// with keys ready to show as soon as one is added.
pub fn blank_project_config() -> cap_project::ProjectConfiguration {
    let mut config = cap_project::ProjectConfiguration::for_new_project();
    config.background.source = cap_project::BackgroundSource::AnimatedGradient {
        config: cap_project::AnimatedGradientConfig::default(),
    };
    config.timeline = serde_json::from_value(serde_json::json!({
        "segments": [{
            "recordingSegment": 0,
            "start": 0.0,
            "end": BLANK_PROJECT_CLIP.as_secs_f64(),
            "timescale": 1.0
        }],
        "zoomSegments": []
    }))
    .ok();
    let keyboard = config.keyboard.get_or_insert_with(Default::default);
    keyboard.settings.enabled = true;
    config
}

struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

fn io(path: &Path, error: std::io::Error) -> AudioProjectError {
    AudioProjectError::Io(format!("{}: {error}", path.display()))
}

fn audio_duration(path: &Path) -> Result<Duration, AudioProjectError> {
    let unreadable = |reason: String| AudioProjectError::Unreadable {
        path: path.to_path_buf(),
        reason,
    };
    let input = ffmpeg::format::input(&path).map_err(|error| unreadable(error.to_string()))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .ok_or_else(|| unreadable("it has no audio".into()))?;
    let stream_seconds =
        (stream.duration() > 0).then(|| stream.duration() as f64 * f64::from(stream.time_base()));
    let container_seconds = (input.duration() > 0)
        .then(|| input.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE));
    stream_seconds
        .or(container_seconds)
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .map(Duration::from_secs_f64)
        .ok_or_else(|| unreadable("its length is unknown".into()))
}

fn link_or_copy(source: &Path, destination: &Path) -> Result<(), AudioProjectError> {
    if std::fs::hard_link(source, destination).is_ok() {
        return Ok(());
    }
    std::fs::copy(source, destination)
        .map(|_| ())
        .map_err(|error| io(source, error))
}

fn write_placeholder(path: &Path, duration: Duration) -> Result<(), AudioProjectError> {
    cap_enc_ffmpeg::standin::write_black_standin(
        path,
        AUDIO_ONLY_CANVAS_WIDTH,
        AUDIO_ONLY_CANVAS_HEIGHT,
        AUDIO_ONLY_CANVAS_FPS,
        duration,
        AUDIO_ONLY_CANVAS_ENCODERS,
    )
    .map_err(AudioProjectError::Placeholder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_project_opens_on_a_moving_background_with_a_short_clip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Blank.cap");
        let meta = create_blank_project(&path, "Blank").unwrap();
        let studio = meta.studio_meta().unwrap();
        assert!(studio.is_blank() && studio.hides_display() && !studio.is_audio_only());
        let reread = RecordingMeta::load_for_project(&path).unwrap();
        assert!(reread.studio_meta().unwrap().is_blank());
        assert!(path.join(SEGMENT_DIR).join("display.mp4").exists());
        let config = cap_project::ProjectConfiguration::load(&path).unwrap();
        assert!(matches!(
            config.background.source,
            cap_project::BackgroundSource::AnimatedGradient { .. }
        ));
        let timeline = config.timeline.unwrap();
        assert_eq!(timeline.segments.len(), 1);
        assert_eq!(timeline.segments[0].end, BLANK_PROJECT_CLIP.as_secs_f64());
        assert!(config.keyboard.unwrap().settings.enabled);
        // A second project of the same name is refused, leaving the first.
        assert!(matches!(
            create_blank_project(&path, "Blank"),
            Err(AudioProjectError::Exists(_))
        ));
        assert!(path.join("recording-meta.json").exists());
    }

    #[test]
    fn a_project_needs_audio() {
        let dir = tempfile::tempdir().unwrap();
        let result = create_audio_only_project(
            &dir.path().join("x.cap"),
            "x",
            &AudioProjectSources::default(),
        );
        assert!(matches!(result, Err(AudioProjectError::NoSources)));
        assert!(!dir.path().join("x.cap").exists());
    }

    fn write_tone(path: &Path, seconds: f64) {
        write_tone_channels(path, seconds, 2);
    }

    fn write_tone_channels(path: &Path, seconds: f64, channels: u16) {
        let rate = 48_000u32;
        let frame_bytes = channels * 2;
        let frames = (seconds * f64::from(rate)) as u32;
        let data_bytes = frames * u32::from(frame_bytes);
        let mut bytes = Vec::with_capacity(44 + data_bytes as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * u32::from(frame_bytes)).to_le_bytes());
        bytes.extend_from_slice(&frame_bytes.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_bytes.to_le_bytes());
        for frame in 0..frames {
            let t = f64::from(frame) / f64::from(rate);
            let value = ((t * 440.0 * std::f64::consts::TAU).sin() * 12_000.0) as i16;
            for _ in 0..channels {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn media_seconds(path: &Path) -> f64 {
        let input = ffmpeg::format::input(&path).unwrap();
        input.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE)
    }

    #[test]
    fn a_project_from_audio_has_an_exact_length_placeholder() {
        let dir = tempfile::tempdir().unwrap();
        let tone = dir.path().join("mic.wav");
        write_tone(&tone, 3.2);
        let project = dir.path().join("Meeting.cap");
        let meta = create_audio_only_project(
            &project,
            "Meeting",
            &AudioProjectSources {
                microphone: Some(tone.clone()),
                system_audio: None,
            },
        )
        .unwrap();

        let studio = meta.studio_meta().unwrap();
        assert!(studio.is_audio_only());
        let reread = RecordingMeta::load_for_project(&project).unwrap();
        assert!(reread.studio_meta().unwrap().is_audio_only());
        assert_eq!(reread.pretty_name, "Meeting");
        let StudioRecordingMeta::MultipleSegments { inner } = studio else {
            panic!("multiple segments expected");
        };
        let segment = &inner.segments[0];
        assert!(segment.system_audio.is_none());
        assert!(
            project
                .join(segment.mic.as_ref().unwrap().path.as_str())
                .is_file()
        );
        let display = media_seconds(&project.join(segment.display.path.as_str()));
        assert!((display - 3.2).abs() < 0.05, "placeholder {display}");
        let recordings = cap_rendering::ProjectRecordingsMeta::new(&project, studio).unwrap();
        assert!((recordings.segments[0].display.duration - 3.2).abs() < 0.05);
        assert!(
            create_audio_only_project(
                &project,
                "Meeting",
                &AudioProjectSources {
                    microphone: Some(tone),
                    system_audio: None,
                },
            )
            .is_err()
        );
        assert!(project.join("recording-meta.json").is_file());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_saved_voiceover_alone_exports_at_its_timeline_position_past_the_video() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("Voiceover.cap");
        let meta = create_blank_project(&project, "Voiceover").unwrap();
        let recordings =
            cap_rendering::ProjectRecordingsMeta::new(&project, meta.studio_meta().unwrap())
                .unwrap();
        let mut config = cap_project::ProjectConfiguration::load(&project).unwrap();
        assert!(!crate::audio::has_audio(&recordings, &config));
        let audio = project.join("assets/audio");
        std::fs::create_dir_all(&audio).unwrap();
        write_tone_channels(&audio.join("voiceover.wav"), 1.0, 1);
        let timeline = config.timeline.as_mut().unwrap();
        timeline.segments[0].end = 0.5;
        timeline.audio_segments = serde_json::from_value(serde_json::json!([{
            "path": "assets/audio/voiceover.wav", "start": 0.25, "end": 1.25, "duration": 1.0
        }]))
        .unwrap();
        config.write(&project).unwrap();

        let output = dir.path().join("Voiceover.wav");
        crate::audio::export_audio(
            project.clone(),
            None,
            crate::audio::AudioExportFormat::Wav,
            output.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap();
        let wav = std::fs::read(&output).unwrap();
        let rate = u32::from_le_bytes(wav[24..28].try_into().unwrap()) as usize;
        let frames = &wav[44..];
        let bytes_per_second = rate * 4;
        assert_eq!(frames.len(), bytes_per_second * 5 / 4);
        assert!(frames[..bytes_per_second / 4].iter().all(|&byte| byte == 0));
        assert!(
            frames[bytes_per_second..]
                .chunks_exact(2)
                .any(|sample| { i16::from_le_bytes([sample[0], sample[1]]).unsigned_abs() > 1000 })
        );

        std::fs::remove_file(audio.join("voiceover.wav")).unwrap();
        let missing = crate::audio::export_audio(
            project,
            None,
            crate::audio::AudioExportFormat::Wav,
            output.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert!(missing.is_err());
        assert_eq!(std::fs::read(output).unwrap(), wav);

        let segment = &mut config.timeline.as_mut().unwrap().audio_segments[0];
        segment.enabled = false;
        assert!(!crate::audio::has_audio(&recordings, &config));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_from_audio_exports_mp3_and_wav_of_the_same_length() {
        let dir = tempfile::tempdir().unwrap();
        let mic = dir.path().join("mic.wav");
        let system = dir.path().join("system.wav");
        write_tone(&mic, 4.0);
        write_tone(&system, 3.0);
        let project = dir.path().join("Call.cap");
        create_audio_only_project(
            &project,
            "Call",
            &AudioProjectSources {
                microphone: Some(mic),
                system_audio: Some(system),
            },
        )
        .unwrap();

        for format in crate::audio::AudioExportFormat::ALL {
            let output = dir.path().join(format!("Call.{}", format.extension()));
            let written = crate::audio::export_audio(
                project.clone(),
                None,
                format,
                output.clone(),
                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(written, output);
            let seconds = media_seconds(&output);
            assert!((seconds - 4.0).abs() < 0.1, "{format:?} lasts {seconds}");
            let size = std::fs::metadata(&output).unwrap().len();
            let estimate = format.estimated_bytes(4.0);
            assert!(
                size.abs_diff(estimate) < estimate / 20 + 8_192,
                "{format:?} is {size} bytes, estimate {estimate}"
            );
            let leftovers = std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_name().to_string_lossy().contains(".partial."))
                .count();
            assert_eq!(leftovers, 0);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn oversized_separate_wav_is_rejected_before_rendering() {
        use crate::tracks::{TrackExportSettings, TrackKind, export_tracks};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let dir = tempfile::tempdir().unwrap();
        let mic = dir.path().join("tone.wav");
        write_tone(&mic, 1.0);
        let project = dir.path().join("test.cap");
        create_audio_only_project(
            &project,
            "test",
            &AudioProjectSources {
                microphone: Some(mic),
                system_audio: None,
            },
        )
        .unwrap();
        let clip =
            serde_json::json!({"recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 0.25});
        let config = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": vec![clip; 4000],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let result = export_tracks(
            project,
            Some(config),
            TrackExportSettings {
                tracks: vec![TrackKind::Microphone],
                fps: 30,
                force_ffmpeg_decoder: true,
            },
            dir.path().join("out"),
            cancel.clone(),
            |_| cancel.store(true, Ordering::Relaxed),
        )
        .await;
        assert_eq!(
            result.unwrap_err().to_string(),
            "This audio track is too long for a WAV file"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_oversized_separate_wav_reports_cancelled() {
        use crate::tracks::{TrackExportError, TrackExportSettings, TrackKind, export_tracks};
        use std::sync::{Arc, atomic::AtomicBool};

        let dir = tempfile::tempdir().unwrap();
        let mic = dir.path().join("tone.wav");
        write_tone(&mic, 1.0);
        let project = dir.path().join("test.cap");
        create_audio_only_project(
            &project,
            "test",
            &AudioProjectSources {
                microphone: Some(mic),
                system_audio: None,
            },
        )
        .unwrap();
        let clip =
            serde_json::json!({"recordingSegment": 0, "start": 0.0, "end": 1.0, "timescale": 0.25});
        let config = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": vec![clip; 4000],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let result = export_tracks(
            project,
            Some(config),
            TrackExportSettings {
                tracks: vec![TrackKind::Microphone],
                fps: 30,
                force_ffmpeg_decoder: true,
            },
            dir.path().join("out"),
            Arc::new(AtomicBool::new(true)),
            |_| {},
        )
        .await;
        assert!(matches!(result, Err(TrackExportError::Cancelled)));
    }

    #[test]
    fn a_folder_someone_else_holds_is_never_touched() {
        let dir = tempfile::tempdir().unwrap();
        let tone = dir.path().join("tone.wav");
        write_tone(&tone, 1.0);
        let project = dir.path().join("x.cap");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("theirs.txt"), b"keep").unwrap();
        let result = create_audio_only_project(
            &project,
            "x",
            &AudioProjectSources {
                microphone: Some(tone),
                system_audio: None,
            },
        );
        assert!(matches!(result, Err(AudioProjectError::Exists(_))));
        assert_eq!(std::fs::read(project.join("theirs.txt")).unwrap(), b"keep");
        assert_eq!(std::fs::read_dir(&project).unwrap().count(), 1);
    }

    #[test]
    fn an_unreadable_file_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let bogus = dir.path().join("bogus.wav");
        std::fs::write(&bogus, b"not audio").unwrap();
        let project = dir.path().join("x.cap");
        let result = create_audio_only_project(
            &project,
            "x",
            &AudioProjectSources {
                microphone: Some(bogus),
                system_audio: None,
            },
        );
        assert!(matches!(result, Err(AudioProjectError::Unreadable { .. })));
        assert!(!project.exists());
    }
}
