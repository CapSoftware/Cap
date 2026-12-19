use std::{thread, time::Duration};

use cap_media_info::{Pixel, VideoInfo, ensure_even};
use ffmpeg::{
    Dictionary,
    codec::{codec::Codec, context, encoder},
    color,
    format::{self},
    frame,
    threading::Config,
};
use tracing::{debug, error, info, trace, warn};

use crate::base::{EncoderBase, PacketSink};
use crate::video::HwUpload;
#[cfg(target_os = "windows")]
use crate::video::d3d11_hw::D3D11HwFrames;
use crate::video::h264_packet::H264PacketEncoder;
use crate::video::hardware_crash::{self, HardwareEncoderSession};
use crate::video::isolated_self_test;
#[cfg(windows)]
use crate::video::retired_encoder;
#[cfg(target_os = "macos")]
use crate::video::videotoolbox_hw::VideoToolboxHwFrames;
use std::sync::Arc;

fn is_420(format: ffmpeg::format::Pixel) -> bool {
    format
        .descriptor()
        .map(|desc| desc.log2_chroma_w() == 1 && desc.log2_chroma_h() == 1)
        .unwrap_or(false)
}

#[derive(Clone)]
pub struct H264EncoderBuilder {
    bpp: f32,
    input_config: VideoInfo,
    preset: H264Preset,
    output_size: Option<(u32, u32)>,
    external_conversion: bool,
    encoder_priority_override: Option<&'static [&'static str]>,
    is_export: bool,
    crf: Option<u8>,
    software_tuning: Option<SoftwareEncoderTuning>,
    #[cfg(target_os = "macos")]
    video_encoder: VideoEncoderChoice,
    #[cfg(test)]
    fail_software_open: bool,
}

/// libx264 settings for an export split across several encoders running at
/// once: each gets a share of the CPU threads, and `capped_crf` switches rate
/// control to constant quality with the export bitrate as its ceiling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoftwareEncoderTuning {
    pub threads: usize,
    pub capped_crf: Option<u8>,
}

impl SoftwareEncoderTuning {
    fn apply(&self, codec: &Codec, options: &mut Dictionary<'static>, max_bitrate: usize) {
        if codec.name() != "libx264" {
            return;
        }
        options.set("threads", &self.threads.max(1).to_string());
        if let Some(crf) = self.capped_crf {
            options.set("crf", &crf.to_string());
            options.set("maxrate", &max_bitrate.to_string());
            options.set("bufsize", &max_bitrate.saturating_mul(2).to_string());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum H264Preset {
    Slow,
    Medium,
    Ultrafast,
    HighThroughput,
}

/// `Hardware` only changes [`H264EncoderBuilder::build_videotoolbox_hw_input`]
/// on macOS: past the estimated hardware ceiling it opens VideoToolbox without
/// the realtime flag or a peak bitrate instead of refusing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoEncoderChoice {
    #[default]
    Automatic,
    Hardware,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoToolboxHwInputSession {
    Realtime,
    NonRealtime,
}

/// Frames a hardware encoder still held when it failed while handing over
/// to the software encoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareTailLoss {
    pub error: ffmpeg::Error,
    pub frames: u64,
}

#[derive(thiserror::Error, Debug)]
pub enum H264EncoderError {
    #[error("{0:?}")]
    FFmpeg(#[from] ffmpeg::Error),
    #[error("Codec not found")]
    CodecNotFound,
    #[error("Failed to configure RGB conversion for BT.709 limited-range video: {0}")]
    ColorConversion(ffmpeg::Error),
    #[error("Pixel format {0:?} not supported")]
    PixFmtNotSupported(Pixel),
    #[error("Invalid output dimensions {width}x{height}; expected non-zero even width and height")]
    InvalidOutputDimensions { width: u32, height: u32 },
    #[error("Hardware encoder self-test failed: {0}")]
    SelfTest(String),
    #[error("VideoToolbox hardware input unavailable: {0}")]
    VideoToolboxHwInput(String),
    #[error("D3D11 hardware input unavailable: {0}")]
    D3D11HwInput(String),
    #[error("VA-API: {0}")]
    Vaapi(String),
}

fn is_hardware_h264(codec_name: &str) -> bool {
    matches!(
        codec_name,
        "h264_videotoolbox" | "h264_nvenc" | "h264_qsv" | "h264_amf" | "h264_mf" | "h264_vaapi"
    )
}

impl H264EncoderBuilder {
    pub const QUALITY_BPP: f32 = 0.3;
    pub const ULTRA_BPP: f32 = 1.0;
    pub const INSTANT_MODE_BPP: f32 = 0.15;

    pub fn bitrate_for(width: u32, height: u32, frame_rate: f32, bpp: f32) -> usize {
        get_bitrate(ensure_even(width), ensure_even(height), frame_rate, bpp)
    }

    pub fn bpp_for_video_bitrate(
        bpp: f32,
        video_bitrate: Option<u32>,
        input_config: &VideoInfo,
        output_size: Option<(u32, u32)>,
    ) -> f32 {
        let Some(video_bitrate) = video_bitrate else {
            return bpp;
        };
        let (width, height) = output_size.unwrap_or((input_config.width, input_config.height));
        let (width, height) = (ensure_even(width), ensure_even(height));
        let frame_rate = input_config.frame_rate.0 as f32 / input_config.frame_rate.1 as f32;
        let pixels_per_second = rate_pixels_per_second(width, height, frame_rate);
        if !pixels_per_second.is_finite() || pixels_per_second <= 0.0 {
            return bpp;
        }
        let target = (video_bitrate as usize).min(MAX_BITRATE);
        let mut resolved = (target as f64 / pixels_per_second) as f32;
        for _ in 0..64 {
            if get_bitrate(width, height, frame_rate, resolved) >= target {
                break;
            }
            resolved = resolved.next_up();
        }
        resolved
    }

    pub fn new(input_config: VideoInfo) -> Self {
        Self {
            input_config,
            bpp: Self::QUALITY_BPP,
            preset: H264Preset::Ultrafast,
            output_size: None,
            external_conversion: false,
            encoder_priority_override: None,
            is_export: false,
            crf: None,
            software_tuning: None,
            #[cfg(target_os = "macos")]
            video_encoder: VideoEncoderChoice::Automatic,
            #[cfg(test)]
            fail_software_open: false,
        }
    }

    #[cfg(target_os = "macos")]
    pub fn with_video_encoder(mut self, video_encoder: VideoEncoderChoice) -> Self {
        self.video_encoder = video_encoder;
        self
    }

    #[cfg(not(target_os = "macos"))]
    pub fn with_video_encoder(self, _video_encoder: VideoEncoderChoice) -> Self {
        self
    }

    pub fn with_software_tuning(mut self, tuning: SoftwareEncoderTuning) -> Self {
        self.software_tuning = Some(tuning);
        self
    }

    pub fn with_preset(mut self, preset: H264Preset) -> Self {
        self.preset = preset;
        self
    }

    pub fn with_bpp(mut self, bpp: f32) -> Self {
        self.bpp = bpp;
        self
    }

    pub fn with_output_size(mut self, width: u32, height: u32) -> Result<Self, H264EncoderError> {
        if width == 0 || height == 0 {
            return Err(H264EncoderError::InvalidOutputDimensions { width, height });
        }

        self.output_size = Some((width, height));
        Ok(self)
    }

    pub fn with_external_conversion(mut self) -> Self {
        self.external_conversion = true;
        self
    }

    pub fn with_export_priority(mut self) -> Self {
        if let Some(priority) = export_encoder_priority_override(&self.input_config, self.preset) {
            self.encoder_priority_override = Some(priority);
        }
        self
    }

    pub fn with_export_settings(mut self) -> Self {
        self.is_export = true;
        self
    }

    pub fn with_crf(mut self, crf: u8) -> Self {
        self.crf = Some(crf);
        self
    }

    pub fn with_encoder_priority_override(mut self, codecs: &'static [&'static str]) -> Self {
        self.encoder_priority_override = Some(codecs);
        self
    }

    pub fn build(
        self,
        output: &mut format::context::Output,
    ) -> Result<H264Encoder, H264EncoderError> {
        let input_config = self.input_config;
        let (raw_width, raw_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));

        let output_width = ensure_even(raw_width);
        let output_height = ensure_even(raw_height);

        if raw_width != output_width || raw_height != output_height {
            warn!(
                raw_width,
                raw_height,
                output_width,
                output_height,
                "Auto-adjusted odd dimensions to even for H264 encoding"
            );
        }

        let candidates = get_codec_and_options(
            &input_config,
            self.preset,
            self.encoder_priority_override,
            self.is_export,
            self.crf,
        );
        if candidates.is_empty() {
            return Err(H264EncoderError::CodecNotFound);
        }

        let mut last_error = None;

        for (codec, mut encoder_options) in candidates {
            let codec_name = codec.name().to_string();
            if let Some(tuning) = &self.software_tuning {
                tuning.apply(
                    &codec,
                    &mut encoder_options,
                    get_bitrate(
                        output_width,
                        output_height,
                        input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32,
                        self.bpp,
                    ),
                );
            }

            if let Some(reason) = unsupported_frame_size(&codec_name, output_width, output_height) {
                info!(
                    encoder = %codec_name,
                    %reason,
                    "Skipping hardware H264 encoder that cannot take this frame size"
                );
                last_error = Some(H264EncoderError::SelfTest(reason));
                continue;
            }

            let hardware_session =
                is_hardware_h264(&codec_name).then(|| HardwareEncoderSession::begin(&codec_name));
            if hardware_session.is_some()
                && let Err(reason) = cached_hardware_self_test(
                    codec,
                    &encoder_options,
                    &input_config,
                    output_width,
                    output_height,
                    self.bpp,
                    self.crf,
                )
            {
                warn!(
                    encoder = %codec_name,
                    %reason,
                    "Hardware H264 encoder failed pre-flight self-test, trying next candidate"
                );
                last_error = Some(H264EncoderError::SelfTest(reason));
                continue;
            }

            match Self::build_with_codec(
                codec,
                encoder_options,
                &input_config,
                output,
                output_width,
                output_height,
                self.bpp,
                self.external_conversion,
                self.crf,
            ) {
                Ok(mut encoder) => {
                    let is_hardware = is_hardware_h264(&codec_name);
                    encoder.software_fallback = Some(Box::new(self.clone()));
                    encoder.hardware_session = hardware_session;
                    let fps =
                        input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32;
                    if is_hardware {
                        info!(
                            encoder = %codec_name,
                            width = input_config.width,
                            height = input_config.height,
                            fps = fps,
                            "Selected hardware H264 encoder"
                        );
                    } else {
                        let is_high_throughput =
                            requires_software_encoder(&input_config, self.preset, self.is_export);
                        if is_high_throughput {
                            warn!(
                                encoder = %codec_name,
                                width = input_config.width,
                                height = input_config.height,
                                fps = fps,
                                preset = ?self.preset,
                                "Using SOFTWARE encoder for high throughput (hardware cannot keep up at this resolution/fps)"
                            );
                        } else {
                            warn!(
                                encoder = %codec_name,
                                width = input_config.width,
                                height = input_config.height,
                                fps = fps,
                                "Using SOFTWARE H264 encoder (high CPU usage expected)"
                            );
                        }
                    }
                    return Ok(encoder);
                }
                Err(err) => {
                    debug!("Encoder {} init failed: {:?}", codec_name, err);
                    last_error = Some(err);
                }
            }
        }

        Err(last_error.unwrap_or(H264EncoderError::CodecNotFound))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_with_codec(
        codec: Codec,
        encoder_options: Dictionary<'static>,
        input_config: &VideoInfo,
        output: &mut format::context::Output,
        output_width: u32,
        output_height: u32,
        bpp: f32,
        external_conversion: bool,
        crf: Option<u8>,
    ) -> Result<H264Encoder, H264EncoderError> {
        let OpenedVideoEncoder {
            encoder,
            converter,
            converted_frame_pool,
            output_format,
            output_width,
            output_height,
            input_format,
            input_width,
            input_height,
            hw_upload,
        } = open_video_encoder(
            codec,
            encoder_options,
            input_config,
            output_width,
            output_height,
            bpp,
            external_conversion,
            crf,
        )?;

        let mut output_stream = output.add_stream(codec)?;
        let stream_index = output_stream.index();
        output_stream.set_time_base((1, H264Encoder::TIME_BASE));
        output_stream.set_rate(input_config.frame_rate);
        output_stream.set_parameters(&encoder);

        Ok(H264Encoder {
            base: EncoderBase::new(stream_index),
            encoder,
            converter,
            output_format,
            output_width,
            output_height,
            input_format,
            input_width,
            input_height,
            converted_frame_pool,
            hw_upload,
            #[cfg(target_os = "macos")]
            videotoolbox_hw: None,
            #[cfg(target_os = "windows")]
            d3d11_hw: None,
            software_fallback: None,
            #[cfg(test)]
            injected_failure: None,
            #[cfg(test)]
            handover_drain_failure: None,
            hardware_session: None,
            past_ceiling_hardware: false,
        })
    }

    /// Opens libx264 without an output file, for packets written through a
    /// [`PacketSink`] as stream 0 and muxed into an output later.
    pub fn build_software_detached(self) -> Result<H264Encoder, H264EncoderError> {
        let input_config = self.input_config;
        let (raw_width, raw_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));
        let (output_width, output_height) = (ensure_even(raw_width), ensure_even(raw_height));
        let OpenedVideoEncoder {
            encoder,
            converter,
            converted_frame_pool,
            output_format,
            output_width,
            output_height,
            input_format,
            input_width,
            input_height,
            hw_upload,
        } = self.open_software(output_width, output_height)?;
        Ok(H264Encoder {
            base: EncoderBase::new(0),
            encoder,
            converter,
            output_format,
            output_width,
            output_height,
            input_format,
            input_width,
            input_height,
            converted_frame_pool,
            hw_upload,
            #[cfg(target_os = "macos")]
            videotoolbox_hw: None,
            #[cfg(target_os = "windows")]
            d3d11_hw: None,
            software_fallback: None,
            #[cfg(test)]
            injected_failure: None,
            #[cfg(test)]
            handover_drain_failure: None,
            hardware_session: None,
            past_ceiling_hardware: false,
        })
    }

    fn open_software(
        &self,
        output_width: u32,
        output_height: u32,
    ) -> Result<OpenedVideoEncoder, H264EncoderError> {
        #[cfg(test)]
        if self.fail_software_open {
            return Err(H264EncoderError::CodecNotFound);
        }
        let input_config = self.input_config;
        let (codec, mut encoder_options) = get_codec_and_options(
            &input_config,
            self.preset,
            Some(&["libx264"]),
            self.is_export,
            self.crf,
        )
        .into_iter()
        .next()
        .ok_or(H264EncoderError::CodecNotFound)?;
        if let Some(tuning) = &self.software_tuning {
            tuning.apply(
                &codec,
                &mut encoder_options,
                get_bitrate(
                    output_width,
                    output_height,
                    input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32,
                    self.bpp,
                ),
            );
        }
        open_video_encoder(
            codec,
            encoder_options,
            &input_config,
            output_width,
            output_height,
            self.bpp,
            self.external_conversion,
            self.crf,
        )
    }

    /// Builds an `h264_videotoolbox` encoder that consumes IOSurface-backed
    /// NV12 CVPixelBuffers directly (`AV_PIX_FMT_VIDEOTOOLBOX`), skipping the
    /// per-frame CPU plane copy a software-input encoder requires. Frames are
    /// queued through [`H264Encoder::wrap_videotoolbox_pixel_buffer`].
    ///
    /// Fails (so the caller can fall back to the software-input path) when
    /// the input is not NV12, scaling is requested, the target frame rate
    /// exceeds VideoToolbox's estimated capability, or the hardware contexts
    /// cannot be created.
    #[cfg(target_os = "macos")]
    pub fn build_videotoolbox_hw_input(
        self,
        output: &mut format::context::Output,
    ) -> Result<H264Encoder, H264EncoderError> {
        let input_config = self.input_config;
        let software_fallback = Box::new(self.clone());

        if input_config.pixel_format != ffmpeg::format::Pixel::NV12 {
            return Err(H264EncoderError::VideoToolboxHwInput(format!(
                "input pixel format {:?} is not NV12",
                input_config.pixel_format
            )));
        }
        if let Some((width, height)) = self.output_size
            && (width != input_config.width || height != input_config.height)
        {
            return Err(H264EncoderError::VideoToolboxHwInput(format!(
                "scaling {}x{} -> {}x{} requires the software input path",
                input_config.width, input_config.height, width, height
            )));
        }
        let output_width = input_config.width;
        let output_height = input_config.height;
        if !output_width.is_multiple_of(2) || !output_height.is_multiple_of(2) {
            return Err(H264EncoderError::InvalidOutputDimensions {
                width: output_width,
                height: output_height,
            });
        }
        let session = self.videotoolbox_hw_input_session()?;
        let codec =
            encoder::find_by_name("h264_videotoolbox").ok_or(H264EncoderError::CodecNotFound)?;
        let encoder_options = self.videotoolbox_hw_input_options(session)?;

        let hw_frames = VideoToolboxHwFrames::new(output_width, output_height)
            .map_err(|e| H264EncoderError::VideoToolboxHwInput(e.to_string()))?;

        let thread_count = thread::available_parallelism()
            .map(|v| v.get())
            .unwrap_or(1);

        let encoder = {
            let mut encoder_ctx = context::Context::new_with_codec(codec);
            encoder_ctx.set_threading(Config::count(thread_count));
            let mut encoder = encoder_ctx.encoder().video()?;

            encoder.set_width(output_width);
            encoder.set_height(output_height);
            encoder.set_format(ffmpeg::format::Pixel::VIDEOTOOLBOX);
            encoder.set_time_base(input_config.time_base);
            encoder.set_frame_rate(Some(input_config.frame_rate));
            encoder.set_colorspace(color::Space::BT709);
            encoder.set_color_range(color::Range::MPEG);
            unsafe {
                (*encoder.as_mut_ptr()).color_primaries =
                    ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
                (*encoder.as_mut_ptr()).color_trc =
                    ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            }

            let bitrate = get_bitrate(
                output_width,
                output_height,
                input_config.frame_rate.0 as f32 / input_config.frame_rate.1 as f32,
                self.bpp,
            );
            encoder.set_bit_rate(bitrate);
            if session == VideoToolboxHwInputSession::Realtime {
                encoder.set_max_bit_rate(bitrate * 3 / 2);
            }

            unsafe { hw_frames.attach_to_encoder(encoder.as_mut_ptr()) };

            encoder.open_as_with(codec, encoder_options)?
        };

        let mut output_stream = output.add_stream(codec)?;
        let stream_index = output_stream.index();
        output_stream.set_time_base((1, H264Encoder::TIME_BASE));
        output_stream.set_rate(input_config.frame_rate);
        output_stream.set_parameters(&encoder);

        info!(
            width = output_width,
            height = output_height,
            fps = input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32,
            video_encoder = ?self.video_encoder,
            ?session,
            "Selected hardware H264 encoder with zero-copy VideoToolbox input"
        );

        Ok(H264Encoder {
            base: EncoderBase::new(stream_index),
            encoder,
            converter: None,
            output_format: ffmpeg::format::Pixel::VIDEOTOOLBOX,
            output_width,
            output_height,
            input_format: input_config.pixel_format,
            input_width: input_config.width,
            input_height: input_config.height,
            converted_frame_pool: None,
            hw_upload: HwUpload::default(),
            videotoolbox_hw: Some(Arc::new(hw_frames)),
            #[cfg(target_os = "windows")]
            d3d11_hw: None,
            software_fallback: Some(software_fallback),
            #[cfg(test)]
            injected_failure: None,
            #[cfg(test)]
            handover_drain_failure: None,
            hardware_session: None,
            past_ceiling_hardware: session == VideoToolboxHwInputSession::NonRealtime,
        })
    }

    /// Builds a Windows hardware H.264 encoder (`h264_nvenc`, `h264_amf`, or
    /// `h264_mf`) consuming `AV_PIX_FMT_D3D11` NV12 textures converted and
    /// scaled on the GPU at even output dimensions. Preserves the original
    /// capture `VideoInfo` and `output_size` on the runtime software fallback
    /// so `replace_with_software` continues accepting software capture frames.
    ///
    /// # Safety
    /// `acquire_device` must return an already-`AddRef`'d `ID3D11Device*` with
    /// `ID3D11Multithread` protection enabled. FFmpeg takes ownership of that
    /// single COM reference.
    #[cfg(target_os = "windows")]
    pub unsafe fn build_d3d11_hw_input(
        self,
        output: &mut format::context::Output,
        acquire_device: impl FnOnce() -> *mut std::ffi::c_void,
        ring_owner: Box<dyn Send + Sync>,
    ) -> Result<H264Encoder, H264EncoderError> {
        let input_config = self.input_config;
        let software_fallback = Box::new(self.clone());

        if self.crf.is_some() {
            return Err(H264EncoderError::D3D11HwInput(
                "CRF encoding requires the software encoder".to_string(),
            ));
        }

        let (raw_width, raw_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));
        if raw_width == 0 || raw_height == 0 {
            return Err(H264EncoderError::InvalidOutputDimensions {
                width: raw_width,
                height: raw_height,
            });
        }
        let (output_width, output_height) = (ensure_even(raw_width), ensure_even(raw_height));

        let hw_input_config = VideoInfo {
            width: output_width,
            height: output_height,
            pixel_format: ffmpeg::format::Pixel::NV12,
            ..input_config
        };

        let candidates = get_codec_and_options(
            &input_config,
            self.preset,
            self.encoder_priority_override,
            self.is_export,
            None,
        );
        let Some((codec, encoder_options)) = candidates.into_iter().next() else {
            return Err(H264EncoderError::CodecNotFound);
        };
        let codec_name = codec.name().to_string();
        if !matches!(codec_name.as_str(), "h264_nvenc" | "h264_amf" | "h264_mf") {
            return Err(H264EncoderError::D3D11HwInput(format!(
                "primary encoder '{codec_name}' does not use D3D11 hardware input"
            )));
        }
        if self_test_runs_isolated(&codec_name) {
            return Err(H264EncoderError::D3D11HwInput(format!(
                "encoder '{codec_name}' requires isolated self-test"
            )));
        }
        if let Some(reason) = unsupported_frame_size(&codec_name, output_width, output_height) {
            return Err(H264EncoderError::D3D11HwInput(reason));
        }
        let supports_d3d11 = codec
            .video()
            .ok()
            .and_then(|video| video.formats())
            .is_some_and(|mut formats| formats.any(|f| f == ffmpeg::format::Pixel::D3D11));
        if !supports_d3d11 {
            return Err(H264EncoderError::D3D11HwInput(format!(
                "encoder '{codec_name}' does not accept AV_PIX_FMT_D3D11"
            )));
        }

        let hw_frames = Arc::new(
            unsafe {
                D3D11HwFrames::from_device(acquire_device, ring_owner, output_width, output_height)
            }
            .map_err(|e| H264EncoderError::D3D11HwInput(e.to_string()))?,
        );

        let hardware_session = HardwareEncoderSession::begin(&codec_name);
        if let Err(reason) = cached_d3d11_hardware_self_test(
            codec,
            &encoder_options,
            &hw_input_config,
            output_width,
            output_height,
            self.bpp,
            &hw_frames,
        ) {
            warn!(
                encoder = %codec_name,
                %reason,
                "D3D11 hardware H264 encoder failed pre-flight self-test"
            );
            return Err(H264EncoderError::D3D11HwInput(reason));
        }

        let encoder = open_d3d11_video_encoder(
            codec,
            encoder_options,
            &hw_input_config,
            output_width,
            output_height,
            self.bpp,
            &hw_frames,
        )?;

        let mut output_stream = output.add_stream(codec)?;
        let stream_index = output_stream.index();
        output_stream.set_time_base((1, H264Encoder::TIME_BASE));
        output_stream.set_rate(hw_input_config.frame_rate);
        output_stream.set_parameters(&encoder);

        info!(
            encoder = %codec_name,
            width = output_width,
            height = output_height,
            fps = hw_input_config.frame_rate.0 as f32 / hw_input_config.frame_rate.1.max(1) as f32,
            "Selected hardware H264 encoder with zero-copy D3D11 input"
        );

        Ok(H264Encoder {
            base: EncoderBase::new(stream_index),
            encoder,
            converter: None,
            output_format: ffmpeg::format::Pixel::D3D11,
            output_width,
            output_height,
            input_format: hw_input_config.pixel_format,
            input_width: hw_input_config.width,
            input_height: hw_input_config.height,
            converted_frame_pool: None,
            hw_upload: HwUpload::default(),
            #[cfg(target_os = "macos")]
            videotoolbox_hw: None,
            d3d11_hw: Some(hw_frames),
            software_fallback: Some(software_fallback),
            #[cfg(test)]
            injected_failure: None,
            #[cfg(test)]
            handover_drain_failure: None,
            hardware_session: Some(hardware_session),
            past_ceiling_hardware: false,
        })
    }

