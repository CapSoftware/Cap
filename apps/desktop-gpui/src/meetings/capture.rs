use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use cap_meeting_platform::resample::{SpeechResampler, downmix_interleaved};
use cap_meetings::{
    segment::{Segmenter, SegmenterConfig},
    transcript::Source,
};
use cap_recording::feeds::microphone::MicrophoneSamples;
use cap_timestamp::Timestamps;

use super::{
    audio_file::OpusOggWriter,
    input_kind::{SIGNAL_FRAMES, SignalFrame, real_signal},
    timeline::{self, Aligner, Level, RATE, decode_interleaved},
};

const SOURCE_CHANNEL: usize = 256;
/// A capture clock that jumps further than this (a sleep the app was not
/// told about, a device that stalled) leaves a hole between two files rather
/// than that much silence written and encoded at once.
const MAX_PAD_SAMPLES: u64 = RATE as u64 * 30;
const STALL_AFTER: Duration = Duration::from_secs(3);
/// A microphone sending nothing but digital silence this long is muted or
/// broken; a quiet room is never this quiet.
const SILENT_AFTER: Duration = Duration::from_secs(120);
/// An input whose zeros can only mean it is cut off (see [`MicZeros`])
/// sending exact zeros this long: a closed MacBook lid.
const ZEROS_AFTER: Duration = Duration::from_secs(3);
const LEVEL_INTERVAL: Duration = Duration::from_millis(100);
/// A caption pass hears only the audio after the words it already agreed
/// on (engine.rs `LiveSegment`), so it costs about the same early and late
/// in a segment and can run every second.
const PARTIAL_EVERY_SAMPLES: u64 = RATE as u64 / 2;
const PARTIAL_MIN_SAMPLES: usize = RATE as usize;
const PARTIAL_GROWTH_SAMPLES: usize = RATE as usize;

/// Debug builds: `CAP_GPUI_MEETING_PARTIAL=<every_ms>,<min_ms>,<growth_ms>`
/// overrides the caption cadence (measurements).
fn partial_cadence() -> (u64, usize, usize) {
    static CADENCE: std::sync::OnceLock<(u64, usize, usize)> = std::sync::OnceLock::new();
    *CADENCE.get_or_init(|| {
        let default = (
            PARTIAL_EVERY_SAMPLES,
            PARTIAL_MIN_SAMPLES,
            PARTIAL_GROWTH_SAMPLES,
        );
        if !cfg!(debug_assertions) {
            return default;
        }
        let Ok(value) = std::env::var("CAP_GPUI_MEETING_PARTIAL") else {
            return default;
        };
        let ms: Vec<u64> = value
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        let samples = |ms: u64| ms * u64::from(RATE) / 1000;
        match ms.as_slice() {
            [every, min, growth] => (
                samples(*every),
                samples(*min) as usize,
                samples(*growth) as usize,
            ),
            _ => default,
        }
    })
}

/// About -80 dBFS: below any real microphone's noise floor.
const SOUND_PEAK: f32 = 1e-4;
/// A failed audio file is tried again as a new part this often.
const WRITER_RETRY: Duration = Duration::from_secs(10);

/// Whether the input the meeting's microphone feed is on delivers exact
/// zeros only when it is cut off (the built-in microphone with the lid
/// closed), told by whoever knows which input that is. Inputs that also send
/// zeros between words (a noise-gated microphone) are not. Each answer counts
/// as a new input, which gets its own [`ZEROS_AFTER`].
#[derive(Debug, Default)]
pub struct MicZeros(AtomicU64);

impl MicZeros {
    pub fn set(&self, cut_when_zero: bool) {
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some((((value >> 1) + 1) << 1) | u64::from(cut_when_zero))
            });
    }

    /// (answers so far, the last answer)
    fn get(&self) -> (u64, bool) {
        let value = self.0.load(Ordering::Relaxed);
        (value >> 1, value & 1 == 1)
    }
}

/// Whether the input the meeting's microphone feed is on carries a real
/// signal ([`real_signal`] over its first 3 s, or any 3 s after), judged
/// afresh for each input it is told about. Only audio captured after it was
/// told counts: the queue can still hold the input before.
#[derive(Debug, Default)]
pub struct MicSignal {
    input: AtomicU64,
    since: std::sync::Mutex<(u64, Option<Instant>)>,
    judged: std::sync::Mutex<SignalJudged>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignalJudged {
    pub input: u64,
    pub frames: u32,
    pub loud_frames: u32,
    pub alive: bool,
}

impl MicSignal {
    pub fn next_input(&self, since: Instant) -> u64 {
        let mut guard = self.since.lock().unwrap_or_else(|e| e.into_inner());
        let input = guard.0 + 1;
        *guard = (input, Some(since));
        self.input.store(input, Ordering::Release);
        input
    }

    fn since(&self, input: u64) -> Option<Instant> {
        let guard = self.since.lock().unwrap_or_else(|e| e.into_inner());
        (guard.0 == input).then_some(guard.1).flatten()
    }

    pub fn judged(&self, input: u64) -> Option<SignalJudged> {
        let judged = *self.judged.lock().unwrap_or_else(|e| e.into_inner());
        (judged.input == input).then_some(judged)
    }

