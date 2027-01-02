use std::{thread, time::Duration};

use cap_media_info::{RawVideoFormat, VideoInfo};
use ffmpeg::{
    Dictionary,
    codec::{context, encoder},
    color, format, frame,
    threading::{Config, Type},
};

use crate::base::EncoderBase;

const MAX_FRAME_THREADS: usize = 8;
// Each frame thread holds a whole frame and its packet: about 16 bytes per
// output pixel at peak, measured on 4K exports (8 threads added 1.2 GB). The
// threads may use at most a sixteenth of RAM, so an 8 GB Mac exporting 4K
// gets 4 threads instead of swapping, and 16 GB or more gets all 8.
const FRAME_THREAD_BYTES_PER_PIXEL: u64 = 16;
const FRAME_THREAD_MEMORY_SHARE: u64 = 16;

fn frame_thread_count(
    cores: usize,
    total_memory: Option<u64>,
    output_width: u32,
    output_height: u32,
) -> usize {
    let thread_bytes = u64::from(output_width)
        .saturating_mul(u64::from(output_height))
        .saturating_mul(FRAME_THREAD_BYTES_PER_PIXEL)
        .max(1);
    let by_memory = total_memory.map_or(1, |memory| {
        usize::try_from(memory / FRAME_THREAD_MEMORY_SHARE / thread_bytes).unwrap_or(usize::MAX)
    });
    cores.min(MAX_FRAME_THREADS).min(by_memory).max(1)
}

fn total_memory_bytes() -> Option<u64> {
    let system = sysinfo::System::new_with_specifics(
        sysinfo::RefreshKind::new().with_memory(sysinfo::MemoryRefreshKind::new().with_ram()),
    );
    Some(system.total_memory()).filter(|memory| *memory > 0)
}

const STREAM_TIME_BASE: i32 = 90_000;
// QuickTime may refuse a faster timescale (FFmpeg's movenc warns above it).
const MAX_STREAM_TIME_BASE: i32 = 100_000;

/// Ticks a second that give every frame the same whole length: 90 kHz where it
/// divides evenly, else the largest multiple of the rate QuickTime accepts.
fn stream_time_base(frame_rate: ffmpeg::Rational) -> i32 {
    let rate = frame_rate.numerator();
    if !(1..=MAX_STREAM_TIME_BASE).contains(&rate) || STREAM_TIME_BASE % rate == 0 {
        return STREAM_TIME_BASE;
    }
    MAX_STREAM_TIME_BASE / rate * rate
}

pub struct ProResEncoderBuilder {
    input_config: VideoInfo,
    output_size: Option<(u32, u32)>,
    #[cfg(test)]
    use_default_rate_control: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum ProResEncoderError {
    #[error("{0:?}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Codec not found")]
    CodecNotFound,
    #[error("Invalid output dimensions {width}x{height}; expected non-zero width and height")]
    InvalidOutputDimensions { width: u32, height: u32 },
}

impl ProResEncoderBuilder {
    pub fn new(input_config: VideoInfo) -> Self {
        Self {
            input_config,
            output_size: None,
            #[cfg(test)]
            use_default_rate_control: false,
        }
    }

    #[cfg(test)]
    fn with_default_rate_control(mut self) -> Self {
        self.use_default_rate_control = true;
        self
    }

    pub fn with_output_size(mut self, width: u32, height: u32) -> Result<Self, ProResEncoderError> {
        if width == 0 || height == 0 {
            return Err(ProResEncoderError::InvalidOutputDimensions { width, height });
        }

        self.output_size = Some((width, height));
        Ok(self)
    }

    pub fn build(
        self,
        output: &mut format::context::Output,
    ) -> Result<ProResEncoder, ProResEncoderError> {
        let codec = encoder::find_by_name("prores_ks").ok_or(ProResEncoderError::CodecNotFound)?;
        let input_config = self.input_config;
        let (output_width, output_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));
        let output_format = format::Pixel::YUVA444P10LE;

