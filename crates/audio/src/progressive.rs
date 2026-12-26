mod managed;
pub use managed::*;

#[cfg(feature = "test-support")]
mod test_support;
#[cfg(feature = "test-support")]
pub use test_support::ProgressiveAudioTestProducer;

use crate::{
    AudioData, AudioFileDecoder, AudioSampleSource, AudioStream, ChunkRead, VOICE_PROFILE_SAMPLES,
    VoiceProfile,
};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
use tokio::sync::watch;

const BLOCK_FRAMES: usize = 32_768;
// Six complete 100 ms windows fit in a 32,768-frame decoded block.
const WAVEFORM_PEAK_LANES: usize = 6;

pub fn waveform_peaks<'a>(slices: impl IntoIterator<Item = &'a [f32]>, channels: u16) -> Vec<f32> {
    let block_samples = AudioData::SAMPLE_RATE as usize / 10 * usize::from(channels.max(1));
    let mut peaks = Vec::new();
    let mut sum = 0.0_f32;
    let mut count = 0;
    for mut slice in slices {
        while !slice.is_empty() {
            // For eight or nine windows, two groups of four beat a group of six and a pair.
            if count == 0
                && slice.len() >= block_samples * WAVEFORM_PEAK_LANES
                && !(block_samples * 8..block_samples * 10).contains(&slice.len())
            {
                let (group, rest) = slice.split_at(block_samples * WAVEFORM_PEAK_LANES);
                push_waveform_peak_lanes(&mut peaks, group, block_samples);
                slice = rest;
            } else if count == 0 && slice.len() >= block_samples * 4 {
                let (group, rest) = slice.split_at(block_samples * 4);
                push_waveform_peak_four(&mut peaks, group, block_samples);
                slice = rest;
            } else if count == 0 && slice.len() >= block_samples * 2 {
                let (group, rest) = slice.split_at(block_samples * 2);
                push_waveform_peak_pair(&mut peaks, group, block_samples);
                slice = rest;
            } else {
                let (window, rest) = slice.split_at((block_samples - count).min(slice.len()));
                sum = window.iter().fold(sum, |sum, sample| sum + sample.abs());
                count += window.len();
                slice = rest;
                if count == block_samples {
                    peaks.push(sum / count as f32);
                    sum = 0.0;
                    count = 0;
                }
            }
        }
    }
    if count > 0 {
        peaks.push(sum / count as f32);
    }
    for peak in &mut peaks {
        *peak = if *peak > 0.0 {
            20.0 * peak.log10()
        } else {
            -60.0
        };
    }
    peaks
}

fn push_waveform_peak_pair(peaks: &mut Vec<f32>, group: &[f32], block_samples: usize) {
    let (first, second) = group.split_at(block_samples);
    let mut first_sum = 0.0_f32;
    let mut second_sum = 0.0_f32;
    for index in 0..block_samples {
        first_sum += first[index].abs();
        second_sum += second[index].abs();
    }
    peaks.push(first_sum / block_samples as f32);
    peaks.push(second_sum / block_samples as f32);
}

fn push_waveform_peak_lanes(peaks: &mut Vec<f32>, group: &[f32], block_samples: usize) {
    let (first, rest) = group.split_at(block_samples);
    let (second, rest) = rest.split_at(block_samples);
    let (third, rest) = rest.split_at(block_samples);
    let (fourth, rest) = rest.split_at(block_samples);
    let (fifth, sixth) = rest.split_at(block_samples);
    let mut sums = [0.0_f32; WAVEFORM_PEAK_LANES];
    for index in 0..block_samples {
        sums[0] += first[index].abs();
        sums[1] += second[index].abs();
        sums[2] += third[index].abs();
        sums[3] += fourth[index].abs();
        sums[4] += fifth[index].abs();
        sums[5] += sixth[index].abs();
    }
    peaks.extend(sums.map(|sum| sum / block_samples as f32));
}

fn push_waveform_peak_four(peaks: &mut Vec<f32>, group: &[f32], block_samples: usize) {
    let (first, rest) = group.split_at(block_samples);
    let (second, rest) = rest.split_at(block_samples);
    let (third, fourth) = rest.split_at(block_samples);
    let mut first_sum = 0.0_f32;
    let mut second_sum = 0.0_f32;
    let mut third_sum = 0.0_f32;
    let mut fourth_sum = 0.0_f32;
    for index in 0..block_samples {
        first_sum += first[index].abs();
        second_sum += second[index].abs();
        third_sum += third[index].abs();
        fourth_sum += fourth[index].abs();
    }
    let scale = block_samples as f32;
    peaks.push(first_sum / scale);
    peaks.push(second_sum / scale);
    peaks.push(third_sum / scale);
    peaks.push(fourth_sum / scale);
}

type SampleSliceStorage<'a> = (Option<&'a [f32]>, &'a [Arc<Vec<f32>>], &'a [Arc<AudioData>]);

pub struct DecodedAudio {
    storage: AudioStorage,
    channels: u16,
    frames: usize,
    voice_profile: Arc<OnceLock<VoiceProfile>>,
}

enum AudioStorage {
    Contiguous(Arc<AudioData>),
    Blocks(Vec<Arc<Vec<f32>>>),
    Windows(Vec<Arc<AudioData>>),
}

