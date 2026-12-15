use crate::audio_stems::{
    PartialStem, SourceFingerprint, StemAudio, StemError, StemFile, StemRecipe, StemStore,
    StemStream,
};
use crate::{AudioRenderer, InputSounds, SegmentMedia};
use cap_audio::{
    AudioData, AudioRendererTrack, AudioSampleSource, AudioStream, AudioStreamError, ChunkRead,
    StereoMode, VOICE_PREROLL_SAMPLES, VOICE_PROFILE_SAMPLES, VOICE_TONE_LOOKAHEAD_SAMPLES,
    VOICE_TONE_LOOKBEHIND_SAMPLES, VOICE_WINDOW_PADDING_SAMPLES, VoiceAudio, VoiceEnhancer,
    VoiceProfile, VoiceTone, VoiceToneSettings,
};
use cap_project::{ClipOffsets, ProjectConfiguration, RecordingMeta, StudioRecordingMeta};
use std::{
    collections::HashMap,
    fmt,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) const EXPORT_AUDIO_BLOCK_SAMPLES: usize = 4_096;
const MAX_PARALLEL_AUDIO_SOURCES: usize = 4;
const MAX_ENHANCED_WINDOW_SAMPLES: usize = EXPORT_AUDIO_BLOCK_SAMPLES
    + VOICE_PREROLL_SAMPLES
    + VOICE_WINDOW_PADDING_SAMPLES
    + VOICE_TONE_LOOKBEHIND_SAMPLES
    + VOICE_TONE_LOOKAHEAD_SAMPLES;
const STUDIO_SOUND_HISTORY_SAMPLES: usize = VOICE_PREROLL_SAMPLES + VOICE_WINDOW_PADDING_SAMPLES;
const PARTIAL_STEM_SAMPLE_COUNT: usize = usize::MAX / 4;

#[derive(Clone, Debug)]
pub enum ExportAudioError {
    Cancelled,
    Source {
        source_index: usize,
        path: PathBuf,
        source: AudioStreamError,
    },
    InvalidWindow,
    Sink(String),
    Worker {
        source_index: usize,
        message: String,
    },
}

impl fmt::Display for ExportAudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Export cancelled"),
            Self::Source { path, source, .. } => write!(f, "Audio at {}: {source}", path.display()),
            Self::InvalidWindow => f.write_str("Invalid sequential export audio window"),
            Self::Sink(error) => f.write_str(error),
            Self::Worker { message, .. } => write!(f, "Audio source worker failed: {message}"),
        }
    }
}

impl std::error::Error for ExportAudioError {}

impl ExportAudioError {
    pub fn source_index(&self) -> Option<usize> {
        match self {
            Self::Source { source_index, .. } | Self::Worker { source_index, .. } => {
                Some(*source_index)
            }
            _ => None,
        }
    }

    fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
            || matches!(self, Self::Source { source, .. } if source.is_cancelled())
    }
}

fn source_worker_panic(
    source_index: usize,
    panic: Box<dyn std::any::Any + Send>,
) -> ExportAudioError {
    ExportAudioError::Worker {
        source_index,
        message: panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                panic
                    .downcast_ref::<&str>()
                    .map(|message| (*message).into())
            })
            .unwrap_or_else(|| "worker panicked".into()),
    }
}

fn run_source_job<T, R>(
    source_index: usize,
    input: &mut T,
    operation: &impl Fn(usize, &mut T) -> Result<R, ExportAudioError>,
) -> Result<R, ExportAudioError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        operation(source_index, input)
    }))
    .unwrap_or_else(|panic| Err(source_worker_panic(source_index, panic)))
}

fn run_source_jobs<T: Send, R: Send>(
    inputs: &mut [(usize, T)],
    abort: &AtomicBool,
    operation: impl Fn(usize, &mut T) -> Result<R, ExportAudioError> + Sync,
) -> Result<Vec<R>, ExportAudioError> {
    if inputs.len() <= 1 {
        let result = inputs
            .iter_mut()
            .map(|(index, input)| run_source_job(*index, input, &operation))
            .collect::<Result<_, _>>();
        if result.as_ref().is_err_and(|error| !error.is_cancelled()) {
            abort.store(true, Ordering::Relaxed);
        }
        return result;
    }

    let mut results = Vec::with_capacity(inputs.len());
    for batch in inputs.chunks_mut(MAX_PARALLEL_AUDIO_SOURCES) {
        let joined = std::thread::scope(|scope| {
            let operation = &operation;
            let handles = batch
                .iter_mut()
                .map(|(index, input)| {
                    let index = *index;
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || run_source_job(index, input, operation))
                        .ok()
                })
                .collect::<Vec<_>>();
            let mut earlier_source_not_started = false;
            handles
                .into_iter()
                .map(|handle| {
                    let Some(handle) = handle else {
                        earlier_source_not_started = true;
                        return None;
                    };
                    let result = handle.join();
                    if !earlier_source_not_started
                        && match &result {
                            Ok(Err(error)) => !error.is_cancelled(),
                            Err(_) => true,
                            _ => false,
                        }
                    {
                        abort.store(true, Ordering::Relaxed);
                    }
                    Some(result)
                })
                .collect::<Vec<_>>()
        });
        for ((index, input), result) in batch.iter_mut().zip(joined) {
            let result = match result {
                Some(Ok(result)) => result,
                Some(Err(panic)) => Err(source_worker_panic(*index, panic)),
                None => run_source_job(*index, input, &operation),
            };
            if result.as_ref().is_err_and(|error| !error.is_cancelled()) {
                abort.store(true, Ordering::Relaxed);
            }
            results.push(result);
        }
    }

    let mut values = Vec::with_capacity(results.len());
    let mut first_error: Option<ExportAudioError> = None;
    for result in results {
        match result {
            Ok(value) => values.push(value),
            Err(error) => {
                if first_error
                    .as_ref()
                    .is_none_or(|previous| previous.is_cancelled() && !error.is_cancelled())
                {
                    first_error = Some(error);
                }
            }
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(values),
    }
}

pub struct ExportAudioRenderer {
    renderer: AudioRenderer,
    sources: ExportAudioSources,
    failure: Option<ExportAudioError>,
}

pub struct ExportAudioPreparation {
    sources: ExportAudioSources,
}

impl ExportAudioPreparation {
    fn segment_count(meta: &StudioRecordingMeta) -> usize {
        match meta {
            StudioRecordingMeta::SingleSegment { .. } => 1,
            StudioRecordingMeta::MultipleSegments { inner, .. } => inner.segments.len(),
        }
    }

    pub fn open(
        recording: &RecordingMeta,
        meta: &StudioRecordingMeta,
        cancellation: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, ExportAudioError> {
        let mut inputs = Vec::new();
        match meta {
            StudioRecordingMeta::SingleSegment { segment } => {
                if let Some(audio) = &segment.audio {
                    inputs.push((0, recording.path(&audio.path), true));
                }
            }
            StudioRecordingMeta::MultipleSegments { inner, .. } => {
                for (index, segment) in inner.segments.iter().enumerate() {
                    if let Some(audio) = &segment.mic {
                        inputs.push((index, recording.path(&audio.path), true));
                    }
                    if let Some(audio) = segment.usable_system_audio() {
                        inputs.push((index, recording.path(&audio.path), false));
                    }
                }
            }
        }
        let mut inputs = inputs.into_iter().enumerate().collect::<Vec<_>>();
        let opened = run_source_jobs(&mut inputs, &abort, |source_index, (index, path, mic)| {
            ExportAudioTrack::open(path, source_index, *mic, 0.0, &cancellation, &abort)
                .map(|track| (*index, track))
        })?;
        let mut tracks = (0..Self::segment_count(meta))
            .map(|_| Vec::new())
            .collect::<Vec<_>>();
        for (index, track) in opened {
            tracks[index].push(track);
        }
        Ok(Self {
            sources: ExportAudioSources {
                tracks,
                cancellation,
                abort,
            },
        })
    }

    pub fn finish(
        self,
        segments: &[SegmentMedia],
    ) -> Result<ExportAudioRenderer, ExportAudioError> {
        self.finish_with_timing_repair(segments.iter().map(|segment| segment.audio_timing_repair))
    }

    fn finish_with_timing_repair(
        mut self,
        timing_repair: impl ExactSizeIterator<Item = crate::editor_instance::SegmentAudioTimingRepair>,
    ) -> Result<ExportAudioRenderer, ExportAudioError> {
        if timing_repair.len() != self.sources.tracks.len() {
            return Err(ExportAudioError::InvalidWindow);
        }
        for (tracks, repair) in self.sources.tracks.iter_mut().zip(timing_repair) {
            for track in tracks {
                track.timing_offset_secs = if track.mic {
                    repair.mic_offset_secs
                } else {
                    repair.system_audio_offset_secs
                };
            }
        }
        Ok(ExportAudioRenderer {
            renderer: AudioRenderer::new(Vec::new()),
            sources: self.sources,
            failure: None,
        })
    }
}

pub struct ExportAudioValidation {
    sources: ExportAudioSources,
}

impl ExportAudioValidation {
    pub fn validate_to_end(mut self) -> Result<(), ExportAudioError> {
        self.sources.validate_to_end()
    }
}

impl ExportAudioRenderer {
    pub fn eligible(project: &ProjectConfiguration, meta: &StudioRecordingMeta) -> bool {
        let source_count = match meta {
            StudioRecordingMeta::SingleSegment { segment } => usize::from(segment.audio.is_some()),
            StudioRecordingMeta::MultipleSegments { inner, .. } => inner
                .segments
                .iter()
                .map(|segment| {
                    usize::from(segment.mic.is_some())
                        + usize::from(segment.usable_system_audio().is_some())
                })
                .sum(),
        };
        Self::eligible_sources(project, source_count)
    }

    fn eligible_sources(project: &ProjectConfiguration, source_count: usize) -> bool {
        if !(1..=MAX_PARALLEL_AUDIO_SOURCES).contains(&source_count)
            || project.clips.iter().any(|clip| {
                [clip.offsets.mic, clip.offsets.system_audio]
                    .iter()
                    .any(|offset| {
                        !offset.is_finite() || (offset * 48_000.0).abs() >= isize::MAX as f32 / 2.0
                    })
            })
        {
            return false;
        }
        let Some(timeline) = &project.timeline else {
            return true;
        };
        if !timeline.audio_segments.is_empty() || timeline.has_invalid_fullscreen_holds() {
            return false;
        }
        let holds = timeline.hold_windows();
        let mut ends = HashMap::new();
        let mut duration = holds.iter().map(|(start, end)| end - start).sum::<f64>();
        if !duration.is_finite() || duration * 48_000.0 >= isize::MAX as f64 / 2.0 {
            return false;
        }
        for segment in &timeline.segments {
            if segment.timescale != 1.0
                || !segment.start.is_finite()
                || !segment.end.is_finite()
                || segment.start < 0.0
                || segment.end <= segment.start
                || segment.end * 48_000.0 >= isize::MAX as f64 / 2.0
            {
                return false;
            }
            duration += segment.duration();
            if !duration.is_finite() || duration * 48_000.0 >= isize::MAX as f64 / 2.0 {
                return false;
            }
            if let Some(previous_end) = ends.insert(segment.recording_clip, segment.end)
                && (!timeline.transitions.is_empty() || segment.start < previous_end)
            {
                return false;
            }
        }
        true
    }

