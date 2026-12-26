use std::{collections::VecDeque, ffi::c_int, ptr, thread, time::Duration};

use cap_media_info::{RawVideoFormat, VideoInfo};
use ffmpeg::{
    Dictionary, Packet,
    codec::{context, encoder},
    color, format, frame,
    packet::{Mut as _, Ref as _},
    threading::{Config, Type},
};

use crate::base::EncoderBase;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

const MAX_SUB_CONVERTERS: usize = 8;
const DIRTY_BUCKET_ALIGN: u32 = 64;
const DIRTY_X_ALIGN: u32 = 16;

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

    fn open_codec(
        input_config: VideoInfo,
        output_width: u32,
        output_height: u32,
        threading_kind: Type,
        thread_count: usize,
        fixed_q1: bool,
    ) -> Result<(ffmpeg::Codec, encoder::Video), ProResEncoderError> {
        let codec = encoder::find_by_name("prores_ks").ok_or(ProResEncoderError::CodecNotFound)?;
        let output_format = format::Pixel::YUVA444P10LE;

        let mut encoder_ctx = context::Context::new_with_codec(codec);
        let mut threading = Config::kind(threading_kind);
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
            // With alpha_bits > 0, prores_ks multiplies bits_per_mb by 20 (~28.5k
            // bits/MB), so its per-slice quantizer search almost never binds and
            // picks q=1 (or an equivalent quantizer within +-2/4095 12-bit codes).
            // Fixing q=1 skips that search and avoids wasted per-slice trial encodes.
            if fixed_q1 {
                (*raw).flags |= ffmpeg::ffi::AV_CODEC_FLAG_QSCALE as c_int;
                (*raw).global_quality = ffmpeg::ffi::FF_QP2LAMBDA as c_int;
            }
        }

        let mut options = Dictionary::new();
        options.set("profile", "4444");
        options.set("alpha_bits", "16");

        let encoder = encoder.open_with(options)?;
        Ok((codec, encoder))
    }

    pub fn build(
        self,
        output: &mut format::context::Output,
    ) -> Result<ProResEncoder, ProResEncoderError> {
        let input_config = self.input_config;
        let (output_width, output_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));
        let output_format = format::Pixel::YUVA444P10LE;

        let converter = if input_config.pixel_format != output_format
            || input_config.width != output_width
            || input_config.height != output_height
        {
            Some(build_sws_converter(
                input_config.pixel_format,
                input_config.width,
                input_config.height,
                output_format,
                output_width,
                output_height,
            )?)
        } else {
            None
        };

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
        let threading_kind = if converter.is_some() {
            Type::Frame
        } else {
            Type::None
        };
        #[cfg(test)]
        let fixed_q1 = !self.use_default_rate_control;
        #[cfg(not(test))]
        let fixed_q1 = true;

        let (codec, encoder) = Self::open_codec(
            input_config,
            output_width,
            output_height,
            threading_kind,
            thread_count,
            fixed_q1,
        )?;

        let mut output_stream = output.add_stream(codec)?;
        let stream_index = output_stream.index();
        output_stream.set_time_base(input_config.time_base);
        output_stream.set_rate(input_config.frame_rate);
        output_stream.set_parameters(&encoder);

        Ok(ProResEncoder {
            base: EncoderBase::new(stream_index),
            encoder,
            input_config,
            output_width,
            output_height,
            fixed_q1,
            converter,
            converted_frames: Vec::new(),
            sub_converters: Vec::new(),
            transparent_row_templates: None,
            pending_outputs: VecDeque::new(),
            last_encoded_packet: None,
            empty_transparent_packet: None,
            last_queued_kind: LastQueuedFrame::None,
        })
    }
}

fn build_sws_converter(
    src_format: format::Pixel,
    src_width: u32,
    src_height: u32,
    dst_format: format::Pixel,
    dst_width: u32,
    dst_height: u32,
) -> Result<ffmpeg::software::scaling::Context, ffmpeg::Error> {
    let mut converter = ffmpeg::software::scaling::Context::get(
        src_format,
        src_width,
        src_height,
        dst_format,
        dst_width,
        dst_height,
        ffmpeg::software::scaling::flag::Flags::BICUBIC,
    )?;
    super::colour::use_bt709_for_rgb_input(&mut converter, src_format, dst_format)?;
    Ok(converter)
}

#[derive(Clone, Copy, Debug)]
enum DirtyState {
    CleanTransparent,
    DirtyRect(DirtyRect),
    FullFrame,
}

struct PooledConvertedFrame {
    frame: frame::Video,
    dirty: DirtyState,
}