    fn store(&self, judged: SignalJudged) {
        *self.judged.lock().unwrap_or_else(|e| e.into_inner()) = judged;
    }
}

/// How long after an input is told about its audio is left out. The feed can
/// still deliver the input before for a moment after the new one is told
/// about, and that audio must not be judged as the new input's. With the
/// frames judged and the zero and ramp frames an input opens with, a verdict
/// comes about 3.7 s after the input is told about.
const LID_TRIAL_SETTLE: Duration = Duration::from_millis(500);

/// The capture's side of [`MicSignal`]: 100 ms frames of the input it was
/// last told about. A frame of nothing but exact zeros (an input opening, a
/// dropout) carries no level, and the frame after it is the ramp back in:
/// neither counts, or they would read as a moving level.
#[derive(Debug, Default)]
struct SignalFrames {
    input: u64,
    /// When that input's audio starts to count, in seconds on the capture's
    /// clock: [`LID_TRIAL_SETTLE`] after it was told about.
    since_secs: f64,
    sum_sq: f64,
    peak: f32,
    samples: usize,
    zero_samples: usize,
    after_zeros: bool,
    window: std::collections::VecDeque<SignalFrame>,
    judged: SignalJudged,
}

impl SignalFrames {
    /// Takes `mono` at `rate`, captured from `start_secs` on the clock that
    /// starts at `origin`. The verdict, when the first 3 s are judged or the
    /// input turns out to carry a real signal later.
    fn push(
        &mut self,
        signal: &MicSignal,
        origin: Instant,
        rate: u32,
        start_secs: f64,
        mono: &[f32],
    ) -> Option<(u64, bool)> {
        let input = signal.input.load(Ordering::Acquire);
        if input == 0 {
            return None;
        }
        if input != self.input {
            let since_secs = signal.since(input).map_or(f64::INFINITY, |since| {
                (since.saturating_duration_since(origin) + LID_TRIAL_SETTLE).as_secs_f64()
            });
            *self = Self {
                input,
                since_secs,
                judged: SignalJudged {
                    input,
                    ..SignalJudged::default()
                },
                ..Self::default()
            };
        }
        if start_secs < self.since_secs {
            return None;
        }
        let frame_len = (rate / 10).max(1) as usize;
        let mut verdict = None;
        let mut counted = false;
        for &x in mono {
            self.sum_sq += f64::from(x * x);
            self.peak = self.peak.max(x.abs());
            self.samples += 1;
            if x == 0.0 {
                self.zero_samples += 1;
            }
            if self.samples < frame_len {
                continue;
            }
            let frame =
                SignalFrame::new((self.sum_sq / self.samples as f64).sqrt() as f32, self.peak);
            let all_zeros = self.zero_samples == self.samples;
            self.sum_sq = 0.0;
            self.peak = 0.0;
            self.samples = 0;
            self.zero_samples = 0;
            if all_zeros {
                self.after_zeros = true;
                continue;
            }
            if std::mem::take(&mut self.after_zeros) {
                continue;
            }
            if self.window.len() == SIGNAL_FRAMES {
                self.window.pop_front();
            }
            self.window.push_back(frame);
            self.judged.frames = self.judged.frames.saturating_add(1);
            if frame.loud() {
                self.judged.loud_frames = self.judged.loud_frames.saturating_add(1);
            }
            counted = true;
            if self.judged.alive {
                continue;
            }
            let full = self.window.len() == SIGNAL_FRAMES;
            if frame.loud() || (full && real_signal(self.window.make_contiguous())) {
                self.judged.alive = true;
                verdict = Some((input, true));
            } else if self.judged.frames == SIGNAL_FRAMES as u32 {
                verdict = Some((input, false));
            }
        }
        if counted {
            signal.store(self.judged);
        }
        verdict
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HealthIssue {
    MissingPermission,
    NoInputDevice,
    TapUnsupported,
    NoCallbacks,
    /// The audio device did not open in time (a driver held the open); it is
    /// tried again.
    #[cfg_attr(not(windows), allow(dead_code))]
    DeviceNotOpening,
    Failed(String),
}

impl HealthIssue {
    pub fn describe(&self) -> String {
        match self {
            HealthIssue::MissingPermission => {
                "Permission to capture this audio was not granted".into()
            }
            HealthIssue::NoInputDevice => "No microphone is connected".into(),
            HealthIssue::TapUnsupported => {
                "Capturing computer audio is not supported on this system".into()
            }
            HealthIssue::NoCallbacks => "No audio is arriving from this source".into(),
            HealthIssue::DeviceNotOpening => "The audio device did not open in time".into(),
            HealthIssue::Failed(reason) => reason.clone(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SourceHealth {
    #[default]
    Off,
    Starting,
    Ok,
    Silent,
    Error(HealthIssue),
}

impl SourceHealth {
    pub fn is_error(&self) -> bool {
        matches!(self, SourceHealth::Error(_))
    }
}

#[derive(Clone, Debug)]
pub struct SegmentJob {
    pub source: Source,
    pub start_sample: u64,
    pub samples: Vec<f32>,
    pub speech_ms: u64,
}

impl SegmentJob {
    pub fn start_ms(&self) -> u64 {
        timeline::samples_to_ms(self.start_sample)
    }

    pub fn utterance_id(&self) -> String {
        utterance_id(self.source, self.start_sample)
    }
}

pub fn utterance_id(source: Source, start_sample: u64) -> String {
    let tag = match source {
        Source::Mic => 'm',
        Source::System => 's',
    };
    format!("{tag}{start_sample}")
}

#[derive(Clone, Debug)]
pub enum CaptureEvent {
    Level {
        source: Source,
        level: f32,
    },
    Health {
        source: Source,
        health: SourceHealth,
    },
    Speech {
        source: Source,
        ms: u64,
    },
    /// The track's audio file could not be written (a full disk, usually).
    AudioFailed {
        source: Source,
    },
    /// After a failure, the track goes on in a new file from this point.
    AudioPart {
        source: Source,
        path: PathBuf,
        offset_samples: u64,
    },
    /// The microphone's input number `input` ([`MicSignal`]) has had its
    /// first 3 s judged, or turned out to carry a real signal later.
    MicSignal {
        input: u64,
        alive: bool,
    },
}

#[derive(Debug, Default)]
pub struct SourceCounters {
    pub batches: AtomicU64,
    pub dropped_batches: AtomicU64,
    pub dropped_segments: AtomicU64,
    pub real_chunks: AtomicU64,
    pub written_samples: AtomicU64,
    pub padded_samples: AtomicU64,
    pub skipped_samples: AtomicU64,
    pub gaps: AtomicU64,
    pub drift_corrections: AtomicU64,
    pub offset_samples: AtomicI64,
    pub speech_ms: AtomicU64,
    /// When real audio last arrived, in ms since capture began plus one
    /// (0: never). Filled-in silence does not count.
    pub real_at_ms: AtomicU64,
    /// When the track last carried any sound at all (same clock).
    pub sound_at_ms: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStats {
    pub batches: u64,
    pub dropped_batches: u64,
    pub dropped_segments: u64,
    pub written_ms: u64,
    pub padded_ms: u64,
    pub skipped_ms: u64,
    pub gaps: u64,
    pub drift_corrections: u64,
    pub offset_ms: i64,
    pub speech_ms: u64,
    pub real_at_ms: u64,
    pub sound_at_ms: u64,
}

impl SourceCounters {
    pub fn snapshot(&self) -> SourceStats {
        let ms = |a: &AtomicU64| timeline::samples_to_ms(a.load(Ordering::Relaxed));
        SourceStats {
            batches: self.batches.load(Ordering::Relaxed),
            dropped_batches: self.dropped_batches.load(Ordering::Relaxed),
            dropped_segments: self.dropped_segments.load(Ordering::Relaxed),
            written_ms: ms(&self.written_samples),
            padded_ms: ms(&self.padded_samples),
            skipped_ms: ms(&self.skipped_samples),
            gaps: self.gaps.load(Ordering::Relaxed),
            drift_corrections: self.drift_corrections.load(Ordering::Relaxed),
            offset_ms: self.offset_samples.load(Ordering::Relaxed) * 1000 / i64::from(RATE),
            speech_ms: self.speech_ms.load(Ordering::Relaxed),
            real_at_ms: self.real_at_ms.load(Ordering::Relaxed),
            sound_at_ms: self.sound_at_ms.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TapCounters {
    pub callbacks: u64,
    pub empty_callbacks: u64,
    pub frames: u64,
    pub dropped: u64,
    pub restarts: u64,
    /// Rebuilding stopped after every attempt failed.
    pub gave_up: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStats {
    pub mic: Option<SourceStats>,
    pub system: Option<SourceStats>,
    pub tap: Option<TapCounters>,
}

#[derive(Clone, Debug, Default)]
pub struct SourceSummary {
    pub duration_ms: u64,
    pub speech_ms: u64,
    pub file: Option<PathBuf>,
    pub stats: SourceStats,
}

#[derive(Clone, Debug, Default)]
pub struct CaptureSummary {
    pub mic: Option<SourceSummary>,
    pub system: Option<SourceSummary>,
    pub tap: Option<TapCounters>,
}

pub struct RawBatch {
    pub data: Vec<u8>,
    pub format: cpal::SampleFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub captured: Instant,
}

pub enum MicInput {
    Feed(flume::Receiver<MicrophoneSamples>),
    Raw(flume::Receiver<RawBatch>),
}

pub struct CaptureConfig {
    pub audio_dir: Option<PathBuf>,
    pub file_suffix: String,
    pub timeline_offset_samples: u64,
    pub mic: Result<MicInput, HealthIssue>,
    pub system: bool,
    pub live_partials: bool,
    pub segments: flume::Sender<SegmentJob>,
    pub partials: flume::Sender<SegmentJob>,
    pub missed: flume::Sender<super::engine::Missed>,
    pub engine_busy: Arc<AtomicBool>,
    pub events: flume::Sender<CaptureEvent>,
    pub mic_zeros: Arc<MicZeros>,
    pub mic_signal: Arc<MicSignal>,
}

pub fn audio_stem(source: Source) -> &'static str {
    match source {
        Source::Mic => "you",
        Source::System => "others",
    }
}

pub fn audio_file_name(source: Source, suffix: &str) -> String {
    format!("{}{suffix}.ogg", audio_stem(source))
}

struct SourceThread {
    stop: Option<flume::Sender<()>>,
    thread: Option<JoinHandle<SourceSummary>>,
    counters: Arc<SourceCounters>,
}

impl SourceThread {
    fn finish(mut self) -> Option<SourceSummary> {
        drop(self.stop.take());
        self.thread.take().and_then(|t| t.join().ok())
    }
}

pub struct MeetingCapture {
    mic: Option<SourceThread>,
    system: Option<SourceThread>,
    platform: Option<SystemPlatform>,
    origin_wall: chrono::DateTime<chrono::Utc>,
}

enum SystemChunk {
    Samples {
        samples: Vec<f32>,
        sample_rate: u32,
        synthetic: bool,
        received: Instant,
    },
    /// Nothing could be opened to read from yet; the capture keeps trying.
    /// Told until audio arrives.
    #[cfg_attr(not(windows), allow(dead_code))]
    Unavailable(HealthIssue),
    /// The output a call plays to is held by the audio system (true) or no
    /// longer (false): the default output is read meanwhile, so audio still
    /// arrives, but the call may be missing from it.
    #[cfg_attr(not(windows), allow(dead_code))]
    CallOutputHeld(bool),
}

impl MeetingCapture {
    pub fn start(config: CaptureConfig) -> Self {
        let origin = Timestamps::now();
        let origin_wall = chrono::Utc::now();
        let shared = Shared {
            origin,
            audio_dir: config.audio_dir.clone(),
            suffix: config.file_suffix.clone(),
            offset: config.timeline_offset_samples,
            live_partials: config.live_partials,
            segments: config.segments.clone(),
            partials: config.partials.clone(),
            missed: config.missed.clone(),
            engine_busy: config.engine_busy.clone(),
            events: config.events.clone(),
            mic_zeros: config.mic_zeros.clone(),
            mic_signal: config.mic_signal.clone(),
        };

        let mic = match config.mic {
            Ok(input) => Some(spawn_source(
                Source::Mic,
                shared.clone(),
                match input {
                    MicInput::Feed(rx) => SourceInput::Mic(rx),
                    MicInput::Raw(rx) => SourceInput::Raw(rx),
                },
            )),
            Err(issue) => {
                let _ = shared.events.send(CaptureEvent::Health {
                    source: Source::Mic,
                    health: SourceHealth::Error(issue),
                });
                None
            }
        };

        let (system, platform) = if config.system {
            match SystemPlatform::start() {
                Ok((platform, chunks)) => (
                    Some(spawn_source(
                        Source::System,
                        shared.clone(),
                        SourceInput::System(chunks),
                    )),
                    Some(platform),
                ),
                Err(issue) => {
                    let _ = shared.events.send(CaptureEvent::Health {
                        source: Source::System,
                        health: SourceHealth::Error(issue),
                    });
                    (None, None)
                }
            }
        } else {
            (None, None)
        };

        Self {
            mic,
            system,
            platform,
            origin_wall,
        }
    }

    pub fn origin_wall(&self) -> chrono::DateTime<chrono::Utc> {
        self.origin_wall
    }

    pub fn has_source(&self, source: Source) -> bool {
        match source {
            Source::Mic => self.mic.is_some(),
            Source::System => self.system.is_some(),
        }
    }

    /// What the capture itself knows of the outputs the computer plays
    /// through, as a value to compare between looks. Linux: the default
    /// and the output a call was followed to, as the sink watch last saw
    /// them. macOS: how many times the audio system said the default output
    /// changed (the tap listens for it). Windows: the output a call was
    /// followed to, if any (the default is added by [`output_identity`]).
    /// Cheap: no audio system call.
    pub fn outputs_seen(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        {
            self.platform
                .as_ref()
                .and_then(|platform| platform.outputs.lock().ok()?.clone())
        }
        #[cfg(target_os = "macos")]
        {
            let platform = self.platform.as_ref()?;
            let changes = platform.tap.lock().ok()?.stats().output_changes;
            let replaced = platform.replaced.load(Ordering::Relaxed);
            Some(format!("{replaced}:{changes}"))
        }
        #[cfg(windows)]
        {
            self.platform
                .as_ref()
                .and_then(|platform| platform.followed.lock().ok()?.clone())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        {
            None
        }
    }

    /// Windows and Linux: what came of the computer audio's first open (it
    /// runs off the thread starting the meeting), once. `None` elsewhere, and
    /// when there is no computer-audio capture.
    pub fn take_first_open(&mut self) -> Option<flume::Receiver<Result<(), HealthIssue>>> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            self.platform.as_mut()?.first.take()
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            None
        }
    }

    /// Starts the computer-audio capture again (it stopped delivering).
    pub fn restart_system(&self) {
        if let Some(platform) = self.platform.as_ref() {
            platform.restart();
        }
    }

    pub fn stats(&self) -> CaptureStats {
        CaptureStats {
            mic: self.mic.as_ref().map(|s| s.counters.snapshot()),
            system: self.system.as_ref().map(|s| s.counters.snapshot()),
            tap: self.platform.as_ref().and_then(SystemPlatform::counters),
        }
    }

    pub fn stop(mut self) -> CaptureSummary {
        let tap = self.platform.as_ref().and_then(SystemPlatform::counters);
        drop(self.platform.take());
        CaptureSummary {
            mic: self.mic.take().and_then(SourceThread::finish),
            system: self.system.take().and_then(SourceThread::finish),
            tap,
        }
    }
}

impl Drop for MeetingCapture {
    fn drop(&mut self) {
        drop(self.platform.take());
        if let Some(mic) = self.mic.take() {
            mic.finish();
        }
        if let Some(system) = self.system.take() {
            system.finish();
        }
    }
}

#[derive(Clone)]
struct Shared {
    origin: Timestamps,
    audio_dir: Option<PathBuf>,
    suffix: String,
    offset: u64,
    live_partials: bool,
    segments: flume::Sender<SegmentJob>,
    partials: flume::Sender<SegmentJob>,
    missed: flume::Sender<super::engine::Missed>,
    engine_busy: Arc<AtomicBool>,
    events: flume::Sender<CaptureEvent>,
    mic_zeros: Arc<MicZeros>,
    mic_signal: Arc<MicSignal>,
}

enum SourceInput {
    Mic(flume::Receiver<MicrophoneSamples>),
    Raw(flume::Receiver<RawBatch>),
    System(flume::Receiver<SystemChunk>),
}

enum Message {
    Mic(MicrophoneSamples),
    Raw(RawBatch),
    System(SystemChunk),
    Stop,
}

fn spawn_source(source: Source, shared: Shared, input: SourceInput) -> SourceThread {
    let (stop_tx, stop_rx) = flume::bounded::<()>(1);
    let counters = Arc::new(SourceCounters::default());
    let thread = std::thread::Builder::new()
        .name(match source {
            Source::Mic => "cap-meeting-mic".into(),
            Source::System => "cap-meeting-system".into(),
        })
        .spawn({
            let counters = counters.clone();
            move || {
                crate::transcription::lower_thread_priority();
                let mut worker = SourceWorker::new(source, shared, counters);
                worker.run(input, stop_rx);
                worker.finish()
            }
        })
        .ok();
    SourceThread {
        stop: Some(stop_tx),
        thread,
        counters,
    }
}

struct SourceWorker {
    source: Source,
    shared: Shared,
    counters: Arc<SourceCounters>,
    aligner: Aligner,
    segmenter: Segmenter,
    resampler: Option<SpeechResampler>,
    writer: Option<OpusOggWriter>,
    /// When the file last failed, so a new part is tried a while later.
    writer_failed: Option<Instant>,
    writer_parts: u32,
    level: Level,
    decoded: Vec<f32>,
    mono: Vec<f32>,
    out: Vec<f32>,
    health: SourceHealth,
    /// The capture said it could not open yet: its issue holds until audio
    /// arrives.
    unavailable: bool,
    /// The call's output is held (see [`SystemChunk::CallOutputHeld`]).
    call_held: bool,
    started: Instant,
    last_data: Option<Instant>,
    last_sound: Instant,
    /// The last [`MicZeros`] answer seen, and when the input last sent
    /// anything but exact zeros (or that answer came).
    zeros: (u64, bool),
    last_nonzero: Instant,
    signal: SignalFrames,
    last_level_sent: Option<(Instant, f32)>,
    since_partial: u64,
    last_partial: Option<(u64, usize)>,
    debug_segments: u64,
}

impl SourceWorker {
    fn new(source: Source, shared: Shared, counters: Arc<SourceCounters>) -> Self {
        let now = Instant::now();
        Self {
            source,
            shared,
            counters,
            aligner: Aligner::default(),
            segmenter: Segmenter::new(match source {
                Source::Mic => SegmenterConfig::microphone(),
                Source::System => SegmenterConfig::default(),
            }),
            resampler: None,
            writer: None,
            writer_failed: None,
            writer_parts: 0,
            level: Level::default(),
            decoded: Vec::new(),
            mono: Vec::new(),
            out: Vec::new(),
            health: SourceHealth::Off,
            unavailable: false,
            call_held: false,
            started: now,
            last_data: None,
            last_sound: now,
            zeros: (0, false),
            last_nonzero: now,
            signal: SignalFrames::default(),
            last_level_sent: None,
            since_partial: 0,
            last_partial: None,
            debug_segments: 0,
        }
    }

    fn run(&mut self, input: SourceInput, stop: flume::Receiver<()>) {
        self.set_health(SourceHealth::Starting);
        loop {
            let wait = flume::Selector::new().recv(&stop, |_| Message::Stop);
            let wait = match &input {
                SourceInput::Mic(rx) => wait.recv(rx, |r| r.map_or(Message::Stop, Message::Mic)),
                SourceInput::Raw(rx) => wait.recv(rx, |r| r.map_or(Message::Stop, Message::Raw)),
                SourceInput::System(rx) => {
                    wait.recv(rx, |r| r.map_or(Message::Stop, Message::System))
                }
            };
            match wait.wait_timeout(Duration::from_secs(1)) {
                Ok(Message::Stop) => break,
                Ok(Message::Mic(batch)) => {
                    let start_secs = batch
                        .timestamp
                        .signed_duration_since_secs(self.shared.origin);
                    self.on_interleaved(
                        &batch.data,
                        batch.format,
                        batch.channels,
                        batch.sample_rate,
                        start_secs,
                    );
                }
                Ok(Message::Raw(batch)) => {
                    let start_secs = match batch
                        .captured
                        .checked_duration_since(self.shared.origin.instant())
                    {
                        Some(after) => after.as_secs_f64(),
                        None => -self
                            .shared
                            .origin
                            .instant()
                            .saturating_duration_since(batch.captured)
                            .as_secs_f64(),
                    };
                    self.on_interleaved(
                        &batch.data,
                        batch.format,
                        batch.channels,
                        batch.sample_rate,
                        start_secs,
                    );
                }
                Ok(Message::System(chunk)) => self.on_system(chunk),
                Err(_) => {}
            }
            self.check_health();
        }
    }

    fn check_health(&mut self) {
        let now = Instant::now();
        let stalled = match self.last_data {
            Some(at) => now.duration_since(at) > STALL_AFTER,
            None => now.duration_since(self.started) > STALL_AFTER,
        };
        let next = if stalled {
            SourceHealth::Error(HealthIssue::NoCallbacks)
        } else if self.last_data.is_none() {
            SourceHealth::Starting
        } else if self.source == Source::Mic
            && (now.duration_since(self.last_sound) > SILENT_AFTER || self.cut_off(now))
        {
            SourceHealth::Silent
        } else {
            SourceHealth::Ok
        };
        if self.unavailable
            || self.call_held
            || matches!(self.health, SourceHealth::Error(HealthIssue::Failed(_)))
        {
            return;
        }
        self.set_health(next);
    }

    /// The input is one whose zeros mean it is cut off, and it has sent
    /// nothing else for [`ZEROS_AFTER`].
    fn cut_off(&mut self, now: Instant) -> bool {
        let zeros = self.shared.mic_zeros.get();
        if zeros != self.zeros {
            self.zeros = zeros;
            self.last_nonzero = now;
        }
        self.zeros.1 && now.duration_since(self.last_nonzero) >= ZEROS_AFTER
    }

    fn set_health(&mut self, health: SourceHealth) {
        if self.health != health {
            if self.source == Source::Mic {
                tracing::info!(?health, "the meeting microphone's health");
            }
            self.health = health.clone();
            let _ = self.shared.events.send(CaptureEvent::Health {
                source: self.source,
                health,
            });
        }
    }

    fn on_interleaved(
        &mut self,
        data: &[u8],
        format: cpal::SampleFormat,
        channels: u16,
        sample_rate: u32,
        start_secs: f64,
    ) {
        self.counters.batches.fetch_add(1, Ordering::Relaxed);
        self.decoded.clear();
        if !decode_interleaved(data, format, &mut self.decoded) {
            return;
        }
        self.mono.clear();
        downmix_interleaved(&self.decoded, usize::from(channels.max(1)), &mut self.mono);
        let frames = self.mono.len();
        self.ingest(sample_rate.max(1), start_secs, frames);
    }

    fn on_system(&mut self, chunk: SystemChunk) {
        let (samples, sample_rate, synthetic, received) = match chunk {
            SystemChunk::Samples {
                samples,
                sample_rate,
                synthetic,
                received,
            } => (samples, sample_rate, synthetic, received),
            SystemChunk::Unavailable(issue) => {
                self.unavailable = true;
                self.set_health(SourceHealth::Error(issue));
                return;
            }
            SystemChunk::CallOutputHeld(held) => {
                self.call_held = held;
                if held {
                    self.set_health(SourceHealth::Error(HealthIssue::DeviceNotOpening));
                } else if !self.unavailable {
                    self.set_health(SourceHealth::Starting);
                }
                return;
            }
        };
        if !synthetic && self.unavailable {
            self.unavailable = false;
            if !self.call_held {
                self.set_health(SourceHealth::Starting);
            }
        }
        self.counters.batches.fetch_add(1, Ordering::Relaxed);
        if !synthetic {
            self.counters.real_chunks.fetch_add(1, Ordering::Relaxed);
        }
        if !synthetic {
            self.mark(&self.counters.real_at_ms);
        }
        let rate = sample_rate.max(1);
        let duration = samples.len() as f64 / f64::from(rate);
        let received_secs = received
            .checked_duration_since(self.shared.origin.instant())
            .map_or(0.0, |d| d.as_secs_f64());
        self.mono = samples;
        let frames = self.mono.len();
        self.ingest(rate, received_secs - duration, frames);
    }

    /// Stamps a counter with the time since capture began (plus one, so 0
    /// stays "never").
    fn mark(&self, at: &AtomicU64) {
        let ms = self.shared.origin.instant().elapsed().as_millis() as u64;
        at.store(ms + 1, Ordering::Relaxed);
    }

    fn ingest(&mut self, rate: u32, start_secs: f64, frames: usize) {
        if frames == 0 {
            return;
        }
        let now = Instant::now();
        self.last_data = Some(now);
        if self.source == Source::Mic {
            self.mark(&self.counters.real_at_ms);
            if let Some((input, alive)) = self.signal.push(
                &self.shared.mic_signal,
                self.shared.origin.instant(),
                rate,
                start_secs,
                &self.mono,
            ) {
                let _ = self
                    .shared
                    .events
                    .send(CaptureEvent::MicSignal { input, alive });
            }
        }
        if self.mono.iter().any(|x| *x != 0.0) {
            self.last_nonzero = now;
        }
        if self.mono.iter().any(|x| x.abs() > SOUND_PEAK) {
            self.last_sound = now;
            self.mark(&self.counters.sound_at_ms);
        }
        if self
            .resampler
            .as_ref()
            .is_none_or(|r| r.input_rate() != rate)
        {
            self.out.clear();
            if let Some(mut previous) = self.resampler.take() {
                previous.flush(&mut self.out);
            }
            self.resampler = Some(SpeechResampler::new(rate));
        } else {
            self.out.clear();
        }
        if let Some(resampler) = self.resampler.as_mut() {
            resampler.process(&self.mono, &mut self.out);
        }
        if self.out.is_empty() {
            return;
        }
        let observed = timeline::seconds_to_samples(start_secs);
        self.place(observed);
        self.publish_stats();

        let level = self.level.push(&self.out);
        let due = self.last_level_sent.is_none_or(|(at, value)| {
            now.duration_since(at) >= LEVEL_INTERVAL && (value - level).abs() > 0.005
        });
        if due {
            self.last_level_sent = Some((now, level));
            let _ = self.shared.events.send(CaptureEvent::Level {
                source: self.source,
                level,
            });
        }
    }

    fn place(&mut self, observed: i64) {
        let out = std::mem::take(&mut self.out);
        let base = self.aligner.written();
        let placement = self.aligner.place(observed, out.len());
        if placement.pad > MAX_PAD_SAMPLES {
            self.jump();
        } else if placement.pad > 0 {
            self.push_silence(base, placement.pad);
        }
        let kept = &out[placement.skip.min(out.len())..];
        self.push_samples(base + placement.pad, kept);
        self.out = out;
    }

    /// Ends the track's file; the next audio starts a new part where it
    /// lands, and the segmenter closes what was open at the jump.
    fn jump(&mut self) {
        if let Some(mut writer) = self.writer.take() {
            if let Err(error) = writer.finish() {
                tracing::warn!(%error, "meeting audio did not finish cleanly");
            }
            self.writer_parts += 1;
        }
        tracing::info!(source = ?self.source, "meeting audio jumped ahead, continuing in a new file");
    }

    fn push_silence(&mut self, start: u64, samples: u64) {
        let block = vec![0.0f32; RATE as usize];
        let mut done = 0u64;
        while done < samples {
            let n = (samples - done).min(block.len() as u64) as usize;
            self.push_samples(start + done, &block[..n]);
            done += n as u64;
        }
    }

    fn push_samples(&mut self, position: u64, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        self.write_audio(position, samples);
        for segment in self.segmenter.push(position, samples) {
            self.emit_segment(segment);
        }
        self.since_partial += samples.len() as u64;
        if self.since_partial >= partial_cadence().0 {
            self.since_partial = 0;
            self.offer_partial();
        }
    }

    /// Saves the track. A failed file stops; a while later the track goes
    /// on in a new part that starts where it stands now, so the meeting's
    /// audio has a hole rather than an end.
    fn write_audio(&mut self, position: u64, samples: &[f32]) {
        if self
            .writer_failed
            .is_some_and(|at| at.elapsed() < WRITER_RETRY)
        {
            return;
        }
        let Some(dir) = self.shared.audio_dir.clone() else {
            return;
        };
        if self.writer.is_none() {
            let suffix = match self.writer_parts {
                0 => self.shared.suffix.clone(),
                n => format!("{}.r{n}", self.shared.suffix),
            };
            let path = dir.join(audio_file_name(self.source, &suffix));
            match OpusOggWriter::create(&path) {
                Ok(writer) => {
                    if self.writer_parts > 0 {
                        tracing::info!(path = %path.display(), "meeting audio continues in a new file");
                        let _ = self.shared.events.send(CaptureEvent::AudioPart {
                            source: self.source,
                            path: path.clone(),
                            offset_samples: self.shared.offset + position,
                        });
                    }
                    self.writer_failed = None;
                    self.writer = Some(writer);
                }
                Err(error) => {
                    tracing::warn!(%error, "could not create the meeting audio file");
                    self.audio_failed();
                    return;
                }
            }
        }
        if let Some(writer) = self.writer.as_mut()
            && let Err(error) = writer.write(samples)
        {
            tracing::warn!(%error, "meeting audio write failed");
            // Its pages up to here stay readable; the next part starts fresh.
            if let Some(mut broken) = self.writer.take() {
                let _ = broken.finish();
            }
            self.audio_failed();
        }
    }

    fn audio_failed(&mut self) {
        if self.writer_failed.is_none() {
            let _ = self.shared.events.send(CaptureEvent::AudioFailed {
                source: self.source,
            });
        }
        self.writer_failed = Some(Instant::now());
        self.writer_parts += 1;
    }

    fn emit_segment(&mut self, segment: cap_meetings::segment::SpeechSegment) {
        self.counters
            .speech_ms
            .fetch_add(segment.speech_ms, Ordering::Relaxed);
        let _ = self.shared.events.send(CaptureEvent::Speech {
            source: self.source,
            ms: segment.speech_ms,
        });
        let job = SegmentJob {
            source: self.source,
            start_sample: self.shared.offset + segment.start_sample,
            samples: segment.samples,
            speech_ms: segment.speech_ms,
        };
        // Debug builds: CAP_GPUI_MEETING_DROP_EVERY=n treats every n-th
        // segment as if the queue were full.
        if cfg!(debug_assertions)
            && let Some(every) = std::env::var("CAP_GPUI_MEETING_DROP_EVERY")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0)
        {
            self.debug_segments += 1;
            if self.debug_segments % every == 0 {
                tracing::info!(start = job.start_sample, "debug: dropping a segment");
                self.missed(&job);
                return;
            }
        }
        // Debug builds: CAP_GPUI_MEETING_LOSE_EVERY=n loses every n-th segment
        // outright, as if the segmenter never saw that speech: only the
        // after-Stop sweep can find it again.
        if cfg!(debug_assertions)
            && let Some(every) = std::env::var("CAP_GPUI_MEETING_LOSE_EVERY")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0)
        {
            self.debug_segments += 1;
            if self.debug_segments % every == 0 {
                tracing::info!(start = job.start_sample, "debug: losing a segment");
                return;
            }
        }
        if let Err(flume::TrySendError::Full(job) | flume::TrySendError::Disconnected(job)) =
            self.shared.segments.try_send(job)
        {
            self.missed(&job);
        }
    }

    /// The transcriber is behind: the segment's audio is on disk, so it goes
    /// in the ledger to be transcribed again rather than being lost.
    fn missed(&self, job: &SegmentJob) {
        self.counters
            .dropped_segments
            .fetch_add(1, Ordering::Relaxed);
        let _ = self.shared.missed.send(super::engine::Missed {
            source: job.source,
            start_sample: job.start_sample,
            len: job.samples.len() as u64,
        });
    }

    fn offer_partial(&mut self) {
        if !self.shared.live_partials
            || self.shared.engine_busy.load(Ordering::Acquire)
            || !self.shared.segments.is_empty()
            || self.shared.partials.is_full()
        {
            return;
        }
        let Some((start, samples)) = self.segmenter.open_snapshot() else {
            return;
        };
        let (_, min, growth) = partial_cadence();
        if samples.len() < min {
            return;
        }
        if let Some((previous_start, previous_len)) = self.last_partial
            && previous_start == start
            && samples.len() < previous_len + growth
        {
            return;
        }
        let len = samples.len();
        let job = SegmentJob {
            source: self.source,
            start_sample: self.shared.offset + start,
            samples: samples.to_vec(),
            speech_ms: 0,
        };
        if self.shared.partials.try_send(job).is_ok() {
            self.last_partial = Some((start, len));
        }
    }

    fn publish_stats(&self) {
        let stats = self.aligner.stats();
        let c = &self.counters;
        c.written_samples
            .store(self.aligner.written(), Ordering::Relaxed);
        c.padded_samples
            .store(stats.padded_samples, Ordering::Relaxed);
        c.skipped_samples
            .store(stats.skipped_samples, Ordering::Relaxed);
        c.gaps.store(stats.gaps, Ordering::Relaxed);
        c.drift_corrections
            .store(stats.drift_corrections, Ordering::Relaxed);
        c.offset_samples
            .store(stats.offset_samples, Ordering::Relaxed);
    }

    fn finish(mut self) -> SourceSummary {
        if let Some(mut resampler) = self.resampler.take() {
            self.out.clear();
            resampler.flush(&mut self.out);
            if !self.out.is_empty() {
                let observed = self.aligner.written() as i64;
                self.place(observed);
            }
        }
        if let Some(segment) = self.segmenter.flush() {
            let job = SegmentJob {
                source: self.source,
                start_sample: self.shared.offset + segment.start_sample,
                samples: segment.samples,
                speech_ms: segment.speech_ms,
            };
            self.counters
                .speech_ms
                .fetch_add(job.speech_ms, Ordering::Relaxed);
            let _ = self.shared.events.send(CaptureEvent::Speech {
                source: self.source,
                ms: job.speech_ms,
            });
            // Never waits: Stop joins this thread on the UI thread, and the
            // ledger gets the segment transcribed from disk after Stop.
            if let Err(flume::TrySendError::Full(job) | flume::TrySendError::Disconnected(job)) =
                self.shared.segments.try_send(job)
            {
                self.missed(&job);
            }
        }
        self.publish_stats();
        let file = self.writer.take().map(|mut writer| {
            if let Err(error) = writer.finish() {
                tracing::warn!(%error, "meeting audio did not finish cleanly");
            }
            writer.path().to_path_buf()
        });
        let _ = self.shared.events.send(CaptureEvent::Level {
            source: self.source,
            level: 0.0,
        });
        SourceSummary {
            duration_ms: timeline::samples_to_ms(self.aligner.written()),
            speech_ms: self.segmenter.speech_ms_total(),
            file,
            stats: self.counters.snapshot(),
        }
    }
}

#[cfg(target_os = "macos")]
struct SystemPlatform {
    tap: std::sync::Mutex<cap_meeting_platform::SystemAudioTap>,
    sink: TapSink,
    /// Whole new taps started because the old one's thread had ended.
    replaced: AtomicU64,
}

/// What a tap's callback writes to: kept so a tap whose thread ended can be
/// replaced by a new one feeding the same track.
#[cfg(target_os = "macos")]
#[derive(Clone)]
struct TapSink {
    tx: flume::Sender<SystemChunk>,
    dropped: Arc<AtomicU64>,
    /// Debug builds: a simulated dead tap that a restart brings back.
    revived: Arc<AtomicBool>,
    dead_after: Option<Duration>,
    started: Instant,
}

#[cfg(target_os = "macos")]
impl TapSink {
    fn open(&self) -> Result<cap_meeting_platform::SystemAudioTap, cap_meeting_platform::TapError> {
        let sink = self.clone();
        cap_meeting_platform::SystemAudioTap::start(true, move |chunk| {
            if sink.dead_after.is_some_and(|after| sink.started.elapsed() >= after)
                && !sink.revived.load(Ordering::Relaxed)
            {
                return;
            }
            let message = SystemChunk::Samples {
                samples: chunk.samples.to_vec(),
                sample_rate: chunk.sample_rate,
                synthetic: chunk.synthetic,
                received: Instant::now(),
            };
            if sink.tx.try_send(message).is_err() {
                sink.dropped.fetch_add(1, Ordering::Relaxed);
            }
        })
    }
}

#[cfg(target_os = "macos")]
impl SystemPlatform {
    fn start() -> Result<(Self, flume::Receiver<SystemChunk>), HealthIssue> {
        use cap_meeting_platform::{AudioCapturePermission, audio_capture_permission};
        if !cap_meeting_platform::system_tap_supported() {
            return Err(HealthIssue::TapUnsupported);
        }
        if audio_capture_permission() == AudioCapturePermission::Denied {
            return Err(HealthIssue::MissingPermission);
        }
        let (tx, rx) = flume::bounded::<SystemChunk>(SOURCE_CHANNEL);
        let sink = TapSink {
            tx,
            dropped: Arc::new(AtomicU64::new(0)),
            revived: Arc::new(AtomicBool::new(false)),
            // Debug builds: CAP_GPUI_MEETING_TAP_DEAD=<s> stops all computer
            // audio (real and filled-in) that many seconds in, until a restart.
            dead_after: cfg!(debug_assertions)
                .then(|| std::env::var("CAP_GPUI_MEETING_TAP_DEAD").ok())
                .flatten()
                .and_then(|v| v.parse::<u64>().ok())
                .map(Duration::from_secs),
            started: Instant::now(),
        };
        let tap = sink.open().map_err(|error| match error {
            cap_meeting_platform::TapError::Unsupported => HealthIssue::TapUnsupported,
            other => HealthIssue::Failed(format!("Computer audio capture failed: {other}")),
        })?;
        Ok((
            Self {
                tap: std::sync::Mutex::new(tap),
                sink,
                replaced: AtomicU64::new(0),
            },
            rx,
        ))
    }

    fn counters(&self) -> Option<TapCounters> {
        let tap = self.tap.lock().ok()?;
        let stats = tap.stats();
        Some(TapCounters {
            callbacks: stats.callbacks,
            empty_callbacks: stats.empty_callbacks,
            frames: stats.frames,
            dropped: stats.dropped + self.sink.dropped.load(Ordering::Relaxed),
            restarts: stats.restarts + self.replaced.load(Ordering::Relaxed),
            gave_up: stats.gave_up || !tap.alive(),
        })
    }

    /// Builds the tap again; if its thread has ended (the audio service
    /// went away under it), a whole new tap takes its place.
    fn restart(&self) {
        self.sink.revived.store(true, Ordering::Relaxed);
        let Ok(mut tap) = self.tap.lock() else {
            return;
        };
        if tap.alive() {
            tap.rebuild();
            return;
        }
        match self.sink.open() {
            Ok(fresh) => {
                tracing::warn!("computer audio capture had stopped; started a new one");
                self.replaced.fetch_add(1, Ordering::Relaxed);
                *tap = fresh;
            }
            Err(error) => tracing::warn!(%error, "computer audio capture could not start again"),
        }
    }
}

/// Windows: what the default output plays (scap_cpal), or, while a call
/// plays only to another output (Teams, Zoom and browser calls play to the
/// default communications device, often a headset), that output alone. See
/// `cap_meeting_platform::CallOutputWatch` for which output a call is on.
#[cfg(windows)]
struct SystemPlatform {
    stop: Option<flume::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    /// Disconnects as the capture's thread ends.
    done: flume::Receiver<()>,
    /// What came of the first open, sent once (see
    /// [`MeetingCapture::take_first_open`]).
    first: Option<flume::Receiver<Result<(), HealthIssue>>>,
    /// The output a call was followed to; `None` while the default is read.
    followed: Arc<std::sync::Mutex<Option<String>>>,
    dropped: Arc<AtomicU64>,
    callbacks: Arc<AtomicU64>,
    restarts: Arc<AtomicU64>,
    /// Set by a stream error or a restart request: the loop opens the
    /// loopback again.
    failed: Arc<AtomicBool>,
}

#[cfg(windows)]
enum WindowsLoopback {
    Default(scap_cpal::Capturer),
    /// The output a call was followed to, by endpoint id.
    Call(cap_meeting_platform::EndpointLoopback, String),
    /// While a screen reader runs: what the computer plays, without the
    /// reader's speech.
    ReaderFree(cap_meeting_platform::ReaderFreeLoopback),
    /// Only the call's processes, by endpoint id: on a followed output a
    /// screen reader plays to as well (true), or on the default output while
    /// a reader runs and other outputs play (false).
    CallOnly(cap_meeting_platform::ReaderFreeLoopback, String, bool),
}

#[cfg(windows)]
impl WindowsLoopback {
    fn stop(self) {
        match self {
            Self::Default(capturer) => {
                let _ = capturer.pause();
            }
            Self::Call(loopback, _) => drop(loopback),
            Self::ReaderFree(loopback) | Self::CallOnly(loopback, _, _) => drop(loopback),
        }
    }

    fn followed(&self) -> Option<String> {
        match self {
            Self::Default(_) | Self::ReaderFree(_) | Self::CallOnly(_, _, false) => None,
            Self::Call(_, id) | Self::CallOnly(_, id, true) => Some(id.clone()),
        }
    }
}

/// How long an output that would not open is left alone while the call
/// stays on it (the default output is read meanwhile).
#[cfg(windows)]
const REFUSED_RETRY: Duration = Duration::from_secs(30);

/// The wait before a refused process loopback (reader-free or call-only) is
/// tried again, by how many times in a row it was refused: once after a
/// moment (an activation refused at once is often accepted a moment later),
/// then as long as an output that would not open (`REFUSED_RETRY`).
#[cfg_attr(not(windows), allow(dead_code))]
fn refusal_wait(refusals: u32) -> Duration {
    if refusals <= 1 {
        Duration::from_secs(2)
    } else {
        Duration::from_secs(30)
    }
}

/// How long opening an audio device may take before the meeting goes on
/// without it and tries again.
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_WAIT: Duration = Duration::from_secs(5);
/// An open still held this long no longer keeps another from starting
/// (a fresh open usually succeeds, and a meeting's first seconds matter
/// most)...
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_HELD: Duration = Duration::from_secs(10);
/// ...with at most this many held at once.
#[cfg_attr(not(windows), allow(dead_code))]
const OPEN_MOST: usize = 3;

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Opened<T> {
    Done(T),
    /// Not done within the wait; it goes on, and a later ask returns it.
    TimedOut,
    /// An earlier open is still running; nothing new was started.
    Busy,
}

/// Opens an audio device on a thread of its own and waits for it a bounded
/// time: a driver can hold an open indefinitely (a remote desktop's audio, a
/// Bluetooth or USB output reconnecting), and whoever asks must not be held
/// with it. An open that finishes late is kept for the next ask. While one
/// runs no other starts until it has been held `held` long, and never more
/// than `most` at once, so a stuck driver costs a few threads, not one per
/// retry.
#[cfg_attr(not(windows), allow(dead_code))]
struct Opener<T> {
    wait: Duration,
    held: Duration,
    most: usize,
    pending: Option<(flume::Receiver<T>, Instant)>,
    running: Arc<std::sync::atomic::AtomicUsize>,
}

/// Counts an open as running until it returns (or never starts).
#[cfg_attr(not(windows), allow(dead_code))]
struct OpenRunning(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for OpenRunning {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl<T: Send + 'static> Opener<T> {
    fn new(wait: Duration, held: Duration, most: usize) -> Self {
        Self {
            wait,
            held,
            most,
            pending: None,
            running: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    fn open(&mut self, open: impl FnOnce() -> T + Send + 'static) -> Opened<T> {
        if let Some((pending, since)) = self.pending.take() {
            match pending.try_recv() {
                Ok(late) => return Opened::Done(late),
                Err(flume::TryRecvError::Empty) => {
                    if since.elapsed() < self.held
                        || self.running.load(Ordering::Acquire) >= self.most
                    {
                        self.pending = Some((pending, since));
                        return Opened::Busy;
                    }
                    // Held too long: left to finish on its own, and what it
                    // opens is closed.
                }
                Err(flume::TryRecvError::Disconnected) => {}
            }
        }
        if self.running.load(Ordering::Acquire) >= self.most {
            return Opened::Busy;
        }
        let (tx, rx) = flume::bounded(1);
        self.running.fetch_add(1, Ordering::AcqRel);
        let running = OpenRunning(self.running.clone());
        let spawned = std::thread::Builder::new()
            .name("cap-meeting-audio-open".into())
            .spawn(move || {
                let opened = open();
                drop(running);
                let _ = tx.send(opened);
            });
        if spawned.is_err() {
            return Opened::TimedOut;
        }
        match rx.recv_timeout(self.wait) {
            Ok(done) => Opened::Done(done),
            Err(flume::RecvTimeoutError::Timeout) => {
                self.pending = Some((rx, Instant::now()));
                Opened::TimedOut
            }
            // The open panicked.
            Err(flume::RecvTimeoutError::Disconnected) => Opened::TimedOut,
        }
    }
}

/// A process loopback (reader-free or call-only) that delivers only exact
/// digital silence, or nothing at all, for this long...
#[cfg_attr(not(windows), allow(dead_code))]
const SILENCE_NET_AFTER_MS: u64 = 8_000;
/// ...while what it reads was heard (its audio session's meter) at this many
/// looks of the call output watch, is not hearing the meeting.
#[cfg_attr(not(windows), allow(dead_code))]
const SILENCE_NET_LOOKS: u64 = 2;

/// Whether a running process loopback has gone silent while what it reads
/// plays (see [`SILENCE_NET_AFTER_MS`]). A quiet meeting never trips it:
/// nothing it reads is heard then.
#[derive(Debug, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct SilenceNet {
    sound_ms: u64,
    base: u64,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl SilenceNet {
    /// `sound_ms`: when the capture last delivered a sample that was not
    /// silence, or opened; `audible_looks`: a running count of looks that
    /// heard what it reads.
    fn observe(&mut self, now_ms: u64, sound_ms: u64, audible_looks: u64) -> bool {
        if sound_ms != self.sound_ms {
            self.sound_ms = sound_ms;
            self.base = audible_looks;
        }
        now_ms.saturating_sub(sound_ms) >= SILENCE_NET_AFTER_MS
            && audible_looks.saturating_sub(self.base) >= SILENCE_NET_LOOKS
    }
}

/// Windows: only the default output's capture, exactly as before (no
/// followed output, no screen reader left out): in a remote desktop session,
/// whose audio is redirected; without the call output watch, which the
/// silence net needs (`netted`); and for the rest of a meeting once a process
/// loopback went silent while what it reads played.
#[cfg_attr(not(windows), allow(dead_code))]
fn plain_only(remote: bool, netted: bool, gone_silent: bool) -> bool {
    remote || !netted || gone_silent
}

/// Windows: whether the call output watch may run: never in a remote desktop
/// session (whose audio is redirected; main's capture has no watch), and not
/// again in a meeting once it was stopped for one.
#[cfg_attr(not(windows), allow(dead_code))]
fn watch_allowed(remote: bool, stopped_for_remote: bool) -> bool {
    !remote && !stopped_for_remote
}

/// The meeting runs in a remote desktop session. Test builds:
/// `CAP_GPUI_TEST_REMOTE_SESSION=<path>` makes it one while that file exists.
#[cfg(windows)]
fn remote_session() -> bool {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("CAP_GPUI_TEST_REMOTE_SESSION") {
        return std::path::Path::new(&path).exists();
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

/// When a process loopback last delivered a sample that was not digital
/// silence (or opened), in ms since `epoch`.
#[cfg(windows)]
struct LastSound {
    epoch: Instant,
    at_ms: AtomicU64,
}

#[cfg(windows)]
impl LastSound {
    fn new() -> Self {
        Self {
            epoch: Instant::now(),
            at_ms: AtomicU64::new(0),
        }
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    fn mark(&self) {
        self.at_ms.store(self.now_ms(), Ordering::Relaxed);
    }

    fn at_ms(&self) -> u64 {
        self.at_ms.load(Ordering::Relaxed)
    }
}

#[cfg(windows)]
impl SystemPlatform {
    fn start() -> Result<(Self, flume::Receiver<SystemChunk>), HealthIssue> {
        use cpal::traits::{DeviceTrait, HostTrait};

        fn device_name() -> String {
            cpal::default_host()
                .default_output_device()
                .and_then(|d| d.name().ok())
                .unwrap_or_default()
        }

        fn capturer(
            tx: flume::Sender<SystemChunk>,
            dropped: Arc<AtomicU64>,
            callbacks: Arc<AtomicU64>,
            failed: Arc<AtomicBool>,
        ) -> Result<scap_cpal::Capturer, scap_cpal::CapturerError> {
            let mut decoded = Vec::new();
            scap_cpal::create_capturer(
                move |data, _info, config| {
                    callbacks.fetch_add(1, Ordering::Relaxed);
                    decoded.clear();
                    if !decode_interleaved(data.bytes(), data.sample_format(), &mut decoded) {
                        return;
                    }
                    let mut mono = Vec::with_capacity(decoded.len());
                    downmix_interleaved(&decoded, usize::from(config.channels.max(1)), &mut mono);
                    let message = SystemChunk::Samples {
                        samples: mono,
                        sample_rate: config.sample_rate.0,
                        synthetic: false,
                        received: Instant::now(),
                    };
                    if tx.try_send(message).is_err() {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                },
                move |error| {
                    tracing::warn!("meeting loopback stream error: {error}");
                    failed.store(true, Ordering::Relaxed);
                },
            )
        }

        /// Opens the default output's capture on a thread of its own (see
        /// [`Opener`]), in the process's multithreaded COM apartment.
        fn open_default(
            opener: &mut Opener<Result<scap_cpal::Capturer, HealthIssue>>,
            tx: &flume::Sender<SystemChunk>,
            dropped: &Arc<AtomicU64>,
            callbacks: &Arc<AtomicU64>,
            failed: &Arc<AtomicBool>,
        ) -> Opened<Result<scap_cpal::Capturer, HealthIssue>> {
            let (tx, dropped, callbacks, failed) = (
                tx.clone(),
                dropped.clone(),
                callbacks.clone(),
                failed.clone(),
            );
            opener.open(move || {
                cap_meeting_platform::join_mta();
                #[cfg(debug_assertions)]
                hold_open_for_test();
                let capturer =
                    capturer(tx, dropped, callbacks, failed).map_err(|error| match error {
                        scap_cpal::CapturerError::NoDevice => HealthIssue::NoInputDevice,
                        other => {
                            HealthIssue::Failed(format!("Computer audio capture failed: {other}"))
                        }
                    })?;
                capturer.play().map_err(|e| {
                    HealthIssue::Failed(format!("Computer audio capture failed: {e}"))
                })?;
                Ok(capturer)
            })
        }

        /// What came of opening the default output while nothing else is
        /// read. A failure, or an open still held, is logged and told to the
        /// meeting once until it opens; the loop tries again.
        fn settle(
            opened: Opened<Result<scap_cpal::Capturer, HealthIssue>>,
            told: &mut Option<HealthIssue>,
            tx: &flume::Sender<SystemChunk>,
        ) -> Option<scap_cpal::Capturer> {
            let issue = match opened {
                Opened::Done(Ok(capturer)) => {
                    if told.take().is_some() {
                        tracing::info!("computer audio opened");
                    }
                    return Some(capturer);
                }
                Opened::Done(Err(issue)) => issue,
                Opened::TimedOut => HealthIssue::DeviceNotOpening,
                Opened::Busy => return None,
            };
            if told.as_ref() != Some(&issue) {
                if issue == HealthIssue::DeviceNotOpening {
                    tracing::warn!(
                        "the audio device did not open within {} s; trying again",
                        OPEN_WAIT.as_secs()
                    );
                } else {
                    tracing::warn!(reason = %issue.describe(), "computer audio could not open; trying again");
                }
                let _ = tx.try_send(SystemChunk::Unavailable(issue.clone()));
                *told = Some(issue);
            }
            None
        }

        /// Tells the meeting when the call's output starts or stops being held.
        fn tell_held(held: bool, told: &mut bool, tx: &flume::Sender<SystemChunk>) {
            if held == *told {
                return;
            }
            *told = held;
            if held {
                tracing::warn!(
                    "the call's output did not open in time; the default output is read and it is tried again"
                );
            } else {
                tracing::info!("the call's output is no longer held");
            }
            let _ = tx.try_send(SystemChunk::CallOutputHeld(held));
        }

        /// Test builds: `CAP_GPUI_TEST_AUDIO_OPEN_HOLD=<ms>` holds the first
        /// open of the default output that long, `never` for good, as a
        /// driver holding the open would.
        #[cfg(debug_assertions)]
        fn hold_open_for_test() {
            static HELD: AtomicBool = AtomicBool::new(false);
            let Ok(hold) = std::env::var("CAP_GPUI_TEST_AUDIO_OPEN_HOLD") else {
                return;
            };
            if HELD.swap(true, Ordering::Relaxed) {
                return;
            }
            tracing::info!(%hold, "test: the audio device open is held");
            if hold == "never" {
                loop {
                    std::thread::park();
                }
            }
            if let Ok(ms) = hold.parse::<u64>() {
                std::thread::sleep(Duration::from_millis(ms));
            }
        }

        fn follower(
            id: &str,
            tx: flume::Sender<SystemChunk>,
            dropped: Arc<AtomicU64>,
            callbacks: Arc<AtomicU64>,
            failed: Arc<AtomicBool>,
        ) -> Result<cap_meeting_platform::EndpointLoopback, String> {
            cap_meeting_platform::EndpointLoopback::start(
                id.to_string(),
                move |samples, sample_rate| {
                    callbacks.fetch_add(1, Ordering::Relaxed);
                    let message = SystemChunk::Samples {
                        samples: samples.to_vec(),
                        sample_rate,
                        synthetic: false,
                        received: Instant::now(),
                    };
                    if tx.try_send(message).is_err() {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                },
                failed,
            )
        }

        fn reader_free(
            reader: u32,
            call: Option<u32>,
            tx: flume::Sender<SystemChunk>,
            dropped: Arc<AtomicU64>,
            callbacks: Arc<AtomicU64>,
            failed: Arc<AtomicBool>,
            sound: Arc<LastSound>,
        ) -> Result<cap_meeting_platform::ReaderFreeLoopback, String> {
            // Test builds: `CAP_GPUI_TEST_READER_FREE_ZEROS` makes the capture
            // deliver silence, to prove the silence net.
            #[cfg(debug_assertions)]
            let zeroed = std::env::var_os("CAP_GPUI_TEST_READER_FREE_ZEROS").is_some();
            #[cfg(not(debug_assertions))]
            let zeroed = false;
            sound.mark();
            let sink = move |samples: &[f32], sample_rate: u32| {
                callbacks.fetch_add(1, Ordering::Relaxed);
                let samples = if zeroed {
                    vec![0.0; samples.len()]
                } else {
                    samples.to_vec()
                };
                if samples.iter().any(|sample| *sample != 0.0) {
                    sound.mark();
                }
                let message = SystemChunk::Samples {
                    samples,
                    sample_rate,
                    synthetic: false,
                    received: Instant::now(),
                };
                if tx.try_send(message).is_err() {
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            };
            match call {
                Some(call) => cap_meeting_platform::ReaderFreeLoopback::start_call_only(
                    call, reader, sink, failed,
                ),
                None => cap_meeting_platform::ReaderFreeLoopback::start(reader, sink, failed),
            }
        }

        let (tx, rx) = flume::bounded::<SystemChunk>(SOURCE_CHANNEL);
        let dropped = Arc::new(AtomicU64::new(0));
        let callbacks = Arc::new(AtomicU64::new(0));
        let restarts = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let followed = Arc::new(std::sync::Mutex::new(None));

        let (stop_tx, stop_rx) = flume::bounded::<()>(1);
        let (done_tx, done_rx) = flume::bounded::<()>(1);
        let (first_tx, first_rx) = flume::bounded::<Result<(), HealthIssue>>(1);
        // Everything that opens an audio device runs on this thread (or one
        // it starts), never on the thread starting the meeting, which is the
        // app's: a driver can hold an open indefinitely.
        let thread = std::thread::Builder::new()
            .name("cap-meeting-loopback".into())
            .spawn({
                let dropped = dropped.clone();
                let callbacks = callbacks.clone();
                let restarts = restarts.clone();
                let failed = failed.clone();
                let followed = followed.clone();
                move || {
                    // Dropped as the thread ends, so a stop can tell.
                    let _done = done_tx;
                    let remote = remote_session();
                    if remote {
                        tracing::info!(
                            "a remote desktop session: computer audio is read from the default output as before"
                        );
                    }
                    let (target_tx, target_rx) = flume::unbounded::<Option<String>>();
                    let watch = watch_allowed(remote, false)
                        .then(|| {
                            cap_meeting_platform::CallOutputWatch::start(Duration::from_secs(2), target_tx)
                                .inspect_err(|error| tracing::warn!(%error, "could not look for a call's output; computer audio is read from the default output as before"))
                                .ok()
                        })
                        .flatten();
                    // The first look decides where a meeting that starts mid-call reads
                    // from; it takes a few milliseconds.
                    let mut target = if watch.is_some() {
                        target_rx
                            .recv_timeout(Duration::from_millis(1500))
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    let mut refused: Option<(String, Instant)> = None;
                    // The call's output, while the audio system holds its open.
                    let mut held: Option<String> = None;
                    let mut held_told = false;
                    let mut first = None;
                    let sound = Arc::new(LastSound::new());
                    if !remote && let Some(id) = target.as_deref() {
                        match follower(
                            id,
                            tx.clone(),
                            dropped.clone(),
                            callbacks.clone(),
                            failed.clone(),
                        ) {
                            Ok(loopback) => {
                                tracing::info!(output = %id, "meeting computer audio follows the call to another output");
                                first = Some(WindowsLoopback::Call(loopback, id.to_string()));
                            }
                            Err(error) => {
                                tracing::warn!(%error, output = %id, "could not read the call's output; reading the default output");
                                if error == cap_meeting_platform::FOLLOW_HELD {
                                    held = Some(id.to_string());
                                }
                                refused = Some((id.to_string(), Instant::now()));
                            }
                        }
                    }
                    // A screen reader running as the meeting starts: read everything
                    // but its speech; if that cannot open, read the default as before.
                    let mut reader_refused: Option<(u32, Instant, u32)> = None;
                    // A refusal is logged once per meeting; retries after it stay quiet.
                    let mut reader_told = false;
                    // The same for a reader on a followed call's output, by (call, reader).
                    let mut call_only_refused: Option<((u32, u32), Instant, u32)> = None;
                    let mut call_only_told = false;
                    // Not when the call's output is already held: the audio system
                    // is stuck, and the default output must open within the
                    // start's wait. The meeting loop tries it once that is read.
                    if first.is_none()
                        && held.is_none()
                        && !plain_only(remote, watch.is_some(), false)
                        && let Some(reader) = cap_meeting_platform::running_reader()
                    {
                        match reader_free(
                            reader,
                            None,
                            tx.clone(),
                            dropped.clone(),
                            callbacks.clone(),
                            failed.clone(),
                            sound.clone(),
                        ) {
                            Ok(loopback) => {
                                tracing::info!(
                                    "a screen reader is running; its speech is left out of computer audio"
                                );
                                first = Some(WindowsLoopback::ReaderFree(loopback));
                            }
                            Err(error) => {
                                tracing::warn!(%error, "could not leave the screen reader's speech out of computer audio; recording as before");
                                reader_told = true;
                                reader_refused = Some((reader, Instant::now(), 1));
                            }
                        }
                    }
                    let mut opener = Opener::new(OPEN_WAIT, OPEN_HELD, OPEN_MOST);
                    // What the meeting was last told about computer audio not opening;
                    // cleared once it opens.
                    let mut unavailable = None;
                    if first.is_none() {
                        first = settle(
                            open_default(&mut opener, &tx, &dropped, &callbacks, &failed),
                            &mut unavailable,
                            &tx,
                        )
                        .map(WindowsLoopback::Default);
                    }
                    if let Ok(mut slot) = followed.lock() {
                        *slot = first.as_ref().and_then(WindowsLoopback::followed);
                    }
                    tell_held(held.is_some(), &mut held_told, &tx);
                    let _ = first_tx.send(match &first {
                        Some(_) => Ok(()),
                        None => Err(unavailable
                            .clone()
                            .unwrap_or(HealthIssue::DeviceNotOpening)),
                    });
                    let watching = watch.is_some();
                    let call_info = watch
                        .as_ref()
                        .map(cap_meeting_platform::CallOutputWatch::followed);
                    let meter = watch
                        .as_ref()
                        .map(cap_meeting_platform::CallOutputWatch::meter);
                    let audible_looks = watch
                        .as_ref()
                        .map(cap_meeting_platform::CallOutputWatch::audible_looks);
                    let watch_stop = watch
                        .as_ref()
                        .map(cap_meeting_platform::CallOutputWatch::stopper);
                    enum Woke {
                        Stop,
                        Target(Option<String>),
                        WatchGone,
                    }
                    let mut targets = watching.then_some(target_rx);
                    let mut current = first;
                    let mut name = device_name();
                    let mut was_remote = remote;
                    let mut watch_stopped = false;
                    let mut net = SilenceNet::default();
                    let mut gone_silent = false;
                    loop {
                        let selector = flume::Selector::new().recv(&stop_rx, |_| Woke::Stop);
                        let selector = match targets.as_ref() {
                            Some(targets) => selector.recv(targets, |message| match message {
                                Ok(target) => Woke::Target(target),
                                Err(_) => Woke::WatchGone,
                            }),
                            None => selector,
                        };
                        match selector.wait_timeout(Duration::from_secs(2)) {
                            Ok(Woke::Stop) => break,
                            Ok(Woke::Target(next)) => target = next,
                            Ok(Woke::WatchGone) => {
                                targets = None;
                                target = None;
                            }
                            Err(_) => {}
                        }
                        // Something opened (any way): a later failure is told again.
                        if current.is_some() {
                            unavailable = None;
                        }
                        let errored = failed.swap(false, Ordering::Relaxed);
                        let remote = remote_session();
                        if remote != was_remote {
                            was_remote = remote;
                            if remote {
                                tracing::info!("a remote desktop session: computer audio is read from the default output as before");
                            } else {
                                tracing::info!("the remote desktop session ended");
                            }
                        }
                        if watching && !watch_stopped && !watch_allowed(remote, watch_stopped) {
                            watch_stopped = true;
                            if let Some(stop) = &watch_stop {
                                stop.store(true, Ordering::Release);
                            }
                            tracing::info!("the call output watch stops for the rest of the meeting");
                        }
                        // A process loopback that stays silent while what it
                        // reads plays: the default output for the rest of the
                        // meeting.
                        let meant = match &current {
                            Some(WindowsLoopback::ReaderFree(free)) => {
                                Some(cap_meeting_platform::Meant::AllBut(free.reader()))
                            }
                            Some(WindowsLoopback::CallOnly(only, _, _)) => {
                                only.call().map(cap_meeting_platform::Meant::Tree)
                            }
                            _ => None,
                        };
                        if let Some(meter) = &meter
                            && let Ok(mut slot) = meter.lock()
                        {
                            *slot = meant;
                        }
                        if meant.is_some()
                            && !gone_silent
                            && let Some(audible) = &audible_looks
                            && net.observe(
                                sound.now_ms(),
                                sound.at_ms(),
                                audible.load(Ordering::Relaxed),
                            )
                        {
                            gone_silent = true;
                            tracing::warn!("computer audio stayed silent while the meeting played; the default output is read as before for the rest of the meeting");
                        }
                        let plain = plain_only(remote, watching && !watch_stopped, gone_silent);
                        if refused
                            .as_ref()
                            .is_some_and(|(id, at)| Some(id) != target.as_ref() || at.elapsed() >= REFUSED_RETRY)
                        {
                            refused = None;
                        }
                        let wanted = target.clone().filter(|_| refused.is_none() && !plain);
                        // Not held any more once the call left that output,
                        // or nothing is followed.
                        if held.is_some() && (plain || target.as_ref() != held.as_ref()) {
                            held = None;
                        }
                        tell_held(held.is_some(), &mut held_told, &tx);
                        // A screen reader matters only while the default
                        // output is read: a followed call's output does not
                        // carry the reader's speech.
                        let reader = if wanted.is_none() && !plain {
                            cap_meeting_platform::running_reader().filter(|pid| {
                                reader_refused.as_ref().is_none_or(|(refused, at, refusals)| {
                                    refused != pid || at.elapsed() >= refusal_wait(*refusals)
                                })
                            })
                        } else {
                            None
                        };
                        // A followed output a screen reader plays to as well:
                        // only the call is read there. Otherwise following is
                        // as before.
                        let there = call_info
                            .as_ref()
                            .filter(|_| !plain)
                            .and_then(|info| info.lock().ok()?.clone());
                        // The default output read while a reader runs and
                        // another output plays: leaving out only the reader
                        // would take that output in too. The call alone is
                        // read when it is known; otherwise the default output
                        // as before.
                        let others = wanted.is_none()
                            && reader.zip(there.as_ref()).is_some_and(|(pid, there)| {
                                there.elsewhere.iter().any(|other| *other != pid)
                            });
                        // Never when the call's process tree also plays on
                        // another output: reading the tree would take that
                        // output in too.
                        let call_only = match wanted.as_deref() {
                            Some(id) => there.as_ref().and_then(|there| {
                                let call = there
                                    .call
                                    .filter(|_| there.endpoint == id && !there.call_elsewhere)?;
                                let reader = cap_meeting_platform::running_reader()?;
                                there
                                    .on_output
                                    .contains(&reader)
                                    .then(|| (call, reader, id.to_string(), true))
                            }),
                            None if others => there.as_ref().and_then(|there| {
                                let call = there.call.filter(|_| !there.call_elsewhere)?;
                                Some((call, reader?, there.endpoint.clone(), false))
                            }),
                            None => None,
                        }
                        .filter(|(call, pid, _, _)| {
                            call_only_refused.as_ref().is_none_or(|(refused, at, refusals)| {
                                *refused != (*call, *pid) || at.elapsed() >= refusal_wait(*refusals)
                            })
                        });
                        let reader = if others && call_only.is_none() { None } else { reader };
                        if let Some((call, pid, id, follows)) = call_only {
                            if let Some(WindowsLoopback::CallOnly(only, at, was)) = &current
                                && only.call() == Some(call)
                                && only.reader() == pid
                                && *at == id
                                && *was == follows
                                && !errored
                            {
                                continue;
                            }
                            let open = || {
                                reader_free(
                                    pid,
                                    Some(call),
                                    tx.clone(),
                                    dropped.clone(),
                                    callbacks.clone(),
                                    failed.clone(),
                                    sound.clone(),
                                )
                            };
                            let mut opened = open();
                            // Two process loopbacks at once: the second is
                            // refused (0x8000FFFF), so the running one stops
                            // first and this one is tried once more.
                            if opened.is_err()
                                && matches!(
                                    current,
                                    Some(WindowsLoopback::ReaderFree(_) | WindowsLoopback::CallOnly(..))
                                )
                            {
                                tracing::info!("a second screen-reader capture was refused while one ran; the running one stops first");
                                if let Some(old) = current.take() {
                                    old.stop();
                                }
                                opened = open();
                            }
                            match opened {
                                Ok(loopback) => {
                                    if let Some(old) = current.take() {
                                        old.stop();
                                    }
                                    call_only_refused = None;
                                    restarts.fetch_add(1, Ordering::Relaxed);
                                    if follows {
                                        tracing::info!(output = %id, "a screen reader plays to the call's output; only the call is read there");
                                    } else {
                                        tracing::info!(output = %id, "a screen reader runs and another output plays; only the call is read");
                                    }
                                    if let Ok(mut slot) = followed.lock() {
                                        *slot = follows.then(|| id.clone());
                                    }
                                    current = Some(WindowsLoopback::CallOnly(loopback, id, follows));
                                    continue;
                                }
                                Err(error) => {
                                    if call_only_told {
                                        tracing::debug!(%error, "the call-only loopback was refused again");
                                    } else {
                                        tracing::warn!(%error, "could not leave the screen reader's speech out of the call's output; recording as before");
                                        call_only_told = true;
                                    }
                                    let refusals = call_only_refused
                                        .as_ref()
                                        .filter(|(key, _, _)| *key == (call, pid))
                                        .map_or(1, |(_, _, refusals)| refusals + 1);
                                    call_only_refused = Some(((call, pid), Instant::now(), refusals));
                                }
                            }
                        }
                        match (&current, &wanted, reader) {
                            (Some(WindowsLoopback::ReaderFree(free)), None, Some(pid))
                                if free.reader() == pid && !errored =>
                            {
                                continue;
                            }
                            (Some(WindowsLoopback::ReaderFree(_)), None, None)
                                if !errored && !plain =>
                            {
                                // The reader quit: the default output opens
                                // before the reader-free loopback stops. (Main's
                                // capture only: the loopback stops first, below.)
                                if let Opened::Done(Ok(next)) =
                                    open_default(&mut opener, &tx, &dropped, &callbacks, &failed)
                                {
                                    if let Some(old) = current.take() {
                                        old.stop();
                                    }
                                    name = device_name();
                                    restarts.fetch_add(1, Ordering::Relaxed);
                                    current = Some(WindowsLoopback::Default(next));
                                    if others {
                                        tracing::info!("another output plays and the call alone cannot be read; the default output is read as before");
                                    } else {
                                        tracing::info!("the screen reader quit; computer audio is read as before");
                                    }
                                }
                                continue;
                            }
                            (_, None, Some(pid)) => {
                                // A reader runs: the reader-free loopback
                                // opens before what runs now stops; if it
                                // cannot open, what runs now goes on.
                                let open = || {
                                    reader_free(
                                        pid,
                                        None,
                                        tx.clone(),
                                        dropped.clone(),
                                        callbacks.clone(),
                                        failed.clone(),
                                        sound.clone(),
                                    )
                                };
                                let mut opened = open();
                                if opened.is_err()
                                    && matches!(
                                        current,
                                        Some(WindowsLoopback::ReaderFree(_) | WindowsLoopback::CallOnly(..))
                                    )
                                {
                                    tracing::info!("a second screen-reader capture was refused while one ran; the running one stops first");
                                    if let Some(old) = current.take() {
                                        old.stop();
                                    }
                                    opened = open();
                                }
                                match opened {
                                    Ok(loopback) => {
                                        if let Some(old) = current.take() {
                                            old.stop();
                                        }
                                        reader_refused = None;
                                        restarts.fetch_add(1, Ordering::Relaxed);
                                        current = Some(WindowsLoopback::ReaderFree(loopback));
                                        tracing::info!("a screen reader is running; its speech is left out of computer audio");
                                        if let Ok(mut slot) = followed.lock() {
                                            *slot = None;
                                        }
                                        continue;
                                    }
                                    Err(error) => {
                                        if reader_told {
                                            tracing::debug!(%error, "the reader-free loopback was refused again");
                                        } else {
                                            tracing::warn!(%error, "could not leave the screen reader's speech out of computer audio; recording as before");
                                            reader_told = true;
                                        }
                                        let refusals = reader_refused
                                            .as_ref()
                                            .filter(|(refused, _, _)| *refused == pid)
                                            .map_or(1, |(_, _, refusals)| refusals + 1);
                                        reader_refused = Some((pid, Instant::now(), refusals));
                                        if matches!(current, Some(WindowsLoopback::Default(_)))
                                            && !errored
                                        {
                                            continue;
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        match (&current, &wanted) {
                            (Some(WindowsLoopback::Default(_)) | None, None) => {
                                let now_name = device_name();
                                if now_name == name && !errored && current.is_some() {
                                    continue;
                                }
                                name = now_name;
                            }
                            (Some(WindowsLoopback::Call(_, id)), Some(want))
                                if id == want && !errored =>
                            {
                                continue;
                            }
                            _ => {}
                        }
                        let was_following = current.as_ref().and_then(WindowsLoopback::followed);
                        if let Some(old) = current.take() {
                            old.stop();
                        }
                        if let Some(id) = wanted.as_deref() {
                            match follower(
                                id,
                                tx.clone(),
                                dropped.clone(),
                                callbacks.clone(),
                                failed.clone(),
                            ) {
                                Ok(loopback) => {
                                    tracing::info!(output = %id, "meeting computer audio follows the call to another output");
                                    restarts.fetch_add(1, Ordering::Relaxed);
                                    current = Some(WindowsLoopback::Call(loopback, id.to_string()));
                                    held = None;
                                }
                                Err(error) => {
                                    tracing::warn!(%error, output = %id, "could not read the call's output; reading the default output");
                                    if error == cap_meeting_platform::FOLLOW_HELD {
                                        held = Some(id.to_string());
                                    }
                                    refused = Some((id.to_string(), Instant::now()));
                                }
                            }
                            tell_held(held.is_some(), &mut held_told, &tx);
                        }
                        if current.is_none() {
                            if was_following.is_some() {
                                name = device_name();
                                tracing::info!("meeting computer audio is back on the default output");
                            }
                            if let Some(next) = settle(
                                open_default(&mut opener, &tx, &dropped, &callbacks, &failed),
                                &mut unavailable,
                                &tx,
                            ) {
                                restarts.fetch_add(1, Ordering::Relaxed);
                                current = Some(WindowsLoopback::Default(next));
                            }
                        }
                        if let Ok(mut slot) = followed.lock() {
                            *slot = current.as_ref().and_then(WindowsLoopback::followed);
                        }
                    }
                    if let Some(old) = current.take() {
                        old.stop();
                    }
                }
            })
            .map_err(|e| HealthIssue::Failed(e.to_string()))?;
        Ok((
            Self {
                stop: Some(stop_tx),
                thread: Some(thread),
                done: done_rx,
                first: Some(first_rx),
                followed,
                dropped,
                callbacks,
                restarts,
                failed,
            },
            rx,
        ))
    }

    fn counters(&self) -> Option<TapCounters> {
        Some(TapCounters {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            restarts: self.restarts.load(Ordering::Relaxed),
            ..TapCounters::default()
        })
    }

    fn restart(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }
}

/// How long stopping a meeting waits for the Windows capture's thread. It
/// answers a stop at once unless it is opening an output (each open is
/// bounded); past this it ends on its own, so a stop never waits on a held
/// audio device.
#[cfg(windows)]
const STOP_WAIT: Duration = Duration::from_secs(2);

#[cfg(windows)]
impl Drop for SystemPlatform {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            if let Err(flume::RecvTimeoutError::Timeout) = self.done.recv_timeout(STOP_WAIT) {
                tracing::warn!("computer audio is still opening; it stops on its own");
            } else {
                let _ = thread.join();
            }
        }
    }
}

/// Linux: what the speakers play, read from the default output's monitor
/// through `parec` (PulseAudio or PipeWire's Pulse server; the same tools
/// meeting detection already uses). Mono float at 48 kHz, 20 ms reads. If
/// the stream ends (server restart, device gone) it is opened again.
#[cfg(target_os = "linux")]
struct SystemPlatform {
    stop: Arc<AtomicBool>,
    child: Arc<std::sync::Mutex<Option<std::process::Child>>>,
    thread: Option<JoinHandle<()>>,
    /// Picks the output to read (`sink.rs`) and restarts the reader on a change.
    /// Started by the monitor's thread once the first look is done.
    watch: Arc<std::sync::Mutex<Option<JoinHandle<()>>>>,
    /// The monitor's thread is still taking its first look at the sound server.
    starting: Arc<AtomicBool>,
    /// What came of the first open, sent once (see
    /// [`MeetingCapture::take_first_open`]).
    first: Option<flume::Receiver<Result<(), HealthIssue>>>,
    /// The default output and the one followed, as the watch last saw them.
    outputs: Arc<std::sync::Mutex<Option<String>>>,
    mirror: MirrorSlot,
    dropped: Arc<AtomicU64>,
    callbacks: Arc<AtomicU64>,
    frames: Arc<AtomicU64>,
    restarts: Arc<AtomicU64>,
}

#[cfg(target_os = "linux")]
const MONITOR_RATE: u32 = 48_000;

/// Held through a meeting's first look at the sound server (Linux).
#[cfg(target_os = "linux")]
static FIRST_LOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "linux")]
mod mirror;
#[cfg(any(target_os = "linux", test))]
mod reader_free;
#[cfg(any(target_os = "linux", test))]
mod sink;

/// The capture of the output without Cap's own sounds (PipeWire), while it
/// delivers. `None`: the output's monitor is read.
#[cfg(target_os = "linux")]
type MirrorSlot = Arc<std::sync::Mutex<Option<mirror::Mirror>>>;

/// The output a meeting's computer audio is read from: `None` is the default.
#[cfg(target_os = "linux")]
type SinkTarget = Arc<std::sync::Mutex<Option<String>>>;

#[cfg(target_os = "linux")]
const SINK_CHECK_EVERY: Duration = Duration::from_secs(2);

/// What `program` printed and how it exited, however long it takes, or
/// `None` when it could not run or `stop` came first (it is ended then), so
/// a sound server that hangs never holds a stopped meeting's threads.
#[cfg(target_os = "linux")]
fn ask_sound_server(
    program: &str,
    args: &[&str],
    stop: &AtomicBool,
) -> Option<(std::process::ExitStatus, Vec<u8>)> {
    use std::io::Read;
    let mut child = std::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Read off this thread, so a long answer never fills the pipe while
    // `stop` is watched.
    let (tx, rx) = flume::bounded(1);
    if let Some(mut stdout) = child.stdout.take() {
        let _ = std::thread::Builder::new()
            .name("cap-meeting-sound-server".into())
            .spawn(move || {
                let mut out = Vec::new();
                let _ = stdout.read_to_end(&mut out);
                let _ = tx.send(out);
            });
    }
    let answer = loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(out) => break Some(out),
            Err(flume::RecvTimeoutError::Timeout) if !stop.load(Ordering::Acquire) => {}
            Err(_) => break None,
        }
    };
    if let Some(out) = answer {
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Some((status, out)),
                Ok(None) if !stop.load(Ordering::Acquire) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => break,
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

#[cfg(target_os = "linux")]
fn pactl(args: &[&str], stop: &AtomicBool) -> String {
    ask_sound_server("pactl", args, stop)
        .map(|(_, out)| String::from_utf8_lossy(&out).into_owned())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
/// One look at the sound server: the output to read (`None`: the default),
/// whether the reader `reader` (a `parec` pid) sits on that output's
/// monitor (`None` when pactl does not say), the default output, and
/// whether a screen reader's speech stream exists.
fn look_at_outputs(
    reader: Option<u32>,
    stop: &AtomicBool,
) -> (Option<String>, Option<bool>, Option<String>, bool) {
    let default = sink::parse_default_sink(&pactl(&["info"], stop));
    let recording = sink::parse_streams(&pactl(&["list", "source-outputs"], stop), "Source");
    let playing = sink::parse_streams(&pactl(&["list", "sink-inputs"], stop), "Sink");
    // A screen reader's speech stream, and a screen reader running: the
    // process scan only happens when such a stream exists.
    let reading_aloud = playing
        .iter()
        .any(|stream| reader_free::is_reader_stream(&stream.app))
        && reader_free::screen_reader_running();
    let target = sink::choose(
        &sink::parse_sinks(&pactl(&["list", "short", "sinks"], stop)),
        default.as_deref(),
        &playing,
        &recording,
        std::process::id(),
    );
    let placed = reader
        .zip(target.clone().or(default.clone()))
        .and_then(|(pid, output)| {
            let sources = sink::parse_sinks(&pactl(&["list", "short", "sources"], stop));
            sink::reader_on_monitor(&sources, &recording, pid, &output)
        });
    (target, placed, default, reading_aloud)
}

#[cfg(target_os = "linux")]
fn spawn_monitor_reader(
    sink: Option<&str>,
    stop: &AtomicBool,
) -> std::io::Result<std::process::Child> {
    let default = match sink {
        Some(_) => None,
        None => sink::parse_default_sink(&pactl(&["info"], stop)),
    };
    let device = format!(
        "--device={}",
        sink::monitor_device(sink, default.as_deref())
    );
    std::process::Command::new("parec")
        .args([
            device.as_str(),
            "--raw",
            "--format=float32le",
            "--rate=48000",
            "--channels=1",
            "--latency-msec=20",
            "--client-name=Cap",
            "--stream-name=Cap meeting audio",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
}

/// Whether [`output_identity`] has to ask the audio system (Windows), which
/// can take a while while devices change: then it runs off the UI thread.
pub const OUTPUT_IDENTITY_ASKS: bool = cfg!(windows);

/// Which outputs the computer plays through, as a value to compare between
/// looks: a change means the speakers may have given way to a headset.
/// `seen` is [`MeetingCapture::outputs_seen`]. `None` when nothing says.
pub fn output_identity(seen: Option<String>) -> Option<String> {
    #[cfg(windows)]
    {
        use cpal::traits::{DeviceTrait, HostTrait};
        let default = cpal::default_host()
            .default_output_device()
            .and_then(|device| device.name().ok());
        match seen {
            Some(followed) => Some(format!("{} > {followed}", default.unwrap_or_default())),
            None => default,
        }
    }
    #[cfg(not(windows))]
    {
        seen
    }
}

/// Whether this Linux session can give Cap what the speakers play.
#[cfg(target_os = "linux")]
pub fn system_audio_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        std::process::Command::new("parec")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

#[cfg(target_os = "linux")]
impl SystemPlatform {
    fn start() -> Result<(Self, flume::Receiver<SystemChunk>), HealthIssue> {
        if !system_audio_available() {
            return Err(HealthIssue::TapUnsupported);
        }
        let (tx, rx) = flume::bounded::<SystemChunk>(SOURCE_CHANNEL);
        let counters = MonitorCounters::default();
        let stop = Arc::new(AtomicBool::new(false));
        let child = Arc::new(std::sync::Mutex::new(None));
        let target: SinkTarget = Arc::new(std::sync::Mutex::new(None));
        let outputs = Arc::new(std::sync::Mutex::new(None));
        let watch = Arc::new(std::sync::Mutex::new(None));
        let mirror: MirrorSlot = Arc::new(std::sync::Mutex::new(None));
        let starting = Arc::new(AtomicBool::new(true));
        let (first_tx, first) = flume::bounded(1);
        // The first look at the sound server can take seconds (pactl, and a
        // reader-free capture when a screen reader speaks), so it runs on the
        // monitor's thread, not on the one starting the meeting (the app's).
        // Nothing is read before it has chosen.
        let thread = std::thread::Builder::new()
            .name("cap-meeting-monitor".into())
            .spawn({
                let (stop, child, counters, target) = (
                    stop.clone(),
                    child.clone(),
                    counters.clone(),
                    target.clone(),
                );
                let (outputs, watch, starting, mirror) = (
                    outputs.clone(),
                    watch.clone(),
                    starting.clone(),
                    mirror.clone(),
                );
                move || {
                    // One first look at a time: a stopped meeting's undoes
                    // its reader-free capture before the next one's looks,
                    // so the two never overlap.
                    let look = FIRST_LOOK.lock().unwrap_or_else(|e| e.into_inner());
                    let reader = open_first(
                        &stop, &child, &target, &tx, &counters, &first_tx, &mirror, &watch,
                    );
                    drop(first_tx);
                    // Under the watch's lock, so Drop sees either a first
                    // look still running or the watch it has to wait for.
                    let Ok(mut slot) = watch.lock() else { return };
                    starting.store(false, Ordering::Release);
                    if stop.load(Ordering::Acquire) {
                        drop(slot);
                        drop(reader);
                        drop(look);
                        return;
                    }
                    drop(look);
                    let monitor = std::thread::current();
                    *slot = std::thread::Builder::new()
                        .name("cap-meeting-sink-watch".into())
                        .spawn({
                            let (stop, child, target, mirror) =
                                (stop.clone(), child.clone(), target.clone(), mirror.clone());
                            move || {
                                watch_sink(
                                    &stop, &child, &target, &outputs, &monitor, &mirror, reader,
                                )
                            }
                        })
                        .ok();
                    drop(slot);
                    run_monitor(&stop, &child, &tx, &counters, &target, &mirror)
                }
            })
            .map_err(|e| HealthIssue::Failed(e.to_string()))?;
        Ok((
            Self {
                stop,
                child,
                thread: Some(thread),
                watch,
                starting,
                first: Some(first),
                outputs,
                mirror,
                dropped: counters.dropped,
                callbacks: counters.callbacks,
                frames: counters.frames,
                restarts: counters.restarts,
            },
            rx,
        ))
    }

    fn counters(&self) -> Option<TapCounters> {
        Some(TapCounters {
            callbacks: self.callbacks.load(Ordering::Relaxed),
            frames: self.frames.load(Ordering::Relaxed),
            dropped: self.dropped.load(Ordering::Relaxed),
            restarts: self.restarts.load(Ordering::Relaxed),
            ..TapCounters::default()
        })
    }

    /// Ends the reader; the monitor loop opens a new one a second later.
    /// The capture without Cap's sounds gives way to the monitor reader at
    /// once.
    fn restart(&self) {
        if let Ok(slot) = self.mirror.lock()
            && let Some(mirror) = slot.as_ref()
        {
            mirror.give_up();
            return;
        }
        if let Ok(mut slot) = self.child.lock()
            && let Some(child) = slot.as_mut()
        {
            let _ = child.kill();
        }
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
struct MonitorCounters {
    dropped: Arc<AtomicU64>,
    /// The monitor reader's deliveries.
    callbacks: Arc<AtomicU64>,
    frames: Arc<AtomicU64>,
    restarts: Arc<AtomicU64>,
    /// The reader-free capture's deliveries.
    reader_free: Arc<AtomicU64>,
}

/// The meeting's first reading of computer audio. PipeWire: Cap's capture
/// without its own sounds (and without a screen reader's speech while one
/// speaks), as macOS reads it. Where that cannot run, as before: a screen
/// reader already speaking (PipeWire) gets Cap's reader-free capture first,
/// so its speech never reaches the meeting even for a moment; otherwise the
/// default output's monitor. The watch looks again at once. What came of it
/// goes to `first`; a reader that cannot open is also told, and the monitor
/// loop keeps trying.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
fn open_first(
    stop: &AtomicBool,
    child: &std::sync::Mutex<Option<std::process::Child>>,
    target: &SinkTarget,
    tx: &flume::Sender<SystemChunk>,
    counters: &MonitorCounters,
    first: &flume::Sender<Result<(), HealthIssue>>,
    mirror: &MirrorSlot,
    watch: &Arc<std::sync::Mutex<Option<JoinHandle<()>>>>,
) -> ReaderState {
    let info = pactl(&["info"], stop);
    let pipewire = reader_free::on_pipewire(&info);
    let reading_aloud = pipewire
        && sink::parse_streams(&pactl(&["list", "sink-inputs"], stop), "Sink")
            .iter()
            .any(|stream| reader_free::is_reader_stream(&stream.app))
        && reader_free::screen_reader_running();
    if pipewire
        && !stop.load(Ordering::Acquire)
        && let Some(default) = sink::parse_default_sink(&info)
    {
        let monitor = std::thread::current();
        let watch = watch.clone();
        match mirror::Mirror::start(
            &default,
            reading_aloud,
            mirror_sink(tx, counters),
            // The monitor loop opens the output's monitor at once.
            move || monitor.unpark(),
            // The output went away: the watch looks for the next at once.
            move || {
                if let Ok(slot) = watch.lock()
                    && let Some(watch) = slot.as_ref()
                {
                    watch.thread().unpark();
                }
            },
        ) {
            Ok(made) => {
                tracing::info!("computer audio is read without Cap's own sounds");
                // Checked under the lock Drop takes, so a capture started
                // while stopping is never left behind.
                if let Ok(mut slot) = mirror.lock() {
                    if stop.load(Ordering::Acquire) {
                        drop(slot);
                        drop(made);
                    } else {
                        *slot = Some(made);
                        let _ = first.try_send(Ok(()));
                    }
                }
                return ReaderState {
                    pipewire,
                    free: None,
                    told: false,
                    skipping: reading_aloud,
                    tx: tx.clone(),
                    counters: counters.clone(),
                };
            }
            Err(error) => {
                tracing::info!(%error, "computer audio is read from the output's monitor; Cap's own sounds stay in it");
            }
        }
    }
    let mut free = None;
    let mut told = false;
    if reading_aloud && let Some(default) = sink::parse_default_sink(&info) {
        match reader_free::ReaderFree::start(&default, reader_free_sink(tx, counters), stop) {
            Ok(made) => {
                tracing::info!(
                    "a screen reader is speaking; its speech is left out of computer audio"
                );
                made.go_live();
                free = Some(made);
            }
            Err(error) => {
                tracing::warn!(%error, "could not leave the screen reader's speech out of computer audio; recording as before");
                told = true;
            }
        }
    }
    if free.is_some() {
        let _ = first.try_send(Ok(()));
        if let Ok(mut current) = target.lock() {
            *current = Some(reader_free::NODE.to_string());
        }
    } else if !stop.load(Ordering::Acquire) {
        match spawn_monitor_reader(None, stop) {
            Ok(mut reader) => {
                // Checked under the lock Drop takes, so a reader started while
                // stopping is never left behind.
                if let Ok(mut slot) = child.lock() {
                    if stop.load(Ordering::Acquire) {
                        let _ = reader.kill();
                        let _ = reader.wait();
                    } else {
                        *slot = Some(reader);
                        let _ = first.try_send(Ok(()));
                    }
                }
            }
            Err(e) => {
                let issue = HealthIssue::Failed(format!("Computer audio capture failed: {e}"));
                let _ = tx.try_send(SystemChunk::Unavailable(issue.clone()));
                let _ = first.try_send(Err(issue));
            }
        }
    }
    ReaderState {
        pipewire,
        free,
        told,
        skipping: false,
        tx: tx.clone(),
        counters: counters.clone(),
    }
}

/// Where Cap's capture without its own sounds delivers: the meeting's
/// channel, counted as the monitor reader's deliveries, since it reads in
/// the reader's place.
#[cfg(target_os = "linux")]
fn mirror_sink(
    tx: &flume::Sender<SystemChunk>,
    counters: &MonitorCounters,
) -> impl FnMut(&[f32]) + Send + 'static {
    let (tx, counters) = (tx.clone(), counters.clone());
    move |samples| {
        counters.callbacks.fetch_add(1, Ordering::Relaxed);
        counters
            .frames
            .fetch_add(samples.len() as u64, Ordering::Relaxed);
        let message = SystemChunk::Samples {
            samples: samples.to_vec(),
            sample_rate: MONITOR_RATE,
            synthetic: false,
            received: Instant::now(),
        };
        if tx.try_send(message).is_err() {
            counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Where Cap's reader-free capture delivers: the meeting's channel, as the
/// monitor reader does.
#[cfg(target_os = "linux")]
fn reader_free_sink(
    tx: &flume::Sender<SystemChunk>,
    counters: &MonitorCounters,
) -> impl FnMut(&[f32]) + Send + 'static {
    let (tx, counters) = (tx.clone(), counters.clone());
    move |samples| {
        counters.reader_free.fetch_add(1, Ordering::Relaxed);
        counters
            .frames
            .fetch_add(samples.len() as u64, Ordering::Relaxed);
        let message = SystemChunk::Samples {
            samples: samples.to_vec(),
            sample_rate: MONITOR_RATE,
            synthetic: false,
            received: Instant::now(),
        };
        if tx.try_send(message).is_err() {
            counters.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// What the meeting's start learned about a screen reader (Linux).
#[cfg(target_os = "linux")]
struct ReaderState {
    /// The sound server is PipeWire's.
    pipewire: bool,
    /// The reader-free capture, when a reader was speaking at the start.
    free: Option<reader_free::ReaderFree>,
    /// A refusal was already logged.
    told: bool,
    /// Cap's capture without its own sounds also leaves the screen reader
    /// out.
    skipping: bool,
    /// The meeting's channel and counters, for a reader-free capture made
    /// later.
    tx: flume::Sender<SystemChunk>,
    counters: MonitorCounters,
}

/// Every couple of seconds: when the call moved to another output (or
/// started on one), the reader is ended so the monitor loop opens that one.
#[cfg(target_os = "linux")]
fn watch_sink(
    stop: &AtomicBool,
    child: &std::sync::Mutex<Option<std::process::Child>>,
    target: &SinkTarget,
    outputs: &std::sync::Mutex<Option<String>>,
    monitor: &std::thread::Thread,
    mirror: &MirrorSlot,
    reader: ReaderState,
) {
    let ReaderState {
        pipewire,
        mut free,
        mut told,
        mut skipping,
        tx,
        counters,
    } = reader;
    let mut followed: Option<String> = None;
    // While a screen reader speaks (PipeWire only), the meeting reads a sink
    // that has everything but the reader's speech. Built before the monitor
    // moves to it, so a failure leaves today's reading untouched. A refusal
    // is logged once per meeting.
    let mut refused: Option<Instant> = told.then(Instant::now);
    let mut told_pulse = false;
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        // Our capture stream died with the sound server: the monitor reader
        // takes over again, and a new capture is tried after the usual wait.
        if free.as_ref().is_some_and(|free| free.failed()) {
            tracing::warn!("the reader-free capture stopped; computer audio is read as before");
            free = None;
            refused = Some(Instant::now());
        }
        let reader = child
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|c| c.id()));
        let (next, placed, default, reading_aloud) = look_at_outputs(reader, stop);
        // A look cut short by the meeting's stop says nothing.
        if stop.load(Ordering::Acquire) {
            return;
        }
        let reading = next.clone().or(default.clone());
        // Cap's capture without its own sounds follows the output itself
        // (and the screen reader); the monitor reader's steps below are for
        // when it is not running.
        if let Ok(slot) = mirror.lock()
            && let Some(mirror) = slot.as_ref().filter(|mirror| !mirror.failed())
        {
            if let Some(output) = reading.as_deref()
                && followed.as_deref() != Some(output)
            {
                if followed.is_some() {
                    tracing::info!(
                        to = output,
                        "the meeting's computer audio follows the call to another output"
                    );
                }
                mirror.follow(output);
                followed = Some(output.to_string());
            }
            if reading_aloud != skipping {
                tracing::info!(
                    reading_aloud,
                    "the screen reader's speech is left out of computer audio while it speaks"
                );
                mirror.skip_readers(reading_aloud);
                skipping = reading_aloud;
            }
            drop(slot);
            if let Ok(mut seen) = outputs.lock() {
                *seen = default.map(|default| match &next {
                    Some(followed) => format!("{default} > {followed}"),
                    None => default,
                });
            }
            // A monitor reader taking over opens the output followed now.
            if let Ok(mut current) = target.lock() {
                *current = next;
            }
            std::thread::park_timeout(SINK_CHECK_EVERY);
            continue;
        }
        if reading_aloud && !pipewire && !told_pulse {
            told_pulse = true;
            tracing::info!(
                "a screen reader is speaking; on PulseAudio its speech stays in computer audio"
            );
        }
        if reading_aloud && pipewire {
            match (&free, reading.as_deref()) {
                (Some(free), Some(output)) => free.follow(output),
                (None, Some(output))
                    if refused.is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) =>
                {
                    match reader_free::ReaderFree::start(
                        output,
                        reader_free_sink(&tx, &counters),
                        stop,
                    ) {
                        Ok(made) => {
                            tracing::info!(
                                "a screen reader is speaking; its speech is left out of computer audio"
                            );
                            free = Some(made);
                        }
                        Err(error) => {
                            if told {
                                tracing::debug!(%error, "the reader-free sink was refused again");
                            } else {
                                tracing::warn!(%error, "could not leave the screen reader's speech out of computer audio; recording as before");
                                told = true;
                            }
                            refused = Some(Instant::now());
                        }
                    }
                }
                _ => {}
            }
        }
        let leaving = !reading_aloud && free.is_some();
        let reader_free_now = reading_aloud && free.is_some();
        // The reader sits on our sink's monitor then, not the output's.
        let placed = if reader_free_now { None } else { placed };
        let next = if reader_free_now {
            Some(reader_free::NODE.to_string())
        } else {
            next
        };
        if let Ok(mut seen) = outputs.lock() {
            *seen = default.map(|default| match &next {
                Some(followed) => format!("{default} > {followed}"),
                None => default,
            });
        }
        let Ok(mut current) = target.lock() else {
            return;
        };
        if *current != next {
            if next.as_deref() == Some(reader_free::NODE) {
                tracing::info!(from = ?*current, "the meeting's computer audio moves to the reader-free capture");
            } else if leaving {
                tracing::info!(to = ?next, "the screen reader's stream ended; computer audio is read as before");
            } else {
                tracing::info!(from = ?*current, to = ?next, "the meeting's computer audio follows the call to another output");
            }
            *current = next;
        } else if placed == Some(false) {
            // PulseAudio moves a recording off a monitor when the default
            // input changes (a headset's microphone gone and back).
            tracing::warn!(
                "meeting computer audio was moved off the output's monitor; reopening it"
            );
        } else {
            drop(current);
            std::thread::park_timeout(SINK_CHECK_EVERY);
            continue;
        }
        drop(current);
        if let Ok(mut slot) = child.lock()
            && let Some(child) = slot.as_mut()
        {
            let _ = child.kill();
        }
        // Our capture takes over as the monitor reader stops.
        if reader_free_now && let Some(free) = &free {
            free.go_live();
        }
        // The monitor loop opens the new output now, not a second later.
        monitor.unpark();
        if leaving {
            // Our capture goes once the monitor reader delivers again (or
            // after a second).
            let delivered = counters.callbacks.load(Ordering::Relaxed);
            let waited = Instant::now();
            loop {
                if counters.callbacks.load(Ordering::Relaxed) != delivered
                    || waited.elapsed() >= Duration::from_secs(1)
                {
                    break;
                }
                std::thread::park_timeout(Duration::from_millis(10));
            }
            free = None;
        }
        std::thread::park_timeout(SINK_CHECK_EVERY);
    }
}

/// Reads the monitor until stopped; a stream that ends on its own is opened
/// again a second later.
#[cfg(target_os = "linux")]
fn run_monitor(
    stop: &AtomicBool,
    child: &std::sync::Mutex<Option<std::process::Child>>,
    tx: &flume::Sender<SystemChunk>,
    counters: &MonitorCounters,
    target: &SinkTarget,
    mirror: &MirrorSlot,
) {
    use std::io::Read;
    const READ: usize = (MONITOR_RATE as usize / 50) * 4;
    let mut bytes = vec![0u8; READ];
    for _ in 0.. {
        if stop.load(Ordering::Acquire) {
            return;
        }
        // Cap's capture without its own sounds delivers meanwhile. When it
        // stops (it wakes this thread), the output's monitor is opened at
        // once, as at the start.
        let gave_way = match mirror.lock() {
            Ok(mut slot) => match slot.as_ref() {
                Some(made) if made.failed() => slot.take(),
                Some(_) => {
                    drop(slot);
                    std::thread::park_timeout(Duration::from_secs(1));
                    continue;
                }
                None => None,
            },
            Err(_) => None,
        };
        if let Some(gone) = gave_way {
            drop(gone);
            let sink = target.lock().ok().and_then(|t| t.clone());
            if !open_monitor_reader(sink.as_deref(), stop, child, counters) {
                return;
            }
        }
        let stdout = child
            .lock()
            .ok()
            .and_then(|mut c| c.as_mut().and_then(|c| c.stdout.take()));
        if let Some(mut stdout) = stdout {
            while stdout.read_exact(&mut bytes).is_ok() {
                counters.callbacks.fetch_add(1, Ordering::Relaxed);
                let samples: Vec<f32> = bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                counters
                    .frames
                    .fetch_add(samples.len() as u64, Ordering::Relaxed);
                let message = SystemChunk::Samples {
                    samples,
                    sample_rate: MONITOR_RATE,
                    synthetic: false,
                    received: Instant::now(),
                };
                if tx.try_send(message).is_err() {
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        if let Ok(mut slot) = child.lock()
            && let Some(mut old) = slot.take()
        {
            let _ = old.kill();
            let _ = old.wait();
        }
        if stop.load(Ordering::Acquire) {
            return;
        }
        std::thread::park_timeout(Duration::from_secs(1));
        if stop.load(Ordering::Acquire) {
            return;
        }
        let sink = target.lock().ok().and_then(|t| t.clone());
        if sink.as_deref() == Some(reader_free::NODE) {
            // Cap's reader-free capture delivers meanwhile.
            continue;
        }
        if !open_monitor_reader(sink.as_deref(), stop, child, counters) {
            return;
        }
    }
}

/// Opens a monitor reader on `sink` (`None`: the default output) in
/// `child`. `false` when the meeting stopped meanwhile.
#[cfg(target_os = "linux")]
fn open_monitor_reader(
    sink: Option<&str>,
    stop: &AtomicBool,
    child: &std::sync::Mutex<Option<std::process::Child>>,
    counters: &MonitorCounters,
) -> bool {
    match spawn_monitor_reader(sink, stop) {
        Ok(mut next) => {
            counters.restarts.fetch_add(1, Ordering::Relaxed);
            // Checked under the lock Drop takes, so a reader started while
            // stopping is never left behind.
            let Ok(mut slot) = child.lock() else {
                return false;
            };
            if stop.load(Ordering::Acquire) {
                let _ = next.kill();
                let _ = next.wait();
                return false;
            }
            *slot = Some(next);
        }
        Err(error) => tracing::warn!(%error, "meeting monitor restart failed"),
    }
    true
}

#[cfg(target_os = "linux")]
impl Drop for SystemPlatform {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Killing the reader ends its stdout, which ends the read loop.
        if let Ok(mut slot) = self.child.lock()
            && let Some(mut child) = slot.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Cap's capture without its own sounds goes, and its links with it.
        let made = self.mirror.lock().ok().and_then(|mut slot| slot.take());
        drop(made);
        // A first look still running is not waited for: the sound server may
        // not answer for a long time, and this runs on the app's thread. It
        // sees `stop` and leaves nothing behind, and FIRST_LOOK keeps the next
        // meeting's from starting before it has.
        let watch = match self.watch.lock() {
            Ok(mut slot) if !self.starting.load(Ordering::Acquire) => slot.take(),
            _ => return,
        };
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
        if let Some(watch) = watch {
            watch.thread().unpark();
            let _ = watch.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_loopback_silent_while_its_audio_plays_falls_back() {
        // Opened at 1 s; what it reads is heard at two looks; it delivers
        // nothing that is not silence: at 9 s, not before, it falls back.
        let mut net = SilenceNet::default();
        assert!(!net.observe(1_000, 1_000, 10));
        assert!(!net.observe(3_000, 1_000, 11));
        assert!(!net.observe(5_000, 1_000, 12));
        assert!(!net.observe(8_999, 1_000, 12));
        assert!(net.observe(9_000, 1_000, 12));
        // The same silence while nothing it reads is heard (a quiet
        // meeting): never.
        let mut quiet = SilenceNet::default();
        for at in (1_000..120_000).step_by(2_000) {
            assert!(!quiet.observe(at, 1_000, 10));
        }
        // Heard once only: not enough.
        let mut once = SilenceNet::default();
        assert!(!once.observe(1_000, 1_000, 10));
        assert!(!once.observe(20_000, 1_000, 11));
        // Sound delivered meanwhile starts the count again.
        let mut working = SilenceNet::default();
        assert!(!working.observe(1_000, 1_000, 10));
        assert!(!working.observe(7_000, 6_500, 13));
        assert!(!working.observe(14_000, 6_500, 14));
        assert!(working.observe(14_500, 6_500, 15));
    }

    #[test]
    fn the_call_output_watch_never_runs_in_a_remote_session() {
        // A console session: it runs.
        assert!(watch_allowed(false, false));
        // A remote session from the start: never started.
        assert!(!watch_allowed(true, false));
        // Console, then a remote session mid-meeting: stopped...
        assert!(!watch_allowed(true, false));
        // ...and back on the console it stays stopped for that meeting, so
        // the meeting reads only the default output from the flip on.
        assert!(!watch_allowed(false, true));
        assert!(plain_only(false, false, false));
    }

    #[test]
    fn a_refused_process_loopback_is_tried_again_soon_once_then_after_the_long_wait() {
        assert_eq!(refusal_wait(1), Duration::from_secs(2));
        assert_eq!(refusal_wait(2), Duration::from_secs(30));
        assert_eq!(refusal_wait(9), Duration::from_secs(30));
        // A count of 0 cannot happen (the first refusal is 1); it waits the
        // short time too.
        assert_eq!(refusal_wait(0), Duration::from_secs(2));
    }

    #[test]
    fn a_remote_session_no_watch_or_a_silent_loopback_reads_only_the_default_output() {
        // (remote, the call output watch runs, gone silent)
        assert!(!plain_only(false, true, false));
        assert!(plain_only(true, true, false));
        assert!(plain_only(false, false, false));
        assert!(plain_only(false, true, true));
        assert!(plain_only(true, false, true));
    }

    fn shared(
        segments: flume::Sender<SegmentJob>,
        missed: flume::Sender<super::super::engine::Missed>,
    ) -> Shared {
        Shared {
            origin: Timestamps::now(),
            audio_dir: None,
            suffix: String::new(),
            offset: 0,
            live_partials: false,
            segments,
            partials: flume::bounded(1).0,
            missed,
            engine_busy: Arc::new(AtomicBool::new(false)),
            events: flume::unbounded().0,
            mic_zeros: Arc::default(),
            mic_signal: Arc::default(),
        }
    }

    /// Quiet noise, then loud noise: speech the segmenter keeps open.
    fn open_speech() -> Vec<f32> {
        let mut seed = 0x2545_f491_u32;
        (0..RATE as usize * 3)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                noise * if i < RATE as usize { 0.002 } else { 0.5 }
            })
            .collect()
    }

    #[test]
    fn d_an_open_that_is_held_never_holds_the_caller_and_is_kept_when_it_finishes_late() {
        let mut opener = Opener::new(Duration::from_millis(500), Duration::from_secs(60), 3);
        assert_eq!(opener.open(|| 1), Opened::Done(1));
        let (release, held) = flume::bounded::<()>(1);
        let asked = Instant::now();
        assert_eq!(
            opener.open(move || {
                let _ = held.recv();
                2
            }),
            Opened::TimedOut
        );
        assert!(
            asked.elapsed() < Duration::from_secs(2),
            "{:?}",
            asked.elapsed()
        );
        // Still held: nothing new starts.
        let ran = Arc::new(AtomicBool::new(false));
        let flag = ran.clone();
        assert_eq!(
            opener.open(move || {
                flag.store(true, Ordering::SeqCst);
                3
            }),
            Opened::Busy
        );
        release.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let late = loop {
            match opener.open(|| 4) {
                Opened::Busy if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => break other,
            }
        };
        assert_eq!(
            late,
            Opened::Done(2),
            "the late open is returned, not a new one"
        );
        assert!(!ran.load(Ordering::SeqCst));
        assert_eq!(opener.open(|| 5), Opened::Done(5));
    }

    #[test]
    fn d_an_open_held_past_its_time_lets_a_fresh_one_start() {
        let mut opener = Opener::new(Duration::from_millis(50), Duration::from_millis(300), 3);
        let (release, held) = flume::unbounded::<()>();
        let first = held.clone();
        assert_eq!(
            opener.open(move || {
                let _ = first.recv();
                1
            }),
            Opened::TimedOut
        );
        // Held, but not yet for long: nothing new starts.
        assert_eq!(opener.open(|| 2), Opened::Busy);
        std::thread::sleep(Duration::from_millis(350));
        // Held past its time: a fresh open starts, and its answer is used.
        let until = Instant::now() + Duration::from_secs(5);
        let fresh = loop {
            match opener.open(|| 3) {
                Opened::TimedOut | Opened::Busy if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                other => break other,
            }
        };
        assert_eq!(fresh, Opened::Done(3));
        drop(release);
        assert!(
            OPEN_HELD <= Duration::from_secs(10),
            "a held open is tried afresh within 10 s"
        );
    }

    #[test]
    fn d_opens_that_never_return_cost_a_few_threads_not_one_per_retry() {
        let mut opener = Opener::new(Duration::from_millis(500), Duration::ZERO, 2);
        let (release, held) = flume::unbounded::<()>();
        let (mut timed_out, mut busy) = (0, 0);
        for _ in 0..6 {
            let held = held.clone();
            match opener.open(move || {
                let _ = held.recv();
                0
            }) {
                Opened::TimedOut => timed_out += 1,
                Opened::Busy => busy += 1,
                Opened::Done(_) => panic!("these opens never return"),
            }
        }
        assert_eq!((timed_out, busy), (2, 4), "at most two held at once");
        assert_eq!(opener.running.load(Ordering::SeqCst), 2);
        drop(release);
        let until = Instant::now() + Duration::from_secs(5);
        while opener.running.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(opener.running.load(Ordering::SeqCst), 0);
        assert_eq!(
            opener.open(|| 7),
            Opened::Done(0),
            "the last one held, finished late"
        );
        assert_eq!(opener.open(|| 7), Opened::Done(7));
    }

    #[test]
    fn d_computer_audio_that_cannot_open_yet_is_told_until_audio_arrives() {
        for issue in [
            HealthIssue::DeviceNotOpening,
            HealthIssue::Failed("Computer audio capture failed: x".into()),
        ] {
            let (events_tx, events) = flume::unbounded();
            let mut shared = shared(flume::unbounded().0, flume::unbounded().0);
            shared.events = events_tx;
            let mut worker =
                SourceWorker::new(Source::System, shared, Arc::new(SourceCounters::default()));
            worker.on_system(SystemChunk::Unavailable(issue.clone()));
            // Long past the stall time: still the issue told, not "no callbacks".
            if let Some(earlier) = Instant::now().checked_sub(Duration::from_secs(60)) {
                worker.started = earlier;
            }
            worker.check_health();
            assert_eq!(worker.health, SourceHealth::Error(issue.clone()));
            worker.on_system(SystemChunk::Samples {
                samples: vec![0.1; 4_800],
                sample_rate: 48_000,
                synthetic: false,
                received: Instant::now(),
            });
            worker.check_health();
            assert_eq!(worker.health, SourceHealth::Ok, "{issue:?}");
            let told: Vec<_> = events
                .try_iter()
                .filter_map(|event| match event {
                    CaptureEvent::Health { health, .. } => Some(health),
                    _ => None,
                })
                .collect();
            assert_eq!(told.first(), Some(&SourceHealth::Error(issue)));
            assert_eq!(told.last(), Some(&SourceHealth::Ok));
        }
    }

    #[test]
    fn d_a_held_call_output_is_told_while_the_default_output_delivers() {
        let (events_tx, events) = flume::unbounded();
        let mut shared = shared(flume::unbounded().0, flume::unbounded().0);
        shared.events = events_tx;
        let mut worker =
            SourceWorker::new(Source::System, shared, Arc::new(SourceCounters::default()));
        let samples = || SystemChunk::Samples {
            samples: vec![0.1; 4_800],
            sample_rate: 48_000,
            synthetic: false,
            received: Instant::now(),
        };
        worker.on_system(samples());
        worker.check_health();
        assert_eq!(worker.health, SourceHealth::Ok);
        worker.on_system(SystemChunk::CallOutputHeld(true));
        worker.on_system(samples());
        worker.check_health();
        assert_eq!(
            worker.health,
            SourceHealth::Error(HealthIssue::DeviceNotOpening),
            "audio from the default output does not clear it"
        );
        worker.on_system(SystemChunk::CallOutputHeld(false));
        worker.on_system(samples());
        worker.check_health();
        assert_eq!(worker.health, SourceHealth::Ok);
        drop(events);
    }

    /// A mic worker whose input last sent anything but zeros `ago` before
    /// `samples` (mono, 48 kHz) arrive, judged once they have.
    fn mic_after(worker: &mut SourceWorker, samples: &[f32], ago: Duration) -> SourceHealth {
        if let Some(earlier) = Instant::now().checked_sub(ago) {
            worker.last_nonzero = earlier;
        }
        worker.mono = samples.to_vec();
        worker.ingest(48_000, 0.0, samples.len());
        worker.check_health();
        worker.health.clone()
    }

    fn mic_worker(zeros_mean_cut: Option<bool>) -> SourceWorker {
        let shared = shared(flume::unbounded().0, flume::unbounded().0);
        if let Some(cut) = zeros_mean_cut {
            shared.mic_zeros.set(cut);
        }
        let mut worker =
            SourceWorker::new(Source::Mic, shared, Arc::new(SourceCounters::default()));
        // The first audio: the worker takes the input's kind, and its count
        // starts.
        mic_after(&mut worker, &[0.0; 480], Duration::ZERO);
        worker
    }

    #[test]
    fn a_cut_off_input_is_silent_after_three_seconds_of_exact_zeros() {
        let zeros = vec![0.0; 4_800];
        let mut worker = mic_worker(Some(true));
        assert_eq!(
            mic_after(&mut worker, &zeros, Duration::from_millis(2_900)),
            SourceHealth::Ok,
            "start-up zeros"
        );
        assert_eq!(
            mic_after(&mut worker, &zeros, ZEROS_AFTER),
            SourceHealth::Silent
        );
        assert_eq!(
            mic_after(&mut worker, &open_speech(), Duration::ZERO),
            SourceHealth::Ok,
            "sound clears it"
        );
        assert_eq!(
            mic_after(&mut worker, &zeros, ZEROS_AFTER),
            SourceHealth::Silent,
            "cut off again later on"
        );
    }

    #[test]
    fn a_quiet_room_is_never_exact_zeros() {
        // Far below the two-minute rule's sound level (1e-4), yet not zero.
        let mut seed = 0x9e37_79b9_u32;
        let room: Vec<f32> = (0..4_800)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 2e-5
            })
            .collect();
        let mut worker = mic_worker(Some(true));
        for _ in 0..3 {
            assert_eq!(
                mic_after(&mut worker, &room, Duration::from_secs(60)),
                SourceHealth::Ok
            );
        }
    }

    #[test]
    fn zeros_from_an_input_that_may_send_them_wait_for_the_two_minutes() {
        // A noise-gated virtual microphone before anyone speaks, Bluetooth
        // while it connects, or an input not told about yet.
        for told in [Some(false), None] {
            let mut worker = mic_worker(told);
            assert_eq!(
                mic_after(&mut worker, &[0.0; 4_800], Duration::from_secs(60)),
                SourceHealth::Ok,
                "{told:?}"
            );
        }
    }

    #[test]
    fn a_new_input_gets_its_own_three_seconds() {
        let zeros = vec![0.0; 4_800];
        let mut worker = mic_worker(Some(true));
        assert_eq!(
            mic_after(&mut worker, &zeros, ZEROS_AFTER),
            SourceHealth::Silent
        );
        worker.shared.mic_zeros.set(true);
        assert_eq!(
            mic_after(&mut worker, &zeros, ZEROS_AFTER),
            SourceHealth::Ok,
            "the count restarts with the new input"
        );
        worker.shared.mic_zeros.set(false);
        assert_eq!(
            mic_after(&mut worker, &zeros, ZEROS_AFTER),
            SourceHealth::Ok
        );
    }

    #[test]
    fn a_clock_jump_starts_a_new_file_instead_of_writing_the_silence() {
        let dir = tempfile::tempdir().unwrap();
        let (events_tx, events) = flume::unbounded();
        let mut shared = shared(flume::unbounded().0, flume::unbounded().0);
        shared.audio_dir = Some(dir.path().to_path_buf());
        shared.events = events_tx;
        let mut worker =
            SourceWorker::new(Source::System, shared, Arc::new(SourceCounters::default()));
        let second = RATE as usize;
        worker.out = vec![0.1; second];
        worker.place(0);
        worker.out = vec![0.1; second];
        worker.place(second as i64);
        // The clock comes back ten minutes later.
        let back = 2 * second as i64 + 600 * RATE as i64;
        worker.out = vec![0.1; second];
        worker.place(back);
        let summary = worker.finish();

        let parts: Vec<_> = events
            .try_iter()
            .filter_map(|e| match e {
                CaptureEvent::AudioPart {
                    path,
                    offset_samples,
                    ..
                } => Some((path, offset_samples)),
                _ => None,
            })
            .collect();
        assert_eq!(parts.len(), 1, "one new file after the jump");
        assert_eq!(parts[0].1, back as u64);
        let first = dir.path().join(audio_file_name(Source::System, ""));
        let first_ms = super::super::audio_file::probe_duration_ms(&first).unwrap();
        assert!(first_ms < 2_500, "the first file holds no padding: {first_ms} ms");
        let second_ms = super::super::audio_file::probe_duration_ms(&parts[0].0).unwrap();
        assert!(second_ms < 1_500, "{second_ms} ms");
        assert_eq!(summary.duration_ms, timeline::samples_to_ms(back as u64) + 1_000);
    }

    #[test]
    fn stop_with_a_full_queue_hands_the_last_segment_to_the_ledger_without_waiting() {
        let (segments, queued) = flume::bounded(1);
        segments
            .try_send(SegmentJob {
                source: Source::Mic,
                start_sample: 0,
                samples: vec![0.0; 16],
                speech_ms: 0,
            })
            .unwrap();
        let (missed_tx, missed) = flume::unbounded();
        let mut worker = SourceWorker::new(
            Source::Mic,
            shared(segments, missed_tx),
            Arc::new(SourceCounters::default()),
        );
        let closed = worker.segmenter.push(0, &open_speech());
        assert!(closed.is_empty(), "the speech should still be open");

        let started = Instant::now();
        let summary = worker.finish();

        assert!(
            started.elapsed() < Duration::from_millis(500),
            "finish waited {:?} for a full queue",
            started.elapsed()
        );
        let ledger: Vec<_> = missed.try_iter().collect();
        assert_eq!(ledger.len(), 1);
        assert!(ledger[0].len > 0);
        assert_eq!(summary.stats.dropped_segments, 1);
        assert_eq!(queued.len(), 1);
    }

    /// Runs `test` in its own process with only a sound server whose pactl
    /// takes `pactl_secs` to answer and a parec that reads nothing (its pid
    /// in `parec.pid`) on PATH, so the change reaches no other test. Returns
    /// what the child printed after `marker`.
    #[cfg(target_os = "linux")]
    fn with_slow_sound_server(test: &str, pactl_secs: u32, marker: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = bin.path().join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script(
            "pactl",
            &format!("#!/bin/sh\nexec /bin/sleep {pactl_secs}\n"),
        );
        script(
            "parec",
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo parec; exit 0; fi\necho $$ > {}\nexec /bin/sleep 30\n",
                bin.path().join("parec.pid").display()
            ),
        );
        let name = format!("meetings::capture::tests::{test}");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(SLOW_SOUND_SERVER_CHILD, bin.path())
            .env("PATH", bin.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let result = stdout
            .split(marker)
            .nth(1)
            .and_then(|rest| rest.lines().next())
            .unwrap_or_else(|| panic!("no result from the child: {stdout}"))
            .trim()
            .to_string();
        println!("{marker}{result}");
        result
    }

    #[cfg(target_os = "linux")]
    const SLOW_SOUND_SERVER_CHILD: &str = "CAP_GPUI_TEST_SLOW_SOUND_SERVER";

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_computer_audio_starts_without_waiting_on_the_sound_server() {
        if std::env::var_os(SLOW_SOUND_SERVER_CHILD).is_some() {
            let started = Instant::now();
            let result = SystemPlatform::start();
            println!(
                "SLOW_START ok={} ms={}",
                result.is_ok(),
                started.elapsed().as_millis()
            );
            return;
        }
        let result = with_slow_sound_server(
            "linux_computer_audio_starts_without_waiting_on_the_sound_server",
            2,
            "SLOW_START ",
        );
        assert!(result.starts_with("ok=true "), "{result}");
        let ms: u128 = result.rsplit("ms=").next().unwrap().parse().unwrap();
        assert!(
            ms < 1_000,
            "starting computer audio waited {ms} ms on a sound server that takes 2 s to answer"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_computer_audio_stopped_while_starting_leaves_nothing_running() {
        if let Some(dir) = std::env::var_os(SLOW_SOUND_SERVER_CHILD) {
            let threads = || {
                std::fs::read_dir("/proc/self/task")
                    .unwrap()
                    .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
                    .filter(|name| name.starts_with("cap-meeting"))
                    .count()
            };
            let pid_file = std::path::Path::new(&dir).join("parec.pid");
            // Stopped during the first look, then once its reader started.
            let mut seen = Vec::new();
            for late in [false, true] {
                let _ = std::fs::remove_file(&pid_file);
                let (mut platform, _chunks) = SystemPlatform::start().unwrap();
                let first = platform.first.take().unwrap();
                if late {
                    let opened = first.recv_timeout(Duration::from_secs(30));
                    assert_eq!(opened, Ok(Ok(())), "the reader never started");
                    let waited = Instant::now();
                    // The file exists before the reader has written its pid.
                    let written = || {
                        std::fs::read_to_string(&pid_file).is_ok_and(|pid| !pid.trim().is_empty())
                    };
                    while !written() && waited.elapsed() < Duration::from_secs(10) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                let dropped = Instant::now();
                drop(platform);
                // Not held by a first look still running (after it, the
                // watch is waited for as before).
                let quick = late || dropped.elapsed() < Duration::from_millis(500);
                // A first look still running ends on its own. A thread just
                // started carries its creator's name until it has named
                // itself, so none counted has to hold before it is none.
                let waited = Instant::now();
                let mut none_since: Option<Instant> = None;
                let left = loop {
                    let left = threads();
                    if left > 0 {
                        none_since = None;
                    } else if none_since.get_or_insert_with(Instant::now).elapsed()
                        >= Duration::from_millis(300)
                    {
                        break 0;
                    }
                    if waited.elapsed() >= Duration::from_secs(10) {
                        break left;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                };
                let pid = std::fs::read_to_string(&pid_file)
                    .ok()
                    .map(|pid| pid.trim().to_string());
                let alive = pid.as_ref().is_some_and(|pid| {
                    !pid.is_empty() && std::path::Path::new(&format!("/proc/{pid}")).exists()
                });
                seen.push(format!(
                    "reader={} alive={alive} threads={left} quick={quick}",
                    pid.is_some(),
                ));
            }
            println!("STOPPED {}", seen.join(" | "));
            return;
        }
        let result = with_slow_sound_server(
            "linux_computer_audio_stopped_while_starting_leaves_nothing_running",
            1,
            "STOPPED ",
        );
        assert_eq!(
            result,
            "reader=false alive=false threads=0 quick=true | reader=true alive=false threads=0 quick=true"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_computer_audio_that_cannot_open_is_the_first_open() {
        if let Some(dir) = std::env::var_os(SLOW_SOUND_SERVER_CHILD) {
            let (mut platform, _chunks) = SystemPlatform::start().unwrap();
            // Gone after the start checked it, before the first look opens it.
            std::fs::remove_file(std::path::Path::new(&dir).join("parec")).unwrap();
            let first = platform.first.take().unwrap();
            let opened = first.recv_timeout(Duration::from_secs(30));
            println!(
                "FIRST {}",
                match opened {
                    Ok(Ok(())) => "opened".to_string(),
                    Ok(Err(issue)) => format!("refused {}", issue.describe()),
                    Err(error) => format!("no answer {error}"),
                }
            );
            return;
        }
        let result = with_slow_sound_server(
            "linux_computer_audio_that_cannot_open_is_the_first_open",
            1,
            "FIRST ",
        );
        assert!(result.starts_with("refused "), "{result}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_a_sound_server_that_never_answers_holds_no_later_meeting() {
        if let Some(dir) = std::env::var_os(SLOW_SOUND_SERVER_CHILD) {
            let opened = |platform: &mut SystemPlatform, wait: Duration| {
                let asked = Instant::now();
                let answer = platform.first.take().unwrap().recv_timeout(wait);
                (answer == Ok(Ok(())), asked.elapsed().as_millis())
            };
            // Nothing is opened before the server answers.
            let (mut stuck, _chunks) = SystemPlatform::start().unwrap();
            let (stuck_opened, _) = opened(&mut stuck, Duration::from_secs(3));
            drop(stuck);
            // Stopped while its first look waits on the server.
            let (stopped, _chunks) = SystemPlatform::start().unwrap();
            drop(stopped);
            // The server answers again: the stopped meetings' looks hold no
            // later one.
            std::fs::write(
                std::path::Path::new(&dir).join("pactl"),
                "#!/bin/sh\nexit 0\n",
            )
            .unwrap();
            let (mut next, _chunks) = SystemPlatform::start().unwrap();
            let (next_opened, next_ms) = opened(&mut next, Duration::from_secs(20));
            drop(next);
            let threads = || {
                std::fs::read_dir("/proc/self/task")
                    .unwrap()
                    .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
                    .filter(|name| name.starts_with("cap-meeting"))
                    .count()
            };
            let children = || {
                let ours = std::process::id().to_string();
                std::fs::read_dir("/proc")
                    .unwrap()
                    .filter_map(|entry| {
                        std::fs::read_to_string(entry.ok()?.path().join("stat")).ok()
                    })
                    .filter(|stat| {
                        stat.rsplit(") ")
                            .next()
                            .and_then(|rest| rest.split(' ').nth(1))
                            == Some(ours.as_str())
                    })
                    .count()
            };
            let waited = Instant::now();
            while (threads() > 0 || children() > 0) && waited.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(20));
            }
            println!(
                "NEVER stuck={stuck_opened} next={next_opened} next_ms={next_ms} threads={} children={}",
                threads(),
                children()
            );
            return;
        }
        let result = with_slow_sound_server(
            "linux_a_sound_server_that_never_answers_holds_no_later_meeting",
            30,
            "NEVER ",
        );
        let field = |name: &str| {
            result
                .split(' ')
                .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
                .unwrap_or_else(|| panic!("no {name} in {result}"))
                .to_string()
        };
        assert_eq!(field("stuck"), "false", "{result}");
        assert_eq!(field("next"), "true", "{result}");
        assert_eq!(field("threads"), "0", "{result}");
        assert_eq!(field("children"), "0", "{result}");
        // The stopped meetings' looks end as they stop.
        let next_ms: u128 = field("next_ms").parse().unwrap();
        assert!(next_ms < 4_000, "{result}");
    }

    /// The power of `freq` Hz in `samples` (48 kHz), Goertzel.
    #[cfg(target_os = "linux")]
    fn tone_power(samples: &[f32], freq: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * freq / MONITOR_RATE as f32;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0f32, 0f32);
        for &x in samples {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2) / samples.len().max(1) as f32
    }

    /// A WAV of `freq` Hz, stereo 48 kHz, `secs` long.
    #[cfg(target_os = "linux")]
    fn tone_wav(path: &std::path::Path, freq: f32, secs: f32) {
        let frames = (MONITOR_RATE as f32 * secs) as u32;
        let mut bytes = Vec::with_capacity(44 + frames as usize * 4);
        let data = frames * 4;
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&MONITOR_RATE.to_le_bytes());
        bytes.extend_from_slice(&(MONITOR_RATE * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data.to_le_bytes());
        for i in 0..frames {
            let t = i as f32 / MONITOR_RATE as f32;
            let v = ((2.0 * std::f32::consts::PI * freq * t).sin() * 8000.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    /// Everything a meeting's computer audio delivered until `until`.
    #[cfg(target_os = "linux")]
    fn collect(chunks: &flume::Receiver<SystemChunk>, until: Instant) -> Vec<(Instant, Vec<f32>)> {
        let mut out = Vec::new();
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            if let Ok(SystemChunk::Samples {
                samples, received, ..
            }) = chunks.recv_timeout(left)
            {
                out.push((received, samples));
            }
        }
        out
    }

    /// Needs a PipeWire session: Cap's own sound playing during a meeting
    /// stays out of its computer audio (as on macOS); another app's stays in.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_caps_own_sounds_stay_out_of_computer_audio() {
        use rodio::Source as _;
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.wav");
        tone_wav(&other, 440.0, 3.0);
        let (mut platform, chunks) = SystemPlatform::start().unwrap();
        let first = platform.first.take().unwrap();
        assert_eq!(first.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
        let _ = collect(&chunks, Instant::now() + Duration::from_millis(500));
        let played = Instant::now();
        let mut app = std::process::Command::new("pw-play")
            .arg(&other)
            .spawn()
            .unwrap();
        let (_output, handle) = crate::app_sounds::open_output().unwrap();
        let cap = rodio::Sink::try_new(&handle).unwrap();
        cap.append(
            rodio::source::SineWave::new(1000.0)
                .take_duration(Duration::from_secs(3))
                .amplify(0.25),
        );
        let got = collect(&chunks, Instant::now() + Duration::from_millis(2500));
        // When the other app's sound first arrived, after it started.
        let first_ms = got
            .iter()
            .find(|(_, samples)| tone_power(samples, 440.0) > 1e-4)
            .map(|(at, _)| at.saturating_duration_since(played).as_millis());
        let timeline: String = got
            .chunks(5)
            .map(|chunks| {
                let samples: Vec<f32> = chunks.iter().flat_map(|(_, s)| s.iter().copied()).collect();
                match (tone_power(&samples, 440.0) > 1e-4, tone_power(&samples, 1000.0) > 1e-4) {
                    (true, true) => 'B',
                    (true, false) => 'O',
                    (false, true) => 'C',
                    (false, false) => '.',
                }
            })
            .collect();
        let heard: Vec<f32> = got
            .into_iter()
            .skip(25)
            .flat_map(|(_, samples)| samples)
            .collect();
        let _ = app.kill();
        let _ = app.wait();
        drop(platform);
        let (others, caps) = (tone_power(&heard, 440.0), tone_power(&heard, 1000.0));
        println!(
            "OWN_SOUNDS other_app={others:.3e} cap={caps:.3e} samples={} other_first_ms={first_ms:?} timeline={timeline}",
            heard.len()
        );
        assert!(
            others > 1e-4,
            "the other app's sound is missing: {others:.3e}"
        );
        assert!(
            caps < others / 1000.0,
            "Cap's own sound is in computer audio: cap {caps:.3e}, other app {others:.3e}"
        );
    }

    /// Needs a PipeWire session: the copy and a monitor reader of the same
    /// output, side by side, while another app starts 20 short sounds
    /// (different noise left and right). Each start the copy misses at most
    /// one 21 ms cycle of what the monitor hears, and past the start the
    /// two are the same samples.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_the_copy_hears_what_the_monitor_hears() {
        use std::io::Read;
        let never = AtomicBool::new(false);
        let output = sink::parse_default_sink(&pactl(&["info"], &never)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let burst = dir.path().join("burst.wav");
        {
            let frames = MONITOR_RATE / 2;
            let mut bytes = Vec::new();
            let data = frames * 4;
            bytes.extend_from_slice(b"RIFF");
            bytes.extend_from_slice(&(36 + data).to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&16u32.to_le_bytes());
            for v in [1u16, 2] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            bytes.extend_from_slice(&MONITOR_RATE.to_le_bytes());
            bytes.extend_from_slice(&(MONITOR_RATE * 4).to_le_bytes());
            for v in [4u16, 16] {
                bytes.extend_from_slice(&v.to_le_bytes());
            }
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&data.to_le_bytes());
            let mut seed = 0x1234_5678u32;
            let mut noise = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 16) as i16 / 4).to_le_bytes()
            };
            for _ in 0..frames {
                let (l, r) = (noise(), noise());
                bytes.extend_from_slice(&l);
                bytes.extend_from_slice(&r);
            }
            std::fs::write(&burst, bytes).unwrap();
        }
        let (tx, rx) = flume::unbounded::<Vec<f32>>();
        let copy = mirror::Mirror::start(
            &output,
            false,
            move |samples| {
                let _ = tx.send(samples.to_vec());
            },
            || {},
            || {},
        )
        .unwrap();
        let mut monitor = spawn_monitor_reader(Some(output.as_str()), &never).unwrap();
        let mut stdout = monitor.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes);
            bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect::<Vec<f32>>()
        });
        std::thread::sleep(Duration::from_millis(800));
        for _ in 0..20 {
            let _ = std::process::Command::new("pw-play")
                .arg(&burst)
                .status()
                .unwrap();
            std::thread::sleep(Duration::from_millis(300));
        }
        std::thread::sleep(Duration::from_millis(500));
        drop(copy);
        let _ = monitor.kill();
        let _ = monitor.wait();
        let heard_monitor = reader.join().unwrap();
        let heard_copy: Vec<f32> = rx.drain().flatten().collect();
        // Each sound as a run of 10 ms windows with sound in them.
        let bursts = |x: &[f32]| {
            let loud: Vec<bool> = x
                .chunks(480)
                .map(|w| w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32 > 1e-5)
                .collect();
            // Runs of sound; a hole under 150 ms inside one is a dropout,
            // counted, not a new sound.
            let mut out: Vec<(usize, usize)> = Vec::new();
            let mut holes: Vec<usize> = Vec::new();
            let mut start = None;
            for (i, l) in loud.iter().enumerate() {
                match (start, *l) {
                    (None, true) => {
                        if let Some(last) = out.last_mut()
                            && i * 480 - last.1 < MONITOR_RATE as usize * 15 / 100
                        {
                            start = Some(last.0 / 480);
                            holes.push((last.1 - last.0) * 1000 / MONITOR_RATE as usize);
                            out.pop();
                        } else {
                            start = Some(i);
                        }
                    }
                    (Some(s), false) => {
                        out.push((s * 480, i * 480));
                        start = None;
                    }
                    _ => {}
                }
            }
            (out, holes)
        };
        // Samples of a sound actually heard, from its first loud sample.
        let heard_from = |x: &[f32], (s, e): (usize, usize)| {
            let from = s.saturating_sub(480);
            from + x[from..e]
                .iter()
                .position(|v| v.abs() > 1e-3)
                .unwrap_or(e - from)
        };
        let ((bm, holes_monitor), (bc, holes_copy)) = (bursts(&heard_monitor), bursts(&heard_copy));
        assert_eq!(bm.len(), 20, "monitor heard {} sounds", bm.len());
        assert_eq!(bc.len(), 20, "the copy heard {} sounds", bc.len());
        // Each sound on its own: how much of its start the copy misses (the
        // monitor hears it whole), and, lined up on the sound's tail, how
        // far the samples differ past the start.
        let span = |x: &[f32], (s, e): (usize, usize)| {
            let first = heard_from(x, (s, e));
            let last = s + x[s..e].iter().rposition(|v| v.abs() > 1e-3).unwrap_or(0);
            (first, last)
        };
        let mut late_ms = Vec::new();
        let mut per_sound_db = Vec::new();
        let (mut diff, mut power) = (0f64, 0f64);
        for (m, c) in bm.iter().zip(&bc) {
            let (diff_before, power_before) = (diff, power);
            let (m_first, m_last) = span(&heard_monitor, *m);
            let (c_first, c_last) = span(&heard_copy, *c);
            late_ms.push(
                ((m_last - m_first) as f32 - (c_last - c_first) as f32) * 1000.0
                    / MONITOR_RATE as f32,
            );
            // The offset where the sound's tail agrees best.
            let tail = m_last.saturating_sub(4800);
            let guess = c_last as i64 - m_last as i64;
            let error = |offset: i64| {
                (0..2400)
                    .map(|i| {
                        let a = heard_monitor[tail + i];
                        let b = (tail as i64 + offset + i as i64)
                            .try_into()
                            .ok()
                            .and_then(|j: usize| heard_copy.get(j).copied())
                            .unwrap_or(1.0);
                        (a - b) * (a - b)
                    })
                    .sum::<f32>()
            };
            let offset = (guess - 960..=guess + 960)
                .min_by(|a, b| error(*a).total_cmp(&error(*b)))
                .unwrap();
            for (i, &a) in heard_monitor
                .iter()
                .enumerate()
                .take(m_last)
                .skip(m_first + 1024)
            {
                let a = a as f64;
                let b = (i as i64 + offset)
                    .try_into()
                    .ok()
                    .and_then(|j: usize| heard_copy.get(j).copied())
                    .unwrap_or(0.0) as f64;
                diff += (a - b) * (a - b);
                power += a * a;
            }
            per_sound_db.push(
                (10.0
                    * ((diff - diff_before) / (power - power_before).max(1e-30))
                        .max(1e-30)
                        .log10())
                .round() as i32,
            );
        }
        let worst = late_ms.iter().copied().fold(f32::MIN, f32::max);
        let mean = late_ms.iter().sum::<f32>() / late_ms.len() as f32;
        let residual_db = 10.0 * (diff / power.max(1e-30)).max(1e-30).log10();
        println!(
            "COPY starts=20 late_ms_worst={worst:.1} late_ms_mean={mean:.1} late_ms={late_ms:?} residual_db={residual_db:.1} per_sound_db={per_sound_db:?} samples_monitor={} samples_copy={} holes_ms_into_sound_monitor={holes_monitor:?} holes_ms_into_sound_copy={holes_copy:?}",
            heard_monitor.len(),
            heard_copy.len()
        );
        assert!(worst <= 21.4, "a start was heard {worst:.1} ms late");
        // A dropout in either reader (the graph's, both have them) moves
        // the samples of that one sound; the sounds without one are the
        // same samples.
        let mut sorted = per_sound_db.clone();
        sorted.sort();
        let median = sorted[sorted.len() / 2];
        assert!(
            median < -60,
            "the copy differs: median {median} dB, {per_sound_db:?}"
        );
    }

    /// Needs a PipeWire session: ending the copy (the meeting stops, or it
    /// gives way to the monitor reader) never stops what another app plays
    /// from reaching the speakers.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_ending_the_copy_leaves_other_apps_playing() {
        use std::io::Read;
        let never = AtomicBool::new(false);
        let output = sink::parse_default_sink(&pactl(&["info"], &never)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let steady = dir.path().join("steady.wav");
        tone_wav(&steady, 440.0, 12.0);
        let mut monitor = spawn_monitor_reader(Some(output.as_str()), &never).unwrap();
        let mut stdout = monitor.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes);
            bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect::<Vec<f32>>()
        });
        let mut app = std::process::Command::new("pw-play")
            .arg(&steady)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(700));
        for give_up in [false, true] {
            let copy = mirror::Mirror::start(&output, false, |_| {}, || {}, || {}).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            if give_up {
                copy.give_up();
                std::thread::sleep(Duration::from_millis(300));
            }
            drop(copy);
            std::thread::sleep(Duration::from_millis(1500));
        }
        // A meeting whose copy gives way to the monitor reader mid-way.
        let (mut platform, _chunks) = SystemPlatform::start().unwrap();
        let first = platform.first.take().unwrap();
        assert_eq!(first.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
        std::thread::sleep(Duration::from_millis(1500));
        platform.restart();
        std::thread::sleep(Duration::from_millis(1500));
        drop(platform);
        let _ = app.kill();
        let _ = app.wait();
        let _ = monitor.kill();
        let _ = monitor.wait();
        let heard = reader.join().unwrap();
        let windows: Vec<bool> = heard
            .chunks(480)
            .map(|w| w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32 > 1e-4)
            .collect();
        let first = windows.iter().position(|l| *l).unwrap_or(windows.len());
        let last = windows.iter().rposition(|l| *l).unwrap_or(0);
        let quiet = windows[first..=last.max(first)]
            .iter()
            .filter(|l| !**l)
            .count();
        let seconds = (last.saturating_sub(first)) as f32 / 100.0;
        println!("ENDING heard_s={seconds:.1} quiet_ms={}", quiet * 10);
        assert!(
            seconds > 9.5,
            "the other app went quiet after {seconds:.1} s"
        );
        assert!(
            quiet * 10 <= 40,
            "{} ms of the other app missing",
            quiet * 10
        );
    }

    /// Needs a PipeWire session, and a debug build: a copy that hears
    /// nothing while the output plays gives way to the output's monitor
    /// within about a second, and the meeting keeps the other app's sound.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_a_copy_that_hears_nothing_gives_way_to_the_monitor() {
        const CHILD: &str = "CAP_GPUI_TEST_MIRROR_ZEROS";
        if std::env::var_os(CHILD).is_none() {
            // Its own process, so the variable reaches no other test.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "meetings::capture::tests::linux_a_copy_that_hears_nothing_gives_way_to_the_monitor",
                    "--exact",
                    "--nocapture",
                    "--ignored",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let line = stdout
                .lines()
                .find_map(|line| line.split_once("SILENT_GUARD ").map(|(_, rest)| rest))
                .unwrap_or_else(|| panic!("no result from the child: {stdout}"));
            println!("SILENT_GUARD {line}");
            assert!(output.status.success(), "{stdout}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let steady = dir.path().join("steady.wav");
        tone_wav(&steady, 440.0, 6.0);
        let (mut platform, chunks) = SystemPlatform::start().unwrap();
        let first = platform.first.take().unwrap();
        assert_eq!(first.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
        let _ = collect(&chunks, Instant::now() + Duration::from_millis(300));
        let played = Instant::now();
        let mut app = std::process::Command::new("pw-play")
            .arg(&steady)
            .spawn()
            .unwrap();
        let got = collect(&chunks, Instant::now() + Duration::from_secs(4));
        let _ = app.kill();
        let _ = app.wait();
        let restarts = platform.counters().map(|c| c.restarts).unwrap_or(0);
        drop(platform);
        let loud = |samples: &[f32]| tone_power(samples, 440.0) > 1e-4;
        let heard_ms = got
            .iter()
            .find(|(_, samples)| loud(samples))
            .map(|(at, _)| at.saturating_duration_since(played).as_millis());
        // The last second: the other app's sound is in the meeting.
        let tail: Vec<f32> = got
            .iter()
            .rev()
            .take(50)
            .flat_map(|(_, s)| s.iter().copied())
            .collect();
        println!(
            "SILENT_GUARD heard_after_ms={heard_ms:?} restarts={restarts} tail_loud={}",
            loud(&tail)
        );
        let heard_ms = heard_ms.expect("the other app was never heard");
        assert!(heard_ms <= 1_600, "the monitor took over only after {heard_ms} ms");
        assert!(restarts >= 1, "the monitor reader never took over");
        assert!(loud(&tail), "the other app's sound is missing at the end");
    }

    /// Needs a PipeWire session: Cap killed mid-meeting leaves no capture
    /// process and no capture node behind (within a second), so nothing
    /// keeps capturing what the computer plays.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_the_capture_process_never_outlives_cap() {
        use std::io::BufRead;
        const CHILD: &str = "CAP_GPUI_TEST_MIRROR_CHILD";
        let never = AtomicBool::new(false);
        let output = sink::parse_default_sink(&pactl(&["info"], &never)).unwrap();
        if std::env::var_os(CHILD).is_some() {
            let copy = mirror::Mirror::start(&output, false, |_| {}, || {}, || {}).unwrap();
            println!("\nRECORDER {}", copy.recorder_pid());
            std::thread::sleep(Duration::from_secs(30));
            drop(copy);
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "meetings::capture::tests::linux_the_capture_process_never_outlives_cap",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let recorder: i32 = std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .find_map(|line| line.strip_prefix("RECORDER ").and_then(|pid| pid.trim().parse().ok()))
            .expect("the child never started its capture");
        let alive = |pid: i32| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit(") ")
                    .next()
                    .is_some_and(|rest| !rest.starts_with('Z'))
            })
        };
        assert!(alive(recorder), "the capture process is not running");
        let cap = child.id() as i32;
        let killed = Instant::now();
        // SAFETY: a plain signal to our own child.
        unsafe { libc::kill(cap, libc::SIGKILL) };
        let _ = child.wait();
        let mut gone_ms = None;
        while killed.elapsed() < Duration::from_secs(1) {
            if !alive(recorder) {
                gone_ms = Some(killed.elapsed().as_millis());
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let graph = std::process::Command::new("pw-dump").output().unwrap().stdout;
        let left = String::from_utf8_lossy(&graph)
            .matches(&format!("\"cap-meeting-audio-{cap}-"))
            .count();
        println!("ORPHAN recorder_gone_ms={gone_ms:?} nodes_left={left}");
        assert!(gone_ms.is_some(), "the capture process outlived Cap by over 1 s");
        assert_eq!(left, 0, "Cap's capture node outlived Cap");
    }

    /// Needs a PipeWire session: when the capture without Cap's sounds
    /// stops mid-meeting, the output's monitor takes over in the same
    /// meeting, and nothing of the capture is left in the graph. Prints the
    /// longest silence while a steady tone plays.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs a PipeWire sound server"]
    fn linux_computer_audio_falls_back_to_the_monitor_mid_meeting() {
        let dir = tempfile::tempdir().unwrap();
        let steady = dir.path().join("steady.wav");
        tone_wav(&steady, 440.0, 8.0);
        let mut app = std::process::Command::new("pw-play")
            .arg(&steady)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let (mut platform, chunks) = SystemPlatform::start().unwrap();
        let first = platform.first.take().unwrap();
        assert_eq!(first.recv_timeout(Duration::from_secs(10)), Ok(Ok(())));
        let mut got = collect(&chunks, Instant::now() + Duration::from_secs(2));
        // Gives way to the monitor reader, as on any failure.
        platform.restart();
        got.extend(collect(&chunks, Instant::now() + Duration::from_secs(3)));
        let _ = app.kill();
        let _ = app.wait();
        let restarts = platform.counters().map(|c| c.restarts).unwrap_or(0);
        // Nothing of the capture that stopped is left in the graph.
        let graph = std::process::Command::new("pw-dump")
            .output()
            .unwrap()
            .stdout;
        let left = String::from_utf8_lossy(&graph)
            .matches(&format!("\"cap-meeting-audio-{}-", std::process::id()))
            .count();
        drop(platform);
        // 10 ms windows: the longest run with no tone, after the first.
        let samples: Vec<f32> = got.into_iter().flat_map(|(_, s)| s).collect();
        let windows: Vec<bool> = samples
            .chunks(480)
            .map(|w| w.iter().map(|v| v * v).sum::<f32>() / w.len() as f32 > 1e-4)
            .collect();
        let start = windows
            .iter()
            .position(|loud| *loud)
            .unwrap_or(windows.len());
        let mut longest = 0;
        let mut run = 0;
        for loud in &windows[start..] {
            run = if *loud { 0 } else { run + 1 };
            longest = longest.max(run);
        }
        println!(
            "FALLBACK gap_ms={} restarts={restarts} left_in_graph={left} seconds={:.1}",
            longest * 10,
            samples.len() as f32 / MONITOR_RATE as f32
        );
        assert!(restarts >= 1, "the monitor reader never took over");
        assert_eq!(left, 0, "the stopped capture is still in the graph");
        assert!(longest * 10 <= 300, "{} ms without sound", longest * 10);
    }

    fn level(db: f32) -> f32 {
        10f32.powf(db / 20.0)
    }

    /// A 100 ms frame at `rms_db`, holding one sample at `peak_db`.
    fn frame_at(rms_db: f32, peak_db: f32) -> Vec<f32> {
        let mut samples = vec![level(rms_db); 4_800];
        samples[2_400] = level(peak_db);
        samples
    }

    /// Feeds `frames` to a fresh input from the end of its settle; the
    /// verdict and what was judged.
    fn judge(frames: &[Vec<f32>]) -> (Option<bool>, SignalJudged) {
        let signal = MicSignal::default();
        let mut worker = SignalFrames::default();
        let origin = Instant::now();
        let input = signal.next_input(origin);
        let mut verdict = None;
        for (i, samples) in frames.iter().enumerate() {
            let at = LID_TRIAL_SETTLE.as_secs_f64() + i as f64 * 0.1;
            if let Some((_, alive)) = worker.push(&signal, origin, 48_000, at, samples) {
                verdict = verdict.or(Some(alive));
            }
        }
        (verdict, signal.judged(input).unwrap_or_default())
    }

    fn floor(count: usize) -> Vec<Vec<f32>> {
        (0..count)
            .map(|i| frame_at(if i % 2 == 0 { -80.0 } else { -78.5 }, -68.0))
            .collect()
    }

    fn quiet_room(count: usize) -> Vec<Vec<f32>> {
        (0..count)
            .map(|i| frame_at(if i % 2 == 0 { -83.3 } else { -67.7 }, -55.1))
            .collect()
    }

    #[test]
    fn an_input_is_judged_only_from_audio_captured_after_it_was_told_about() {
        let signal = MicSignal::default();
        let mut frames = SignalFrames::default();
        let origin = Instant::now();
        let push = |frames: &mut SignalFrames, at: f64, db: f32| {
            frames.push(&signal, origin, 48_000, at, &[level(db); 4_800])
        };
        assert_eq!(push(&mut frames, 0.0, -6.0), None, "nothing to judge yet");
        let kt = signal.next_input(origin + Duration::from_secs(10));
        for i in 0..40 {
            assert_eq!(
                push(&mut frames, 6.0 + f64::from(i) * 0.1, -6.0),
                None,
                "the input before, still queued"
            );
        }
        let mut verdict = None;
        for i in 0..SIGNAL_FRAMES {
            verdict = push(&mut frames, 10.5 + i as f64 * 0.1, -80.0).or(verdict);
        }
        assert_eq!(verdict, Some((kt, false)), "a flat floor for 3 s");
        assert_eq!(
            signal.judged(kt),
            Some(SignalJudged {
                input: kt,
                frames: SIGNAL_FRAMES as u32,
                loud_frames: 0,
                alive: false
            })
        );
        assert_eq!(push(&mut frames, 13.5, -20.0), Some((kt, true)));
        assert_eq!(push(&mut frames, 13.6, -20.0), None, "said once");
        let usb = signal.next_input(origin + Duration::from_secs(14));
        assert_eq!(push(&mut frames, 13.9, -20.0), None, "captured before");
        assert_eq!(signal.judged(kt).map(|j| j.alive), Some(true));
        assert_eq!(push(&mut frames, 14.5, -20.0), Some((usb, true)));
        assert_eq!(signal.judged(kt), None, "only the input now judged");
    }

    #[test]
    fn the_input_before_still_arriving_as_the_next_is_told_about_is_not_judged() {
        let signal = MicSignal::default();
        let origin = Instant::now();
        let told = origin + Duration::from_secs(10);
        let push = |frames: &mut SignalFrames, at: f64, db: f32| {
            frames.push(&signal, origin, 48_000, at, &[level(db); 4_800])
        };

        let mut frames = SignalFrames::default();
        let kt = signal.next_input(told);
        for i in 0..5 {
            assert_eq!(
                push(&mut frames, 10.0 + f64::from(i) * 0.1, -20.0),
                None,
                "the input before, inside the settle"
            );
        }
        assert_eq!(signal.judged(kt), None, "nothing of it counted");
        let mut verdict = None;
        for i in 0..SIGNAL_FRAMES {
            verdict = push(&mut frames, 10.5 + i as f64 * 0.1, -80.0).or(verdict);
        }
        assert_eq!(verdict, Some((kt, false)), "a flat floor after the settle");
        assert_eq!(
            signal.judged(kt),
            Some(SignalJudged {
                input: kt,
                frames: SIGNAL_FRAMES as u32,
                loud_frames: 0,
                alive: false
            })
        );

        let mut frames = SignalFrames::default();
        let usb = signal.next_input(told);
        assert_eq!(push(&mut frames, 10.4, -20.0), None, "inside the settle");
        assert_eq!(
            push(&mut frames, 10.5, -20.0),
            Some((usb, true)),
            "the same audio after the settle"
        );
        assert_eq!(signal.judged(usb).map(|j| j.loud_frames), Some(1));
    }

    #[test]
    fn frames_of_exact_zeros_and_the_ramp_after_them_are_not_judged() {
        let zeros = vec![0.0; 4_800];
        let ramp = frame_at(-98.0, -76.0);

        let mut opening = vec![zeros.clone(), ramp.clone()];
        opening.extend(floor(SIGNAL_FRAMES));
        let (verdict, judged) = judge(&opening);
        assert_eq!(verdict, Some(false), "a speaker's input as it opens");
        assert_eq!(judged.frames, SIGNAL_FRAMES as u32);

        let mut dropout = floor(20);
        dropout.push(zeros.clone());
        dropout.push(ramp.clone());
        dropout.extend(floor(SIGNAL_FRAMES - 20));
        let (verdict, judged) = judge(&dropout);
        assert_eq!(verdict, Some(false), "a dropout two seconds in");
        assert_eq!(judged.frames, SIGNAL_FRAMES as u32);

        assert_eq!(
            judge(&quiet_room(SIGNAL_FRAMES)).0,
            Some(true),
            "a quiet room"
        );
        let mut opening_room = vec![zeros.clone()];
        opening_room.extend(quiet_room(SIGNAL_FRAMES + 1));
        assert_eq!(
            judge(&opening_room).0,
            Some(true),
            "a quiet room after a frame of zeros"
        );

        let silent = vec![zeros.clone(); SIGNAL_FRAMES * 2];
        let (verdict, judged) = judge(&silent);
        assert_eq!(verdict, None, "a gated microphone in silence: never judged");
        assert_eq!(judged.frames, 0);

        let mut speaking = vec![zeros; 8];
        speaking.push(frame_at(-40.0, -20.0));
        speaking.push(frame_at(-35.0, -18.0));
        assert_eq!(
            judge(&speaking).0,
            Some(true),
            "a gated microphone spoken into"
        );
    }

    #[test]
    fn only_a_second_of_loud_frames_makes_an_input_heard() {
        use super::super::input_kind::heard_long_enough;
        let loud_for = |loud: usize| {
            let mut frames = floor(5);
            frames.extend((0..loud).map(|_| frame_at(-30.0, -15.0)));
            frames.extend(floor(10));
            judge(&frames).1.loud_frames
        };
        let mut clicked = floor(10);
        clicked[6] = frame_at(-80.0, -40.0);
        assert!(
            !heard_long_enough(judge(&clicked).1.loud_frames),
            "one click"
        );
        assert!(!heard_long_enough(loud_for(3)), "a 300 ms pop");
        assert!(heard_long_enough(loud_for(20)), "2 s of speech");
    }
}
