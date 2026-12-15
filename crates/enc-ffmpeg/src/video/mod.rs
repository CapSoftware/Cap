use ffmpeg::frame;

pub mod colour;
#[cfg(target_os = "linux")]
pub mod cuda_hw;
pub mod h264;
pub mod h264_packet;
pub mod hardware_crash;
pub mod hevc;
pub mod isolated_self_test;
pub mod prores;
#[cfg(windows)]
pub mod retired_encoder;
pub mod standin;
#[cfg(target_os = "linux")]
pub mod vaapi;
#[cfg(target_os = "linux")]
pub use vaapi::decode_render_nodes as vaapi_decode_render_nodes;
#[cfg(target_os = "linux")]
pub use vaapi::render_nodes as vaapi_render_nodes;
#[cfg(target_os = "macos")]
pub mod videotoolbox_hw;

/// Hands an encoder the frame it takes: a GPU surface for encoders that only
/// encode those (VA-API), the software frame itself for every other.
#[derive(Default)]
pub(crate) struct HwUpload {
    #[cfg(target_os = "linux")]
    pub(crate) vaapi: Option<vaapi::VaapiFrames>,
}

impl HwUpload {
    pub(crate) fn frame<'a>(
        &'a mut self,
        frame: &'a frame::Video,
    ) -> Result<&'a frame::Video, ffmpeg::Error> {
        #[cfg(target_os = "linux")]
        if let Some(vaapi) = &mut self.vaapi {
            return vaapi.upload(frame);
        }
        Ok(frame)
    }
}

pub(crate) fn convert_or_scale(
    src: &frame::Video,
    dst: &mut frame::Video,
    scaler: &mut ffmpeg::software::scaling::Context,
) -> Result<(), ffmpeg::Error> {
    if cap_frame_converter::simd::try_convert(src, dst) {
        Ok(())
    } else {
        scaler.run(src, dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg::format::Pixel;

    fn fill_packed(frame: &mut frame::Video) {
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let stride = frame.stride(0);
        let data = frame.data_mut(0);
        for y in 0..height {
            for x in 0..(width * 2) {
                data[y * stride + x] = ((y * 13 + x * 7 + 16) % 220 + 16) as u8;
            }
        }
    }

    #[test]
    fn libx264_queue_accepts_packed_yuv() {
        ffmpeg::init().unwrap();
        if ffmpeg::codec::encoder::find_by_name("libx264").is_none() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("packed.mp4");
        let mut output = ffmpeg::format::output_as(&path, "mp4").unwrap();
        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(Pixel::UYVY422, 64, 48, 30);
        let mut encoder = h264::H264Encoder::builder(info)
            .with_preset(h264::H264Preset::Ultrafast)
            .with_crf(18)
            .with_encoder_priority_override(&["libx264"])
            .build(&mut output)
            .unwrap();
        assert_eq!(
            encoder.conversion_requirements().output_format,
            Pixel::YUV420P
        );
        assert!(encoder.conversion_requirements().needs_conversion);
        let mut frame = frame::Video::new(Pixel::UYVY422, 64, 48);
        fill_packed(&mut frame);
        let mut sink = crate::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        encoder
            .queue_frame_to(frame, std::time::Duration::ZERO, &mut sink)
            .unwrap();
        encoder.flush_to(&mut sink).unwrap();
        assert!(!sink.take().is_empty());

        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(Pixel::YUYV422, 64, 48, 30);
        let mut standalone = h264::H264Encoder::builder(info)
            .with_preset(h264::H264Preset::Ultrafast)
            .with_crf(18)
            .with_encoder_priority_override(&["libx264"])
            .build_standalone()
            .unwrap();
        assert_eq!(standalone.output_format(), Pixel::YUV420P);
        assert!(standalone.needs_conversion());
        let mut frame = frame::Video::new(Pixel::YUYV422, 64, 48);
        fill_packed(&mut frame);
        let mut packets = Vec::new();
        standalone
            .encode_frame(frame, std::time::Duration::ZERO, |packet| {
                packets.push(packet.data);
                Ok(())
            })
            .unwrap();
        standalone
            .flush(|packet| {
                packets.push(packet.data);
                Ok(())
            })
            .unwrap();
        assert!(!packets.is_empty());
    }
}
