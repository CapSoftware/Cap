use crate::{
    TaskPool,
    output_pipeline::{
        AVFoundationCameraMuxer, AVFoundationCameraMuxerConfig, AudioFrame, AudioMuxer,
        HealthSender, Muxer, NativeCameraFrame, VideoFrame, VideoMuxer,
    },
};
use cap_timestamp::Timestamp;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

/// A picture from an iPhone or iPad. Unlike a camera frame it can be shown
/// again: the device sends nothing while its screen is still, so the pipeline
/// repeats the last picture up to Stop.
pub struct DeviceNativeFrame(pub NativeCameraFrame);

impl VideoFrame for DeviceNativeFrame {
    fn timestamp(&self) -> Timestamp {
        self.0.timestamp
    }

    fn duplicate(&self) -> Option<Self> {
        Some(Self(NativeCameraFrame {
            sample_buf: self.0.sample_buf.clone(),
            timestamp: self.0.timestamp,
        }))
    }
}

pub struct DeviceNativeMuxerConfig<C = AVFoundationCameraMuxerConfig> {
    pub encoder: C,
    pub stop_mark: crate::feeds::device::StopMark,
}

struct LastPicture {
    frame: DeviceNativeFrame,
    sent_at: Duration,
    latest_sent: Duration,
}

/// Writes a device's pictures through `M`: the camera writer, or the
/// fragmented camera writer when the recording is fragmented so a killed take
/// keeps its video like the screen's.
pub struct DeviceNativeMuxer<M = AVFoundationCameraMuxer> {
    inner: M,
    stop_mark: crate::feeds::device::StopMark,
    last: Option<LastPicture>,
}

const HELD_PICTURE_MIN_GAP: Duration = Duration::from_millis(50);

impl<M> Muxer for DeviceNativeMuxer<M>
where
    M: Muxer + VideoMuxer<VideoFrame = NativeCameraFrame> + AudioMuxer,
    M::Config: Send,
{
    type Config = DeviceNativeMuxerConfig<M::Config>;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<cap_media_info::VideoInfo>,
        audio_config: Option<cap_media_info::AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        tasks: &mut TaskPool,
    ) -> anyhow::Result<Self> {
        let inner = M::setup(
            config.encoder,
            output_path,
            video_config,
            audio_config,
            pause_flag,
            tasks,
        )
        .await?;
        Ok(Self {
            inner,
            stop_mark: config.stop_mark,
            last: None,
        })
    }

    fn stop(&mut self) {
        self.inner.stop();
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        if let (Some(last), Some(stop)) = (self.last.take(), self.stop_mark.get()) {
            let held_for = -last.frame.timestamp().signed_duration_since_secs(*stop);
            let at = last.sent_at + Duration::from_secs_f64(held_for.max(0.0));
            if at > last.latest_sent + HELD_PICTURE_MIN_GAP {
                if let Err(error) = self.inner.send_video_frame(last.frame.0, at) {
                    tracing::warn!(%error, "Could not hold the last device picture to Stop");
                }
            }
        }
        self.inner.finish(timestamp)
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.inner.set_health_sender(tx);
    }
}

impl<M> VideoMuxer for DeviceNativeMuxer<M>
where
    M: Muxer + VideoMuxer<VideoFrame = NativeCameraFrame> + AudioMuxer,
    M::Config: Send,
{
    type VideoFrame = DeviceNativeFrame;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        let repeat = self.last.as_ref().is_some_and(|last| {
            let now = cap_timestamp::Timestamps::now();
            (last.frame.timestamp().signed_duration_since_secs(now)
                - frame.0.timestamp.signed_duration_since_secs(now))
            .abs()
                < 1e-6
        });
        let held = (!repeat).then(|| frame.duplicate()).flatten();
        self.inner.send_video_frame(frame.0, timestamp)?;
        match (held, self.last.as_mut()) {
            (Some(frame), _) => {
                self.last = Some(LastPicture {
                    frame,
                    sent_at: timestamp,
                    latest_sent: timestamp,
                });
            }
            (None, Some(last)) => last.latest_sent = last.latest_sent.max(timestamp),
            (None, None) => {}
        }
        Ok(())
    }
}

impl<M> AudioMuxer for DeviceNativeMuxer<M>
where
    M: Muxer + VideoMuxer<VideoFrame = NativeCameraFrame> + AudioMuxer,
    M::Config: Send,
{
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        self.inner.send_audio_frame(frame, timestamp)
    }
}
