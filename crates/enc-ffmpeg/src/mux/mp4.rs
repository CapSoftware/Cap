use cap_media_info::RawVideoFormat;
use ffmpeg::{format, frame};
use std::{path::PathBuf, time::Duration};
use tracing::*;

use crate::{
    PacketSink,
    audio::AudioEncoder,
    h264,
    video::h264::{H264Encoder, H264EncoderError},
};

pub struct MP4File {
    #[allow(unused)]
    tag: &'static str,
    output: format::context::Output,
    video: H264Encoder,
    audio: Option<Box<dyn AudioEncoder + Send>>,
    is_finished: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("{0:?}")]
    Ffmpeg(ffmpeg::Error),
    #[error("Video/{0}")]
    VideoInit(H264EncoderError),
    #[error("Audio/{0}")]
    AudioInit(Box<dyn std::error::Error>),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("Already finished")]
    AlreadyFinished,
    #[error("{0}")]
    WriteTrailerFailed(ffmpeg::Error),
}

pub struct FinishResult {
    pub video_finish: Result<(), ffmpeg::Error>,
    pub audio_finish: Result<(), ffmpeg::Error>,
}

impl MP4File {
    pub fn init(
        tag: &'static str,
        output: PathBuf,
        faststart: bool,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        Self::init_with_reserved_path(tag, output, None, faststart, video, audio)
    }

    pub fn init_with_reserved_path(
        tag: &'static str,
        output: PathBuf,
        reserved_path: Option<&std::path::Path>,
        faststart: bool,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        Self::init_with_reserved_path_and_moov(
            tag,
            output,
            reserved_path,
            faststart,
            None,
            video,
            audio,
        )
    }

    /// `moov_bytes` reserves header space before mdat so movenc can write the
    /// moov there in its trailer without the full-file faststart shift.
    pub fn init_with_reserved_path_and_moov(
        tag: &'static str,
        mut output: PathBuf,
        reserved_path: Option<&std::path::Path>,
        faststart: bool,
        moov_bytes: Option<u64>,
        video: impl FnOnce(&mut format::context::Output) -> Result<H264Encoder, H264EncoderError>,
        audio: impl FnOnce(
            &mut format::context::Output,
        )
            -> Option<Result<Box<dyn AudioEncoder + Send>, Box<dyn std::error::Error>>>,
    ) -> Result<Self, InitError> {
        let mut output = if let Some(path) = reserved_path {
            format::output_as(path, "mp4")
        } else {
            output.set_extension("mp4");
            if let Some(parent) = output.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            format::output(&output)
        }
        .map_err(InitError::Ffmpeg)?;

        trace!("Preparing encoders for mp4 file");

        let video = video(&mut output).map_err(InitError::VideoInit)?;
        let audio = audio(&mut output)
            .transpose()
            .map_err(InitError::AudioInit)?;

        info!("Prepared encoders for mp4 file");

        if let Some(bytes) = moov_bytes {
            let mut opts = ffmpeg::Dictionary::new();
            opts.set("moov_size", &bytes.to_string());
            output
                .write_header_with(opts)
                .map(|_| ())
                .map_err(InitError::Ffmpeg)?;
        } else if faststart {
            let mut opts = ffmpeg::Dictionary::new();
            opts.set("movflags", "+faststart");
            output
                .write_header_with(opts)
                .map(|_| ())
                .map_err(InitError::Ffmpeg)?;
        } else {
            output.write_header().map_err(InitError::Ffmpeg)?;
        }

        Ok(Self {
            tag,
            output,
            video,
            audio,
            is_finished: false,
        })
    }

    pub fn video_format() -> RawVideoFormat {
        RawVideoFormat::Yuv420p
    }

    pub fn video_encoder(&self) -> &H264Encoder {
        &self.video
    }

    pub fn queue_video_frame(
        &mut self,
        frame: frame::Video,
        timestamp: Duration,
    ) -> Result<(), h264::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video.queue_frame(frame, timestamp, &mut self.output)
    }

    pub fn queue_video_frame_reusable(
        &mut self,
        frame: &mut frame::Video,
        converted_frame: &mut Option<frame::Video>,
        timestamp: Duration,
    ) -> Result<(), h264::QueueFrameError> {
        if self.is_finished {
            return Ok(());
        }

        self.video
            .queue_frame_reusable(frame, converted_frame, timestamp, &mut self.output)
    }

    pub fn queue_audio_frame(&mut self, frame: frame::Audio) {
        if self.is_finished {
            return;
        }

        let Some(audio) = &mut self.audio else {
            return;
        };

        audio.send_frame(frame, &mut self.output);
    }

    pub fn try_queue_audio_frame(&mut self, frame: frame::Audio) -> Result<(), ffmpeg::Error> {
        if self.is_finished {
            return Err(ffmpeg::Error::Eof);
        }

        let Some(audio) = &mut self.audio else {
            return Err(ffmpeg::Error::StreamNotFound);
        };

        audio.try_send_frame(frame, &mut self.output)
    }

    pub fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    pub fn write_packets(
        &mut self,
        packets: impl IntoIterator<Item = ffmpeg::Packet>,
    ) -> Result<(), ffmpeg::Error> {
        if self.is_finished {
            return Err(ffmpeg::Error::Eof);
        }

        for packet in packets {
            self.output.write_packet(packet)?;
        }
        Ok(())
    }

    /// Hands back an audio encoder that ran off this file's thread so
    /// [`Self::finish`] flushes it after the video encoder, as it would
    /// have if the file had owned it throughout.
    pub fn attach_audio(&mut self, audio: Box<dyn AudioEncoder + Send>) {
        self.audio = Some(audio);
    }

    pub fn finish(&mut self) -> Result<FinishResult, FinishError> {
        if self.is_finished {
            return Err(FinishError::AlreadyFinished);
        }

        self.is_finished = true;

        tracing::info!("MP4Encoder: Finishing encoding");

        let video_finish = self.video.flush(&mut self.output).inspect_err(|e| {
            error!("Failed to finish video encoder: {e:#}");
        });

        let audio_finish = self
            .audio
            .as_mut()
            .map(|enc| {
                tracing::info!("MP4Encoder: Flushing audio encoder");
                enc.flush(&mut self.output).inspect_err(|e| {
                    error!("Failed to finish audio encoder: {e:#}");
                })
            })
            .unwrap_or(Ok(()));

        tracing::info!("MP4Encoder: Writing trailer");
        self.output
            .write_trailer()
            .map_err(FinishError::WriteTrailerFailed)?;

        Ok(FinishResult {
            video_finish,
            audio_finish,
        })
    }

    pub fn video(&self) -> &H264Encoder {
        &self.video
    }

    pub fn video_mut(&mut self) -> &mut H264Encoder {
        &mut self.video
    }
}

impl Drop for MP4File {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

pub struct MP4Input {
    pub video: frame::Video,
    pub audio: Option<frame::Audio>,
}

unsafe impl Send for H264Encoder {}
