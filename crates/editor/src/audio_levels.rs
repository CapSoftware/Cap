use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use cap_audio::load_or_compute_peaks;
use cap_project::{RecordingMeta, StudioRecordingMeta};
use cap_rendering::AudioLevels;

pub fn compute_audio_levels(
    recording: &RecordingMeta,
    meta: &StudioRecordingMeta,
    cancel: &AtomicBool,
) -> Result<AudioLevels, String> {
    let StudioRecordingMeta::MultipleSegments { inner } = meta else {
        return Ok(AudioLevels::default());
    };
    let mut mic = Vec::with_capacity(inner.segments.len());
    let mut system = Vec::with_capacity(inner.segments.len());
    for segment in &inner.segments {
        for (audio, out) in [
            (segment.mic.as_ref(), &mut mic),
            (segment.usable_system_audio(), &mut system),
        ] {
            out.push(match audio {
                Some(audio) => track_peaks(&recording.path(&audio.path), cancel)?,
                None => Vec::new(),
            });
        }
    }
    Ok(AudioLevels::from_waveform_peaks(&mic, &system))
}

fn track_peaks(path: &Path, cancel: &AtomicBool) -> Result<Vec<f32>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    match load_or_compute_peaks(path, cancel) {
        Ok(peaks) => Ok(peaks.peaks),
        Err(error) if error == "Cancelled" => Err(error),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_audio::{AudioData, peaks_sidecar_path, waveform_peaks};
    use cap_rendering::AudioLevels;
    use std::{io::Write, path::PathBuf, sync::atomic::AtomicBool};

    fn write_wav(path: &Path, rate: u32, channels: u16, frames: usize, salt: usize) {
        let data_size = frames as u32 * u32::from(channels) * 2;
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_size).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16u32.to_le_bytes()).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&channels.to_le_bytes()).unwrap();
        file.write_all(&rate.to_le_bytes()).unwrap();
        file.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())
            .unwrap();
        file.write_all(&(channels * 2).to_le_bytes()).unwrap();
        file.write_all(&16u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_size.to_le_bytes()).unwrap();
        for index in 0..frames * usize::from(channels) {
            let sample = ((index * 73 + salt * 9_973) % 60_001) as i32 - 30_000;
            file.write_all(&(sample as i16).to_le_bytes()).unwrap();
        }
    }

    fn recording(directory: &Path) -> RecordingMeta {
        std::fs::write(
            directory.join("recording-meta.json"),
            r#"{
                "pretty_name": "Audio levels test",
                "segments": [
                    {
                        "display": { "path": "unused.mp4" },
                        "mic": { "path": "mic.wav" },
                        "system_audio": { "path": "system.wav" }
                    },
                    {
                        "display": { "path": "unused.mp4" },
                        "mic": { "path": "mic2.wav" }
                    }
                ]
            }"#,
        )
        .unwrap();
        RecordingMeta::load_for_project(directory).unwrap()
    }

    fn expected_levels(paths: &[(Option<PathBuf>, Option<PathBuf>)]) -> AudioLevels {
        let peaks = |path: &Option<PathBuf>| match path {
            Some(path) => {
                let audio = AudioData::from_file(path).unwrap();
                waveform_peaks([audio.samples()], audio.channels())
            }
            None => Vec::new(),
        };
        let mic = paths.iter().map(|(mic, _)| peaks(mic)).collect::<Vec<_>>();
        let system = paths
            .iter()
            .map(|(_, system)| peaks(system))
            .collect::<Vec<_>>();
        AudioLevels::from_waveform_peaks(&mic, &system)
    }

    #[test]
    fn computed_levels_match_waveform_peaks_and_sidecars_rebuild_after_invalidation() {
        let directory = tempfile::tempdir().unwrap();
        let recording = recording(directory.path());
        let paths = [
            (
                Some(directory.path().join("mic.wav")),
                Some(directory.path().join("system.wav")),
            ),
            (Some(directory.path().join("mic2.wav")), None),
        ];
        write_wav(paths[0].0.as_ref().unwrap(), 48_000, 1, 48_000 + 137, 1);
        write_wav(paths[0].1.as_ref().unwrap(), 44_100, 2, 44_100 * 2 + 71, 2);
        write_wav(paths[1].0.as_ref().unwrap(), 48_000, 2, 4_799, 3);
        let meta = recording.studio_meta().unwrap();
        let cancel = AtomicBool::new(false);
        let first = compute_audio_levels(&recording, meta, &cancel).unwrap();
        assert_eq!(first, expected_levels(&paths));
        for (mic, system) in &paths {
            for path in [mic, system].into_iter().flatten() {
                assert!(peaks_sidecar_path(path).exists(), "{path:?}");
            }
        }
        let warm = compute_audio_levels(&recording, meta, &cancel).unwrap();
        assert_eq!(warm, first);

        let mic = paths[0].0.as_ref().unwrap();
        let sidecar = peaks_sidecar_path(mic);
        let mut corrupt = std::fs::read(&sidecar).unwrap();
        let middle = corrupt.len() / 2;
        corrupt[middle] ^= 0x80;
        std::fs::write(&sidecar, corrupt).unwrap();
        assert!(cap_audio::read_peaks_sidecar(mic).is_none());
        assert_eq!(
            compute_audio_levels(&recording, meta, &cancel).unwrap(),
            first
        );
        assert!(cap_audio::read_peaks_sidecar(mic).is_some());

        write_wav(mic, 48_000, 1, 48_000 + 137, 9);
        let replaced = compute_audio_levels(&recording, meta, &cancel).unwrap();
        assert_eq!(replaced, expected_levels(&paths));
        assert_ne!(replaced, first);

        cap_audio::load_or_compute_peaks(mic, &cancel).unwrap();
        std::fs::remove_file(&sidecar).unwrap();
        assert_eq!(
            compute_audio_levels(&recording, meta, &cancel).unwrap(),
            replaced
        );
    }

    #[test]
    fn cancelled_levels_report_cancellation() {
        let directory = tempfile::tempdir().unwrap();
        let recording = recording(directory.path());
        let meta = recording.studio_meta().unwrap();
        write_wav(&directory.path().join("mic.wav"), 48_000, 1, 4_800, 1);
        let cancel = AtomicBool::new(true);
        assert_eq!(
            compute_audio_levels(&recording, meta, &cancel).unwrap_err(),
            "Cancelled"
        );
        assert!(!peaks_sidecar_path(&directory.path().join("mic.wav")).exists());
    }
}
