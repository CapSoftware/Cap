use cap_media_info::AudioInfo;
use ffmpeg::{format, frame};
use std::{path::PathBuf, time::Duration};

use super::write_behind::{AUDIO_BUDGET_BYTES, MuxSink, MuxTarget};
use crate::audio::aac::{AACEncoder, AACEncoderError};

pub struct FragmentedAudioFile {
    file: Placement,
    codec_name: Option<String>,
}

enum Placement {
    Caller(Box<AudioFile>),
    #[cfg(windows)]
    Pinned(media_foundation::PinnedFile),
}

struct AudioFile {
    encoder: AACEncoder,
    output: MuxSink<AudioOutput>,
    finished: bool,
    has_frames: bool,
}

struct AudioOutput(format::context::Output);

impl MuxTarget for AudioOutput {
    fn output(&self) -> &format::context::Output {
        &self.0
    }

    fn output_mut(&mut self) -> &mut format::context::Output {
        &mut self.0
    }
}

#[derive(thiserror::Error, Debug)]
pub enum InitError {
    #[error("FFmpeg: {0}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Encoder: {0}")]
    Encoder(#[from] AACEncoderError),
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(thiserror::Error, Debug)]
pub enum FinishError {
    #[error("Already finished")]
    AlreadyFinished,
    #[error("{0}")]
    WriteTrailerFailed(ffmpeg::Error),
    #[error("Output writer did not finish")]
    StorageStalled(#[from] crate::mux::write_behind::StorageStalled),
}

fn option_result(value: i32) -> Result<(), ffmpeg::Error> {
    if value < 0 {
        Err(ffmpeg::Error::from(value))
    } else {
        Ok(())
    }
}

fn configure_fragmentation(output: &mut format::context::Output) -> Result<(), ffmpeg::Error> {
    // Audio-only streams cannot trigger frag_keyframe. Fragment cuts and AVIO
    // flushes are separate requirements for exposing bytes before finalization.
    unsafe {
        let context = output.as_mut_ptr();
        option_result(ffmpeg::ffi::av_opt_set(
            (*context).priv_data,
            c"movflags".as_ptr(),
            c"frag_keyframe+empty_moov+default_base_moof+skip_trailer".as_ptr(),
            0,
        ))?;
        option_result(ffmpeg::ffi::av_opt_set_int(
            (*context).priv_data,
            c"frag_duration".as_ptr(),
            2_000_000,
            0,
        ))?;
        option_result(ffmpeg::ffi::av_opt_set_int(
            context.cast(),
            c"flush_packets".as_ptr(),
            1,
            0,
        ))
    }
}

type EncoderInit = dyn FnOnce(AudioInfo, &mut format::context::Output) -> Result<AACEncoder, AACEncoderError>
    + Send;

impl FragmentedAudioFile {
    pub fn init(output_path: PathBuf, audio_config: AudioInfo) -> Result<Self, InitError> {
        Self::open(
            output_path,
            audio_config,
            Box::new(AACEncoder::init_for_recording),
        )
    }

    #[doc(hidden)]
    pub fn init_with_encoder_preference(
        output_path: PathBuf,
        audio_config: AudioInfo,
        prefer_platform_encoder: bool,
    ) -> Result<Self, InitError> {
        Self::open(
            output_path,
            audio_config,
            Box::new(move |config, output| {
                AACEncoder::init_for_recording_with(prefer_platform_encoder, config, output)
            }),
        )
    }

    fn open(
        output_path: PathBuf,
        audio_config: AudioInfo,
        encoder_init: Box<EncoderInit>,
    ) -> Result<Self, InitError> {
        #[cfg(windows)]
        return media_foundation::open(output_path, audio_config, encoder_init);
        #[cfg(not(windows))]
        AudioFile::init(output_path, audio_config, encoder_init)
            .map(|file| Self::on_caller(Box::new(file)))
    }

    fn on_caller(file: Box<AudioFile>) -> Self {
        Self {
            codec_name: file.encoder.codec_name(),
            file: Placement::Caller(file),
        }
    }

