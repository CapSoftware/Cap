use cap_audio::{AudioData, AudioLoadProgress, DecodedAudio, ProgressiveAudio};
use cap_project::ProjectConfiguration;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};
use tokio::sync::oneshot;

type Track = Result<Option<Arc<DecodedAudio>>, String>;
type SharedResult<T> = Shared<BoxFuture<'static, Result<Arc<T>, String>>>;

#[derive(Clone)]
pub enum AudioLoader {
    Full(ProgressiveAudio),
    Preview(Arc<AudioPreview>),
}

pub struct AudioPreview {
    path: PathBuf,
    label: String,
    seconds: usize,
    audio: SharedResult<DecodedAudio>,
    peaks: SharedResult<Vec<f32>>,
    full: OnceLock<ProgressiveAudio>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct PreviewLimits {
    pub mic: Option<usize>,
    pub system_audio: Option<usize>,
}

impl PreviewLimits {
    pub fn for_trim(
        seconds: usize,
        display_duration: f64,
        mic_duration: Option<f64>,
        system_duration: Option<f64>,
    ) -> Self {
        if !display_duration.is_finite() || display_duration <= seconds as f64 {
            return Self::default();
        }
        let skips_tail =
            |duration: f64| (duration.is_finite() && duration > seconds as f64).then_some(seconds);
        Self {
            mic: mic_duration.and_then(skips_tail),
            system_audio: system_duration.and_then(skips_tail),
        }
    }
}

// Decode from zero to preserve the source clock and codec priming. Leave a
// second for the mixer's last partial block and rounding at the trim.
pub(crate) fn preview_seconds(project: &ProjectConfiguration) -> Option<usize> {
    const MAX_SOURCE_SECONDS: f64 = 60.;
    let [segment] = project.timeline.as_ref()?.segments.as_slice() else {
        return None;
    };
    if segment.recording_clip != 0
        || segment.timescale != 1.0
        || !segment.start.is_finite()
        || segment.start < 0.0
        || segment.end <= segment.start
        || segment.active_voice_eq().is_some()
        || project.audio.improve
    {
        return None;
    }
    let offsets = project
        .clips
        .iter()
        .find(|clip| clip.index == 0)
        .map(|clip| clip.offsets)
        .unwrap_or_default();
    if !offsets.mic.is_finite() || !offsets.system_audio.is_finite() {
        return None;
    }
    let end = segment.end + f64::from(offsets.mic.max(offsets.system_audio).max(0.));
    (end <= MAX_SOURCE_SECONDS).then(|| end.ceil() as usize + 1)
}

fn shared<T: Send + Sync + 'static>(
    rx: oneshot::Receiver<Result<Arc<T>, String>>,
) -> SharedResult<T> {
    async move { rx.await.map_err(|e| e.to_string())? }
        .boxed()
        .shared()
}

fn decoded(samples: Vec<f32>, channels: u16) -> Arc<DecodedAudio> {
    Arc::new(DecodedAudio::from(Arc::new(AudioData::from_samples(
        samples, channels,
    ))))
}

impl AudioLoader {
    pub fn none() -> Self {
        Self::Full(ProgressiveAudio::none())
    }

    pub fn from_result(result: Track) -> Self {
        Self::Full(ProgressiveAudio::from_result(result))
    }

    pub fn spawn(path: PathBuf, label: String) -> Self {
        Self::Full(ProgressiveAudio::spawn(path, label))
    }

    pub(crate) fn load(path: PathBuf, label: String, seconds: Option<usize>) -> Self {
        let Some(seconds) = seconds else {
            return Self::spawn(path, label);
        };
        let (audio_tx, audio) = oneshot::channel();
        let (peaks_tx, peaks) = oneshot::channel();
        let source = path.clone();
        tokio::task::spawn_blocking(move || {
            let mut ready = Some(audio_tx);
            let mut samples = Vec::new();
            let mut channels = 1;
            let peaks = crate::audio_levels::stream_peaks(
                &source,
                || peaks_tx.is_closed(),
                |chunk| {
                    if ready.is_none() {
                        return;
                    }
                    channels = chunk.channels;
                    let limit = seconds * AudioData::SAMPLE_RATE as usize * usize::from(channels);
                    if samples.is_empty() {
                        samples.reserve_exact(limit);
                    }
                    samples.extend_from_slice(&chunk.samples);
                    if samples.len() >= limit
                        && let Some(tx) = ready.take()
                    {
                        let _ = tx.send(Ok(decoded(std::mem::take(&mut samples), channels)));
                    }
                },
            );
            if let Some(tx) = ready {
                let result = match &peaks {
                    Ok(_) => Ok(decoded(samples, channels)),
                    Err(error) => Err(error.clone()),
                };
                let _ = tx.send(result);
            }
            let _ = peaks_tx.send(peaks.map(Arc::new));
        });
        Self::Preview(Arc::new(AudioPreview {
            path,
            label,
            seconds,
            audio: shared(audio),
            peaks: shared(peaks),
            full: OnceLock::new(),
        }))
    }

