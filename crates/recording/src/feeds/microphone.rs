use crate::output_pipeline::{HealthSender, PipelineHealthEvent, emit_health};
use cap_audio::estimate_input_latency;
use cap_media_info::{AudioInfo, ffmpeg_sample_format_for};
use cap_timestamp::Timestamp;
use cpal::{
    BufferSize, Device, InputCallbackInfo, SampleFormat, StreamError, SupportedStreamConfig,
    SupportedStreamConfigRange,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use flume::TrySendError;
use futures::{FutureExt, channel::oneshot, future::BoxFuture};
use indexmap::IndexMap;
use kameo::prelude::*;
use replace_with::replace_with_or_abort;
use std::{
    collections::VecDeque,
    ops::Deref,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};
use tracing::{debug, error, info, trace, warn};

pub type MicrophonesMap = IndexMap<String, (Device, SupportedStreamConfig)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicrophoneInputSummary {
    pub name: String,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
}
type StreamReadyFuture =
    BoxFuture<'static, Result<(SupportedStreamConfig, Option<u32>), SetInputError>>;

pub const SETUP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_SETUPS: usize = 2;

fn bounded_stream_ready(
    ready: StreamReadyFuture,
    cancel: tokio_util::sync::CancellationToken,
    timeout: Duration,
) -> StreamReadyFuture {
    let deadline = tokio::time::Instant::now() + timeout;
    let cancel_on_drop = cancel.clone().drop_guard();
    async move {
        let _cancel_on_drop = cancel_on_drop;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(SetInputError::SetupCancelled),
            result = tokio::time::timeout_at(deadline, ready) => {
                result.unwrap_or_else(|_| {
                    cancel.cancel();
                    Err(SetInputError::SetupTimedOut)
                })
            }
        }
    }
    .boxed()
}

async fn spawn_setup_worker(
    name: String,
    slots: Arc<tokio::sync::Semaphore>,
    cancel: tokio_util::sync::CancellationToken,
    worker: impl FnOnce(tokio::sync::OwnedSemaphorePermit) + Send + 'static,
) -> Result<(), SetInputError> {
    let permit = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(SetInputError::SetupCancelled),
        permit = slots.acquire_owned() => permit.map_err(|error| {
            SetInputError::BuildStream(format!("Microphone setup is unavailable: {error}"))
        })?,
    };
    if cancel.is_cancelled() {
        return Err(SetInputError::SetupCancelled);
    }
    std::thread::Builder::new()
        .name(name)
        .spawn(move || worker(permit))
        .map(drop)
        .map_err(|error| {
            SetInputError::BuildStream(format!("Could not start microphone worker: {error}"))
        })
}

const SAMPLE_RATE_ESTIMATE_MIN_INTERVALS: u32 = 4;
const SAMPLE_RATE_ESTIMATE_MIN_DELTA: Duration = Duration::from_millis(2);
const SAMPLE_RATE_ESTIMATE_MAX_DELTA: Duration = Duration::from_millis(250);
const SAMPLE_RATE_ESTIMATE_MAX_PENDING: usize = 32;
const SAMPLE_RATE_CONFIGURED_TOLERANCE: f64 = 0.05;
const SAMPLE_RATE_STANDARD_TOLERANCE: f64 = 0.04;
const PENDING_TIMESTAMP_STALE_MIN: Duration = Duration::from_millis(5);
// A newly-inferred rate must be observed this many estimation windows in a row before
// it replaces the active rate. Each window already averages
// `SAMPLE_RATE_ESTIMATE_MIN_INTERVALS` callbacks, so a single slow/jittery callback
// batch (e.g. one late buffer under CPU load) cannot mislabel a correctly-clocked
// device — which would otherwise flip a true 48k mic to 44.1k and resample it at the
// wrong ratio, pitch-/time-stretching the audio until the next clean window.
const SAMPLE_RATE_CHANGE_AGREEMENTS: u32 = 3;
const STANDARD_SAMPLE_RATES: [u32; 13] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400,
    192_000,
];

#[cfg(target_os = "linux")]
fn sample_follows_route_resume(
    resume: &RouteResume,
    callback_received: Instant,
    capture_delay: Option<Duration>,
) -> bool {
    let not_before_nanos = resume.not_before_nanos.load(Ordering::Acquire);
    if not_before_nanos == 0 {
        return true;
    }
    let captured_at = capture_delay
        .and_then(|delay| callback_received.checked_sub(delay))
        .unwrap_or(callback_received);
    captured_at
        .saturating_duration_since(resume.base)
        .as_nanos()
        >= u128::from(not_before_nanos)
}

#[cfg(target_os = "linux")]
fn audio_follows_confirmed_route(
    callback_received: Instant,
    capture_delay: Option<Duration>,
    route_required: bool,
    routed_at: Option<cap_timestamp::Timestamps>,
) -> bool {
    !route_required
        || capture_delay
            .and_then(|delay| callback_received.checked_sub(delay))
            .zip(routed_at)
            .is_some_and(|(captured_at, routed_at)| captured_at >= routed_at.instant())
}

/// Timestamps for a microphone whose callbacks arrive in bursts, as ALSA's
/// pulse plugin delivers them from PipeWire's pulse server. Linux stamps
/// audio with the time its callback runs, so a burst made the muxer see a
/// gap, insert silence and then trim the late audio as overlap. Here each
/// buffer is placed by the frames delivered so far from the earliest anchor
/// its arrivals allow: steady delivery keeps the arrival times exactly and a
/// late callback no longer moves its audio.
///
/// Arrivals falling behind the frames is not lost audio by itself: after the
/// sound card wakes, PipeWire 1.0 delivers every frame but builds up about
/// 200 ms of latency over the first seconds. So only an arrival that jumps
/// past the arrivals just before it marks lost frames, and only drift that
/// shows once the stream has settled moves the anchor, a little per window,
/// as a device clock that runs slow or fast does. Lost frames can take the audio the
/// server held with them, its latency then building up again: for a while
/// after a loss the anchor follows the arrivals back to the lag they had.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct SteadyDeliveryClock {
    anchor: Option<Instant>,
    rate: u32,
    frames: u64,
    /// When the stream (or its recovery from a loss) has settled.
    settle_at: Option<Instant>,
    /// Recent arrivals, each with the anchor it implies: the arrival minus
    /// the frames delivered by then.
    recent: std::collections::VecDeque<(Instant, Instant)>,
    window_started: Option<Instant>,
    window_earliest: Option<Instant>,
    /// How far behind the anchor arrivals settled once the stream had.
    settled_lag: Option<Duration>,
    /// Before the stream settles, the lag a loss is measured back to.
    last_lag: Option<Duration>,
    /// After a loss: until when, and the lag arrivals had before it.
    recovery: Option<(Instant, Duration)>,
}

#[cfg(target_os = "linux")]
impl SteadyDeliveryClock {
    const WINDOW: Duration = Duration::from_secs(2);
    /// An arrival this much later than every arrival kept is a stall that
    /// lost frames, marked where it happened. PipeWire delivers even its
    /// largest quantum in bursts of about 200 ms.
    const STALL: Duration = Duration::from_millis(250);
    /// When the earliest of the last RECENT of arrivals lags the earliest of
    /// the ones kept before them (HISTORY) by this much, frames were lost:
    /// smaller losses, or ones that added up. A latency ramp adds far less in
    /// that time (PipeWire 1.0's under 100 ms), and comparing earliest
    /// arrivals rides out bursts.
    const LOSS: Duration = Duration::from_millis(150);
    const RECENT: Duration = Duration::from_millis(500);
    const HISTORY: Duration = Duration::from_millis(2_500);
    /// Long after the latency a stream starts with has settled.
    const SETTLE: Duration = Duration::from_secs(30);
    /// The most drift followed per window, 1000 ppm: well past any sound
    /// card's clock, far below a latency ramp.
    const MAX_DRIFT_STEP: Duration = Duration::from_millis(2);
    /// How long after a loss the anchor follows the arrivals' lag back.
    const RECOVERY: Duration = Duration::from_secs(15);

    fn timestamp(&mut self, received: Instant, frame_count: usize, rate: u32) -> Timestamp {
        if rate == 0 {
            return Timestamp::Instant(received);
        }
        if rate != self.rate {
            *self = Self {
                rate,
                ..Self::default()
            };
        }
        // The mixer places the first sample of each packet. Counting the
        // current packet here turns a change of packet size into a gap.
        let delivered = Duration::from_secs_f64(self.frames as f64 / f64::from(rate));
        self.frames = self.frames.saturating_add(frame_count as u64);
        let implied = received.checked_sub(delivered).unwrap_or(received);
        let Some(mut anchor) = self.anchor else {
            self.anchor = Some(implied);
            self.settle_at = Some(received + Self::SETTLE);
            self.window_started = Some(received);
            self.recent.push_back((received, implied));
            return Timestamp::Instant(received);
        };
        if implied < anchor {
            // Arrivals are never early, so this one shows the anchor was late.
            if let Some(settled) = self.settled_lag.as_mut() {
                *settled += anchor.saturating_duration_since(implied);
            }
            anchor = implied;
        }
        // Arrivals from the last HISTORY; the latest one always stays, so
        // the first arrival after a long stall is measured against it.
        while self.recent.len() > 1
            && self
                .recent
                .front()
                .is_some_and(|(at, _)| received.saturating_duration_since(*at) > Self::HISTORY)
        {
            self.recent.pop_front();
        }
        let kept_floor = self.recent.iter().map(|(_, implied)| *implied).min();
        self.recent.push_back((received, implied));
        let recent = |at: &Instant| received.saturating_duration_since(*at) <= Self::RECENT;
        let floor = |is_recent: bool| {
            self.recent
                .iter()
                .filter(|(at, _)| recent(at) == is_recent)
                .map(|(_, implied)| *implied)
                .min()
        };
        let lost = match (kept_floor, floor(true), floor(false)) {
            // A stall: this arrival alone is far later than all before it.
            (Some(kept), _, _) if implied.saturating_duration_since(kept) > Self::STALL => {
                Some(implied.saturating_duration_since(kept))
            }
            // Even the earliest recent arrival is this much later than the
            // ones before them.
            (_, Some(now), Some(before)) if now.saturating_duration_since(before) > Self::LOSS => {
                Some(now.saturating_duration_since(before))
            }
            _ => None,
        };
        if let Some(lost) = lost {
            // The frames between were lost, so the audio after them moves on
            // by as much.
            anchor += lost;
            self.recent.clear();
            self.recent.push_back((received, implied));
            self.window_started = Some(received);
            self.window_earliest = None;
            let before = self.settled_lag.or(self.last_lag).unwrap_or_default();
            self.recovery = Some((received + Self::RECOVERY, before));
            self.settled_lag = None;
            self.settle_at = Some(received + Self::RECOVERY);
        }
        // Losses too short to stand out one by one have added up: even the
        // earliest recent arrival lags far more than once the stream settled.
        if let Some(settled) = self.settled_lag
            && let Some(floor) = self.recent.iter().map(|(_, implied)| *implied).min()
            && floor.saturating_duration_since(anchor) > settled + Self::LOSS
        {
            anchor += floor
                .saturating_duration_since(anchor)
                .saturating_sub(settled);
            self.recent.clear();
            self.recent.push_back((received, implied));
            self.window_earliest = None;
            self.window_started = Some(received);
        }
        self.window_earliest = Some(
            self.window_earliest
                .map_or(implied, |earliest| earliest.min(implied)),
        );
        if self
            .window_started
            .is_some_and(|started| received.saturating_duration_since(started) >= Self::WINDOW)
        {
            let lag = self
                .window_earliest
                .take()
                .map_or(Duration::ZERO, |earliest| {
                    earliest.saturating_duration_since(anchor)
                });
            match (self.recovery, self.settled_lag) {
                // Since the loss, arrivals lag the anchor by more (or less)
                // than before it: the audio the server held went with the
                // lost frames, or less was lost than the arrivals showed.
                (Some((until, before)), _) if received < until => {
                    if lag > before {
                        anchor += lag.saturating_sub(before);
                    } else {
                        anchor = anchor
                            .checked_sub(before.saturating_sub(lag))
                            .unwrap_or(anchor);
                    }
                }
                // The window's arrivals lag the anchor by more than once the
                // stream settled (the device clock runs slow) or by less (it
                // runs fast): follow, a little per window.
                (_, Some(settled)) => {
                    if lag > settled {
                        anchor += lag.saturating_sub(settled).min(Self::MAX_DRIFT_STEP);
                    } else {
                        let step = settled.saturating_sub(lag).min(Self::MAX_DRIFT_STEP);
                        anchor = anchor.checked_sub(step).unwrap_or(anchor);
                    }
                }
                (_, None) if self.settle_at.is_some_and(|at| received >= at) => {
                    self.settled_lag = Some(lag);
                    self.recovery = None;
                }
                _ => {}
            }
            self.last_lag = Some(lag);
            self.window_started = Some(received);
        }
        self.anchor = Some(anchor);
        Timestamp::Instant(anchor + delivered)
    }
}

#[cfg(target_os = "linux")]
fn cancellable_system_stream_ready(
    ready: StreamReadyFuture,
    cancel: tokio_util::sync::CancellationToken,
) -> StreamReadyFuture {
    async move {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(SetInputError::BuildStream("System audio reconnect cancelled".into())),
            result = ready => result,
        }
    }.boxed()
}

fn microphone_stream_error_handler(
    error_sender: flume::Sender<StreamError>,
    mut on_first_error: impl FnMut(&StreamError) + Send + 'static,
) -> impl FnMut(StreamError) + Send + 'static {
    let mut logged = false;
    move |error| {
        if !logged {
            error!("Microphone stream error: {error}");
            logged = true;
            on_first_error(&error);
        }
        if error_sender.is_empty() {
            let _ = error_sender.try_send(error);
        }
    }
}

#[derive(
    serde::Serialize, serde::Deserialize, specta::Type, Clone, Copy, Debug, PartialEq, Eq, Default,
)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneDeviceSettings {
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
}

#[derive(Clone)]
pub struct MicrophoneSamples {
    pub(crate) stream_id: u32,
    pub data: Vec<u8>,
    pub format: SampleFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub info: InputCallbackInfo,
    pub timestamp: Timestamp,
    #[cfg(target_os = "linux")]
    pub(crate) capture_epoch: u64,
}

/// Debounces sample-rate changes: a freshly-inferred rate is only adopted after it is
/// observed `SAMPLE_RATE_CHANGE_AGREEMENTS` windows in a row, so a lone divergent
/// observation cannot flip a correctly-clocked device to the wrong standard rate.
struct RateChangeGate {
    current_rate: u32,
    #[cfg(target_os = "linux")]
    fixed_pulse_rate: bool,
    pending_rate: Option<u32>,
    agreements: u32,
}

impl RateChangeGate {
    fn new(rate: u32) -> Self {
        Self {
            current_rate: rate,
            #[cfg(target_os = "linux")]
            fixed_pulse_rate: false,
            pending_rate: None,
            agreements: 0,
        }
    }

    /// Feed one window's inferred rate; returns the effective (debounced) rate.
    fn observe(&mut self, inferred: u32) -> u32 {
        // Pulse converts input to the negotiated ALSA stream rate. Delayed
        // callbacks can mimic another rate for several windows without changing the PCM.
        #[cfg(target_os = "linux")]
        if self.fixed_pulse_rate {
            return self.current_rate;
        }

        if inferred == self.current_rate {
            self.pending_rate = None;
            self.agreements = 0;
        } else if self.pending_rate == Some(inferred) {
            self.agreements += 1;
            if self.agreements >= SAMPLE_RATE_CHANGE_AGREEMENTS {
                self.current_rate = inferred;
                self.pending_rate = None;
                self.agreements = 0;
            }
        } else {
            self.pending_rate = Some(inferred);
            self.agreements = 1;
        }

        self.current_rate
    }

    /// Drop any in-progress candidate without changing the active rate.
    fn clear_pending(&mut self) {
        self.pending_rate = None;
        self.agreements = 0;
    }
}

struct CallbackSampleRateEstimator {
    configured_rate: u32,
    gate: RateChangeGate,
    settled: bool,
    previous_capture: Option<cpal::StreamInstant>,
    previous_frame_count: Option<usize>,
    observation: SampleRateObservation,
}

struct SampleRateEstimate {
    sample_rate: u32,
    settled: bool,
}

impl CallbackSampleRateEstimator {
    fn new(configured_rate: u32) -> Self {
        Self {
            configured_rate,
            gate: RateChangeGate::new(configured_rate),
            settled: false,
            previous_capture: None,
            previous_frame_count: None,
            observation: SampleRateObservation::new(configured_rate),
        }
    }

    fn sample_rate_for(
        &mut self,
        capture: cpal::StreamInstant,
        frame_count: usize,
    ) -> SampleRateEstimate {
        if let (Some(previous_capture), Some(previous_frame_count)) =
            (self.previous_capture, self.previous_frame_count)
        {
            match capture.duration_since(&previous_capture) {
                Some(delta) => {
                    if let Some(inferred) = self.observation.push(previous_frame_count, delta) {
                        let previous_rate = self.gate.current_rate;
                        let effective = self.gate.observe(inferred);
                        if effective != previous_rate {
                            info!(
                                configured_rate = self.configured_rate,
                                previous_rate,
                                inferred_rate = effective,
                                "Microphone callback sample rate adjusted"
                            );
                        }
                        // Must stay unconditional: an inference means the rate is now
                        // known, so buffered `pending_samples` can drain even when the
                        // debounce gate withholds the change. Gating this on
                        // `effective != previous_rate` would buffer audio until the
                        // pending cap and then dump it late.
                        self.settled = true;
                        self.observation.reset();
                    }
                }
                None => self.observation.reset(),
            }
        }

        self.previous_capture = Some(capture);
        self.previous_frame_count = Some(frame_count);
        SampleRateEstimate {
            sample_rate: self.gate.current_rate,
            settled: self.settled,
        }
    }

    fn force_current(&mut self) -> u32 {
        self.settled = true;
        self.observation.reset();
        self.gate.clear_pending();
        self.gate.current_rate
    }
}

struct SampleRateObservation {
    configured_rate: u32,
    frame_count: u64,
    duration: Duration,
    intervals: u32,
}

impl SampleRateObservation {
    fn new(configured_rate: u32) -> Self {
        Self {
            configured_rate,
            frame_count: 0,
            duration: Duration::ZERO,
            intervals: 0,
        }
    }

    fn push(&mut self, frame_count: usize, delta: Duration) -> Option<u32> {
        if frame_count == 0
            || !(SAMPLE_RATE_ESTIMATE_MIN_DELTA..=SAMPLE_RATE_ESTIMATE_MAX_DELTA).contains(&delta)
        {
            self.reset();
            return None;
        }

        self.frame_count = self.frame_count.saturating_add(frame_count as u64);
        self.duration = self.duration.saturating_add(delta);
        self.intervals = self.intervals.saturating_add(1);

        if self.intervals < SAMPLE_RATE_ESTIMATE_MIN_INTERVALS {
            return None;
        }

        self.inferred_rate()
    }

    fn reset(&mut self) {
        self.frame_count = 0;
        self.duration = Duration::ZERO;
        self.intervals = 0;
    }

    fn inferred_rate(&self) -> Option<u32> {
        let duration_secs = self.duration.as_secs_f64();
        if duration_secs <= 0.0 {
            return None;
        }

        let observed_rate = self.frame_count as f64 / duration_secs;
        if relative_delta(self.configured_rate as f64, observed_rate)
            <= SAMPLE_RATE_CONFIGURED_TOLERANCE
        {
            return Some(self.configured_rate);
        }

        nearest_standard_sample_rate(observed_rate)
    }
}

fn nearest_standard_sample_rate(observed_rate: f64) -> Option<u32> {
    STANDARD_SAMPLE_RATES
        .iter()
        .copied()
        .min_by(|a, b| {
            relative_delta(*a as f64, observed_rate)
                .total_cmp(&relative_delta(*b as f64, observed_rate))
        })
        .filter(|rate| {
            relative_delta(*rate as f64, observed_rate) <= SAMPLE_RATE_STANDARD_TOLERANCE
        })
}

fn relative_delta(a: f64, b: f64) -> f64 {
    if b <= f64::EPSILON {
        return f64::INFINITY;
    }

    ((a - b) / b).abs()
}

fn callback_frame_count(data_len: usize, sample_format: SampleFormat, channels: u16) -> usize {
    let bytes_per_frame = sample_format
        .sample_size()
        .saturating_mul(usize::from(channels.max(1)));

    if bytes_per_frame == 0 {
        return 0;
    }

    data_len / bytes_per_frame
}

fn timestamp_duration_since(current: Timestamp, start: Timestamp) -> Option<Duration> {
    match (current, start) {
        (Timestamp::Instant(current), Timestamp::Instant(start)) => {
            current.checked_duration_since(start)
        }
        (Timestamp::SystemTime(current), Timestamp::SystemTime(start)) => {
            current.duration_since(start).ok()
        }
        #[cfg(windows)]
        (Timestamp::PerformanceCounter(current), Timestamp::PerformanceCounter(start)) => {
            current.checked_duration_since(start)
        }
        #[cfg(target_os = "macos")]
        (Timestamp::MachAbsoluteTime(current), Timestamp::MachAbsoluteTime(start)) => {
            current.checked_duration_since(start)
        }
        _ => None,
    }
}

fn pending_timestamp_stale_threshold(sample_duration: Duration) -> Duration {
    let half_duration = Duration::from_secs_f64(sample_duration.as_secs_f64() * 0.5);
    PENDING_TIMESTAMP_STALE_MIN.max(half_duration)
}

fn normalize_pending_timestamp(
    timestamp: &mut Timestamp,
    expected: Option<Timestamp>,
    stale_threshold: Duration,
) -> bool {
    let Some(expected) = expected else {
        return false;
    };

    if timestamp_duration_since(*timestamp, expected).is_some() {
        return false;
    }

    let Some(stale_by) = timestamp_duration_since(expected, *timestamp) else {
        return false;
    };

    if stale_by < stale_threshold {
        return false;
    }

    *timestamp = expected;
    true
}

fn microphone_sample_duration(samples: &MicrophoneSamples) -> Duration {
    let frame_count = callback_frame_count(samples.data.len(), samples.format, samples.channels);
    if frame_count == 0 || samples.sample_rate == 0 {
        return Duration::ZERO;
    }

    Duration::from_secs_f64(frame_count as f64 / samples.sample_rate as f64)
}

fn normalize_pending_timestamps<'a>(
    pending_timestamps: impl IntoIterator<Item = (&'a mut Timestamp, Duration)>,
) -> u32 {
    let mut next_timestamp = None;
    let mut adjusted_frames = 0u32;

    for (timestamp, sample_duration) in pending_timestamps {
        if normalize_pending_timestamp(
            timestamp,
            next_timestamp,
            pending_timestamp_stale_threshold(sample_duration),
        ) {
            adjusted_frames = adjusted_frames.saturating_add(1);
        }
        next_timestamp = Some(*timestamp + sample_duration);
    }

    adjusted_frames
}

fn prepare_pending_samples(pending_samples: &mut VecDeque<MicrophoneSamples>, sample_rate: u32) {
    let adjusted_frames = normalize_pending_timestamps(pending_samples.iter_mut().map(|pending| {
        pending.sample_rate = sample_rate;
        let sample_duration = microphone_sample_duration(pending);
        (&mut pending.timestamp, sample_duration)
    }));

    if adjusted_frames > 0 {
        debug!(
            adjusted_frames,
            sample_rate, "Normalized stale pending microphone timestamps"
        );
    }
}

const ENQUEUE_FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(5);

/// A feed that falls behind fails the hand-off for every callback buffer, on
/// the realtime audio thread, so only the first failure is logged and then at
/// most one summary per interval. `dropped_message_count` still counts each.
#[derive(Default)]
struct EnqueueFailureLog {
    last_logged: Option<Instant>,
    unlogged: u64,
}

impl EnqueueFailureLog {
    fn record(&mut self, error: impl std::fmt::Display, now: Instant) {
        match self.last_logged {
            Some(last) if now.saturating_duration_since(last) < ENQUEUE_FAILURE_LOG_INTERVAL => {
                self.unlogged += 1;
            }
            Some(_) => {
                warn!(
                    dropped_since_last_report = self.unlogged + 1,
                    "Failed to enqueue microphone samples: {error}"
                );
                self.last_logged = Some(now);
                self.unlogged = 0;
            }
            None => {
                warn!("Failed to enqueue microphone samples: {error}");
                self.last_logged = Some(now);
            }
        }
    }
}

fn enqueue_microphone_samples(
    actor_ref: &ActorRef<MicrophoneFeed>,
    dropped_message_count: &AtomicU64,
    failure_log: &mut EnqueueFailureLog,
    samples: MicrophoneSamples,
) {
    if let Err(error) = actor_ref.tell(samples).try_send() {
        dropped_message_count.fetch_add(1, Ordering::Relaxed);
        failure_log.record(error, Instant::now());
    }
}

#[cfg(target_os = "linux")]
fn release_staged_system_audio(
    staging: &Arc<
        std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
    >,
    event: crate::sources::screen_capture::SystemAudioWatch,
) -> Vec<MicrophoneSamples> {
    use crate::sources::screen_capture::{
        SystemAudioRouteCheck, SystemAudioRoutePlan, SystemAudioWatch,
    };
    let mut staging = staging.lock().unwrap();
    match event {
        SystemAudioWatch::Checked {
            plan: SystemAudioRoutePlan::Keep,
            check_started,
        } => staging.observe(SystemAudioRouteCheck::OnMonitor { check_started }),
        SystemAudioWatch::Checked {
            plan: SystemAudioRoutePlan::Reattach | SystemAudioRoutePlan::Lost,
            ..
        } => staging.observe(SystemAudioRouteCheck::NotOnMonitor {
            observed_at: Instant::now(),
        }),
        SystemAudioWatch::Checked {
            plan: SystemAudioRoutePlan::Ignore,
            ..
        } => Vec::new(),
        SystemAudioWatch::Reattached { at } => {
            staging.note_attached(at);
            Vec::new()
        }
    }
}

#[cfg(target_os = "linux")]
fn on_system_audio_route_event(
    staging: &Arc<
        std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
    >,
    health: Option<&RecordingSourceHealth>,
    stream_id: u32,
    event: crate::sources::screen_capture::SystemAudioWatch,
) -> Vec<MicrophoneSamples> {
    use crate::sources::screen_capture::{SystemAudioRoutePlan, SystemAudioWatch};
    let released = release_staged_system_audio(staging, event);
    if let Some(health) = health {
        match event {
            SystemAudioWatch::Checked { plan, .. } => {
                health.apply_system_audio_route(stream_id, plan);
            }
            SystemAudioWatch::Reattached { .. } => {
                health.apply_system_audio_route(stream_id, SystemAudioRoutePlan::Keep);
            }
        }
    }
    released
}

#[cfg(target_os = "linux")]
struct SystemAudioRouteWatchSlot {
    cancel: tokio_util::sync::CancellationToken,
    generation: u64,
    running: Option<u64>,
}

#[cfg(target_os = "linux")]
struct SystemAudioRouteWatch {
    slot: std::sync::Mutex<SystemAudioRouteWatchSlot>,
    health: Arc<std::sync::Mutex<Option<RecordingSourceHealth>>>,
}