#[derive(Clone, Copy, Debug)]
enum PendingOutput {
    Encoded,
    RepeatLast { encoder_pts: i64 },
    EmptyTransparent { encoder_pts: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastQueuedFrame {
    None,
    Encoded,
    EmptyTransparent,
}

pub struct ProResEncoder {
    base: EncoderBase,
    encoder: encoder::Video,
    input_config: VideoInfo,
    output_width: u32,
    output_height: u32,
    fixed_q1: bool,
    converter: Option<ffmpeg::software::scaling::Context>,
    converted_frames: Vec<PooledConvertedFrame>,
    sub_converters: Vec<((u32, u32), ffmpeg::software::scaling::Context)>,
    transparent_row_templates: Option<[Vec<u8>; 4]>,
    pending_outputs: VecDeque<PendingOutput>,
    last_encoded_packet: Option<Packet>,
    empty_transparent_packet: Option<Packet>,
    last_queued_kind: LastQueuedFrame,
}

#[derive(thiserror::Error, Debug)]
pub enum QueueFrameError {
    #[error("Converter: {0}")]
    Converter(ffmpeg::Error),
    #[error("Encode: {0}")]
    Encode(ffmpeg::Error),
    #[error("No previous frame available to repeat")]
    NoPreviousFrame,
}

fn clone_packet_ref(src: &Packet) -> Result<Packet, ffmpeg::Error> {
    let mut dst = Packet::empty();
    let ret = unsafe { ffmpeg::ffi::av_packet_ref(dst.as_mut_ptr(), src.as_ptr()) };
    if ret < 0 {
        return Err(ffmpeg::Error::from(ret));
    }
    Ok(dst)
}

fn probe_transparent_yuva_samples() -> Result<[u16; 4], ffmpeg::Error> {
    let mut converter = build_sws_converter(
        format::Pixel::RGBA,
        16,
        16,
        format::Pixel::YUVA444P10LE,
        16,
        16,
    )?;
    let mut rgba = frame::Video::new(format::Pixel::RGBA, 16, 16);
    rgba.data_mut(0).fill(0);
    let mut yuva = frame::Video::new(format::Pixel::YUVA444P10LE, 16, 16);
    converter.run(&rgba, &mut yuva)?;
    let sample = |plane: usize| {
        let data = yuva.data(plane);
        u16::from_le_bytes([data[0], data[1]])
    };
    Ok([sample(0), sample(1), sample(2), sample(3)])
}

fn build_transparent_row_templates(width: u32) -> Result<[Vec<u8>; 4], ffmpeg::Error> {
    let samples = probe_transparent_yuva_samples()?;
    let width = width as usize;
    Ok(samples.map(|value| {
        let raw = value.to_le_bytes();
        let mut row = Vec::with_capacity(width * 2);
        for _ in 0..width {
            row.extend_from_slice(&raw);
        }
        row
    }))
}

fn fill_yuva_rect(frame: &mut frame::Video, templates: &[Vec<u8>; 4], rect: DirtyRect) {
    let row_bytes = rect.width as usize * 2;
    let x_offset = rect.x as usize * 2;
    let y_start = rect.y as usize;
    let y_end = y_start + rect.height as usize;

    for (plane, template) in templates.iter().enumerate() {
        let stride = frame.stride(plane);
        let data = frame.data_mut(plane);
        let src = &template[..row_bytes];
        for row in y_start..y_end {
            let start = row * stride + x_offset;
            data[start..start + row_bytes].copy_from_slice(src);
        }
    }
}

fn clamp_dirty_rect(rect: DirtyRect, width: u32, height: u32) -> Option<DirtyRect> {
    if rect.width == 0 || rect.height == 0 || rect.x >= width || rect.y >= height {
        return None;
    }
    let clamped_w = rect.width.min(width - rect.x);
    let clamped_h = rect.height.min(height - rect.y);
    if clamped_w == 0 || clamped_h == 0 {
        return None;
    }
    Some(DirtyRect {
        x: rect.x,
        y: rect.y,
        width: clamped_w,
        height: clamped_h,
    })
}

fn bucket_extent(extent: u32, limit: u32) -> u32 {
    if extent >= limit || limit <= DIRTY_BUCKET_ALIGN {
        return limit;
    }
    let mut bucket = DIRTY_BUCKET_ALIGN;
    while bucket < extent {
        match bucket.checked_mul(2) {
            Some(next) if next < limit => bucket = next,
            _ => return limit,
        }
    }
    bucket.min(limit)
}

fn expand_dirty_rect_for_sws(rect: DirtyRect, frame_w: u32, frame_h: u32) -> DirtyRect {
    let aligned_x = rect.x & !(DIRTY_X_ALIGN - 1);
    let x_end = (rect.x + rect.width).min(frame_w);
    let needed_w = x_end - aligned_x;
    let bucket_w = bucket_extent(needed_w, frame_w);
    let x = if aligned_x + bucket_w <= frame_w {
        aligned_x
    } else {
        (frame_w - bucket_w) & !(DIRTY_X_ALIGN - 1)
    };
    let bucket_w = if x + bucket_w < x_end {
        (frame_w - x).min(bucket_extent(x_end - x, frame_w - x))
    } else {
        bucket_w
    };

    let bucket_h = bucket_extent(rect.height, frame_h);
    let y = rect.y.min(frame_h - bucket_h);

    DirtyRect {
        x,
        y,
        width: bucket_w,
        height: bucket_h,
    }
}

fn validate_rgba_buffer(
    rgba_data: &[u8],
    src_stride: usize,
    width: u32,
    height: u32,
) -> Result<(), QueueFrameError> {
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(QueueFrameError::Converter(ffmpeg::Error::InputChanged))?;
    if src_stride < row_bytes || src_stride > c_int::MAX as usize {
        return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
    }
    let required = (height as usize)
        .checked_mul(src_stride)
        .ok_or(QueueFrameError::Converter(ffmpeg::Error::InputChanged))?;
    if rgba_data.len() < required {
        return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
    }
    Ok(())
}

impl ProResEncoder {
    pub fn builder(input_config: VideoInfo) -> ProResEncoderBuilder {
        ProResEncoderBuilder::new(input_config)
    }

    pub fn input_format() -> RawVideoFormat {
        RawVideoFormat::Rgba
    }

    fn ensure_transparent_row_templates(&mut self) -> Result<&[Vec<u8>; 4], ffmpeg::Error> {
        if self.transparent_row_templates.is_none() {
            self.transparent_row_templates =
                Some(build_transparent_row_templates(self.output_width)?);
        }
        Ok(self.transparent_row_templates.as_ref().unwrap())
    }

    fn take_writable_converted(&mut self) -> Option<PooledConvertedFrame> {
        let index = self.converted_frames.iter_mut().position(|pooled| unsafe {
            ffmpeg::ffi::av_frame_is_writable(pooled.frame.as_mut_ptr()) != 0
        })?;
        Some(self.converted_frames.swap_remove(index))
    }

    fn get_or_create_sub_converter(
        &mut self,
        width: u32,
        height: u32,
    ) -> Result<&mut ffmpeg::software::scaling::Context, ffmpeg::Error> {
        let key = (width, height);
        if let Some(index) = self.sub_converters.iter().position(|(k, _)| *k == key) {
            return Ok(&mut self.sub_converters[index].1);
        }
        let converter = build_sws_converter(
            format::Pixel::RGBA,
            width,
            height,
            format::Pixel::YUVA444P10LE,
            width,
            height,
        )?;
        if self.sub_converters.len() >= MAX_SUB_CONVERTERS {
            self.sub_converters.remove(0);
        }
        self.sub_converters.push((key, converter));
        Ok(&mut self.sub_converters.last_mut().unwrap().1)
    }

    fn ensure_empty_transparent_packet(&mut self) -> Result<(), QueueFrameError> {
        if self.empty_transparent_packet.is_some() {
            return Ok(());
        }
        let width = self.output_width;
        let height = self.output_height;
        let mut empty_frame = frame::Video::new(format::Pixel::YUVA444P10LE, width, height);
        {
            let templates = self
                .ensure_transparent_row_templates()
                .map_err(QueueFrameError::Converter)?;
            fill_yuva_rect(
                &mut empty_frame,
                templates,
                DirtyRect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                },
            );
        }
        empty_frame.set_pts(Some(0));

        // prores_ks profile 4444 with fixed q=1 is intra-only and stateless, so a
        // standalone single-frame encode produces the exact same packet payload as
        // sending an all-transparent frame through the main frame-threaded encoder.
        let (_, mut oneshot_encoder) = ProResEncoderBuilder::open_codec(
            self.input_config,
            width,
            height,
            Type::None,
            1,
            self.fixed_q1,
        )
        .map_err(|error| match error {
            ProResEncoderError::FFmpeg(e) => QueueFrameError::Encode(e),
            ProResEncoderError::CodecNotFound => {
                QueueFrameError::Encode(ffmpeg::Error::EncoderNotFound)
            }
            ProResEncoderError::InvalidOutputDimensions { .. } => {
                QueueFrameError::Encode(ffmpeg::Error::InvalidData)
            }
        })?;
        oneshot_encoder
            .send_frame(&empty_frame)
            .map_err(QueueFrameError::Encode)?;
        oneshot_encoder
            .send_eof()
            .map_err(QueueFrameError::Encode)?;
        let mut packet = Packet::empty();
        oneshot_encoder
            .receive_packet(&mut packet)
            .map_err(QueueFrameError::Encode)?;
        self.empty_transparent_packet = Some(packet);
        Ok(())
    }

    fn emit_cached_packet(
        base: &mut EncoderBase,
        encoder: &encoder::Video,
        cached: &Packet,
        encoder_pts: i64,
        output: &mut format::context::Output,
    ) -> Result<(), ffmpeg::Error> {
        let mut packet = clone_packet_ref(cached)?;
        packet.set_pts(Some(encoder_pts));
        packet.set_dts(Some(encoder_pts));
        packet.set_position(-1);
        base.submit_packet(packet, output, encoder)
    }

    fn drain_pending_outputs(
        &mut self,
        output: &mut format::context::Output,
    ) -> Result<(), ffmpeg::Error> {
        while let Some(&next) = self.pending_outputs.front() {
            match next {
                PendingOutput::Encoded => {
                    let Some(packet) = self.base.receive_packet_only(&mut self.encoder)? else {
                        break;
                    };
                    self.pending_outputs.pop_front();
                    self.last_encoded_packet = Some(clone_packet_ref(&packet)?);
                    self.base.submit_packet(packet, output, &self.encoder)?;
                }
                PendingOutput::RepeatLast { encoder_pts } => {
                    let Some(cached) = self.last_encoded_packet.as_ref() else {
                        return Err(ffmpeg::Error::Bug);
                    };
                    self.pending_outputs.pop_front();
                    Self::emit_cached_packet(
                        &mut self.base,
                        &self.encoder,
                        cached,
                        encoder_pts,
                        output,
                    )?;
                }
                PendingOutput::EmptyTransparent { encoder_pts } => {
                    let Some(cached) = self.empty_transparent_packet.as_ref() else {
                        return Err(ffmpeg::Error::Bug);
                    };
                    self.pending_outputs.pop_front();
                    Self::emit_cached_packet(
                        &mut self.base,
                        &self.encoder,
                        cached,
                        encoder_pts,
                        output,
                    )?;
                }
            }
        }
        Ok(())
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

        if self.converter.is_none() {
            self.base.update_pts(frame, timestamp, &mut self.encoder);
            self.base
                .send_frame_only(frame, &mut self.encoder)
                .map_err(QueueFrameError::Encode)?;
            self.pending_outputs.push_back(PendingOutput::Encoded);
            self.last_queued_kind = LastQueuedFrame::Encoded;
            return self
                .drain_pending_outputs(output)
                .map_err(QueueFrameError::Encode);
        }

        let mut pooled = self.take_writable_converted().unwrap_or_else(|| {
            let target = self.converter.as_ref().unwrap().output();
            PooledConvertedFrame {
                frame: frame::Video::new(target.format, target.width, target.height),
                dirty: DirtyState::FullFrame,
            }
        });
        self.converter
            .as_mut()
            .unwrap()
            .run(frame, &mut pooled.frame)
            .map_err(QueueFrameError::Converter)?;
        pooled.dirty = DirtyState::FullFrame;

        self.base.update_pts(frame, timestamp, &mut self.encoder);
        pooled.frame.set_pts(frame.pts());

        let send_result = self
            .base
            .send_frame_only(&pooled.frame, &mut self.encoder)
            .map_err(QueueFrameError::Encode);
        self.converted_frames.push(pooled);
        send_result?;

        self.pending_outputs.push_back(PendingOutput::Encoded);
        self.last_queued_kind = LastQueuedFrame::Encoded;
        self.drain_pending_outputs(output)
            .map_err(QueueFrameError::Encode)
    }

    pub fn queue_rgba_frame(
        &mut self,
        rgba_data: &[u8],
        src_stride: usize,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        if self.input_config.pixel_format != format::Pixel::RGBA || self.converter.is_none() {
            return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
        }
        validate_rgba_buffer(
            rgba_data,
            src_stride,
            self.input_config.width,
            self.input_config.height,
        )?;

        let mut pooled = self.take_writable_converted().unwrap_or_else(|| {
            let target = self.converter.as_ref().unwrap().output();
            PooledConvertedFrame {
                frame: frame::Video::new(target.format, target.width, target.height),
                dirty: DirtyState::FullFrame,
            }
        });

        let converter = self.converter.as_mut().unwrap();
        let src_slices: [*const u8; 4] =
            [rgba_data.as_ptr(), ptr::null(), ptr::null(), ptr::null()];
        let src_strides: [c_int; 4] = [src_stride as c_int, 0, 0, 0];
        unsafe {
            let raw_dst = pooled.frame.as_mut_ptr();
            ffmpeg::ffi::sws_scale(
                converter.as_mut_ptr(),
                src_slices.as_ptr(),
                src_strides.as_ptr(),
                0,
                self.input_config.height as c_int,
                (*raw_dst).data.as_ptr(),
                (*raw_dst).linesize.as_ptr(),
            );
        }
        pooled.dirty = DirtyState::FullFrame;

        let encoder_pts = self.base.advance_pts(timestamp, &self.encoder);
        pooled.frame.set_pts(Some(encoder_pts));

        let send_result = self
            .base
            .send_frame_only(&pooled.frame, &mut self.encoder)
            .map_err(QueueFrameError::Encode);
        self.converted_frames.push(pooled);
        send_result?;

        self.pending_outputs.push_back(PendingOutput::Encoded);
        self.last_queued_kind = LastQueuedFrame::Encoded;
        self.drain_pending_outputs(output)
            .map_err(QueueFrameError::Encode)
    }

    pub fn queue_rgba_dirty_rect(
        &mut self,
        rgba_data: &[u8],
        src_stride: usize,
        dirty_rect: DirtyRect,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        if self.input_config.pixel_format != format::Pixel::RGBA
            || self.input_config.width != self.output_width
            || self.input_config.height != self.output_height
            || self.converter.is_none()
        {
            return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
        }
        validate_rgba_buffer(rgba_data, src_stride, self.output_width, self.output_height)?;

        let Some(clamped) = clamp_dirty_rect(dirty_rect, self.output_width, self.output_height)
        else {
            return self.queue_empty_transparent_frame(timestamp, output);
        };

        let bucket = expand_dirty_rect_for_sws(clamped, self.output_width, self.output_height);
        let bucket_pixels = u64::from(bucket.width) * u64::from(bucket.height);
        let total_pixels = u64::from(self.output_width) * u64::from(self.output_height);
        if bucket_pixels * 2 >= total_pixels {
            return self.queue_rgba_frame(rgba_data, src_stride, timestamp, output);
        }

        self.ensure_transparent_row_templates()
            .map_err(QueueFrameError::Converter)?;

        let mut pooled = match self.take_writable_converted() {
            Some(pooled) => pooled,
            None => {
                let mut frame = frame::Video::new(
                    format::Pixel::YUVA444P10LE,
                    self.output_width,
                    self.output_height,
                );
                let templates = self.transparent_row_templates.as_ref().unwrap();
                fill_yuva_rect(
                    &mut frame,
                    templates,
                    DirtyRect {
                        x: 0,
                        y: 0,
                        width: self.output_width,
                        height: self.output_height,
                    },
                );
                PooledConvertedFrame {
                    frame,
                    dirty: DirtyState::CleanTransparent,
                }
            }
        };

        let templates = self.transparent_row_templates.as_ref().unwrap();
        match pooled.dirty {
            DirtyState::CleanTransparent => {}
            DirtyState::DirtyRect(prev_rect) => {
                fill_yuva_rect(&mut pooled.frame, templates, prev_rect);
            }
            DirtyState::FullFrame => {
                fill_yuva_rect(
                    &mut pooled.frame,
                    templates,
                    DirtyRect {
                        x: 0,
                        y: 0,
                        width: self.output_width,
                        height: self.output_height,
                    },
                );
            }
        }

        let sub_converter = self
            .get_or_create_sub_converter(bucket.width, bucket.height)
            .map_err(QueueFrameError::Converter)?;
        let bx = bucket.x as usize;
        let by = bucket.y as usize;
        unsafe {
            let src_ptr = rgba_data.as_ptr().add(by * src_stride + bx * 4);
            let src_slices: [*const u8; 4] = [src_ptr, ptr::null(), ptr::null(), ptr::null()];
            let src_strides: [c_int; 4] = [src_stride as c_int, 0, 0, 0];

            let raw_dst = pooled.frame.as_mut_ptr();
            let dst_strides: [c_int; 4] = [
                (*raw_dst).linesize[0],
                (*raw_dst).linesize[1],
                (*raw_dst).linesize[2],
                (*raw_dst).linesize[3],
            ];
            let dst_slices: [*mut u8; 4] = [
                (*raw_dst).data[0].add(by * dst_strides[0] as usize + bx * 2),
                (*raw_dst).data[1].add(by * dst_strides[1] as usize + bx * 2),
                (*raw_dst).data[2].add(by * dst_strides[2] as usize + bx * 2),
                (*raw_dst).data[3].add(by * dst_strides[3] as usize + bx * 2),
            ];

            ffmpeg::ffi::sws_scale(
                sub_converter.as_mut_ptr(),
                src_slices.as_ptr(),
                src_strides.as_ptr(),
                0,
                bucket.height as c_int,
                dst_slices.as_ptr(),
                dst_strides.as_ptr(),
            );
        }
        pooled.dirty = DirtyState::DirtyRect(bucket);

        let encoder_pts = self.base.advance_pts(timestamp, &self.encoder);
        pooled.frame.set_pts(Some(encoder_pts));

        let send_result = self
            .base
            .send_frame_only(&pooled.frame, &mut self.encoder)
            .map_err(QueueFrameError::Encode);
        self.converted_frames.push(pooled);
        send_result?;

        self.pending_outputs.push_back(PendingOutput::Encoded);
        self.last_queued_kind = LastQueuedFrame::Encoded;
        self.drain_pending_outputs(output)
            .map_err(QueueFrameError::Encode)
    }

    pub fn queue_frame_dirty_rect(
        &mut self,
        frame: &mut frame::Video,
        dirty_rect: DirtyRect,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        if frame.format() != self.input_config.pixel_format
            || frame.width() != self.input_config.width
            || frame.height() != self.input_config.height
        {
            return Err(QueueFrameError::Converter(ffmpeg::Error::InputChanged));
        }
        self.queue_rgba_dirty_rect(
            frame.data(0),
            frame.stride(0),
            dirty_rect,
            timestamp,
            output,
        )
    }

    pub fn queue_repeated_frame(
        &mut self,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        match self.last_queued_kind {
            LastQueuedFrame::None => Err(QueueFrameError::NoPreviousFrame),
            LastQueuedFrame::Encoded => {
                let encoder_pts = self.base.advance_pts(timestamp, &self.encoder);
                self.pending_outputs
                    .push_back(PendingOutput::RepeatLast { encoder_pts });
                self.drain_pending_outputs(output)
                    .map_err(QueueFrameError::Encode)
            }
            LastQueuedFrame::EmptyTransparent => {
                let encoder_pts = self.base.advance_pts(timestamp, &self.encoder);
                self.pending_outputs
                    .push_back(PendingOutput::EmptyTransparent { encoder_pts });
                self.drain_pending_outputs(output)
                    .map_err(QueueFrameError::Encode)
            }
        }
    }

    pub fn queue_empty_transparent_frame(
        &mut self,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        self.ensure_empty_transparent_packet()?;
        let encoder_pts = self.base.advance_pts(timestamp, &self.encoder);
        self.last_queued_kind = LastQueuedFrame::EmptyTransparent;
        self.pending_outputs
            .push_back(PendingOutput::EmptyTransparent { encoder_pts });
        self.drain_pending_outputs(output)
            .map_err(QueueFrameError::Encode)
    }

    pub fn flush(&mut self, output: &mut format::context::Output) -> Result<(), ffmpeg::Error> {
        self.encoder.send_eof()?;
        self.drain_pending_outputs(output)?;
        while let Some(packet) = self.base.receive_packet_only(&mut self.encoder)? {
            self.base.submit_packet(packet, output, &self.encoder)?;
        }
        self.base.flush_held_packet(output)?;
        Ok(())
    }
}

unsafe impl Send for ProResEncoder {}

#[cfg(test)]
mod frame_thread_tests {
    use std::time::Duration;