        let converter = if input_config.pixel_format != output_format
            || input_config.width != output_width
            || input_config.height != output_height
        {
            let mut converter = ffmpeg::software::scaling::Context::get(
                input_config.pixel_format,
                input_config.width,
                input_config.height,
                output_format,
                output_width,
                output_height,
                ffmpeg::software::scaling::flag::Flags::BICUBIC,
            )?;
            super::colour::use_bt709_for_rgb_input(
                &mut converter,
                input_config.pixel_format,
                output_format,
            )?;
            Some(converter)
        } else {
            None
        };

        let mut encoder_ctx = context::Context::new_with_codec(codec);
        let thread_count = frame_thread_count(
            thread::available_parallelism().map_or(1, |v| v.get()),
            total_memory_bytes(),
            output_width,
            output_height,
        );
        // `Config::count` leaves `thread_type` at 0, which libavcodec treats as
        // "no threading" for prores_ks. Frame threading keeps a reference to each
        // sent frame until a worker encodes it, so it is only safe when frames
        // come from `converted_frames`, which never rewrites a frame the encoder
        // still holds.
        let mut threading = Config::kind(if converter.is_some() {
            Type::Frame
        } else {
            Type::None
        });
        threading.count = thread_count;
        encoder_ctx.set_threading(threading);

        let mut encoder = encoder_ctx.encoder().video()?;
        encoder.set_width(output_width);
        encoder.set_height(output_height);
        encoder.set_format(output_format);
        encoder.set_time_base(input_config.time_base);
        encoder.set_frame_rate(Some(input_config.frame_rate));
        encoder.set_colorspace(color::Space::BT709);
        // Limited range: what the converter above produces (and the ProRes
        // convention).
        encoder.set_color_range(color::Range::MPEG);
        unsafe {
            let raw = encoder.as_mut_ptr();
            (*raw).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
            (*raw).color_trc = ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            #[cfg(test)]
            let fixed_q1 = !self.use_default_rate_control;
            #[cfg(not(test))]
            let fixed_q1 = true;
            // With alpha_bits > 0, prores_ks multiplies bits_per_mb by 20 (~28.5k
            // bits/MB), so its per-slice quantizer search almost never binds and
            // picks q=1 (or an equivalent quantizer within +-2/4095 12-bit codes).
            // Fixing q=1 skips that search and avoids wasted per-slice trial encodes.
            if fixed_q1 {
                (*raw).flags |= ffmpeg::ffi::AV_CODEC_FLAG_QSCALE as std::ffi::c_int;
                (*raw).global_quality = ffmpeg::ffi::FF_QP2LAMBDA as std::ffi::c_int;
            }
        }

        let mut options = Dictionary::new();
        options.set("profile", "4444");
        options.set("alpha_bits", "16");

        let encoder = encoder.open_with(options)?;

        let mut output_stream = output.add_stream(codec)?;
        let stream_index = output_stream.index();
        // The track's timescale, as H.264 export uses: a whole number of ticks
        // per frame at common frame rates, where the input's microsecond time
        // base gives 33333/33334-tick frames at 30 fps and exceeds the 100000
        // QuickTime expects.
        output_stream.set_time_base((1, stream_time_base(input_config.frame_rate)));
        output_stream.set_rate(input_config.frame_rate);
        output_stream.set_parameters(&encoder);

        Ok(ProResEncoder {
            base: EncoderBase::new(stream_index),
            encoder,
            input_config,
            converter,
            converted_frames: Vec::new(),
        })
    }
}

pub struct ProResEncoder {
    base: EncoderBase,
    encoder: encoder::Video,
    input_config: VideoInfo,
    converter: Option<ffmpeg::software::scaling::Context>,
    converted_frames: Vec<frame::Video>,
}

#[derive(thiserror::Error, Debug)]
pub enum QueueFrameError {
    #[error("Converter: {0}")]
    Converter(ffmpeg::Error),
    #[error("Encode: {0}")]
    Encode(ffmpeg::Error),
}

impl ProResEncoder {
    pub fn builder(input_config: VideoInfo) -> ProResEncoderBuilder {
        ProResEncoderBuilder::new(input_config)
    }

    pub fn input_format() -> RawVideoFormat {
        RawVideoFormat::Rgba
    }