#[cfg(target_os = "linux")]
impl SystemAudioRouteWatch {
    fn new() -> Self {
        Self {
            slot: std::sync::Mutex::new(SystemAudioRouteWatchSlot {
                cancel: tokio_util::sync::CancellationToken::new(),
                generation: 0,
                running: None,
            }),
            health: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    fn set_health(&self, health: Option<RecordingSourceHealth>) {
        *self.health.lock().unwrap() = health;
    }

    fn stop(&self) {
        let mut slot = self.slot.lock().unwrap();
        slot.cancel.cancel();
        slot.running = None;
        drop(slot);
        self.set_health(None);
    }

    fn ensure_started(
        &self,
        actor: ActorRef<MicrophoneFeed>,
        staging: Arc<
            std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
        >,
        route: Arc<
            std::sync::Mutex<Option<crate::sources::screen_capture::SystemAudioCaptureRoute>>,
        >,
        dropped: Arc<AtomicU64>,
    ) {
        let cancel = {
            let mut slot = self.slot.lock().unwrap();
            if slot.running.is_some() && !slot.cancel.is_cancelled() {
                return;
            }
            slot.cancel.cancel();
            slot.cancel = tokio_util::sync::CancellationToken::new();
            slot.generation = slot.generation.wrapping_add(1);
            slot.running = Some(slot.generation);
            slot.cancel.clone()
        };
        let health = self.health.clone();
        let _ = std::thread::Builder::new()
            .name("system-audio-route".into())
            .spawn(move || {
                let mut failure_log = EnqueueFailureLog::default();
                crate::sources::screen_capture::watch_system_audio_route(
                    cancel,
                    route,
                    move |stream_id, event| {
                        let attached = health.lock().unwrap().clone();
                        let released = on_system_audio_route_event(
                            &staging,
                            attached.as_ref(),
                            stream_id,
                            event,
                        );
                        for sample in released {
                            enqueue_microphone_samples(&actor, &dropped, &mut failure_log, sample);
                        }
                    },
                );
            });
    }
}

#[cfg(any(target_os = "linux", windows))]
struct StreamHealth {
    id: u32,
    failed: AtomicBool,
    #[cfg(target_os = "linux")]
    alsa_card_id: std::sync::OnceLock<String>,
    #[cfg(target_os = "linux")]
    closed: tokio_util::sync::CancellationToken,
    #[cfg(windows)]
    device_lost: AtomicBool,
}

#[cfg(any(target_os = "linux", windows))]
impl StreamHealth {
    fn new(id: u32) -> Self {
        Self {
            id,
            failed: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            alsa_card_id: std::sync::OnceLock::new(),
            #[cfg(target_os = "linux")]
            closed: tokio_util::sync::CancellationToken::new(),
            #[cfg(windows)]
            device_lost: AtomicBool::new(false),
        }
    }
}

/// A rebuild that failed because the microphone is gone: its error says
/// there was nothing to open, or the microphone is no longer present (the
/// pulse plugin reports a server with no source left as an I/O error).
#[cfg(target_os = "linux")]
fn rebuild_lost_device(error: &SetInputError, present: impl FnOnce() -> bool) -> bool {
    rebuild_found_no_device(error) || !present()
}

/// A rebuild that failed because there is nothing to open: the device was
/// unplugged, or the sound server has no source left to route it to.
#[cfg(target_os = "linux")]
fn rebuild_found_no_device(error: &SetInputError) -> bool {
    match error {
        SetInputError::DeviceNotFound => true,
        SetInputError::BuildStream(message) => build_stream_lost_device(message),
        _ => false,
    }
}

pub fn build_stream_lost_device(message: &str) -> bool {
    [
        // cpal's BuildStreamError::DeviceNotAvailable
        "no longer available",
        // ALSA: the PCM, or the sound server's target for it, is gone
        "No such file or directory",
        "No such device",
    ]
    .iter()
    .any(|gone| message.contains(gone))
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct RecordingSourceHealth(Arc<std::sync::Mutex<RecordingSourceHealthState>>);

#[cfg(target_os = "linux")]
struct RecordingSourceHealthState {
    generation: u64,
    current: Arc<StreamHealth>,
    pending: Option<Arc<StreamHealth>>,
    recovery_origin: Option<u32>,
    terminal: Option<String>,
    deferred: Option<(std::time::Instant, String)>,
    defer_for: std::time::Duration,
    capture_blocked: bool,
    capture_gate: Arc<SystemCaptureGate>,
    route_lost_until: Option<(std::time::Instant, String)>,
    last_frame: Option<Instant>,
    /// Since the last frame before a rebuild found no device to open.
    missing_since: Option<Instant>,
    missing_total: Duration,
}

#[cfg(target_os = "linux")]
struct RouteResume {
    base: Instant,
    not_before_nanos: AtomicU64,
}

#[cfg(target_os = "linux")]
struct SystemCaptureGate {
    open: AtomicBool,
    epoch: AtomicU64,
    resume: RouteResume,
}

#[cfg(target_os = "linux")]
impl SystemCaptureGate {
    fn open() -> Self {
        Self {
            open: AtomicBool::new(true),
            epoch: AtomicU64::new(0),
            resume: RouteResume {
                base: Instant::now(),
                not_before_nanos: AtomicU64::new(0),
            },
        }
    }
}

#[cfg(target_os = "linux")]
impl RecordingSourceHealthState {
    fn remember_loss(&mut self, error: String) {
        if self.terminal.is_some() {
            return;
        }
        if self.defer_for.is_zero() {
            self.terminal.get_or_insert(error);
            return;
        }
        if self.deferred.is_none() {
            self.deferred = Some((std::time::Instant::now(), error));
        }
    }

    fn promote_deferred_loss(&mut self) {
        let ready = self
            .deferred
            .as_ref()
            .is_some_and(|(since, _)| since.elapsed() >= self.defer_for);
        if ready && let Some((_, error)) = self.deferred.take() {
            self.terminal.get_or_insert(error);
        }
        let route_ready = self
            .route_lost_until
            .as_ref()
            .is_some_and(|(deadline, _)| std::time::Instant::now() >= *deadline);
        if route_ready && let Some((_, error)) = self.route_lost_until.take() {
            self.terminal.get_or_insert(error);
        }
    }
}

// Same window as the audio-only reconnect grace. A monitor that returns is
// captured again. One that stays gone ends the system-audio track.
#[cfg(target_os = "linux")]
const SYSTEM_AUDIO_ROUTE_GRACE: Duration = Duration::from_secs(3);

#[cfg(target_os = "linux")]
impl RecordingSourceHealth {
    #[cfg(test)]
    fn new(generation: u64, current: Arc<StreamHealth>) -> Self {
        Self::with_capture_gate(generation, current, Arc::new(SystemCaptureGate::open()))
    }

    fn with_capture_gate(
        generation: u64,
        current: Arc<StreamHealth>,
        capture_gate: Arc<SystemCaptureGate>,
    ) -> Self {
        Self(Arc::new(std::sync::Mutex::new(
            RecordingSourceHealthState {
                generation,
                current,
                pending: None,
                recovery_origin: None,
                terminal: None,
                deferred: None,
                defer_for: std::time::Duration::ZERO,
                capture_blocked: false,
                capture_gate,
                route_lost_until: None,
                last_frame: None,
                missing_since: None,
                missing_total: Duration::ZERO,
            },
        )))
    }

    fn invalidate_system_audio_capture(state: &mut RecordingSourceHealthState) {
        state.capture_gate.open.store(false, Ordering::Release);
        state.capture_blocked = true;
        state.capture_gate.epoch.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn capture_epoch_current(&self, epoch: u64) -> bool {
        self.0
            .lock()
            .unwrap()
            .capture_gate
            .epoch
            .load(Ordering::Acquire)
            == epoch
    }

    fn apply_system_audio_route(
        &self,
        stream_id: u32,
        plan: crate::sources::screen_capture::SystemAudioRoutePlan,
    ) {
        use crate::sources::screen_capture::SystemAudioRoutePlan;
        match plan {
            SystemAudioRoutePlan::Keep => self.restore_system_audio_capture(stream_id),
            SystemAudioRoutePlan::Reattach => self.block_system_audio_capture(stream_id),
            SystemAudioRoutePlan::Lost => {
                self.note_system_audio_route_loss(stream_id, SYSTEM_AUDIO_ROUTE_GRACE)
            }
            SystemAudioRoutePlan::Ignore => {}
        }
    }

    fn block_system_audio_capture(&self, stream_id: u32) {
        let mut state = self.0.lock().unwrap();
        if state.terminal.is_some() || state.current.id != stream_id {
            return;
        }
        Self::invalidate_system_audio_capture(&mut state);
    }

    fn note_system_audio_route_loss(&self, stream_id: u32, grace: Duration) {
        let mut state = self.0.lock().unwrap();
        if state.terminal.is_some() || state.current.id != stream_id {
            return;
        }
        Self::invalidate_system_audio_capture(&mut state);
        if state.route_lost_until.is_none() {
            state.route_lost_until = Some((
                std::time::Instant::now() + grace,
                "System audio capture left the output monitor".into(),
            ));
        }
    }

    fn restore_system_audio_capture(&self, stream_id: u32) {
        let mut state = self.0.lock().unwrap();
        if state.terminal.is_some() || state.current.id != stream_id {
            return;
        }
        let was_blocked = state.capture_blocked;
        state.capture_blocked = false;
        if was_blocked {
            state.route_lost_until = None;
            let elapsed = Instant::now()
                .saturating_duration_since(state.capture_gate.resume.base)
                .as_nanos();
            state.capture_gate.resume.not_before_nanos.store(
                u64::try_from(elapsed).unwrap_or(u64::MAX),
                Ordering::Release,
            );
        }
        state.capture_gate.open.store(true, Ordering::Release);
    }

    pub(crate) fn defer_loss(&self, defer_for: std::time::Duration) {
        self.0.lock().unwrap().defer_for = defer_for;
    }

    #[cfg(test)]
    pub(crate) fn test_healthy(id: u32) -> Self {
        Self::new(1, Arc::new(StreamHealth::new(id)))
    }

    #[cfg(test)]
    pub(crate) fn test_backend_failure(&self) {
        self.0
            .lock()
            .unwrap()
            .current
            .failed
            .store(true, Ordering::Release);
    }

    /// `present` says whether the selected microphone is still there.
    fn observe_ready(
        &self,
        generation: u64,
        id: u32,
        ready: StreamReadyFuture,
        present: impl FnOnce() -> bool + Send + 'static,
    ) -> StreamReadyFuture {
        let health = self.clone();
        ready
            .map(move |result| {
                match &result {
                    // The device is gone (unplugged, or the sound server has
                    // no source left): as on Windows, the recording goes on
                    // with silence and the next reconnect attempt tries again.
                    // Stop still reports it if no replacement ever delivers.
                    Err(error) if rebuild_lost_device(error, present) => {
                        warn!(
                            "Recording microphone is gone ({error}); recording silence until it returns"
                        );
                        health.lose_reconnect(generation, id);
                    }
                    Err(error) => health.fail_reconnect(
                        generation,
                        id,
                        format!("Requested audio stream rebuild failed: {error}"),
                    ),
                    Ok(_) => {}
                }
                result
            })
            .boxed()
    }

    fn begin_reconnect(&self, generation: u64, pending: Arc<StreamHealth>) {
        let mut state = self.0.lock().unwrap();
        if state.generation == generation && state.terminal.is_none() {
            state.pending = Some(pending);
        }
    }

    fn expects_reconnect(&self, generation: u64, id: u32) -> bool {
        let state = self.0.lock().unwrap();
        state.generation == generation
            && state.terminal.is_none()
            && state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == id)
    }

    fn commit_reconnect(&self, generation: u64, id: u32) {
        let mut state = self.0.lock().unwrap();
        if state.generation != generation || state.terminal.is_some() {
            return;
        }
        let Some(pending) = state
            .pending
            .as_ref()
            .filter(|pending| pending.id == id)
            .cloned()
        else {
            return;
        };
        if pending.failed.load(Ordering::Acquire) {
            state.remember_loss("Replacement audio stream failed before acceptance".into());
            return;
        }
        state.deferred = None;
        if state.current.failed.load(Ordering::Acquire) || state.recovery_origin.is_some() {
            state.recovery_origin = Some(state.current.id);
        }
        state.current = pending;
        state.pending = None;
    }

    #[cfg(test)]
    fn fail_current(&self, generation: u64, id: u32, error: String) {
        let mut state = self.0.lock().unwrap();
        if state.generation == generation && state.current.id == id {
            state.terminal.get_or_insert(error);
        }
    }

    fn fail_reconnect(&self, generation: u64, id: u32, error: String) {
        let mut state = self.0.lock().unwrap();
        if state.generation == generation
            && state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == id)
        {
            state.remember_loss(error);
        }
    }

    /// A rebuild that found no device: not terminal, but unresolved at Stop
    /// unless a later attempt replaces it.
    fn lose_reconnect(&self, generation: u64, id: u32) {
        let mut state = self.0.lock().unwrap();
        if state.generation == generation
            && let Some(pending) = state.pending.as_ref().filter(|pending| pending.id == id)
        {
            pending.failed.store(true, Ordering::Release);
            let since = state.last_frame.unwrap_or_else(Instant::now);
            state.missing_since.get_or_insert(since);
        }
    }

    /// How long the microphone was missing in this recording, once it is back.
    pub(crate) fn missing_report(&self) -> Option<String> {
        let state = self.0.lock().unwrap();
        (state.missing_total > Duration::ZERO).then(|| {
            format!(
                "Recording microphone was missing for {:.1} s",
                state.missing_total.as_secs_f64()
            )
        })
    }

    pub(crate) fn fail(&self, error: String) {
        self.0.lock().unwrap().terminal.get_or_insert(error);
    }

    pub(crate) fn terminal_error(&self) -> Option<String> {
        let mut state = self.0.lock().unwrap();
        state.promote_deferred_loss();
        state.terminal.clone()
    }

    pub(crate) fn reconnectable_frame(&self, id: u32) -> bool {
        let state = self.0.lock().unwrap();
        state.terminal.is_none()
            && state.current.id == id
            && !state.capture_blocked
            && !state.current.failed.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(crate) fn test_recover_backend(&self) {
        let mut state = self.0.lock().unwrap();
        state.current.failed.store(false, Ordering::Release);
        state.deferred = None;
    }

    pub(crate) fn frame_is_current(&self, id: u32) -> bool {
        let mut state = self.0.lock().unwrap();
        if state.current.id != id || state.terminal.is_some() || state.capture_blocked {
            return false;
        }
        if state.current.failed.load(Ordering::Acquire) {
            state.terminal =
                Some("Requested audio backend failed while continuing to deliver samples".into());
            return false;
        }
        true
    }

    pub(crate) fn accepted_frame(&self, id: u32) {
        let mut state = self.0.lock().unwrap();
        let now = Instant::now();
        if state.current.id == id
            && let Some(since) = state.missing_since.take()
        {
            let missing = now.saturating_duration_since(since);
            state.missing_total += missing;
            warn!(
                missing_ms = missing.as_millis() as u64,
                "Recording microphone is back after being missing"
            );
        }
        state.last_frame = Some(now);
        if state.current.id == id
            && state.terminal.is_none()
            && !state.current.failed.load(Ordering::Acquire)
            && state.recovery_origin.is_some_and(|origin| origin != id)
        {
            state.recovery_origin = None;
        }
    }

    pub(crate) fn stop_error(&self) -> Option<String> {
        let mut state = self.0.lock().unwrap();
        state.promote_deferred_loss();
        if state.terminal.is_none()
            && let Some(since) = state.missing_since
        {
            return Some(format!(
                "Requested microphone was missing for {:.0} s at Stop: it was unplugged and did not come back",
                since.elapsed().as_secs_f64()
            ));
        }
        state.terminal.clone().or_else(|| {
            (state.current.failed.load(Ordering::Acquire)
                || state
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.failed.load(Ordering::Acquire))
                || state.recovery_origin.is_some())
            .then(|| "Requested audio stream has an unresolved backend failure at Stop".into())
        })
    }
}

#[cfg(windows)]
pub(crate) struct RecordingSubscription {
    generation: u64,
    cancel: tokio_util::sync::CancellationToken,
    state: std::sync::Mutex<RecordingSubscriptionState>,
}

#[cfg(windows)]
#[derive(Default)]
struct RecordingSubscriptionState {
    current: Option<Arc<StreamHealth>>,
    pending: Option<Arc<StreamHealth>>,
    retired: bool,
    failure: Option<String>,
}

#[cfg(windows)]
impl RecordingSubscription {
    fn new(generation: u64, cancel: tokio_util::sync::CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            generation,
            cancel,
            state: std::sync::Mutex::new(RecordingSubscriptionState::default()),
        })
    }

    fn active(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.retired && !self.cancel.is_cancelled()
    }

    pub(crate) fn error(&self) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        if !state.retired && state.failure.is_none() && state.backend_failed() {
            state.failure = Some("Requested microphone backend failed".into());
        }
        state.failure.clone()
    }

    pub(crate) fn device_lost(&self) -> bool {
        let state = self.state.lock().unwrap();
        !state.retired && state.current_device_lost()
    }

    pub(crate) fn accepts_frame(&self, id: u32) -> bool {
        let state = self.state.lock().unwrap();
        !state.retired
            && !self.cancel.is_cancelled()
            && state.failure.is_none()
            && state
                .current
                .as_ref()
                .is_some_and(|stream| stream.id == id && !stream.failed.load(Ordering::Acquire))
    }

    pub(crate) fn retire(&self) -> Option<String> {
        let mut state = self.state.lock().unwrap();
        if !state.retired && state.failure.is_none() && state.backend_failed() {
            state.failure = Some("Requested microphone backend failed at Stop".into());
        }
        state.retired = true;
        let error = state.failure.clone();
        drop(state);
        self.cancel.cancel();
        error
    }

    fn begin_reconnect(&self, health: Arc<StreamHealth>) {
        let mut state = self.state.lock().unwrap();
        if !state.retired && !self.cancel.is_cancelled() {
            state.pending = Some(health);
        }
    }

    fn commit_reconnect(&self, id: u32) {
        let mut state = self.state.lock().unwrap();
        if !state.retired
            && state.failure.is_none()
            && state
                .current
                .as_ref()
                .is_some_and(|current| current.failed.load(Ordering::Acquire))
        {
            state.failure =
                Some("Requested microphone backend failed before replacement acceptance".into());
        }
        if state.retired || self.cancel.is_cancelled() || state.failure.is_some() {
            return;
        }
        if let Some(pending) = state.pending.take() {
            if pending.id == id
                && (!pending.failed.load(Ordering::Acquire) || state.current_device_lost())
            {
                state.current = Some(pending);
            } else {
                state.pending = Some(pending);
            }
        }
    }

    fn fail_reconnect(&self, id: u32, error: String) {
        let mut state = self.state.lock().unwrap();
        if !state.retired
            && !self.cancel.is_cancelled()
            && state
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == id)
        {
            if state.current_device_lost() {
                state.pending = None;
            } else {
                state.failure.get_or_insert(error);
            }
        }
    }
}

#[cfg(windows)]
impl RecordingSubscriptionState {
    fn current_device_lost(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|stream| stream.device_lost.load(Ordering::Acquire))
    }

    fn backend_failed(&self) -> bool {
        let failed = |stream: &Option<Arc<StreamHealth>>| {
            stream
                .as_ref()
                .is_some_and(|stream| stream.failed.load(Ordering::Acquire))
        };
        failed(&self.current) || (failed(&self.pending) && !self.current_device_lost())
    }
}

// WASAPI reports a removed endpoint as DeviceNotAvailable. The recording keeps
// going on silence and takes the device back when it returns, as on macOS and
// Linux; any other backend error still fails the requested microphone.
#[cfg(windows)]
fn record_stream_error(health: &StreamHealth, error: &StreamError) {
    if matches!(error, StreamError::DeviceNotAvailable) {
        health.device_lost.store(true, Ordering::Release);
    } else {
        health.failed.store(true, Ordering::Release);
    }
}

#[cfg(windows)]
struct StreamExitHealth {
    health: Arc<StreamHealth>,
    expected: bool,
}

#[cfg(windows)]
impl Drop for StreamExitHealth {
    fn drop(&mut self) {
        if !self.expected {
            self.health.failed.store(true, Ordering::Release);
        }
    }
}

#[cfg(windows)]
struct WindowsReconnect {
    selection_generation: u64,
    generation: u64,
    previous_id: u32,
    id: u32,
    label: String,
    ready: futures::future::Shared<StreamReadyFuture>,
    done_tx: SyncSender<()>,
}

#[cfg(windows)]
impl WindowsReconnect {
    fn identity(&self) -> (u64, u32, u32) {
        (self.generation, self.previous_id, self.id)
    }
    fn connecting(&self) -> ConnectingState {
        let id = self.id;
        let label = self.label.clone();
        let done_tx = self.done_tx.clone();
        ConnectingState {
            id,
            _cancel_setup: None,
            ready: self
                .ready
                .clone()
                .map(move |result| {
                    result.map(|(config, buffer_size_frames)| InputConnected {
                        id,
                        label,
                        config,
                        buffer_size_frames,
                        done_tx,
                    })
                })
                .boxed(),
        }
    }
}

#[derive(Actor)]
pub struct MicrophoneFeed {
    setup_slots: Arc<tokio::sync::Semaphore>,
    #[cfg(windows)]
    selection_generation: u64,
    #[cfg(windows)]
    recording_reconnect: Option<WindowsReconnect>,
    #[cfg(any(target_os = "linux", windows))]
    stream_health: std::collections::HashMap<u32, Arc<StreamHealth>>,
    #[cfg(target_os = "linux")]
    recording_health: Option<RecordingSourceHealth>,
    #[cfg(target_os = "linux")]
    pulse_input_role: crate::sources::screen_capture::PulseInputRole,
    #[cfg(target_os = "linux")]
    system_stream_cancel: tokio_util::sync::CancellationToken,
    #[cfg(target_os = "linux")]
    system_failed_input: Option<u32>,
    #[cfg(target_os = "linux")]
    system_reconnect: Option<SystemReconnect>,
    #[cfg(target_os = "linux")]
    alsa_reconnect: Option<AlsaReconnect>,
    #[cfg(target_os = "linux")]
    system_capture_route:
        Arc<std::sync::Mutex<Option<crate::sources::screen_capture::SystemAudioCaptureRoute>>>,
    #[cfg(target_os = "linux")]
    system_capture_gate: Arc<std::sync::Mutex<Arc<SystemCaptureGate>>>,
    #[cfg(target_os = "linux")]
    system_audio_staging: Option<
        Arc<
            std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
        >,
    >,
    #[cfg(target_os = "linux")]
    route_watch: Arc<SystemAudioRouteWatch>,
    input_id_counter: u32,
    lock_generation: u64,
    state: State,
    last_samples: Option<(u32, Instant)>,
    senders: Vec<MicrophoneFeedSender>,
    error_sender: flume::Sender<StreamError>,
    dropped_message_count: Arc<AtomicU64>,
}

#[cfg(target_os = "linux")]
struct AlsaReconnect {
    id: u32,
    ready: futures::future::Shared<StreamReadyFuture>,
    _cancel: tokio_util::sync::DropGuard,
}

#[cfg(target_os = "linux")]
struct SystemReconnect {
    previous_id: u32,
    id: u32,
    generation: u64,
    label: String,
    ready: futures::future::Shared<StreamReadyFuture>,
}

impl Drop for MicrophoneFeed {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.system_stream_cancel.cancel();
            self.route_watch.stop();
        }
    }
}

struct MicrophoneFeedSender {
    #[cfg(windows)]
    subscription: Option<Arc<RecordingSubscription>>,
    sender: flume::Sender<MicrophoneSamples>,
    health_tx: Option<HealthSender>,
    label: Option<String>,
    stalled_since: Option<Instant>,
    last_stalled_event: Option<Instant>,
}

impl MicrophoneFeedSender {
    fn new(sender: flume::Sender<MicrophoneSamples>) -> Self {
        Self {
            #[cfg(windows)]
            subscription: None,
            sender,
            health_tx: None,
            label: None,
            stalled_since: None,
            last_stalled_event: None,
        }
    }

    fn recording(
        sender: flume::Sender<MicrophoneSamples>,
        health_tx: HealthSender,
        label: String,
    ) -> Self {
        Self {
            #[cfg(windows)]
            subscription: None,
            sender,
            health_tx: Some(health_tx),
            label: Some(label),
            stalled_since: None,
            last_stalled_event: None,
        }
    }

    fn reset_stall(&mut self) {
        self.stalled_since = None;
        self.last_stalled_event = None;
    }
}

enum State {
    Open(OpenState),
    Locked {
        inner: AttachedState,
        token: Weak<()>,
    },
}

impl State {
    fn try_as_open(&mut self) -> Result<&mut OpenState, FeedLockedError> {
        let is_stale = matches!(self, Self::Locked { token, .. } if token.strong_count() == 0);

        if is_stale {
            warn!("Detected stale microphone feed lock, auto-recovering");
            replace_with_or_abort(self, |state| {
                if let Self::Locked { inner, .. } = state {
                    Self::Open(OpenState {
                        connecting: None,
                        attached: Some(inner),
                    })
                } else {
                    state
                }
            });
        }

        if let Self::Open(open_state) = self {
            Ok(open_state)
        } else {
            Err(FeedLockedError)
        }
    }
}

struct OpenState {
    connecting: Option<ConnectingState>,
    attached: Option<AttachedState>,
}

impl OpenState {
    fn handle_input_connected(&mut self, data: InputConnected) {
        if let Some(connecting) = &self.connecting
            && data.id == connecting.id
        {
            self.attached = Some(AttachedState {
                id: data.id,
                label: data.label.clone(),
                config: data.config.clone(),
                buffer_size_frames: data.buffer_size_frames,
                done_tx: data.done_tx,
            });
            self.connecting = None;
        }
    }
}

struct ConnectingState {
    id: u32,
    _cancel_setup: Option<tokio_util::sync::DropGuard>,
    ready: BoxFuture<'static, Result<InputConnected, SetInputError>>,
}

struct AttachedState {
    id: u32,
    label: String,
    config: SupportedStreamConfig,
    buffer_size_frames: Option<u32>,
    done_tx: mpsc::SyncSender<()>,
}

#[cfg(target_os = "macos")]
fn macos_input_devices() -> IndexMap<String, coreaudio::sys::AudioDeviceID> {
    use coreaudio::audio_unit::{Scope, macos_helpers};

    let mut devices = IndexMap::new();
    let default_id = macos_helpers::get_default_device_id(true);

    if let Some(device_id) = default_id
        && let Some(name) = macos_device_name_released(device_id).filter(|name| !name.is_empty())
    {
        devices.insert(name, device_id);
    }

    match macos_helpers::get_audio_device_ids_for_scope(Scope::Input) {
        Ok(device_ids) => {
            for device_id in device_ids {
                if macos_input_channel_count(device_id).is_some()
                    && let Some(name) = macos_device_name_released(device_id)
                    && !name.is_empty()
                {
                    devices.entry(name).or_insert(device_id);
                }
            }
        }
        Err(error) => {
            error!("Could not access audio input devices: {}", error);
        }
    }

    devices
}

#[cfg(target_os = "macos")]
fn list_input_device_names() -> Vec<String> {
    macos_input_devices().into_keys().collect()
}

#[cfg(target_os = "macos")]
fn macos_input_channel_count(device_id: coreaudio::sys::AudioDeviceID) -> Option<u16> {
    use coreaudio::sys;

    let property_address = sys::AudioObjectPropertyAddress {
        mSelector: sys::kAudioDevicePropertyStreamConfiguration,
        mScope: sys::kAudioObjectPropertyScopeInput,
        mElement: sys::kAudioObjectPropertyElementMaster,
    };

    let mut data_size = 0u32;
    let status = unsafe {
        sys::AudioObjectGetPropertyDataSize(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
        )
    };
    if status != sys::kAudioHardwareNoError as i32
        || (data_size as usize) < std::mem::size_of::<u32>()
    {
        return None;
    }

    let word_count = (data_size as usize).div_ceil(std::mem::size_of::<u64>());
    let mut storage = vec![0u64; word_count];
    let status = unsafe {
        sys::AudioObjectGetPropertyData(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
            storage.as_mut_ptr().cast(),
        )
    };
    if status != sys::kAudioHardwareNoError as i32
        || (data_size as usize) < std::mem::size_of::<u32>()
    {
        return None;
    }

    let list_ptr = storage.as_ptr().cast::<sys::AudioBufferList>();
    let buffer_count = unsafe { (*list_ptr).mNumberBuffers } as usize;
    if buffer_count == 0 {
        return None;
    }

    let buffers_offset = std::mem::offset_of!(sys::AudioBufferList, mBuffers);
    let required_bytes = buffers_offset
        .checked_add(buffer_count.checked_mul(std::mem::size_of::<sys::AudioBuffer>())?)?;
    if required_bytes > data_size as usize {
        return None;
    }

    let buffers = unsafe {
        let first = std::ptr::addr_of!((*list_ptr).mBuffers).cast::<sys::AudioBuffer>();
        std::slice::from_raw_parts(first, buffer_count)
    };
    let mut total_channels = 0u32;
    for buffer in buffers {
        total_channels = total_channels.checked_add(buffer.mNumberChannels)?;
    }
    (total_channels > 0)
        .then(|| u16::try_from(total_channels).ok())
        .flatten()
}

#[cfg(target_os = "macos")]
fn macos_default_input_format(device_id: coreaudio::sys::AudioDeviceID) -> Option<(u32, u16)> {
    use coreaudio::{
        audio_unit::{AudioFormat, SampleFormat as CoreAudioSampleFormat},
        sys,
    };

    let property_address = sys::AudioObjectPropertyAddress {
        mSelector: sys::kAudioDevicePropertyStreamFormat,
        mScope: sys::kAudioObjectPropertyScopeInput,
        mElement: sys::kAudioObjectPropertyElementMaster,
    };

    let mut asbd: sys::AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
    let mut data_size = std::mem::size_of::<sys::AudioStreamBasicDescription>() as u32;
    let status = unsafe {
        sys::AudioObjectGetPropertyData(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
            (&mut asbd as *mut sys::AudioStreamBasicDescription).cast(),
        )
    };
    if status != sys::kAudioHardwareNoError as i32
        || (data_size as usize) < std::mem::size_of::<sys::AudioStreamBasicDescription>()
    {
        return None;
    }

    let flags = match AudioFormat::from_format_and_flag(asbd.mFormatID, Some(asbd.mFormatFlags)) {
        Some(AudioFormat::LinearPCM(flags)) => flags,
        _ => return None,
    };
    match CoreAudioSampleFormat::from_flags_and_bits_per_sample(flags, asbd.mBitsPerChannel) {
        Some(CoreAudioSampleFormat::F32 | CoreAudioSampleFormat::I16) => {}
        _ => return None,
    }

    if !asbd.mSampleRate.is_finite()
        || asbd.mSampleRate <= 0.0
        || asbd.mSampleRate > f64::from(u32::MAX)
        || asbd.mChannelsPerFrame == 0
    {
        return None;
    }

    let sample_rate = asbd.mSampleRate as u32;
    let channels = u16::try_from(asbd.mChannelsPerFrame).ok()?;
    Some((sample_rate, channels))
}

#[cfg(target_os = "macos")]
fn macos_available_sample_rate_ranges(
    device_id: coreaudio::sys::AudioDeviceID,
) -> Result<Vec<(u32, u32)>, i32> {
    use coreaudio::sys;

    let property_address = sys::AudioObjectPropertyAddress {
        mSelector: sys::kAudioDevicePropertyAvailableNominalSampleRates,
        mScope: sys::kAudioObjectPropertyScopeInput,
        mElement: sys::kAudioObjectPropertyElementMaster,
    };

    let mut data_size = 0u32;
    let status = unsafe {
        sys::AudioObjectGetPropertyDataSize(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
        )
    };
    if status != sys::kAudioHardwareNoError as i32 {
        return Err(status);
    }

    let range_size = std::mem::size_of::<sys::AudioValueRange>();
    let count = data_size as usize / range_size;
    if count == 0 {
        return Ok(Vec::new());
    }

    let mut ranges = vec![
        sys::AudioValueRange {
            mMinimum: 0.0,
            mMaximum: 0.0,
        };
        count
    ];
    data_size = (count * range_size) as u32;
    let status = unsafe {
        sys::AudioObjectGetPropertyData(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
            ranges.as_mut_ptr().cast(),
        )
    };
    if status != sys::kAudioHardwareNoError as i32 {
        return Err(status);
    }

    let actual_count = (data_size as usize / range_size).min(ranges.len());
    Ok(ranges[..actual_count]
        .iter()
        .filter(|range| {
            range.mMinimum.is_finite()
                && range.mMaximum.is_finite()
                && range.mMinimum > 0.0
                && range.mMaximum >= range.mMinimum
                && range.mMaximum <= f64::from(u32::MAX)
        })
        .map(|range| (range.mMinimum as u32, range.mMaximum as u32))
        .collect())
}

#[cfg(target_os = "macos")]
fn list_input_device_summaries() -> Vec<MicrophoneInputSummary> {
    macos_input_devices()
        .into_iter()
        .map(|(name, device_id)| {
            let format = macos_default_input_format(device_id);
            MicrophoneInputSummary {
                name,
                sample_rate: format.map(|(sample_rate, _)| sample_rate),
                channels: format.map(|(_, channels)| channels),
            }
        })
        .collect()
}

// coreaudio-rs's get_device_name never releases the CFString it copies out of
// AudioObjectGetPropertyData (twice on the CFStringGetCStringPtr fallback
// path), leaking one or two strings per device per call; the devices snapshot
// emitter calls this every 5s for the process lifetime. This variant hands the
// +1 ref to core-foundation, which releases it on drop.
#[cfg(target_os = "macos")]
fn macos_device_name_released(device_id: coreaudio::sys::AudioDeviceID) -> Option<String> {
    use core_foundation::{
        base::TCFType,
        string::{CFString, CFStringRef},
    };
    use coreaudio::sys;

    let property_address = sys::AudioObjectPropertyAddress {
        mSelector: sys::kAudioDevicePropertyDeviceNameCFString,
        mScope: sys::kAudioDevicePropertyScopeOutput,
        mElement: sys::kAudioObjectPropertyElementMaster,
    };

    let mut device_name: CFStringRef = std::ptr::null();
    let mut data_size = std::mem::size_of::<CFStringRef>() as u32;
    let status = unsafe {
        sys::AudioObjectGetPropertyData(
            device_id,
            &property_address,
            0,
            std::ptr::null(),
            &mut data_size,
            (&mut device_name) as *mut CFStringRef as *mut _,
        )
    };
    if status != sys::kAudioHardwareNoError as i32 || device_name.is_null() {
        return None;
    }

    Some(unsafe { CFString::wrap_under_create_rule(device_name) }.to_string())
}

/// Every ALSA card's name, the name cpal gives the card's input device,
/// without opening any of its PCMs.
#[cfg(target_os = "linux")]
fn alsa_cards() -> Vec<(std::ffi::c_int, String)> {
    use std::ffi::{CStr, c_char, c_int};

    #[link(name = "asound")]
    unsafe extern "C" {
        fn snd_card_next(card: *mut c_int) -> c_int;
        fn snd_card_get_name(card: c_int, name: *mut *mut c_char) -> c_int;
    }

    let mut cards = Vec::new();
    let mut card: c_int = -1;
    while unsafe { snd_card_next(&mut card) } >= 0 && card >= 0 {
        let mut name: *mut c_char = std::ptr::null_mut();
        if unsafe { snd_card_get_name(card, &mut name) } >= 0 && !name.is_null() {
            cards.push((
                card,
                unsafe { CStr::from_ptr(name) }
                    .to_string_lossy()
                    .into_owned(),
            ));
            unsafe { libc::free(name.cast()) };
        }
    }
    cards
}

#[cfg(target_os = "linux")]
fn alsa_card_id(index: std::ffi::c_int) -> Option<String> {
    let id = std::fs::read_to_string(format!("/sys/class/sound/card{index}/id"))
        .or_else(|_| std::fs::read_to_string(format!("/proc/asound/card{index}/id")))
        .ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(target_os = "linux")]
fn alsa_card_present(card_id: &str) -> bool {
    #[link(name = "asound")]
    unsafe extern "C" {
        fn snd_card_get_index(name: *const std::ffi::c_char) -> std::ffi::c_int;
    }
    std::ffi::CString::new(card_id).is_ok_and(|id| unsafe { snd_card_get_index(id.as_ptr()) } >= 0)
}

#[cfg(target_os = "linux")]
fn direct_alsa_device(card_id: &str) -> Device {
    alsa_device(&format!("plughw:CARD={card_id}"))
}

