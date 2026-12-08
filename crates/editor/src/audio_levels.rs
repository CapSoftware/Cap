use std::{
    num::NonZero,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

use cap_audio::{AudioData, AudioStream, AudioStreamError, ChunkRead, waveform_peaks};
use cap_project::{RecordingMeta, StudioRecordingMeta};
use cap_rendering::AudioLevels;

/// A second at a time: a whole number of the tenth-of-a-second waveform
/// blocks, so each chunk's peaks are the ones a full decode would give.
const CHUNK_FRAMES: usize = AudioData::SAMPLE_RATE as usize;

pub fn compute_audio_levels(
    recording: &RecordingMeta,
    meta: &StudioRecordingMeta,
    cancel: &AtomicBool,
) -> Result<AudioLevels, String> {
    let StudioRecordingMeta::MultipleSegments { inner } = meta else {
        return Ok(AudioLevels::default());
    };
    let tracks: Vec<Option<PathBuf>> = inner
        .segments
        .iter()
        .flat_map(|segment| [segment.mic.as_ref(), segment.usable_system_audio()])
        .map(|audio| audio.map(|audio| recording.path(&audio.path)))
        .collect();
    let mut peaks = all_track_peaks(&tracks, cancel)?.into_iter();
    let mut mic = Vec::with_capacity(inner.segments.len());
    let mut system = Vec::with_capacity(inner.segments.len());
    while let (Some(mic_peaks), Some(system_peaks)) = (peaks.next(), peaks.next()) {
        mic.push(mic_peaks);
        system.push(system_peaks);
    }
    Ok(AudioLevels::from_waveform_peaks(&mic, &system))
}

fn all_track_peaks(
    tracks: &[Option<PathBuf>],
    cancel: &AtomicBool,
) -> Result<Vec<Vec<f32>>, String> {
    let results: Vec<OnceLock<Result<Vec<f32>, String>>> =
        tracks.iter().map(|_| OnceLock::new()).collect();
    let next = AtomicUsize::new(0);
    let workers = thread::available_parallelism()
        .map_or(1, NonZero::get)
        .min(tracks.iter().flatten().count());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(track) = tracks.get(index) else {
                        break;
                    };
                    if let Some(path) = track {
                        let _ = results[index].set(track_peaks(path, cancel));
                    }
                }
            });
        }
    });
    results
        .into_iter()
        .map(|result| result.into_inner().unwrap_or_else(|| Ok(Vec::new())))
        .collect()
}

fn track_peaks(path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>, String> {
    let read_error =
        |error: AudioStreamError| format!("Could not read {}: {error}", path.display());
    let mut stream =
        AudioStream::open(path, Arc::new(AtomicBool::new(false))).map_err(read_error)?;
    let mut peaks = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        match stream.read_chunk(CHUNK_FRAMES).map_err(read_error)? {
            ChunkRead::Chunk(chunk) => {
                peaks.extend(waveform_peaks([chunk.samples.as_slice()], chunk.channels));
            }
            ChunkRead::Eof { .. } => return Ok(peaks),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::RecordingMetaInner;

    fn encode(dir: &Path, name: &str, source: &str, codec: &[&str]) -> Option<PathBuf> {
        let path = dir.join(name);
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-filter_complex", source])
            .args(codec)
            .arg(&path)
            .status();
        status.is_ok_and(|status| status.success()).then_some(path)
    }

    fn fixtures(dir: &Path) -> Option<Vec<PathBuf>> {
        let stereo = "anoisesrc=r=48000:a=0.3:c=pink:d=61.73[a];sine=f=330:r=48000:d=61.73[b];[a][b]amerge=inputs=2";
        [
            encode(
                dir,
                "mono.ogg",
                "anoisesrc=r=48000:a=0.2:c=pink:d=7.31",
                &["-ac", "1", "-c:a", "libopus", "-b:a", "64k"],
            ),
            encode(
                dir,
                "stereo.ogg",
                stereo,
                &["-c:a", "libopus", "-b:a", "128k"],
            ),
            encode(
                dir,
                "stereo.m4a",
                "sine=f=220:r=44100:d=3.05,volume=0.5",
                &["-ac", "2", "-c:a", "aac"],
            ),
            encode(
                dir,
                "mono.wav",
                "sine=f=200:r=44100:d=2.37",
                &["-ac", "1", "-c:a", "pcm_s16le"],
            ),
            encode(
                dir,
                "short.ogg",
                "sine=f=500:r=48000:d=0.07",
                &["-c:a", "libopus"],
            ),
        ]
        .into_iter()
        .collect()
    }

    fn full_decode_peaks(path: &Path) -> Vec<f32> {
        let audio = AudioData::from_file(path).unwrap();
        waveform_peaks([audio.samples()], audio.channels())
    }

    fn bits(peaks: &[f32]) -> Vec<u32> {
        peaks.iter().map(|peak| peak.to_bits()).collect()
    }

    #[test]
    fn track_peaks_match_one_full_decode() {
        let dir = tempfile::tempdir().unwrap();
        let Some(files) = fixtures(dir.path()) else {
            eprintln!("ffmpeg CLI with libopus unavailable, skipping");
            return;
        };
        for path in files {
            let expected = full_decode_peaks(&path);
            assert!(!expected.is_empty(), "{}", path.display());
            assert_eq!(
                bits(&track_peaks(&path, &AtomicBool::new(false)).unwrap()),
                bits(&expected),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn levels_keep_every_clip_and_track_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let Some(files) = fixtures(dir.path()) else {
            eprintln!("ffmpeg CLI with libopus unavailable, skipping");
            return;
        };
        let name = |index: usize| files[index].file_name().unwrap().to_str().unwrap();
        let display = serde_json::json!({ "path": "display.mp4", "fps": 30 });
        let studio: StudioRecordingMeta = serde_json::from_value(serde_json::json!({
            "segments": [
                { "display": display, "mic": { "path": name(0) }, "system_audio": { "path": name(1) } },
                { "display": display, "mic": { "path": name(2) } },
                { "display": display, "system_audio": { "path": name(3) } },
                { "display": display },
                { "display": display, "mic": { "path": name(4) }, "system_audio": { "path": name(0) } },
            ]
        }))
        .unwrap();
        let recording = RecordingMeta {
            platform: None,
            project_path: dir.path().to_path_buf(),
            pretty_name: "Audio levels".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(studio.clone())),
            upload: None,
        };
        let peaks = |index: usize| full_decode_peaks(&files[index]);
        let expected = AudioLevels::from_waveform_peaks(
            &[peaks(0), peaks(2), Vec::new(), Vec::new(), peaks(4)],
            &[peaks(1), Vec::new(), peaks(3), Vec::new(), peaks(0)],
        );
        let levels = compute_audio_levels(&recording, &studio, &AtomicBool::new(false)).unwrap();
        assert_eq!(levels.clips.len(), 5);
        assert_eq!(levels, expected);

        assert_eq!(
            compute_audio_levels(&recording, &studio, &AtomicBool::new(true)),
            Err("Cancelled".to_string())
        );
        std::fs::remove_file(&files[3]).unwrap();
        let missing = compute_audio_levels(&recording, &studio, &AtomicBool::new(false));
        assert!(missing.unwrap_err().contains(name(3)));
    }
}