    pub fn queue_frame(
        &mut self,
        frame: &mut frame::Video,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        if frame.format() != self.input_config.pixel_format
            || frame.width() != self.input_config.width
            || frame.height() != self.input_config.height
        {
            return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
        }

        self.base.update_pts(frame, timestamp, &mut self.encoder);

        let Some(converter) = &mut self.converter else {
            return self
                .base
                .send_frame(frame, output, &mut self.encoder)
                .map_err(QueueFrameError::Encode);
        };

        let mut converted = match self.converted_frames.iter_mut().position(
            |pooled| unsafe { ffmpeg::ffi::av_frame_is_writable(pooled.as_mut_ptr()) } != 0,
        ) {
            Some(index) => self.converted_frames.swap_remove(index),
            None => {
                let target = converter.output();
                frame::Video::new(target.format, target.width, target.height)
            }
        };
        converter
            .run(frame, &mut converted)
            .map_err(QueueFrameError::Converter)?;
        converted.set_pts(frame.pts());

        let result = self
            .base
            .send_frame(&converted, output, &mut self.encoder)
            .map_err(QueueFrameError::Encode);
        self.converted_frames.push(converted);
        result
    }

    pub fn flush(&mut self, output: &mut format::context::Output) -> Result<(), ffmpeg::Error> {
        self.base.process_eof(output, &mut self.encoder)
    }
}

unsafe impl Send for ProResEncoder {}

#[cfg(test)]
mod frame_thread_tests {
    use std::time::Duration;

    use cap_media_info::{RawVideoFormat, VideoInfo};
    use ffmpeg::{format, frame};

    use super::{ProResEncoder, QueueFrameError, frame_thread_count, stream_time_base};

    fn decode_prores_active_planes(path: &std::path::Path) -> Vec<Vec<u8>> {
        let mut input = format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let stream_index = stream.index();
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();

        let mut frames = Vec::new();
        let mut decoded = frame::Video::empty();
        let mut drain = |decoder: &mut ffmpeg::decoder::Video, frames: &mut Vec<Vec<u8>>| {
            loop {
                match decoder.receive_frame(&mut decoded) {
                    Ok(()) => {}
                    Err(ffmpeg::Error::Eof) => break,
                    Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                    Err(error) => panic!("receive decoded ProRes frame: {error}"),
                }

                let width = decoded.width() as usize;
                let height = decoded.height() as usize;
                let row_bytes = width * 2;
                let mut bytes = Vec::with_capacity(row_bytes * height * 4);
                for plane in 0..4 {
                    let stride = decoded.stride(plane);
                    let data = decoded.data(plane);
                    for row in 0..height {
                        let start = row * stride;
                        bytes.extend_from_slice(&data[start..start + row_bytes]);
                    }
                }
                frames.push(bytes);
            }
        };

        for (stream, packet) in input.packets() {
            if stream.index() == stream_index {
                decoder.send_packet(&packet).unwrap();
                drain(&mut decoder, &mut frames);
            }
        }
        decoder.send_eof().unwrap();
        drain(&mut decoder, &mut frames);
        frames
    }