#[cfg(target_os = "linux")]
fn alsa_card_index_by_id(root: &std::path::Path, id: &str) -> Option<i32> {
    let mut found = None;
    for entry in std::fs::read_dir(root).ok()? {
        let entry = entry.ok()?;
        let Some(index) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_prefix("card"))
            .and_then(|index| index.parse::<i32>().ok())
        else {
            continue;
        };
        let actual_id = std::fs::read_to_string(entry.path().join("id")).ok()?;
        if actual_id.trim() == id && found.replace(index).is_some() {
            return None;
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn single_owned_alsa_capture(card: &std::path::Path, owner: i32) -> Option<()> {
    let mut found = None;
    for pcm in std::fs::read_dir(card).ok()? {
        let pcm = pcm.ok()?;
        if !pcm.file_name().to_str().is_some_and(|name| {
            name.strip_prefix("pcm")
                .and_then(|name| name.strip_suffix('c'))
                .is_some_and(|index| index.parse::<u32>().is_ok())
        }) {
            continue;
        }
        for sub in std::fs::read_dir(pcm.path()).ok()? {
            let sub = sub.ok()?;
            if !sub.file_name().to_str().is_some_and(|name| {
                name.strip_prefix("sub")
                    .is_some_and(|index| index.parse::<u32>().is_ok())
            }) {
                continue;
            }
            let status = std::fs::read_to_string(sub.path().join("status")).ok()?;
            let same_owner = status.lines().any(|line| {
                line.split_once(':').is_some_and(|(key, value)| {
                    key.trim() == "owner_pid" && value.trim().parse() == Ok(owner)
                })
            });
            if same_owner && found.replace(()).is_some() {
                return None;
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
fn owned_alsa_default_card_id() -> Option<String> {
    use crate::sources::screen_capture::{AlsaHardwareCard, default_microphone_alsa_card};
    use std::path::Path;

    let card = default_microphone_alsa_card()?;
    let index = match &card {
        AlsaHardwareCard::Index(index) => *index,
        AlsaHardwareCard::Id(id) => alsa_card_index_by_id(Path::new("/sys/class/sound"), id)?,
    };
    let id = alsa_card_id(index)?;
    if let AlsaHardwareCard::Id(configured_id) = card
        && configured_id != id
    {
        return None;
    }
    let card = Path::new("/proc/asound").join(format!("card{index}"));
    single_owned_alsa_capture(&card, unsafe { libc::gettid() })?;
    (alsa_card_id(index).as_deref() == Some(id.as_str())).then_some(id)
}

#[cfg(target_os = "linux")]
struct DirectAlsaReopen {
    card_id: String,
    default_pcm: bool,
    previous: Arc<StreamHealth>,
    stop: SyncSender<()>,
}

#[cfg(target_os = "linux")]
impl DirectAlsaReopen {
    fn for_attachment(
        streams: &std::collections::HashMap<u32, Arc<StreamHealth>>,
        attached: &AttachedState,
        label: &str,
    ) -> Option<Self> {
        if attached.label != label {
            return None;
        }
        let previous = streams.get(&attached.id)?;
        Some(Self {
            card_id: previous.alsa_card_id.get()?.clone(),
            default_pcm: label == "default",
            previous: previous.clone(),
            stop: attached.done_tx.clone(),
        })
    }

    fn close(&self, cancelled: impl Fn() -> bool) -> bool {
        const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);
        let started = Instant::now();
        let mut requested = false;
        loop {
            if cancelled() {
                return false;
            }
            let remaining = CLOSE_TIMEOUT.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                warn!(card = %self.card_id, elapsed_ms = started.elapsed().as_millis(),
                    "Timed out releasing direct ALSA microphone");
                return false;
            }
            if self.previous.closed.is_cancelled() {
                debug!(card = %self.card_id, elapsed_ms = started.elapsed().as_millis(),
                    "Released direct ALSA microphone");
                return true;
            }
            if !requested {
                requested = !matches!(self.stop.try_send(()), Err(mpsc::TrySendError::Full(())));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }
}

#[cfg(target_os = "linux")]
fn reopen_direct_alsa<T>(
    card_id: &str,
    close: impl FnOnce() -> bool,
    present: impl FnOnce(&str) -> bool,
    cancelled: impl Fn() -> bool,
    mut open: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    if !close() || cancelled() || !present(card_id) {
        return None;
    }
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(25));
        }
        if cancelled() {
            return None;
        }
        if let Some(opened) = open(card_id) {
            return Some(opened);
        }
    }
    None
}

/// The ALSA software PCMs cpal lists by name, ahead of the sound cards.
#[cfg(target_os = "linux")]
const ALSA_SOFTWARE_INPUTS: [&str; 5] = ["default", "pipewire", "pulse", "jack", "oss"];

/// An ALSA PCM by name, without listing devices. cpal's list opens every PCM
/// it finds, both ways, starting with "default": where that is the bare sound
/// card, listing takes the card from the sound server for a moment.
#[cfg(target_os = "linux")]
fn alsa_device(pcm_id: &str) -> Device {
    cpal::platform::AlsaDevice::from_pcm_id(pcm_id).into()
}

/// The sound server's input that records the microphone selected as `label`,
/// when ALSA would open that selection on the bare sound card (see
/// [`crate::sources::screen_capture::microphone_input_device`]). Its formats
/// are the ones the recording gets, and probing the card instead fails while
/// the server holds it.
#[cfg(target_os = "linux")]
fn sound_server_input(label: &str) -> Option<Device> {
    crate::sources::screen_capture::microphone_input_device(label).map(|input| alsa_device(&input))
}

/// Input names from the last device list (at launch, and whenever a device
/// menu lists them again), so that starting a recording lists nothing.
#[cfg(target_os = "linux")]
static LISTED_INPUT_NAMES: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

#[cfg(target_os = "linux")]
fn remember_listed_inputs(names: Vec<String>) {
    if let Ok(mut listed) = LISTED_INPUT_NAMES.lock() {
        *listed = Some(names);
    }
}

/// The input names the last device list found, or a fresh list when nothing
/// has listed them in this process yet.
#[cfg(target_os = "linux")]
pub(crate) fn listed_input_names() -> Vec<String> {
    let listed = LISTED_INPUT_NAMES
        .lock()
        .ok()
        .and_then(|listed| listed.clone());
    listed.unwrap_or_else(list_input_device_names)
}

#[cfg(not(target_os = "macos"))]
fn list_input_device_summaries() -> Vec<MicrophoneInputSummary> {
    let host = cpal::default_host();
    let mut summaries = Vec::new();

    let mut push = |device: Device| {
        let Ok(name) = device.name() else { return };
        if summaries
            .iter()
            .any(|summary: &MicrophoneInputSummary| summary.name == name)
        {
            return;
        }
        let config = device.default_input_config().ok();
        summaries.push(MicrophoneInputSummary {
            name,
            sample_rate: config.as_ref().map(|config| config.sample_rate().0),
            channels: config.as_ref().map(|config| config.channels()),
        });
    };

    if let Some(device) = host.default_input_device() {
        push(device);
    }

    match host.input_devices() {
        Ok(devices) => {
            for device in devices {
                push(device);
            }
        }
        Err(error) => {
            error!("Could not access audio input devices: {}", error);
        }
    }

    summaries
}

fn collect_supported_formats(
    ranges: impl IntoIterator<Item = (u32, u32, u16)>,
) -> Vec<MicrophoneDeviceSettings> {
    let mut formats = std::collections::BTreeSet::new();
    for (min_rate, max_rate, channels) in ranges {
        for sample_rate in [min_rate, 44_100, 48_000, 96_000, max_rate] {
            if (min_rate..=max_rate).contains(&sample_rate) {
                formats.insert((sample_rate, channels));
            }
        }
    }
    formats
        .into_iter()
        .rev()
        .map(|(sample_rate, channels)| MicrophoneDeviceSettings {
            sample_rate: Some(sample_rate),
            channels: Some(channels),
        })
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn list_input_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let mut names = IndexMap::new();

    if let Some(name) = host
        .default_input_device()
        .and_then(|device| device.name().ok())
    {
        names.insert(name, ());
    }

    match host.input_devices() {
        Ok(devices) => {
            for name in devices.filter_map(|device| device.name().ok()) {
                names.entry(name).or_insert(());
            }
        }
        Err(error) => {
            error!("Could not access audio input devices: {}", error);
        }
    }

    let names = names.into_keys().collect::<Vec<_>>();
    #[cfg(target_os = "linux")]
    remember_listed_inputs(names.clone());
    names
}

#[cfg(windows)]
fn register_microphone_callback_thread() -> bool {
    thread_local! {
        static MMCSS_HANDLE: std::cell::OnceCell<
            Option<cap_mediafoundation_utils::MmcssAudioHandle>,
        > = const { std::cell::OnceCell::new() };
    }
    MMCSS_HANDLE.with(|cell| {
        cell.get_or_init(|| {
            let handle = cap_mediafoundation_utils::MmcssAudioHandle::register_audio();
            if handle.is_none() {
                debug!("Microphone callback thread was not registered with MMCSS");
            }
            handle
        })
        .is_some()
    })
}

impl MicrophoneFeed {
    pub fn new(error_sender: flume::Sender<StreamError>) -> Self {
        Self {
            setup_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SETUPS)),
            #[cfg(target_os = "linux")]
            pulse_input_role: crate::sources::screen_capture::PulseInputRole::Microphone,
            #[cfg(target_os = "linux")]
            system_stream_cancel: tokio_util::sync::CancellationToken::new(),
            #[cfg(target_os = "linux")]
            system_failed_input: None,
            #[cfg(target_os = "linux")]
            system_reconnect: None,
            #[cfg(target_os = "linux")]
            alsa_reconnect: None,
            #[cfg(target_os = "linux")]
            system_capture_route: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(target_os = "linux")]
            system_capture_gate: Arc::new(std::sync::Mutex::new(Arc::new(
                SystemCaptureGate::open(),
            ))),
            #[cfg(target_os = "linux")]
            system_audio_staging: None,
            #[cfg(target_os = "linux")]
            route_watch: Arc::new(SystemAudioRouteWatch::new()),
            #[cfg(any(target_os = "linux", windows))]
            stream_health: std::collections::HashMap::new(),
            #[cfg(target_os = "linux")]
            recording_health: None,
            #[cfg(windows)]
            recording_reconnect: None,
            #[cfg(windows)]
            selection_generation: 0,
            input_id_counter: 0,
            lock_generation: 0,
            state: State::Open(OpenState {
                connecting: None,
                attached: None,
            }),
            last_samples: None,
            senders: Vec::new(),
            error_sender,
            dropped_message_count: Arc::new(AtomicU64::new(0)),
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn new_system_audio(error_sender: flume::Sender<StreamError>) -> Self {
        let mut feed = Self::new(error_sender);
        feed.pulse_input_role = crate::sources::screen_capture::PulseInputRole::SystemAudio;
        feed.system_audio_staging = Some(Arc::new(std::sync::Mutex::new(
            crate::sources::screen_capture::SystemAudioStaging::new(
                crate::sources::screen_capture::SYSTEM_AUDIO_STAGING_HOLD,
            ),
        )));
        feed
    }

    #[cfg(target_os = "linux")]
    fn start_system_audio_route_watch(&self, actor: ActorRef<Self>) {
        let Some(staging) = self.system_audio_staging.clone() else {
            return;
        };
        self.route_watch.ensure_started(
            actor,
            staging,
            self.system_capture_route.clone(),
            self.dropped_message_count.clone(),
        );
    }

    pub fn default_device() -> Option<(String, Device, SupportedStreamConfig)> {
        let host = cpal::default_host();
        #[cfg(target_os = "linux")]
        if let Some((_, device, config)) =
            sound_server_input("default").and_then(|device| get_usable_device(device, None))
        {
            return Some(("default".to_string(), device, config));
        }
        host.default_input_device()
            .and_then(|device| get_usable_device(device, None))
    }

    pub fn list() -> MicrophonesMap {
        Self::list_with_settings(None)
    }

    pub fn list_names() -> Vec<String> {
        list_input_device_names()
    }

    pub fn list_input_summaries() -> Vec<MicrophoneInputSummary> {
        list_input_device_summaries()
    }

    pub fn supported_input_formats(name: &str) -> Result<Vec<MicrophoneDeviceSettings>, String> {
        #[cfg(target_os = "macos")]
        {
            let devices = macos_input_devices();
            let device_id = *devices
                .get(name)
                .ok_or_else(|| format!("Microphone '{name}' is no longer available"))?;
            let channels = macos_input_channel_count(device_id)
                .ok_or_else(|| format!("Microphone '{name}' is no longer available"))?;
            let ranges = macos_available_sample_rate_ranges(device_id).map_err(|status| {
                format!("Could not read microphone formats: OSStatus {status}")
            })?;
            if ranges.is_empty() {
                return Err(format!("Microphone '{name}' is no longer available"));
            }
            Ok(collect_supported_formats(ranges.into_iter().map(
                |(min_rate, max_rate)| (min_rate, max_rate, channels),
            )))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let (device, _) = Self::device_with_settings(name, None)
                .ok_or_else(|| format!("Microphone '{name}' is no longer available"))?;
            let configs = device
                .supported_input_configs()
                .map_err(|error| format!("Could not read microphone formats: {error}"))?;
            Ok(collect_supported_formats(configs.filter_map(|config| {
                ffmpeg_sample_format_for(config.sample_format()).map(|_| {
                    (
                        config.min_sample_rate().0,
                        config.max_sample_rate().0,
                        config.channels(),
                    )
                })
            })))
        }
    }

    /// Whether the input device with this name is still plugged in.
    ///
    /// On Linux, [`Self::list_names`] lists a sound card only if it can open
    /// it, and ALSA hardware PCMs are exclusive: the card a feed is recording
    /// from drops out of that list. A card counts as present for as long as
    /// ALSA still has it, which needs no PCM to be opened.
    ///
    /// That list holds "default" (always), the cards and ALSA's other
    /// software PCMs, so this opens at most the one PCM asked about: a
    /// recording asks every second, and listing opens every device, which
    /// takes a bare-card default from the sound server each time.
    pub fn is_connected(name: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            if name == "default" {
                // Its sound server has an input for it: once none is left
                // (the only microphone unplugged) the recording warns.
                return crate::sources::screen_capture::default_microphone_present();
            }
            if alsa_cards().iter().any(|(_, card)| card == name) {
                return true;
            }
            if !ALSA_SOFTWARE_INPUTS.contains(&name) {
                return false;
            }
            let device = alsa_device(name);
            device.supported_input_configs().is_ok() || device.supported_output_configs().is_ok()
        }
        #[cfg(not(target_os = "linux"))]
        list_input_device_names()
            .iter()
            .any(|listed| listed == name)
    }

    pub fn list_with_settings(settings: Option<&MicrophoneDeviceSettings>) -> MicrophonesMap {
        let host = cpal::default_host();
        let mut device_map = IndexMap::new();

        #[cfg(target_os = "linux")]
        if let Some((_, device, config)) =
            sound_server_input("default").and_then(|device| get_usable_device(device, settings))
        {
            device_map.insert("default".to_string(), (device, config));
        }
        if !device_map.contains_key("default")
            && let Some((name, device, config)) = host
                .default_input_device()
                .and_then(|device| get_usable_device(device, settings))
        {
            device_map.insert(name, (device, config));
        }

        match host.input_devices() {
            Ok(devices) => {
                // The default is already listed: probing it again only reopens it.
                let listed = device_map.keys().cloned().collect::<Vec<_>>();
                for (name, device, config) in devices
                    .filter(|device| !device.name().is_ok_and(|name| listed.contains(&name)))
                    .filter_map(|device| get_usable_device(device, settings))
                {
                    device_map.entry(name).or_insert((device, config));
                }
            }
            Err(error) => {
                error!("Could not access audio input devices: {}", error);
            }
        }

        #[cfg(target_os = "linux")]
        remember_listed_inputs(device_map.keys().cloned().collect());
        device_map
    }

    pub fn device_with_settings(
        label: &str,
        settings: Option<&MicrophoneDeviceSettings>,
    ) -> Option<(Device, SupportedStreamConfig)> {
        let host = cpal::default_host();
        let configure = |device| {
            get_usable_device(device, settings).map(|(_, device, config)| (device, config))
        };
        #[cfg(target_os = "linux")]
        if let Some(device) = sound_server_input(label).and_then(configure) {
            return Some(device);
        }
        // A software PCM's name is its ALSA name: open it directly rather
        // than listing (and so opening) every device to find it.
        #[cfg(target_os = "linux")]
        if label != "default" && ALSA_SOFTWARE_INPUTS.contains(&label) {
            return configure(alsa_device(label));
        }
        if let Some(device) = configure_named_device(
            host.default_input_device(),
            label,
            |device| device.name().ok(),
            configure,
        ) {
            return Some(device);
        }
        let devices = match host.devices() {
            Ok(devices) => devices,
            Err(error) => {
                error!("Could not access audio input devices: {error}");
                return None;
            }
        };
        configure_named_device(devices, label, |device| device.name().ok(), configure)
    }

    #[cfg(target_os = "linux")]
    fn linux_microphone(
        label: &str,
        settings: Option<&MicrophoneDeviceSettings>,
        identity: &std::sync::OnceLock<String>,
    ) -> Option<(Device, SupportedStreamConfig)> {
        if label == "default" {
            // CPAL retains the capture PCM from format probing until stream construction takes it.
            let input = Self::device_with_settings(label, settings);
            if input.is_some()
                && let Some(card_id) = owned_alsa_default_card_id()
            {
                let _ = identity.set(card_id);
            }
            return input;
        }
        if !ALSA_SOFTWARE_INPUTS.contains(&label)
            && let Some(cards) = alsa_cards()
                .into_iter()
                .filter(|(_, name)| name == label)
                .map(|(index, _)| alsa_card_id(index))
                .collect::<Option<Vec<_>>>()
            && let Some(device) = cards.into_iter().find_map(|card_id| {
                let (_, device, config) =
                    get_usable_device(direct_alsa_device(&card_id), settings)?;
                let _ = identity.set(card_id);
                Some((device, config))
            })
        {
            return Some(device);
        }
        Self::device_with_settings(label, settings)
    }

    fn spawn_input_stream(params: StreamSpawnParams) -> (StreamReadyFuture, SyncSender<()>) {
        let StreamSpawnParams {
            #[cfg(any(target_os = "linux", windows))]
            health,
            #[cfg(target_os = "linux")]
            pulse_input_role,
            #[cfg(target_os = "linux")]
            system_stream_cancel,
            #[cfg(target_os = "linux")]
            system_capture_gate,
            #[cfg(target_os = "linux")]
            system_capture_route,
            #[cfg(target_os = "linux")]
            system_audio_staging,
            #[cfg(target_os = "linux")]
            route_watch,
            id,
            label,
            settings,
            setup_cancel,
            setup_slots,
            previous_input,
            #[cfg(target_os = "linux")]
            direct_alsa_reopen,
            actor_ref,
            error_sender,
            dropped_message_count,
            log_action,
        } = params;

        let (ready_tx, ready_rx) = oneshot::channel();
        let (started_tx, started_rx) = oneshot::channel();
        let (done_tx, done_rx) = mpsc::sync_channel(0);

        let ready = bounded_stream_ready(
            async move {
                started_rx
                    .await
                    .unwrap_or(Err(SetInputError::BuildStreamCrashed))?;
                ready_rx
                    .await
                    .unwrap_or(Err(SetInputError::BuildStreamCrashed))
            }
            .boxed(),
            setup_cancel.clone(),
            SETUP_TIMEOUT,
        );

        tokio::spawn(async move {
            let worker = spawn_setup_worker(
                format!("microphone-input-{id}"),
                setup_slots,
                setup_cancel.clone(),
                move |setup_permit| {
                #[cfg(windows)]
                let mut exit_health = StreamExitHealth {
                    health: health.clone(),
                    expected: false,
                };
                #[cfg(target_os = "linux")]
                let _closed = health.closed.clone().drop_guard();
                if setup_cancel.is_cancelled() || ready_tx.is_canceled() {
                    return;
                }
                #[cfg(target_os = "linux")]
                let label = match (pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::Microphone)
                    .then(|| crate::sources::screen_capture::microphone_input_device(&label))
                    .flatten()
                {
                    Some(device) => {
                        info!(
                            "🎤 ALSA '{label}' opens the sound card directly; recording it through the sound server's '{device}' input"
                        );
                        device
                    }
                    None => label,
                };
                #[cfg(target_os = "linux")]
                let input = if let Some(reopen) = &direct_alsa_reopen {
                    let cancelled = || setup_cancel.is_cancelled() || ready_tx.is_canceled();
                    reopen_direct_alsa(
                        &reopen.card_id,
                        || reopen.close(cancelled),
                        |card_id| reopen.default_pcm || alsa_card_present(card_id),
                        cancelled,
                        |card_id| {
                            if reopen.default_pcm {
                                let input = Self::linux_microphone(
                                    &label,
                                    settings.as_ref(),
                                    &health.alsa_card_id,
                                )?;
                                match health.alsa_card_id.get() {
                                    Some(replacement) if replacement != card_id => {
                                        info!(
                                            previous_card = %card_id,
                                            card = %replacement,
                                            "ALSA default now uses another card; following it"
                                        );
                                    }
                                    None => debug!(
                                        previous_card = %card_id,
                                        "ALSA default reopened without a confirmed exclusive card"
                                    ),
                                    _ => {}
                                }
                                return Some(input);
                            }
                            let (_, device, config) =
                                get_usable_device(direct_alsa_device(card_id), settings.as_ref())?;
                            let _ = health.alsa_card_id.set(reopen.card_id.clone());
                            Some((device, config))
                        },
                    )
                } else if pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::Microphone
                {
                    Self::linux_microphone(&label, settings.as_ref(), &health.alsa_card_id)
                } else {
                    Self::device_with_settings(&label, settings.as_ref())
                };
                #[cfg(not(target_os = "linux"))]
                let input = Self::device_with_settings(&label, settings.as_ref());
                let Some((device, config)) = input else {
                    let _ = ready_tx.send(Err(SetInputError::DeviceNotFound));
                    return;
                };
                if setup_cancel.is_cancelled() || ready_tx.is_canceled() {
                    return;
                }
                #[cfg(target_os = "linux")]
                let previous_input = previous_input.filter(|_| direct_alsa_reopen.is_none());
                #[cfg(target_os = "linux")]
                drop(direct_alsa_reopen);
                let sample_format = config.sample_format();
                let (stream_config, buffer_size_frames) =
                    stream_config_with_latency(&config, Some(&label));

                let buffer_size_description = match &stream_config.buffer_size {
                    BufferSize::Default => "default".to_string(),
                    BufferSize::Fixed(frames) => format!(
                        "{} frames (~{:.1}ms)",
                        frames,
                        (*frames as f64 / config.sample_rate().0 as f64) * 1000.0
                    ),
                };

                info!(
                    "🎤 {} stream (id {}, label '{}') with config: rate={}, channels={}, format={:?}, buffer_size={}",
                    log_action.verb(),
                    id,
                    label,
                    config.sample_rate().0,
                    config.channels(),
                    sample_format,
                    buffer_size_description
                );

                let callback_sample_rate = config.sample_rate().0;
                let callback_channels = config.channels();
                let mut sample_rate_estimator =
                    CallbackSampleRateEstimator::new(callback_sample_rate);
                let mut pending_samples = VecDeque::new();
                #[cfg(windows)]
                let mut capture_clock = crate::sources::capture_clock::CaptureClock::new(
                    cap_timestamp::Timestamps::now(),
                );

                #[cfg(target_os = "macos")]
                let input_delay = estimate_input_latency(
                    callback_sample_rate,
                    buffer_size_frames.unwrap_or(1024),
                    Some(&label),
                ).device_latency_secs;

                #[cfg(target_os = "linux")]
                let input_route = match crate::sources::screen_capture::PulseInputRoute::prepare(
                    &label,
                    pulse_input_role,
                ) {
                    Ok(route) => route,
                    Err(error) => {
                        let _ = ready_tx.send(Err(SetInputError::BuildStream(format!(
                            "Could not prepare the Linux audio input route: {error}"
                        ))));
                        return;
                    }
                };
                #[cfg(target_os = "linux")]
                let input_callback_observed = Arc::new(AtomicBool::new(false));
                #[cfg(target_os = "linux")]
                let route_required = input_route.is_some();
                #[cfg(target_os = "linux")]
                let routed_at = Arc::new(std::sync::OnceLock::<cap_timestamp::Timestamps>::new());
                #[cfg(target_os = "linux")]
                enum PreparedLinuxInput {
                    Route(crate::sources::screen_capture::PulseInputRoute),
                    Direct(crate::sources::screen_capture::PendingSystemAudioOutput),
                    Open,
                }
                #[cfg(target_os = "linux")]
                let prepared_input = {
                    use crate::sources::screen_capture::{
                        PendingSystemAudioOutput, SystemAudioStartupAttach,
                        system_audio_startup_attach,
                    };
                    let direct_through_pulse = input_route.is_none()
                        && pulse_input_role
                            == crate::sources::screen_capture::PulseInputRole::SystemAudio
                        && crate::sources::screen_capture::input_runs_through_pulse(&label);
                    match (
                        system_audio_startup_attach(
                            pulse_input_role,
                            input_route.is_some(),
                            direct_through_pulse,
                        ),
                        input_route,
                    ) {
                        (Some(SystemAudioStartupAttach::WatchDirectOutput), _) => {
                            match PendingSystemAudioOutput::snapshot() {
                                Ok(pending) => PreparedLinuxInput::Direct(pending),
                                Err(error) => {
                                    let _ = ready_tx.send(Err(SetInputError::BuildStream(format!(
                                        "Could not inspect the Linux system-audio input: {error}"
                                    ))));
                                    return;
                                }
                            }
                        }
                        (_, Some(route)) => PreparedLinuxInput::Route(route),
                        (_, None) => PreparedLinuxInput::Open,
                    }
                };
                #[cfg(target_os = "linux")]
                if !matches!(prepared_input, PreparedLinuxInput::Open) {
                    sample_rate_estimator.gate.fixed_pulse_rate = true;
                }
                // Only a watched stream holds its samples: nothing would
                // release them on an input the route watch never follows.
                #[cfg(target_os = "linux")]
                let system_audio_staging = system_audio_staging
                    .filter(|_| !matches!(prepared_input, PreparedLinuxInput::Open));

                if setup_cancel.is_cancelled() || ready_tx.is_canceled() {
                    return;
                }
                if let Some(previous_input) = previous_input {
                    let _ = previous_input.send(());
                }
                let stream = match device.build_input_stream_raw(
                    &stream_config,
                    sample_format,
                    {
                        let actor_ref = actor_ref.clone();
                        #[cfg(target_os = "linux")]
                        let input_callback_observed = input_callback_observed.clone();
                        #[cfg(target_os = "linux")]
                        let routed_at = routed_at.clone();
                        #[cfg(target_os = "linux")]
                        let system_stream_cancel = system_stream_cancel.clone();
                        #[cfg(target_os = "linux")]
                        let system_capture_gate = system_capture_gate.clone();
                        #[cfg(target_os = "linux")]
                        let system_audio_staging = system_audio_staging.clone();
                        #[cfg(target_os = "linux")]
                        let mut pending_capture = VecDeque::new();
                        #[cfg(target_os = "linux")]
                        let dropped_message_count = dropped_message_count.clone();
                        let mut callback_count = 0u64;
                        let mut enqueue_failures = EnqueueFailureLog::default();
                        #[cfg(target_os = "linux")]
                        let mut delivery_clock = sample_rate_estimator
                            .gate
                            .fixed_pulse_rate
                            .then(SteadyDeliveryClock::default);
                        #[cfg(target_os = "linux")]
                        let mut delivery_epoch = 0;
                        move |data, info| {
                            #[cfg(windows)]
                            register_microphone_callback_thread();
                            #[cfg(target_os = "linux")]
                            if system_stream_cancel.is_cancelled() {
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            let callback_received = Instant::now();
                            let frame_count = callback_frame_count(
                                data.bytes().len(),
                                data.sample_format(),
                                callback_channels,
                            );
                            let input_timestamp = info.timestamp();
                            let capture = first_sample_time(input_timestamp, cfg!(target_os = "macos"));
                            let effective_sample_rate =
                                sample_rate_estimator.sample_rate_for(capture, frame_count);

                            if callback_count == 0 {
                                #[cfg(target_os = "linux")]
                                input_callback_observed.store(true, Ordering::Release);
                                info!(
                                    "🎤 First audio callback - data size: {} bytes, frames: {}, format: {:?}, rate: {}",
                                    data.bytes().len(),
                                    frame_count,
                                    data.sample_format(),
                                    effective_sample_rate.sample_rate
                                );
                            }
                            callback_count += 1;

                            #[cfg(target_os = "macos")]
                            let timestamp = core_audio_capture_time(Timestamp::from_cpal(capture), input_delay);
                            #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
                            let timestamp = Timestamp::from_cpal(capture);
                            #[cfg(target_os = "linux")]
                            let capture_delay = input_timestamp.callback.duration_since(&capture);
                            #[cfg(target_os = "linux")]
                            if !audio_follows_confirmed_route(
                                callback_received,
                                capture_delay,
                                route_required,
                                routed_at.get().copied(),
                            ) {
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            let capture_gate = system_capture_gate.lock().unwrap().clone();
                            #[cfg(target_os = "linux")]
                            if !capture_gate.open.load(Ordering::Acquire) {
                                pending_samples.clear();
                                pending_capture.clear();
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            let capture_epoch = capture_gate.epoch.load(Ordering::Acquire);
                            #[cfg(target_os = "linux")]
                            if !capture_gate.open.load(Ordering::Acquire)
                                || capture_gate.epoch.load(Ordering::Acquire) != capture_epoch
                            {
                                pending_samples.clear();
                                pending_capture.clear();
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            if !sample_follows_route_resume(
                                &capture_gate.resume,
                                callback_received,
                                capture_delay,
                            ) {
                                return;
                            }
                            #[cfg(target_os = "linux")]
                            let captured_at = capture_delay
                                .and_then(|delay| callback_received.checked_sub(delay))
                                .unwrap_or(callback_received);
                            #[cfg(not(target_os = "linux"))]
                            let captured_at = Instant::now();
                            #[cfg(target_os = "linux")]
                            let timestamp = match delivery_clock.as_mut() {
                                Some(clock) => {
                                    if capture_epoch != delivery_epoch {
                                        *clock = SteadyDeliveryClock::default();
                                        delivery_epoch = capture_epoch;
                                    }
                                    clock.timestamp(
                                        callback_received,
                                        frame_count,
                                        effective_sample_rate.sample_rate,
                                    )
                                }
                                None => alsa_capture_time(callback_received, capture_delay),
                            };
                            #[cfg(windows)]
                            let timestamp = capture_clock.timestamp(
                                Timestamp::from_cpal(capture),
                                Instant::now(),
                                Duration::from_secs_f64(
                                    frame_count as f64
                                        / f64::from(effective_sample_rate.sample_rate.max(1)),
                                ),
                            );
                            let samples = MicrophoneSamples {
                                stream_id: id,
                                data: data.bytes().to_vec(),
                                format: data.sample_format(),
                                sample_rate: effective_sample_rate.sample_rate,
                                channels: callback_channels,
                                info: info.clone(),
                                timestamp,
                                #[cfg(target_os = "linux")]
                                capture_epoch,
                            };

                            let mut forward = |captured_at: Instant, samples: MicrophoneSamples| {
                                #[cfg(target_os = "linux")]
                                if let Some(staging) = &system_audio_staging {
                                    let _ = staging.lock().unwrap().push(captured_at, samples);
                                    return;
                                }
                                #[cfg(not(target_os = "linux"))]
                                let _ = captured_at;
                                enqueue_microphone_samples(
                                    &actor_ref,
                                    &dropped_message_count,
                                    &mut enqueue_failures,
                                    samples,
                                );
                            };

                            if !effective_sample_rate.settled {
                                pending_samples.push_back(samples);
                                #[cfg(target_os = "linux")]
                                pending_capture.push_back(captured_at);
                                if pending_samples.len() >= SAMPLE_RATE_ESTIMATE_MAX_PENDING {
                                    let sample_rate = sample_rate_estimator.force_current();
                                    prepare_pending_samples(&mut pending_samples, sample_rate);
                                    while let Some(pending) = pending_samples.pop_front() {
                                        #[cfg(target_os = "linux")]
                                        let pending_at =
                                            pending_capture.pop_front().unwrap_or(captured_at);
                                        #[cfg(not(target_os = "linux"))]
                                        let pending_at = captured_at;
                                        forward(pending_at, pending);
                                    }
                                }
                                return;
                            }

                            prepare_pending_samples(
                                &mut pending_samples,
                                effective_sample_rate.sample_rate,
                            );
                            while let Some(pending) = pending_samples.pop_front() {
                                #[cfg(target_os = "linux")]
                                let pending_at = pending_capture.pop_front().unwrap_or(captured_at);
                                #[cfg(not(target_os = "linux"))]
                                let pending_at = captured_at;
                                forward(pending_at, pending);
                            }

                            forward(captured_at, samples);
                        }
                    },
                    microphone_stream_error_handler(error_sender, {
                        #[cfg(target_os = "linux")]
                        let actor = actor_ref.clone();
                        #[cfg(target_os = "linux")]
                        let cancel = system_stream_cancel.clone();
                        move |_error: &StreamError| {
                            #[cfg(windows)]
                            record_stream_error(&health, _error);
                            #[cfg(target_os = "linux")]
                            health.failed.store(true, Ordering::Release);
                            #[cfg(target_os = "linux")]
                            if pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio
                                && !cancel.is_cancelled()
                            {
                                let _ = actor.tell(SystemInputFailed { id }).try_send();
                            }
                        }
                    }),
                    None,
                ) {
                    Ok(stream) => stream,
                    Err(e) => {
                        let _ = ready_tx.send(Err(SetInputError::BuildStream(e.to_string())));
                        return;
                    }
                };

                if setup_cancel.is_cancelled() || ready_tx.is_canceled() {
                    return;
                }
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(SetInputError::PlayStream(e.to_string())));
                    return;
                }

                #[cfg(target_os = "linux")]
                {
                    use crate::sources::screen_capture::SystemAudioStartupAttach;
                    let source_output = match prepared_input {
                        PreparedLinuxInput::Route(route) => {
                            match route.apply(&input_callback_observed, &system_stream_cancel) {
                                Ok(source_output)
                                    if crate::sources::screen_capture::system_audio_startup_attach(
                                        pulse_input_role,
                                        true,
                                        false,
                                    ) == Some(SystemAudioStartupAttach::FollowPreparedRoute) =>
                                {
                                    Some(source_output)
                                }
                                Ok(_) => None,
                                Err(error) => {
                                    let _ =
                                        ready_tx.send(Err(SetInputError::BuildStream(format!(
                                            "Could not confirm the Linux audio input route: {error}"
                                        ))));
                                    return;
                                }
                            }
                        }
                        PreparedLinuxInput::Direct(pending) => {
                            match pending
                                .started_output(&input_callback_observed, &system_stream_cancel)
                            {
                                Ok(source_output) => Some(source_output),
                                Err(error) => {
                                    let _ =
                                        ready_tx.send(Err(SetInputError::BuildStream(format!(
                                            "Could not confirm the Linux system-audio input: {error}"
                                        ))));
                                    return;
                                }
                            }
                        }
                        PreparedLinuxInput::Open => None,
                    };
                    if let Some(source_output) = source_output {
                        *system_capture_route.lock().unwrap() =
                            Some(crate::sources::screen_capture::SystemAudioCaptureRoute {
                                stream_id: id,
                                source_output,
                            });
                        if let Some(staging) = system_audio_staging.clone() {
                            staging.lock().unwrap().note_attached(Instant::now());
                            // The startup observer waits for a released sample.
                            // Lock is what used to start these checks, and it
                            // runs only after that wait, so the watcher has to
                            // be running before the stream reports ready. A
                            // named monitor never builds a PulseInputRoute.
                            route_watch.ensure_started(
                                actor_ref.clone(),
                                staging,
                                system_capture_route.clone(),
                                dropped_message_count.clone(),
                            );
                        }
                    }
                }

                #[cfg(target_os = "linux")]
                let _ = routed_at.set(cap_timestamp::Timestamps::now());
                #[cfg(target_os = "linux")]
                if system_stream_cancel.is_cancelled() {
                    return;
                }

                if ready_tx.send(Ok((config, buffer_size_frames))).is_err() {
                    return;
                }
                drop(setup_permit);

                match done_rx.recv() {
                    Ok(_) => debug!("Microphone actor shut down, ending stream"),
                    Err(_) => debug!("Microphone shutdown signal channel closed, ending stream"),
                }
                #[cfg(windows)]
                {
                    exit_health.expected = true;
                }
                },
            )
            .await;
            let _ = started_tx.send(worker);
        });

        (ready, done_tx)
    }
}

fn configure_named_device<T, C>(
    devices: impl IntoIterator<Item = T>,
    label: &str,
    mut name: impl FnMut(&T) -> Option<String>,
    mut configure: impl FnMut(T) -> Option<C>,
) -> Option<C> {
    devices.into_iter().find_map(|device| {
        (name(&device).as_deref() == Some(label))
            .then(|| configure(device))
            .flatten()
    })
}

fn get_usable_device(
    device: Device,
    settings: Option<&MicrophoneDeviceSettings>,
) -> Option<(String, Device, SupportedStreamConfig)> {
    let device_name_for_logging = device.name().ok();

    let native_rate = device
        .default_input_config()
        .ok()
        .map(|c| c.sample_rate().0)
        .unwrap_or(48_000);
    let preferred_rate = cpal::SampleRate(native_rate);

    let result = device
        .supported_input_configs()
        .map_err(|error| {
            error!(
                "Error getting supported input configs for device {:?}: {}",
                device_name_for_logging, error
            );
            error
        })
        .ok()
        .and_then(|configs| {
            let mut configs = configs.collect::<Vec<_>>();

            configs.sort_by(|a, b| {
                b.sample_format()
                    .sample_size()
                    .cmp(&a.sample_format().sample_size())
                    .then(b.max_sample_rate().cmp(&a.max_sample_rate()))
            });

            if let Some(settings) = settings
                && let Some(config) = select_preferred_config(&configs, settings)
            {
                return Some(config);
            }

            if let Some(config) = configs.iter().find(|config| {
                ffmpeg_sample_format_for(config.sample_format()).is_some()
                    && config.min_sample_rate().0 <= preferred_rate.0
                    && config.max_sample_rate().0 >= preferred_rate.0
            }) {
                return Some(config.with_sample_rate(preferred_rate));
            }

            configs.into_iter().find_map(|config| {
                ffmpeg_sample_format_for(config.sample_format())
                    .map(|_| config.with_sample_rate(select_sample_rate(&config)))
            })
        });

    result.and_then(|config| device.name().ok().map(|name| (name, device, config)))
}

fn select_preferred_config(
    configs: &[SupportedStreamConfigRange],
    settings: &MicrophoneDeviceSettings,
) -> Option<SupportedStreamConfig> {
    let rate = settings.sample_rate.map(cpal::SampleRate);
    let compatible_configs = configs
        .iter()
        .filter(|config| ffmpeg_sample_format_for(config.sample_format()).is_some())
        .collect::<Vec<_>>();

    let find_config = |channels: Option<u16>, rate: Option<cpal::SampleRate>| {
        compatible_configs.iter().find(|config| {
            channels.is_none_or(|channels| config.channels() == channels)
                && rate.is_none_or(|rate| {
                    config.min_sample_rate().0 <= rate.0 && config.max_sample_rate().0 >= rate.0
                })
        })
    };

    let config = find_config(settings.channels, rate)
        .or_else(|| rate.and_then(|rate| find_config(None, Some(rate))))
        .or_else(|| {
            settings
                .channels
                .and_then(|channels| find_config(Some(channels), None))
        })?;
    let sample_rate = rate
        .filter(|rate| supports_sample_rate(config, *rate))
        .unwrap_or_else(|| select_sample_rate(config));

    config.try_with_sample_rate(sample_rate)
}

fn supports_sample_rate(config: &SupportedStreamConfigRange, rate: cpal::SampleRate) -> bool {
    config.min_sample_rate().0 <= rate.0 && rate.0 <= config.max_sample_rate().0
}

fn select_sample_rate(config: &SupportedStreamConfigRange) -> cpal::SampleRate {
    const PREFERRED_RATES: [u32; 2] = [48_000, 44_100];

    for rate in PREFERRED_RATES {
        if config.min_sample_rate().0 <= rate && config.max_sample_rate().0 >= rate {
            return cpal::SampleRate(rate);
        }
    }

    cpal::SampleRate(config.max_sample_rate().0)
}

const TARGET_LATENCY_MS: u32 = 35;
const MIN_LATENCY_MS: u32 = 10;
const MAX_LATENCY_MS: u32 = 120;
const ABS_MIN_BUFFER_FRAMES: u32 = 128;

const WIRELESS_TARGET_LATENCY_MS: u32 = 80;
const WIRELESS_MIN_LATENCY_MS: u32 = 50;
const WIRELESS_MAX_LATENCY_MS: u32 = 200;

// CPAL a8c4b41 puts AUHAL's first-frame host time in callback, then
// subtracts a guessed extra buffer for capture. WASAPI uses the packet's
// QPC timestamp directly and ALSA already subtracts its queue depth.
fn first_sample_time(
    timestamp: cpal::InputStreamTimestamp,
    core_audio: bool,
) -> cpal::StreamInstant {
    if core_audio {
        timestamp.callback
    } else {
        timestamp.capture
    }
}

#[cfg(any(target_os = "macos", test))]
fn core_audio_capture_time(host: Timestamp, device_delay_secs: f64) -> Timestamp {
    let delay = Duration::try_from_secs_f64(device_delay_secs)
        .unwrap_or_default()
        .min(Duration::from_millis(500));
    host - delay
}

#[cfg(any(target_os = "linux", test))]
fn alsa_capture_time(received: Instant, delay: Option<Duration>) -> Timestamp {
    let captured = delay
        .filter(|delay| *delay <= Duration::from_millis(500))
        .and_then(|delay| received.checked_sub(delay))
        .unwrap_or(received);
    Timestamp::Instant(captured)
}

fn stream_config_with_latency(
    config: &SupportedStreamConfig,
    device_name: Option<&str>,
) -> (cpal::StreamConfig, Option<u32>) {
    let mut stream_config: cpal::StreamConfig = config.clone().into();
    let buffer_size_frames = if uses_default_microphone_buffer(device_name) {
        None
    } else {
        desired_buffer_size_frames(config, device_name)
    };

    if let Some(frames) = buffer_size_frames {
        stream_config.buffer_size = BufferSize::Fixed(frames);
    }

    (stream_config, buffer_size_frames)
}

fn uses_default_microphone_buffer(device_name: Option<&str>) -> bool {
    cfg!(target_os = "linux")
        && device_name.is_some_and(|name| {
            ["default", "pulse", "pipewire"]
                .iter()
                .any(|backend| name.eq_ignore_ascii_case(backend))
        })
}

fn desired_buffer_size_frames(
    config: &SupportedStreamConfig,
    device_name: Option<&str>,
) -> Option<u32> {
    match config.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => {
            let sample_rate = config.sample_rate().0;

            if sample_rate == 0 || *max == 0 {
                return None;
            }

            let latency_info = estimate_input_latency(sample_rate, 1024, device_name);
            let is_wireless = latency_info.transport.is_wireless();

            let (target_ms, min_ms, max_ms) = if is_wireless {
                info!(
                    "Detected wireless microphone '{}', using extended buffer settings",
                    device_name.unwrap_or("unknown")
                );
                (
                    WIRELESS_TARGET_LATENCY_MS,
                    WIRELESS_MIN_LATENCY_MS,
                    WIRELESS_MAX_LATENCY_MS,
                )
            } else {
                (TARGET_LATENCY_MS, MIN_LATENCY_MS, MAX_LATENCY_MS)
            };

            let desired = latency_ms_to_frames(sample_rate, target_ms);
            let min_latency_frames = latency_ms_to_frames(sample_rate, min_ms);
            let max_latency_frames = latency_ms_to_frames(sample_rate, max_ms);

            let desired = desired.clamp(min_latency_frames, max_latency_frames);
            let device_max = *max;
            let device_min = ABS_MIN_BUFFER_FRAMES.min(device_max).max(*min);

            Some(desired.clamp(device_min, device_max))
        }
        cpal::SupportedBufferSize::Unknown => None,
    }
}

fn latency_ms_to_frames(sample_rate: u32, milliseconds: u32) -> u32 {
    let frames = (sample_rate as u64 * milliseconds as u64) / 1_000;
    frames.max(1) as u32
}

#[cfg(target_os = "linux")]
struct SystemAudioHold {
    staging: Arc<
        std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
    >,
    route: Arc<std::sync::Mutex<Option<crate::sources::screen_capture::SystemAudioCaptureRoute>>>,
}

#[cfg(target_os = "linux")]
impl SystemAudioHold {
    fn flush_confirmed(
        &self,
        expected: Option<crate::sources::screen_capture::SystemAudioCaptureRoute>,
        is_monitor: impl FnOnce(u32) -> bool,
    ) -> Vec<MicrophoneSamples> {
        use crate::sources::screen_capture::SystemAudioRouteCheck;

        let check_started = Instant::now();
        let on_monitor = expected.is_some_and(|route| is_monitor(route.source_output));
        // A blocking route query can finish after the capture task timed out.
        let current = self.route.lock().unwrap();
        if *current != expected {
            return Vec::new();
        }
        let check = if on_monitor {
            SystemAudioRouteCheck::OnMonitor { check_started }
        } else {
            SystemAudioRouteCheck::NotOnMonitor {
                observed_at: Instant::now(),
            }
        };
        self.staging.lock().unwrap().observe(check)
    }
}

#[derive(Reply)]
pub struct MicrophoneFeedLock {
    #[cfg(windows)]
    generation: u64,
    #[cfg(target_os = "linux")]
    source_health: RecordingSourceHealth,
    #[cfg(target_os = "linux")]
    system_audio_hold: Option<Arc<SystemAudioHold>>,
    actor: ActorRef<MicrophoneFeed>,
    config: SupportedStreamConfig,
    audio_info: AudioInfo,
    buffer_size_frames: Option<u32>,
    drop_tx: Option<oneshot::Sender<()>>,
    device_name: String,
    // Recording-scoped mute. The stream keeps flowing at its normal cadence —
    // the recording source zeroes sample payloads while this is set — so
    // timestamps, resampler state, and the muxer timeline are untouched by
    // muting. A fresh lock (i.e. every new recording) always starts unmuted.
    recording_muted: Arc<AtomicBool>,
    _token: Arc<()>,
}

impl MicrophoneFeedLock {
    #[cfg(windows)]
    pub(crate) fn recording_subscription(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Arc<RecordingSubscription> {
        RecordingSubscription::new(self.generation, cancel)
    }

    #[cfg(windows)]
    pub(crate) async fn attach_recording_subscription(
        &self,
        subscription: Arc<RecordingSubscription>,
        sender: flume::Sender<MicrophoneSamples>,
        health_tx: HealthSender,
        label: String,
    ) -> anyhow::Result<()> {
        self.actor
            .ask(AttachRecordingSubscription {
                subscription,
                sender,
                health_tx,
                label,
            })
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    #[cfg(windows)]
    pub(crate) async fn detach_recording_subscription(
        &self,
        subscription: Arc<RecordingSubscription>,
    ) -> anyhow::Result<()> {
        self.actor
            .ask(DetachRecordingSubscription(subscription))
            .await
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    #[cfg(windows)]
    pub(crate) async fn reconnect_recording_subscription(
        &self,
        subscription: Arc<RecordingSubscription>,
        settings: MicrophoneDeviceSettings,
    ) -> Result<BoxFuture<'static, Result<SupportedStreamConfig, SetInputError>>, SetInputError>
    {
        self.actor
            .ask(ReconnectRecordingSubscription {
                subscription,
                label: self.device_name.clone(),
                settings,
            })
            .await
            .map_err(|error| SetInputError::BuildStream(format!("{error}")))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn source_health(&self) -> RecordingSourceHealth {
        self.source_health.clone()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn has_system_audio_hold(&self) -> bool {
        self.system_audio_hold.is_some()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn retire_system_audio_route(&self) {
        if let Some(hold) = &self.system_audio_hold {
            *hold.route.lock().unwrap() = None;
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn flush_confirmed_system_audio(&self) {
        let Some(hold) = self.system_audio_hold.clone() else {
            return;
        };
        let expected = *hold.route.lock().unwrap();
        let released = tokio::task::spawn_blocking(move || {
            hold.flush_confirmed(
                expected,
                crate::sources::screen_capture::system_audio_output_is_monitor,
            )
        })
        .await
        .unwrap_or_default();
        for sample in released {
            let _ = self.actor.tell(sample).await;
        }
    }

    pub fn config(&self) -> &SupportedStreamConfig {
        &self.config
    }

    pub fn audio_info(&self) -> AudioInfo {
        self.audio_info
    }

    pub fn buffer_size_frames(&self) -> Option<u32> {
        self.buffer_size_frames
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    pub async fn dropped_message_count(&self) -> u64 {
        self.actor.ask(GetDroppedMessageCount).await.unwrap_or(0)
    }

    pub fn set_recording_muted(&self, muted: bool) {
        self.recording_muted.store(muted, Ordering::Relaxed);
    }

    pub fn is_recording_muted(&self) -> bool {
        self.recording_muted.load(Ordering::Relaxed)
    }

    pub fn recording_muted_handle(&self) -> Arc<AtomicBool> {
        self.recording_muted.clone()
    }
}

impl Deref for MicrophoneFeedLock {
    type Target = ActorRef<MicrophoneFeed>;

    fn deref(&self) -> &Self::Target {
        &self.actor
    }
}

impl Drop for MicrophoneFeedLock {
    fn drop(&mut self) {
        if let Some(drop_tx) = self.drop_tx.take() {
            let _ = drop_tx.send(());
        }
    }
}

// Public Requests

pub struct SetInput {
    pub label: String,
    pub settings: Option<MicrophoneDeviceSettings>,
}

pub struct CheckInput(pub String);

impl Message<CheckInput> for MicrophoneFeed {
    type Reply = bool;

    async fn handle(&mut self, msg: CheckInput, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
        let State::Open(OpenState {
            connecting: None,
            attached: Some(attached),
        }) = &self.state
        else {
            return false;
        };
        attached.label == msg.0
            && self.last_samples.is_some_and(|(id, received)| {
                id == attached.id && received.elapsed() < Duration::from_millis(250)
            })
    }
}

pub struct RemoveInput;

pub struct AddSender(pub flume::Sender<MicrophoneSamples>);

pub struct RemoveSender(pub flume::Sender<MicrophoneSamples>);

pub struct AddRecordingSender {
    pub sender: flume::Sender<MicrophoneSamples>,
    pub health_tx: HealthSender,
    pub label: String,
}

pub struct Lock;

pub struct GetDroppedMessageCount;

// Private Events

struct InputConnected {
    id: u32,
    label: String,
    config: SupportedStreamConfig,
    buffer_size_frames: Option<u32>,
    done_tx: SyncSender<()>,
}

struct LockedInputReconnected {
    previous_id: u32,
    generation: u64,
    id: u32,
    label: String,
    config: SupportedStreamConfig,
    buffer_size_frames: Option<u32>,
    done_tx: mpsc::SyncSender<()>,
}

#[cfg(target_os = "linux")]
struct SystemInputFailed {
    id: u32,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
struct ReconnectSystemInput {
    id: u32,
    generation: u64,
}

#[cfg(target_os = "linux")]
struct SystemReconnectFailed {
    id: u32,
    generation: u64,
    /// The rebuild found nothing to open (see [`rebuild_found_no_device`]).
    device_gone: bool,
}

struct InputConnectFailed {
    id: u32,
}

struct Unlock {
    generation: u64,
}

#[derive(Clone, Copy)]
enum StreamLogAction {
    Build,
    Rebuild,
}

impl StreamLogAction {
    fn verb(&self) -> &'static str {
        match self {
            Self::Build => "Building",
            Self::Rebuild => "Rebuilding",
        }
    }
}

struct StreamSpawnParams {
    #[cfg(any(target_os = "linux", windows))]
    health: Arc<StreamHealth>,
    #[cfg(target_os = "linux")]
    pulse_input_role: crate::sources::screen_capture::PulseInputRole,
    #[cfg(target_os = "linux")]
    system_stream_cancel: tokio_util::sync::CancellationToken,
    #[cfg(target_os = "linux")]
    system_capture_gate: Arc<std::sync::Mutex<Arc<SystemCaptureGate>>>,
    #[cfg(target_os = "linux")]
    system_capture_route:
        Arc<std::sync::Mutex<Option<crate::sources::screen_capture::SystemAudioCaptureRoute>>>,
    #[cfg(target_os = "linux")]
    system_audio_staging: Option<
        Arc<
            std::sync::Mutex<crate::sources::screen_capture::SystemAudioStaging<MicrophoneSamples>>,
        >,
    >,
    #[cfg(target_os = "linux")]
    route_watch: Arc<SystemAudioRouteWatch>,
    id: u32,
    label: String,
    settings: Option<MicrophoneDeviceSettings>,
    setup_cancel: tokio_util::sync::CancellationToken,
    setup_slots: Arc<tokio::sync::Semaphore>,
    previous_input: Option<SyncSender<()>>,
    #[cfg(target_os = "linux")]
    direct_alsa_reopen: Option<DirectAlsaReopen>,
    actor_ref: ActorRef<MicrophoneFeed>,
    error_sender: flume::Sender<StreamError>,
    dropped_message_count: Arc<AtomicU64>,
    log_action: StreamLogAction,
}

// Impls

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("FeedLocked")]
pub struct FeedLockedError;

#[derive(Clone, Debug, thiserror::Error)]
pub enum SetInputError {
    #[error(transparent)]
    Locked(#[from] FeedLockedError),
    #[error("DeviceNotFound")]
    DeviceNotFound,
    #[error("BuildStreamCrashed")]
    BuildStreamCrashed,
    #[error("Microphone setup was cancelled by a newer selection")]
    SetupCancelled,
    #[error("Timed out opening the microphone. Reconnect it or choose another microphone.")]
    SetupTimedOut,
    // we use strings for these as the cpal errors aren't Clone
    #[error("BuildStream: {0}")]
    BuildStream(String),
    #[error("PlayStream: {0}")]
    PlayStream(String),
}

impl Message<SetInput> for MicrophoneFeed {
    type Reply =
        Result<BoxFuture<'static, Result<SupportedStreamConfig, SetInputError>>, SetInputError>;

    async fn handle(&mut self, msg: SetInput, ctx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        self.set_input(msg, ctx.actor_ref())
    }
}

impl MicrophoneFeed {
    fn set_input(
        &mut self,
        msg: SetInput,
        actor_ref: ActorRef<Self>,
    ) -> Result<BoxFuture<'static, Result<SupportedStreamConfig, SetInputError>>, SetInputError>
    {
        trace!("MicrophoneFeed.SetInput('{}')", &msg.label);

        match &mut self.state {
            State::Open(state) => {
                #[cfg(target_os = "linux")]
                {
                    self.alsa_reconnect = None;
                }
                #[cfg(target_os = "linux")]
                let direct_alsa_reopen = state.attached.as_ref().and_then(|attached| {
                    DirectAlsaReopen::for_attachment(&self.stream_health, attached, &msg.label)
                });
                let id = self.input_id_counter;
                self.input_id_counter += 1;

                let label = msg.label.clone();

                #[cfg(target_os = "linux")]
                if self.pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::SystemAudio
                {
                    self.system_stream_cancel.cancel();
                    self.system_stream_cancel = tokio_util::sync::CancellationToken::new();
                }
                #[cfg(windows)]
                {
                    self.selection_generation = self.selection_generation.wrapping_add(1);
                    self.recording_reconnect = None;
                }
                let actor_ref = actor_ref.clone();
                let setup_cancel = tokio_util::sync::CancellationToken::new();
                #[cfg(any(target_os = "linux", windows))]
                let health = {
                    let health = Arc::new(StreamHealth::new(id));
                    self.stream_health
                        .retain(|key, _| state.attached.as_ref().is_some_and(|v| v.id == *key));
                    let _ = self.stream_health.insert(id, health.clone());
                    health
                };
                let (ready_future, done_tx) = Self::spawn_input_stream(StreamSpawnParams {
                    #[cfg(any(target_os = "linux", windows))]
                    health,
                    #[cfg(target_os = "linux")]
                    pulse_input_role: self.pulse_input_role,
                    #[cfg(target_os = "linux")]
                    system_stream_cancel: self.system_stream_cancel.clone(),
                    #[cfg(target_os = "linux")]
                    system_capture_gate: self.system_capture_gate.clone(),
                    #[cfg(target_os = "linux")]
                    system_capture_route: self.system_capture_route.clone(),
                    #[cfg(target_os = "linux")]
                    system_audio_staging: self.system_audio_staging.clone(),
                    #[cfg(target_os = "linux")]
                    route_watch: self.route_watch.clone(),
                    id,
                    label: label.clone(),
                    settings: msg.settings,
                    setup_cancel: setup_cancel.clone(),
                    setup_slots: self.setup_slots.clone(),
                    previous_input: None,
                    #[cfg(target_os = "linux")]
                    direct_alsa_reopen,
                    actor_ref: actor_ref.clone(),
                    error_sender: self.error_sender.clone(),
                    dropped_message_count: self.dropped_message_count.clone(),
                    log_action: StreamLogAction::Build,
                });
                let ready = ready_future.shared();

                state.connecting = Some(ConnectingState {
                    id,
                    _cancel_setup: Some(setup_cancel.drop_guard()),
                    ready: {
                        let done_tx = done_tx.clone();
                        ready
                            .clone()
                            .map({
                                let label = label.clone();
                                move |v| {
                                    let label = label.clone();
                                    v.map(|(config, buffer_size_frames)| InputConnected {
                                        id,
                                        label,
                                        config,
                                        buffer_size_frames,
                                        done_tx,
                                    })
                                }
                            })
                            .boxed()
                    },
                });

                tokio::spawn({
                    let ready = ready.clone();
                    let actor = actor_ref.clone();
                    let done_tx = done_tx.clone();
                    let label = label.clone();
                    async move {
                        match ready.await {
                            Ok((config, buffer_size_frames)) => {
                                let _ = actor
                                    .tell(InputConnected {
                                        id,
                                        label,
                                        config,
                                        buffer_size_frames,
                                        done_tx,
                                    })
                                    .await;
                            }
                            Err(_) => {
                                let _ = actor.tell(InputConnectFailed { id }).await;
                            }
                        }
                    }
                });

                let ready_for_return = ready
                    .clone()
                    .map(|result| result.map(|(config, _)| config))
                    .boxed();

                Ok(ready_for_return)
            }
            State::Locked { inner, .. } => {
                if inner.label != msg.label {
                    return Err(SetInputError::Locked(FeedLockedError));
                }

                #[cfg(windows)]
                if let Some(pending) = &self.recording_reconnect
                    && pending.generation == self.lock_generation
                    && pending.previous_id == inner.id
                    && pending.label == msg.label
                {
                    return Ok(pending
                        .ready
                        .clone()
                        .map(|result| result.map(|(config, _)| config))
                        .boxed());
                }

                #[cfg(target_os = "linux")]
                if let Some(pending) = &self.system_reconnect
                    && pending.generation == self.lock_generation
                    && pending.label == msg.label
                {
                    return Ok(pending
                        .ready
                        .clone()
                        .map(|result| result.map(|(config, _)| config))
                        .boxed());
                }

                let label = msg.label.clone();

                #[cfg(target_os = "linux")]
                if let Some(pending) = &self.alsa_reconnect {
                    return Ok(pending
                        .ready
                        .clone()
                        .map(|result| result.map(|(config, _)| config))
                        .boxed());
                }

                #[cfg(target_os = "linux")]
                let direct_alsa_reopen =
                    DirectAlsaReopen::for_attachment(&self.stream_health, inner, &label);
                let new_id = self.input_id_counter;
                self.input_id_counter += 1;

                let previous_id = inner.id;
                let generation = self.lock_generation;
                #[cfg(target_os = "linux")]
                if self.pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::SystemAudio
                {
                    self.system_stream_cancel.cancel();
                    self.system_stream_cancel = tokio_util::sync::CancellationToken::new();
                }
                #[cfg(any(target_os = "linux", windows))]
                let health = {
                    let health = Arc::new(StreamHealth::new(new_id));
                    self.stream_health.retain(|key, _| *key == inner.id);
                    let _ = self.stream_health.insert(new_id, health.clone());
                    #[cfg(target_os = "linux")]
                    if let Some(recording) = &self.recording_health {
                        recording.begin_reconnect(generation, health.clone());
                    }
                    health
                };
                let actor_ref = actor_ref.clone();
                #[cfg(windows)]
                let windows_health = health.clone();
                let setup_cancel = tokio_util::sync::CancellationToken::new();
                #[cfg(target_os = "linux")]
                let alsa_cancel = direct_alsa_reopen
                    .as_ref()
                    .map(|_| setup_cancel.clone().drop_guard());
                let (ready_future, done_tx) = Self::spawn_input_stream(StreamSpawnParams {
                    #[cfg(any(target_os = "linux", windows))]
                    health,
                    #[cfg(target_os = "linux")]
                    pulse_input_role: self.pulse_input_role,
                    #[cfg(target_os = "linux")]
                    system_stream_cancel: self.system_stream_cancel.clone(),
                    #[cfg(target_os = "linux")]
                    system_capture_gate: self.system_capture_gate.clone(),
                    #[cfg(target_os = "linux")]
                    system_capture_route: self.system_capture_route.clone(),
                    #[cfg(target_os = "linux")]
                    system_audio_staging: self.system_audio_staging.clone(),
                    #[cfg(target_os = "linux")]
                    route_watch: self.route_watch.clone(),
                    id: new_id,
                    label: label.clone(),
                    settings: msg.settings,
                    setup_cancel,
                    setup_slots: self.setup_slots.clone(),
                    previous_input: Some(inner.done_tx.clone()),
                    #[cfg(target_os = "linux")]
                    direct_alsa_reopen,
                    actor_ref: actor_ref.clone(),
                    error_sender: self.error_sender.clone(),
                    dropped_message_count: self.dropped_message_count.clone(),
                    log_action: StreamLogAction::Rebuild,
                });
                #[cfg(target_os = "linux")]
                let ready_future = if self.pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::SystemAudio
                {
                    cancellable_system_stream_ready(ready_future, self.system_stream_cancel.clone())
                } else {
                    ready_future
                };
                // Asked once per rebuild, so the recording's health and the
                // failed-rebuild report below agree while devices change.
                #[cfg(target_os = "linux")]
                let present = {
                    let label = label.clone();
                    let answer = Arc::new(std::sync::OnceLock::new());
                    move || *answer.get_or_init(|| Self::is_connected(&label))
                };
                #[cfg(target_os = "linux")]
                let ready_future = if let Some(health) = &self.recording_health {
                    health.observe_ready(generation, new_id, ready_future, present.clone())
                } else {
                    ready_future
                };
                let ready = ready_future.shared();
                #[cfg(target_os = "linux")]
                if let Some(cancel) = alsa_cancel {
                    self.alsa_reconnect = Some(AlsaReconnect {
                        id: new_id,
                        ready: ready.clone(),
                        _cancel: cancel,
                    });
                }
                #[cfg(windows)]
                {
                    self.accept_windows_reconnect(
                        WindowsReconnect {
                            selection_generation: self.selection_generation,
                            generation,
                            previous_id,
                            id: new_id,
                            label: label.clone(),
                            ready: ready.clone(),
                            done_tx: done_tx.clone(),
                        },
                        windows_health,
                    );
                }

                #[cfg(target_os = "linux")]
                if self.pulse_input_role
                    == crate::sources::screen_capture::PulseInputRole::SystemAudio
                {
                    self.system_reconnect = Some(SystemReconnect {
                        previous_id,
                        id: new_id,
                        generation,
                        label: label.clone(),
                        ready: ready.clone(),
                    });
                }

                tokio::spawn({
                    let ready = ready.clone();
                    let actor = actor_ref;
                    let done_tx = done_tx.clone();
                    let label = label.clone();
                    #[cfg(target_os = "linux")]
                    let present = present.clone();
                    async move {
                        match ready.await {
                            Ok((config, buffer_size_frames)) => {
                                let _ = actor
                                    .tell(LockedInputReconnected {
                                        previous_id,
                                        generation,
                                        id: new_id,
                                        label,
                                        config,
                                        buffer_size_frames,
                                        done_tx,
                                    })
                                    .await;
                            }
                            Err(_error) => {
                                #[cfg(windows)]
                                let _ = actor
                                    .tell(WindowsReconnectFailed {
                                        generation,
                                        id: new_id,
                                        error: format!(
                                            "Requested microphone rebuild failed: {_error}"
                                        ),
                                    })
                                    .await;
                                #[cfg(target_os = "linux")]
                                let _ = actor
                                    .tell(SystemReconnectFailed {
                                        id: new_id,
                                        generation,
                                        device_gone: rebuild_lost_device(&_error, present),
                                    })
                                    .await;
                            }
                        }
                    }
                });

                let ready_for_return = ready.map(|result| result.map(|(config, _)| config)).boxed();

                Ok(ready_for_return)
            }
        }
    }
}

impl Message<RemoveInput> for MicrophoneFeed {
    type Reply = Result<(), FeedLockedError>;

    async fn handle(&mut self, _: RemoveInput, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
        trace!("MicrophoneFeed.RemoveInput");

        // Callers routinely discard this reply; a locked feed silently keeps
        // the cpal stream (and its per-callback allocations) alive, so make
        // that path visible in logs. debug-level because deselecting the mic
        // during a studio recording hits this legitimately.
        let state = match self.state.try_as_open() {
            Ok(state) => state,
            Err(err) => {
                debug!(
                    "Microphone feed RemoveInput deferred: feed is locked by an active consumer"
                );
                return Err(err);
            }
        };

        #[cfg(windows)]
        {
            self.selection_generation = self.selection_generation.wrapping_add(1);
            self.recording_reconnect = None;
        }
        #[cfg(target_os = "linux")]
        if self.pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio {
            self.route_watch.stop();
            self.system_stream_cancel.cancel();
            if let Some(staging) = &self.system_audio_staging {
                staging.lock().unwrap().clear();
            }
        }
        state.connecting = None;

        if let Some(attached) = state.attached.take() {
            #[cfg(target_os = "linux")]
            if self
                .stream_health
                .get(&attached.id)
                .is_some_and(|health| health.alsa_card_id.get().is_some())
            {
                let _ = self.stream_health.remove(&attached.id);
                drop(attached.done_tx);
                return Ok(());
            }
            let _ = attached.done_tx.send(());
        }

        Ok(())
    }
}

impl Message<AddSender> for MicrophoneFeed {
    type Reply = ();

    async fn handle(&mut self, msg: AddSender, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
        self.senders.push(MicrophoneFeedSender::new(msg.0));
    }
}

impl Message<RemoveSender> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: RemoveSender,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.senders
            .retain(|sender| !sender.sender.same_channel(&msg.0));
    }
}

#[cfg(windows)]
struct AttachRecordingSubscription {
    subscription: Arc<RecordingSubscription>,
    sender: flume::Sender<MicrophoneSamples>,
    health_tx: HealthSender,
    label: String,
}

#[cfg(windows)]
struct DetachRecordingSubscription(Arc<RecordingSubscription>);

#[cfg(windows)]
struct ReconnectRecordingSubscription {
    subscription: Arc<RecordingSubscription>,
    label: String,
    settings: MicrophoneDeviceSettings,
}

#[cfg(windows)]
struct WindowsReconnectFailed {
    generation: u64,
    id: u32,
    error: String,
}

#[cfg(windows)]
impl MicrophoneFeed {
    fn accept_windows_reconnect(&mut self, pending: WindowsReconnect, health: Arc<StreamHealth>) {
        for sender in &self.senders {
            if let Some(subscription) = &sender.subscription {
                subscription.begin_reconnect(health.clone());
            }
        }
        self.recording_reconnect = Some(pending);
    }

    fn subscription_is_current(&self, subscription: &Arc<RecordingSubscription>) -> bool {
        subscription.active()
            && subscription.error().is_none()
            && subscription.generation == self.lock_generation
            && matches!(&self.state, State::Locked { inner, token } if token.strong_count() > 0 && subscription.accepts_frame(inner.id))
            && self.senders.iter().any(|sender| {
                sender
                    .subscription
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, subscription))
            })
    }

    fn attach_subscription(&mut self, msg: AttachRecordingSubscription) -> Result<(), String> {
        let State::Locked { inner, token } = &self.state else {
            return Err("Recording microphone lock is no longer current".into());
        };
        if !msg.subscription.active()
            || msg.subscription.generation != self.lock_generation
            || token.strong_count() == 0
        {
            return Err("Recording microphone subscription was retired".into());
        }
        let health = self
            .stream_health
            .get(&inner.id)
            .cloned()
            .ok_or("Current microphone stream health is unavailable")?;
        if health.failed.load(Ordering::Acquire) {
            return Err("Requested microphone backend is already failed".into());
        }
        let pending_health = if let Some(pending) = &self.recording_reconnect {
            if pending.selection_generation != self.selection_generation
                || pending.generation != self.lock_generation
                || pending.previous_id != inner.id
                || pending.label != inner.label
            {
                return Err("Pending microphone replacement is no longer current".into());
            }
            let health = self
                .stream_health
                .get(&pending.id)
                .cloned()
                .ok_or("Pending microphone stream health is unavailable")?;
            if health.failed.load(Ordering::Acquire) {
                return Err("Pending microphone backend is already failed".into());
            }
            Some(health)
        } else {
            None
        };
        let mut state = msg.subscription.state.lock().unwrap();
        if state.retired || msg.subscription.cancel.is_cancelled() || state.current.is_some() {
            return Err("Recording subscription already attached or retired".into());
        }
        state.current = Some(health);
        state.pending = pending_health;
        drop(state);
        let mut sender = MicrophoneFeedSender::recording(msg.sender, msg.health_tx, msg.label);
        sender.subscription = Some(msg.subscription);
        self.senders.push(sender);
        Ok(())
    }

    fn prepare_unlocked_recovery(&mut self) {
        if matches!(&self.state, State::Locked { token, .. } if token.strong_count() == 0) {
            let _ = self.state.try_as_open();
        }
        if let State::Open(state) = &mut self.state
            && state.connecting.is_none()
            && let Some(pending) = &self.recording_reconnect
            && pending.generation == self.lock_generation
            && pending.selection_generation == self.selection_generation
            && state.attached.as_ref().is_some_and(|inner| {
                inner.id == pending.previous_id && inner.label == pending.label
            })
        {
            state.connecting = Some(pending.connecting());
        }
    }
}

#[cfg(windows)]
impl Message<AttachRecordingSubscription> for MicrophoneFeed {
    type Reply = Result<(), String>;
    async fn handle(
        &mut self,
        msg: AttachRecordingSubscription,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.attach_subscription(msg)
    }
}

#[cfg(windows)]
impl Message<DetachRecordingSubscription> for MicrophoneFeed {
    type Reply = ();
    async fn handle(
        &mut self,
        msg: DetachRecordingSubscription,
        _: &mut Context<Self, Self::Reply>,
    ) {
        let _ = msg.0.retire();
        self.senders.retain(|sender| {
            !sender
                .subscription
                .as_ref()
                .is_some_and(|subscription| Arc::ptr_eq(subscription, &msg.0))
        });
    }
}

#[cfg(windows)]
impl Message<ReconnectRecordingSubscription> for MicrophoneFeed {
    type Reply =
        Result<BoxFuture<'static, Result<SupportedStreamConfig, SetInputError>>, SetInputError>;
    async fn handle(
        &mut self,
        msg: ReconnectRecordingSubscription,
        ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        if !self.subscription_is_current(&msg.subscription) {
            return Err(SetInputError::BuildStream(
                "Recording microphone subscription is retired".into(),
            ));
        }
        self.set_input(
            SetInput {
                label: msg.label,
                settings: Some(msg.settings),
            },
            ctx.actor_ref(),
        )
    }
}

#[cfg(windows)]
impl Message<WindowsReconnectFailed> for MicrophoneFeed {
    type Reply = ();
    async fn handle(&mut self, msg: WindowsReconnectFailed, _: &mut Context<Self, Self::Reply>) {
        if self.lock_generation != msg.generation {
            return;
        }
        for sender in &self.senders {
            if let Some(subscription) = &sender.subscription {
                subscription.fail_reconnect(msg.id, msg.error.clone());
            }
        }
        if let State::Locked { inner, .. } = &self.state
            && self
                .stream_health
                .get(&inner.id)
                .is_some_and(|health| health.device_lost.load(Ordering::Acquire))
            && self
                .recording_reconnect
                .as_ref()
                .is_some_and(|pending| pending.generation == msg.generation && pending.id == msg.id)
        {
            self.recording_reconnect = None;
        }
    }
}

impl Message<AddRecordingSender> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: AddRecordingSender,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.senders.push(MicrophoneFeedSender::recording(
            msg.sender,
            msg.health_tx,
            msg.label,
        ));
    }
}

impl Message<MicrophoneSamples> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: MicrophoneSamples,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        let mut to_remove = vec![];
        let now = Instant::now();
        self.last_samples = Some((msg.stream_id, now));
        let stall_emit_interval = Duration::from_secs(5);

        for (i, sender) in self.senders.iter_mut().enumerate() {
            #[cfg(windows)]
            if sender
                .subscription
                .as_ref()
                .is_some_and(|subscription| !subscription.accepts_frame(msg.stream_id))
            {
                continue;
            }
            match sender.sender.try_send(msg.clone()) {
                Ok(()) => sender.reset_stall(),
                Err(TrySendError::Full(_)) => {
                    let stalled_since = sender.stalled_since.get_or_insert(now);
                    let should_emit = sender
                        .last_stalled_event
                        .is_none_or(|last| now.duration_since(last) >= stall_emit_interval);
                    if should_emit {
                        sender.last_stalled_event = Some(now);
                        if let (Some(health_tx), Some(label)) = (&sender.health_tx, &sender.label) {
                            emit_health(
                                health_tx,
                                PipelineHealthEvent::Stalled {
                                    source: label.clone(),
                                    waited_ms: now.duration_since(*stalled_since).as_millis()
                                        as u64,
                                },
                            );
                        }
                    }
                }
                Err(TrySendError::Disconnected(_)) => {
                    debug!("Audio sender {} closed, will be removed", i);
                    to_remove.push(i);
                }
            }
        }

        if !to_remove.is_empty() {
            debug!("Removing {} closed audio senders", to_remove.len());
            for i in to_remove.into_iter().rev() {
                self.senders.swap_remove(i);
            }
        }
    }
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum LockFeedError {
    #[error(transparent)]
    Locked(#[from] FeedLockedError),
    #[error("NoInput")]
    NoInput,
    #[error("InitializeFailed/{0}")]
    InitializeFailed(#[from] SetInputError),
}

impl Message<Lock> for MicrophoneFeed {
    type Reply = Result<MicrophoneFeedLock, LockFeedError>;

    async fn handle(&mut self, _: Lock, ctx: &mut Context<Self, Self::Reply>) -> Self::Reply {
        trace!("MicrophoneFeed.Lock");
        #[cfg(windows)]
        self.prepare_unlocked_recovery();

        let state = self.state.try_as_open()?;

        if let Some(connecting) = &mut state.connecting {
            let ready = &mut connecting.ready;
            let data = match ready.await {
                Ok(data) => data,
                Err(error) => {
                    connecting.ready = futures::future::ready(Err(error.clone())).boxed();
                    return Err(error.into());
                }
            };

            state.handle_input_connected(data);
        }

        // A preview stream that already failed would fail the recording when
        // it attaches. Refusing it here lets the caller open a fresh stream.
        #[cfg(windows)]
        if let Some(attached) = &state.attached
            && self
                .stream_health
                .get(&attached.id)
                .is_some_and(|health| health.failed.load(Ordering::Acquire))
        {
            if let Some(failed) = state.attached.take() {
                let _ = self.stream_health.remove(&failed.id);
            }
            return Err(LockFeedError::InitializeFailed(SetInputError::BuildStream(
                "Microphone stream already failed".into(),
            )));
        }

        let Some(attached) = state.attached.take() else {
            return Err(LockFeedError::NoInput);
        };

        let config = attached.config.clone();
        let buffer_size_frames = attached.buffer_size_frames;
        let device_name = attached.label.clone();

        self.lock_generation += 1;
        #[cfg(windows)]
        {
            self.recording_reconnect = None;
        }
        let generation = self.lock_generation;
        #[cfg(target_os = "linux")]
        let (source_health, system_audio_hold) = {
            let capture_gate = Arc::new(SystemCaptureGate::open());
            *self.system_capture_gate.lock().unwrap() = capture_gate.clone();
            let source_health = RecordingSourceHealth::with_capture_gate(
                generation,
                self.stream_health
                    .get(&attached.id)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(StreamHealth::new(attached.id))),
                capture_gate,
            );
            self.recording_health = Some(source_health.clone());
            self.route_watch.set_health(Some(source_health.clone()));
            let system_audio_hold = self.system_audio_staging.clone().map(|staging| {
                Arc::new(SystemAudioHold {
                    staging,
                    route: self.system_capture_route.clone(),
                })
            });
            if system_audio_hold.is_some() {
                self.start_system_audio_route_watch(ctx.actor_ref());
            }
            (source_health, system_audio_hold)
        };
        let token = Arc::new(());
        let token_weak = Arc::downgrade(&token);

        self.state = State::Locked {
            inner: attached,
            token: token_weak,
        };

        let (drop_tx, drop_rx) = oneshot::channel();

        let actor_ref = ctx.actor_ref();
        tokio::spawn(async move {
            let _ = drop_rx.await;
            let _ = actor_ref.tell(Unlock { generation }).await;
        });

        let latency_info = estimate_input_latency(
            config.sample_rate().0,
            buffer_size_frames.unwrap_or(1024),
            Some(&device_name),
        );
        let audio_info = AudioInfo::from_stream_config_with_buffer(&config, buffer_size_frames)
            .with_wireless_transport(latency_info.transport.is_wireless());

        Ok(MicrophoneFeedLock {
            #[cfg(windows)]
            generation,
            #[cfg(target_os = "linux")]
            source_health,
            #[cfg(target_os = "linux")]
            system_audio_hold,
            audio_info,
            actor: ctx.actor_ref(),
            config,
            buffer_size_frames,
            drop_tx: Some(drop_tx),
            device_name,
            recording_muted: Arc::new(AtomicBool::new(false)),
            _token: token,
        })
    }
}

impl Message<GetDroppedMessageCount> for MicrophoneFeed {
    type Reply = u64;

    async fn handle(
        &mut self,
        _: GetDroppedMessageCount,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.dropped_message_count.load(Ordering::Relaxed)
    }
}

impl Message<InputConnected> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: InputConnected,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        trace!("MicrophoneFeed.InputConnected");

        // Lock can consume this connection before the notification reaches the mailbox.
        let Ok(state) = self.state.try_as_open() else {
            return;
        };

        state.handle_input_connected(msg);
    }
}

impl Message<InputConnectFailed> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: InputConnectFailed,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        trace!("MicrophoneFeed.InputConnectFailed");

        let Ok(state) = self.state.try_as_open() else {
            return;
        };

        if let Some(connecting) = &state.connecting
            && connecting.id == msg.id
        {
            state.connecting = None;
        }
    }
}

impl Message<LockedInputReconnected> for MicrophoneFeed {
    type Reply = ();

    async fn handle(
        &mut self,
        msg: LockedInputReconnected,
        _: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        self.handle_locked_input_reconnected(msg);
    }
}

#[cfg(any(windows, test))]
fn recording_reconnect_is_current(
    current_generation: u64,
    pending: Option<(u64, u32, u32)>,
    current: Option<(u32, &str, bool)>,
    generation: u64,
    previous_id: u32,
    id: u32,
    label: &str,
) -> bool {
    current_generation == generation
        && pending == Some((generation, previous_id, id))
        && current.is_some_and(|(current_id, current_label, locked)| {
            locked && current_id == previous_id && current_label == label
        })
}

impl MicrophoneFeed {
    fn handle_locked_input_reconnected(&mut self, msg: LockedInputReconnected) {
        #[cfg(target_os = "macos")]
        if self.lock_generation != msg.generation
            || !matches!(&self.state, State::Locked { inner, token }
                if inner.id == msg.previous_id && inner.label == msg.label && token.strong_count() > 0)
        {
            return;
        }
        #[cfg(windows)]
        {
            let current = match &self.state {
                State::Locked { inner, token } => {
                    Some((inner.id, inner.label.as_str(), token.strong_count() > 0))
                }
                State::Open(state) => state.attached.as_ref().map(|inner| {
                    (
                        inner.id,
                        inner.label.as_str(),
                        state
                            .connecting
                            .as_ref()
                            .is_some_and(|pending| pending.id == msg.id),
                    )
                }),
            };
            if !recording_reconnect_is_current(
                self.lock_generation,
                self.recording_reconnect
                    .as_ref()
                    .filter(|pending| pending.selection_generation == self.selection_generation)
                    .map(WindowsReconnect::identity),
                current,
                msg.generation,
                msg.previous_id,
                msg.id,
                &msg.label,
            ) {
                return;
            }
            self.recording_reconnect = None;
            for sender in &self.senders {
                if let Some(subscription) = &sender.subscription {
                    subscription.commit_reconnect(msg.id);
                }
            }
            if let State::Open(state) = &mut self.state {
                state.handle_input_connected(InputConnected {
                    id: msg.id,
                    label: msg.label,
                    config: msg.config,
                    buffer_size_frames: msg.buffer_size_frames,
                    done_tx: msg.done_tx,
                });
                return;
            }
        }
        #[cfg(target_os = "linux")]
        if self.lock_generation != msg.generation
            || !matches!(&self.state, State::Locked { inner, token }
                if inner.id == msg.previous_id && inner.label == msg.label && token.strong_count() > 0)
            || self
                .recording_health
                .as_ref()
                .is_some_and(|health| !health.expects_reconnect(msg.generation, msg.id))
        {
            return;
        }
        #[cfg(target_os = "linux")]
        if self
            .alsa_reconnect
            .as_ref()
            .is_some_and(|pending| pending.id == msg.id)
        {
            self.alsa_reconnect = None;
        }
        #[cfg(target_os = "linux")]
        if self.pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio {
            let current = !self.system_stream_cancel.is_cancelled()
                && matches!(&self.state, State::Locked { inner, token }
                    if token.strong_count() > 0 && inner.id == msg.previous_id && inner.label == msg.label);
            if !current
                || self.lock_generation != msg.generation
                || !self.system_reconnect.as_ref().is_some_and(|pending| {
                    pending.previous_id == msg.previous_id
                        && pending.id == msg.id
                        && pending.generation == msg.generation
                })
            {
                return;
            }
            self.system_reconnect = None;
            self.system_failed_input = None;
        }
        if let State::Locked { inner, .. } = &mut self.state
            && inner.label == msg.label
        {
            #[cfg(target_os = "linux")]
            if msg.generation == self.lock_generation
                && inner.id == msg.previous_id
                && let Some(recording) = &self.recording_health
            {
                recording.commit_reconnect(msg.generation, msg.id);
            }
            inner.id = msg.id;
            inner.config = msg.config;
            inner.buffer_size_frames = msg.buffer_size_frames;
            inner.done_tx = msg.done_tx;
        }
    }
}

#[cfg(target_os = "linux")]
impl MicrophoneFeed {
    fn take_system_error_reconnect(&mut self, id: u32) -> Option<ReconnectSystemInput> {
        if self.pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio
            && self.system_reconnect.as_ref().is_some_and(|pending| {
                pending.id == id && pending.generation == self.lock_generation
            })
        {
            if let Some(recording) = &self.recording_health {
                recording.fail_reconnect(
                    self.lock_generation,
                    id,
                    "Replacement audio stream failed before acceptance".into(),
                );
            }
            self.system_failed_input = Some(id);
            self.system_stream_cancel.cancel();
            self.system_reconnect = None;
            return None;
        }
        if self.pulse_input_role != crate::sources::screen_capture::PulseInputRole::SystemAudio
            || self.system_stream_cancel.is_cancelled()
            || self.system_failed_input == Some(id)
            || self.system_reconnect.is_some()
        {
            return None;
        }
        let State::Locked { inner, token } = &self.state else {
            return None;
        };
        if inner.id != id || token.strong_count() == 0 {
            return None;
        }
        self.system_failed_input = Some(id);
        Some(ReconnectSystemInput {
            id,
            generation: self.lock_generation,
        })
    }

    fn system_reconnect_request_is_current(&self, msg: ReconnectSystemInput) -> bool {
        self.pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio
            && self.lock_generation == msg.generation
            && !self.system_stream_cancel.is_cancelled()
            && matches!(&self.state, State::Locked { inner, token }
                if inner.id == msg.id && token.strong_count() > 0)
    }
}

#[cfg(target_os = "linux")]
impl Message<SystemInputFailed> for MicrophoneFeed {
    type Reply = ();

    async fn handle(&mut self, msg: SystemInputFailed, ctx: &mut Context<Self, Self::Reply>) {
        let Some(request) = self.take_system_error_reconnect(msg.id) else {
            return;
        };
        let actor = ctx.actor_ref();
        tokio::spawn(async move {
            match actor.ask(request).await {
                Ok(ready) => match ready.await {
                    Ok(_) => info!("System audio recovered after native stream error"),
                    Err(error) => warn!(%error, "System audio error recovery did not complete"),
                },
                Err(error) => warn!(%error, "System audio error recovery could not start"),
            }
        });
    }
}

#[cfg(target_os = "linux")]
impl Message<ReconnectSystemInput> for MicrophoneFeed {
    type Reply =
        Result<BoxFuture<'static, Result<SupportedStreamConfig, SetInputError>>, SetInputError>;

    async fn handle(
        &mut self,
        msg: ReconnectSystemInput,
        ctx: &mut Context<Self, Self::Reply>,
    ) -> Self::Reply {
        if !self.system_reconnect_request_is_current(msg) {
            return Err(SetInputError::BuildStream(
                "System audio recovery no longer belongs to the active input".into(),
            ));
        }
        let State::Locked { inner, .. } = &self.state else {
            return Err(SetInputError::Locked(FeedLockedError));
        };
        let request = SetInput {
            label: inner.label.clone(),
            settings: Some(MicrophoneDeviceSettings {
                sample_rate: Some(inner.config.sample_rate().0),
                channels: Some(inner.config.channels()),
            }),
        };
        info!(
            stream_id = msg.id,
            "Recovering system audio after native stream error"
        );
        self.set_input(request, ctx.actor_ref())
    }
}

#[cfg(target_os = "linux")]
impl Message<SystemReconnectFailed> for MicrophoneFeed {
    type Reply = ();

    async fn handle(&mut self, msg: SystemReconnectFailed, _: &mut Context<Self, Self::Reply>) {
        if self
            .alsa_reconnect
            .as_ref()
            .is_some_and(|pending| pending.id == msg.id)
        {
            self.alsa_reconnect = None;
        }
        if let Some(recording) = &self.recording_health {
            if msg.device_gone {
                recording.lose_reconnect(msg.generation, msg.id);
            } else {
                recording.fail_reconnect(
                    msg.generation,
                    msg.id,
                    "Requested audio stream rebuild failed".into(),
                );
            }
        }
        if self
            .system_reconnect
            .as_ref()
            .is_some_and(|pending| pending.id == msg.id && pending.generation == msg.generation)
        {
            self.system_reconnect = None;
        }
    }
}

impl Message<Unlock> for MicrophoneFeed {
    type Reply = ();

    async fn handle(&mut self, msg: Unlock, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
        trace!("MicrophoneFeed.Unlock(gen={})", msg.generation);

        if msg.generation != self.lock_generation {
            trace!(
                "Ignoring stale microphone unlock (msg gen {} != current {})",
                msg.generation, self.lock_generation
            );
            return;
        }

        #[cfg(target_os = "linux")]
        if self.pulse_input_role == crate::sources::screen_capture::PulseInputRole::SystemAudio {
            self.system_stream_cancel.cancel();
            self.route_watch.stop();
            self.system_reconnect = None;
            *self.system_capture_gate.lock().unwrap() = Arc::new(SystemCaptureGate::open());
            if let Some(staging) = &self.system_audio_staging {
                staging.lock().unwrap().clear();
            }
        }
        #[cfg(target_os = "linux")]
        {
            self.alsa_reconnect = None;
        }
        replace_with_or_abort(&mut self.state, |state| {
            if let State::Locked { inner, .. } = state {
                State::Open(OpenState {
                    connecting: None,
                    attached: Some(inner),
                })
            } else {
                state
            }
        });
        #[cfg(windows)]
        self.prepare_unlocked_recovery();
    }
}

/// Test-only microphone feeds driven by a synthetic device instead of
/// hardware, so recording tests exercise the real feed, lock and pipeline
/// paths with samples whose capture times are known exactly.
#[cfg(any(test, feature = "test-utils"))]
pub mod synthetic {
    use super::*;

    const STREAM_ID: u32 = 1;

    /// cpal has no public constructor for `InputCallbackInfo`, and a
    /// synthetic device has no device callback. Consumers time samples from
    /// `MicrophoneSamples::timestamp`; this info reads as stream instant 0.
    pub(super) fn zero_callback_info() -> InputCallbackInfo {
        // SAFETY: `InputCallbackInfo` (cpal pinned by git rev) holds two
        // `StreamInstant { secs: i64, nanos: u32 }` values and nothing else,
        // so the all-zero bit pattern is a valid value (instant 0) whatever
        // the field layout.
        unsafe { std::mem::zeroed() }
    }

    impl Message<crate::feeds::Stall> for MicrophoneFeed {
        type Reply = ();

        async fn handle(
            &mut self,
            msg: crate::feeds::Stall,
            _: &mut Context<Self, Self::Reply>,
        ) -> Self::Reply {
            tokio::time::sleep(msg.0).await;
        }
    }

    pub struct SyntheticMicrophone {
        feed: ActorRef<MicrophoneFeed>,
        sample_rate: u32,
        channels: u16,
        _done_rx: std::sync::Mutex<mpsc::Receiver<()>>,
    }

    impl SyntheticMicrophone {
        /// A feed attached to an f32 input device named `name`.
        pub fn spawn(name: &str, sample_rate: u32, channels: u16) -> Self {
            let (done_tx, done_rx) = mpsc::sync_channel(1);
            let (error_tx, _) = flume::unbounded();
            let mut feed = MicrophoneFeed::new(error_tx);
            feed.input_id_counter = STREAM_ID;
            feed.state = State::Open(OpenState {
                connecting: None,
                attached: Some(AttachedState {
                    id: STREAM_ID,
                    label: name.to_string(),
                    config: SupportedStreamConfig::new(
                        channels,
                        cpal::SampleRate(sample_rate),
                        cpal::SupportedBufferSize::Unknown,
                        SampleFormat::F32,
                    ),
                    buffer_size_frames: None,
                    done_tx,
                }),
            });
            // A recording subscription attaches to the input's stream
            // health, which opening a real input registers.
            #[cfg(any(target_os = "linux", windows))]
            let _ = feed
                .stream_health
                .insert(STREAM_ID, Arc::new(StreamHealth::new(STREAM_ID)));
            Self {
                feed: MicrophoneFeed::spawn(feed),
                sample_rate,
                channels,
                _done_rx: std::sync::Mutex::new(done_rx),
            }
        }

        pub async fn lock_wireless(&self) -> anyhow::Result<MicrophoneFeedLock> {
            let mut lock = self.lock().await?;
            lock.audio_info = lock.audio_info.with_wireless_transport(true);
            Ok(lock)
        }

        pub async fn lock(&self) -> anyhow::Result<MicrophoneFeedLock> {
            self.feed
                .ask(Lock)
                .await
                .map_err(|error| anyhow::anyhow!("synthetic microphone lock: {error}"))
        }

        /// Stops the feed actor, the way a feed whose device process died
        /// stops answering.
        pub async fn kill(&self) {
            self.feed.kill();
            self.feed.wait_for_shutdown().await;
        }

        /// Takes the device away the way the app does when it disappears or
        /// is deselected (`RemoveInput`); a locked feed defers it.
        pub async fn remove_input(&self) {
            let _ = self.feed.ask(RemoveInput).await;
        }

        /// Delivers interleaved f32 samples whose first frame was captured at
        /// `timestamp`.
        pub async fn push(&self, samples: &[f32], timestamp: Timestamp) {
            let data = samples.iter().flat_map(|s| s.to_ne_bytes()).collect();
            let _ = self
                .feed
                .tell(MicrophoneSamples {
                    stream_id: STREAM_ID,
                    data,
                    format: SampleFormat::F32,
                    sample_rate: self.sample_rate,
                    channels: self.channels,
                    info: zero_callback_info(),
                    timestamp,
                    #[cfg(target_os = "linux")]
                    capture_epoch: 0,
                })
                .await;
        }

        /// Delivers one raw callback buffer as a device would, in any sample
        /// format, rate and channel count, whatever the feed was opened with.
        pub async fn push_raw(
            &self,
            data: Vec<u8>,
            format: SampleFormat,
            sample_rate: u32,
            channels: u16,
            timestamp: Timestamp,
        ) {
            let _ = self
                .feed
                .tell(MicrophoneSamples {
                    stream_id: STREAM_ID,
                    data,
                    format,
                    sample_rate,
                    channels,
                    info: zero_callback_info(),
                    timestamp,
                    #[cfg(target_os = "linux")]
                    capture_epoch: 0,
                })
                .await;
        }

        /// Hands samples over the way the capture callback does
        /// (`enqueue_microphone_samples`: `try_send`, never waiting).
        pub fn try_push(&self, samples: &[f32], timestamp: Timestamp) -> crate::feeds::Admission {
            let data = samples.iter().flat_map(|s| s.to_ne_bytes()).collect();
            crate::feeds::Admission::of(
                self.feed
                    .tell(MicrophoneSamples {
                        stream_id: STREAM_ID,
                        data,
                        format: SampleFormat::F32,
                        sample_rate: self.sample_rate,
                        channels: self.channels,
                        info: zero_callback_info(),
                        timestamp,
                        #[cfg(target_os = "linux")]
                        capture_epoch: 0,
                    })
                    .try_send(),
            )
        }

        /// Blocks the feed actor for `duration` (scripted slow consumer).
        pub fn stall(&self, duration: Duration) -> crate::feeds::Admission {
            crate::feeds::Admission::of(self.feed.tell(crate::feeds::Stall(duration)).try_send())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wireless_capture_clocks_do_not_subtract_the_same_delay_twice() {
        let base = cap_timestamp::Timestamps::now();
        let origin = synthetic::zero_callback_info().timestamp().callback;
        let mut clock = crate::sources::capture_clock::CaptureClock::new(base);
        for rate in [8_000, 16_000, 24_000, 32_000, 44_100, 48_000] {
            for delay_ms in [0, 35, 85, 120, 210, 320] {
                let delay = Duration::from_millis(delay_ms);
                let mut estimator = CallbackSampleRateEstimator::new(rate);
                let mut elapsed = Duration::from_secs(1);
                for packet in 0..80 {
                    let frames = (rate as usize / 100) * [1, 2, 4, 8][packet % 4];
                    let period = Duration::from_secs_f64(frames as f64 / f64::from(rate));
                    let host = origin.add(elapsed + delay).unwrap();
                    let core_audio = cpal::InputStreamTimestamp {
                        callback: host,
                        capture: host.sub(period).unwrap(),
                    };
                    let first = first_sample_time(core_audio, true);
                    let estimate = estimator.sample_rate_for(first, frames);
                    assert_eq!(estimate.sample_rate, rate);
                    let at = base.instant() + first.duration_since(&origin).unwrap();
                    let mac = core_audio_capture_time(Timestamp::Instant(at), delay.as_secs_f64());

                    let jitter = Duration::from_millis((packet * 7 % 13) as u64);
                    let arrival = elapsed + delay + period + jitter;
                    let packet_time = cpal::InputStreamTimestamp {
                        callback: origin.add(arrival).unwrap(),
                        capture: origin.add(elapsed).unwrap(),
                    };
                    let first = first_sample_time(packet_time, false);
                    let received = base.instant() + arrival;
                    let alsa =
                        alsa_capture_time(received, packet_time.callback.duration_since(&first));
                    let qpc =
                        Timestamp::Instant(base.instant() + first.duration_since(&origin).unwrap());
                    let wasapi = clock.timestamp(qpc, received, period);
                    for actual in [mac, alsa, wasapi] {
                        assert_eq!(actual.checked_duration_since(base), Some(elapsed));
                    }
                    elapsed += period;
                }
                assert!(estimator.settled);
            }
        }
    }

    #[test]
    fn invalid_capture_delays_do_not_move_audio_outside_the_capture_window() {
        let base = cap_timestamp::Timestamps::now();
        for delay in [None, Some(Duration::from_secs(20))] {
            assert_eq!(
                alsa_capture_time(base.instant(), delay).checked_duration_since(base),
                Some(Duration::ZERO)
            );
        }
        for delay in [f64::NAN, f64::INFINITY, -1.0] {
            assert_eq!(
                core_audio_capture_time(Timestamp::Instant(base.instant()), delay)
                    .checked_duration_since(base),
                Some(Duration::ZERO)
            );
        }
    }

    #[derive(Clone, Default)]
    struct EnqueueFailureWarnings(Arc<std::sync::atomic::AtomicUsize>);

    impl EnqueueFailureWarnings {
        fn count(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for EnqueueFailureWarnings {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            struct Message(bool);
            impl tracing::field::Visit for Message {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 =
                            format!("{value:?}").contains("Failed to enqueue microphone samples");
                    }
                }
            }
            let mut message = Message(false);
            event.record(&mut message);
            if message.0 && *event.metadata().level() == tracing::Level::WARN {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn count_enqueue_failure_warnings()
    -> (EnqueueFailureWarnings, tracing::subscriber::DefaultGuard) {
        use tracing_subscriber::layer::SubscriberExt;
        let warnings = EnqueueFailureWarnings::default();
        let guard =
            tracing::subscriber::set_default(tracing_subscriber::registry().with(warnings.clone()));
        (warnings, guard)
    }

    #[tokio::test]
    async fn a_stalled_feed_logs_its_first_dropped_buffer_rather_than_every_one() {
        let (warnings, _subscriber) = count_enqueue_failure_warnings();
        let (error_tx, _error_rx) = flume::unbounded();
        let feed = MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx));
        let _ = feed
            .tell(crate::feeds::Stall(Duration::from_secs(30)))
            .try_send();

        const BUFFERS: u64 = 400;
        let dropped = AtomicU64::new(0);
        let mut failure_log = EnqueueFailureLog::default();
        for _ in 0..BUFFERS {
            enqueue_microphone_samples(
                &feed,
                &dropped,
                &mut failure_log,
                MicrophoneSamples {
                    stream_id: 1,
                    data: vec![0; 480 * 4],
                    format: SampleFormat::F32,
                    sample_rate: 48_000,
                    channels: 1,
                    info: synthetic::zero_callback_info(),
                    timestamp: Timestamp::Instant(Instant::now()),
                    #[cfg(target_os = "linux")]
                    capture_epoch: 0,
                },
            );
        }

        let dropped = dropped.load(Ordering::Relaxed);
        assert!(
            dropped > BUFFERS / 2,
            "a stalled feed must refuse buffers once its mailbox is full, refused {dropped} of {BUFFERS}"
        );
        assert_eq!(
            warnings.count(),
            1,
            "{dropped} refused buffers must log once, not once each"
        );
    }

    #[test]
    fn enqueue_failures_are_summarised_once_per_interval() {
        let (warnings, _subscriber) = count_enqueue_failure_warnings();
        let mut failure_log = EnqueueFailureLog::default();
        let start = Instant::now();

        failure_log.record("full", start);
        for millis in 1..100 {
            failure_log.record("full", start + Duration::from_millis(millis * 10));
        }
        assert_eq!(warnings.count(), 1);
        assert_eq!(failure_log.unlogged, 99);

        failure_log.record("full", start + ENQUEUE_FAILURE_LOG_INTERVAL);
        assert_eq!(warnings.count(), 2);
        assert_eq!(failure_log.unlogged, 0);
    }

    #[tokio::test]
    async fn dropping_microphone_readiness_cancels_queued_native_work() {
        let slots = Arc::new(tokio::sync::Semaphore::new(0));
        let cancel = tokio_util::sync::CancellationToken::new();
        let ready = bounded_stream_ready(
            futures::future::pending().boxed(),
            cancel.clone(),
            SETUP_TIMEOUT,
        );
        let (started_tx, started_rx) = flume::bounded(1);
        let queued = tokio::spawn(spawn_setup_worker(
            "test-dropped-readiness".into(),
            slots.clone(),
            cancel,
            move |_| started_tx.send(()).unwrap(),
        ));
        tokio::task::yield_now().await;
        drop(ready);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), queued)
                .await
                .unwrap()
                .unwrap(),
            Err(SetInputError::SetupCancelled)
        ));
        slots.add_permits(1);
        assert!(started_rx.is_empty());
    }

    #[tokio::test]
    async fn stuck_microphone_setups_bound_workers_and_cancel_queued_selections() {
        let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SETUPS));
        let (started_tx, started_rx) = flume::bounded(MAX_CONCURRENT_SETUPS + 1);
        let (stopped_tx, stopped_rx) = flume::bounded(MAX_CONCURRENT_SETUPS);
        let mut release = Vec::new();
        for index in 0..MAX_CONCURRENT_SETUPS {
            let (release_tx, release_rx) = mpsc::channel();
            release.push(release_tx);
            let started = started_tx.clone();
            let stopped = stopped_tx.clone();
            spawn_setup_worker(
                format!("test-stuck-microphone-{index}"),
                slots.clone(),
                tokio_util::sync::CancellationToken::new(),
                move |permit| {
                    started.send(()).unwrap();
                    release_rx.recv().unwrap();
                    drop(permit);
                    stopped.send(()).unwrap();
                },
            )
            .await
            .unwrap();
        }
        for _ in 0..MAX_CONCURRENT_SETUPS {
            started_rx.recv_async().await.unwrap();
        }
        assert_eq!(slots.available_permits(), 0);
        for _ in 0..32 {
            let cancel = tokio_util::sync::CancellationToken::new();
            let started = started_tx.clone();
            let queued = tokio::spawn(spawn_setup_worker(
                "test-cancelled-microphone".into(),
                slots.clone(),
                cancel.clone(),
                move |_| started.send(()).unwrap(),
            ));
            tokio::task::yield_now().await;
            cancel.cancel();
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), queued)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(SetInputError::SetupCancelled)
            ));
        }
        assert!(started_rx.is_empty());
        release[0].send(()).unwrap();
        stopped_rx.recv_async().await.unwrap();
        spawn_setup_worker(
            "test-healthy-microphone".into(),
            slots,
            tokio_util::sync::CancellationToken::new(),
            move |_| started_tx.send(()).unwrap(),
        )
        .await
        .unwrap();
        started_rx.recv_async().await.unwrap();
        for release in &release[1..] {
            release.send(()).unwrap();
            stopped_rx.recv_async().await.unwrap();
        }
        assert!(started_rx.is_empty());
    }

    #[test]
    fn selecting_a_microphone_does_not_configure_unrelated_devices() {
        let mut configured = Vec::new();
        let selected = configure_named_device(
            ["slow unrelated microphone", "requested microphone", "other"],
            "requested microphone",
            |name| Some((*name).to_string()),
            |name| {
                configured.push(name);
                Some(name)
            },
        );
        assert_eq!(selected, Some("requested microphone"));
        assert_eq!(configured, ["requested microphone"]);
    }

    #[tokio::test]
    async fn microphone_reuse_requires_recent_samples_from_the_selected_stream() {
        for (stream_id, age, label, expected) in [
            (1, Some(0), "selected", true),
            (2, Some(0), "selected", false),
            (1, Some(500), "selected", false),
            (1, None, "selected", false),
            (1, Some(0), "different", false),
        ] {
            let (errors, _errors_rx) = flume::bounded(1);
            let (done_tx, done_rx) = mpsc::sync_channel(1);
            let mut microphone = MicrophoneFeed::new(errors);
            microphone.state = State::Open(OpenState {
                connecting: None,
                attached: Some(AttachedState {
                    id: 1,
                    label: "selected".into(),
                    config: SupportedStreamConfig::new(
                        1,
                        cpal::SampleRate(48_000),
                        cpal::SupportedBufferSize::Unknown,
                        SampleFormat::F32,
                    ),
                    buffer_size_frames: None,
                    done_tx,
                }),
            });
            microphone.last_samples = age.and_then(|age| {
                Instant::now()
                    .checked_sub(Duration::from_millis(age))
                    .map(|received| (stream_id, received))
            });
            let feed = MicrophoneFeed::spawn(microphone);
            assert_eq!(feed.ask(CheckInput(label.into())).await.unwrap(), expected);
            assert!(matches!(done_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            feed.kill();
            feed.wait_for_stop().await;
        }
    }

    #[test]
    fn named_microphone_selection_preserves_first_usable_duplicate() {
        let mut configured = Vec::new();
        let selected = configure_named_device(
            [
                ("requested", 0),
                ("other", 1),
                ("requested", 2),
                ("requested", 3),
            ],
            "requested",
            |(name, _)| Some((*name).to_string()),
            |(_, index)| {
                configured.push(index);
                (index != 0).then_some(index)
            },
        );
        assert_eq!(selected, Some(2));
        assert_eq!(configured, [0, 2]);
    }

    #[tokio::test]
    async fn stalled_microphone_setup_releases_lock_mailbox_and_native_readiness() {
        let (error_tx, _error_rx) = flume::bounded(1);
        let (native_tx, native_rx) = oneshot::channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let ready = bounded_stream_ready(
            async move { native_rx.await.unwrap() }.boxed(),
            cancel.clone(),
            Duration::from_millis(20),
        );
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        let mut microphone = MicrophoneFeed::new(error_tx);
        microphone.state = State::Open(OpenState {
            connecting: Some(ConnectingState {
                id: 1,
                _cancel_setup: Some(cancel.drop_guard()),
                ready: ready
                    .map(move |result| {
                        result.map(|(config, buffer_size_frames)| InputConnected {
                            id: 1,
                            label: "requested".into(),
                            config,
                            buffer_size_frames,
                            done_tx,
                        })
                    })
                    .boxed(),
            }),
            attached: None,
        });
        let actor = MicrophoneFeed::spawn(microphone);
        let locked = tokio::time::timeout(Duration::from_secs(1), actor.ask(Lock))
            .await
            .expect("microphone setup blocked the actor mailbox");
        assert!(matches!(
            locked,
            Err(kameo::error::SendError::HandlerError(
                LockFeedError::InitializeFailed(SetInputError::SetupTimedOut)
            ))
        ));
        assert!(native_tx.is_canceled());
        actor.ask(RemoveInput).await.unwrap();
        assert!(matches!(
            actor.ask(Lock).await,
            Err(kameo::error::SendError::HandlerError(
                LockFeedError::NoInput
            ))
        ));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn queued_locks_keep_setup_failure_without_locking_the_previous_microphone() {
        let (error_tx, _error_rx) = flume::bounded(1);
        let (native_tx, native_rx) = oneshot::channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let ready = bounded_stream_ready(
            async move { native_rx.await.unwrap() }.boxed(),
            cancel.clone(),
            Duration::from_millis(20),
        )
        .shared();
        let (previous_tx, _previous_rx) = mpsc::sync_channel(1);
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        let mut microphone = MicrophoneFeed::new(error_tx);
        microphone.state = State::Open(OpenState {
            connecting: Some(ConnectingState {
                id: 2,
                _cancel_setup: Some(cancel.drop_guard()),
                ready: ready
                    .map(move |result| {
                        result.map(|(config, buffer_size_frames)| InputConnected {
                            id: 2,
                            label: "requested".into(),
                            config,
                            buffer_size_frames,
                            done_tx,
                        })
                    })
                    .boxed(),
            }),
            attached: Some(AttachedState {
                id: 1,
                label: "previous".into(),
                config: SupportedStreamConfig::new(
                    1,
                    cpal::SampleRate(48_000),
                    cpal::SupportedBufferSize::Unknown,
                    SampleFormat::F32,
                ),
                buffer_size_frames: None,
                done_tx: previous_tx,
            }),
        });
        let actor = MicrophoneFeed::spawn(microphone);
        let results = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(actor.ask(Lock), actor.ask(Lock), actor.ask(Lock))
        })
        .await
        .expect("repeated microphone locks blocked the actor mailbox");
        for result in [results.0, results.1, results.2] {
            assert!(matches!(
                result,
                Err(kameo::error::SendError::HandlerError(
                    LockFeedError::InitializeFailed(SetInputError::SetupTimedOut)
                ))
            ));
        }
        assert!(native_tx.is_canceled());
        assert_eq!(actor.ask(GetDroppedMessageCount).await.unwrap(), 0);
        actor.ask(InputConnectFailed { id: 2 }).await.unwrap();
        let previous = actor.ask(Lock).await.unwrap();
        assert_eq!(previous.device_name(), "previous");
        drop(previous);
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn deselecting_pending_microphone_cancels_all_readiness_waiters() {
        let (error_tx, _error_rx) = flume::bounded(1);
        let (native_tx, native_rx) = oneshot::channel();
        let cancel = tokio_util::sync::CancellationToken::new();
        let ready = bounded_stream_ready(
            async move { native_rx.await.unwrap() }.boxed(),
            cancel.clone(),
            SETUP_TIMEOUT,
        )
        .shared();
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        let mut microphone = MicrophoneFeed::new(error_tx);
        microphone.state = State::Open(OpenState {
            connecting: Some(ConnectingState {
                id: 1,
                _cancel_setup: Some(cancel.drop_guard()),
                ready: ready
                    .clone()
                    .map(move |result| {
                        result.map(|(config, buffer_size_frames)| InputConnected {
                            id: 1,
                            label: "requested".into(),
                            config,
                            buffer_size_frames,
                            done_tx,
                        })
                    })
                    .boxed(),
            }),
            attached: None,
        });
        let actor = MicrophoneFeed::spawn(microphone);
        actor.ask(RemoveInput).await.unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(1), ready)
                .await
                .expect("deselection left setup running"),
            Err(SetInputError::SetupCancelled)
        ));
        assert!(native_tx.is_canceled());
        assert_eq!(actor.ask(GetDroppedMessageCount).await.unwrap(), 0);
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reconnect_requires_the_original_live_recording_and_stream() {
        for (generation, previous_id, live, accepted) in [
            (7, 41, true, false),
            (8, 40, true, false),
            (8, 41, false, false),
            (8, 41, true, true),
        ] {
            let (error_tx, _error_rx) = flume::bounded(1);
            let (original_tx, _original_rx) = mpsc::sync_channel(1);
            let (replacement_tx, replacement_rx) = mpsc::sync_channel(1);
            let config = SupportedStreamConfig::new(
                1,
                cpal::SampleRate(48_000),
                cpal::SupportedBufferSize::Unknown,
                SampleFormat::F32,
            );
            let mut token = Some(Arc::new(()));
            let mut microphone = MicrophoneFeed::new(error_tx);
            microphone.lock_generation = 8;
            microphone.state = State::Locked {
                inner: AttachedState {
                    id: 41,
                    label: "requested".into(),
                    config: config.clone(),
                    buffer_size_frames: None,
                    done_tx: original_tx,
                },
                token: Arc::downgrade(token.as_ref().unwrap()),
            };
            if !live {
                drop(token.take());
            }
            microphone.handle_locked_input_reconnected(LockedInputReconnected {
                previous_id,
                generation,
                id: 42,
                label: "requested".into(),
                config,
                buffer_size_frames: None,
                done_tx: replacement_tx,
            });
            assert!(matches!(&microphone.state, State::Locked { inner, .. }
                if inner.id == if accepted { 42 } else { 41 }));
            assert_eq!(
                matches!(replacement_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
                accepted,
            );
        }
    }

    #[test]
    fn repeated_stream_errors_are_coalesced_while_a_notification_is_pending() {
        let (sender, receiver) = flume::unbounded();
        let mut report = microphone_stream_error_handler(sender, |_| {});
        for _ in 0..1024 {
            report(StreamError::DeviceNotAvailable);
        }
        assert_eq!(receiver.len(), 1);
    }

    #[test]
    fn stream_error_consumers_can_receive_a_later_recovery_attempt() {
        let (sender, receiver) = flume::bounded(1);
        let mut report = microphone_stream_error_handler(sender, |_| {});
        report(StreamError::DeviceNotAvailable);
        assert!(receiver.try_recv().is_ok());
        report(StreamError::DeviceNotAvailable);
        assert!(receiver.try_recv().is_ok());
    }

    #[test]
    fn stream_error_callback_never_waits_for_a_receiver() {
        let (sender, receiver) = flume::bounded(0);
        let mut report = microphone_stream_error_handler(sender, |_| {});
        report(StreamError::DeviceNotAvailable);
        assert!(receiver.is_empty());
        drop(receiver);
        report(StreamError::DeviceNotAvailable);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_audio_stop_flush_requires_the_same_confirmed_monitor() {
        use crate::sources::screen_capture::{SystemAudioCaptureRoute, SystemAudioStaging};

        let route = SystemAudioCaptureRoute {
            stream_id: 7,
            source_output: 12,
        };
        let replacement = SystemAudioCaptureRoute {
            stream_id: 8,
            ..route
        };
        let sample_at = Instant::now();
        let mut staging = SystemAudioStaging::new(Duration::from_secs(2));
        staging.note_attached(sample_at.checked_sub(Duration::from_millis(10)).unwrap());
        let sample = MicrophoneSamples {
            stream_id: route.stream_id,
            data: vec![1; 480 * 4],
            format: SampleFormat::F32,
            sample_rate: 48_000,
            channels: 1,
            info: synthetic::zero_callback_info(),
            timestamp: Timestamp::Instant(sample_at),
            capture_epoch: 0,
        };
        assert!(staging.push(sample_at, sample.clone()));
        let hold = SystemAudioHold {
            staging: Arc::new(std::sync::Mutex::new(staging)),
            route: Arc::new(std::sync::Mutex::new(Some(route))),
        };
        for changed in [None, Some(replacement)] {
            *hold.route.lock().unwrap() = Some(route);
            let released = hold.flush_confirmed(Some(route), |output| {
                assert_eq!(output, route.source_output);
                *hold.route.lock().unwrap() = changed;
                true
            });
            assert!(released.is_empty());
        }
        *hold.route.lock().unwrap() = Some(route);
        let released = hold.flush_confirmed(Some(route), |_| true);
        assert_eq!(released.len(), 1);
        assert_eq!(released[0].data, sample.data);
        assert!(hold.staging.lock().unwrap().push(Instant::now(), sample));
        assert!(hold.flush_confirmed(Some(route), |_| false).is_empty());
        assert!(hold.flush_confirmed(Some(route), |_| true).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_audio_feed_retains_its_input_role() {
        let (sender, _receiver) = flume::bounded(1);
        let microphone = MicrophoneFeed::new(sender.clone());
        let system_audio = MicrophoneFeed::new_system_audio(sender);
        assert_eq!(
            microphone.pulse_input_role,
            crate::sources::screen_capture::PulseInputRole::Microphone
        );
        assert_eq!(
            system_audio.pulse_input_role,
            crate::sources::screen_capture::PulseInputRole::SystemAudio
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn routed_audio_waits_until_the_route_is_confirmed() {
        let received = Instant::now();
        assert!(!audio_follows_confirmed_route(
            received,
            Some(Duration::ZERO),
            true,
            None
        ));
        assert!(audio_follows_confirmed_route(received, None, false, None));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn routed_audio_rejects_old_samples_delivered_after_the_route_changed() {
        let routed_at = cap_timestamp::Timestamps::now();
        let received = routed_at.instant() + Duration::from_millis(20);
        assert!(!audio_follows_confirmed_route(
            received,
            Some(Duration::from_millis(40)),
            true,
            Some(routed_at)
        ));
        assert!(audio_follows_confirmed_route(
            received,
            Some(Duration::from_millis(10)),
            true,
            Some(routed_at)
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn routed_audio_rejects_an_unknown_or_unrepresentable_capture_delay() {
        let routed_at = cap_timestamp::Timestamps::now();
        let received = routed_at.instant() + Duration::from_millis(20);
        assert!(!audio_follows_confirmed_route(
            received,
            None,
            true,
            Some(routed_at)
        ));
        assert!(!audio_follows_confirmed_route(
            received,
            Some(Duration::MAX),
            true,
            Some(routed_at)
        ));
    }

    #[cfg(target_os = "linux")]
    fn system_recovery_fixture() -> (MicrophoneFeed, Arc<()>, SupportedStreamConfig) {
        let (sender, _receiver) = flume::bounded(1);
        let mut feed = MicrophoneFeed::new_system_audio(sender);
        let token = Arc::new(());
        let config = SupportedStreamConfig::new(
            1,
            cpal::SampleRate(48_000),
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        feed.lock_generation = 11;
        feed.input_id_counter = 8;
        feed.state = State::Locked {
            inner: AttachedState {
                id: 7,
                label: "synthetic-system".into(),
                config: config.clone(),
                buffer_size_frames: None,
                done_tx,
            },
            token: Arc::downgrade(&token),
        };
        (feed, token, config)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_error_schedules_one_reconnect_and_ignores_stale_errors() {
        let (mut feed, _token, _) = system_recovery_fixture();
        assert!(feed.take_system_error_reconnect(6).is_none());
        let request = feed.take_system_error_reconnect(7).unwrap();
        assert_eq!((request.id, request.generation), (7, 11));
        assert!(feed.take_system_error_reconnect(7).is_none());
        assert!(feed.system_reconnect_request_is_current(request));
        feed.lock_generation += 1;
        assert!(!feed.system_reconnect_request_is_current(request));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn microphone_errors_do_not_enter_system_audio_recovery() {
        let (mut feed, _token, _) = system_recovery_fixture();
        feed.pulse_input_role = crate::sources::screen_capture::PulseInputRole::Microphone;
        assert!(feed.take_system_error_reconnect(7).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn lost_system_audio_device_records_silence_and_is_reported_at_stop() {
        let (mut feed, _token, _config) = system_recovery_fixture();
        let health = RecordingSourceHealth::new(11, Arc::new(StreamHealth::new(7)));
        feed.recording_health = Some(health.clone());
        let actor = MicrophoneFeed::spawn(feed);
        let ready = actor
            .ask(ReconnectSystemInput {
                id: 7,
                generation: 11,
            })
            .await
            .unwrap();
        let error = ready.await.expect_err("missing monitor must not reopen");
        tokio::time::timeout(Duration::from_secs(2), async {
            while health.stop_error().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("reconnect error {error} was not reported at Stop"));
        assert!(
            health.terminal_error().is_none(),
            "a device that is gone records silence instead of failing the take"
        );
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn watchdog_joins_pending_system_reconnect_without_reopening_device() {
        let (mut feed, _token, config) = system_recovery_fixture();
        let (ready_tx, ready_rx) = oneshot::channel();
        feed.system_reconnect = Some(SystemReconnect {
            previous_id: 7,
            id: 8,
            generation: 11,
            label: "synthetic-system".into(),
            ready: async move { ready_rx.await.unwrap() }.boxed().shared(),
        });
        let actor = MicrophoneFeed::spawn(feed);
        let first = actor
            .ask(SetInput {
                label: "synthetic-system".into(),
                settings: None,
            })
            .await
            .unwrap();
        let second = actor
            .ask(SetInput {
                label: "synthetic-system".into(),
                settings: None,
            })
            .await
            .unwrap();
        ready_tx.send(Ok((config, None))).unwrap();
        assert_eq!(first.await.unwrap().sample_rate(), cpal::SampleRate(48_000));
        assert_eq!(
            second.await.unwrap().sample_rate(),
            cpal::SampleRate(48_000)
        );
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stale_system_reconnect_completion_cannot_replace_current_input() {
        let (mut feed, _token, config) = system_recovery_fixture();
        feed.system_reconnect = Some(SystemReconnect {
            previous_id: 7,
            id: 8,
            generation: 11,
            label: "synthetic-system".into(),
            ready: futures::future::ready(Ok((config.clone(), None)))
                .boxed()
                .shared(),
        });
        for (previous_id, generation, id) in [(6, 11, 8), (7, 10, 8), (7, 11, 9)] {
            let (done_tx, _done_rx) = mpsc::sync_channel(1);
            feed.handle_locked_input_reconnected(LockedInputReconnected {
                previous_id,
                generation,
                id,
                label: "synthetic-system".into(),
                config: config.clone(),
                buffer_size_frames: None,
                done_tx,
            });
            assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id==7));
            assert!(feed.system_reconnect.is_some());
        }
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        feed.handle_locked_input_reconnected(LockedInputReconnected {
            previous_id: 7,
            generation: 11,
            id: 8,
            label: "synthetic-system".into(),
            config,
            buffer_size_frames: None,
            done_tx,
        });
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id==8));
        assert!(feed.system_reconnect.is_none());
        assert!(feed.take_system_error_reconnect(7).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn system_unlock_cancels_pending_rebuild_and_rejects_late_completion() {
        let (mut feed, token, config) = system_recovery_fixture();
        let cancel = feed.system_stream_cancel.clone();
        let ready =
            cancellable_system_stream_ready(futures::future::pending().boxed(), cancel.clone())
                .shared();
        feed.system_reconnect = Some(SystemReconnect {
            previous_id: 7,
            id: 8,
            generation: 11,
            label: "synthetic-system".into(),
            ready: ready.clone(),
        });
        let actor = MicrophoneFeed::spawn(feed);
        drop(token);
        actor.tell(Unlock { generation: 11 }).await.unwrap();
        actor.ask(GetDroppedMessageCount).await.unwrap();
        assert!(cancel.is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), ready)
                .await
                .unwrap()
                .is_err()
        );
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        actor
            .tell(LockedInputReconnected {
                previous_id: 7,
                generation: 11,
                id: 8,
                label: "synthetic-system".into(),
                config,
                buffer_size_frames: None,
                done_tx,
            })
            .await
            .unwrap();
        actor.ask(GetDroppedMessageCount).await.unwrap();
        assert!(matches!(
            done_rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn pending_system_stream_error_cancels_ready_and_rejects_completion() {
        let (mut feed, _token, config) = system_recovery_fixture();
        let cancel = feed.system_stream_cancel.clone();
        let ready =
            cancellable_system_stream_ready(futures::future::pending().boxed(), cancel.clone())
                .shared();
        feed.system_reconnect = Some(SystemReconnect {
            previous_id: 7,
            id: 8,
            generation: 11,
            label: "synthetic-system".into(),
            ready: ready.clone(),
        });
        assert!(feed.take_system_error_reconnect(6).is_none());
        assert!(!cancel.is_cancelled());
        assert!(feed.take_system_error_reconnect(8).is_none());
        assert!(cancel.is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(100), ready)
                .await
                .unwrap()
                .is_err()
        );
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        feed.handle_locked_input_reconnected(LockedInputReconnected {
            previous_id: 7,
            generation: 11,
            id: 8,
            label: "synthetic-system".into(),
            config,
            buffer_size_frames: None,
            done_tx,
        });
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 7));
        assert!(matches!(
            done_rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(feed.take_system_error_reconnect(8).is_none());
        assert!(feed.take_system_error_reconnect(7).is_none());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn fault_after_ready_success_retires_cached_reconnect_before_completion() {
        let (mut feed, _token, config) = system_recovery_fixture();
        let ready = futures::future::ready(Ok((config.clone(), None)))
            .boxed()
            .shared();
        ready.clone().await.unwrap();
        feed.system_reconnect = Some(SystemReconnect {
            previous_id: 7,
            id: 8,
            generation: 11,
            label: "synthetic-system".into(),
            ready,
        });
        assert!(feed.take_system_error_reconnect(8).is_none());
        assert!(feed.system_reconnect.is_none());
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        feed.handle_locked_input_reconnected(LockedInputReconnected {
            previous_id: 7,
            generation: 11,
            id: 8,
            label: "synthetic-system".into(),
            config,
            buffer_size_frames: None,
            done_tx,
        });
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 7));
        assert!(feed.system_reconnect.is_none());
        assert!(matches!(
            done_rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(feed.take_system_error_reconnect(8).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dropping_system_feed_cancels_stream_and_recovery_work() {
        let (feed, _token, _) = system_recovery_fixture();
        let cancel = feed.system_stream_cancel.clone();
        drop(feed);
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn native_error_notifies_recovery_only_once_per_stream() {
        let (sender, _receiver) = flume::bounded(1);
        let calls = Arc::new(AtomicU64::new(0));
        let observed = calls.clone();
        let mut handler = microphone_stream_error_handler(sender, move |_| {
            observed.fetch_add(1, Ordering::Relaxed);
        });
        for _ in 0..1024 {
            handler(StreamError::DeviceNotAvailable);
        }
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    async fn locked_test_microphone()
    -> (ActorRef<MicrophoneFeed>, MicrophoneFeedLock, InputConnected) {
        let (error_tx, _error_rx) = flume::bounded(1);
        let (done_tx, _done_rx) = mpsc::sync_channel(1);
        let config = SupportedStreamConfig::new(
            1,
            cpal::SampleRate(48_000),
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        let connection = InputConnected {
            id: 1,
            label: "test microphone".to_string(),
            config: config.clone(),
            buffer_size_frames: Some(480),
            done_tx: done_tx.clone(),
        };
        let mut microphone = MicrophoneFeed::new(error_tx);
        microphone.state = State::Open(OpenState {
            connecting: Some(ConnectingState {
                id: 1,
                _cancel_setup: None,
                ready: futures::future::ready(Ok(InputConnected {
                    id: 1,
                    label: "test microphone".to_string(),
                    config,
                    buffer_size_frames: Some(480),
                    done_tx,
                }))
                .boxed(),
            }),
            attached: None,
        });
        let feed = MicrophoneFeed::spawn(microphone);
        let lock = feed.ask(Lock).await.unwrap();
        (feed, lock, connection)
    }

    #[tokio::test]
    async fn microphone_late_connection_notification_keeps_locked_feed_alive() {
        let (feed, lock, connection) = locked_test_microphone().await;
        feed.tell(connection).await.unwrap();
        let result = feed.ask(GetDroppedMessageCount).await;
        drop(lock);
        feed.kill();
        feed.wait_for_stop().await;
        assert!(
            result.is_ok(),
            "late connection notification stopped the feed: {result:?}"
        );
    }

    #[tokio::test]
    async fn microphone_late_failure_notification_keeps_locked_feed_alive() {
        let (feed, lock, _connection) = locked_test_microphone().await;
        feed.tell(InputConnectFailed { id: 1 }).await.unwrap();
        let result = feed.ask(GetDroppedMessageCount).await;
        drop(lock);
        feed.kill();
        feed.wait_for_stop().await;
        assert!(
            result.is_ok(),
            "late failure notification stopped the feed: {result:?}"
        );
    }

    fn config_range(rate: u32, channels: u16) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            cpal::SampleRate(rate),
            cpal::SampleRate(rate),
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    fn estimate_rate(
        configured_rate: u32,
        frames_per_interval: usize,
        interval: Duration,
    ) -> Option<u32> {
        let mut observation = SampleRateObservation::new(configured_rate);
        let mut result = None;

        for _ in 0..SAMPLE_RATE_ESTIMATE_MIN_INTERVALS {
            result = observation.push(frames_per_interval, interval);
        }

        result
    }

    #[test]
    fn sample_rate_observation_keeps_configured_rate() {
        assert_eq!(
            estimate_rate(48_000, 480, Duration::from_millis(10)),
            Some(48_000)
        );
    }

    #[test]
    fn virtual_linux_microphones_use_the_backend_buffer_size() {
        let linux = cfg!(target_os = "linux");

        assert_eq!(uses_default_microphone_buffer(Some("default")), linux);
        assert_eq!(uses_default_microphone_buffer(Some("PULSE")), linux);
        assert_eq!(uses_default_microphone_buffer(Some("PipeWire")), linux);
        assert!(!uses_default_microphone_buffer(Some("USB Microphone")));
        assert!(!uses_default_microphone_buffer(None));
    }

    #[test]
    fn sample_rate_observation_keeps_configured_rate_for_small_jitter() {
        assert_eq!(
            estimate_rate(48_000, 458, Duration::from_millis(10)),
            Some(48_000)
        );
    }

    #[test]
    fn sample_rate_observation_detects_double_rate() {
        assert_eq!(
            estimate_rate(48_000, 960, Duration::from_millis(10)),
            Some(96_000)
        );
    }

    #[test]
    fn sample_rate_observation_detects_double_44100_rate() {
        assert_eq!(
            estimate_rate(44_100, 882, Duration::from_millis(10)),
            Some(88_200)
        );
    }

    #[test]
    fn sample_rate_observation_detects_lower_standard_rate() {
        assert_eq!(
            estimate_rate(48_000, 441, Duration::from_millis(10)),
            Some(44_100)
        );
    }

    #[test]
    fn sample_rate_observation_detects_half_standard_rate() {
        assert_eq!(
            estimate_rate(48_000, 240, Duration::from_millis(10)),
            Some(24_000)
        );
    }

    #[test]
    fn sample_rate_observation_ignores_distant_nonstandard_rate() {
        assert_eq!(estimate_rate(48_000, 550, Duration::from_millis(10)), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pulse_system_audio_keeps_44100_hz_on_recorded_capture_clock() {
        let callbacks = [
            (0_u64, 1_753),
            (39_744_155, 1_764),
            (79_741_372, 1_764),
            (184_702_916, 1_764),
            (228_491_099, 1_764),
            (308_470_744, 1_764),
            (378_109_401, 1_764),
            (424_985_836, 1_764),
            (471_856_379, 1_764),
            (518_722_108, 1_764),
            (566_270_997, 1_764),
            (613_252_336, 1_764),
            (659_366_464, 1_764),
            (706_268_270, 1_764),
            (753_541_837, 1_764),
            (800_545_819, 1_764),
            (846_908_195, 1_764),
            (893_797_947, 1_764),
            (940_690_062, 1_764),
            (987_939_490, 1_764),
            (1_034_511_905, 1_764),
            (1_114_164_397, 1_686),
            (1_194_367_304, 1_844),
            (1_277_397_363, 1_764),
        ];
        let mut observation = SampleRateObservation::new(44_100);
        let mut adaptive = RateChangeGate::new(44_100);
        let mut pulse = RateChangeGate::new(44_100);
        pulse.fixed_pulse_rate = true;
        let mut decisions = Vec::new();
        for (index, pair) in callbacks.windows(2).enumerate() {
            let elapsed = Duration::from_nanos(pair[1].0.saturating_sub(pair[0].0));
            let Some(inferred) = observation.push(pair[0].1, elapsed) else {
                continue;
            };
            observation.reset();
            decisions.push((index + 1, inferred));
            assert_eq!(pulse.observe(inferred), 44_100);
            adaptive.observe(inferred);
        }
        assert_eq!(decisions, [(4, 32_000), (10, 32_000), (23, 32_000)]);
        assert_eq!(adaptive.current_rate, 32_000);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pulse_input_keeps_negotiated_rate_when_callbacks_catch_up_in_bursts() {
        for (frames, inferred_rate, tail) in [(441, 22_050, 1_800), (1_753, 32_000, 2_696)] {
            let mut gate = RateChangeGate::new(44_100);
            gate.fixed_pulse_rate = true;
            let mut observation = SampleRateObservation::new(44_100);
            let delayed = Duration::from_secs_f64(frames as f64 / f64::from(inferred_rate));
            let total = Duration::from_secs_f64((frames * 4 + tail) as f64 / 44_100.0);
            let catch_up = total.saturating_sub(delayed * 4);
            assert!(catch_up < SAMPLE_RATE_ESTIMATE_MIN_DELTA);
            for _ in 0..SAMPLE_RATE_CHANGE_AGREEMENTS {
                for _ in 0..3 {
                    assert_eq!(observation.push(frames, delayed), None);
                }
                let inferred = observation.push(frames, delayed).unwrap();
                assert_eq!(inferred, inferred_rate);
                assert_eq!(gate.observe(inferred), 44_100);
                observation.reset();
                assert_eq!(observation.push(tail, catch_up), None);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pulse_input_uses_the_rate_of_each_new_stream() {
        for rate in [44_100, 22_050, 32_000, 48_000] {
            let mut gate = RateChangeGate::new(rate);
            gate.fixed_pulse_rate = true;
            for _ in 0..SAMPLE_RATE_CHANGE_AGREEMENTS {
                assert_eq!(gate.observe(96_000), rate);
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn direct_alsa_still_follows_real_rate_changes() {
        let mut gate = RateChangeGate::new(44_100);
        for rate in [22_050, 32_000, 48_000, 44_100] {
            for _ in 0..SAMPLE_RATE_CHANGE_AGREEMENTS {
                gate.observe(rate);
            }
            assert_eq!(gate.current_rate, rate);
        }
    }

    #[test]
    fn rate_change_gate_debounces_single_window_flip() {
        let mut gate = RateChangeGate::new(48_000);

        // A lone divergent window must not change the active rate...
        assert_eq!(gate.observe(44_100), 48_000);
        // ...and a window back at the true rate clears the candidate.
        assert_eq!(gate.observe(48_000), 48_000);
        assert_eq!(gate.observe(44_100), 48_000);
        assert_eq!(gate.observe(48_000), 48_000);

        // Only SAMPLE_RATE_CHANGE_AGREEMENTS consecutive agreeing windows switch.
        assert_eq!(gate.observe(44_100), 48_000);
        assert_eq!(gate.observe(44_100), 48_000);
        assert_eq!(gate.observe(44_100), 44_100);
    }

    #[test]
    fn rate_change_gate_resets_candidate_on_disagreement() {
        let mut gate = RateChangeGate::new(48_000);

        assert_eq!(gate.observe(44_100), 48_000);
        // A different candidate restarts the agreement count.
        assert_eq!(gate.observe(24_000), 48_000);
        assert_eq!(gate.observe(24_000), 48_000);
        assert_eq!(gate.observe(24_000), 24_000);
    }

    #[test]
    fn rate_change_gate_clear_pending_keeps_active_rate() {
        let mut gate = RateChangeGate::new(48_000);

        assert_eq!(gate.observe(44_100), 48_000);
        gate.clear_pending();
        // After clearing, the candidate must start over rather than flip early.
        assert_eq!(gate.observe(44_100), 48_000);
        assert_eq!(gate.observe(44_100), 48_000);
        assert_eq!(gate.observe(44_100), 44_100);
    }

    #[test]
    fn callback_frame_count_uses_channel_count() {
        let frames =
            callback_frame_count(960 * 2 * std::mem::size_of::<f32>(), SampleFormat::F32, 2);

        assert_eq!(frames, 960);
    }

    #[test]
    fn normalize_pending_timestamp_advances_stale_startup_timestamps() {
        let base = Timestamp::Instant(Instant::now());
        let expected = base + Duration::from_millis(35);
        let mut timestamp = base;

        assert!(normalize_pending_timestamp(
            &mut timestamp,
            Some(expected),
            pending_timestamp_stale_threshold(Duration::from_millis(35))
        ));

        assert_eq!(
            timestamp_duration_since(timestamp, expected),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn normalize_pending_timestamp_keeps_small_startup_jitter() {
        let base = Timestamp::Instant(Instant::now());
        let expected = base + Duration::from_millis(35);
        let jittered = expected - Duration::from_millis(3);
        let mut timestamp = jittered;

        assert!(!normalize_pending_timestamp(
            &mut timestamp,
            Some(expected),
            pending_timestamp_stale_threshold(Duration::from_millis(35))
        ));

        assert_eq!(
            timestamp_duration_since(timestamp, jittered),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn normalize_pending_timestamp_keeps_forward_timestamps() {
        let base = Timestamp::Instant(Instant::now());
        let expected = base + Duration::from_millis(35);
        let forward = expected + Duration::from_millis(2);
        let mut timestamp = forward;

        assert!(!normalize_pending_timestamp(
            &mut timestamp,
            Some(expected),
            pending_timestamp_stale_threshold(Duration::from_millis(35))
        ));

        assert_eq!(
            timestamp_duration_since(timestamp, forward),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn normalize_pending_timestamps_recovers_repeated_stale_startup_sequence() {
        let base = Timestamp::Instant(Instant::now());
        let sample_duration = Duration::from_millis(35);
        let mut timestamps = [base; 8];

        let adjusted_frames =
            normalize_pending_timestamps(timestamps.iter_mut().map(|ts| (ts, sample_duration)));

        assert_eq!(adjusted_frames, 7);
        for (index, timestamp) in timestamps.iter().copied().enumerate() {
            let expected = base + sample_duration * index as u32;
            assert_eq!(
                timestamp_duration_since(timestamp, expected),
                Some(Duration::ZERO)
            );
        }
    }

    #[test]
    fn normalize_pending_timestamps_preserves_small_jitter_sequence() {
        let base = Timestamp::Instant(Instant::now());
        let sample_duration = Duration::from_millis(35);
        let mut timestamps = vec![
            base,
            base + Duration::from_millis(32),
            base + Duration::from_millis(64),
            base + Duration::from_millis(96),
        ];
        let original = timestamps.clone();

        let adjusted_frames =
            normalize_pending_timestamps(timestamps.iter_mut().map(|ts| (ts, sample_duration)));

        assert_eq!(adjusted_frames, 0);
        for (timestamp, expected) in timestamps.into_iter().zip(original) {
            assert_eq!(
                timestamp_duration_since(timestamp, expected),
                Some(Duration::ZERO)
            );
        }
    }

    #[test]
    fn preferred_config_uses_requested_rate_when_supported() {
        let configs = [config_range(48_000, 1), config_range(96_000, 1)];

        let selected = select_preferred_config(
            &configs,
            &MicrophoneDeviceSettings {
                sample_rate: Some(96_000),
                channels: Some(1),
            },
        )
        .expect("config");

        assert_eq!(selected.sample_rate().0, 96_000);
        assert_eq!(selected.channels(), 1);
    }

    #[test]
    fn preferred_config_falls_back_when_requested_rate_is_unsupported() {
        let configs = [config_range(44_100, 1)];

        let selected = select_preferred_config(
            &configs,
            &MicrophoneDeviceSettings {
                sample_rate: Some(96_000),
                channels: Some(1),
            },
        )
        .expect("config");

        assert_eq!(selected.sample_rate().0, 44_100);
        assert_eq!(selected.channels(), 1);
    }

    #[test]
    fn preferred_config_never_panics_for_stale_settings_matrix() {
        let configs = [
            config_range(44_100, 1),
            config_range(48_000, 1),
            config_range(96_000, 1),
            config_range(48_000, 2),
        ];
        let sample_rates = [
            None,
            Some(8_000),
            Some(44_100),
            Some(48_000),
            Some(96_000),
            Some(192_000),
        ];
        let channels = [None, Some(1), Some(2), Some(8)];

        for sample_rate in sample_rates {
            for channels in channels {
                let settings = MicrophoneDeviceSettings {
                    sample_rate,
                    channels,
                };
                let result =
                    std::panic::catch_unwind(|| select_preferred_config(&configs, &settings));

                assert!(
                    result.is_ok(),
                    "select_preferred_config panicked for settings={settings:?}"
                );

                if let Some(selected) = result.expect("panic checked") {
                    assert!(
                        configs.iter().any(|config| {
                            config.channels() == selected.channels()
                                && supports_sample_rate(config, selected.sample_rate())
                        }),
                        "selected unsupported config {selected:?} for settings={settings:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn collect_supported_formats_extracts_standard_rates_in_descending_order() {
        let formats = collect_supported_formats([(44_100, 96_000, 1), (16_000, 16_000, 2)]);
        assert_eq!(
            formats,
            vec![
                MicrophoneDeviceSettings {
                    sample_rate: Some(96_000),
                    channels: Some(1),
                },
                MicrophoneDeviceSettings {
                    sample_rate: Some(48_000),
                    channels: Some(1),
                },
                MicrophoneDeviceSettings {
                    sample_rate: Some(44_100),
                    channels: Some(1),
                },
                MicrophoneDeviceSettings {
                    sample_rate: Some(16_000),
                    channels: Some(2),
                },
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_hal_summaries_and_formats_match_cpal() {
        let summaries = MicrophoneFeed::list_input_summaries();
        let names = MicrophoneFeed::list_names();
        let summary_names = summaries
            .iter()
            .map(|summary| summary.name.clone())
            .collect::<Vec<_>>();
        assert_eq!(summary_names, names);

        let host = cpal::default_host();
        let mut cpal_names = IndexMap::new();
        if let Some(name) = host
            .default_input_device()
            .and_then(|device| device.name().ok())
            .filter(|name| !name.is_empty())
        {
            cpal_names.insert(name, ());
        }
        for device in host.input_devices().unwrap() {
            if let Ok(name) = device.name()
                && !name.is_empty()
            {
                cpal_names.entry(name).or_insert(());
            }
        }
        assert_eq!(
            summary_names,
            cpal_names.into_keys().collect::<Vec<_>>(),
            "HAL device list or order diverged from CPAL"
        );

        let cpal_devices = MicrophoneFeed::list();
        for (name, (device, _)) in &cpal_devices {
            let summary = summaries
                .iter()
                .find(|summary| &summary.name == name)
                .unwrap_or_else(|| panic!("missing HAL summary for {name}"));
            let cpal_default = device.default_input_config().ok();
            assert_eq!(
                summary.sample_rate,
                cpal_default.as_ref().map(|config| config.sample_rate().0),
                "sample rate mismatch for {name}"
            );
            assert_eq!(
                summary.channels,
                cpal_default.as_ref().map(|config| config.channels()),
                "channel count mismatch for {name}"
            );

            let hal_formats = MicrophoneFeed::supported_input_formats(name)
                .unwrap_or_else(|error| panic!("HAL formats failed for {name}: {error}"));
            let cpal_formats =
                collect_supported_formats(device.supported_input_configs().unwrap().filter_map(
                    |config| {
                        ffmpeg_sample_format_for(config.sample_format()).map(|_| {
                            (
                                config.min_sample_rate().0,
                                config.max_sample_rate().0,
                                config.channels(),
                            )
                        })
                    },
                ));
            assert_eq!(hal_formats, cpal_formats, "format mismatch for {name}");
        }

        assert!(MicrophoneFeed::supported_input_formats("__cap_nonexistent_mic__").is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod required_recording_health_tests {
    use super::*;

    fn microphone_fixture() -> (
        MicrophoneFeed,
        RecordingSourceHealth,
        SupportedStreamConfig,
        Arc<()>,
    ) {
        let (errors, _) = flume::bounded(1);
        let mut feed = MicrophoneFeed::new(errors);
        let health = RecordingSourceHealth::new(3, Arc::new(StreamHealth::new(7)));
        let config = SupportedStreamConfig::new(
            1,
            cpal::SampleRate(48_000),
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        let token = Arc::new(());
        let (done_tx, _) = mpsc::sync_channel(1);
        feed.lock_generation = 3;
        feed.recording_health = Some(health.clone());
        feed.state = State::Locked {
            inner: AttachedState {
                id: 7,
                label: "synthetic-microphone".into(),
                config: config.clone(),
                buffer_size_frames: None,
                done_tx,
            },
            token: Arc::downgrade(&token),
        };
        (feed, health, config, token)
    }

    fn replacement(
        config: SupportedStreamConfig,
        generation: u64,
        previous_id: u32,
        id: u32,
    ) -> LockedInputReconnected {
        let (done_tx, _) = mpsc::sync_channel(1);
        LockedInputReconnected {
            previous_id,
            generation,
            id,
            label: "synthetic-microphone".into(),
            config,
            buffer_size_frames: None,
            done_tx,
        }
    }

    #[test]
    fn older_microphone_rebuild_cannot_split_actual_input_from_current_health() {
        let (mut feed, health, config, _token) = microphone_fixture();
        health.begin_reconnect(3, Arc::new(StreamHealth::new(8)));
        health.begin_reconnect(3, Arc::new(StreamHealth::new(9)));
        feed.handle_locked_input_reconnected(replacement(config.clone(), 3, 7, 8));
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 7));
        assert!(health.frame_is_current(7));
        feed.handle_locked_input_reconnected(replacement(config, 3, 7, 9));
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 9));
        assert!(health.frame_is_current(9));
        assert!(!health.frame_is_current(8));
    }

    #[test]
    fn old_lock_or_previous_input_completion_cannot_replace_current_microphone() {
        let (mut feed, health, config, _token) = microphone_fixture();
        health.begin_reconnect(3, Arc::new(StreamHealth::new(8)));
        feed.handle_locked_input_reconnected(replacement(config.clone(), 2, 7, 8));
        feed.handle_locked_input_reconnected(replacement(config, 3, 6, 8));
        assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 7));
        assert!(health.frame_is_current(7));
        assert!(health.expects_reconnect(3, 8));
    }

    #[test]
    fn actual_backend_callback_requires_replacement_frame_before_success() {
        let stream = Arc::new(StreamHealth::new(7));
        let health = RecordingSourceHealth::new(3, stream.clone());
        let (tx, _rx) = flume::bounded(1);
        let mut callback = microphone_stream_error_handler(tx, move |_| {
            stream.failed.store(true, Ordering::Release);
        });
        callback(StreamError::DeviceNotAvailable);
        assert!(health.terminal_error().is_none());
        assert!(health.stop_error().is_some());
        let replacement = Arc::new(StreamHealth::new(8));
        health.begin_reconnect(3, replacement);
        health.commit_reconnect(3, 8);
        assert!(health.stop_error().is_some());
        assert!(!health.frame_is_current(7));
        health.accepted_frame(7);
        assert!(health.stop_error().is_some());
        assert!(health.frame_is_current(8));
        health.accepted_frame(8);
        assert!(health.stop_error().is_none());
    }

    #[tokio::test]
    async fn pulse_loss_failed_rebuild_is_retained_before_ready_reply() {
        let stream = Arc::new(StreamHealth::new(0));
        let health = RecordingSourceHealth::new(1, stream.clone());
        stream.failed.store(true, Ordering::Release);
        health.begin_reconnect(1, Arc::new(StreamHealth::new(1)));
        let (tx, rx) = tokio::sync::oneshot::channel();
        let ready = health.observe_ready(
            1,
            1,
            async move {
                rx.await.unwrap();
                Err(SetInputError::DeviceNotFound)
            }
            .boxed(),
            || true,
        );
        assert!(health.terminal_error().is_none());
        tx.send(()).unwrap();
        assert!(ready.await.is_err());
        // Nothing to open is not terminal: the recording goes on, and Stop
        // reports the microphone unless a later rebuild replaces it.
        assert!(health.terminal_error().is_none());
        assert!(health.stop_error().is_some());
        health.commit_reconnect(1, 1);
        health.accepted_frame(1);
        assert!(health.stop_error().is_some());
    }

    #[tokio::test]
    async fn an_unplugged_microphone_is_retried_until_it_returns() {
        let stream = Arc::new(StreamHealth::new(0));
        let health = RecordingSourceHealth::new(1, stream.clone());
        stream.failed.store(true, Ordering::Release);
        for (id, error) in [
            (1, SetInputError::DeviceNotFound),
            (
                2,
                SetInputError::BuildStream(
                    "A backend-specific error has occurred: ALSA function 'snd_pcm_hw_params' failed with error 'No such file or directory (2)'".into(),
                ),
            ),
        ] {
            health.begin_reconnect(1, Arc::new(StreamHealth::new(id)));
            let ready = health.observe_ready(1, id, async move { Err(error) }.boxed(), || true);
            assert!(ready.await.is_err());
            assert!(health.terminal_error().is_none(), "attempt {id}");
            assert!(health.stop_error().is_some(), "attempt {id}");
        }
        // The device is back: the next rebuild replaces the lost stream.
        health.begin_reconnect(1, Arc::new(StreamHealth::new(3)));
        health.commit_reconnect(1, 3);
        health.accepted_frame(3);
        assert!(health.terminal_error().is_none());
        assert!(health.stop_error().is_none());
    }

    #[tokio::test]
    async fn stop_says_how_long_the_microphone_was_missing() {
        let stream = Arc::new(StreamHealth::new(0));
        let health = RecordingSourceHealth::new(1, stream.clone());
        health.accepted_frame(0);
        stream.failed.store(true, Ordering::Release);
        health.begin_reconnect(1, Arc::new(StreamHealth::new(1)));
        let ready = health.observe_ready(
            1,
            1,
            async { Err(SetInputError::DeviceNotFound) }.boxed(),
            || true,
        );
        assert!(ready.await.is_err());
        assert!(health.missing_report().is_none());
        let error = health.stop_error().unwrap();
        assert!(
            error.contains("was missing for") && error.contains("did not come back"),
            "{error}"
        );
        // Back: Stop is clean, and the time it was missing is reported.
        health.begin_reconnect(1, Arc::new(StreamHealth::new(2)));
        health.commit_reconnect(1, 2);
        health.accepted_frame(2);
        assert!(health.stop_error().is_none());
        assert!(health.missing_report().unwrap().contains("was missing for"));
    }

    #[tokio::test]
    async fn a_failed_rebuild_with_the_microphone_gone_spares_the_recording() {
        // The pulse plugin reports a server with no source left as an I/O
        // error: whether the microphone is still there decides.
        let eio = || {
            SetInputError::BuildStream(
                "A backend-specific error has occurred: ALSA function 'snd_pcm_hw_params' failed with error 'I/O error (5)'".into(),
            )
        };
        for (present, terminal) in [(false, false), (true, true)] {
            let stream = Arc::new(StreamHealth::new(0));
            let health = RecordingSourceHealth::new(1, stream.clone());
            stream.failed.store(true, Ordering::Release);
            health.begin_reconnect(1, Arc::new(StreamHealth::new(1)));
            let error = eio();
            let ready =
                health.observe_ready(1, 1, async move { Err(error) }.boxed(), move || present);
            assert!(ready.await.is_err());
            assert_eq!(
                health.terminal_error().is_some(),
                terminal,
                "present {present}"
            );
        }
    }

    #[test]
    fn only_a_device_that_is_gone_spares_the_recording() {
        for error in [
            SetInputError::BuildStreamCrashed,
            SetInputError::SetupCancelled,
            SetInputError::SetupTimedOut,
            SetInputError::PlayStream("Device or resource busy".into()),
            SetInputError::BuildStream("Invalid argument".into()),
            SetInputError::BuildStream(
                "A backend-specific error has occurred: ALSA function 'snd_pcm_hw_params' failed with error 'Invalid argument (22)'".into(),
            ),
            SetInputError::BuildStream(
                "The requested stream configuration is not supported by the device.".into(),
            ),
        ] {
            assert!(!super::rebuild_found_no_device(&error), "{error}");
        }
        for error in [
            SetInputError::DeviceNotFound,
            SetInputError::BuildStream(
                "A backend-specific error has occurred: ALSA function 'snd_pcm_hw_params' failed with error 'No such file or directory (2)'".into(),
            ),
            SetInputError::BuildStream(
                "The requested device is no longer available. For example, it has been unplugged.".into(),
            ),
        ] {
            assert!(super::rebuild_found_no_device(&error), "{error}");
        }
    }

    #[tokio::test]
    async fn a_rebuild_failing_for_another_reason_still_fails_the_recording() {
        let stream = Arc::new(StreamHealth::new(0));
        let health = RecordingSourceHealth::new(1, stream.clone());
        stream.failed.store(true, Ordering::Release);
        health.begin_reconnect(1, Arc::new(StreamHealth::new(1)));
        let ready = health.observe_ready(
            1,
            1,
            async { Err(SetInputError::BuildStream("Invalid argument".into())) }.boxed(),
            || true,
        );
        assert!(ready.await.is_err());
        assert!(
            health
                .terminal_error()
                .unwrap()
                .contains("Invalid argument")
        );
    }

    #[test]
    fn system_audio_reconnect_failure_stays_quiet_until_the_grace_ends() {
        let health = RecordingSourceHealth::new(1, Arc::new(StreamHealth::new(7)));
        health.defer_loss(Duration::from_millis(40));
        health.begin_reconnect(1, Arc::new(StreamHealth::new(8)));
        health.fail_reconnect(1, 8, "DeviceNotFound".into());
        assert!(health.terminal_error().is_none());
        std::thread::sleep(Duration::from_millis(50));
        assert!(health.terminal_error().unwrap().contains("DeviceNotFound"));
    }

    #[test]
    fn system_audio_moved_onto_a_microphone_is_dropped_until_the_grace_ends() {
        let health = RecordingSourceHealth::new(1, Arc::new(StreamHealth::new(7)));
        health.note_system_audio_route_loss(7, Duration::from_millis(40));
        assert!(!health.reconnectable_frame(7));
        assert!(!health.frame_is_current(7));
        assert!(!health.capture_epoch_current(0));
        assert!(health.terminal_error().is_none());
        health.note_system_audio_route_loss(9, Duration::from_millis(40));
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            health
                .terminal_error()
                .unwrap()
                .contains("left the output monitor")
        );
        health.restore_system_audio_capture(7);
        assert!(health.terminal_error().is_some());
        assert!(!health.reconnectable_frame(7));
    }

    #[test]
    fn system_audio_reattach_clears_the_route_loss_before_the_grace_ends() {
        let health = RecordingSourceHealth::new(1, Arc::new(StreamHealth::new(7)));
        health.block_system_audio_capture(7);
        health.note_system_audio_route_loss(7, Duration::from_millis(40));
        assert!(!health.reconnectable_frame(7));
        health.restore_system_audio_capture(7);
        std::thread::sleep(Duration::from_millis(50));
        assert!(health.terminal_error().is_none());
        assert!(health.reconnectable_frame(7));
        health.block_system_audio_capture(8);
        assert!(health.reconnectable_frame(7));
    }

    #[test]
    fn system_audio_reconnect_during_the_grace_clears_the_loss() {
        let health = RecordingSourceHealth::new(1, Arc::new(StreamHealth::new(7)));
        health.defer_loss(Duration::from_millis(40));
        let replacement = Arc::new(StreamHealth::new(8));
        health.begin_reconnect(1, replacement.clone());
        health.fail_reconnect(1, 8, "DeviceNotFound".into());
        health.commit_reconnect(1, 8);
        std::thread::sleep(Duration::from_millis(50));
        assert!(health.terminal_error().is_none());
        assert!(health.reconnectable_frame(8));
    }

    #[test]
    fn discovery_failure_is_sticky_without_a_silence_threshold() {
        let health = RecordingSourceHealth::test_healthy(7);
        health.fail_current(1, 7, "DeviceNotFound".into());
        health.begin_reconnect(1, Arc::new(StreamHealth::new(8)));
        health.commit_reconnect(1, 8);
        health.accepted_frame(8);
        assert_eq!(health.stop_error().as_deref(), Some("DeviceNotFound"));
    }

    #[test]
    fn stale_generation_and_previous_rebuild_cannot_poison_current_stream() {
        let health = RecordingSourceHealth::new(3, Arc::new(StreamHealth::new(7)));
        health.begin_reconnect(3, Arc::new(StreamHealth::new(8)));
        health.fail_current(2, 7, "stale lock".into());
        health.fail_reconnect(2, 8, "stale lock".into());
        health.fail_reconnect(3, 6, "stale rebuild".into());
        health.commit_reconnect(3, 8);
        health.fail_current(3, 7, "retired stream".into());
        health.fail_reconnect(3, 8, "late old ready error".into());
        assert!(health.stop_error().is_none());
        assert!(health.frame_is_current(8));
        assert!(!health.frame_is_current(7));
    }

    #[test]
    fn failed_pending_stream_cannot_be_committed_as_healthy() {
        let health = RecordingSourceHealth::test_healthy(7);
        let replacement = Arc::new(StreamHealth::new(8));
        health.begin_reconnect(1, replacement.clone());
        replacement.failed.store(true, Ordering::Release);
        health.commit_reconnect(1, 8);
        health.accepted_frame(8);
        assert!(health.terminal_error().is_some());
    }

    #[test]
    fn failed_current_callbacks_cannot_wait_forever_for_a_receive_timeout() {
        let stream = Arc::new(StreamHealth::new(7));
        let health = RecordingSourceHealth::new(3, stream.clone());
        let (tx, _rx) = flume::bounded(1);
        let mut callback = microphone_stream_error_handler(tx, move |_| {
            stream.failed.store(true, Ordering::Release);
        });
        callback(StreamError::DeviceNotAvailable);
        assert!(health.terminal_error().is_none());
        for _ in 0..128 {
            assert!(!health.frame_is_current(7));
        }
        let error = health.terminal_error().unwrap();
        assert!(error.contains("failed while continuing to deliver samples"));
        assert_eq!(health.stop_error(), Some(error));
    }

    #[test]
    fn failed_retired_callbacks_do_not_poison_a_healthy_current_replacement() {
        let health = RecordingSourceHealth::new(3, Arc::new(StreamHealth::new(7)));
        health.test_backend_failure();
        health.begin_reconnect(3, Arc::new(StreamHealth::new(8)));
        health.commit_reconnect(3, 8);
        for _ in 0..128 {
            assert!(!health.frame_is_current(7));
        }
        assert!(health.terminal_error().is_none());
        assert!(health.frame_is_current(8));
        health.accepted_frame(8);
        assert!(health.stop_error().is_none());
    }

    #[test]
    fn callback_failure_is_not_cleared_by_stale_or_late_rebuild_completion() {
        let (mut feed, health, config, _token) = microphone_fixture();
        health.begin_reconnect(3, Arc::new(StreamHealth::new(8)));
        health.test_backend_failure();
        assert!(!health.frame_is_current(7));
        let error = health.terminal_error();
        for generation in [2, 3] {
            feed.handle_locked_input_reconnected(replacement(config.clone(), generation, 7, 8));
            health.accepted_frame(8);
            assert!(matches!(&feed.state, State::Locked { inner, .. } if inner.id == 7));
            assert!(!health.frame_is_current(8));
            assert_eq!(health.terminal_error(), error);
            assert_eq!(health.stop_error(), error);
        }
    }

    #[test]
    fn healthy_silence_and_ready_without_backend_error_remain_successful() {
        let health = RecordingSourceHealth::test_healthy(7);
        assert!(health.stop_error().is_none());
        health.begin_reconnect(1, Arc::new(StreamHealth::new(8)));
        assert!(health.stop_error().is_none());
        health.commit_reconnect(1, 8);
        health.accepted_frame(8);
        assert!(health.stop_error().is_none());
    }
}

#[cfg(test)]
mod recording_reconnect_ownership_tests {
    use super::recording_reconnect_is_current;

    #[test]
    fn current_requested_reconnect_can_commit() {
        assert!(recording_reconnect_is_current(
            4,
            Some((4, 10, 11)),
            Some((10, "requested", true)),
            4,
            10,
            11,
            "requested"
        ));
    }

    #[test]
    fn stale_or_superseded_reconnect_cannot_commit() {
        for (generation, previous, replacement) in [(3, 10, 11), (4, 9, 11), (4, 10, 12)] {
            assert!(!recording_reconnect_is_current(
                4,
                Some((4, 10, 11)),
                Some((10, "requested", true)),
                generation,
                previous,
                replacement,
                "requested"
            ));
        }
        assert!(!recording_reconnect_is_current(
            4,
            Some((4, 10, 12)),
            Some((10, "requested", true)),
            4,
            10,
            11,
            "requested"
        ));
    }

    #[test]
    fn unlocked_or_different_device_reconnect_cannot_commit() {
        for current in [
            None,
            Some((10, "requested", false)),
            Some((10, "different", true)),
            Some((11, "requested", true)),
        ] {
            assert!(!recording_reconnect_is_current(
                4,
                Some((4, 10, 11)),
                current,
                4,
                10,
                11,
                "requested"
            ));
        }
        assert!(!recording_reconnect_is_current(
            4,
            None,
            Some((10, "requested", true)),
            4,
            10,
            11,
            "requested"
        ));
    }
}

#[cfg(all(test, windows))]
mod recording_subscription_tests {
    use super::*;
    use crate::output_pipeline::{AudioFrame, AudioMuxer, Muxer, OutputPipeline, TaskPool};

    fn config() -> SupportedStreamConfig {
        SupportedStreamConfig::new(
            1,
            cpal::SampleRate(48_000),
            cpal::SupportedBufferSize::Unknown,
            SampleFormat::F32,
        )
    }

    struct SharedFeedProbe {
        native: mpsc::Receiver<()>,
        _preview: flume::Receiver<MicrophoneSamples>,
    }

    impl SharedFeedProbe {
        fn try_recv(&self) -> Result<(), mpsc::TryRecvError> {
            self.native.try_recv()
        }
    }

    fn fixture() -> (MicrophoneFeed, Arc<()>, SharedFeedProbe) {
        let (errors, _errors) = flume::bounded(1);
        let mut feed = MicrophoneFeed::new(errors);
        let token = Arc::new(());
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        feed.lock_generation = 3;
        feed.input_id_counter = 8;
        feed.state = State::Locked {
            inner: AttachedState {
                id: 7,
                label: "requested".into(),
                config: config(),
                buffer_size_frames: None,
                done_tx,
            },
            token: Arc::downgrade(&token),
        };
        let _ = feed.stream_health.insert(7, Arc::new(StreamHealth::new(7)));
        let (preview, preview_rx) = flume::bounded(4);
        feed.senders.push(MicrophoneFeedSender::new(preview));
        (
            feed,
            token,
            SharedFeedProbe {
                native: done_rx,
                _preview: preview_rx,
            },
        )
    }

    fn attach(subscription: Arc<RecordingSubscription>) -> AttachRecordingSubscription {
        let (sender, _receiver) = flume::bounded(4);
        let (health_tx, _health_rx) = tokio::sync::mpsc::channel(4);
        AttachRecordingSubscription {
            subscription,
            sender,
            health_tx,
            label: "recording-test".into(),
        }
    }

    fn accepted_recovery(
        feed: &mut MicrophoneFeed,
        id: u32,
    ) -> (LockedInputReconnected, mpsc::Receiver<()>) {
        let generation = feed.lock_generation;
        let previous_id = match &feed.state {
            State::Locked { inner, .. } => inner.id,
            _ => panic!("locked fixture"),
        };
        let health = Arc::new(StreamHealth::new(id));
        let _ = feed.stream_health.insert(id, health.clone());
        let (done_tx, done_rx) = mpsc::sync_channel(1);
        let ready: StreamReadyFuture = futures::future::ready(Ok((config(), None))).boxed();
        feed.accept_windows_reconnect(
            WindowsReconnect {
                selection_generation: feed.selection_generation,
                generation,
                previous_id,
                id,
                label: "requested".into(),
                ready: ready.shared(),
                done_tx: done_tx.clone(),
            },
            health,
        );
        (
            LockedInputReconnected {
                previous_id,
                generation,
                id,
                label: "requested".into(),
                config: config(),
                buffer_size_frames: None,
                done_tx,
            },
            done_rx,
        )
    }

    struct Snapshot;
    impl Message<Snapshot> for MicrophoneFeed {
        type Reply = (u64, u32, Option<u32>, usize, usize, u32);
        async fn handle(&mut self, _: Snapshot, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
            let id = match &self.state {
                State::Locked { inner, .. } => inner.id,
                State::Open(state) => state.attached.as_ref().map_or(0, |inner| inner.id),
            };
            (
                self.lock_generation,
                id,
                self.recording_reconnect.as_ref().map(|pending| pending.id),
                self.senders.len(),
                self.senders
                    .iter()
                    .filter(|sender| sender.subscription.is_some())
                    .count(),
                self.input_id_counter,
            )
        }
    }

    #[tokio::test]
    async fn stop_before_dispatch_rejects_rebuild_and_detaches_only_owned_sender() {
        let (feed, _token, native) = fixture();
        let actor = MicrophoneFeed::spawn(feed);
        let subscription =
            RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        actor.ask(attach(subscription.clone())).await.unwrap();
        assert!(subscription.retire().is_none());
        let result = actor
            .ask(ReconnectRecordingSubscription {
                subscription: subscription.clone(),
                label: "requested".into(),
                settings: MicrophoneDeviceSettings::default(),
            })
            .await;
        assert!(result.is_err());
        actor
            .ask(DetachRecordingSubscription(subscription))
            .await
            .unwrap();
        let snapshot = actor.ask(Snapshot).await.unwrap();
        assert_eq!(snapshot, (3, 7, None, 1, 0, 8));
        assert!(matches!(native.try_recv(), Err(mpsc::TryRecvError::Empty)));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn lock_refuses_a_failed_preview_stream_and_keeps_a_lost_one() {
        let (feed, token, native) = fixture();
        feed.stream_health[&7].failed.store(true, Ordering::Release);
        drop(token);
        let actor = MicrophoneFeed::spawn(feed);
        assert!(matches!(
            actor.ask(Lock).await,
            Err(kameo::error::SendError::HandlerError(
                LockFeedError::InitializeFailed(SetInputError::BuildStream(_))
            ))
        ));
        assert!(matches!(
            native.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        assert!(matches!(
            actor.ask(Lock).await,
            Err(kameo::error::SendError::HandlerError(
                LockFeedError::NoInput
            ))
        ));
        actor.kill();
        actor.wait_for_stop().await;

        let (feed, token, native) = fixture();
        feed.stream_health[&7]
            .device_lost
            .store(true, Ordering::Release);
        drop(token);
        let actor = MicrophoneFeed::spawn(feed);
        let lock = actor.ask(Lock).await.unwrap();
        assert_eq!(lock.device_name(), "requested");
        assert!(matches!(native.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(lock);
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn accepted_rebuild_survives_detach_and_unlock_for_shared_preview() {
        let (mut feed, token, _native) = fixture();
        let subscription =
            RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        feed.attach_subscription(attach(subscription.clone()))
            .unwrap();
        let (replacement, native) = accepted_recovery(&mut feed, 8);
        let actor = MicrophoneFeed::spawn(feed);
        assert!(subscription.retire().is_none());
        actor
            .ask(DetachRecordingSubscription(subscription.clone()))
            .await
            .unwrap();
        drop(token);
        actor.ask(Unlock { generation: 3 }).await.unwrap();
        actor.ask(replacement).await.unwrap();
        assert_eq!(actor.ask(Snapshot).await.unwrap(), (3, 8, None, 1, 0, 8));
        assert!(matches!(native.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(!subscription.accepts_frame(7));
        assert!(!subscription.accepts_frame(8));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn old_recovery_cannot_replace_a_newly_connected_user_selection() {
        let (mut feed, token, _old_native) = fixture();
        let (old_callback, old_native) = accepted_recovery(&mut feed, 8);
        let (selected_done, selected_native) = mpsc::sync_channel(1);
        feed.selection_generation = 1;
        let selected_config = config();
        let ready: BoxFuture<'static, Result<InputConnected, SetInputError>> =
            futures::future::pending().boxed();
        feed.state = State::Open(OpenState {
            connecting: Some(ConnectingState {
                id: 9,
                _cancel_setup: None,
                ready,
            }),
            attached: None,
        });
        let actor = MicrophoneFeed::spawn(feed);
        drop(token);
        actor
            .ask(InputConnected {
                id: 9,
                label: "latest-user-selection".into(),
                config: selected_config,
                buffer_size_frames: None,
                done_tx: selected_done,
            })
            .await
            .unwrap();
        actor.ask(old_callback).await.unwrap();
        assert_eq!(actor.ask(Snapshot).await.unwrap().1, 9);
        assert!(matches!(
            selected_native.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(matches!(
            old_native.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn resumed_subscription_accepts_current_callback_and_ignores_retired_pcm_health() {
        let (mut feed, _token, _native) = fixture();
        let retired = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        feed.attach_subscription(attach(retired.clone())).unwrap();
        assert!(retired.retire().is_none());
        let resumed = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        feed.attach_subscription(attach(resumed.clone())).unwrap();
        let (callback, _replacement_native) = accepted_recovery(&mut feed, 8);
        let old_health = feed.stream_health.get(&7).unwrap().clone();
        let actor = MicrophoneFeed::spawn(feed);
        actor
            .ask(DetachRecordingSubscription(retired.clone()))
            .await
            .unwrap();
        actor.ask(callback).await.unwrap();
        assert!(resumed.accepts_frame(8));
        assert!(!resumed.accepts_frame(7));
        assert!(!retired.accepts_frame(7));
        assert!(!retired.accepts_frame(8));
        old_health.failed.store(true, Ordering::Release);
        actor
            .ask(WindowsReconnectFailed {
                generation: 3,
                id: 7,
                error: "stale callback".into(),
            })
            .await
            .unwrap();
        assert!(resumed.error().is_none());
        assert!(retired.error().is_none());
        assert_eq!(actor.ask(Snapshot).await.unwrap().4, 1);
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn resume_after_reconnect_acceptance_adopts_pending_stream_before_callback() {
        let (mut feed, _token, _native) = fixture();
        let retired = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        feed.attach_subscription(attach(retired.clone())).unwrap();
        let (callback, _replacement_native) = accepted_recovery(&mut feed, 8);
        let actor = MicrophoneFeed::spawn(feed);
        assert!(retired.retire().is_none());
        actor
            .ask(DetachRecordingSubscription(retired.clone()))
            .await
            .unwrap();
        let resumed = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        actor.ask(attach(resumed.clone())).await.unwrap();
        assert!(resumed.accepts_frame(7));
        assert!(!resumed.accepts_frame(8));
        actor.ask(callback).await.unwrap();
        assert!(resumed.accepts_frame(8));
        assert!(!resumed.accepts_frame(7));
        assert!(!retired.accepts_frame(8));
        assert!(resumed.error().is_none());
        assert_eq!(actor.ask(Snapshot).await.unwrap(), (3, 8, None, 2, 1, 8));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn resume_rejects_pending_replacement_with_stale_actor_identity() {
        for mismatch in 0..4 {
            let (mut feed, _token, _native) = fixture();
            let (_callback, _replacement_native) = accepted_recovery(&mut feed, 8);
            let pending = feed.recording_reconnect.as_mut().unwrap();
            match mismatch {
                0 => pending.selection_generation += 1,
                1 => pending.generation += 1,
                2 => pending.previous_id += 1,
                _ => pending.label = "other-device".into(),
            }
            let actor = MicrophoneFeed::spawn(feed);
            let resumed = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
            assert!(actor.ask(attach(resumed.clone())).await.is_err());
            assert_eq!(actor.ask(Snapshot).await.unwrap().4, 0);
            assert!(!resumed.accepts_frame(7));
            actor.kill();
            actor.wait_for_stop().await;
        }
    }

    #[tokio::test]
    async fn resume_rejects_missing_or_failed_pending_backend_health() {
        for failed in [false, true] {
            let (mut feed, _token, _native) = fixture();
            let (_callback, _replacement_native) = accepted_recovery(&mut feed, 8);
            if failed {
                feed.stream_health
                    .get(&8)
                    .unwrap()
                    .failed
                    .store(true, Ordering::Release);
            } else {
                assert!(feed.stream_health.remove(&8).is_some());
            }
            let actor = MicrophoneFeed::spawn(feed);
            let resumed = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
            assert!(actor.ask(attach(resumed.clone())).await.is_err());
            assert_eq!(actor.ask(Snapshot).await.unwrap().4, 0);
            assert!(!resumed.accepts_frame(7));
            actor.kill();
            actor.wait_for_stop().await;
        }
    }

    struct SinkMuxer;
    impl Muxer for SinkMuxer {
        type Config = ();
        async fn setup(
            _: (),
            _: std::path::PathBuf,
            _: Option<cap_media_info::VideoInfo>,
            _: Option<AudioInfo>,
            _: Arc<AtomicBool>,
            _: &mut TaskPool,
        ) -> anyhow::Result<Self> {
            Ok(Self)
        }
        fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
            Ok(Ok(()))
        }
    }
    impl AudioMuxer for SinkMuxer {
        fn send_audio_frame(&mut self, _: AudioFrame, _: Duration) -> anyhow::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn actual_microphone_pipeline_stop_detaches_and_propagates_backend_failure() {
        for fail in [false, true] {
            let (feed, token, native) = fixture();
            let health = feed.stream_health.get(&7).unwrap().clone();
            let actor = MicrophoneFeed::spawn(feed);
            let config = config();
            let lock = Arc::new(MicrophoneFeedLock {
                generation: 3,
                actor: actor.clone(),
                audio_info: AudioInfo::from_stream_config_with_buffer(&config, None),
                config,
                buffer_size_frames: None,
                drop_tx: None,
                device_name: "requested".into(),
                recording_muted: Arc::new(AtomicBool::new(false)),
                _token: token,
            });
            let temp = tempfile::tempdir().unwrap();
            let pipeline = OutputPipeline::builder(temp.path().join("unused.ogg"))
                .with_audio_source::<crate::sources::Microphone>(lock.clone())
                .build::<SinkMuxer>(())
                .await
                .unwrap();
            assert_eq!(actor.ask(Snapshot).await.unwrap().4, 1);
            if fail {
                health.failed.store(true, Ordering::Release);
            }
            let stopped = tokio::time::timeout(Duration::from_secs(2), pipeline.stop())
                .await
                .unwrap();
            assert_eq!(stopped.is_ok(), !fail);
            assert_eq!(actor.ask(Snapshot).await.unwrap().4, 0);
            assert_eq!(actor.ask(Snapshot).await.unwrap().3, 1);
            assert!(matches!(native.try_recv(), Err(mpsc::TryRecvError::Empty)));
            drop(lock);
            actor.kill();
            actor.wait_for_stop().await;
        }
    }

    #[tokio::test]
    async fn removed_device_keeps_the_recording_and_retries_while_other_errors_fail_it() {
        for (error, survives) in [
            (StreamError::DeviceNotAvailable, true),
            (
                StreamError::BackendSpecific {
                    err: cpal::BackendSpecificError {
                        description: "backend".into(),
                    },
                },
                false,
            ),
        ] {
            let (feed, token, _native) = fixture();
            let health = feed.stream_health.get(&7).unwrap().clone();
            let actor = MicrophoneFeed::spawn(feed);
            let config = config();
            let lock = Arc::new(MicrophoneFeedLock {
                generation: 3,
                actor: actor.clone(),
                audio_info: AudioInfo::from_stream_config_with_buffer(&config, None),
                config,
                buffer_size_frames: None,
                drop_tx: None,
                device_name: "requested".into(),
                recording_muted: Arc::new(AtomicBool::new(false)),
                _token: token,
            });
            let temp = tempfile::tempdir().unwrap();
            let pipeline = OutputPipeline::builder(temp.path().join("unused.ogg"))
                .with_audio_source::<crate::sources::Microphone>(lock.clone())
                .build::<SinkMuxer>(())
                .await
                .unwrap();
            record_stream_error(&health, &error);
            if survives {
                tokio::time::sleep(Duration::from_millis(2600)).await;
                let (_, id, pending, _, subscriptions, counter) =
                    actor.ask(Snapshot).await.unwrap();
                assert_eq!((id, pending, subscriptions), (7, None, 1));
                assert!(counter > 8, "a reopen of the missing device was attempted");
            }
            let stopped = tokio::time::timeout(Duration::from_secs(2), pipeline.stop())
                .await
                .unwrap();
            assert_eq!(stopped.is_ok(), survives);
            drop(lock);
            actor.kill();
            actor.wait_for_stop().await;
        }
    }

    #[test]
    fn removed_device_replacement_commits_after_failed_attempts() {
        let lost = Arc::new(StreamHealth::new(7));
        let subscription =
            RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        subscription.state.lock().unwrap().current = Some(lost.clone());
        record_stream_error(&lost, &StreamError::DeviceNotAvailable);
        assert!(subscription.device_lost());
        let missing = Arc::new(StreamHealth::new(8));
        subscription.begin_reconnect(missing.clone());
        drop(StreamExitHealth {
            health: missing,
            expected: false,
        });
        assert!(subscription.error().is_none());
        subscription.fail_reconnect(8, "DeviceNotFound".into());
        assert!(subscription.error().is_none());
        subscription.begin_reconnect(Arc::new(StreamHealth::new(9)));
        subscription.commit_reconnect(9);
        assert!(subscription.accepts_frame(9));
        assert!(!subscription.device_lost());
        assert!(subscription.retire().is_none());

        let subscription =
            RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        subscription.state.lock().unwrap().current = Some(lost);
        let broken = Arc::new(StreamHealth::new(10));
        subscription.begin_reconnect(broken.clone());
        record_stream_error(&broken, &StreamError::DeviceNotAvailable);
        subscription.commit_reconnect(10);
        assert!(subscription.error().is_none() && subscription.device_lost());
        let failing = Arc::new(StreamHealth::new(11));
        subscription.begin_reconnect(failing.clone());
        record_stream_error(
            &failing,
            &StreamError::BackendSpecific {
                err: cpal::BackendSpecificError {
                    description: "backend".into(),
                },
            },
        );
        subscription.commit_reconnect(11);
        assert!(subscription.error().is_some());
    }

    #[test]
    fn unexpected_native_exit_is_sticky_only_for_current_live_subscription() {
        let health = Arc::new(StreamHealth::new(7));
        let subscription =
            RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        subscription.state.lock().unwrap().current = Some(health.clone());
        drop(StreamExitHealth {
            health: health.clone(),
            expected: false,
        });
        assert!(subscription.error().is_some());
        assert!(subscription.retire().is_some());
        let other = RecordingSubscription::new(3, tokio_util::sync::CancellationToken::new());
        let healthy = Arc::new(StreamHealth::new(8));
        other.state.lock().unwrap().current = Some(healthy.clone());
        assert!(other.retire().is_none());
        drop(StreamExitHealth {
            health: healthy.clone(),
            expected: false,
        });
        assert!(other.error().is_none());
        let expected = Arc::new(StreamHealth::new(9));
        drop(StreamExitHealth {
            health: expected.clone(),
            expected: true,
        });
        assert!(!expected.failed.load(Ordering::Acquire));
    }

    #[cfg(windows)]
    #[test]
    fn microphone_callback_thread_registers_with_mmcss() {
        let registered = std::thread::spawn(|| {
            [
                register_microphone_callback_thread(),
                register_microphone_callback_thread(),
            ]
        })
        .join()
        .unwrap();
        assert_eq!(registered, [true, true]);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod steady_delivery_clock_tests {
    use super::SteadyDeliveryClock;
    use cap_timestamp::Timestamp;
    use std::time::{Duration, Instant};

    const RATE: u32 = 44_100;
    const FRAMES: usize = 1_102;

    fn period() -> Duration {
        Duration::from_secs_f64(FRAMES as f64 / f64::from(RATE))
    }

    fn apart(a: Instant, b: Instant) -> Duration {
        a.saturating_duration_since(b)
            .max(b.saturating_duration_since(a))
    }

    fn instant(timestamp: Timestamp) -> Instant {
        match timestamp {
            Timestamp::Instant(instant) => instant,
            other => panic!("expected an Instant timestamp, got {other:?}"),
        }
    }

    #[test]
    fn variable_packet_sizes_advance_by_the_preceding_packet() {
        let mut clock = SteadyDeliveryClock::default();
        let start = Instant::now();
        let mut elapsed = Duration::ZERO;
        for millis in [10, 80, 20, 40, 10, 70, 10] {
            let length = Duration::from_millis(millis);
            let received = start + elapsed + length;
            let frames = millis as usize * 48;
            let stamped = instant(clock.timestamp(received, frames, 48_000));
            assert_eq!(stamped, start + elapsed + Duration::from_millis(10));
            elapsed += length;
        }
    }

    #[test]
    fn steady_delivery_keeps_the_arrival_times() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        for buffer in 1..=200u32 {
            let received = start + period() * buffer;
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            assert!(apart(stamped, received) < Duration::from_micros(50));
        }
    }

    #[test]
    fn a_burst_of_late_callbacks_keeps_its_audio_in_place() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut stamps = Vec::new();
        for buffer in 1..=60u32 {
            let on_time = start + period() * buffer;
            // Buffers 20 to 22 arrive together, 75 ms after the first was due.
            let received = if (20..=22).contains(&buffer) {
                start + period() * 20 + Duration::from_millis(75)
            } else {
                on_time
            };
            stamps.push(instant(clock.timestamp(received, FRAMES, RATE)));
        }
        for pair in stamps.windows(2) {
            let step = pair[1].saturating_duration_since(pair[0]);
            assert!(step.abs_diff(period()) < Duration::from_micros(50));
        }
    }

    #[test]
    fn a_stall_longer_than_the_recent_arrivals_still_marks_its_loss() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        // Nothing arrives for a second, and that second of audio is gone.
        let loss = Duration::from_secs(1);
        for buffer in 1..=400u32 {
            let received =
                start + period() * buffer + if buffer > 50 { loss } else { Duration::ZERO };
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            let off = apart(received, stamped);
            assert!(off < Duration::from_millis(1), "buffer {buffer}: {off:?}");
        }
    }

    #[test]
    fn audio_the_server_held_is_counted_when_a_stall_drops_it() {
        // As measured on PipeWire 1.0.5: latency settles at 155 ms, then a
        // 1 s stall drops the 155 ms the server held as well, and latency
        // builds up again over 10 s. Each buffer's capture time is known.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let stall_at = Duration::from_secs(40);
        let stall = Duration::from_secs(1);
        let held = Duration::from_millis(155);
        let mut worst_after = Duration::ZERO;
        for buffer in 1..=3_200u32 {
            let mut captured = period() * buffer;
            let latency_ms = if captured < stall_at {
                (20.0 * captured.as_secs_f64()).min(155.0)
            } else {
                // Frames from the stall and the held audio before it are gone.
                captured += stall + held;
                let since = (captured - stall_at - stall).as_secs_f64();
                (15.5 * since).min(155.0)
            };
            let received = start + captured + Duration::from_secs_f64(latency_ms / 1000.0);
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            if captured > stall_at + stall + Duration::from_secs(20) {
                // Stamps line up with the capture times again.
                worst_after = worst_after.max(apart(stamped, start + captured));
            }
        }
        assert!(worst_after < Duration::from_millis(15), "{worst_after:?}");
    }

    #[test]
    fn repeated_short_losses_are_caught_up() {
        // From 40 s on, 100 ms of audio is lost every second: no single loss
        // stands out, but the stamps must keep their place against the
        // capture times instead of running ever earlier.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut lost = Duration::ZERO;
        let mut before_losses = None;
        let mut worst = Duration::ZERO;
        for buffer in 1..=6_000u32 {
            let captured = period() * buffer + lost;
            let received = start + captured + Duration::from_millis(20);
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            let off = apart(stamped, start + captured);
            if captured < Duration::from_secs(40) {
                before_losses = Some(off);
            } else {
                worst = worst.max(off.abs_diff(before_losses.unwrap()));
                if buffer % 40 == 0 {
                    lost += Duration::from_millis(100);
                }
            }
        }
        // At most the loss threshold plus the loss that crossed it.
        assert!(worst < Duration::from_millis(300), "{worst:?}");
    }

    #[test]
    fn a_stall_that_lost_frames_is_marked_where_it_happened() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let loss = Duration::from_millis(300);
        for buffer in 1..=400u32 {
            let received =
                start + period() * buffer + if buffer > 50 { loss } else { Duration::ZERO };
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            let off = apart(received, stamped);
            assert!(off < Duration::from_millis(1), "buffer {buffer}: {off:?}");
        }
    }

    #[test]
    fn a_smaller_loss_is_marked_within_half_a_second() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let loss = Duration::from_millis(200);
        for buffer in 1..=400u32 {
            let received =
                start + period() * buffer + if buffer > 50 { loss } else { Duration::ZERO };
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            let off = apart(received, stamped);
            if !(51..=72).contains(&buffer) {
                assert!(off < Duration::from_millis(1), "buffer {buffer}: {off:?}");
            }
        }
    }

    #[test]
    fn repeated_short_losses_as_the_stream_starts_are_caught_up() {
        // 100 ms lost every second from the start: the losses must not be
        // taken for latency when the stream settles.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut lost = Duration::ZERO;
        let mut worst = Duration::ZERO;
        for buffer in 1..=3_200u32 {
            let captured = period() * buffer + lost;
            let received = start + captured + Duration::from_millis(20);
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            if buffer > 40 {
                worst = worst.max(apart(stamped, start + captured));
            }
            if buffer % 40 == 0 && buffer <= 1_600 {
                lost += Duration::from_millis(100);
            }
        }
        assert!(worst < Duration::from_millis(300), "{worst:?}");
    }

    #[test]
    fn a_big_quantum_delivering_in_bursts_is_not_lost_audio() {
        // As measured with PipeWire's quantum forced to 8192: each burst
        // brings about 170 ms of buffers at once, some up to 200 ms apart.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut stamps = Vec::new();
        for buffer in 1..=4_800u32 {
            let due = period() * buffer;
            let burst = (due.as_millis() / 171) as u32;
            let late = if burst % 7 == 0 { 28 } else { 0 };
            let received = start
                + Duration::from_millis(u64::from((burst + 1) * 171 + late))
                + Duration::from_millis(80);
            stamps.push(instant(clock.timestamp(received, FRAMES, RATE)));
        }
        // No stamp jumps ahead by more than a drift step (silence is only
        // inserted past 70 ms), the anchor settles at most a buffer earlier
        // as bursts land off the buffer grid, and nothing creeps.
        for (index, pair) in stamps.windows(2).enumerate().skip(40) {
            let step = pair[1].saturating_duration_since(pair[0]);
            assert!(
                step < period() + SteadyDeliveryClock::MAX_DRIFT_STEP + Duration::from_micros(50)
                    && step + Duration::from_millis(30) > period(),
                "buffer {index}: {step:?}"
            );
        }
        let offset = |index: usize| apart(stamps[index], start + period() * (index as u32 + 1));
        assert!(offset(4_799).abs_diff(offset(1_600)) < Duration::from_millis(10));
    }

    #[test]
    fn latency_that_grows_past_300_ms_and_stays_is_not_lost_audio() {
        // A mic whose latency builds to 450 ms over its first 20 s, then
        // holds: none of it is loss.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut stamps = Vec::new();
        for buffer in 1..=6_000u32 {
            let due = period() * buffer;
            let latency_ms = (22.5 * due.as_secs_f64()).min(450.0);
            let received = start + due + Duration::from_secs_f64(latency_ms / 1000.0);
            stamps.push(instant(clock.timestamp(received, FRAMES, RATE)));
        }
        for (index, pair) in stamps.windows(2).enumerate() {
            let step = pair[1].saturating_duration_since(pair[0]);
            assert!(
                step.abs_diff(period()) < Duration::from_micros(50),
                "buffer {index}: {step:?}"
            );
        }
    }

    #[test]
    fn a_fast_device_clock_is_followed_once_the_stream_settles() {
        // As measured on a PipeWire 1.0.5 guest: arrivals settle 155 ms
        // behind, then the card's clock runs 90 ppm fast for half an hour.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut settled_off = None;
        let mut last_off = Duration::ZERO;
        for buffer in 1..=72_000u32 {
            let due = period().mul_f64(1.0 - 0.000_09) * buffer;
            let latency = Duration::from_secs_f64((20.0 * due.as_secs_f64()).min(155.0) / 1000.0);
            let received = start + due + latency;
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            last_off = apart(received, stamped);
            if due >= Duration::from_secs(34) {
                settled_off.get_or_insert(last_off);
            }
        }
        let settled_off = settled_off.unwrap();
        assert!(
            last_off.abs_diff(settled_off) < Duration::from_millis(5),
            "{last_off:?} vs {settled_off:?}"
        );
    }

    #[test]
    fn a_slow_device_clock_is_followed_once_the_stream_settles() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        // 0.1% slow: each buffer arrives a little later than its frames say.
        let mut settled_off = None;
        let mut last_off = Duration::ZERO;
        for buffer in 1..=4_000u32 {
            let received = start + period().mul_f64(1.001) * buffer;
            let stamped = instant(clock.timestamp(received, FRAMES, RATE));
            last_off = apart(received, stamped);
            if received.saturating_duration_since(start) >= Duration::from_secs(34) {
                settled_off.get_or_insert(last_off);
            }
        }
        // The drift no longer adds up once followed: 100 s in, the stamps
        // trail the arrivals by what they did when the stream settled.
        let settled_off = settled_off.unwrap();
        assert!(
            last_off.abs_diff(settled_off) < Duration::from_millis(5),
            "{last_off:?} vs {settled_off:?}"
        );
    }

    #[test]
    fn latency_that_builds_as_the_card_wakes_is_not_lost_audio() {
        // As measured on PipeWire 1.0.5: every frame arrives, but arrivals
        // fall behind to 200 ms over 10 s, settle at 155 ms by 14 s and stay
        // there; every sixth buffer comes 20 ms late on top.
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let mut stamps = Vec::new();
        for buffer in 1..=4_000u32 {
            let due = period() * buffer;
            let secs = due.as_secs_f64();
            let latency_ms = if secs < 10.0 {
                20.0 * secs
            } else if secs < 14.0 {
                200.0 - 45.0 * (secs - 10.0) / 4.0
            } else {
                155.0
            };
            let burst = if buffer % 6 == 0 { 20.0 } else { 0.0 };
            let received = start + due + Duration::from_secs_f64((latency_ms + burst) / 1000.0);
            stamps.push(instant(clock.timestamp(received, FRAMES, RATE)));
        }
        for (index, pair) in stamps.windows(2).enumerate() {
            let step = pair[1].saturating_duration_since(pair[0]);
            assert!(
                step.abs_diff(period()) < Duration::from_micros(50),
                "buffer {index}: {step:?}"
            );
        }
    }

    #[test]
    fn a_new_rate_starts_a_new_timeline() {
        let start = Instant::now();
        let mut clock = SteadyDeliveryClock::default();
        let _ = clock.timestamp(start, FRAMES, RATE);
        let later = start + Duration::from_secs(5);
        assert_eq!(instant(clock.timestamp(later, 960, 48_000)), later);
    }
}
#[cfg(all(test, target_os = "linux"))]
mod direct_alsa_reopen_tests {
    use super::*;

    struct HasInput;

    impl Message<HasInput> for MicrophoneFeed {
        type Reply = (bool, bool);

        async fn handle(&mut self, _: HasInput, _: &mut Context<Self, Self::Reply>) -> Self::Reply {
            let attached = self.state.try_as_open().unwrap().attached.is_some();
            (attached, self.stream_health.contains_key(&1))
        }
    }

    fn attached_feed(
        done_tx: SyncSender<()>,
        label: &str,
        card_id: Option<&str>,
    ) -> MicrophoneFeed {
        let (errors, _receiver) = flume::unbounded();
        let mut feed = MicrophoneFeed::new(errors);
        let health = Arc::new(StreamHealth::new(1));
        if let Some(card_id) = card_id {
            health.alsa_card_id.set(card_id.into()).unwrap();
        }
        let _ = feed.stream_health.insert(1, health);
        feed.state.try_as_open().unwrap().attached = Some(AttachedState {
            id: 1,
            label: label.into(),
            config: SupportedStreamConfig::new(
                1,
                cpal::SampleRate(48_000),
                cpal::SupportedBufferSize::Unknown,
                SampleFormat::F32,
            ),
            buffer_size_frames: None,
            done_tx,
        });
        feed
    }

    #[test]
    fn only_same_label_with_a_saved_card_reopens_directly() {
        for (active, requested, card_id, direct) in [
            ("Loopback", "Loopback", Some("MicA"), true),
            ("Loopback", "Another card", Some("MicA"), false),
            ("pulse", "pulse", None, false),
            ("Loopback", "Loopback", None, false),
        ] {
            let (done_tx, _done_rx) = mpsc::sync_channel(0);
            let mut feed = attached_feed(done_tx, active, card_id);
            let attached = feed.state.try_as_open().unwrap().attached.as_ref().unwrap();
            assert_eq!(
                DirectAlsaReopen::for_attachment(&feed.stream_health, attached, requested)
                    .is_some(),
                direct
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deselect_does_not_wait_for_an_already_stopping_worker() {
        let (done_tx, done_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            drop(done_rx);
        });
        done_tx.send(()).unwrap();
        let actor = MicrophoneFeed::spawn(attached_feed(done_tx, "Loopback", Some("MicA")));
        let removed =
            tokio::time::timeout(Duration::from_millis(250), actor.ask(RemoveInput)).await;
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        removed.unwrap().unwrap();
        assert_eq!(actor.ask(HasInput).await.unwrap(), (false, false));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deselect_before_the_worker_waits_still_closes_the_input() {
        let (done_tx, done_rx) = mpsc::sync_channel(0);
        let staged_sender = done_tx.clone();
        let mut feed = attached_feed(done_tx, "Loopback", Some("MicA"));
        feed.state.try_as_open().unwrap().connecting = Some(ConnectingState {
            id: 2,
            _cancel_setup: None,
            ready: futures::future::pending()
                .map(move |result| {
                    drop(staged_sender);
                    result
                })
                .boxed(),
        });
        let actor = MicrophoneFeed::spawn(feed);
        tokio::time::timeout(Duration::from_millis(250), actor.ask(RemoveInput))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(done_rx.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        assert_eq!(actor.ask(HasInput).await.unwrap(), (false, false));
        actor.kill();
        actor.wait_for_stop().await;
    }

    #[tokio::test]
    async fn normal_deselect_stops_direct_and_software_streams() {
        for (label, card_id, want) in [
            (
                "Loopback",
                Some("MicA"),
                Err(mpsc::RecvTimeoutError::Disconnected),
            ),
            ("pulse", None, Ok(())),
        ] {
            let (done_tx, done_rx) = mpsc::sync_channel(0);
            let worker = std::thread::spawn(move || done_rx.recv_timeout(Duration::from_secs(2)));
            let actor = MicrophoneFeed::spawn(attached_feed(done_tx, label, card_id));
            actor.ask(RemoveInput).await.unwrap();
            assert_eq!(worker.join().unwrap(), want);
            actor.kill();
            actor.wait_for_stop().await;
        }
    }

    #[test]
    fn cancellation_stops_a_close_wait_and_prevents_the_next_open() {
        let (stop, _receive) = mpsc::sync_channel(0);
        let reopen = DirectAlsaReopen {
            card_id: "MicA".into(),
            default_pcm: false,
            previous: Arc::new(StreamHealth::new(1)),
            stop,
        };
        let cancelled = std::cell::Cell::new(false);
        assert!(!reopen.close(|| cancelled.replace(true)));
        assert!(!reopen.previous.closed.is_cancelled());

        let open_calls = std::cell::Cell::new(0);
        assert_eq!(
            reopen_direct_alsa(
                &reopen.card_id,
                || true,
                |_| true,
                || open_calls.get() != 0,
                |_| {
                    open_calls.set(open_calls.get() + 1);
                    None::<()>
                },
            ),
            None,
        );
        assert_eq!(open_calls.get(), 1);
    }

    #[test]
    fn retries_are_limited_to_four_spaced_probes() {
        let mut attempts = Vec::new();
        let result = reopen_direct_alsa(
            "MicA",
            || true,
            |_| true,
            || false,
            |_| {
                attempts.push(Instant::now());
                None::<()>
            },
        );
        assert_eq!(result, None);
        assert_eq!(attempts.len(), 4);
        for pair in attempts.windows(2) {
            assert!(pair[1].saturating_duration_since(pair[0]) >= Duration::from_millis(25));
        }
    }

    #[test]
    fn releases_exclusive_input_before_opening_the_same_card() {
        let previous = Arc::new(StreamHealth::new(1));
        let (stop, receive) = mpsc::sync_channel(0);
        let reopen = DirectAlsaReopen {
            card_id: "MicB".into(),
            default_pcm: false,
            previous: previous.clone(),
            stop,
        };
        let open = |id: &str| match id {
            "MicA" => Some("MicA"),
            "MicB" if previous.closed.is_cancelled() => Some("MicB"),
            _ => None,
        };
        assert_eq!(open("MicB"), None);
        assert_eq!(open("MicA"), Some("MicA"));

        std::thread::scope(|scope| {
            let released = previous.clone();
            scope.spawn(move || {
                receive.recv_timeout(Duration::from_secs(2)).unwrap();
                released.closed.cancel();
            });
            assert_eq!(
                reopen_direct_alsa(
                    &reopen.card_id,
                    || reopen.close(|| false),
                    |_| true,
                    || false,
                    open,
                ),
                Some("MicB"),
            );
        });
    }

    #[test]
    fn a_missing_card_never_opens_its_namesake() {
        let result = reopen_direct_alsa(
            "MicB",
            || true,
            |id| {
                assert_eq!(id, "MicB");
                false
            },
            || false,
            |_| panic!("a missing card must not be opened"),
        );
        assert_eq!(result, None::<()>);
    }

    #[test]
    fn alsa_capture_owner_must_be_the_setup_worker_and_unambiguous() {
        let proc = tempfile::tempdir().unwrap();
        let root = proc.path();
        let card = root.join("card10");
        let capture = card.join("pcm0c/sub0");
        let playback = card.join("pcm0p/sub0");
        let other_capture = root.join("card7/pcm0c/sub0");
        for dir in [&capture, &playback, &other_capture] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(capture.join("status"), "state: OPEN\nowner_pid   : 41\n").unwrap();
        std::fs::write(
            playback.join("status"),
            "state: RUNNING\nowner_pid   : 42\n",
        )
        .unwrap();
        assert_eq!(single_owned_alsa_capture(&card, 42), None);
        assert_eq!(single_owned_alsa_capture(&card, 41), Some(()));

        let duplicate = card.join("pcm0c/sub1");
        std::fs::create_dir_all(&duplicate).unwrap();
        assert_eq!(single_owned_alsa_capture(&card, 41), None);
        std::fs::write(duplicate.join("status"), "state: OPEN\nowner_pid   : 41\n").unwrap();
        assert_eq!(single_owned_alsa_capture(&card, 41), None);
    }

    #[test]
    fn alsa_card_id_resolves_only_to_an_unambiguous_index() {
        let sys = tempfile::tempdir().unwrap();
        let a = sys.path().join("card10");
        let b = sys.path().join("card7");
        for card in [&a, &b] {
            std::fs::create_dir_all(card).unwrap();
        }
        std::fs::write(a.join("id"), "MicA\n").unwrap();
        std::fs::write(b.join("id"), "MicB\n").unwrap();
        assert_eq!(alsa_card_index_by_id(sys.path(), "MicA"), Some(10));
        assert_eq!(alsa_card_index_by_id(sys.path(), "Missing"), None);

        std::fs::write(b.join("id"), "MicA\n").unwrap();
        assert_eq!(alsa_card_index_by_id(sys.path(), "MicA"), None);
    }

    #[test]
    fn a_stuck_close_returns_without_an_open() {
        let previous = Arc::new(StreamHealth::new(1));
        let (stop, _receive) = mpsc::sync_channel(0);
        let reopen = DirectAlsaReopen {
            card_id: "MicB".into(),
            default_pcm: false,
            previous,
            stop,
        };
        let start = Instant::now();
        let result = reopen_direct_alsa(
            &reopen.card_id,
            || reopen.close(|| false),
            |_| true,
            || false,
            |_| panic!("the old input still owns the card"),
        );
        assert_eq!(result, None::<()>);
        assert!(start.elapsed() >= Duration::from_millis(500));
    }
}
