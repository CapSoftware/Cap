use std::ops::Range;
use std::sync::Arc;

/// 5 ms hops: fine enough to land a cut between two syllables, coarse enough
/// that a two hour recording costs under 6 MB.
pub const HOP_SECONDS: f64 = 0.005;
const SAMPLE_RATE: f64 = 48_000.0;
pub const MIN_SILENCE: f64 = 0.2;
const DIGITAL_SILENCE_DB: f32 = -90.0;
const FLOOR_PERCENTILE: f64 = 0.02;
const SPEECH_SECONDS: f64 = 1.0;
const SPEECH_SHARE: f64 = 0.02;
const MIN_MARGIN_DB: f32 = 6.0;
const MAX_MARGIN_DB: f32 = 15.0;
const MIN_SEPARATION_DB: f32 = 2.0 * MIN_MARGIN_DB;

#[derive(Debug, Default)]
pub struct EnergyEnvelope {
    clips: Vec<Arc<[f32]>>,
    clip_offsets: Vec<f64>,
    thresholds: Vec<Option<f32>>,
    silences: Vec<Range<f64>>,
}

struct ClipEnergy {
    sums: Vec<f64>,
    counts: Vec<u32>,
    tracks: usize,
}

impl ClipEnergy {
    fn hop_count(duration: f64) -> usize {
        let frames = (duration.max(0.0) * SAMPLE_RATE).ceil() as usize;
        frames.div_ceil((HOP_SECONDS * SAMPLE_RATE).round() as usize)
    }

    fn new(duration: f64) -> Self {
        let hops = Self::hop_count(duration);
        Self {
            sums: vec![0.0; hops],
            counts: vec![0; hops],
            tracks: 0,
        }
    }

    fn add_track(
        &mut self,
        channels: u16,
        offset_seconds: f64,
        chunks: impl IntoIterator<Item = impl AsRef<[f32]>>,
    ) {
        self.tracks += 1;
        let hop = (HOP_SECONDS * SAMPLE_RATE).round() as i64;
        let channels = usize::from(channels.max(1));
        let mut source = -(offset_seconds * SAMPLE_RATE).round() as i64;
        let mut channel = 0;
        let mut mixed = 0.0;
        for chunk in chunks {
            for &sample in chunk.as_ref() {
                mixed += f64::from(sample);
                channel += 1;
                if channel < channels {
                    continue;
                }
                if source >= 0 {
                    let index = (source / hop) as usize;
                    if index >= self.sums.len() {
                        return;
                    }
                    let mono = mixed / channels as f64;
                    self.sums[index] += mono * mono;
                    self.counts[index] += 1;
                }
                source += 1;
                channel = 0;
                mixed = 0.0;
            }
        }
    }

    fn finish(self) -> Vec<f32> {
        self.sums
            .into_iter()
            .zip(self.counts)
            .map(|(sum, count)| {
                if count == 0 {
                    0.0
                } else {
                    (sum / f64::from(count) * self.tracks as f64) as f32
                }
            })
            .collect()
    }
}

pub struct ClipMeasurement {
    pub samples: Arc<[f32]>,
    pub complete: bool,
}

pub fn recorded_system_audio(
    meta: &cap_project::RecordingMeta,
    index: usize,
) -> Option<std::path::PathBuf> {
    let cap_project::StudioRecordingMeta::MultipleSegments { inner } = meta.studio_meta()? else {
        return None;
    };
    let audio = inner.segments.get(index)?.system_audio.as_ref()?;
    Some(meta.path(&audio.path))
}

