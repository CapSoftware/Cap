use super::{
    FFmpegVideoFrame, FrameDropTracker, SegmentedVideoMuxerConfig, get_muxer_buffer_size,
    join_segmented_encoder, send_segmented_frame,
};
use crate::{
    AudioFrame, AudioMuxer, DiskSpaceMonitor, HealthSender, Muxer, PipelineBuildScope,
    SharedHealthSender, SharedPauseState, TaskPool, VideoMuxer,
    oop_muxer::{MuxerSubprocessConfig, RespawningMuxerSubprocess, VideoStreamInit, WriterGuard},
};
use anyhow::{Context, Result, ensure};
use cap_enc_ffmpeg::{fragment_manifest::FragmentManifestTracker, h264::H264EncoderBuilder};
use cap_media_info::{AudioInfo, VideoInfo};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    thread::JoinHandle,
    time::Duration,
};

type Picture = (ffmpeg::frame::Video, Duration);

pub(crate) struct StudioMuxer {
    frames: Option<flume::Sender<Picture>>,
    worker: Option<JoinHandle<Result<()>>>,
    pause: SharedPauseState,
    drops: FrameDropTracker,
    health: SharedHealthSender,
}

struct Recording {
    directory: PathBuf,
    binary: PathBuf,
    video: VideoInfo,
    config: SegmentedVideoMuxerConfig,
    health: SharedHealthSender,
}

impl Recording {
    fn run(
        self,
        frames: flume::Receiver<Picture>,
        ready: tokio::sync::oneshot::Sender<()>,
    ) -> Result<()> {
        let mut disk = DiskSpaceMonitor::new();
        disk.poll(&self.directory, &self.health);
        ensure!(
            !disk.is_stopped(),
            "Insufficient disk space to start recording"
        );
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
        let mut encoder = builder.build_standalone()?;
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
        tracker.write_initial_manifest();
        if ready.send(()).is_err() {
            writer.finish()?;
            return Ok(());
        }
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
                tracker.on_frame(timestamp);
                last = timestamp;
            }
            encoder.flush(|packet| writer.dispatch_video(packet))?;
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
        let recording = Recording {
            directory,
            binary,
            video: video.context("Missing Linux screen format")?,
            config,
            health: health.clone(),
        };
        std::fs::create_dir_all(&recording.directory)?;
        let (frames, receiver) = flume::bounded(get_muxer_buffer_size());
        let (ready, started) = tokio::sync::oneshot::channel();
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
        if started.await.is_err() {
            join_segmented_encoder(Some(worker))?;
            anyhow::bail!("Linux screen encoder stopped during startup");
        }
        Ok(Self {
            frames: Some(frames),
            worker: Some(worker),
            pause,
            drops: FrameDropTracker::new(),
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
        Ok(join_segmented_encoder(self.worker.take()))
    }
}

impl VideoMuxer for StudioMuxer {
    type VideoFrame = FFmpegVideoFrame;

    fn send_video_frame(&mut self, frame: Self::VideoFrame, timestamp: Duration) -> Result<()> {
        if let Some(timestamp) = self.pause.adjust(timestamp)? {
            let frames = self
                .frames
                .as_ref()
                .context("Linux screen encoder stopped")?;
            send_segmented_frame(frames, (frame.inner, timestamp), &mut self.drops)?;
        }
        Ok(())
    }
}

impl AudioMuxer for StudioMuxer {
    fn send_audio_frame(&mut self, _frame: AudioFrame, _timestamp: Duration) -> Result<()> {
        Ok(())
    }
}
