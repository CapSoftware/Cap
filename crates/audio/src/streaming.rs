use crate::audio_data::{
    RESAMPLER_CUTOFF_DEN, RESAMPLER_CUTOFF_NUM, RESAMPLER_FILTER_SIZE, ResamplerOutput,
};
use ffmpeg::{ChannelLayout, Error, codec, format, frame::Audio, software::resampling};
use std::{
    ffi::{CString, c_int, c_void},
    fmt,
    path::Path,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_CHUNK_FRAMES: usize = 48_000;
const MAX_SKIP_SAMPLE_RATE: u64 = 1_000_000;
const SILENCE_CHUNK_FRAMES: u64 = 65_536;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioStreamError {
    pub stage: &'static str,
    pub detail: String,
    pub next_sample: u64,
}

impl AudioStreamError {
    pub fn is_cancelled(&self) -> bool {
        self.stage == "cancelled"
    }
}

impl fmt::Display for AudioStreamError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} / {} / next={}",
            self.stage, self.detail, self.next_sample
        )
    }
}

impl std::error::Error for AudioStreamError {}

#[derive(Clone, Debug)]
struct Failure {
    stage: &'static str,
    detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    NeedPacket,
    Receiving,
    Draining,
    Flushing,
    Complete,
}

#[derive(Debug)]
pub struct AudioChunk {
    pub source_start_sample: u64,
    pub channels: u16,
    pub samples: Vec<f32>,
}

#[derive(Debug)]
pub enum ChunkRead {
    Chunk(AudioChunk),
    Eof { next_sample: u64 },
}

pub struct AudioStream {
    input: StreamInput,
    decoder: codec::decoder::Audio,
    resampler: resampling::Context,
    decoded_frame: Audio,
    resampler_output: ResamplerOutput,
    stream_index: usize,
    channels: u16,
    phase: Phase,
    failure: Option<Failure>,
    pending: Vec<f32>,
    pending_offset: usize,
    pending_frame: bool,
    position: u64,
    flush_iterations: usize,
    cancellation: Arc<StreamCancellation>,
}

enum StreamInput {
    File(format::context::Input),
    Relocatable(cap_enc_ffmpeg::SegmentedInput),
}

impl StreamInput {
    fn input(&self) -> &format::context::Input {
        match self {
            Self::File(input) => input,
            Self::Relocatable(input) => input.input(),
        }
    }

    fn read_packet(&mut self, packet: &mut ffmpeg::Packet) -> Result<(), Error> {
        match self {
            Self::File(input) => packet.read(input),
            Self::Relocatable(input) => input.read_packet(packet),
        }
    }

    fn io_error(&self) -> Option<&std::io::Error> {
        match self {
            Self::File(_) => None,
            Self::Relocatable(input) => input.io_error(),
        }
    }
}

struct StreamCancellation {
    user: Arc<AtomicBool>,
    abort: Option<Arc<AtomicBool>>,
}

impl StreamCancellation {
    fn is_cancelled(&self) -> bool {
        self.user.load(Ordering::Relaxed)
            || self
                .abort
                .as_ref()
                .is_some_and(|abort| abort.load(Ordering::Relaxed))
    }
}

impl AudioStream {
    pub fn open(path: &Path, cancellation: Arc<AtomicBool>) -> Result<Self, AudioStreamError> {
        Self::open_controlled(
            path,
            StreamCancellation {
                user: cancellation,
                abort: None,
            },
        )
    }

    pub fn open_with_abort(
        path: &Path,
        user: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Self::open_controlled(
            path,
            StreamCancellation {
                user,
                abort: Some(abort),
            },
        )
    }

    fn open_controlled(
        path: &Path,
        cancellation: StreamCancellation,
    ) -> Result<Self, AudioStreamError> {
        Self::open_from(cancellation, |cancellation| {
            open_input(path, cancellation).map(StreamInput::File)
        })
    }

