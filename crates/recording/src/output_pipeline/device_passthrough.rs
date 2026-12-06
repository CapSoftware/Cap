use crate::{
    TaskPool,
    feeds::device::EncodedVideoPacket,
    output_pipeline::{AudioFrame, AudioMuxer, Muxer, VideoMuxer},
};
use anyhow::{Context, anyhow};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const TIME_BASE: i32 = 90_000;
const FALLBACK_FPS: i64 = 60;

pub struct DevicePassthroughConfig {
    /// SPS and PPS in Annex B form, as the device's encoder sent them.
    pub extradata: Vec<u8>,
    pub stop_mark: crate::feeds::device::StopMark,
}

struct HeldPacket {
    data: Arc<Vec<u8>>,
    pts: i64,
    keyframe: bool,
    captured: cap_timestamp::Timestamp,
}

/// Writes a device's H.264 stream into an MP4 without decoding it, so a
/// phone recording costs the computer only the disk write.
///
/// A phone sends nothing while its screen is still, so every packet is held
/// until the next one arrives and written with its real duration; the last
/// one lasts until Stop.
pub struct DevicePassthroughMuxer {
    output: ffmpeg::format::context::Output,
    stream_index: usize,
    time_base: ffmpeg::Rational,
    pause_flag: Arc<AtomicBool>,
    last_pts: Option<i64>,
    held: Option<HeldPacket>,
    tail_end: Option<i64>,
    stop_mark: crate::feeds::device::StopMark,
    paused: bool,
    waiting_for_keyframe: bool,
    packets: u64,
    finished: bool,
}

fn set_stream_parameters(
    stream: &mut ffmpeg::format::stream::StreamMut<'_>,
    width: u32,
    height: u32,
    extradata: &[u8],
) -> anyhow::Result<()> {
    unsafe {
        let par = (*stream.as_mut_ptr()).codecpar;
        if par.is_null() {
            return Err(anyhow!("stream has no codec parameters"));
        }
        (*par).codec_type = ffmpeg::ffi::AVMediaType::AVMEDIA_TYPE_VIDEO;
        (*par).codec_id = ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264;
        (*par).width = width as i32;
        (*par).height = height as i32;
        (*par).format = ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
        let padding = ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
        let buffer = ffmpeg::ffi::av_mallocz(extradata.len() + padding) as *mut u8;
        if buffer.is_null() {
            return Err(anyhow!("out of memory for codec extradata"));
        }
        std::ptr::copy_nonoverlapping(extradata.as_ptr(), buffer, extradata.len());
        if !(*par).extradata.is_null() {
            ffmpeg::ffi::av_freep((&raw mut (*par).extradata).cast());
        }
        (*par).extradata = buffer;
        (*par).extradata_size = extradata.len() as i32;
    }
    Ok(())
}

impl DevicePassthroughMuxer {
    fn frame_ticks(&self) -> i64 {
        let den = i64::from(self.time_base.denominator().max(1));
        let num = i64::from(self.time_base.numerator().max(1));
        (den / (num * FALLBACK_FPS)).max(1)
    }

    /// How long the last picture stays on screen: up to the stop request,
    /// or to the pipeline's own held-picture marker if that reached further.
    fn last_duration(&self, held: &HeldPacket) -> i64 {
        let from_tail = self
            .tail_end
            .map(|end| end - held.pts + self.frame_ticks())
            .unwrap_or(0);
        let from_stop = self
            .stop_mark
            .get()
            .map(|stop| {
                let secs = -held.captured.signed_duration_since_secs(*stop);
                timestamp_to_pts(Duration::from_secs_f64(secs.max(0.0)), self.time_base)
            })
            .unwrap_or(0);
        from_tail.max(from_stop).max(self.frame_ticks())
    }

    fn write_held(&mut self, next_pts: Option<i64>) -> anyhow::Result<()> {
        let Some(held) = self.held.take() else {
            return Ok(());
        };
        let duration = match next_pts {
            Some(next) => (next - held.pts).max(1),
            None => self.last_duration(&held),
        };
        let mut packet = ffmpeg::Packet::copy(&held.data);
        packet.set_stream(self.stream_index);
        packet.set_pts(Some(held.pts));
        packet.set_dts(Some(held.pts));
        packet.set_duration(duration);
        if held.keyframe {
            packet.set_flags(ffmpeg::packet::Flags::KEY);
        }
        packet
            .write_interleaved(&mut self.output)
            .context("write device video packet")?;
        self.packets += 1;
        Ok(())
    }
}

impl Muxer for DevicePassthroughMuxer {
    type Config = DevicePassthroughConfig;

