//! Linux hardware encoders fed with frames that are already on the GPU.
//!
//! The renderer can leave each NV12 frame in GPU memory: a CUDA-shared
//! buffer for NVENC, or a DMA-BUF for VA-API. The encoder then reads it
//! there instead of from a CPU copy. The encoder is opened with the same
//! settings as the CPU-input hardware encoder; only its input surfaces
//! differ.

use std::{path::PathBuf, ptr};

use cap_media_info::VideoInfo;
use ffmpeg::{
    Dictionary,
    codec::{codec::Codec, context, encoder},
    color, ffi, frame,
    threading::Config,
};

use super::vaapi::{DmaBufNv12, VaapiFrames};

/// The crash guard's name for the GPU-input path. While it is live, a crash
/// in a GPU driver turns off GPU input first (encoding goes back to CPU
/// frames) before it turns off the encoder.
pub const CRASH_GUARD_NAME: &str = "linux_gpu_input";

/// Where a Linux hardware encoder takes GPU frames from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinuxGpuInput {
    /// `h264_nvenc` reading CUDA frames that the caller fills device to
    /// device.
    Nvenc,
    /// `h264_vaapi` on this render node, importing DMA-BUF frames.
    Vaapi(PathBuf),
}

impl LinuxGpuInput {
    pub fn codec_name(&self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Vaapi(_) => "h264_vaapi",
        }
    }
}

/// The encoder's input surfaces for GPU frames.
pub(crate) enum GpuInputFrames {
    Cuda(CudaFrames),
    Vaapi(VaapiFrames),
}

impl GpuInputFrames {
    pub(crate) fn open(input: &LinuxGpuInput, width: u32, height: u32) -> Result<Self, String> {
        match input {
            LinuxGpuInput::Nvenc => CudaFrames::new(width, height).map(Self::Cuda),
            LinuxGpuInput::Vaapi(node) => VaapiFrames::open(node, width, height).map(Self::Vaapi),
        }
    }

    fn pixel_format(&self) -> ffmpeg::format::Pixel {
        match self {
            Self::Cuda(_) => ffmpeg::format::Pixel::CUDA,
            Self::Vaapi(_) => ffmpeg::format::Pixel::VAAPI,
        }
    }

    /// # Safety
    /// `encoder` must be an unopened codec context.
    unsafe fn attach(&self, encoder: *mut ffi::AVCodecContext) {
        match self {
            Self::Cuda(frames) => unsafe { frames.attach(encoder) },
            Self::Vaapi(frames) => unsafe { frames.attach(encoder) },
        }
    }

    /// An empty CUDA frame from the encoder's pool, for the caller to fill.
    pub(crate) fn cuda_frame(&self) -> Result<frame::Video, ffmpeg::Error> {
        match self {
            Self::Cuda(frames) => frames.frame(),
            Self::Vaapi(_) => Err(ffmpeg::Error::InvalidData),
        }
    }

    /// A VA surface importing `dma_buf`. `owner` is held until the encoder
    /// releases the surface.
    pub(crate) fn vaapi_frame(
        &self,
        dma_buf: &DmaBufNv12,
        owner: Box<dyn Send>,
    ) -> Result<frame::Video, ffmpeg::Error> {
        match self {
            Self::Vaapi(frames) => frames.map_dma_buf(dma_buf, owner),
            Self::Cuda(_) => Err(ffmpeg::Error::InvalidData),
        }
    }
}

/// NVENC input surfaces in CUDA memory (an `AV_PIX_FMT_CUDA` frame pool on
/// the primary context, the one Cap's renderer shares its buffers with).
pub(crate) struct CudaFrames {
    device: *mut ffi::AVBufferRef,
    frames: *mut ffi::AVBufferRef,
}

// The buffers are reference counted by FFmpeg and only touched from the
// thread that owns the encoder.
unsafe impl Send for CudaFrames {}

impl CudaFrames {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let mut device = ptr::null_mut();
            let mut options = ptr::null_mut();
            ffi::av_dict_set(&mut options, c"primary_ctx".as_ptr(), c"1".as_ptr(), 0);
            let created = ffi::av_hwdevice_ctx_create(
                &mut device,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
                ptr::null(),
                options,
                0,
            );
            ffi::av_dict_free(&mut options);
            if created < 0 {
                return Err(format!("CUDA device: {}", ffmpeg::Error::from(created)));
            }
            let mut frames = ffi::av_hwframe_ctx_alloc(device);
            if frames.is_null() {
                ffi::av_buffer_unref(&mut device);
                return Err("CUDA frame pool allocation failed".to_string());
            }
            let context = (*frames).data.cast::<ffi::AVHWFramesContext>();
            (*context).format = ffi::AVPixelFormat::AV_PIX_FMT_CUDA;
            (*context).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*context).width = width as i32;
            (*context).height = height as i32;
            (*context).initial_pool_size = 8;
            let initialised = ffi::av_hwframe_ctx_init(frames);
            if initialised < 0 {
                ffi::av_buffer_unref(&mut frames);
                ffi::av_buffer_unref(&mut device);
                return Err(format!(
                    "CUDA NV12 frames: {}",
                    ffmpeg::Error::from(initialised)
                ));
            }
            Ok(Self { device, frames })
        }
    }

    unsafe fn attach(&self, encoder: *mut ffi::AVCodecContext) {
        unsafe { (*encoder).hw_frames_ctx = ffi::av_buffer_ref(self.frames) };
    }

    fn frame(&self) -> Result<frame::Video, ffmpeg::Error> {
        let mut surface = frame::Video::empty();
        let ret = unsafe { ffi::av_hwframe_get_buffer(self.frames, surface.as_mut_ptr(), 0) };
        if ret < 0 {
            return Err(ffmpeg::Error::from(ret));
        }
        Ok(surface)
    }
}

impl Drop for CudaFrames {
    fn drop(&mut self) {
        unsafe {
            ffi::av_buffer_unref(&mut self.frames);
            ffi::av_buffer_unref(&mut self.device);
        }
    }
}

/// Opens `codec` on `frames` with the settings `open_video_encoder_inner`
/// gives the same codec for CPU input (MP4 export: no global header).
pub(crate) fn open_encoder(
    codec: Codec,
    encoder_options: Dictionary<'static>,
    input_config: &VideoInfo,
    output_width: u32,
    output_height: u32,
    bitrate: usize,
    frames: &GpuInputFrames,
) -> Result<encoder::Video, ffmpeg::Error> {
    let thread_count = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(1);
    let mut encoder_ctx = context::Context::new_with_codec(codec);
    encoder_ctx.set_threading(Config::count(thread_count));
    let mut encoder = encoder_ctx.encoder().video()?;

    encoder.set_width(output_width);
    encoder.set_height(output_height);
    encoder.set_format(frames.pixel_format());
    unsafe { frames.attach(encoder.as_mut_ptr()) };
    encoder.set_time_base(input_config.time_base);
    encoder.set_frame_rate(Some(input_config.frame_rate));
    encoder.set_colorspace(color::Space::BT709);
    encoder.set_color_range(color::Range::MPEG);
    unsafe {
        (*encoder.as_mut_ptr()).color_primaries = ffi::AVColorPrimaries::AVCOL_PRI_BT709;
        (*encoder.as_mut_ptr()).color_trc = ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
    }
    encoder.set_bit_rate(bitrate);
    encoder.set_max_bit_rate(bitrate * 3 / 2);

    encoder.open_as_with(codec, encoder_options)
}