    fn with<R: Send + 'static>(
        &mut self,
        job: impl FnOnce(&mut AudioFile) -> R + Send + 'static,
    ) -> Option<R> {
        match &mut self.file {
            Placement::Caller(file) => Some(job(file)),
            #[cfg(windows)]
            Placement::Pinned(file) => file.run(job),
        }
    }

    /// Hands encoded packets to a dedicated writer thread so a stalled
    /// output volume no longer blocks the caller (an async runtime worker in
    /// the recording pipeline). Bytes on disk and their order are unchanged.
    pub fn enable_write_behind(&mut self) -> std::io::Result<()> {
        self.with(AudioFile::enable_write_behind)
            .unwrap_or_else(|| Err(std::io::Error::other("audio encoder thread exited")))
    }

    pub fn codec_name(&self) -> Option<&str> {
        self.codec_name.as_deref()
    }

    pub fn queue_frame(
        &mut self,
        frame: frame::Audio,
        timestamp: Duration,
    ) -> Result<(), ffmpeg::Error> {
        self.with(move |file| file.queue_frame(frame, timestamp))
            .unwrap_or(Err(ffmpeg::Error::Bug))
    }

    pub fn is_write_behind(&self) -> bool {
        match &self.file {
            Placement::Caller(file) => file.output.is_write_behind(),
            #[cfg(windows)]
            Placement::Pinned(file) => file
                .run(|file| file.output.is_write_behind())
                .unwrap_or(false),
        }
    }

    pub fn finish(&mut self) -> Result<Result<(), ffmpeg::Error>, FinishError> {
        self.finish_with_timestamp(Duration::ZERO)
    }

    pub fn finish_with_timestamp(
        &mut self,
        timestamp: Duration,
    ) -> Result<Result<(), ffmpeg::Error>, FinishError> {
        self.with(move |file| file.finish_with_timestamp(timestamp))
            .unwrap_or(Err(FinishError::WriteTrailerFailed(ffmpeg::Error::Bug)))
    }
}

impl AudioFile {
    fn init(
        mut output_path: PathBuf,
        audio_config: AudioInfo,
        encoder_init: Box<EncoderInit>,
    ) -> Result<Self, InitError> {
        output_path.set_extension("m4a");

        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut output = format::output_as(&output_path, "mp4")?;

        configure_fragmentation(&mut output)?;

        let encoder = encoder_init(audio_config, &mut output)?;

        output.write_header()?;

        Ok(Self {
            encoder,
            output: MuxSink::Direct(AudioOutput(output)),
            finished: false,
            has_frames: false,
        })
    }

    fn enable_write_behind(&mut self) -> std::io::Result<()> {
        self.output.enable_write_behind("audio", AUDIO_BUDGET_BYTES)
    }

    fn queue_frame(
        &mut self,
        frame: frame::Audio,
        timestamp: Duration,
    ) -> Result<(), ffmpeg::Error> {
        if self.finished && self.output.is_write_behind() {
            return Err(ffmpeg::Error::Exit);
        }
        self.has_frames = true;
        self.encoder
            .send_frame_to(frame, timestamp, &mut self.output)
    }

    fn finish_with_timestamp(
        &mut self,
        _: Duration,
    ) -> Result<Result<(), ffmpeg::Error>, FinishError> {
        if self.finished {
            return Err(FinishError::AlreadyFinished);
        }

        self.finished = true;

        let has_frames = self.has_frames;
        let encoder = &mut self.encoder;
        let (flush_result, trailer_result) = self
            .output
            .finish(
                |output| {
                    if has_frames {
                        encoder.flush_to(output)
                    } else {
                        Ok(())
                    }
                },
                |output: &mut AudioOutput, flush_result| (flush_result, output.0.write_trailer()),
            )
            .map_err(FinishError::StorageStalled)?;
        finish_result(flush_result, trailer_result)
    }
}

fn finish_result(
    flush_result: Result<(), ffmpeg::Error>,
    trailer_result: Result<(), ffmpeg::Error>,
) -> Result<Result<(), ffmpeg::Error>, FinishError> {
    trailer_result.map_err(FinishError::WriteTrailerFailed)?;
    Ok(flush_result)
}

impl Drop for AudioFile {
    fn drop(&mut self) {
        let _ = self.finish_with_timestamp(Duration::ZERO);
    }
}

/// FFmpeg's `aac_mf` initializes COM on the thread that opens it and
/// uninitializes it on the thread that closes it, and the recording pipeline
/// opens, feeds and finishes a file from different threads. A file using it
/// therefore lives on one thread of its own, in a multithreaded apartment,
/// from open to drop.
#[cfg(windows)]
mod media_foundation {
    use super::*;
    use std::{sync::mpsc, thread::JoinHandle};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

