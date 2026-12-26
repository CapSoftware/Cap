use ffmpeg::{
    codec as avcodec,
    format::{self as avformat, context::input::PacketIter},
    frame as avframe,
    sys::{AVHWDeviceType, EAGAIN},
    util as avutil,
};
use ffmpeg_hw_device::{CodecContextExt, HwDevice};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tracing::*;

#[derive(Debug, Clone)]
pub struct HwDecoderCapabilities {
    pub max_width: u32,
    pub max_height: u32,
    pub supports_hw_decode: bool,
}

impl Default for HwDecoderCapabilities {
    fn default() -> Self {
        Self {
            max_width: 8192,
            max_height: 8192,
            supports_hw_decode: true,
        }
    }
}

static HW_CAPABILITIES: OnceLock<HwDecoderCapabilities> = OnceLock::new();

#[cfg(target_os = "windows")]
fn query_d3d11_video_decoder_capabilities() -> HwDecoderCapabilities {
    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{
                Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                Direct3D11::{
                    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
                    D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, D3D11_SDK_VERSION,
                    D3D11_VIDEO_DECODER_DESC, D3D11CreateDevice, ID3D11VideoDevice,
                },
                Dxgi::Common::DXGI_FORMAT_NV12,
            },
        },
        core::Interface,
    };

    let result: Result<HwDecoderCapabilities, String> = (|| {
        let selected = cap_d3d_adapter::select_capture_adapter(None)?;

        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                Some(&selected.adapter),
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
            .map_err(|e| {
                format!(
                    "D3D11CreateDevice failed on '{}': {e:?}",
                    selected.description
                )
            })?;
        }

        let device = device.ok_or("D3D11CreateDevice returned null")?;

        let video_device: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("Failed to get ID3D11VideoDevice: {e:?}"))?;

        let profiles = [
            D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
            D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        ];

        let mut max_width = 4096u32;
        let mut max_height = 4096u32;
        let mut supports_hw = false;

        for profile in &profiles {
            let desc = D3D11_VIDEO_DECODER_DESC {
                Guid: *profile,
                SampleWidth: 8192,
                SampleHeight: 8192,
                OutputFormat: DXGI_FORMAT_NV12,
            };

            if let Ok(config_count) = unsafe { video_device.GetVideoDecoderConfigCount(&desc) } {
                if config_count > 0 {
                    supports_hw = true;
                    max_width = max_width.max(8192);
                    max_height = max_height.max(8192);
                }
            } else {
                let desc_4k = D3D11_VIDEO_DECODER_DESC {
                    Guid: *profile,
                    SampleWidth: 4096,
                    SampleHeight: 4096,
                    OutputFormat: DXGI_FORMAT_NV12,
                };

                if let Ok(config_count) =
                    unsafe { video_device.GetVideoDecoderConfigCount(&desc_4k) }
                    && config_count > 0
                {
                    supports_hw = true;
                }
            }
        }

        Ok(HwDecoderCapabilities {
            max_width,
            max_height,
            supports_hw_decode: supports_hw,
        })
    })();

    match result {
        Ok(caps) => {
            info!(
                "D3D11 video decoder capabilities: {}x{}, hw_decode={}",
                caps.max_width, caps.max_height, caps.supports_hw_decode
            );
            caps
        }
        Err(e) => {
            warn!("Failed to query D3D11 video decoder capabilities: {e}, using defaults");
            HwDecoderCapabilities::default()
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn query_d3d11_video_decoder_capabilities() -> HwDecoderCapabilities {
    HwDecoderCapabilities::default()
}

pub fn get_hw_decoder_capabilities() -> &'static HwDecoderCapabilities {
    HW_CAPABILITIES.get_or_init(query_d3d11_video_decoder_capabilities)
}

/// Whether a video's chroma is subsampled 4:2:0, the only layout hardware and
/// platform decoders hand frames back in. Sources with fuller chroma (an
/// import that kept a 4:4:4 stream) decode in software so none is lost.
/// `None` when neither the pixel format nor the codec configuration record
/// says, which callers treat like 4:2:0.
pub fn chroma_is_420(
    format: avformat::Pixel,
    parameters: &ffmpeg::ffi::AVCodecParameters,
) -> Option<bool> {
    if let Some(descriptor) = format.descriptor() {
        return Some(descriptor.log2_chroma_w() == 1 && descriptor.log2_chroma_h() == 1);
    }
    if parameters.extradata.is_null() || parameters.extradata_size <= 0 {
        return None;
    }
    let record = unsafe {
        std::slice::from_raw_parts(parameters.extradata, parameters.extradata_size as usize)
    };
    match parameters.codec_id {
        ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264 => avc_record_chroma_is_420(record),
        ffmpeg::ffi::AVCodecID::AV_CODEC_ID_HEVC => hevc_record_chroma_is_420(record),
        _ => None,
    }
}

/// `chromaFormat` in an `hvcC` record (ISO/IEC 14496-15 8.3.3.1).
fn hevc_record_chroma_is_420(record: &[u8]) -> Option<bool> {
    (record.len() > 16 && record[0] == 1).then(|| record[16] & 0b11 == 1)
}

/// `chroma_format_idc` from the first sequence parameter set in an `avcC`
/// record. Profiles below High carry no such field and are always 4:2:0.
fn avc_record_chroma_is_420(record: &[u8]) -> Option<bool> {
    const CHROMA_PROFILES: [u8; 13] =
        [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];
    if record.len() < 8 || record[0] != 1 || record[5] & 0x1f == 0 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([record[6], record[7]]));
    let sps = record.get(8..8 + length)?;
    let profile = *sps.get(1)?;
    if !CHROMA_PROFILES.contains(&profile) {
        return Some(true);
    }
    let mut bits = RbspBits::new(sps.get(4..)?);
    bits.exp_golomb()?;
    Some(bits.exp_golomb()? == 1)
}

struct RbspBits<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u8,
    zeros: usize,
}

impl<'a> RbspBits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte: 0,
            bit: 0,
            zeros: 0,
        }
    }

    fn read_bit(&mut self) -> Option<u32> {
        if self.bit == 0 {
            if self.zeros >= 2 && self.data.get(self.byte) == Some(&3) {
                self.byte += 1;
                self.zeros = 0;
            }
            let current = *self.data.get(self.byte)?;
            self.zeros = if current == 0 { self.zeros + 1 } else { 0 };
        }
        let value = (self.data[self.byte] >> (7 - self.bit)) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Some(u32::from(value))
    }

    fn exp_golomb(&mut self) -> Option<u32> {
        let mut leading = 0;
        while self.read_bit()? == 0 {
            leading += 1;
            if leading > 31 {
                return None;
            }
        }
        let mut value = 0u32;
        for _ in 0..leading {
            value = (value << 1) | self.read_bit()?;
        }
        Some((1u32 << leading) - 1 + value)
    }
}

