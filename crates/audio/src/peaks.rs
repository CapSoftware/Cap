use crate::{AudioData, AudioStream, ChunkReadInto};
use std::{
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const PEAKS_SIDECAR_MAGIC: [u8; 8] = *b"CAPPEAKS";
pub const PEAKS_SIDECAR_VERSION: u32 = 1;
const PEAKS_WINDOW_FRAMES: usize = AudioData::SAMPLE_RATE as usize / 10;
const FINGERPRINT_BYTES: usize = 16 * 1024;
const HEADER_BYTES: usize = 8 + 4 + 2 + 4 + 8 + 8 + 16 + 8 + 8 + 8;
const CHECKSUM_BYTES: usize = 8;
const MAX_SIDECAR_BYTES: u64 = 128 * 1024 * 1024;
const DECODE_BLOCK_FRAMES: usize = 32_768;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x100_0000_01b3;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq)]
pub struct PeaksAccumulator {
    channels: u16,
    block_samples: usize,
    sum: f32,
    count: usize,
    peaks: Vec<f32>,
}

impl PeaksAccumulator {
    pub fn new(channels: u16) -> Self {
        let block_samples = AudioData::SAMPLE_RATE as usize / 10 * usize::from(channels.max(1));
        Self {
            channels,
            block_samples,
            sum: 0.0,
            count: 0,
            peaks: Vec::new(),
        }
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn push(&mut self, mut samples: &[f32]) {
        while !samples.is_empty() {
            let take = (self.block_samples - self.count).min(samples.len());
            let (window, rest) = samples.split_at(take);
            self.sum = window
                .iter()
                .fold(self.sum, |sum, sample| sum + sample.abs());
            self.count += window.len();
            samples = rest;
            if self.count == self.block_samples {
                self.peaks.push(self.sum / self.count as f32);
                self.sum = 0.0;
                self.count = 0;
            }
        }
    }

    pub fn extend<'a>(&mut self, slices: impl IntoIterator<Item = &'a [f32]>) {
        for slice in slices {
            self.push(slice);
        }
    }