impl DecodedAudio {
    pub fn voice_profile(&self) -> VoiceProfile {
        *self
            .voice_profile
            .get_or_init(|| VoiceProfile::analyze(self))
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn sample_count(&self) -> usize {
        self.frames
    }

    pub fn contiguous_frames_from(&self, frame: usize) -> usize {
        let remaining = self.frames.saturating_sub(frame);
        match &self.storage {
            AudioStorage::Contiguous(_) => remaining,
            AudioStorage::Blocks(blocks) => {
                let block = frame / BLOCK_FRAMES;
                let offset = frame % BLOCK_FRAMES;
                let available = blocks
                    .get(block)
                    .map_or(0, |block| block.len() / usize::from(self.channels));
                available.saturating_sub(offset).min(remaining)
            }
            AudioStorage::Windows(windows) => audio_window_at(windows, frame).map_or(0, |window| {
                (window.source_start_sample() + window.sample_count()).saturating_sub(frame)
            }),
        }
    }

    pub fn sample_slices(&self) -> impl Iterator<Item = &[f32]> {
        let (contiguous, blocks, windows): SampleSliceStorage = match &self.storage {
            AudioStorage::Contiguous(data) => (Some(data.samples()), &[], &[]),
            AudioStorage::Blocks(blocks) => (None, blocks, &[]),
            AudioStorage::Windows(windows) => (None, &[], windows),
        };
        contiguous
            .into_iter()
            .chain(blocks.iter().map(|block| block.as_slice()))
            .chain(windows.iter().map(|window| window.samples()))
    }

    fn from_windows(windows: Vec<Arc<AudioData>>) -> Result<Self, String> {
        let Some(channels) = windows.first().map(|window| window.channels()) else {
            return Err("No decoded audio windows".into());
        };
        if windows.iter().any(|window| window.channels() != channels) {
            return Err("Decoded audio windows have different channel counts".into());
        }
        let frames = windows
            .iter()
            .map(|window| window.source_start_sample() + window.sample_count())
            .max()
            .unwrap_or(0);
        Ok(Self {
            channels,
            frames,
            voice_profile: Arc::default(),
            storage: AudioStorage::Windows(windows),
        })
    }
}

fn audio_window_at(windows: &[Arc<AudioData>], frame: usize) -> Option<&Arc<AudioData>> {
    let index = windows.partition_point(|window| window.source_start_sample() <= frame);
    let window = index.checked_sub(1).and_then(|index| windows.get(index))?;
    (frame < window.source_start_sample() + window.sample_count()).then_some(window)
}

fn windows_tile_ranges_exactly(windows: &[Arc<AudioData>], ranges: &[Range<usize>]) -> bool {
    let mut index = 0;
    for range in ranges {
        let mut position = range.start;
        while position < range.end {
            let Some(window) = windows.get(index) else {
                return false;
            };
            if window.source_start_sample() != position {
                return false;
            }
            let end = window.covered_source_end_sample();
            if end <= position || end > range.end {
                return false;
            }
            position = end;
            index += 1;
        }
    }
    index == windows.len()
}

fn merged_ranges(ranges: &[Range<usize>]) -> Result<Vec<Range<usize>>, String> {
    if ranges.iter().any(|range| range.start > range.end) {
        return Err("Invalid audio sample range".into());
    }
    let mut ranges = ranges
        .iter()
        .filter(|range| range.end > range.start)
        .cloned()
        .collect::<Vec<_>>();
    ranges.sort_by_key(|range| range.start);
    let mut merged = Vec::<Range<usize>>::new();
    for range in ranges {
        match merged.last_mut() {
            Some(previous) if range.start <= previous.end => {
                previous.end = previous.end.max(range.end);
            }
            _ => merged.push(range),
        }
    }
    Ok(merged)
}

fn subtract_range(range: Range<usize>, covered: &Range<usize>) -> Vec<Range<usize>> {
    if covered.end <= range.start || covered.start >= range.end {
        return vec![range];
    }
    let mut remaining = Vec::new();
    if covered.start > range.start {
        remaining.push(range.start..covered.start.min(range.end));
    }
    if covered.end < range.end {
        remaining.push(covered.end.max(range.start)..range.end);
    }
    remaining
}

fn uncovered_ranges(required: &[Range<usize>], covered: &[Range<usize>]) -> Vec<Range<usize>> {
    required
        .iter()
        .flat_map(|range| {
            covered
                .iter()
                .fold(vec![range.clone()], |remaining, covered| {
                    remaining
                        .into_iter()
                        .flat_map(|range| subtract_range(range, covered))
                        .collect()
                })
        })
        .collect()
}

fn ranges_cover_frames(ranges: &[Range<usize>], frames: usize) -> bool {
    if frames == 0 {
        return true;
    }
    let mut covered = 0usize;
    for range in ranges {
        if range.start > covered {
            return false;
        }
        covered = covered.max(range.end);
        if covered >= frames {
            return true;
        }
    }
    false
}

fn range_overlaps_frames(range: &Range<usize>, start: usize, end: usize) -> bool {
    start < range.end && range.start < end
}

fn blocks_cover_ranges(
    blocks: &[Arc<Vec<f32>>],
    channels: u16,
    frames: usize,
    ranges: &[Range<usize>],
) -> bool {
    let channels = usize::from(channels);
    ranges.iter().all(|range| {
        if range.start >= frames {
            return true;
        }
        let end = range.end.min(frames);
        let first = range.start / BLOCK_FRAMES;
        let last = end.saturating_sub(1) / BLOCK_FRAMES;
        (first..=last).all(|block_index| {
            let block_start = block_index.saturating_mul(BLOCK_FRAMES);
            let required_end = end.min(block_start.saturating_add(BLOCK_FRAMES));
            blocks
                .get(block_index)
                .is_some_and(|block| block_start + block.len() / channels >= required_end)
        })
    })
}

fn sparse_blocks(
    blocks: &[Arc<Vec<f32>>],
    channels: u16,
    frames: usize,
    ranges: &[Range<usize>],
) -> Option<Vec<Arc<Vec<f32>>>> {
    let channels = usize::from(channels);
    let empty = Arc::new(Vec::new());
    let mut retained = false;
    let sparse = blocks
        .iter()
        .enumerate()
        .map(|(index, block)| {
            let start = index.saturating_mul(BLOCK_FRAMES);
            let end = start.saturating_add(BLOCK_FRAMES).min(frames);
            let keep = !block.is_empty()
                && ranges
                    .iter()
                    .any(|range| range_overlaps_frames(range, start, end));
            if keep {
                retained |= block.len() >= channels;
                Arc::clone(block)
            } else {
                Arc::clone(&empty)
            }
        })
        .collect();
    retained.then_some(sparse)
}

fn sparse_audio_from_blocks(
    audio: &DecodedAudio,
    blocks: &[Arc<Vec<f32>>],
    ranges: &[Range<usize>],
) -> Option<DecodedAudio> {
    Some(DecodedAudio {
        channels: audio.channels,
        frames: audio.frames,
        voice_profile: Arc::clone(&audio.voice_profile),
        storage: AudioStorage::Blocks(sparse_blocks(blocks, audio.channels, audio.frames, ranges)?),
    })
}

fn decoded_audio_is_complete(audio: &DecodedAudio) -> bool {
    match &audio.storage {
        AudioStorage::Contiguous(data) => {
            data.source_start_sample() == 0 && data.covered_source_end_sample() == usize::MAX
        }
        AudioStorage::Windows(_) => false,
        AudioStorage::Blocks(blocks) => {
            let range = 0..audio.frames;
            blocks_cover_ranges(
                blocks,
                audio.channels,
                audio.frames,
                std::slice::from_ref(&range),
            )
        }
    }
}

/// Reuses the already-decoded blocks that overlap playback ranges without
/// keeping the rest of a progressive whole-track decode alive.
pub fn reuse_decoded_audio_for_ranges(
    audio: Arc<DecodedAudio>,
    ranges: &[Range<usize>],
) -> Result<Option<Arc<DecodedAudio>>, String> {
    let ranges = merged_ranges(ranges)?;
    if ranges.is_empty() || audio.frames == 0 {
        return Ok(None);
    }
    match &audio.storage {
        AudioStorage::Contiguous(_) => {
            Ok(ranges_cover_frames(&ranges, audio.frames).then_some(audio))
        }
        AudioStorage::Windows(_) => Ok(None),
        AudioStorage::Blocks(blocks) => {
            if !blocks_cover_ranges(blocks, audio.channels, audio.frames, &ranges) {
                return Ok(None);
            }
            if ranges_cover_frames(&ranges, audio.frames) {
                return Ok(Some(audio));
            }
            Ok(sparse_audio_from_blocks(&audio, blocks, &ranges).map(Arc::new))
        }
    }
}

pub fn decode_audio_windows(
    path: impl AsRef<std::path::Path>,
    ranges: &[Range<usize>],
    previous: Option<&DecodedAudio>,
) -> Result<Option<Arc<DecodedAudio>>, String> {
    decode_audio_windows_with_cancels(path, ranges, previous, &[])
}

fn decode_audio_windows_with_cancels(
    path: impl AsRef<std::path::Path>,
    ranges: &[Range<usize>],
    previous: Option<&DecodedAudio>,
    cancels: &[&AtomicBool],
) -> Result<Option<Arc<DecodedAudio>>, String> {
    let ranges = merged_ranges(ranges)?;
    if ranges.is_empty() {
        return Ok(None);
    }

    if let Some(audio) = previous
        && let AudioStorage::Blocks(blocks) = &audio.storage
        && blocks_cover_ranges(blocks, audio.channels, audio.frames, &ranges)
        && let Some(audio) = sparse_audio_from_blocks(audio, blocks, &ranges)
    {
        return Ok(Some(Arc::new(audio)));
    }

    let previous_windows = previous
        .map(|audio| match &audio.storage {
            AudioStorage::Windows(windows) => windows.as_slice(),
            AudioStorage::Contiguous(_) | AudioStorage::Blocks(_) => &[],
        })
        .unwrap_or_default();
    let mut windows = Vec::new();
    let mut covered = Vec::new();
    for window in previous_windows {
        for range in &ranges {
            let start = window.source_start_sample().max(range.start);
            let end = window.covered_source_end_sample().min(range.end);
            if start >= end {
                continue;
            }
            let covered_range = start..end;
            covered.push(covered_range.clone());
            let data_end = window.source_start_sample() + window.sample_count();
            let contains_data = window.source_start_sample() >= start && data_end <= end;
            if contains_data {
                if !windows.iter().any(|existing| Arc::ptr_eq(existing, window)) {
                    windows.push(Arc::clone(window));
                }
            } else if let Some(window) = window.copy_source_window(covered_range) {
                windows.push(Arc::new(window));
            }
        }
    }
    windows.sort_by_key(|window| window.source_start_sample());

    let covered = merged_ranges(&covered)?;
    let missing = uncovered_ranges(&ranges, &covered);
    if !missing.is_empty() {
        let mut decoder = AudioFileDecoder::open(path.as_ref())?;
        for range in missing {
            windows.push(Arc::new(decoder.decode_range_with_cancels(range, cancels)?));
        }
        windows.sort_by_key(|window| window.source_start_sample());
    }
    if windows.is_empty() {
        return Ok(None);
    }
    Ok(Some(Arc::new(DecodedAudio::from_windows(windows)?)))
}

impl From<Arc<AudioData>> for DecodedAudio {
    fn from(data: Arc<AudioData>) -> Self {
        Self {
            channels: data.channels(),
            frames: data.sample_count(),
            voice_profile: Arc::default(),
            storage: AudioStorage::Contiguous(data),
        }
    }
}

impl AudioSampleSource for DecodedAudio {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_count(&self) -> usize {
        self.frames
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        match &self.storage {
            AudioStorage::Contiguous(data) => data.samples().get(index),
            AudioStorage::Blocks(blocks) => {
                let block_samples = BLOCK_FRAMES * usize::from(self.channels);
                blocks
                    .get(index / block_samples)?
                    .get(index % block_samples)
            }
            AudioStorage::Windows(windows) => {
                let channels = usize::from(self.channels);
                let frame = index / channels;
                let channel = index % channels;
                let window = audio_window_at(windows, frame)?;
                window.samples().get(
                    (frame - window.source_start_sample())
                        .saturating_mul(channels)
                        .saturating_add(channel),
                )
            }
        }
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        match &self.storage {
            AudioStorage::Contiguous(data) => data.sample_slice(range),
            AudioStorage::Blocks(blocks) => {
                let block_samples = BLOCK_FRAMES * usize::from(self.channels);
                let block = range.start / block_samples;
                let base = block * block_samples;
                blocks
                    .get(block)?
                    .get(range.start - base..range.end.checked_sub(base)?)
            }
            AudioStorage::Windows(windows) => {
                let channels = usize::from(self.channels);
                let first_frame = range.start / channels;
                let window = audio_window_at(windows, first_frame)?;
                let base = window.source_start_sample().checked_mul(channels)?;
                let end = window
                    .source_start_sample()
                    .checked_add(window.sample_count())?
                    .checked_mul(channels)?;
                if range.end > end {
                    return None;
                }
                window
                    .samples()
                    .get(range.start.checked_sub(base)?..range.end.checked_sub(base)?)
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioLoadProgress {
    pub ready_frames: usize,
    pub channels: Option<u16>,
    pub complete: bool,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
struct LoadState {
    progress: AudioLoadProgress,
    result: Option<LoadResult>,
}

type LoadResult = Result<Option<Arc<DecodedAudio>>, String>;

#[derive(Default)]
struct PendingBlocks {
    blocks: Vec<Arc<Vec<f32>>>,
    frames: usize,
    channels: Option<u16>,
    voice_profile: Arc<OnceLock<VoiceProfile>>,
}

impl PendingBlocks {
    fn append(&mut self, chunk: crate::AudioChunk) -> Result<(), String> {
        let channels = usize::from(chunk.channels);
        if channels == 0
            || self
                .channels
                .is_some_and(|previous| previous != chunk.channels)
            || chunk.source_start_sample != self.frames as u64
            || chunk.samples.is_empty()
            || chunk.samples.len() % channels != 0
            || chunk.samples.len() / channels > BLOCK_FRAMES
            || self
                .blocks
                .last()
                .is_some_and(|last| last.len() != BLOCK_FRAMES * channels)
        {
            return Err("Audio blocks are not contiguous complete sample frames".into());
        }
        self.channels = Some(chunk.channels);
        self.frames = self
            .frames
            .checked_add(chunk.samples.len() / channels)
            .ok_or_else(|| "Decoded audio is too long".to_string())?;
        self.blocks.push(Arc::new(chunk.samples));
        Ok(())
    }
}

#[derive(Clone)]
pub struct ProgressiveAudio {
    rx: watch::Receiver<LoadState>,
    // Full-track waiters must not wake for each published PCM block.
    complete: watch::Receiver<Option<LoadResult>>,
    pending: Arc<Mutex<PendingBlocks>>,
    source: Option<Arc<DeferredDecode>>,
}

#[derive(Default)]
struct CachedDecode {
    ranges: Vec<Range<usize>>,
    audio: Option<Arc<DecodedAudio>>,
    generation: u64,
}

struct DeferredDecode {
    path: PathBuf,
    cached_decode: Mutex<CachedDecode>,
    cache_generation: AtomicU64,
    range_decode_lock: Mutex<()>,
    started: AtomicBool,
    start: Mutex<Option<DeferredDecodeStart>>,
    runtime: tokio::runtime::Handle,
}

struct DeferredDecodeStart {
    path: PathBuf,
    label: String,
    progress: watch::Sender<LoadState>,
    complete: watch::Sender<Option<LoadResult>>,
    pending: Arc<Mutex<PendingBlocks>>,
}

impl ProgressiveAudio {
    pub fn none() -> Self {
        Self::ready(None)
    }

    pub fn ready(audio: Option<Arc<AudioData>>) -> Self {
        let audio = audio.map(|audio| Arc::new(DecodedAudio::from(audio)));
        let state = LoadState {
            progress: AudioLoadProgress {
                ready_frames: audio.as_ref().map_or(0, |audio| audio.sample_count()),
                channels: audio.as_ref().map(|audio| audio.channels()),
                complete: true,
                error: None,
            },
            result: Some(Ok(audio)),
        };
        let (_complete_tx, complete) = watch::channel(state.result.clone());
        let (_tx, rx) = watch::channel(state);
        Self {
            rx,
            complete,
            pending: Arc::default(),
            source: None,
        }
    }

    pub fn from_result(result: Result<Option<Arc<DecodedAudio>>, String>) -> Self {
        let audio = result.as_ref().ok().and_then(Option::as_ref);
        let state = LoadState {
            progress: AudioLoadProgress {
                ready_frames: audio.map_or(0, |audio| audio.sample_count()),
                channels: audio.map(|audio| audio.channels()),
                complete: result.is_ok(),
                error: result.as_ref().err().cloned(),
            },
            result: Some(result),
        };
        let (_complete_tx, complete) = watch::channel(state.result.clone());
        let (_tx, rx) = watch::channel(state);
        Self {
            rx,
            complete,
            pending: Arc::default(),
            source: None,
        }
    }

    pub fn spawn(path: PathBuf, label: String) -> Self {
        let loader = Self::deferred(path, label);
        loader.ensure_started();
        loader
    }

    pub fn deferred(path: PathBuf, label: String) -> Self {
        let (tx, rx) = watch::channel(LoadState::default());
        let (complete_tx, complete) = watch::channel(None);
        let pending = Arc::new(Mutex::new(PendingBlocks::default()));
        let source = Arc::new(DeferredDecode {
            path: path.clone(),
            cached_decode: Mutex::default(),
            cache_generation: AtomicU64::new(0),
            range_decode_lock: Mutex::new(()),
            started: AtomicBool::new(false),
            start: Mutex::new(Some(DeferredDecodeStart {
                path,
                label,
                progress: tx,
                complete: complete_tx,
                pending: Arc::clone(&pending),
            })),
            runtime: tokio::runtime::Handle::current(),
        });
        Self {
            rx,
            complete,
            pending,
            source: Some(source),
        }
    }

    pub fn deferred_with_decoded(
        path: PathBuf,
        label: String,
        audio: Arc<DecodedAudio>,
        ranges: Vec<Range<usize>>,
    ) -> Self {
        let loader = Self::deferred(path, label);
        if let Some(source) = &loader.source
            && let Ok(mut cached) = source.cached_decode.lock()
        {
            cached.ranges = ranges;
            cached.audio = Some(audio);
        }
        loader
    }

    pub fn is_started(&self) -> bool {
        self.source
            .as_ref()
            .is_none_or(|source| source.started.load(Ordering::Acquire))
    }

    pub fn source_path(&self) -> Option<std::path::PathBuf> {
        self.source.as_ref().map(|source| source.path.clone())
    }

    pub fn retain_cached_ranges(&self, required: &[(usize, usize)]) {
        if let Some(source) = &self.source
            && let Ok(mut cached) = source.cached_decode.lock()
        {
            cached.generation = source.cache_generation.fetch_add(1, Ordering::AcqRel) + 1;
            let ranges = required
                .iter()
                .map(|&(start, end)| start..end)
                .collect::<Vec<_>>();
            if ranges.is_empty() || cached.ranges != ranges {
                cached.audio = None;
                cached.ranges = ranges;
            }
        }
    }

    /// Decodes only the requested source ranges. Samples outside them are
    /// absent, which audio renderers read as silence.
    pub fn decode_ranges(
        &self,
        ranges: &[Range<usize>],
        previous: Option<&DecodedAudio>,
    ) -> Result<Option<Arc<DecodedAudio>>, String> {
        self.decode_ranges_with_cancel(ranges, previous, None)
    }

    pub fn decode_ranges_with_cancel(
        &self,
        ranges: &[Range<usize>],
        previous: Option<&DecodedAudio>,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Arc<DecodedAudio>>, String> {
        if let Some(source) = &self.source {
            let generation = source.cache_generation.fetch_add(1, Ordering::AcqRel) + 1;
            let _decode_guard = source
                .range_decode_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let cancels = cancel.into_iter().collect::<Vec<_>>();
            if cancels.iter().any(|cancel| cancel.load(Ordering::Relaxed)) {
                return Err("Cancelled".into());
            }
            let cached = source
                .cached_decode
                .lock()
                .ok()
                .and_then(|cached| cached.audio.clone());
            let cache_result = |result: &Option<Arc<DecodedAudio>>| {
                if let Ok(mut cached) = source.cached_decode.lock()
                    && !cancel.is_some_and(|flag| flag.load(Ordering::Acquire))
                    && (generation >= cached.generation
                        || (cached.audio.is_none() && cached.ranges == ranges))
                {
                    cached.audio.clone_from(result);
                    cached.generation = cached.generation.max(generation);
                    ranges.clone_into(&mut cached.ranges);
                }
            };
            if let Some(cached_audio) = cached.as_ref() {
                if let AudioStorage::Windows(windows) = &cached_audio.storage
                    && let Ok(merged) = merged_ranges(ranges)
                    && windows_tile_ranges_exactly(windows, &merged)
                {
                    let result = Some(Arc::clone(cached_audio));
                    cache_result(&result);
                    return Ok(result);
                }
                match reuse_decoded_audio_for_ranges(Arc::clone(cached_audio), ranges) {
                    Ok(Some(audio)) => {
                        let result = Some(audio);
                        cache_result(&result);
                        return Ok(result);
                    }
                    Ok(None) => {}
                    Err(error) => return Err(error),
                }
            }
            let result = decode_audio_windows_with_cancels(
                &source.path,
                ranges,
                cached.as_deref().or(previous),
                &cancels,
            )?;
            cache_result(&result);
            return Ok(result);
        }
        self.rx
            .borrow()
            .result
            .clone()
            .unwrap_or_else(|| Err("Audio loader has no decodable source".into()))
    }

    fn ensure_started(&self) {
        let Some(source) = &self.source else {
            return;
        };
        if source.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let start = source.start.lock().ok().and_then(|mut start| start.take());
        let Some(start) = start else {
            source.started.store(false, Ordering::Release);
            return;
        };
        source.runtime.spawn_blocking(move || {
            Self::decode_task(start);
        });
    }

    fn decode_task(start: DeferredDecodeStart) {
        let DeferredDecodeStart {
            path,
            label,
            progress,
            complete,
            pending,
        } = start;
        let result =
            Self::decode(path, &pending, &progress).map_err(|error| format!("{label} / {error}"));
        if result.is_err()
            && let Ok(mut pending) = pending.lock()
        {
            pending.blocks.clear();
        }
        let mut state = progress.borrow().clone();
        state.progress.complete = result.is_ok();
        state.progress.error = result.as_ref().err().cloned();
        if let Ok(audio) = &result {
            state.progress.ready_frames = audio.sample_count();
            state.progress.channels = Some(audio.channels());
        }
        state.result = Some(result.map(Some));
        let result = state.result.clone();
        progress.send_replace(state);
        complete.send_replace(result);
    }

    fn decode(
        path: PathBuf,
        pending: &Mutex<PendingBlocks>,
        tx: &watch::Sender<LoadState>,
    ) -> Result<Arc<DecodedAudio>, String> {
        let stream = AudioStream::open(&path, Arc::new(AtomicBool::new(false)))
            .map_err(|error| error.to_string())?;
        Self::decode_stream(stream, pending, tx)
    }

    fn decode_stream(
        mut stream: AudioStream,
        pending: &Mutex<PendingBlocks>,
        tx: &watch::Sender<LoadState>,
    ) -> Result<Arc<DecodedAudio>, String> {
        loop {
            if tx.is_closed() {
                return Err("Audio load no longer has readers".into());
            }
            match stream
                .read_chunk(BLOCK_FRAMES)
                .map_err(|error| error.to_string())?
            {
                ChunkRead::Chunk(chunk) => {
                    let progress = {
                        let mut pending = pending.lock().map_err(|error| error.to_string())?;
                        pending.append(chunk)?;
                        AudioLoadProgress {
                            ready_frames: pending.frames,
                            channels: pending.channels,
                            complete: false,
                            error: None,
                        }
                    };
                    tx.send_replace(LoadState {
                        progress,
                        result: None,
                    });
                }
                ChunkRead::Eof { next_sample } => {
                    let mut pending = pending.lock().map_err(|error| error.to_string())?;
                    if next_sample != pending.frames as u64 {
                        return Err("Audio EOF does not match the decoded sample count".into());
                    }
                    return Ok(Arc::new(DecodedAudio {
                        channels: stream.channels(),
                        frames: pending.frames,
                        voice_profile: pending.voice_profile.clone(),
                        storage: AudioStorage::Blocks(std::mem::take(&mut pending.blocks)),
                    }));
                }
            }
        }
    }

    pub fn progress(&self) -> AudioLoadProgress {
        let mut progress = self.rx.borrow().progress.clone();
        if !progress.complete && progress.error.is_none() && self.rx.has_changed().is_err() {
            progress.error = Some("Audio load task was dropped".into());
        }
        progress
    }

    pub fn try_voice_profile(&self) -> Result<Option<VoiceProfile>, String> {
        self.ensure_started();
        let result = self.rx.borrow().result.clone();
        if let Some(result) = result {
            return result
                .as_ref()
                .map(|audio| audio.as_ref().map(|audio| audio.voice_profile()))
                .map_err(Clone::clone);
        }
        let profile = self
            .pending
            .lock()
            .map_err(|error| error.to_string())?
            .voice_profile
            .clone();
        if let Some(profile) = profile.get() {
            return Ok(Some(*profile));
        }
        match self.try_window(0..VOICE_PROFILE_SAMPLES)? {
            AudioWindowRead::Ready(Some(window)) => Ok(Some(
                *profile.get_or_init(|| VoiceProfile::analyze(&window)),
            )),
            AudioWindowRead::Pending | AudioWindowRead::Ready(None) => Ok(None),
        }
    }

    pub async fn get(&self) -> Result<Option<Arc<DecodedAudio>>, String> {
        if let Some(source) = &self.source
            && let Some(audio) = source
                .cached_decode
                .lock()
                .ok()
                .and_then(|cached| cached.audio.clone())
            && decoded_audio_is_complete(&audio)
        {
            return Ok(Some(audio));
        }
        self.ensure_started();
        let mut rx = self.complete.clone();
        loop {
            if let Some(result) = rx.borrow_and_update().clone() {
                return result;
            }
            rx.changed()
                .await
                .map_err(|_| "Audio load task was dropped".to_string())?;
        }
    }

    pub fn try_window(&self, range: Range<usize>) -> Result<AudioWindowRead, String> {
        self.ensure_started();
        if range.start > range.end {
            return Err("Invalid audio sample range".into());
        }
        let state = {
            let state = self.rx.borrow();
            if state.result.is_none()
                && state.progress.error.is_none()
                && self.rx.has_changed().is_err()
            {
                return Err("Audio load task was dropped".into());
            }
            state.clone()
        };
        if let Some(result) = state.result {
            return result
                .map(|audio| AudioWindowRead::Ready(audio.map(AudioSampleWindow::complete)));
        }
        if let Some(error) = state.progress.error {
            return Err(error);
        }
        if range.end > state.progress.ready_frames {
            return Ok(AudioWindowRead::Pending);
        }
        let pending = self.pending.lock().map_err(|error| error.to_string())?;
        let first_block = range.start / BLOCK_FRAMES;
        let end_block = range.end.div_ceil(BLOCK_FRAMES);
        let Some(blocks) = pending.blocks.get(first_block..end_block) else {
            return Ok(AudioWindowRead::Pending);
        };
        let Some(channels) = pending.channels else {
            return Ok(AudioWindowRead::Pending);
        };
        let available =
            first_block * BLOCK_FRAMES..end_block.saturating_mul(BLOCK_FRAMES).min(pending.frames);
        Ok(AudioWindowRead::Ready(Some(AudioSampleWindow {
            storage: WindowStorage::Blocks {
                first_block,
                blocks: blocks.to_vec(),
            },
            channels,
            frames: available.end,
            available,
        })))
    }

    pub async fn window(&self, range: Range<usize>) -> Result<Option<AudioSampleWindow>, String> {
        self.ensure_started();
        let mut rx = self.rx.clone();
        loop {
            drop(rx.borrow_and_update());
            if let AudioWindowRead::Ready(window) = self.try_window(range.clone())? {
                return Ok(window);
            }
            rx.changed()
                .await
                .map_err(|_| "Audio load task was dropped".to_string())?;
        }
    }
}

pub enum AudioWindowRead {
    Pending,
    Ready(Option<AudioSampleWindow>),
}

// Pending windows use global source indices but retain only available_range;
// sample_count alone does not establish coverage or EOF for a mixer.
pub struct AudioSampleWindow {
    storage: WindowStorage,
    channels: u16,
    frames: usize,
    available: Range<usize>,
}

enum WindowStorage {
    Complete(Arc<DecodedAudio>),
    Blocks {
        first_block: usize,
        blocks: Vec<Arc<Vec<f32>>>,
    },
}

impl AudioSampleWindow {
    fn complete(audio: Arc<DecodedAudio>) -> Self {
        Self {
            channels: audio.channels(),
            frames: audio.sample_count(),
            available: 0..audio.sample_count(),
            storage: WindowStorage::Complete(audio),
        }
    }

    pub fn available_range(&self) -> Range<usize> {
        self.available.clone()
    }

    pub fn complete_sample_count(&self) -> Option<usize> {
        match &self.storage {
            WindowStorage::Complete(audio) => Some(audio.sample_count()),
            WindowStorage::Blocks { .. } => None,
        }
    }
}

impl AudioSampleSource for AudioSampleWindow {
    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_count(&self) -> usize {
        self.frames
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        match &self.storage {
            WindowStorage::Complete(audio) => audio.sample(index),
            WindowStorage::Blocks {
                first_block,
                blocks,
            } => {
                let block_samples = BLOCK_FRAMES * usize::from(self.channels);
                let block = (index / block_samples).checked_sub(*first_block)?;
                blocks.get(block)?.get(index % block_samples)
            }
        }
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        match &self.storage {
            WindowStorage::Complete(audio) => audio.sample_slice(range),
            WindowStorage::Blocks {
                first_block,
                blocks,
            } => {
                let block_samples = BLOCK_FRAMES * usize::from(self.channels);
                let block = range.start / block_samples;
                let base = block * block_samples;
                blocks
                    .get(block.checked_sub(*first_block)?)?
                    .get(range.start - base..range.end.checked_sub(base)?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, path::Path, time::Duration};

    fn wave(path: &Path, rate: u32, channels: u16) {
        let frames = rate * 3 + 17;
        let bytes = frames * u32::from(channels) * 2;
        let mut file = std::fs::File::create(path).unwrap();
        file.write_all(b"RIFF").unwrap();
        file.write_all(&(bytes + 36).to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        file.write_all(&16_u32.to_le_bytes()).unwrap();
        file.write_all(&1_u16.to_le_bytes()).unwrap();
        file.write_all(&channels.to_le_bytes()).unwrap();
        file.write_all(&rate.to_le_bytes()).unwrap();
        file.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())
            .unwrap();
        file.write_all(&(channels * 2).to_le_bytes()).unwrap();
        file.write_all(&16_u16.to_le_bytes()).unwrap();
        file.write_all(b"data").unwrap();
        file.write_all(&bytes.to_le_bytes()).unwrap();
        for frame in 0..frames {
            for channel in 0..channels {
                let sample = ((frame * 17 + u32::from(channel) * 971) % 60_000) as i32 - 30_000;
                file.write_all(&(sample as i16).to_le_bytes()).unwrap();
            }
        }
    }

    struct TestProducer {
        progress: watch::Sender<LoadState>,
        complete: watch::Sender<Option<LoadResult>>,
    }

    impl TestProducer {
        fn send_replace(&self, state: LoadState) {
            let result = state.result.clone();
            self.progress.send_replace(state);
            if result.is_some() {
                self.complete.send_replace(result);
            }
        }
    }

    fn controlled() -> (ProgressiveAudio, TestProducer) {
        let (tx, rx) = watch::channel(LoadState::default());
        let (complete_tx, complete) = watch::channel(None);
        (
            ProgressiveAudio {
                rx,
                complete,
                pending: Arc::default(),
                source: None,
            },
            TestProducer {
                progress: tx,
                complete: complete_tx,
            },
        )
    }

    fn append(loader: &ProgressiveAudio, tx: &TestProducer, frames: usize) {
        let mut pending = loader.pending.lock().unwrap();
        let start = pending.frames;
        pending
            .append(crate::AudioChunk {
                source_start_sample: start as u64,
                channels: 2,
                samples: (start * 2..(start + frames) * 2)
                    .map(|sample| sample as f32)
                    .collect(),
            })
            .unwrap();
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                ready_frames: pending.frames,
                channels: pending.channels,
                complete: false,
                error: None,
            },
            result: None,
        });
    }

    #[test]
    fn contiguous_frames_stop_at_storage_boundaries_and_the_short_tail() {
        let audio = DecodedAudio {
            storage: AudioStorage::Blocks(vec![
                Arc::new(vec![0.0; BLOCK_FRAMES * 2]),
                Arc::new(vec![0.0; 14]),
            ]),
            channels: 2,
            frames: BLOCK_FRAMES + 7,
            voice_profile: Arc::default(),
        };
        let flat = DecodedAudio::from(Arc::new(AudioData::from_samples(
            vec![0.0; audio.sample_count() * 2],
            2,
        )));
        assert_eq!(audio.contiguous_frames_from(BLOCK_FRAMES - 3), 3);
        assert_eq!(flat.contiguous_frames_from(BLOCK_FRAMES - 3), 10);
        for source in [&audio, &flat] {
            assert_eq!(source.contiguous_frames_from(BLOCK_FRAMES), 7);
            assert_eq!(source.contiguous_frames_from(BLOCK_FRAMES + 6), 1);
            assert_eq!(source.contiguous_frames_from(BLOCK_FRAMES + 7), 0);
            assert_eq!(source.contiguous_frames_from(usize::MAX), 0);
        }
    }

    #[test]
    fn reused_progressive_blocks_keep_only_overlapping_playback_ranges() {
        let first = Arc::new(vec![1.0; BLOCK_FRAMES]);
        let second = Arc::new(vec![2.0; BLOCK_FRAMES]);
        let third = Arc::new(vec![3.0; 10]);
        let first_weak = Arc::downgrade(&first);
        let second_weak = Arc::downgrade(&second);
        let third_weak = Arc::downgrade(&third);
        let audio = Arc::new(DecodedAudio {
            storage: AudioStorage::Blocks(vec![first, second, third]),
            channels: 1,
            frames: BLOCK_FRAMES * 2 + 10,
            voice_profile: Arc::default(),
        });

        let range = BLOCK_FRAMES + 3..BLOCK_FRAMES + 8;
        let reused = reuse_decoded_audio_for_ranges(audio.clone(), std::slice::from_ref(&range))
            .unwrap()
            .unwrap();
        assert!(!Arc::ptr_eq(&audio, &reused));
        assert_eq!(reused.sample(0), None);
        assert_eq!(reused.sample(BLOCK_FRAMES + 3), Some(&2.0));
        assert_eq!(reused.sample(BLOCK_FRAMES + 9), Some(&2.0));
        assert_eq!(
            reused
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            BLOCK_FRAMES
        );
        drop(audio);
        assert!(first_weak.upgrade().is_none());
        assert!(second_weak.upgrade().is_some());
        assert!(third_weak.upgrade().is_none());

        let full_range = 0..BLOCK_FRAMES * 2 + 10;
        let full =
            reuse_decoded_audio_for_ranges(reused.clone(), std::slice::from_ref(&full_range));
        assert!(full.unwrap().is_none());
    }

    #[test]
    fn reused_progressive_blocks_return_the_original_when_fully_covered() {
        let audio = Arc::new(DecodedAudio {
            storage: AudioStorage::Blocks(vec![Arc::new(vec![1.0; 32])]),
            channels: 1,
            frames: 32,
            voice_profile: Arc::default(),
        });
        let range = 0..32;
        let reused = reuse_decoded_audio_for_ranges(audio.clone(), std::slice::from_ref(&range))
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&audio, &reused));
    }

    #[test]
    fn ranged_decode_resident_samples_scale_with_edit_not_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let full = AudioData::from_file(&path).unwrap();
        let range = rate..rate + rate / 10;
        let audio = decode_audio_windows(&path, std::slice::from_ref(&range), None)
            .unwrap()
            .unwrap();

        assert_eq!(
            audio
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            rate / 10
        );
        assert!(audio.sample(0).is_none());
        assert!(audio.sample((rate - 1).max(0)).is_none());
        for offset in [0, 1, 2_399, 4_799] {
            assert_eq!(
                audio.sample(rate + offset),
                full.sample(rate + offset),
                "sample offset {offset}"
            );
        }
        assert!(audio.sample(rate + rate / 10).is_none());

        let eof = full.sample_count();
        let eof_range = eof - 100..eof + 100;
        let eof_audio = decode_audio_windows(&path, std::slice::from_ref(&eof_range), None)
            .unwrap()
            .unwrap();
        assert_eq!(eof_audio.sample_count(), full.sample_count());
    }

    #[test]
    fn stereo_windows_preserve_global_interleaved_indices() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 2);
        let full = AudioData::from_file(&path).unwrap();
        let audio = decode_audio_windows(&path, &[100..200, 300..400], None)
            .unwrap()
            .unwrap();

        assert_eq!(
            audio
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            400
        );
        for frame in [100, 101, 199, 300, 399] {
            for channel in 0..2 {
                let index = frame * 2 + channel;
                assert_eq!(audio.sample(index), full.sample(index), "{index}");
            }
        }
        for index in [0, 199, 400, 401, 599, 800] {
            assert_eq!(audio.sample(index), None, "{index}");
        }
        assert_eq!(
            audio.sample_slice(100 * 2..110 * 2),
            full.sample_slice(100 * 2..110 * 2)
        );
        assert_eq!(audio.sample_slice(150 * 2..350 * 2), None);
        assert_eq!(audio.contiguous_frames_from(100), 100);
        assert_eq!(audio.contiguous_frames_from(200), 0);
        assert_eq!(audio.contiguous_frames_from(300), 100);
    }