/// VA-API on the first of `nodes` that opens. The caller decodes in
/// software when none does.
#[cfg(target_os = "linux")]
fn use_vaapi_device(
    decoder: &mut avcodec::decoder::Video,
    nodes: &[PathBuf],
) -> Result<HwDevice, &'static str> {
    let mut result = Err("no VA-API render node");
    for node in nodes {
        result = decoder.try_use_vaapi_device(node);
        match &result {
            Ok(_) => break,
            Err(error) => info!("VA-API decode unavailable on {}: {error}", node.display()),
        }
    }
    result
}

fn configure_software_threading(decoder: &mut avcodec::decoder::Decoder, width: u32, height: u32) {
    let pixel_count = (width as u64) * (height as u64);
    let cpu_count = num_cpus::get();

    // Frame threads refill their pipeline after every seek, so each extra
    // thread adds seek latency. Measured on a 3024x1964 recording, export
    // throughput stops improving at 4 threads while editor seeks keep slowing;
    // only 3840x2160 and larger sources still gain random-access speed up to 8.
    let thread_count = if pixel_count >= 3840 * 2160 {
        cpu_count.clamp(2, 8) as i32
    } else {
        cpu_count.clamp(2, 4) as i32
    };

    let thread_type = ffmpeg::sys::FF_THREAD_FRAME | ffmpeg::sys::FF_THREAD_SLICE;

    unsafe {
        let codec_ctx = decoder.as_mut_ptr();
        if !codec_ctx.is_null() {
            (*codec_ctx).thread_count = thread_count;
            (*codec_ctx).thread_type = thread_type;
        }
    }

    info!(
        "Software decode configured: {width}x{height}, thread_count={thread_count}, thread_type=frame+slice, cpus={cpu_count}"
    );
}

pub struct FFmpegDecoder {
    pending: VecDeque<ffmpeg::Packet>,
    input: DecoderInput,
    // Declared before `hw_device` so the codec context, whose get_format
    // callback writes to the device's fallback flag, is freed first.
    decoder: avcodec::decoder::Video,
    stream_index: usize,
    hw_device: Option<HwDevice>,
    start_time: i64,
    /// Linux: reports a VA-API or NVDEC session as live while the decoder and
    /// device above can run driver code, so a crash in it is blamed on it at
    /// the next launch. Declared last so it ends after both.
    #[cfg(target_os = "linux")]
    _hardware_session: Option<cap_enc_ffmpeg::hardware_crash::HardwareEncoderSession>,
}

#[cfg(target_os = "linux")]
fn linux_hardware_decode_session(device: AVHWDeviceType) -> Option<&'static str> {
    match device {
        AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI => Some("vaapi_decode"),
        AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA => Some("cuda_decode"),
        _ => None,
    }
}

/// Linux: a hardware decoder that crashed Cap decodes in software until the
/// next app version.
#[cfg(target_os = "linux")]
fn linux_hardware_decode_allowed(device: AVHWDeviceType) -> bool {
    let Some(name) = linux_hardware_decode_session(device) else {
        return true;
    };
    let disabled = cap_enc_ffmpeg::hardware_crash::hardware_encoder_disabled(name);
    if disabled {
        info!(
            decoder = name,
            "Skipping hardware decoder disabled after it crashed Cap"
        );
    }
    !disabled
}

enum DecoderInput {
    File(avformat::context::Input),
    Segmented(cap_enc_ffmpeg::SegmentedInput),
    #[cfg(feature = "scripted")]
    Scripted(crate::scripted::Demuxer),
}

impl DecoderInput {
    fn input(&self) -> &avformat::context::Input {
        match self {
            Self::File(input) => input,
            Self::Segmented(input) => input.input(),
            #[cfg(feature = "scripted")]
            Self::Scripted(_) => unreachable!("scripted media has no container"),
        }
    }

    fn seek(&mut self, position: i64) -> Result<(), ffmpeg::Error> {
        match self {
            Self::File(input) => input.seek(position, ..position),
            Self::Segmented(input) => input.seek(position),
            #[cfg(feature = "scripted")]
            Self::Scripted(demuxer) => demuxer.seek(position),
        }
    }

    fn seek_file_exact(
        &mut self,
        stream_index: usize,
        requested_time: f32,
    ) -> Option<Result<(), ffmpeg::Error>> {
        let Self::File(input) = self else {
            return None;
        };
        if !requested_time.is_finite() {
            return None;
        }
        let stream = input.stream(stream_index)?;
        let tb = stream.time_base();
        if tb.numerator() <= 0 || tb.denominator() <= 0 {
            return None;
        }
        const SEEK_MARGIN_SECS: f64 = 0.002;
        let target_secs = (f64::from(requested_time) - SEEK_MARGIN_SECS).max(0.0);
        let target_pts =
            (target_secs * f64::from(tb.denominator()) / f64::from(tb.numerator())).floor() as i64;
        let ret = unsafe {
            ffmpeg::ffi::avformat_seek_file(
                input.as_mut_ptr(),
                stream_index as i32,
                i64::MIN,
                target_pts,
                target_pts,
                0,
            )
        };
        if ret < 0 {
            Some(Err(ffmpeg::Error::from(ret)))
        } else {
            Some(Ok(()))
        }
    }

    fn packets(&mut self) -> DecoderPackets<'_> {
        match self {
            Self::File(input) => DecoderPackets::File(input.packets()),
            Self::Segmented(input) => DecoderPackets::Segmented(input),
            #[cfg(feature = "scripted")]
            Self::Scripted(demuxer) => DecoderPackets::Scripted(demuxer),
        }
    }
}

enum DecoderPackets<'a> {
    File(PacketIter<'a>),
    Segmented(&'a mut cap_enc_ffmpeg::SegmentedInput),
    #[cfg(feature = "scripted")]
    Scripted(&'a mut crate::scripted::Demuxer),
}

impl Iterator for DecoderPackets<'_> {
    type Item = Result<(usize, ffmpeg::Packet), ffmpeg::Error>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::File(packets) => packets
                .next()
                .map(|(stream, packet)| Ok((stream.index(), packet))),
            Self::Segmented(input) => {
                let mut packet = ffmpeg::Packet::empty();
                match input.read_packet(&mut packet) {
                    Ok(()) => Some(Ok((packet.stream(), packet))),
                    Err(ffmpeg::Error::Eof) => None,
                    Err(error) => Some(Err(error)),
                }
            }
            #[cfg(feature = "scripted")]
            Self::Scripted(_) => None,
        }
    }
}