    #[cfg(target_os = "macos")]
    fn videotoolbox_hw_input_session(
        &self,
    ) -> Result<VideoToolboxHwInputSession, H264EncoderError> {
        let past_ceiling =
            requires_software_encoder(&self.input_config, self.preset, self.is_export);
        let session = if past_ceiling
            && self.video_encoder == VideoEncoderChoice::Hardware
            && self.preset != H264Preset::HighThroughput
        {
            VideoToolboxHwInputSession::NonRealtime
        } else {
            VideoToolboxHwInputSession::Realtime
        };
        if force_software_encoder()
            || (past_ceiling && session == VideoToolboxHwInputSession::Realtime)
        {
            return Err(H264EncoderError::VideoToolboxHwInput(
                "software encoder required for this resolution/frame rate".to_string(),
            ));
        }
        if self.crf.is_some() {
            return Err(H264EncoderError::VideoToolboxHwInput(
                "CRF encoding uses libx264".to_string(),
            ));
        }
        Ok(session)
    }

    #[cfg(target_os = "macos")]
    fn videotoolbox_hw_input_options(
        &self,
        session: VideoToolboxHwInputSession,
    ) -> Result<Dictionary<'static>, H264EncoderError> {
        match session {
            VideoToolboxHwInputSession::Realtime => get_codec_and_options(
                &self.input_config,
                self.preset,
                Some(&["h264_videotoolbox"]),
                self.is_export,
                None,
            )
            .into_iter()
            .next()
            .map(|(_, options)| options)
            .ok_or(H264EncoderError::CodecNotFound),
            VideoToolboxHwInputSession::NonRealtime => {
                if without_crashed_encoders(&["h264_videotoolbox"], |name| {
                    hardware_crash::hardware_encoder_disabled(name)
                })
                .is_empty()
                {
                    return Err(H264EncoderError::CodecNotFound);
                }
                Ok(videotoolbox_recording_options(false))
            }
        }
    }

    pub fn build_standalone(self) -> Result<H264PacketEncoder, H264EncoderError> {
        let input_config = self.input_config;
        let (raw_width, raw_height) = self
            .output_size
            .unwrap_or((input_config.width, input_config.height));

        let output_width = ensure_even(raw_width);
        let output_height = ensure_even(raw_height);

        if raw_width != output_width || raw_height != output_height {
            warn!(
                raw_width,
                raw_height,
                output_width,
                output_height,
                "Auto-adjusted odd dimensions to even for H264 encoding (standalone)"
            );
        }

        let candidates = get_codec_and_options(
            &input_config,
            self.preset,
            self.encoder_priority_override,
            self.is_export,
            self.crf,
        );
        if candidates.is_empty() {
            return Err(H264EncoderError::CodecNotFound);
        }

        let mut last_error = None;

        for (codec, encoder_options) in candidates {
            let codec_name = codec.name().to_string();

            if let Some(reason) = unsupported_frame_size(&codec_name, output_width, output_height) {
                info!(
                    encoder = %codec_name,
                    %reason,
                    "Skipping hardware H264 encoder that cannot take this frame size"
                );
                last_error = Some(H264EncoderError::SelfTest(reason));
                continue;
            }

            let hardware_session =
                is_hardware_h264(&codec_name).then(|| HardwareEncoderSession::begin(&codec_name));
            if hardware_session.is_some()
                && let Err(reason) = cached_hardware_self_test(
                    codec,
                    &encoder_options,
                    &input_config,
                    output_width,
                    output_height,
                    self.bpp,
                    self.crf,
                )
            {
                warn!(
                    encoder = %codec_name,
                    %reason,
                    "Hardware H264 encoder failed pre-flight self-test, trying next candidate"
                );
                last_error = Some(H264EncoderError::SelfTest(reason));
                continue;
            }

            match Self::build_standalone_with_codec(
                codec,
                encoder_options,
                &input_config,
                output_width,
                output_height,
                self.bpp,
                self.external_conversion,
                self.crf,
            ) {
                Ok(mut encoder) => {
                    encoder.hardware_session = hardware_session;
                    let fps =
                        input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32;
                    debug!(
                        encoder = %codec_name,
                        input_width = input_config.width,
                        input_height = input_config.height,
                        output_width = output_width,
                        output_height = output_height,
                        fps = fps,
                        "Selected standalone H264 encoder"
                    );
                    return Ok(encoder);
                }
                Err(err) => {
                    debug!("Standalone encoder {} init failed: {:?}", codec_name, err);
                    last_error = Some(err);
                }
            }
        }

        Err(last_error.unwrap_or(H264EncoderError::CodecNotFound))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_standalone_with_codec(
        codec: Codec,
        encoder_options: Dictionary<'static>,
        input_config: &VideoInfo,
        output_width: u32,
        output_height: u32,
        bpp: f32,
        external_conversion: bool,
        crf: Option<u8>,
    ) -> Result<H264PacketEncoder, H264EncoderError> {
        let opened = open_video_encoder_with_flags(
            codec,
            encoder_options,
            input_config,
            output_width,
            output_height,
            bpp,
            external_conversion,
            crf,
            true,
        )?;
        let codec_name = codec.name().to_string();
        Ok(H264PacketEncoder::from_opened(
            opened,
            codec_name,
            input_config.time_base,
            input_config.frame_rate,
        ))
    }
}

