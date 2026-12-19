use super::{PipelineHealthEvent, SharedHealthSender, protected::QueuedFrame};
use anyhow::{Context, Result, ensure};
use cap_enc_ffmpeg::h264_packet::{
    EncodedPacket,
    worker::{Config, Frames, Stream, Worker, WritableFrame},
};
use std::{
    collections::VecDeque,
    os::unix::net::UnixStream,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) enum Input {
    Shared(u8),
    Surface(QueuedFrame),
}

impl Input {
    fn submit(&self, worker: &mut Worker, pts: i64) -> Result<Vec<EncodedPacket>> {
        Ok(match self {
            Self::Shared(index) => worker.submit(Some((*index, pts)))?,
            Self::Surface(frame) => worker.submit_surface(&frame.sample, pts, frame.reusable)?,
        })
    }
}

pub(super) struct Encoder {
    binary: PathBuf,
    config: Config,
    pub stream: Stream,
    pub recovery_timeout: Duration,
    worker: Option<Worker>,
    tail: UnixStream,
    frames: Option<Frames>,
    pending: VecDeque<(Input, i64)>,
    first_pts: Option<i64>,
    last_pts: Option<i64>,
    needs_keyframe: bool,
    health: SharedHealthSender,
    stable_since: Instant,
    attempts: u32,
    limit: u32,
}

const STARTUP_DEADLINE: Duration = Duration::from_secs(8);
const FIRST_LAUNCH: Duration = Duration::from_secs(4);
const SHARED_LAUNCH: Duration = Duration::from_millis(1500);