pub fn open_fragmented_input(
    dir_path: &std::path::Path,
) -> Result<cap_enc_ffmpeg::SegmentedInput, String> {
    let init_segment = dir_path.join("init.mp4");
    if !init_segment.exists() {
        return Err(format!(
            "init.mp4 not found in fragmented directory: {}",
            dir_path.display()
        ));
    }
    let mut fragments = std::fs::read_dir(dir_path)
        .map_err(|error| format!("read fragmented directory / {error}"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("read fragmented directory / {error}"))?;
    // exFAT stores macOS metadata in `._name` AppleDouble sidecars, which also
    // end in .m4s and would sort ahead of the real fragments.
    fragments.retain(|path| {
        path.extension().is_some_and(|extension| extension == "m4s")
            && !path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
    });
    cap_enc_ffmpeg::fragment_order::sort_fragment_paths(&mut fragments);
    if fragments.is_empty() {
        return Err(format!(
            "no .m4s segments found in fragmented directory: {}",
            dir_path.display()
        ));
    }
    cap_enc_ffmpeg::SegmentedInput::open(
        std::iter::once(init_segment.as_path()).chain(fragments.iter().map(PathBuf::as_path)),
    )
    .map_err(|error| format!("open fragmented video / {error}"))
}

impl FFmpegDecoder {
    pub fn new(
        path: impl Into<PathBuf>,
        hw_device_type: Option<AVHWDeviceType>,
    ) -> Result<Self, String> {
        let path = path.into();

        #[cfg(feature = "scripted")]
        if let Some(state) = crate::scripted::lookup(&path) {
            let demuxer = crate::scripted::Demuxer::new(state, hw_device_type.is_some());
            return Ok(FFmpegDecoder {
                pending: VecDeque::new(),
                decoder: demuxer.open_decoder()?,
                start_time: demuxer.start_time(),
                input: DecoderInput::Scripted(demuxer),
                stream_index: 0,
                hw_device: None,
                #[cfg(target_os = "linux")]
                _hardware_session: None,
            });
        }

        let input = if path.is_dir() {
            DecoderInput::Segmented(open_fragmented_input(&path)?)
        } else {
            DecoderInput::File(
                cap_enc_ffmpeg::decode_limit::open_input(&path)
                    .map_err(|e| format!("open file / {e}"))?,
            )
        };

        Self::from_input(input, hw_device_type, get_hw_decoder_capabilities)
    }

    pub fn new_relocatable<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        hw_device_type: Option<AVHWDeviceType>,
    ) -> Result<Self, String> {
        let input = cap_enc_ffmpeg::SegmentedInput::open_relocatable(source, paths)
            .map_err(|error| format!("open relocatable video / {error}"))?;
        Self::from_input(
            DecoderInput::Segmented(input),
            hw_device_type,
            get_hw_decoder_capabilities,
        )
    }

    pub fn new_relocatable_interruptible<'a>(
        source: &cap_enc_ffmpeg::RelocatableSource,
        paths: impl IntoIterator<Item = &'a Path>,
        hw_device_type: Option<AVHWDeviceType>,
        interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, String> {
        let input = cap_enc_ffmpeg::SegmentedInput::open_relocatable_interruptible(
            source, paths, interrupt,
        )
        .map_err(|error| format!("open relocatable video / {error}"))?;
        Self::from_input(
            DecoderInput::Segmented(input),
            hw_device_type,
            get_hw_decoder_capabilities,
        )
    }

    fn from_input<'a>(
        input: DecoderInput,
        hw_device_type: Option<AVHWDeviceType>,
        capabilities: impl FnOnce() -> &'a HwDecoderCapabilities,
    ) -> Result<Self, String> {
        let input_stream = input
            .input()
            .streams()
            .best(avutil::media::Type::Video)
            .ok_or_else(|| "no video stream".to_string())?;

        let start_time = input_stream.start_time();

        let stream_index = input_stream.index();

        let (width, height) = unsafe {
            let parameters = input_stream.parameters().as_ptr();
            (
                (*parameters).width.max(0) as u32,
                (*parameters).height.max(0) as u32,
            )
        };
        if let Some(limit) = cap_enc_ffmpeg::decode_limit::decode_pixel_limit()
            && i64::from(width) * i64::from(height) > limit
        {
            return Err(format!(
                "video is {width}x{height}, above the {limit}-pixel decode limit"
            ));
        }

        // avcodec_open2, which `.video()` calls, reads the thread settings, so
        // software threading must be configured on the unopened decoder.
        let open = |software_threading: bool| -> Result<avcodec::decoder::Video, String> {
            let mut decoder = avcodec::Context::from_parameters(input_stream.parameters())
                .map_err(|e| format!("decoder context / {e}"))?
                .decoder();
            cap_enc_ffmpeg::decode_limit::apply_decode_pixel_limit(&mut decoder);
            if software_threading {
                configure_software_threading(&mut decoder, width, height);
            }
            let mut decoder = decoder
                .video()
                .map_err(|e| format!("video decoder / {e}"))?;
            decoder.set_time_base(input_stream.time_base());
            Ok(decoder)
        };

        #[cfg(target_os = "linux")]
        let hw_device_type = hw_device_type.filter(|device| linux_hardware_decode_allowed(*device));
        #[cfg(target_os = "linux")]
        let mut hardware_session = None;

        let hardware = hw_device_type.map(|device| (device, capabilities()));
        let (decoder, hw_device) = match hardware {
            Some((_, caps))
                if width > caps.max_width
                    || height > caps.max_height
                    || !caps.supports_hw_decode =>
            {
                warn!(
                    "Video dimensions {width}x{height} exceed hardware decoder limits ({}x{}), using software decode",
                    caps.max_width, caps.max_height
                );
                (open(true)?, None)
            }
            Some((hw_device_type, _)) => {
                let mut decoder = open(false)?;
                let parameters = unsafe { &*input_stream.parameters().as_ptr() };
                if chroma_is_420(decoder.format(), parameters) == Some(false) {
                    info!("Video {width}x{height} has full chroma, using software decode");
                    return Ok(FFmpegDecoder {
                        pending: VecDeque::new(),
                        decoder: open(true)?,
                        input,
                        stream_index,
                        hw_device: None,
                        start_time,
                        #[cfg(target_os = "linux")]
                        _hardware_session: None,
                    });
                }
                #[cfg(target_os = "linux")]
                {
                    hardware_session = linux_hardware_decode_session(hw_device_type)
                        .map(cap_enc_ffmpeg::hardware_crash::HardwareEncoderSession::begin);
                }
                #[cfg(target_os = "linux")]
                let device = if hw_device_type == AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI {
                    use_vaapi_device(&mut decoder, &cap_enc_ffmpeg::vaapi_decode_render_nodes())
                } else {
                    decoder.try_use_hw_device(hw_device_type)
                };
                #[cfg(not(target_os = "linux"))]
                let device = decoder.try_use_hw_device(hw_device_type);
                match device {
                    Ok(device) => {
                        info!(
                            "Using hardware acceleration for {width}x{height} video (device: {:?})",
                            hw_device_type
                        );
                        (decoder, Some(device))
                    }
                    Err(error) => {
                        warn!(
                            "Failed to enable hardware decoder: {error:?}, falling back to optimized software decode"
                        );
                        #[cfg(target_os = "linux")]
                        {
                            hardware_session = None;
                        }
                        (open(true)?, None)
                    }
                }
            }
            None => (open(true)?, None),
        };

        Ok(FFmpegDecoder {
            pending: VecDeque::new(),
            input,
            decoder,
            stream_index,
            hw_device,
            start_time,
            #[cfg(target_os = "linux")]
            _hardware_session: hardware_session,
        })
    }

    pub fn reset(&mut self, requested_time: f32) -> Result<(), ffmpeg::Error> {
        // avformat rounds the target to the stream's tick, so a request just
        // before a keyframe landed on that keyframe, past the request. The
        // reader decodes forward to the request from wherever the seek lands.
        self.pending.clear();
        self.decoder.flush();
        if let Some(Ok(())) = self
            .input
            .seek_file_exact(self.stream_index, requested_time)
        {
            return Ok(());
        }
        const SEEK_MARGIN_US: i64 = 2_000;
        self.seek_us((f64::from(requested_time) * 1_000_000.0) as i64 - SEEK_MARGIN_US)
    }

    pub fn retry_at_keyframe(&mut self, requested_time: f32) -> Result<(), ffmpeg::Error> {
        self.seek_us((f64::from(requested_time) * 1_000_000.0).round() as i64)
    }

    fn seek_us(&mut self, timestamp_us: i64) -> Result<(), ffmpeg::Error> {
        use ffmpeg::rescale;
        let timestamp_us = timestamp_us.max(0);
        let position = rescale::Rescale::rescale(&timestamp_us, (1, 1_000_000), rescale::TIME_BASE);

        self.pending.clear();
        self.decoder.flush();
        self.input.seek(position)
    }

    pub fn frames(&mut self) -> FramesIter<'_> {
        FramesIter {
            pending: &mut self.pending,
            packets: self.input.packets(),
            decoder: &mut self.decoder,
            stream_index: self.stream_index,
            hw_device: self.hw_device.as_mut(),
            eof_sent: false,
            first_packet: None,
            cut: None,
        }
    }

    pub fn decoder(&self) -> &avcodec::decoder::Video {
        &self.decoder
    }

    pub fn start_time(&self) -> i64 {
        self.start_time
    }

    /// Whether frames come from the hardware decoder. False once FFmpeg has
    /// fallen back to software because the hardware setup failed, which is
    /// only known after the first packet is decoded.
    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(feature = "scripted")]
        if let DecoderInput::Scripted(demuxer) = &self.input {
            return demuxer.is_hardware();
        }
        self.hw_device
            .as_ref()
            .is_some_and(|device| !device.is_software_fallback())
    }
}

