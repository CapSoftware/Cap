use ffmpeg::{format, frame};
use std::{path::PathBuf, time::Duration};

use crate::video::prores::{ProResEncoder, ProResEncoderError};

pub struct MOVFile {
    output: format::context::Output,
    video: ProResEncoder,
    is_finished: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("{0:?}")]
    Ffmpeg(ffmpeg::Error),
    #[error("Video/{0}")]
    VideoInit(ProResEncoderError),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("Already finished")]
    AlreadyFinished,
    #[error("{0}")]
    WriteTrailerFailed(ffmpeg::Error),
}

impl MOVFile {
    pub fn init(
        output: PathBuf,
        video: impl FnOnce(&mut format::context::Output) -> Result<ProResEncoder, ProResEncoderError>,
    ) -> Result<Self, InitError> {
        Self::init_with_reserved_path(output, None, video)
    }

    pub fn init_with_reserved_path(
        mut output: PathBuf,
        reserved_path: Option<&std::path::Path>,
        video: impl FnOnce(&mut format::context::Output) -> Result<ProResEncoder, ProResEncoderError>,
    ) -> Result<Self, InitError> {
        let mut output = if let Some(path) = reserved_path {
            format::output_as(path, "mov")
        } else {
            output.set_extension("mov");
            if let Some(parent) = output.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            format::output_as(&output, "mov")
        }
        .map_err(InitError::Ffmpeg)?;
        let video = video(&mut output).map_err(InitError::VideoInit)?;

        output.write_header().map_err(InitError::Ffmpeg)?;

        Ok(Self {
            output,
            video,
            is_finished: false,
        })
    }

    pub fn queue_video_frame(
        &mut self,
        frame: &mut frame::Video,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video.queue_frame(frame, timestamp, &mut self.output)
    }

    pub fn finish(&mut self) -> Result<(), FinishError> {
        if self.is_finished {
            return Err(FinishError::AlreadyFinished);
        }

        self.is_finished = true;

        self.video
            .flush(&mut self.output)
            .map_err(FinishError::WriteTrailerFailed)?;
        self.output
            .write_trailer()
            .map_err(FinishError::WriteTrailerFailed)?;

        Ok(())
    }
}

impl Drop for MOVFile {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_media_info::{RawVideoFormat, VideoInfo};

    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 48;

    fn shade(index: usize) -> u8 {
        (16 + index * 9) as u8
    }

    fn decoded_shades(path: &std::path::Path) -> Vec<u8> {
        let mut input = format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let stream_index = stream.index();
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        let mut scaler = ffmpeg::software::scaling::Context::get(
            decoder.format(),
            WIDTH,
            HEIGHT,
            format::Pixel::RGBA,
            WIDTH,
            HEIGHT,
            ffmpeg::software::scaling::Flags::POINT,
        )
        .unwrap();

        let mut shades = Vec::new();
        let mut decoded = frame::Video::empty();
        let mut rgba = frame::Video::empty();
        let mut receive = |decoder: &mut ffmpeg::decoder::Video, shades: &mut Vec<u8>| {
            while decoder.receive_frame(&mut decoded).is_ok() {
                scaler.run(&decoded, &mut rgba).unwrap();
                shades.push(rgba.data(0)[0]);
            }
        };
        for (stream, packet) in input.packets() {
            if stream.index() == stream_index {
                decoder.send_packet(&packet).unwrap();
                receive(&mut decoder, &mut shades);
            }
        }
        decoder.send_eof().unwrap();
        receive(&mut decoder, &mut shades);
        shades
    }

    fn decoded_first_frame(path: &std::path::Path) -> frame::Video {
        let mut input = format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let stream_index = stream.index();
        let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        let mut decoded = frame::Video::empty();
        for (stream, packet) in input.packets() {
            if stream.index() == stream_index {
                decoder.send_packet(&packet).unwrap();
                if decoder.receive_frame(&mut decoded).is_ok() {
                    return decoded;
                }
            }
        }
        decoder.send_eof().unwrap();
        decoder.receive_frame(&mut decoded).unwrap();
        decoded
    }