fn is_timeout(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

impl Encoder {
    pub fn start(
        binary: PathBuf,
        mut config: Config,
        health: SharedHealthSender,
        limit: u32,
        tail: UnixStream,
        startup_budget: Duration,
    ) -> Result<Self> {
        config.prefer_surfaces();
        let mut frames = (!config.uses_surfaces())
            .then(|| Frames::create(&config))
            .transpose()?;
        let startup = Instant::now();
        let deadline = startup + STARTUP_DEADLINE;
        let spawn = |config: &Config, frames: Option<&Frames>, most: Duration| {
            let left = deadline.saturating_duration_since(Instant::now()).min(most);
            if left.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "encoder startup took too long",
                ));
            }
            Worker::spawn_with_timeout(&binary, config, &tail, frames, left)
        };
        // The worker starts while the take already records, so one that fails
        // or hangs during startup falls through under one deadline within
        // Stop's 10 s bound and reports as a rebuild.
        let mut replaced = false;
        let (worker, stream) = spawn(&config, frames.as_ref(), FIRST_LAUNCH)
            .or_else(|error| {
                replaced = true;
                if !config.uses_surfaces() || is_timeout(&error) {
                    return Err(error);
                }
                tracing::warn!(%error, "Retrying encoder startup with shared video frames");
                config.use_shared_frames();
                frames = Some(Frames::create(&config)?);
                spawn(&config, frames.as_ref(), SHARED_LAUNCH)
            })
            .or_else(|error| {
                tracing::warn!(%error, "Retrying encoder startup with software H.264");
                config.use_software();
                if frames.is_none() {
                    frames = Some(Frames::create(&config)?);
                }
                spawn(&config, frames.as_ref(), STARTUP_DEADLINE)
            })?;
        if stream.codec == "libx264" {
            config.use_software();
        }
        if replaced {
            health.emit(PipelineHealthEvent::EncoderRebuilt {
                backend: stream.codec.clone(),
                attempt: 1,
            });
        }
        Ok(Self {
            binary,
            config,
            stream,
            recovery_timeout: Worker::recovery_timeout(startup.elapsed()).min(startup_budget),
            worker: Some(worker),
            tail,
            frames,
            pending: VecDeque::new(),
            first_pts: None,
            last_pts: None,
            needs_keyframe: true,
            health,
            stable_since: Instant::now(),
            attempts: 0,
            limit,
        })
    }

    pub fn uses_surfaces(&self) -> bool {
        self.config.uses_surfaces()
    }

    pub fn acquire(&mut self) -> Result<(u8, WritableFrame<'_>)> {
        let frames = self
            .frames
            .as_mut()
            .context("Missing encoder shared frame pool")?;
        let held = self
            .worker
            .as_ref()
            .context("Encoder is unavailable")?
            .held();
        let mut busy = self
            .pending
            .iter()
            .fold(held, |mask, (input, _)| match input {
                Input::Shared(index) => mask | (1 << index),
                Input::Surface(_) => mask,
            });
        // Keeping the first slot mapped avoids faulting every input page into
        // the encoder again. Only delayed output needs a separate replay copy.
        if held & 1 == 0
            && let Some((Input::Shared(index), _)) = self.pending.back_mut()
            && *index == 0
            && let Some(backup) = frames.preserve_first(busy)?
        {
            *index = backup;
            busy &= !1;
        }
        Ok(frames.acquire(busy)?)
    }

    pub fn encode(&mut self, input: Input, timestamp: Duration) -> Result<Vec<EncodedPacket>> {
        let pts = self
            .stream
            .pts(timestamp, &mut self.first_pts, self.last_pts);
        self.last_pts = Some(pts);
        self.pending.push_back((input, pts));
        self.exchange(false)
    }

    pub fn finish(&mut self) -> Result<Vec<EncodedPacket>> {
        self.exchange(true)
    }

    pub fn acknowledge_finish(&mut self) {
        if let Some(worker) = &mut self.worker
            && let Err(error) = worker.acknowledge_finish()
        {
            tracing::debug!(%error, "Encoder exited after handing off its last packets");
        }
    }

    fn exchange(&mut self, finishing: bool) -> Result<Vec<EncodedPacket>> {
        let mut replay = false;
        loop {
            match self.submit(finishing, replay) {
                Ok(packets) => {
                    if !packets.is_empty() {
                        self.needs_keyframe = false;
                        self.pending.drain(..packets.len());
                    }
                    if replay {
                        self.health.emit(PipelineHealthEvent::EncoderRebuilt {
                            backend: self.stream.codec.clone(),
                            attempt: self.attempts,
                        });
                    }
                    return Ok(packets);
                }
                Err(error) => {
                    drop(self.worker.take());
                    if !replay && self.stable_since.elapsed() >= Duration::from_secs(30) {
                        self.attempts = 0;
                    }
                    let mut failure = error;
                    loop {
                        if self.attempts >= self.limit {
                            return Err(failure.context("Encoder restart limit reached"));
                        }
                        self.attempts += 1;
                        tracing::warn!(error = %failure, attempt = self.attempts, pending = self.pending.len(), "Restarting recording encoder");
                        let restart = Instant::now();
                        match Worker::spawn_with_timeout(
                            &self.binary,
                            &self.config,
                            &self.tail,
                            self.frames.as_ref(),
                            self.recovery_timeout,
                        ) {
                            Ok((worker, stream)) => {
                                ensure!(
                                    stream == self.stream,
                                    "Replacement encoder changed the H.264 stream"
                                );
                                tracing::info!(
                                    restart_ms = restart.elapsed().as_secs_f64() * 1000.0,
                                    deadline_ms = self.recovery_timeout.as_millis() as u64,
                                    attempt = self.attempts,
                                    "Recording encoder replaced"
                                );
                                self.worker = Some(worker);
                                break;
                            }
                            Err(error) => failure = error.into(),
                        }
                    }
                    self.stable_since = Instant::now();
                    self.needs_keyframe = true;
                    replay = true;
                }
            }
        }
    }

    fn submit(&mut self, finishing: bool, replay: bool) -> Result<Vec<EncodedPacket>> {
        let worker = self.worker.as_mut().context("Encoder is unavailable")?;
        let mut packets = Vec::new();
        if replay {
            for (input, pts) in &self.pending {
                packets.extend(input.submit(worker, *pts)?);
            }
        } else if !finishing {
            let (input, pts) = self.pending.back().context("Missing pending frame")?;
            packets = input.submit(worker, *pts)?;
        }
        if finishing {
            packets.extend(worker.submit(None)?);
        }
        ensure!(
            packets.len() <= self.pending.len()
                && packets
                    .iter()
                    .zip(&self.pending)
                    .all(|(packet, (_, pts))| packet.pts == *pts),
            "Encoder output skipped or reordered a frame"
        );
        ensure!(
            !self.needs_keyframe || packets.first().is_none_or(|p| p.is_keyframe),
            "Encoder resumed without a keyframe"
        );
        let waiting = self.pending.len() - packets.len();
        ensure!(
            !finishing || waiting == 0,
            "Encoder stopped with {waiting} frames missing"
        );
        ensure!(
            waiting <= self.frames.as_ref().map_or(1, Frames::pending_limit),
            "Encoder exceeded the pending frame limit"
        );
        Ok(packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_enc_ffmpeg::h264::H264Preset;
    use cap_media_info::{RawVideoFormat, VideoInfo};
    use std::os::unix::fs::PermissionsExt;

    fn write_script(dir: &std::path::Path, body: &str) -> PathBuf {
        let path = dir.join("fake-worker.sh");
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    fn test_config() -> Config {
        let info = VideoInfo::from_raw(RawVideoFormat::Nv12, 640, 360, 30);
        Config::new(info, H264Preset::Medium, 0.3, None).unwrap()
    }

    #[test]
    fn startup_caps_shared_fallback_and_still_tries_software() {
        let dir = tempfile::tempdir().unwrap();
        let count_file = dir.path().join("calls");
        let script = write_script(
            dir.path(),
            &format!(
                "#!/bin/sh\nprintf x >> '{}'\nn=$(wc -c < '{}')\nif [ \"$n\" -eq 2 ]; then exec sleep 30; fi\nexit 1\n",
                count_file.display(),
                count_file.display()
            ),
        );
        let (tail, _peer) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let result = Encoder::start(
            script,
            test_config(),
            SharedHealthSender::new(),
            3,
            tail,
            Duration::from_secs(1),
        );
        let elapsed = started.elapsed();
        assert!(result.is_err());
        let calls = std::fs::read_to_string(&count_file).unwrap().len();
        assert_eq!(calls, 3, "expected surfaces, shared, and software attempts");
        assert!(
            elapsed >= Duration::from_millis(1300) && elapsed < Duration::from_secs(5),
            "expected shared fallback capped at ~1.5s, got {elapsed:?}"
        );
    }

    #[test]
    fn startup_skips_shared_fallback_after_first_launch_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let count_file = dir.path().join("calls");
        let script = write_script(
            dir.path(),
            &format!(
                "#!/bin/sh\nprintf x >> '{}'\nn=$(wc -c < '{}')\nif [ \"$n\" -eq 1 ]; then exec sleep 30; fi\nexit 1\n",
                count_file.display(),
                count_file.display()
            ),
        );
        let (tail, _peer) = UnixStream::pair().unwrap();
        let started = Instant::now();
        let result = Encoder::start(
            script,
            test_config(),
            SharedHealthSender::new(),
            3,
            tail,
            Duration::from_secs(1),
        );
        let elapsed = started.elapsed();
        assert!(result.is_err());
        let calls = std::fs::read_to_string(&count_file).unwrap().len();
        assert_eq!(
            calls, 2,
            "expected shared fallback to be skipped after timeout"
        );
        assert!(
            elapsed >= Duration::from_millis(3800) && elapsed < Duration::from_secs(7),
            "expected first launch timeout (~4s) followed by immediate software attempt, got {elapsed:?}"
        );
    }
}