    pub fn open(
        recording: &RecordingMeta,
        meta: &StudioRecordingMeta,
        segments: &[SegmentMedia],
        cancellation: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, ExportAudioError> {
        if segments.len() != ExportAudioPreparation::segment_count(meta) {
            return Err(ExportAudioError::InvalidWindow);
        }
        ExportAudioPreparation::open(recording, meta, cancellation, abort)?.finish(segments)
    }

    pub fn take_unused_sources(
        &mut self,
        project: &ProjectConfiguration,
    ) -> Option<ExportAudioValidation> {
        let timeline = project.timeline.as_ref()?;
        if self.sources.tracks.iter().flatten().count() > MAX_PARALLEL_AUDIO_SOURCES {
            return None;
        }
        let mut unused = Vec::new();
        for (clip_index, tracks) in self.sources.tracks.iter_mut().enumerate() {
            if !tracks.is_empty()
                && !timeline
                    .segments
                    .iter()
                    .any(|segment| segment.recording_clip as usize == clip_index)
            {
                unused.push(std::mem::take(tracks));
            }
        }
        (!unused.is_empty()).then(|| ExportAudioValidation {
            sources: ExportAudioSources {
                tracks: unused,
                cancellation: self.sources.cancellation.clone(),
                abort: self.sources.abort.clone(),
            },
        })
    }

    pub fn with_input_sounds(mut self, input_sounds: Option<Arc<InputSounds>>) -> Self {
        self.renderer = self.renderer.with_input_sounds(input_sounds);
        self
    }

    pub fn render_chunks(
        &mut self,
        samples: usize,
        project: &ProjectConfiguration,
        emit: impl FnMut(usize, &[f32]) -> Result<(), ExportAudioError>,
    ) -> Result<Option<usize>, ExportAudioError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = self
            .renderer
            .render_export_chunks(&mut self.sources, samples, project, emit);
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    pub fn validate_to_end(&mut self) -> Result<(), ExportAudioError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = self.sources.validate_to_end();
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }
}

pub(crate) struct ExportAudioSources {
    tracks: Vec<Vec<ExportAudioTrack>>,
    cancellation: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
}

impl ExportAudioSources {
    pub(crate) fn check_cancelled(&self) -> Result<(), ExportAudioError> {
        if self.cancellation.load(Ordering::Relaxed) || self.abort.load(Ordering::Relaxed) {
            Err(ExportAudioError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn validate_to_end(&mut self) -> Result<(), ExportAudioError> {
        self.check_cancelled()?;
        let mut tracks = self
            .tracks
            .iter_mut()
            .flatten()
            .map(|track| (track.source_index, track))
            .collect::<Vec<_>>();
        run_source_jobs(&mut tracks, &self.abort, |_, track| {
            track
                .source
                .validate_to_end()
                .map_err(|source| ExportAudioError::Source {
                    source_index: track.source_index,
                    path: track.path.clone(),
                    source,
                })?;
            track.samples.clear();
            Ok(())
        })?;
        self.check_cancelled()
    }

    pub(crate) fn render(
        &mut self,
        project: &ProjectConfiguration,
        clip_index: u32,
        voice_tone: Option<VoiceToneSettings>,
        cursor: usize,
        samples: usize,
        output: &mut [f32],
    ) -> Result<usize, ExportAudioError> {
        self.check_cancelled()?;
        let Some(tracks) = self.tracks.get_mut(clip_index as usize) else {
            return Ok(0);
        };
        let offsets = project
            .clips
            .iter()
            .find(|clip| clip.index == clip_index)
            .map(|clip| clip.offsets)
            .unwrap_or_default();
        let clip_has_tone = project.timeline.as_ref().is_some_and(|timeline| {
            timeline.segments.iter().any(|segment| {
                segment.recording_clip == clip_index
                    && crate::audio::segment_voice_tone(segment).is_some()
            })
        });
        let mut partial_windows: Vec<Option<MaterializedPartial>> =
            (0..tracks.len()).map(|_| None).collect();
        for (track_index, track) in tracks.iter_mut().enumerate() {
            track.active_stem = None;
            let start = cursor as i128 + track.offset(&offsets) as i128;
            let end = start + samples as i128;
            let processable = track.mic
                && !project.audio.mute
                && project.audio.mic_volume_db > -30.0
                && (1..=2).contains(&track.source.channels());
            let improve = processable && project.audio.improve;
            let voice_tone = voice_tone.filter(|_| processable);
            if processable && (improve || voice_tone.is_some()) {
                let isolation = improve.then_some(project.audio.isolation);
                if track.resolve_stem(isolation, voice_tone)? {
                    let partial = match &track.active_stem {
                        Some(ActiveStem::Partial(partial)) => Some(partial.clone()),
                        _ => None,
                    };
                    match partial {
                        Some(partial) => match track.materialize_partial(
                            cursor,
                            samples,
                            &offsets,
                            self.cancellation.as_ref(),
                            self.abort.as_ref(),
                        ) {
                            Ok(window) => {
                                partial_windows[track_index] = Some(window);
                                track.enhanced = None;
                                track.enhancer = None;
                                continue;
                            }
                            Err(error) => {
                                if self.cancellation.load(Ordering::Relaxed)
                                    || self.abort.load(Ordering::Relaxed)
                                {
                                    StemStore::shared().cancel_build(partial.key());
                                    return Err(ExportAudioError::Cancelled);
                                }
                                match &error {
                                    StemError::Cancelled => {}
                                    _ => tracing::warn!(
                                        ?error,
                                        path = %track.path.display(),
                                        "Partial audio stem failed; falling back to live voice processing"
                                    ),
                                }
                                StemStore::shared().cancel_build(partial.key());
                                track.active_stem = None;
                                track.cached_partial = None;
                                track.stem_failed = true;
                            }
                        },
                        None => {
                            track.enhanced = None;
                            track.enhancer = None;
                            continue;
                        }
                    }
                }
            }
            let history = if clip_has_tone && track.mic {
                VOICE_TONE_LOOKBEHIND_SAMPLES
            } else {
                0
            };
            if track.tone.as_ref().map(VoiceTone::settings) != voice_tone {
                track.tone =
                    voice_tone.map(|settings| VoiceTone::new(track.source.channels(), settings));
                track.enhancer = None;
            }
            let mut tone = track.tone.take();
            let enhanced = track.render_voice(project, improve, tone.as_mut(), start, end, history);
            track.tone = tone;
            track.enhanced = enhanced?;
        }
        let views = tracks.iter().map(|track| track.view()).collect::<Vec<_>>();
        let sources = tracks
            .iter()
            .zip(&views)
            .zip(partial_windows)
            .map(|((track, view), partial)| {
                if let Some(partial) = partial {
                    RenderTrackSource::Materialized(partial)
                } else if let Some(stem) = &track.active_stem {
                    match stem {
                        ActiveStem::Complete(stem) => {
                            RenderTrackSource::Stem(StemAudio::new(stem.clone()))
                        }
                        ActiveStem::Partial(_) => RenderTrackSource::Window(view),
                    }
                } else if let Some(enhanced) = &track.enhanced {
                    RenderTrackSource::Enhanced(enhanced)
                } else {
                    RenderTrackSource::Window(view)
                }
            })
            .collect::<Vec<_>>();
        let max_samples = tracks
            .iter()
            .map(|track| (track.available_end as isize - track.offset(&offsets)).max(0) as usize)
            .max()
            .unwrap_or(0);
        if cursor >= max_samples {
            return Ok(0);
        }
        let tracks = tracks
            .iter()
            .zip(&sources)
            .map(|(track, view)| {
                let gain = if track.mic {
                    project.audio.mic_volume_db
                } else {
                    project.audio.system_volume_db
                };
                AudioRendererTrack {
                    data: view,
                    gain: if project.audio.mute || gain < -30.0 {
                        f32::NEG_INFINITY
                    } else {
                        gain
                    },
                    stereo_mode: if !track.mic {
                        StereoMode::Stereo
                    } else {
                        match project.audio.mic_stereo_mode {
                            cap_project::StereoMode::Stereo => StereoMode::Stereo,
                            cap_project::StereoMode::MonoL => StereoMode::MonoL,
                            cap_project::StereoMode::MonoR => StereoMode::MonoR,
                        }
                    },
                    offset: track.offset(&offsets),
                }
            })
            .collect::<Vec<_>>();
        Ok(cap_audio::render_audio(
            &tracks,
            cursor,
            samples.min(max_samples - cursor),
            0,
            output,
        ))
    }
}

struct MaterializedPartial {
    samples: Vec<f32>,
    channels: u16,
    start_frame: usize,
}

enum ActiveStem {
    Complete(Arc<StemFile>),
    Partial(Arc<PartialStem>),
}

enum RenderTrackSource<'a> {
    Window(&'a ExportAudioView<'a>),
    Enhanced(&'a VoiceAudio),
    Stem(StemAudio),
    Materialized(MaterializedPartial),
}

impl AudioSampleSource for RenderTrackSource<'_> {
    fn channels(&self) -> u16 {
        match self {
            Self::Window(view) => view.channels(),
            Self::Enhanced(audio) => audio.channels(),
            Self::Stem(stem) => stem.channels(),
            Self::Materialized(partial) => partial.channels,
        }
    }

    fn sample_count(&self) -> usize {
        match self {
            Self::Window(view) => view.sample_count(),
            Self::Enhanced(audio) => audio.sample_count(),
            Self::Stem(stem) => stem.sample_count(),
            Self::Materialized(_) => PARTIAL_STEM_SAMPLE_COUNT,
        }
    }

    fn sample(&self, index: usize) -> Option<&f32> {
        match self {
            Self::Window(view) => view.sample(index),
            Self::Enhanced(audio) => audio.sample(index),
            Self::Stem(stem) => stem.sample(index),
            Self::Materialized(partial) => {
                let channels = usize::from(partial.channels);
                let frame = index / channels;
                let channel = index % channels;
                let relative = frame.checked_sub(partial.start_frame)?;
                partial.samples.get(relative * channels + channel)
            }
        }
    }

    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        match self {
            Self::Window(view) => view.sample_slice(range),
            Self::Enhanced(audio) => audio.sample_slice(range),
            Self::Stem(stem) => stem.sample_slice(range),
            Self::Materialized(partial) => {
                if range.is_empty() {
                    return Some(&[]);
                }
                let channels = usize::from(partial.channels);
                let first_frame = range.start / channels;
                let last_frame = (range.end - 1) / channels;
                if first_frame < partial.start_frame {
                    return None;
                }
                let count_frames = partial.samples.len() / channels;
                if last_frame >= partial.start_frame + count_frames {
                    return None;
                }
                let base = partial.start_frame * channels;
                partial.samples.get(range.start - base..range.end - base)
            }
        }
    }
}

struct ExportAudioTrack {
    source: AudioStream,
    source_index: usize,
    path: PathBuf,
    mic: bool,
    timing_offset_secs: f32,
    samples: Vec<f32>,
    source_start: usize,
    available_end: usize,
    eof: Option<usize>,
    enhancer: Option<VoiceEnhancer>,
    enhanced: Option<VoiceAudio>,
    voice_profile: Option<VoiceProfile>,
    isolation: cap_project::VoiceIsolation,
    tone: Option<VoiceTone>,
    fingerprint: Option<SourceFingerprint>,
    stem_settings: Option<(
        Option<cap_project::VoiceIsolation>,
        Option<VoiceToneSettings>,
    )>,
    cached_stem: Option<Arc<StemFile>>,
    cached_partial: Option<Arc<PartialStem>>,
    stem_failed: bool,
    active_stem: Option<ActiveStem>,
}

impl ExportAudioTrack {
    fn open(
        path: &Path,
        source_index: usize,
        mic: bool,
        timing_offset_secs: f32,
        cancellation: &Arc<AtomicBool>,
        abort: &Arc<AtomicBool>,
    ) -> Result<Self, ExportAudioError> {
        let source = AudioStream::open_with_abort(path, cancellation.clone(), abort.clone())
            .map_err(|source| ExportAudioError::Source {
                source_index,
                path: path.to_path_buf(),
                source,
            })?;
        Ok(Self {
            source,
            source_index,
            path: path.to_path_buf(),
            mic,
            timing_offset_secs,
            samples: Vec::new(),
            source_start: 0,
            available_end: 0,
            eof: None,
            enhancer: None,
            enhanced: None,
            voice_profile: None,
            isolation: cap_project::VoiceIsolation::default(),
            tone: None,
            fingerprint: None,
            stem_settings: None,
            cached_stem: None,
            cached_partial: None,
            stem_failed: false,
            active_stem: None,
        })
    }

    fn resolve_stem(
        &mut self,
        isolation: Option<cap_project::VoiceIsolation>,
        voice_tone: Option<VoiceToneSettings>,
    ) -> Result<bool, ExportAudioError> {
        let settings = (isolation, voice_tone);
        if self.stem_settings != Some(settings) {
            self.stem_settings = Some(settings);
            self.cached_stem = None;
            self.cached_partial = None;
            self.stem_failed = false;
        }
        if self.stem_failed {
            return Ok(false);
        }
        if let Some(stem) = &self.cached_stem {
            self.available_end = stem.frames();
            self.active_stem = Some(ActiveStem::Complete(stem.clone()));
            return Ok(true);
        }
        if let Some(partial) = &self.cached_partial {
            if !partial.is_failed() {
                self.available_end = PARTIAL_STEM_SAMPLE_COUNT;
                self.active_stem = Some(ActiveStem::Partial(partial.clone()));
                return Ok(true);
            }
            self.cached_partial = None;
        }
        let fingerprint = match &self.fingerprint {
            Some(fingerprint) => fingerprint.clone(),
            None => match SourceFingerprint::from_path(&self.path) {
                Ok(fingerprint) => {
                    self.fingerprint = Some(fingerprint.clone());
                    fingerprint
                }
                Err(error) => {
                    tracing::warn!(?error, path = %self.path.display(), "Could not fingerprint audio source for stems");
                    self.stem_failed = true;
                    return Ok(false);
                }
            },
        };
        let recipe = StemRecipe::from_fingerprint(
            fingerprint,
            self.source.channels(),
            isolation,
            voice_tone.unwrap_or_default(),
        );
        let store = StemStore::shared();
        match store.request_streaming(&recipe) {
            Ok(StemStream::Complete(file)) => {
                self.available_end = file.frames();
                self.cached_stem = Some(file.clone());
                self.active_stem = Some(ActiveStem::Complete(file));
                Ok(true)
            }
            Ok(StemStream::Partial(partial)) => {
                self.available_end = PARTIAL_STEM_SAMPLE_COUNT;
                self.cached_partial = Some(partial.clone());
                self.active_stem = Some(ActiveStem::Partial(partial));
                Ok(true)
            }
            Err(error) => {
                tracing::warn!(?error, path = %self.path.display(), "Falling back to live voice processing");
                self.stem_failed = true;
                Ok(false)
            }
        }
    }

    fn materialize_partial(
        &self,
        cursor: usize,
        samples: usize,
        offsets: &ClipOffsets,
        cancellation: &AtomicBool,
        abort: &AtomicBool,
    ) -> Result<MaterializedPartial, StemError> {
        let Some(ActiveStem::Partial(partial)) = &self.active_stem else {
            return Err(StemError::Build("partial stem is not active".into()));
        };
        let offset = self.offset(offsets);
        let source_start = cursor as i128 + offset as i128;
        let first = source_start.max(0) as usize;
        let end = (source_start + samples as i128).max(0) as usize;
        let count = end.saturating_sub(first);
        let samples = partial.read_samples(first, count, cancellation, abort)?;
        Ok(MaterializedPartial {
            samples,
            channels: partial.channels(),
            start_frame: first,
        })
    }