    pub(crate) fn limit(&self) -> Option<usize> {
        match self {
            Self::Preview(p) => Some(p.seconds),
            Self::Full(_) => None,
        }
    }

    pub(crate) async fn playback(&self) -> Track {
        match self {
            Self::Preview(p) => p.audio.clone().await.map(Some),
            Self::Full(full) => full.get().await,
        }
    }

    pub async fn get(&self) -> Track {
        match self {
            Self::Full(full) => full.get().await,
            Self::Preview(p) => {
                let audio = p.audio.clone().await?;
                if audio.sample_count() < p.seconds * AudioData::SAMPLE_RATE as usize {
                    return Ok(Some(audio));
                }
                p.full
                    .get_or_init(|| ProgressiveAudio::spawn(p.path.clone(), p.label.clone()))
                    .get()
                    .await
            }
        }
    }

    pub fn progress(&self) -> AudioLoadProgress {
        match self {
            Self::Full(full) => full.progress(),
            Self::Preview(p) => p
                .full
                .get()
                .map(ProgressiveAudio::progress)
                .unwrap_or_default(),
        }
    }

    pub async fn waveform_peaks(&self) -> Result<Arc<Vec<f32>>, String> {
        if let Self::Preview(p) = self {
            return p.peaks.clone().await;
        }
        let Some(audio) = self.get().await? else {
            return Ok(Arc::default());
        };
        tokio::task::spawn_blocking(move || {
            Arc::new(cap_audio::waveform_peaks(
                audio.sample_slices(),
                audio.channels(),
            ))
        })
        .await
        .map_err(|e| e.to_string())
    }

    pub async fn wait_for_readers(&self) -> Result<(), String> {
        let full = match self {
            Self::Full(full) => Some(full),
            Self::Preview(p) => {
                let _ = p.peaks.clone().await;
                p.full.get()
            }
        };
        if let Some(full) = full {
            full.get().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrimmed_and_head_only_edits_keep_full_loaders_even_with_longer_audio() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {"segments": [{"start": 0., "end": 30., "timescale": 1.}], "zoomSegments":[]}
        })).unwrap();
        for start in [0., 5.] {
            project.timeline.as_mut().unwrap().segments[0].start = start;
            let seconds = preview_seconds(&project).unwrap();
            let limits = PreviewLimits::for_trim(seconds, 30., Some(30.), Some(35.));
            assert_eq!(limits.mic, None);
            assert_eq!(limits.system_audio, None);
        }
    }

    #[test]
    fn only_tracks_longer_than_the_buffered_trim_use_preview() {
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {"segments": [{"start": 0., "end": 10., "timescale": 1.}], "zoomSegments":[]},
            "clips": [{"index":0, "offsets":{"mic":0.25, "system_audio":0., "camera":0.}}]
        })).unwrap();
        let seconds = preview_seconds(&project).unwrap();
        let limits = PreviewLimits::for_trim(seconds, 30., Some(12.), Some(30.));
        assert_eq!(limits.mic, None);
        assert_eq!(limits.system_audio, Some(12));

        let limits = PreviewLimits::for_trim(seconds, 30., Some(30.), Some(8.));
        assert_eq!(limits.mic, Some(12));
        assert_eq!(limits.system_audio, None);

        let limits = PreviewLimits::for_trim(seconds, 30., None, Some(f64::INFINITY));
        assert_eq!(limits.mic, None);
        assert_eq!(limits.system_audio, None);
    }

    #[test]
    fn preview_covers_positive_offsets_and_rejects_edits_outside_the_budget() {
        let mut project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {"segments": [{"start": 2., "end": 10., "timescale": 1.}], "zoomSegments":[]},
            "clips": [{"index":0, "offsets":{"mic":-1., "system_audio":0.25, "camera":0.}}]
        })).unwrap();
        assert_eq!(preview_seconds(&project), Some(12));
        project.audio.improve = true;
        assert_eq!(preview_seconds(&project), None);
        project.audio.improve = false;
        project.timeline.as_mut().unwrap().segments[0].timescale = 2.;
        assert_eq!(preview_seconds(&project), None);
        project.timeline.as_mut().unwrap().segments[0].timescale = 1.;
        project.timeline.as_mut().unwrap().segments[0].end = 60.;
        assert_eq!(preview_seconds(&project), None);
    }

    #[tokio::test]
    async fn preview_failure_reaches_audio_and_waveform_waiters() {
        let loader = AudioLoader::load("missing/track.m4a".into(), "mic".into(), Some(1));
        assert!(loader.playback().await.is_err());
        assert!(loader.waveform_peaks().await.is_err());
        assert!(loader.get().await.is_err());
    }
}