pub(crate) struct OpenedVideoEncoder {
    pub encoder: encoder::Video,
    pub converter: Option<ffmpeg::software::scaling::Context>,
    pub converted_frame_pool: Option<frame::Video>,
    pub output_format: format::Pixel,
    pub output_width: u32,
    pub output_height: u32,
    pub input_format: format::Pixel,
    pub input_width: u32,
    pub input_height: u32,
    /// Where software frames go before the encoder takes them.
    pub hw_upload: HwUpload,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_video_encoder(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    external_conversion: bool,
    crf: Option<u8>,
) -> Result<OpenedVideoEncoder, H264EncoderError> {
    open_video_encoder_inner(
        codec,
        encoder_options,
        input_config,
        output_width,
        output_height,
        bpp,
        external_conversion,
        crf,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn open_video_encoder_with_flags(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    external_conversion: bool,
    crf: Option<u8>,
    global_header: bool,
) -> Result<OpenedVideoEncoder, H264EncoderError> {
    open_video_encoder_inner(
        codec,
        encoder_options,
        input_config,
        output_width,
        output_height,
        bpp,
        external_conversion,
        crf,
        global_header,
    )
}

fn configure_rgb_converter(
    converter: &mut ffmpeg::software::scaling::Context,
    input: format::Pixel,
    output: format::Pixel,
) -> Result<(), H264EncoderError> {
    // The encoded YUV contract below is limited range.
    super::colour::use_bt709_for_rgb_input(converter, input, output)
        .map_err(H264EncoderError::ColorConversion)
}

#[allow(clippy::too_many_arguments)]
fn open_video_encoder_inner(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    external_conversion: bool,
    crf: Option<u8>,
    global_header: bool,
) -> Result<OpenedVideoEncoder, H264EncoderError> {
    // `h264_vaapi` lists only VA surfaces; the frames it is handed are NV12
    // that gets uploaded into one.
    let vaapi = codec.name() == "h264_vaapi";
    let encoder_supports_input_format = if vaapi {
        input_config.pixel_format == ffmpeg::format::Pixel::NV12
    } else {
        codec
            .video()
            .ok()
            .and_then(|codec_video| codec_video.formats())
            .is_some_and(|mut formats| formats.any(|f| f == input_config.pixel_format))
    };

    let mut needs_pixel_conversion = false;

    let output_format = if encoder_supports_input_format {
        input_config.pixel_format
    } else {
        needs_pixel_conversion = true;
        if codec.name() == "libx264" {
            ffmpeg::format::Pixel::YUV420P
        } else {
            ffmpeg::format::Pixel::NV12
        }
    };

    debug!(
        encoder = %codec.name(),
        input_format = ?input_config.pixel_format,
        output_format = ?output_format,
        needs_pixel_conversion = needs_pixel_conversion,
        external_conversion = external_conversion,
        "Encoder pixel format configuration"
    );

    if is_420(output_format)
        && (!output_width.is_multiple_of(2) || !output_height.is_multiple_of(2))
    {
        return Err(H264EncoderError::InvalidOutputDimensions {
            width: output_width,
            height: output_height,
        });
    }

    let needs_scaling = output_width != input_config.width || output_height != input_config.height;

    if needs_scaling && !external_conversion {
        debug!(
            "Scaling video frames for H264 encoding from {}x{} to {}x{}",
            input_config.width, input_config.height, output_width, output_height
        );
    }

    let converter = if external_conversion {
        debug!(
            output_format = ?output_format,
            output_width = output_width,
            output_height = output_height,
            "External conversion enabled, skipping internal converter"
        );
        None
    } else if needs_pixel_conversion || needs_scaling {
        let flags = if needs_scaling {
            ffmpeg::software::scaling::flag::Flags::BICUBIC
        } else {
            ffmpeg::software::scaling::flag::Flags::FAST_BILINEAR
        };

        match ffmpeg::software::scaling::Context::get(
            input_config.pixel_format,
            input_config.width,
            input_config.height,
            output_format,
            output_width,
            output_height,
            flags,
        ) {
            Ok(mut context) => {
                configure_rgb_converter(&mut context, input_config.pixel_format, output_format)?;
                debug!(
                    encoder = %codec.name(),
                    src_format = ?input_config.pixel_format,
                    src_size = %format!("{}x{}", input_config.width, input_config.height),
                    dst_format = ?output_format,
                    dst_size = %format!("{}x{}", output_width, output_height),
                    needs_scaling = needs_scaling,
                    "Created SOFTWARE scaler for pixel format conversion (CPU-intensive)"
                );
                Some(context)
            }
            Err(e) => {
                if needs_pixel_conversion {
                    error!(
                        "Failed to create converter from {:?} to {:?}: {:?}",
                        input_config.pixel_format, output_format, e
                    );
                    return Err(H264EncoderError::PixFmtNotSupported(
                        input_config.pixel_format,
                    ));
                }

                return Err(H264EncoderError::FFmpeg(e));
            }
        }
    } else {
        debug!(
            encoder = %codec.name(),
            "No pixel format conversion needed (zero-copy path)"
        );
        None
    };

    let thread_count = thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1);

    let open = |hw_upload: &HwUpload,
                encoder_options: Dictionary<'static>|
     -> Result<encoder::Video, ffmpeg::Error> {
        let mut encoder_ctx = context::Context::new_with_codec(codec);
        encoder_ctx.set_threading(Config::count(thread_count));
        let mut encoder = encoder_ctx.encoder().video()?;

        encoder.set_width(output_width);
        encoder.set_height(output_height);
        encoder.set_format(if vaapi {
            ffmpeg::format::Pixel::VAAPI
        } else {
            output_format
        });
        #[cfg(target_os = "linux")]
        if let Some(frames) = &hw_upload.vaapi {
            unsafe { frames.attach(encoder.as_mut_ptr()) };
        }
        #[cfg(not(target_os = "linux"))]
        let _ = hw_upload;
        encoder.set_time_base(input_config.time_base);
        encoder.set_frame_rate(Some(input_config.frame_rate));
        encoder.set_colorspace(color::Space::BT709);
        encoder.set_color_range(color::Range::MPEG);
        unsafe {
            (*encoder.as_mut_ptr()).color_primaries =
                ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
            (*encoder.as_mut_ptr()).color_trc =
                ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            if global_header {
                (*encoder.as_mut_ptr()).flags |= ffmpeg::ffi::AV_CODEC_FLAG_GLOBAL_HEADER as i32;
            }
        }

        if crf.is_some() {
            encoder.set_bit_rate(0);
        } else {
            let bitrate = get_bitrate(
                output_width,
                output_height,
                input_config.frame_rate.0 as f32 / input_config.frame_rate.1 as f32,
                bpp,
            );
            encoder.set_bit_rate(bitrate);
            encoder.set_max_bit_rate(bitrate * 3 / 2);
        }

        encoder.open_as_with(codec, encoder_options)
    };

    #[cfg(target_os = "linux")]
    let (encoder, hw_upload) = if vaapi {
        open_on_a_vaapi_node(output_width, output_height, |hw_upload| {
            open(hw_upload, clone_options(&encoder_options))
        })?
    } else {
        let hw_upload = HwUpload::default();
        (open(&hw_upload, encoder_options)?, hw_upload)
    };
    #[cfg(not(target_os = "linux"))]
    let (encoder, hw_upload) = {
        let hw_upload = HwUpload::default();
        (open(&hw_upload, encoder_options)?, hw_upload)
    };

    let converted_frame_pool = if converter.is_some() {
        Some(frame::Video::new(
            output_format,
            output_width,
            output_height,
        ))
    } else {
        None
    };

    Ok(OpenedVideoEncoder {
        encoder,
        converter,
        converted_frame_pool,
        output_format,
        output_width,
        output_height,
        input_format: input_config.pixel_format,
        input_width: input_config.width,
        input_height: input_config.height,
        hw_upload,
    })
}

/// Opens the encoder on the first render node whose VA-API driver both makes
/// NV12 surfaces and encodes H264: a GPU can do the first and not the second.
#[cfg(target_os = "linux")]
fn open_on_a_vaapi_node(
    width: u32,
    height: u32,
    mut open: impl FnMut(&HwUpload) -> Result<encoder::Video, ffmpeg::Error>,
) -> Result<(encoder::Video, HwUpload), H264EncoderError> {
    let mut errors = Vec::new();
    for node in super::vaapi::render_nodes() {
        let frames = match super::vaapi::VaapiFrames::open(&node, width, height) {
            Ok(frames) => frames,
            Err(error) => {
                errors.push(format!("{}: {error}", node.display()));
                continue;
            }
        };
        let hw_upload = HwUpload {
            vaapi: Some(frames),
        };
        match open(&hw_upload) {
            Ok(encoder) => {
                debug!(node = %node.display(), "H264 encodes through VA-API");
                return Ok((encoder, hw_upload));
            }
            Err(error) => errors.push(format!("{}: {error}", node.display())),
        }
    }
    Err(H264EncoderError::Vaapi(if errors.is_empty() {
        "no render node with a VA-API driver".to_string()
    } else {
        errors.join("; ")
    }))
}

pub struct H264Encoder {
    base: EncoderBase,
    encoder: encoder::Video,
    converter: Option<ffmpeg::software::scaling::Context>,
    output_format: format::Pixel,
    output_width: u32,
    output_height: u32,
    input_format: format::Pixel,
    input_width: u32,
    input_height: u32,
    converted_frame_pool: Option<frame::Video>,
    hw_upload: HwUpload,
    #[cfg(target_os = "macos")]
    videotoolbox_hw: Option<Arc<VideoToolboxHwFrames>>,
    #[cfg(target_os = "windows")]
    d3d11_hw: Option<Arc<D3D11HwFrames>>,
    software_fallback: Option<Box<H264EncoderBuilder>>,
    #[cfg(test)]
    injected_failure: Option<InjectedCodecFailure>,
    #[cfg(test)]
    handover_drain_failure: Option<ffmpeg::Error>,
    /// Last, so the hardware encoder is released before it reports idle.
    hardware_session: Option<HardwareEncoderSession>,
    past_ceiling_hardware: bool,
}

#[cfg(test)]
#[derive(Clone, Copy)]
struct InjectedCodecFailure {
    frames_until_failure: usize,
    error: ffmpeg::Error,
    healthy_frames_between_failures: Option<usize>,
    #[cfg(windows)]
    posing_as: Option<&'static str>,
    #[cfg(windows)]
    retire_hold: Option<&'static retired_encoder::DropHold>,
}

pub struct ConversionRequirements {
    pub input_format: format::Pixel,
    pub input_width: u32,
    pub input_height: u32,
    pub output_format: format::Pixel,
    pub output_width: u32,
    pub output_height: u32,
    pub needs_conversion: bool,
}

#[derive(thiserror::Error, Debug)]
pub enum QueueFrameError {
    #[error("Converter: {0}")]
    Converter(ffmpeg::Error),
    #[error("Encode: {0}")]
    Encode(ffmpeg::Error),
}

impl H264Encoder {
    const TIME_BASE: i32 = 90000;

    pub fn builder(input_config: VideoInfo) -> H264EncoderBuilder {
        H264EncoderBuilder::new(input_config)
    }

    /// Whether this encoder was built with
    /// [`H264EncoderBuilder::build_videotoolbox_hw_input`] and expects
    /// wrapped CVPixelBuffer frames instead of software frames.
    #[cfg(target_os = "macos")]
    pub fn is_videotoolbox_hw_input(&self) -> bool {
        self.videotoolbox_hw.is_some()
    }

    /// Wraps an IOSurface-backed NV12 `CVPixelBufferRef` as a frame this
    /// encoder can queue directly. Only available on encoders built with
    /// [`H264EncoderBuilder::build_videotoolbox_hw_input`].
    ///
    /// # Safety
    /// `pixel_buffer` must be a valid `CVPixelBufferRef` matching the
    /// encoder's dimensions with a biplanar 4:2:0 pixel format.
    #[cfg(target_os = "macos")]
    pub unsafe fn wrap_videotoolbox_pixel_buffer(
        &self,
        pixel_buffer: *mut std::ffi::c_void,
    ) -> Result<frame::Video, H264EncoderError> {
        let hw_frames = self.videotoolbox_hw.as_ref().ok_or_else(|| {
            H264EncoderError::VideoToolboxHwInput(
                "encoder was not built for VideoToolbox hardware input".to_string(),
            )
        })?;
        unsafe { hw_frames.wrap_pixel_buffer(pixel_buffer) }
            .map_err(|e| H264EncoderError::VideoToolboxHwInput(e.to_string()))
    }

    pub fn output_dimensions(&self) -> (u32, u32) {
        (self.output_width, self.output_height)
    }

    #[cfg(target_os = "windows")]
    pub fn is_d3d11_hw_input(&self) -> bool {
        self.d3d11_hw.is_some()
    }

    /// Wraps an `ID3D11Texture2D` (NV12) as an `AV_PIX_FMT_D3D11` frame for
    /// zero-copy encoding. `guard` stays alive until FFmpeg finishes encoding.
    ///
    /// # Safety
    /// `texture` must be a valid `DXGI_FORMAT_NV12` `ID3D11Texture2D` created
    /// on `device` matching this encoder's output dimensions. Returns an error
    /// if `device` does not match the encoder's `ID3D11Device`.
    #[cfg(target_os = "windows")]
    pub unsafe fn wrap_d3d11_texture(
        &self,
        device: *mut std::ffi::c_void,
        texture: *mut std::ffi::c_void,
        guard: Box<dyn Send>,
    ) -> Result<frame::Video, H264EncoderError> {
        let hw_frames = self.d3d11_hw.as_ref().ok_or_else(|| {
            H264EncoderError::D3D11HwInput(
                "encoder was not built for D3D11 hardware input".to_string(),
            )
        })?;
        unsafe { hw_frames.wrap_texture(device, texture, guard) }
            .map_err(|e| H264EncoderError::D3D11HwInput(e.to_string()))
    }

    /// Whether the selected codec is a hardware encoder, which can fail at
    /// runtime after opening (a busy or reset media engine).
    pub fn is_hardware(&self) -> bool {
        #[cfg(test)]
        if self.injected_failure.is_some() {
            return true;
        }
        self.encoder
            .codec()
            .is_some_and(|codec| is_hardware_h264(codec.name()))
    }

    pub fn codec_name(&self) -> String {
        self.encoder
            .codec()
            .map(|codec| codec.name().to_string())
            .unwrap_or_default()
    }

    pub fn can_replace_with_software(&self) -> bool {
        self.software_fallback.is_some() && self.is_hardware()
    }

    /// Swaps a hardware encoder that stopped working mid-stream for libx264
    /// at the same size and frame rate. The output stream and the timestamp
    /// state stay as they are, so packets carry on the same timeline; frames
    /// the failed encoder still held are lost. libx264 starts on an IDR frame
    /// with its parameter sets in-band, as every encoder here writes them.
    pub fn replace_with_software(&mut self) -> Result<(), H264EncoderError> {
        let builder = self
            .software_fallback
            .take()
            .ok_or(H264EncoderError::CodecNotFound)?;
        let opened = builder.open_software(self.output_width, self.output_height)?;
        #[cfg(windows)]
        if let Some(release) = self.release_thread_for_failed_encoder() {
            self.install_software_retiring(opened, release);
            return Ok(());
        }
        self.install_software(opened);
        Ok(())
    }

    /// Whether this is the VideoToolbox session that only
    /// [`VideoEncoderChoice::Hardware`] opens past the estimated ceiling.
    pub fn is_past_ceiling_hardware(&self) -> bool {
        self.past_ceiling_hardware
    }

    /// Like [`Self::replace_with_software`], for a hardware encoder that
    /// still works: libx264 is opened first, so a failed open leaves this
    /// encoder running with its replacement still available to the
    /// failure path, then every frame the hardware encoder held is written
    /// before the swap. A hardware encoder that fails while handing over
    /// loses the frames it still held; the swap still happens and the loss
    /// is returned.
    pub fn hand_over_to_software<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
    ) -> Result<Option<HardwareTailLoss>, H264EncoderError> {
        let builder = self
            .software_fallback
            .take()
            .ok_or(H264EncoderError::CodecNotFound)?;
        let opened = match builder.open_software(self.output_width, self.output_height) {
            Ok(opened) => opened,
            Err(error) => {
                self.software_fallback = Some(builder);
                return Err(error);
            }
        };
        #[cfg(test)]
        let drained = match self.handover_drain_failure.take() {
            Some(error) => Err((error, self.base.abandon_for_handover())),
            None => self.base.drain_for_handover(output, &mut self.encoder),
        };
        #[cfg(not(test))]
        let drained = self.base.drain_for_handover(output, &mut self.encoder);
        self.install_software(opened);
        Ok(drained
            .err()
            .map(|(error, frames)| HardwareTailLoss { error, frames }))
    }

    fn install_software(&mut self, opened: OpenedVideoEncoder) {
        self.encoder = opened.encoder;
        self.hardware_session = None;
        self.past_ceiling_hardware = false;
        self.converter = opened.converter;
        self.converted_frame_pool = opened.converted_frame_pool;
        self.output_format = opened.output_format;
        self.input_format = opened.input_format;
        self.input_width = opened.input_width;
        self.input_height = opened.input_height;
        self.hw_upload = opened.hw_upload;
        #[cfg(target_os = "windows")]
        {
            self.d3d11_hw = None;
        }
        #[cfg(test)]
        {
            self.injected_failure = None;
        }
    }

    /// The thread that frees this failed encoder, for the one encoder whose
    /// free can stay inside its driver once the device is gone. `None` keeps
    /// the free on this thread, as for every other encoder.
    #[cfg(windows)]
    fn release_thread_for_failed_encoder(&self) -> Option<retired_encoder::ReleaseThread> {
        let codec = self.failed_codec_name();
        if !retired_encoder::frees_off_thread(&codec) {
            return None;
        }
        match retired_encoder::ReleaseThread::spawn(&codec) {
            Ok(release) => Some(release),
            Err(error) => {
                warn!(
                    encoder = %codec,
                    %error,
                    "Could not start a thread to free the failed hardware video encoder; freeing it on the encoder thread"
                );
                None
            }
        }
    }

    #[cfg(windows)]
    fn failed_codec_name(&self) -> String {
        #[cfg(test)]
        if let Some(codec) = self.injected_failure.and_then(|failure| failure.posing_as) {
            return codec.to_owned();
        }
        self.codec_name()
    }

    /// [`Self::install_software`] for an encoder that `release` frees: the
    /// old encoder, its session marker and its upload context leave
    /// together, and none of them is freed on this thread.
    #[cfg(windows)]
    fn install_software_retiring(
        &mut self,
        opened: OpenedVideoEncoder,
        release: retired_encoder::ReleaseThread,
    ) {
        #[cfg(test)]
        let hold = self
            .injected_failure
            .and_then(|failure| failure.retire_hold);
        release.free(retired_encoder::RetiredEncoder {
            encoder: std::mem::replace(&mut self.encoder, opened.encoder),
            hardware_session: self.hardware_session.take(),
            hw_upload: std::mem::replace(&mut self.hw_upload, opened.hw_upload),
            d3d11_hw: self.d3d11_hw.take(),
            #[cfg(test)]
            hold,
        });
        self.past_ceiling_hardware = false;
        self.converter = opened.converter;
        self.converted_frame_pool = opened.converted_frame_pool;
        self.output_format = opened.output_format;
        self.input_format = opened.input_format;
        self.input_width = opened.input_width;
        self.input_height = opened.input_height;
        #[cfg(test)]
        {
            self.injected_failure = None;
        }
    }

    pub fn frames_in_codec(&self) -> u64 {
        self.base.frames_in_codec()
    }

    pub fn next_packet_pts(&self, timestamp: Duration, time_base: ffmpeg::Rational) -> i64 {
        let pts = self.base.next_pts(timestamp, self.encoder.time_base());
        ffmpeg::Rescale::rescale(&pts, self.encoder.time_base(), time_base)
    }

    #[cfg(test)]
    pub(crate) fn inject_codec_failure_after(
        &mut self,
        frames: usize,
        error: ffmpeg::Error,
        replacement_preset: Option<H264Preset>,
    ) {
        self.injected_failure = Some(InjectedCodecFailure {
            frames_until_failure: frames,
            error,
            healthy_frames_between_failures: None,
            #[cfg(windows)]
            posing_as: None,
            #[cfg(windows)]
            retire_hold: None,
        });
        let builder = self.software_fallback.take();
        self.software_fallback = replacement_preset
            .zip(builder)
            .map(|(preset, builder)| Box::new((*builder).with_preset(preset)));
    }

    /// Makes this encoder pose as the hardware session past the ceiling, so
    /// a software encoder can stand in for VideoToolbox in tests.
    #[cfg(test)]
    pub(crate) fn pretend_past_ceiling_hardware(&mut self, replacement_preset: Option<H264Preset>) {
        self.inject_codec_failure_after(
            usize::MAX,
            ffmpeg::Error::Other {
                errno: ffmpeg::error::EIO,
            },
            replacement_preset,
        );
        self.past_ceiling_hardware = true;
    }

    #[cfg(all(test, windows))]
    pub(crate) fn pose_as_failed_hardware(
        &mut self,
        codec: &'static str,
        hold: &'static retired_encoder::DropHold,
    ) {
        self.hardware_session = Some(HardwareEncoderSession::begin(codec));
        if let Some(failure) = &mut self.injected_failure {
            failure.posing_as = Some(codec);
            failure.retire_hold = Some(hold);
        }
    }

    /// Makes the next handover fail like a hardware encoder that dies while
    /// draining, holding every frame queued from now on.
    #[cfg(test)]
    pub(crate) fn fail_handover_drain(&mut self, error: ffmpeg::Error) {
        self.handover_drain_failure = Some(error);
        self.base.leave_packets_in_codec();
    }

    #[cfg(test)]
    pub(crate) fn fail_software_open(&mut self) {
        if let Some(builder) = &mut self.software_fallback {
            builder.fail_software_open = true;
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_intermittent_codec_failures(
        &mut self,
        healthy_frames_between_failures: usize,
        error: ffmpeg::Error,
        replacement_preset: Option<H264Preset>,
    ) {
        self.inject_codec_failure_after(healthy_frames_between_failures, error, replacement_preset);
        if let Some(failure) = &mut self.injected_failure {
            failure.healthy_frames_between_failures = Some(healthy_frames_between_failures);
        }
    }

    /// An IOSurface-backed CVPixelBuffer frame holding `software`'s pixels,
    /// for queueing through the zero-copy input path in tests.
    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_videotoolbox_frame(&self, software: &frame::Video) -> frame::Video {
        self.videotoolbox_hw
            .as_ref()
            .expect("zero-copy VideoToolbox input")
            .upload(software)
    }

    #[cfg(test)]
    fn injected_codec_failure(&mut self) -> Option<ffmpeg::Error> {
        let failure = self.injected_failure.as_mut()?;
        if failure.frames_until_failure == 0 {
            if let Some(healthy) = failure.healthy_frames_between_failures {
                failure.frames_until_failure = healthy;
            }
            return Some(failure.error);
        }
        failure.frames_until_failure -= 1;
        None
    }

    pub fn conversion_requirements(&self) -> ConversionRequirements {
        let needs_conversion = self.input_format != self.output_format
            || self.input_width != self.output_width
            || self.input_height != self.output_height;
        ConversionRequirements {
            input_format: self.input_format,
            input_width: self.input_width,
            input_height: self.input_height,
            output_format: self.output_format,
            output_width: self.output_width,
            output_height: self.output_height,
            needs_conversion,
        }
    }

    pub fn queue_frame(
        &mut self,
        frame: frame::Video,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        self.queue_frame_to(frame, timestamp, output)
    }

    pub fn queue_frame_to<S: PacketSink + ?Sized>(
        &mut self,
        mut frame: frame::Video,
        timestamp: Duration,
        output: &mut S,
    ) -> Result<(), QueueFrameError> {
        #[cfg(test)]
        if let Some(error) = self.injected_codec_failure() {
            return Err(QueueFrameError::Encode(error));
        }

        #[cfg(target_os = "macos")]
        if frame.format() == format::Pixel::VIDEOTOOLBOX
            && self.output_format != format::Pixel::VIDEOTOOLBOX
        {
            frame = download_hw_frame(&frame).map_err(QueueFrameError::Converter)?;
        }

        #[cfg(target_os = "windows")]
        if frame.format() == format::Pixel::D3D11 && self.output_format != format::Pixel::D3D11 {
            frame = download_hw_frame(&frame).map_err(QueueFrameError::Converter)?;
        }

        self.base
            .update_pts(&mut frame, timestamp, &mut self.encoder);

        let frame_to_send = if let Some(converter) = &mut self.converter {
            let pts = frame.pts();
            let converted = self.converted_frame_pool.as_mut().unwrap();
            if frame.format() == self.input_format
                && frame.width() == self.input_width
                && frame.height() == self.input_height
            {
                super::convert_or_scale(&frame, converted, converter)
                    .map_err(QueueFrameError::Converter)?;
            } else {
                let mut transient = ffmpeg::software::scaling::Context::get(
                    frame.format(),
                    frame.width(),
                    frame.height(),
                    self.output_format,
                    self.output_width,
                    self.output_height,
                    ffmpeg::software::scaling::Flags::BILINEAR,
                )
                .map_err(QueueFrameError::Converter)?;
                super::convert_or_scale(&frame, converted, &mut transient)
                    .map_err(QueueFrameError::Converter)?;
            }
            converted.set_pts(pts);
            converted as &frame::Video
        } else {
            &frame
        };
        let frame_to_send = self
            .hw_upload
            .frame(frame_to_send)
            .map_err(QueueFrameError::Encode)?;

        self.base
            .send_frame(frame_to_send, output, &mut self.encoder)
            .map_err(QueueFrameError::Encode)?;

        Ok(())
    }

    pub fn queue_frame_reusable<S: PacketSink + ?Sized>(
        &mut self,
        frame: &mut frame::Video,
        converted_frame: &mut Option<frame::Video>,
        timestamp: Duration,
        output: &mut S,
    ) -> Result<(), QueueFrameError> {
        self.base.update_pts(frame, timestamp, &mut self.encoder);

        let frame_to_send = if let Some(converter) = &mut self.converter {
            let pts = frame.pts();
            let converted = converted_frame.get_or_insert_with(|| {
                frame::Video::new(self.output_format, self.output_width, self.output_height)
            });
            super::convert_or_scale(frame, converted, converter)
                .map_err(QueueFrameError::Converter)?;
            converted.set_pts(pts);
            converted as &frame::Video
        } else {
            frame as &frame::Video
        };
        let frame_to_send = self
            .hw_upload
            .frame(frame_to_send)
            .map_err(QueueFrameError::Encode)?;

        self.base
            .send_frame(frame_to_send, output, &mut self.encoder)
            .map_err(QueueFrameError::Encode)?;

        Ok(())
    }

    pub fn queue_preconverted_frame(
        &mut self,
        mut frame: frame::Video,
        timestamp: Duration,
        output: &mut format::context::Output,
    ) -> Result<(), QueueFrameError> {
        trace!(
            "Encoding pre-converted frame: format={:?}, size={}x{}, expected={:?} {}x{}",
            frame.format(),
            frame.width(),
            frame.height(),
            self.output_format,
            self.output_width,
            self.output_height
        );

        self.base
            .update_pts(&mut frame, timestamp, &mut self.encoder);
        let frame = self
            .hw_upload
            .frame(&frame)
            .map_err(QueueFrameError::Encode)?;

        self.base
            .send_frame(frame, output, &mut self.encoder)
            .map_err(QueueFrameError::Encode)?;

        Ok(())
    }

    pub fn flush(&mut self, output: &mut format::context::Output) -> Result<(), ffmpeg::Error> {
        self.base.process_eof(output, &mut self.encoder)
    }

    pub fn flush_to<S: PacketSink + ?Sized>(
        &mut self,
        output: &mut S,
    ) -> Result<(), ffmpeg::Error> {
        #[cfg(test)]
        if let Some(failure) = &self.injected_failure
            && failure.frames_until_failure == 0
        {
            return Err(failure.error);
        }
        self.base.process_eof(output, &mut self.encoder)
    }

    /// Configured target bitrate in bits per second, estimated from the
    /// output geometry when the encoder runs without a bitrate target.
    pub fn bit_rate(&self) -> u64 {
        let configured = unsafe { (*self.encoder.as_ptr()).bit_rate };
        if configured > 0 {
            return configured as u64;
        }
        get_bitrate(
            self.output_width,
            self.output_height,
            30.0,
            H264EncoderBuilder::QUALITY_BPP,
        ) as u64
    }

    pub fn set_packet_stats(&mut self, stats: Arc<crate::EncodedPacketStats>) {
        self.base.set_packet_stats(stats);
    }
}

/// A zero-copy VideoToolbox encoder replaced by libx264 keeps receiving
/// CVPixelBuffer frames, so their planes are copied out for the software
/// encoder from then on.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn download_hw_frame(frame: &frame::Video) -> Result<frame::Video, ffmpeg::Error> {
    let mut software = frame::Video::empty();
    let result =
        unsafe { ffmpeg::ffi::av_hwframe_transfer_data(software.as_mut_ptr(), frame.as_ptr(), 0) };
    if result < 0 {
        return Err(ffmpeg::Error::from(result));
    }
    Ok(software)
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
const VIDEOTOOLBOX_4K_MAX_FPS: f64 = 55.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const VIDEOTOOLBOX_1080P_MAX_FPS: f64 = 190.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const NVENC_4K_MAX_FPS: f64 = 120.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const NVENC_1080P_MAX_FPS: f64 = 500.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const QSV_4K_MAX_FPS: f64 = 90.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const QSV_1080P_MAX_FPS: f64 = 300.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const AMF_4K_MAX_FPS: f64 = 100.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const AMF_1080P_MAX_FPS: f64 = 350.0;

#[cfg(any(target_os = "macos", target_os = "windows"))]
const PIXELS_4K: f64 = 3840.0 * 2160.0;
#[cfg(any(target_os = "macos", target_os = "windows"))]
const PIXELS_1080P: f64 = 1920.0 * 1080.0;

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn estimate_hw_encoder_max_fps(encoder_name: &str, width: u32, height: u32) -> f64 {
    let pixels = (width as f64) * (height as f64);

    let (max_fps_4k, max_fps_1080p) = match encoder_name {
        "h264_videotoolbox" => (VIDEOTOOLBOX_4K_MAX_FPS, VIDEOTOOLBOX_1080P_MAX_FPS),
        "h264_nvenc" => (NVENC_4K_MAX_FPS, NVENC_1080P_MAX_FPS),
        "h264_qsv" => (QSV_4K_MAX_FPS, QSV_1080P_MAX_FPS),
        "h264_amf" | "h264_mf" => (AMF_4K_MAX_FPS, AMF_1080P_MAX_FPS),
        _ => return f64::MAX,
    };

    if pixels >= PIXELS_4K {
        max_fps_4k
    } else if pixels <= PIXELS_1080P {
        max_fps_1080p
    } else {
        let ratio = (pixels - PIXELS_1080P) / (PIXELS_4K - PIXELS_1080P);
        max_fps_1080p + (max_fps_4k - max_fps_1080p) * ratio
    }
}

fn requires_software_encoder(config: &VideoInfo, preset: H264Preset, is_export: bool) -> bool {
    if is_export {
        return false;
    }

    if preset == H264Preset::HighThroughput {
        return true;
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = config;

    #[cfg(target_os = "macos")]
    {
        let fps =
            config.frame_rate.numerator() as f64 / config.frame_rate.denominator().max(1) as f64;
        let max_hw_fps =
            estimate_hw_encoder_max_fps("h264_videotoolbox", config.width, config.height);
        let headroom_factor = 0.9;
        if fps > max_hw_fps * headroom_factor {
            debug!(
                width = config.width,
                height = config.height,
                target_fps = fps,
                hw_max_fps = max_hw_fps,
                "Target FPS exceeds VideoToolbox capability, using software encoder"
            );
            return true;
        }
    }

    #[cfg(target_os = "windows")]
    {
        use cap_frame_converter::{GpuVendor, detect_primary_gpu};

        let fps =
            config.frame_rate.numerator() as f64 / config.frame_rate.denominator().max(1) as f64;
        let encoder_name = match detect_primary_gpu().map(|info| info.vendor) {
            Some(GpuVendor::Nvidia) => "h264_nvenc",
            Some(GpuVendor::Amd) => "h264_amf",
            Some(GpuVendor::Intel) => "h264_qsv",
            _ => "h264_nvenc",
        };

        let max_hw_fps = estimate_hw_encoder_max_fps(encoder_name, config.width, config.height);
        let headroom_factor = 0.9;
        if fps > max_hw_fps * headroom_factor {
            debug!(
                width = config.width,
                height = config.height,
                target_fps = fps,
                hw_max_fps = max_hw_fps,
                encoder = encoder_name,
                "Target FPS exceeds hardware encoder capability, using software encoder"
            );
            return true;
        }
    }

    false
}

#[cfg(target_os = "linux")]
fn linux_encoder_priority(
    nvidia_device_available: bool,
    vaapi_device_available: bool,
) -> &'static [&'static str] {
    match (nvidia_device_available, vaapi_device_available) {
        // A laptop's NVIDIA GPU first, its integrated GPU if NVENC fails.
        (true, true) => &["h264_nvenc", "h264_vaapi", "libx264"],
        (true, false) => &["h264_nvenc", "libx264"],
        (false, true) => &["h264_vaapi", "libx264"],
        (false, false) => &["libx264"],
    }
}

fn get_default_encoder_priority(_config: &VideoInfo) -> &'static [&'static str] {
    #[cfg(target_os = "macos")]
    {
        &["h264_videotoolbox", "libx264"]
    }

    #[cfg(target_os = "windows")]
    {
        use cap_frame_converter::{GpuVendor, detect_primary_gpu};

        static ENCODER_PRIORITY_NVIDIA: &[&str] =
            &["h264_nvenc", "h264_mf", "h264_qsv", "h264_amf", "libx264"];
        static ENCODER_PRIORITY_AMD: &[&str] =
            &["h264_amf", "h264_mf", "h264_nvenc", "h264_qsv", "libx264"];
        static ENCODER_PRIORITY_INTEL: &[&str] =
            &["h264_qsv", "h264_mf", "h264_nvenc", "h264_amf", "libx264"];
        static ENCODER_PRIORITY_DEFAULT: &[&str] =
            &["h264_nvenc", "h264_qsv", "h264_amf", "h264_mf", "libx264"];

        match detect_primary_gpu() {
            Some(info) if !info.supports_hardware_encoding() => &["libx264"],
            Some(info) => match info.vendor {
                GpuVendor::Nvidia => ENCODER_PRIORITY_NVIDIA,
                GpuVendor::Amd => ENCODER_PRIORITY_AMD,
                GpuVendor::Intel => ENCODER_PRIORITY_INTEL,
                _ => ENCODER_PRIORITY_DEFAULT,
            },
            None => ENCODER_PRIORITY_DEFAULT,
        }
    }

    #[cfg(target_os = "linux")]
    {
        linux_encoder_priority(
            std::path::Path::new("/dev/nvidiactl").exists(),
            !super::vaapi::render_nodes().is_empty(),
        )
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        &["libx264"]
    }
}

fn get_encoder_priority_with_override(
    config: &VideoInfo,
    preset: H264Preset,
    override_priority: Option<&'static [&'static str]>,
    is_export: bool,
) -> &'static [&'static str] {
    if force_software_encoder() {
        return &["libx264"];
    }

    if requires_software_encoder(config, preset, is_export) {
        return &["libx264"];
    }

    #[cfg(debug_assertions)]
    if let Some(order) = debug_encoder_order() {
        return order;
    }

    override_priority.unwrap_or_else(|| get_default_encoder_priority(config))
}