    /// Voice EQ and Studio Sound run in the order and with the windows the
    /// playback renderer uses, so preview and export produce the same samples.
    fn render_voice(
        &mut self,
        project: &ProjectConfiguration,
        improve: bool,
        tone: Option<&mut VoiceTone>,
        start: i128,
        end: i128,
        history: usize,
    ) -> Result<Option<VoiceAudio>, ExportAudioError> {
        if !improve && tone.is_none() {
            self.prepare(start, end, history)?;
            self.enhancer = None;
            return Ok(None);
        }
        let start = usize::try_from(start.max(0)).map_err(|_| ExportAudioError::InvalidWindow)?;
        let end = usize::try_from(end.max(0)).map_err(|_| ExportAudioError::InvalidWindow)?;
        if self.eof.is_some_and(|eof| start >= eof) {
            return Ok(None);
        }
        let count = end.saturating_sub(start);
        match tone {
            Some(tone) if !improve => {
                self.enhancer = None;
                let window = tone.source_range(start, count);
                self.prepare(window.start as i128, window.end as i128, history)?;
                Ok(Some(tone.render(&self.view(), start, count)))
            }
            mut tone => {
                if self.isolation != project.audio.isolation {
                    self.enhancer = None;
                    self.isolation = project.audio.isolation;
                }
                let path = &self.path;
                let profile = *self.voice_profile.get_or_insert_with(|| {
                    AudioData::from_file_range(path, 0, VOICE_PROFILE_SAMPLES)
                        .map(|audio| VoiceProfile::analyze(&audio))
                        .unwrap_or_else(|error| {
                            tracing::warn!(%error, "Could not estimate export voice level");
                            VoiceProfile::default()
                        })
                });
                let mut enhancer = self.enhancer.take().unwrap_or_else(|| {
                    VoiceEnhancer::with_settings(
                        self.source.channels(),
                        project.audio.isolation.strength(),
                        profile,
                    )
                });
                let range = enhancer.source_range(start, count);
                let window = tone.as_ref().map_or(range.clone(), |tone| {
                    tone.source_range(range.start, range.len())
                });
                self.prepare(
                    window.start as i128,
                    window.end as i128,
                    STUDIO_SOUND_HISTORY_SAMPLES + history,
                )?;
                let view = self.view();
                let audio = match tone.as_mut() {
                    Some(tone) => {
                        let toned = tone.render(&view, range.start, range.len());
                        enhancer.render(&toned, start, count)
                    }
                    None => enhancer.render(&view, start, count),
                };
                self.enhancer = Some(enhancer);
                Ok(Some(audio))
            }
        }
    }

    fn offset(&self, offsets: &ClipOffsets) -> isize {
        let offset = if self.mic {
            offsets.mic
        } else {
            offsets.system_audio
        };
        ((offset + self.timing_offset_secs) * AudioRenderer::SAMPLE_RATE as f32).round() as isize
    }

    fn prepare(&mut self, start: i128, end: i128, history: usize) -> Result<(), ExportAudioError> {
        let start = usize::try_from(start.max(0)).map_err(|_| ExportAudioError::InvalidWindow)?;
        let end = usize::try_from(end.max(0)).map_err(|_| ExportAudioError::InvalidWindow)?;
        if end < start || end - start > MAX_ENHANCED_WINDOW_SAMPLES || start < self.source_start {
            return Err(ExportAudioError::InvalidWindow);
        }
        let channels = self.source.channels() as usize;
        let retained_start = start.saturating_sub(history).max(self.source_start);
        let discard = retained_start
            .saturating_sub(self.source_start)
            .min(self.samples.len() / channels)
            * channels;
        self.samples.copy_within(discard.., 0);
        self.samples.truncate(self.samples.len() - discard);
        self.source_start = retained_start;
        while self.eof.is_none() && self.source.position() < end as u64 {
            let wanted = (end as u64 - self.source.position()).min(12_000) as usize;
            match self
                .source
                .read_chunk(wanted)
                .map_err(|source| ExportAudioError::Source {
                    source_index: self.source_index,
                    path: self.path.clone(),
                    source,
                })? {
                ChunkRead::Chunk(chunk) => {
                    let chunk_start = usize::try_from(chunk.source_start_sample)
                        .map_err(|_| ExportAudioError::InvalidWindow)?;
                    let discard = retained_start
                        .saturating_sub(chunk_start)
                        .min(chunk.samples.len() / channels)
                        * channels;
                    self.samples.extend_from_slice(&chunk.samples[discard..]);
                }
                ChunkRead::Eof { next_sample } => {
                    self.eof = Some(
                        usize::try_from(next_sample)
                            .map_err(|_| ExportAudioError::InvalidWindow)?,
                    );
                }
            }
        }
        self.available_end = self.eof.unwrap_or(end.max(self.source.position() as usize));
        Ok(())
    }

    fn view(&self) -> ExportAudioView<'_> {
        ExportAudioView {
            samples: &self.samples,
            channels: self.source.channels(),
            source_start: self.source_start,
            available_end: self.available_end,
        }
    }
}

struct ExportAudioView<'a> {
    samples: &'a [f32],
    channels: u16,
    source_start: usize,
    available_end: usize,
}