    type Job = Box<dyn FnOnce(&mut AudioFile) + Send>;

    pub(super) struct PinnedFile {
        jobs: Option<mpsc::Sender<Job>>,
        thread: Option<JoinHandle<()>>,
    }

    enum Opened {
        Pinned,
        HandedBack(Box<AudioFile>),
    }

    struct Apartment;

    impl Apartment {
        fn enter() -> Option<Self> {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
                .is_ok()
                .then_some(Self)
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    pub(super) fn open(
        output_path: PathBuf,
        audio_config: AudioInfo,
        encoder_init: Box<EncoderInit>,
    ) -> Result<FragmentedAudioFile, InitError> {
        let (opened_tx, opened_rx) = mpsc::sync_channel(1);
        let (jobs_tx, jobs_rx) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new()
            .name("aac-mf-encoder".into())
            .spawn(move || {
                let _apartment = Apartment::enter();
                let mut file = match AudioFile::init(output_path, audio_config, encoder_init) {
                    Ok(file) if file.encoder.codec_name().as_deref() == Some("aac_mf") => file,
                    opened => {
                        let _ =
                            opened_tx.send(opened.map(|file| Opened::HandedBack(Box::new(file))));
                        return;
                    }
                };
                let _ = opened_tx.send(Ok(Opened::Pinned));
                for job in jobs_rx {
                    job(&mut file);
                }
            })?;

        let opened = opened_rx.recv();
        if let Ok(Ok(Opened::Pinned)) = opened {
            return Ok(FragmentedAudioFile {
                file: Placement::Pinned(PinnedFile {
                    jobs: Some(jobs_tx),
                    thread: Some(thread),
                }),
                codec_name: Some("aac_mf".to_owned()),
            });
        }
        let _ = thread.join();
        match opened {
            Ok(Ok(Opened::HandedBack(file))) => Ok(FragmentedAudioFile::on_caller(file)),
            Ok(Err(error)) => Err(error),
            Ok(Ok(Opened::Pinned)) | Err(_) => Err(InitError::FFmpeg(ffmpeg::Error::Bug)),
        }
    }

    impl PinnedFile {
        pub(super) fn run<R: Send + 'static>(
            &self,
            job: impl FnOnce(&mut AudioFile) -> R + Send + 'static,
        ) -> Option<R> {
            let (result_tx, result_rx) = mpsc::sync_channel(1);
            self.jobs
                .as_ref()?
                .send(Box::new(move |file| {
                    let _ = result_tx.send(job(file));
                }))
                .ok()?;
            result_rx.recv().ok()
        }
    }

    impl Drop for PinnedFile {
        fn drop(&mut self) {
            self.jobs.take();
            if let Some(thread) = self.thread.take()
                && thread.join().is_err()
            {
                tracing::error!("Media Foundation AAC encoder thread panicked");
            }
        }
    }
}

#[cfg(test)]
mod publication_tests {
    use super::*;
    use ffmpeg::{ChannelLayout, format::Sample, format::sample::Type};
    use std::ffi::CStr;

