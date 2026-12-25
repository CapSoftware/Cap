use cpal::{SampleFormat, StreamConfig};
use ffmpeg::format::{Sample, sample};

pub trait DataExt {
    fn as_ffmpeg(&self, config: &StreamConfig) -> ffmpeg::frame::Audio;
}

impl DataExt for ::cpal::Data {
    fn as_ffmpeg(&self, config: &StreamConfig) -> ffmpeg::frame::Audio {
        let format_typ = sample::Type::Packed;

        let channels = usize::from(config.channels.max(1));
        let sample_size = self.sample_format().sample_size();
        let bytes = self.bytes();
        let frame_bytes = sample_size * channels;
        let sample_count = bytes.len() / frame_bytes;
        let valid_bytes = &bytes[..sample_count * frame_bytes];

        let mut ffmpeg_frame = ffmpeg::frame::Audio::new(
            match self.sample_format() {
                SampleFormat::U8 => Sample::U8(format_typ),
                SampleFormat::I16 => Sample::I16(format_typ),
                SampleFormat::I32 => Sample::I32(format_typ),
                SampleFormat::F32 => Sample::F32(format_typ),
                SampleFormat::F64 => Sample::F64(format_typ),
                _ => panic!("Unsupported sample format"),
            },
            sample_count,
            ffmpeg::ChannelLayout::default(channels as i32),
        );

        ffmpeg_frame.set_rate(config.sample_rate.0);

        if sample_count == 0 {
            return ffmpeg_frame;
        }

        if matches!(format_typ, sample::Type::Planar) {
            for i in 0..channels {
                let plane_size = sample_count * sample_size;
                let base = i * plane_size;
                let end = (base + plane_size).min(valid_bytes.len());
                if end <= base {
                    continue;
                }
                let src = &valid_bytes[base..end];
                let dst = ffmpeg_frame.data_mut(i);
                debug_assert!(
                    dst.len() >= src.len(),
                    "FFmpeg plane smaller than CPAL buffer"
                );
                let copy_len = dst.len().min(src.len());
                dst[..copy_len].copy_from_slice(&src[..copy_len]);
            }
        } else {
            let dst = ffmpeg_frame.data_mut(0);
            debug_assert!(
                dst.len() >= valid_bytes.len(),
                "FFmpeg buffer smaller than CPAL buffer"
            );
            let copy_len = dst.len().min(valid_bytes.len());
            dst[..copy_len].copy_from_slice(&valid_bytes[..copy_len]);
        }

        ffmpeg_frame
    }
}
