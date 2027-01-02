use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use cap_audio::{AudioData, AudioStream, ChunkRead, waveform_peaks};
use cap_project::{RecordingMeta, StudioRecordingMeta};
use cap_rendering::AudioLevels;

const STREAM_CHUNK_FRAMES: usize = AudioData::SAMPLE_RATE as usize;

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
    stream_peaks(path, || cancel.load(Ordering::Relaxed), |_| {})
}

pub(crate) fn stream_peaks(
    path: &Path,
    cancelled: impl Fn() -> bool,
    mut observe: impl FnMut(&cap_audio::AudioChunk),
) -> Result<Vec<f32>, String> {
    if cancelled() {
        return Err("Cancelled".into());
    }
    let mut stream = AudioStream::open(path, Arc::new(AtomicBool::new(false)))
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let channels = stream.channels();
    let block_samples = AudioData::SAMPLE_RATE as usize / 10 * usize::from(channels.max(1));
    let mut peaks = Vec::new();
    let mut carry = Vec::new();
    loop {
        if cancelled() {
            return Err("Cancelled".into());
        }
        match stream
            .read_chunk(STREAM_CHUNK_FRAMES)
            .map_err(|error| format!("Could not read {}: {error}", path.display()))?
        {
            ChunkRead::Chunk(chunk) => {
                observe(&chunk);
                if carry.is_empty() && chunk.samples.len().is_multiple_of(block_samples) {
                    peaks.extend(waveform_peaks([chunk.samples.as_slice()], chunk.channels));
                } else {
                    carry.extend_from_slice(&chunk.samples);
                    let complete = carry.len() / block_samples * block_samples;
                    if complete > 0 {
                        peaks.extend(waveform_peaks([&carry[..complete]], channels));
                        carry.copy_within(complete.., 0);
                        carry.truncate(carry.len() - complete);
                    }
                }
            }
            ChunkRead::Eof { .. } => {
                if !carry.is_empty() {
                    peaks.extend(waveform_peaks([carry.as_slice()], channels));
                }
                break;
            }
        }
    }
    Ok(peaks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_test_wav(path: &Path, samples: &[i16], channels: u16, sample_rate: u32) {
        let data_bytes = (samples.len() * 2) as u32;
        let byte_rate = sample_rate * u32::from(channels) * 2;
        let block_align = channels * 2;
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16u32.to_le_bytes()).unwrap();
        file.write_all(&1u16.to_le_bytes()).unwrap();
        file.write_all(&channels.to_le_bytes()).unwrap();
        file.write_all(&sample_rate.to_le_bytes()).unwrap();
        file.write_all(&byte_rate.to_le_bytes()).unwrap();
        file.write_all(&block_align.to_le_bytes()).unwrap();
        file.write_all(&16u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_bytes.to_le_bytes()).unwrap();
        for &sample in samples {
            file.write_all(&sample.to_le_bytes()).unwrap();
        }
    }

    #[tokio::test]
    async fn preview_preserves_resampled_pcm_and_full_peaks_without_loading_the_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preview.wav");
        let pcm: Vec<_> = (0..(44_100 * 3 + 123) * 2)
            .map(|i| (i * 17) as i16)
            .collect();
        write_test_wav(&path, &pcm, 2, 44_100);

        let loader = crate::AudioLoader::load(path.clone(), "mic".into(), Some(1));
        let preview = loader.playback().await.unwrap().unwrap();
        assert_eq!(preview.sample_count(), 48_000);
        let peaks = loader.waveform_peaks().await.unwrap();
        loader.wait_for_readers().await.unwrap();
        assert_eq!(loader.progress().ready_frames, 0);

        let full = loader.get().await.unwrap().unwrap();
        assert!(full.sample_count() > 3 * 48_000);
        assert!(Arc::ptr_eq(&full, &loader.get().await.unwrap().unwrap()));
        assert!(
            preview
                .sample_slices()
                .flatten()
                .eq(full.sample_slices().flatten().take(96_000))
        );
        assert_eq!(
            *peaks,
            waveform_peaks(full.sample_slices(), full.channels())
        );

        let short = crate::AudioLoader::load(path, "mic".into(), Some(4));
        assert!(Arc::ptr_eq(
            &short.playback().await.unwrap().unwrap(),
            &short.get().await.unwrap().unwrap()
        ));
    }

    #[test]
    fn track_peaks_matches_full_decode_across_stream_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        let frames = AudioData::SAMPLE_RATE as usize * 3 + 1_234;
        let mut pcm = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let t = frame as f32 / AudioData::SAMPLE_RATE as f32;
            let left = ((t * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16;
            let right = ((t * 880.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16;
            pcm.push(left);
            pcm.push(right);
        }
        write_test_wav(&path, &pcm, 2, AudioData::SAMPLE_RATE);

        let full = AudioData::from_file(&path).unwrap();
        let expected = waveform_peaks([full.samples()], full.channels());
        let actual = track_peaks(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn track_peaks_respects_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.wav");
        let cancel = AtomicBool::new(true);
        let err = track_peaks(&path, &cancel).unwrap_err();
        assert_eq!(err, "Cancelled");
    }
}