    fn value(output: &mut format::context::Output, name: &CStr, private: bool) -> i64 {
        unsafe {
            let context = output.as_mut_ptr();
            let target = if private {
                (*context).priv_data
            } else {
                context.cast()
            };
            let mut result = 0;
            assert_eq!(
                ffmpeg::ffi::av_opt_get_int(target, name.as_ptr(), 0, &mut result),
                0
            );
            result
        }
    }

    fn queue_tone(output: &mut FragmentedAudioFile, blocks: i64) {
        for block in 0..blocks {
            let mut frame =
                ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), 1024, ChannelLayout::MONO);
            frame.set_rate(48_000);
            for (index, value) in frame.data_mut(0)[..1024 * 4]
                .chunks_exact_mut(4)
                .enumerate()
            {
                let position = (block * 1024) as f32 + index as f32;
                let sample = 0.125 * (position * 880.0 * std::f32::consts::TAU / 48_000.0).sin();
                value.copy_from_slice(&sample.to_ne_bytes());
            }
            output
                .queue_frame(
                    frame,
                    Duration::from_secs_f64(block as f64 * 1024.0 / 48_000.0),
                )
                .unwrap();
        }
    }

    #[test]
    fn fragmented_audio_sets_both_publication_options() {
        let directory = tempfile::tempdir().unwrap();
        let mut output = format::output_as(&directory.path().join("options.m4a"), "mp4").unwrap();
        configure_fragmentation(&mut output).unwrap();
        assert_eq!(value(&mut output, c"frag_duration", true), 2_000_000);
        assert_eq!(value(&mut output, c"flush_packets", false), 1);
        assert_ne!(value(&mut output, c"movflags", true), 0);
    }

    #[test]
    fn fragmented_audio_rejects_unsupported_mux_options() {
        let directory = tempfile::tempdir().unwrap();
        let mut output = format::output_as(&directory.path().join("wrong.ogg"), "ogg").unwrap();
        assert!(configure_fragmentation(&mut output).is_err());
    }

    #[test]
    fn fragmented_audio_option_errors_are_not_ignored() {
        assert!(option_result(0).is_ok());
        assert!(option_result(-22).is_err());
        assert!(option_result(ffmpeg::ffi::AVERROR_OPTION_NOT_FOUND).is_err());
    }

    #[test]
    fn fragmented_audio_exposes_packets_before_finish() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("before-finish.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output = FragmentedAudioFile::init(path.clone(), info).unwrap();
        queue_tone(&mut output, 120);
        let mut input = format::input(&path).unwrap();
        assert!(input.packets().next().is_some());
        drop(input);
        output.finish().unwrap().unwrap();
    }

    #[test]
    fn write_behind_audio_matches_inline_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let inline_path = directory.path().join("inline.m4a");
        let mut inline = FragmentedAudioFile::init(inline_path.clone(), info).unwrap();
        queue_tone(&mut inline, 300);
        inline.finish().unwrap().unwrap();

        let behind_path = directory.path().join("behind.m4a");
        let mut behind = FragmentedAudioFile::init(behind_path.clone(), info).unwrap();
        behind.enable_write_behind().unwrap();
        queue_tone(&mut behind, 300);
        behind.with(|file| file.output.drain()).unwrap();
        let mut input = format::input(&behind_path).unwrap();
        assert!(input.packets().next().is_some());
        drop(input);
        behind.finish().unwrap().unwrap();

