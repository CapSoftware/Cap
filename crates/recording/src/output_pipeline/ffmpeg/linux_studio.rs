use super::super::core::{BlockingThreadFinish, wait_for_writer_thread_finish};
use super::{
    FFmpegVideoFrame, FrameDropTracker, SegmentedVideoMuxerConfig, get_muxer_buffer_size,
    send_segmented_frame_with_timeout,
};
use crate::{
    AudioFrame, AudioMuxer, DiskSpaceMonitor, HealthSender, Muxer, PipelineBuildScope,
    SharedHealthSender, SharedPauseState, TaskPool, VideoMuxer,
    oop_muxer::{
        MuxerSubprocessConfig, RespawningMuxerSubprocess, VideoStreamInit, WriterGuard,
        WriterProgress,
    },
};
use anyhow::{Context, Result, ensure};
use cap_enc_ffmpeg::{fragment_manifest::FragmentManifestTracker, h264::H264EncoderBuilder};
use cap_media_info::{AudioInfo, VideoInfo};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread::JoinHandle,
    time::Duration,
};

type Picture = (ffmpeg::frame::Video, Duration);

/// How long the first frame waits for the writer to open its encoder and
/// start cap-muxer.
const WRITER_START_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a frame waits for room in the encoder's queue before it is
/// dropped. Longer than the in-process writer's stall budget: the frames here
/// already count against the protected recording's copy budget, which drops
/// on its own while the encoder is behind, so a second drop here would stack
/// on the first and leave longer gaps than recording without protection.
const ENCODER_QUEUE_WAIT: Duration = Duration::from_secs(1);

/// How long the next frame waits for the encoder: `ENCODER_QUEUE_WAIT`, but
/// only the in-process writer's stall budget after a frame waited that long
/// in vain, until one gets through again. An encoder that is only behind
/// still gets the long wait; one that cannot take a frame in a second (a disk
/// that barely moves) is treated as without protection, so Stop drains the
/// queued frames about as fast.
fn encoder_queue_wait(last_timed_out: bool) -> Duration {
    if last_timed_out {
        Duration::from_millis(crate::STALL_BUDGET_MS)
    } else {
        ENCODER_QUEUE_WAIT
    }
}

/// How long Stop waits for the writer once it makes no progress: no frame
/// handed to it and no word from cap-muxer. A writer still draining to a slow
/// disk keeps reporting and is waited for.
const STOP_SILENT_LIMIT: Duration = Duration::from_secs(10);

pub struct StudioMuxer {
    frames: Option<flume::Sender<Picture>>,
    /// Until the writer is ready: the recording starts at once, like the
    /// in-process writer, and frames wait upstream for it.
    started: Option<Receiver<()>>,
    worker: Option<JoinHandle<Result<()>>>,
    progress: WriterProgress,
    pause: SharedPauseState,
    drops: FrameDropTracker,
    /// The last frame waited `ENCODER_QUEUE_WAIT` and was dropped.
    timed_out: bool,
    health: SharedHealthSender,
}

struct Recording {
    directory: PathBuf,
    binary: PathBuf,
    video: VideoInfo,
    config: SegmentedVideoMuxerConfig,
    health: SharedHealthSender,
    progress: WriterProgress,
}