    use cap_media_info::{RawVideoFormat, VideoInfo};
    use ffmpeg::{format, frame};

    use super::{ProResEncoder, QueueFrameError, frame_thread_count};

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

    #[derive(Debug, PartialEq, Eq)]
    struct VideoPacketSnapshot {
        pts: Option<i64>,
        dts: Option<i64>,
        duration: i64,
        data: Vec<u8>,
    }

    fn read_video_packets(path: &std::path::Path) -> Vec<VideoPacketSnapshot> {
        let mut input = format::input(path).unwrap();
        let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
        let stream_index = stream.index();
        let mut out = Vec::new();
        for (s, pkt) in input.packets() {
            if s.index() == stream_index {
                out.push(VideoPacketSnapshot {
                    pts: pkt.pts(),
                    dts: pkt.dts(),
                    duration: pkt.duration(),
                    data: pkt.data().unwrap_or(&[]).to_vec(),
                });
            }
        }
        out
    }

    fn make_pattern_rgba(width: u32, height: u32, seed: u64) -> frame::Video {
        let mut frame = frame::Video::new(format::Pixel::RGBA, width, height);
        let stride = frame.stride(0);
        let mut rng = seed ^ 0x9E37_79B9_7F4A_7C15;
        for y in 0..height as usize {
            let row = &mut frame.data_mut(0)[y * stride..y * stride + width as usize * 4];
            for x in 0..width as usize {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                row[x * 4] = (rng & 0xFF) as u8;
                row[x * 4 + 1] = ((rng >> 8) & 0xFF) as u8;
                row[x * 4 + 2] = ((rng >> 16) & 0xFF) as u8;
                row[x * 4 + 3] = ((rng >> 24) & 0xFF) as u8;
            }
        }
        frame
    }