        assert_eq!(
            std::fs::read(&inline_path).unwrap(),
            std::fs::read(&behind_path).unwrap()
        );
    }

    #[test]
    fn write_behind_audio_rejects_frames_after_finish() {
        let directory = tempfile::tempdir().unwrap();
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output =
            FragmentedAudioFile::init(directory.path().join("finished.m4a"), info).unwrap();
        output.enable_write_behind().unwrap();
        queue_tone(&mut output, 10);
        output.finish().unwrap().unwrap();
        let frame =
            ffmpeg::frame::Audio::new(Sample::F32(Type::Packed), 1024, ffmpeg::ChannelLayout::MONO);
        assert_eq!(
            output.queue_frame(frame, Duration::from_secs(1)),
            Err(ffmpeg::Error::Exit)
        );
    }

    #[test]
    fn short_fragmented_audio_remains_readable_after_finish() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("short.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output = FragmentedAudioFile::init(path.clone(), info).unwrap();
        queue_tone(&mut output, 10);
        output.finish().unwrap().unwrap();
        let mut input = format::input(&path).unwrap();
        assert!(input.packets().next().is_some());
    }

    #[test]
    fn fragmented_audio_terminal_success_requires_both_stages() {
        assert!(matches!(finish_result(Ok(()), Ok(())), Ok(Ok(()))));
    }

    #[test]
    fn fragmented_audio_preserves_encoder_flush_failure() {
        assert!(matches!(
            finish_result(Err(ffmpeg::Error::InvalidData), Ok(())),
            Ok(Err(ffmpeg::Error::InvalidData))
        ));
    }

    #[test]
    fn fragmented_audio_reports_trailer_failure() {
        assert!(matches!(
            finish_result(Ok(()), Err(ffmpeg::Error::InvalidData)),
            Err(FinishError::WriteTrailerFailed(ffmpeg::Error::InvalidData))
        ));
    }

    #[test]
    fn fragmented_audio_reports_trailer_failure_after_failed_flush() {
        assert!(matches!(
            finish_result(Err(ffmpeg::Error::InvalidData), Err(ffmpeg::Error::Bug)),
            Err(FinishError::WriteTrailerFailed(ffmpeg::Error::Bug))
        ));
    }

    #[test]
    fn fragmented_audio_does_not_assume_reported_eof_is_benign() {
        assert!(matches!(
            finish_result(Err(ffmpeg::Error::Eof), Ok(())),
            Ok(Err(ffmpeg::Error::Eof))
        ));
        assert!(matches!(
            finish_result(Ok(()), Err(ffmpeg::Error::Eof)),
            Err(FinishError::WriteTrailerFailed(ffmpeg::Error::Eof))
        ));
    }

    #[test]
    fn fragmented_audio_empty_track_without_io_error_can_finish() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("empty-finish.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output = FragmentedAudioFile::init(path, info).unwrap();
        output.finish().unwrap().unwrap();
    }

    fn set_output_error(output: &mut FragmentedAudioFile) {
        output
            .with(|file| unsafe {
                let context = file.output.with_target(|output| output.0.as_mut_ptr());
                assert!(!(*context).pb.is_null());
                (*(*context).pb).error = ffmpeg::Error::Other {
                    errno: ffmpeg::error::EIO,
                }
                .into();
            })
            .unwrap();
    }

    #[test]
    fn fragmented_audio_sticky_io_error_cannot_report_terminal_success() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("failed-finish.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output = FragmentedAudioFile::init(path.clone(), info).unwrap();
        queue_tone(&mut output, 120);
        let prefix = std::fs::read(&path).unwrap();
        assert!(!prefix.is_empty());
        set_output_error(&mut output);
        assert!(!matches!(output.finish(), Ok(Ok(()))));
        assert!(matches!(output.finish(), Err(FinishError::AlreadyFinished)));
        drop(output);
        assert!(std::fs::read(&path).unwrap().starts_with(&prefix));
    }

    #[test]
    fn fragmented_audio_empty_track_trailer_error_is_reported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("empty-failed-finish.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);
        let mut output = FragmentedAudioFile::init(path.clone(), info).unwrap();
        set_output_error(&mut output);
        assert!(matches!(
            output.finish(),
            Err(FinishError::WriteTrailerFailed(_))
        ));
        drop(output);
        assert!(path.exists());
    }
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod recording_encoder_tests {
    use super::*;
    use ffmpeg::{
        Rescale,
        codec::context,
        format::{Sample, sample::Type},
    };
    use std::path::Path;

    const RATE: u32 = 48_000;
    const FRAME_SAMPLES: usize = 960;
    const CLICK_SAMPLES: usize = 1;
    const FFMPEG_AAC_PRIMING: usize = AACEncoder::FFMPEG_AAC_PRIMING as usize;
    const PLATFORM_AAC: &str = match AACEncoder::PLATFORM_RECORDING_CODEC {
        Some(name) => name,
        None => "aac",
    };

    fn timeline_with_clicks(total: usize, clicks: &[usize]) -> Vec<f32> {
        let mut timeline = vec![0.0_f32; total];
        for &click in clicks {
            for sample in timeline
                .iter_mut()
                .take((click + CLICK_SAMPLES).min(total))
                .skip(click)
            {
                *sample = 0.9;
            }
        }
        timeline
    }

    fn encode_recording(
        prefer_platform_encoder: bool,
        channels: u16,
        timeline: &[f32],
        send_ranges: &[(usize, usize)],
    ) -> (Vec<f32>, i64, u64) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), RATE, channels);
        let mut file = FragmentedAudioFile::init_with_encoder_preference(
            path.clone(),
            info,
            prefer_platform_encoder,
        )
        .unwrap();
        assert_eq!(
            file.codec_name(),
            Some(if prefer_platform_encoder {
                PLATFORM_AAC
            } else {
                "aac"
            }),
            "requested the platform encoder={prefer_platform_encoder}, but opened {:?}",
            file.codec_name()
        );

        for &(start, len) in send_ranges {
            let mut position = start;
            while position < start + len {
                let samples = FRAME_SAMPLES.min(start + len - position);
                let mut frame =
                    frame::Audio::new(Sample::F32(Type::Packed), samples, info.channel_layout());
                frame.set_rate(RATE);
                for (index, bytes) in frame.data_mut(0)
                    [..samples * usize::from(channels) * size_of::<f32>()]
                    .chunks_exact_mut(size_of::<f32>())
                    .enumerate()
                {
                    bytes.copy_from_slice(
                        &timeline[position + index / usize::from(channels)].to_le_bytes(),
                    );
                }
                file.queue_frame(
                    frame,
                    Duration::from_secs_f64(position as f64 / f64::from(RATE)),
                )
                .unwrap();
                position += samples;
            }
        }

        file.finish().unwrap().unwrap();
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        let (samples, track_end) = decode_channel_zero(&path);
        (samples, track_end, bytes)
    }

    fn encode_recording_variable(
        prefer_platform_encoder: bool,
        channels: u16,
        timeline: &[f32],
        frame_sizes: &[usize],
    ) -> (Vec<f32>, i64, u64) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), RATE, channels);
        let mut file = FragmentedAudioFile::init_with_encoder_preference(
            path.clone(),
            info,
            prefer_platform_encoder,
        )
        .unwrap();
        assert_eq!(
            file.codec_name(),
            Some(if prefer_platform_encoder {
                PLATFORM_AAC
            } else {
                "aac"
            }),
            "requested the platform encoder={prefer_platform_encoder}, but opened {:?}",
            file.codec_name()
        );

        let mut position = 0;
        let mut frame_index = 0;
        while position < timeline.len() {
            let samples =
                frame_sizes[frame_index % frame_sizes.len()].min(timeline.len() - position);
            let mut frame =
                frame::Audio::new(Sample::F32(Type::Packed), samples, info.channel_layout());
            frame.set_rate(RATE);
            for (index, bytes) in frame.data_mut(0)
                [..samples * usize::from(channels) * size_of::<f32>()]
                .chunks_exact_mut(size_of::<f32>())
                .enumerate()
            {
                bytes.copy_from_slice(
                    &timeline[position + index / usize::from(channels)].to_le_bytes(),
                );
            }
            file.queue_frame(
                frame,
                Duration::from_nanos(position as u64 * 1_000_000_000 / u64::from(RATE)),
            )
            .unwrap();
            position += samples;
            frame_index += 1;
        }

        file.finish().unwrap().unwrap();
        let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        let (samples, track_end) = decode_channel_zero(&path);
        (samples, track_end, bytes)
    }

    fn decode_channel_zero(path: &Path) -> (Vec<f32>, i64) {
        let mut input = format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Audio).unwrap();
        let stream_index = stream.index();
        let time_base = stream.time_base();
        let mut decoder = context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .audio()
            .unwrap();
        let mut decoded = frame::Audio::empty();
        let mut samples = Vec::new();
        let mut track_end = i64::MIN;

        for (stream, packet) in input.packets() {
            if stream.index() != stream_index {
                continue;
            }
            if let Some(pts) = packet.pts() {
                track_end =
                    track_end.max((pts + packet.duration()).rescale(time_base, (1, 48_000)));
            }
            decoder.send_packet(&packet).unwrap();
            while decoder.receive_frame(&mut decoded).is_ok() {
                assert_eq!(decoded.format(), Sample::F32(Type::Planar));
                samples.extend_from_slice(decoded.plane::<f32>(0));
            }
        }
        decoder.send_eof().unwrap();
        while decoder.receive_frame(&mut decoded).is_ok() {
            assert_eq!(decoded.format(), Sample::F32(Type::Planar));
            samples.extend_from_slice(decoded.plane::<f32>(0));
        }
        (samples, track_end)
    }

    fn click_index(samples: &[f32]) -> usize {
        samples
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.abs().partial_cmp(&b.abs()).unwrap())
            .map(|(index, _)| index)
            .expect("no decoded samples")
    }

    fn click_positions(samples: &[f32]) -> Vec<usize> {
        let mut positions = Vec::new();
        let mut index = 0;
        while index < samples.len() {
            if samples[index].abs() > 0.2 {
                let window_end = (index + 512).min(samples.len());
                positions.push(index + click_index(&samples[index..window_end]));
                index = window_end;
            } else {
                index += 1;
            }
        }
        positions
    }

    #[test]
    fn recording_audio_click_retains_the_expected_priming_samples() {
        for channels in [1u16, 2] {
            let timeline = timeline_with_clicks(96_000, &[24_000]);
            let ranges = [(0usize, 96_000usize)];

            let (ffmpeg_samples, _, _) = encode_recording(false, channels, &timeline, &ranges);
            let ffmpeg_click = click_index(&ffmpeg_samples);
            assert_eq!(
                ffmpeg_click,
                24_000 + FFMPEG_AAC_PRIMING,
                "FFmpeg aac decoded the click at {ffmpeg_click} for {channels}ch"
            );

            let (platform_samples, _, _) = encode_recording(true, channels, &timeline, &ranges);
            let platform_click = click_index(&platform_samples);
            assert!(
                platform_click.abs_diff(ffmpeg_click) <= 4,
                "{PLATFORM_AAC} decoded the click at {platform_click}, FFmpeg at {ffmpeg_click} ({channels}ch)"
            );
        }
    }

    #[test]
    fn recording_audio_silence_filled_gap_decodes_the_same_with_both_encoders() {
        let frame_sizes = [441, 960, 1000, 512, 4800];
        for channels in [1u16, 2] {
            let timeline = timeline_with_clicks(168_000, &[24_000, 120_000]);

            let (ffmpeg_samples, ffmpeg_end, _) =
                encode_recording_variable(false, channels, &timeline, &frame_sizes);
            let (platform_samples, platform_end, _) =
                encode_recording_variable(true, channels, &timeline, &frame_sizes);

            let ffmpeg_clicks = click_positions(&ffmpeg_samples);
            let platform_clicks = click_positions(&platform_samples);
            assert_eq!(ffmpeg_clicks.len(), 2, "FFmpeg clicks: {ffmpeg_clicks:?}");
            assert_eq!(
                platform_clicks.len(),
                2,
                "{PLATFORM_AAC} clicks: {platform_clicks:?}"
            );
            for (index, (&ffmpeg_click, &platform_click)) in
                ffmpeg_clicks.iter().zip(&platform_clicks).enumerate()
            {
                let expected = [24_000usize, 120_000][index] + FFMPEG_AAC_PRIMING;
                assert_eq!(
                    ffmpeg_click, expected,
                    "FFmpeg aac decoded click {index} at {ffmpeg_click}, expected {expected} ({channels}ch)"
                );
                assert!(
                    platform_click.abs_diff(ffmpeg_click) <= 4,
                    "click {index}: {PLATFORM_AAC} {platform_click} vs FFmpeg {ffmpeg_click} ({channels}ch)"
                );
            }
            assert!(
                platform_samples.len().abs_diff(ffmpeg_samples.len()) <= 4,
                "decoded {} vs {} samples ({channels}ch)",
                platform_samples.len(),
                ffmpeg_samples.len()
            );
            assert!(
                platform_end.abs_diff(ffmpeg_end) <= 1,
                "track end {platform_end} vs {ffmpeg_end} ({channels}ch)"
            );
        }
    }

    #[test]
    fn recording_audio_track_ends_where_the_ffmpeg_track_ends() {
        let timeline = vec![0.0_f32; 47_123];
        let ranges = [(0usize, 47_123usize)];

        let (_, ffmpeg_end, _) = encode_recording(false, 1, &timeline, &ranges);
        let (_, platform_end, _) = encode_recording(true, 1, &timeline, &ranges);

        assert!(
            platform_end.abs_diff(ffmpeg_end) <= 1,
            "track end {platform_end} vs {ffmpeg_end}"
        );
    }

    #[test]
    fn recording_audio_uses_the_platform_encoder() {
        if std::env::var_os("CAP_RECORDING_FFMPEG_AAC").is_some_and(|v| !v.is_empty()) {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), RATE, 1);
        let file = FragmentedAudioFile::init(directory.path().join("audio.m4a"), info).unwrap();
        assert_eq!(file.codec_name(), Some(PLATFORM_AAC));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn recording_audio_silence_stays_small() {
        let timeline = vec![0.0_f32; 480_000];
        let ranges = [(0usize, 480_000usize)];
        let (_, _, bytes) = encode_recording(true, 2, &timeline, &ranges);
        assert!(
            bytes < 64 * 1024,
            "10s of stereo silence took {bytes} bytes"
        );
    }
}

