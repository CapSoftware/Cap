use super::fragment_metadata::read_fragment_metadata;
use super::write_behind::{MuxSink, MuxTarget, PendingFinish};
use cap_media_info::VideoInfo;
use ffmpeg::{format, frame};
use serde::Serialize;
use std::{
    ffi::CString,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use crate::base::PacketSink;
use crate::video::h264::{
    DEFAULT_KEYFRAME_INTERVAL_SECS, H264Encoder, H264EncoderBuilder, H264EncoderError, H264Preset,
    HardwareTailLoss, QueueFrameError as EncodeError, VideoEncoderChoice,
};

/// Consecutive codec errors from a hardware encoder before it is replaced
/// with libx264: one bad frame is dropped and retried, a dead device is not.
const HARDWARE_FAILURES_BEFORE_FALLBACK: u32 = 3;

/// Codec errors within a hardware encoder's last 64 frames before it is
/// replaced, so one failing every few frames is not kept for the whole
/// recording just because successes keep breaking up the streak.
const HARDWARE_FAILURES_IN_WINDOW_BEFORE_FALLBACK: u32 = 8;

#[derive(Debug, Default, Clone, Copy)]
struct CodecFailureHistory {
    consecutive: u32,
    recent: u64,
}

impl CodecFailureHistory {
    fn record(&mut self, failed: bool) {
        self.recent = (self.recent << 1) | u64::from(failed);
        self.consecutive = if failed {
            self.consecutive.saturating_add(1)
        } else {
            0
        };
    }

    fn recent_failures(&self) -> u32 {
        self.recent.count_ones()
    }

    fn warrants_fallback(&self) -> bool {
        self.consecutive >= HARDWARE_FAILURES_BEFORE_FALLBACK
            || self.recent_failures() >= HARDWARE_FAILURES_IN_WINDOW_BEFORE_FALLBACK
    }
}

/// Whether a hardware encoder that fails mid-recording is replaced with
/// libx264. Windows encoders report a lost or hung GPU (driver reset, sleep,
/// display change) as an error on every later frame, and so does
/// VideoToolbox once its session is invalidated and cannot be recreated
/// (`-12903`), so without this the rest of the recording is lost.
const RUNTIME_SOFTWARE_FALLBACK: bool = cfg!(any(windows, target_os = "macos"));

/// Tells an encoder failure apart from a write failure: only the first
/// warrants switching encoders.
struct SinkProbe<'a, S: ?Sized> {
    inner: &'a mut S,
    failed: Option<ffmpeg::Error>,
    written: u64,
    clock: Option<&'a mut SegmentClock>,
}

impl<'a, S: PacketSink + ?Sized> SinkProbe<'a, S> {
    fn new(inner: &'a mut S) -> Self {
        Self {
            inner,
            failed: None,
            written: 0,
            clock: None,
        }
    }

    fn with_clock(inner: &'a mut S, clock: Option<&'a mut SegmentClock>) -> Self {
        Self {
            clock,
            ..Self::new(inner)
        }
    }
}

impl<S: PacketSink + ?Sized> PacketSink for SinkProbe<'_, S> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.inner.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if let Some(clock) = self.clock.as_deref_mut() {
            clock.observe(&packet, self.inner.stream_time_base(packet.stream()));
        }
        #[cfg(test)]
        match tests::FAILED_WRITE.take() {
            Some((0, error)) => {
                self.failed.get_or_insert(error);
                return Err(error);
            }
            Some((after, error)) => tests::FAILED_WRITE.set(Some((after - 1, error))),
            None => {}
        }
        let result = self.inner.write_packet(packet);
        self.failed = self.failed.or(result.err());
        self.written += u64::from(result.is_ok());
        result
    }
}

/// A hardware encoder that failed while flushing at stop. The recording keeps
/// every frame it had already produced; the frames it still held are lost.
#[derive(Debug, Clone)]
pub struct EncoderFlushFailure {
    pub encoder: String,
    pub error: ffmpeg::Error,
}

/// Follows the DASH muxer's segment cuts from the packets it is given: a new
/// segment starts on a keyframe once the current one holds the segment
/// duration, counted from where the previous segment ended.
#[derive(Debug)]
struct SegmentClock {
    segment_duration_us: i64,
    start: i64,
    end: Option<i64>,
    packets: u64,
}

impl SegmentClock {
    fn new(segment_duration: Duration) -> Self {
        Self {
            segment_duration_us: segment_duration.as_micros() as i64,
            start: 0,
            end: None,
            packets: 0,
        }
    }

    fn observe(&mut self, packet: &ffmpeg::Packet, time_base: ffmpeg::Rational) {
        let Some(pts) = packet.pts() else {
            return;
        };
        if packet.is_key() && self.cuts_at(pts, time_base) {
            self.packets = 0;
        }
        if self.packets == 0 {
            self.start = self.end.unwrap_or(pts);
        }
        let end = pts + packet.duration();
        self.end = Some(self.end.map_or(end, |last| last.max(end)));
        self.packets += 1;
    }

    fn cuts_at(&self, pts: i64, time_base: ffmpeg::Rational) -> bool {
        self.packets > 0
            && unsafe {
                ffmpeg::ffi::av_compare_ts(
                    pts - self.start,
                    time_base.into(),
                    self.segment_duration_us,
                    ffmpeg::ffi::AVRational {
                        num: 1,
                        den: 1_000_000,
                    },
                )
            } >= 0
    }
}

#[derive(Debug, Clone)]
pub enum SoftwareSwitch {
    Switched {
        from: String,
        to: String,
        hardware_tail_loss: Option<HardwareTailLoss>,
    },
    Failed {
        encoder: String,
        error: String,
    },
}

#[derive(Debug, Clone)]
pub struct EncoderFallback {
    pub failed_encoder: String,
    pub error: ffmpeg::Error,
    pub replacement: String,
    pub frames_lost: u64,
}

const INIT_SEGMENT_NAME: &str = "init.mp4";

#[derive(Debug, Clone)]
pub struct DiskSpaceWarning {
    pub available_mb: u64,
    pub threshold_mb: u64,
    pub path: String,
    pub is_critical: bool,
}

pub type DiskSpaceCallback = Arc<dyn Fn(DiskSpaceWarning) + Send + Sync>;

/// Shared so a write-behind muxer can install the callback without waiting
/// for the writer thread, which may be blocked on storage.
pub(crate) type SegmentSender =
    Arc<std::sync::Mutex<Option<std::sync::mpsc::Sender<SegmentCompletedEvent>>>>;

pub(crate) fn notify_segment(sender: &SegmentSender, event: SegmentCompletedEvent) {
    let sender = sender
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(tx) = sender.as_ref()
        && let Err(e) = tx.send(event)
    {
        tracing::warn!("Failed to send segment completed event: {e}");
    }
}

fn atomic_write_json<T: Serialize>(path: &Path, data: &T) -> std::io::Result<()> {
    atomic_write_json_unless(path, data, || false).map(|_| ())
}

/// Writes like [`atomic_write_json`], but drops the write instead of
/// publishing it when `cancelled` turns true before the rename, so abandoned
/// bookkeeping cannot replace a manifest after its muxer has finished.
fn atomic_write_json_unless<T: Serialize>(
    path: &Path,
    data: &T,
    cancelled: impl Fn() -> bool,
) -> std::io::Result<bool> {
    let temp_path = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let mut file = std::fs::File::create(&temp_path)?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;

    if cancelled() {
        drop(file);
        if let Err(error) = std::fs::remove_file(&temp_path) {
            tracing::debug!(%error, path = %temp_path.display(), "Could not remove an unpublished manifest");
        }
        return Ok(false);
    }

    std::fs::rename(&temp_path, path)?;

    let synced = match path.parent() {
        Some(parent) => match std::fs::File::open(parent) {
            Ok(dir) => match dir.sync_all() {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        "Directory fsync failed after rename for {}: {e}",
                        parent.display()
                    );
                    false
                }
            },
            Err(_) => false,
        },
        None => true,
    };

    Ok(synced)
}

fn sync_file(path: &Path) {
    if let Err(e) = crate::sync_media_file(path) {
        tracing::warn!("File fsync failed for {}: {e}", path.display());
    }
}

fn sync_dir(path: &Path) {
    if let Ok(dir) = std::fs::File::open(path)
        && let Err(e) = dir.sync_all()
    {
        tracing::warn!("Directory fsync failed for {}: {e}", path.display());
    }
}

#[derive(Debug, Clone)]
pub struct SegmentCompletedEvent {
    pub path: PathBuf,
    pub index: u32,
    pub duration: f64,
    pub file_size: u64,
    pub is_init: bool,
    pub media_type: SegmentMediaType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentMediaType {
    Video,
    Audio,
}

struct KeptFrame {
    frame: frame::Video,
    timestamp: Duration,
    pts: i64,
    before: Option<i64>,
}

pub struct SegmentedVideoEncoder {
    base_path: PathBuf,

    encoder: H264Encoder,
    mux: MuxSink<SegmentMux>,
    segment_tx: SegmentSender,

    segment_duration: Duration,

    disk_space_callback: Option<DiskSpaceCallback>,

    runtime_fallback: bool,
    codec_failures: CodecFailureHistory,
    pending_fallback: Option<EncoderFallback>,
    unrecovered_codec_failure: Option<(String, ffmpeg::Error)>,
    flush_failure: Option<EncoderFlushFailure>,
    kept: Vec<KeptFrame>,
    failures_kept: u64,
    frames_lost: u64,
    end_failure: Option<EncoderFlushFailure>,
    packets_written: Arc<AtomicU64>,
    packets_lost: Arc<AtomicU64>,
    segment_clock: Option<SegmentClock>,
    software_switch: Option<SwitchWait>,
    finished_switch: Option<SoftwareSwitch>,
    handover_tail_lost: bool,
}

#[derive(Debug, Default)]
struct SwitchWait {
    previous_pts: Option<i64>,
}

struct VideoCompletion {
    report: Option<Arc<dyn Fn() + Send + Sync>>,
    lost: Arc<AtomicU64>,
}

impl Drop for VideoCompletion {
    fn drop(&mut self) {
        if let Some(report) = self.report.take() {
            report();
        }
    }
}

struct SegmentMux {
    inline_video: Option<VideoCompletion>,
    output: format::context::Output,
    frames_since_segment_scan: u32,
    bookkeeping: Bookkeeping,
    initial_manifest_pending: bool,
    encoder_tail_lost: bool,
    #[cfg(windows)]
    storage_call: Option<super::write_behind::StorageCall>,
}

struct SegmentLedger {
    base_path: PathBuf,
    current_index: u32,
    completed_segments: Vec<VideoSegmentInfo>,
    completed_duration_total: Duration,
    completed_file_size_total: u64,
    completed_file_size_some_count: usize,
    codec_info: CodecInfo,
    segment_tx: SegmentSender,
    init_notified: bool,
    cancelled: Arc<AtomicBool>,
    last_in_progress_manifest_attempt: Box<Mutex<Option<(Instant, ManifestSignature)>>>,
    last_successful_manifest_signature: Box<Mutex<Option<ManifestSignature>>>,
}

impl MuxTarget for SegmentMux {
    fn output(&self) -> &format::context::Output {
        &self.output
    }

    fn output_mut(&mut self) -> &mut format::context::Output {
        &mut self.output
    }

    fn inline_write_failed(&mut self) {
        if let Some(video) = &self.inline_video
            && video.lost.fetch_add(1, Ordering::Relaxed) == 0
            && let Some(report) = &video.report
        {
            report();
        }
    }

    fn writer_started(&mut self) {
        self.write_initial_manifest();
    }

    fn packet_written(&mut self) {
        self.frames_since_segment_scan += 1;
        let scan = self.frames_since_segment_scan >= 10;
        if scan {
            self.frames_since_segment_scan = 0;
        }
        // Bookkeeping left on this thread reads the segments back, which is
        // a storage call like the write itself.
        #[cfg(windows)]
        let storage_call = self
            .storage_call
            .as_ref()
            .filter(|_| matches!(self.bookkeeping, Bookkeeping::Inline(_)));
        #[cfg(windows)]
        if let Some(call) = storage_call {
            call.set(true);
        }
        self.bookkeeping.packet_written(scan);
        #[cfg(windows)]
        if let Some(call) = storage_call {
            call.set(false);
        }
    }

    #[cfg(windows)]
    fn storage_call(&self) -> Option<&super::write_behind::StorageCall> {
        self.storage_call.as_ref()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum Bookkeeping {
    Inline(SegmentLedger),
    Background(BackgroundBookkeeping),
}

impl Bookkeeping {
    fn packet_written(&mut self, scan: bool) {
        match self {
            Self::Inline(ledger) => {
                // The encoder holds one packet back to stamp real durations, so the
                // init segment materializes a frame later than the first queue call;
                // keep trying until it lands (no-op once notified).
                ledger.try_notify_init_segment();
                if scan {
                    ledger.flush_pending_segments();
                }
            }
            Self::Background(background) => background.request(scan),
        }
    }

    fn try_notify_init_segment(&mut self) {
        match self {
            Self::Inline(ledger) => ledger.try_notify_init_segment(),
            Self::Background(background) => background.request(false),
        }
    }

    fn read<R>(&self, f: impl FnOnce(&SegmentLedger) -> R) -> R {
        match self {
            Self::Inline(ledger) => f(ledger),
            Self::Background(background) => f(lock(&background.shared.ledger)
                .as_ref()
                .expect("segment ledger is only taken when bookkeeping stops")),
        }
    }

    fn move_to_background(&mut self) -> std::io::Result<()> {
        let Self::Inline(ledger) = self else {
            return Ok(());
        };
        let init_notified = ledger.init_notified;
        let shared = Arc::new(BookkeepingShared {
            ledger: Mutex::new(None),
            requests: Mutex::new(BookkeepingRequests::default()),
            changed: Condvar::new(),
            init_notified: AtomicBool::new(init_notified),
            cancelled: ledger.cancelled.clone(),
        });
        let thread = std::thread::Builder::new()
            .name("segment-bookkeeping".to_string())
            .spawn({
                let shared = shared.clone();
                move || run_bookkeeping(&shared)
            })?;
        let Self::Inline(ledger) = std::mem::replace(
            self,
            Self::Background(BackgroundBookkeeping {
                shared: shared.clone(),
                thread: Some(thread),
            }),
        ) else {
            unreachable!("checked above");
        };
        *lock(&shared.ledger) = Some(ledger);
        Ok(())
    }

    fn reclaim_within(&mut self, limit: Duration) -> Option<&mut SegmentLedger> {
        if let Self::Background(background) = self {
            *self = Self::Inline(background.stop_within(limit)?);
        }
        match self {
            Self::Inline(ledger) => Some(ledger),
            Self::Background(_) => unreachable!("bookkeeping reclaimed above"),
        }
    }
}

#[derive(Default)]
struct BookkeepingRequests {
    pending: bool,
    scan: bool,
    busy: bool,
    stop: bool,
    exited: bool,
}

struct BookkeepingShared {
    ledger: Mutex<Option<SegmentLedger>>,
    requests: Mutex<BookkeepingRequests>,
    changed: Condvar,
    init_notified: AtomicBool,
    cancelled: Arc<AtomicBool>,
}

/// Runs the ledger's segment scans on a helper thread: reopening a segment
/// that was just written can block for a long time on Windows, and the
/// encoder must keep accepting frames meanwhile. Requests coalesce, and every
/// scan walks all segments that have landed since the last one, so the
/// results match inline scanning; `finish` takes the ledger back first.
struct BackgroundBookkeeping {
    shared: Arc<BookkeepingShared>,
    thread: Option<JoinHandle<()>>,
}

impl BackgroundBookkeeping {
    fn request(&self, scan: bool) {
        if !scan && self.shared.init_notified.load(Ordering::Acquire) {
            return;
        }
        let mut requests = lock(&self.shared.requests);
        requests.pending = true;
        requests.scan |= scan;
        drop(requests);
        self.shared.changed.notify_one();
    }

    fn stop_within(&mut self, limit: Duration) -> Option<SegmentLedger> {
        if let Some(thread) = self.thread.take() {
            let deadline = std::time::Instant::now().checked_add(limit);
            let mut requests = lock(&self.shared.requests);
            requests.stop = true;
            self.shared.changed.notify_all();
            while !requests.exited {
                requests = match deadline {
                    None => self
                        .shared
                        .changed
                        .wait(requests)
                        .unwrap_or_else(|poisoned| poisoned.into_inner()),
                    Some(deadline) => {
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        self.shared
                            .changed
                            .wait_timeout(requests, remaining)
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .0
                    }
                };
            }
            if !requests.exited {
                drop(requests);
                self.shared.cancelled.store(true, Ordering::Release);
                tracing::warn!(
                    limit_ms = limit.as_millis() as u64,
                    "Segment bookkeeping did not finish in time; leaving the segments for recovery"
                );
                return None;
            }
            drop(requests);
            if thread.join().is_err() {
                tracing::error!("Segment bookkeeping thread panicked");
            }
        }
        lock(&self.shared.ledger).take()
    }
}

struct BookkeepingExit<'a>(&'a BookkeepingShared);

impl Drop for BookkeepingExit<'_> {
    fn drop(&mut self) {
        lock(&self.0.requests).exited = true;
        self.0.changed.notify_all();
    }
}

impl Drop for BackgroundBookkeeping {
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        self.shared.cancelled.store(true, Ordering::Release);
        let busy = {
            let mut requests = lock(&self.shared.requests);
            requests.stop = true;
            requests.busy
        };
        self.shared.changed.notify_all();
        if !busy && thread.join().is_err() {
            tracing::error!("Segment bookkeeping thread panicked");
        }
    }
}