    pub fn finish(mut self) -> Vec<f32> {
        if self.count > 0 {
            self.peaks.push(self.sum / self.count as f32);
        }
        for peak in &mut self.peaks {
            *peak = if *peak > 0.0 {
                20.0 * peak.log10()
            } else {
                -60.0
            };
        }
        self.peaks
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioPeaks {
    pub channels: u16,
    pub sample_rate: u32,
    pub frames: usize,
    pub peaks: Vec<f32>,
}

impl AudioPeaks {
    pub fn expected_peaks(frames: usize) -> usize {
        frames.div_ceil(PEAKS_WINDOW_FRAMES)
    }

    fn is_well_formed(&self) -> bool {
        self.sample_rate == AudioData::SAMPLE_RATE
            && self.channels > 0
            && self.peaks.len() == Self::expected_peaks(self.frames)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceFingerprint {
    size: u64,
    mtime_ns: u128,
    head_hash: u64,
    tail_hash: u64,
}

impl SourceFingerprint {
    pub(crate) fn compute(path: &Path) -> Result<Self, String> {
        let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
        let metadata = file.metadata().map_err(|error| error.to_string())?;
        let size = metadata.len();
        let mtime_ns = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |duration| duration.as_nanos());
        let window = usize::try_from(size.min(FINGERPRINT_BYTES as u64)).unwrap_or(0);
        let mut head = [0_u8; FINGERPRINT_BYTES];
        file.read_exact(&mut head[..window])
            .map_err(|error| error.to_string())?;
        let head_hash = hash_bytes(&head[..window]);
        let tail_hash = if size as usize > window && window > 0 {
            file.seek(SeekFrom::Start(size - window as u64))
                .map_err(|error| error.to_string())?;
            let mut tail = [0_u8; FINGERPRINT_BYTES];
            file.read_exact(&mut tail[..window])
                .map_err(|error| error.to_string())?;
            hash_bytes(&tail[..window])
        } else {
            head_hash
        };
        Ok(Self {
            size,
            mtime_ns,
            head_hash,
            tail_hash,
        })
    }
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let mut word = [0_u8; 8];
        word.copy_from_slice(chunk);
        hash = (hash ^ u64::from_le_bytes(word)).wrapping_mul(FNV_PRIME);
    }
    for &byte in chunks.remainder() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
    }
    hash ^ (bytes.len() as u64).wrapping_mul(FNV_PRIME)
}

pub fn peaks_sidecar_path(audio_path: &Path) -> PathBuf {
    let mut name = audio_path.as_os_str().to_os_string();
    name.push(".peaks");
    PathBuf::from(name)
}

pub fn read_peaks_sidecar(audio_path: &Path) -> Option<AudioPeaks> {
    let fingerprint = SourceFingerprint::compute(audio_path).ok()?;
    read_peaks_sidecar_for(audio_path, fingerprint)
}

fn read_peaks_sidecar_for(audio_path: &Path, fingerprint: SourceFingerprint) -> Option<AudioPeaks> {
    let sidecar = peaks_sidecar_path(audio_path);
    let metadata = fs::metadata(&sidecar).ok()?;
    if metadata.len() < (HEADER_BYTES + CHECKSUM_BYTES) as u64 || metadata.len() > MAX_SIDECAR_BYTES
    {
        return None;
    }
    let bytes = fs::read(&sidecar).ok()?;
    decode_sidecar(&bytes, fingerprint)
}

fn decode_sidecar(bytes: &[u8], fingerprint: SourceFingerprint) -> Option<AudioPeaks> {
    if bytes.len() < HEADER_BYTES + CHECKSUM_BYTES {
        return None;
    }
    let payload_len = bytes.len() - CHECKSUM_BYTES;
    let stored_checksum = u64::from_le_bytes(bytes[payload_len..].try_into().ok()?);
    if hash_bytes(&bytes[..payload_len]) != stored_checksum {
        return None;
    }
    let mut cursor = 0;
    let take = |cursor: &mut usize, count: usize| -> Option<&[u8]> {
        let end = cursor.checked_add(count)?;
        let slice = bytes.get(*cursor..end)?;
        *cursor = end;
        Some(slice)
    };
    if take(&mut cursor, 8)? != PEAKS_SIDECAR_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
    if version != PEAKS_SIDECAR_VERSION {
        return None;
    }
    let channels = u16::from_le_bytes(take(&mut cursor, 2)?.try_into().ok()?);
    let sample_rate = u32::from_le_bytes(take(&mut cursor, 4)?.try_into().ok()?);
    let frames = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
    let source_size = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
    let source_mtime_ns = u128::from_le_bytes(take(&mut cursor, 16)?.try_into().ok()?);
    let source_head_hash = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
    let source_tail_hash = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
    let peaks_count = u64::from_le_bytes(take(&mut cursor, 8)?.try_into().ok()?);
    let frames = usize::try_from(frames).ok()?;
    let peaks_count = usize::try_from(peaks_count).ok()?;
    if source_size != fingerprint.size
        || source_mtime_ns != fingerprint.mtime_ns
        || source_head_hash != fingerprint.head_hash
        || source_tail_hash != fingerprint.tail_hash
        || sample_rate != AudioData::SAMPLE_RATE
        || channels == 0
        || peaks_count != AudioPeaks::expected_peaks(frames)
    {
        return None;
    }
    let peaks_bytes_len = peaks_count.checked_mul(4)?;
    if payload_len.checked_sub(cursor)? != peaks_bytes_len {
        return None;
    }
    let peaks = take(&mut cursor, peaks_bytes_len)?
        .chunks_exact(4)
        .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
        .collect();
    Some(AudioPeaks {
        channels,
        sample_rate,
        frames,
        peaks,
    })
}

pub fn write_peaks_sidecar(audio_path: &Path, peaks: &AudioPeaks) -> Result<(), String> {
    let fingerprint = SourceFingerprint::compute(audio_path)?;
    write_peaks_sidecar_with_fingerprint(
        audio_path,
        fingerprint,
        peaks.channels,
        peaks.frames,
        &peaks.peaks,
    )
}

pub(crate) fn write_peaks_sidecar_with_fingerprint(
    audio_path: &Path,
    fingerprint: SourceFingerprint,
    channels: u16,
    frames: usize,
    peaks: &[f32],
) -> Result<(), String> {
    if channels == 0 || peaks.len() != AudioPeaks::expected_peaks(frames) {
        return Err("Peak table does not match its source metadata".into());
    }
    let mut bytes = Vec::with_capacity(HEADER_BYTES + peaks.len() * 4 + CHECKSUM_BYTES);
    bytes.extend_from_slice(&PEAKS_SIDECAR_MAGIC);
    bytes.extend_from_slice(&PEAKS_SIDECAR_VERSION.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&AudioData::SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(frames as u64).to_le_bytes());
    bytes.extend_from_slice(&fingerprint.size.to_le_bytes());
    bytes.extend_from_slice(&fingerprint.mtime_ns.to_le_bytes());
    bytes.extend_from_slice(&fingerprint.head_hash.to_le_bytes());
    bytes.extend_from_slice(&fingerprint.tail_hash.to_le_bytes());
    bytes.extend_from_slice(&(peaks.len() as u64).to_le_bytes());
    for peak in peaks {
        bytes.extend_from_slice(&peak.to_le_bytes());
    }
    let checksum = hash_bytes(&bytes);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    write_atomic(&peaks_sidecar_path(audio_path), &bytes)
}

fn write_atomic(sidecar: &Path, bytes: &[u8]) -> Result<(), String> {
    let directory = sidecar
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = sidecar
        .file_name()
        .ok_or_else(|| "Peaks sidecar path has no file name".to_string())?
        .to_string_lossy();
    let temp = directory.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| -> Result<(), String> {
        let mut file = fs::File::create(&temp).map_err(|error| error.to_string())?;
        file.write_all(bytes).map_err(|error| error.to_string())?;
        drop(file);
        fs::rename(&temp, sidecar).map_err(|error| error.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn load_or_compute_peaks(audio_path: &Path, cancel: &AtomicBool) -> Result<AudioPeaks, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let fingerprint = SourceFingerprint::compute(audio_path)?;
    if let Some(peaks) = read_peaks_sidecar_for(audio_path, fingerprint) {
        return Ok(peaks);
    }
    compute_peaks(audio_path, fingerprint, cancel)
}

fn compute_peaks(
    audio_path: &Path,
    fingerprint: SourceFingerprint,
    cancel: &AtomicBool,
) -> Result<AudioPeaks, String> {
    let mut stream = AudioStream::open(audio_path, std::sync::Arc::new(AtomicBool::new(false)))
        .map_err(|error| error.to_string())?;
    let channels = stream.channels();
    let mut accumulator = PeaksAccumulator::new(channels);
    let mut frames = 0usize;
    let mut buffer = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        match stream
            .read_chunk_into(DECODE_BLOCK_FRAMES, &mut buffer)
            .map_err(|error| error.to_string())?
        {
            ChunkReadInto::Chunk {
                channels: chunk_channels,
                frames: chunk_frames,
                ..
            } => {
                if chunk_channels != channels {
                    return Err("Decoded channel count changed mid-stream".into());
                }
                accumulator.push(&buffer);
                frames = frames
                    .checked_add(chunk_frames)
                    .ok_or_else(|| "Decoded audio is too long".to_string())?;
            }
            ChunkReadInto::Eof { next_sample } => {
                if next_sample != frames as u64 {
                    return Err("Audio EOF does not match the decoded frame count".into());
                }
                break;
            }
        }
    }
    let peaks = accumulator.finish();
    let result = AudioPeaks {
        channels,
        sample_rate: AudioData::SAMPLE_RATE,
        frames,
        peaks,
    };
    if !result.is_well_formed() {
        return Err("Peak table does not match decoded audio metadata".into());
    }
    if let Err(error) = write_peaks_sidecar_with_fingerprint(
        audio_path,
        fingerprint,
        result.channels,
        result.frames,
        &result.peaks,
    ) {
        tracing::debug!(%error, path = %audio_path.display(), "Could not persist peaks sidecar");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioData, waveform_peaks};
    use std::{hint::black_box, io::Write, sync::atomic::AtomicBool, time::Instant};

    fn xorshift_samples(len: usize) -> Vec<f32> {
        let mut state = 0x1234_5678_u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as f32 / u32::MAX as f32 * 2.0 - 1.0
            })
            .collect()
    }

