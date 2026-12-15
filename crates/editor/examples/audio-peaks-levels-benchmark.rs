use cap_audio::{AudioData, waveform_peaks};
use cap_editor::compute_audio_levels;
use cap_project::{
    AudioMeta, MultipleSegment, MultipleSegments, RecordingMeta, RecordingMetaInner,
    StudioRecordingMeta, StudioRecordingStatus, VideoMeta,
};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::Instant,
};

fn legacy_levels(
    recording: &RecordingMeta,
    meta: &StudioRecordingMeta,
) -> Result<Vec<Vec<f32>>, String> {
    let StudioRecordingMeta::MultipleSegments { inner } = meta else {
        return Ok(Vec::new());
    };
    let mut peaks = Vec::new();
    for segment in &inner.segments {
        let audio = segment.mic.as_ref().unwrap();
        let path = recording.path(&audio.path);
        let chunk_frames = AudioData::SAMPLE_RATE as usize * 60;
        let mut start = 0usize;
        let mut track = Vec::new();
        loop {
            let chunk =
                AudioData::from_file_range_with_resampler(&path, start, start + chunk_frames)
                    .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
            let frames = chunk.sample_count();
            if frames == 0 {
                break;
            }
            track.extend(waveform_peaks([chunk.samples()], chunk.channels()));
            start += chunk_frames;
        }
        peaks.push(track);
    }
    Ok(peaks)
}

fn recording_for(path: &Path, dual: bool) -> Result<(RecordingMeta, StudioRecordingMeta), String> {
    let parent = path
        .parent()
        .ok_or_else(|| "audio path has no parent directory".to_string())?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "audio path has no UTF-8 file name".to_string())?;
    let meta = StudioRecordingMeta::MultipleSegments {
        inner: MultipleSegments {
            segments: vec![MultipleSegment {
                display: VideoMeta {
                    path: "unused.mp4".into(),
                    fps: 30,
                    start_time: None,
                    device_id: None,
                },
                camera: None,
                mic: Some(AudioMeta {
                    path: file_name.into(),
                    start_time: None,
                    device_id: None,
                    gap_summary: None,
                    digital_silence_ms: None,
                }),
                system_audio: dual.then(|| AudioMeta {
                    path: file_name.into(),
                    start_time: None,
                    device_id: None,
                    gap_summary: None,
                    digital_silence_ms: None,
                }),
                cursor: None,
                keyboard: None,
                display_notch: None,
                audio_only: true,
                cursor_shape_version: None,
            }],
            cursors: Default::default(),
            status: Some(StudioRecordingStatus::Complete),
            cursor_shape_version: 0,
            audio_only: true,
            blank: false,
        },
    };
    let recording = RecordingMeta {
        platform: None,
        project_path: PathBuf::from(parent),
        pretty_name: "Audio peaks levels benchmark".into(),
        sharing: None,
        inner: RecordingMetaInner::Studio(Box::new(meta.clone())),
        upload: None,
    };
    Ok((recording, meta))
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let path = match arguments.next() {
        Some(path) => PathBuf::from(path),
        None => {
            eprintln!("usage: audio-peaks-levels-benchmark <audio-path> [--dual]");
            std::process::exit(2);
        }
    };
    let dual = arguments.next().as_deref() == Some("--dual");
    if let Err(error) = run(&path, dual) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run(path: &Path, dual: bool) -> Result<(), String> {
    let (recording, meta) = recording_for(path, dual)?;
    let cancel = AtomicBool::new(false);
    let sidecar = cap_audio::peaks_sidecar_path(path);
    let _ = std::fs::remove_file(&sidecar);
    let legacy_started = Instant::now();
    let legacy = legacy_levels(&recording, &meta)?;
    let legacy_ms = legacy_started.elapsed().as_secs_f64() * 1000.0;
    let _ = std::fs::remove_file(&sidecar);
    while sidecar.exists() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let cold_started = Instant::now();
    let cold = compute_audio_levels(&recording, &meta, &cancel)?;
    let cold_ms = cold_started.elapsed().as_secs_f64() * 1000.0;
    if cold.clips.len() != legacy.len() {
        return Err("levels clip count differs".into());
    }
    let mut warm_ms = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        let warm = compute_audio_levels(&recording, &meta, &cancel)?;
        warm_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        if warm != cold {
            return Err("warm levels differ from cold levels".into());
        }
    }
    warm_ms.sort_by(f64::total_cmp);
    println!(
        "{}",
        serde_json::json!({
            "path": path,
            "dual": dual,
            "legacyLevelsMs": legacy_ms,
            "coldComputeAudioLevelsMs": cold_ms,
            "warmComputeAudioLevelsMs": {
                "min": warm_ms[0],
                "median": warm_ms[warm_ms.len() / 2],
            },
            "warmReadinessSpeedupVsLegacy": legacy_ms / warm_ms[0].max(f64::EPSILON),
        })
    );
    Ok(())
}