unsafe impl Send for FFmpegDecoder {}

pub struct FramesIter<'a> {
    pending: &'a mut VecDeque<ffmpeg::Packet>,
    decoder: &'a mut avcodec::decoder::Video,
    packets: DecoderPackets<'a>,
    stream_index: usize,
    hw_device: Option<&'a mut HwDevice>,
    eof_sent: bool,
    first_packet: Option<Option<i64>>,
    cut: Option<(ffmpeg::Rational, f64)>,
}

impl FramesIter<'_> {
    pub fn stop_before(&mut self, time_base: ffmpeg::Rational, end: f64) {
        self.cut = Some((time_base, end));
    }

    fn next_video_packet(&mut self) -> Option<Result<ffmpeg::Packet, ffmpeg::Error>> {
        if let Some(packet) = self.pending.pop_front() {
            return Some(Ok(packet));
        }
        loop {
            let (stream, packet) = match self.packets.next()? {
                Ok(item) => item,
                Err(error) => return Some(Err(error)),
            };
            if stream != self.stream_index {
                continue;
            }
            let Some((base, end)) = self.cut else {
                return Some(Ok(packet));
            };
            let outside = |ts: i64| {
                ts as f64 * f64::from(base.numerator()) / f64::from(base.denominator()) >= end
            };
            if !packet.pts().is_some_and(outside) {
                return Some(Ok(packet));
            }
            if packet.dts().is_some_and(outside) {
                return None;
            }
            if packet.dts().is_none() {
                return Some(Ok(packet));
            }
            // A future reference can precede an in-range B-frame in decode
            // order. Keep that dependency until the decode clock passes the cut.
            const MAX_REORDER_PACKETS: usize = 16;
            let mut lookahead = VecDeque::new();
            for next in &mut self.packets {
                let (stream, next) = match next {
                    Ok(item) => item,
                    Err(error) => return Some(Err(error)),
                };
                if stream != self.stream_index {
                    continue;
                }
                let (Some(pts), Some(dts)) = (next.pts(), next.dts()) else {
                    return Some(Err(ffmpeg::Error::InvalidData));
                };
                if !outside(pts) {
                    lookahead.push_back(next);
                    *self.pending = lookahead;
                    return Some(Ok(packet));
                }
                if outside(dts) {
                    return None;
                }
                if lookahead.len() >= MAX_REORDER_PACKETS {
                    return Some(Err(ffmpeg::Error::InvalidData));
                }
                lookahead.push_back(next);
            }
            return None;
        }
    }

    pub fn opening_keyframe_pts(&self) -> Option<i64> {
        self.first_packet.flatten()
    }

    pub fn decoder(&self) -> &avcodec::decoder::Video {
        self.decoder
    }

    /// [`FFmpegDecoder::is_hardware_accelerated`] while frames are read.
    pub fn is_hardware_accelerated(&self) -> bool {
        #[cfg(feature = "scripted")]
        if let DecoderPackets::Scripted(demuxer) = &self.packets {
            return demuxer.is_hardware();
        }
        self.hw_device
            .as_ref()
            .is_some_and(|device| !device.is_software_fallback())
    }
}

impl<'a> Iterator for FramesIter<'a> {
    type Item = Result<avframe::Video, avutil::error::Error>;

    fn next(&mut self) -> Option<Self::Item> {
        #[cfg(feature = "scripted")]
        if let DecoderPackets::Scripted(demuxer) = &mut self.packets {
            self.first_packet
                .get_or_insert_with(|| demuxer.next_keyframe_pts());
            return demuxer.next_frame();
        }

        let mut frame = avframe::Video::empty();

        loop {
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    return match &self.hw_device {
                        Some(hw_device) => {
                            let hw_result = hw_device.get_hwframe(&frame);
                            Some(Ok(hw_result.unwrap_or(frame)))
                        }
                        None => Some(Ok(frame)),
                    };
                }
                Err(ffmpeg::Error::Eof) => {
                    return None;
                }
                Err(ffmpeg::Error::Other { errno }) if errno == EAGAIN => {}
                Err(e) => return Some(Err(e)),
            }

            // Frame threads hold up to thread_count - 1 decoded frames; only
            // an end-of-stream signal drains them at the end of the input.
            let packet = match self.next_video_packet() {
                Some(Ok(packet)) => packet,
                Some(Err(error)) => return Some(Err(error)),
                None if self.eof_sent => return None,
                None => {
                    self.eof_sent = true;
                    match self.decoder.send_eof() {
                        Ok(()) => continue,
                        Err(ffmpeg::Error::Eof) => return None,
                        Err(e) => return Some(Err(e)),
                    }
                }
            };