#[cfg(all(test, windows))]
mod media_foundation_thread_tests {
    use super::*;
    use ffmpeg::format::{Sample, sample::Type};
    use windows::Win32::System::Com::{
        APTTYPE, APTTYPEQUALIFIER, APTTYPEQUALIFIER_IMPLICIT_MTA, COINIT_MULTITHREADED,
        CoGetApartmentType, CoInitializeEx, CoUninitialize,
    };

    fn com_initialized() -> bool {
        let mut kind = APTTYPE::default();
        let mut qualifier = APTTYPEQUALIFIER::default();
        unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.is_ok()
            && qualifier != APTTYPEQUALIFIER_IMPLICIT_MTA
    }

    #[test]
    fn media_foundation_aac_leaves_the_com_state_of_calling_threads_alone() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("audio.m4a");
        let info = AudioInfo::new_raw(Sample::F32(Type::Packed), 48_000, 1);

        let (file, opener_has_com) = std::thread::spawn(move || {
            let file = FragmentedAudioFile::init_with_encoder_preference(path, info, true).unwrap();
            (file, com_initialized())
        })
        .join()
        .unwrap();
        assert_eq!(file.codec_name(), Some("aac_mf"));
        assert!(
            !opener_has_com,
            "opening the encoder left COM initialized on the opening thread"
        );

        let finisher_kept_com = std::thread::spawn(move || {
            unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
                .ok()
                .unwrap();
            let mut file = file;
            for index in 0..50 {
                let mut frame =
                    frame::Audio::new(Sample::F32(Type::Packed), 960, info.channel_layout());
                frame.set_rate(48_000);
                frame.data_mut(0).fill(0);
                file.queue_frame(frame, Duration::from_millis(20 * index))
                    .unwrap();
            }
            file.finish().unwrap().unwrap();
            drop(file);
            let kept = com_initialized();
            unsafe { CoUninitialize() };
            kept
        })
        .join()
        .unwrap();
        assert!(
            finisher_kept_com,
            "closing the encoder uninitialized COM on the closing thread"
        );
    }
}