    #[test]
    fn ranged_decode_reuses_covered_windows_when_the_edit_grows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let first_range = rate..rate + rate / 10;
        let first = decode_audio_windows(&path, std::slice::from_ref(&first_range), None)
            .unwrap()
            .unwrap();
        let extended_range = rate..rate + rate / 5;
        let extended = decode_audio_windows(
            &path,
            std::slice::from_ref(&extended_range),
            Some(first.as_ref()),
        )
        .unwrap()
        .unwrap();

        assert_eq!(first.sample_slices().count(), 1);
        assert_eq!(extended.sample_slices().count(), 2);
        assert_eq!(
            extended
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            rate / 5
        );
    }

    #[test]
    fn ranged_decode_drops_unneeded_samples_when_the_edit_shrinks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let first_range = 0..rate * 2;
        let first = decode_audio_windows(&path, std::slice::from_ref(&first_range), None)
            .unwrap()
            .unwrap();
        let shrunk_range = rate..rate + rate / 10;
        let shrunk = decode_audio_windows(
            &path,
            std::slice::from_ref(&shrunk_range),
            Some(first.as_ref()),
        )
        .unwrap()
        .unwrap();
        let full = AudioData::from_file(&path).unwrap();

        assert_eq!(
            shrunk
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            rate / 10
        );
        assert_eq!(shrunk.sample(rate), full.sample(rate));
        assert!(shrunk.sample(rate - 1).is_none());
        assert!(shrunk.sample(rate + rate / 10).is_none());
    }