    #[test]
    fn rejected_frames_do_not_shift_the_first_prores_sample() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scaled.mov");
        let mut output = format::output(&path).unwrap();
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, 16, 16, 30);
        let mut encoder = ProResEncoder::builder(info)
            .with_output_size(32, 32)
            .unwrap()
            .build(&mut output)
            .unwrap();
        output.write_header().unwrap();

        for mut invalid in [
            frame::Video::new(format::Pixel::RGBA, 64, 64),
            frame::Video::new(format::Pixel::RGBA, 32, 16),
            frame::Video::new(format::Pixel::RGBA, 16, 32),
            frame::Video::new(format::Pixel::BGRA, 16, 16),
        ] {
            assert!(matches!(
                encoder.queue_frame(&mut invalid, Duration::ZERO, &mut output),
                Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged))
            ));
        }

        let mut valid = frame::Video::new(format::Pixel::RGBA, 16, 16);
        valid.data_mut(0).fill(255);
        encoder
            .queue_frame(&mut valid, Duration::from_secs(1), &mut output)
            .unwrap();
        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();

        let mut input = format::input(&path).unwrap();
        let mut packets = input.packets();
        assert_eq!(packets.next().unwrap().1.pts(), Some(0));
        assert!(packets.next().is_none());
    }

    #[test]
    fn prores_frames_at_whole_fps_get_equal_durations_in_a_quicktime_timescale() {
        ffmpeg::init().unwrap();
        for fps in [24, 25, 30, 32, 60, 64, 144, 160] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("even.mov");
            let mut output = format::output(&path).unwrap();
            let info = VideoInfo::from_raw(RawVideoFormat::Rgba, 16, 16, fps);
            let mut encoder = ProResEncoder::builder(info).build(&mut output).unwrap();
            output.write_header().unwrap();
            for index in 0..7u32 {
                let mut frame = frame::Video::new(format::Pixel::RGBA, 16, 16);
                frame.data_mut(0).fill(128);
                let timestamp = Duration::from_secs_f64(f64::from(index) / f64::from(fps));
                encoder
                    .queue_frame(&mut frame, timestamp, &mut output)
                    .unwrap();
            }
            encoder.flush(&mut output).unwrap();
            output.write_trailer().unwrap();

            let mut input = format::input(&path).unwrap();
            let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
            let time_base = stream.time_base();
            let index = stream.index();
            // QuickTime warns above 100000 ticks a second (FFmpeg's movenc check).
            assert!(
                time_base.denominator() <= 100_000,
                "{fps} fps: track timescale {}",
                time_base.denominator()
            );
            let ticks_per_frame = i64::from(time_base.denominator()) / i64::from(fps);
            let packets: Vec<(i64, i64)> = input
                .packets()
                .filter(|(stream, _)| stream.index() == index)
                .map(|(_, packet)| (packet.pts().unwrap(), packet.duration()))
                .collect();
            assert_eq!(packets.len(), 7, "{fps} fps");
            for (frame, (pts, duration)) in packets.iter().enumerate() {
                assert_eq!(
                    *pts,
                    frame as i64 * ticks_per_frame,
                    "{fps} fps: frame {frame} pts in 1/{}",
                    time_base.denominator()
                );
                assert_eq!(
                    *duration,
                    ticks_per_frame,
                    "{fps} fps: frame {frame} duration in 1/{}",
                    time_base.denominator()
                );
            }
        }
    }

    #[test]
    fn stream_time_base_stays_at_90_khz_unless_the_rate_does_not_divide_it() {
        for (fps, expected) in [
            (24, 90_000),
            (30, 90_000),
            (60, 90_000),
            (32, 100_000),
            (64, 99_968),
            (0, 90_000),
            (i32::MAX, 90_000),
        ] {
            assert_eq!(stream_time_base((fps, 1).into()), expected, "{fps} fps");
        }
    }

    #[test]
    fn prores_q1_matches_default_rate_control_decoded_output() {
        ffmpeg::init().unwrap();
        let width = 192u32;
        let height = 128u32;
        let frame_count = 8usize;

        let mut frames_rgba = Vec::with_capacity(frame_count);
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        for f in 0..frame_count {
            let mut src = frame::Video::new(format::Pixel::RGBA, width, height);
            let stride = src.stride(0);
            for y in 0..height as usize {
                let row = &mut src.data_mut(0)[y * stride..y * stride + width as usize * 4];
                for x in 0..width as usize {
                    let (r, g, b, a) = match f % 4 {
                        0 => (
                            ((x * 5 + y * 3 + f * 17) & 0xFF) as u8,
                            ((x * 7 + y * 11) & 0xFF) as u8,
                            ((x * 13 + y * 2) & 0xFF) as u8,
                            ((x + y * 3) & 0xFF) as u8,
                        ),
                        1 => {
                            let edge = if ((x / 8) + (y / 8) + f).is_multiple_of(2) {
                                240u8
                            } else {
                                16u8
                            };
                            (
                                edge,
                                255 - edge,
                                (x & 0xFF) as u8,
                                if y < 64 { 0 } else { 255 },
                            )
                        }
                        2 => {
                            let inside =
                                (40 + f * 4..120 + f * 4).contains(&x) && (24..104).contains(&y);
                            if inside {
                                (255, 110, 64, ((x * 3) & 0xFF) as u8)
                            } else {
                                (0, 0, 0, 0)
                            }
                        }
                        _ => {
                            rng ^= rng << 13;
                            rng ^= rng >> 7;
                            rng ^= rng << 17;
                            (
                                (rng & 0xFF) as u8,
                                ((rng >> 8) & 0xFF) as u8,
                                ((rng >> 16) & 0xFF) as u8,
                                ((rng >> 24) & 0xFF) as u8,
                            )
                        }
                    };
                    row[x * 4] = r;
                    row[x * 4 + 1] = g;
                    row[x * 4 + 2] = b;
                    row[x * 4 + 3] = a;
                }
            }
            frames_rgba.push(src);
        }

        let dir = tempfile::tempdir().unwrap();
        let default_path = dir.path().join("default_rc.mov");
        let q1_path = dir.path().join("fixed_q1.mov");
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 30);

        for (path, use_default_rc) in [(&default_path, true), (&q1_path, false)] {
            let mut output = format::output(path).unwrap();
            let mut builder = ProResEncoder::builder(info);
            if use_default_rc {
                builder = builder.with_default_rate_control();
            }
            let mut encoder = builder.build(&mut output).unwrap();
            output.write_header().unwrap();
            for (idx, src) in frames_rgba.iter_mut().enumerate() {
                encoder
                    .queue_frame(src, Duration::from_secs_f64(idx as f64 / 30.0), &mut output)
                    .unwrap();
            }
            encoder.flush(&mut output).unwrap();
            output.write_trailer().unwrap();
        }

        let decoded_default = decode_prores_active_planes(&default_path);
        let decoded_q1 = decode_prores_active_planes(&q1_path);
        assert_eq!(decoded_default.len(), frame_count);
        assert_eq!(decoded_q1.len(), frame_count);
        for (idx, (expected, actual)) in decoded_default.iter().zip(&decoded_q1).enumerate() {
            assert_eq!(
                expected, actual,
                "frame {idx} decoded pixels differed between default rate control and fixed q=1"
            );
        }
    }

    #[test]
    fn prores_q1_handles_high_entropy_noise() {
        ffmpeg::init().unwrap();
        let width = 1920u32;
        let height = 1080u32;
        let mut src = frame::Video::new(format::Pixel::RGBA, width, height);
        let mut rng = 0xD1B5_4A32_D192_ED03u64;
        for chunk in src.data_mut(0).chunks_exact_mut(8) {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            chunk.copy_from_slice(&rng.to_le_bytes());
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("noise_1080p.mov");
        let mut output = format::output(&path).unwrap();
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 30);
        let mut encoder = ProResEncoder::builder(info).build(&mut output).unwrap();
        output.write_header().unwrap();

        for idx in 0..2 {
            encoder
                .queue_frame(
                    &mut src,
                    Duration::from_secs_f64(idx as f64 / 30.0),
                    &mut output,
                )
                .unwrap();
        }
        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();

        let decoded = decode_prores_active_planes(&path);
        assert_eq!(decoded.len(), 2);
    }

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn small_macs_get_fewer_threads_at_4k() {
        assert_eq!(frame_thread_count(8, Some(8 * GB), 3840, 2160), 4);
        assert_eq!(frame_thread_count(10, Some(16 * GB), 3840, 2160), 8);
        assert_eq!(frame_thread_count(16, Some(128 * GB), 3840, 2160), 8);
    }

    #[test]
    fn smaller_outputs_use_every_allowed_thread() {
        assert_eq!(frame_thread_count(8, Some(8 * GB), 1920, 1080), 8);
        assert_eq!(frame_thread_count(4, Some(8 * GB), 1920, 1080), 4);
    }

    #[test]
    fn degenerate_inputs_still_encode_on_one_thread() {
        assert_eq!(frame_thread_count(16, None, 3840, 2160), 1);
        assert_eq!(frame_thread_count(0, Some(128 * GB), 3840, 2160), 1);
        assert_eq!(frame_thread_count(16, Some(GB), 7680, 4320), 1);
        assert_eq!(frame_thread_count(16, Some(128 * GB), 0, 0), 8);
        assert_eq!(
            frame_thread_count(16, Some(u64::MAX), u32::MAX, u32::MAX),
            1
        );
    }
}
