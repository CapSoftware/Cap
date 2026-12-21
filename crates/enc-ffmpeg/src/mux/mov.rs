use ffmpeg::{format, frame};
use std::{path::PathBuf, time::Duration};

use crate::video::prores::{DirtyRect, ProResEncoder, ProResEncoderError};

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

    pub fn queue_rgba_frame(
        &mut self,
        rgba_data: &[u8],
        src_stride: usize,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video
            .queue_rgba_frame(rgba_data, src_stride, timestamp, &mut self.output)
    }

    pub fn queue_rgba_dirty_rect(
        &mut self,
        rgba_data: &[u8],
        src_stride: usize,
        dirty_rect: DirtyRect,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video.queue_rgba_dirty_rect(
            rgba_data,
            src_stride,
            dirty_rect,
            timestamp,
            &mut self.output,
        )
    }

    pub fn queue_video_frame_dirty_rect(
        &mut self,
        frame: &mut frame::Video,
        dirty_rect: DirtyRect,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video
            .queue_frame_dirty_rect(frame, dirty_rect, timestamp, &mut self.output)
    }

    pub fn queue_repeated_frame(
        &mut self,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video.queue_repeated_frame(timestamp, &mut self.output)
    }

    pub fn queue_empty_transparent_frame(
        &mut self,
        timestamp: Duration,
    ) -> Result<(), crate::video::prores::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video
            .queue_empty_transparent_frame(timestamp, &mut self.output)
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

    #[test]
    fn mov_mixed_full_dirty_repeat_and_empty_matches_full_reencode() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ref_path = dir.path().join("mixed_ref.mov");
        let opt_path = dir.path().join("mixed_opt.mov");
        let width = 320u32;
        let height = 240u32;
        let fps = 60u32;
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, fps);

        let mut ref_mov = MOVFile::init(ref_path.clone(), |output| {
            ProResEncoder::builder(info).build(output)
        })
        .unwrap();
        let mut opt_mov = MOVFile::init(opt_path.clone(), |output| {
            ProResEncoder::builder(info).build(output)
        })
        .unwrap();

        let stride = width as usize * 4;
        let mut buf = vec![0u8; stride * height as usize];
        let mut video_frame = frame::Video::new(format::Pixel::RGBA, width, height);
        let copy_to_frame = |src: &[u8], dst: &mut frame::Video| {
            let dst_stride = dst.stride(0);
            for row in 0..height as usize {
                dst.data_mut(0)[row * dst_stride..row * dst_stride + stride]
                    .copy_from_slice(&src[row * stride..(row + 1) * stride]);
            }
        };

        for idx in 0..19u32 {
            let ts = Duration::from_secs_f64(idx as f64 / fps as f64);
            match idx {
                0 | 1 => {
                    buf.fill(0);
                    copy_to_frame(&buf, &mut video_frame);
                    ref_mov.queue_video_frame(&mut video_frame, ts).unwrap();
                    opt_mov.queue_empty_transparent_frame(ts).unwrap();
                }
                2 | 3 => {
                    if idx == 2 {
                        for (i, px) in buf.chunks_exact_mut(4).enumerate() {
                            px[0] = (i % 251) as u8;
                            px[1] = ((i / 7) % 251) as u8;
                            px[2] = ((i / 13) % 251) as u8;
                            px[3] = 255;
                        }
                    }
                    copy_to_frame(&buf, &mut video_frame);
                    ref_mov.queue_video_frame(&mut video_frame, ts).unwrap();
                    if idx == 2 {
                        opt_mov.queue_rgba_frame(&buf, stride, ts).unwrap();
                    } else {
                        opt_mov.queue_repeated_frame(ts).unwrap();
                    }
                }
                4..=14 => {
                    let dirty = DirtyRect {
                        x: (idx * 17) % (width - 60),
                        y: (idx * 13) % (height - 60),
                        width: 48,
                        height: 44,
                    };
                    if idx != 8 && idx != 9 {
                        buf.fill(0);
                        for y in dirty.y..dirty.y + dirty.height {
                            for x in dirty.x..dirty.x + dirty.width {
                                let off = y as usize * stride + x as usize * 4;
                                buf[off] = ((x + idx * 11) & 0xFF) as u8;
                                buf[off + 1] = ((y + idx * 19) & 0xFF) as u8;
                                buf[off + 2] = 220;
                                buf[off + 3] = 180;
                            }
                        }
                    }
                    copy_to_frame(&buf, &mut video_frame);
                    ref_mov.queue_video_frame(&mut video_frame, ts).unwrap();
                    if idx == 8 || idx == 9 {
                        opt_mov.queue_repeated_frame(ts).unwrap();
                    } else {
                        opt_mov
                            .queue_rgba_dirty_rect(&buf, stride, dirty, ts)
                            .unwrap();
                    }
                }
                15 | 16 => {
                    buf.fill(0);
                    copy_to_frame(&buf, &mut video_frame);
                    ref_mov.queue_video_frame(&mut video_frame, ts).unwrap();
                    if idx == 15 {
                        opt_mov.queue_empty_transparent_frame(ts).unwrap();
                    } else {
                        opt_mov.queue_repeated_frame(ts).unwrap();
                    }
                }
                _ => {
                    if idx == 17 {
                        for (i, px) in buf.chunks_exact_mut(4).enumerate() {
                            px[0] = 40;
                            px[1] = (i % 199) as u8;
                            px[2] = 210;
                            px[3] = 255;
                        }
                    }
                    copy_to_frame(&buf, &mut video_frame);
                    ref_mov.queue_video_frame(&mut video_frame, ts).unwrap();
                    if idx == 17 {
                        opt_mov.queue_rgba_frame(&buf, stride, ts).unwrap();
                    } else {
                        opt_mov.queue_repeated_frame(ts).unwrap();
                    }
                }
            }
        }
        ref_mov.finish().unwrap();
        opt_mov.finish().unwrap();

        let read_packets = |path: &std::path::Path| {
            let mut input = format::input(path).unwrap();
            let stream_index = input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .unwrap()
                .index();
            input
                .packets()
                .filter(|(s, _)| s.index() == stream_index)
                .map(|(_, p)| {
                    (
                        p.pts(),
                        p.dts(),
                        p.duration(),
                        p.data().unwrap_or(&[]).to_vec(),
                    )
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(read_packets(&ref_path), read_packets(&opt_path));
    }
}