    async fn setup(
        config: Self::Config,
        output_path: PathBuf,
        video_config: Option<cap_media_info::VideoInfo>,
        _audio_config: Option<cap_media_info::AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        _tasks: &mut TaskPool,
    ) -> anyhow::Result<Self> {
        let video = video_config.ok_or_else(|| anyhow!("Invariant: No video source provided"))?;
        if config.extradata.is_empty() {
            return Err(anyhow!("device stream has no codec configuration"));
        }
        let mut output = ffmpeg::format::output_as(&output_path, "mp4")
            .with_context(|| format!("open {}", output_path.display()))?;
        let stream_index = {
            let mut stream = output
                .add_stream(None::<ffmpeg::Codec>)
                .context("add device video stream")?;
            set_stream_parameters(&mut stream, video.width, video.height, &config.extradata)?;
            stream.set_time_base(ffmpeg::Rational::new(1, TIME_BASE));
            stream.index()
        };
        // Fragmented, one fragment per keyframe: if Cap is killed mid-take
        // the file still plays up to the last keyframe instead of having no
        // index at all.
        unsafe {
            let context = output.as_mut_ptr();
            let set = ffmpeg::ffi::av_opt_set(
                (*context).priv_data,
                c"movflags".as_ptr(),
                c"frag_keyframe+empty_moov+default_base_moof+skip_trailer".as_ptr(),
                0,
            );
            if set < 0 {
                return Err(anyhow!("could not configure fragmented mp4 ({set})"));
            }
        }
        output.write_header().context("write device mp4 header")?;
        let time_base = output
            .stream(stream_index)
            .map(|s| s.time_base())
            .unwrap_or(ffmpeg::Rational::new(1, TIME_BASE));
        Ok(Self {
            output,
            stream_index,
            time_base,
            pause_flag,
            last_pts: None,
            held: None,
            tail_end: None,
            stop_mark: config.stop_mark,
            paused: false,
            waiting_for_keyframe: true,
            packets: 0,
            finished: false,
        })
    }

    fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
        if self.finished {
            return Ok(Ok(()));
        }
        self.finished = true;
        let held = self.write_held(None);
        if let Err(error) = &held {
            tracing::warn!(%error, "device video track lost its last picture");
        }
        tracing::info!(packets = self.packets, "device video track finished");
        if let Err(error) = self.output.write_trailer() {
            tracing::warn!(%error, "device video track trailer failed");
            return Err(anyhow!("write device mp4 trailer: {error}"));
        }
        Ok(held)
    }
}

impl VideoMuxer for DevicePassthroughMuxer {
    type VideoFrame = EncodedVideoPacket;

    fn send_video_frame(
        &mut self,
        frame: Self::VideoFrame,
        timestamp: Duration,
    ) -> anyhow::Result<()> {
        if self.finished {
            return Ok(());
        }
        let pts = timestamp_to_pts(timestamp, self.time_base);
        if frame.tail {
            if self.held.is_some() {
                self.tail_end = Some(self.tail_end.map_or(pts, |end| end.max(pts)));
            }
            return Ok(());
        }
        if self.pause_flag.load(Ordering::Relaxed) {
            self.paused = true;
            return Ok(());
        }
        if self.paused {
            self.paused = false;
            self.waiting_for_keyframe = true;
        }
        if self.waiting_for_keyframe {
            if !frame.keyframe {
                return Ok(());
            }
            self.waiting_for_keyframe = false;
        }

        let mut pts = pts;
        if let Some(last) = self.last_pts
            && pts <= last
        {
            pts = last + 1;
        }
        self.last_pts = Some(pts);
        self.tail_end = None;
        self.write_held(Some(pts))?;
        self.held = Some(HeldPacket {
            data: frame.data,
            pts,
            keyframe: frame.keyframe,
            captured: frame.timestamp,
        });
        Ok(())
    }
}

impl AudioMuxer for DevicePassthroughMuxer {
    fn send_audio_frame(&mut self, _: AudioFrame, _: Duration) -> anyhow::Result<()> {
        Ok(())
    }
}

fn timestamp_to_pts(timestamp: Duration, time_base: ffmpeg::Rational) -> i64 {
    let num = i128::from(time_base.numerator().max(1));
    let den = i128::from(time_base.denominator().max(1));
    (timestamp.as_nanos() as i128 * den / (num * 1_000_000_000)) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pts_follows_the_stream_time_base() {
        let tb = ffmpeg::Rational::new(1, 90_000);
        assert_eq!(timestamp_to_pts(Duration::from_secs(1), tb), 90_000);
        assert_eq!(timestamp_to_pts(Duration::from_millis(16), tb), 1_440);
        let tb = ffmpeg::Rational::new(1, 15_360);
        assert_eq!(timestamp_to_pts(Duration::from_millis(500), tb), 7_680);
    }
}