    fn sequential_peaks(samples: &[f32], channels: u16) -> Vec<f32> {
        let window = 4_800 * usize::from(channels.max(1));
        samples
            .chunks(window)
            .map(|window| {
                let average = window
                    .iter()
                    .fold(0.0_f32, |sum, sample| sum + sample.abs())
                    / window.len() as f32;
                if average > 0.0 {
                    20.0 * average.log10()
                } else {
                    -60.0
                }
            })
            .collect()
    }

    fn assert_bits(actual: &[f32], expected: &[f32], label: &str) {
        assert_eq!(actual.len(), expected.len(), "{label}");
        for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(actual.to_bits(), expected.to_bits(), "{label} at {index}");
        }
    }

    #[test]
    fn accumulator_matches_waveform_peaks_at_every_chunk_boundary() {
        for channels in [0, 1, 2, 6] {
            let window = 4_800 * usize::from(channels.max(1));
            for length in [
                0,
                1,
                window - 1,
                window,
                window + 1,
                2 * window + 7,
                4 * window - 1,
                6 * window + 17,
                8 * window,
                32_768 * usize::from(channels.max(1)),
                48_000 * 3 + 1_234,
            ] {
                for nonfinite in [false, true] {
                    let mut samples = xorshift_samples(length);
                    if nonfinite && length >= window + 2 {
                        for (index, value) in [
                            (0, -0.0),
                            (window - 1, f32::from_bits(0x7fc0_0123)),
                            (window, f32::INFINITY),
                            (window + 1, f32::NEG_INFINITY),
                        ] {
                            samples[index] = value;
                        }
                    }
                    let expected = waveform_peaks([samples.as_slice()], channels);
                    let sequential = sequential_peaks(&samples, channels);
                    assert_bits(&expected, &sequential, "waveform baseline");
                    for chunk_len in [
                        1,
                        7,
                        window.saturating_sub(1).max(1),
                        window,
                        window + 1,
                        32_768,
                        length.saturating_add(1).max(1),
                    ] {
                        let mut accumulator = PeaksAccumulator::new(channels);
                        for chunk in samples.chunks(chunk_len) {
                            accumulator.push(chunk);
                        }
                        assert_bits(
                            &accumulator.finish(),
                            &expected,
                            &format!("{channels}/{length}/{chunk_len}/{nonfinite}"),
                        );
                    }
                    let mut accumulator = PeaksAccumulator::new(channels);
                    for sample in &samples {
                        accumulator.push(std::slice::from_ref(sample));
                    }
                    assert_bits(
                        &accumulator.finish(),
                        &expected,
                        &format!("single-sample {channels}/{length}/{nonfinite}"),
                    );
                }
            }
        }
    }

    fn write_f32_wav(path: &Path, rate: u32, channels: u16, frames: usize) {
        let data_size = (frames * usize::from(channels) * 4) as u32;
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(36 + data_size).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16u32.to_le_bytes()).unwrap();
        file.write_all(&3u16.to_le_bytes()).unwrap();
        file.write_all(&channels.to_le_bytes()).unwrap();
        file.write_all(&rate.to_le_bytes()).unwrap();
        file.write_all(&(rate * u32::from(channels) * 4).to_le_bytes())
            .unwrap();
        file.write_all(&(channels * 4).to_le_bytes()).unwrap();
        file.write_all(&32u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&data_size.to_le_bytes()).unwrap();
        let samples = xorshift_samples(frames * usize::from(channels));
        for (index, sample) in samples.iter().enumerate() {
            let value = match index % 997 {
                0 => -0.0_f32,
                1 => f32::from_bits(0x0000_0001),
                _ => *sample,
            };
            file.write_all(&value.to_le_bytes()).unwrap();
        }
    }

    fn write_audio_wav(path: &Path, rate: u32, channels: u16, frames: usize) {
        let data_size = (frames * usize::from(channels) * 2) as u32;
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
        for frame in 0..frames {
            for channel in 0..channels {
                let sample =
                    ((frame * 7919 + usize::from(channel) * 104_729) % 60_000) as i32 - 30_000;
                file.write_all(&(sample as i16).to_le_bytes()).unwrap();
            }
        }
    }

    #[test]
    fn sidecar_round_trips_and_matches_decoded_waveform_peaks() {
        let directory = tempfile::tempdir().unwrap();
        for (rate, channels, frames) in [
            (48_000, 1, 48_000 * 2 + 137),
            (44_100, 2, 44_100 * 3 + 91),
            (48_000, 2, 4_799),
            (48_000, 1, 0),
        ] {
            let path = directory
                .path()
                .join(format!("{rate}-{channels}-{frames}.wav"));
            write_audio_wav(&path, rate, channels, frames);
            let decoded = AudioData::from_file(&path).unwrap();
            let expected = waveform_peaks([decoded.samples()], decoded.channels());
            let cancel = AtomicBool::new(false);
            let cold = load_or_compute_peaks(&path, &cancel).unwrap();
            assert_eq!(cold.channels, decoded.channels());
            assert_eq!(cold.frames, decoded.sample_count());
            assert_eq!(cold.peaks, expected);
            assert!(peaks_sidecar_path(&path).exists());
            let warm = read_peaks_sidecar(&path).unwrap();
            assert_eq!(warm, cold);
            assert_eq!(load_or_compute_peaks(&path, &cancel).unwrap(), cold);
        }
    }

    #[test]
    fn sidecar_invalidation_covers_replace_truncate_corruption_and_relocation() {
        let directory = tempfile::tempdir().unwrap();
        let source_dir = directory.path().join("original");
        fs::create_dir(&source_dir).unwrap();
        let path = source_dir.join("mic.wav");
        write_audio_wav(&path, 48_000, 1, 48_000 + 333);
        let cancel = AtomicBool::new(false);
        let expected = load_or_compute_peaks(&path, &cancel).unwrap();
        assert_eq!(read_peaks_sidecar(&path).as_ref(), Some(&expected));

        let sidecar = peaks_sidecar_path(&path);
        let original_sidecar = fs::read(&sidecar).unwrap();

        let mut corrupt = original_sidecar.clone();
        let middle = corrupt.len() / 2;
        corrupt[middle] ^= 0x40;
        fs::write(&sidecar, &corrupt).unwrap();
        assert!(read_peaks_sidecar(&path).is_none());
        let rebuilt = load_or_compute_peaks(&path, &cancel).unwrap();
        assert_eq!(rebuilt, expected);
        assert_eq!(fs::read(&sidecar).unwrap(), original_sidecar);

        let mut wrong_version = original_sidecar.clone();
        wrong_version[8..12].copy_from_slice(&0u32.to_le_bytes());
        let checksum = hash_bytes(&wrong_version[..wrong_version.len() - CHECKSUM_BYTES]);
        let len = wrong_version.len();
        wrong_version[len - CHECKSUM_BYTES..].copy_from_slice(&checksum.to_le_bytes());
        fs::write(&sidecar, &wrong_version).unwrap();
        assert!(read_peaks_sidecar(&path).is_none());

        fs::write(&sidecar, &original_sidecar[..original_sidecar.len() - 3]).unwrap();
        assert!(read_peaks_sidecar(&path).is_none());
        fs::write(&sidecar, b"garbage").unwrap();
        assert!(read_peaks_sidecar(&path).is_none());

        fs::write(&sidecar, &original_sidecar).unwrap();
        let relocated_dir = directory.path().join("relocated");
        fs::rename(&source_dir, &relocated_dir).unwrap();
        let relocated_path = relocated_dir.join("mic.wav");
        assert_eq!(
            read_peaks_sidecar(&relocated_path).as_ref(),
            Some(&expected)
        );

        let moved_audio = directory.path().join("standalone.wav");
        fs::copy(&relocated_path, &moved_audio).unwrap();
        assert!(read_peaks_sidecar(&moved_audio).is_none());
        assert_eq!(
            load_or_compute_peaks(&moved_audio, &cancel).unwrap().peaks,
            expected.peaks
        );

        let mut replaced = fs::read(&relocated_path).unwrap();
        let data_start = 44;
        replaced[data_start] ^= 0x55;
        fs::write(&relocated_path, &replaced).unwrap();
        assert!(read_peaks_sidecar(&relocated_path).is_none());
        let replaced_peaks = load_or_compute_peaks(&relocated_path, &cancel).unwrap();
        assert_ne!(replaced_peaks.peaks, expected.peaks);

        let truncated = &replaced[..replaced.len() - 17];
        fs::write(&relocated_path, truncated).unwrap();
        assert!(read_peaks_sidecar(&relocated_path).is_none());
        let truncated_peaks = load_or_compute_peaks(&relocated_path, &cancel).unwrap();
        let truncated_decoded = AudioData::from_file(&relocated_path).unwrap();
        assert_eq!(
            truncated_peaks.peaks,
            waveform_peaks([truncated_decoded.samples()], truncated_decoded.channels())
        );
    }

    #[test]
    fn cancelled_load_does_not_create_a_sidecar() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mic.wav");
        write_audio_wav(&path, 48_000, 1, 48_000);
        let cancel = AtomicBool::new(true);
        assert_eq!(
            load_or_compute_peaks(&path, &cancel).unwrap_err(),
            "Cancelled"
        );
        assert!(!peaks_sidecar_path(&path).exists());
    }

    #[test]
    fn identity_fast_path_wav_bits_match_resampler_reference() {
        let directory = tempfile::tempdir().unwrap();
        for channels in [1, 2] {
            let path = directory.path().join(format!("f32-{channels}.wav"));
            write_f32_wav(&path, 48_000, channels, 48_000 + 137);
            let fast = AudioData::from_file(&path).unwrap();
            let reference = AudioData::from_file_with_resampler(&path).unwrap();
            assert_eq!(fast.channels(), reference.channels());
            assert_eq!(fast.sample_count(), reference.sample_count());
            assert!(
                fast.samples()
                    .iter()
                    .zip(reference.samples())
                    .all(|(actual, expected)| actual.to_bits() == expected.to_bits()),
                "identity fast path changed samples for {channels} channels"
            );
        }
    }

    #[test]
    #[ignore]
    fn benchmark_peaks_pipeline() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mic.wav");
        let frames = 48_000 * 60;
        write_f32_wav(&path, 48_000, 1, frames);
        let cancel = AtomicBool::new(false);
        let cold_started = Instant::now();
        let cold = load_or_compute_peaks(&path, &cancel).unwrap();
        let cold_ms = cold_started.elapsed().as_secs_f64() * 1000.0;
        let mut warm_ms = Vec::new();
        for _ in 0..20 {
            let started = Instant::now();
            let warm = black_box(load_or_compute_peaks(&path, &cancel).unwrap());
            warm_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(warm, cold);
        }
        warm_ms.sort_by(f64::total_cmp);
        println!(
            "peaks_pipeline cold_ms={cold_ms:.3} warm_median_ms={:.4} warm_min_ms={:.4}",
            warm_ms[warm_ms.len() / 2],
            warm_ms[0]
        );
    }
}
