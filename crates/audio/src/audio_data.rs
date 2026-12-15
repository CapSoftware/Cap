use ffmpeg::{
    ChannelLayout, codec as avcodec,
    format::{self as avformat},
    frame::Audio as FFAudio,
    software::resampling,
};
use std::{
    ffi::{c_int, c_void},
    ops::Range,
    path::Path,
    ptr::{self, NonNull},
};

use crate::cast_bytes_to_f32_slice;

pub fn high_quality_resampler_options() -> ffmpeg::Dictionary<'static> {
    let mut options = ffmpeg::Dictionary::new();
    options.set("filter_size", "128");
    // FFmpeg parses option values with strtod, which honours LC_NUMERIC. GTK applies the
    // user's locale on Linux, so "0.97" fails with EINVAL under comma-decimal locales (#2359).
    options.set("cutoff", "97/100");
    options
}

// F32 Packed 48kHz audio
pub struct AudioData {
    samples: Vec<f32>,
    channels: u16,
    source_start_sample: usize,
    covered_source_end_sample: usize,
}

impl AudioData {
    pub const SAMPLE_FORMAT: avformat::Sample =
        avformat::Sample::F32(avformat::sample::Type::Packed);
    pub const SAMPLE_RATE: u32 = 48_000;

    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::decode(path.as_ref(), None, true)
    }

    pub fn from_file_range(
        path: impl AsRef<Path>,
        source_start_sample: usize,
        source_end_sample: usize,
    ) -> Result<Self, String> {
        Self::decode(
            path.as_ref(),
            Some(source_start_sample..source_end_sample.max(source_start_sample)),
            true,
        )
    }

    fn decode(path: &Path, range: Option<Range<usize>>, allow_seek: bool) -> Result<Self, String> {
        Self::decode_with_options(path, range, allow_seek, false)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_file_with_resampler(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::decode_with_options(path.as_ref(), None, true, true)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_file_range_with_resampler(
        path: impl AsRef<Path>,
        source_start_sample: usize,
        source_end_sample: usize,
    ) -> Result<Self, String> {
        Self::decode_with_options(
            path.as_ref(),
            Some(source_start_sample..source_end_sample.max(source_start_sample)),
            true,
            true,
        )
    }

    fn decode_with_options(
        path: &Path,
        range: Option<Range<usize>>,
        allow_seek: bool,
        force_resample: bool,
    ) -> Result<Self, String> {
        let mut input_ctx = cap_enc_ffmpeg::decode_limit::open_input(path)
            .map_err(|e| format!("Input Open / {e}"))?;
        let input_stream = input_ctx
            .streams()
            .best(ffmpeg::media::Type::Audio)
            .ok_or_else(|| "No Stream".to_string())?;

        let decoder_ctx = avcodec::Context::from_parameters(input_stream.parameters())
            .map_err(|e| format!("AudioData Parameters / {e}"))?;
        let mut decoder = decoder_ctx
            .decoder()
            .audio()
            .map_err(|e| format!("Set Parameters / {e}"))?;

        let source_channels = decoder.channels().max(1);
        if decoder.channel_layout().is_empty() {
            decoder.set_channel_layout(ChannelLayout::default(source_channels as i32));
        }
        let stream_time_base = input_stream.time_base();
        decoder.set_packet_time_base(stream_time_base);

        let target_channels = target_channels_for_source(source_channels);
        let target_channel_layout = ChannelLayout::default(target_channels as i32);
        let identity = if force_resample {
            None
        } else {
            identity_audio_format(
                decoder.format(),
                decoder.rate(),
                decoder.channel_layout(),
                target_channels,
                target_channel_layout,
            )
        };
        let mut resampler = if identity.is_some() {
            None
        } else {
            Some(
                resampling::Context::get_with(
                    decoder.format(),
                    decoder.channel_layout(),
                    decoder.rate(),
                    AudioData::SAMPLE_FORMAT,
                    target_channel_layout,
                    AudioData::SAMPLE_RATE,
                    high_quality_resampler_options(),
                )
                .map_err(|e| format!("Resampler / {e}"))?,
            )
        };

        let index = input_stream.index();
        let stream_start_time = input_stream.start_time();
        let stream_start_time = if stream_start_time == i64::MIN {
            0
        } else {
            stream_start_time
        };
        let stream_time_base = f64::from(stream_time_base);
        let stream_duration = input_stream.duration();
        let source_start_sample = range.as_ref().map_or(0, |window| window.start);
        let covered_source_end_sample = range.as_ref().map_or(usize::MAX, |window| window.end);
        let mut sought = false;

        if allow_seek && source_start_sample > AudioData::SAMPLE_RATE as usize * 2 {
            let seek_sample =
                source_start_sample.saturating_sub(AudioData::SAMPLE_RATE as usize * 2);
            let seek_seconds = seek_sample as f64 / AudioData::SAMPLE_RATE as f64
                + stream_start_time as f64 * stream_time_base;
            let seek_timestamp = (seek_seconds * 1_000_000.0).round() as i64;
            sought = input_ctx.seek(seek_timestamp, ..seek_timestamp).is_ok();
        }

        let mut decoded_frame = ffmpeg::frame::Audio::empty();
        let mut resampler_output = ResamplerOutput::new();
        let mut planar_scratch = Vec::new();
        let mut samples = Vec::new();
        let compressed_bytes = std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        let _ = samples.try_reserve(decoded_sample_capacity(
            stream_duration,
            stream_time_base,
            target_channels,
            range.as_ref(),
            compressed_bytes,
        ));
        let mut resampled_samples = Vec::new();
        let mut next_source_sample = if sought { None } else { Some(0usize) };
        let mut complete = source_start_sample == covered_source_end_sample;

        'packets: for (stream, packet) in input_ctx.packets() {
            if complete {
                break;
            }
            if stream.index() != index {
                continue;
            }

            decoder
                .send_packet(&packet)
                .map_err(|e| format!("Send Packet / {e}"))?;

            while decoder.receive_frame(&mut decoded_frame).is_ok() {
                if range.is_none() {
                    process_audio_frame(
                        &decoded_frame,
                        &mut resampler,
                        &mut resampler_output,
                        &mut planar_scratch,
                        &mut samples,
                        &mut resampled_samples,
                        &mut next_source_sample,
                        true,
                        target_channels,
                        target_channel_layout,
                        source_start_sample,
                        covered_source_end_sample,
                    )?;
                    continue;
                }

                if next_source_sample.is_none() {
                    let Some(timestamp) = decoded_frame.timestamp().or_else(|| decoded_frame.pts())
                    else {
                        return Self::decode_with_options(path, range, false, force_resample);
                    };
                    let position = ((timestamp.saturating_sub(stream_start_time)) as f64
                        * stream_time_base
                        * AudioData::SAMPLE_RATE as f64)
                        .round()
                        .max(0.0) as usize;
                    if position > source_start_sample {
                        return Self::decode_with_options(path, range, false, force_resample);
                    }
                    next_source_sample = Some(position);
                }

                complete = process_audio_frame(
                    &decoded_frame,
                    &mut resampler,
                    &mut resampler_output,
                    &mut planar_scratch,
                    &mut samples,
                    &mut resampled_samples,
                    &mut next_source_sample,
                    false,
                    target_channels,
                    target_channel_layout,
                    source_start_sample,
                    covered_source_end_sample,
                )?;
                if complete {
                    break 'packets;
                }
            }
        }

        if !complete {
            decoder.send_eof().map_err(|e| format!("Send EOF / {e}"))?;

            while decoder.receive_frame(&mut decoded_frame).is_ok() {
                if range.is_none() {
                    process_audio_frame(
                        &decoded_frame,
                        &mut resampler,
                        &mut resampler_output,
                        &mut planar_scratch,
                        &mut samples,
                        &mut resampled_samples,
                        &mut next_source_sample,
                        true,
                        target_channels,
                        target_channel_layout,
                        source_start_sample,
                        covered_source_end_sample,
                    )?;
                    continue;
                }

                complete = process_audio_frame(
                    &decoded_frame,
                    &mut resampler,
                    &mut resampler_output,
                    &mut planar_scratch,
                    &mut samples,
                    &mut resampled_samples,
                    &mut next_source_sample,
                    false,
                    target_channels,
                    target_channel_layout,
                    source_start_sample,
                    covered_source_end_sample,
                )?;
                if complete {
                    break;
                }
            }

            if !complete {
                if range.is_some() {
                    resampled_samples.clear();
                    if let Some(resampler) = resampler.as_mut() {
                        flush_resampler(resampler, &mut resampler_output, &mut resampled_samples)?;
                    }
                    append_sample_window(
                        &mut samples,
                        &resampled_samples,
                        &mut next_source_sample,
                        target_channels,
                        source_start_sample,
                        covered_source_end_sample,
                    );
                } else if let Some(resampler) = resampler.as_mut() {
                    flush_resampler(resampler, &mut resampler_output, &mut samples)?;
                }
            }
        }
        Ok(AudioData {
            samples,
            channels: target_channels,
            source_start_sample,
            covered_source_end_sample,
        })
    }

    pub fn from_memory(bytes: &[u8]) -> Result<Self, String> {
        let mut input = MemoryInput::open(bytes)?;
        let (samples, channels) = decode_all(input.input()?)?;
        Ok(AudioData {
            samples,
            channels,
            source_start_sample: 0,
            covered_source_end_sample: usize::MAX,
        })
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn samples(&self) -> &[f32] {
        self.samples.as_slice()
    }

    pub fn into_samples(self) -> Vec<f32> {
        self.samples
    }

    pub fn sample_count(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    pub fn source_start_sample(&self) -> usize {
        self.source_start_sample
    }

    pub fn covered_source_end_sample(&self) -> usize {
        self.covered_source_end_sample
    }

    pub fn covers_source_range(
        &self,
        source_start_sample: usize,
        source_end_sample: usize,
    ) -> bool {
        source_start_sample >= self.source_start_sample
            && source_end_sample <= self.covered_source_end_sample
    }

    /// Interleaved 48 kHz samples starting at source sample 0. Used to
    /// assemble a track from decoded windows (zero elsewhere) when only parts
    /// of a long recording are needed.
    pub fn from_samples(samples: Vec<f32>, channels: u16) -> Self {
        Self {
            samples,
            channels,
            source_start_sample: 0,
            covered_source_end_sample: usize::MAX,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_raw_f32(samples: Vec<f32>, channels: u16) -> Self {
        Self {
            samples,
            channels,
            source_start_sample: 0,
            covered_source_end_sample: usize::MAX,
        }
    }
}

fn append_sample_window(
    samples: &mut Vec<f32>,
    resampled: &[f32],
    next_source_sample: &mut Option<usize>,
    channels: u16,
    source_start_sample: usize,
    covered_source_end_sample: usize,
) -> bool {
    let channels = channels as usize;
    let frame_start = next_source_sample.unwrap_or(0);
    let frame_end = frame_start.saturating_add(resampled.len() / channels);
    let overlap_start = frame_start.max(source_start_sample);
    let overlap_end = frame_end.min(covered_source_end_sample);

    if overlap_start < overlap_end {
        let start = (overlap_start - frame_start) * channels;
        let end = (overlap_end - frame_start) * channels;
        samples.extend_from_slice(&resampled[start..end]);
    }

    *next_source_sample = Some(frame_end);
    frame_end >= covered_source_end_sample
}

fn target_channels_for_source(channels: u16) -> u16 {
    if channels <= 1 { 1 } else { 2 }
}

#[allow(clippy::too_many_arguments)]
fn process_audio_frame(
    decoded_frame: &FFAudio,
    resampler: &mut Option<resampling::Context>,
    resampler_output: &mut ResamplerOutput,
    planar_scratch: &mut Vec<f32>,
    samples: &mut Vec<f32>,
    resampled_samples: &mut Vec<f32>,
    next_source_sample: &mut Option<usize>,
    full_source: bool,
    target_channels: u16,
    target_channel_layout: ChannelLayout,
    source_start_sample: usize,
    covered_source_end_sample: usize,
) -> Result<bool, String> {
    if resampler.is_none()
        && identity_frame_format(decoded_frame, target_channels, target_channel_layout).is_none()
    {
        let layout = if decoded_frame.channel_layout().is_empty() {
            target_channel_layout
        } else {
            decoded_frame.channel_layout()
        };
        *resampler = Some(
            resampling::Context::get_with(
                decoded_frame.format(),
                layout,
                decoded_frame.rate(),
                AudioData::SAMPLE_FORMAT,
                target_channel_layout,
                AudioData::SAMPLE_RATE,
                high_quality_resampler_options(),
            )
            .map_err(|error| format!("Resampler / {error}"))?,
        );
    }
    if let Some(resampler) = resampler.as_mut() {
        if full_source {
            run_resampler(resampler, decoded_frame, resampler_output, samples)?;
            return Ok(false);
        }
        resampled_samples.clear();
        run_resampler(
            resampler,
            decoded_frame,
            resampler_output,
            resampled_samples,
        )?;
        return Ok(append_sample_window(
            samples,
            resampled_samples,
            next_source_sample,
            target_channels,
            source_start_sample,
            covered_source_end_sample,
        ));
    }
    let kind = identity_frame_format(decoded_frame, target_channels, target_channel_layout)
        .ok_or_else(|| "Decoded audio format changed mid-stream".to_string())?;
    if full_source {
        push_identity_frame(samples, decoded_frame, kind, target_channels)?;
        return Ok(false);
    }
    match kind {
        avformat::sample::Type::Packed => {
            let converted = packed_f32_frame_samples(decoded_frame)?;
            Ok(append_sample_window(
                samples,
                converted,
                next_source_sample,
                target_channels,
                source_start_sample,
                covered_source_end_sample,
            ))
        }
        avformat::sample::Type::Planar => {
            interleave_planar_frame(decoded_frame, planar_scratch, target_channels)?;
            Ok(append_sample_window(
                samples,
                planar_scratch,
                next_source_sample,
                target_channels,
                source_start_sample,
                covered_source_end_sample,
            ))
        }
    }
}

pub(crate) fn identity_audio_format(
    format: avformat::Sample,
    rate: u32,
    layout: ChannelLayout,
    target_channels: u16,
    target_layout: ChannelLayout,
) -> Option<avformat::sample::Type> {
    if rate != AudioData::SAMPLE_RATE
        || layout.channels() != i32::from(target_channels)
        || layout != target_layout
    {
        return None;
    }
    match format {
        avformat::Sample::F32(kind) => Some(kind),
        _ => None,
    }
}

pub(crate) fn identity_frame_format(
    frame: &FFAudio,
    target_channels: u16,
    target_layout: ChannelLayout,
) -> Option<avformat::sample::Type> {
    if frame.rate() != AudioData::SAMPLE_RATE
        || frame.channels() != target_channels
        || (!frame.channel_layout().is_empty() && frame.channel_layout() != target_layout)
    {
        return None;
    }
    match frame.format() {
        avformat::Sample::F32(kind) => Some(kind),
        _ => None,
    }
}

pub(crate) fn packed_f32_frame_samples(frame: &FFAudio) -> Result<&[f32], String> {
    if frame.samples() == 0 || frame.channels() == 0 {
        return Ok(&[]);
    }
    let byte_len = frame
        .samples()
        .saturating_mul(usize::from(frame.channels()))
        .saturating_mul(std::mem::size_of::<f32>());
    frame
        .data(0)
        .get(..byte_len)
        .map(|bytes| unsafe { cast_bytes_to_f32_slice(bytes) })
        .ok_or_else(|| "Decoded frame data shorter than expected".to_string())
}

fn append_planar_f32(output: &mut Vec<f32>, frame: &FFAudio, channels: u16) -> Result<(), String> {
    let samples = frame.samples();
    if samples == 0 {
        return Ok(());
    }
    let plane_len = samples
        .checked_mul(std::mem::size_of::<f32>())
        .ok_or_else(|| "Decoded frame is too long".to_string())?;
    let planef32 = |channel: usize| -> Result<&[f32], String> {
        let plane = frame
            .data(channel)
            .get(..plane_len)
            .ok_or_else(|| "Decoded frame data shorter than expected".to_string())?;
        Ok(unsafe { cast_bytes_to_f32_slice(plane) })
    };
    match channels {
        1 => output.extend_from_slice(planef32(0)?),
        2 => {
            let left = planef32(0)?;
            let right = planef32(1)?;
            let total = samples
                .checked_mul(2)
                .ok_or_else(|| "Decoded frame is too long".to_string())?;
            let start = output.len();
            output.resize(
                start
                    .checked_add(total)
                    .ok_or_else(|| "Decoded audio is too long".to_string())?,
                0.0,
            );
            let destination = &mut output[start..start + total];
            for (index, (&left, &right)) in left.iter().zip(right).enumerate() {
                destination[index * 2] = left;
                destination[index * 2 + 1] = right;
            }
        }
        channels => {
            let channels = usize::from(channels);
            let start = output.len();
            output.resize(
                start
                    .checked_add(
                        samples
                            .checked_mul(channels)
                            .ok_or_else(|| "Decoded frame is too long".to_string())?,
                    )
                    .ok_or_else(|| "Decoded audio is too long".to_string())?,
                0.0,
            );
            for channel in 0..channels {
                let plane = planef32(channel)?;
                for (index, &sample) in plane.iter().enumerate() {
                    output[start + index * channels + channel] = sample;
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn interleave_planar_frame(
    frame: &FFAudio,
    output: &mut Vec<f32>,
    channels: u16,
) -> Result<(), String> {
    output.clear();
    append_planar_f32(output, frame, channels)
}

pub(crate) fn push_identity_frame(
    output: &mut Vec<f32>,
    frame: &FFAudio,
    kind: avformat::sample::Type,
    channels: u16,
) -> Result<(), String> {
    match kind {
        avformat::sample::Type::Packed => {
            output.extend_from_slice(packed_f32_frame_samples(frame)?);
            Ok(())
        }
        avformat::sample::Type::Planar => append_planar_f32(output, frame, channels),
    }
}

// Packed f32 bytes per compressed byte. ~6 kbps speech expands to 48 kHz stereo
// f32 by ~512×; 1024× leaves a 2× margin for container overhead and resampler delay.
const MAX_F32_BYTES_PER_COMPRESSED_BYTE: u64 = 1024;
const MAX_DECODED_SAMPLES: usize = 8 * 3_600 * AudioData::SAMPLE_RATE as usize * 2;

fn decoded_samples_from_compressed_bytes(compressed_bytes: u64) -> usize {
    let decoded_bytes = compressed_bytes.saturating_mul(MAX_F32_BYTES_PER_COMPRESSED_BYTE);
    usize::try_from(decoded_bytes / std::mem::size_of::<f32>() as u64).unwrap_or(usize::MAX)
}

fn decoded_sample_capacity(
    duration: i64,
    stream_time_base: f64,
    target_channels: u16,
    range: Option<&Range<usize>>,
    compressed_bytes: u64,
) -> usize {
    let channels = usize::from(target_channels);
    let from_file =
        decoded_samples_from_compressed_bytes(compressed_bytes).min(MAX_DECODED_SAMPLES);
    if duration <= 0 || !stream_time_base.is_finite() || stream_time_base <= 0.0 {
        return 0;
    }
    let frames = duration as f64 * stream_time_base * f64::from(AudioData::SAMPLE_RATE);
    if !frames.is_finite() || frames <= 0.0 {
        return 0;
    }
    let from_duration = (frames.ceil() as usize)
        .saturating_add(64)
        .saturating_mul(channels)
        .min(from_file);
    let Some(window) = range else {
        return from_duration;
    };
    window
        .end
        .saturating_sub(window.start)
        .saturating_mul(channels)
        .min(from_duration)
}

pub(crate) struct ResamplerOutput {
    frame: FFAudio,
    capacity: usize,
}

impl ResamplerOutput {
    pub(crate) fn new() -> Self {
        Self {
            frame: FFAudio::empty(),
            capacity: 0,
        }
    }

    pub(crate) fn prepare(
        &mut self,
        resampler: &resampling::Context,
        capacity: usize,
    ) -> &mut FFAudio {
        if capacity > self.capacity {
            let target = resampler.output();
            self.frame = FFAudio::new(target.format, capacity, target.channel_layout);
            self.capacity = capacity;
        }
        self.frame.set_samples(capacity);
        &mut self.frame
    }

    pub(crate) fn run(
        &mut self,
        resampler: &mut resampling::Context,
        decoded_frame: &FFAudio,
    ) -> Result<(), String> {
        let capacity = resample_capacity(resampler, decoded_frame.samples());
        let frame = self.prepare(resampler, capacity);
        resampler
            .run(decoded_frame, frame)
            .map_err(|error| format!("Run Resampler / {error}"))
            .map(|_| ())
    }

    pub(crate) fn samples(&self) -> Result<&[f32], String> {
        if self.frame.samples() == 0 {
            return Ok(&[]);
        }
        let byte_len = self
            .frame
            .samples()
            .saturating_mul(self.frame.channels() as usize)
            .saturating_mul(std::mem::size_of::<f32>());
        self.frame
            .data(0)
            .get(..byte_len)
            .map(|bytes| unsafe { cast_bytes_to_f32_slice(bytes) })
            .ok_or_else(|| "Resampled frame data shorter than expected".to_string())
    }
}

fn run_resampler(
    resampler: &mut resampling::Context,
    decoded_frame: &FFAudio,
    output: &mut ResamplerOutput,
    samples: &mut Vec<f32>,
) -> Result<(), String> {
    output.run(resampler, decoded_frame)?;
    samples.extend(output.samples()?);
    Ok(())
}

fn flush_resampler(
    resampler: &mut resampling::Context,
    output: &mut ResamplerOutput,
    samples: &mut Vec<f32>,
) -> Result<(), String> {
    for _ in 0..64 {
        let Some(delay) = resampler.delay() else {
            break;
        };
        let capacity = delay
            .output
            .max(1)
            .saturating_add(16)
            .min(i64::from(i32::MAX)) as usize;
        let resampled_frame = output.prepare(resampler, capacity);
        let remaining = resampler
            .flush(resampled_frame)
            .map_err(|e| format!("Flush Resampler / {e}"))?;

        let output_samples = resampled_frame.samples();
        append_resampled_frame(samples, resampled_frame)?;

        if remaining.is_none() || output_samples == 0 {
            break;
        }
    }

    Ok(())
}

fn resample_capacity(resampler: &resampling::Context, input_samples: usize) -> usize {
    let src_rate = resampler.input().rate.max(1) as u64;
    let dst_rate = resampler.output().rate.max(1) as u64;
    let pending_output_samples = resampler
        .delay()
        .map(|d| d.output.max(0) as u64)
        .unwrap_or(0);
    let resampled_from_input = (input_samples as u64)
        .saturating_mul(dst_rate)
        .div_ceil(src_rate);

    pending_output_samples
        .saturating_add(resampled_from_input)
        .saturating_add(16)
        .min(i32::MAX as u64) as usize
}

fn append_resampled_frame(samples: &mut Vec<f32>, frame: &FFAudio) -> Result<(), String> {
    if frame.samples() == 0 {
        return Ok(());
    }

    let byte_len = frame
        .samples()
        .saturating_mul(frame.channels() as usize)
        .saturating_mul(std::mem::size_of::<f32>());
    let data = frame
        .data(0)
        .get(..byte_len)
        .ok_or_else(|| "Resampled frame data shorter than expected".to_string())?;

    samples.extend(unsafe { cast_bytes_to_f32_slice(data) });
    Ok(())
}

fn decode_all(input_ctx: &mut ffmpeg::format::context::Input) -> Result<(Vec<f32>, u16), String> {
    let input_stream = input_ctx
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .ok_or_else(|| "No Stream".to_string())?;
    let index = input_stream.index();
    let mut decoder = avcodec::Context::from_parameters(input_stream.parameters())
        .and_then(|context| context.decoder().audio())
        .map_err(|e| format!("Decoder / {e}"))?;
    let source_channels = decoder.channels().max(1);
    if decoder.channel_layout().is_empty() {
        decoder.set_channel_layout(ChannelLayout::default(source_channels as i32));
    }
    decoder.set_packet_time_base(input_stream.time_base());
    let channels = target_channels_for_source(source_channels);
    let target_layout = ChannelLayout::default(channels as i32);
    let identity = identity_audio_format(
        decoder.format(),
        decoder.rate(),
        decoder.channel_layout(),
        channels,
        target_layout,
    );
    let mut resampler = if identity.is_some() {
        None
    } else {
        Some(
            resampling::Context::get_with(
                decoder.format(),
                decoder.channel_layout(),
                decoder.rate(),
                AudioData::SAMPLE_FORMAT,
                target_layout,
                AudioData::SAMPLE_RATE,
                high_quality_resampler_options(),
            )
            .map_err(|e| format!("Resampler / {e}"))?,
        )
    };
    let mut frame = FFAudio::empty();
    let mut output = ResamplerOutput::new();
    let mut samples = Vec::new();
    let mut planar_scratch = Vec::new();
    let mut resampled_samples = Vec::new();
    let mut next_source_sample = Some(0usize);
    for (stream, packet) in input_ctx.packets() {
        if stream.index() != index {
            continue;
        }
        decoder
            .send_packet(&packet)
            .map_err(|e| format!("Send Packet / {e}"))?;
        while decoder.receive_frame(&mut frame).is_ok() {
            process_audio_frame(
                &frame,
                &mut resampler,
                &mut output,
                &mut planar_scratch,
                &mut samples,
                &mut resampled_samples,
                &mut next_source_sample,
                true,
                channels,
                target_layout,
                0,
                usize::MAX,
            )?;
        }
    }
    decoder.send_eof().map_err(|e| format!("Send EOF / {e}"))?;
    while decoder.receive_frame(&mut frame).is_ok() {
        process_audio_frame(
            &frame,
            &mut resampler,
            &mut output,
            &mut planar_scratch,
            &mut samples,
            &mut resampled_samples,
            &mut next_source_sample,
            true,
            channels,
            target_layout,
            0,
            usize::MAX,
        )?;
    }
    if let Some(resampler) = resampler.as_mut() {
        flush_resampler(resampler, &mut output, &mut samples)?;
    }
    Ok((samples, channels))
}

struct MemoryReader<'a> {
    bytes: &'a [u8],
    position: usize,
}

unsafe extern "C" fn read_memory(opaque: *mut c_void, buffer: *mut u8, size: c_int) -> c_int {
    let reader = unsafe { &mut *opaque.cast::<MemoryReader>() };
    let remaining = reader.bytes.len().saturating_sub(reader.position);
    if remaining == 0 {
        return ffmpeg::ffi::AVERROR_EOF;
    }
    let count = remaining.min(usize::try_from(size).unwrap_or(0));
    unsafe {
        ptr::copy_nonoverlapping(reader.bytes.as_ptr().add(reader.position), buffer, count);
    }
    reader.position += count;
    count as c_int
}

unsafe extern "C" fn seek_memory(opaque: *mut c_void, offset: i64, whence: c_int) -> i64 {
    let reader = unsafe { &mut *opaque.cast::<MemoryReader>() };
    let len = reader.bytes.len() as i64;
    let target = match whence & !ffmpeg::ffi::AVSEEK_FORCE {
        ffmpeg::ffi::AVSEEK_SIZE => return len,
        ffmpeg::ffi::SEEK_SET => offset,
        ffmpeg::ffi::SEEK_CUR => reader.position as i64 + offset,
        ffmpeg::ffi::SEEK_END => len + offset,
        _ => return i64::from(ffmpeg::ffi::AVERROR(ffmpeg::ffi::EINVAL)),
    };
    if !(0..=len).contains(&target) {
        return i64::from(ffmpeg::ffi::AVERROR(ffmpeg::ffi::EINVAL));
    }
    reader.position = target as usize;
    target
}

/// A demuxer reading from a byte slice through custom FFmpeg I/O. The input
/// is closed before the I/O context and the reader it points at are freed.
struct MemoryInput<'a> {
    input: Option<ffmpeg::format::context::Input>,
    io: NonNull<ffmpeg::ffi::AVIOContext>,
    _reader: Box<MemoryReader<'a>>,
}

impl<'a> MemoryInput<'a> {
    fn open(bytes: &'a [u8]) -> Result<Self, String> {
        const BUFFER_SIZE: usize = 16 * 1024;
        let mut reader = Box::new(MemoryReader { bytes, position: 0 });
        let buffer = unsafe { ffmpeg::ffi::av_malloc(BUFFER_SIZE) }.cast::<u8>();
        if buffer.is_null() {
            return Err("Out of memory".into());
        }
        let io = unsafe {
            ffmpeg::ffi::avio_alloc_context(
                buffer,
                BUFFER_SIZE as c_int,
                0,
                ptr::from_mut(reader.as_mut()).cast(),
                Some(read_memory),
                None,
                Some(seek_memory),
            )
        };
        let Some(io) = NonNull::new(io) else {
            unsafe { ffmpeg::ffi::av_free(buffer.cast()) };
            return Err("Out of memory".into());
        };
        let mut opened = Self {
            input: None,
            io,
            _reader: reader,
        };
        let mut context = unsafe { ffmpeg::ffi::avformat_alloc_context() };
        if context.is_null() {
            return Err("Out of memory".into());
        }
        unsafe {
            (*context).pb = opened.io.as_ptr();
            (*context).flags |= ffmpeg::ffi::AVFMT_FLAG_CUSTOM_IO;
            let result = ffmpeg::ffi::avformat_open_input(
                &mut context,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
            );
            if result < 0 {
                return Err(format!("Input Open / {}", ffmpeg::Error::from(result)));
            }
            let found = ffmpeg::ffi::avformat_find_stream_info(context, ptr::null_mut());
            opened.input = Some(ffmpeg::format::context::Input::wrap(context));
            if found < 0 {
                return Err(format!("Stream Info / {}", ffmpeg::Error::from(found)));
            }
        }
        Ok(opened)
    }

    fn input(&mut self) -> Result<&mut ffmpeg::format::context::Input, String> {
        self.input
            .as_mut()
            .ok_or_else(|| "Input not open".to_string())
    }
}

impl Drop for MemoryInput<'_> {
    fn drop(&mut self) {
        drop(self.input.take());
        let mut io = self.io.as_ptr();
        unsafe {
            ffmpeg::ffi::av_free((*io).buffer.cast());
            (*io).buffer = ptr::null_mut();
            ffmpeg::ffi::avio_context_free(&mut io);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn decodes_audio_held_in_memory_like_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.ogg");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=0.5",
            ])
            .args(["-ac", "1", "-c:a", "libopus", "-b:a", "64k"])
            .arg(&path)
            .status();
        if !status.is_ok_and(|status| status.success()) {
            eprintln!("ffmpeg CLI with libopus unavailable, skipping");
            return;
        }
        let bytes = std::fs::read(&path).unwrap();
        let from_memory = AudioData::from_memory(&bytes).unwrap();
        let from_file = AudioData::from_file(&path).unwrap();
        assert_eq!(from_memory.channels(), 1);
        assert_eq!(from_memory.samples(), from_file.samples());
        assert!((from_memory.sample_count() as i64 - 24_000).abs() < 480);
        assert!(AudioData::from_memory(b"not audio").is_err());
        let _ = AudioData::from_memory(&bytes[..bytes.len() / 3]);
    }

    #[cfg(unix)]
    struct CommaDecimalThreadLocale {
        locale: libc::locale_t,
        previous: libc::locale_t,
    }

    #[cfg(unix)]
    impl CommaDecimalThreadLocale {
        fn activate() -> Option<Self> {
            for name in [
                c"pt_BR.UTF-8",
                c"pt_BR.utf8",
                c"de_DE.UTF-8",
                c"de_DE.utf8",
                c"fr_FR.UTF-8",
                c"fr_FR.utf8",
            ] {
                let locale = unsafe {
                    libc::newlocale(libc::LC_NUMERIC_MASK, name.as_ptr(), std::ptr::null_mut())
                };
                if locale.is_null() {
                    continue;
                }
                let previous = unsafe { libc::uselocale(locale) };
                let parsed = unsafe { libc::strtod(c"0,5".as_ptr(), std::ptr::null_mut()) };
                if (parsed - 0.5).abs() < f64::EPSILON {
                    return Some(Self { locale, previous });
                }
                unsafe {
                    libc::uselocale(previous);
                    libc::freelocale(locale);
                }
            }
            None
        }
    }

    #[cfg(unix)]
    impl Drop for CommaDecimalThreadLocale {
        fn drop(&mut self) {
            unsafe {
                libc::uselocale(self.previous);
                libc::freelocale(self.locale);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn high_quality_resampler_options_parse_under_comma_decimal_locale() {
        let Some(_locale) = CommaDecimalThreadLocale::activate() else {
            eprintln!("skipping: no comma-decimal locale is installed");
            return;
        };

        let resampler = resampling::Context::get_with(
            avformat::Sample::F32(avformat::sample::Type::Planar),
            ChannelLayout::STEREO,
            44_100,
            AudioData::SAMPLE_FORMAT,
            ChannelLayout::STEREO,
            AudioData::SAMPLE_RATE,
            high_quality_resampler_options(),
        )
        .expect("resampler options must parse under a comma-decimal LC_NUMERIC");

        let mut cutoff = 0.0;
        let result = unsafe {
            ffmpeg::ffi::av_opt_get_double(
                resampler.as_ptr() as *mut std::ffi::c_void,
                c"cutoff".as_ptr(),
                0,
                &mut cutoff,
            )
        };
        assert_eq!(result, 0);
        assert!((cutoff - 0.97).abs() < 1e-9, "cutoff was {cutoff}");
    }

    #[test]
    fn reused_resampler_output_matches_fresh_buffers_for_variable_frames() {
        for source_rate in [16_000, 44_100, 48_000, 96_000] {
            for channels in [1, 2, 6] {
                let source_format = avformat::Sample::F32(avformat::sample::Type::Planar);
                let source_layout = ChannelLayout::default(channels);
                let output_layout =
                    ChannelLayout::default(i32::from(target_channels_for_source(channels as u16)));
                let create_resampler = || {
                    resampling::Context::get_with(
                        source_format,
                        source_layout,
                        source_rate,
                        AudioData::SAMPLE_FORMAT,
                        output_layout,
                        AudioData::SAMPLE_RATE,
                        high_quality_resampler_options(),
                    )
                    .unwrap()
                };
                let mut reference_resampler = create_resampler();
                let mut candidate_resampler = create_resampler();
                let mut reference = Vec::new();
                let mut candidate = Vec::new();
                let mut output = ResamplerOutput::new();
                for (index, count) in [1, 511, 1024, 2048, 37, 960, 3].into_iter().enumerate() {
                    let mut input = FFAudio::new(source_format, count, source_layout);
                    input.set_rate(source_rate);
                    for channel in 0..channels as usize {
                        for (sample_index, sample) in
                            input.plane_mut::<f32>(channel).iter_mut().enumerate()
                        {
                            *sample = ((sample_index * 13 + index * 71 + channel * 3) % 101) as f32
                                / 101.0
                                - 0.5;
                        }
                    }
                    let capacity = resample_capacity(&reference_resampler, count);
                    let mut frame = FFAudio::new(AudioData::SAMPLE_FORMAT, capacity, output_layout);
                    reference_resampler.run(&input, &mut frame).unwrap();
                    append_resampled_frame(&mut reference, &frame).unwrap();
                    run_resampler(
                        &mut candidate_resampler,
                        &input,
                        &mut output,
                        &mut candidate,
                    )
                    .unwrap();
                }
                for _ in 0..64 {
                    let Some(delay) = reference_resampler.delay() else {
                        break;
                    };
                    let mut frame = FFAudio::new(
                        AudioData::SAMPLE_FORMAT,
                        delay.output.max(1).saturating_add(16) as usize,
                        output_layout,
                    );
                    let remaining = reference_resampler.flush(&mut frame).unwrap();
                    append_resampled_frame(&mut reference, &frame).unwrap();
                    if remaining.is_none() || frame.samples() == 0 {
                        break;
                    }
                }
                flush_resampler(&mut candidate_resampler, &mut output, &mut candidate).unwrap();
                assert_eq!(candidate.len(), reference.len());
                assert!(
                    candidate
                        .iter()
                        .zip(&reference)
                        .all(|(actual, expected)| actual.to_bits() == expected.to_bits()),
                    "Resampler samples differ at {source_rate} Hz with {channels} channels"
                );
            }
        }
    }

    /// Writes an s16le PCM WAV where channel `c` of every frame carries the constant
    /// `amplitudes[c]` (DC). DC survives both resampling and downmix unchanged, so the
    /// decoded output's energy is a deterministic function of which channels actually
    /// contributed — letting a test distinguish a real mixdown from silence or
    /// channel truncation.
    fn write_pcm_wav(path: &Path, sample_rate: u32, frames: usize, amplitudes: &[i16]) {
        let channels = amplitudes.len() as u16;
        let bits_per_sample = 16u16;
        let bytes_per_sample = usize::from(bits_per_sample / 8);
        let bytes_per_frame = usize::from(channels) * bytes_per_sample;
        let data_size = frames * bytes_per_frame;
        let mut bytes = Vec::with_capacity(44 + data_size);

        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * bytes_per_frame as u32).to_le_bytes());
        bytes.extend_from_slice(&(bytes_per_frame as u16).to_le_bytes());
        bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_size as u32).to_le_bytes());

        for _ in 0..frames {
            for &amp in amplitudes {
                bytes.extend_from_slice(&amp.to_le_bytes());
            }
        }

        std::fs::write(path, bytes).unwrap();
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
        (sum_sq / samples.len() as f64).sqrt() as f32
    }

    #[test]
    fn from_file_normalizes_microphone_rates_and_channels() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();
        let loud = 8_000i16;

        // (name, sample_rate, per-channel amplitudes, expected output channels)
        let cases: [(&str, u32, Vec<i16>, u16); 5] = [
            ("mono_16000.wav", 16_000, vec![loud], 1),
            ("stereo_44100.wav", 44_100, vec![loud, -loud], 2),
            ("mono_96000.wav", 96_000, vec![loud], 1),
            ("quad_48000.wav", 48_000, vec![loud, loud, loud, loud], 2),
            ("sixteen_48000.wav", 48_000, vec![loud; 16], 2),
        ];

        for (name, sample_rate, amplitudes, expected_channels) in cases {
            let frames = (sample_rate / 4) as usize;
            let path = dir.path().join(name);
            write_pcm_wav(&path, sample_rate, frames, &amplitudes);

            let data = AudioData::from_file(&path).unwrap();
            let expected_samples = (frames as f64 * AudioData::SAMPLE_RATE as f64
                / sample_rate as f64)
                .round() as usize;
            let sample_delta = data.sample_count().abs_diff(expected_samples);

            assert_eq!(data.channels(), expected_channels, "{name}");
            assert!(
                sample_delta <= 64,
                "{name}: got {} samples, expected {expected_samples}",
                data.sample_count()
            );
            // A correct decode/downmix carries real energy, not collapsed silence.
            assert!(rms(data.samples()) > 0.01, "{name}: output is silent");
        }
    }

    #[test]
    fn from_file_downmix_preserves_non_front_channel_energy() {
        // Energy lives ONLY on the centre/rear channels (indices >= 2). A correct
        // surround→stereo downmix folds them into L/R so the output stays audible; a
        // regression that truncated to the first two channels (or kept only L/R) would
        // collapse to silence. This is the guard for that.
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();

        // 4.0 layout (FL, FR, FC, BC): signal on FC + BC only.
        let amplitudes = vec![0i16, 0, 8_000, 8_000];
        let frames = 12_000usize;
        let path = dir.path().join("quad_rear_only.wav");
        write_pcm_wav(&path, 48_000, frames, &amplitudes);

        let data = AudioData::from_file(&path).unwrap();

        assert_eq!(data.channels(), 2);
        assert!(
            rms(data.samples()) > 0.01,
            "centre/rear-only surround downmix collapsed to silence (channel truncation?)"
        );
    }

    #[test]
    fn from_file_range_seeks_to_requested_stereo_samples() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo_steps.wav");
        let frames = AudioData::SAMPLE_RATE as usize * 8;
        write_pcm_wav(&path, AudioData::SAMPLE_RATE, frames, &[0, 0]);

        let mut bytes = std::fs::read(&path).unwrap();
        for (index, frame) in bytes[44..].chunks_exact_mut(4).enumerate() {
            let sample = ((index / AudioData::SAMPLE_RATE as usize + 1) * 2_000) as i16;
            frame[..2].copy_from_slice(&sample.to_le_bytes());
            frame[2..].copy_from_slice(&(-sample).to_le_bytes());
        }
        std::fs::write(&path, bytes).unwrap();

        let full = AudioData::from_file(&path).unwrap();
        let start = AudioData::SAMPLE_RATE as usize * 5 + 137;
        let end = start + AudioData::SAMPLE_RATE as usize * 2 + 219;
        let range = AudioData::from_file_range(&path, start, end).unwrap();

        assert_eq!(range.channels(), 2);
        assert_eq!(range.source_start_sample(), start);
        assert_eq!(range.sample_count(), end - start);
        assert_eq!(range.samples(), &full.samples()[start * 2..end * 2]);
        assert!(range.covers_source_range(start, end));
        assert!(!range.covers_source_range(start.saturating_sub(1), end));
        assert!(!range.covers_source_range(start, end.saturating_add(1)));
    }

    #[test]
    fn from_file_range_resamples_and_clamps_at_end_of_file() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();

        for (sample_rate, channels) in [(16_000u32, 1usize), (44_100, 2), (96_000, 1)] {
            let path = dir
                .path()
                .join(format!("range_{sample_rate}_{channels}.wav"));
            write_pcm_wav(
                &path,
                sample_rate,
                sample_rate as usize * 6,
                &vec![7_000; channels],
            );

            let start = AudioData::SAMPLE_RATE as usize * 4 + 333;
            let end = AudioData::SAMPLE_RATE as usize * 8;
            let full = AudioData::from_file(&path).unwrap();
            let range = AudioData::from_file_range(&path, start, end).unwrap();

            assert_eq!(range.channels(), channels as u16);
            assert_eq!(range.source_start_sample(), start);
            assert!(range.sample_count().abs_diff(full.sample_count() - start) <= 4);
            assert!(range.covers_source_range(start, end));
            assert!(rms(range.samples()) > 0.01);
        }
    }

    #[test]
    fn from_file_range_supports_empty_windows() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_range.wav");
        write_pcm_wav(&path, AudioData::SAMPLE_RATE, 4_800, &[2_000]);

        let data = AudioData::from_file_range(&path, 1_000, 1_000).unwrap();

        assert_eq!(data.channels(), 1);
        assert_eq!(data.source_start_sample(), 1_000);
        assert_eq!(data.sample_count(), 0);
        assert!(data.covers_source_range(1_000, 1_000));
    }

    #[test]
    fn identity_frame_copy_matches_resampler_bits_for_packed_and_planar_f32() {
        let _ = ffmpeg::init();
        for channels in [1_u16, 2] {
            let layout = ChannelLayout::default(i32::from(channels));
            for source_kind in [
                avformat::sample::Type::Packed,
                avformat::sample::Type::Planar,
            ] {
                let source_format = avformat::Sample::F32(source_kind);
                let mut reference_resampler = resampling::Context::get_with(
                    source_format,
                    layout,
                    AudioData::SAMPLE_RATE,
                    AudioData::SAMPLE_FORMAT,
                    layout,
                    AudioData::SAMPLE_RATE,
                    high_quality_resampler_options(),
                )
                .unwrap();
                let mut reference = Vec::new();
                let mut candidate = Vec::new();
                let mut output = ResamplerOutput::new();
                let mut state = 0x9e37_79b9_u32;
                let mut next_value = || {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    match state % 257 {
                        0 => -0.0_f32,
                        1 => f32::from_bits(0x0000_0001),
                        2 => f32::INFINITY,
                        3 => f32::from_bits(0x7fc0_0123),
                        _ => state as f32 / u32::MAX as f32 * 2.0 - 1.0,
                    }
                };
                for count in [1_usize, 511, 1024, 37, 960, 3] {
                    let mut frame = FFAudio::new(source_format, count, layout);
                    frame.set_rate(AudioData::SAMPLE_RATE);
                    let values: Vec<f32> = (0..count * usize::from(channels))
                        .map(|_| next_value())
                        .collect();
                    if source_kind == avformat::sample::Type::Packed {
                        let bytes = &mut frame.data_mut(0)[..values.len() * 4];
                        for (slot, value) in values.iter().enumerate() {
                            bytes[slot * 4..(slot + 1) * 4].copy_from_slice(&value.to_le_bytes());
                        }
                    } else {
                        for channel in 0..usize::from(channels) {
                            let plane_values: Vec<f32> = (0..count)
                                .map(|index| values[index * usize::from(channels) + channel])
                                .collect();
                            let bytes = &mut frame.data_mut(channel)[..count * 4];
                            for (slot, value) in plane_values.iter().enumerate() {
                                bytes[slot * 4..(slot + 1) * 4]
                                    .copy_from_slice(&value.to_le_bytes());
                            }
                        }
                    }
                    output.run(&mut reference_resampler, &frame).unwrap();
                    append_resampled_frame(&mut reference, &output.frame).unwrap();
                    push_identity_frame(&mut candidate, &frame, source_kind, channels).unwrap();
                }
                for _ in 0..64 {
                    let Some(delay) = reference_resampler.delay() else {
                        break;
                    };
                    let capacity = delay.output.max(1).saturating_add(16) as usize;
                    let mut frame = FFAudio::new(AudioData::SAMPLE_FORMAT, capacity, layout);
                    let remaining = reference_resampler.flush(&mut frame).unwrap();
                    append_resampled_frame(&mut reference, &frame).unwrap();
                    if remaining.is_none() || frame.samples() == 0 {
                        break;
                    }
                }
                assert_eq!(
                    reference.len(),
                    candidate.len(),
                    "{channels} {source_kind:?}"
                );
                let mismatch = reference
                    .iter()
                    .zip(&candidate)
                    .position(|(expected, actual)| expected.to_bits() != actual.to_bits());
                assert_eq!(
                    mismatch, None,
                    "identity copy changed bits for {channels} {source_kind:?}"
                );
            }
        }
    }

    #[test]
    fn real_opus_identity_fast_path_matches_resampler_bits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tone.ogg");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=2",
            ])
            .args(["-ac", "2", "-ar", "48000", "-c:a", "libopus", "-b:a", "96k"])
            .arg(&path)
            .status();
        if !status.is_ok_and(|status| status.success()) {
            eprintln!("ffmpeg CLI with libopus unavailable, skipping");
            return;
        }
        let fast = AudioData::from_file(&path).unwrap();
        let reference = AudioData::from_file_with_resampler(&path).unwrap();
        assert_eq!(fast.channels(), 2);
        assert_eq!(fast.sample_count(), reference.sample_count());
        assert!(
            fast.samples()
                .iter()
                .zip(reference.samples())
                .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
        );
    }

    #[test]
    fn decoded_sample_capacity_uses_range_or_duration() {
        assert_eq!(
            decoded_sample_capacity(48_000, 1.0 / 48_000.0, 2, Some(&(1_000..1_250)), u64::MAX),
            500
        );
        assert_eq!(
            decoded_sample_capacity(0, 1.0 / 48_000.0, 2, Some(&(1_000..1_250)), u64::MAX),
            0
        );
        assert_eq!(
            decoded_sample_capacity(-1, 1.0 / 48_000.0, 2, None, u64::MAX),
            0
        );
        assert_eq!(
            decoded_sample_capacity(48_000, 1.0 / 48_000.0, 2, None, u64::MAX),
            (48_000 + 64) * 2
        );
    }

    #[test]
    fn decoded_sample_capacity_caps_load_track_open_ended_end() {
        let end = usize::MAX / 4;
        assert_eq!(
            decoded_sample_capacity(48_000, 1.0 / 48_000.0, 1, Some(&(0..end)), u64::MAX),
            48_000 + 64
        );
        assert_eq!(
            decoded_sample_capacity(48_000, 1.0 / 48_000.0, 2, Some(&(1_000..end)), u64::MAX),
            (48_000 + 64) * 2
        );
        assert_eq!(
            decoded_sample_capacity(-1, 1.0 / 48_000.0, 2, Some(&(0..end)), u64::MAX),
            0
        );
        assert_eq!(
            decoded_sample_capacity(48_000, f64::NAN, 2, Some(&(0..end)), u64::MAX),
            0
        );
    }

    #[test]
    fn decoded_sample_capacity_clamps_forged_duration_to_file_size() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiny.wav");
        write_pcm_wav(&path, AudioData::SAMPLE_RATE, 8, &[1]);
        let file_len = std::fs::metadata(&path).unwrap().len();
        assert!(file_len < 1_024);

        let ten_hours = 10 * 3_600 * i64::from(AudioData::SAMPLE_RATE);
        let open_ended = 0..(usize::MAX / 4);
        let reserved =
            decoded_sample_capacity(ten_hours, 1.0 / 48_000.0, 2, Some(&open_ended), file_len);
        let max_from_file =
            decoded_samples_from_compressed_bytes(file_len).min(MAX_DECODED_SAMPLES);

        assert_eq!(reserved, max_from_file);
        assert!(reserved > 0);
        assert!(reserved < 1_000_000);

        let unclamped_hours = (10 * 3_600 * AudioData::SAMPLE_RATE as usize + 64) * 2;
        assert!(unclamped_hours > 3_000_000_000usize);
        assert!(reserved < unclamped_hours / 1_000);
    }

    fn write_f32_wav_fixture(path: &Path, rate: u32, channels: u16, frames: usize) -> Vec<f32> {
        let data_size = (frames * usize::from(channels) * 4) as u32;
        let mut bytes = Vec::with_capacity(44 + data_size as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_size).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * u32::from(channels) * 4).to_le_bytes());
        bytes.extend_from_slice(&(channels * 4).to_le_bytes());
        bytes.extend_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_size.to_le_bytes());
        let mut state = 0x1234_5678_u32;
        let mut samples = Vec::with_capacity(frames * usize::from(channels));
        for _ in 0..frames * usize::from(channels) {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let sample = state as f32 / u32::MAX as f32 * 2.0 - 1.0;
            samples.push(sample);
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
        samples
    }

    #[test]
    fn from_file_range_identity_fast_path_matches_full_decode_slices() {
        let _ = ffmpeg::init();
        let directory = tempfile::tempdir().unwrap();
        for channels in [1_u16, 2] {
            let path = directory.path().join(format!("f32-range-{channels}.wav"));
            let frames = 48_000usize * 6 + 137;
            let written = write_f32_wav_fixture(&path, 48_000, channels, frames);
            let full = AudioData::from_file(&path).unwrap();
            assert_eq!(full.channels(), channels);
            assert_eq!(full.sample_count(), frames);
            assert_eq!(full.samples(), written.as_slice());
            let ch = usize::from(channels);
            for (start, end) in [
                (0usize, 1usize),
                (17, 48_000 + 33),
                (48_000 * 5 + 137, 48_000 * 5 + 137 + 48_000 + 219),
                (48_000 * 6, 48_000 * 8),
                (1_000, 1_000),
                (frames, frames),
            ] {
                let range = AudioData::from_file_range(&path, start, end).unwrap();
                let clamped_end = end.min(frames);
                let expected_samples = (clamped_end.saturating_sub(start)) * ch;
                assert_eq!(range.channels(), channels);
                assert_eq!(range.source_start_sample(), start);
                assert_eq!(range.samples().len(), expected_samples, "{start}..{end}");
                if start < frames && start < clamped_end {
                    assert!(
                        range
                            .samples()
                            .iter()
                            .zip(&full.samples()[start * ch..clamped_end * ch])
                            .all(|(actual, expected)| actual.to_bits() == expected.to_bits()),
                        "range bits differ at {start}..{end} for {channels} channels"
                    );
                }
                assert!(range.covers_source_range(start, end));
            }
            let open = AudioData::from_file_range(&path, 0, usize::MAX / 4).unwrap();
            assert_eq!(open.sample_count(), frames);
            assert!(
                open.samples()
                    .iter()
                    .zip(full.samples())
                    .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
            );
        }
    }

    #[test]
    fn from_memory_identity_fast_path_matches_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("memory-f32.wav");
        write_f32_wav_fixture(&path, 48_000, 2, 48_000 + 71);
        let bytes = std::fs::read(&path).unwrap();
        let from_memory = AudioData::from_memory(&bytes).unwrap();
        let from_file = AudioData::from_file(&path).unwrap();
        assert_eq!(from_memory.channels(), from_file.channels());
        assert_eq!(from_memory.sample_count(), from_file.sample_count());
        assert!(
            from_memory
                .samples()
                .iter()
                .zip(from_file.samples())
                .all(|(actual, expected)| actual.to_bits() == expected.to_bits())
        );
    }

    #[test]
    fn from_file_range_accepts_load_track_open_ended_end() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("open_ended.wav");
        let frames = AudioData::SAMPLE_RATE as usize;
        write_pcm_wav(&path, AudioData::SAMPLE_RATE, frames, &[2_000]);

        let data = AudioData::from_file_range(&path, 0, usize::MAX / 4).unwrap();
        assert_eq!(data.channels(), 1);
        assert!(data.sample_count().abs_diff(frames) <= 64);
        assert!(data.covers_source_range(0, usize::MAX / 4));
    }

    #[test]
    #[ignore]
    fn benchmark_from_file_decode() {
        let _ = ffmpeg::init();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo_60s.wav");
        let frames = AudioData::SAMPLE_RATE as usize * 60;
        write_pcm_wav(&path, AudioData::SAMPLE_RATE, frames, &[2_000, -2_000]);
        let mut runs = Vec::new();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let data = AudioData::from_file(&path).unwrap();
            runs.push(start.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(data.sample_count(), frames);
        }
        runs.sort_by(f64::total_cmp);
        println!(
            "from_file_60s_stereo_wav median_ms={:.1} min_ms={:.1}",
            runs[runs.len() / 2],
            runs[0]
        );
    }
}