            // Never promote a later keyframe to the start after skipping a bad packet.
            self.first_packet.get_or_insert_with(|| {
                packet
                    .pts()
                    .filter(|_| packet.is_key() && !packet.is_corrupt())
            });
            match self.decoder.send_packet(&packet) {
                Ok(_) => {}
                Err(ffmpeg::Error::Eof) => return None,
                Err(ffmpeg::Error::Other { errno }) if errno == EAGAIN => {}
                Err(e) => return Some(Err(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use std::{fs::File, time::Duration};

    fn parameters_with_record(
        codec_id: ffmpeg::ffi::AVCodecID,
        record: &mut [u8],
    ) -> ffmpeg::ffi::AVCodecParameters {
        let mut parameters: ffmpeg::ffi::AVCodecParameters = unsafe { std::mem::zeroed() };
        parameters.codec_id = codec_id;
        parameters.extradata = record.as_mut_ptr();
        parameters.extradata_size = record.len() as i32;
        parameters
    }

    fn avc_record(sps: &[u8]) -> Vec<u8> {
        let mut record = vec![1, sps[1], 0, sps[3], 0xff, 0xe1];
        record.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        record.extend_from_slice(sps);
        record.extend_from_slice(&[1, 0, 2, 0x68, 0xce]);
        record
    }

    #[test]
    fn known_pixel_formats_say_whether_chroma_is_420() {
        let empty: ffmpeg::ffi::AVCodecParameters = unsafe { std::mem::zeroed() };
        for (format, expected) in [
            (avformat::Pixel::YUV420P, Some(true)),
            (avformat::Pixel::NV12, Some(true)),
            (avformat::Pixel::YUV420P10LE, Some(true)),
            (avformat::Pixel::YUV444P, Some(false)),
            (avformat::Pixel::YUV422P, Some(false)),
            (avformat::Pixel::None, None),
        ] {
            assert_eq!(chroma_is_420(format, &empty), expected, "{format:?}");
        }
    }

    #[test]
    fn avc_records_report_the_sequence_parameter_set_chroma() {
        // High 4:4:4 Predictive, seq_parameter_set_id 0, chroma_format_idc 3.
        let mut high_444 = avc_record(&[0x67, 244, 0, 31, 0b1001_0000]);
        // High, seq_parameter_set_id 0, chroma_format_idc 1.
        let mut high_420 = avc_record(&[0x67, 100, 0, 31, 0b1010_0000]);
        // Main carries no chroma_format_idc and is always 4:2:0.
        let mut main = avc_record(&[0x67, 77, 0, 31, 0b1000_0000]);
        let mut truncated = avc_record(&[0x67, 244, 0, 31]);
        for (record, expected) in [
            (&mut high_444, Some(false)),
            (&mut high_420, Some(true)),
            (&mut main, Some(true)),
            (&mut truncated, None),
        ] {
            let parameters =
                parameters_with_record(ffmpeg::ffi::AVCodecID::AV_CODEC_ID_H264, record);
            assert_eq!(chroma_is_420(avformat::Pixel::None, &parameters), expected);
        }
    }

    #[test]
    fn hevc_records_report_their_chroma_format() {
        for (chroma_format, expected) in [(1u8, Some(true)), (3, Some(false)), (2, Some(false))] {
            let mut record = vec![0u8; 23];
            record[0] = 1;
            record[16] = 0b1111_1100 | chroma_format;
            let parameters =
                parameters_with_record(ffmpeg::ffi::AVCodecID::AV_CODEC_ID_HEVC, &mut record);
            assert_eq!(chroma_is_420(avformat::Pixel::None, &parameters), expected);
        }
        let mut annex_b = vec![0, 0, 0, 1, 0x40, 0x01];
        let parameters =
            parameters_with_record(ffmpeg::ffi::AVCodecID::AV_CODEC_ID_HEVC, &mut annex_b);
        assert_eq!(chroma_is_420(avformat::Pixel::None, &parameters), None);
    }

    #[test]
    fn rbsp_bits_skip_emulation_prevention_bytes() {
        let mut bits = RbspBits::new(&[0x00, 0x00, 0x03, 0x80]);
        for _ in 0..16 {
            assert_eq!(bits.read_bit(), Some(0));
        }
        assert_eq!(bits.read_bit(), Some(1));
        assert_eq!(RbspBits::new(&[0b0010_1000]).exp_golomb(), Some(4));
        assert_eq!(RbspBits::new(&[0x00]).exp_golomb(), None);
    }

    fn encode_segments(directory: &std::path::Path) {
        ffmpeg::init().unwrap();
        let mut encoder = SegmentedVideoEncoder::init(
            directory.to_path_buf(),
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 160,
                height: 120,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(30, 1),
            },
            SegmentedVideoEncoderConfig::default(),
        )
        .unwrap();
        for index in 0..120 {
            let mut frame = avframe::Video::new(avformat::Pixel::NV12, 160, 120);
            frame.data_mut(0).fill(32 + (index % 192) as u8);
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(index * 1_000_000 / 30))
                .unwrap();
        }
        encoder.finish().unwrap();
        assert!(encoder.completed_segments().len() >= 2);
    }

    fn frame_data(frame: avframe::Video) -> (Option<i64>, Vec<u8>) {
        assert_eq!(frame.format(), avformat::Pixel::YUV420P);
        let mut bytes = Vec::new();
        for plane in 0..frame.planes() {
            for row in frame
                .data(plane)
                .chunks(frame.stride(plane))
                .take(frame.plane_height(plane) as usize)
            {
                bytes.extend_from_slice(&row[..frame.plane_width(plane) as usize]);
            }
        }
        (frame.timestamp().or_else(|| frame.pts()), bytes)
    }

    fn frames(decoder: &mut FFmpegDecoder) -> Vec<(Option<i64>, Vec<u8>)> {
        decoder
            .frames()
            .map(|frame| frame_data(frame.unwrap()))
            .collect()
    }

    #[test]
    fn file_reset_seeks_at_or_before_requested_time_in_stream_timebase() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let combined = directory.path().join("combined.mp4");
        let mut output = File::create(&combined).unwrap();
        std::io::copy(
            &mut File::open(source.join("init.mp4")).unwrap(),
            &mut output,
        )
        .unwrap();
        let mut paths = std::fs::read_dir(&source)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            std::io::copy(&mut File::open(path).unwrap(), &mut output).unwrap();
        }
        drop(output);

        let mut decoder = FFmpegDecoder::new(&combined, None).unwrap();
        let time_base = decoder.decoder().time_base();
        let full = frames(&mut decoder);
        assert_eq!(full.len(), 120);