/// Debug builds only: `CAP_DEBUG_H264_ENCODER_ORDER=h264_mf,libx264` puts an
/// encoder first on a machine that would not pick it, so tests can drive the
/// Windows fallback paths on runners without a GPU.
#[cfg(debug_assertions)]
fn debug_encoder_order() -> Option<&'static [&'static str]> {
    use std::sync::OnceLock;
    static ORDER: OnceLock<Option<Vec<&'static str>>> = OnceLock::new();
    ORDER
        .get_or_init(|| {
            let raw = std::env::var("CAP_DEBUG_H264_ENCODER_ORDER").ok()?;
            let order: Vec<&'static str> = raw
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(|name| &*Box::leak(name.to_owned().into_boxed_str()))
                .collect();
            (!order.is_empty()).then_some(order)
        })
        .as_deref()
}

fn force_software_encoder() -> bool {
    std::env::var("CAP_EXPORT_FORCE_SOFTWARE_ENCODER").is_ok_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

fn export_encoder_priority_override(
    _config: &VideoInfo,
    _preset: H264Preset,
) -> Option<&'static [&'static str]> {
    #[cfg(target_os = "windows")]
    {
        use cap_frame_converter::{GpuVendor, detect_primary_gpu};

        static ENCODER_PRIORITY_AMD_EXPORT: &[&str] =
            &["h264_amf", "h264_mf", "h264_nvenc", "h264_qsv", "libx264"];

        if let Some(info) = detect_primary_gpu()
            && info.supports_hardware_encoding()
            && info.vendor == GpuVendor::Amd
        {
            return Some(ENCODER_PRIORITY_AMD_EXPORT);
        }
    }

    None
}