fn run_bookkeeping(shared: &BookkeepingShared) {
    let _exit = BookkeepingExit(shared);
    loop {
        let scan = {
            let mut requests = lock(&shared.requests);
            requests.busy = false;
            loop {
                if requests.stop {
                    return;
                }
                if std::mem::take(&mut requests.pending) {
                    requests.busy = true;
                    break std::mem::take(&mut requests.scan);
                }
                requests = shared
                    .changed
                    .wait(requests)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let mut ledger = lock(&shared.ledger);
        let Some(ledger) = ledger.as_mut().filter(|ledger| !ledger.is_cancelled()) else {
            return;
        };
        ledger.try_notify_init_segment();
        if ledger.init_notified {
            shared.init_notified.store(true, Ordering::Release);
        }
        if scan {
            ledger.flush_pending_segments();
        }
    }
}

#[derive(Debug, Clone)]
pub struct VideoSegmentInfo {
    pub path: PathBuf,
    pub index: u32,
    pub duration: Duration,
    pub file_size: Option<u64>,
}

#[derive(Serialize)]
struct SegmentEntry {
    path: String,
    index: u32,
    duration: f64,
    is_complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    file_size: Option<u64>,
}

#[derive(Serialize, Clone)]
struct CodecInfo {
    width: u32,
    height: u32,
    frame_rate_num: i32,
    frame_rate_den: i32,
    time_base_num: i32,
    time_base_den: i32,
    pixel_format: String,
}

const MANIFEST_VERSION: u32 = 5;

/// Recovery rediscovers fsynced segment files missing from a lagging manifest, so hot flushes need not rewrite it per segment.
const IN_PROGRESS_MANIFEST_MIN_INTERVAL: Duration = Duration::from_secs(10);

type ManifestSignature = (usize, u32, Duration, u64, usize);

#[derive(Serialize)]
struct Manifest {
    version: u32,
    #[serde(rename = "type")]
    manifest_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    init_segment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    codec_info: Option<CodecInfo>,
    segments: Vec<SegmentEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_duration: Option<f64>,
    is_complete: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    encoder_tail_lost: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Encoder: {0}")]
    Encoder(#[from] H264EncoderError),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(thiserror::Error, Debug)]
pub enum QueueFrameError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Init: {0}")]
    Init(#[from] InitError),
    #[error(transparent)]
    Encode(#[from] crate::video::h264::QueueFrameError),
    #[error("Init segment validation failed: {0}")]
    InitSegmentInvalid(String),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
    #[error(
        "The {encoder} video encoder stopped working ({error}); the segments recorded before it stopped are kept"
    )]
    EncoderStopped {
        encoder: String,
        error: ffmpeg::Error,
    },
}

type WriterFinish = PendingFinish<Result<(), FinishError>>;

pub struct PendingVideoFinish {
    writer: WriterFinish,
    encoder_tail_lost: bool,
    packets_lost: u64,
}

impl PendingVideoFinish {
    pub fn media_lost(&self) -> bool {
        self.encoder_tail_lost || self.packets_lost != 0
    }

    /// The waiting thread took at least 500 ms to return from a 50 ms timeout.
    /// This cannot distinguish a blocked disk from a starved writer.
    pub fn scheduling_delayed(&self) -> bool {
        self.writer.scheduling_delayed()
    }

    pub fn wait_until(self, deadline: Instant) -> Result<(), FinishError> {
        self.wait_while(deadline, || true)
    }

    pub fn wait_while(
        self,
        deadline: Instant,
        active: impl Fn() -> bool,
    ) -> Result<(), FinishError> {
        let media_lost = self.media_lost();
        self.writer
            .wait_while(deadline, active)
            .map_err(std::io::Error::from)??;
        if media_lost {
            return Err(std::io::Error::other(format!(
                "Late video finalization lost media (encoder tail lost: {}, packets lost: {})",
                self.encoder_tail_lost, self.packets_lost
            ))
            .into());
        }
        Ok(())
    }
}

pub struct SegmentedVideoEncoderConfig {
    pub segment_duration: Duration,
    pub preset: H264Preset,
    pub bpp: f32,
    pub output_size: Option<(u32, u32)>,
    /// On macOS, try to open the encoder for zero-copy VideoToolbox input
    /// (IOSurface-backed NV12 CVPixelBuffers queued via
    /// [`SegmentedVideoEncoder::queue_hw_pixel_buffer`]) before falling back
    /// to the software-frame path. Ignored on other platforms.
    pub prefer_videotoolbox_hw_input: bool,
    pub video_encoder: VideoEncoderChoice,
}

impl Default for SegmentedVideoEncoderConfig {
    fn default() -> Self {
        Self {
            segment_duration: Duration::from_secs(DEFAULT_KEYFRAME_INTERVAL_SECS as u64),
            preset: H264Preset::Ultrafast,
            bpp: H264EncoderBuilder::QUALITY_BPP,
            output_size: None,
            prefer_videotoolbox_hw_input: false,
            video_encoder: VideoEncoderChoice::Automatic,
        }
    }
}

impl SegmentedVideoEncoder {
    pub fn init(
        base_path: PathBuf,
        video_config: VideoInfo,
        config: SegmentedVideoEncoderConfig,
    ) -> Result<Self, InitError> {
        Self::init_with_options(base_path, video_config, config, false, false, None)
    }

    pub fn init_with_timed_fragments(
        base_path: PathBuf,
        video_config: VideoInfo,
        config: SegmentedVideoEncoderConfig,
        timed_fragments: bool,
    ) -> Result<Self, InitError> {
        Self::init_with_options(
            base_path,
            video_config,
            config,
            timed_fragments,
            false,
            None,
        )
    }

    /// Like [`Self::init_with_timed_fragments`], but muxing, segment
    /// publication and manifest writes (including the initial manifest) run on
    /// a dedicated writer thread with a memory budget sized from the stream
    /// bitrate, so storage stalls stop blocking the encoder. Output bytes and
    /// their order are unchanged. Falls back to inline muxing if the thread
    /// cannot start.
    pub fn init_write_behind(
        base_path: PathBuf,
        video_config: VideoInfo,
        config: SegmentedVideoEncoderConfig,
        timed_fragments: bool,
    ) -> Result<Self, InitError> {
        Self::init_with_options(base_path, video_config, config, timed_fragments, true, None)
    }

    fn init_with_options(
        base_path: PathBuf,
        video_config: VideoInfo,
        config: SegmentedVideoEncoderConfig,
        timed_fragments: bool,
        write_behind: bool,
        encoder_priority: Option<&'static [&'static str]>,
    ) -> Result<Self, InitError> {
        std::fs::create_dir_all(&base_path)?;

        let manifest_path = base_path.join("dash_manifest.mpd");

        #[cfg(target_os = "windows")]
        let manifest_path_str = manifest_path.to_string_lossy().replace('\\', "/");
        #[cfg(not(target_os = "windows"))]
        let manifest_path_str = manifest_path.to_string_lossy().to_string();

        let mut output = super::dash_output::create(&manifest_path_str)?;

        let init_seg_str = INIT_SEGMENT_NAME;
        let media_seg_str = "segment_$Number%03d$.m4s";

        unsafe {
            let opts = output.as_mut_ptr();

            let set_opt = |key: &str, value: &str| {
                let k = CString::new(key).unwrap();
                let v = CString::new(value).unwrap();
                ffmpeg::ffi::av_opt_set((*opts).priv_data, k.as_ptr(), v.as_ptr(), 0);
            };

            set_opt("init_seg_name", init_seg_str);
            set_opt("media_seg_name", media_seg_str);
            set_opt(
                "seg_duration",
                &config.segment_duration.as_secs_f64().to_string(),
            );
            set_opt("use_timeline", "1");
            set_opt("use_template", "1");
            set_opt("single_file", "0");
            set_opt("hls_playlist", "1");
            if timed_fragments {
                set_opt("frag_type", "duration");
                set_opt("frag_duration", "2");
                set_opt("streaming", "1");
            }
        }

        let mut builder = H264EncoderBuilder::new(video_config)
            .with_preset(config.preset)
            .with_bpp(config.bpp)
            .with_video_encoder(config.video_encoder);
        if let Some(priority) = encoder_priority {
            builder = builder.with_encoder_priority_override(priority);
        }

        if let Some((width, height)) = config.output_size {
            builder = builder.with_output_size(width, height)?;
        }

        #[cfg(target_os = "macos")]
        let hw_attempt = if config.prefer_videotoolbox_hw_input {
            match builder.clone().build_videotoolbox_hw_input(&mut output) {
                Ok(encoder) => Some(encoder),
                Err(error) => {
                    tracing::info!(
                        %error,
                        "VideoToolbox zero-copy input unavailable, using software frame path"
                    );
                    None
                }
            }
        } else {
            None
        };
        #[cfg(not(target_os = "macos"))]
        let hw_attempt: Option<H264Encoder> = None;

        let encoder = match hw_attempt {
            Some(encoder) => encoder,
            None => builder.build(&mut output)?,
        };

        output.write_header()?;

        let init_path = base_path.join(INIT_SEGMENT_NAME);
        let manifest_exists = manifest_path.exists();
        let init_exists = init_path.exists();
        tracing::debug!(
            manifest_path = %manifest_path.display(),
            manifest_exists = manifest_exists,
            init_path = %init_path.display(),
            init_exists = init_exists,
            "FFmpeg DASH muxer state after write_header()"
        );

        let codec_info = CodecInfo {
            width: video_config.width,
            height: video_config.height,
            frame_rate_num: video_config.frame_rate.0,
            frame_rate_den: video_config.frame_rate.1,
            time_base_num: video_config.time_base.0,
            time_base_den: video_config.time_base.1,
            pixel_format: format!("{:?}", video_config.pixel_format),
        };

        tracing::info!(
            path = %base_path.display(),
            segment_duration_secs = config.segment_duration.as_secs(),
            width = codec_info.width,
            height = codec_info.height,
            "Initialized segmented video encoder with FFmpeg DASH muxer (init.mp4 + m4s segments)"
        );

        let segment_tx = SegmentSender::default();
        let mux = SegmentMux {
            inline_video: None,
            output,
            frames_since_segment_scan: 0,
            bookkeeping: Bookkeeping::Inline(SegmentLedger {
                base_path: base_path.clone(),
                current_index: 1,
                completed_segments: Vec::new(),
                completed_duration_total: Duration::ZERO,
                completed_file_size_total: 0,
                completed_file_size_some_count: 0,
                codec_info,
                segment_tx: segment_tx.clone(),
                init_notified: false,
                cancelled: Arc::default(),
                last_in_progress_manifest_attempt: Box::new(Mutex::new(None)),
                last_successful_manifest_signature: Box::new(Mutex::new(None)),
            }),
            initial_manifest_pending: true,
            encoder_tail_lost: false,
            #[cfg(windows)]
            storage_call: None,
        };

        let mut instance = Self {
            base_path,
            encoder,
            mux: MuxSink::Direct(mux),
            segment_tx,
            segment_duration: config.segment_duration,
            disk_space_callback: None,
            runtime_fallback: RUNTIME_SOFTWARE_FALLBACK,
            codec_failures: CodecFailureHistory::default(),
            pending_fallback: None,
            unrecovered_codec_failure: None,
            flush_failure: None,
            kept: Vec::new(),
            failures_kept: 0,
            frames_lost: 0,
            end_failure: None,
            packets_written: Arc::new(AtomicU64::new(0)),
            packets_lost: Arc::new(AtomicU64::new(0)),
            segment_clock: None,
            software_switch: None,
            finished_switch: None,
            handover_tail_lost: false,
        };
        if instance.encoder.is_past_ceiling_hardware() {
            instance.segment_clock = Some(SegmentClock::new(config.segment_duration));
        }

        if write_behind {
            let budget = super::write_behind::video_budget_bytes(instance.encoder.bit_rate());
            match instance.mux.enable_write_behind("video", budget) {
                Ok(()) => {
                    tracing::debug!(budget_bytes = budget, "Video write-behind enabled");
                    if let Some(written) = instance.mux.written_packets_counter() {
                        instance.packets_written = written;
                    }
                    if let Some(lost) = instance.mux.lost_packets_counter() {
                        instance.packets_lost = lost;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "Video write-behind unavailable, muxing inline");
                }
            }
        }
        instance.encoder.track_frames();
        if !instance.mux.is_write_behind() {
            instance.mux.with_target(SegmentMux::write_initial_manifest);
        }

        Ok(instance)
    }

    pub fn set_disk_space_callback(&mut self, callback: DiskSpaceCallback) {
        self.disk_space_callback = Some(callback);
    }

    pub fn on_incomplete_video(&mut self, report: impl Fn() + Send + Sync + 'static) {
        if let MuxSink::Direct(mux) = &mut self.mux {
            mux.inline_video = Some(VideoCompletion {
                report: Some(Arc::new(report)),
                lost: self.packets_lost.clone(),
            });
        } else {
            self.mux.on_incomplete_video(report);
        }
    }

    pub fn set_segment_callback(&mut self, tx: std::sync::mpsc::Sender<SegmentCompletedEvent>) {
        *self
            .segment_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(tx);
        if !self.mux.is_write_behind() {
            self.mux
                .with_target(|mux| mux.bookkeeping.try_notify_init_segment());
        }
    }

    /// Moves segment bookkeeping (reading back, fsyncing and announcing each
    /// finished segment, and rewriting the in-progress manifest) to a helper
    /// thread, so queueing a frame never waits on reopening a segment. The
    /// files written and the events sent are unchanged; `finish` completes
    /// the bookkeeping before it writes the final manifest. Keeps inline
    /// bookkeeping if the thread cannot start.
    pub fn offload_segment_bookkeeping(&mut self) -> std::io::Result<()> {
        self.mux
            .with_target(|mux| mux.bookkeeping.move_to_background())
    }

    /// Hands out a marker that is raised while a write to the segment files
    /// has not returned, so whoever waits on this encoder can tell slow
    /// storage from an encoder that is stuck.
    #[cfg(windows)]
    pub fn watch_storage_calls(&mut self) -> super::write_behind::StorageCall {
        let call = super::write_behind::StorageCall::default();
        self.mux
            .with_target(|mux| mux.storage_call = Some(call.clone()));
        call
    }

    /// Whether frames should be queued as CVPixelBuffers via
    /// [`Self::queue_hw_pixel_buffer`] instead of software frames.
    #[cfg(target_os = "macos")]
    pub fn is_videotoolbox_hw_input(&self) -> bool {
        self.encoder.is_videotoolbox_hw_input()
    }

    /// Queues an IOSurface-backed NV12 `CVPixelBufferRef` without copying its
    /// planes. Only valid when [`Self::is_videotoolbox_hw_input`] is true.
    ///
    /// # Safety
    /// `pixel_buffer` must be a valid `CVPixelBufferRef` matching the
    /// encoder's dimensions with a biplanar 4:2:0 pixel format.
    #[cfg(target_os = "macos")]
    pub unsafe fn queue_hw_pixel_buffer(
        &mut self,
        pixel_buffer: *mut std::ffi::c_void,
        timestamp: Duration,
    ) -> Result<(), QueueFrameError> {
        let frame = unsafe { self.encoder.wrap_videotoolbox_pixel_buffer(pixel_buffer) }
            .map_err(InitError::Encoder)?;
        self.queue_frame(frame, timestamp)
    }

    pub fn queue_frame(
        &mut self,
        frame: frame::Video,
        timestamp: Duration,
    ) -> Result<(), QueueFrameError> {
        if self.software_switch.is_some() {
            self.switch_at_segment_start(timestamp);
        }
        self.queue(frame, timestamp)
    }

    /// A frame the hardware encoder fails on is kept for the software encoder
    /// that follows if it goes on failing, and `Ok` is returned: whether the
    /// frame is lost shows later, in [`Self::frames_lost`]. `Err` is a lost
    /// frame that is not counted there.
    fn queue(
        &mut self,
        mut frame: frame::Video,
        timestamp: Duration,
    ) -> Result<(), QueueFrameError> {
        let before = self.encoder.base().last_frame_pts();
        let error = match self.encode(&mut frame, timestamp) {
            Ok(None) => return Ok(()),
            Ok(Some(error)) => error,
            Err(error) => {
                self.encoder.base().newest_frame_reported();
                return Err(error);
            }
        };
        let replaceable = self.runtime_fallback && self.encoder.can_replace_with_software();
        if replaceable && let Some(pts) = self.encoder.base().last_frame_pts() {
            // At most HARDWARE_FAILURES_BEFORE_FALLBACK: the encoder is
            // replaced then, and a good frame lets go of them.
            self.kept.push(KeptFrame {
                frame,
                timestamp,
                pts,
                before,
            });
        }
        if replaceable && self.software_switch.is_some() {
            self.switch_to_software();
            if matches!(self.finished_switch, Some(SoftwareSwitch::Switched { .. })) {
                return Ok(());
            }
        }
        if self.recover_from_codec_failure(error) {
            return self.encode_kept();
        }
        if replaceable && self.unrecovered_codec_failure.is_none() {
            self.failures_kept += 1;
            if self.failures_kept <= 3 || self.failures_kept.is_multiple_of(300) {
                tracing::warn!(
                    encoder = %self.encoder.codec_name(),
                    %error,
                    failures = self.failures_kept,
                    "Hardware video encoder failed on a frame"
                );
            }
            return Ok(());
        }
        self.kept.clear();
        self.encoder.base().newest_frame_reported();
        Err(EncodeError::Encode(error).into())
    }

    /// Encodes one frame. `Ok(Some(_))` is a failure of the encoder itself.
    fn encode(
        &mut self,
        frame: &mut frame::Video,
        timestamp: Duration,
    ) -> Result<Option<ffmpeg::Error>, QueueFrameError> {
        // Encode with the frame's real capture-derived timestamp. The encoder
        // anchors pts at the first frame, so capture gaps (static content,
        // stream restarts, dropped frames) stay in the timeline instead of
        // compressing it and drifting video ahead of audio.
        let before = self.encoder.base().last_frame_pts();
        let held = self.encoder.frames_in_codec();
        let inline = !self.mux.is_write_behind();
        let mut sink = SinkProbe::with_clock(&mut self.mux, self.segment_clock.as_mut());
        let result = self
            .encoder
            .queue_kept_frame_to(frame, timestamp, &mut sink);
        #[cfg(test)]
        let result = match self.encoder.failure_after_taking() {
            Some(error) => Err(EncodeError::Encode(error)),
            None => result,
        };
        let sink_failed = sink.failed.is_some();
        if inline {
            self.packets_written
                .fetch_add(sink.written, std::sync::atomic::Ordering::Relaxed);
        }
        let error = match result {
            Ok(()) => {
                self.codec_failures.record(false);
                self.kept.clear();
                self.end_failure = None;
                self.mux.frame_queued();
                return Ok(None);
            }
            Err(error) => error,
        };
        if self.encoder.base().last_frame_pts() == before {
            self.encoder.stamp_failed_frame(timestamp);
        }
        if self.encoder.frames_in_codec() <= held {
            self.encoder.base().newest_frame_refused();
        }
        match error {
            EncodeError::Encode(error) if !sink_failed => {
                self.end_failure = Some(EncoderFlushFailure {
                    encoder: self.encoder.codec_name(),
                    error,
                });
                Ok(Some(error))
            }
            error => Err(error.into()),
        }
    }

    fn leave_codec(encoder: &mut H264Encoder, kept: &mut Vec<KeptFrame>) -> u64 {
        let newest = encoder.base().newest_frame_back();
        kept.retain(|kept| newest.is_none_or(|newest| kept.pts > newest));
        let resend = kept.first().map(|kept| (kept.pts, kept.before));
        encoder.base().abandon_codec(resend)
    }

    fn save_kept<S: PacketSink + ?Sized>(
        encoder: &mut H264Encoder,
        kept: &mut Vec<KeptFrame>,
        output: &mut S,
    ) -> u64 {
        if let Err(error) = encoder.hand_over_to_software(output) {
            tracing::warn!(%error, "No software encoder for the last frames");
            return 0;
        }
        let lost = Self::leave_codec(encoder, kept);
        for kept in kept {
            let before = encoder.base().last_frame_pts();
            let result = encoder.queue_kept_frame_to(&mut kept.frame, kept.timestamp, output);
            if let Err(error) = result {
                tracing::warn!(%error, "A frame at the end is lost");
                if encoder.base().last_frame_pts() == before {
                    encoder.stamp_failed_frame(kept.timestamp);
                }
            }
        }
        lost
    }

    /// `Err` is the newest frame, older ones count in [`Self::frames_lost`].
    fn encode_kept(&mut self) -> Result<(), QueueFrameError> {
        let mut result = Ok(());
        for mut kept in std::mem::take(&mut self.kept) {
            if let Err(error) = std::mem::replace(&mut result, Ok(())) {
                self.frames_lost += 1;
                tracing::warn!(%error, "A kept frame is lost");
            }
            match self.encode(&mut kept.frame, kept.timestamp) {
                Ok(None) => {}
                Ok(Some(_)) => self.codec_failures.record(true),
                Err(error) => {
                    self.encoder.base().newest_frame_reported();
                    result = Err(error);
                }
            }
        }
        result
    }

    /// Whether frames queued from now on count in [`Self::frames_lost`].
    pub fn count_losses(&mut self, count: bool) {
        self.encoder.base().count_losses(count);
    }

    /// Frames that were handed in with `Ok` and will not be in the recording,
    /// writer losses aside. Settled when the recording is finished.
    pub fn frames_lost(&self) -> u64 {
        self.frames_lost + self.encoder.frames_overtaken()
    }

    fn recover_from_codec_failure(&mut self, error: ffmpeg::Error) -> bool {
        self.codec_failures.record(true);
        if !self.runtime_fallback
            || !self.encoder.is_hardware()
            || !self.codec_failures.warrants_fallback()
        {
            return false;
        }
        let failed_encoder = self.encoder.codec_name();
        if !self.encoder.can_replace_with_software() {
            self.unrecovered_codec_failure
                .get_or_insert((failed_encoder, error));
            return false;
        }

        tracing::warn!(
            encoder = %failed_encoder,
            %error,
            consecutive_failures = self.codec_failures.consecutive,
            recent_failures = self.codec_failures.recent_failures(),
            "Hardware video encoder stopped working mid-recording; switching to the software encoder"
        );
        match self.encoder.replace_with_software() {
            Ok(()) => {
                let replacement = self.encoder.codec_name();
                let frames_lost = Self::leave_codec(&mut self.encoder, &mut self.kept);
                self.frames_lost += frames_lost;
                self.software_switch = None;
                self.segment_clock = None;
                tracing::info!(
                    failed_encoder = %failed_encoder,
                    replacement = %replacement,
                    frames_lost,
                    "Recording continues on the software video encoder"
                );
                self.codec_failures = CodecFailureHistory::default();
                self.pending_fallback = Some(EncoderFallback {
                    failed_encoder,
                    error,
                    replacement,
                    frames_lost,
                });
                true
            }
            Err(replace_error) => {
                tracing::error!(
                    encoder = %failed_encoder,
                    %error,
                    %replace_error,
                    "Software video encoder could not replace the failed hardware encoder"
                );
                self.unrecovered_codec_failure = Some((failed_encoder, error));
                false
            }
        }
    }

    pub fn take_encoder_fallback(&mut self) -> Option<EncoderFallback> {
        self.pending_fallback.take()
    }

    pub fn can_switch_to_software(&self) -> bool {
        self.runtime_fallback
            && self.segment_clock.is_some()
            && self.encoder.is_past_ceiling_hardware()
            && self.encoder.can_replace_with_software()
    }

    /// Switches to the software encoder where the next segment starts. Does
    /// nothing unless [`Self::can_switch_to_software`]; a recording switches
    /// at most once and never back.
    pub fn request_software_switch(&mut self) -> bool {
        if self.software_switch.is_none() && self.can_switch_to_software() {
            self.software_switch = Some(SwitchWait::default());
        }
        self.software_switch.is_some()
    }

    pub fn take_software_switch(&mut self) -> Option<SoftwareSwitch> {
        self.finished_switch.take()
    }

    pub fn frames_in_codec(&self) -> u64 {
        self.encoder.frames_in_codec()
    }

    /// Hands over on the first frame whose keyframe would start a segment
    /// while the frame before it would not, so the frames the hardware
    /// encoder still holds all stay in the current segment and the software
    /// encoder's first keyframe opens the next one.
    fn switch_at_segment_start(&mut self, timestamp: Duration) {
        let (Some(wait), Some(clock)) = (&mut self.software_switch, &self.segment_clock) else {
            return;
        };
        let time_base = self.mux.stream_time_base(0);
        let pts = self.encoder.next_packet_pts(timestamp, time_base);
        let previous = wait.previous_pts.replace(pts);
        let starts_segment = previous.is_some_and(|previous| {
            clock.cuts_at(pts, time_base) && !clock.cuts_at(previous, time_base)
        });
        // Kept frames are only safe with the software encoder.
        if starts_segment || !self.kept.is_empty() {
            self.switch_to_software();
        }
    }

    fn switch_to_software(&mut self) {
        let from = self.encoder.codec_name();
        let inline = !self.mux.is_write_behind();
        let mut sink = SinkProbe::with_clock(&mut self.mux, self.segment_clock.as_mut());
        let result = self.encoder.hand_over_to_software(&mut sink);
        let write_failed = sink.failed.is_some();
        if inline {
            self.packets_written
                .fetch_add(sink.written, std::sync::atomic::Ordering::Relaxed);
        }
        self.software_switch = None;
        self.segment_clock = None;
        let switched = result.is_ok();
        self.finished_switch = Some(match result {
            Ok(mut hardware_tail_loss) => {
                let refused = !self.kept.is_empty();
                let lost = Self::leave_codec(&mut self.encoder, &mut self.kept);
                match &mut hardware_tail_loss {
                    // The caller counts these.
                    Some(loss) if write_failed || (lost > 0 && !refused) => loss.frames = lost,
                    _ => {
                        hardware_tail_loss = None;
                        self.frames_lost += lost;
                    }
                }
                self.handover_tail_lost |= hardware_tail_loss.is_some();
                SoftwareSwitch::Switched {
                    from,
                    to: self.encoder.codec_name(),
                    hardware_tail_loss,
                }
            }
            Err(error) => SoftwareSwitch::Failed {
                encoder: from,
                error: error.to_string(),
            },
        });
        if switched && let Err(error) = self.encode_kept() {
            self.frames_lost += 1;
            tracing::warn!(%error, "A kept frame is lost at the switch");
        }
    }

    /// The hardware encoder that stopped working and could not be replaced,
    /// after which every frame fails.
    pub fn unrecovered_encoder_failure(&self) -> Option<(&str, ffmpeg::Error)> {
        self.unrecovered_codec_failure
            .as_ref()
            .map(|(encoder, error)| (encoder.as_str(), *error))
    }

    pub fn finish(&mut self) -> Result<(), FinishError> {
        self.finish_within(Duration::MAX)
    }

    /// Like [`Self::finish`], but waits at most `bookkeeping_limit` for segment
    /// bookkeeping still running on its helper thread. When the limit passes,
    /// finishing fails with [`super::write_behind::StorageStalled`] and leaves
    /// the segments on disk for recovery, as an encoder that missed its finish
    /// limit does.
    pub fn finish_within(&mut self, bookkeeping_limit: Duration) -> Result<(), FinishError> {
        self.finish_inner(bookkeeping_limit, None, || {})
    }

    /// Like [`Self::finish_with_timestamp`], but a timeout after the writer starts
    /// publishing its trailer also returns the only receiver for its final result.
    pub fn finish_with_pending(
        &mut self,
        _timestamp: Duration,
        on_claimed: impl FnOnce() + Send + 'static,
    ) -> (Result<(), FinishError>, Option<PendingVideoFinish>) {
        let mut pending = None;
        let result = self.finish_inner(Duration::MAX, Some(&mut pending), on_claimed);
        let pending = pending.map(|writer| PendingVideoFinish {
            writer,
            encoder_tail_lost: self.handover_tail_lost || self.flush_failure.is_some(),
            packets_lost: self.packets_lost(),
        });
        (result, pending)
    }

    fn finish_inner(
        &mut self,
        bookkeeping_limit: Duration,
        pending: Option<&mut Option<WriterFinish>>,
        on_claimed: impl FnOnce() + Send + 'static,
    ) -> Result<(), FinishError> {
        // A hardware encoder that dies at the very end loses only the frames
        // it still held, so its flush error alone does not fail the
        // recording. One that already lost frames it could not hand on does.
        let tolerate_codec_flush_failure = self.runtime_fallback
            && self.encoder.is_hardware()
            && self.unrecovered_codec_failure.is_none();
        let encoder_name = self.encoder.codec_name();
        let unrecovered = self.unrecovered_codec_failure.clone();
        let encoder = &mut self.encoder;
        let end_failure = self.end_failure.take();
        let frames_lost = &mut self.frames_lost;
        let mut kept = std::mem::take(&mut self.kept);
        let mut flush_failure = None;
        let tail_lost = Arc::new(std::sync::atomic::AtomicBool::new(self.handover_tail_lost));
        let finalize_tail_lost = tail_lost.clone();
        let packets_written = self.packets_written.clone();
        let report = self.mux.video_failure_report();
        let lost_packets = report.as_ref().map(|_| self.packets_lost.clone());
        let claim_packets_lost =
            (pending.is_some() && self.mux.is_write_behind()).then(|| self.packets_lost.clone());
        let finished = self.mux.finish_tracking(
            |mux| {
                let inline = !mux.is_write_behind();
                let mut sink = SinkProbe::new(mux);
                if !kept.is_empty() {
                    *frames_lost += Self::save_kept(encoder, &mut kept, &mut sink);
                }
                let tolerate_codec_flush_failure =
                    tolerate_codec_flush_failure && encoder.is_hardware();
                let result = encoder.flush_to(&mut sink);
                #[cfg(test)]
                let result = tests::FAILED_FLUSH.take().map_or(result, Err);
                let result = sink.failed.map_or(result, Err);
                let end_lost = encoder.base().newest_frame_is_open();
                *frames_lost += encoder.base().abandon_codec(None);
                if inline {
                    packets_written.fetch_add(sink.written, std::sync::atomic::Ordering::Relaxed);
                }
                let result = match result {
                    Err(error) if tolerate_codec_flush_failure && sink.failed.is_none() => {
                        tracing::warn!(
                            encoder = %encoder_name,
                            %error,
                            "Hardware video encoder failed while flushing; keeping the frames it already produced"
                        );
                        flush_failure = Some(EncoderFlushFailure {
                            encoder: encoder_name,
                            error,
                        });
                        Ok(())
                    }
                    result => {
                        flush_failure = end_failure;
                        result
                    }
                };
                if end_lost && flush_failure.is_some() {
                    tail_lost.store(true, std::sync::atomic::Ordering::Release);
                } else {
                    flush_failure = None;
                }
                result
            },
            move |mux: &mut SegmentMux, flush_result| {
                // Only the writer knows the terminal result after the Stop waiter detaches.
                let mut completion = mux.inline_video.take().or_else(|| lost_packets.map(|lost| VideoCompletion { report, lost }));
                mux.encoder_tail_lost =
                    finalize_tail_lost.load(std::sync::atomic::Ordering::Acquire);
                if let Some(lost) = claim_packets_lost
                    && flush_result.is_ok()
                    && !mux.encoder_tail_lost
                    && lost.load(Ordering::Relaxed) == 0
                {
                    on_claimed();
                }
                let flush_result = flush_result.inspect_err(|error| {
                    tracing::warn!(%error, "Video encoder flush failed");
                });
                let lost = completion.as_ref().map_or(0, |video| video.lost.load(Ordering::Relaxed));
                let result = mux.finish(flush_result, bookkeeping_limit, lost);
                if result.is_ok() && let Some(video) = &mut completion {
                    video.report = None;
                }
                match (result, unrecovered) {
                    (Err(FinishError::FFmpeg(_)), Some((encoder, error))) => {
                        Err(FinishError::EncoderStopped { encoder, error })
                    }
                    (result, _) => result,
                }
            },
            pending,
        );
        self.flush_failure = flush_failure;
        finished.map_err(std::io::Error::from)?
    }

    /// The failure that cost a finished recording its last frame, if any. Its
    /// manifest is marked `encoder_tail_lost` too.
    pub fn take_flush_failure(&mut self) -> Option<EncoderFlushFailure> {
        self.flush_failure.take()
    }

    pub fn packets_written(&self) -> u64 {
        self.packets_written
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn packets_written_counter(&self) -> Arc<AtomicU64> {
        self.packets_written.clone()
    }

    pub fn packets_lost(&self) -> u64 {
        self.packets_lost.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    fn init_libx264(
        base_path: PathBuf,
        video_config: VideoInfo,
        config: SegmentedVideoEncoderConfig,
    ) -> Result<Self, InitError> {
        Self::init_with_options(
            base_path,
            video_config,
            config,
            false,
            false,
            Some(&["libx264"]),
        )
    }

    #[cfg(test)]
    fn force_runtime_fallback(&mut self, enabled: bool) {
        self.runtime_fallback = enabled;
    }

    #[cfg(test)]
    fn pretend_past_ceiling_hardware(&mut self, replacement_preset: Option<H264Preset>) {
        self.encoder
            .pretend_past_ceiling_hardware(replacement_preset);
        self.segment_clock = Some(SegmentClock::new(self.segment_duration));
    }

    pub fn finish_with_timestamp(&mut self, _timestamp: Duration) -> Result<(), FinishError> {
        self.finish()
    }

    pub fn completed_segments(&self) -> Vec<VideoSegmentInfo> {
        self.mux.with_target_ref(|mux| {
            mux.bookkeeping
                .read(|ledger| ledger.completed_segments.clone())
        })
    }

    pub fn current_encoder(&self) -> Option<&H264Encoder> {
        Some(&self.encoder)
    }

    pub fn current_encoder_mut(&mut self) -> Option<&mut H264Encoder> {
        Some(&mut self.encoder)
    }

    pub fn base_path(&self) -> &Path {
        &self.base_path
    }

    pub fn segment_duration(&self) -> Duration {
        self.segment_duration
    }

    pub fn current_index(&self) -> u32 {
        self.mux
            .with_target_ref(|mux| mux.bookkeeping.read(|ledger| ledger.current_index))
    }

    pub fn init_segment_path(&self) -> PathBuf {
        self.base_path.join(INIT_SEGMENT_NAME)
    }

    pub fn validate_init_segment(&self) -> Result<(), String> {
        let init_path = self.init_segment_path();

        if !init_path.exists() {
            return Err(format!(
                "init.mp4 is missing at {}. M4S segments will be unplayable without it.",
                init_path.display()
            ));
        }

        match std::fs::metadata(&init_path) {
            Ok(metadata) => {
                let size = metadata.len();
                if size < 100 {
                    return Err(format!(
                        "init.mp4 at {} is too small ({} bytes). It may be corrupted.",
                        init_path.display(),
                        size
                    ));
                }
                Ok(())
            }
            Err(e) => Err(format!(
                "Cannot read init.mp4 metadata at {}: {}",
                init_path.display(),
                e
            )),
        }
    }
}

impl SegmentMux {
    fn write_initial_manifest(&mut self) {
        if std::mem::take(&mut self.initial_manifest_pending) {
            self.bookkeeping
                .read(SegmentLedger::write_in_progress_manifest);
        }
    }

    fn finish(
        &mut self,
        flush_result: Result<(), ffmpeg::Error>,
        bookkeeping_limit: Duration,
        lost: u64,
    ) -> Result<(), FinishError> {
        let trailer_result = self.output.write_trailer().inspect_err(|error| {
            tracing::warn!(%error, "Video trailer publication failed");
        });

        let encoder_tail_lost = self.encoder_tail_lost;
        let Some(ledger) = self.bookkeeping.reclaim_within(bookkeeping_limit) else {
            return Err(std::io::Error::from(super::write_behind::StorageStalled).into());
        };
        ledger.try_notify_init_segment();
        ledger.finalize_pending_tmp_files();
        ledger.collect_pending_segments();
        ledger.collect_orphaned_segments();

        if let Err(error) = flush_result.and(trailer_result) {
            ledger.write_in_progress_manifest();
            return Err(error.into());
        }
        if lost != 0 {
            ledger.write_in_progress_manifest();
            return Err(std::io::Error::other(format!(
                "Video packets lost during saving ({lost})"
            ))
            .into());
        }
        if let Err(error) = super::dash_output::verify_final_manifest(&ledger.base_path) {
            ledger.write_in_progress_manifest();
            return Err(error.into());
        }
        ledger
            .finalize_manifest(encoder_tail_lost)
            .inspect_err(|_| {
                ledger.write_in_progress_manifest();
            })?;

        Ok(())
    }
}

fn manifest_write_due(
    signature: ManifestSignature,
    last_success: Option<ManifestSignature>,
    last_attempt: Option<(Instant, ManifestSignature)>,
    now: Instant,
) -> bool {
    if last_success == Some(signature) {
        return false;
    }
    let Some((attempted_at, attempt_signature)) = last_attempt else {
        return true;
    };
    let elapsed = now.saturating_duration_since(attempted_at) >= IN_PROGRESS_MANIFEST_MIN_INTERVAL;
    if last_success.is_none() {
        return signature != attempt_signature || elapsed;
    }
    elapsed
}

impl SegmentLedger {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn try_notify_init_segment(&mut self) {
        if self.init_notified {
            return;
        }
        let init_path = self.base_path.join(INIT_SEGMENT_NAME);
        if let Ok(meta) = std::fs::metadata(&init_path)
            && meta.len() > 0
        {
            self.init_notified = true;
            self.notify_segment(SegmentCompletedEvent {
                path: init_path,
                index: 0,
                duration: 0.0,
                file_size: meta.len(),
                is_init: true,
                media_type: SegmentMediaType::Video,
            });
        }
    }

    fn notify_segment(&self, event: SegmentCompletedEvent) {
        notify_segment(&self.segment_tx, event);
    }

    fn record_completed_segment(&mut self, segment: VideoSegmentInfo) {
        self.completed_duration_total += segment.duration;
        if let Some(file_size) = segment.file_size {
            self.completed_file_size_total += file_size;
            self.completed_file_size_some_count += 1;
        }
        self.completed_segments.push(segment);
    }

    fn flush_pending_segments(&mut self) {
        let collected = self.collect_pending_segments();
        let wrote = !self.is_cancelled() && self.write_in_progress_manifest_throttled();
        if !wrote && collected > 0 {
            sync_dir(&self.base_path);
        }
    }

    fn collect_pending_segments(&mut self) -> usize {
        let mut collected = 0;
        loop {
            let index = self.current_index;
            let segment_path = self.base_path.join(format!("segment_{index:03}.m4s"));
            let metadata = match read_fragment_metadata(&segment_path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        tracing::debug!(index, %error, "Waiting for finalized segment media");
                    }
                    break;
                }
            };
            if self.is_cancelled() {
                return collected;
            }
            // The manifest is fsynced, so the fragment must be durable before
            // it is declared complete or a power loss leaves a torn file the
            // manifest still vouches for.
            sync_file(&segment_path);
            if self.is_cancelled() {
                return collected;
            }

            self.record_completed_segment(VideoSegmentInfo {
                path: segment_path.clone(),
                index,
                duration: metadata.duration,
                file_size: Some(metadata.file_size),
            });
            collected += 1;
            self.notify_segment(SegmentCompletedEvent {
                path: segment_path,
                index,
                duration: metadata.duration.as_secs_f64(),
                file_size: metadata.file_size,
                is_init: false,
                media_type: SegmentMediaType::Video,
            });
            self.current_index += 1;
        }
        collected
    }

    fn current_segment_path(&self) -> PathBuf {
        self.base_path
            .join(format!("segment_{:03}.m4s", self.current_index))
    }

    fn write_in_progress_manifest(&self) -> bool {
        *lock(&self.last_in_progress_manifest_attempt) =
            Some((Instant::now(), self.manifest_signature()));
        let mut segments: Vec<SegmentEntry> = self
            .completed_segments
            .iter()
            .map(|s| SegmentEntry {
                path: s
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                index: s.index,
                duration: s.duration.as_secs_f64(),
                is_complete: true,
                file_size: s.file_size,
            })
            .collect();

        segments.push(SegmentEntry {
            path: self
                .current_segment_path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            index: self.current_index,
            duration: 0.0,
            is_complete: false,
            file_size: None,
        });

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            manifest_type: "m4s_segments",
            init_segment: Some(INIT_SEGMENT_NAME.to_string()),
            codec_info: Some(self.codec_info.clone()),
            segments,
            total_duration: None,
            is_complete: false,
            encoder_tail_lost: false,
        };

        let manifest_path = self.base_path.join("manifest.json");
        match atomic_write_json_unless(&manifest_path, &manifest, || self.is_cancelled()) {
            Ok(true) => {
                *lock(&self.last_successful_manifest_signature) = Some(self.manifest_signature());
                true
            }
            Ok(false) => false,
            Err(e) => {
                tracing::warn!(
                    "Failed to write in-progress manifest to {}: {e}",
                    manifest_path.display()
                );
                false
            }
        }
    }

    fn manifest_signature(&self) -> ManifestSignature {
        (
            self.completed_segments.len(),
            self.current_index,
            self.completed_duration_total,
            self.completed_file_size_total,
            self.completed_file_size_some_count,
        )
    }

    fn write_in_progress_manifest_throttled(&self) -> bool {
        let signature = self.manifest_signature();
        let last_success = *lock(&self.last_successful_manifest_signature);
        let last_attempt = *lock(&self.last_in_progress_manifest_attempt);
        manifest_write_due(signature, last_success, last_attempt, Instant::now())
            && self.write_in_progress_manifest()
    }

    fn finalize_pending_tmp_files(&self) {
        let Ok(entries) = std::fs::read_dir(&self.base_path) else {
            return;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with("segment_")
                && name.ends_with(".m4s.tmp")
                && let Ok(metadata) = read_fragment_metadata(&path)
            {
                let final_name = name.trim_end_matches(".tmp");
                let final_path = self.base_path.join(final_name);
                let file_size = metadata.file_size;

                let rename_result = Self::rename_with_retry(&path, &final_path);

                match rename_result {
                    Ok(()) => {
                        tracing::debug!(
                            "Finalized pending segment: {} ({} bytes)",
                            final_path.display(),
                            file_size
                        );
                        sync_file(&final_path);
                    }
                    Err(e) => {
                        tracing::warn!(
                            "Failed to rename tmp segment {} to {}: {}",
                            path.display(),
                            final_path.display(),
                            e
                        );
                    }
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
        const MAX_RETRIES: u32 = 10;
        const RETRY_DELAY_MS: u64 = 50;

        let mut last_error = None;
        for attempt in 0..MAX_RETRIES {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let is_sharing_violation =
                        e.raw_os_error() == Some(32) || e.raw_os_error() == Some(33);

                    if !is_sharing_violation {
                        return Err(e);
                    }

                    if attempt < MAX_RETRIES - 1 {
                        tracing::trace!(
                            "Rename attempt {} failed (file locked), retrying in {}ms",
                            attempt + 1,
                            RETRY_DELAY_MS
                        );
                        std::thread::sleep(std::time::Duration::from_millis(RETRY_DELAY_MS));
                    }
                    last_error = Some(e);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| std::io::Error::other("rename failed after retries")))
    }

    #[cfg(not(target_os = "windows"))]
    fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    fn collect_orphaned_segments(&mut self) {
        let completed_indices: std::collections::HashSet<u32> =
            self.completed_segments.iter().map(|s| s.index).collect();

        let Ok(entries) = std::fs::read_dir(&self.base_path) else {
            return;
        };

        let mut orphaned: Vec<(u32, PathBuf)> = Vec::new();

        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.starts_with("segment_")
                && name.ends_with(".m4s")
                && !name.contains(".tmp")
                && let Some(index_str) = name
                    .strip_prefix("segment_")
                    .and_then(|s| s.strip_suffix(".m4s"))
                && let Ok(index) = index_str.parse::<u32>()
                && !completed_indices.contains(&index)
            {
                orphaned.push((index, path));
            }
        }

        orphaned.sort_by_key(|(idx, _)| *idx);

        let collected_before = self.completed_segments.len();
        for (index, segment_path) in orphaned {
            let metadata = match read_fragment_metadata(&segment_path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    tracing::warn!(index, %error, "Cannot finalize invalid segment media");
                    continue;
                }
            };
            sync_file(&segment_path);
            self.record_completed_segment(VideoSegmentInfo {
                path: segment_path.clone(),
                index,
                duration: metadata.duration,
                file_size: Some(metadata.file_size),
            });
            self.notify_segment(SegmentCompletedEvent {
                path: segment_path,
                index,
                duration: metadata.duration.as_secs_f64(),
                file_size: metadata.file_size,
                is_init: false,
                media_type: SegmentMediaType::Video,
            });
        }

        if self.completed_segments.len() != collected_before {
            sync_dir(&self.base_path);
        }
        self.completed_segments.sort_by_key(|s| s.index);
    }

    fn finalize_manifest(&self, encoder_tail_lost: bool) -> std::io::Result<()> {
        let total_duration: Duration = self.completed_segments.iter().map(|s| s.duration).sum();

        let manifest = Manifest {
            version: MANIFEST_VERSION,
            manifest_type: "m4s_segments",
            init_segment: Some(INIT_SEGMENT_NAME.to_string()),
            codec_info: Some(self.codec_info.clone()),
            segments: self
                .completed_segments
                .iter()
                .map(|s| SegmentEntry {
                    path: s
                        .path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                    index: s.index,
                    duration: s.duration.as_secs_f64(),
                    is_complete: true,
                    file_size: s.file_size,
                })
                .collect(),
            total_duration: Some(total_duration.as_secs_f64()),
            is_complete: true,
            encoder_tail_lost,
        };

        let manifest_path = self.base_path.join("manifest.json");
        atomic_write_json(&manifest_path, &manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_media_info::VideoInfo;
    use std::sync::mpsc;

    fn test_video_info() -> VideoInfo {
        VideoInfo {
            pixel_format: cap_media_info::Pixel::NV12,
            width: 320,
            height: 240,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        }
    }

    fn create_test_frame(width: u32, height: u32) -> ffmpeg::frame::Video {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
        for plane_idx in 0..frame.planes() {
            let data = frame.data_mut(plane_idx);
            for byte in data.iter_mut() {
                *byte = 128;
            }
        }
        frame
    }

    #[test]
    fn video_manifest_and_events_match_muxer_playlist() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        let mut snapshots = Vec::new();
        for i in 0..200 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_320),
                )
                .unwrap();
            for event in rx.try_iter().filter(|event| !event.is_init) {
                assert_eq!(event.path.extension().unwrap(), "m4s");
                let bytes = std::fs::read(&event.path).unwrap();
                snapshots.push((event, bytes));
            }
        }
        encoder
            .finish_with_timestamp(Duration::from_secs(9))
            .unwrap();
        for event in rx.try_iter().filter(|event| !event.is_init) {
            let bytes = std::fs::read(&event.path).unwrap();
            snapshots.push((event, bytes));
        }

        let playlist = std::fs::read_to_string(base_path.join("media_0.m3u8")).unwrap();
        let durations: Vec<f64> = playlist
            .lines()
            .filter_map(|line| line.strip_prefix("#EXTINF:"))
            .map(|line| line.trim_end_matches(',').parse().unwrap())
            .collect();
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        let segments = manifest["segments"].as_array().unwrap();
        assert!(durations.len() >= 2);
        assert_eq!(snapshots.len(), durations.len());
        assert_eq!(segments.len(), durations.len());
        for ((event, bytes), (segment, duration)) in
            snapshots.iter().zip(segments.iter().zip(&durations))
        {
            assert_eq!(*bytes, std::fs::read(&event.path).unwrap());
            assert_eq!(event.file_size, bytes.len() as u64);
            assert_eq!(event.index, segment["index"].as_u64().unwrap() as u32);
            assert!((event.duration - duration).abs() <= 1e-6);
            assert!((segment["duration"].as_f64().unwrap() - duration).abs() <= 1e-6);
        }
        assert!(
            (manifest["total_duration"].as_f64().unwrap() - durations.iter().sum::<f64>()).abs()
                <= 1e-5
        );
    }

    fn record_segments(base_path: &Path, write_behind: bool) -> Vec<(u32, bool, u64)> {
        let mut encoder = if write_behind {
            SegmentedVideoEncoder::init_write_behind(
                base_path.to_path_buf(),
                test_video_info(),
                SegmentedVideoEncoderConfig::default(),
                false,
            )
        } else {
            SegmentedVideoEncoder::init(
                base_path.to_path_buf(),
                test_video_info(),
                SegmentedVideoEncoderConfig::default(),
            )
        }
        .unwrap();
        assert_eq!(encoder.mux.is_write_behind(), write_behind);
        let (tx, rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        for i in 0..200 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_320),
                )
                .unwrap();
        }
        encoder
            .finish_with_timestamp(Duration::from_secs(7))
            .unwrap();
        drop(encoder);
        rx.try_iter()
            .map(|event| {
                assert_eq!(
                    event.file_size,
                    std::fs::metadata(&event.path).unwrap().len()
                );
                (event.index, event.is_init, (event.duration * 1e6) as u64)
            })
            .collect()
    }

    type SegmentEventSummary = (String, u32, u64, u64, bool);

    struct RecordedOutput {
        files: std::collections::BTreeMap<String, Vec<u8>>,
        events: Vec<SegmentEventSummary>,
        completed: Vec<(u32, Duration, Option<u64>)>,
        current_index: u32,
    }

    fn bookkeeping_test_config(camera: bool) -> SegmentedVideoEncoderConfig {
        if camera {
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(3),
                ..Default::default()
            }
        } else {
            SegmentedVideoEncoderConfig::default()
        }
    }

    fn libx264_encoder(
        base_path: &Path,
        timed_fragments: bool,
        background: bool,
        camera: bool,
    ) -> (SegmentedVideoEncoder, mpsc::Receiver<SegmentCompletedEvent>) {
        let mut encoder = SegmentedVideoEncoder::init_with_options(
            base_path.to_path_buf(),
            test_video_info(),
            bookkeeping_test_config(camera),
            timed_fragments,
            false,
            Some(&["libx264"]),
        )
        .unwrap();
        if background {
            encoder.offload_segment_bookkeeping().unwrap();
        }
        let is_background = encoder
            .mux
            .with_target_ref(|mux| matches!(mux.bookkeeping, Bookkeeping::Background(_)));
        assert_eq!(is_background, background);
        let (tx, rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        (encoder, rx)
    }

    fn event_summary(event: &SegmentCompletedEvent) -> SegmentEventSummary {
        (
            event
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            event.index,
            event.duration.to_bits(),
            event.file_size,
            event.is_init,
        )
    }

    fn mask_wall_clock(text: &str) -> String {
        let mut masked = text.to_string();
        for attribute in ["availabilityStartTime=\"", "publishTime=\""] {
            let mut from = 0;
            while let Some(start) = masked[from..].find(attribute) {
                let value = from + start + attribute.len();
                let end = value + masked[value..].find('"').unwrap();
                masked.replace_range(value..end, "");
                from = value;
            }
        }
        masked
            .lines()
            .map(|line| {
                if line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
                    "#EXT-X-PROGRAM-DATE-TIME:"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn output_files(base_path: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(base_path)
            .unwrap()
            .flatten()
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let bytes = std::fs::read(entry.path()).unwrap();
                let bytes = if name.ends_with(".mpd") || name.ends_with(".m3u8") {
                    mask_wall_clock(&String::from_utf8(bytes).unwrap()).into_bytes()
                } else {
                    bytes
                };
                (name, bytes)
            })
            .collect()
    }

    fn finish_recording(
        mut encoder: SegmentedVideoEncoder,
        rx: mpsc::Receiver<SegmentCompletedEvent>,
        base_path: &Path,
    ) -> RecordedOutput {
        encoder.finish().unwrap();
        let completed = encoder
            .completed_segments()
            .iter()
            .map(|segment| (segment.index, segment.duration, segment.file_size))
            .collect();
        let current_index = encoder.current_index();
        drop(encoder);
        RecordedOutput {
            files: output_files(base_path),
            events: rx.try_iter().map(|event| event_summary(&event)).collect(),
            completed,
            current_index,
        }
    }

    const RECORDED_FRAMES: u64 = 600;

    fn queue_test_frames(encoder: &mut SegmentedVideoEncoder, frames: std::ops::Range<u64>) {
        for i in frames {
            let _ = encoder.queue_frame(
                create_test_frame(320, 240),
                Duration::from_micros(i * 33_333),
            );
        }
    }

    fn record_libx264(
        base_path: &Path,
        timed_fragments: bool,
        background: bool,
        codec_failure_after: Option<usize>,
        camera: bool,
    ) -> RecordedOutput {
        let (mut encoder, rx) = libx264_encoder(base_path, timed_fragments, background, camera);
        if let Some(healthy_frames) = codec_failure_after {
            encoder.force_runtime_fallback(true);
            encoder.encoder.inject_codec_failure_after(
                healthy_frames,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
        }
        queue_test_frames(&mut encoder, 0..RECORDED_FRAMES);
        finish_recording(encoder, rx, base_path)
    }

    fn assert_same_output(expected: &RecordedOutput, actual: &RecordedOutput) {
        assert_eq!(
            expected.files.keys().collect::<Vec<_>>(),
            actual.files.keys().collect::<Vec<_>>()
        );
        for (name, bytes) in &expected.files {
            match (
                std::str::from_utf8(bytes),
                std::str::from_utf8(&actual.files[name]),
            ) {
                (Ok(expected_text), Ok(actual_text)) if !name.ends_with(".m4s") => {
                    assert_eq!(expected_text, actual_text, "{name} differs")
                }
                _ => assert!(actual.files[name] == *bytes, "{name} differs"),
            }
        }
        assert_eq!(expected.events, actual.events);
        assert_eq!(expected.completed, actual.completed);
        assert_eq!(expected.current_index, actual.current_index);
    }

    fn background_shared(encoder: &SegmentedVideoEncoder) -> Arc<BookkeepingShared> {
        encoder.mux.with_target_ref(|mux| match &mux.bookkeeping {
            Bookkeeping::Background(background) => background.shared.clone(),
            Bookkeeping::Inline(_) => panic!("segment bookkeeping is inline"),
        })
    }

    fn while_stalled<R: Send + 'static>(work: impl FnOnce() -> R + Send + 'static) -> R {
        let (done_tx, done_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(work());
        });
        done_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("the encoder waited for stalled segment bookkeeping")
    }

    fn m4s_names(base_path: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(base_path)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".m4s"))
            .collect();
        names.sort();
        names
    }

    fn background_bookkeeping_writes_the_same_bytes_and_events_as_inline_for(camera: bool) {
        ffmpeg::init().unwrap();
        for (timed_fragments, codec_failure_after) in
            [(false, None), (true, None), (true, Some(50))]
        {
            let temp = tempfile::tempdir().unwrap();
            let run = |name: &str, background: bool| {
                let path = temp.path().join(name);
                record_libx264(
                    &path,
                    timed_fragments,
                    background,
                    codec_failure_after,
                    camera,
                )
            };
            let inline = run("inline", false);
            let inline_again = run("inline-again", false);
            let background = run("background", true);

            assert!(
                inline.events.iter().filter(|event| !event.4).count() >= 3,
                "timed {timed_fragments} failure {codec_failure_after:?}: {:?} {:?}",
                inline.events,
                inline.files.keys().collect::<Vec<_>>()
            );
            assert!(inline.files.contains_key(INIT_SEGMENT_NAME));
            assert!(inline.files.contains_key("media_0.m3u8"));
            assert_same_output(&inline, &inline_again);
            assert_same_output(&inline, &background);
        }
    }

    fn queue_frame_keeps_returning_while_bookkeeping_is_stalled_for(camera: bool) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let expected = record_libx264(&temp.path().join("inline"), true, false, None, camera);

        let base_path = temp.path().join("stalled");
        let (mut encoder, rx) = libx264_encoder(&base_path, true, true, camera);
        let initial_manifest = std::fs::read(base_path.join("manifest.json")).unwrap();
        let shared = background_shared(&encoder);
        let stalled = lock(&shared.ledger);
        let encoder = while_stalled(move || {
            queue_test_frames(&mut encoder, 0..RECORDED_FRAMES);
            encoder
        });
        assert!(m4s_names(&base_path).len() >= 3);
        assert_eq!(
            std::fs::read(base_path.join("manifest.json")).unwrap(),
            initial_manifest
        );
        let early: Vec<_> = rx.try_iter().map(|event| event_summary(&event)).collect();
        assert!(early.iter().all(|event| event.4));
        drop(stalled);

        let mut actual = finish_recording(encoder, rx, &base_path);
        actual.events.splice(0..0, early);
        assert_same_output(&expected, &actual);
    }

    fn finish_waits_for_bookkeeping_in_flight_for(camera: bool) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let expected = record_libx264(&temp.path().join("inline"), true, false, None, camera);

        let base_path = temp.path().join("stalled");
        let (mut encoder, rx) = libx264_encoder(&base_path, true, true, camera);
        queue_test_frames(&mut encoder, 0..RECORDED_FRAMES - 1);
        let shared = background_shared(&encoder);
        let stalled = lock(&shared.ledger);
        queue_test_frames(&mut encoder, RECORDED_FRAMES - 1..RECORDED_FRAMES);
        let (done_tx, done_rx) = mpsc::channel();
        let finishing = std::thread::spawn({
            let base_path = base_path.clone();
            move || {
                let actual = finish_recording(encoder, rx, &base_path);
                let _ = done_tx.send(());
                actual
            }
        });
        assert!(done_rx.recv_timeout(Duration::from_millis(500)).is_err());
        assert_eq!(read_manifest(&base_path)["is_complete"], false);
        drop(stalled);
        done_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("finish completes once the bookkeeping is released");
        let actual = finishing.join().unwrap();

        assert_eq!(read_manifest(&base_path)["is_complete"], true);
        assert_same_output(&expected, &actual);
    }

    fn bookkeeping_that_never_returns_leaves_a_recoverable_recording_for(camera: bool) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let (mut encoder, rx) = libx264_encoder(&base_path, true, true, camera);
        let initial_manifest = std::fs::read(base_path.join("manifest.json")).unwrap();
        let shared = background_shared(&encoder);
        let stalled = lock(&shared.ledger);
        while_stalled(move || {
            queue_test_frames(&mut encoder, 0..RECORDED_FRAMES);
            drop(encoder);
        });
        drop(stalled);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&shared) > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Arc::strong_count(&shared), 1);
        assert!(rx.try_iter().all(|event| event.is_init));
        assert_eq!(
            std::fs::read(base_path.join("manifest.json")).unwrap(),
            initial_manifest
        );
        let segments = m4s_names(&base_path);
        assert!(segments.len() >= 3);
        for name in &segments {
            read_fragment_metadata(&base_path.join(name)).unwrap();
        }
        assert!(base_path.join(INIT_SEGMENT_NAME).is_file());
    }

    fn finish_within_gives_up_on_stalled_bookkeeping_and_leaves_a_recoverable_recording_for(
        camera: bool,
    ) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let (mut encoder, rx) = libx264_encoder(&base_path, true, true, camera);
        let initial_manifest = std::fs::read(base_path.join("manifest.json")).unwrap();
        let shared = background_shared(&encoder);
        let stalled = lock(&shared.ledger);
        let result = while_stalled(move || {
            queue_test_frames(&mut encoder, 0..RECORDED_FRAMES);
            let result = encoder.finish_within(Duration::from_millis(200));
            drop(encoder);
            result
        });
        let error = result.expect_err("finishing gives up while bookkeeping is stalled");
        assert!(matches!(
            &error,
            FinishError::Io(io) if super::super::write_behind::StorageStalled::is_in(io)
        ));
        assert!(base_path.join("dash_manifest.mpd").is_file());
        drop(stalled);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while Arc::strong_count(&shared) > 1 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(Arc::strong_count(&shared), 1);
        assert!(rx.try_iter().all(|event| event.is_init));
        assert_eq!(
            std::fs::read(base_path.join("manifest.json")).unwrap(),
            initial_manifest
        );
        let segments = m4s_names(&base_path);
        assert!(segments.len() >= 4);
        for name in &segments {
            read_fragment_metadata(&base_path.join(name)).unwrap();
        }
    }

    fn finish_within_waits_for_bookkeeping_that_returns_in_time_for(camera: bool) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let expected = record_libx264(&temp.path().join("inline"), true, false, None, camera);

        let base_path = temp.path().join("limited");
        let (mut encoder, rx) = libx264_encoder(&base_path, true, true, camera);
        queue_test_frames(&mut encoder, 0..RECORDED_FRAMES);
        encoder.finish_within(Duration::from_secs(30)).unwrap();
        let completed = encoder
            .completed_segments()
            .iter()
            .map(|segment| (segment.index, segment.duration, segment.file_size))
            .collect();
        let current_index = encoder.current_index();
        drop(encoder);
        let actual = RecordedOutput {
            files: output_files(&base_path),
            events: rx.try_iter().map(|event| event_summary(&event)).collect(),
            completed,
            current_index,
        };
        assert_same_output(&expected, &actual);
    }

    #[test]
    fn background_bookkeeping_writes_the_same_bytes_and_events_as_inline() {
        background_bookkeeping_writes_the_same_bytes_and_events_as_inline_for(false);
    }

    #[test]
    fn camera_background_bookkeeping_writes_the_same_bytes_and_events_as_inline() {
        background_bookkeeping_writes_the_same_bytes_and_events_as_inline_for(true);
    }

    #[test]
    fn queue_frame_keeps_returning_while_bookkeeping_is_stalled() {
        queue_frame_keeps_returning_while_bookkeeping_is_stalled_for(false);
    }

    #[test]
    fn camera_queue_frame_keeps_returning_while_bookkeeping_is_stalled() {
        queue_frame_keeps_returning_while_bookkeeping_is_stalled_for(true);
    }

    #[test]
    fn finish_waits_for_bookkeeping_in_flight() {
        finish_waits_for_bookkeeping_in_flight_for(false);
    }

    #[test]
    fn camera_finish_waits_for_bookkeeping_in_flight() {
        finish_waits_for_bookkeeping_in_flight_for(true);
    }

    #[test]
    fn bookkeeping_that_never_returns_leaves_a_recoverable_recording() {
        bookkeeping_that_never_returns_leaves_a_recoverable_recording_for(false);
    }

    #[test]
    fn camera_bookkeeping_that_never_returns_leaves_a_recoverable_recording() {
        bookkeeping_that_never_returns_leaves_a_recoverable_recording_for(true);
    }

    #[test]
    fn finish_within_gives_up_on_stalled_bookkeeping_and_leaves_a_recoverable_recording() {
        finish_within_gives_up_on_stalled_bookkeeping_and_leaves_a_recoverable_recording_for(false);
    }

    #[test]
    fn camera_finish_within_gives_up_on_stalled_bookkeeping_and_leaves_a_recoverable_recording() {
        finish_within_gives_up_on_stalled_bookkeeping_and_leaves_a_recoverable_recording_for(true);
    }

    #[test]
    fn finish_within_waits_for_bookkeeping_that_returns_in_time() {
        finish_within_waits_for_bookkeeping_that_returns_in_time_for(false);
    }

    #[test]
    fn camera_finish_within_waits_for_bookkeeping_that_returns_in_time() {
        finish_within_waits_for_bookkeeping_that_returns_in_time_for(true);
    }

    #[test]
    fn cancelled_manifest_write_publishes_nothing() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("manifest.json");
        std::fs::write(&path, b"previous").unwrap();

        atomic_write_json_unless(&path, &serde_json::json!({ "next": true }), || true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"previous");
        assert!(!temp.path().join("manifest.json.tmp").exists());

        atomic_write_json_unless(&path, &serde_json::json!({ "next": true }), || false).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["next"], true);
    }

    #[test]
    fn idle_background_bookkeeping_joins_on_drop() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (encoder, _rx) = libx264_encoder(temp.path(), true, true, false);
        let shared = background_shared(&encoder);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while {
            let requests = lock(&shared.requests);
            requests.busy || requests.pending
        } && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(encoder);
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    fn published_index(base_path: &Path) -> (Vec<String>, String, serde_json::Value) {
        let mut names: Vec<String> = std::fs::read_dir(base_path)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mpd = std::fs::read_to_string(base_path.join("dash_manifest.mpd")).unwrap();
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        for segment in manifest["segments"].as_array_mut().unwrap() {
            segment.as_object_mut().unwrap().remove("file_size");
        }
        (names, mpd, manifest)
    }

    #[cfg(windows)]
    #[test]
    fn storage_call_marker_is_lowered_once_every_write_returned() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        for offloaded in [false, true] {
            let base_path = temp.path().join(format!("offloaded-{offloaded}"));
            let mut encoder = SegmentedVideoEncoder::init_libx264(
                base_path,
                test_video_info(),
                SegmentedVideoEncoderConfig::default(),
            )
            .unwrap();
            if offloaded {
                encoder.offload_segment_bookkeeping().unwrap();
            }
            let call = encoder.watch_storage_calls();
            assert!(!call.in_progress());
            for i in 0..120u64 {
                encoder
                    .queue_frame(
                        create_test_frame(320, 240),
                        Duration::from_micros(i * 33_333),
                    )
                    .unwrap();
                assert!(!call.in_progress());
            }
            assert!(encoder.packets_written() > 0);
            encoder
                .finish_with_timestamp(Duration::from_secs(4))
                .unwrap();
            assert!(!call.in_progress());
        }
    }

    #[test]
    fn instant_writer_notifies_only_on_actual_finalizer_failure() {
        ffmpeg::init().unwrap();
        for (fail, late) in [(true, false), (true, true), (false, true), (false, false)] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = SegmentedVideoEncoder::init_with_options(
                temp.path().to_path_buf(),
                test_video_info(),
                bookkeeping_test_config(false),
                false,
                true,
                Some(&["libx264"]),
            )
            .unwrap();
            let (tx, rx) = mpsc::channel();
            encoder.on_incomplete_video(move || tx.send(()).unwrap());
            queue_test_frames(&mut encoder, 0..21);
            encoder.mux.drain();
            encoder.offload_segment_bookkeeping().unwrap();
            let shared = background_shared(&encoder);
            let stalled = late.then(|| lock(&shared.ledger));
            if fail {
                let path = temp.path().join("manifest.json");
                std::fs::rename(&path, temp.path().join("original.json")).unwrap();
                std::fs::create_dir(path).unwrap();
            }
            let (result, pending) = encoder.finish_with_pending(Duration::from_secs(1), || {});
            assert_eq!(pending.is_some(), late);
            let result = if let Some(pending) = pending {
                assert!(
                    matches!(result, Err(FinishError::Io(error)) if super::super::write_behind::StorageStalled::is_in(&error))
                );
                assert!(rx.try_recv().is_err());
                drop(stalled);
                pending.wait_until(Instant::now() + Duration::from_secs(10))
            } else {
                result
            };
            assert_eq!(result.is_err(), fail);
            drop(encoder);
            assert_eq!(rx.try_iter().count(), usize::from(fail));
            assert!(temp.path().join("segment_001.m4s").is_file());
        }
    }

    #[test]
    fn instant_writer_inline_failure_is_sticky_through_finalization() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            temp.path().to_path_buf(),
            test_video_info(),
            bookkeeping_test_config(false),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        encoder.on_incomplete_video(move || tx.send(()).unwrap());
        queue_test_frames(&mut encoder, 0..21);
        let mut packet = ffmpeg::Packet::copy(&[0; 16]);
        packet.set_stream(7);
        packet.set_pts(Some(1024));
        packet.set_dts(Some(1024));
        assert!(encoder.mux.write_packet(packet).is_err());
        rx.try_recv().unwrap();
        assert!(encoder.finish().is_err());
        rx.try_recv().unwrap();
        assert_eq!(encoder.packets_lost(), 1);
        assert_eq!(read_manifest(temp.path())["is_complete"], false);
    }

    #[test]
    fn instant_writer_loss_keeps_recovery_media_without_publishing_success() {
        ffmpeg::init().unwrap();
        for pending in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = SegmentedVideoEncoder::init_with_options(
                temp.path().to_path_buf(),
                test_video_info(),
                bookkeeping_test_config(false),
                false,
                true,
                Some(&["libx264"]),
            )
            .unwrap();
            let (tx, rx) = mpsc::channel();
            encoder.on_incomplete_video(move || tx.send(()).unwrap());
            queue_test_frames(&mut encoder, 0..21);
            let mut packet = ffmpeg::Packet::copy(&[0; 16]);
            packet.set_stream(7);
            packet.set_pts(Some(1024));
            packet.set_dts(Some(1024));
            encoder.mux.write_packet(packet).unwrap();
            encoder.mux.drain();
            rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let Err(FinishError::Io(error)) = (if pending {
                let (result, late) = encoder.finish_with_pending(Duration::from_secs(1), || {
                    panic!("loss cannot qualify for a later save")
                });
                assert!(late.is_none());
                result
            } else {
                encoder.finish_with_timestamp(Duration::from_secs(1))
            }) else {
                panic!("known packet loss passed finalization or lost its cause")
            };
            assert!(
                error
                    .to_string()
                    .contains("Video packets lost during saving (1)")
            );
            assert_eq!(encoder.packets_written(), 21);
            assert_eq!(encoder.packets_lost(), 1);
            rx.try_recv().unwrap();
            let manifest = read_manifest(temp.path());
            assert_eq!(manifest["is_complete"], false);
            assert_eq!(manifest["segments"][0]["is_complete"], true);
            assert!(temp.path().join("segment_001.m4s").is_file());
        }
    }

    enum LateVideoFault {
        None,
        Handover,
        Flush,
        BadPacket,
    }

    fn pending_video_case(fault: LateVideoFault) {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_with_options(
            temp.path().to_path_buf(),
            test_video_info(),
            bookkeeping_test_config(false),
            false,
            true,
            Some(&["libx264"]),
        )
        .unwrap();
        if matches!(fault, LateVideoFault::Flush) {
            encoder.force_runtime_fallback(true);
            encoder.encoder.inject_codec_failure_after(
                90,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
            queue_test_frames(&mut encoder, 0..89);
            encoder.encoder.hold_frames(true);
            queue_test_frames(&mut encoder, 89..90);
        } else {
            queue_test_frames(&mut encoder, 0..21);
        }
        if matches!(fault, LateVideoFault::Handover) {
            encoder.handover_tail_lost = true;
        }
        if matches!(fault, LateVideoFault::BadPacket) {
            let mut packet = ffmpeg::Packet::copy(&[0; 16]);
            packet.set_stream(7);
            packet.set_pts(Some(1024));
            packet.set_dts(Some(1024));
            encoder.mux.write_packet(packet).unwrap();
        }
        encoder.mux.drain();
        encoder.offload_segment_bookkeeping().unwrap();
        let shared = background_shared(&encoder);
        let stalled = lock(&shared.ledger);
        let (notify, claimed) = mpsc::channel();
        let packets = encoder.packets_written_counter();
        let (result, pending) = encoder.finish_with_pending(Duration::from_secs(3), move || {
            notify
                .send((std::thread::current().id(), packets.load(Ordering::Relaxed)))
                .unwrap();
        });
        if matches!(fault, LateVideoFault::None) {
            let (thread, written_at_claim) = claimed.try_recv().unwrap();
            assert_ne!(thread, std::thread::current().id());
            assert_eq!(written_at_claim, 21);
        } else {
            assert!(claimed.try_recv().is_err());
        }
        assert!(matches!(
            result,
            Err(FinishError::Io(io)) if super::super::write_behind::StorageStalled::is_in(&io)
        ));
        assert_eq!(
            encoder.take_flush_failure().is_some(),
            matches!(fault, LateVideoFault::Flush)
        );
        assert_eq!(read_manifest(temp.path())["is_complete"], false);
        drop(stalled);
        let pending = pending.unwrap();
        assert_eq!(pending.media_lost(), !matches!(fault, LateVideoFault::None));
        let result = pending.wait_until(Instant::now() + Duration::from_secs(10));
        if matches!(fault, LateVideoFault::None) {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().to_string().contains("lost media"));
        }
        assert_eq!(read_manifest(temp.path())["is_complete"], true);
        assert_eq!(
            encoder.packets_lost(),
            u64::from(matches!(fault, LateVideoFault::BadPacket))
        );
        assert_eq!(
            decode_every_packet(&recorded_track(temp.path())).frames as u64,
            encoder.packets_written()
        );
        assert_eq!(claimed.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn pending_video_finish_publishes_the_original_tail_once() {
        pending_video_case(LateVideoFault::None);
    }

    #[test]
    fn pending_video_finish_refuses_a_lost_handover_tail() {
        pending_video_case(LateVideoFault::Handover);
    }

    #[test]
    fn pending_video_finish_refuses_a_tolerated_flush_failure() {
        pending_video_case(LateVideoFault::Flush);
    }

    #[test]
    fn pending_video_finish_refuses_an_earlier_packet_write_failure() {
        pending_video_case(LateVideoFault::BadPacket);
    }

    #[test]
    fn timely_video_finish_with_a_lost_tail_cannot_claim_a_longer_stop() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_with_options(
            temp.path().to_path_buf(),
            test_video_info(),
            bookkeeping_test_config(false),
            false,
            true,
            Some(&["libx264"]),
        )
        .unwrap();
        assert!(encoder.mux.is_write_behind());
        queue_test_frames(&mut encoder, 0..21);
        encoder.handover_tail_lost = true;
        let (result, pending) = encoder.finish_with_pending(Duration::from_secs(1), || {
            panic!("a lossy writer must not extend the outer Stop deadline");
        });
        result.unwrap();
        assert!(pending.is_none());
        assert_eq!(read_manifest(temp.path())["encoder_tail_lost"], true);
    }

    #[test]
    fn inline_video_finish_never_claims_a_background_writer() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (mut encoder, _rx) = libx264_encoder(temp.path(), false, false, false);
        queue_test_frames(&mut encoder, 0..21);
        let (result, pending) = encoder.finish_with_pending(Duration::from_secs(1), || {
            panic!("inline muxers have no independent finalizer");
        });
        result.unwrap();
        assert!(pending.is_none());
    }

    #[test]
    fn write_behind_counts_the_packets_the_writer_put_in_the_file() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init_write_behind(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
            false,
        )
        .unwrap();
        assert!(encoder.mux.is_write_behind());
        let counter = encoder.packets_written_counter();
        for i in 0..120u64 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }
        encoder
            .finish_with_timestamp(Duration::from_secs(4))
            .unwrap();
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert!(decoded.frames >= 119);
        assert_eq!(encoder.packets_written(), decoded.frames as u64);
        assert_eq!(
            counter.load(std::sync::atomic::Ordering::Relaxed),
            decoded.frames as u64,
            "a counter taken before recording follows the writer"
        );
        assert_eq!(encoder.packets_lost(), 0);
    }

    #[test]
    fn write_behind_publishes_the_initial_manifest_from_the_writer_thread() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let encoder = SegmentedVideoEncoder::init_write_behind(
            temp.path().to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
            false,
        )
        .unwrap();
        let manifest_path = temp.path().join("manifest.json");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !manifest_path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["is_complete"], false);
        assert_eq!(manifest["segments"][0]["index"], 1);
        drop(encoder);
    }

    #[test]
    fn write_behind_segment_callback_does_not_wait_for_stalled_storage() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_write_behind(
            temp.path().to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
            false,
        )
        .unwrap();
        encoder.mux.drain();
        let stall = encoder.mux.stall_storage_for(Duration::from_millis(800));
        let started = std::time::Instant::now();
        let (tx, _rx) = mpsc::channel();
        encoder.set_segment_callback(tx);
        encoder
            .queue_frame(create_test_frame(320, 240), Duration::ZERO)
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(400));
        stall.join().unwrap();
    }

    #[test]
    fn write_behind_publishes_the_same_segments_as_inline_muxing() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let inline = temp.path().join("inline");
        let behind = temp.path().join("behind");

        let inline_events = record_segments(&inline, false);
        let behind_events = record_segments(&behind, true);

        // VideoToolbox payload sizes are not reproducible across sessions, so
        // the published timeline is compared rather than media bytes.
        assert!(inline_events.len() >= 3);
        assert_eq!(inline_events, behind_events);
        assert_eq!(published_index(&inline), published_index(&behind));
    }

    #[test]
    fn failed_dash_manifest_publication_retains_video_without_claiming_completion() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let base_path = directory.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        for i in 0..600 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_secs_f64(f64::from(i) / 30.0),
                )
                .unwrap();
            if !encoder.completed_segments().is_empty() {
                break;
            }
        }
        let retained_segments: Vec<_> = encoder
            .completed_segments()
            .iter()
            .map(|segment| (segment.path.clone(), std::fs::read(&segment.path).unwrap()))
            .collect();
        assert!(
            !retained_segments.is_empty(),
            "Video encoder did not publish a complete segment within 600 frames"
        );
        let manifest_path = base_path.join("dash_manifest.mpd");
        if manifest_path.exists() {
            std::fs::remove_file(&manifest_path).unwrap();
        }
        std::fs::create_dir(&manifest_path).unwrap();

        assert!(encoder.finish().is_err());

        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["is_complete"], false);
        assert!(!encoder.completed_segments().is_empty());
        assert!(encoder.init_segment_path().is_file());
        for (path, bytes) in retained_segments {
            assert_eq!(std::fs::read(path).unwrap(), bytes);
        }
    }

    #[test]
    fn segment_callback_fires_for_init_segment() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let (tx, _rx) = mpsc::channel::<SegmentCompletedEvent>();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path,
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();
        encoder.set_segment_callback(tx);

        let frame = create_test_frame(320, 240);
        encoder
            .queue_frame(frame, Duration::from_millis(0))
            .unwrap();

        let init_exists = encoder.init_segment_path().exists();
        assert!(init_exists, "init.mp4 should exist after first frame");
    }

    #[test]
    fn segment_callback_fires_on_boundary() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let (tx, rx) = mpsc::channel::<SegmentCompletedEvent>();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(100),
                ..Default::default()
            },
        )
        .unwrap();
        encoder.set_segment_callback(tx);

        for i in 0..30 {
            let frame = create_test_frame(320, 240);
            let ts = Duration::from_millis(i * 33);
            encoder.queue_frame(frame, ts).unwrap();
        }

        encoder.finish().unwrap();

        let events: Vec<SegmentCompletedEvent> = rx.try_iter().collect();

        let non_init_events: Vec<&SegmentCompletedEvent> =
            events.iter().filter(|e| !e.is_init).collect();
        assert!(
            !non_init_events.is_empty(),
            "should have at least one segment boundary event"
        );

        for event in &non_init_events {
            assert_eq!(event.media_type, SegmentMediaType::Video);
            assert!(!event.is_init);
            assert!(event.duration > 0.0);
        }

        let all_video = events
            .iter()
            .all(|e| e.media_type == SegmentMediaType::Video);
        assert!(all_video, "all events should be video type");
    }

    #[test]
    fn encoded_pts_preserve_capture_timestamps_across_gaps() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(500),
                ..Default::default()
            },
        )
        .unwrap();

        // Three frames at ~30fps, a 1.9s capture gap (static screen /
        // stream restart), then three more frames. The encoded pts must
        // reflect the gap instead of collapsing to a frame-counter grid,
        // otherwise every dropped frame desyncs video from audio.
        let timestamps_ms: [u64; 6] = [0, 33, 66, 2000, 2033, 2066];
        for ts_ms in timestamps_ms {
            let frame = create_test_frame(320, 240);
            encoder
                .queue_frame(frame, Duration::from_millis(ts_ms))
                .unwrap();
        }

        encoder.finish().unwrap();

        // fMP4 segments concatenated after the init segment form a valid mp4.
        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(&base_path)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();
        assert!(
            !segment_paths.is_empty(),
            "encoder should have produced media segments"
        );

        let concat_path = base_path.join("concat_test.mp4");
        let mut concatenated = std::fs::read(base_path.join(INIT_SEGMENT_NAME)).unwrap();
        for segment in &segment_paths {
            concatenated.extend(std::fs::read(segment).unwrap());
        }
        std::fs::write(&concat_path, concatenated).unwrap();

        let mut input = format::input(&concat_path).unwrap();
        let stream_index = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .unwrap()
            .index();
        let time_base = input.stream(stream_index).unwrap().time_base();
        let tb = time_base.numerator() as f64 / time_base.denominator() as f64;

        let mut pts_secs: Vec<f64> = input
            .packets()
            .filter_map(|(stream, packet)| {
                (stream.index() == stream_index)
                    .then_some(packet.pts())
                    .flatten()
            })
            .map(|pts| pts as f64 * tb)
            .collect();
        pts_secs.sort_by(|a, b| a.partial_cmp(b).unwrap());

        assert_eq!(pts_secs.len(), timestamps_ms.len());

        for (pts, expected_ms) in pts_secs.iter().zip(timestamps_ms) {
            let expected = expected_ms as f64 / 1000.0;
            assert!(
                (pts - expected).abs() < 0.005,
                "encoded pts {pts:.3}s should match capture timestamp {expected:.3}s \
                 (all pts: {pts_secs:?})"
            );
        }
    }

    // A capture gap whose post-gap frame lands on a segment cut: the dash
    // muxer anchors each fragment at the accumulated duration of the previous
    // one, and the last sample of a fragment takes its packet duration
    // verbatim. Without real packet durations the first post-gap frame is
    // pulled back onto the pre-gap timeline (one frame period after the last
    // pre-gap frame) and its content plays DURING the gap — a multi-second
    // desync for that frame and a collapsed hold for the viewer.
    #[test]
    fn gap_crossing_segment_cut_preserves_post_gap_pts() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(500),
                ..Default::default()
            },
        )
        .unwrap();

        // ~30fps up to 0.4s, a 2.6s gap, then more frames. The post-gap
        // frame is forced to a keyframe so the dash muxer cuts the segment
        // exactly at the gap — the shape that loses the gap.
        let pre_gap_ms: Vec<u64> = (0..12).map(|i| i * 33).collect();
        let post_gap_ms: Vec<u64> = (0..12).map(|i| 3000 + i * 33).collect();
        for &ts_ms in &pre_gap_ms {
            let frame = create_test_frame(320, 240);
            encoder
                .queue_frame(frame, Duration::from_millis(ts_ms))
                .unwrap();
        }
        for (i, &ts_ms) in post_gap_ms.iter().enumerate() {
            let mut frame = create_test_frame(320, 240);
            if i == 0 {
                frame.set_kind(ffmpeg::picture::Type::I);
            }
            encoder
                .queue_frame(frame, Duration::from_millis(ts_ms))
                .unwrap();
        }

        encoder.finish().unwrap();

        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(&base_path)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();

        let concat_path = base_path.join("concat_test.mp4");
        let mut concatenated = std::fs::read(base_path.join(INIT_SEGMENT_NAME)).unwrap();
        for segment in &segment_paths {
            concatenated.extend(std::fs::read(segment).unwrap());
        }
        std::fs::write(&concat_path, concatenated).unwrap();

        let mut input = format::input(&concat_path).unwrap();
        let stream_index = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .unwrap()
            .index();
        let time_base = input.stream(stream_index).unwrap().time_base();
        let tb = time_base.numerator() as f64 / time_base.denominator() as f64;

        let mut pts_secs: Vec<f64> = input
            .packets()
            .filter_map(|(stream, packet)| {
                (stream.index() == stream_index)
                    .then_some(packet.pts())
                    .flatten()
            })
            .map(|pts| pts as f64 * tb)
            .collect();
        pts_secs.sort_by(|a, b| a.partial_cmp(b).unwrap());

        assert_eq!(pts_secs.len(), pre_gap_ms.len() + post_gap_ms.len());

        let expected: Vec<f64> = pre_gap_ms
            .iter()
            .chain(post_gap_ms.iter())
            .map(|&ms| ms as f64 / 1000.0)
            .collect();
        for (pts, expected) in pts_secs.iter().zip(&expected) {
            assert!(
                (pts - expected).abs() < 0.04,
                "encoded pts {pts:.3}s should match capture timestamp {expected:.3}s \
                 (all pts: {pts_secs:?})"
            );
        }
    }

    #[test]
    fn manifest_updated_on_segment_boundary() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(100),
                ..Default::default()
            },
        )
        .unwrap();

        for i in 0..15 {
            let frame = create_test_frame(320, 240);
            let ts = Duration::from_millis(i * 33);
            encoder.queue_frame(frame, ts).unwrap();
        }

        let manifest_path = base_path.join("manifest.json");
        assert!(manifest_path.exists(), "manifest.json should exist");

        let manifest_content = std::fs::read_to_string(&manifest_path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&manifest_content).unwrap();

        assert_eq!(manifest["version"], 5);
        assert_eq!(manifest["type"], "m4s_segments");
        assert!(manifest["init_segment"].is_string());
        assert!(!manifest["is_complete"].as_bool().unwrap());

        encoder.finish().unwrap();

        let final_content = std::fs::read_to_string(&manifest_path).unwrap();
        let final_manifest: serde_json::Value = serde_json::from_str(&final_content).unwrap();
        assert!(final_manifest["is_complete"].as_bool().unwrap());
    }

    #[test]
    fn init_segment_is_valid_after_creation() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path,
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();

        // The encoder holds one packet to stamp real durations (and hardware
        // encoders add their own delay), so the init segment lands once
        // enough frames have pushed the first packet through.
        for i in 0..10u64 {
            let frame = create_test_frame(320, 240);
            encoder
                .queue_frame(frame, Duration::from_millis(i * 33))
                .unwrap();
        }

        assert!(encoder.validate_init_segment().is_ok());
    }

    #[test]
    fn segment_events_contain_correct_indices() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let (tx, rx) = mpsc::channel::<SegmentCompletedEvent>();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(50),
                ..Default::default()
            },
        )
        .unwrap();
        encoder.set_segment_callback(tx);

        for i in 0..60 {
            let frame = create_test_frame(320, 240);
            let ts = Duration::from_millis(i * 33);
            encoder.queue_frame(frame, ts).unwrap();
        }

        encoder.finish().unwrap();

        let events: Vec<SegmentCompletedEvent> = rx.try_iter().collect();
        let boundary_events: Vec<&SegmentCompletedEvent> =
            events.iter().filter(|e| !e.is_init).collect();

        if boundary_events.len() >= 2 {
            for i in 1..boundary_events.len() {
                assert!(
                    boundary_events[i].index > boundary_events[i - 1].index,
                    "segment indices should be strictly increasing"
                );
            }
        }
    }

    #[test]
    fn jittery_capture_timestamps_still_produce_decodable_segments() {
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(250),
                ..Default::default()
            },
        )
        .unwrap();

        for i in 0_u64..120 {
            let frame = create_test_frame(320, 240);
            let base_ms = i * 33;
            let timestamp_ms = if i > 0 && i % 17 == 0 {
                base_ms.saturating_sub(90)
            } else if i > 0 && i % 29 == 0 {
                base_ms.saturating_sub(33)
            } else {
                base_ms
            };
            encoder
                .queue_frame(frame, Duration::from_millis(timestamp_ms))
                .unwrap();
        }

        encoder.finish().unwrap();

        let manifest_path = base_path.join("manifest.json");
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        assert!(manifest["is_complete"].as_bool().unwrap());

        let segment_paths: Vec<PathBuf> = manifest["segments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|segment| segment["is_complete"].as_bool().unwrap_or(false))
            .filter_map(|segment| {
                let duration = segment["duration"].as_f64()?;
                assert!(
                    duration > 0.0,
                    "completed segment duration must be positive"
                );
                let path = base_path.join(segment["path"].as_str()?);
                path.exists().then_some(path)
            })
            .collect();
        assert!(!segment_paths.is_empty());

        let output_path = temp.path().join("jittery-output.mp4");
        crate::remux::concatenate_m4s_segments_with_init(
            &base_path.join(INIT_SEGMENT_NAME),
            &segment_paths,
            &output_path,
        )
        .unwrap();

        assert!(crate::remux::probe_video_can_decode(&output_path).unwrap_or(false));
    }

    #[test]
    fn stall_recovery_burst_with_same_microsecond_timestamps_survives() {
        // Replays the 0.5.8 field-failure timeline shape end to end: normal
        // cadence with nanosecond-fraction timestamps, a multi-second system
        // stall, then a recovery burst of backlogged frames landing hundreds
        // of nanoseconds apart (same microsecond, same 90kHz tick), plus an
        // exact duplicate and a backwards blip. The instant-mode encoder must
        // accept every frame, keep encoded PTS strictly monotonic, and the
        // production remux + decode of the segments must succeed.
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_millis(500),
                ..Default::default()
            },
        )
        .unwrap();

        let frame_ns = 33_333_333u64;
        let mut timestamps: Vec<Duration> = Vec::new();
        for i in 0..60u64 {
            timestamps.push(Duration::from_nanos(i * frame_ns + 400));
        }
        let stall_end = 60 * frame_ns + 2_000_000_000;
        for i in 0..12u64 {
            timestamps.push(Duration::from_nanos(stall_end + i * 300));
        }
        timestamps.push(Duration::from_nanos(stall_end + 11 * 300));
        timestamps.push(Duration::from_nanos(stall_end.saturating_sub(5_000_000)));
        for i in 1..=60u64 {
            timestamps.push(Duration::from_nanos(stall_end + i * frame_ns));
        }

        for (i, &ts) in timestamps.iter().enumerate() {
            let frame = create_test_frame(320, 240);
            encoder
                .queue_frame(frame, ts)
                .unwrap_or_else(|e| panic!("frame {i} at {ts:?} rejected: {e}"));
        }

        encoder.finish().unwrap();

        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(&base_path)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();
        assert!(
            segment_paths.len() >= 3,
            "expected multiple media segments, got {segment_paths:?}"
        );

        let concat_path = base_path.join("concat_test.mp4");
        let mut concatenated = std::fs::read(base_path.join(INIT_SEGMENT_NAME)).unwrap();
        for segment in &segment_paths {
            concatenated.extend(std::fs::read(segment).unwrap());
        }
        std::fs::write(&concat_path, concatenated).unwrap();

        let mut input = format::input(&concat_path).unwrap();
        let stream_index = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .unwrap()
            .index();

        let mut pts_ticks: Vec<i64> = input
            .packets()
            .filter_map(|(stream, packet)| {
                (stream.index() == stream_index)
                    .then_some(packet.pts())
                    .flatten()
            })
            .collect();
        pts_ticks.sort_unstable();

        assert_eq!(
            pts_ticks.len(),
            timestamps.len(),
            "every queued frame must be encoded (ties bumped, never dropped)"
        );
        for pair in pts_ticks.windows(2) {
            assert!(
                pair[1] > pair[0],
                "encoded pts must be strictly monotonic, found {} then {} (duplicate PTS is the \
                 -16364 failure class)",
                pair[0],
                pair[1]
            );
        }

        let remuxed_path = temp.path().join("stall-burst-output.mp4");
        crate::remux::concatenate_m4s_segments_with_init(
            &base_path.join(INIT_SEGMENT_NAME),
            &segment_paths,
            &remuxed_path,
        )
        .unwrap();
        assert!(crate::remux::probe_video_can_decode(&remuxed_path).unwrap_or(false));
    }

    #[test]
    fn default_config_cuts_segments_from_encoder_keyframe_cadence() {
        // Production always runs segment_duration == the encoder GOP
        // (DEFAULT_KEYFRAME_INTERVAL_SECS), so segment cuts depend on the
        // encoder emitting keyframes at its configured cadence — no caller
        // forces I-frames. Pin that contract: if the GOP options regress
        // (g/keyint_min or the default interval), segments stop cutting and
        // this fails. Test helpers that force I-frames at shorter cadences
        // cannot catch that.
        ffmpeg::init().ok();

        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();

        let mut encoder = SegmentedVideoEncoder::init(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();

        // 6.6s at 30fps with untouched frame kinds.
        for i in 0..200u64 {
            let frame = create_test_frame(320, 240);
            encoder
                .queue_frame(frame, Duration::from_nanos(i * 33_333_333))
                .unwrap();
        }
        encoder.finish().unwrap();

        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(&base_path)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();
        assert!(
            (2..=5).contains(&segment_paths.len()),
            "6.6s at the default 2s segment/GOP cadence must cut ~3 media segments \
             from the encoder's own keyframes, got {}: {segment_paths:?}",
            segment_paths.len()
        );

        let remuxed_path = temp.path().join("default-cadence-output.mp4");
        crate::remux::concatenate_m4s_segments_with_init(
            &base_path.join(INIT_SEGMENT_NAME),
            &segment_paths,
            &remuxed_path,
        )
        .unwrap();
        let duration = crate::remux::get_media_duration(&remuxed_path)
            .expect("assembled duration readable")
            .as_secs_f64();
        assert!(
            (6.0..=7.2).contains(&duration),
            "assembled output must carry the full 6.6s of content, got {duration:.2}s"
        );
        assert!(crate::remux::probe_video_can_decode(&remuxed_path).unwrap_or(false));
    }

    fn recorded_track(base_path: &Path) -> PathBuf {
        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(base_path)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();
        let mut track = std::fs::read(base_path.join(INIT_SEGMENT_NAME)).unwrap();
        for segment in &segment_paths {
            track.extend(std::fs::read(segment).unwrap());
        }
        let path = base_path.join("recorded_track.mp4");
        std::fs::write(&path, track).unwrap();
        path
    }

    struct DecodedTrack {
        frames: usize,
        last_pts_secs: f64,
        in_band_sps_profiles: Vec<u8>,
        frame_pts_secs: Vec<f64>,
        frame_luma: Vec<u8>,
    }

    fn decode_every_packet(path: &Path) -> DecodedTrack {
        let mut input = format::input(&path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let stream_index = stream.index();
        let time_base = f64::from(stream.time_base());
        let mut context =
            ffmpeg::codec::context::Context::from_parameters(stream.parameters()).unwrap();
        let explode = unsafe {
            ffmpeg::ffi::av_opt_set(
                context.as_mut_ptr().cast(),
                c"err_detect".as_ptr(),
                c"explode".as_ptr(),
                0,
            )
        };
        assert_eq!(explode, 0);
        let mut decoder = context.decoder().video().unwrap();
        let mut decoded = DecodedTrack {
            frames: 0,
            last_pts_secs: 0.0,
            in_band_sps_profiles: Vec::new(),
            frame_pts_secs: Vec::new(),
            frame_luma: Vec::new(),
        };
        let mut frame = ffmpeg::frame::Video::empty();
        let mut receive = |decoder: &mut ffmpeg::decoder::Video, decoded: &mut DecodedTrack| {
            while decoder.receive_frame(&mut frame).is_ok() {
                assert_eq!(unsafe { (*frame.as_ptr()).decode_error_flags }, 0);
                decoded.frames += 1;
                decoded.frame_luma.push(frame.data(0)[0]);
                if let Some(pts) = frame.pts() {
                    decoded.frame_pts_secs.push(pts as f64 * time_base);
                    decoded.last_pts_secs = decoded.last_pts_secs.max(pts as f64 * time_base);
                }
            }
        };
        for (stream, packet) in input.packets() {
            if stream.index() != stream_index {
                continue;
            }
            let mut nal_units = packet.data().unwrap_or_default();
            while nal_units.len() > 4 {
                let length = u32::from_be_bytes(nal_units[..4].try_into().unwrap()) as usize;
                let nal = &nal_units[4..(4 + length).min(nal_units.len())];
                if nal.len() > 1 && nal[0] & 0x1f == 7 {
                    decoded.in_band_sps_profiles.push(nal[1]);
                }
                nal_units = &nal_units[(4 + length).min(nal_units.len())..];
            }
            decoder
                .send_packet(&packet)
                .expect("every recorded packet decodes");
            receive(&mut decoder, &mut decoded);
        }
        decoder.send_eof().unwrap();
        receive(&mut decoder, &mut decoded);
        decoded
    }

    const HARDWARE_FAILURE: ffmpeg::Error = ffmpeg::Error::Other {
        errno: ffmpeg::error::EIO,
    };

    fn segment_starts(base_path: &Path) -> Vec<usize> {
        let mut segment_paths: Vec<PathBuf> = std::fs::read_dir(base_path)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        segment_paths.sort();
        let mut starts = Vec::new();
        let mut frames = 0;
        for segment in &segment_paths {
            let mut track = std::fs::read(base_path.join(INIT_SEGMENT_NAME)).unwrap();
            track.extend(std::fs::read(segment).unwrap());
            let path = base_path.join("one_segment.mp4");
            std::fs::write(&path, track).unwrap();
            let mut input = format::input(&path).unwrap();
            let index = input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .unwrap()
                .index();
            starts.push(frames);
            frames += input
                .packets()
                .filter(|(stream, _)| stream.index() == index)
                .count();
        }
        starts
    }

    fn assert_continuous(decoded: &DecodedTrack, frames: usize, step_secs: f64) {
        assert_eq!(decoded.frames, frames);
        let mut pts = decoded.frame_pts_secs.clone();
        pts.sort_by(f64::total_cmp);
        for (index, pair) in pts.windows(2).enumerate() {
            assert!(
                (pair[1] - pair[0] - step_secs).abs() < 0.001,
                "frame {} at {:.4}s follows {:.4}s",
                index + 1,
                pair[1],
                pair[0]
            );
        }
    }

    fn record_with_switch_request(
        encoder: &mut SegmentedVideoEncoder,
        total_frames: u64,
        request_at: u64,
        step: Duration,
        mut queue: impl FnMut(&mut SegmentedVideoEncoder, Duration),
    ) -> Vec<(usize, SoftwareSwitch)> {
        let mut switches = Vec::new();
        for i in 0..total_frames {
            if i == request_at {
                assert!(encoder.request_software_switch());
            }
            queue(encoder, step * i as u32);
            if let Some(switch) = encoder.take_software_switch() {
                switches.push((i as usize, switch));
            }
        }
        assert!(!encoder.can_switch_to_software());
        assert!(!encoder.request_software_switch(), "never switches again");
        switches
    }

    #[test]
    fn software_switch_happens_once_at_a_segment_start_and_keeps_every_frame() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                preset: H264Preset::Medium,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!encoder.can_switch_to_software());
        assert!(!encoder.request_software_switch());
        encoder.force_runtime_fallback(true);
        encoder.pretend_past_ceiling_hardware(Some(H264Preset::Ultrafast));
        assert!(encoder.can_switch_to_software());

        let total_frames = 300;
        let switches = record_with_switch_request(
            &mut encoder,
            total_frames,
            100,
            Duration::from_micros(33_333),
            |encoder, timestamp| {
                encoder
                    .queue_frame(create_test_frame(320, 240), timestamp)
                    .unwrap();
            },
        );
        encoder.finish().unwrap();

        let [
            (
                at,
                SoftwareSwitch::Switched {
                    to,
                    hardware_tail_loss: None,
                    ..
                },
            ),
        ] = switches.as_slice()
        else {
            panic!("one clean switch expected, got {switches:?}");
        };
        assert_eq!(to, "libx264");
        assert!(*at >= 100 && *at < 100 + 2 * 60, "switch at frame {at}");
        let starts = segment_starts(&base_path);
        assert!(
            starts.contains(at),
            "the switch at frame {at} opens a segment: {starts:?}"
        );
        assert_eq!(encoder.packets_written(), total_frames);
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert_continuous(&decoded, total_frames as usize, 0.033_333);
        let baseline = 66;
        assert!(decoded.in_band_sps_profiles.first() != Some(&baseline));
        assert_eq!(decoded.in_band_sps_profiles.last(), Some(&baseline));
    }

    fn pretend_past_ceiling_libx264(base_path: &Path) -> SegmentedVideoEncoder {
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                preset: H264Preset::Medium,
                ..Default::default()
            },
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        encoder.pretend_past_ceiling_hardware(Some(H264Preset::Ultrafast));
        encoder
    }

    #[test]
    fn a_failed_software_replacement_is_not_retried() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            temp.path().to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        encoder.encoder.inject_codec_failure_after(
            10,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        encoder.encoder.fail_software_open();
        assert!(encoder.encoder.can_replace_with_software());
        for i in 0..60u64 {
            let _ = encoder.queue_frame(
                create_test_frame(320, 240),
                Duration::from_micros(i * 33_333),
            );
            if encoder.unrecovered_encoder_failure().is_some() {
                assert!(
                    !encoder.encoder.can_replace_with_software(),
                    "a failed replacement consumes its builder, so later frames never retry it"
                );
            }
        }
        assert!(encoder.take_encoder_fallback().is_none());
        assert!(encoder.unrecovered_encoder_failure().is_some());
        assert!(!encoder.encoder.can_replace_with_software());
    }

    #[test]
    fn a_failed_software_open_at_the_switch_stays_on_hardware_once() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = pretend_past_ceiling_libx264(&base_path);
        encoder.encoder.fail_software_open();

        let total_frames = 300;
        let switches = record_with_switch_request(
            &mut encoder,
            total_frames,
            100,
            Duration::from_micros(33_333),
            |encoder, timestamp| {
                encoder
                    .queue_frame(create_test_frame(320, 240), timestamp)
                    .unwrap();
            },
        );
        let [(_, SoftwareSwitch::Failed { .. })] = switches.as_slice() else {
            panic!("one failed switch expected, got {switches:?}");
        };
        assert!(
            encoder.encoder.can_replace_with_software(),
            "the failure path keeps its replacement"
        );
        encoder.finish().unwrap();
        assert_eq!(encoder.packets_written(), total_frames);
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert_continuous(&decoded, total_frames as usize, 0.033_333);
        assert!(!decoded.in_band_sps_profiles.contains(&66));
    }

    #[test]
    fn a_failed_drain_at_the_switch_marks_the_lost_tail() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = pretend_past_ceiling_libx264(&base_path);

        let total_frames = 300;
        let step = Duration::from_micros(33_333);
        let switches = record_with_switch_request(
            &mut encoder,
            total_frames,
            100,
            step,
            |encoder, timestamp| {
                if timestamp == step * 150 {
                    encoder.encoder.fail_handover_drain(HARDWARE_FAILURE);
                }
                encoder
                    .queue_frame(create_test_frame(320, 240), timestamp)
                    .unwrap();
            },
        );
        let [
            (
                at,
                SoftwareSwitch::Switched {
                    hardware_tail_loss: Some(loss),
                    ..
                },
            ),
        ] = switches.as_slice()
        else {
            panic!("one switch with a lost tail expected, got {switches:?}");
        };
        assert_eq!(loss.error, HARDWARE_FAILURE);
        assert!(loss.frames > 0, "the encoder held frames at the switch");
        encoder.finish().unwrap();

        assert_eq!(read_manifest(&base_path)["encoder_tail_lost"], true);
        assert!(encoder.take_flush_failure().is_none());
        assert_eq!(encoder.packets_written() + loss.frames, total_frames);
        assert!(segment_starts(&base_path).contains(&(*at - loss.frames as usize)));
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert_eq!(decoded.frames as u64, total_frames - loss.frames);
        let mut pts = decoded.frame_pts_secs.clone();
        pts.sort_by(f64::total_cmp);
        assert!(pts.windows(2).all(|pair| pair[1] > pair[0]));
    }

    #[test]
    fn stopping_while_the_switch_is_armed_keeps_every_frame() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = pretend_past_ceiling_libx264(&base_path);
        let total_frames = 150u64;
        for i in 0..total_frames {
            if i == 100 {
                assert!(encoder.request_software_switch());
            }
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
            assert!(encoder.take_software_switch().is_none());
        }
        encoder.finish().unwrap();
        assert_eq!(encoder.packets_written(), total_frames);
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert_continuous(&decoded, total_frames as usize, 0.033_333);
        assert!(!decoded.in_band_sps_profiles.contains(&66));
    }

    #[test]
    fn segment_clock_follows_the_dash_muxer_cuts() {
        ffmpeg::init().unwrap();
        let time_base = ffmpeg::Rational(1, 90_000);
        let mut clock = SegmentClock::new(Duration::from_secs(2));
        let packet = |pts: i64, key: bool| {
            let mut packet = ffmpeg::Packet::empty();
            packet.set_pts(Some(pts));
            packet.set_duration(3_000);
            if key {
                packet.set_flags(ffmpeg::packet::Flags::KEY);
            }
            packet
        };
        assert!(!clock.cuts_at(0, time_base));
        clock.observe(&packet(0, true), time_base);
        assert!(!clock.cuts_at(179_999, time_base));
        assert!(clock.cuts_at(180_000, time_base));
        clock.observe(&packet(183_000, false), time_base);
        assert!(clock.cuts_at(186_000, time_base), "only keyframes cut");
        clock.observe(&packet(190_000, true), time_base);
        assert!(!clock.cuts_at(193_000, time_base));
        assert!(!clock.cuts_at(186_000 + 179_999, time_base));
        assert!(
            clock.cuts_at(186_000 + 180_000, time_base),
            "a segment starts where the previous one ended, not at its keyframe"
        );
    }

    #[test]
    fn hardware_encoder_failure_mid_recording_continues_on_the_software_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig {
                preset: H264Preset::Medium,
                ..Default::default()
            },
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        encoder.encoder.inject_codec_failure_after(
            50,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );

        let total_frames = 150u64;
        for i in 0..total_frames {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }
        let fallback = encoder.take_encoder_fallback().expect("encoder replaced");
        assert_eq!(fallback.replacement, "libx264");
        assert_eq!(fallback.error, HARDWARE_FAILURE);
        assert!(encoder.take_encoder_fallback().is_none());
        encoder.finish().unwrap();
        assert_eq!(encoder.frames_lost(), 0);

        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert_eq!(decoded.frames, total_frames as usize);
        assert_eq!(encoder.packets_written(), decoded.frames as u64);
        assert!(
            (decoded.last_pts_secs - (total_frames - 1) as f64 / 30.0).abs() < 0.01,
            "frames after the switch keep the capture timeline, last pts {:.3}s",
            decoded.last_pts_secs
        );
        let baseline = 66;
        assert!(decoded.in_band_sps_profiles.first() != Some(&baseline));
        assert_eq!(decoded.in_band_sps_profiles.last(), Some(&baseline));

        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["is_complete"], true);
        assert!(manifest["total_duration"].as_f64().unwrap() > 4.5);
    }

    fn record_with_intermittent_failures(
        base_path: &Path,
        healthy_frames_between_failures: usize,
        total_frames: u64,
    ) -> SegmentedVideoEncoder {
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        encoder.encoder.inject_intermittent_codec_failures(
            healthy_frames_between_failures,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        for i in 0..total_frames {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }
        encoder
    }

    #[test]
    fn hardware_encoder_failing_every_other_frame_continues_on_the_software_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let total_frames = 150;
        let mut encoder = record_with_intermittent_failures(temp.path(), 1, total_frames);

        let fallback = encoder
            .take_encoder_fallback()
            .expect("an encoder failing every other frame is replaced");
        assert_eq!(fallback.replacement, "libx264");
        encoder.finish().unwrap();
        let lost = encoder.frames_lost();
        assert!(lost < 8, "{lost} frames lost before the switch");

        let decoded = decode_every_packet(&recorded_track(temp.path()));
        assert_eq!(decoded.frames as u64, total_frames - lost);
    }

    thread_local! {
        pub(super) static FAILED_FLUSH: std::cell::Cell<Option<ffmpeg::Error>> =
            const { std::cell::Cell::new(None) };
        pub(super) static FAILED_WRITE: std::cell::Cell<Option<(usize, ffmpeg::Error)>> =
            const { std::cell::Cell::new(None) };
    }

    fn numbered_frame(number: u64) -> ffmpeg::frame::Video {
        let mut frame = create_test_frame(320, 240);
        frame.data_mut(0).fill(luma(number));
        frame
    }

    fn luma(number: u64) -> u8 {
        // Neighbours differ a lot, so a coarse encoder can not blur them.
        16 + (number * 80 % 211) as u8
    }

    fn pictures(base_path: &Path) -> Vec<u64> {
        let decoded = decode_every_packet(&recorded_track(base_path));
        assert_eq!(decoded.frame_luma.len(), decoded.frame_pts_secs.len());
        let pictures = decoded.frame_pts_secs.iter().zip(decoded.frame_luma);
        pictures
            .map(|(secs, shown)| {
                let number = (secs * 30.0).round() as u64;
                assert!(shown.abs_diff(luma(number)) <= 6, "{shown} at {secs:.4} s");
                number
            })
            .collect()
    }

    fn failing_recording(base_path: &Path, x264: Option<&str>) -> SegmentedVideoEncoder {
        ffmpeg::init().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        if let Some(parameters) = x264 {
            encoder.encoder.use_x264(parameters);
        }
        encoder
    }

    fn queue_numbered(encoder: &mut SegmentedVideoEncoder, numbers: std::ops::Range<u64>) {
        for i in numbers {
            encoder
                .queue_frame(numbered_frame(i), Duration::from_micros(i * 33_333))
                .unwrap();
        }
    }

    fn finish_and_find_missing(
        encoder: &mut SegmentedVideoEncoder,
        base_path: &Path,
        total: u64,
    ) -> Vec<u64> {
        encoder.finish().unwrap();
        let shown = pictures(base_path);
        assert!(shown.windows(2).all(|pair| pair[0] < pair[1]), "{shown:?}");
        let missing: Vec<_> = (0..total).filter(|i| !shown.contains(i)).collect();
        assert_eq!(encoder.frames_lost(), missing.len() as u64, "{missing:?}");
        let end_lost = missing.last() == Some(&(total - 1));
        let manifest = read_manifest(base_path);
        assert_eq!(manifest["is_complete"], true);
        assert_eq!(manifest.get("encoder_tail_lost").is_some(), end_lost);
        assert_eq!(encoder.take_flush_failure().is_some(), end_lost);
        missing
    }

    #[test]
    fn a_frame_is_in_the_film_once_or_counted_as_lost_once() {
        for waiting in [0, 1, 2, 8] {
            for (end, drains, armed) in [31, 32, 90]
                .into_iter()
                .flat_map(|end| [(end, true), (end, false)])
                .flat_map(|(end, drains)| [(end, drains, true), (end, drains, false)])
            {
                let case = format!("{waiting} waiting, {end} frames, {drains}, {armed}");
                let temp = tempfile::tempdir().unwrap();
                let mut encoder = failing_recording(
                    temp.path(),
                    Some(&format!("bframes=0:mbtree=1:rc-lookahead={waiting}")),
                );
                if armed {
                    encoder.pretend_past_ceiling_hardware(Some(H264Preset::Ultrafast));
                }
                encoder.encoder.inject_codec_failure_after(
                    30,
                    HARDWARE_FAILURE,
                    Some(H264Preset::Ultrafast),
                );
                encoder.encoder.drain_while_failing(drains);
                queue_numbered(&mut encoder, 0..20);
                assert_eq!(encoder.request_software_switch(), armed);
                queue_numbered(&mut encoder, 20..30);
                assert_eq!(encoder.frames_in_codec(), waiting, "{case}");
                queue_numbered(&mut encoder, 30..end);
                let fallback = encoder.take_encoder_fallback();
                let switch = encoder.take_software_switch();
                assert_eq!(switch.is_some(), armed, "{case}");
                let dropped = end == 90 && !armed;
                assert_eq!(fallback.is_some(), dropped, "{case}");
                if let Some(fallback) = fallback {
                    assert_eq!(fallback.frames_lost, waiting, "{case}");
                }
                let missing = finish_and_find_missing(&mut encoder, temp.path(), end);
                let held = if dropped || !drains { waiting } else { 0 };
                assert_eq!(missing, (30 - held..30).collect::<Vec<_>>(), "{case}");
            }
        }
    }

    #[test]
    fn failures_around_a_planned_switch_lose_no_frame_and_report_one_change() {
        for (at, refusals) in [30, 45]
            .into_iter()
            .chain(57..64)
            .flat_map(|at| [(at, 1), (at, 2), (at, 99)])
        {
            for asked in [28, at + 1] {
                let case = format!("{refusals} refused at {at}, asked at {asked}");
                let temp = tempfile::tempdir().unwrap();
                let mut encoder = failing_recording(temp.path(), None);
                let preset = Some(H264Preset::Ultrafast);
                encoder.pretend_past_ceiling_hardware(preset);
                encoder
                    .encoder
                    .inject_codec_failure_after(at as usize, HARDWARE_FAILURE, preset);
                encoder.encoder.drain_while_failing(refusals < 3);
                let mut changes = 0;
                for i in 0..100 {
                    if i == asked && changes == 0 {
                        assert!(encoder.request_software_switch());
                    }
                    if i == at + refusals && changes == 0 {
                        encoder.encoder.inject_codec_failure_after(
                            usize::MAX,
                            HARDWARE_FAILURE,
                            preset,
                        );
                    }
                    queue_numbered(&mut encoder, i..i + 1);
                    changes += u32::from(encoder.take_encoder_fallback().is_some());
                    if let Some(switch) = encoder.take_software_switch() {
                        let clean = matches!(
                            switch,
                            SoftwareSwitch::Switched {
                                hardware_tail_loss: None,
                                ..
                            }
                        );
                        assert!(clean, "{case}: {switch:?}");
                        changes += 1;
                    }
                }
                assert_eq!(changes, 1, "{case}");
                let missing = finish_and_find_missing(&mut encoder, temp.path(), 100);
                assert!(missing.is_empty(), "{case}: {missing:?}");
            }
        }
    }

    #[test]
    fn a_frame_that_came_back_out_of_order_is_not_encoded_twice() {
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = failing_recording(
            temp.path(),
            Some("bframes=2:b-adapt=0:b-pyramid=none:rc-lookahead=0"),
        );
        encoder.encoder.take_frames_before_failing();
        encoder.encoder.inject_codec_failure_after(
            28,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        queue_numbered(&mut encoder, 0..36);
        let fallback = encoder.take_encoder_fallback().expect("encoder replaced");
        assert_eq!(fallback.frames_lost, 2);
        let missing = finish_and_find_missing(&mut encoder, temp.path(), 36);
        assert_eq!(missing, [28, 29]);
    }

    #[test]
    fn a_frame_the_encoder_took_is_lost_only_when_it_never_comes() {
        for (held, drains) in [(false, true), (true, true), (false, false)] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder =
                failing_recording(temp.path(), Some("bframes=0:mbtree=1:rc-lookahead=2"));
            encoder.encoder.take_frames_before_failing();
            encoder.encoder.inject_codec_failure_after(
                39,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
            encoder.encoder.drain_while_failing(drains);
            queue_numbered(&mut encoder, 0..39);
            encoder.encoder.hold_frames(held);
            queue_numbered(&mut encoder, 39..40);
            let missing = finish_and_find_missing(&mut encoder, temp.path(), 40);
            let lost: &[u64] = if drains && !held { &[] } else { &[37, 38] };
            let lost = lost.iter().copied().filter(|i| held || *i > 37);
            assert_eq!(missing, lost.collect::<Vec<_>>(), "{held} {drains}");
        }
    }

    #[test]
    fn a_refused_first_frame_keeps_its_place() {
        for refusals in [1, 3] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = failing_recording(temp.path(), None);
            let preset = Some(H264Preset::Ultrafast);
            encoder
                .encoder
                .inject_codec_failure_after(0, HARDWARE_FAILURE, preset);
            queue_numbered(&mut encoder, 0..1);
            if refusals == 1 {
                encoder
                    .encoder
                    .inject_codec_failure_after(usize::MAX, HARDWARE_FAILURE, preset);
            }
            queue_numbered(&mut encoder, 1..40);
            let missing = finish_and_find_missing(&mut encoder, temp.path(), 40);
            assert_eq!(missing, Vec::from_iter((refusals == 1).then_some(0)));
        }
    }

    #[test]
    fn a_failure_without_a_frame_loses_none() {
        for failures in [1, HARDWARE_FAILURES_BEFORE_FALLBACK] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = failing_recording(temp.path(), None);
            queue_numbered(&mut encoder, 0..40);
            encoder.encoder.inject_codec_failure_after(
                usize::MAX,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
            for _ in 0..failures {
                encoder.recover_from_codec_failure(HARDWARE_FAILURE);
            }
            assert_eq!(encoder.take_encoder_fallback().is_some(), failures > 1);
            let missing = finish_and_find_missing(&mut encoder, temp.path(), 40);
            assert!(missing.is_empty(), "{missing:?}");
        }
    }

    #[test]
    fn a_failed_write_while_kept_frames_are_saved_fails_the_stop() {
        for (waiting, refused) in [(0, 1), (0, 2), (2, 1), (2, 2)] {
            let temp = tempfile::tempdir().unwrap();
            let x264 = format!("bframes=0:mbtree=1:rc-lookahead={waiting}");
            let mut encoder = failing_recording(temp.path(), Some(&x264));
            let preset = Some(H264Preset::Ultrafast);
            encoder
                .encoder
                .inject_codec_failure_after(30, HARDWARE_FAILURE, preset);
            encoder.encoder.drain_while_failing(true);
            queue_numbered(&mut encoder, 0..30 + refused);
            FAILED_WRITE.set(Some((0, HARDWARE_FAILURE)));
            assert!(encoder.finish().is_err(), "{waiting} waiting, {refused}");
            assert!(FAILED_WRITE.take().is_none());
        }
    }

    #[test]
    fn a_failed_write_at_a_switch_marks_the_lost_tail() {
        for refused in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let x264 = "bframes=0:mbtree=1:rc-lookahead=2";
            let mut encoder = failing_recording(temp.path(), Some(x264));
            let preset = Some(H264Preset::Ultrafast);
            encoder.pretend_past_ceiling_hardware(preset);
            queue_numbered(&mut encoder, 0..45);
            assert!(encoder.request_software_switch());
            if refused {
                encoder
                    .encoder
                    .inject_codec_failure_after(0, HARDWARE_FAILURE, preset);
                encoder.encoder.drain_while_failing(true);
                FAILED_WRITE.set(Some((0, HARDWARE_FAILURE)));
                queue_numbered(&mut encoder, 45..46);
            } else {
                FAILED_WRITE.set(Some((0, HARDWARE_FAILURE)));
                encoder.switch_to_software();
            }
            assert!(FAILED_WRITE.take().is_none());
            let Some(SoftwareSwitch::Switched {
                hardware_tail_loss: Some(loss),
                ..
            }) = encoder.take_software_switch()
            else {
                panic!("the switch reports a lost tail, {refused}");
            };
            assert_eq!(loss.error, HARDWARE_FAILURE);
            encoder.finish().unwrap();
            // The packet that failed and the one behind it are lost too.
            let total = 45 + u64::from(refused);
            assert_eq!(encoder.packets_written() + loss.frames + 2, total);
            assert_eq!(read_manifest(temp.path())["encoder_tail_lost"], true);
        }
    }

    #[test]
    fn lost_repeats_are_not_counted() {
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = failing_recording(temp.path(), None);
        let preset = Some(H264Preset::Ultrafast);
        for (real, good, refused) in [(true, 0..30, 30), (false, 31..33, 33)] {
            encoder.count_losses(real);
            queue_numbered(&mut encoder, good);
            encoder
                .encoder
                .inject_codec_failure_after(0, HARDWARE_FAILURE, preset);
            queue_numbered(&mut encoder, refused..refused + 1);
            encoder
                .encoder
                .inject_codec_failure_after(usize::MAX, HARDWARE_FAILURE, preset);
        }
        queue_numbered(&mut encoder, 34..36);
        encoder.finish().unwrap();
        let shown = pictures(temp.path());
        assert_eq!(
            shown,
            (0..36)
                .filter(|i| ![30, 33].contains(i))
                .collect::<Vec<_>>()
        );
        assert_eq!(encoder.frames_lost(), 1, "only the real one");
    }

    #[test]
    fn only_a_hardware_encoder_may_fail_at_the_end() {
        for refused in [0, 1, 2] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = failing_recording(temp.path(), None);
            encoder.encoder.inject_codec_failure_after(
                30,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
            encoder.encoder.drain_while_failing(true);
            queue_numbered(&mut encoder, 0..30 + refused);
            FAILED_FLUSH.set(Some(HARDWARE_FAILURE));
            assert_eq!(encoder.finish().is_ok(), refused == 0, "{refused} refused");
            assert!(FAILED_FLUSH.take().is_none());
        }
    }

    #[test]
    fn only_the_newest_kept_frame_fails_the_call() {
        for (failing, answer, lost) in [(0, true, 1), (1, true, 1), (2, false, 0)] {
            let temp = tempfile::tempdir().unwrap();
            let mut encoder = failing_recording(temp.path(), None);
            encoder.encoder.inject_codec_failure_after(
                30,
                HARDWARE_FAILURE,
                Some(H264Preset::Ultrafast),
            );
            queue_numbered(&mut encoder, 0..32);
            FAILED_WRITE.set(Some((failing, HARDWARE_FAILURE)));
            let result =
                encoder.queue_frame(numbered_frame(32), Duration::from_micros(32 * 33_333));
            assert!(FAILED_WRITE.take().is_none());
            assert!(encoder.take_encoder_fallback().is_some());
            assert_eq!(result.is_ok(), answer, "{failing}");
            queue_numbered(&mut encoder, 33..40);
            encoder.finish().unwrap();
            assert_eq!(encoder.frames_lost(), lost, "{failing}");
        }
    }

    #[test]
    fn a_frame_the_replacement_refuses_is_counted_once() {
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = failing_recording(temp.path(), None);
        encoder.encoder.inject_codec_failure_after(
            10,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        queue_numbered(&mut encoder, 0..20);
        assert!(encoder.take_encoder_fallback().is_some());
        encoder
            .encoder
            .inject_codec_failure_after(0, HARDWARE_FAILURE, None);
        let refused = encoder.queue_frame(numbered_frame(20), Duration::from_micros(20 * 33_333));
        assert!(refused.is_err());
        encoder
            .encoder
            .inject_codec_failure_after(usize::MAX, HARDWARE_FAILURE, None);
        queue_numbered(&mut encoder, 21..40);
        encoder.finish().unwrap();
        assert_eq!(encoder.frames_lost(), 0, "the error counts it");
        let shown = pictures(temp.path());
        assert_eq!(shown, (0..40).filter(|i| *i != 20).collect::<Vec<_>>());
    }

    #[test]
    fn hardware_encoder_with_rare_failures_is_kept() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let total_frames = 150;
        let mut encoder = record_with_intermittent_failures(temp.path(), 15, total_frames);

        assert!(encoder.take_encoder_fallback().is_none());
        encoder.finish().unwrap();
        assert_eq!(encoder.frames_lost(), total_frames / 16);
        let decoded = decode_every_packet(&recorded_track(temp.path()));
        assert_eq!(decoded.frames as u64, total_frames - total_frames / 16);
    }

    #[test]
    fn hardware_encoder_failure_while_flushing_keeps_the_recording() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        let total_frames = 90;
        encoder.encoder.inject_codec_failure_after(
            total_frames,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        for i in 0..total_frames as u64 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }

        encoder.finish().unwrap();

        assert!(encoder.take_encoder_fallback().is_none());
        let decoded = decode_every_packet(&recorded_track(&base_path));
        assert!(decoded.frames >= total_frames - 1);
        super::super::dash_output::verify_final_manifest(&base_path).unwrap();
    }

    fn encoder_failing_at_flush(base_path: &Path) -> SegmentedVideoEncoder {
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        let total_frames = 90;
        encoder.encoder.inject_codec_failure_after(
            total_frames,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        for i in 0..total_frames as u64 {
            encoder.encoder.hold_frames(i == total_frames as u64 - 1);
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }
        encoder
    }

    fn read_manifest(base_path: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap()).unwrap()
    }

    #[test]
    fn hardware_encoder_failure_while_flushing_marks_the_lost_tail() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = encoder_failing_at_flush(temp.path());

        encoder.finish().unwrap();

        let manifest = read_manifest(temp.path());
        assert_eq!(manifest["is_complete"], true);
        assert_eq!(manifest["encoder_tail_lost"], true);
        let failure = encoder
            .take_flush_failure()
            .expect("the tolerated flush failure is reported");
        assert_eq!(failure.error, HARDWARE_FAILURE);
        assert_eq!(failure.encoder, "libx264");
        assert!(encoder.take_flush_failure().is_none());
        let decoded = decode_every_packet(&recorded_track(temp.path()));
        assert_eq!(encoder.packets_written(), decoded.frames as u64);
        assert!(
            encoder.packets_written() < 90,
            "frames the encoder held at the failed flush are not counted as written"
        );
    }

    #[test]
    fn hardware_encoder_failure_while_flushing_still_reports_a_trailer_failure() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = encoder_failing_at_flush(temp.path());
        let dash_manifest = temp.path().join("dash_manifest.mpd");
        if dash_manifest.exists() {
            std::fs::remove_file(&dash_manifest).unwrap();
        }
        std::fs::create_dir(&dash_manifest).unwrap();

        assert!(encoder.finish().is_err());

        let manifest = read_manifest(temp.path());
        assert_eq!(manifest["is_complete"], false);
        assert!(manifest.get("encoder_tail_lost").is_none());
    }

    #[test]
    fn clean_finish_leaves_the_manifest_unmarked() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            temp.path().to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        for i in 0..90u64 {
            encoder
                .queue_frame(
                    create_test_frame(320, 240),
                    Duration::from_micros(i * 33_333),
                )
                .unwrap();
        }

        encoder.finish().unwrap();

        let manifest = read_manifest(temp.path());
        assert_eq!(manifest["is_complete"], true);
        assert!(manifest.get("encoder_tail_lost").is_none());
        assert!(encoder.take_flush_failure().is_none());
        assert_eq!(encoder.packets_written(), 90);
    }

    #[test]
    fn hardware_encoder_without_a_replacement_fails_naming_the_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            base_path.clone(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(true);
        encoder
            .encoder
            .inject_codec_failure_after(60, HARDWARE_FAILURE, None);
        for i in 0..120u64 {
            let result = encoder.queue_frame(
                create_test_frame(320, 240),
                Duration::from_micros(i * 33_333),
            );
            assert_eq!(result.is_ok(), i < 60);
        }

        let error = encoder.finish().unwrap_err();

        assert!(matches!(
            error,
            FinishError::EncoderStopped { error, .. } if error == HARDWARE_FAILURE
        ));
        assert!(
            error
                .to_string()
                .contains("libx264 video encoder stopped working")
        );
        assert_eq!(
            encoder.unrecovered_encoder_failure(),
            Some(("libx264", HARDWARE_FAILURE))
        );
        assert!(base_path.join(INIT_SEGMENT_NAME).is_file());
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(base_path.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["is_complete"], false);
        assert!(!manifest["segments"].as_array().unwrap().is_empty());
    }

    #[test]
    fn encoder_failures_without_runtime_fallback_keep_their_previous_outcome() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let mut encoder = SegmentedVideoEncoder::init_libx264(
            temp.path().to_path_buf(),
            test_video_info(),
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        encoder.force_runtime_fallback(false);
        encoder.encoder.inject_codec_failure_after(
            30,
            HARDWARE_FAILURE,
            Some(H264Preset::Ultrafast),
        );
        for i in 0..60u64 {
            let result = encoder.queue_frame(
                create_test_frame(320, 240),
                Duration::from_micros(i * 33_333),
            );
            assert_eq!(result.is_ok(), i < 30);
        }

        assert!(encoder.take_encoder_fallback().is_none());
        assert!(matches!(
            encoder.finish(),
            Err(FinishError::FFmpeg(error)) if error == HARDWARE_FAILURE
        ));
    }

    #[test]
    fn codec_failure_history_trips_on_streaks_and_sustained_failure_rates() {
        let mut history = CodecFailureHistory::default();
        for _ in 0..HARDWARE_FAILURES_BEFORE_FALLBACK - 1 {
            history.record(true);
            assert!(!history.warrants_fallback());
        }
        history.record(true);
        assert!(history.warrants_fallback());

        let mut history = CodecFailureHistory::default();
        let mut frames = 0;
        while !history.warrants_fallback() {
            history.record(frames % 2 == 1);
            frames += 1;
        }
        assert_eq!(frames, 16);

        let mut history = CodecFailureHistory::default();
        for frame in 0..10_000 {
            history.record(frame % 16 == 15);
            assert!(!history.warrants_fallback());
        }

        let mut history = CodecFailureHistory::default();
        history.record(true);
        history.record(true);
        for _ in 0..10_000 {
            history.record(false);
            assert!(!history.warrants_fallback());
        }
        assert_eq!(history.recent_failures(), 0);
    }

    /// `None` where VideoToolbox has no hardware encoder (Blacksmith Macs),
    /// unless `CAP_REQUIRE_VIDEOTOOLBOX` is set, as on the hosted Mac that
    /// runs the encoder tests, where that is a failure.
    #[cfg(target_os = "macos")]
    fn record_videotoolbox_input(
        base_path: &Path,
        total_frames: u64,
        failure: Option<(usize, Option<H264Preset>)>,
    ) -> Option<(SegmentedVideoEncoder, Vec<bool>)> {
        let (width, height) = (640, 360);
        let mut encoder = SegmentedVideoEncoder::init(
            base_path.to_path_buf(),
            VideoInfo {
                width,
                height,
                ..test_video_info()
            },
            SegmentedVideoEncoderConfig {
                prefer_videotoolbox_hw_input: true,
                ..Default::default()
            },
        )
        .unwrap();
        if !encoder.is_videotoolbox_hw_input() {
            assert!(
                std::env::var_os("CAP_REQUIRE_VIDEOTOOLBOX").is_none(),
                "zero-copy VideoToolbox input is required but unavailable"
            );
            eprintln!("skipped: zero-copy VideoToolbox input unavailable");
            return None;
        }
        assert_eq!(encoder.encoder.codec_name(), "h264_videotoolbox");
        if let Some((healthy_frames, replacement)) = failure {
            encoder.encoder.inject_codec_failure_after(
                healthy_frames,
                HARDWARE_FAILURE,
                replacement,
            );
        }
        let accepted = (0..total_frames)
            .map(|i| {
                let pixel_buffer = encoder
                    .encoder
                    .test_videotoolbox_frame(&create_test_frame(width, height));
                let pixel_buffer = unsafe { (*pixel_buffer.as_ptr()).data[3] }.cast();
                unsafe {
                    encoder.queue_hw_pixel_buffer(pixel_buffer, Duration::from_micros(i * 33_333))
                }
                .is_ok()
            })
            .collect();
        Some((encoder, accepted))
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn past_ceiling_hardware_switches_once_at_a_segment_start_without_losing_frames() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let (width, height) = (1920, 1080);
        let open = |path: &Path, choice: VideoEncoderChoice, fps: i32| {
            SegmentedVideoEncoder::init(
                path.to_path_buf(),
                VideoInfo {
                    width,
                    height,
                    frame_rate: ffmpeg::Rational(fps, 1),
                    ..test_video_info()
                },
                SegmentedVideoEncoderConfig {
                    prefer_videotoolbox_hw_input: true,
                    video_encoder: choice,
                    segment_duration: Duration::from_secs(1),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        for (index, (choice, fps)) in [
            (VideoEncoderChoice::Automatic, 60),
            (VideoEncoderChoice::Hardware, 60),
            (VideoEncoderChoice::Automatic, 180),
        ]
        .into_iter()
        .enumerate()
        {
            let mut encoder = open(&temp.path().join(index.to_string()), choice, fps);
            assert!(!encoder.can_switch_to_software(), "{choice:?} {fps}");
            assert!(!encoder.request_software_switch(), "{choice:?} {fps}");
        }

        let base_path = temp.path().join("past");
        let mut encoder = open(&base_path, VideoEncoderChoice::Hardware, 180);
        if !encoder.is_videotoolbox_hw_input() {
            assert!(
                std::env::var_os("CAP_REQUIRE_VIDEOTOOLBOX").is_none(),
                "zero-copy VideoToolbox input is required but unavailable"
            );
            eprintln!("skipped: zero-copy VideoToolbox input unavailable");
            return;
        }
        assert_eq!(encoder.encoder.codec_name(), "h264_videotoolbox");
        assert!(encoder.can_switch_to_software());

        let gray = create_test_frame(width, height);
        let total_frames = 450;
        let switches = record_with_switch_request(
            &mut encoder,
            total_frames,
            60,
            Duration::from_micros(5_556),
            |encoder, timestamp| {
                let frame = encoder.encoder.test_videotoolbox_frame(&gray);
                let pixel_buffer = unsafe { (*frame.as_ptr()).data[3] }.cast();
                unsafe { encoder.queue_hw_pixel_buffer(pixel_buffer, timestamp) }.unwrap();
            },
        );
        encoder.finish().unwrap();

        let [
            (
                at,
                SoftwareSwitch::Switched {
                    from,
                    to,
                    hardware_tail_loss: None,
                },
            ),
        ] = switches.as_slice()
        else {
            panic!("one clean switch expected, got {switches:?}");
        };
        assert_eq!(from, "h264_videotoolbox");
        assert_eq!(to, "libx264");
        assert!(*at >= 60 && *at < 60 + 2 * 180, "switch at frame {at}");
        let starts = segment_starts(&base_path);
        assert!(
            starts.contains(at),
            "the switch at frame {at} opens a segment: {starts:?}"
        );
        assert_eq!(encoder.packets_written(), total_frames);
        assert_continuous(
            &decode_every_packet(&recorded_track(&base_path)),
            total_frames as usize,
            0.005_556,
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_input_failure_mid_recording_continues_on_the_software_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let healthy_frames = 30;
        let total_frames = 120;
        let Some((mut encoder, accepted)) = record_videotoolbox_input(
            temp.path(),
            total_frames,
            Some((healthy_frames, Some(H264Preset::Ultrafast))),
        ) else {
            return;
        };

        let fallback = encoder
            .take_encoder_fallback()
            .expect("the failed VideoToolbox encoder is replaced");
        assert_eq!(fallback.failed_encoder, "h264_videotoolbox");
        assert_eq!(fallback.replacement, "libx264");
        assert_eq!(fallback.error, HARDWARE_FAILURE);
        assert!(accepted.iter().all(|accepted| *accepted));
        assert!(encoder.is_videotoolbox_hw_input());
        assert!(encoder.unrecovered_encoder_failure().is_none());
        encoder.finish().unwrap();

        let decoded = decode_every_packet(&recorded_track(temp.path()));
        let software_frames =
            total_frames as usize - healthy_frames - HARDWARE_FAILURES_BEFORE_FALLBACK as usize;
        assert!(
            decoded.frames > software_frames && decoded.frames <= total_frames as usize,
            "{} frames decoded, {software_frames} from libx264",
            decoded.frames
        );
        assert_eq!(decoded.frames as u64 + encoder.frames_lost(), total_frames);
        assert!(
            (decoded.last_pts_secs - (total_frames - 1) as f64 / 30.0).abs() < 0.01,
            "frames after the switch keep the capture timeline, last pts {:.3}s",
            decoded.last_pts_secs
        );
        assert_eq!(read_manifest(temp.path())["is_complete"], true);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_input_without_a_replacement_reports_the_stopped_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let Some((mut encoder, accepted)) =
            record_videotoolbox_input(temp.path(), 60, Some((30, None)))
        else {
            return;
        };

        assert!(accepted[..30].iter().all(|accepted| *accepted));
        assert!(accepted[30..].iter().all(|accepted| !*accepted));
        assert!(encoder.take_encoder_fallback().is_none());
        assert_eq!(
            encoder.unrecovered_encoder_failure(),
            Some(("h264_videotoolbox", HARDWARE_FAILURE))
        );
        assert!(matches!(
            encoder.finish(),
            Err(FinishError::EncoderStopped { error, .. }) if error == HARDWARE_FAILURE
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn healthy_videotoolbox_input_keeps_the_hardware_encoder() {
        ffmpeg::init().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let total_frames = 90;
        let Some((mut encoder, accepted)) =
            record_videotoolbox_input(temp.path(), total_frames, None)
        else {
            return;
        };

        assert!(accepted.iter().all(|accepted| *accepted));
        assert!(encoder.take_encoder_fallback().is_none());
        assert_eq!(encoder.encoder.codec_name(), "h264_videotoolbox");
        encoder.finish().unwrap();
        assert!(encoder.take_flush_failure().is_none());
        let decoded = decode_every_packet(&recorded_track(temp.path()));
        assert_eq!(decoded.frames, total_frames as usize);
    }

    #[test]
    fn runtime_software_fallback_covers_windows_and_macos() {
        assert_eq!(
            RUNTIME_SOFTWARE_FALLBACK,
            cfg!(any(windows, target_os = "macos"))
        );
    }

    #[test]
    fn sink_probe_reports_only_write_failures() {
        struct RejectingSink;
        impl PacketSink for RejectingSink {
            fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
                ffmpeg::Rational(1, 90_000)
            }
            fn write_packet(&mut self, _packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
                Err(ffmpeg::Error::Other {
                    errno: ffmpeg::error::ENOSPC,
                })
            }
        }
        let mut accepting = crate::base::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        let mut probe = SinkProbe::new(&mut accepting);
        probe.write_packet(ffmpeg::Packet::copy(b"ok")).unwrap();
        assert!(probe.failed.is_none());

        let mut rejecting = RejectingSink;
        let mut probe = SinkProbe::new(&mut rejecting);
        assert!(probe.write_packet(ffmpeg::Packet::copy(b"no")).is_err());
        assert!(probe.failed.is_some());
    }

    fn dummy_ledger(base_path: PathBuf) -> SegmentLedger {
        SegmentLedger {
            base_path,
            current_index: 1,
            completed_segments: Vec::new(),
            completed_duration_total: Duration::ZERO,
            completed_file_size_total: 0,
            completed_file_size_some_count: 0,
            codec_info: CodecInfo {
                width: 320,
                height: 240,
                frame_rate_num: 30,
                frame_rate_den: 1,
                time_base_num: 1,
                time_base_den: 1_000_000,
                pixel_format: "NV12".to_string(),
            },
            segment_tx: SegmentSender::default(),
            init_notified: false,
            cancelled: Arc::default(),
            last_in_progress_manifest_attempt: Box::new(Mutex::new(None)),
            last_successful_manifest_signature: Box::new(Mutex::new(None)),
        }
    }

    fn push_dummy_segment(ledger: &mut SegmentLedger, index: u32) {
        ledger.record_completed_segment(VideoSegmentInfo {
            path: ledger.base_path.join(format!("segment_{index:03}.m4s")),
            index,
            duration: Duration::from_secs(2),
            file_size: Some(123_456),
        });
        ledger.current_index = index + 1;
    }

    #[test]
    fn throttled_in_progress_manifest_skips_within_interval_and_force_always_writes() {
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut ledger = dummy_ledger(base_path.clone());
        push_dummy_segment(&mut ledger, 1);
        ledger.write_in_progress_manifest_throttled();
        let manifest_path = base_path.join("manifest.json");
        let first = std::fs::read(&manifest_path).unwrap();
        push_dummy_segment(&mut ledger, 2);
        ledger.write_in_progress_manifest_throttled();
        assert_eq!(std::fs::read(&manifest_path).unwrap(), first);
        ledger.write_in_progress_manifest();
        let forced = std::fs::read(&manifest_path).unwrap();
        assert_ne!(forced, first);
        let parsed: serde_json::Value = serde_json::from_slice(&forced).unwrap();
        assert_eq!(parsed["segments"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn flush_retries_throttled_manifest_after_interval_without_new_segment() {
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut ledger = dummy_ledger(base_path.clone());
        push_dummy_segment(&mut ledger, 1);
        ledger.flush_pending_segments();
        let manifest_path = base_path.join("manifest.json");
        let first = std::fs::read(&manifest_path).unwrap();
        let first_signature = ledger.manifest_signature();
        push_dummy_segment(&mut ledger, 2);
        ledger.flush_pending_segments();
        assert_eq!(std::fs::read(&manifest_path).unwrap(), first);
        *lock(&ledger.last_in_progress_manifest_attempt) = Instant::now()
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .map(|attempted_at| (attempted_at, first_signature));
        *lock(&ledger.last_successful_manifest_signature) = Some(first_signature);
        ledger.flush_pending_segments();
        let retried = std::fs::read(&manifest_path).unwrap();
        assert_ne!(retried, first);
        let parsed: serde_json::Value = serde_json::from_slice(&retried).unwrap();
        assert_eq!(parsed["segments"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn flush_writes_unchanged_manifest_once() {
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut ledger = dummy_ledger(base_path.clone());
        let manifest_path = base_path.join("manifest.json");
        let mut seen: Option<(std::time::SystemTime, u64, Vec<u8>)> = None;
        let mut flush = |ledger: &mut SegmentLedger| {
            ledger.flush_pending_segments();
            let metadata = std::fs::metadata(&manifest_path).unwrap();
            let current = (
                metadata.modified().unwrap(),
                metadata.len(),
                std::fs::read(&manifest_path).unwrap(),
            );
            let changed = seen.as_ref() != Some(&current);
            if changed {
                seen = Some(current);
            }
            changed
        };
        let mut writes = 0u32;
        for _ in 0..3 {
            writes += u32::from(flush(&mut ledger));
        }
        assert_eq!(writes, 1);
        let written_signature = ledger.manifest_signature();
        push_dummy_segment(&mut ledger, 1);
        assert_eq!(
            ledger.manifest_signature(),
            (1, 2, Duration::from_secs(2), 123_456, 1)
        );
        writes += u32::from(flush(&mut ledger));
        assert_eq!(writes, 1);
        *lock(&ledger.last_in_progress_manifest_attempt) = Instant::now()
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .map(|attempted_at| (attempted_at, written_signature));
        *lock(&ledger.last_successful_manifest_signature) = Some(written_signature);
        writes += u32::from(flush(&mut ledger));
        assert_eq!(writes, 2);
        let written_signature = ledger.manifest_signature();
        *lock(&ledger.last_in_progress_manifest_attempt) = Instant::now()
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .map(|attempted_at| (attempted_at, written_signature));
        *lock(&ledger.last_successful_manifest_signature) = Some(written_signature);
        writes += u32::from(flush(&mut ledger));
        assert_eq!(writes, 2);
    }

    #[test]
    fn failed_manifest_write_backs_off_until_interval() {
        let temp = tempfile::tempdir().unwrap();
        let base_path = temp.path().to_path_buf();
        let mut ledger = dummy_ledger(base_path.clone());
        push_dummy_segment(&mut ledger, 1);
        ledger.flush_pending_segments();
        let success = *lock(&ledger.last_successful_manifest_signature);
        assert!(success.is_some());
        push_dummy_segment(&mut ledger, 2);
        let attempt_signature = ledger.manifest_signature();
        std::fs::create_dir(base_path.join("manifest.json.tmp")).unwrap();
        *lock(&ledger.last_in_progress_manifest_attempt) = Instant::now()
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .map(|attempted_at| (attempted_at, attempt_signature));
        ledger.flush_pending_segments();
        let attempt = *lock(&ledger.last_in_progress_manifest_attempt);
        assert!(attempt.is_some());
        assert_eq!(*lock(&ledger.last_successful_manifest_signature), success);
        ledger.flush_pending_segments();
        assert_eq!(*lock(&ledger.last_in_progress_manifest_attempt), attempt);
        let past_attempt = Instant::now()
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .map(|attempted_at| (attempted_at, attempt_signature));
        *lock(&ledger.last_in_progress_manifest_attempt) = past_attempt;
        ledger.flush_pending_segments();
        assert_ne!(
            *lock(&ledger.last_in_progress_manifest_attempt),
            past_attempt
        );
        assert_eq!(*lock(&ledger.last_successful_manifest_signature), success);
    }

    #[test]
    fn manifest_write_due_covers_never_succeeded_and_backoff() {
        let now = Instant::now();
        let signature = (1, 2, Duration::from_secs(2), 10, 1);
        let other = (0, 1, Duration::ZERO, 0, 0);
        let past = now
            .checked_sub(IN_PROGRESS_MANIFEST_MIN_INTERVAL + Duration::from_secs(1))
            .unwrap();
        assert!(manifest_write_due(signature, None, None, now));
        assert!(manifest_write_due(signature, None, Some((now, other)), now));
        assert!(!manifest_write_due(
            signature,
            None,
            Some((now, signature)),
            now
        ));
        assert!(manifest_write_due(
            signature,
            None,
            Some((past, signature)),
            now
        ));
        assert!(!manifest_write_due(signature, Some(signature), None, now));
        assert!(!manifest_write_due(
            signature,
            Some(other),
            Some((now, other)),
            now
        ));
        assert!(manifest_write_due(
            signature,
            Some(other),
            Some((past, other)),
            now
        ));
        assert!(manifest_write_due(signature, Some(other), None, now));
    }

    #[test]
    #[ignore]
    fn in_progress_manifest_write_volume() {
        let measure = |throttled: bool| {
            let temp = tempfile::tempdir().unwrap();
            let base_path = temp.path().to_path_buf();
            let mut ledger = dummy_ledger(base_path.clone());
            let manifest_path = base_path.join("manifest.json");
            let started = Instant::now();
            let mut written: u64 = 0;
            let mut previous: Option<(std::time::SystemTime, u64)> = None;
            let mut snapshots = Vec::new();
            for index in 1..=1000u32 {
                push_dummy_segment(&mut ledger, index);
                if throttled {
                    ledger.write_in_progress_manifest_throttled();
                } else {
                    ledger.write_in_progress_manifest();
                }
                if let Ok(metadata) = std::fs::metadata(&manifest_path)
                    && let Ok(modified) = metadata.modified()
                {
                    let current = (modified, metadata.len());
                    if previous != Some(current) {
                        written += metadata.len();
                        previous = Some(current);
                    }
                }
                if matches!(index, 250 | 500 | 1000) {
                    let len = std::fs::metadata(&manifest_path).unwrap().len();
                    snapshots.push((index, written, started.elapsed(), len));
                }
            }
            let final_len = std::fs::metadata(&manifest_path).unwrap().len();
            (snapshots, final_len)
        };
        let (before, before_len) = measure(false);
        let (after, after_len) = measure(true);
        for ((index, bytes, elapsed, len), (_, after_bytes, after_elapsed, _)) in
            before.iter().zip(after.iter())
        {
            eprintln!(
                "n={index} before_bytes={bytes} before_elapsed={elapsed:?} manifest_len={len} \
                 after_bytes={after_bytes} after_elapsed={after_elapsed:?}"
            );
        }
        let slope = (before[2].3 - before[0].3) as f64 / (before[2].0 - before[0].0) as f64;
        eprintln!(
            "final_manifest_len={before_len} throttled_final_len={after_len} bytes_per_entry={slope:.1}"
        );
        assert!(after.last().unwrap().1 < before.last().unwrap().1);
    }
}
