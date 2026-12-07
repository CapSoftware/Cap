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
    size: Option<(usize, usize)>,
    resizer: Option<cap_enc_avfoundation::FrameResizer>,
    unscaled_drops: u64,
}

impl<M> DeviceNativeMuxer<M> {
    fn fit(&mut self, frame: DeviceNativeFrame) -> Option<DeviceNativeFrame> {
        match self.size {
            Some(size) => fit_picture(&mut self.resizer, size, frame),
            None => Some(frame),
        }
    }
}

/// A rotated device sends pictures of another shape; they are letterboxed
/// into the segment's size, as the camera writer does, instead of reaching a
/// writer that would crop them. None when a picture can't be scaled.
fn fit_picture(
    resizer: &mut Option<cap_enc_avfoundation::FrameResizer>,
    (width, height): (usize, usize),
    frame: DeviceNativeFrame,
) -> Option<DeviceNativeFrame> {
    let Some(image) = frame.0.sample_buf.image_buf() else {
        return Some(frame);
    };
    if image.width() == width && image.height() == height {
        return Some(frame);
    }
    let format = image.pixel_format();
    if resizer
        .as_ref()
        .is_none_or(|resizer| resizer.format != format)
    {
        *resizer = cap_enc_avfoundation::FrameResizer::new(width, height, format);
    }
    let scaled = resizer.as_ref()?.scale(&frame.0.sample_buf)?;
    Some(DeviceNativeFrame(NativeCameraFrame {
        sample_buf: scaled,
        timestamp: frame.0.timestamp,
    }))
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
        let size = video_config.map(|info| (info.width as usize, info.height as usize));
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
            size,
            resizer: None,
            unscaled_drops: 0,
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
        let Some(frame) = self.fit(frame) else {
            self.unscaled_drops += 1;
            if self.unscaled_drops == 1 || self.unscaled_drops.is_multiple_of(100) {
                tracing::warn!(
                    dropped = self.unscaled_drops,
                    "Device pictures of a new size could not be scaled to the recording"
                );
            }
            return Ok(());
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use cidre::{cm, cv};

    fn picture(width: usize, height: usize) -> DeviceNativeFrame {
        let buf = cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, None).unwrap();
        let desc = cm::VideoFormatDesc::with_image_buf(&buf).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 60),
            pts: cm::Time::new(7, 60),
            dts: cm::Time::invalid(),
        };
        let sample_buf =
            cm::SampleBuf::with_image_buf(&buf, true, None, std::ptr::null(), &desc, &timing)
                .unwrap();
        DeviceNativeFrame(NativeCameraFrame {
            sample_buf,
            timestamp: Timestamp::MachAbsoluteTime(cap_timestamp::MachAbsoluteTimestamp::new(7)),
        })
    }

    fn size_of(frame: &DeviceNativeFrame) -> (usize, usize) {
        let image = frame.0.sample_buf.image_buf().unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn a_rotated_picture_is_fitted_to_the_recording() {
        let mut resizer = None;
        let fitted = fit_picture(&mut resizer, (590, 1278), picture(1278, 590)).unwrap();
        assert_eq!(size_of(&fitted), (590, 1278));
        let pts = fitted.0.sample_buf.pts();
        assert_eq!((pts.value, pts.scale), (7, 60));
    }

    #[test]
    fn a_picture_of_the_recording_size_is_passed_through() {
        let mut resizer = None;
        let frame = picture(590, 1278);
        let before = frame.0.sample_buf.image_buf().unwrap() as *const cv::ImageBuf;
        let fitted = fit_picture(&mut resizer, (590, 1278), frame).unwrap();
        let after = fitted.0.sample_buf.image_buf().unwrap() as *const cv::ImageBuf;
        assert_eq!(before, after);
        assert!(resizer.is_none());
    }
}