pub fn stream_clip_envelope(
    tracks: [(Option<std::path::PathBuf>, f64); 2],
    duration: f64,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<ClipMeasurement, cap_audio::AudioStreamError> {
    let mut complete = true;
    let mut combined: Option<ClipEnergy> = None;
    for (path, offset) in tracks {
        let Some(path) = path else {
            continue;
        };
        let track = match read_track_energy(&path, duration, offset, cancel) {
            Ok(track) => track,
            Err(error) if error.is_cancelled() => return Err(error),
            Err(error) => {
                complete = false;
                tracing::warn!(%error, "skipping unreadable transcript audio track");
                continue;
            }
        };
        if let Some(energy) = &mut combined {
            for (sum, sample) in energy.sums.iter_mut().zip(track.sums) {
                *sum += sample;
            }
            for (count, samples) in energy.counts.iter_mut().zip(track.counts) {
                *count += samples;
            }
            energy.tracks += 1;
        } else {
            combined = Some(track);
        }
    }
    let samples = match combined {
        Some(energy) => energy.finish(),
        None if complete => vec![0.0; ClipEnergy::hop_count(duration)],
        None => Vec::new(),
    };
    Ok(ClipMeasurement {
        samples: samples.into(),
        complete,
    })
}

fn read_track_energy(
    path: &std::path::Path,
    duration: f64,
    offset: f64,
    cancel: &Arc<std::sync::atomic::AtomicBool>,
) -> Result<ClipEnergy, cap_audio::AudioStreamError> {
    let mut stream = cap_audio::AudioStream::open(path, Arc::clone(cancel))?;
    let mut energy = ClipEnergy::new(duration);
    let mut failure = None;
    energy.add_track(
        stream.channels(),
        offset,
        std::iter::from_fn(|| match stream.read_chunk(SAMPLE_RATE as usize) {
            Ok(cap_audio::ChunkRead::Chunk(chunk)) => Some(chunk.samples),
            Ok(cap_audio::ChunkRead::Eof { .. }) => None,
            Err(error) => {
                failure = Some(error);
                None
            }
        }),
    );
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(energy)
}

#[cfg(test)]
pub struct EnvelopeTrack<'a> {
    pub slices: Vec<&'a [f32]>,
    pub channels: u16,
    pub offset_seconds: f64,
}