    #[test]
    fn prores_q1_is_stateless_and_byte_identical_across_frames() {
        ffmpeg::init().unwrap();
        let width = 320u32;
        let height = 240u32;
        let frame_a = make_pattern_rgba(width, height, 1);
        let frame_b = make_pattern_rgba(width, height, 2);
        let frame_c = make_pattern_rgba(width, height, 3);
        let frame_d = make_pattern_rgba(width, height, 4);
        let mut empty = frame::Video::new(format::Pixel::RGBA, width, height);
        empty.data_mut(0).fill(0);

        let sequence = [
            &frame_a, &frame_b, &frame_c, &frame_a, &frame_d, &empty, &frame_b, &frame_a, &empty,
        ];

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stateless.mov");
        let mut output = format::output(&path).unwrap();
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 60);
        let mut encoder = ProResEncoder::builder(info).build(&mut output).unwrap();
        output.write_header().unwrap();

        let mut scratch = frame::Video::new(format::Pixel::RGBA, width, height);
        for (idx, src) in sequence.iter().enumerate() {
            scratch.data_mut(0).copy_from_slice(src.data(0));
            encoder
                .queue_frame(
                    &mut scratch,
                    Duration::from_secs_f64(idx as f64 / 60.0),
                    &mut output,
                )
                .unwrap();
        }
        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();