    fn encode_solid_frames(path: &std::path::Path, pixel: [u8; 4]) {
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, WIDTH, HEIGHT, 30);
        let mut mov = MOVFile::init(path.to_path_buf(), |output| {
            ProResEncoder::builder(info).build(output)
        })
        .unwrap();
        let mut source = frame::Video::new(format::Pixel::RGBA, WIDTH, HEIGHT);
        for target in source.data_mut(0).chunks_exact_mut(4) {
            target.copy_from_slice(&pixel);
        }
        for index in 0..8 {
            mov.queue_video_frame(&mut source, Duration::from_secs_f64(index as f64 / 30.0))
                .unwrap();
        }
        mov.finish().unwrap();
    }

    #[test]
    fn colour_and_straight_alpha_are_encoded_as_bt709_limited_range() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("red.mov");
        encode_solid_frames(&path, [220, 40, 40, 128]);

        let decoded = decoded_first_frame(&path);
        assert_eq!(decoded.format(), format::Pixel::YUVA444P12LE);
        let sample = |plane: usize| {
            f64::from(u16::from_le_bytes([
                decoded.data(plane)[0],
                decoded.data(plane)[1],
            ])) / 16.0
        };
        let [y, cb, cr, alpha] = [sample(0), sample(1), sample(2), sample(3)];
        // (220,40,40) is Y 83.2, Cb 109.9, Cr 207.1 in BT.709 limited range.
        // BT.601 would give Y 96 and Cb 101, full range Y 78, and an encoder
        // that read the input as premultiplied would brighten red to 255.
        assert!((y - 83.2).abs() <= 1.5, "Y {y}");
        assert!((cb - 109.9).abs() <= 1.5, "Cb {cb}");
        assert!((cr - 207.1).abs() <= 1.5, "Cr {cr}");
        assert!((alpha - 128.0).abs() <= 1.5, "alpha {alpha}");
    }

    #[test]
    fn opaque_alpha_is_exactly_opaque_at_12_bits() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opaque.mov");
        encode_solid_frames(&path, [220, 40, 40, 255]);

        let decoded = decoded_first_frame(&path);
        assert_eq!(decoded.format(), format::Pixel::YUVA444P12LE);
        let rows = decoded
            .data(3)
            .chunks_exact(decoded.stride(3))
            .take(HEIGHT as usize);
        for row in rows {
            for sample in row[..WIDTH as usize * 2].chunks_exact(2) {
                assert_eq!(u16::from_le_bytes([sample[0], sample[1]]), 4095);
            }
        }
    }

    #[test]
    fn every_queued_frame_is_encoded_with_its_own_pixels() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frames.mov");
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, WIDTH, HEIGHT, 30);
        let mut mov = MOVFile::init(path.clone(), |output| {
            ProResEncoder::builder(info).build(output)
        })
        .unwrap();

        let frame_count = 24;
        let mut source = frame::Video::new(format::Pixel::RGBA, WIDTH, HEIGHT);
        for index in 0..frame_count {
            let value = shade(index);
            source.data_mut(0).fill(value);
            for pixel in source.data_mut(0).chunks_exact_mut(4) {
                pixel[3] = 255;
            }
            mov.queue_video_frame(&mut source, Duration::from_secs_f64(index as f64 / 30.0))
                .unwrap();
        }
        mov.finish().unwrap();

        let shades = decoded_shades(&path);
        assert_eq!(shades.len(), frame_count);
        for (index, actual) in shades.into_iter().enumerate() {
            let expected = shade(index);
            assert!(
                actual.abs_diff(expected) <= 2,
                "frame {index} decoded as {actual}, expected {expected}"
            );
        }
    }
}
