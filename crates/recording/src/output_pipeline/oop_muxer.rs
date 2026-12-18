mod replay;
#[cfg(windows)]
mod windows_pipe;

use crate::output_pipeline::core::{HealthSender, PipelineHealthEvent, emit_health};
use anyhow::{Context, Result, anyhow};
use cap_enc_ffmpeg::h264_packet::EncodedPacket;
use cap_muxer_protocol::{
    Frame, InitAudio, InitVideo, PACKET_FLAG_KEYFRAME, Packet, STREAM_INDEX_AUDIO,
    STREAM_INDEX_VIDEO, StartParams, write_frame, write_packet as write_packet_frame,
};
use replay::VideoReplay;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::{
    collections::VecDeque,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, Command, ExitStatus, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tracing::{debug, error, info, warn};

pub const ENV_BIN_PATH: &str = "CAP_MUXER_BIN";
const STDERR_RING_LIMIT: usize = 128;
const RESPAWN_COOLDOWN: Duration = Duration::from_millis(500);
const RESPAWN_STABILITY_WINDOW: Duration = Duration::from_secs(5);
pub const EXIT_DISK_FULL: u8 = 60;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static MUXER_BINARY_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_muxer_binary_override(path: PathBuf) -> Result<(), PathBuf> {
    MUXER_BINARY_OVERRIDE.set(path)
}

pub fn resolve_muxer_binary() -> Result<PathBuf> {
    if let Some(override_path) = MUXER_BINARY_OVERRIDE.get() {
        if override_path.exists() {
            return Ok(override_path.clone());
        }
        return Err(anyhow!(
            "registered cap-muxer override points to missing path: {}",
            override_path.display()
        ));
    }

    if let Ok(override_path) = std::env::var(ENV_BIN_PATH) {
        let path = PathBuf::from(override_path);
        if path.exists() {
            return Ok(path);
        }
        return Err(anyhow!(
            "{ENV_BIN_PATH} points to missing path: {}",
            path.display()
        ));
    }

    let exe = std::env::current_exe().context("current_exe")?;
    if let Some(dir) = exe.parent() {
        let candidate = dir.join(bin_name());
        if candidate.exists() {
            return Ok(candidate);
        }

        let alt_dir = dir.join("..").join("MacOS");
        let candidate = alt_dir.join(bin_name());
        if candidate.exists() {
            return Ok(candidate);
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let target_debug = cwd.join("target/debug").join(bin_name());
        if target_debug.exists() {
            return Ok(target_debug);
        }
        let target_release = cwd.join("target/release").join(bin_name());
        if target_release.exists() {
            return Ok(target_release);
        }
    }

    Err(anyhow!(
        "cap-muxer binary not found; set {ENV_BIN_PATH} or place it next to the main executable"
    ))
}

fn bin_name() -> &'static str {
    if cfg!(windows) {
        "cap-muxer.exe"
    } else {
        "cap-muxer"
    }
}

#[derive(Debug, Clone)]
pub struct VideoStreamInit {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub frame_rate: (i32, i32),
    pub time_base: (i32, i32),
    pub extradata: Vec<u8>,
    pub segment_duration_ms: u32,
}

#[derive(Debug, Clone)]
pub struct AudioStreamInit {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    pub time_base: (i32, i32),
    pub extradata: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct MuxerSubprocessConfig {
    pub output_directory: PathBuf,
    pub init_segment_name: String,
    pub media_segment_pattern: String,
    pub video_init: Option<VideoStreamInit>,
    pub audio_init: Option<AudioStreamInit>,
}

impl MuxerSubprocessConfig {
    pub fn with_video(mut self, video: VideoStreamInit) -> Self {
        self.video_init = Some(video);
        self
    }

    pub fn with_audio(mut self, audio: AudioStreamInit) -> Self {
        self.audio_init = Some(audio);
        self
    }
}

/// Protected recording's writer: watched for freezes, restarted with replay.
/// Without it the writer behaves exactly as it does without protection.
pub(super) struct WriterGuard {
    #[cfg(target_os = "macos")]
    pub socket: UnixStream,
    pub startup_timeout: Duration,
}

/// How long a guarded write may stay blocked while cap-muxer says nothing
/// before the writer counts as frozen, so a whole-process pause under load is
/// waited for. A writer that exits or closes its input is replaced at once,
/// and one that reports progress (a slow disk) is waited for, frames dropping
/// in front of the encoder as they do without protection. On Linux as long as
/// a capture helper may stay silent (`standby::HEARTBEAT_TIMEOUT`). On macOS
/// frames wait in the encoder's queue (about 1 s at 60 fps), so a frozen
/// writer must be replaced inside it; on Windows they wait as copies in
/// memory, so it stays shorter there too.
#[cfg(target_os = "linux")]
pub(super) const WRITER_SILENT_LIMIT: Duration = crate::standby::HEARTBEAT_TIMEOUT;
#[cfg(target_os = "macos")]
pub(super) const WRITER_SILENT_LIMIT: Duration = Duration::from_millis(500);
#[cfg(windows)]
pub(super) const WRITER_SILENT_LIMIT: Duration = Duration::from_secs(1);
/// Left in each directory a protected writer's replacement writes, so its
/// files are joined as replayed ones (see `concatenate_replayed_video_fragments_on_timeline`).
pub(crate) const REPLAYED_WRITER_MARKER: &str = "replayed-writer";

/// At Stop, a writer still draining to disk is waited for as long as it
/// reports progress; one silent for this long is stopped and replayed.
const STOP_SILENT_LIMIT: Duration = Duration::from_millis(1500);

/// When cap-muxer last said it is alive (see
/// `cap_muxer_protocol::HEARTBEAT`). One per guarded writer, kept across
/// restarts.
pub(super) struct Liveness {
    base: Instant,
    last_nanos: AtomicU64,
    /// Beats and frames only: what Stop counts as the writer making progress.
    progress_nanos: AtomicU64,
}

impl Liveness {
    fn new() -> Self {
        Self {
            base: Instant::now(),
            last_nanos: AtomicU64::new(0),
            progress_nanos: AtomicU64::new(0),
        }
    }

    fn now_nanos(&self) -> u64 {
        u64::try_from(self.base.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// A beat from cap-muxer, or a frame it accepted.
    fn touch(&self) {
        let nanos = self.now_nanos();
        self.last_nanos.fetch_max(nanos, Ordering::AcqRel);
        self.progress_nanos.fetch_max(nanos, Ordering::AcqRel);
    }

    /// A writer that just started or opened its output: given time to report,
    /// but not progress.
    fn touch_alive(&self) {
        self.last_nanos
            .fetch_max(self.now_nanos(), Ordering::AcqRel);
    }

    pub(super) fn silent_for(&self) -> Duration {
        self.base.elapsed().saturating_sub(Duration::from_nanos(
            self.last_nanos.load(Ordering::Acquire),
        ))
    }

    fn progress_silent_for(&self) -> Duration {
        self.base.elapsed().saturating_sub(Duration::from_nanos(
            self.progress_nanos.load(Ordering::Acquire),
        ))
    }
}

/// What Stop watches to tell a protected writer that is still working from
/// one that is stuck: frames handed to it, and cap-muxer reporting.
#[derive(Clone, Default)]
pub(crate) struct WriterProgress(Arc<std::sync::OnceLock<Arc<Liveness>>>);

impl WriterProgress {
    /// Watches `writer`, a guarded one, from now on.
    pub(super) fn follow(&self, writer: &RespawningMuxerSubprocess) {
        if let Some(liveness) = &writer.liveness {
            let _ = self.0.set(liveness.clone());
        }
    }

    /// The code feeding the writer handed it another frame.
    pub(super) fn advanced(&self) {
        if let Some(liveness) = self.0.get() {
            liveness.touch();
        }
    }

    /// How long since the writer last made progress; `None` before it was
    /// followed.
    pub(super) fn silent_for(&self) -> Option<Duration> {
        self.0.get().map(|liveness| liveness.progress_silent_for())
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn started() -> Self {
        let progress = Self::default();
        let _ = progress.0.set(Arc::new(Liveness::new()));
        progress
    }
}

/// A guarded writer's socket: a write blocked past the socket timeout is
/// given up only once cap-muxer has also been silent for `silent_limit`.
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct PatientStream {
    stream: UnixStream,
    liveness: Arc<Liveness>,
    silent_limit: Duration,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Write for PatientStream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        loop {
            match self.stream.write(bytes) {
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) && self.liveness.silent_for() < self.silent_limit => {}
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

pub struct MuxerSubprocess {
    child: Option<Child>,
    stdin: Option<BufWriter<Box<dyn Write + Send>>>,
    guarded: bool,
    liveness: Option<Arc<Liveness>>,
    stderr_thread: Option<JoinHandle<Vec<String>>>,
    stderr_lines: Arc<parking_lot::Mutex<VecDeque<String>>>,
    bin_path: PathBuf,
    config: MuxerSubprocessConfig,
    health_tx: Option<HealthSender>,
    packets_written: Arc<AtomicU64>,
    started_at: Instant,
    crash_reported: Arc<AtomicBool>,
}

#[derive(Debug, thiserror::Error)]
pub enum MuxerSubprocessError {
    #[error("spawn: {0:#}")]
    Spawn(anyhow::Error),
    #[error("subprocess exited during init: {0}")]
    ExitDuringInit(String),
    #[error("write: {0:#}")]
    Write(anyhow::Error),
    #[error("subprocess crashed: {0}")]
    Crashed(String),
    #[error("respawn exhausted after {attempts} attempts")]
    RespawnExhausted { attempts: u32 },
    #[error("recording encoder: {0:#}")]
    Encoder(anyhow::Error),
    #[error("video replay: {0:#}")]
    Replay(anyhow::Error),
    #[error("disk full: {0}")]
    DiskFull(String),
}

#[derive(Debug, thiserror::Error)]
pub enum MuxerSubprocessFinishError {
    #[error("subprocess was reaped with unusable output: {0}")]
    Reaped(#[source] MuxerSubprocessError),
    #[error("subprocess exit is unconfirmed: {0:#}")]
    Unconfirmed(#[source] anyhow::Error),
}

impl MuxerSubprocessFinishError {
    pub fn child_reaped(&self) -> bool {
        matches!(self, Self::Reaped(_))
    }
}

impl MuxerSubprocess {
    pub fn spawn(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        health_tx: Option<HealthSender>,
    ) -> Result<Self, MuxerSubprocessError> {
        Self::spawn_with_guard(bin_path, config, health_tx, None)
    }

    fn spawn_with_guard(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        health_tx: Option<HealthSender>,
        guard: Option<(&WriterGuard, &Arc<Liveness>)>,
    ) -> Result<Self, MuxerSubprocessError> {
        let (guard, liveness) = guard.unzip();
        let mut command = Command::new(&bin_path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .env(
                "CAP_MUXER_LOG",
                std::env::var("CAP_MUXER_LOG").unwrap_or_else(|_| "info".to_string()),
            );
        let liveness = liveness.cloned();
        if let Some(liveness) = &liveness {
            // A new writer is given the same time to report as a first one.
            liveness.touch_alive();
            command.env(
                cap_muxer_protocol::HEARTBEAT_ENV,
                cap_muxer_protocol::WORK_LIMIT_MS.to_string(),
            );
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let input: Option<Box<dyn Write + Send>> = None;
        #[cfg(target_os = "macos")]
        let input: Option<Box<dyn Write + Send>> =
            if let (Some(receiver), Some(liveness)) = (guard, &liveness) {
                let (local, remote) = cap_enc_ffmpeg::h264_packet::worker::packet_channel()
                    .map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
                local
                    .set_write_timeout(Some(WRITER_SILENT_LIMIT))
                    .map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
                command.stdin(Stdio::from(OwnedFd::from(remote)));
                let socket = receiver
                    .socket
                    .try_clone()
                    .map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
                command
                    .env("MallocSpaceEfficient", "1")
                    .arg(cap_enc_ffmpeg::h264_packet::worker::TAIL_ARG)
                    .stdout(Stdio::from(OwnedFd::from(socket)));
                Some(Box::new(PatientStream {
                    stream: local,
                    liveness: liveness.clone(),
                    silent_limit: WRITER_SILENT_LIMIT,
                }))
            } else {
                None
            };
        #[cfg(target_os = "linux")]
        let input: Option<Box<dyn Write + Send>> = if let Some(liveness) = &liveness {
            let (local, remote) =
                UnixStream::pair().map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
            local
                .set_write_timeout(Some(WRITER_SILENT_LIMIT))
                .map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
            command.stdin(Stdio::from(OwnedFd::from(remote)));
            Some(Box::new(PatientStream {
                stream: local,
                liveness: liveness.clone(),
                silent_limit: WRITER_SILENT_LIMIT,
            }))
        } else {
            None
        };
        configure_muxer_command(&mut command);

        let mut child = command.spawn().map_err(|e| {
            MuxerSubprocessError::Spawn(anyhow!("failed to spawn {}: {e}", bin_path.display()))
        })?;

        drop(command);
        let guarded = guard.is_some();
        let stdin = match input {
            Some(input) => input,
            None => {
                let stdin = child.stdin.take().ok_or_else(|| {
                    MuxerSubprocessError::Spawn(anyhow!("subprocess stdin missing"))
                })?;
                #[cfg(windows)]
                if let Some(liveness) = &liveness {
                    match windows_pipe::WindowsPipe::new(&child, stdin, liveness.clone()) {
                        Ok(pipe) => Box::new(pipe) as Box<dyn Write + Send>,
                        Err(error) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(MuxerSubprocessError::Spawn(error.into()));
                        }
                    }
                } else {
                    Box::new(stdin)
                }
                #[cfg(not(windows))]
                Box::new(stdin)
            }
        };
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| MuxerSubprocessError::Spawn(anyhow!("subprocess stderr missing")))?;

        let stderr_lines = Arc::new(parking_lot::Mutex::new(VecDeque::<String>::new()));
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let stderr_thread =
            match spawn_stderr_reader(stderr, stderr_lines.clone(), ready_tx, liveness.clone()) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e);
                }
            };

        // A guarded writer keeps its buffer small, so a frozen reader cannot
        // hold much of a packet back.
        let buffer = if guarded { 32 * 1024 } else { 1024 * 1024 };
        let mut subprocess = Self {
            child: Some(child),
            stdin: Some(BufWriter::with_capacity(buffer, stdin)),
            guarded,
            liveness,
            stderr_thread,
            stderr_lines,
            bin_path,
            config: config.clone(),
            health_tx,
            packets_written: Arc::new(AtomicU64::new(0)),
            started_at: Instant::now(),
            crash_reported: Arc::new(AtomicBool::new(false)),
        };

        let startup_timeout = Duration::from_millis(100);

        let startup_timeout = guard.map_or(startup_timeout, |channel| channel.startup_timeout);
        if let Err(error) = subprocess.send_init_frames(ready_rx, startup_timeout) {
            if !guarded || !matches!(error, MuxerSubprocessError::Write(_)) {
                return Err(error);
            }
            return Err(subprocess.failed_start());
        }

        info!(
            bin_path = %subprocess.bin_path.display(),
            output_dir = %config.output_directory.display(),
            "cap-muxer subprocess spawned"
        );

        Ok(subprocess)
    }

    fn send_init_frames(
        &mut self,
        ready: std::sync::mpsc::Receiver<()>,
        startup_timeout: Duration,
    ) -> Result<(), MuxerSubprocessError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| MuxerSubprocessError::Write(anyhow!("stdin closed")))?;

        if let Some(video) = &self.config.video_init {
            let frame = Frame::InitVideo(InitVideo {
                codec: video.codec.clone(),
                width: video.width,
                height: video.height,
                frame_rate_num: video.frame_rate.0,
                frame_rate_den: video.frame_rate.1,
                time_base_num: video.time_base.0,
                time_base_den: video.time_base.1,
                extradata: video.extradata.clone(),
                segment_duration_ms: video.segment_duration_ms,
            });
            write_frame(stdin, &frame)
                .map_err(|e| MuxerSubprocessError::Write(anyhow!("init_video: {e}")))?;
        }

        if let Some(audio) = &self.config.audio_init {
            let frame = Frame::InitAudio(InitAudio {
                codec: audio.codec.clone(),
                sample_rate: audio.sample_rate,
                channels: audio.channels,
                sample_format: audio.sample_format.clone(),
                time_base_num: audio.time_base.0,
                time_base_den: audio.time_base.1,
                extradata: audio.extradata.clone(),
            });
            write_frame(stdin, &frame)
                .map_err(|e| MuxerSubprocessError::Write(anyhow!("init_audio: {e}")))?;
        }

        let start = Frame::Start(StartParams {
            output_directory: self.config.output_directory.to_string_lossy().to_string(),
            init_segment_name: self.config.init_segment_name.clone(),
            media_segment_pattern: self.config.media_segment_pattern.clone(),
        });
        write_frame(stdin, &start)
            .map_err(|e| MuxerSubprocessError::Write(anyhow!("start: {e}")))?;

        stdin
            .flush()
            .map_err(|e| MuxerSubprocessError::Write(anyhow!("flush after start: {e}")))?;

        if !self.guarded {
            std::thread::sleep(Duration::from_millis(100));
            if let Some(child) = self.child.as_mut()
                && let Ok(Some(status)) = child.try_wait()
            {
                let reason = self.drain_stderr_reason(status);
                return Err(MuxerSubprocessError::ExitDuringInit(reason));
            }
            return Ok(());
        }
        if ready.recv_timeout(startup_timeout).is_ok() {
            return Ok(());
        }
        Err(self.failed_start())
    }

    fn failed_start(&mut self) -> MuxerSubprocessError {
        let Some(child) = self.child.as_mut() else {
            return MuxerSubprocessError::Spawn(anyhow!("missing writer during startup"));
        };
        if !matches!(child.try_wait(), Ok(Some(_))) {
            let _ = child.kill();
        }
        let status = match child.wait() {
            Ok(status) => status,
            Err(error) => return MuxerSubprocessError::Spawn(error.into()),
        };
        let reason = self.drain_stderr_reason(status);
        if status.code() == Some(i32::from(EXIT_DISK_FULL)) {
            self.report_disk_full(&reason);
            return MuxerSubprocessError::DiskFull(reason);
        }
        MuxerSubprocessError::ExitDuringInit(reason)
    }

    fn write_encoded_video(&mut self, packet: &EncodedPacket) -> Result<(), MuxerSubprocessError> {
        self.write_video_packet(
            packet.pts,
            packet.dts,
            packet.duration.max(0) as u64,
            packet.is_keyframe,
            &packet.data,
        )
    }

    pub fn write_video_packet(
        &mut self,
        pts_time_base_units: i64,
        dts_time_base_units: i64,
        duration_time_base_units: u64,
        is_keyframe: bool,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        let mut flags = 0u8;
        if is_keyframe {
            flags |= PACKET_FLAG_KEYFRAME;
        }
        self.write_packet(
            STREAM_INDEX_VIDEO,
            pts_time_base_units,
            dts_time_base_units,
            duration_time_base_units,
            flags,
            data,
        )
    }

    pub fn write_audio_packet(
        &mut self,
        pts_time_base_units: i64,
        dts_time_base_units: i64,
        duration_time_base_units: u64,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        self.write_packet(
            STREAM_INDEX_AUDIO,
            pts_time_base_units,
            dts_time_base_units,
            duration_time_base_units,
            0,
            data,
        )
    }

    fn write_packet(
        &mut self,
        stream_index: u8,
        pts: i64,
        dts: i64,
        duration: u64,
        flags: u8,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| MuxerSubprocessError::Write(anyhow!("stdin closed")))?;

        let packet = Packet {
            stream_index,
            pts,
            dts,
            duration,
            flags,
            data,
        };

        // Flush every packet: anything left in the buffer is lost if the
        // recorder dies, and a dead child only shows up as a write error.
        match write_packet_frame(stdin, &packet).and_then(|()| Ok(stdin.flush()?)) {
            Ok(()) => {
                self.packets_written.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(e @ cap_muxer_protocol::ProtocolError::PayloadTooLarge(..)) if self.guarded => {
                Err(MuxerSubprocessError::Write(e.into()))
            }
            Err(e) => {
                if self.guarded
                    && matches!(&e, cap_muxer_protocol::ProtocolError::Io(error)
                        if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))
                    && let Some(child) = self.child.as_mut()
                {
                    let _ = child.kill();
                }
                let reason = self.on_write_failure(&format!("packet write: {e}"));
                if self.exit_code_if_exited() == Some(EXIT_DISK_FULL as i32) {
                    Err(MuxerSubprocessError::DiskFull(reason))
                } else {
                    Err(MuxerSubprocessError::Crashed(reason))
                }
            }
        }
    }

    fn on_write_failure(&mut self, context: &str) -> String {
        let stderr_tail = self.snapshot_stderr();
        let exit_code = self.exit_code_if_exited();
        let status_str = exit_code
            .map(|c| format!("exit_code={c}"))
            .unwrap_or_else(|| self.reap_if_exited());
        let reason = format!(
            "{context}; exit={status_str}; stderr_tail={:?}",
            stderr_tail.last()
        );
        if exit_code == Some(EXIT_DISK_FULL as i32) {
            self.report_disk_full(&reason);
        } else {
            self.report_crashed(&reason);
        }
        reason
    }

    fn exit_code_if_exited(&mut self) -> Option<i32> {
        if let Some(child) = self.child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            return status.code();
        }
        None
    }

    pub fn disk_full_observed(&mut self) -> bool {
        self.exit_code_if_exited() == Some(EXIT_DISK_FULL as i32)
    }

    fn reap_if_exited(&mut self) -> String {
        match self.child.as_mut() {
            Some(child) => match child.try_wait() {
                Ok(Some(status)) => format!("{status:?}"),
                Ok(None) => "still_alive".to_string(),
                Err(e) => format!("wait_err({e})"),
            },
            None => "already_reaped".to_string(),
        }
    }

    fn drain_stderr_reason(&mut self, status: ExitStatus) -> String {
        let tail = self.snapshot_stderr();
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        format!(
            "exit_code={code} stderr={:?}",
            tail.iter().rev().take(3).rev().cloned().collect::<Vec<_>>()
        )
    }

    fn snapshot_stderr(&self) -> Vec<String> {
        self.stderr_lines.lock().iter().cloned().collect()
    }

    fn report_crashed(&self, reason: &str) {
        if self
            .crash_reported
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        error!(reason, "cap-muxer subprocess crashed");
        if let Some(tx) = &self.health_tx {
            emit_health(
                tx,
                PipelineHealthEvent::MuxerCrashed {
                    reason: reason.to_string(),
                },
            );
        }
    }

    fn report_disk_full(&self, reason: &str) {
        if self
            .crash_reported
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        error!(reason, "cap-muxer subprocess exited with disk full");
        if let Some(tx) = &self.health_tx {
            emit_health(
                tx,
                PipelineHealthEvent::DiskSpaceExhausted { bytes_remaining: 0 },
            );
        }
    }

    pub fn packets_written(&self) -> u64 {
        self.packets_written.load(Ordering::Acquire)
    }

    pub fn uptime(&self) -> Duration {
        self.started_at.elapsed()
    }

    #[doc(hidden)]
    pub fn kill_for_testing(&mut self) -> std::io::Result<()> {
        if let Some(child) = self.child.as_mut() {
            child.kill()?;
            let _ = child.wait();
        }
        Ok(())
    }

    fn reap_after_write_error(mut self, error: MuxerSubprocessError) -> MuxerSubprocessFinishError {
        if let Some(stdin) = self.stdin.take() {
            drop(stdin.into_parts());
        }
        self.finish()
            .err()
            .unwrap_or(MuxerSubprocessFinishError::Reaped(error))
    }

    /// A guarded writer gets `STOP_SILENT_LIMIT` to finish, extended for as
    /// long as it reports progress (a backlog draining to a slow disk).
    fn wait_for_exit(
        child: &mut Child,
        liveness: Option<&Liveness>,
    ) -> std::io::Result<ExitStatus> {
        if let Some(liveness) = liveness {
            let started = Instant::now();
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                if started.elapsed() >= STOP_SILENT_LIMIT
                    && liveness.silent_for() >= STOP_SILENT_LIMIT
                {
                    warn!("cap-muxer did not finish, recovering the uncommitted packets");
                    child.kill()?;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        child.wait()
    }

    pub fn finish(mut self) -> Result<MuxerSubprocessReport, MuxerSubprocessFinishError> {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = write_frame(&mut stdin, &Frame::Finish);
            let _ = stdin.flush();
            if self.guarded {
                // Never retry a flush into a writer that just failed one.
                drop(stdin.into_parts());
            } else {
                drop(stdin);
            }
        }

        let packets = self.packets_written.load(Ordering::Acquire);
        let status = match self.child.as_mut() {
            Some(child) => match Self::wait_for_exit(child, self.liveness.as_deref()) {
                Ok(status) => {
                    drop(self.child.take());
                    status
                }
                Err(error) => {
                    let stderr_tail = self.snapshot_stderr();
                    return Err(MuxerSubprocessFinishError::Unconfirmed(anyhow!(
                        "cap-muxer wait failed: {error}; stderr tail: {:?}",
                        stderr_tail.iter().rev().take(3).collect::<Vec<_>>()
                    )));
                }
            },
            None => {
                return Err(MuxerSubprocessFinishError::Unconfirmed(anyhow!(
                    "cap-muxer child missing during finish"
                )));
            }
        };

        let stderr_tail = if let Some(handle) = self.stderr_thread.take() {
            handle.join().unwrap_or_default()
        } else {
            self.snapshot_stderr()
        };

        let exit_code = status.code();
        let success = matches!(exit_code, Some(0));
        if !success {
            let reason = format!(
                "non-zero exit {:?}: {:?}",
                exit_code,
                stderr_tail.iter().rev().take(3).collect::<Vec<_>>()
            );
            let is_disk_full = exit_code == Some(EXIT_DISK_FULL as i32);
            if is_disk_full {
                self.report_disk_full(&reason);
            } else {
                self.report_crashed(&reason);
            }
            let error = if is_disk_full {
                MuxerSubprocessError::DiskFull(reason)
            } else {
                MuxerSubprocessError::Crashed(reason)
            };
            return Err(MuxerSubprocessFinishError::Reaped(error));
        }

        info!(
            packets,
            uptime_secs = self.started_at.elapsed().as_secs_f64(),
            "cap-muxer subprocess finished cleanly"
        );

        Ok(MuxerSubprocessReport {
            packets_written: packets,
            uptime: self.started_at.elapsed(),
            stderr_tail,
            exit_code,
        })
    }
}

impl Drop for MuxerSubprocess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => {
                    warn!("cap-muxer subprocess being dropped while still running; killing");
                    let _ = child.kill();
                    let _ = child.wait();
                }
                Err(error) => {
                    warn!(%error, "cap-muxer subprocess status is unknown during drop; killing");
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

#[cfg(windows)]
fn configure_muxer_command(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn configure_muxer_command(_command: &mut Command) {}

#[derive(Debug)]
pub struct MuxerSubprocessReport {
    pub packets_written: u64,
    pub uptime: Duration,
    pub stderr_tail: Vec<String>,
    pub exit_code: Option<i32>,
}

fn spawn_stderr_reader(
    stderr: ChildStderr,
    lines: Arc<parking_lot::Mutex<VecDeque<String>>>,
    ready: std::sync::mpsc::SyncSender<()>,
    liveness: Option<Arc<Liveness>>,
) -> Result<JoinHandle<Vec<String>>, MuxerSubprocessError> {
    std::thread::Builder::new()
        .name("cap-muxer-stderr".into())
        .spawn(move || {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(stderr);
            let mut final_lines = Vec::new();
            for line_res in reader.lines() {
                match line_res {
                    Ok(line) if line == cap_muxer_protocol::OUTPUT_READY => {
                        if let Some(liveness) = &liveness {
                            liveness.touch_alive();
                        }
                        let _ = ready.try_send(());
                    }
                    Ok(line) if line == cap_muxer_protocol::HEARTBEAT => {
                        if let Some(liveness) = &liveness {
                            liveness.touch();
                        }
                    }
                    Ok(line) => {
                        debug!(target: "cap_muxer_stderr", "{line}");
                        let mut guard = lines.lock();
                        guard.push_back(line.clone());
                        if guard.len() > STDERR_RING_LIMIT {
                            guard.pop_front();
                        }
                        drop(guard);
                        final_lines.push(line);
                        if final_lines.len() > STDERR_RING_LIMIT * 4 {
                            final_lines.drain(0..STDERR_RING_LIMIT);
                        }
                    }
                    Err(e) => {
                        debug!(target: "cap_muxer_stderr", "read err: {e}");
                        break;
                    }
                }
            }
            final_lines
        })
        .map_err(|e| {
            MuxerSubprocessError::Spawn(anyhow!("failed to spawn cap-muxer-stderr thread: {e}"))
        })
}

/// Restarts a writer that died. Without a `WriterGuard` this is the writer
/// recordings use without protection, unchanged: a dead writer is replaced
/// lazily in a fresh directory and nothing is replayed. With one (protected
/// recording) a dead or frozen writer is reaped, replaced at once and fed
/// every packet since its last complete segment.
pub struct RespawningMuxerSubprocess {
    current: Option<MuxerSubprocess>,
    failed: Option<MuxerSubprocessFinishError>,
    replay: Option<VideoReplay>,
    disk_full_reason: Option<String>,
    guard: Option<WriterGuard>,
    liveness: Option<Arc<Liveness>>,
    packets_written: u64,
    bin_path: PathBuf,
    config: MuxerSubprocessConfig,
    health_tx: Option<HealthSender>,
    respawn_attempts: u32,
    consecutive_fast_failures: u32,
    max_consecutive_fast_failures: u32,
    last_crash_at: Option<Instant>,
    current_spawned_at: Instant,
}

impl RespawningMuxerSubprocess {
    pub fn new(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        health_tx: Option<HealthSender>,
        max_consecutive_fast_failures: u32,
    ) -> Result<Self, MuxerSubprocessError> {
        Self::with_guard(
            bin_path,
            config,
            health_tx,
            max_consecutive_fast_failures,
            None,
        )
    }

    pub(super) fn with_guard(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        health_tx: Option<HealthSender>,
        max_consecutive_fast_failures: u32,
        guard: Option<WriterGuard>,
    ) -> Result<Self, MuxerSubprocessError> {
        if guard.is_none() {
            let current = Some(MuxerSubprocess::spawn(
                bin_path.clone(),
                config.clone(),
                health_tx.clone(),
            )?);
            return Ok(Self {
                current,
                failed: None,
                replay: None,
                disk_full_reason: None,
                guard: None,
                liveness: None,
                packets_written: 0,
                bin_path,
                config,
                health_tx,
                respawn_attempts: 0,
                consecutive_fast_failures: 0,
                max_consecutive_fast_failures,
                last_crash_at: None,
                current_spawned_at: Instant::now(),
            });
        }
        let replay = VideoReplay::for_config(&config).map_err(MuxerSubprocessError::Replay)?;
        if replay.is_some() {
            // A killed first writer may never create the parent for its replacement.
            std::fs::create_dir_all(&config.output_directory)
                .context("creating the video replay directory")
                .map_err(MuxerSubprocessError::Spawn)?;
        }
        let liveness = guard.as_ref().map(|_| Arc::new(Liveness::new()));
        let first = MuxerSubprocess::spawn_with_guard(
            bin_path.clone(),
            config.clone(),
            health_tx.clone(),
            guard.as_ref().zip(liveness.as_ref()),
        );
        let mut writer = Self {
            current: None,
            failed: None,
            replay,
            disk_full_reason: None,
            guard,
            liveness,
            packets_written: 0,
            bin_path,
            config,
            health_tx,
            respawn_attempts: 0,
            consecutive_fast_failures: 0,
            max_consecutive_fast_failures,
            last_crash_at: None,
            current_spawned_at: Instant::now(),
        };
        match first {
            Ok(child) => writer.current = Some(child),

            Err(MuxerSubprocessError::ExitDuringInit(reason)) if writer.replay.is_some() => {
                let failure =
                    MuxerSubprocessFinishError::Reaped(MuxerSubprocessError::Crashed(reason));
                if let Err(error) = writer.restart(writer.config.output_directory.clone(), failure)
                {
                    writer.failed = Some(error);
                    return Err(writer.write_failure());
                }
            }
            Err(error) => return Err(error),
        }
        Ok(writer)
    }

    /// Protected recording's writer with this OS's guard, as the recording
    /// sets it up (macOS: no encoder worker behind the tail socket).
    #[doc(hidden)]
    pub fn protected_for_testing(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        max_consecutive_fast_failures: u32,
    ) -> Result<Self, MuxerSubprocessError> {
        #[cfg(target_os = "macos")]
        let (_worker, socket) =
            UnixStream::pair().map_err(|e| MuxerSubprocessError::Spawn(e.into()))?;
        Self::with_guard(
            bin_path,
            config,
            None,
            max_consecutive_fast_failures,
            Some(WriterGuard {
                #[cfg(target_os = "macos")]
                socket,
                startup_timeout: Duration::from_secs(2),
            }),
        )
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn attach_health_sender(&mut self, tx: HealthSender) {
        if let Some(child) = &mut self.current {
            child.health_tx = Some(tx.clone());
        }
        self.health_tx = Some(tx);
    }

    pub fn write_video_packet(
        &mut self,
        pts: i64,
        dts: i64,
        duration: u64,
        is_keyframe: bool,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        if self.replay.is_none() {
            return self.run_with_respawn(|child| {
                child.write_video_packet(pts, dts, duration, is_keyframe, data)
            });
        }
        self.write_encoded_video(EncodedPacket {
            pts,
            dts,
            duration: i64::try_from(duration).unwrap_or(i64::MAX),
            is_keyframe,
            data: data.to_vec(),
        })
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn dispatch_video(
        &mut self,
        packet: EncodedPacket,
    ) -> Result<(), cap_enc_ffmpeg::h264_packet::EncodePacketError> {
        self.write_encoded_video(packet).map_err(|error| {
            error!(%error, "Unable to deliver encoded video to cap-muxer");
            cap_enc_ffmpeg::h264_packet::EncodePacketError::Encode(ffmpeg::Error::Other {
                errno: ffmpeg::ffi::AVERROR_EXTERNAL,
            })
        })
    }

    pub(super) fn write_encoded_video(
        &mut self,
        packet: EncodedPacket,
    ) -> Result<(), MuxerSubprocessError> {
        self.run_with_respawn(|child| child.write_encoded_video(&packet))?;
        if let (Some(replay), Some(child)) = (&mut self.replay, &self.current) {
            replay.remember(packet, &child.config.output_directory);
        }
        Ok(())
    }

    pub fn write_audio_packet(
        &mut self,
        pts: i64,
        dts: i64,
        duration: u64,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        self.run_with_respawn(|child| child.write_audio_packet(pts, dts, duration, data))
    }

    fn run_with_respawn<F>(&mut self, mut op: F) -> Result<(), MuxerSubprocessError>
    where
        F: FnMut(&mut MuxerSubprocess) -> Result<(), MuxerSubprocessError>,
    {
        if self.guard.is_none() {
            return self.run_unguarded(op);
        }
        loop {
            let Some(current) = self.current.as_mut() else {
                return Err(self.write_failure());
            };
            match op(current) {
                Ok(()) => {
                    self.packets_written += 1;
                    return Ok(());
                }
                Err(error) => {
                    let Some(child) = self.current.take() else {
                        return Err(self.write_failure());
                    };
                    let directory = child.config.output_directory.clone();
                    let failure = child.reap_after_write_error(error);
                    if let Err(terminal) = self.restart(directory, failure) {
                        self.failed = Some(terminal);
                        return Err(self.write_failure());
                    }
                }
            }
        }
    }

    /// The writer without protection, as it has always been.
    fn run_unguarded<F>(&mut self, mut op: F) -> Result<(), MuxerSubprocessError>
    where
        F: FnMut(&mut MuxerSubprocess) -> Result<(), MuxerSubprocessError>,
    {
        if let Some(reason) = &self.disk_full_reason {
            return Err(MuxerSubprocessError::DiskFull(reason.clone()));
        }

        loop {
            let Some(current) = self.current.as_mut() else {
                if self.consecutive_fast_failures > self.max_consecutive_fast_failures {
                    return Err(MuxerSubprocessError::RespawnExhausted {
                        attempts: self.respawn_attempts,
                    });
                }
                self.spawn_new()?;
                continue;
            };

            match op(current) {
                Ok(()) => return Ok(()),
                Err(MuxerSubprocessError::DiskFull(reason)) => {
                    self.disk_full_reason = Some(reason.clone());
                    return Err(MuxerSubprocessError::DiskFull(reason));
                }
                Err(MuxerSubprocessError::Crashed(reason)) => {
                    let uptime = self.current_spawned_at.elapsed();
                    if uptime > RESPAWN_STABILITY_WINDOW {
                        if self.consecutive_fast_failures > 0 {
                            info!(
                                stable_uptime_secs = uptime.as_secs_f64(),
                                previous_fast_failures = self.consecutive_fast_failures,
                                "subprocess proved stable; resetting fast-failure counter"
                            );
                        }
                        self.consecutive_fast_failures = 0;
                    } else {
                        self.consecutive_fast_failures += 1;
                    }
                    warn!(
                        reason,
                        uptime_secs = uptime.as_secs_f64(),
                        consecutive_fast_failures = self.consecutive_fast_failures,
                        max_consecutive_fast_failures = self.max_consecutive_fast_failures,
                        "subprocess write failed; evaluating respawn"
                    );
                    self.current = None;
                    if self.consecutive_fast_failures > self.max_consecutive_fast_failures {
                        return Err(MuxerSubprocessError::RespawnExhausted {
                            attempts: self.respawn_attempts,
                        });
                    }
                    if let Some(last) = self.last_crash_at {
                        let since = last.elapsed();
                        if since < RESPAWN_COOLDOWN {
                            std::thread::sleep(RESPAWN_COOLDOWN.saturating_sub(since));
                        }
                    }
                    self.last_crash_at = Some(Instant::now());
                }
                Err(other) => return Err(other),
            }
        }
    }

    fn spawn_new(&mut self) -> Result<(), MuxerSubprocessError> {
        self.respawn_attempts += 1;
        let mut respawned_config = self.config.clone();
        let respawn_dir_name = format!("respawn-{}", self.respawn_attempts);
        respawned_config.output_directory = self.config.output_directory.join(respawn_dir_name);

        info!(
            attempt = self.respawn_attempts,
            output_dir = %respawned_config.output_directory.display(),
            "respawning cap-muxer subprocess into isolated directory"
        );

        let new = MuxerSubprocess::spawn(
            self.bin_path.clone(),
            respawned_config,
            self.health_tx.clone(),
        )?;
        self.current = Some(new);
        self.current_spawned_at = Instant::now();
        Ok(())
    }

    fn write_failure(&self) -> MuxerSubprocessError {
        use MuxerSubprocessError as Error;
        use MuxerSubprocessFinishError::Reaped;
        match &self.failed {
            Some(Reaped(Error::DiskFull(reason))) => Error::DiskFull(reason.clone()),
            Some(Reaped(Error::RespawnExhausted { attempts })) => Error::RespawnExhausted {
                attempts: *attempts,
            },
            Some(error) => Error::Write(anyhow!("{error:#}")),
            None => Error::Write(anyhow!("no active muxer")),
        }
    }

    fn restart(
        &mut self,
        mut directory: PathBuf,
        mut failure: MuxerSubprocessFinishError,
    ) -> Result<(), MuxerSubprocessFinishError> {
        use MuxerSubprocessFinishError::Reaped;
        let mut replay_failed = false;
        loop {
            let Reaped(MuxerSubprocessError::Crashed(reason)) = &failure else {
                return Err(failure);
            };
            let uptime = self.current_spawned_at.elapsed();
            // A replayed writer counts as recovered only if it also closed a
            // segment: one that gets stuck on the same packet every time
            // would otherwise outlive the stability window forever.
            let committed = self
                .replay
                .as_mut()
                .is_none_or(|replay| replay.committed_since_restart(&directory) > 0);
            if !replay_failed && uptime > RESPAWN_STABILITY_WINDOW && committed {
                self.consecutive_fast_failures = 0;
            } else {
                self.consecutive_fast_failures += 1;
            }
            if self.consecutive_fast_failures > self.max_consecutive_fast_failures {
                return Err(Reaped(MuxerSubprocessError::RespawnExhausted {
                    attempts: self.respawn_attempts,
                }));
            }
            if let Some(last) = self.last_crash_at {
                let cooldown = if self.replay.is_some() {
                    Duration::from_millis(40)
                } else {
                    RESPAWN_COOLDOWN
                };
                std::thread::sleep(cooldown.saturating_sub(last.elapsed()));
            }
            self.last_crash_at = Some(Instant::now());
            self.respawn_attempts += 1;
            let mut config = self.config.clone();
            config.output_directory = config
                .output_directory
                .join(format!("respawn-{}", self.respawn_attempts));
            std::fs::create_dir(&config.output_directory)
                .context("reserving a fresh muxer directory")
                .map_err(|e| Reaped(MuxerSubprocessError::Spawn(e)))?;
            if self.replay.is_some() {
                std::fs::write(config.output_directory.join(REPLAYED_WRITER_MARKER), b"")
                    .context("marking a replayed muxer directory")
                    .map_err(|e| Reaped(MuxerSubprocessError::Spawn(e)))?;
            }
            warn!(
                reason,
                attempt = self.respawn_attempts,
                output_dir = %config.output_directory.display(),
                "Restarting cap-muxer after confirmed exit"
            );
            let mut child = match MuxerSubprocess::spawn_with_guard(
                self.bin_path.clone(),
                config,
                self.health_tx.clone(),
                self.guard.as_ref().zip(self.liveness.as_ref()),
            ) {
                Ok(child) => child,
                Err(MuxerSubprocessError::ExitDuringInit(reason)) if self.replay.is_some() => {
                    failure = Reaped(MuxerSubprocessError::Crashed(reason));
                    replay_failed = true;
                    continue;
                }
                Err(error) => return Err(Reaped(error)),
            };
            if let Some(replay) = &mut self.replay {
                if let Err(error) =
                    replay.prepare_restart(&directory, &child.config.output_directory)
                {
                    child.finish()?;
                    return Err(Reaped(MuxerSubprocessError::Replay(error)));
                }
                if let Err(error) = replay.replay(&mut child) {
                    directory = child.config.output_directory.clone();
                    failure = child.reap_after_write_error(error);
                    replay_failed = true;
                    continue;
                }
            }
            self.current_spawned_at = Instant::now();
            self.current = Some(child);
            return Ok(());
        }
    }

    #[doc(hidden)]
    pub fn kill_for_testing(&mut self) -> std::io::Result<()> {
        self.current
            .as_mut()
            .ok_or_else(|| std::io::Error::other("no active muxer"))?
            .kill_for_testing()
    }

    pub fn finish(mut self) -> Result<MuxerSubprocessReport, MuxerSubprocessFinishError> {
        use MuxerSubprocessFinishError::Reaped;
        if self.guard.is_none() {
            return if let Some(current) = self.current.take() {
                current.finish()
            } else {
                Err(MuxerSubprocessFinishError::Unconfirmed(anyhow!(
                    "no active subprocess at finish"
                )))
            };
        }
        if let Some(error) = self.failed.take() {
            return Err(error);
        }
        // Stop replaces a failed writer at most this often, whatever made it
        // fail.
        let mut restarts = 0;
        loop {
            let Some(current) = self.current.take() else {
                return Err(MuxerSubprocessFinishError::Unconfirmed(anyhow!(
                    "no active subprocess at finish"
                )));
            };
            let directory = current.config.output_directory.clone();
            match current.finish() {
                Ok(mut report) => {
                    if let Some(replay) = &mut self.replay {
                        replay
                            .verify_finished(&directory)
                            .map_err(|e| Reaped(MuxerSubprocessError::Replay(e)))?;
                    }
                    report.packets_written = self.packets_written;
                    return Ok(report);
                }
                Err(_)
                    if self.replay.is_some() && restarts > self.max_consecutive_fast_failures =>
                {
                    return Err(Reaped(MuxerSubprocessError::RespawnExhausted {
                        attempts: self.respawn_attempts,
                    }));
                }
                Err(error) if self.replay.is_some() => {
                    restarts += 1;
                    self.restart(directory, error)?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub fn respawn_attempts(&self) -> u32 {
        self.respawn_attempts
    }

    pub fn is_exhausted(&self) -> bool {
        if self.guard.is_none() {
            return self.current.is_none()
                && self.consecutive_fast_failures > self.max_consecutive_fast_failures;
        }
        matches!(
            self.failed,
            Some(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::RespawnExhausted { .. }
            ))
        )
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(super) fn has_failed(&self) -> bool {
        self.failed.is_some()
    }

    pub fn max_consecutive_fast_failures(&self) -> u32 {
        self.max_consecutive_fast_failures
    }

    #[deprecated(
        note = "Misleading name — returns max_consecutive_fast_failures, not a total respawn cap. Use max_consecutive_fast_failures() instead."
    )]
    pub fn max_respawns(&self) -> u32 {
        self.max_consecutive_fast_failures
    }
}

pub fn feature_enabled() -> bool {
    std::env::var("CAP_OUT_OF_PROCESS_MUXER")
        .ok()
        .filter(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .is_some()
}

pub fn output_path_from_dir(dir: &Path) -> PathBuf {
    dir.to_path_buf()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Writes an executable stand-in script through a child shell: a file
    /// this process wrote could still be open in another test's child between
    /// its fork and exec, and the system refuses to run a file open for
    /// writing ("text file busy").
    fn write_script(path: &Path, contents: &str) {
        let mut shell = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("cat > \"$1\" && chmod 700 \"$1\"")
            .arg("sh")
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        shell
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(shell.wait().unwrap().success());
    }

    fn exited_subprocess(
        exit_code: u8,
        max_failures: u32,
    ) -> (tempfile::TempDir, RespawningMuxerSubprocess) {
        exited_writer(exit_code, max_failures, false)
    }

    /// A writer whose first child has exited with `exit_code`; `guarded` is
    /// the protected recording writer.
    fn exited_writer(
        exit_code: u8,
        max_failures: u32,
        guarded: bool,
    ) -> (tempfile::TempDir, RespawningMuxerSubprocess) {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("muxer");
        let ready = if guarded {
            format!("echo '{}' >&2\n", cap_muxer_protocol::OUTPUT_READY)
        } else {
            String::new()
        };
        write_script(
            &binary,
            &format!(
                "#!/bin/sh\n{ready}while [ ! -f \"$0.exit\" ]; do sleep 0.01; done\nexit {exit_code}\n"
            ),
        );
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        #[cfg(target_os = "macos")]
        let (_sender, receiver) = UnixStream::pair().unwrap();
        let guard = guarded.then(|| WriterGuard {
            #[cfg(target_os = "macos")]
            socket: receiver,
            startup_timeout: Duration::from_secs(2),
        });
        let mut subprocess =
            RespawningMuxerSubprocess::with_guard(binary, config, None, max_failures, guard)
                .unwrap();
        std::fs::write(directory.path().join("muxer.exit"), b"").unwrap();
        let status = subprocess
            .current
            .as_mut()
            .unwrap()
            .child
            .as_mut()
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(status.code(), Some(i32::from(exit_code)));
        (directory, subprocess)
    }

    fn script_subprocess(script: &str) -> (tempfile::TempDir, MuxerSubprocess, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("muxer");
        write_script(&binary, &format!("#!/bin/sh\n{script}\n"));
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        let received = directory.path().join("received");
        let subprocess = MuxerSubprocess::spawn(binary, config, None).unwrap();
        (directory, subprocess, received)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn guarded_writer(
        root: &Path,
        script: &str,
        attempts: u32,
    ) -> Result<RespawningMuxerSubprocess, MuxerSubprocessError> {
        guarded_writer_starting_within(root, script, attempts, Duration::from_millis(240))
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn guarded_writer_starting_within(
        root: &Path,
        script: &str,
        attempts: u32,
        startup_timeout: Duration,
    ) -> Result<RespawningMuxerSubprocess, MuxerSubprocessError> {
        let binary = root.join("writer");
        write_script(&binary, &format!("#!/bin/sh\n{script}\n"));
        let output_directory = root.join("video");
        let config = MuxerSubprocessConfig {
            output_directory,
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: Some(VideoStreamInit {
                codec: "libx264".into(),
                width: 640,
                height: 360,
                frame_rate: (30, 1),
                time_base: (1, 90_000),
                extradata: Vec::new(),
                segment_duration_ms: 2000,
            }),
            audio_init: None,
        };
        #[cfg(target_os = "macos")]
        let (_sender, receiver) = UnixStream::pair().unwrap();
        RespawningMuxerSubprocess::with_guard(
            binary,
            config,
            None,
            attempts,
            Some(WriterGuard {
                #[cfg(target_os = "macos")]
                socket: receiver,
                startup_timeout,
            }),
        )
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn frozen_start_and_dead_replacement_retry_in_fresh_directories() {
        let root = tempfile::tempdir().unwrap();
        let writer = guarded_writer(
            root.path(),
            &format!(
                r#"if [ ! -f "$0.first" ]; then
                touch "$0.first"
                kill -STOP $$
            elif [ ! -f "$0.second" ]; then
                touch "$0.second"
                exit 20
            fi
            echo '{}' >&2
            exec cat >/dev/null"#,
                cap_muxer_protocol::OUTPUT_READY,
            ),
            2,
        )
        .unwrap();
        assert_eq!(writer.respawn_attempts(), 2);
        assert!(root.path().join("video/respawn-2").is_dir());
        assert_eq!(writer.finish().unwrap().packets_written, 0);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn frozen_start_cannot_loop_forever_or_claim_to_be_ready() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            guarded_writer(root.path(), "kill -STOP $$", 1),
            Err(MuxerSubprocessError::RespawnExhausted { attempts: 1 })
        ));
        assert!(!root.path().join("video/respawn-2").exists());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn disk_full_during_start_does_not_consume_restart_attempts() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            guarded_writer(root.path(), &format!("exit {EXIT_DISK_FULL}"), 3),
            Err(MuxerSubprocessError::DiskFull(_))
        ));
        assert!(!root.path().join("video/respawn-1").exists());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn frozen_reader_cannot_hold_a_partial_packet_or_block_stop() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = guarded_writer(
            root.path(),
            &format!(
                "echo '{}' >&2\nkill -STOP $$",
                cap_muxer_protocol::OUTPUT_READY
            ),
            1,
        )
        .unwrap();
        let result = writer.write_video_packet(0, 0, 3000, true, &vec![7; 2 * 1024 * 1024]);
        assert!(matches!(
            result,
            Err(MuxerSubprocessError::RespawnExhausted { attempts: 1 })
        ));
        assert!(writer.finish().unwrap_err().child_reaped());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn frozen_writer_with_an_empty_queue_is_reaped_at_stop() {
        let root = tempfile::tempdir().unwrap();
        let writer = guarded_writer(
            root.path(),
            &format!(
                "echo '{}' >&2\nkill -STOP $$",
                cap_muxer_protocol::OUTPUT_READY
            ),
            0,
        )
        .unwrap();
        assert!(matches!(
            writer.finish(),
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::RespawnExhausted { attempts: 0 }
            ))
        ));
    }

    /// A shell loop that reports progress for `ticks` x 25 ms.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn heartbeats(ticks: u32) -> String {
        format!(
            "i=0; while [ $i -lt {ticks} ]; do echo '{}' >&2; sleep 0.025; i=$((i+1)); done",
            cap_muxer_protocol::HEARTBEAT
        )
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_slow_writer_that_reports_progress_is_waited_for_not_killed() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = guarded_writer_starting_within(
            root.path(),
            &format!(
                "echo '{}' >&2\n( {} ) &\nsleep 1.2\nexec cat >/dev/null",
                cap_muxer_protocol::OUTPUT_READY,
                heartbeats(60)
            ),
            0,
            Duration::from_secs(2),
        )
        .unwrap();
        let started = Instant::now();
        writer
            .write_video_packet(0, 0, 3000, true, &vec![7; 2 * 1024 * 1024])
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(800));
        assert_eq!(writer.respawn_attempts(), 0);
        // The stand-in writes no media, so the replay check at Stop finds no
        // segment for the packet; it exited by itself and was never killed.
        assert!(matches!(
            writer.finish(),
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::Replay(_)
            ))
        ));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn stop_waits_for_a_writer_still_draining_to_a_slow_disk() {
        let root = tempfile::tempdir().unwrap();
        let writer = guarded_writer_starting_within(
            root.path(),
            &format!(
                "echo '{}' >&2\ncat >/dev/null\n{}\nexit 0",
                cap_muxer_protocol::OUTPUT_READY,
                heartbeats(100)
            ),
            0,
            Duration::from_secs(2),
        )
        .unwrap();
        let started = Instant::now();
        let report = writer.finish().unwrap();
        assert_eq!(report.exit_code, Some(0));
        assert!(started.elapsed() >= Duration::from_secs(2));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_writer_that_stops_reporting_mid_write_is_killed() {
        let root = tempfile::tempdir().unwrap();
        let mut writer = guarded_writer_starting_within(
            root.path(),
            &format!(
                "echo '{}' >&2\n{}\nkill -STOP $$",
                cap_muxer_protocol::OUTPUT_READY,
                heartbeats(20)
            ),
            0,
            Duration::from_secs(2),
        )
        .unwrap();
        let started = Instant::now();
        assert!(matches!(
            writer.write_video_packet(0, 0, 3000, true, &vec![7; 2 * 1024 * 1024]),
            Err(MuxerSubprocessError::RespawnExhausted { attempts: 0 })
        ));
        assert!(started.elapsed() >= WRITER_SILENT_LIMIT);
        assert!(started.elapsed() < WRITER_SILENT_LIMIT + Duration::from_secs(2));
    }

    /// A writer that gets stuck again after every replacement (it reports past
    /// the stability window, closes no segment and exits as stuck) uses up its
    /// restarts at Stop instead of being replaced forever.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_writer_stuck_again_after_every_replacement_ends_stop() {
        let root = tempfile::tempdir().unwrap();
        let writer = guarded_writer_starting_within(
            root.path(),
            &format!(
                "echo '{}' >&2\n{}\nexit 70",
                cap_muxer_protocol::OUTPUT_READY,
                heartbeats(230)
            ),
            1,
            Duration::from_secs(2),
        )
        .unwrap();
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(writer.finish().map(|_| ()));
        });
        let result = finished
            .recv_timeout(Duration::from_secs(60))
            .expect("Stop ends");
        assert!(matches!(
            result,
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::RespawnExhausted { .. }
            ))
        ));
        let respawns = || {
            std::fs::read_dir(root.path().join("video"))
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("respawn-"))
                .count()
        };
        let after_stop = respawns();
        assert_eq!(after_stop, 1);
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(respawns(), after_stop, "no writer starts after Stop");
    }

    /// A whole-process pause shorter than the limit (a scheduling or swap
    /// stall under load) is waited for, not taken for a frozen writer.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn a_writer_paused_for_less_than_the_limit_is_waited_for() {
        let root = tempfile::tempdir().unwrap();
        let pause = WRITER_SILENT_LIMIT * 2 / 3;
        let mut writer = guarded_writer_starting_within(
            root.path(),
            &format!(
                "echo '{}' >&2\n( sleep {:.3}; kill -CONT $$ ) &\nkill -STOP $$\nexec cat > /dev/null",
                cap_muxer_protocol::OUTPUT_READY,
                pause.as_secs_f64(),
            ),
            0,
            Duration::from_secs(2),
        )
        .unwrap();
        let started = Instant::now();
        writer
            .write_video_packet(0, 0, 3000, true, &vec![7; 2 * 1024 * 1024])
            .unwrap();
        assert!(started.elapsed() >= pause / 2);
        assert_eq!(writer.respawn_attempts(), 0);
    }

    #[test]
    fn every_packet_reaches_the_child_before_the_next_one_is_written() {
        let (directory, mut subprocess, received) =
            script_subprocess("exec cat > \"$(dirname \"$0\")/received\"");
        let size = |path: &Path| std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let deadline = Instant::now() + Duration::from_secs(5);
        while size(&received) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let after_start = size(&received);
        assert!(after_start > 0, "init and start frames never arrived");
        subprocess
            .write_video_packet(0, 0, 1, true, &[7; 1000])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while size(&received) < after_start + 1000 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            size(&received) >= after_start + 1000,
            "a written packet stayed in the recorder's buffer"
        );
        drop(subprocess);
        drop(directory);
    }

    #[test]
    fn a_dead_child_is_reported_on_the_next_packet() {
        let (_directory, mut subprocess, _) = script_subprocess("sleep 0.3; exit 3");
        let child = subprocess.child.as_mut().unwrap();
        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(3));
        assert!(matches!(
            subprocess.write_video_packet(0, 0, 1, true, &[7; 1000]),
            Err(MuxerSubprocessError::Crashed(_))
        ));
    }

    #[test]
    fn disk_full_stays_terminal_and_finish_confirms_shutdown() {
        let (_directory, mut subprocess) = exited_subprocess(EXIT_DISK_FULL, 2);
        let error = subprocess
            .write_video_packet(0, 0, 1, true, &vec![0; 2 * 1024 * 1024])
            .unwrap_err();
        assert!(matches!(error, MuxerSubprocessError::DiskFull(_)));

        for _ in 0..3 {
            assert!(matches!(
                subprocess.write_video_packet(1, 1, 1, false, &[0]),
                Err(MuxerSubprocessError::DiskFull(_))
            ));
            assert!(matches!(
                subprocess.write_audio_packet(1, 1, 1, &[0]),
                Err(MuxerSubprocessError::DiskFull(_))
            ));
        }
        assert_eq!(subprocess.respawn_attempts(), 0);

        let error = subprocess.finish().unwrap_err();
        assert!(error.child_reaped());
        assert!(matches!(
            error,
            MuxerSubprocessFinishError::Reaped(MuxerSubprocessError::DiskFull(_))
        ));
    }

    #[test]
    fn exhausted_restart_budget_stays_terminal_at_stop() {
        let (_directory, mut subprocess) = exited_writer(3, 0, true);
        for _ in 0..2 {
            assert!(matches!(
                subprocess.write_video_packet(0, 0, 1, true, &[7; 1000]),
                Err(MuxerSubprocessError::RespawnExhausted { attempts: 0 })
            ));
            assert!(subprocess.is_exhausted());
        }
        assert!(matches!(
            subprocess.finish(),
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::RespawnExhausted { attempts: 0 }
            ))
        ));
    }

    #[test]
    fn failed_replacement_leaves_the_interrupted_segment_available_for_recovery() {
        let (directory, mut subprocess) = exited_writer(3, 2, true);
        let video = directory.path().join("video");
        std::fs::create_dir(&video).unwrap();
        let pending = video.join("segment_001.m4s.tmp");
        std::fs::write(&pending, b"interrupted").unwrap();
        subprocess.replay = Some(VideoReplay::default());
        subprocess.bin_path = directory.path().join("unavailable");
        assert!(matches!(
            subprocess.finish(),
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::Spawn(_)
            ))
        ));
        assert_eq!(std::fs::read(pending).unwrap(), b"interrupted");
    }

    #[test]
    fn never_reuses_an_occupied_replacement_directory() {
        let (directory, mut subprocess) = exited_writer(3, 2, true);
        let occupied = directory.path().join("video/respawn-1");
        std::fs::create_dir_all(&occupied).unwrap();
        let original = occupied.join("init.mp4");
        std::fs::write(&original, b"previous recording").unwrap();
        assert!(
            subprocess
                .write_video_packet(0, 0, 1, true, &[7; 1000])
                .is_err()
        );
        assert!(
            subprocess
                .write_video_packet(1, 1, 1, false, &[8; 1000])
                .is_err()
        );
        assert_eq!(subprocess.respawn_attempts(), 1);
        assert!(matches!(
            subprocess.finish(),
            Err(MuxerSubprocessFinishError::Reaped(
                MuxerSubprocessError::Spawn(_)
            ))
        ));
        assert_eq!(std::fs::read(original).unwrap(), b"previous recording");
    }

    #[test]
    fn missing_child_does_not_claim_confirmed_shutdown() {
        let (_directory, mut subprocess) = exited_subprocess(EXIT_DISK_FULL, 2);
        drop(subprocess.current.take());
        let error = subprocess.finish().unwrap_err();
        assert!(!error.child_reaped());
        assert!(matches!(error, MuxerSubprocessFinishError::Unconfirmed(_)));
    }
}