        let packets = read_video_packets(&path);
        assert_eq!(packets.len(), sequence.len());
        assert_eq!(packets[0].data, packets[3].data);
        assert_eq!(packets[0].data, packets[7].data);
        assert_eq!(packets[1].data, packets[6].data);
        assert_eq!(packets[5].data, packets[8].data);
        assert_ne!(packets[0].data, packets[1].data);
        assert_ne!(packets[0].data, packets[5].data);
    }

    #[test]
    fn swscale_transparent_yuva_values_and_dirty_rect_bit_exact_with_canary() {
        ffmpeg::init().unwrap();
        let samples = super::probe_transparent_yuva_samples().unwrap();
        assert_eq!(samples, [64, 512, 512, 0]);

        let width = 640u32;
        let height = 360u32;
        let full_rgba = make_pattern_rgba(width, height, 0xCAFE_BABE);
        let mut full_sws = super::build_sws_converter(
            format::Pixel::RGBA,
            width,
            height,
            format::Pixel::YUVA444P10LE,
            width,
            height,
        )
        .unwrap();
        let mut expected = frame::Video::new(format::Pixel::YUVA444P10LE, width, height);
        full_sws.run(&full_rgba, &mut expected).unwrap();

        let test_rects = [
            super::DirtyRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            super::DirtyRect {
                x: 1,
                y: 3,
                width: 17,
                height: 19,
            },
            super::DirtyRect {
                x: 15,
                y: 17,
                width: 93,
                height: 77,
            },
            super::DirtyRect {
                x: 590,
                y: 310,
                width: 50,
                height: 50,
            },
            super::DirtyRect {
                x: 200,
                y: 100,
                width: 128,
                height: 128,
            },
            super::DirtyRect {
                x: 639,
                y: 359,
                width: 1,
                height: 1,
            },
        ];

        let canary: u16 = 0xBEEF;
        let canary_bytes = canary.to_le_bytes();

        for rect in test_rects {
            let bucket = super::expand_dirty_rect_for_sws(rect, width, height);
            assert!(bucket.x <= rect.x);
            assert!(bucket.y <= rect.y);
            assert!(bucket.x + bucket.width >= rect.x + rect.width);
            assert!(bucket.y + bucket.height >= rect.y + rect.height);
            assert!(bucket.x + bucket.width <= width);
            assert!(bucket.y + bucket.height <= height);

            let mut actual = frame::Video::new(format::Pixel::YUVA444P10LE, width, height);
            for plane in 0..4 {
                for chunk in actual.data_mut(plane).chunks_exact_mut(2) {
                    chunk.copy_from_slice(&canary_bytes);
                }
            }

            let mut sub_sws = super::build_sws_converter(
                format::Pixel::RGBA,
                bucket.width,
                bucket.height,
                format::Pixel::YUVA444P10LE,
                bucket.width,
                bucket.height,
            )
            .unwrap();
            let bx = bucket.x as usize;
            let by = bucket.y as usize;
            let src_stride = full_rgba.stride(0);
            unsafe {
                let src_ptr = full_rgba.data(0).as_ptr().add(by * src_stride + bx * 4);
                let src_slices = [
                    src_ptr,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                ];
                let src_strides = [src_stride as std::ffi::c_int, 0, 0, 0];
                let raw_dst = actual.as_mut_ptr();
                let dst_strides = [
                    (*raw_dst).linesize[0],
                    (*raw_dst).linesize[1],
                    (*raw_dst).linesize[2],
                    (*raw_dst).linesize[3],
                ];
                let dst_slices = [
                    (*raw_dst).data[0].add(by * dst_strides[0] as usize + bx * 2),
                    (*raw_dst).data[1].add(by * dst_strides[1] as usize + bx * 2),
                    (*raw_dst).data[2].add(by * dst_strides[2] as usize + bx * 2),
                    (*raw_dst).data[3].add(by * dst_strides[3] as usize + bx * 2),
                ];
                ffmpeg::ffi::sws_scale(
                    sub_sws.as_mut_ptr(),
                    src_slices.as_ptr(),
                    src_strides.as_ptr(),
                    0,
                    bucket.height as std::ffi::c_int,
                    dst_slices.as_ptr(),
                    dst_strides.as_ptr(),
                );
            }

            for plane in 0..4 {
                let exp_stride = expected.stride(plane);
                let act_stride = actual.stride(plane);
                let exp_data = expected.data(plane);
                let act_data = actual.data(plane);
                for y in 0..height as usize {
                    for x in 0..width as usize {
                        let act_px = &act_data[y * act_stride + x * 2..y * act_stride + x * 2 + 2];
                        let inside = x >= bx
                            && x < bx + bucket.width as usize
                            && y >= by
                            && y < by + bucket.height as usize;
                        if inside {
                            let exp_px =
                                &exp_data[y * exp_stride + x * 2..y * exp_stride + x * 2 + 2];
                            assert_eq!(
                                act_px, exp_px,
                                "mismatch inside bucket {bucket:?} plane {plane} at ({x}, {y})"
                            );
                        } else {
                            assert_eq!(
                                act_px, &canary_bytes,
                                "sws_scale clobbered pixel outside bucket {bucket:?} plane {plane} at ({x}, {y})"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn repeated_and_empty_packets_match_full_reencode_bit_exact_and_timestamps() {
        ffmpeg::init().unwrap();
        let width = 320u32;
        let height = 240u32;

        let mut empty = frame::Video::new(format::Pixel::RGBA, width, height);
        empty.data_mut(0).fill(0);
        let frame_a = make_pattern_rgba(width, height, 11);
        let frame_b = make_pattern_rgba(width, height, 22);
        let frame_c = make_pattern_rgba(width, height, 33);

        #[derive(Clone, Copy)]
        enum Step {
            Empty,
            A,
            B,
            C,
            Repeat,
        }
        let steps = [
            Step::Empty,
            Step::Empty,
            Step::Repeat,
            Step::A,
            Step::Repeat,
            Step::Repeat,
            Step::B,
            Step::Repeat,
            Step::Empty,
            Step::Repeat,
            Step::C,
            Step::A,
            Step::Repeat,
            Step::Repeat,
            Step::Repeat,
            Step::B,
            Step::C,
            Step::Empty,
            Step::A,
            Step::B,
            Step::Repeat,
            Step::Repeat,
            Step::Repeat,
        ];

        for fps in [30u32, 60u32] {
            let dir = tempfile::tempdir().unwrap();
            let ref_path = dir.path().join(format!("ref_{fps}.mov"));
            let opt_path = dir.path().join(format!("opt_{fps}.mov"));
            let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, fps);

            let mut ref_out = format::output(&ref_path).unwrap();
            let mut ref_enc = ProResEncoder::builder(info).build(&mut ref_out).unwrap();
            ref_out.write_header().unwrap();

            let mut opt_out = format::output(&opt_path).unwrap();
            let mut opt_enc = ProResEncoder::builder(info).build(&mut opt_out).unwrap();
            opt_out.write_header().unwrap();

            let mut scratch = frame::Video::new(format::Pixel::RGBA, width, height);
            let mut last_ref: &frame::Video = &empty;
            for (idx, step) in steps.iter().enumerate() {
                let ts = Duration::from_secs_f64(idx as f64 / fps as f64);
                let src = match step {
                    Step::Empty => &empty,
                    Step::A => &frame_a,
                    Step::B => &frame_b,
                    Step::C => &frame_c,
                    Step::Repeat => last_ref,
                };
                last_ref = src;
                scratch.data_mut(0).copy_from_slice(src.data(0));
                ref_enc.queue_frame(&mut scratch, ts, &mut ref_out).unwrap();

                match step {
                    Step::Empty => opt_enc
                        .queue_empty_transparent_frame(ts, &mut opt_out)
                        .unwrap(),
                    Step::Repeat => opt_enc.queue_repeated_frame(ts, &mut opt_out).unwrap(),
                    Step::A | Step::B | Step::C => {
                        opt_enc.queue_frame(&mut scratch, ts, &mut opt_out).unwrap();
                    }
                }
            }

            ref_enc.flush(&mut ref_out).unwrap();
            ref_out.write_trailer().unwrap();
            opt_enc.flush(&mut opt_out).unwrap();
            opt_out.write_trailer().unwrap();

            let ref_packets = read_video_packets(&ref_path);
            let opt_packets = read_video_packets(&opt_path);
            assert_eq!(ref_packets.len(), steps.len());
            assert_eq!(opt_packets.len(), steps.len());
            for (idx, (r, o)) in ref_packets.iter().zip(&opt_packets).enumerate() {
                assert_eq!(r.pts, o.pts, "fps={fps} frame {idx} pts mismatch");
                assert_eq!(r.dts, o.dts, "fps={fps} frame {idx} dts mismatch");
                assert_eq!(
                    r.duration, o.duration,
                    "fps={fps} frame {idx} duration mismatch"
                );
                assert_eq!(
                    r.data, o.data,
                    "fps={fps} frame {idx} packet payload mismatch"
                );
            }

            let ref_decoded = decode_prores_active_planes(&ref_path);
            let opt_decoded = decode_prores_active_planes(&opt_path);
            assert_eq!(ref_decoded, opt_decoded);
        }
    }

    #[test]
    fn all_empty_transparent_export_matches_full_encode() {
        ffmpeg::init().unwrap();
        let width = 320u32;
        let height = 240u32;
        let dir = tempfile::tempdir().unwrap();
        let ref_path = dir.path().join("all_empty_ref.mov");
        let opt_path = dir.path().join("all_empty_opt.mov");
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 60);

        let mut empty = frame::Video::new(format::Pixel::RGBA, width, height);
        empty.data_mut(0).fill(0);

        let mut ref_out = format::output(&ref_path).unwrap();
        let mut ref_enc = ProResEncoder::builder(info).build(&mut ref_out).unwrap();
        ref_out.write_header().unwrap();

        let mut opt_out = format::output(&opt_path).unwrap();
        let mut opt_enc = ProResEncoder::builder(info).build(&mut opt_out).unwrap();
        opt_out.write_header().unwrap();

        for idx in 0..17 {
            let ts = Duration::from_secs_f64(idx as f64 / 60.0);
            ref_enc.queue_frame(&mut empty, ts, &mut ref_out).unwrap();
            opt_enc
                .queue_empty_transparent_frame(ts, &mut opt_out)
                .unwrap();
        }
        ref_enc.flush(&mut ref_out).unwrap();
        ref_out.write_trailer().unwrap();
        opt_enc.flush(&mut opt_out).unwrap();
        opt_out.write_trailer().unwrap();

        assert_eq!(read_video_packets(&ref_path), read_video_packets(&opt_path));
        assert_eq!(
            decode_prores_active_planes(&ref_path),
            decode_prores_active_planes(&opt_path)
        );
    }

    #[test]
    fn dirty_rect_encode_matches_full_encode_bit_exact_across_pool_reuse() {
        ffmpeg::init().unwrap();
        let width = 640u32;
        let height = 360u32;
        let dir = tempfile::tempdir().unwrap();
        let ref_path = dir.path().join("dirty_ref.mov");
        let opt_path = dir.path().join("dirty_opt.mov");
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 60);

        let mut ref_out = format::output(&ref_path).unwrap();
        let mut ref_enc = ProResEncoder::builder(info).build(&mut ref_out).unwrap();
        ref_out.write_header().unwrap();

        let mut opt_out = format::output(&opt_path).unwrap();
        let mut opt_enc = ProResEncoder::builder(info).build(&mut opt_out).unwrap();
        opt_out.write_header().unwrap();

        let mut rgba = frame::Video::new(format::Pixel::RGBA, width, height);
        let stride = rgba.stride(0);
        for idx in 0..25u32 {
            rgba.data_mut(0).fill(0);
            let rect = super::DirtyRect {
                x: (idx * 27) % (width - 40),
                y: (idx * 17) % (height - 40),
                width: 30 + (idx % 5) * 19,
                height: 25 + (idx % 4) * 23,
            };
            let clamped_w = rect.width.min(width - rect.x);
            let clamped_h = rect.height.min(height - rect.y);
            for y in rect.y..(rect.y + clamped_h) {
                let row = &mut rgba.data_mut(0)[y as usize * stride..];
                for x in rect.x..(rect.x + clamped_w) {
                    let i = x as usize * 4;
                    row[i] = ((x * 3 + idx * 11) & 0xFF) as u8;
                    row[i + 1] = ((y * 5 + idx * 7) & 0xFF) as u8;
                    row[i + 2] = (((x + y) * 2 + idx * 13) & 0xFF) as u8;
                    row[i + 3] = (((x ^ y) + idx * 19) & 0xFF) as u8;
                }
            }
            let ts = Duration::from_secs_f64(idx as f64 / 60.0);
            ref_enc.queue_frame(&mut rgba, ts, &mut ref_out).unwrap();
            opt_enc
                .queue_frame_dirty_rect(&mut rgba, rect, ts, &mut opt_out)
                .unwrap();
        }
        ref_enc.flush(&mut ref_out).unwrap();
        ref_out.write_trailer().unwrap();
        opt_enc.flush(&mut opt_out).unwrap();
        opt_out.write_trailer().unwrap();

        assert_eq!(read_video_packets(&ref_path), read_video_packets(&opt_path));
        assert_eq!(
            decode_prores_active_planes(&ref_path),
            decode_prores_active_planes(&opt_path)
        );
    }

    #[test]
    fn repeated_frame_without_previous_returns_error_and_preserves_pts() {
        ffmpeg::init().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no_prev.mov");
        let mut output = format::output(&path).unwrap();
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, 64, 64, 60);
        let mut encoder = ProResEncoder::builder(info).build(&mut output).unwrap();
        output.write_header().unwrap();

        assert!(matches!(
            encoder.queue_repeated_frame(Duration::ZERO, &mut output),
            Err(QueueFrameError::NoPreviousFrame)
        ));

        let mut valid = make_pattern_rgba(64, 64, 99);
        encoder
            .queue_frame(&mut valid, Duration::from_secs(2), &mut output)
            .unwrap();
        encoder
            .queue_repeated_frame(Duration::from_secs_f64(2.0 + 1.0 / 60.0), &mut output)
            .unwrap();
        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();

        let packets = read_video_packets(&path);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].pts, Some(0));
        assert_eq!(packets[0].data, packets[1].data);
    }

    #[test]
    fn dirty_rect_non_multiple_of_16_dimensions_and_non_monotonic_timestamps_match_full() {
        ffmpeg::init().unwrap();
        let width = 301u32;
        let height = 173u32;
        let dir = tempfile::tempdir().unwrap();
        let ref_path = dir.path().join("odd_ref.mov");
        let opt_path = dir.path().join("odd_opt.mov");
        let info = VideoInfo::from_raw(RawVideoFormat::Rgba, width, height, 60);

        let mut ref_out = format::output(&ref_path).unwrap();
        let mut ref_enc = ProResEncoder::builder(info).build(&mut ref_out).unwrap();
        ref_out.write_header().unwrap();

        let mut opt_out = format::output(&opt_path).unwrap();
        let mut opt_enc = ProResEncoder::builder(info).build(&mut opt_out).unwrap();
        opt_out.write_header().unwrap();

        let timestamps = [
            Duration::from_secs_f64(0.0),
            Duration::from_secs_f64(1.0 / 60.0),
            Duration::from_secs_f64(1.0 / 60.0),
            Duration::from_secs_f64(0.5 / 60.0),
            Duration::from_secs_f64(3.0 / 60.0),
            Duration::from_secs_f64(4.0 / 60.0),
            Duration::from_secs_f64(6.0 / 60.0),
        ];

        let mut rgba = frame::Video::new(format::Pixel::RGBA, width, height);
        let stride = rgba.stride(0);
        let rects = [
            super::DirtyRect {
                x: 0,
                y: 0,
                width: 23,
                height: 19,
            },
            super::DirtyRect {
                x: 250,
                y: 120,
                width: 51,
                height: 53,
            },
            super::DirtyRect {
                x: 250,
                y: 120,
                width: 51,
                height: 53,
            },
            super::DirtyRect {
                x: 111,
                y: 77,
                width: 45,
                height: 31,
            },
            super::DirtyRect {
                x: 300,
                y: 172,
                width: 1,
                height: 1,
            },
            super::DirtyRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            super::DirtyRect {
                x: 230,
                y: 90,
                width: 65,
                height: 40,
            },
        ];

        for (idx, (&ts, &rect)) in timestamps.iter().zip(&rects).enumerate() {
            if idx != 2 {
                rgba.data_mut(0).fill(0);
                for y in rect.y..(rect.y + rect.height).min(height) {
                    let row = &mut rgba.data_mut(0)[y as usize * stride..];
                    for x in rect.x..(rect.x + rect.width).min(width) {
                        let i = x as usize * 4;
                        row[i] = ((x + idx as u32 * 29) & 0xFF) as u8;
                        row[i + 1] = ((y + idx as u32 * 41) & 0xFF) as u8;
                        row[i + 2] = (((x * 3 + y) + idx as u32 * 17) & 0xFF) as u8;
                        row[i + 3] = 200;
                    }
                }
            }
            ref_enc.queue_frame(&mut rgba, ts, &mut ref_out).unwrap();
            if idx == 2 {
                opt_enc.queue_repeated_frame(ts, &mut opt_out).unwrap();
            } else {
                opt_enc
                    .queue_frame_dirty_rect(&mut rgba, rect, ts, &mut opt_out)
                    .unwrap();
            }
        }
        ref_enc.flush(&mut ref_out).unwrap();
        ref_out.write_trailer().unwrap();
        opt_enc.flush(&mut opt_out).unwrap();
        opt_out.write_trailer().unwrap();

        assert_eq!(read_video_packets(&ref_path), read_video_packets(&opt_path));
        assert_eq!(
            decode_prores_active_planes(&ref_path),
            decode_prores_active_planes(&opt_path)
        );
    }
}