    pub fn open_relocatable<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        user: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Self::open_relocatable_controlled(source, paths, StreamCancellation { user, abort: None })
    }

    pub fn open_relocatable_with_abort<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        user: Arc<AtomicBool>,
        abort: Arc<AtomicBool>,
    ) -> Result<Self, AudioStreamError> {
        Self::open_relocatable_controlled(
            source,
            paths,
            StreamCancellation {
                user,
                abort: Some(abort),
            },
        )
    }

    fn open_relocatable_controlled<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        cancellation: StreamCancellation,
    ) -> Result<Self, AudioStreamError> {
        Self::open_from(cancellation, |cancellation| {
            let cancellation = cancellation.clone();
            cap_enc_ffmpeg::SegmentedInput::open_relocatable_interruptible(
                source,
                paths,
                Arc::new(move || cancellation.is_cancelled()),
            )
            .map(StreamInput::Relocatable)
            .map_err(|error| error.to_string())
        })
    }

    fn open_from(
        cancellation: StreamCancellation,
        open: impl FnOnce(&Arc<StreamCancellation>) -> Result<StreamInput, String>,
    ) -> Result<Self, AudioStreamError> {
        let cancellation = Arc::new(cancellation);
        let at_open = |stage, detail: String| {
            if cancellation.is_cancelled() {
                cancelled_error(0)
            } else {
                AudioStreamError {
                    stage,
                    detail,
                    next_sample: 0,
                }
            }
        };
        if cancellation.is_cancelled() {
            return Err(cancelled_error(0));
        }
        let input = open(&cancellation).map_err(|detail| at_open("input-open", detail))?;
        let stream = input
            .input()
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| at_open("stream", "No Stream".to_string()))?;
        let stream_index = stream.index();
        let mut decoder = codec::Context::from_parameters(stream.parameters())
            .map_err(|e| at_open("decoder-parameters", e.to_string()))?
            .decoder()
            .audio()
            .map_err(|e| at_open("decoder-open", e.to_string()))?;
        let source_channels = decoder.channels().max(1);
        if decoder.channel_layout().is_empty() {
            decoder.set_channel_layout(ChannelLayout::default(source_channels as i32));
        }
        decoder.set_packet_time_base(stream.time_base());
        let channels = if source_channels <= 1 { 1 } else { 2 };
        let resampler = resampling::Context::get_with(
            decoder.format(),
            decoder.channel_layout(),
            decoder.rate(),
            crate::AudioData::SAMPLE_FORMAT,
            ChannelLayout::default(channels as i32),
            crate::AudioData::SAMPLE_RATE,
            crate::high_quality_resampler_options(),
        )
        .map_err(|e| at_open("resampler-open", e.to_string()))?;
        if cancellation.is_cancelled() {
            return Err(cancelled_error(0));
        }
        Ok(Self {
            input,
            decoder,
            resampler,
            decoded_frame: Audio::empty(),
            resampler_output: ResamplerOutput::new(),
            stream_index,
            channels,
            phase: Phase::NeedPacket,
            failure: None,
            pending: Vec::new(),
            pending_offset: 0,
            pending_frame: false,
            position: 0,
            flush_iterations: 0,
            cancellation,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }
    pub fn position(&self) -> u64 {
        self.position
    }

    fn pending_samples(&self) -> Result<&[f32], String> {
        if self.pending_frame {
            self.resampler_output.samples()
        } else {
            Ok(&self.pending)
        }
    }

    pub fn read_chunk(&mut self, max_frames: usize) -> Result<ChunkRead, AudioStreamError> {
        if !(1..=MAX_CHUNK_FRAMES).contains(&max_frames) {
            return Err(AudioStreamError {
                stage: "request",
                detail: "Chunk size must be 1..=48000 frames".to_string(),
                next_sample: self.position,
            });
        }
        let max_samples = max_frames * usize::from(self.channels);
        let mut output = Vec::with_capacity(max_samples);
        let source_start_sample = self.position;
        let samples =
            self.read_chunk_samples(max_samples, |samples| output.extend_from_slice(samples))?;
        if samples > 0 {
            Ok(ChunkRead::Chunk(AudioChunk {
                source_start_sample,
                channels: self.channels,
                samples: output,
            }))
        } else {
            Ok(ChunkRead::Eof {
                next_sample: self.position,
            })
        }
    }

    fn read_chunk_samples(
        &mut self,
        max_samples: usize,
        mut consume: impl FnMut(&[f32]),
    ) -> Result<usize, AudioStreamError> {
        let mut samples = 0;
        while samples < max_samples {
            if self.failure.is_none() && self.cancellation.is_cancelled() {
                self.failure = Some(Failure {
                    stage: "cancelled",
                    detail: "Audio decoding cancelled".to_string(),
                });
            }
            if let Some(error) = self.failure.as_ref().filter(|e| e.stage == "cancelled") {
                return Err(AudioStreamError {
                    stage: error.stage,
                    detail: error.detail.clone(),
                    next_sample: self.position,
                });
            }
            let pending = self.pending_samples().map_err(|detail| AudioStreamError {
                stage: "resample",
                detail,
                next_sample: self.position,
            })?;
            if self.pending_offset < pending.len() {
                let count = (max_samples - samples).min(pending.len() - self.pending_offset);
                consume(&pending[self.pending_offset..self.pending_offset + count]);
                samples += count;
                self.pending_offset += count;
                continue;
            }
            self.pending.clear();
            self.pending_offset = 0;
            self.pending_frame = false;
            if self.failure.is_some() || self.phase == Phase::Complete {
                break;
            }
            if let Err(error) = self.produce_pcm() {
                self.failure = Some(error);
            }
        }
        if samples > 0 {
            self.position += (samples / self.channels as usize) as u64;
            return Ok(samples);
        }
        if let Some(error) = &self.failure {
            return Err(AudioStreamError {
                stage: error.stage,
                detail: error.detail.clone(),
                next_sample: self.position,
            });
        }
        Ok(0)
    }

    pub fn validate_to_end(&mut self) -> Result<u64, AudioStreamError> {
        let max_samples = MAX_CHUNK_FRAMES * usize::from(self.channels);
        self.drain_pending_for_validation(max_samples)?;
        if self.failure.is_some() || matches!(self.phase, Phase::Flushing | Phase::Complete) {
            while self.read_chunk_samples(max_samples, |_| {})? != 0 {}
            return Ok(self.position);
        }

        let channels = usize::from(self.channels);
        let dst_rate = u64::from(self.resampler.output().rate);
        let mut verified: Option<VerifiedFrameFormat> = None;
        let mut silence: Option<SilenceFrame> = None;
        let mut skipped_input = 0_u64;
        let mut failure: Option<Failure> = None;

        loop {
            if self.cancellation.is_cancelled() {
                failure = Some(Failure {
                    stage: "cancelled",
                    detail: "Audio decoding cancelled".to_string(),
                });
                break;
            }
            match self.phase {
                Phase::NeedPacket => {
                    let mut packet = ffmpeg::Packet::empty();
                    match self.input.read_packet(&mut packet) {
                        Ok(()) => {
                            if packet.stream() != self.stream_index {
                                continue;
                            }
                            if let Err(error) = self.decoder.send_packet(&packet) {
                                failure = Some(Failure {
                                    stage: "send-packet",
                                    detail: error.to_string(),
                                });
                                break;
                            }
                            self.phase = Phase::Receiving;
                        }
                        Err(Error::Eof) => {
                            if let Err(error) = self.decoder.send_eof() {
                                failure = Some(Failure {
                                    stage: "send-eof",
                                    detail: error.to_string(),
                                });
                                break;
                            }
                            self.phase = Phase::Draining;
                        }
                        Err(_) => {
                            if self.cancellation.is_cancelled() {
                                failure = Some(Failure {
                                    stage: "cancelled",
                                    detail: "Audio decoding cancelled".into(),
                                });
                                break;
                            }
                            if let Some(error) = self.input.io_error() {
                                failure = Some(Failure {
                                    stage: "input-read",
                                    detail: error.to_string(),
                                });
                                break;
                            }
                        }
                    }
                }
                Phase::Receiving | Phase::Draining => {
                    match self.decoder.receive_frame(&mut self.decoded_frame) {
                        Ok(()) => {
                            if let Some(format) = verified.as_ref()
                                && format.matches(&self.decoded_frame)
                                && let Some(next) =
                                    skipped_input.checked_add(self.decoded_frame.samples() as u64)
                            {
                                skipped_input = next;
                                continue;
                            }
                            if let Some(format) = verified.take() {
                                if let Err(error) = self.materialize_skipped(
                                    &format,
                                    &mut silence,
                                    &mut skipped_input,
                                    dst_rate,
                                ) {
                                    failure = Some(error);
                                    break;
                                }
                                silence = None;
                            }
                            if let Err(detail) = self
                                .resampler_output
                                .run(&mut self.resampler, &self.decoded_frame)
                                .and_then(|()| {
                                    let samples = self.resampler_output.samples()?.len();
                                    self.position += (samples / channels) as u64;
                                    Ok(())
                                })
                            {
                                failure = Some(Failure {
                                    stage: "resample",
                                    detail,
                                });
                                break;
                            }
                            if (1..=MAX_SKIP_SAMPLE_RATE).contains(&dst_rate) {
                                verified = VerifiedFrameFormat::from_frame(&self.decoded_frame);
                            }
                        }
                        Err(_) => {
                            if self.phase == Phase::Draining {
                                if let Some(format) = verified.as_ref()
                                    && let Err(error) = self.materialize_skipped(
                                        format,
                                        &mut silence,
                                        &mut skipped_input,
                                        dst_rate,
                                    )
                                {
                                    failure = Some(error);
                                    break;
                                }
                                self.phase = Phase::Flushing;
                                break;
                            }
                            self.phase = Phase::NeedPacket;
                        }
                    }
                }
                Phase::Flushing | Phase::Complete => break,
            }
        }

        if let Some(error) = failure {
            let materialize_error = verified.as_ref().and_then(|format| {
                self.materialize_skipped(format, &mut silence, &mut skipped_input, dst_rate)
                    .err()
            });
            let recorded = if error.stage == "cancelled" {
                error
            } else {
                materialize_error.unwrap_or(error)
            };
            let returned = AudioStreamError {
                stage: recorded.stage,
                detail: recorded.detail.clone(),
                next_sample: self.position,
            };
            self.failure = Some(recorded);
            return Err(returned);
        }

        while self.read_chunk_samples(max_samples, |_| {})? != 0 {}
        Ok(self.position)
    }

    fn drain_pending_for_validation(&mut self, max_samples: usize) -> Result<(), AudioStreamError> {
        let channels = usize::from(self.channels);
        loop {
            if self.failure.is_none() && self.cancellation.is_cancelled() {
                self.failure = Some(Failure {
                    stage: "cancelled",
                    detail: "Audio decoding cancelled".to_string(),
                });
            }
            if let Some(error) = self.failure.as_ref().filter(|e| e.stage == "cancelled") {
                return Err(AudioStreamError {
                    stage: error.stage,
                    detail: error.detail.clone(),
                    next_sample: self.position,
                });
            }
            let pending_len = self
                .pending_samples()
                .map_err(|detail| AudioStreamError {
                    stage: "resample",
                    detail,
                    next_sample: self.position,
                })?
                .len();
            if self.pending_offset < pending_len {
                let count = max_samples.min(pending_len - self.pending_offset);
                self.pending_offset += count;
                self.position += (count / channels) as u64;
                continue;
            }
            self.pending.clear();
            self.pending_offset = 0;
            self.pending_frame = false;
            return Ok(());
        }
    }

    fn materialize_skipped(
        &mut self,
        format: &VerifiedFrameFormat,
        silence: &mut Option<SilenceFrame>,
        skipped_input: &mut u64,
        dst_rate: u64,
    ) -> Result<(), Failure> {
        let total = std::mem::take(skipped_input);
        if total == 0 {
            return Ok(());
        }
        let src_rate = format.sample_rate as u64;
        let divisor = gcd(src_rate, dst_rate);
        let in_period = src_rate / divisor;
        let out_period = dst_rate / divisor;
        let filter_length = (RESAMPLER_FILTER_SIZE * RESAMPLER_CUTOFF_DEN * src_rate.max(dst_rate))
            .div_ceil(RESAMPLER_CUTOFF_NUM * dst_rate);
        let tail = (filter_length + 256).max(512);
        let full_periods = total.saturating_sub(tail) / in_period;
        let mut remainder = total - full_periods * in_period;
        let skipped_output = full_periods
            .checked_mul(out_period)
            .ok_or_else(|| Failure {
                stage: "resample",
                detail: "Resampled frame count overflow".to_string(),
            })?;
        let mut produced = skipped_output;
        let channels = usize::from(self.channels);
        while remainder > 0 {
            let chunk = remainder.min(SILENCE_CHUNK_FRAMES) as c_int;
            let frame = match &mut *silence {
                Some(existing) if existing.capacity >= chunk => existing,
                slot => slot.insert(SilenceFrame::new(format, chunk).ok_or_else(|| Failure {
                    stage: "resample",
                    detail: "Failed to allocate silence frame".to_string(),
                })?),
            };
            frame.set_samples(chunk);
            self.resampler_output
                .run(&mut self.resampler, &frame.frame)
                .map_err(|detail| Failure {
                    stage: "resample",
                    detail,
                })?;
            let samples = self
                .resampler_output
                .samples()
                .map_err(|detail| Failure {
                    stage: "resample",
                    detail,
                })?
                .len();
            produced = produced
                .checked_add((samples / channels) as u64)
                .ok_or_else(|| Failure {
                    stage: "resample",
                    detail: "Resampled frame count overflow".to_string(),
                })?;
            remainder -= chunk as u64;
        }
        self.position = self.position.checked_add(produced).ok_or_else(|| Failure {
            stage: "resample",
            detail: "Resampled frame count overflow".to_string(),
        })?;
        Ok(())
    }

    fn produce_pcm(&mut self) -> Result<(), Failure> {
        loop {
            if self.cancellation.is_cancelled() {
                return Err(Failure {
                    stage: "cancelled",
                    detail: "Audio decoding cancelled".to_string(),
                });
            }
            match self.phase {
                Phase::NeedPacket => {
                    let mut packet = ffmpeg::Packet::empty();
                    match self.input.read_packet(&mut packet) {
                        Ok(()) => {
                            if packet.stream() != self.stream_index {
                                continue;
                            }
                            self.decoder.send_packet(&packet).map_err(|e| Failure {
                                stage: "send-packet",
                                detail: e.to_string(),
                            })?;
                            self.phase = Phase::Receiving;
                        }
                        Err(Error::Eof) => {
                            self.decoder.send_eof().map_err(|e| Failure {
                                stage: "send-eof",
                                detail: e.to_string(),
                            })?;
                            self.phase = Phase::Draining;
                        }
                        Err(_) => {
                            if self.cancellation.is_cancelled() {
                                return Err(Failure {
                                    stage: "cancelled",
                                    detail: "Audio decoding cancelled".into(),
                                });
                            }
                            if let Some(error) = self.input.io_error() {
                                return Err(Failure {
                                    stage: "input-read",
                                    detail: error.to_string(),
                                });
                            }
                            continue;
                        }
                    }
                }
                Phase::Receiving | Phase::Draining => {
                    match self.decoder.receive_frame(&mut self.decoded_frame) {
                        Ok(()) => {
                            self.resampler_output
                                .run(&mut self.resampler, &self.decoded_frame)
                                .map_err(|e| Failure {
                                    stage: "resample",
                                    detail: e,
                                })?;
                            self.resampler_output.samples().map_err(|detail| Failure {
                                stage: "resample",
                                detail,
                            })?;
                            self.pending_frame = true;
                            return Ok(());
                        }
                        Err(_) => {
                            self.phase = if self.phase == Phase::Draining {
                                Phase::Flushing
                            } else {
                                Phase::NeedPacket
                            };
                        }
                    }
                }
                Phase::Flushing => {
                    if self.flush_iterations == 64 {
                        self.phase = Phase::Complete;
                        return Ok(());
                    }
                    let Some(delay) = self.resampler.delay() else {
                        self.phase = Phase::Complete;
                        return Ok(());
                    };
                    let capacity = delay
                        .output
                        .max(1)
                        .saturating_add(16)
                        .min(i64::from(i32::MAX)) as usize;
                    let frame = self.resampler_output.prepare(&self.resampler, capacity);
                    let remaining = self.resampler.flush(frame).map_err(|error| Failure {
                        stage: "flush",
                        detail: format!("Flush Resampler / {error}"),
                    })?;
                    let output_samples = frame.samples();
                    self.resampler_output.samples().map_err(|detail| Failure {
                        stage: "flush",
                        detail,
                    })?;
                    self.pending_frame = true;
                    self.flush_iterations += 1;
                    if remaining.is_none() || output_samples == 0 {
                        self.phase = Phase::Complete;
                    }
                    if output_samples > 0 || self.phase == Phase::Complete {
                        return Ok(());
                    }
                }
                Phase::Complete => return Ok(()),
            }
        }
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a
}

struct VerifiedFrameFormat {
    raw_format: c_int,
    sample: format::Sample,
    sample_rate: c_int,
    ch_layout: ffmpeg::ffi::AVChannelLayout,
}

impl VerifiedFrameFormat {
    fn from_frame(frame: &Audio) -> Option<Self> {
        let sample = frame.format();
        if sample == format::Sample::None {
            return None;
        }
        unsafe {
            let raw = frame.as_ptr();
            let raw_format = (*raw).format;
            let sample_rate = (*raw).sample_rate;
            if raw_format < 0
                || sample_rate <= 0
                || (sample_rate as u64) > MAX_SKIP_SAMPLE_RATE
                || (*raw).ch_layout.nb_channels <= 0
            {
                return None;
            }
            let mut ch_layout: ffmpeg::ffi::AVChannelLayout = std::mem::zeroed();
            if ffmpeg::ffi::av_channel_layout_copy(&mut ch_layout, &(*raw).ch_layout) < 0 {
                return None;
            }
            Some(Self {
                raw_format,
                sample,
                sample_rate,
                ch_layout,
            })
        }
    }

    fn matches(&self, frame: &Audio) -> bool {
        unsafe {
            let raw = frame.as_ptr();
            (*raw).format == self.raw_format
                && (*raw).sample_rate == self.sample_rate
                && (*raw).ch_layout.nb_channels == self.ch_layout.nb_channels
                && ffmpeg::ffi::av_channel_layout_compare(&(*raw).ch_layout, &self.ch_layout) == 0
        }
    }
}

impl Drop for VerifiedFrameFormat {
    fn drop(&mut self) {
        unsafe { ffmpeg::ffi::av_channel_layout_uninit(&mut self.ch_layout) };
    }
}

struct SilenceFrame {
    frame: Audio,
    capacity: c_int,
}

impl SilenceFrame {
    fn new(format: &VerifiedFrameFormat, capacity: c_int) -> Option<Self> {
        unsafe {
            let mut raw = ffmpeg::ffi::av_frame_alloc();
            if raw.is_null() {
                return None;
            }
            (*raw).format = format.raw_format;
            (*raw).sample_rate = format.sample_rate;
            (*raw).nb_samples = capacity;
            if ffmpeg::ffi::av_channel_layout_copy(&mut (*raw).ch_layout, &format.ch_layout) < 0
                || ffmpeg::ffi::av_frame_get_buffer(raw, 0) < 0
            {
                ffmpeg::ffi::av_frame_free(&mut raw);
                return None;
            }
            let status = ffmpeg::ffi::av_samples_set_silence(
                (*raw).extended_data.cast_const(),
                0,
                capacity,
                format.ch_layout.nb_channels,
                ffmpeg::ffi::AVSampleFormat::from(format.sample),
            );
            if status < 0 {
                ffmpeg::ffi::av_frame_free(&mut raw);
                return None;
            }
            Some(Self {
                frame: Audio::wrap(raw),
                capacity,
            })
        }
    }

    fn set_samples(&mut self, samples: c_int) {
        unsafe { (*self.frame.as_mut_ptr()).nb_samples = samples };
    }
}

fn cancelled_error(next_sample: u64) -> AudioStreamError {
    AudioStreamError {
        stage: "cancelled",
        detail: "Audio decoding cancelled".to_string(),
        next_sample,
    }
}

extern "C" fn interrupt_callback(opaque: *mut c_void) -> c_int {
    let cancellation = unsafe { &*opaque.cast::<StreamCancellation>() };
    c_int::from(cancellation.is_cancelled())
}

fn open_input(
    path: &Path,
    cancellation: &Arc<StreamCancellation>,
) -> Result<format::context::Input, String> {
    let path = path
        .to_str()
        .ok_or_else(|| "Input path is not UTF-8".to_string())?;
    let path = CString::new(path).map_err(|error| error.to_string())?;
    unsafe {
        let mut context = ffmpeg::ffi::avformat_alloc_context();
        if context.is_null() {
            return Err("Failed to allocate input context".to_string());
        }
        // The pinned input_with_interrupt leaks its boxed closure. This callback borrows
        // the stable Arc allocation, retained until after the input context is dropped.
        (*context).interrupt_callback = ffmpeg::ffi::AVIOInterruptCB {
            callback: Some(interrupt_callback),
            opaque: Arc::as_ptr(cancellation).cast_mut().cast(),
        };
        let opened = ffmpeg::ffi::avformat_open_input(
            &mut context,
            path.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if opened < 0 {
            if !context.is_null() {
                ffmpeg::ffi::avformat_close_input(&mut context);
            }
            return Err(Error::from(opened).to_string());
        }
        let probed = cap_enc_ffmpeg::decode_limit::find_stream_info(context);
        if probed < 0 {
            ffmpeg::ffi::avformat_close_input(&mut context);
            return Err(Error::from(probed).to_string());
        }
        Ok(format::context::Input::wrap(context))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pcm_wav(rate: u32, channels: u16, frames: usize) -> tempfile::NamedTempFile {
        let data_size = (frames * usize::from(channels) * 2) as u32;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        for index in 0..frames * usize::from(channels) {
            bytes.extend_from_slice(&((index % 20_001) as i16 - 10_000).to_le_bytes());
        }
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        file
    }

    #[test]
    fn chunks_preserve_full_decode_samples_and_repeated_eof() {
        fn assert_send<T: Send>() {}
        assert_send::<AudioStream>();
        for (rate, channels, frames) in [
            (8_000, 1, 1_201),
            (44_100, 2, 1_201),
            (96_000, 6, 1_201),
            (192_000, 2, 64),
            (48_000, 1, 0),
        ] {
            let file = pcm_wav(rate, channels, frames);
            let reference = crate::AudioData::from_file(file.path()).unwrap();
            for pattern in [
                &[1][..],
                &[7][..],
                &[997][..],
                &[12_000][..],
                &[48_000][..],
                &[1, 509, 12_000, 3, 47, 48_000][..],
            ] {
                let mut stream =
                    AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
                let mut samples = Vec::new();
                let mut read_index = 0;
                loop {
                    let max_frames = pattern[read_index % pattern.len()];
                    read_index += 1;
                    match stream.read_chunk(max_frames).unwrap() {
                        ChunkRead::Chunk(chunk) => {
                            assert_eq!(chunk.channels, reference.channels());
                            assert_eq!(
                                chunk.source_start_sample,
                                (samples.len() / usize::from(chunk.channels)) as u64
                            );
                            assert!(
                                chunk.samples.len() <= max_frames * usize::from(chunk.channels)
                            );
                            samples.extend(chunk.samples);
                            assert_eq!(
                                stream.position(),
                                (samples.len() / usize::from(chunk.channels)) as u64
                            );
                        }
                        ChunkRead::Eof { next_sample } => {
                            assert_eq!(next_sample, reference.sample_count() as u64);
                            assert_eq!(stream.validate_to_end().unwrap(), next_sample);
                            assert!(
                                matches!(stream.read_chunk(7).unwrap(), ChunkRead::Eof { next_sample: next } if next == next_sample)
                            );
                            break;
                        }
                    }
                }
                assert_eq!(samples.len(), reference.samples().len());
                assert!(
                    samples
                        .iter()
                        .zip(reference.samples())
                        .all(|(a, b)| a.to_bits() == b.to_bits())
                );
            }
        }
    }

    #[test]
    fn validation_drains_unread_tail() {
        let file = pcm_wav(44_100, 2, 10_001);
        let reference = crate::AudioData::from_file(file.path()).unwrap();
        let mut stream = AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
        assert!(matches!(stream.read_chunk(7).unwrap(), ChunkRead::Chunk(_)));
        assert_eq!(stream.position(), 7);
        assert_eq!(
            stream.validate_to_end().unwrap(),
            reference.sample_count() as u64
        );
        assert_eq!(stream.position(), reference.sample_count() as u64);
    }

    #[test]
    fn validation_matches_chunk_drain_after_partial_reads_and_resampling() {
        for (rate, channels, frames) in [
            (48_000, 1, 0),
            (48_000, 1, 1),
            (48_000, 2, 96_017),
            (44_100, 2, 10_001),
            (96_000, 6, 12_345),
        ] {
            let file = pcm_wav(rate, channels, frames);
            let expected = crate::AudioData::from_file(file.path())
                .unwrap()
                .sample_count() as u64;
            for prefix in [0, 1, 7, 479, 997, 48_000] {
                let open = || {
                    let mut stream =
                        AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
                    if prefix > 0 {
                        stream.read_chunk(prefix).unwrap();
                    }
                    stream
                };
                let mut reference = open();
                loop {
                    match reference.read_chunk(48_000).unwrap() {
                        ChunkRead::Chunk(_) => {}
                        ChunkRead::Eof { next_sample } => {
                            assert_eq!(next_sample, expected);
                            break;
                        }
                    }
                }
                let mut actual = open();
                assert_eq!(actual.validate_to_end().unwrap(), expected);
                assert_eq!(actual.position(), reference.position());
                assert_eq!(actual.validate_to_end().unwrap(), expected);
                assert!(
                    matches!(actual.read_chunk(1).unwrap(), ChunkRead::Eof { next_sample } if next_sample == expected)
                );
            }
        }
    }

    #[test]
    fn validation_reports_pending_failure_after_the_same_frame_boundary() {
        let file = pcm_wav(48_000, 2, 1);
        for frames in [0, 1, 47_999, 48_000, 48_007, 96_001] {
            let open = || {
                let mut stream =
                    AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
                stream.pending = vec![0.25; frames * 2];
                stream.failure = Some(Failure {
                    stage: "send-packet",
                    detail: "injected failure".into(),
                });
                stream
            };
            let mut reference = open();
            let expected = loop {
                match reference.read_chunk(48_000) {
                    Ok(ChunkRead::Chunk(_)) => {}
                    Ok(ChunkRead::Eof { .. }) => panic!("failure became EOF"),
                    Err(error) => break error,
                }
            };
            assert_eq!(expected.next_sample, frames as u64);
            let mut actual = open();
            assert_eq!(actual.validate_to_end().unwrap_err(), expected);
            assert_eq!(actual.position(), reference.position());
            assert_eq!(actual.validate_to_end().unwrap_err(), expected);
            assert_eq!(actual.read_chunk(1).unwrap_err(), expected);
        }
    }

    #[test]
    fn cancellation_is_sticky_without_publishing_pending_samples() {
        let file = pcm_wav(48_000, 2, 10_001);
        let cancellation = Arc::new(AtomicBool::new(false));
        let mut stream = AudioStream::open(file.path(), cancellation.clone()).unwrap();
        assert!(matches!(stream.read_chunk(7).unwrap(), ChunkRead::Chunk(_)));
        cancellation.store(true, Ordering::Relaxed);
        let error = stream.read_chunk(48_000).unwrap_err();
        assert!(error.is_cancelled());
        assert_eq!(error.next_sample, 7);
        assert_eq!(stream.position(), 7);
        cancellation.store(false, Ordering::Relaxed);
        assert_eq!(stream.read_chunk(1).unwrap_err(), error);
        assert_eq!(stream.validate_to_end().unwrap_err(), error);
    }

    #[test]
    fn terminal_failure_preserves_preceding_pcm() {
        let file = pcm_wav(48_000, 2, 10_001);
        let mut stream = AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
        stream.pending = vec![0.25, -0.25, 0.5, -0.5];
        stream.failure = Some(Failure {
            stage: "send-packet",
            detail: "injected failure".to_string(),
        });
        let ChunkRead::Chunk(chunk) = stream.read_chunk(48_000).unwrap() else {
            panic!("preceding PCM was discarded");
        };
        assert_eq!(chunk.source_start_sample, 0);
        assert_eq!(chunk.samples, [0.25, -0.25, 0.5, -0.5]);
        let error = stream.read_chunk(1).unwrap_err();
        assert_eq!(error.next_sample, 2);
        assert_eq!(stream.read_chunk(48_000).unwrap_err(), error);
        assert_eq!(stream.validate_to_end().unwrap_err(), error);
    }

    #[test]
    fn interrupt_ownership_releases_after_success_and_failure() {
        let file = pcm_wav(48_000, 1, 1_201);
        let cancellation = Arc::new(AtomicBool::new(false));
        for _ in 0..32 {
            let stream = AudioStream::open(file.path(), cancellation.clone()).unwrap();
            assert_eq!(Arc::strong_count(&cancellation), 2);
            let callback = unsafe { (*stream.input.input().as_ptr()).interrupt_callback };
            assert_eq!(
                callback.opaque,
                Arc::as_ptr(&stream.cancellation).cast_mut().cast()
            );
            assert_eq!(unsafe { callback.callback.unwrap()(callback.opaque) }, 0);
            cancellation.store(true, Ordering::Relaxed);
            assert_eq!(unsafe { callback.callback.unwrap()(callback.opaque) }, 1);
            drop(stream);
            assert_eq!(Arc::strong_count(&cancellation), 1);
            cancellation.store(false, Ordering::Relaxed);
            let missing = file.path().with_extension("missing");
            assert!(AudioStream::open(&missing, cancellation.clone()).is_err());
            assert_eq!(Arc::strong_count(&cancellation), 1);
        }
        cancellation.store(true, Ordering::Relaxed);
        let error = AudioStream::open(file.path(), cancellation.clone())
            .err()
            .unwrap();
        assert!(error.is_cancelled());
        assert_eq!(Arc::strong_count(&cancellation), 1);
    }

    #[test]
    fn private_abort_needs_no_async_relay_and_preserves_user_flag() {
        let file = pcm_wav(48_000, 2, 10_001);
        let user = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut stream =
                AudioStream::open_with_abort(file.path(), user.clone(), abort.clone()).unwrap();
            assert!(matches!(stream.read_chunk(7).unwrap(), ChunkRead::Chunk(_)));
            let callback = unsafe { (*stream.input.input().as_ptr()).interrupt_callback };
            assert_eq!(unsafe { callback.callback.unwrap()(callback.opaque) }, 0);
            let worker_abort = abort.clone();
            std::thread::spawn(move || worker_abort.store(true, Ordering::Relaxed))
                .join()
                .unwrap();
            assert_eq!(unsafe { callback.callback.unwrap()(callback.opaque) }, 1);
            let error = stream.read_chunk(48_000).unwrap_err();
            assert!(error.is_cancelled());
            assert_eq!(error.next_sample, 7);
            assert!(!user.load(Ordering::Relaxed));
            abort.store(false, Ordering::Relaxed);
            assert_eq!(stream.read_chunk(1).unwrap_err(), error);
            drop(stream);
            assert_eq!(Arc::strong_count(&user), 1);
            assert_eq!(Arc::strong_count(&abort), 1);
        });
        abort.store(true, Ordering::Relaxed);
        let error = AudioStream::open_with_abort(file.path(), user.clone(), abort.clone())
            .err()
            .unwrap();
        assert!(error.is_cancelled());
        assert!(!user.load(Ordering::Relaxed));
        assert_eq!(Arc::strong_count(&user), 1);
        assert_eq!(Arc::strong_count(&abort), 1);
    }

    #[test]
    fn invalid_chunk_size_does_not_consume_audio() {
        let file = pcm_wav(48_000, 1, 1_201);
        let mut stream = AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
        for size in [0, 48_001, usize::MAX] {
            assert_eq!(stream.read_chunk(size).unwrap_err().stage, "request");
            assert_eq!(stream.position(), 0);
        }
        assert_eq!(stream.validate_to_end().unwrap(), 1_201);
    }

    #[test]
    fn relocatable_audio_preserves_decoder_samples_across_publication_and_rollback() {
        for (rate, channels) in [(44_100, 1), (48_000, 2), (96_000, 6)] {
            let file = pcm_wav(rate, channels, 100_003);
            let reference = crate::AudioData::from_file(file.path()).unwrap();
            let bytes = std::fs::read(file.path()).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let original = directory.path().join("original");
            let retained = directory.path().join("retained");
            std::fs::create_dir(&original).unwrap();
            let paths: Vec<_> = bytes
                .chunks(32_768)
                .enumerate()
                .map(|(index, bytes)| {
                    let path = std::path::PathBuf::from(format!("part-{index:03}.bin"));
                    std::fs::write(original.join(&path), bytes).unwrap();
                    path
                })
                .collect();
            let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
            let mut stream = AudioStream::open_relocatable(
                &source,
                paths.iter().map(std::path::PathBuf::as_path),
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
            let mut samples = Vec::new();
            let mut chunks = 0;
            loop {
                match stream.read_chunk(997).unwrap() {
                    ChunkRead::Chunk(chunk) => {
                        assert_eq!(chunk.channels, reference.channels());
                        assert_eq!(
                            chunk.source_start_sample as usize,
                            samples.len() / usize::from(reference.channels())
                        );
                        samples.extend(chunk.samples);
                        match chunks {
                            0 => {
                                source.relocate(retained.clone()).unwrap();
                                std::fs::create_dir(&original).unwrap();
                                std::fs::write(original.join(&paths[0]), b"published media")
                                    .unwrap();
                            }
                            1 => {
                                assert!(
                                    source
                                        .relocate(directory.path().join("missing/target"))
                                        .is_err()
                                );
                            }
                            2 => {
                                assert_eq!(
                                    std::fs::read(original.join(&paths[0])).unwrap(),
                                    b"published media"
                                );
                                std::fs::remove_file(original.join(&paths[0])).unwrap();
                                std::fs::remove_dir(&original).unwrap();
                                source.relocate(original.clone()).unwrap();
                            }
                            _ => {}
                        }
                        chunks += 1;
                    }
                    ChunkRead::Eof { next_sample } => {
                        assert_eq!(next_sample as usize, reference.sample_count());
                        break;
                    }
                }
            }
            assert!(chunks > 3);
            assert_eq!(samples.len(), reference.samples().len());
            assert!(
                samples
                    .iter()
                    .zip(reference.samples())
                    .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
            );
            assert_eq!(
                stream.validate_to_end().unwrap() as usize,
                reference.sample_count()
            );
            let retained_bytes: Vec<_> = paths
                .iter()
                .flat_map(|path| std::fs::read(original.join(path)).unwrap())
                .collect();
            assert_eq!(retained_bytes, bytes);
        }
    }

    #[test]
    fn relocatable_audio_cancellation_retains_positions_and_releases_ownership() {
        let file = pcm_wav(48_000, 2, 100_003);
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let retained = directory.path().join("retained");
        std::fs::create_dir(&original).unwrap();
        std::fs::copy(file.path(), original.join("audio.wav")).unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let user = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        for use_abort in [false, true] {
            let mut stream = AudioStream::open_relocatable_with_abort(
                &source,
                [Path::new("audio.wav")],
                user.clone(),
                abort.clone(),
            )
            .unwrap();
            assert_eq!(Arc::strong_count(&user), 2);
            assert_eq!(Arc::strong_count(&abort), 2);
            assert!(matches!(stream.read_chunk(7).unwrap(), ChunkRead::Chunk(_)));
            source.relocate(retained.clone()).unwrap();
            let flag = if use_abort { &abort } else { &user };
            flag.store(true, Ordering::Relaxed);
            let callback = unsafe { (*stream.input.input().as_ptr()).interrupt_callback };
            assert_eq!(unsafe { callback.callback.unwrap()(callback.opaque) }, 1);
            let error = stream.read_chunk(48_000).unwrap_err();
            assert!(error.is_cancelled());
            assert_eq!(error.next_sample, 7);
            assert_eq!(stream.position(), 7);
            flag.store(false, Ordering::Relaxed);
            assert_eq!(stream.read_chunk(1).unwrap_err(), error);
            drop(stream);
            assert_eq!(Arc::strong_count(&user), 1);
            assert_eq!(Arc::strong_count(&abort), 1);
            source.relocate(original.clone()).unwrap();
        }
        let missing = AudioStream::open_relocatable_with_abort(
            &source,
            [Path::new("missing.wav")],
            user.clone(),
            abort.clone(),
        );
        assert!(missing.is_err());
        assert_eq!(Arc::strong_count(&user), 1);
        assert_eq!(Arc::strong_count(&abort), 1);
        abort.store(true, Ordering::Relaxed);
        assert!(
            AudioStream::open_relocatable_with_abort(
                &source,
                [Path::new("audio.wav")],
                user.clone(),
                abort.clone(),
            )
            .err()
            .unwrap()
            .is_cancelled()
        );
        assert_eq!(Arc::strong_count(&user), 1);
        assert_eq!(Arc::strong_count(&abort), 1);
    }

    #[test]
    fn missing_relocatable_audio_never_spins_or_becomes_clean_eof() {
        let file = pcm_wav(48_000, 2, 480_003);
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let retained = directory.path().join("retained");
        std::fs::create_dir(&original).unwrap();
        std::fs::copy(file.path(), original.join("audio.wav")).unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original).unwrap();
        let mut stream = AudioStream::open_relocatable(
            &source,
            [Path::new("audio.wav")],
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert!(matches!(stream.read_chunk(7).unwrap(), ChunkRead::Chunk(_)));
        source.relocate(retained.clone()).unwrap();
        std::fs::remove_file(retained.join("audio.wav")).unwrap();
        let error = stream.validate_to_end().unwrap_err();
        assert_eq!(error.stage, "input-read");
        assert!(error.next_sample >= 7);
        assert_eq!(stream.validate_to_end().unwrap_err(), error);
        assert_eq!(stream.read_chunk(1).unwrap_err(), error);
    }

    #[test]
    fn validation_matches_chunk_drain_for_odd_rates_and_multichannel() {
        for (rate, channels, frames) in [
            (11_127, 1, 15_003),
            (44_056, 2, 120_007),
            (44_100, 6, 96_011),
            (96_000, 2, 120_005),
            (44_100, 2, 0),
        ] {
            let file = pcm_wav(rate, channels, frames);
            let expected = crate::AudioData::from_file(file.path())
                .unwrap()
                .sample_count() as u64;
            for prefix in [0, 1, 7, 997] {
                if frames == 0 && prefix > 0 {
                    continue;
                }
                let mut stream =
                    AudioStream::open(file.path(), Arc::new(AtomicBool::new(false))).unwrap();
                if prefix > 0 {
                    stream.read_chunk(prefix).unwrap();
                }
                assert_eq!(
                    stream.validate_to_end().unwrap(),
                    expected,
                    "rate={rate} channels={channels} frames={frames} prefix={prefix}"
                );
                assert_eq!(stream.position(), expected);
            }
        }
    }

    #[test]
    fn validation_preserves_resample_failure_on_mid_stream_rate_change() {
        let dir = tempfile::tempdir().unwrap();
        let part1 = dir.path().join("part1.aac");
        let part2 = dir.path().join("part2.aac");
        let combined = dir.path().join("combined.aac");
        let make = |rate: &str, out: &Path| {
            std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("sine=frequency=440:sample_rate={rate}:duration=0.4"),
                    "-ac",
                    "2",
                    "-c:a",
                    "aac",
                    "-f",
                    "adts",
                ])
                .arg(out)
                .status()
                .is_ok_and(|s| s.success())
        };
        if !make("44100", &part1) || !make("24000", &part2) {
            return;
        }
        let mut bytes = std::fs::read(&part1).unwrap();
        bytes.extend_from_slice(&std::fs::read(&part2).unwrap());
        std::fs::write(&combined, bytes).unwrap();

        let mut reference = AudioStream::open(&combined, Arc::new(AtomicBool::new(false))).unwrap();
        let expected_err = loop {
            match reference.read_chunk(48_000) {
                Ok(ChunkRead::Chunk(_)) => {}
                Ok(ChunkRead::Eof { .. }) => panic!("expected resample error on rate change"),
                Err(error) => break error,
            }
        };
        assert_eq!(expected_err.stage, "resample");

        let mut actual = AudioStream::open(&combined, Arc::new(AtomicBool::new(false))).unwrap();
        let actual_err = actual.validate_to_end().unwrap_err();
        assert_eq!(actual_err.stage, "resample");
        assert_eq!(actual_err.next_sample, expected_err.next_sample);
        assert_eq!(actual.position(), expected_err.next_sample);
        assert_eq!(actual.read_chunk(1).unwrap_err(), actual_err);
    }

    #[test]
    fn validation_materializes_position_when_cancelled_mid_skip() {
        let file = pcm_wav(44_100, 2, 441_000);

        type ReadFn = unsafe extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int;
        struct WrapIo {
            orig_read: ReadFn,
            orig_opaque: *mut c_void,
            remaining: std::sync::atomic::AtomicUsize,
            flag: Arc<AtomicBool>,
        }
        struct IoGuard {
            pb: *mut ffmpeg::ffi::AVIOContext,
            state: Box<WrapIo>,
        }
        impl Drop for IoGuard {
            fn drop(&mut self) {
                unsafe {
                    (*self.pb).read_packet = Some(self.state.orig_read);
                    (*self.pb).opaque = self.state.orig_opaque;
                }
            }
        }
        unsafe extern "C" fn wrapped_read(opaque: *mut c_void, buf: *mut u8, size: c_int) -> c_int {
            let state = unsafe { &*opaque.cast::<WrapIo>() };
            if state.remaining.fetch_sub(1, Ordering::Relaxed) <= 1 {
                state.flag.store(true, Ordering::Relaxed);
                return ffmpeg::ffi::AVERROR_EXIT;
            }
            unsafe { (state.orig_read)(state.orig_opaque, buf, size) }
        }
        let hook = |stream: &mut AudioStream, flag: Arc<AtomicBool>, calls: usize| {
            let pb = unsafe { (*stream.input.input().as_ptr()).pb };
            let orig_read = unsafe { (*pb).read_packet.unwrap() };
            let orig_opaque = unsafe { (*pb).opaque };
            let state = Box::new(WrapIo {
                orig_read,
                orig_opaque,
                remaining: std::sync::atomic::AtomicUsize::new(calls),
                flag,
            });
            unsafe {
                (*pb).opaque = ptr::from_ref(state.as_ref()).cast_mut().cast();
                (*pb).read_packet = Some(wrapped_read);
            }
            IoGuard { pb, state }
        };

        let cancel = Arc::new(AtomicBool::new(false));
        let mut stream = AudioStream::open(file.path(), cancel.clone()).unwrap();
        let ref_cancel = Arc::new(AtomicBool::new(false));
        let mut reference = AudioStream::open(file.path(), ref_cancel.clone()).unwrap();

        let err = {
            let _guard = hook(&mut stream, cancel, 5);
            stream.validate_to_end().unwrap_err()
        };
        assert!(err.is_cancelled());
        assert!(err.next_sample > 10_000, "next_sample={}", err.next_sample);
        assert_eq!(err.next_sample, stream.position());
        assert_eq!(stream.read_chunk(1).unwrap_err(), err);

        let ref_err = {
            let _guard = hook(&mut reference, ref_cancel, 5);
            loop {
                match reference.read_chunk(1) {
                    Ok(ChunkRead::Chunk(_)) => {}
                    Ok(ChunkRead::Eof { .. }) => panic!("expected cancellation"),
                    Err(error) => break error,
                }
            }
        };
        assert!(ref_err.is_cancelled());
        assert_eq!(err.next_sample, ref_err.next_sample);
    }
}