impl Recording {
    fn run(self, frames: flume::Receiver<Picture>, ready: SyncSender<()>) -> Result<()> {
        let mut disk = DiskSpaceMonitor::new();
        let mut builder = H264EncoderBuilder::new(self.video)
            .with_preset(self.config.preset)
            .with_bpp(H264EncoderBuilder::bpp_for_video_bitrate(
                H264EncoderBuilder::QUALITY_BPP,
                self.config.video_bitrate,
                &self.video,
                self.config.output_size,
            ));
        if let Some((width, height)) = self.config.output_size {
            builder = builder.with_output_size(width, height)?;
        }
        let mut encoder = builder.build_standalone()?.reporting_drain_errors();
        let duration = self.config.segment_duration;
        let output = VideoInfo {
            width: encoder.output_width(),
            height: encoder.output_height(),
            ..self.video
        };
        let mut tracker = FragmentManifestTracker::new(self.directory.clone(), &output, duration);
        let config = MuxerSubprocessConfig {
            output_directory: self.directory.clone(),
            init_segment_name: FragmentManifestTracker::init_segment_name().into(),
            media_segment_pattern: FragmentManifestTracker::media_segment_pattern().into(),
            video_init: Some(VideoStreamInit {
                codec: "libx264".into(),
                width: output.width,
                height: output.height,
                frame_rate: (
                    encoder.frame_rate().numerator(),
                    encoder.frame_rate().denominator(),
                ),
                time_base: (
                    encoder.time_base().numerator(),
                    encoder.time_base().denominator(),
                ),
                extradata: encoder.extradata(),
                segment_duration_ms: duration.as_millis().try_into()?,
            }),
            audio_init: None,
        };
        let mut writer = RespawningMuxerSubprocess::with_guard(
            self.binary,
            config,
            None,
            3,
            Some(WriterGuard {
                startup_timeout: Duration::from_secs(2),
            }),
        )?;
        self.progress.follow(&writer);
        tracker.write_initial_manifest();
        // The receiver is gone when the recording stopped before its first
        // frame; frames still in the channel are written either way.
        let _ = ready.try_send(());
        let first = frames.recv().ok();
        if let Some(tx) = self.health.get() {
            writer.attach_health_sender(tx);
        }
        let mut last = Duration::ZERO;
        let result = (|| -> Result<()> {
            for (frame, timestamp) in first.into_iter().chain(frames) {
                disk.poll(&self.directory, &self.health);
                ensure!(
                    !disk.is_stopped(),
                    "Insufficient disk space to continue recording"
                );
                encoder.encode_frame(frame, timestamp, |packet| writer.dispatch_video(packet))?;
                self.progress.advanced();
                tracker.on_frame(timestamp);
                last = timestamp;
            }
            encoder.flush(|packet| writer.dispatch_video(packet))?;
            self.progress.advanced();
            Ok(())
        })();
        writer.finish()?;
        result?;
        tracker.finalize(last);
        Ok(())
    }
}

impl Muxer for StudioMuxer {
    type Config = (SegmentedVideoMuxerConfig, PathBuf);

    async fn setup(
        (mut config, binary): Self::Config,
        directory: PathBuf,
        video: Option<VideoInfo>,
        _audio: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        _tasks: &mut TaskPool,
    ) -> Result<Self> {
        let pause = config
            .shared_pause_state
            .take()
            .unwrap_or_else(|| SharedPauseState::new(pause_flag));
        let health = SharedHealthSender::new();
        let progress = WriterProgress::default();
        let recording = Recording {
            directory,
            binary,
            video: video.context("Missing Linux screen format")?,
            config,
            health: health.clone(),
            progress: progress.clone(),
        };
        std::fs::create_dir_all(&recording.directory)?;
        let mut disk = DiskSpaceMonitor::new();
        disk.poll(&recording.directory, &recording.health);
        ensure!(
            !disk.is_stopped(),
            "Insufficient disk space to start recording"
        );
        let (frames, receiver) = flume::bounded(get_muxer_buffer_size());
        let (ready, started) = sync_channel(1);
        let scope = PipelineBuildScope::current();
        let completion = scope.as_ref().map(PipelineBuildScope::task_completion);
        let worker = std::thread::Builder::new()
            .name("studio-video-encoder".into())
            .spawn(move || {
                let _completion = completion;
                let result = recording.run(receiver, ready);
                if let Err(error) = &result
                    && let Some(scope) = scope
                {
                    scope.fail_required(format!("Screen recording failed: {error:#}"));
                }
                result
            })?;
        Ok(Self {
            frames: Some(frames),
            started: Some(started),
            worker: Some(worker),
            progress,
            pause,
            drops: FrameDropTracker::new(),
            timed_out: false,
            health,
        })
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.health.set(tx);
    }

    fn stop(&mut self) {
        drop(self.frames.take());
    }

    fn finish(&mut self, _timestamp: Duration) -> Result<Result<()>> {
        self.stop();
        self.drops.report_final_stats();
        Ok(match self.worker.take() {
            Some(worker) => join_writer(worker, &self.progress, STOP_SILENT_LIMIT),
            None => Ok(()),
        })
    }
}

/// Waits for the writer thread while it makes progress; one that makes none
/// for `silent_limit` is left to finish on its own, so Stop always returns.
fn join_writer(
    worker: JoinHandle<Result<()>>,
    progress: &WriterProgress,
    silent_limit: Duration,
) -> Result<()> {
    match wait_for_writer_thread_finish(worker, progress, silent_limit, "Linux screen writer") {
        BlockingThreadFinish::Clean => Ok(()),
        BlockingThreadFinish::Failed(error) | BlockingThreadFinish::TimedOut(error) => Err(error),
    }
}