    #[tokio::test]
    async fn ranged_decode_honours_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let loader = ProgressiveAudio::deferred(path, "cancelled range".into());
        let cancel = AtomicBool::new(true);
        let range = 0..rate;
        let result =
            loader.decode_ranges_with_cancel(std::slice::from_ref(&range), None, Some(&cancel));
        assert!(matches!(result, Err(error) if error == "Cancelled"));
    }

    #[tokio::test]
    async fn cached_ranged_decode_serves_a_restart_without_reading_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let range = rate..rate + rate / 10;
        let loader = ProgressiveAudio::deferred(path.clone(), "restart cache".into());
        let first = loader
            .decode_ranges(std::slice::from_ref(&range), None)
            .unwrap()
            .unwrap();

        std::fs::remove_file(&path).unwrap();
        let restarted = loader
            .clone()
            .decode_ranges(std::slice::from_ref(&range), None)
            .unwrap()
            .unwrap();

        assert!(Arc::ptr_eq(&restarted, &first));
        assert_eq!(restarted.sample(rate), first.sample(rate));

        let split_ranges = [rate..rate + rate / 20, rate + rate / 20..rate + rate / 10];
        let split = loader
            .clone()
            .decode_ranges(&split_ranges, None)
            .unwrap()
            .unwrap();
        assert!(Arc::ptr_eq(&split, &first));
        assert_eq!(
            restarted
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            rate / 10
        );
    }

    #[tokio::test]
    async fn idle_trim_prevents_an_older_decode_from_refilling_the_cache() {
        assert_trim_during_decode(false);
    }

    #[tokio::test]
    async fn current_decode_survives_a_late_trim_notification() {
        assert_trim_during_decode(true);
    }

    fn assert_trim_during_decode(current: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("warmup.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let loader = ProgressiveAudio::deferred(path, "warmup".into());
        let source = loader.source.as_ref().unwrap();
        let worker = {
            let guard = source.range_decode_lock.lock().unwrap();
            let reader = loader.clone();
            let worker = std::thread::spawn(move || {
                let range = 0..AudioData::SAMPLE_RATE as usize;
                reader.decode_ranges(std::slice::from_ref(&range), None)
            });
            let start = std::time::Instant::now();
            while source.cache_generation.load(Ordering::Acquire) == 0 {
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
                std::thread::yield_now();
            }
            let end = AudioData::SAMPLE_RATE as usize;
            loader.retain_cached_ranges(&[(0, if current { end } else { end / 2 })]);
            drop(guard);
            worker
        };
        let decoded = worker.join().unwrap().unwrap().unwrap();
        assert_eq!(
            source.cached_decode.lock().unwrap().audio.is_some(),
            current
        );
        if current {
            let range = 0..AudioData::SAMPLE_RATE as usize;
            loader.retain_cached_ranges(&[(range.start, range.end)]);
            let replay = loader
                .decode_ranges(std::slice::from_ref(&range), None)
                .unwrap()
                .unwrap();
            assert!(Arc::ptr_eq(&decoded, &replay));
        }
    }

    #[tokio::test]
    async fn matching_trim_preserves_completed_audio_until_the_range_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("completed.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let end = AudioData::SAMPLE_RATE as usize;
        let ranges = std::iter::once(0..end).collect::<Vec<_>>();
        let audio = decode_audio_windows(&path, &ranges, None).unwrap().unwrap();
        let cached = Arc::downgrade(&audio);
        let loader = ProgressiveAudio::deferred_with_decoded(path, "mic".into(), audio, ranges);
        loader.retain_cached_ranges(&[(0, end)]);
        assert!(cached.upgrade().is_some());
        loader.retain_cached_ranges(&[(0, end / 2)]);
        assert!(cached.upgrade().is_none());
    }

    #[tokio::test]
    async fn invalidating_idle_prewarm_releases_pcm_without_another_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("idle.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let loader = ProgressiveAudio::deferred(path, "idle".into());
        let range = 0..AudioData::SAMPLE_RATE as usize;
        let audio = loader
            .decode_ranges(std::slice::from_ref(&range), None)
            .unwrap()
            .unwrap();
        let cached = Arc::downgrade(&audio);
        drop(audio);
        assert!(cached.upgrade().is_some());
        loader.retain_cached_ranges(&[]);
        assert!(cached.upgrade().is_none());
    }

    #[tokio::test]
    async fn cached_ranged_decode_shrinks_and_invalidates_with_edit_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        wave(&path, AudioData::SAMPLE_RATE, 1);
        let rate = AudioData::SAMPLE_RATE as usize;
        let loader = ProgressiveAudio::deferred(path.clone(), "edit cache".into());
        let first_range = 0..rate * 2;
        let first = loader
            .decode_ranges(std::slice::from_ref(&first_range), None)
            .unwrap()
            .unwrap();
        let first_window = match &first.storage {
            AudioStorage::Windows(windows) => Arc::downgrade(&windows[0]),
            AudioStorage::Contiguous(_) | AudioStorage::Blocks(_) => {
                panic!("ranged decode should use windows")
            }
        };

        std::fs::remove_file(&path).unwrap();
        let shrunk_range = rate..rate + rate / 10;
        let shrunk = loader
            .clone()
            .decode_ranges(std::slice::from_ref(&shrunk_range), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            shrunk
                .sample_slices()
                .map(|slice| slice.len())
                .sum::<usize>(),
            rate / 10
        );
        assert!(shrunk.sample(rate - 1).is_none());
        drop(first);
        assert!(first_window.upgrade().is_none());

        let shrunk_window = match &shrunk.storage {
            AudioStorage::Windows(windows) => Arc::downgrade(&windows[0]),
            AudioStorage::Contiguous(_) | AudioStorage::Blocks(_) => {
                panic!("ranged decode should use windows")
            }
        };
        let empty: [Range<usize>; 0] = [];
        assert!(loader.decode_ranges(&empty, None).unwrap().is_none());
        drop(shrunk);
        assert!(shrunk_window.upgrade().is_none());
    }

    #[test]
    fn pending_window_reports_only_retained_blocks_and_never_implies_eof() {
        let (loader, tx) = controlled();
        assert!(matches!(
            loader.try_window(0..100).unwrap(),
            AudioWindowRead::Pending
        ));
        for _ in 0..3 {
            append(&loader, &tx, BLOCK_FRAMES);
        }
        let AudioWindowRead::Ready(Some(window)) = loader
            .try_window(BLOCK_FRAMES + 17..BLOCK_FRAMES + 117)
            .unwrap()
        else {
            panic!("Published samples were not ready");
        };
        assert_eq!(window.available_range(), BLOCK_FRAMES..BLOCK_FRAMES * 2);
        assert_eq!(window.sample_count(), BLOCK_FRAMES * 2);
        assert_eq!(window.complete_sample_count(), None);
        assert!(window.sample(BLOCK_FRAMES * 2 - 1).is_none());
        assert!(window.sample(BLOCK_FRAMES * 4).is_none());
        let pending = loader.pending.lock().unwrap();
        assert_eq!(Arc::strong_count(&pending.blocks[0]), 1);
        assert_eq!(Arc::strong_count(&pending.blocks[1]), 2);
        assert_eq!(Arc::strong_count(&pending.blocks[2]), 1);
        assert!(std::ptr::eq(
            window.sample(BLOCK_FRAMES * 2).unwrap(),
            &pending.blocks[1][0]
        ));
        drop(pending);
        append(&loader, &tx, BLOCK_FRAMES);
        assert_eq!(window.available_range(), BLOCK_FRAMES..BLOCK_FRAMES * 2);
        assert_eq!(window.sample_count(), BLOCK_FRAMES * 2);
        assert!(matches!(
            loader
                .try_window(BLOCK_FRAMES * 4 - 1..BLOCK_FRAMES * 4 + 1)
                .unwrap(),
            AudioWindowRead::Pending
        ));
    }

    #[test]
    fn moving_blocks_to_completion_does_not_publish_a_gap_as_silence() {
        let (loader, tx) = controlled();
        append(&loader, &tx, BLOCK_FRAMES);
        let audio = {
            let mut pending = loader.pending.lock().unwrap();
            Arc::new(DecodedAudio {
                channels: 2,
                frames: pending.frames,
                voice_profile: pending.voice_profile.clone(),
                storage: AudioStorage::Blocks(std::mem::take(&mut pending.blocks)),
            })
        };
        assert!(matches!(
            loader.try_window(0..100).unwrap(),
            AudioWindowRead::Pending
        ));
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                ready_frames: BLOCK_FRAMES,
                channels: Some(2),
                complete: true,
                error: None,
            },
            result: Some(Ok(Some(audio))),
        });
        let AudioWindowRead::Ready(Some(window)) = loader
            .try_window(BLOCK_FRAMES - 3..BLOCK_FRAMES + 3)
            .unwrap()
        else {
            panic!("Completed samples were not ready");
        };
        assert_eq!(window.available_range(), 0..BLOCK_FRAMES);
        assert_eq!(window.complete_sample_count(), Some(BLOCK_FRAMES));
        assert_eq!(
            window.sample(BLOCK_FRAMES * 2 - 1),
            Some(&((BLOCK_FRAMES * 2 - 1) as f32))
        );
        assert!(window.sample(BLOCK_FRAMES * 2).is_none());
    }

    #[test]
    fn nonblocking_window_distinguishes_absence_failure_and_dropped_producers() {
        assert!(matches!(
            ProgressiveAudio::none().try_window(0..100).unwrap(),
            AudioWindowRead::Ready(None)
        ));
        let (loader, tx) = controlled();
        append(&loader, &tx, BLOCK_FRAMES);
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                error: Some("corrupt tail".into()),
                ..loader.progress()
            },
            result: Some(Err("corrupt tail".into())),
        });
        assert_eq!(
            loader.try_window(0..100).err().as_deref(),
            Some("corrupt tail")
        );
        let (loader, tx) = controlled();
        append(&loader, &tx, BLOCK_FRAMES);
        drop(tx);
        assert_eq!(
            loader.try_window(0..100).err().as_deref(),
            Some("Audio load task was dropped")
        );
        assert_eq!(
            loader
                .try_window(Range { start: 2, end: 1 })
                .err()
                .as_deref(),
            Some("Invalid audio sample range")
        );
    }

    #[test]
    fn terminal_publication_and_sender_drop_cannot_erase_successful_samples() {
        let audio = Arc::new(DecodedAudio::from(Arc::new(AudioData::from_raw_f32(
            vec![0.25, -0.5, 0.75, 1.0],
            2,
        ))));
        for _ in 0..512 {
            let (loader, tx) = controlled();
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                let barrier = &barrier;
                let expected = audio.clone();
                let worker = scope.spawn(move || {
                    barrier.wait();
                    tx.send_replace(LoadState {
                        progress: AudioLoadProgress {
                            ready_frames: 2,
                            channels: Some(2),
                            complete: true,
                            error: None,
                        },
                        result: Some(Ok(Some(expected))),
                    });
                });
                barrier.wait();
                let window = loop {
                    match loader.try_window(0..2).unwrap() {
                        AudioWindowRead::Pending => std::thread::yield_now(),
                        AudioWindowRead::Ready(Some(window)) => break window,
                        AudioWindowRead::Ready(None) => panic!("Completed audio was lost"),
                    }
                };
                worker.join().unwrap();
                assert_eq!(window.complete_sample_count(), Some(2));
                assert!(std::ptr::eq(
                    window.sample(0).unwrap(),
                    audio.sample(0).unwrap()
                ));
            });
        }
    }

    #[test]
    fn short_pending_tail_and_empty_ranges_do_not_claim_future_samples() {
        let (loader, tx) = controlled();
        assert!(matches!(
            loader.try_window(usize::MAX..usize::MAX).unwrap(),
            AudioWindowRead::Pending
        ));
        append(&loader, &tx, BLOCK_FRAMES);
        append(&loader, &tx, 17);
        let AudioWindowRead::Ready(Some(window)) =
            loader.try_window(BLOCK_FRAMES..BLOCK_FRAMES + 17).unwrap()
        else {
            panic!("Published tail samples were not ready");
        };
        assert_eq!(window.available_range(), BLOCK_FRAMES..BLOCK_FRAMES + 17);
        assert_eq!(window.sample_count(), BLOCK_FRAMES + 17);
        assert_eq!(window.complete_sample_count(), None);
        assert!(window.sample((BLOCK_FRAMES + 17) * 2).is_none());
        assert!(matches!(
            loader.try_window(BLOCK_FRAMES..BLOCK_FRAMES + 18).unwrap(),
            AudioWindowRead::Pending
        ));
        for at in [0, BLOCK_FRAMES] {
            let AudioWindowRead::Ready(Some(window)) = loader.try_window(at..at).unwrap() else {
                panic!("Empty published range was not ready");
            };
            assert_eq!(window.available_range(), at..at);
            assert_eq!(window.complete_sample_count(), None);
            assert!(window.sample(at * 2).is_none());
        }
        let complete =
            ProgressiveAudio::ready(Some(Arc::new(AudioData::from_raw_f32(vec![0.25, -0.5], 2))));
        for range in [0..0, usize::MAX..usize::MAX, usize::MAX - 1..usize::MAX] {
            let AudioWindowRead::Ready(Some(window)) = complete.try_window(range).unwrap() else {
                panic!("Completed source bounds were not ready");
            };
            assert_eq!(window.available_range(), 0..1);
            assert_eq!(window.complete_sample_count(), Some(1));
            assert!(window.sample(usize::MAX).is_none());
        }
    }

    #[test]
    fn pending_windows_mix_exact_samples_across_blocks_with_offsets_and_stereo_modes() {
        for channels in [1, 2] {
            let samples = (0..BLOCK_FRAMES * 3 * usize::from(channels))
                .map(|index| ((index * 97 % 127) as f32 - 63.0) / 80.0)
                .collect::<Vec<_>>();
            let reference = AudioData::from_raw_f32(samples.clone(), channels);
            let (loader, tx) = controlled();
            for chunk in samples.chunks(BLOCK_FRAMES * usize::from(channels)) {
                let mut pending = loader.pending.lock().unwrap();
                let source_start_sample = pending.frames as u64;
                pending
                    .append(crate::AudioChunk {
                        source_start_sample,
                        channels,
                        samples: chunk.to_vec(),
                    })
                    .unwrap();
                tx.send_replace(LoadState {
                    progress: AudioLoadProgress {
                        ready_frames: pending.frames,
                        channels: pending.channels,
                        complete: false,
                        error: None,
                    },
                    result: None,
                });
            }
            let AudioWindowRead::Ready(Some(window)) = loader
                .try_window(BLOCK_FRAMES - 100..BLOCK_FRAMES + 700)
                .unwrap()
            else {
                panic!("Published samples were not ready");
            };
            assert_eq!(window.complete_sample_count(), None);
            for (offset, mode) in [(-17, 0), (0, 1), (17, 2)] {
                let stereo_mode = || match mode {
                    1 => crate::StereoMode::MonoL,
                    2 => crate::StereoMode::MonoR,
                    _ => crate::StereoMode::Stereo,
                };
                let mut expected = vec![13.0_f32; 1_028];
                let mut actual = expected.clone();
                let expected_frames = crate::render_audio(
                    &[crate::AudioRendererTrack {
                        data: &reference,
                        gain: -4.0,
                        stereo_mode: stereo_mode(),
                        offset,
                    }],
                    BLOCK_FRAMES - 50,
                    512,
                    2,
                    &mut expected,
                );
                let actual_frames = crate::render_audio(
                    &[crate::AudioRendererTrack {
                        data: &window,
                        gain: -4.0,
                        stereo_mode: stereo_mode(),
                        offset,
                    }],
                    BLOCK_FRAMES - 50,
                    512,
                    2,
                    &mut actual,
                );
                assert_eq!(actual_frames, expected_frames);
                assert_eq!(
                    actual
                        .iter()
                        .map(|value| value.to_bits())
                        .collect::<Vec<_>>(),
                    expected
                        .iter()
                        .map(|value| value.to_bits())
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    #[tokio::test]
    async fn blocks_match_full_decode_and_waveforms_for_mono_stereo_and_surround() {
        let directory = tempfile::tempdir().unwrap();
        for rate in [16_000, 44_100, 48_000, 96_000] {
            for channels in [1, 2, 6] {
                let path = directory.path().join(format!("{rate}-{channels}.wav"));
                wave(&path, rate, channels);
                let reference = AudioData::from_file(&path).unwrap();
                let loader = ProgressiveAudio::spawn(path, "test".into());
                let first = loader.window(0..480).await.unwrap().unwrap();
                for index in 0..480 * usize::from(reference.channels()) {
                    assert_eq!(
                        first.sample(index).unwrap().to_bits(),
                        reference.samples()[index].to_bits()
                    );
                }
                let audio = loader.get().await.unwrap().unwrap();
                assert_eq!(audio.channels(), reference.channels());
                assert_eq!(audio.sample_count(), reference.sample_count());
                assert_eq!(
                    audio.sample_slices().flatten().count(),
                    reference.samples().len()
                );
                for (index, sample) in reference.samples().iter().enumerate() {
                    assert_eq!(
                        audio.sample(index).unwrap().to_bits(),
                        sample.to_bits(),
                        "{rate}/{channels} at {index}"
                    );
                }
                assert!(audio.sample(reference.samples().len()).is_none());
                let expected = reference
                    .samples()
                    .chunks(4_800 * usize::from(reference.channels()))
                    .map(|chunk| {
                        let sum = chunk.iter().fold(0.0_f32, |sum, sample| sum + sample.abs());
                        let average = sum / chunk.len() as f32;
                        if average > 0.0 {
                            20.0 * average.log10()
                        } else {
                            -60.0
                        }
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    waveform_peaks(audio.sample_slices(), audio.channels()),
                    expected
                );
                for (position, offset, mode) in [
                    (0, -17, 0),
                    (BLOCK_FRAMES - 3, 0, 1),
                    (BLOCK_FRAMES + 7, 11, 2),
                    (reference.sample_count() - 3, 0, 0),
                ] {
                    let stereo_mode = || match mode {
                        1 => crate::StereoMode::MonoL,
                        2 => crate::StereoMode::MonoR,
                        _ => crate::StereoMode::Stereo,
                    };
                    let mut expected = vec![0.0_f32; 1_024];
                    let mut actual = expected.clone();
                    let expected_frames = crate::render_audio(
                        &[crate::AudioRendererTrack {
                            data: &reference,
                            gain: -4.0,
                            stereo_mode: stereo_mode(),
                            offset,
                        }],
                        position,
                        512,
                        0,
                        &mut expected,
                    );
                    let actual_frames = crate::render_audio(
                        &[crate::AudioRendererTrack {
                            data: audio.as_ref(),
                            gain: -4.0,
                            stereo_mode: stereo_mode(),
                            offset,
                        }],
                        position,
                        512,
                        0,
                        &mut actual,
                    );
                    assert_eq!(actual_frames, expected_frames);
                    assert!(
                        actual
                            .iter()
                            .zip(&expected)
                            .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
                    );
                }
                assert_eq!(
                    loader.progress(),
                    AudioLoadProgress {
                        ready_frames: reference.sample_count(),
                        channels: Some(reference.channels()),
                        complete: true,
                        error: None,
                    }
                );
                let tail = loader
                    .window(reference.sample_count() - 1..reference.sample_count() + 480)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(tail.sample_count(), reference.sample_count());
                assert_eq!(
                    tail.sample(reference.samples().len() - 1),
                    reference.samples().last()
                );
                assert!(tail.sample(reference.samples().len()).is_none());
            }
        }
    }

    #[tokio::test]
    async fn range_waits_for_every_requested_sample_and_survives_publication_without_copying() {
        let (loader, tx) = controlled();
        append(&loader, &tx, BLOCK_FRAMES);
        let first = loader.window(0..100).await.unwrap().unwrap();
        assert!(!loader.progress().complete);
        let mut requested = Box::pin(loader.window(BLOCK_FRAMES - 3..BLOCK_FRAMES + 3));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut requested)
                .await
                .is_err()
        );
        append(&loader, &tx, BLOCK_FRAMES);
        let second = requested.await.unwrap().unwrap();
        for index in (BLOCK_FRAMES - 3) * 2..(BLOCK_FRAMES + 3) * 2 {
            assert_eq!(second.sample(index), Some(&(index as f32)));
        }
        let audio = {
            let mut pending = loader.pending.lock().unwrap();
            Arc::new(DecodedAudio {
                channels: 2,
                frames: pending.frames,
                voice_profile: pending.voice_profile.clone(),
                storage: AudioStorage::Blocks(std::mem::take(&mut pending.blocks)),
            })
        };
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                ready_frames: audio.frames,
                channels: Some(2),
                complete: true,
                error: None,
            },
            result: Some(Ok(Some(audio.clone()))),
        });
        assert!(std::ptr::eq(
            first.sample(0).unwrap(),
            audio.sample(0).unwrap()
        ));
        assert!(std::ptr::eq(
            second.sample(BLOCK_FRAMES * 2).unwrap(),
            audio.sample(BLOCK_FRAMES * 2).unwrap()
        ));
        assert_eq!(
            loader.get().await.unwrap().unwrap().sample_count(),
            BLOCK_FRAMES * 2
        );
    }

    #[tokio::test]
    async fn failed_or_dropped_producer_never_becomes_silence_or_success() {
        let (loader, tx) = controlled();
        append(&loader, &tx, BLOCK_FRAMES);
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                error: Some("failed source".into()),
                ..loader.progress()
            },
            result: Some(Err("failed source".into())),
        });
        assert!(loader.window(0..1).await.is_err());
        assert!(loader.get().await.is_err());
        let (loader, tx) = controlled();
        drop(tx);
        assert!(loader.progress().error.is_some());
        assert!(loader.window(0..1).await.is_err());
        assert!(loader.get().await.is_err());
        let missing = ProgressiveAudio::spawn(
            PathBuf::from("/missing-cap-progressive-audio.wav"),
            "missing".into(),
        );
        assert!(missing.get().await.is_err());
        assert!(missing.progress().error.is_some());
        assert!(!missing.progress().complete);
    }

    #[test]
    fn waiting_for_completion_does_not_wake_for_partial_blocks() {
        use std::{
            future::Future,
            sync::atomic::{AtomicUsize, Ordering},
            task::{Context, Poll, Wake, Waker},
        };

        struct WakeCount(AtomicUsize);
        impl Wake for WakeCount {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let (loader, tx) = controlled();
        let count = Arc::new(WakeCount(AtomicUsize::new(0)));
        let waker = Waker::from(count.clone());
        let mut context = Context::from_waker(&waker);
        let mut completion = Box::pin(loader.get());
        assert!(completion.as_mut().poll(&mut context).is_pending());
        for _ in 0..8 {
            append(&loader, &tx, BLOCK_FRAMES);
        }
        assert_eq!(count.0.load(Ordering::Relaxed), 0);
        tx.send_replace(LoadState {
            progress: AudioLoadProgress {
                error: Some("test failure".into()),
                ..loader.progress()
            },
            result: Some(Err("test failure".into())),
        });
        assert_eq!(count.0.load(Ordering::Relaxed), 1);
        assert!(matches!(
            completion.as_mut().poll(&mut context),
            Poll::Ready(Err(_))
        ));
    }

    #[tokio::test]
    async fn absent_and_predecoded_tracks_are_ready_without_a_worker() {
        let loader = ProgressiveAudio::none();
        assert!(loader.get().await.unwrap().is_none());
        assert!(loader.window(0..100).await.unwrap().is_none());
        assert!(loader.progress().complete);
        let data = Arc::new(AudioData::from_raw_f32(vec![0.25, -0.5, 0.75, 1.0], 2));
        let loader = ProgressiveAudio::ready(Some(data.clone()));
        let audio = loader.get().await.unwrap().unwrap();
        assert!(std::ptr::eq(audio.sample(0).unwrap(), &data.samples()[0]));
        assert!(loader.window(Range { start: 2, end: 1 }).await.is_err());
    }

    #[tokio::test]
    async fn truncated_inputs_preserve_full_decoders_success_or_failure() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original.wav");
        wave(&original, 44_100, 2);
        let bytes = std::fs::read(original).unwrap();
        for length in [0, 24, 44, 47, 4_097, bytes.len() - 1, bytes.len() - 1_001] {
            let path = directory.path().join(format!("truncated-{length}.wav"));
            std::fs::write(&path, &bytes[..length]).unwrap();
            let reference = AudioData::from_file(&path);
            let candidate = ProgressiveAudio::spawn(path, "truncated".into())
                .get()
                .await;
            assert_eq!(reference.is_ok(), candidate.is_ok(), "length {length}");
            if let (Ok(reference), Ok(Some(candidate))) = (reference, candidate) {
                assert_eq!(reference.sample_count(), candidate.sample_count());
                for (index, sample) in reference.samples().iter().enumerate() {
                    assert_eq!(
                        candidate.sample(index).unwrap().to_bits(),
                        sample.to_bits(),
                        "length {length} at {index}"
                    );
                }
            }
        }
    }

    #[test]
    fn discontinuities_partial_channels_and_short_interior_blocks_are_rejected() {
        for (start, channels, count) in [
            (1, 2, 4),
            (0, 0, 4),
            (0, 2, 3),
            (0, 2, 0),
            (0, 2, BLOCK_FRAMES * 2 + 2),
        ] {
            let mut pending = PendingBlocks::default();
            assert!(
                pending
                    .append(crate::AudioChunk {
                        source_start_sample: start,
                        channels,
                        samples: vec![0.0; count]
                    })
                    .is_err()
            );
        }
        let mut pending = PendingBlocks::default();
        pending
            .append(crate::AudioChunk {
                source_start_sample: 0,
                channels: 2,
                samples: vec![0.0; 8],
            })
            .unwrap();
        assert!(
            pending
                .append(crate::AudioChunk {
                    source_start_sample: 4,
                    channels: 2,
                    samples: vec![0.0; 8]
                })
                .is_err()
        );
        assert!(
            pending
                .append(crate::AudioChunk {
                    source_start_sample: 4,
                    channels: 1,
                    samples: vec![0.0; 8]
                })
                .is_err()
        );
    }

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

    fn sequential_waveform_peaks(samples: &[f32], channels: u16) -> Vec<f32> {
        let window_samples = 4_800 * usize::from(channels.max(1));
        samples
            .chunks(window_samples)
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

    fn assert_peak_bits(actual: &[f32], expected: &[f32], channels: u16, block_len: usize) {
        assert_eq!(actual.len(), expected.len(), "{channels} {block_len}");
        for (index, (actual, expected)) in actual.iter().zip(expected).enumerate() {
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "{channels} {block_len} at {index}"
            );
        }
    }

    #[test]
    fn waveform_pairs_match_sequential_bits_at_window_and_block_edges() {
        for channels in [0, 1, 2, 6] {
            let window = 4_800 * usize::from(channels.max(1));
            for length in [
                2 * window - 1,
                2 * window,
                2 * window + 1,
                3 * window + 7,
                4 * window - 1,
                4 * window,
                4 * window + 1,
                6 * window - 1,
                6 * window,
                6 * window + 17,
                8 * window - 1,
                8 * window,
                9 * window + 1,
                10 * window - 1,
                10 * window,
                12 * window + 1,
            ] {
                for nonfinite in [false, true] {
                    let mut source = xorshift_samples(length);
                    if nonfinite {
                        for (index, value) in [
                            (0, -0.0),
                            (window - 1, f32::from_bits(0x7fc0_0123)),
                            (window, f32::INFINITY),
                            (window + 1, f32::NEG_INFINITY),
                        ] {
                            source[index] = value;
                        }
                    }
                    let expected = sequential_waveform_peaks(&source, channels);
                    for block in [
                        2 * window,
                        2 * window + 1,
                        4 * window,
                        6 * window,
                        8 * window,
                        9 * window,
                        12 * window,
                        32_768 * usize::from(channels.max(1)),
                    ] {
                        let slices: Vec<_> = source.chunks(block).collect();
                        assert_peak_bits(
                            &waveform_peaks(slices.iter().copied(), channels),
                            &expected,
                            channels,
                            block,
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn waveform_peaks_match_a_sequential_sum_across_uneven_blocks() {
        let samples = xorshift_samples(48_000 * 3 + 1_234);
        for channels in [1, 2] {
            let expected = sequential_waveform_peaks(&samples, channels);
            let window = 4_800 * usize::from(channels);
            for block_len in [
                1,
                7,
                4_799,
                window - 1,
                window,
                window * 4 - 1,
                window * 4,
                window * 4 + 1,
                window * WAVEFORM_PEAK_LANES - 1,
                window * WAVEFORM_PEAK_LANES,
                window * WAVEFORM_PEAK_LANES + 1,
                32_768 * usize::from(channels),
            ] {
                let blocks: Vec<&[f32]> = samples.chunks(block_len).collect();
                assert_peak_bits(
                    &waveform_peaks(blocks.iter().copied(), channels),
                    &expected,
                    channels,
                    block_len,
                );
            }
            let mut with_empty: Vec<&[f32]> = Vec::new();
            for chunk in samples.chunks(7) {
                with_empty.push(chunk);
                with_empty.push(&[]);
            }
            assert_peak_bits(
                &waveform_peaks(with_empty, channels),
                &expected,
                channels,
                7,
            );
            assert_peak_bits(
                &waveform_peaks([&samples[..]], channels),
                &expected,
                channels,
                samples.len(),
            );
        }

        let contiguous = xorshift_samples(48_000 * 120 + 17);
        for channels in [1, 2] {
            let expected = sequential_waveform_peaks(&contiguous, channels);
            assert_peak_bits(
                &waveform_peaks([&contiguous[..]], channels),
                &expected,
                channels,
                contiguous.len(),
            );
            let block_len = 32_768 * usize::from(channels);
            let blocks: Vec<&[f32]> = contiguous.chunks(block_len).collect();
            assert_peak_bits(
                &waveform_peaks(blocks, channels),
                &expected,
                channels,
                block_len,
            );
        }
    }

    fn serial_waveform_peaks<'a>(
        slices: impl IntoIterator<Item = &'a [f32]>,
        channels: u16,
    ) -> Vec<f32> {
        let block_samples = AudioData::SAMPLE_RATE as usize / 10 * usize::from(channels.max(1));
        let mut peaks = Vec::new();
        let mut sum = 0.0_f32;
        let mut count = 0;
        for mut slice in slices {
            while !slice.is_empty() {
                let (window, rest) = slice.split_at((block_samples - count).min(slice.len()));
                sum = window.iter().fold(sum, |sum, sample| sum + sample.abs());
                count += window.len();
                slice = rest;
                if count == block_samples {
                    peaks.push(sum / count as f32);
                    sum = 0.0;
                    count = 0;
                }
            }
        }
        if count > 0 {
            peaks.push(sum / count as f32);
        }
        for peak in &mut peaks {
            *peak = if *peak > 0.0 {
                20.0 * peak.log10()
            } else {
                -60.0
            };
        }
        peaks
    }

    #[test]
    #[ignore]
    fn benchmark_waveform_peaks() {
        use std::{hint::black_box, time::Instant};

        for (track, channels) in [("mic", 1_u16), ("system audio", 2)] {
            let samples = xorshift_samples(48_000 * 3_600 * usize::from(channels));
            let blocks: Vec<&[f32]> = samples.chunks(32_768 * usize::from(channels)).collect();
            let serial = serial_waveform_peaks(blocks.iter().copied(), channels);
            let lanes = waveform_peaks(blocks.iter().copied(), channels);
            assert_peak_bits(&lanes, &serial, channels, 32_768 * usize::from(channels));
            let mut serial_runs = Vec::new();
            let mut lane_runs = Vec::new();
            for _ in 0..5 {
                let start = Instant::now();
                black_box(serial_waveform_peaks(blocks.iter().copied(), channels));
                serial_runs.push(start.elapsed().as_secs_f64() * 1000.0);
                let start = Instant::now();
                black_box(waveform_peaks(blocks.iter().copied(), channels));
                lane_runs.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            serial_runs.sort_by(f64::total_cmp);
            lane_runs.sort_by(f64::total_cmp);
            println!(
                "{{\"track\":\"{track}\",\"channels\":{channels},\"duration_seconds\":3600,\"block_frames\":32768,\"serial_median_ms\":{:.1},\"serial_min_ms\":{:.1},\"lanes_median_ms\":{:.1},\"lanes_min_ms\":{:.1}}}",
                serial_runs[serial_runs.len() / 2],
                serial_runs[0],
                lane_runs[lane_runs.len() / 2],
                lane_runs[0]
            );
        }
    }
}