pub const DEFAULT_KEYFRAME_INTERVAL_SECS: u32 = 2;

fn get_codec_and_options(
    config: &VideoInfo,
    preset: H264Preset,
    encoder_priority_override: Option<&'static [&'static str]>,
    is_export: bool,
    crf: Option<u8>,
) -> Vec<(Codec, Dictionary<'static>)> {
    let keyframe_interval_secs = DEFAULT_KEYFRAME_INTERVAL_SECS;
    let denominator = config.frame_rate.denominator();
    let frames_per_sec = config.frame_rate.numerator() as f64
        / if denominator == 0 { 1 } else { denominator } as f64;
    let keyframe_interval = (keyframe_interval_secs as f64 * frames_per_sec)
        .round()
        .max(1.0) as i32;
    let keyframe_interval_str = keyframe_interval.to_string();

    let encoder_priority = if crf.is_some() {
        &["libx264"] as &[&str]
    } else {
        get_encoder_priority_with_override(config, preset, encoder_priority_override, is_export)
    };

    let mut encoders = Vec::new();

    let crf_str = crf.map(|v| v.to_string());

    for encoder_name in without_crashed_encoders(encoder_priority, |name| {
        hardware_crash::hardware_encoder_disabled(name)
    }) {
        let Some(codec) = encoder::find_by_name(encoder_name) else {
            continue;
        };

        let mut options = Dictionary::new();

        match encoder_name {
            "h264_videotoolbox" => {
                if is_export {
                    options.set("realtime", "false");
                    options.set("profile", "main");
                    options.set("allow_sw", "0");
                    options.set("g", &keyframe_interval_str);
                } else {
                    options = videotoolbox_recording_options(true);
                }
            }
            "h264_nvenc" => {
                if is_export {
                    options.set("preset", "p4");
                    options.set("tune", "hq");
                    options.set("rc", "vbr");
                    options.set("spatial-aq", "1");
                    options.set("temporal-aq", "1");
                    options.set("b_ref_mode", "middle");
                } else {
                    options.set("preset", "p4");
                    options.set("tune", "ll");
                    // DASH can start a segment only at a random access point.
                    // Make explicit I-frame requests produce IDRs on NVENC.
                    options.set("forced-idr", "1");
                    options.set("rc", "vbr");
                    options.set("spatial-aq", "1");
                    options.set("temporal-aq", "1");
                }
                options.set("g", &keyframe_interval_str);
            }
            "h264_qsv" => {
                if is_export {
                    options.set("preset", "medium");
                    options.set("look_ahead", "1");
                    options.set("look_ahead_depth", "20");
                } else {
                    options.set("preset", "faster");
                    options.set("look_ahead", "1");
                }
                options.set("g", &keyframe_interval_str);
            }
            "h264_amf" => {
                if is_export {
                    options.set("quality", "quality");
                    options.set("rc", "vbr_peak");
                } else {
                    options.set("quality", "balanced");
                    options.set("rc", "vbr_latency");
                }
                options.set("g", &keyframe_interval_str);
            }
            "h264_vaapi" => {
                options.set("profile", "high");
                options.set("g", &keyframe_interval_str);
            }
            "h264_mf" => {
                options.set("hw_encoding", "true");
                if is_export {
                    options.set("scenario", "0");
                    options.set("quality", "0");
                } else {
                    options.set("scenario", "4");
                    options.set("quality", "1");
                }
                options.set("g", &keyframe_interval_str);
            }
            "libx264" => {
                if let Some(ref crf_val) = crf_str {
                    options.set("preset", "slow");
                    options.set("crf", crf_val);
                    options.set("pix_fmt", "yuv420p");
                } else if is_export {
                    options.set(
                        "preset",
                        match preset {
                            H264Preset::Slow => "slow",
                            H264Preset::Medium => "medium",
                            _ => "veryfast",
                        },
                    );
                    if !matches!(preset, H264Preset::Slow | H264Preset::Medium) {
                        let thread_count = thread::available_parallelism()
                            .map(|v| v.get())
                            .unwrap_or(4);
                        options.set("threads", &thread_count.to_string());
                        options.set("bf", "0");
                        options.set("rc-lookahead", "10");
                        options.set("b-adapt", "0");
                        options.set("aq-mode", "1");
                        options.set("ref", "2");
                        options.set("subme", "2");
                        options.set("trellis", "0");
                    }
                } else {
                    let realtime_preset = match preset {
                        H264Preset::Slow | H264Preset::Medium => "veryfast",
                        H264Preset::Ultrafast | H264Preset::HighThroughput => "ultrafast",
                    };
                    options.set("preset", realtime_preset);
                    options.set("tune", "zerolatency");
                }
                options.set("g", &keyframe_interval_str);
                options.set("keyint_min", &keyframe_interval_str);
            }
            _ => {}
        }

        encoders.push((codec, options));
    }

    encoders
}

fn videotoolbox_recording_options(realtime: bool) -> Dictionary<'static> {
    let mut options = Dictionary::new();
    options.set("realtime", if realtime { "true" } else { "false" });
    options.set("prio_speed", "true");
    options.set("profile", "main");
    options
}

/// Drops hardware encoders that crashed the app in an earlier session, so the
/// order falls through to the next candidate and, at worst, libx264.
fn without_crashed_encoders<'a>(
    priority: &[&'a str],
    disabled: impl Fn(&str) -> bool,
) -> Vec<&'a str> {
    priority
        .iter()
        .copied()
        .filter(|name| {
            let skip = is_hardware_h264(name) && disabled(name);
            if skip {
                info!(encoder = %name, "Skipping hardware H264 encoder disabled after it crashed Cap");
            }
            !skip
        })
        .collect()
}

/// Some GPU driver stacks open a hardware H264 session successfully but then
/// emit zeroed YUV — rendered as a solid green (or black) recording — with no
/// error surfaced anywhere. Before committing a recording to a hardware
/// encoder, encode a short neutral-gray clip and decode it back with the
/// software decoder; if the gray does not survive the round trip, the
/// candidate is rejected and encoder selection falls through to the next one
/// (terminating at libx264, which never takes this path).
///
/// The Windows multi-vendor encoder/driver matrix (nvenc/amf/qsv/mf) and
/// Linux NVIDIA encoders are preflight-tested. VideoToolbox is a single-vendor
/// OS stack, and measured session creation alone costs ~1.6s — too much to
/// add to recording start for a failure mode never observed there. Results
/// are cached per everything that shapes the encode path (encoder, resolution,
/// input pixel format, frame rate, bitrate inputs, and the full option set)
/// so the cost is one-time per process, and `CAP_DISABLE_ENCODER_SELF_TEST=1`
/// bypasses the check as an escape hatch.
fn cached_hardware_self_test(
    codec: Codec,
    encoder_options: &Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    crf: Option<u8>,
) -> Result<(), String> {
    if !(cfg!(target_os = "windows")
        || (cfg!(target_os = "linux") && matches!(codec.name(), "h264_nvenc" | "h264_vaapi")))
    {
        return Ok(());
    }

    // The verdict depends on everything that shapes the encoder session:
    // options (which differ between recording and export), frame rate (the
    // keyframe interval), the input pixel format (it selects the negotiated
    // encode format), and the bitrate inputs — not just name and size.
    let key = format!(
        "{}|{}x{}|{:?}|{}/{}|{}|{:?}",
        codec.name(),
        output_width,
        output_height,
        input_config.pixel_format,
        input_config.frame_rate.numerator(),
        input_config.frame_rate.denominator(),
        bpp,
        crf,
    );
    cached_self_test(key, encoder_options, || {
        let started = std::time::Instant::now();
        let isolated = self_test_runs_isolated(codec.name())
            .then(|| {
                isolated_self_test::run(&isolated_self_test::Request::new(
                    codec.name(),
                    encoder_options,
                    input_config,
                    output_width,
                    output_height,
                    bpp,
                    crf,
                ))
            })
            .flatten();
        let is_isolated = isolated.is_some();
        let result = isolated.unwrap_or_else(|| {
            hardware_encoder_self_test(
                codec,
                clone_options(encoder_options),
                input_config,
                output_width,
                output_height,
                bpp,
                crf,
            )
        });
        debug!(
            encoder = %codec.name(),
            width = output_width,
            height = output_height,
            elapsed_ms = started.elapsed().as_millis(),
            ok = result.is_ok(),
            isolated = is_isolated,
            "Hardware H264 encoder self-test finished"
        );
        result
    })
}

/// FFmpeg's `h264_mf` loads whichever vendor's Media Foundation transform is
/// installed into this process, and Intel's faults instead of failing on
/// frame sizes it does not support (#4016, #3928), so its self-test runs in a
/// child process where a fault only fails the test. The other Windows
/// encoders keep testing in process: no report implicates them, and a child
/// process would add its start-up time to every recording start on their GPUs.
fn self_test_runs_isolated(codec_name: &str) -> bool {
    cfg!(target_os = "windows") && codec_name == "h264_mf"
}

fn cached_self_test(
    mut key: String,
    encoder_options: &Dictionary<'static>,
    run: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    use std::{
        collections::HashMap,
        fmt::Write,
        sync::{Mutex, OnceLock},
    };

    if std::env::var("CAP_DISABLE_ENCODER_SELF_TEST")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
    {
        return Ok(());
    }

    type Cache = Mutex<HashMap<String, Result<(), String>>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    for (k, v) in encoder_options.iter() {
        let _ = write!(key, "|{k}={v}");
    }
    if let Some(result) = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&key)
    {
        return result.clone();
    }

    let result = run();
    cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(key, result.clone());
    result
}

/// FFmpeg's `h264_mf` hands the transform a tightly packed system memory
/// frame at the exact output size, which Intel's transform reads past at
/// widths it does not support. FFmpeg's `h264_qsv` pads its surfaces itself.
fn unsupported_frame_size(codec_name: &str, width: u32, height: u32) -> Option<String> {
    if codec_name != "h264_mf" {
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        use std::sync::OnceLock;
        static FIRST_TRANSFORM: OnceLock<Option<String>> = OnceLock::new();
        let name = FIRST_TRANSFORM
            .get_or_init(cap_enc_mediafoundation::mft::first_hardware_h264_encoder_name)
            .as_deref()?;
        if cap_media_info::is_intel_h264_mft(name)
            && !cap_media_info::intel_h264_mft_accepts_frame_size(width, height)
        {
            return Some(format!("{name} does not take {width}x{height} frames"));
        }
    }
    let _ = (width, height);
    None
}

fn clone_options(options: &Dictionary<'static>) -> Dictionary<'static> {
    let mut copy = Dictionary::new();
    for (k, v) in options.iter() {
        copy.set(k, v);
    }
    copy
}

#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)]
fn open_d3d11_video_encoder(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    hw_frames: &D3D11HwFrames,
) -> Result<encoder::Video, H264EncoderError> {
    let thread_count = thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1);
    let mut encoder_ctx = context::Context::new_with_codec(codec);
    encoder_ctx.set_threading(Config::count(thread_count));
    let mut encoder = encoder_ctx.encoder().video()?;

    encoder.set_width(output_width);
    encoder.set_height(output_height);
    encoder.set_format(ffmpeg::format::Pixel::D3D11);
    encoder.set_time_base(input_config.time_base);
    encoder.set_frame_rate(Some(input_config.frame_rate));
    encoder.set_colorspace(color::Space::BT709);
    encoder.set_color_range(color::Range::MPEG);
    unsafe {
        (*encoder.as_mut_ptr()).color_primaries = ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*encoder.as_mut_ptr()).color_trc =
            ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        hw_frames.attach_to_encoder(encoder.as_mut_ptr());
    }

    let bitrate = get_bitrate(
        output_width,
        output_height,
        input_config.frame_rate.0 as f32 / input_config.frame_rate.1.max(1) as f32,
        bpp,
    );
    encoder.set_bit_rate(bitrate);
    encoder.set_max_bit_rate(bitrate * 3 / 2);

    Ok(encoder.open_as_with(codec, encoder_options)?)
}

#[cfg(target_os = "windows")]
fn cached_d3d11_hardware_self_test(
    codec: Codec,
    encoder_options: &Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    hw_frames: &D3D11HwFrames,
) -> Result<(), String> {
    let key = format!(
        "d3d11|{}|{}x{}|{}/{}|{}",
        codec.name(),
        output_width,
        output_height,
        input_config.frame_rate.numerator(),
        input_config.frame_rate.denominator(),
        bpp,
    );
    cached_self_test(key, encoder_options, || {
        let started = std::time::Instant::now();
        let result = d3d11_hardware_encoder_self_test(
            codec,
            clone_options(encoder_options),
            input_config,
            output_width,
            output_height,
            bpp,
            hw_frames,
        );
        debug!(
            encoder = %codec.name(),
            width = output_width,
            height = output_height,
            elapsed_ms = started.elapsed().as_millis(),
            ok = result.is_ok(),
            "D3D11 hardware H264 encoder self-test finished"
        );
        result
    })
}

fn drain_self_test_packets(encoder: &mut encoder::Video, packets: &mut Vec<ffmpeg::Packet>) {
    loop {
        let mut packet = ffmpeg::Packet::empty();
        if encoder.receive_packet(&mut packet).is_err() {
            break;
        }
        packets.push(packet);
    }
}