impl StudioMuxer {
    /// Waits, once, for the writer to open its encoder and start cap-muxer.
    /// Frames meanwhile wait in the pipeline's source channel, as they do
    /// while the in-process writer opens its encoder on the first frame.
    fn wait_until_started(&mut self) -> Result<()> {
        let Some(started) = self.started.as_ref() else {
            return Ok(());
        };
        let wait = || started.recv_timeout(WRITER_START_TIMEOUT);
        let result = if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
            handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        }) {
            tokio::task::block_in_place(wait)
        } else {
            wait()
        };
        match result {
            Ok(()) => {
                self.started = None;
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) => {
                anyhow::bail!("Linux screen encoder did not start in time")
            }
            Err(RecvTimeoutError::Disconnected) => {
                anyhow::bail!("Linux screen encoder stopped during startup")
            }
        }
    }
}

impl VideoMuxer for StudioMuxer {
    type VideoFrame = FFmpegVideoFrame;

    fn send_video_frame(&mut self, frame: Self::VideoFrame, timestamp: Duration) -> Result<()> {
        self.wait_until_started()?;
        if let Some(timestamp) = self.pause.adjust(timestamp)? {
            let frames = self
                .frames
                .as_ref()
                .context("Linux screen encoder stopped")?;
            let dropped = self.drops.total_drops;
            send_segmented_frame_with_timeout(
                frames,
                (frame.inner, timestamp),
                &mut self.drops,
                encoder_queue_wait(self.timed_out),
            )?;
            self.timed_out = self.drops.total_drops > dropped;
        }
        Ok(())
    }
}

impl AudioMuxer for StudioMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn stop_waits_for_a_writer_that_keeps_making_progress() {
        let progress = WriterProgress::started();
        let feeding = progress.clone();
        let worker = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_millis(600);
            while Instant::now() < until {
                feeding.advanced();
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        });
        let started = Instant::now();
        join_writer(worker, &progress, Duration::from_millis(200)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(550));
    }

    #[test]
    fn stop_gives_up_on_a_writer_that_makes_no_progress() {
        let progress = WriterProgress::started();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = held.recv();
            Ok(())
        });
        let started = Instant::now();
        let error = join_writer(worker, &progress, Duration::from_millis(200)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(format!("{error:#}").contains("made no progress"));
        drop(release);
    }

    #[test]
    fn stop_returns_a_writer_failure() {
        let worker = std::thread::spawn(|| anyhow::bail!("disk gone"));
        let error =
            join_writer(worker, &WriterProgress::default(), Duration::from_secs(10)).unwrap_err();
        assert!(format!("{error:#}").contains("disk gone"));
    }

    #[test]
    fn a_frame_waits_past_the_in_process_stall_budget_instead_of_dropping() {
        assert!(ENCODER_QUEUE_WAIT > Duration::from_millis(crate::STALL_BUDGET_MS));
        let (sender, receiver) = flume::bounded(1);
        sender.send(1).unwrap();
        let consumer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(receiver.recv().unwrap(), 1);
            receiver.recv_timeout(Duration::from_secs(5))
        });
        let mut drops = FrameDropTracker::new();
        send_segmented_frame_with_timeout(&sender, 2, &mut drops, ENCODER_QUEUE_WAIT).unwrap();
        assert_eq!(consumer.join().unwrap().unwrap(), 2);
        assert_eq!(drops.total_frames, 1);
        assert_eq!(drops.total_drops, 0);
    }

    #[test]
    fn after_a_frame_waits_in_vain_the_next_ones_wait_only_the_stall_budget() {
        assert_eq!(encoder_queue_wait(false), ENCODER_QUEUE_WAIT);
        assert_eq!(
            encoder_queue_wait(true),
            Duration::from_millis(crate::STALL_BUDGET_MS)
        );
        let (sender, receiver) = flume::bounded(1);
        sender.send(0).unwrap();
        let mut drops = FrameDropTracker::new();
        let mut timed_out = false;
        let mut waits = Vec::new();
        for frame in 1..=3 {
            let started = std::time::Instant::now();
            let dropped = drops.total_drops;
            send_segmented_frame_with_timeout(
                &sender,
                frame,
                &mut drops,
                encoder_queue_wait(timed_out),
            )
            .unwrap();
            timed_out = drops.total_drops > dropped;
            waits.push(started.elapsed());
        }
        assert!(
            waits[0] >= ENCODER_QUEUE_WAIT,
            "first frame waits the full second"
        );
        assert!(
            waits[1] < Duration::from_millis(500),
            "then only the stall budget"
        );
        assert!(waits[2] < Duration::from_millis(500));
        assert_eq!(receiver.recv().unwrap(), 0);
        let started = std::time::Instant::now();
        send_segmented_frame_with_timeout(&sender, 4, &mut drops, encoder_queue_wait(timed_out))
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(drops.total_drops, 3);
        assert_eq!(drops.total_frames, 1);
    }
}