        for requested_time in [-0.5f32, 0.0, 0.999, 1.0, 1.999, 2.0, 3.5] {
            decoder.reset(requested_time).unwrap();
            let decoded = frames(&mut decoder);
            assert!(!decoded.is_empty(), "time={requested_time}");
            let first_pts = decoded[0].0.unwrap();
            let first_secs = first_pts as f64 * f64::from(time_base.numerator())
                / f64::from(time_base.denominator());
            assert!(
                first_secs <= f64::from(requested_time.max(0.0)) + 1e-6,
                "seek landed past requested_time={requested_time}: first_secs={first_secs}"
            );
            let start_idx = full
                .iter()
                .position(|(pts, _)| *pts == Some(first_pts))
                .expect("seeked frame must exist in full sequential decode");
            assert_eq!(decoded, full[start_idx..]);
        }
    }

    #[test]
    fn fragmented_decoder_matches_combined_file_for_full_playback_and_seeks() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let combined = directory.path().join("combined.mp4");
        let mut output = File::create(&combined).unwrap();
        std::io::copy(
            &mut File::open(source.join("init.mp4")).unwrap(),
            &mut output,
        )
        .unwrap();
        let mut paths = std::fs::read_dir(&source)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect::<Vec<_>>();
        paths.sort();
        for path in paths {
            std::io::copy(&mut File::open(path).unwrap(), &mut output).unwrap();
        }
        drop(output);
        let mut reference = FFmpegDecoder::new(combined, None).unwrap();
        let mut candidate = FFmpegDecoder::new(source, None).unwrap();
        assert_eq!(reference.start_time(), candidate.start_time());
        let expected = frames(&mut reference);
        assert!(!expected.is_empty());
        assert_eq!(frames(&mut candidate), expected);
        for time in [1.5, 0.0, 3.0, 0.5] {
            reference.reset(time).unwrap();
            candidate.reset(time).unwrap();
            let expected = frames(&mut reference);
            assert!(!expected.is_empty());
            assert_eq!(frames(&mut candidate), expected);
        }
    }

    #[test]
    fn fragmented_decoder_reads_past_fragment_999_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let expected = frames(&mut FFmpegDecoder::new(&source, None).unwrap());
        let mut fragments = std::fs::read_dir(&source)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect::<Vec<_>>();
        cap_enc_ffmpeg::fragment_order::sort_fragment_paths(&mut fragments);
        let first_index = 1000 - fragments.len() as u64 / 2;
        let renamed = fragments
            .iter()
            .zip(first_index..)
            .map(|(path, index)| (path, source.join(format!("segment_{index:03}.m4s.renamed"))))
            .collect::<Vec<_>>();
        for (from, to) in &renamed {
            std::fs::rename(from, to).unwrap();
        }
        for (_, to) in &renamed {
            std::fs::rename(to, to.with_extension("")).unwrap();
        }
        assert!(source.join("segment_999.m4s").is_file());
        assert!(source.join("segment_1000.m4s").is_file());

        let actual = frames(&mut FFmpegDecoder::new(&source, None).unwrap());
        assert!(
            actual
                .windows(2)
                .all(|pair| pair[1].0.unwrap() > pair[0].0.unwrap())
        );
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual, expected);
    }

    #[test]
    fn fragmented_decoder_skips_apple_double_sidecars() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let expected = frames(&mut FFmpegDecoder::new(&source, None).unwrap());
        let fragments = std::fs::read_dir(&source)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".m4s"))
            .collect::<Vec<_>>();
        for name in fragments {
            let sidecar = format!("._{}", name.to_string_lossy());
            std::fs::write(source.join(sidecar), b"\x00\x05\x16\x07").unwrap();
        }
        assert_eq!(
            frames(&mut FFmpegDecoder::new(&source, None).unwrap()),
            expected
        );
    }

    #[test]
    fn software_decoder_opens_with_frame_threads() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        // MediaCodec never exists on desktop, so with hardware-capable limits
        // it exercises the failed hardware fallback.
        for hw_device_type in [None, Some(AVHWDeviceType::AV_HWDEVICE_TYPE_MEDIACODEC)] {
            let input = DecoderInput::Segmented(open_fragmented_input(&source).unwrap());
            let caps = HwDecoderCapabilities::default();
            let mut probed = false;
            let decoder = FFmpegDecoder::from_input(input, hw_device_type, || {
                probed = true;
                &caps
            })
            .unwrap();
            assert_eq!(probed, hw_device_type.is_some());
            assert!(decoder.hw_device.is_none());
            let context = unsafe { &*decoder.decoder.as_ptr() };
            assert!(context.thread_count >= 2);
            assert_ne!(context.active_thread_type & ffmpeg::sys::FF_THREAD_FRAME, 0);
        }
    }

    #[test]
    fn threaded_decoder_drains_every_frame_at_end_of_input() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let mut decoder = FFmpegDecoder::new(&source, None).unwrap();
        assert_eq!(frames(&mut decoder).len(), 120);
        decoder.reset(0.0).unwrap();
        assert_eq!(frames(&mut decoder).len(), 120);
    }

    #[test]
    fn relocatable_decoder_preserves_live_frames_and_seeks_after_publication() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let retained = directory.path().join("retained");
        encode_segments(&original);
        let mut paths = std::fs::read_dir(&original)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into())
            .filter(|path: &PathBuf| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect::<Vec<PathBuf>>();
        paths.sort();
        paths.insert(0, PathBuf::from("init.mp4"));
        let mut reference = FFmpegDecoder::new(&original, None).unwrap();
        let expected = frames(&mut reference);
        let mut seek_reference = Vec::new();
        for time in [1.5, 0.0, 3.0, 0.5] {
            reference.reset(time).unwrap();
            seek_reference.push(frames(&mut reference));
        }
        let expected_start = reference.start_time();
        drop(reference);

        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let mut candidate =
            FFmpegDecoder::new_relocatable(&source, paths.iter().map(PathBuf::as_path), None)
                .unwrap();
        assert_eq!(candidate.start_time(), expected_start);
        let mut actual = Vec::new();
        for (index, count) in [1, 17, 23, 19].into_iter().enumerate() {
            actual.extend(
                candidate
                    .frames()
                    .take(count)
                    .map(|frame| frame_data(frame.unwrap())),
            );
            assert!(
                source
                    .relocate(directory.path().join("missing/target"))
                    .is_err()
            );
            source
                .relocate(if index % 2 == 0 {
                    retained.clone()
                } else {
                    original.clone()
                })
                .unwrap();
        }
        actual.extend(frames(&mut candidate));
        assert_eq!(actual, expected);
        for (time, expected) in [1.5, 0.0, 3.0, 0.5].into_iter().zip(seek_reference) {
            source.relocate(retained.clone()).unwrap();
            candidate.reset(time).unwrap();
            source.relocate(original.clone()).unwrap();
            assert_eq!(frames(&mut candidate), expected);
        }
    }

    #[test]
    fn interruptible_video_rejects_cancel_before_registering_missing_sources() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        std::fs::create_dir(&original).unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| true);
        let owner = Arc::downgrade(&interrupt);
        let error = FFmpegDecoder::new_relocatable_interruptible(
            &source,
            [Path::new("missing.mp4")],
            None,
            interrupt,
        )
        .err()
        .unwrap();
        assert!(error.contains("cancelled"));
        assert!(owner.upgrade().is_none());
        std::fs::rename(&original, directory.path().join("retained")).unwrap();
    }

    #[test]
    fn interruptible_video_stops_partial_registration_and_releases_ownership() {
        use std::{
            cell::Cell,
            sync::atomic::{AtomicBool, Ordering},
        };

        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("part.m4s"), b"not parsed before cancellation").unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let callback_cancelled = cancelled.clone();
        let interrupt: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || callback_cancelled.load(Ordering::Acquire));
        let owner = Arc::downgrade(&interrupt);
        let visited = Cell::new(0);
        let paths = vec![PathBuf::from("part.m4s"); 512];
        let inputs = paths.iter().enumerate().map(|(index, path)| {
            visited.set(index + 1);
            if index == 64 {
                cancelled.store(true, Ordering::Release);
            }
            path.as_path()
        });
        let error = FFmpegDecoder::new_relocatable_interruptible(&source, inputs, None, interrupt)
            .err()
            .unwrap();
        assert!(error.contains("cancelled"));
        assert!(visited.get() > 64 && visited.get() < paths.len());
        assert!(owner.upgrade().is_none());
        std::fs::rename(&original, directory.path().join("retained")).unwrap();
    }

    #[test]
    fn interruptible_video_retains_sticky_callback_until_decoder_drop() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        encode_segments(&original);
        let mut paths = std::fs::read_dir(&original)
            .unwrap()
            .map(|entry| PathBuf::from(entry.unwrap().file_name()))
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .collect::<Vec<_>>();
        paths.sort();
        paths.insert(0, PathBuf::from("init.mp4"));
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let callback_cancelled = cancelled.clone();
        let interrupt: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || callback_cancelled.load(Ordering::Acquire));
        let owner = Arc::downgrade(&interrupt);
        let mut decoder = FFmpegDecoder::new_relocatable_interruptible(
            &source,
            paths.iter().map(PathBuf::as_path),
            None,
            interrupt,
        )
        .unwrap();
        assert!(owner.upgrade().is_some());
        assert!(decoder.frames().next().unwrap().is_ok());
        cancelled.store(true, Ordering::Release);
        assert_eq!(decoder.reset(0.0), Err(ffmpeg::Error::Exit));
        cancelled.store(false, Ordering::Release);
        assert_eq!(decoder.reset(0.0), Err(ffmpeg::Error::Exit));
        assert!(matches!(
            decoder.frames().next(),
            Some(Err(ffmpeg::Error::Exit))
        ));
        drop(decoder);
        assert!(owner.upgrade().is_none());
        std::fs::rename(&original, directory.path().join("retained")).unwrap();
    }

    #[test]
    fn interruptible_video_releases_callback_when_input_open_fails() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        std::fs::create_dir(&original).unwrap();
        std::fs::write(original.join("broken.mp4"), b"invalid video input").unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let owner = Arc::downgrade(&interrupt);
        assert!(
            FFmpegDecoder::new_relocatable_interruptible(
                &source,
                [Path::new("broken.mp4")],
                None,
                interrupt,
            )
            .is_err()
        );
        assert!(owner.upgrade().is_none());
        std::fs::rename(&original, directory.path().join("retained")).unwrap();
    }

    #[test]
    fn interruptible_video_releases_callback_when_video_setup_fails() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        std::fs::create_dir(&original).unwrap();
        let data_length = 24_000_u32;
        let mut wave = Vec::new();
        wave.extend_from_slice(b"RIFF");
        wave.extend_from_slice(&(36 + data_length).to_le_bytes());
        wave.extend_from_slice(b"WAVEfmt ");
        wave.extend_from_slice(&16_u32.to_le_bytes());
        wave.extend_from_slice(&1_u16.to_le_bytes());
        wave.extend_from_slice(&1_u16.to_le_bytes());
        wave.extend_from_slice(&48_000_u32.to_le_bytes());
        wave.extend_from_slice(&96_000_u32.to_le_bytes());
        wave.extend_from_slice(&2_u16.to_le_bytes());
        wave.extend_from_slice(&16_u16.to_le_bytes());
        wave.extend_from_slice(b"data");
        wave.extend_from_slice(&data_length.to_le_bytes());
        wave.resize(wave.len() + data_length as usize, 0);
        std::fs::write(original.join("audio.wav"), &wave).unwrap();
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let owner = Arc::downgrade(&interrupt);
        let error = FFmpegDecoder::new_relocatable_interruptible(
            &source,
            [Path::new("audio.wav")],
            None,
            interrupt,
        )
        .err()
        .unwrap();
        assert_eq!(error, "no video stream");
        assert!(owner.upgrade().is_none());
        std::fs::rename(&original, directory.path().join("retained")).unwrap();
    }

    #[test]
    fn fragmented_input_rejects_missing_init_and_empty_segments() {
        let directory = tempfile::tempdir().unwrap();
        assert!(open_fragmented_input(directory.path()).is_err());
        std::fs::write(directory.path().join("init.mp4"), b"invalid").unwrap();
        assert!(open_fragmented_input(directory.path()).is_err());
        std::fs::create_dir(directory.path().join("segment_001.m4s")).unwrap();
        assert!(open_fragmented_input(directory.path()).is_err());
    }

    #[test]
    fn large_420_video_opens_and_decodes() {
        ffmpeg::init().unwrap();
        let (width, height) = (8000, 6000);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large.mkv");
        let codec = avcodec::encoder::find(avcodec::Id::MJPEG).unwrap();
        let mut output = avformat::output(&path).unwrap();
        let mut encoder = avcodec::Context::new_with_codec(codec)
            .encoder()
            .video()
            .unwrap();
        encoder.set_width(width);
        encoder.set_height(height);
        encoder.set_format(avformat::Pixel::YUVJ420P);
        encoder.set_time_base((1, 30));
        let mut encoder = encoder.open_as(codec).unwrap();
        output.add_stream(codec).unwrap().set_parameters(&encoder);
        output.write_header().unwrap();
        let stream_time_base = output.stream(0).unwrap().time_base();
        let mut frame = avframe::Video::new(avformat::Pixel::YUVJ420P, width, height);
        for plane in 0..3 {
            frame
                .data_mut(plane)
                .fill(if plane == 0 { 90 } else { 128 });
        }
        frame.set_pts(Some(0));
        encoder.send_frame(&frame).unwrap();
        encoder.send_eof().unwrap();
        let mut packet = ffmpeg::Packet::empty();
        while encoder.receive_packet(&mut packet).is_ok() {
            packet.set_stream(0);
            packet.rescale_ts((1, 30), stream_time_base);
            packet.write_interleaved(&mut output).unwrap();
        }
        output.write_trailer().unwrap();

        let mut decoder = FFmpegDecoder::new(&path, None).unwrap();
        let frame = decoder.frames().next().unwrap().unwrap();
        assert_eq!((frame.width(), frame.height()), (width, height));
    }

    /// Linux: each case runs in a child copy of this test binary, since the
    /// disabled list and the session observer are process-wide.
    #[cfg(target_os = "linux")]
    mod linux_crash_guard {
        use super::*;

        const CHILD: &str = "CAP_VIDEO_DECODE_CRASH_GUARD_CHILD";
        const TEST: &str =
            "ffmpeg::tests::linux_crash_guard::hardware_decode_sessions_follow_the_crash_guard";

        fn observe(name: &str, active: bool) {
            println!("session {name} {}", if active { "begin" } else { "end" });
        }

        fn child(kind: &str) {
            // libtest has printed "test ... " with no newline yet.
            println!();
            cap_enc_ffmpeg::hardware_crash::set_hardware_encoder_observer(observe);
            if kind.ends_with("-disabled") {
                cap_enc_ffmpeg::hardware_crash::set_disabled_hardware_encoders(vec![
                    "vaapi_decode".into(),
                    "cuda_decode".into(),
                ]);
            }
            let device = if kind.starts_with("cuda") {
                AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA
            } else {
                AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI
            };
            let directory = tempfile::tempdir().unwrap();
            let source = directory.path().join("segments");
            encode_segments(&source);
            let mut decoder = FFmpegDecoder::new(&source, Some(device)).unwrap();
            println!(
                "opened hardware={} live={}",
                decoder.is_hardware_accelerated(),
                decoder._hardware_session.is_some()
            );
            let frames = decoder.frames().count();
            println!("frames={frames}");
            drop(decoder);
            println!("dropped");
        }

        fn run(kind: &str) -> String {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([TEST, "--exact", "--nocapture", "--test-threads=1"])
                .env(CHILD, kind)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(output.status.success(), "{kind}: {stdout}");
            stdout
        }

        fn timeline(stdout: &str) -> Vec<String> {
            stdout
                .lines()
                .filter_map(|line| {
                    if line.starts_with("session ") || line == "dropped" {
                        Some(line.to_owned())
                    } else if line.starts_with("opened ") {
                        Some("opened".to_owned())
                    } else {
                        None
                    }
                })
                .collect()
        }

        #[test]
        fn hardware_decode_sessions_follow_the_crash_guard() {
            if let Ok(kind) = std::env::var(CHILD) {
                child(&kind);
                return;
            }
            for (kind, name) in [("vaapi", "vaapi_decode"), ("cuda", "cuda_decode")] {
                let begin = format!("session {name} begin");
                let end = format!("session {name} end");

                // Allowed: the session is live before the device opens and
                // until the decoder is gone; a device that does not open ends
                // it at once and the decoder runs in software.
                let allowed = run(kind);
                println!("--- {kind}\n{allowed}");
                assert!(allowed.contains("frames=120"), "{allowed}");
                let expected = if allowed.contains("opened hardware=true live=true") {
                    vec![
                        begin.clone(),
                        "opened".into(),
                        end.clone(),
                        "dropped".into(),
                    ]
                } else {
                    assert!(
                        allowed.contains("opened hardware=false live=false"),
                        "{allowed}"
                    );
                    vec![
                        begin.clone(),
                        end.clone(),
                        "opened".into(),
                        "dropped".into(),
                    ]
                };
                assert_eq!(timeline(&allowed), expected, "{allowed}");

                // Disabled after a crash: software, and no session at all.
                let disabled = run(&format!("{kind}-disabled"));
                println!("--- {kind} disabled\n{disabled}");
                assert!(disabled.contains("frames=120"), "{disabled}");
                assert!(
                    disabled.contains("opened hardware=false live=false"),
                    "{disabled}"
                );
                assert_eq!(timeline(&disabled), ["opened", "dropped"], "{disabled}");
            }
        }
    }

    /// Y, U and V samples in that order, from a software (YUV420P) or a
    /// VA-API (NV12) frame, so both decodes compare sample for sample.
    #[cfg(target_os = "linux")]
    fn yuv420_samples(frame: avframe::Video) -> (Option<i64>, Vec<u8>) {
        let rows = |plane: usize, bytes: usize, height: u32| {
            frame
                .data(plane)
                .chunks(frame.stride(plane))
                .take(height as usize)
                .flat_map(|row| row[..bytes].to_vec())
                .collect::<Vec<u8>>()
        };
        let (width, height) = (frame.width(), frame.height());
        let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
        let mut samples = rows(0, width as usize, height);
        match frame.format() {
            avformat::Pixel::YUV420P => {
                samples.extend(rows(1, chroma_width as usize, chroma_height));
                samples.extend(rows(2, chroma_width as usize, chroma_height));
            }
            avformat::Pixel::NV12 => {
                let chroma = rows(1, 2 * chroma_width as usize, chroma_height);
                samples.extend(chroma.iter().step_by(2));
                samples.extend(chroma.iter().skip(1).step_by(2));
            }
            format => panic!("unexpected decoded format {format:?}"),
        }
        (frame.timestamp().or_else(|| frame.pts()), samples)
    }

    #[cfg(target_os = "linux")]
    fn yuv420_frames(decoder: &mut FFmpegDecoder) -> Vec<(Option<i64>, Vec<u8>)> {
        decoder
            .frames()
            .map(|frame| yuv420_samples(frame.unwrap()))
            .collect()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_vaapi_request_decodes_the_same_frames_as_software() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let expected = yuv420_frames(&mut FFmpegDecoder::new(&source, None).unwrap());
        assert_eq!(expected.len(), 120);

        let mut decoder =
            FFmpegDecoder::new(&source, Some(AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI)).unwrap();
        // Hosts without a VA-API render node decode in software, as before.
        if cap_enc_ffmpeg::vaapi_decode_render_nodes().is_empty() {
            assert!(decoder.hw_device.is_none());
        }
        assert_eq!(yuv420_frames(&mut decoder), expected);
        for time in [1.5, 0.0, 3.0] {
            let mut reference = FFmpegDecoder::new(&source, None).unwrap();
            reference.reset(time).unwrap();
            decoder.reset(time).unwrap();
            assert_eq!(yuv420_frames(&mut decoder), yuv420_frames(&mut reference));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_vaapi_on_unusable_nodes_leaves_the_decoder_in_software() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("segments");
        encode_segments(&source);
        let expected = yuv420_frames(&mut FFmpegDecoder::new(&source, None).unwrap());

        // Paths that are never a usable render node: a device that is not a
        // GPU, a plain file and a missing path. libva fails on each.
        let not_a_node = directory.path().join("renderD128");
        std::fs::write(&not_a_node, b"").unwrap();
        let nodes = [
            PathBuf::from("/dev/null"),
            not_a_node,
            PathBuf::from("/nonexistent/renderD128"),
        ];

        let mut decoder = FFmpegDecoder::new(&source, None).unwrap();
        assert!(use_vaapi_device(&mut decoder.decoder, &nodes).is_err());
        assert!(use_vaapi_device(&mut decoder.decoder, &[]).is_err());
        let context = unsafe { &*decoder.decoder.as_ptr() };
        assert!(context.hw_device_ctx.is_null());
        // A device that opened would have installed its get_format flag.
        assert!(context.opaque.is_null());
        assert!(!decoder.is_hardware_accelerated());
        assert_eq!(yuv420_frames(&mut decoder), expected);
    }
}