#[cfg(test)]
pub fn clip_envelope(tracks: &[EnvelopeTrack<'_>], duration: f64) -> Vec<f32> {
    let mut energy = ClipEnergy::new(duration);
    for track in tracks {
        energy.add_track(track.channels, track.offset_seconds, &track.slices);
    }
    energy.finish()
}

impl EnergyEnvelope {
    pub fn needs_retry(&self) -> bool {
        self.thresholds.contains(&None)
    }

    pub fn complete_clip(&self, index: usize) -> Option<ClipMeasurement> {
        self.thresholds.get(index).copied().flatten()?;
        Some(ClipMeasurement {
            samples: Arc::clone(&self.clips[index]),
            complete: true,
        })
    }

    #[cfg(test)]
    pub fn new(clips: Vec<Vec<f32>>, recording_durations: &[f64]) -> Self {
        Self::from_measurements(
            clips
                .into_iter()
                .map(|samples| ClipMeasurement {
                    samples: samples.into(),
                    complete: true,
                })
                .collect(),
            recording_durations,
        )
    }

    pub fn from_measurements(clips: Vec<ClipMeasurement>, recording_durations: &[f64]) -> Self {
        let clip_offsets = super::model::recording_offsets(recording_durations);
        let mut thresholds = Vec::with_capacity(clips.len());
        let mut silences = Vec::new();
        for (clip, offset) in clips.iter().zip(&clip_offsets) {
            // Silence in one readable track says nothing about a missing track.
            if !clip.complete {
                thresholds.push(None);
                continue;
            }
            let (threshold, runs) = clip_silences(&clip.samples);
            thresholds.push(Some(threshold));
            silences.extend(runs.into_iter().map(|run| {
                offset + run.start as f64 * HOP_SECONDS..offset + run.end as f64 * HOP_SECONDS
            }));
        }
        Self {
            clip_offsets,
            clips: clips.into_iter().map(|clip| clip.samples).collect(),
            thresholds,
            silences: super::model::merge_ranges(silences),
        }
    }

    pub fn silences(&self) -> &[Range<f64>] {
        &self.silences
    }

    pub fn silences_overlapping(&self, range: Range<f64>) -> &[Range<f64>] {
        let first = self
            .silences
            .partition_point(|silence| silence.end <= range.start);
        let last = self
            .silences
            .partition_point(|silence| silence.start < range.end);
        &self.silences[first..last.max(first)]
    }

    pub fn silence_threshold_db(&self, source: f64) -> Option<f32> {
        let (clip, _) = self.locate(source)?;
        self.thresholds.get(clip).copied().flatten()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.iter().all(|clip| clip.is_empty())
    }

    fn locate(&self, source: f64) -> Option<(usize, f64)> {
        let clip = self
            .clip_offsets
            .partition_point(|offset| *offset <= source)
            .checked_sub(1)?;
        Some((clip, source - self.clip_offsets[clip]))
    }

    pub fn energy_at(&self, source: f64) -> Option<f32> {
        let (clip, local) = self.locate(source)?;
        if local < 0.0 || self.thresholds.get(clip)?.is_none() {
            return None;
        }
        self.clips
            .get(clip)?
            .get((local / HOP_SECONDS) as usize)
            .copied()
    }

    pub fn smoothed_db(&self, source: f64) -> Option<f32> {
        self.silence_threshold_db(source)?;
        let mut total = 0.0;
        let mut count = 0;
        for step in [-1.0, 0.0, 1.0] {
            if let Some(energy) = self.energy_at(source + step * HOP_SECONDS) {
                total += energy;
                count += 1;
            }
        }
        (count > 0).then(|| 10.0 * (total / count as f32 + 1e-10).log10())
    }
}

fn to_db(energy: f32) -> f32 {
    10.0 * (energy + 1e-10).log10()
}

fn from_db(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

fn percentile(values: &mut [f32], fraction: f64) -> f32 {
    let index = ((values.len() - 1) as f64 * fraction).round() as usize;
    *values
        .select_nth_unstable_by(index, |a, b| a.total_cmp(b))
        .1
}

fn silence_threshold(smoothed: &[f32], window: usize) -> f32 {
    if smoothed.is_empty() {
        return DIGITAL_SILENCE_DB;
    }
    let window = window.clamp(1, smoothed.len());
    let stride = (smoothed.len() / 250_000).max(1);
    let mut sums = Vec::with_capacity(smoothed.len() / stride + 1);
    let mut sum: f64 = smoothed[..window]
        .iter()
        .map(|energy| f64::from(*energy))
        .sum();
    for index in window..=smoothed.len() {
        if (index - window).is_multiple_of(stride) {
            sums.push((sum / window as f64) as f32);
        }
        if index < smoothed.len() {
            sum += f64::from(smoothed[index]) - f64::from(smoothed[index - window]);
        }
    }
    let floor = to_db(percentile(&mut sums, FLOOR_PERCENTILE).max(0.0));
    let mut hops: Vec<f32> = smoothed.iter().step_by(stride).copied().collect();
    let loudest = ((SPEECH_SECONDS / HOP_SECONDS) as usize / stride)
        .max((hops.len() as f64 * SPEECH_SHARE) as usize);
    let fraction = (1.0 - loudest as f64 / hops.len() as f64).max(0.5);
    let speech = to_db(percentile(&mut hops, fraction));
    if speech - floor < MIN_SEPARATION_DB {
        return DIGITAL_SILENCE_DB;
    }
    floor + ((speech - floor) * 0.5).clamp(MIN_MARGIN_DB, MAX_MARGIN_DB)
}

pub fn clip_silences(clip: &[f32]) -> (f32, Vec<Range<usize>>) {
    let smoothed: Vec<f32> = (0..clip.len())
        .map(|index| {
            let window = &clip[index.saturating_sub(1)..(index + 2).min(clip.len())];
            window.iter().sum::<f32>() / window.len() as f32
        })
        .collect();
    let min_hops = (MIN_SILENCE / HOP_SECONDS).round() as usize;
    let threshold = silence_threshold(&smoothed, min_hops);
    let quiet = from_db(threshold) - 1e-10;
    let mut runs = Vec::new();
    let mut start = None;
    for (index, energy) in smoothed.iter().enumerate() {
        match (start, *energy < quiet) {
            (None, true) => start = Some(index),
            (Some(from), false) => {
                if index - from >= min_hops {
                    runs.push(from..index);
                }
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start
        && smoothed.len() - from >= min_hops
    {
        runs.push(from..smoothed.len());
    }
    (threshold, runs)
}