impl AudioSampleSource for ExportAudioView<'_> {
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_count(&self) -> usize {
        self.available_end
    }
    fn sample(&self, index: usize) -> Option<&f32> {
        index
            .checked_sub(self.source_start * self.channels as usize)
            .and_then(|index| self.samples.get(index))
    }
    fn sample_slice(&self, range: Range<usize>) -> Option<&[f32]> {
        let base = self.source_start * self.channels as usize;
        self.samples
            .get(range.start.checked_sub(base)?..range.end.checked_sub(base)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{AudioSegment, AudioSegmentTrack};
    use cap_audio::AudioData;
    use cap_project::{
        ClipConfiguration, ClipSpeedAudioMode, ClipTransition, ClipTransitionType,
        TimelineConfiguration, TimelineSegment,
    };

    #[test]
    fn source_jobs_are_bounded_joined_and_ordered() {
        use std::{
            sync::{Condvar, Mutex, atomic::AtomicUsize},
            time::Duration,
        };

        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let arrived = Mutex::new(0);
        let changed = Condvar::new();
        let abort = AtomicBool::new(false);
        let mut inputs = (0..9).map(|value| (value, value)).collect::<Vec<_>>();
        let results = run_source_jobs(&mut inputs, &abort, |_, input| {
            let count = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(count, Ordering::SeqCst);
            if *input < 8 {
                let mut count = arrived.lock().unwrap();
                *count += 1;
                changed.notify_all();
                let (_guard, timed_out) = changed
                    .wait_timeout_while(count, Duration::from_secs(2), |count| {
                        *count
                            < (*input / MAX_PARALLEL_AUDIO_SOURCES + 1) * MAX_PARALLEL_AUDIO_SOURCES
                    })
                    .unwrap();
                assert!(!timed_out.timed_out());
            }
            active.fetch_sub(1, Ordering::SeqCst);
            completed.fetch_add(1, Ordering::SeqCst);
            Ok(*input)
        })
        .unwrap();

        assert_eq!(results, (0..9).collect::<Vec<_>>());
        assert_eq!(peak.load(Ordering::SeqCst), MAX_PARALLEL_AUDIO_SOURCES);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(completed.load(Ordering::SeqCst), inputs.len());
        assert!(!abort.load(Ordering::Relaxed));
    }

    #[test]
    fn source_jobs_preserve_first_real_error_and_join_later_sources() {
        use std::sync::atomic::AtomicUsize;

        let completed = AtomicUsize::new(0);
        let abort = AtomicBool::new(false);
        let mut inputs = [(0, 0), (1, 1), (2, 2), (3, 3)];
        let error = run_source_jobs(&mut inputs, &abort, |_, input| {
            completed.fetch_add(1, Ordering::SeqCst);
            match input {
                0 => Err(ExportAudioError::Cancelled),
                1 => Err(ExportAudioError::Sink("first source error".into())),
                2 => Err(ExportAudioError::Sink("later source error".into())),
                _ => Ok(()),
            }
        })
        .unwrap_err();

        assert_eq!(error.to_string(), "first source error");
        assert_eq!(completed.load(Ordering::SeqCst), inputs.len());
        assert!(abort.load(Ordering::Relaxed));
    }

    #[test]
    fn source_worker_panic_becomes_error_after_other_sources_join() {
        use std::sync::atomic::AtomicUsize;

        let completed = AtomicUsize::new(0);
        let abort = AtomicBool::new(false);
        let mut inputs = [(0, 0), (1, 1), (2, 2), (3, 3)];
        let error = run_source_jobs(&mut inputs, &abort, |_, input| {
            if *input == 1 {
                panic!("source worker test");
            }
            completed.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .unwrap_err();

        assert_eq!(
            error.to_string(),
            "Audio source worker failed: source worker test"
        );
        assert_eq!(completed.load(Ordering::SeqCst), inputs.len() - 1);
        assert_eq!(error.source_index(), Some(1));
        assert!(abort.load(Ordering::Relaxed));
    }

    #[test]
    fn failed_source_aborts_and_joins_waiting_peer_without_user_cancellation() {
        use std::time::{Duration, Instant};

        let user_cancellation = AtomicBool::new(false);
        let abort = AtomicBool::new(false);
        let peer_started = AtomicBool::new(false);
        let peer_observed_abort = AtomicBool::new(false);
        let peer_finished = AtomicBool::new(false);
        let error = run_source_jobs(&mut [(0, 0), (1, 1)], &abort, |_, input| {
            let started = Instant::now();
            if *input == 0 {
                while !peer_started.load(Ordering::Acquire)
                    && started.elapsed() < Duration::from_secs(2)
                {
                    std::thread::yield_now();
                }
                assert!(peer_started.load(Ordering::Acquire));
                return Err(ExportAudioError::Sink("first source failed".into()));
            }
            peer_started.store(true, Ordering::Release);
            while !abort.load(Ordering::Relaxed)
                && !user_cancellation.load(Ordering::Relaxed)
                && started.elapsed() < Duration::from_secs(2)
            {
                std::thread::yield_now();
            }
            peer_observed_abort.store(abort.load(Ordering::Relaxed), Ordering::Relaxed);
            peer_finished.store(true, Ordering::Release);
            Err::<(), _>(ExportAudioError::Cancelled)
        })
        .unwrap_err();

        assert_eq!(error.to_string(), "first source failed");
        assert!(peer_observed_abort.load(Ordering::Relaxed));
        assert!(peer_finished.load(Ordering::Acquire));
        assert!(!user_cancellation.load(Ordering::Relaxed));
    }

    #[test]
    fn single_source_job_stays_on_current_thread() {
        let current = std::thread::current().id();
        let results = run_source_jobs(&mut [(7, 0)], &AtomicBool::new(false), |index, value| {
            assert_eq!(std::thread::current().id(), current);
            assert_eq!(index, 7);
            *value += 1;
            Ok(*value)
        })
        .unwrap();
        assert_eq!(results, [1]);
    }

    #[test]
    fn inline_source_panic_preserves_original_source_index() {
        let abort = AtomicBool::new(false);
        let error = run_source_jobs::<_, ()>(&mut [(7, ())], &abort, |_, _| {
            panic!("inline source panic");
        })
        .unwrap_err();
        assert_eq!(error.source_index(), Some(7));
        assert_eq!(
            error.to_string(),
            "Audio source worker failed: inline source panic"
        );
        assert!(abort.load(Ordering::Relaxed));
    }

    fn write_wav(path: &Path, frames: usize, channels: u16) {
        let data_size = frames as u32 * u32::from(channels) * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * u32::from(channels) * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        for index in 0..frames * channels as usize {
            bytes.extend_from_slice(&(((index * 73) % 60_001) as i32 - 30_000).to_le_bytes()[..2]);
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn preparation_recording(directory: &Path) -> RecordingMeta {
        std::fs::write(
            directory.join("recording-meta.json"),
            r#"{
                "pretty_name": "Audio preparation test",
                "segments": [
                    {
                        "display": { "path": "unused.mp4" },
                        "mic": { "path": "mic.wav" },
                        "system_audio": { "path": "system.wav" }
                    },
                    { "display": { "path": "unused.mp4" } },
                    {
                        "display": { "path": "unused.mp4" },
                        "mic": { "path": "incoming.wav" }
                    }
                ]
            }"#,
        )
        .unwrap();
        RecordingMeta::load_for_project(directory).unwrap()
    }

    #[test]
    fn preparation_preserves_readers_positions_and_timing_repair_bits() {
        use crate::editor_instance::SegmentAudioTimingRepair;

        let directory = tempfile::tempdir().unwrap();
        let recording = preparation_recording(directory.path());
        for (name, channels) in [("mic.wav", 1), ("system.wav", 2), ("incoming.wav", 2)] {
            write_wav(&directory.path().join(name), 17_003, channels);
        }
        let user = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let prepared = ExportAudioPreparation::open(
            &recording,
            recording.studio_meta().unwrap(),
            user.clone(),
            abort.clone(),
        )
        .unwrap();
        let identity = |track: &ExportAudioTrack| {
            (
                std::ptr::from_ref(&track.source) as usize,
                track.source_index,
                track.path.clone(),
                track.mic,
                track.source.position(),
            )
        };
        let before = prepared
            .sources
            .tracks
            .iter()
            .flatten()
            .map(identity)
            .collect::<Vec<_>>();
        assert!(before.iter().all(|track| track.4 == 0));
        assert_eq!(
            prepared
                .sources
                .tracks
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            [2, 0, 1]
        );
        let repairs = [
            SegmentAudioTimingRepair {
                mic_offset_secs: -0.0,
                system_audio_offset_secs: f32::from_bits(0x7fc0_1234),
            },
            SegmentAudioTimingRepair::default(),
            SegmentAudioTimingRepair {
                mic_offset_secs: -0.137_125,
                system_audio_offset_secs: 0.0,
            },
        ];
        let mut renderer = prepared
            .finish_with_timing_repair(repairs.into_iter())
            .unwrap();
        let after = renderer
            .sources
            .tracks
            .iter()
            .flatten()
            .map(identity)
            .collect::<Vec<_>>();
        assert_eq!(before, after);
        assert_eq!(
            renderer
                .sources
                .tracks
                .iter()
                .flatten()
                .map(|track| track.timing_offset_secs.to_bits())
                .collect::<Vec<_>>(),
            [
                repairs[0].mic_offset_secs.to_bits(),
                repairs[0].system_audio_offset_secs.to_bits(),
                repairs[2].mic_offset_secs.to_bits()
            ],
        );
        for track in renderer.sources.tracks.iter_mut().flatten() {
            let reference = AudioData::from_file(&track.path).unwrap();
            let ChunkRead::Chunk(chunk) = track.source.read_chunk(257).unwrap() else {
                panic!("prepared source unexpectedly empty");
            };
            assert_eq!(chunk.source_start_sample, 0);
            assert_eq!(
                chunk
                    .samples
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>(),
                reference.samples()[..chunk.samples.len()]
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>(),
            );
        }
        assert!(!user.load(Ordering::Relaxed));
        assert!(!abort.load(Ordering::Relaxed));
    }

    #[test]
    fn invalid_finish_drops_all_prepared_readers() {
        let directory = tempfile::tempdir().unwrap();
        let recording = preparation_recording(directory.path());
        for name in ["mic.wav", "system.wav", "incoming.wav"] {
            write_wav(&directory.path().join(name), 17_003, 1);
        }
        let user = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let prepared = ExportAudioPreparation::open(
            &recording,
            recording.studio_meta().unwrap(),
            user.clone(),
            abort.clone(),
        )
        .unwrap();
        assert!(Arc::strong_count(&user) > 1);
        assert!(matches!(
            prepared.finish(&[]),
            Err(ExportAudioError::InvalidWindow)
        ));
        assert_eq!(Arc::strong_count(&user), 1);
        assert_eq!(Arc::strong_count(&abort), 1);
        assert!(!user.load(Ordering::Relaxed));
        assert!(!abort.load(Ordering::Relaxed));
    }

    #[test]
    fn open_rejects_segment_mismatch_before_missing_source_io() {
        let directory = tempfile::tempdir().unwrap();
        let recording = preparation_recording(directory.path());
        let user = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        assert!(matches!(
            ExportAudioRenderer::open(
                &recording,
                recording.studio_meta().unwrap(),
                &[],
                user.clone(),
                abort.clone(),
            ),
            Err(ExportAudioError::InvalidWindow),
        ));
        assert_eq!(Arc::strong_count(&user), 1);
        assert_eq!(Arc::strong_count(&abort), 1);
        assert!(!abort.load(Ordering::Relaxed));
        assert!(!directory.path().join("mic.wav").exists());
    }

    fn segment(index: u32, start: f64, end: f64) -> TimelineSegment {
        TimelineSegment {
            recording_clip: index,
            start,
            end,
            timescale: 1.0,
            name: None,
            speed_audio_mode: None,
            hide_cursor: None,
            voice_eq: None,
            volume: None,
        }
    }

    fn project() -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![segment(0, 0.001_01, 0.33), segment(1, 0.002_01, 0.29)],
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
            }),
            clips: vec![
                ClipConfiguration {
                    index: 0,
                    offsets: ClipOffsets {
                        mic: -0.003_13,
                        system_audio: 0.001_33,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ClipConfiguration {
                    index: 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn fixture(paths: &[PathBuf], data: &[Arc<AudioData>]) -> (AudioRenderer, ExportAudioRenderer) {
        let cancellation = Arc::new(AtomicBool::new(false));
        let full = vec![
            AudioSegment {
                tracks: vec![
                    AudioSegmentTrack::new(
                        data[0].clone(),
                        |config| config.mic_volume_db,
                        |config| match config.mic_stereo_mode {
                            cap_project::StereoMode::Stereo => StereoMode::Stereo,
                            cap_project::StereoMode::MonoL => StereoMode::MonoL,
                            cap_project::StereoMode::MonoR => StereoMode::MonoR,
                        },
                        |offset| offset.mic,
                    )
                    .with_microphone_enhancement(),
                    AudioSegmentTrack::new(
                        data[1].clone(),
                        |config| config.system_volume_db,
                        |_| StereoMode::Stereo,
                        |offset| offset.system_audio,
                    ),
                ],
            },
            AudioSegment {
                tracks: vec![
                    AudioSegmentTrack::new(
                        data[2].clone(),
                        |config| config.mic_volume_db,
                        |config| match config.mic_stereo_mode {
                            cap_project::StereoMode::Stereo => StereoMode::Stereo,
                            cap_project::StereoMode::MonoL => StereoMode::MonoL,
                            cap_project::StereoMode::MonoR => StereoMode::MonoR,
                        },
                        |offset| offset.mic,
                    )
                    .with_microphone_enhancement(),
                ],
            },
        ];
        let tracks = vec![
            vec![
                ExportAudioTrack::open(&paths[0], 0, true, 0.0, &cancellation, &cancellation)
                    .unwrap(),
                ExportAudioTrack::open(&paths[1], 1, false, 0.0, &cancellation, &cancellation)
                    .unwrap(),
            ],
            vec![
                ExportAudioTrack::open(&paths[2], 2, true, 0.0, &cancellation, &cancellation)
                    .unwrap(),
            ],
        ];
        (
            AudioRenderer::new(full),
            ExportAudioRenderer {
                renderer: AudioRenderer::new(Vec::new()),
                sources: ExportAudioSources {
                    tracks,
                    abort: cancellation.clone(),
                    cancellation,
                },
                failure: None,
            },
        )
    }

    #[test]
    fn unused_source_detachment_preserves_slots_identity_and_project() {
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for (path, channels) in paths.iter().zip([1, 2, 2]) {
            write_wav(path, 17_003, channels);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        for variant in 0..9 {
            let (_, mut candidate) = fixture(&paths, &data);
            candidate.sources.tracks[1].push(
                ExportAudioTrack::open(
                    &paths[2],
                    3,
                    false,
                    0.0,
                    &candidate.sources.cancellation,
                    &candidate.sources.abort,
                )
                .unwrap(),
            );
            for track in candidate.sources.tracks.iter_mut().flatten() {
                track.prepare(10, 100, 0).unwrap();
            }
            let identity = |track: &ExportAudioTrack| {
                (
                    track.source_index,
                    track.path.clone(),
                    track.source.position(),
                    track.samples.as_ptr() as usize,
                    track.samples.len(),
                )
            };
            let before = candidate
                .sources
                .tracks
                .iter()
                .flatten()
                .map(identity)
                .collect::<Vec<_>>();
            let mut project = project();
            let expected_unused = match variant {
                0 => {
                    project.timeline = None;
                    vec![]
                }
                1 => vec![],
                2 => {
                    project.audio.mute = true;
                    for segment in &mut project.timeline.as_mut().unwrap().segments {
                        segment.speed_audio_mode = Some(ClipSpeedAudioMode::Mute);
                    }
                    vec![]
                }
                3 => {
                    project
                        .timeline
                        .as_mut()
                        .unwrap()
                        .transitions
                        .push(ClipTransition {
                            segment_index: 1,
                            kind: ClipTransitionType::CrossFade,
                            duration: 0.13,
                        });
                    vec![]
                }
                4 => {
                    project.timeline.as_mut().unwrap().segments = vec![segment(0, 0.0, 0.1)];
                    vec![2, 3]
                }
                5 => {
                    project.timeline.as_mut().unwrap().segments = vec![segment(1, 0.0, 0.1)];
                    vec![0, 1]
                }
                6 => {
                    project.timeline.as_mut().unwrap().segments = vec![segment(9, 0.0, 0.1)];
                    vec![0, 1, 2, 3]
                }
                7 => {
                    project.timeline.as_mut().unwrap().segments.clear();
                    vec![0, 1, 2, 3]
                }
                8 => {
                    project.timeline.as_mut().unwrap().segments =
                        vec![segment(0, 0.0, 0.1), segment(0, 0.2, 0.3)];
                    vec![2, 3]
                }
                _ => unreachable!(),
            };
            let project_before = format!("{project:?}");
            let detached = candidate.take_unused_sources(&project);
            let unused_indices = detached
                .iter()
                .flat_map(|validation| validation.sources.tracks.iter().flatten())
                .map(|track| track.source_index)
                .collect::<Vec<_>>();
            assert_eq!(unused_indices, expected_unused, "variant {variant}");
            assert_eq!(candidate.sources.tracks.len(), 2);
            for (clip_index, tracks) in candidate.sources.tracks.iter().enumerate() {
                for track in tracks {
                    assert_eq!(track.source_index / 2, clip_index);
                }
            }
            let mut after = candidate
                .sources
                .tracks
                .iter()
                .flatten()
                .chain(
                    detached
                        .iter()
                        .flat_map(|validation| validation.sources.tracks.iter().flatten()),
                )
                .map(identity)
                .collect::<Vec<_>>();
            after.sort_by_key(|track| track.0);
            assert_eq!(after, before, "variant {variant}");
            assert_eq!(format!("{project:?}"), project_before);
            assert!(candidate.take_unused_sources(&project).is_none());
            if let Some(detached) = detached {
                detached.validate_to_end().unwrap();
            }
            candidate.validate_to_end().unwrap();
        }
    }

    #[test]
    fn detachment_does_not_split_more_than_four_readers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 17_003, 2);
        let paths = vec![path.clone(); 3];
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        let (_, mut candidate) = fixture(&paths, &data);
        for index in 3..5 {
            candidate.sources.tracks[1].push(
                ExportAudioTrack::open(
                    &path,
                    index,
                    false,
                    0.0,
                    &candidate.sources.cancellation,
                    &candidate.sources.abort,
                )
                .unwrap(),
            );
        }
        let mut project = project();
        project.timeline.as_mut().unwrap().segments.truncate(1);
        assert!(candidate.take_unused_sources(&project).is_none());
        assert_eq!(candidate.sources.tracks.iter().flatten().count(), 5);
    }

    #[test]
    #[ignore = "requires CAP_STUDIO_SOUND_TEST_AUDIO pointing to a local microphone recording"]
    fn studio_sound_real_voice_matches_preview_and_export_at_every_tier() {
        ffmpeg::init().unwrap();
        let path = PathBuf::from(std::env::var_os("CAP_STUDIO_SOUND_TEST_AUDIO").unwrap());
        let audio = Arc::new(AudioData::from_file(&path).unwrap());
        let paths = vec![path; 3];
        let data = vec![audio.clone(); 3];
        for isolation in [
            cap_project::VoiceIsolation::Light,
            cap_project::VoiceIsolation::Balanced,
            cap_project::VoiceIsolation::Strong,
        ] {
            let (mut preview, mut export) = fixture(&paths, &data);
            let mut project = ProjectConfiguration::default();
            project.audio.improve = true;
            project.audio.isolation = isolation;
            project.audio.system_volume_db = f32::NEG_INFINITY;
            let mut count = 0;
            while let Some((frames, expected)) = preview.render_frame_raw(4096, &project) {
                let mut actual = Vec::new();
                let written = export
                    .render_chunks(4096, &project, |_, samples| {
                        actual.extend_from_slice(samples);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(written, Some(frames));
                assert_eq!(actual, expected, "tier {isolation:?}, frame {count}");
                count += frames;
            }
            assert_eq!(count, audio.sample_count());
            assert_ne!(
                export.sources.tracks[0][0].voice_profile.unwrap(),
                VoiceProfile::default()
            );
            eprintln!("{isolation:?}: {count} microphone frames match exactly");
        }
    }

    #[test]
    #[ignore = "requires CAP_STUDIO_SOUND_BENCH_RECORDING pointing to a local Studio recording"]
    fn studio_sound_streams_a_real_recording_with_bounded_memory() {
        ffmpeg::init().unwrap();
        let path = std::env::var_os("CAP_STUDIO_SOUND_BENCH_RECORDING").unwrap();
        let recording = RecordingMeta::load_for_project(Path::new(&path)).unwrap();
        let mut totals = Vec::new();
        for improve in [false, true] {
            let started = std::time::Instant::now();
            let mut preparation = ExportAudioPreparation::open(
                &recording,
                recording.studio_meta().unwrap(),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            let mut project = ProjectConfiguration::default();
            project.audio.improve = improve;
            let mut count = 0_usize;
            let mut peak_window_bytes = 0;
            let mut output = [0.0; EXPORT_AUDIO_BLOCK_SAMPLES * 2];
            for clip in 0..preparation.sources.tracks.len() {
                let mut cursor = 0;
                loop {
                    output.fill(0.0);
                    let rendered = preparation
                        .sources
                        .render(
                            &project,
                            clip as u32,
                            None,
                            cursor,
                            EXPORT_AUDIO_BLOCK_SAMPLES,
                            &mut output,
                        )
                        .unwrap();
                    assert!(
                        output
                            .iter()
                            .all(|sample| sample.is_finite() && sample.abs() <= 1.0)
                    );
                    let bytes = preparation
                        .sources
                        .tracks
                        .iter()
                        .flatten()
                        .map(|track| {
                            assert!(
                                track.samples.len() / usize::from(track.source.channels())
                                    <= MAX_ENHANCED_WINDOW_SAMPLES
                            );
                            track.samples.capacity() * size_of::<f32>()
                        })
                        .sum::<usize>();
                    peak_window_bytes = peak_window_bytes.max(bytes);
                    cursor += rendered;
                    if rendered == 0 {
                        break;
                    }
                }
                count += cursor;
            }
            assert!(count > 0);
            totals.push(count);
            eprintln!(
                "studio_sound={improve}, audio_seconds={:.3}, elapsed_seconds={:.3}, source_window_bytes={peak_window_bytes}",
                count as f64 / 48_000.0,
                started.elapsed().as_secs_f64()
            );
        }
        assert_eq!(totals[0], totals[1]);
    }

    #[test]
    fn bounded_sink_matches_full_renderer_at_original_request_boundaries() {
        assert_bounded_sink_variants(0..22, &[1, 7, 997, 4_096, 4_800, 48_001, 96_000, 384_000]);
    }

    #[test]
    fn clip_volume_matches_preview_in_streaming_exports_and_transitions() {
        assert_bounded_sink_variants(22..26, &[1, 997, 4_800, 48_001]);
    }

    #[test]
    fn eligibility_accepts_studio_sound_short_forward_cuts() {
        let mut short_cut = project();
        short_cut
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .push(segment(0, 0.34, 0.36));
        assert!(ExportAudioRenderer::eligible_sources(&short_cut, 3));
        short_cut.audio.improve = true;
        assert!(ExportAudioRenderer::eligible_sources(&short_cut, 3));
        short_cut.audio.mute = true;
        assert!(ExportAudioRenderer::eligible_sources(&short_cut, 3));

        let mut long_cut = project();
        long_cut.audio.improve = true;
        long_cut
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .push(segment(0, 1.0, 1.5));
        assert!(ExportAudioRenderer::eligible_sources(&long_cut, 3));

        let mut exact_split = project();
        exact_split.audio.improve = true;
        exact_split
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .push(segment(0, 0.33, 0.9));
        assert!(ExportAudioRenderer::eligible_sources(&exact_split, 3));

        short_cut.timeline.as_mut().unwrap().segments[2].start = 0.32;
        assert!(!ExportAudioRenderer::eligible_sources(&short_cut, 3));
    }

    #[test]
    fn studio_sound_transition_with_single_sample_requests_keeps_lookahead() {
        assert_bounded_sink_variants([19], &[1]);
    }

    #[test]
    fn short_studio_sound_cuts_match_preview_after_history_rolls() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for ((path, frames), channels) in
            paths.iter().zip([144_013, 96_007, 168_013]).zip([1, 2, 2])
        {
            write_wav(path, frames, channels);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        for (tier, isolation) in [
            cap_project::VoiceIsolation::Light,
            cap_project::VoiceIsolation::Balanced,
            cap_project::VoiceIsolation::Strong,
        ]
        .into_iter()
        .enumerate()
        {
            for offset in [0, 1] {
                let mut project = project();
                project.audio.improve = true;
                project.audio.isolation = isolation;
                if offset == 1 {
                    project.clips[0].offsets.mic = 0.137_125;
                    project.clips[0].offsets.system_audio = -0.031_25;
                    project.clips[1].offsets.mic = -0.117_125;
                    project.audio.mic_stereo_mode = cap_project::StereoMode::MonoR;
                }
                project.timeline.as_mut().unwrap().segments = vec![
                    segment(0, 0.001_01, 0.72),
                    segment(0, 0.73, 0.8),
                    segment(0, 0.800_02, 0.92),
                    segment(0, 1.0, 1.63),
                    segment(1, 0.35, 1.4),
                    segment(1, 1.5, 2.2),
                    segment(0, 1.8, 2.5),
                    segment(0, 2.500_02, 3.05),
                ];
                let requests = [997, 4_096, 48_001]
                    .into_iter()
                    .chain((tier == 1 && offset == 0).then_some(1));
                for request in requests {
                    let (mut reference, mut candidate) = fixture(&paths, &data);
                    reference.set_playhead(0.0, &project);
                    loop {
                        let expected = reference.render_frame_raw(request, &project);
                        let mut actual = Vec::new();
                        let written = candidate
                            .render_chunks(request, &project, |offset, samples| {
                                assert_eq!(offset * 2, actual.len());
                                assert!(samples.len() <= EXPORT_AUDIO_BLOCK_SAMPLES * 2);
                                actual.extend_from_slice(samples);
                                Ok(())
                            })
                            .unwrap_or_else(|error| {
                                panic!("{isolation:?}, offset {offset}, request {request}: {error}")
                            });
                        assert_eq!(written, expected.as_ref().map(|(count, _)| *count));
                        let expected = expected.as_ref().map_or(&[][..], |(_, data)| data);
                        assert_eq!(actual.len(), expected.len());
                        assert!(
                            actual
                                .iter()
                                .map(|sample| sample.to_bits())
                                .eq(expected.iter().map(|sample| sample.to_bits())),
                            "{isolation:?}, offset {offset}, request {request}"
                        );
                        for track in candidate.sources.tracks.iter().flatten() {
                            let limit = if track.enhancer.is_some() {
                                MAX_ENHANCED_WINDOW_SAMPLES
                                    + VOICE_PREROLL_SAMPLES
                                    + VOICE_WINDOW_PADDING_SAMPLES
                            } else {
                                EXPORT_AUDIO_BLOCK_SAMPLES
                            };
                            assert!(
                                track.samples.len() <= limit * track.source.channels() as usize
                            );
                        }
                        if written.is_none() {
                            break;
                        }
                    }
                    candidate.validate_to_end().unwrap();
                }
            }
        }
    }

    fn write_voice_like_wav(path: &Path, frames: usize, channels: u16, seed: u64) {
        let data_size = frames as u32 * u32::from(channels) * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * u32::from(channels) * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        let mut state = seed | 1;
        for frame in 0..frames {
            let t = frame as f64 / 48_000.0;
            let envelope = ((t * 2.7).sin() * 0.5 + 0.5).powi(3)
                * if (t * 0.9).fract() < 0.2 { 0.02 } else { 1.0 };
            for _ in 0..channels {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
                let voice =
                    (t * 2.0 * std::f64::consts::PI * (140.0 + 40.0 * (t * 3.1).sin())).sin();
                let value = (voice * 0.6 + noise * 0.4) * envelope * 30_000.0;
                bytes.extend_from_slice(&(value as i16).to_le_bytes());
            }
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn write_clicky_voice_wav(path: &Path, frames: usize, channels: u16, seed: u64) {
        write_voice_like_wav(path, frames, channels, seed);
        let mut bytes = std::fs::read(path).unwrap();
        let channels = usize::from(channels);
        let mut frame = 2_000 + seed as usize * 37;
        while frame + 8 < frames {
            for width in 0..1 + frame % 5 {
                let index = 44 + ((frame + width) * channels) * 2;
                let value = if frame.is_multiple_of(2) {
                    24_000i16
                } else {
                    -24_000
                };
                bytes[index..index + 2].copy_from_slice(&value.to_le_bytes());
            }
            frame += 2_400 + (frame * 7_919) % 4_800;
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn voice_eq_matches_preview_across_cuts_clips_and_studio_sound() {
        use cap_project::{VoiceDeclick, VoiceEq, VoiceEqPreset};
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for (((path, frames), channels), seed) in paths
            .iter()
            .zip([168_013, 96_007, 150_013])
            .zip([1, 2, 2])
            .zip([5, 9, 13])
        {
            write_clicky_voice_wav(path, frames, channels, seed);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        let eq = |preset, declick| VoiceEq {
            declick,
            ..VoiceEq::from_preset(preset)
        };
        let declick_only = VoiceEq {
            enabled: false,
            ..eq(VoiceEqPreset::Natural, VoiceDeclick::Strong)
        };
        for variant in 0..10 {
            let mut project = project();
            project.audio.improve = variant % 2 == 1;
            let timeline = project.timeline.as_mut().unwrap();
            timeline.segments = vec![
                segment(0, 0.001_01, 0.72),
                segment(0, 0.73, 0.8),
                segment(0, 0.800_02, 0.92),
                segment(0, 1.0, 1.63),
                segment(1, 0.35, 1.4),
                segment(1, 1.5, 2.2),
                segment(0, 1.8, 2.5),
                segment(0, 2.500_02, 3.05),
            ];
            match variant / 2 {
                0 => {
                    for segment in &mut timeline.segments {
                        segment.voice_eq = Some(eq(VoiceEqPreset::Clear, VoiceDeclick::Off));
                    }
                }
                1 => {
                    let settings = [
                        Some(eq(VoiceEqPreset::Clear, VoiceDeclick::Off)),
                        None,
                        Some(eq(VoiceEqPreset::Warm, VoiceDeclick::Strong)),
                        Some(declick_only),
                        Some(eq(VoiceEqPreset::Bright, VoiceDeclick::Light)),
                        None,
                        Some(eq(VoiceEqPreset::Broadcast, VoiceDeclick::Light)),
                        Some(eq(VoiceEqPreset::Broadcast, VoiceDeclick::Light)),
                    ];
                    for (segment, voice_eq) in timeline.segments.iter_mut().zip(settings) {
                        segment.voice_eq = voice_eq;
                    }
                }
                2 => {
                    timeline.segments = vec![segment(0, 0.2, 2.9), segment(1, 0.4, 2.5)];
                    timeline.segments[0].voice_eq =
                        Some(eq(VoiceEqPreset::Natural, VoiceDeclick::Strong));
                    timeline.segments[1].voice_eq =
                        Some(eq(VoiceEqPreset::Warm, VoiceDeclick::Off));
                    timeline.transitions.push(ClipTransition {
                        segment_index: 1,
                        kind: ClipTransitionType::CrossFade,
                        duration: 0.431_234_567,
                    });
                }
                3 => {
                    for segment in &mut timeline.segments {
                        segment.voice_eq = Some(declick_only);
                    }
                    timeline.segments[5].voice_eq = None;
                    project.clips[0].offsets.mic = 0.137_125;
                    project.clips[1].offsets.mic = -0.117_125;
                    project.audio.mic_stereo_mode = cap_project::StereoMode::MonoR;
                    project.audio.mic_volume_db = 4.0;
                }
                _ => {
                    for segment in &mut timeline.segments {
                        segment.voice_eq = Some(eq(VoiceEqPreset::Bright, VoiceDeclick::Strong));
                    }
                    project.audio.mute = variant == 8;
                    project.audio.mic_volume_db = if variant == 9 { -30.0 } else { 0.0 };
                }
            }
            for request in [997, 4_096, 48_001] {
                let context = format!("variant {variant}, request {request}");
                let (mut reference, mut candidate) = fixture(&paths, &data);
                reference.set_playhead(0.0, &project);
                loop {
                    let expected = reference.render_frame_raw(request, &project);
                    let mut actual = Vec::new();
                    let written = candidate
                        .render_chunks(request, &project, |offset, samples| {
                            assert_eq!(offset * 2, actual.len());
                            assert!(samples.len() <= EXPORT_AUDIO_BLOCK_SAMPLES * 2);
                            actual.extend_from_slice(samples);
                            Ok(())
                        })
                        .unwrap_or_else(|error| panic!("{context}: {error}"));
                    assert_eq!(
                        written,
                        expected.as_ref().map(|(count, _)| *count),
                        "{context}"
                    );
                    let expected = expected.as_ref().map_or(&[][..], |(_, data)| data);
                    assert_eq!(actual.len(), expected.len(), "{context}");
                    if let Some(index) = actual
                        .iter()
                        .zip(expected)
                        .position(|(a, b)| a.to_bits() != b.to_bits())
                    {
                        panic!(
                            "{context}: sample {index} differs: {} vs {}",
                            actual[index], expected[index]
                        );
                    }
                    for track in candidate.sources.tracks.iter().flatten() {
                        let limit = MAX_ENHANCED_WINDOW_SAMPLES
                            + STUDIO_SOUND_HISTORY_SAMPLES
                            + VOICE_TONE_LOOKBEHIND_SAMPLES;
                        assert!(
                            track.samples.len() <= limit * track.source.channels() as usize,
                            "{context}: source window grew to {}",
                            track.samples.len()
                        );
                    }
                    if written.is_none() {
                        break;
                    }
                }
                candidate.validate_to_end().unwrap();
            }
        }
    }

    #[test]
    fn voice_eq_changes_only_the_microphone() {
        use cap_project::{VoiceDeclick, VoiceEq, VoiceEqPreset};
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for (((path, frames), channels), seed) in paths
            .iter()
            .zip([96_013, 96_007, 96_013])
            .zip([1, 2, 2])
            .zip([5, 9, 13])
        {
            write_clicky_voice_wav(path, frames, channels, seed);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        let render = |project: &ProjectConfiguration| {
            let (mut reference, _) = fixture(&paths, &data);
            reference.set_playhead(0.0, project);
            let mut output = Vec::new();
            while let Some((_, samples)) = reference.render_frame_raw(4_096, project) {
                output.extend(samples);
            }
            output
        };
        let mut silent_mic = project();
        silent_mic.audio.mic_volume_db = f32::NEG_INFINITY;
        let system_only = render(&silent_mic);
        for segment in &mut silent_mic.timeline.as_mut().unwrap().segments {
            segment.voice_eq = Some(VoiceEq {
                declick: VoiceDeclick::Strong,
                ..VoiceEq::from_preset(VoiceEqPreset::Broadcast)
            });
        }
        assert_eq!(render(&silent_mic), system_only);
        let mut plain = project();
        let original = render(&plain);
        for segment in &mut plain.timeline.as_mut().unwrap().segments {
            segment.voice_eq = Some(VoiceEq {
                enabled: false,
                ..VoiceEq::default()
            });
        }
        assert_eq!(render(&plain), original);
        for segment in &mut plain.timeline.as_mut().unwrap().segments {
            segment.voice_eq = Some(VoiceEq::from_preset(VoiceEqPreset::Bright));
        }
        assert_ne!(render(&plain), original);
    }

    #[test]
    fn studio_sound_random_cuts_never_reject_the_export_window() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for (((path, frames), channels), seed) in paths
            .iter()
            .zip([300_013, 250_007, 280_013])
            .zip([1, 2, 2])
            .zip([11, 23, 37])
        {
            write_voice_like_wav(path, frames, channels, seed);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        let iterations = std::env::var("CAP_AUDIO_FUZZ_ITERATIONS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(12u64);
        let mut state = std::env::var("CAP_AUDIO_FUZZ_SEED")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(0x9e37_79b9_7f4a_7c15u64);
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound.max(1)
        };
        let mut failures = Vec::new();
        for iteration in 0..iterations {
            let mut project = project();
            project.audio.improve = true;
            project.audio.isolation = [
                cap_project::VoiceIsolation::Light,
                cap_project::VoiceIsolation::Balanced,
                cap_project::VoiceIsolation::Strong,
            ][next(3) as usize];
            for clip in &mut project.clips {
                clip.offsets.mic = if next(2) == 0 {
                    0.0
                } else {
                    (next(600_001) as f32 - 300_000.0) / 1_000_000.0
                };
                clip.offsets.system_audio = if next(2) == 0 {
                    0.0
                } else {
                    (next(600_001) as f32 - 300_000.0) / 1_000_000.0
                };
            }
            let mut cursors = [
                next(48_000) as f64 / 48_000.0,
                next(48_000) as f64 / 48_000.0,
            ];
            let mut segments = Vec::new();
            while segments.len() < 14 {
                let clip = next(2) as usize;
                if cursors[clip] > 6.0 {
                    if cursors.iter().all(|cursor| *cursor > 6.0) {
                        break;
                    }
                    continue;
                }
                let gap = match next(5) {
                    0 => 0,
                    1 => 1 + next(480),
                    2 => 480 + next(9_600),
                    3 => 9_600 + next(40_000),
                    _ => 40_000 + next(100_000),
                } as f64
                    / 48_000.0;
                let start = cursors[clip] + gap;
                let end = start + (24 + next(60_000)) as f64 / 48_000.0;
                segments.push(segment(clip as u32, start, end));
                cursors[clip] = end;
            }
            project.timeline.as_mut().unwrap().segments = segments;
            if !ExportAudioRenderer::eligible_sources(&project, 3) {
                continue;
            }
            let request = [1, 480, 997, 4_096, 4_097, 48_001][next(6) as usize];
            let (mut reference, mut candidate) = fixture(&paths, &data);
            reference.set_playhead(0.0, &project);
            let mut position = 0;
            loop {
                let expected = reference.render_frame_raw(request, &project);
                let mut actual = Vec::new();
                let written = match candidate.render_chunks(request, &project, |_, samples| {
                    actual.extend_from_slice(samples);
                    Ok(())
                }) {
                    Ok(written) => written,
                    Err(error) => {
                        let segments = project
                            .timeline
                            .as_ref()
                            .unwrap()
                            .segments
                            .iter()
                            .map(|segment| (segment.recording_clip, segment.start, segment.end))
                            .collect::<Vec<_>>();
                        let offsets = project
                            .clips
                            .iter()
                            .map(|clip| (clip.offsets.mic, clip.offsets.system_audio))
                            .collect::<Vec<_>>();
                        failures.push(format!(
                            "iteration {iteration} request {request} at output sample {position}: {error}\n{:?} {offsets:?}\n{segments:?}",
                            project.audio.isolation
                        ));
                        break;
                    }
                };
                assert_eq!(
                    written,
                    expected.as_ref().map(|(count, _)| *count),
                    "iteration {iteration} request {request} at output sample {position}"
                );
                assert_eq!(
                    actual.len(),
                    expected.as_ref().map_or(0, |(_, data)| data.len()),
                    "iteration {iteration} request {request} at output sample {position}"
                );
                let Some(written) = written else {
                    break;
                };
                position += written;
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }

    #[test]
    fn fullscreen_holds_match_full_renderer_without_retaining_whole_tracks() {
        assert_bounded_sink_variants(26..32, &[1, 7, 997, 4_096, 48_001]);
    }

    #[test]
    fn streaming_eligibility_accepts_valid_fullscreen_holds() {
        let mut project = project();
        let hold = serde_json::from_value(serde_json::json!({
            "start": 0.1, "end": 0.2, "layout": "fullscreen"
        }))
        .unwrap();
        project.timeline.as_mut().unwrap().text_segments.push(hold);
        assert!(ExportAudioRenderer::eligible_sources(&project, 3));
        for (start, end) in [
            (f64::NAN, 0.2),
            (f64::NEG_INFINITY, 0.2),
            (-1.0, 0.2),
            (0.1, 0.1),
            (0.2, 0.1),
            (0.1, f64::NAN),
            (0.1, 1e9),
            (0.1, f64::INFINITY),
            (0.1, f64::MAX),
        ] {
            let hold = &mut project.timeline.as_mut().unwrap().text_segments[0];
            hold.start = start;
            hold.end = end;
            assert!(
                !ExportAudioRenderer::eligible_sources(&project, 3),
                "{start}..{end}"
            );
        }
        project.timeline.as_mut().unwrap().text_segments[0].enabled = false;
        assert!(ExportAudioRenderer::eligible_sources(&project, 3));
        let hold = &mut project.timeline.as_mut().unwrap().text_segments[0];
        hold.enabled = true;
        hold.start = 10.;
        hold.end = 11.;
        assert!(ExportAudioRenderer::eligible_sources(&project, 3));
    }

    #[test]
    fn style_after_video_exports_bounded_silence_until_project_end() {
        let mut project = project();
        let timeline = project.timeline.as_mut().unwrap();
        timeline.style_segments.push(cap_project::StyleSegment {
            start: 0.75,
            end: 1.0,
            ..Default::default()
        });
        let video_frames =
            (timeline.video_duration() * f64::from(AudioRenderer::SAMPLE_RATE)).round() as usize;
        let mut renderer = ExportAudioRenderer {
            renderer: AudioRenderer::new(Vec::new()),
            sources: ExportAudioSources {
                tracks: Vec::new(),
                cancellation: Arc::new(AtomicBool::new(false)),
                abort: Arc::new(AtomicBool::new(false)),
            },
            failure: None,
        };
        renderer
            .renderer
            .set_playhead(timeline.video_duration(), &project);
        let mut frames = 0;
        let written = renderer
            .render_chunks(48_000, &project, |offset, block| {
                assert_eq!(offset, frames);
                assert!(block.len() <= EXPORT_AUDIO_BLOCK_SAMPLES * 2);
                assert!(block.iter().all(|sample| *sample == 0.0));
                frames += block.len() / 2;
                Ok(())
            })
            .unwrap();
        assert_eq!(written, Some(48_000 - video_frames));
        assert_eq!(frames, 48_000 - video_frames);
        assert!(
            renderer
                .render_chunks(1024, &project, |_, _| unreachable!())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn fullscreen_hold_emits_silence_without_reading_audio_and_cancels_between_blocks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 48_000, 1);
        let data = Arc::new(AudioData::from_file(&path).unwrap());
        let (_, mut candidate) = fixture(
            &[path.clone(), path.clone(), path],
            &[data.clone(), data.clone(), data],
        );
        let mut project = project();
        project.timeline.as_mut().unwrap().text_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 0.0, "end": 1.0, "layout": "fullscreen"
            }))
            .unwrap(),
        );
        let mut samples = Vec::new();
        assert_eq!(
            candidate
                .render_chunks(4_096, &project, |_, block| {
                    samples.extend_from_slice(block);
                    Ok(())
                })
                .unwrap(),
            Some(4_096)
        );
        assert_eq!(samples, vec![0.0; 4_096 * 2]);
        assert!(
            candidate
                .sources
                .tracks
                .iter()
                .flatten()
                .all(|track| track.source.position() == 0)
        );

        let cancellation = candidate.sources.cancellation.clone();
        let mut blocks = 0;
        assert!(matches!(
            candidate.render_chunks(48_000, &project, |_, block| {
                assert!(block.iter().all(|sample| *sample == 0.0));
                blocks += 1;
                cancellation.store(true, Ordering::Relaxed);
                Ok(())
            }),
            Err(ExportAudioError::Cancelled)
        ));
        assert_eq!(blocks, 1);
        assert!(
            candidate
                .sources
                .tracks
                .iter()
                .flatten()
                .all(|track| track.source.position() == 0)
        );
        assert!(matches!(
            candidate.validate_to_end(),
            Err(ExportAudioError::Cancelled)
        ));
    }

    fn assert_bounded_sink_variants(variants: impl IntoIterator<Item = usize>, requests: &[usize]) {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let paths =
            ["mic.wav", "system.wav", "incoming.wav"].map(|name| directory.path().join(name));
        for ((path, frames), channels) in paths.iter().zip([17_003, 9_007, 23_013]).zip([1, 2, 2]) {
            write_wav(path, frames, channels);
        }
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        for variant in variants {
            let mut project = project();
            match variant {
                0 => project.timeline = None,
                1 => {}
                2 | 3 => project
                    .timeline
                    .as_mut()
                    .unwrap()
                    .transitions
                    .push(ClipTransition {
                        segment_index: 1,
                        kind: if variant == 2 {
                            ClipTransitionType::CrossFade
                        } else {
                            ClipTransitionType::FadeThroughBlack
                        },
                        duration: 0.131_234_567,
                    }),
                4 => {
                    project.timeline.as_mut().unwrap().segments[0].speed_audio_mode =
                        Some(ClipSpeedAudioMode::Mute)
                }
                5 => project.audio.mute = true,
                6 => project.audio.mic_stereo_mode = cap_project::StereoMode::MonoL,
                7 => project.audio.mic_stereo_mode = cap_project::StereoMode::MonoR,
                8 => project.audio.mic_volume_db = f32::NAN,
                9 => project.audio.mic_volume_db = f32::INFINITY,
                10 => project.audio.system_volume_db = f32::NEG_INFINITY,
                11 => project.clips[0].offsets.mic = 0.9,
                12 => project.clips[0].offsets.system_audio = -0.9,
                13 => project
                    .timeline
                    .as_mut()
                    .unwrap()
                    .segments
                    .push(segment(0, 0.34, 0.36)),
                14 => project.timeline.as_mut().unwrap().segments[1].recording_clip = 9,
                15 => {
                    project.audio.mic_volume_db = 4.0;
                    project.audio.system_volume_db = -29.9;
                }
                16 => project.audio.improve = true,
                17 => {
                    project.audio.improve = true;
                    project.timeline = None;
                }
                18 => {
                    project.audio.improve = true;
                    project.audio.mic_stereo_mode = cap_project::StereoMode::MonoR;
                }
                19 => {
                    project.audio.improve = true;
                    project
                        .timeline
                        .as_mut()
                        .unwrap()
                        .transitions
                        .push(ClipTransition {
                            segment_index: 1,
                            kind: ClipTransitionType::CrossFade,
                            duration: 0.131_234_567,
                        });
                }
                20 | 21 => {
                    project.audio.improve = true;
                    project.audio.isolation = if variant == 20 {
                        cap_project::VoiceIsolation::Light
                    } else {
                        cap_project::VoiceIsolation::Strong
                    };
                }
                22..=25 => {
                    let timeline = project.timeline.as_mut().unwrap();
                    timeline.segments[0].volume = Some(if variant == 22 { 0.0 } else { 0.5 });
                    timeline.segments[1].volume = Some(2.0);
                    if variant >= 24 {
                        timeline.transitions.push(ClipTransition {
                            segment_index: 1,
                            kind: if variant == 24 {
                                ClipTransitionType::CrossFade
                            } else {
                                ClipTransitionType::FadeThroughBlack
                            },
                            duration: 0.131_234_567,
                        });
                    }
                }
                26..=31 => {
                    project.audio.improve = variant == 30;
                    let timeline = project.timeline.as_mut().unwrap();
                    let windows: &[(f64, f64)] = match variant {
                        26 => &[(0.0, 0.071_234_567)],
                        27 | 30 => &[(0.113_456_789, 0.224_567_891)],
                        28 => &[(0.1, 0.2), (0.15, 0.25), (0.25, 0.3)],
                        29 => &[(0.25, 0.4)],
                        31 => &[(0.0, 0.1), (0.4, 0.5), (0.816_98, 0.9)],
                        _ => unreachable!(),
                    };
                    timeline.text_segments = windows
                        .iter()
                        .map(|&(start, end)| {
                            serde_json::from_value(serde_json::json!({
                                "start": start, "end": end, "layout": "fullscreen"
                            }))
                            .unwrap()
                        })
                        .collect();
                    if variant == 29 {
                        timeline.transitions.push(ClipTransition {
                            segment_index: 1,
                            kind: ClipTransitionType::CrossFade,
                            duration: 0.131_234_567,
                        });
                    }
                }
                _ => unreachable!(),
            }
            for &request in requests {
                let (mut reference, mut candidate) = fixture(&paths, &data);
                reference.set_playhead(0.0, &project);
                loop {
                    let expected = reference.render_frame_raw(request, &project);
                    let mut actual = Vec::new();
                    let written = candidate
                        .render_chunks(request, &project, |offset, samples| {
                            assert!(samples.len() <= EXPORT_AUDIO_BLOCK_SAMPLES * 2);
                            assert_eq!(offset * 2, actual.len());
                            actual.extend_from_slice(samples);
                            Ok(())
                        })
                        .unwrap_or_else(|error| {
                            panic!("variant {variant}, request {request}: {error}")
                        });
                    assert_eq!(
                        written,
                        expected.as_ref().map(|(count, _)| *count),
                        "variant {variant}, request {request}"
                    );
                    assert_eq!(
                        actual
                            .iter()
                            .map(|value| value.to_bits())
                            .collect::<Vec<_>>(),
                        expected
                            .as_ref()
                            .map(|(_, values)| values
                                .iter()
                                .map(|value| value.to_bits())
                                .collect::<Vec<_>>())
                            .unwrap_or_default(),
                        "variant {variant}, request {request}"
                    );
                    assert_eq!(
                        reference.elapsed_samples_to_playhead().to_bits(),
                        candidate.renderer.elapsed_samples_to_playhead().to_bits()
                    );
                    for track in candidate.sources.tracks.iter().flatten() {
                        assert!(
                            track.samples.len()
                                <= (if track.enhancer.is_some() {
                                    MAX_ENHANCED_WINDOW_SAMPLES + STUDIO_SOUND_HISTORY_SAMPLES
                                } else {
                                    EXPORT_AUDIO_BLOCK_SAMPLES
                                }) * track.source.channels() as usize
                        );
                    }
                    if expected.is_none() {
                        break;
                    }
                }
                candidate.validate_to_end().unwrap();
                assert_eq!(
                    candidate
                        .sources
                        .tracks
                        .iter()
                        .flatten()
                        .map(|track| track.source.position())
                        .collect::<Vec<_>>(),
                    data.iter()
                        .map(|data| data.sample_count() as u64)
                        .collect::<Vec<_>>()
                );
            }
        }
    }

    #[test]
    fn eligibility_rejects_unbounded_or_nonsequential_shapes() {
        let original = project();
        assert!(ExportAudioRenderer::eligible_sources(&original, 3));
        assert!(!ExportAudioRenderer::eligible_sources(&original, 0));
        assert!(!ExportAudioRenderer::eligible_sources(&original, 5));
        for offset in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX] {
            let mut project = original.clone();
            project.clips[0].offsets.mic = offset;
            assert!(!ExportAudioRenderer::eligible_sources(&project, 3));
        }
        for (start, end, speed) in [
            (f64::NAN, 1.0, 1.0),
            (-0.1, 1.0, 1.0),
            (0.0, f64::INFINITY, 1.0),
            (0.0, 0.0, 1.0),
            (0.0, 1.0, 2.0),
        ] {
            let mut project = original.clone();
            let segment = &mut project.timeline.as_mut().unwrap().segments[0];
            segment.start = start;
            segment.end = end;
            segment.timescale = speed;
            assert!(!ExportAudioRenderer::eligible_sources(&project, 3));
        }
        let mut project = original.clone();
        project
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .push(segment(0, 0.34, 0.4));
        assert!(ExportAudioRenderer::eligible_sources(&project, 3));
        project
            .timeline
            .as_mut()
            .unwrap()
            .transitions
            .push(ClipTransition {
                segment_index: 1,
                kind: ClipTransitionType::CrossFade,
                duration: 0.01,
            });
        assert!(!ExportAudioRenderer::eligible_sources(&project, 3));
        let mut project = original;
        project
            .timeline
            .as_mut()
            .unwrap()
            .segments
            .push(segment(0, 0.01, 0.1));
        assert!(!ExportAudioRenderer::eligible_sources(&project, 3));
    }

    #[test]
    fn offset_view_slice_and_indexed_mixing_are_bit_identical() {
        struct Indexed<'a>(&'a ExportAudioView<'a>);

        impl AudioSampleSource for Indexed<'_> {
            fn channels(&self) -> u16 {
                self.0.channels()
            }

            fn sample_count(&self) -> usize {
                self.0.sample_count()
            }

            fn sample(&self, index: usize) -> Option<&f32> {
                self.0.sample(index)
            }
        }

        fn track<'a, T: AudioSampleSource>(
            data: &'a T,
            channels: u16,
            mono_right: bool,
        ) -> AudioRendererTrack<'a, T> {
            AudioRendererTrack {
                data,
                gain: -6.0,
                stereo_mode: if channels == 1 {
                    StereoMode::Stereo
                } else if mono_right {
                    StereoMode::MonoR
                } else {
                    StereoMode::Stereo
                },
                offset: 0,
            }
        }

        for channels in [1u16, 2] {
            for mono_right in [false, true] {
                if channels == 1 && mono_right {
                    continue;
                }
                let source_start = 1_537usize;
                let frames = source_start + 5_000;
                let width = usize::from(channels);
                let samples = (0..frames * width)
                    .map(|index| {
                        let raw = (index.wrapping_mul(73) % 60_001) as i32 - 30_000;
                        raw as f32 / 32_768.0
                    })
                    .collect::<Vec<_>>();
                let window = &samples[source_start * width..];
                let view = ExportAudioView {
                    samples: window,
                    channels,
                    source_start,
                    available_end: frames,
                };
                let short = ExportAudioView {
                    samples: &window[..100 * width],
                    channels,
                    source_start,
                    available_end: frames,
                };
                for index in 0..frames * width {
                    let indexed = view.sample(index).copied().map(f32::to_bits);
                    let sliced = view
                        .sample_slice(index..index + 1)
                        .map(|slice| slice[0].to_bits());
                    assert_eq!(indexed, sliced, "channels {channels} index {index}");
                }
                let aligned = source_start * width..(source_start + 128) * width;
                let slice = view.sample_slice(aligned.clone()).unwrap();
                assert_eq!(slice.len(), aligned.end - aligned.start);
                assert!(view.sample_slice(0..width).is_none());
                assert!(
                    view.sample_slice((frames - 1) * width..(frames + 1) * width)
                        .is_none()
                );
                assert!(view.sample((frames - 1) * width).is_some());
                assert!(
                    short
                        .sample_slice(source_start * width..(source_start + 101) * width)
                        .is_none()
                );
                assert!(
                    short
                        .sample_slice(source_start * width..(source_start + 100) * width)
                        .is_some()
                );

                let indexed = Indexed(&view);
                let indexed_short = Indexed(&short);
                let mut slice_out = vec![13.0f32; 4_096 * 2];
                let mut indexed_out = slice_out.clone();
                for (cursor, request, source_view, source_indexed) in [
                    (0usize, 64usize, &view, &indexed),
                    (source_start - 3, 4_096, &view, &indexed),
                    (source_start, 4_096, &view, &indexed),
                    (source_start + 17, 1, &view, &indexed),
                    (source_start + 100, 7, &view, &indexed),
                    (frames - 10, 4_096, &view, &indexed),
                    (frames, 8, &view, &indexed),
                    (source_start, 4_096, &short, &indexed_short),
                    (source_start + 90, 4_096, &short, &indexed_short),
                ] {
                    let rendered_slice = cap_audio::render_audio(
                        &[track(source_view, channels, mono_right)],
                        cursor,
                        request,
                        0,
                        &mut slice_out,
                    );
                    let rendered_indexed = cap_audio::render_audio(
                        &[track(source_indexed, channels, mono_right)],
                        cursor,
                        request,
                        0,
                        &mut indexed_out,
                    );
                    assert_eq!(rendered_slice, rendered_indexed);
                    if cursor >= source_start
                        && cursor + rendered_slice <= source_view.sample_count()
                        && rendered_slice > 0
                        && (cursor + rendered_slice).saturating_sub(source_start) * width
                            <= source_view.samples.len()
                    {
                        assert!(
                            source_view
                                .sample_slice(cursor * width..(cursor + rendered_slice) * width)
                                .is_some(),
                            "channels {channels} cursor {cursor}"
                        );
                    }
                    assert_eq!(
                        slice_out[..rendered_slice * 2]
                            .iter()
                            .copied()
                            .map(f32::to_bits)
                            .collect::<Vec<_>>(),
                        indexed_out[..rendered_indexed * 2]
                            .iter()
                            .copied()
                            .map(f32::to_bits)
                            .collect::<Vec<_>>(),
                        "channels {channels} cursor {cursor} mono_right {mono_right}"
                    );
                }
            }
        }
    }

    #[test]
    fn source_windows_reject_backward_reads_and_keep_failures_sticky() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 17_003, 2);
        let cancellation = Arc::new(AtomicBool::new(false));
        let mut track =
            ExportAudioTrack::open(&path, 0, true, 0.0, &cancellation, &cancellation).unwrap();
        track.prepare(8_000, 9_000, 0).unwrap();
        track.prepare(8_500, 9_501, 0).unwrap();
        let full = AudioData::from_file(&path).unwrap();
        assert_eq!(track.samples, full.samples()[8_500 * 2..9_501 * 2]);
        assert!(matches!(
            track.prepare(0, 1, 0),
            Err(ExportAudioError::InvalidWindow)
        ));
        let mut candidate = ExportAudioRenderer {
            renderer: AudioRenderer::new(Vec::new()),
            sources: ExportAudioSources {
                tracks: vec![vec![track]],
                cancellation: cancellation.clone(),
                abort: cancellation.clone(),
            },
            failure: None,
        };
        let error = candidate
            .render_chunks(1, &ProjectConfiguration::default(), |_, _| Ok(()))
            .unwrap_err()
            .to_string();
        assert_eq!(candidate.validate_to_end().unwrap_err().to_string(), error);
        cancellation.store(true, Ordering::Relaxed);
        assert_eq!(
            candidate
                .render_chunks(1, &ProjectConfiguration::default(), |_, _| Ok(()))
                .unwrap_err()
                .to_string(),
            error
        );
    }

    #[test]
    fn source_history_reuses_decoded_samples_and_stays_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 144_013, 2);
        let cancellation = Arc::new(AtomicBool::new(false));
        let mut track =
            ExportAudioTrack::open(&path, 0, true, 0.0, &cancellation, &cancellation).unwrap();
        let full = AudioData::from_file(&path).unwrap();
        track
            .prepare(50_000, 52_000, STUDIO_SOUND_HISTORY_SAMPLES)
            .unwrap();
        let position = track.source.position();
        let oldest = track.source_start;
        track
            .prepare(25_000, 27_000, STUDIO_SOUND_HISTORY_SAMPLES)
            .unwrap();
        assert_eq!(track.source.position(), position);
        assert_eq!(track.source_start, oldest);
        assert_eq!(
            track.view().sample_slice(25_000 * 2..27_000 * 2).unwrap(),
            &full.samples()[25_000 * 2..27_000 * 2]
        );
        assert!(matches!(
            track.prepare(
                oldest as i128 - 1,
                oldest as i128,
                STUDIO_SOUND_HISTORY_SAMPLES
            ),
            Err(ExportAudioError::InvalidWindow)
        ));
        for start in (60_000..150_000).step_by(997) {
            track
                .prepare(start, start + 1_632, STUDIO_SOUND_HISTORY_SAMPLES)
                .unwrap();
            let end = track.source.position() as usize;
            assert_eq!(
                track.samples,
                full.samples()[track.source_start * 2..end * 2]
            );
            assert!(
                track.samples.len()
                    <= (MAX_ENHANCED_WINDOW_SAMPLES + STUDIO_SOUND_HISTORY_SAMPLES) * 2
            );
        }
        track.prepare(144_013, 144_014, 0).unwrap();
        assert!(track.samples.is_empty());
    }

    #[test]
    fn sink_failure_stops_before_later_source_reads() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("source.wav");
        write_wav(&path, 17_003, 2);
        let paths = vec![path; 3];
        let data = paths
            .iter()
            .map(|path| Arc::new(AudioData::from_file(path).unwrap()))
            .collect::<Vec<_>>();
        let (_, mut candidate) = fixture(&paths, &data);
        let error = candidate
            .render_chunks(96_000, &project(), |_, _| {
                Err(ExportAudioError::Sink("sink stopped".into()))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "sink stopped");
        assert_eq!(candidate.sources.tracks[1][0].source.position(), 0);
        assert_eq!(
            candidate.validate_to_end().unwrap_err().to_string(),
            "sink stopped"
        );
    }
}

#[cfg(test)]
mod stem_benchmark {
    use super::*;
    use cap_project::{
        AudioTrackSegment, ClipConfiguration, ClipSpeedAudioMode, CursorClickEvent, KeyboardEvents,
        TimelineConfiguration, TimelineSegment, input_sounds::InputSoundTake,
    };

    fn write_bench_wav(path: &Path, seconds: f64, channels: u16) {
        use std::io::{BufWriter, Write};
        let frames = (seconds * 48_000.0) as usize;
        let data_size = (frames * usize::from(channels) * 2) as u32;
        let mut out = BufWriter::new(std::fs::File::create(path).unwrap());
        out.write_all(b"RIFF").unwrap();
        out.write_all(&(36 + data_size).to_le_bytes()).unwrap();
        out.write_all(b"WAVEfmt ").unwrap();
        out.write_all(&16u32.to_le_bytes()).unwrap();
        out.write_all(&1u16.to_le_bytes()).unwrap();
        out.write_all(&channels.to_le_bytes()).unwrap();
        out.write_all(&48_000u32.to_le_bytes()).unwrap();
        out.write_all(&(48_000u32 * u32::from(channels) * 2).to_le_bytes())
            .unwrap();
        out.write_all(&(channels * 2).to_le_bytes()).unwrap();
        out.write_all(&16u16.to_le_bytes()).unwrap();
        out.write_all(b"data").unwrap();
        out.write_all(&data_size.to_le_bytes()).unwrap();
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut block = Vec::with_capacity(48_000 * usize::from(channels) * 2);
        for second in 0..frames.div_ceil(48_000) {
            let count = (frames - second * 48_000).min(48_000);
            block.clear();
            for frame in 0..count {
                let position = second * 48_000 + frame;
                let t = position as f64 / 48_000.0;
                let envelope = ((t * 2.7).sin() * 0.5 + 0.5).powi(3)
                    * if (t * 0.9).fract() < 0.2 { 0.02 } else { 1.0 };
                let pitch = 140.0 + 40.0 * (t * 3.1).sin();
                let voice = (t * 2.0 * std::f64::consts::PI * pitch).sin() * 0.6;
                for channel in 0..channels {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    let noise = (state >> 40) as f64 / (1u64 << 24) as f64 - 0.5;
                    let tone = if channel == 0 {
                        voice
                    } else {
                        voice * 0.8 + 0.05 * (t * 220.0).sin()
                    };
                    let value = ((tone + noise * 0.4) * envelope * 30_000.0) as i16;
                    block.extend_from_slice(&value.to_le_bytes());
                }
            }
            out.write_all(&block).unwrap();
        }
        out.flush().unwrap();
    }

    fn render_stem_export(recording: &RecordingMeta, project: &ProjectConfiguration) -> Vec<f32> {
        let cancellation = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let preparation = ExportAudioPreparation::open(
            recording,
            recording.studio_meta().unwrap(),
            cancellation,
            abort,
        )
        .unwrap();
        let mut renderer = preparation
            .finish_with_timing_repair(
                std::iter::repeat(crate::SegmentAudioTimingRepair::default()).take(1),
            )
            .unwrap();
        let mut output = Vec::new();
        while renderer
            .render_chunks(4096, project, |offset, samples| {
                if offset * 2 > output.len() {
                    output.resize(offset * 2, 0.0);
                }
                output.extend_from_slice(samples);
                Ok(())
            })
            .unwrap()
            .is_some()
        {}
        output
    }

    #[test]
    fn export_stems_ignore_linear_edits_and_rebuild_after_corruption_or_source_change() {
        let _ = ffmpeg::init();
        let directory = tempfile::tempdir().unwrap();
        let wav = directory.path().join("mic.wav");
        write_bench_wav(&wav, 2.0, 1);
        std::fs::write(
            directory.path().join("recording-meta.json"),
            r#"{"pretty_name":"stem edge test","segments":[{"display":{"path":"unused.mp4"},"mic":{"path":"mic.wav"}}]}"#,
        )
        .unwrap();
        let recording = RecordingMeta::load_for_project(directory.path()).unwrap();
        let mut project = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![TimelineSegment {
                    recording_clip: 0,
                    start: 0.0,
                    end: 2.0,
                    timescale: 1.0,
                    ..Default::default()
                }],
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
            }),
            clips: vec![ClipConfiguration {
                index: 0,
                ..Default::default()
            }],
            ..Default::default()
        };
        project.audio.improve = true;
        let store = StemStore::shared();
        let recipe =
            StemRecipe::voice(&wav, 1, Some(cap_project::VoiceIsolation::Balanced), None).unwrap();
        assert!(store.open(&recipe).is_none());
        let balanced = render_stem_export(&recording, &project);
        assert!(balanced.iter().any(|sample| *sample != 0.0));
        assert!(store.open(&recipe).is_some());

        project.clips[0].offsets.mic = 0.01;
        project.audio.mic_volume_db = -6.0;
        project.timeline.as_mut().unwrap().segments[0].volume = Some(0.25);
        project.timeline.as_mut().unwrap().segments[0].start = 0.1;
        project.timeline.as_mut().unwrap().segments[0].end = 1.4;
        let edited = render_stem_export(&recording, &project);
        assert!(edited.iter().any(|sample| *sample != 0.0));
        assert_ne!(edited.len(), balanced.len());
        assert!(store.open(&recipe).is_some());

        project.audio.isolation = cap_project::VoiceIsolation::Strong;
        let strong_recipe =
            StemRecipe::voice(&wav, 1, Some(cap_project::VoiceIsolation::Strong), None).unwrap();
        assert_ne!(strong_recipe.key, recipe.key);
        assert!(store.open(&strong_recipe).is_none());
        let strong = render_stem_export(&recording, &project);
        assert!(store.open(&strong_recipe).is_some());

        let stem_path = store.entry_path(&strong_recipe.key);
        let mut bytes = std::fs::read(&stem_path).unwrap();
        bytes[300] ^= 0xff;
        std::fs::write(&stem_path, &bytes).unwrap();
        let rebuilt = render_stem_export(&recording, &project);
        assert_eq!(
            rebuilt.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            strong.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
        assert!(store.open(&strong_recipe).is_some());

        write_bench_wav(&wav, 2.0, 1);
        let mut state = std::fs::read(&wav).unwrap();
        for byte in state.iter_mut().skip(44).take(400) {
            *byte ^= 0x55;
        }
        std::fs::write(&wav, &state).unwrap();
        let changed =
            StemRecipe::voice(&wav, 1, Some(cap_project::VoiceIsolation::Strong), None).unwrap();
        assert_ne!(changed.key, strong_recipe.key);
        assert!(store.open(&changed).is_none());
        let _ = render_stem_export(&recording, &project);
        assert!(store.open(&changed).is_some());
    }

    #[test]
    #[ignore = "audio stem benchmark fixture"]
    fn bench_stem_export() {
        let _ = ffmpeg::init();
        let seconds: f64 = std::env::var("CAP_STEM_BENCH_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(3600.0);
        let channels: u16 = std::env::var("CAP_STEM_BENCH_CHANNELS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1);
        let eq = std::env::var("CAP_STEM_BENCH_EQ")
            .ok()
            .is_some_and(|value| value == "1");
        let directory = tempfile::tempdir().unwrap();
        let wav = directory.path().join("mic.wav");
        let write_started = std::time::Instant::now();
        write_bench_wav(&wav, seconds, channels);
        eprintln!(
            "fixture seconds={seconds} channels={channels} eq={eq} bytes={} wrote_s={:.3}",
            std::fs::metadata(&wav).unwrap().len(),
            write_started.elapsed().as_secs_f64()
        );
        std::fs::write(
            directory.path().join("recording-meta.json"),
            r#"{"pretty_name":"stem bench","segments":[{"display":{"path":"unused.mp4"},"mic":{"path":"mic.wav"}}]}"#,
        )
        .unwrap();
        let recording = RecordingMeta::load_for_project(directory.path()).unwrap();
        let mut project = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![TimelineSegment {
                    recording_clip: 0,
                    start: 0.0,
                    end: seconds,
                    timescale: 1.0,
                    ..Default::default()
                }],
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
            }),
            clips: vec![ClipConfiguration {
                index: 0,
                ..Default::default()
            }],
            ..Default::default()
        };
        project.audio.improve = true;
        if eq {
            for segment in &mut project.timeline.as_mut().unwrap().segments {
                segment.voice_eq = Some(cap_project::VoiceEq {
                    declick: cap_project::VoiceDeclick::Strong,
                    ..cap_project::VoiceEq::from_preset(cap_project::VoiceEqPreset::Broadcast)
                });
            }
        }
        let repeats: usize = std::env::var("CAP_STEM_BENCH_REPEATS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(2);
        for run in 0..repeats {
            let started = std::time::Instant::now();
            let cancellation = Arc::new(AtomicBool::new(false));
            let abort = Arc::new(AtomicBool::new(false));
            let preparation = ExportAudioPreparation::open(
                &recording,
                recording.studio_meta().unwrap(),
                cancellation.clone(),
                abort.clone(),
            )
            .unwrap();
            let mut renderer = preparation
                .finish_with_timing_repair(
                    std::iter::repeat(crate::SegmentAudioTimingRepair::default()).take(1),
                )
                .unwrap();
            let open_ms = started.elapsed().as_secs_f64() * 1000.0;
            let mut frames = 0usize;
            let mut first_ms = 0.0;
            let render_started = std::time::Instant::now();
            while let Some(written) = renderer
                .render_chunks(4096, &project, |_, samples| {
                    frames += samples.len() / 2;
                    Ok(())
                })
                .unwrap()
            {
                if first_ms == 0.0 {
                    first_ms = render_started.elapsed().as_secs_f64() * 1000.0;
                }
                if written == 0 {
                    break;
                }
            }
            let render_ms = render_started.elapsed().as_secs_f64() * 1000.0;
            let stats = crate::audio_stems::stem_stats();
            eprintln!(
                "EXPORT_STEM_BENCH run={run} open_ms={open_ms:.2} first_audio_ms={first_ms:.2} render_ms={render_ms:.2} total_ms={:.2} frames={frames} audio_secs={:.2} stats={stats:?}",
                open_ms + render_ms,
                frames as f64 / 48_000.0
            );
        }
        if std::env::var("CAP_STEM_BENCH_PREVIEW")
            .ok()
            .is_some_and(|value| value != "0")
        {
            use crate::audio::{AudioRenderer, MusicTracks};
            use cap_audio::{AudioData, DecodedAudio};
            let decode_started = std::time::Instant::now();
            let data = Arc::new(AudioData::from_file(&wav).unwrap());
            let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;
            let segments = vec![crate::audio_segment_from_decoded_with_paths(
                Some(Arc::new(DecodedAudio::from(data))),
                None,
                crate::SegmentAudioTimingRepair::default(),
                [Some(wav.clone()), None],
            )];
            let mut renderer = AudioRenderer::new(segments)
                .with_music(MusicTracks::new())
                .with_stem_store(crate::StemStore::shared());
            let started = std::time::Instant::now();
            renderer.set_playhead(0.0, &project);
            let mut frames = 0usize;
            let mut first_ms = 0.0;
            while let Some((written, _)) = renderer.render_frame_raw(4096, &project) {
                if first_ms == 0.0 {
                    first_ms = started.elapsed().as_secs_f64() * 1000.0;
                }
                frames += written;
                if written == 0 {
                    break;
                }
            }
            let playback_ms = started.elapsed().as_secs_f64() * 1000.0;
            let seek_request = 4096usize;
            let mut seek_ms = Vec::new();
            let mut seek_warm_ms = Vec::new();
            for index in 0..10 {
                let position = (seconds * (0.05 + 0.09 * index as f64)).min(seconds - 1.0);
                let started = std::time::Instant::now();
                renderer.set_playhead(position, &project);
                let rendered = renderer.render_frame_raw(seek_request, &project);
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                assert!(rendered.is_some());
                let started = std::time::Instant::now();
                renderer.set_playhead(position, &project);
                let _ = renderer.render_frame_raw(seek_request, &project);
                let warm = started.elapsed().as_secs_f64() * 1000.0;
                seek_ms.push(elapsed);
                seek_warm_ms.push(warm);
            }
            let stats = crate::audio_stems::stem_stats();
            eprintln!(
                "PREVIEW_STEM_BENCH decode_ms={decode_ms:.2} first_audio_ms={first_ms:.2} playback_ms={playback_ms:.2} frames={frames} seek_first_ms={seek_ms:?} seek_warm_ms={seek_warm_ms:?} stats={stats:?}"
            );
        }
    }

    #[test]
    #[ignore = "audio stem fallback export benchmark fixture"]
    fn bench_stem_fallback_export_music_input_and_speed() {
        let _ = ffmpeg::init();
        let seconds: f64 = std::env::var("CAP_STEM_BENCH_SECS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(3600.0);
        let channels: u16 = std::env::var("CAP_STEM_BENCH_CHANNELS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1);
        let variant = std::env::var("CAP_STEM_BENCH_VARIANT").unwrap_or_else(|_| "music".into());
        let repeats: usize = std::env::var("CAP_STEM_BENCH_REPEATS")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(2);
        let directory = tempfile::tempdir().unwrap();
        let wav = directory.path().join("mic.wav");
        write_bench_wav(&wav, seconds, channels);
        std::fs::write(
            directory.path().join("recording-meta.json"),
            r#"{"pretty_name":"stem fallback bench","segments":[{"display":{"path":"unused.mp4"},"mic":{"path":"mic.wav"}}]}"#,
        )
        .unwrap();
        let mut project = ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![TimelineSegment {
                    recording_clip: 0,
                    start: 0.0,
                    end: seconds,
                    timescale: 1.0,
                    ..Default::default()
                }],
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
            }),
            clips: vec![ClipConfiguration {
                index: 0,
                ..Default::default()
            }],
            ..Default::default()
        };
        project.audio.improve = true;
        let mut sound_takes = None;
        let mut clicks = Vec::new();
        let keyboard = KeyboardEvents::default();
        match variant.as_str() {
            "music" => {
                let music_seconds = seconds.min(120.0);
                let music_path = directory.path().join("music.wav");
                write_bench_wav(&music_path, music_seconds, 2);
                project
                    .timeline
                    .as_mut()
                    .unwrap()
                    .audio_segments
                    .push(AudioTrackSegment {
                        start: 0.0,
                        end: music_seconds,
                        track: 0,
                        path: music_path.to_string_lossy().into_owned(),
                        name: Some("music".into()),
                        enabled: true,
                        trim_start: 0.0,
                        volume_db: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                        duration: Some(music_seconds),
                    });
            }
            "input" => {
                project.cursor.click_sounds = true;
                let mut time = 0.0;
                while time < seconds {
                    clicks.push(CursorClickEvent {
                        active_modifiers: Vec::new(),
                        cursor_num: 0,
                        cursor_id: "mouse".into(),
                        time_ms: time * 1000.0,
                        down: true,
                    });
                    clicks.push(CursorClickEvent {
                        active_modifiers: Vec::new(),
                        cursor_num: 0,
                        cursor_id: "mouse".into(),
                        time_ms: (time + 0.06) * 1000.0,
                        down: false,
                    });
                    time += 1.0;
                }
                sound_takes = Some(InputSoundTake {
                    keyboard: &keyboard,
                    keyboard_offset_secs: 0.0,
                    clicks: &clicks,
                });
            }
            "speed" | "speed-match" => {
                let segment = &mut project.timeline.as_mut().unwrap().segments[0];
                segment.timescale = 2.0;
                segment.speed_audio_mode = Some(if variant == "speed" {
                    ClipSpeedAudioMode::MaintainPitch
                } else {
                    ClipSpeedAudioMode::MatchSpeed
                });
            }
            _ => panic!("unknown CAP_STEM_BENCH_VARIANT {variant}"),
        }
        let music = crate::load_music_tracks_uncached(&project, directory.path());
        let input_sounds = sound_takes
            .and_then(|take| crate::InputSounds::new(&project, std::slice::from_ref(&take)));
        for run in 0..repeats {
            let decode_started = std::time::Instant::now();
            let data = Arc::new(AudioData::from_file(&wav).unwrap());
            let decode_ms = decode_started.elapsed().as_secs_f64() * 1000.0;
            let segments = vec![crate::audio_segment_from_decoded_with_paths(
                Some(Arc::new(cap_audio::DecodedAudio::from(data))),
                None,
                crate::SegmentAudioTimingRepair::default(),
                [Some(wav.clone()), None],
            )];
            let mut renderer = AudioRenderer::new(segments)
                .with_music(music.clone())
                .with_input_sounds(input_sounds.clone())
                .with_stem_store(crate::StemStore::shared());
            renderer.set_playhead(0.0, &project);
            let render_started = std::time::Instant::now();
            let mut frames = 0usize;
            let mut first_ms = 0.0;
            while let Some((written, _)) = renderer.render_frame_raw(4_096, &project) {
                if first_ms == 0.0 {
                    first_ms = render_started.elapsed().as_secs_f64() * 1000.0;
                }
                frames += written;
                if written == 0 {
                    break;
                }
            }
            let render_ms = render_started.elapsed().as_secs_f64() * 1000.0;
            let stats = crate::audio_stems::stem_stats();
            eprintln!(
                "FALLBACK_STEM_BENCH variant={variant} run={run} decode_ms={decode_ms:.2} first_audio_ms={first_ms:.2} render_ms={render_ms:.2} total_ms={:.2} frames={frames} audio_secs={:.2} stats={stats:?}",
                decode_ms + render_ms,
                frames as f64 / 48_000.0
            );
        }
    }
}
