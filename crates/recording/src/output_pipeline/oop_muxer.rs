use crate::output_pipeline::core::{HealthSender, PipelineHealthEvent, emit_health};
use anyhow::{Context, Result, anyhow};
use cap_muxer_protocol::{
    Frame, InitAudio, InitVideo, PACKET_FLAG_KEYFRAME, Packet, ProtocolError, STREAM_INDEX_AUDIO,
    STREAM_INDEX_VIDEO, StartParams, read_frame, write_frame, write_packet as write_packet_frame,
};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    collections::VecDeque,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tracing::{debug, error, info, warn};

pub const ENV_BIN_PATH: &str = "CAP_MUXER_BIN";
const STDERR_RING_LIMIT: usize = 128;
const INIT_READY_TIMEOUT: Duration = Duration::from_secs(10);
const INIT_EXIT_GRACE: Duration = Duration::from_secs(1);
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

pub struct MuxerSubprocess {
    child: Option<Child>,
    stdin: Option<BufWriter<ChildStdin>>,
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
        Self::spawn_with_ready_timeout(bin_path, config, health_tx, INIT_READY_TIMEOUT)
    }

    fn spawn_with_ready_timeout(
        bin_path: PathBuf,
        config: MuxerSubprocessConfig,
        health_tx: Option<HealthSender>,
        ready_timeout: Duration,
    ) -> Result<Self, MuxerSubprocessError> {
        let mut command = Command::new(&bin_path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env(
                "CAP_MUXER_LOG",
                std::env::var("CAP_MUXER_LOG").unwrap_or_else(|_| "info".to_string()),
            );
        configure_muxer_command(&mut command);

        let mut child = command.spawn().map_err(|e| {
            MuxerSubprocessError::Spawn(anyhow!("failed to spawn {}: {e}", bin_path.display()))
        })?;

        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MuxerSubprocessError::Spawn(anyhow!(
                "subprocess stdin missing"
            )));
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MuxerSubprocessError::Spawn(anyhow!(
                "subprocess stdout missing"
            )));
        };
        let Some(stderr) = child.stderr.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(MuxerSubprocessError::Spawn(anyhow!(
                "subprocess stderr missing"
            )));
        };

        let stderr_lines = Arc::new(parking_lot::Mutex::new(VecDeque::<String>::new()));
        let stderr_thread = match spawn_stderr_reader(stderr, stderr_lines.clone()) {
            Ok(handle) => Some(handle),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };

        let mut subprocess = Self {
            child: Some(child),
            stdin: Some(BufWriter::with_capacity(1024 * 1024, stdin)),
            stderr_thread,
            stderr_lines,
            bin_path,
            config: config.clone(),
            health_tx,
            packets_written: Arc::new(AtomicU64::new(0)),
            started_at: Instant::now(),
            crash_reported: Arc::new(AtomicBool::new(false)),
        };

        subprocess.send_init_frames(stdout, ready_timeout)?;

        info!(
            bin_path = %subprocess.bin_path.display(),
            output_dir = %config.output_directory.display(),
            "cap-muxer subprocess spawned"
        );

        Ok(subprocess)
    }

    fn write_init_frames(&mut self) -> Result<(), anyhow::Error> {
        let stdin = self.stdin.as_mut().ok_or_else(|| anyhow!("stdin closed"))?;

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
            write_frame(stdin, &frame).map_err(|e| anyhow!("init_video: {e}"))?;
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
            write_frame(stdin, &frame).map_err(|e| anyhow!("init_audio: {e}"))?;
        }

        let start = Frame::Start(StartParams {
            output_directory: self.config.output_directory.to_string_lossy().to_string(),
            init_segment_name: self.config.init_segment_name.clone(),
            media_segment_pattern: self.config.media_segment_pattern.clone(),
        });
        write_frame(stdin, &start).map_err(|e| anyhow!("start: {e}"))?;

        stdin
            .flush()
            .map_err(|e| anyhow!("flush after start: {e}"))?;

        Ok(())
    }

    fn send_init_frames(
        &mut self,
        stdout: ChildStdout,
        ready_timeout: Duration,
    ) -> Result<(), MuxerSubprocessError> {
        if let Err(write_err) = self.write_init_frames() {
            drop(stdout);
            let (status, stderr) = self.reap_failed_init_child(INIT_EXIT_GRACE);
            if status.is_some() {
                return Err(init_exit_error(
                    status,
                    &stderr,
                    Some(&format!("write failed: {write_err}")),
                ));
            }
            return Err(MuxerSubprocessError::Write(write_err));
        }

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<Frame, ProtocolError>>(1);
        // A dedicated reader thread avoids platform-specific non-blocking pipe
        // APIs across macOS/Linux/Windows and drops stdout right after reading
        // the single Ready frame.
        let ready_thread = std::thread::Builder::new()
            .name("cap-muxer-ready".into())
            .spawn(move || {
                let mut stdout = stdout;
                let result = read_frame(&mut stdout);
                drop(stdout);
                let _ = ready_tx.send(result);
            })
            .map_err(|e| {
                let _ = self.reap_failed_init_child(Duration::ZERO);
                MuxerSubprocessError::Spawn(anyhow!("failed to spawn cap-muxer-ready thread: {e}"))
            })?;

        match ready_rx.recv_timeout(ready_timeout) {
            Ok(Ok(Frame::Ready)) => {
                let _ = ready_thread.join();
                Ok(())
            }
            Ok(Err(ProtocolError::Io(ref err)))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                let _ = ready_thread.join();
                let (status, stderr) = self.reap_failed_init_child(INIT_EXIT_GRACE);
                Err(init_exit_error(status, &stderr, None))
            }
            Ok(Ok(frame)) => {
                let _ = ready_thread.join();
                let (status, stderr) = self.reap_failed_init_child(Duration::ZERO);
                Err(init_exit_error(
                    status,
                    &stderr,
                    Some(&format!(
                        "unexpected frame kind {:#x} during ready handshake",
                        frame.kind()
                    )),
                ))
            }
            Ok(Err(err)) => {
                let _ = ready_thread.join();
                let (status, stderr) = self.reap_failed_init_child(Duration::ZERO);
                Err(init_exit_error(
                    status,
                    &stderr,
                    Some(&format!("invalid ready handshake: {err}")),
                ))
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {
                let (status, stderr) = self.reap_failed_init_child(Duration::ZERO);
                drop(ready_thread);
                Err(init_exit_error(
                    status,
                    &stderr,
                    Some(&format!(
                        "timed out after {}ms waiting for ready handshake",
                        ready_timeout.as_millis()
                    )),
                ))
            }
        }
    }

    fn reap_failed_init_child(
        &mut self,
        wait_grace: Duration,
    ) -> (Option<ExitStatus>, Vec<String>) {
        drop(self.stdin.take());
        let mut killed = false;
        let status = self.child.take().and_then(|mut child| {
            let deadline = Instant::now() + wait_grace;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Some(status),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Ok(None) | Err(_) => {
                        killed = true;
                        let _ = child.kill();
                        return child.wait().ok();
                    }
                }
            }
        });
        let stderr_tail = if killed {
            drop(self.stderr_thread.take());
            self.snapshot_stderr()
        } else if let Some(handle) = self.stderr_thread.take() {
            handle.join().unwrap_or_default()
        } else {
            self.snapshot_stderr()
        };
        (status, stderr_tail)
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
            Err(e) => {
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

    pub fn finish(mut self) -> Result<MuxerSubprocessReport, MuxerSubprocessFinishError> {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = write_frame(&mut stdin, &Frame::Finish);
            let _ = stdin.flush();
            drop(stdin);
        }

        let packets = self.packets_written.load(Ordering::Acquire);
        let status = match self.child.as_mut() {
            Some(child) => match child.wait() {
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

fn init_exit_error(
    status: Option<ExitStatus>,
    stderr: &[String],
    detail: Option<&str>,
) -> MuxerSubprocessError {
    let exit_code = status.as_ref().and_then(ExitStatus::code);
    let code = exit_code.map(|c| c.to_string()).unwrap_or_else(|| {
        if status.is_some() {
            "signal".to_string()
        } else {
            "unknown".to_string()
        }
    });
    let tail: Vec<&String> = stderr.iter().rev().take(3).rev().collect();
    let reason = match detail {
        Some(detail) => format!("{detail}; exit_code={code} stderr={tail:?}"),
        None => format!("exit_code={code} stderr={tail:?}"),
    };
    if exit_code == Some(EXIT_DISK_FULL as i32) {
        MuxerSubprocessError::DiskFull(reason)
    } else {
        MuxerSubprocessError::ExitDuringInit(reason)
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
) -> Result<JoinHandle<Vec<String>>, MuxerSubprocessError> {
    std::thread::Builder::new()
        .name("cap-muxer-stderr".into())
        .spawn(move || {
            use std::io::{BufRead, BufReader};
            let reader = BufReader::new(stderr);
            let mut final_lines = Vec::new();
            for line_res in reader.lines() {
                match line_res {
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

pub struct RespawningMuxerSubprocess {
    current: Option<MuxerSubprocess>,
    disk_full_reason: Option<String>,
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
        let current = Some(MuxerSubprocess::spawn(
            bin_path.clone(),
            config.clone(),
            health_tx.clone(),
        )?);
        Ok(Self {
            current,
            disk_full_reason: None,
            bin_path,
            config,
            health_tx,
            respawn_attempts: 0,
            consecutive_fast_failures: 0,
            max_consecutive_fast_failures,
            last_crash_at: None,
            current_spawned_at: Instant::now(),
        })
    }

    pub fn write_video_packet(
        &mut self,
        pts: i64,
        dts: i64,
        duration: u64,
        is_keyframe: bool,
        data: &[u8],
    ) -> Result<(), MuxerSubprocessError> {
        self.run_with_respawn(|child| {
            child.write_video_packet(pts, dts, duration, is_keyframe, data)
        })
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

    pub fn finish(mut self) -> Result<MuxerSubprocessReport, MuxerSubprocessFinishError> {
        if let Some(current) = self.current.take() {
            current.finish()
        } else {
            Err(MuxerSubprocessFinishError::Unconfirmed(anyhow!(
                "no active subprocess at finish"
            )))
        }
    }

    pub fn respawn_attempts(&self) -> u32 {
        self.respawn_attempts
    }

    pub fn is_exhausted(&self) -> bool {
        self.current.is_none()
            && self.consecutive_fast_failures > self.max_consecutive_fast_failures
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
    use std::os::unix::fs::PermissionsExt;

    fn ready_frame_shell_command() -> String {
        let mut bytes = Vec::with_capacity(16);
        write_frame(&mut bytes, &Frame::Ready).unwrap();
        let escaped: String = bytes.iter().map(|b| format!("\\{b:03o}")).collect();
        format!("printf '{escaped}'")
    }

    fn exited_subprocess(
        exit_code: u8,
        max_failures: u32,
    ) -> (tempfile::TempDir, RespawningMuxerSubprocess) {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("muxer");
        let ready = ready_frame_shell_command();
        std::fs::write(
            &binary,
            format!(
                "#!/bin/sh\n{ready}\nwhile [ ! -f \"$0.exit\" ]; do sleep 0.01; done\nexit {exit_code}\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        let mut subprocess =
            RespawningMuxerSubprocess::new(binary, config, None, max_failures).unwrap();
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
        let ready = ready_frame_shell_command();
        std::fs::write(&binary, format!("#!/bin/sh\n{ready}\n{script}\n")).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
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
    fn missing_child_does_not_claim_confirmed_shutdown() {
        let (_directory, mut subprocess) = exited_subprocess(EXIT_DISK_FULL, 2);
        drop(subprocess.current.take());
        let error = subprocess.finish().unwrap_err();
        assert!(!error.child_reaped());
        assert!(matches!(error, MuxerSubprocessFinishError::Unconfirmed(_)));
    }

    #[test]
    fn early_exit_without_ready_fails_immediately_with_stderr() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("failing-muxer");
        std::fs::write(
            &binary,
            "#!/bin/sh\necho 'cap-muxer init error: simulated failure' >&2\nexit 30\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        let err = MuxerSubprocess::spawn(binary, config, None)
            .err()
            .expect("failing muxer must fail spawn");
        match err {
            MuxerSubprocessError::ExitDuringInit(reason) => {
                assert!(reason.contains("exit_code=30"), "{reason}");
                assert!(reason.contains("simulated failure"), "{reason}");
            }
            other => panic!("expected ExitDuringInit, got {other:?}"),
        }
    }

    #[test]
    fn stray_stdout_bytes_are_rejected_as_invalid_ready_handshake() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("noisy-muxer");
        std::fs::write(
            &binary,
            "#!/bin/sh\necho 'accidental log line on stdout'\nexec sleep 10\n",
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        let err = MuxerSubprocess::spawn(binary, config, None)
            .err()
            .expect("stray stdout must fail handshake");
        match err {
            MuxerSubprocessError::ExitDuringInit(reason) => {
                assert!(reason.contains("invalid ready handshake"), "{reason}");
            }
            other => panic!("expected ExitDuringInit, got {other:?}"),
        }
    }

    #[test]
    fn hung_muxer_times_out_waiting_for_ready_handshake() {
        let directory = tempfile::tempdir().unwrap();
        let binary = directory.path().join("hung-muxer");
        std::fs::write(&binary, "#!/bin/sh\nexec sleep 10\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = MuxerSubprocessConfig {
            output_directory: directory.path().join("video"),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
            video_init: None,
            audio_init: None,
        };
        let err = MuxerSubprocess::spawn_with_ready_timeout(
            binary,
            config,
            None,
            Duration::from_millis(80),
        )
        .err()
        .expect("hung muxer must time out");
        match err {
            MuxerSubprocessError::ExitDuringInit(reason) => {
                assert!(reason.contains("timed out"), "{reason}");
            }
            other => panic!("expected ExitDuringInit, got {other:?}"),
        }
    }
}