fn verify_self_test_packets(
    encoder: &encoder::Video,
    packets: &[ffmpeg::Packet],
) -> Result<(), String> {
    if packets.is_empty() {
        return Err("encoder produced no packets".to_string());
    }

    let decoder_codec = ffmpeg::codec::decoder::find(ffmpeg::codec::Id::H264)
        .ok_or_else(|| "no software H264 decoder available".to_string())?;
    let mut decoder_ctx = context::Context::new_with_codec(decoder_codec);
    // Hand over out-of-band SPS/PPS when the encoder produced extradata;
    // in-band parameter sets (the common case without GLOBAL_HEADER) decode
    // without it.
    unsafe {
        let enc = encoder.as_ptr();
        if !(*enc).extradata.is_null() && (*enc).extradata_size > 0 {
            let size = (*enc).extradata_size as usize;
            let buf =
                ffmpeg::ffi::av_mallocz(size + ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize)
                    .cast::<u8>();
            if !buf.is_null() {
                std::ptr::copy_nonoverlapping((*enc).extradata, buf, size);
                let dec = decoder_ctx.as_mut_ptr();
                (*dec).extradata = buf;
                (*dec).extradata_size = size as i32;
            }
        }
    }
    let mut decoder = decoder_ctx
        .decoder()
        .video()
        .map_err(|e| format!("test decoder open: {e}"))?;

    let mut decoded = frame::Video::empty();
    let mut decoded_count = 0usize;
    for packet in packets {
        if decoder.send_packet(packet).is_err() {
            continue;
        }
        while decoder.receive_frame(&mut decoded).is_ok() {
            decoded_count += 1;
            verify_neutral_gray(&decoded)?;
        }
    }
    let _ = decoder.send_eof();
    while decoder.receive_frame(&mut decoded).is_ok() {
        decoded_count += 1;
        verify_neutral_gray(&decoded)?;
    }

    if decoded_count == 0 {
        return Err(format!(
            "none of {} encoded packets decoded to a frame",
            packets.len()
        ));
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn d3d11_hardware_encoder_self_test(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    hw_frames: &D3D11HwFrames,
) -> Result<(), String> {
    let encoder = open_d3d11_video_encoder(
        codec,
        encoder_options,
        input_config,
        output_width,
        output_height,
        bpp,
        hw_frames,
    )
    .map_err(|e| format!("test encoder open: {e}"))?;

    let mut sw_frame = frame::Video::new(ffmpeg::format::Pixel::NV12, output_width, output_height);
    for i in 0..sw_frame.planes() {
        sw_frame.data_mut(i).fill(128);
    }
    let hw_frame = hw_frames
        .upload_software(&sw_frame)
        .map_err(|e| format!("upload: {e}"))?;
    run_self_test(encoder, HwUpload::default(), hw_frame, input_config, 4)
}

pub(crate) fn hardware_encoder_self_test(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bpp: f32,
    crf: Option<u8>,
) -> Result<(), String> {
    #[cfg(debug_assertions)]
    isolated_self_test::inject_fault(codec.name())?;

    // A throwaway encoder with production settings; frames are built directly
    // in the negotiated output format, so no converter is needed.
    let opened = open_video_encoder_inner(
        codec,
        encoder_options,
        input_config,
        output_width,
        output_height,
        bpp,
        true,
        crf,
        false,
    )
    .map_err(|e| format!("test encoder open: {e}"))?;
    // Mid-gray is neutral in both RGB (128,128,128) and YUV (Y=128, U=V=128)
    // representations, so filling every plane with 128 produces a valid gray
    // frame in any format the encoder negotiated.
    let mut test_frame = frame::Video::new(opened.output_format, output_width, output_height);
    for i in 0..test_frame.planes() {
        test_frame.data_mut(i).fill(128);
    }

    run_self_test(
        opened.encoder,
        opened.hw_upload,
        test_frame,
        input_config,
        8,
    )
}

fn run_self_test(
    mut encoder: encoder::Video,
    mut hw_upload: HwUpload,
    mut test_frame: frame::Video,
    input_config: &VideoInfo,
    frame_count: i64,
) -> Result<(), String> {
    let fps = {
        let num = input_config.frame_rate.numerator().max(1);
        let den = input_config.frame_rate.denominator().max(1);
        (f64::from(num) / f64::from(den)).max(1.0)
    };
    let pts_step = ((f64::from(input_config.time_base.denominator().max(1)) / fps) as i64).max(1);

    let mut packets = Vec::new();
    for i in 0..frame_count {
        test_frame.set_pts(Some(i * pts_step));
        let frame = hw_upload
            .frame(&test_frame)
            .map_err(|e| format!("upload: {e}"))?;
        encoder
            .send_frame(frame)
            .map_err(|e| format!("send_frame: {e}"))?;
        drain_self_test_packets(&mut encoder, &mut packets);
    }
    encoder.send_eof().map_err(|e| format!("send_eof: {e}"))?;
    drain_self_test_packets(&mut encoder, &mut packets);

    verify_self_test_packets(&encoder, &packets)
}

/// Asserts a decoded self-test frame still carries the neutral-gray content
/// that was encoded. A zeroed-YUV frame (Y=U=V=0, rendered green) or a black
/// frame (Y=16) fails by a wide margin; any functioning encoder reproduces a
/// flat gray I-frame nearly losslessly.
fn verify_neutral_gray(frame: &frame::Video) -> Result<(), String> {
    const TOLERANCE: f64 = 32.0;

    fn plane_mean(frame: &frame::Video, plane: usize, row_bytes: usize, rows: usize) -> f64 {
        let stride = frame.stride(plane);
        let data = frame.data(plane);
        let mut sum = 0u64;
        let mut count = 0u64;
        for row in 0..rows {
            let start = row * stride;
            let Some(slice) = data.get(start..start + row_bytes) else {
                break;
            };
            sum += slice.iter().map(|&b| u64::from(b)).sum::<u64>();
            count += row_bytes as u64;
        }
        if count == 0 {
            return f64::NAN;
        }
        sum as f64 / count as f64
    }

    let width = frame.width() as usize;
    let height = frame.height() as usize;
    let means: Vec<f64> = match frame.format() {
        format::Pixel::YUV420P | format::Pixel::YUVJ420P => vec![
            plane_mean(frame, 0, width, height),
            plane_mean(frame, 1, width.div_ceil(2), height.div_ceil(2)),
            plane_mean(frame, 2, width.div_ceil(2), height.div_ceil(2)),
        ],
        format::Pixel::NV12 => vec![
            plane_mean(frame, 0, width, height),
            plane_mean(frame, 1, width, height.div_ceil(2)),
        ],
        // Our encoders are configured for 8-bit 4:2:0; anything else decoding
        // out of the test stream is itself evidence the session is not doing
        // what was asked. Fail closed — the cost is falling back to the next
        // candidate, never accepting output we could not verify.
        other => {
            return Err(format!(
                "decoded self-test frame has unexpected pixel format {other:?}"
            ));
        }
    };

    for (plane, mean) in means.iter().enumerate() {
        if !mean.is_finite() || (mean - 128.0).abs() > TOLERANCE {
            return Err(format!(
                "decoded plane {plane} mean {mean:.1} deviates from neutral gray 128 \
                 (zeroed or corrupted encoder output)"
            ));
        }
    }

    Ok(())
}

fn rate_pixels_per_second(width: u32, height: u32, frame_rate: f32) -> f64 {
    // higher frame rates don't really need double the bitrate lets be real
    let frame_rate_multiplier = ((frame_rate as f64 - 30.0).max(0.0) * 0.6) + 30.0;
    let area = (width as f64) * (height as f64);
    area * frame_rate_multiplier
}

fn get_bitrate(width: u32, height: u32, frame_rate: f32, bpp: f32) -> usize {
    let pixels_per_second = rate_pixels_per_second(width, height, frame_rate);

    // 1 Gbit/s is far past any real H.264 stream; the cap keeps a hostile
    // bpp from overflowing the max-bitrate math below.
    ((pixels_per_second * bpp as f64) as usize).min(MAX_BITRATE)
}

const MAX_BITRATE: usize = 1_000_000_000;

#[cfg(test)]
mod self_test_tests {
    use super::*;

    fn yuv420p_frame(y: u8, u: u8, v: u8) -> frame::Video {
        let mut frame = frame::Video::new(format::Pixel::YUV420P, 64, 48);
        frame.data_mut(0).fill(y);
        frame.data_mut(1).fill(u);
        frame.data_mut(2).fill(v);
        frame
    }

    #[test]
    fn verifier_accepts_gray_and_rejects_zeroed_or_black() {
        assert!(verify_neutral_gray(&yuv420p_frame(128, 128, 128)).is_ok());
        assert!(verify_neutral_gray(&yuv420p_frame(120, 132, 125)).is_ok());
        // Zeroed YUV is what renders as the solid-green display.
        assert!(verify_neutral_gray(&yuv420p_frame(0, 0, 0)).is_err());
        // A black frame means the encoder dropped the content entirely.
        assert!(verify_neutral_gray(&yuv420p_frame(16, 128, 128)).is_err());
    }

    #[test]
    fn self_test_round_trip_passes_on_software_encoder() {
        ffmpeg::init().ok();
        let codec = encoder::find_by_name("libx264").expect("libx264 available");
        let mut options = Dictionary::new();
        options.set("preset", "ultrafast");

        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 160, 120, 30);
        hardware_encoder_self_test(codec, options, &config, 160, 120, 0.3, None)
            .expect("healthy encoder passes the round trip");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn videotoolbox_export_uses_the_default_keyframe_interval() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().ok();
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Nv12, 1920, 1080, 60);
        let videotoolbox_options = |is_export| {
            get_codec_and_options(
                &config,
                H264Preset::Medium,
                Some(&["h264_videotoolbox"]),
                is_export,
                None,
            )
            .into_iter()
            .find(|(codec, _)| codec.name() == "h264_videotoolbox")
            .expect("VideoToolbox encoder is available on macOS")
            .1
        };

        let export = videotoolbox_options(true);
        let expected = (DEFAULT_KEYFRAME_INTERVAL_SECS * 60).to_string();
        assert_eq!(export.get("g"), Some(expected.as_str()));

        let realtime = videotoolbox_options(false);
        assert_eq!(realtime.get("g"), None);
    }

    /// The order a Windows machine with an NVIDIA primary GPU uses, after
    /// Intel's Media Foundation encoder crashed the app.
    #[test]
    fn only_media_foundation_self_tests_in_a_child_process() {
        assert_eq!(
            self_test_runs_isolated("h264_mf"),
            cfg!(target_os = "windows")
        );
        for name in [
            "h264_nvenc",
            "h264_amf",
            "h264_qsv",
            "h264_videotoolbox",
            "h264_vaapi",
            "libx264",
        ] {
            assert!(!self_test_runs_isolated(name), "{name}");
        }
    }

    #[test]
    fn only_media_foundation_is_skipped_for_its_frame_size() {
        for name in ["h264_nvenc", "h264_amf", "h264_qsv", "libx264"] {
            assert_eq!(unsupported_frame_size(name, 1438, 812), None, "{name}");
        }
        if !cfg!(target_os = "windows") {
            assert_eq!(unsupported_frame_size("h264_mf", 1438, 812), None);
        }
    }

    /// A crashing Media Foundation self-test must fall back even when the
    /// machine has a working hardware transform at these odd sizes.
    #[cfg(all(target_os = "windows", debug_assertions))]
    #[test]
    fn media_foundation_self_test_fault_falls_back_to_libx264_at_odd_sizes() {
        // Keep the fault local to this test and its encoder children. CI also
        // runs this test with each fault mode explicitly selected.
        const FAULT: &str = "CAP_H264_SELF_TEST_FAULT";
        if std::env::var_os(FAULT).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(std::thread::current().name().unwrap())
                .env(FAULT, "abort:h264_mf")
                .status()
                .unwrap();
            assert!(status.success(), "fallback test failed: {status}");
            return;
        }

        crate::video::isolated_self_test::tests::register_test_host();
        for (width, height) in [(1438, 812), (1366, 768), (1448, 814)] {
            let config = VideoInfo {
                pixel_format: format::Pixel::NV12,
                width,
                height,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            };
            let mut encoder = H264EncoderBuilder::new(config)
                .with_encoder_priority_override(&["h264_mf", "libx264"])
                .build_standalone()
                .unwrap_or_else(|e| panic!("{width}x{height}: {e}"));
            assert_eq!(encoder.codec_name(), "libx264", "{width}x{height}");
            assert_eq!(
                (encoder.output_width(), encoder.output_height()),
                (width, height)
            );

            let mut packets = 0usize;
            for index in 0..10u64 {
                let mut frame = frame::Video::new(format::Pixel::NV12, width, height);
                for plane in 0..frame.planes() {
                    frame.data_mut(plane).fill(128);
                }
                encoder
                    .encode_frame(frame, Duration::from_millis(index * 33), |_| {
                        packets += 1;
                        Ok(())
                    })
                    .unwrap();
            }
            encoder
                .flush(|_| {
                    packets += 1;
                    Ok(())
                })
                .unwrap();
            assert!(packets >= 10, "{width}x{height}: {packets} packets");

            let (codec, options) = get_codec_and_options(
                &config,
                H264Preset::Ultrafast,
                Some(&["h264_mf"]),
                false,
                None,
            )
            .into_iter()
            .next()
            .expect("FFmpeg build has h264_mf");
            let reason =
                cached_hardware_self_test(codec, &options, &config, width, height, 0.3, None)
                    .unwrap_err();
            assert!(
                reason.starts_with("encoder crashed its isolated self-test process"),
                "{width}x{height}: {reason}"
            );
        }
    }

    #[test]
    fn a_crashed_hardware_encoder_falls_through_to_the_next_candidate() {
        let nvidia = ["h264_nvenc", "h264_mf", "h264_qsv", "h264_amf", "libx264"];
        let crashed = |names: &'static [&'static str]| move |name: &str| names.contains(&name);

        assert_eq!(without_crashed_encoders(&nvidia, crashed(&[])), nvidia);
        assert_eq!(
            without_crashed_encoders(&nvidia, crashed(&["h264_mf"])),
            ["h264_nvenc", "h264_qsv", "h264_amf", "libx264"]
        );
        assert_eq!(
            without_crashed_encoders(
                &nvidia,
                crashed(&["h264_nvenc", "h264_mf", "h264_qsv", "h264_amf"])
            ),
            ["libx264"]
        );
        // A bad stored list can never take the software encoder away.
        assert_eq!(
            without_crashed_encoders(&["h264_mf", "libx264"], crashed(&["libx264", "h264_mf"])),
            ["libx264"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_nvidia_device_prefers_nvenc_and_keeps_software_fallback() {
        assert_eq!(
            linux_encoder_priority(true, false),
            &["h264_nvenc", "libx264"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_amd_and_intel_gpus_encode_through_va_api() {
        assert_eq!(
            linux_encoder_priority(false, true),
            &["h264_vaapi", "libx264"]
        );
        // A hybrid laptop falls back to its integrated GPU before software.
        assert_eq!(
            linux_encoder_priority(true, true),
            &["h264_nvenc", "h264_vaapi", "libx264"]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_without_a_hardware_encoder_preserves_software_encoder() {
        assert_eq!(linux_encoder_priority(false, false), &["libx264"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_high_throughput_preserves_software_encoder() {
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 160, 120, 30);

        assert_eq!(
            get_encoder_priority_with_override(
                &config,
                H264Preset::HighThroughput,
                Some(linux_encoder_priority(true, true)),
                false,
            ),
            &["libx264"],
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_crf_preserves_software_encoder() {
        ffmpeg::init().ok();
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 160, 120, 30);
        let codecs = get_codec_and_options(
            &config,
            H264Preset::Ultrafast,
            Some(linux_encoder_priority(true, true)),
            true,
            Some(23),
        );

        assert_eq!(codecs.len(), 1);
        assert_eq!(codecs[0].0.name(), "libx264");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_nvenc_self_test_decodes_real_gray_frames_when_available() {
        if !std::path::Path::new("/dev/nvidiactl").exists() {
            return;
        }

        ffmpeg::init().ok();
        let Some(codec) = encoder::find_by_name("h264_nvenc") else {
            return;
        };
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 160, 120, 30);
        let options = get_codec_and_options(
            &config,
            H264Preset::Ultrafast,
            Some(&["h264_nvenc", "libx264"]),
            false,
            None,
        )
        .into_iter()
        .find(|(candidate, _)| candidate.name() == "h264_nvenc")
        .expect("available NVENC encoder is configured")
        .1;

        cached_hardware_self_test(codec, &options, &config, 160, 120, 0.3, None)
            .expect("real NVIDIA hardware preserves neutral gray through encode and decode");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_vaapi_self_test_decodes_real_gray_frames_when_available() {
        if super::super::vaapi::render_nodes().is_empty() {
            return;
        }

        ffmpeg::init().ok();
        let Some(codec) = encoder::find_by_name("h264_vaapi") else {
            return;
        };
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 640, 360, 30);
        let options = get_codec_and_options(
            &config,
            H264Preset::Ultrafast,
            Some(&["h264_vaapi", "libx264"]),
            false,
            None,
        )
        .into_iter()
        .find(|(candidate, _)| candidate.name() == "h264_vaapi")
        .expect("available VA-API encoder is configured")
        .1;
        // Only hardware that opens an H264 encoder is tested (a render node
        // can be inaccessible, render-only, or lack its VA-API driver), but
        // one that opens must keep the gray.
        if open_video_encoder_inner(
            codec,
            clone_options(&options),
            &config,
            640,
            360,
            0.3,
            true,
            None,
            false,
        )
        .is_err()
        {
            return;
        }

        cached_hardware_self_test(codec, &options, &config, 640, 360, 0.3, None)
            .expect("a VA-API GPU preserves neutral gray through upload, encode and decode");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod video_encoder_choice_tests {
    use super::*;

    const SIZES: &[(u32, u32)] = &[
        (1280, 720),
        (1920, 1080),
        (2560, 1440),
        (2880, 1864),
        (3024, 1964),
        (3456, 2234),
        (3840, 2160),
        (5120, 2880),
    ];
    const RATES: &[u32] = &[24, 30, 60, 90, 120, 144, 165, 180, 240];
    const PRESETS: &[H264Preset] = &[
        H264Preset::Ultrafast,
        H264Preset::Medium,
        H264Preset::HighThroughput,
    ];

    type Entries = Vec<(String, String)>;

    fn entries(options: &Dictionary<'static>) -> Entries {
        options
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    fn literal(pairs: &[(&str, &str)]) -> Entries {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    fn builder(
        width: u32,
        height: u32,
        fps: u32,
        preset: H264Preset,
        is_export: bool,
        choice: VideoEncoderChoice,
    ) -> H264EncoderBuilder {
        let builder = H264EncoderBuilder::new(VideoInfo::from_raw(
            cap_media_info::RawVideoFormat::Nv12,
            width,
            height,
            fps,
        ))
        .with_preset(preset)
        .with_video_encoder(choice);
        if is_export {
            builder.with_export_settings()
        } else {
            builder
        }
    }

    fn plan(builder: &H264EncoderBuilder) -> Option<(VideoToolboxHwInputSession, Entries)> {
        let session = builder.videotoolbox_hw_input_session().ok()?;
        let options = builder.videotoolbox_hw_input_options(session).unwrap();
        Some((session, entries(&options)))
    }

    fn todays_plan(builder: &H264EncoderBuilder) -> Option<Entries> {
        if force_software_encoder()
            || requires_software_encoder(&builder.input_config, builder.preset, builder.is_export)
            || builder.crf.is_some()
        {
            return None;
        }
        get_codec_and_options(
            &builder.input_config,
            builder.preset,
            Some(&["h264_videotoolbox"]),
            builder.is_export,
            None,
        )
        .into_iter()
        .next()
        .map(|(_, options)| entries(&options))
    }

    #[test]
    fn automatic_matches_todays_zero_copy_choice_and_options() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().unwrap();
        let realtime = literal(&[
            ("realtime", "true"),
            ("prio_speed", "true"),
            ("profile", "main"),
        ]);
        for (width, height, fps, expected) in [
            (1920, 1080, 60, Some(&realtime)),
            (1920, 1080, 165, Some(&realtime)),
            (1920, 1080, 180, None),
            (2560, 1440, 120, Some(&realtime)),
            (2560, 1440, 144, None),
            (3024, 1964, 90, Some(&realtime)),
            (3024, 1964, 120, None),
            (3840, 2160, 30, Some(&realtime)),
            (3840, 2160, 60, None),
        ] {
            let automatic = builder(
                width,
                height,
                fps,
                H264Preset::Ultrafast,
                false,
                VideoEncoderChoice::Automatic,
            );
            assert_eq!(
                plan(&automatic),
                expected.map(|options| (VideoToolboxHwInputSession::Realtime, options.clone())),
                "{width}x{height}@{fps}"
            );
        }

        for &(width, height) in SIZES {
            for &fps in RATES {
                for &preset in PRESETS {
                    for is_export in [false, true] {
                        let automatic = builder(
                            width,
                            height,
                            fps,
                            preset,
                            is_export,
                            VideoEncoderChoice::Automatic,
                        );
                        let case = format!("{width}x{height}@{fps} {preset:?} export={is_export}");
                        assert_eq!(
                            plan(&automatic),
                            todays_plan(&automatic)
                                .map(|options| (VideoToolboxHwInputSession::Realtime, options)),
                            "{case}"
                        );
                        let crf = automatic.with_crf(18);
                        assert_eq!(plan(&crf), None, "{case} crf");
                    }
                }
            }
        }
    }

    #[test]
    fn hardware_changes_only_recordings_past_the_estimated_ceiling() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().unwrap();
        let non_realtime = literal(&[
            ("realtime", "false"),
            ("prio_speed", "true"),
            ("profile", "main"),
        ]);
        let mut past_ceiling = 0;
        for &(width, height) in SIZES {
            for &fps in RATES {
                for &preset in PRESETS {
                    for is_export in [false, true] {
                        let case = format!("{width}x{height}@{fps} {preset:?} export={is_export}");
                        let automatic = builder(
                            width,
                            height,
                            fps,
                            preset,
                            is_export,
                            VideoEncoderChoice::Automatic,
                        );
                        let hardware = builder(
                            width,
                            height,
                            fps,
                            preset,
                            is_export,
                            VideoEncoderChoice::Hardware,
                        );
                        let expected = match plan(&automatic) {
                            Some(today) => Some(today),
                            None if preset == H264Preset::HighThroughput => None,
                            None => {
                                past_ceiling += 1;
                                assert!(!is_export, "{case}");
                                Some((
                                    VideoToolboxHwInputSession::NonRealtime,
                                    non_realtime.clone(),
                                ))
                            }
                        };
                        assert_eq!(plan(&hardware), expected, "{case}");
                        assert_eq!(plan(&hardware.with_crf(18)), None, "{case} crf");
                    }
                }
            }
        }
        assert!(past_ceiling > 0);
    }

    #[test]
    fn automatic_never_opens_the_session_that_can_switch_to_software() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().unwrap();
        for &(width, height) in SIZES {
            for &fps in RATES {
                for &preset in PRESETS {
                    for is_export in [false, true] {
                        let automatic = builder(
                            width,
                            height,
                            fps,
                            preset,
                            is_export,
                            VideoEncoderChoice::Automatic,
                        );
                        assert_ne!(
                            plan(&automatic).map(|(session, _)| session),
                            Some(VideoToolboxHwInputSession::NonRealtime),
                            "{width}x{height}@{fps} {preset:?} export={is_export}"
                        );
                    }
                }
            }
        }
    }

    fn session_settings(encoder: &H264Encoder) -> (i64, i64, i64) {
        let mut realtime = -1;
        unsafe {
            let context = encoder.encoder.as_ptr();
            assert!(
                ffmpeg::ffi::av_opt_get_int(
                    (*context).priv_data,
                    c"realtime".as_ptr(),
                    0,
                    &mut realtime
                ) >= 0
            );
            ((*context).bit_rate, (*context).rc_max_rate, realtime)
        }
    }

    #[test]
    fn hardware_opens_videotoolbox_past_the_ceiling_without_a_peak_bitrate() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let open = |fps: u32, choice: VideoEncoderChoice| {
            let path = directory.path().join(format!("{fps}-{choice:?}.mp4"));
            let mut output = format::output_as(&path, "mp4").unwrap();
            builder(1920, 1080, fps, H264Preset::Ultrafast, false, choice)
                .build_videotoolbox_hw_input(&mut output)
        };
        let bitrate =
            |fps: u32| get_bitrate(1920, 1080, fps as f32, H264EncoderBuilder::QUALITY_BPP) as i64;

        let within = match open(60, VideoEncoderChoice::Automatic) {
            Ok(encoder) => encoder,
            Err(error) => {
                assert!(
                    std::env::var_os("CAP_REQUIRE_VIDEOTOOLBOX").is_none(),
                    "zero-copy VideoToolbox input is required but unavailable: {error}"
                );
                eprintln!("skipped: zero-copy VideoToolbox input unavailable");
                return;
            }
        };
        let limited = (bitrate(60), bitrate(60) * 3 / 2, 1);
        assert_eq!(session_settings(&within), limited);
        drop(within);
        let hardware_within = open(60, VideoEncoderChoice::Hardware).unwrap();
        assert_eq!(session_settings(&hardware_within), limited);
        drop(hardware_within);

        assert!(matches!(
            open(180, VideoEncoderChoice::Automatic),
            Err(H264EncoderError::VideoToolboxHwInput(_))
        ));
        let mut past = open(180, VideoEncoderChoice::Hardware).unwrap();
        assert_eq!(past.codec_name(), "h264_videotoolbox");
        assert!(past.is_videotoolbox_hw_input());
        assert_eq!(session_settings(&past), (bitrate(180), 0, 0));

        let mut gray = frame::Video::new(format::Pixel::NV12, 1920, 1080);
        gray.data_mut(0).fill(128);
        gray.data_mut(1).fill(128);
        let mut sink = crate::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        let frames = 60u64;
        for index in 0..frames {
            let pixel_buffer = past.test_videotoolbox_frame(&gray);
            past.queue_frame_to(
                pixel_buffer,
                Duration::from_nanos(index * 1_000_000_000 / 180),
                &mut sink,
            )
            .unwrap();
        }
        past.flush_to(&mut sink).unwrap();
        assert_eq!(sink.take().len() as u64, frames);
    }

    #[test]
    fn software_input_path_is_unchanged_by_the_hardware_choice() {
        if force_software_encoder() {
            return;
        }
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        for choice in [VideoEncoderChoice::Automatic, VideoEncoderChoice::Hardware] {
            let mut output =
                format::output_as(&directory.path().join(format!("{choice:?}.mp4")), "mp4")
                    .unwrap();
            let encoder = H264EncoderBuilder::new(VideoInfo::from_raw(
                cap_media_info::RawVideoFormat::Bgra,
                1920,
                1080,
                180,
            ))
            .with_video_encoder(choice)
            .build(&mut output)
            .unwrap();
            assert_eq!(encoder.codec_name(), "libx264", "{choice:?}");
        }
    }
}

#[cfg(test)]
mod rgb_color_tests {
    use super::super::colour::is_rgb;
    use super::*;

    const COLORS: [[u8; 3]; 6] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [0, 0, 0],
        [255, 255, 255],
        [128, 128, 128],
    ];

    fn open(input: format::Pixel, scale: u32, external: bool) -> OpenedVideoEncoder {
        ffmpeg::init().unwrap();
        let config = VideoInfo::from_raw_ffmpeg(input, 192, 64, 30);
        let mut options = Dictionary::new();
        options.set("preset", "ultrafast");
        options.set("tune", "zerolatency");
        options.set("crf", "18");
        open_video_encoder(
            encoder::find_by_name("libx264").expect("libx264 available"),
            options,
            &config,
            192 / scale,
            64 / scale,
            0.3,
            external,
            Some(18),
        )
        .unwrap()
    }

    fn rgb_bars(format: format::Pixel) -> frame::Video {
        let mut frame = frame::Video::new(format, 192, 64);
        let stride = frame.stride(0);
        let channels = if format == format::Pixel::RGB24 { 3 } else { 4 };
        for y in 0..64 {
            for x in 0..192 {
                let [red, green, blue] = COLORS[x / 32];
                let offset = y * stride + x * channels;
                let bytes = frame.data_mut(0);
                match format {
                    format::Pixel::RGB24 => {
                        bytes[offset..offset + 3].copy_from_slice(&[red, green, blue]);
                    }
                    format::Pixel::RGBA => {
                        bytes[offset..offset + 4].copy_from_slice(&[red, green, blue, 255]);
                    }
                    format::Pixel::BGRA | format::Pixel::BGRZ => {
                        bytes[offset..offset + 4].copy_from_slice(&[blue, green, red, 255]);
                    }
                    _ => panic!("unexpected test RGB format"),
                }
            }
        }
        frame
    }

    fn receive_packets(encoder: &mut encoder::Video, packets: &mut Vec<ffmpeg::Packet>) {
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match encoder.receive_packet(&mut packet) {
                Ok(()) => packets.push(packet),
                Err(ffmpeg::Error::Eof) => break,
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                Err(error) => panic!("receive encoded packet: {error}"),
            }
        }
    }

    fn receive_frames(decoder: &mut ffmpeg::decoder::Video, frames: &mut Vec<frame::Video>) {
        loop {
            let mut frame = frame::Video::empty();
            match decoder.receive_frame(&mut frame) {
                Ok(()) => frames.push(frame),
                Err(ffmpeg::Error::Eof) => break,
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                Err(error) => panic!("receive decoded frame: {error}"),
            }
        }
    }

    fn decoded_rgb(opened: &mut OpenedVideoEncoder, input: &frame::Video) -> frame::Video {
        let mut yuv = frame::Video::empty();
        opened
            .converter
            .as_mut()
            .unwrap()
            .run(input, &mut yuv)
            .unwrap();
        assert_eq!(yuv.format(), format::Pixel::YUV420P);
        let expected_luma = [63u8, 173, 32, 16, 235, 126];
        for (index, expected) in expected_luma.into_iter().enumerate() {
            let x = (index * 2 + 1) * yuv.width() as usize / 12;
            let y = yuv.height() as usize / 2;
            let actual = yuv.data(0)[y * yuv.stride(0) + x];
            assert!(
                actual.abs_diff(expected) <= 2,
                "limited BT709 luma patch {index}: {actual} vs {expected}"
            );
        }
        yuv.set_pts(Some(0));
        opened.encoder.send_frame(&yuv).unwrap();
        let mut packets = Vec::new();
        receive_packets(&mut opened.encoder, &mut packets);
        opened.encoder.send_eof().unwrap();
        receive_packets(&mut opened.encoder, &mut packets);
        assert!(!packets.is_empty());

        let codec = ffmpeg::decoder::find(ffmpeg::codec::Id::H264).unwrap();
        let mut decoder = context::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let mut frames = Vec::new();
        for packet in packets {
            decoder.send_packet(&packet).unwrap();
            receive_frames(&mut decoder, &mut frames);
        }
        decoder.send_eof().unwrap();
        receive_frames(&mut decoder, &mut frames);
        assert_eq!(frames.len(), 1);
        let decoded = frames.pop().unwrap();
        assert_eq!(decoded.color_space(), color::Space::BT709);
        assert_eq!(decoded.color_range(), color::Range::MPEG);
        let mut converter = ffmpeg::software::scaling::Context::get(
            decoded.format(),
            decoded.width(),
            decoded.height(),
            format::Pixel::RGB24,
            decoded.width(),
            decoded.height(),
            ffmpeg::software::scaling::Flags::BILINEAR,
        )
        .unwrap();
        unsafe {
            let coefficients = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
            assert!(
                ffmpeg::ffi::sws_setColorspaceDetails(
                    converter.as_mut_ptr(),
                    coefficients,
                    0,
                    coefficients,
                    1,
                    0,
                    1 << 16,
                    1 << 16,
                ) >= 0
            );
        }
        let mut rgb = frame::Video::empty();
        converter.run(&decoded, &mut rgb).unwrap();
        rgb
    }

    #[test]
    fn rgb_software_conversion_matches_declared_bt709_through_encode_decode() {
        for format in [
            format::Pixel::RGB24,
            format::Pixel::RGBA,
            format::Pixel::BGRA,
            format::Pixel::BGRZ,
        ] {
            for scale in [1, 2] {
                let mut opened = open(format, scale, false);
                let decoded = decoded_rgb(&mut opened, &rgb_bars(format));
                for (index, expected) in COLORS.iter().enumerate() {
                    let x = (index * 2 + 1) * decoded.width() as usize / 12;
                    let y = decoded.height() as usize / 2;
                    let offset = y * decoded.stride(0) + x * 3;
                    for (actual, expected) in
                        decoded.data(0)[offset..offset + 3].iter().zip(expected)
                    {
                        assert!(
                            actual.abs_diff(*expected) <= 4,
                            "RGB round trip {format:?} scale {scale} patch {index}: {actual} vs {expected}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn external_rgb_conversion_still_skips_internal_scaler() {
        let opened = open(format::Pixel::BGRA, 1, true);
        assert_eq!(opened.output_format, format::Pixel::YUV420P);
        assert!(opened.converter.is_none());
        assert!(opened.converted_frame_pool.is_none());
    }

    #[test]
    fn rgb_software_nv12_conversion_uses_bt709_limited_luma() {
        ffmpeg::init().unwrap();
        let mut converter = ffmpeg::software::scaling::Context::get(
            format::Pixel::BGRA,
            192,
            64,
            format::Pixel::NV12,
            192,
            64,
            ffmpeg::software::scaling::Flags::FAST_BILINEAR,
        )
        .unwrap();
        configure_rgb_converter(&mut converter, format::Pixel::BGRA, format::Pixel::NV12).unwrap();
        let mut output = frame::Video::empty();
        converter
            .run(&rgb_bars(format::Pixel::BGRA), &mut output)
            .unwrap();
        for (index, expected) in [63u8, 173, 32, 16, 235, 126].into_iter().enumerate() {
            let actual = output.data(0)[32 * output.stride(0) + index * 32 + 16];
            assert!(actual.abs_diff(expected) <= 2);
        }
    }

    #[test]
    fn rgb_to_rgb_conversion_preserves_channel_values() {
        ffmpeg::init().unwrap();
        let mut converter = ffmpeg::software::scaling::Context::get(
            format::Pixel::BGRA,
            192,
            64,
            format::Pixel::RGB24,
            192,
            64,
            ffmpeg::software::scaling::Flags::FAST_BILINEAR,
        )
        .unwrap();
        configure_rgb_converter(&mut converter, format::Pixel::BGRA, format::Pixel::RGB24).unwrap();
        let mut output = frame::Video::empty();
        converter
            .run(&rgb_bars(format::Pixel::BGRA), &mut output)
            .unwrap();
        for (index, expected) in COLORS.iter().enumerate() {
            let offset = 32 * output.stride(0) + (index * 32 + 16) * 3;
            assert_eq!(&output.data(0)[offset..offset + 3], expected);
        }
    }

    #[test]
    fn existing_yuv_input_selection_and_scaling_are_unchanged() {
        let opened = open(format::Pixel::YUV420P, 1, false);
        assert_eq!(opened.output_format, format::Pixel::YUV420P);
        assert!(opened.converter.is_none());
        let mut scaled = open(format::Pixel::YUV420P, 2, false);
        assert_eq!(scaled.output_format, format::Pixel::YUV420P);
        let mut original = ffmpeg::software::scaling::Context::get(
            format::Pixel::YUV420P,
            192,
            64,
            format::Pixel::YUV420P,
            96,
            32,
            ffmpeg::software::scaling::Flags::BICUBIC,
        )
        .unwrap();
        let mut input = frame::Video::new(format::Pixel::YUV420P, 192, 64);
        for plane in 0..input.planes() {
            for (index, byte) in input.data_mut(plane).iter_mut().enumerate() {
                *byte = ((index + plane * 37) % 256) as u8;
            }
        }
        let mut expected = frame::Video::empty();
        let mut actual = frame::Video::empty();
        original.run(&input, &mut expected).unwrap();
        scaled
            .converter
            .as_mut()
            .unwrap()
            .run(&input, &mut actual)
            .unwrap();
        for plane in 0..actual.planes() {
            let width = actual.plane_width(plane) as usize;
            for row in 0..actual.plane_height(plane) as usize {
                let actual_offset = row * actual.stride(plane);
                let expected_offset = row * expected.stride(plane);
                assert_eq!(
                    &actual.data(plane)[actual_offset..actual_offset + width],
                    &expected.data(plane)[expected_offset..expected_offset + width],
                );
            }
        }
    }

    #[test]
    fn queue_frame_to_bgrz_flat_red_decodes_as_bt709() {
        ffmpeg::init().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("bgrz.mp4");
        let mut output = format::output_as(&path, "mp4").unwrap();
        let info = VideoInfo::from_raw_ffmpeg(format::Pixel::BGRZ, 64, 64, 30);
        let mut encoder = H264Encoder::builder(info)
            .with_preset(H264Preset::Ultrafast)
            .with_crf(18)
            .with_encoder_priority_override(&["libx264"])
            .build(&mut output)
            .unwrap();
        let mut frame = frame::Video::new(format::Pixel::BGRZ, 64, 64);
        for y in 0..64 {
            let stride = frame.stride(0);
            for x in 0..64 {
                let offset = y * stride + x * 4;
                frame.data_mut(0)[offset..offset + 4].copy_from_slice(&[40, 40, 220, 255]);
            }
        }
        let mut sink = crate::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        encoder
            .queue_frame_to(frame, Duration::ZERO, &mut sink)
            .unwrap();
        encoder.flush_to(&mut sink).unwrap();
        let packets = sink.take();
        assert!(!packets.is_empty());

        let codec = ffmpeg::decoder::find(ffmpeg::codec::Id::H264).unwrap();
        let mut decoder = context::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let mut frames = Vec::new();
        for packet in &packets {
            decoder.send_packet(packet).unwrap();
            receive_frames(&mut decoder, &mut frames);
        }
        decoder.send_eof().unwrap();
        receive_frames(&mut decoder, &mut frames);
        assert_eq!(frames.len(), 1);
        let decoded = &frames[0];
        assert_eq!(decoded.color_space(), color::Space::BT709);
        assert_eq!(decoded.color_range(), color::Range::MPEG);
        let y = decoded.data(0)[32 * decoded.stride(0) + 32];
        assert!(
            y.abs_diff(83) <= 2,
            "decoded luma {y} is not limited BT.709 red"
        );
    }

    #[test]
    fn rgb_classification_does_not_treat_yuv_or_hardware_as_rgb() {
        for format in [
            format::Pixel::RGB24,
            format::Pixel::BGRA,
            format::Pixel::BGRZ,
        ] {
            assert!(is_rgb(format));
        }
        for format in [
            format::Pixel::YUV420P,
            format::Pixel::NV12,
            format::Pixel::GRAY8,
            format::Pixel::CUDA,
            format::Pixel::None,
        ] {
            assert!(!is_rgb(format));
        }
    }
}

#[cfg(test)]
mod video_bitrate_tests {
    use super::*;

    fn within_tolerance(actual: usize, target: usize) -> bool {
        actual >= target && actual - target <= target / 1_000_000 + 1
    }

    #[test]
    fn no_video_bitrate_leaves_every_tier_unchanged() {
        let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, 1920, 1080, 60);
        for bpp in [
            H264EncoderBuilder::QUALITY_BPP,
            H264EncoderBuilder::QUALITY_BPP * 0.5,
            H264EncoderBuilder::ULTRA_BPP,
            H264EncoderBuilder::INSTANT_MODE_BPP,
        ] {
            for output_size in [None, Some((1280, 720))] {
                assert_eq!(
                    H264EncoderBuilder::bpp_for_video_bitrate(bpp, None, &config, output_size)
                        .to_bits(),
                    bpp.to_bits()
                );
            }
        }
    }

    #[test]
    fn video_bitrate_becomes_the_encoder_target() {
        for (width, height) in [
            (1920, 1080),
            (2560, 1440),
            (3024, 1964),
            (3840, 2160),
            (1279, 719),
        ] {
            for fps in [24, 30, 60, 120, 144, 165, 240] {
                let config =
                    VideoInfo::from_raw(cap_media_info::RawVideoFormat::Bgra, width, height, fps);
                for output_size in [None, Some((width / 2, height / 2))] {
                    for target in [
                        2_000_000u32,
                        8_000_000,
                        30_000_000,
                        100_000_000,
                        400_000_000,
                    ] {
                        let bpp = H264EncoderBuilder::bpp_for_video_bitrate(
                            H264EncoderBuilder::QUALITY_BPP,
                            Some(target),
                            &config,
                            output_size,
                        );
                        let (out_width, out_height) = output_size.unwrap_or((width, height));
                        let actual =
                            H264EncoderBuilder::bitrate_for(out_width, out_height, fps as f32, bpp);
                        assert!(
                            within_tolerance(actual, target as usize),
                            "{width}x{height}@{fps} -> {output_size:?}: {actual} for {target}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn software_encoder_is_configured_with_the_video_bitrate() {
        ffmpeg::init().ok();
        for (fps, target) in [(60, 12_000_000u32), (240, 45_000_000)] {
            let config = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Nv12, 1280, 720, fps);
            let bpp = H264EncoderBuilder::bpp_for_video_bitrate(
                H264EncoderBuilder::QUALITY_BPP,
                Some(target),
                &config,
                None,
            );
            let encoder = H264EncoderBuilder::new(config)
                .with_bpp(bpp)
                .build_software_detached()
                .expect("libx264 opens");
            assert!(
                within_tolerance(encoder.bit_rate() as usize, target as usize),
                "{fps} fps: {}",
                encoder.bit_rate()
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn d3d11_hw_input_rejects_crf_and_zero_dimensions() {
        ffmpeg::init().ok();
        let dir = tempfile::tempdir().unwrap();
        let mut output = format::output_as(&dir.path().join("out.mp4"), "mp4").unwrap();
        let noop_device = || std::ptr::null_mut();

        let rgba_info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 1280, 720, 60);
        let err = unsafe {
            H264EncoderBuilder::new(rgba_info)
                .with_crf(23)
                .build_d3d11_hw_input(&mut output, noop_device, Box::new(()))
        };
        assert!(matches!(err, Err(H264EncoderError::D3D11HwInput(_))));

        let zero_info = VideoInfo::from_raw(cap_media_info::RawVideoFormat::Rgba, 0, 720, 60);
        let err = unsafe {
            H264EncoderBuilder::new(zero_info).build_d3d11_hw_input(
                &mut output,
                noop_device,
                Box::new(()),
            )
        };
        assert!(matches!(
            err,
            Err(H264EncoderError::InvalidOutputDimensions { .. })
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn d3d11_hw_encoder_wraps_24_distinct_surfaces_and_flushes() {
        use std::collections::HashSet;
        use std::ffi::c_void;
        use std::ptr::{null, null_mut};
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        ffmpeg::init().ok();
        const SLOTS: usize = 24;
        const ZERO_COPY_FRAMES: usize = 32;
        const WIDTH: u32 = 640;
        const HEIGHT: u32 = 360;

        struct SlotLease(Arc<AtomicBool>);
        impl Drop for SlotLease {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }

        let mut raw_device_ctx: *mut ffmpeg::sys::AVBufferRef = null_mut();
        let ret = unsafe {
            ffmpeg::sys::av_hwdevice_ctx_create(
                &mut raw_device_ctx,
                ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
                null(),
                null_mut(),
                0,
            )
        };
        if ret < 0 || raw_device_ctx.is_null() {
            eprintln!("no D3D11VA device available ({ret}), skipping");
            return;
        }
        let frames = unsafe {
            D3D11HwFrames::from_initialized_device(raw_device_ctx, Box::new(()), WIDTH, HEIGHT)
        }
        .unwrap();
        let raw_device = frames.device_ptr();
        assert!(!raw_device.is_null());

        let mut slot_frames = Vec::with_capacity(SLOTS);
        let mut slot_textures = Vec::with_capacity(SLOTS);
        let mut unique_ptrs = HashSet::new();
        for i in 0..SLOTS {
            let mut sw = frame::Video::new(ffmpeg::format::Pixel::NV12, WIDTH, HEIGHT);
            sw.data_mut(0).fill((32 + i * 7) as u8);
            sw.data_mut(1).fill(128);
            let hw = frames.upload_software(&sw).unwrap();
            unsafe {
                let tex = (*hw.as_ptr()).data[0].cast::<c_void>();
                let idx = (*hw.as_ptr()).data[1];
                assert!(!tex.is_null());
                assert!(idx.is_null(), "initial_pool_size=0 allocates array index 0");
                assert!(unique_ptrs.insert(tex as usize));
                slot_textures.push(tex);
            }
            slot_frames.push(hw);
        }

        let busy: Vec<Arc<AtomicBool>> = (0..SLOTS)
            .map(|_| Arc::new(AtomicBool::new(false)))
            .collect();
        let owner = Box::new((slot_frames, frames));

        let dir = tempfile::tempdir().unwrap();
        let mp4_path = dir.path().join("d3d11-wrap.mp4");
        let mut output = format::output_as(&mp4_path, "mp4").unwrap();
        let mut video_info =
            VideoInfo::from_raw(cap_media_info::RawVideoFormat::Nv12, WIDTH, HEIGHT, 60);
        video_info.time_base = ffmpeg::Rational(1, 60);

        let encoder_res = unsafe {
            H264EncoderBuilder::new(video_info)
                .with_export_priority()
                .with_export_settings()
                .build_d3d11_hw_input(
                    &mut output,
                    || {
                        // AddRef raw_device via COM IUnknown vtable slot 1 so
                        // AVHWDeviceContext receives its own COM reference.
                        let vtbl = *(raw_device
                            as *const *const unsafe extern "system" fn(*mut c_void) -> u32);
                        (*vtbl.add(1))(raw_device);
                        raw_device
                    },
                    owner,
                )
        };
        let mut encoder = match encoder_res {
            Ok(enc) => enc,
            Err(err) => {
                eprintln!("D3D11 HW encoder unavailable on this host ({err}), skipping");
                return;
            }
        };

        output.write_header().unwrap();
        let mut converted: Option<frame::Video> = None;

        // Device mismatch must be rejected before wrapping.
        let fake_device = (raw_device as usize).wrapping_add(16) as *mut c_void;
        assert!(
            unsafe { encoder.wrap_d3d11_texture(fake_device, slot_textures[0], Box::new(())) }
                .is_err(),
            "wrapping a texture from a different ID3D11Device must fail"
        );

        // Submit 32 frames across 24 distinct surfaces so the ring wraps while
        // the real hardware encoder retains B-frames/DPB references.
        let mut next_slot = 0usize;
        for frame_idx in 0..ZERO_COPY_FRAMES {
            let mut acquired = None;
            for offset in 0..SLOTS {
                let candidate = (next_slot + offset) % SLOTS;
                if busy[candidate]
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    next_slot = (candidate + 1) % SLOTS;
                    acquired = Some(candidate);
                    break;
                }
            }
            let slot_idx = acquired
                .unwrap_or_else(|| panic!("all {SLOTS} slots remained busy at frame {frame_idx}"));
            let lease = SlotLease(Arc::clone(&busy[slot_idx]));
            let mut hw_frame = unsafe {
                encoder
                    .wrap_d3d11_texture(raw_device, slot_textures[slot_idx], Box::new(lease))
                    .unwrap()
            };
            hw_frame.set_pts(Some(frame_idx as i64));
            encoder
                .queue_frame_reusable(&mut hw_frame, &mut converted, Duration::MAX, &mut output)
                .unwrap();
        }

        encoder.flush(&mut output).unwrap();
        output.write_trailer().unwrap();
        let in_codec = encoder.base.frames_in_codec();
        drop(encoder);
        drop(output);

        for (i, flag) in busy.iter().enumerate() {
            assert!(
                !flag.load(Ordering::Acquire),
                "slot {i} lease leaked after encoder flush and drop"
            );
        }

        // Decode the encoded MP4 back and verify every wrapped ring frame
        // decodes cleanly.
        let mut input = format::input(&mp4_path).unwrap();
        let stream = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .expect("video stream");
        let stream_index = stream.index();
        let mut decoder = context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        let mut decoded = frame::Video::empty();
        let mut packet_count = 0usize;
        let mut decoded_luma = Vec::with_capacity(ZERO_COPY_FRAMES);
        for (s, packet) in input.packets() {
            if s.index() == stream_index {
                packet_count += 1;
                decoder.send_packet(&packet).unwrap();
                while decoder.receive_frame(&mut decoded).is_ok() {
                    decoded_luma.push(decoded.data(0)[0]);
                }
            }
        }
        decoder.send_eof().unwrap();
        while decoder.receive_frame(&mut decoded).is_ok() {
            decoded_luma.push(decoded.data(0)[0]);
        }
        assert_eq!(in_codec, 0);
        assert_eq!(packet_count, ZERO_COPY_FRAMES);
        assert_eq!(decoded_luma.len(), ZERO_COPY_FRAMES);
        assert!(decoded_luma[0].abs_diff(32) <= 2);
        assert!(decoded_luma[SLOTS].abs_diff(32) <= 2);
    }
}
