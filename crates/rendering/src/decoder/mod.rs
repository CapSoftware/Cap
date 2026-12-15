use crate::{
    cpu_yuv::YuvMatrix,
    frame_spans::{Fingerprint, FingerprintHasher},
};
use ::ffmpeg::Rational;
use std::{
    fmt,
    path::PathBuf,
    sync::{Arc, OnceLock, Weak, mpsc},
    time::Duration,
};
use tokio::sync::oneshot;
use tracing::info;

#[cfg(target_os = "macos")]
use cidre::{arc::R, cv};
#[cfg(target_os = "macos")]
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "macos")]
mod avassetreader;
mod ffmpeg;
mod frame_converter;
#[cfg(target_os = "windows")]
mod media_foundation;
#[cfg(test)]
mod model;
#[cfg(target_os = "macos")]
pub mod multi_position;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecoderType {
    #[cfg(target_os = "macos")]
    AVAssetReader,
    #[cfg(target_os = "windows")]
    MediaFoundation,
    FFmpegHardware,
    FFmpegSoftware,
}

impl DecoderType {
    pub fn is_hardware_accelerated(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            DecoderType::AVAssetReader => true,
            #[cfg(target_os = "windows")]
            DecoderType::MediaFoundation => true,
            DecoderType::FFmpegHardware => true,
            DecoderType::FFmpegSoftware => false,
        }
    }
}

impl fmt::Display for DecoderType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            #[cfg(target_os = "macos")]
            DecoderType::AVAssetReader => write!(f, "AVAssetReader (hardware)"),
            #[cfg(target_os = "windows")]
            DecoderType::MediaFoundation => write!(f, "MediaFoundation (hardware)"),
            DecoderType::FFmpegHardware => write!(f, "FFmpeg (hardware)"),
            DecoderType::FFmpegSoftware => write!(f, "FFmpeg (software)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DecoderStatus {
    pub decoder_type: DecoderType,
    pub video_width: u32,
    pub video_height: u32,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DecoderInitResult {
    pub width: u32,
    pub height: u32,
    pub decoder_type: DecoderType,
}

#[cfg(target_os = "windows")]
use windows::Win32::{Foundation::HANDLE, Graphics::Direct3D11::ID3D11Texture2D};

#[cfg(target_os = "windows")]
pub struct SendableD3D11Texture {
    texture: ID3D11Texture2D,
    shared_handle: Option<HANDLE>,
    y_handle: Option<HANDLE>,
    uv_handle: Option<HANDLE>,
}

#[cfg(target_os = "windows")]
unsafe impl Send for SendableD3D11Texture {}
#[cfg(target_os = "windows")]
unsafe impl Sync for SendableD3D11Texture {}

#[cfg(target_os = "windows")]
impl SendableD3D11Texture {
    pub fn new(texture: ID3D11Texture2D) -> Self {
        Self {
            texture,
            shared_handle: None,
            y_handle: None,
            uv_handle: None,
        }
    }

    pub fn new_with_handle(texture: ID3D11Texture2D, shared_handle: Option<HANDLE>) -> Self {
        Self {
            texture,
            shared_handle,
            y_handle: None,
            uv_handle: None,
        }
    }

    pub fn inner(&self) -> &ID3D11Texture2D {
        &self.texture
    }

    pub fn shared_handle(&self) -> Option<HANDLE> {
        self.shared_handle
    }

    pub fn y_handle(&self) -> Option<HANDLE> {
        self.y_handle
    }

    pub fn uv_handle(&self) -> Option<HANDLE> {
        self.uv_handle
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Nv12,
    Yuv420p,
}

#[derive(Clone, Copy)]
struct SamplePresentation {
    secs: f64,
    duration_secs: f64,
    verified_clip: bool,
    verified_start: bool,
    damaged: bool,
}

#[derive(Clone)]
pub struct DecodedFrame {
    data: Arc<Vec<u8>>,
    width: u32,
    height: u32,
    format: PixelFormat,
    matrix: YuvMatrix,
    y_stride: u32,
    uv_stride: u32,
    // Borrowed decoded planes: the cache owns the AVFrame instead of copying
    // its planes into `data`. Layers use the backing as the per-frame storage
    // identity so re-requesting the same decoded frame skips the upload.
    ffmpeg_backing: Option<Arc<::ffmpeg::frame::Video>>,
    #[cfg(target_os = "macos")]
    image_buf_backing: Option<Arc<SendableImageBuf>>,
    #[cfg(target_os = "windows")]
    d3d11_texture_backing: Option<Arc<SendableD3D11Texture>>,
    #[cfg(target_os = "linux")]
    cuda_nv12: Option<Arc<crate::linux_gpu::CudaNv12Frame>>,
    // Frame buffers are recycled only after the last frame handle drops, so a
    // handle's pixels and cached digest cannot change while it is alive.
    content_digest: Arc<OnceLock<Fingerprint>>,
    presentation: Option<SamplePresentation>,
}

#[cfg(target_os = "macos")]
struct SendableImageBuf {
    image_buf: Mutex<Option<R<cv::ImageBuf>>>,
    raw_data: OnceLock<Vec<u8>>,
    imports: Option<std::sync::Weak<crate::yuv_converter::IOSurfaceImports>>,
}

#[cfg(target_os = "macos")]
// SAFETY: all CVPixelBuffer access is serialized by `image_buf`, and the Core
// Foundation object remains retained for the lifetime of this wrapper.
unsafe impl Send for SendableImageBuf {}
#[cfg(target_os = "macos")]
// SAFETY: see the `Send` implementation above.
unsafe impl Sync for SendableImageBuf {}

#[cfg(target_os = "macos")]
impl SendableImageBuf {
    fn new(
        image_buf: R<cv::ImageBuf>,
        imports: Option<std::sync::Weak<crate::yuv_converter::IOSurfaceImports>>,
    ) -> Self {
        Self {
            image_buf: Mutex::new(Some(image_buf)),
            raw_data: OnceLock::new(),
            imports,
        }
    }

    fn with_image_buf<T>(&self, f: impl FnOnce(&cv::ImageBuf) -> T) -> Option<T> {
        let image_buf = self
            .image_buf
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        image_buf.as_deref().map(f)
    }

    fn raw_data(&self) -> &[u8] {
        self.raw_data.get_or_init(|| {
            let mut image_buf_guard = self
                .image_buf
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(image_buf) = image_buf_guard.as_mut() else {
                return Vec::new();
            };

            unsafe {
                image_buf
                    .lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY)
                    .result()
                    .unwrap();
            }

            let y_size = image_buf.plane_bytes_per_row(0) * image_buf.plane_height(0);
            let uv_size = image_buf.plane_bytes_per_row(1) * image_buf.plane_height(1);
            let y_plane =
                unsafe { std::slice::from_raw_parts(image_buf.plane_base_address(0), y_size) };
            let uv_plane =
                unsafe { std::slice::from_raw_parts(image_buf.plane_base_address(1), uv_size) };

            let mut data = Vec::with_capacity(y_size + uv_size);
            data.extend_from_slice(y_plane);
            data.extend_from_slice(uv_plane);

            unsafe {
                image_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::READ_ONLY);
            }

            // CPU consumers no longer need the IOSurface after its planes have
            // been copied. Releasing it keeps cache accounting at one frame
            // instead of retaining both the CVPixelBuffer and its materialized
            // bytes for the lifetime of the cache entry.
            *image_buf_guard = None;

            data
        })
    }
}

#[derive(Clone)]
pub(crate) struct DecodedFrameStorageIdentity {
    data: Option<Weak<Vec<u8>>>,
    ffmpeg_backing: Option<Weak<::ffmpeg::frame::Video>>,
    width: u32,
    height: u32,
    format: PixelFormat,
    y_stride: u32,
    uv_stride: u32,
}

impl DecodedFrameStorageIdentity {
    pub(crate) fn matches(&self, other: &Self) -> bool {
        let same_storage = match (&self.data, &other.data) {
            (Some(data), Some(other_data)) => data.ptr_eq(other_data),
            (None, None) => true,
            _ => false,
        };
        let same_ffmpeg_backing = match (&self.ffmpeg_backing, &other.ffmpeg_backing) {
            (Some(backing), Some(other_backing)) => backing.ptr_eq(other_backing),
            (None, None) => true,
            _ => false,
        };
        same_storage
            && same_ffmpeg_backing
            && self.width == other.width
            && self.height == other.height
            && self.format == other.format
            && self.y_stride == other.y_stride
            && self.uv_stride == other.uv_stride
    }
}

impl fmt::Debug for DecodedFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DecodedFrame")
            .field("data_len", &self.byte_len())
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("y_stride", &self.y_stride)
            .field("uv_stride", &self.uv_stride)
            .finish()
    }
}

impl DecodedFrame {
    pub fn new(data: Vec<u8>, width: u32, height: u32) -> Self {
        Self {
            data: Arc::new(data),
            width,
            height,
            format: PixelFormat::Rgba,
            matrix: YuvMatrix::Bt601,
            y_stride: width * 4,
            uv_stride: 0,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    pub fn new_with_arc(data: Arc<Vec<u8>>, width: u32, height: u32) -> Self {
        Self {
            data,
            width,
            height,
            format: PixelFormat::Rgba,
            matrix: YuvMatrix::Bt601,
            y_stride: width * 4,
            uv_stride: 0,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    /// NV12 frame that never left GPU memory (NVDEC on Linux render hosts).
    /// `storage` is the decoder's per-frame allocation: layers compare it to
    /// skip re-uploading a frame they already hold (VFR holds, fps upsampling).
    #[cfg(target_os = "linux")]
    pub fn new_nv12_cuda(
        frame: Arc<crate::linux_gpu::CudaNv12Frame>,
        storage: Arc<Vec<u8>>,
    ) -> Self {
        Self {
            data: storage,
            width: frame.width,
            height: frame.height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride: frame.y_pitch as u32,
            uv_stride: frame.uv_pitch as u32,
            ffmpeg_backing: None,
            cuda_nv12: Some(frame),
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn cuda_nv12(&self) -> Option<&Arc<crate::linux_gpu::CudaNv12Frame>> {
        self.cuda_nv12.as_ref()
    }

    pub fn new_nv12(data: Vec<u8>, width: u32, height: u32, y_stride: u32, uv_stride: u32) -> Self {
        Self {
            data: Arc::new(data),
            width,
            height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    pub fn new_nv12_with_arc(
        data: Arc<Vec<u8>>,
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self {
            data,
            width,
            height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    fn with_ffmpeg_backing(
        frame: Arc<::ffmpeg::frame::Video>,
        width: u32,
        height: u32,
        format: PixelFormat,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self {
            data: Arc::new(Vec::new()),
            width,
            height,
            format,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: Some(frame),
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    pub(crate) fn new_nv12_with_ffmpeg_frame(
        frame: Arc<::ffmpeg::frame::Video>,
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self::with_ffmpeg_backing(frame, width, height, PixelFormat::Nv12, y_stride, uv_stride)
    }

    pub(crate) fn new_yuv420p_with_ffmpeg_frame(
        frame: Arc<::ffmpeg::frame::Video>,
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self::with_ffmpeg_backing(
            frame,
            width,
            height,
            PixelFormat::Yuv420p,
            y_stride,
            uv_stride,
        )
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn new_nv12_with_image_buf(
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
        image_buf: R<cv::ImageBuf>,
        imports: Option<std::sync::Weak<crate::yuv_converter::IOSurfaceImports>>,
    ) -> Self {
        Self {
            data: Arc::new(Vec::new()),
            width,
            height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: None,
            image_buf_backing: Some(Arc::new(SendableImageBuf::new(image_buf, imports))),
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    pub fn new_yuv420p(
        data: Vec<u8>,
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self {
            data: Arc::new(data),
            width,
            height,
            format: PixelFormat::Yuv420p,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    pub fn new_yuv420p_with_arc(
        data: Arc<Vec<u8>>,
        width: u32,
        height: u32,
        y_stride: u32,
        uv_stride: u32,
    ) -> Self {
        Self {
            data,
            width,
            height,
            format: PixelFormat::Yuv420p,
            matrix: YuvMatrix::Bt601,
            y_stride,
            uv_stride,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            #[cfg(target_os = "windows")]
            d3d11_texture_backing: None,
            #[cfg(target_os = "linux")]
            cuda_nv12: None,
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    #[cfg(target_os = "windows")]
    pub fn new_nv12_with_d3d11_texture(width: u32, height: u32, texture: ID3D11Texture2D) -> Self {
        Self {
            data: Arc::new(Vec::new()),
            width,
            height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride: width,
            uv_stride: width,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            d3d11_texture_backing: Some(Arc::new(SendableD3D11Texture::new(texture))),
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    #[cfg(target_os = "windows")]
    pub fn new_nv12_with_d3d11_texture_and_handle(
        width: u32,
        height: u32,
        texture: ID3D11Texture2D,
        shared_handle: Option<HANDLE>,
    ) -> Self {
        Self {
            data: Arc::new(Vec::new()),
            width,
            height,
            format: PixelFormat::Nv12,
            matrix: YuvMatrix::Bt601,
            y_stride: width,
            uv_stride: width,
            ffmpeg_backing: None,
            #[cfg(target_os = "macos")]
            image_buf_backing: None,
            d3d11_texture_backing: Some(Arc::new(SendableD3D11Texture::new_with_handle(
                texture,
                shared_handle,
            ))),
            content_digest: Arc::new(OnceLock::new()),
            presentation: None,
        }
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::redundant_closure)]
    pub fn d3d11_texture_backing(&self) -> Option<&ID3D11Texture2D> {
        self.d3d11_texture_backing.as_ref().map(|b| b.inner())
    }

    #[cfg(target_os = "windows")]
    pub fn d3d11_shared_handle(&self) -> Option<HANDLE> {
        self.d3d11_texture_backing
            .as_ref()
            .and_then(|b| b.shared_handle())
    }

    #[cfg(target_os = "windows")]
    pub fn d3d11_y_handle(&self) -> Option<HANDLE> {
        self.d3d11_texture_backing
            .as_ref()
            .and_then(|b| b.y_handle())
    }

    #[cfg(target_os = "windows")]
    pub fn d3d11_uv_handle(&self) -> Option<HANDLE> {
        self.d3d11_texture_backing
            .as_ref()
            .and_then(|b| b.uv_handle())
    }

    /// Returns the frame's contiguous CPU bytes when it has them.
    ///
    /// Borrowed FFmpeg YUV frames expose their planes through [`Self::y_plane`],
    /// [`Self::uv_plane`], [`Self::u_plane`] and [`Self::v_plane`] instead and
    /// return an empty slice here.
    pub fn data(&self) -> &[u8] {
        #[cfg(target_os = "macos")]
        if self.data.is_empty()
            && let Some(backing) = &self.image_buf_backing
        {
            return backing.raw_data();
        }

        &self.data
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn with_image_buf<T>(&self, f: impl FnOnce(&cv::ImageBuf) -> T) -> Option<T> {
        self.image_buf_backing
            .as_ref()
            .and_then(|backing| backing.with_image_buf(f))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn iosurface_imports(&self) -> Option<Arc<crate::yuv_converter::IOSurfaceImports>> {
        self.image_buf_backing
            .as_ref()
            .and_then(|backing| backing.imports.as_ref()?.upgrade())
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// The Y'CbCr matrix to convert this frame's planes to RGB with.
    pub fn matrix(&self) -> YuvMatrix {
        self.matrix
    }

    pub fn with_matrix(mut self, matrix: YuvMatrix) -> Self {
        self.matrix = matrix;
        self
    }

    /// When the sample this frame was decoded from is presented, in seconds
    /// on the decoder's timeline (the one [`request_frame`] times use).
    pub fn presentation_secs(&self) -> Option<f64> {
        self.presentation.map(|sample| sample.secs)
    }

    pub(crate) fn with_presentation_secs(mut self, secs: f64) -> Self {
        self.presentation = Some(SamplePresentation {
            secs,
            duration_secs: 0.0,
            verified_clip: false,
            verified_start: false,
            damaged: false,
        });
        self
    }

    #[cfg(any(target_os = "macos", target_os = "windows", test))]
    pub(crate) fn with_sample_duration(mut self, duration_secs: f64) -> Self {
        if duration_secs.is_finite()
            && duration_secs > 0.0
            && let Some(sample) = &mut self.presentation
        {
            sample.duration_secs = duration_secs;
        }
        self
    }

    fn with_verified_start(mut self) -> Self {
        if let Some(sample) = &mut self.presentation {
            sample.verified_start = true;
        }
        self
    }

    pub fn byte_len(&self) -> usize {
        if !self.data.is_empty() {
            return self.data.len();
        }

        let y_bytes = (self.y_stride as usize).saturating_mul(self.height as usize);
        let uv_bytes = (self.uv_stride as usize).saturating_mul(self.height.div_ceil(2) as usize);

        match self.format {
            PixelFormat::Rgba => (self.width as usize)
                .saturating_mul(self.height as usize)
                .saturating_mul(4),
            PixelFormat::Nv12 => y_bytes.saturating_add(uv_bytes),
            PixelFormat::Yuv420p => y_bytes.saturating_add(uv_bytes.saturating_mul(2)),
        }
    }

    pub(crate) fn storage_identity(&self) -> DecodedFrameStorageIdentity {
        DecodedFrameStorageIdentity {
            // Borrowed planes have no `data` allocation of their own: reuse of
            // the same AVFrame must match through `ffmpeg_backing` instead.
            data: self
                .ffmpeg_backing
                .is_none()
                .then(|| Arc::downgrade(&self.data)),
            ffmpeg_backing: self.ffmpeg_backing.as_ref().map(Arc::downgrade),
            width: self.width,
            height: self.height,
            format: self.format,
            y_stride: self.y_stride,
            uv_stride: self.uv_stride,
        }
    }

    fn ffmpeg_plane(&self, index: usize, stride: u32, height: u32) -> Option<&[u8]> {
        let frame = self.ffmpeg_backing.as_ref()?;
        let size = (stride as usize).checked_mul(height as usize)?;
        frame.data(index).get(..size)
    }

    pub fn y_plane(&self) -> Option<&[u8]> {
        if self.ffmpeg_backing.is_some() {
            return self.ffmpeg_plane(0, self.y_stride, self.height);
        }

        match self.format {
            PixelFormat::Nv12 | PixelFormat::Yuv420p => {
                let y_size = self
                    .y_stride
                    .checked_mul(self.height)
                    .and_then(|v| usize::try_from(v).ok())?;
                self.data().get(..y_size)
            }
            PixelFormat::Rgba => None,
        }
    }

    pub fn uv_plane(&self) -> Option<&[u8]> {
        if self.ffmpeg_backing.is_some() {
            return match self.format {
                PixelFormat::Nv12 => self.ffmpeg_plane(1, self.uv_stride, self.height.div_ceil(2)),
                _ => None,
            };
        }

        match self.format {
            PixelFormat::Nv12 => {
                let y_size = self
                    .y_stride
                    .checked_mul(self.height)
                    .and_then(|v| usize::try_from(v).ok())?;
                self.data().get(y_size..)
            }
            PixelFormat::Yuv420p | PixelFormat::Rgba => None,
        }
    }

    pub fn u_plane(&self) -> Option<&[u8]> {
        if self.ffmpeg_backing.is_some() {
            return match self.format {
                PixelFormat::Yuv420p => {
                    self.ffmpeg_plane(1, self.uv_stride, self.height.div_ceil(2))
                }
                _ => None,
            };
        }

        match self.format {
            PixelFormat::Yuv420p => {
                let y_size = self
                    .y_stride
                    .checked_mul(self.height)
                    .and_then(|v| usize::try_from(v).ok())?;
                let u_size = self
                    .uv_stride
                    .checked_mul(self.height.div_ceil(2))
                    .and_then(|v| usize::try_from(v).ok())?;
                let u_end = y_size.checked_add(u_size)?;
                self.data().get(y_size..u_end)
            }
            _ => None,
        }
    }

    pub fn v_plane(&self) -> Option<&[u8]> {
        if self.ffmpeg_backing.is_some() {
            return match self.format {
                PixelFormat::Yuv420p => {
                    self.ffmpeg_plane(2, self.uv_stride, self.height.div_ceil(2))
                }
                _ => None,
            };
        }

        match self.format {
            PixelFormat::Yuv420p => {
                let y_size = self
                    .y_stride
                    .checked_mul(self.height)
                    .and_then(|v| usize::try_from(v).ok())?;
                let u_size = self
                    .uv_stride
                    .checked_mul(self.height.div_ceil(2))
                    .and_then(|v| usize::try_from(v).ok())?;
                let v_start = y_size.checked_add(u_size)?;
                self.data().get(v_start..)
            }
            _ => None,
        }
    }

    pub fn y_stride(&self) -> u32 {
        self.y_stride
    }

    pub fn uv_stride(&self) -> u32 {
        self.uv_stride
    }

    fn content_digest(&self) -> Option<Fingerprint> {
        if let Some(digest) = self.content_digest.get() {
            return Some(*digest);
        }
        let digest = self.compute_content_digest()?;
        let _ = self.content_digest.set(digest);
        Some(digest)
    }

    fn content_sample_matches(&self, other: &Self) -> bool {
        const SAMPLE_BYTES: usize = 128;
        fn sample_matches(left: &[u8], right: &[u8]) -> bool {
            if left.len() != right.len() {
                return false;
            }
            if left.is_empty() {
                return true;
            }
            let head = SAMPLE_BYTES.min(left.len());
            if left[..head] != right[..head] {
                return false;
            }
            let tail_start = left.len().saturating_sub(SAMPLE_BYTES);
            left[tail_start..] == right[tail_start..]
        }
        match self.format {
            PixelFormat::Rgba => sample_matches(self.data(), other.data()),
            PixelFormat::Nv12 => match (
                self.y_plane(),
                other.y_plane(),
                self.uv_plane(),
                other.uv_plane(),
            ) {
                (Some(y), Some(other_y), Some(uv), Some(other_uv)) => {
                    sample_matches(y, other_y) && sample_matches(uv, other_uv)
                }
                _ => false,
            },
            PixelFormat::Yuv420p => match (
                self.y_plane(),
                other.y_plane(),
                self.u_plane(),
                other.u_plane(),
                self.v_plane(),
                other.v_plane(),
            ) {
                (Some(y), Some(other_y), Some(u), Some(other_u), Some(v), Some(other_v)) => {
                    sample_matches(y, other_y)
                        && sample_matches(u, other_u)
                        && sample_matches(v, other_v)
                }
                _ => false,
            },
        }
    }

    fn content_exact_eq(&self, other: &Self) -> bool {
        match self.format {
            PixelFormat::Rgba => self.data() == other.data(),
            PixelFormat::Nv12 => match (
                self.y_plane(),
                other.y_plane(),
                self.uv_plane(),
                other.uv_plane(),
            ) {
                (Some(y), Some(other_y), Some(uv), Some(other_uv)) => {
                    y == other_y && uv == other_uv
                }
                _ => false,
            },
            PixelFormat::Yuv420p => match (
                self.y_plane(),
                other.y_plane(),
                self.u_plane(),
                other.u_plane(),
                self.v_plane(),
                other.v_plane(),
            ) {
                (Some(y), Some(other_y), Some(u), Some(other_u), Some(v), Some(other_v)) => {
                    y == other_y && u == other_u && v == other_v
                }
                _ => false,
            },
        }
    }

    fn digest_pixel_eq(&self, other: &Self) -> bool {
        const CONTENT_DIGEST_MIN_BYTES: usize = 4096;
        if !self.content_sample_matches(other) {
            return false;
        }
        if self.byte_len() <= CONTENT_DIGEST_MIN_BYTES {
            return self.content_exact_eq(other);
        }
        match (self.content_digest(), other.content_digest()) {
            (Some(left), Some(right)) => {
                crate::frame_spans::note_content_digest_compare();
                left == right
            }
            _ => false,
        }
    }

    fn compute_content_digest(&self) -> Option<Fingerprint> {
        #[cfg(target_os = "windows")]
        if self.d3d11_texture_backing.is_some() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if self.cuda_nv12.is_some() {
            return None;
        }
        let digest = match self.format {
            PixelFormat::Rgba => content_fingerprint(&[self.data()]),
            PixelFormat::Nv12 => content_fingerprint(&[self.y_plane()?, self.uv_plane()?]),
            PixelFormat::Yuv420p => {
                content_fingerprint(&[self.y_plane()?, self.u_plane()?, self.v_plane()?])
            }
        };
        crate::frame_spans::note_content_digest_computed(self.byte_len() as u64);
        Some(digest)
    }

    pub fn pixel_content_eq(&self, other: &Self) -> bool {
        if self.width != other.width
            || self.height != other.height
            || self.format != other.format
            || self.matrix != other.matrix
            || self.y_stride != other.y_stride
            || self.uv_stride != other.uv_stride
        {
            return false;
        }

        crate::frame_spans::note_content_compare();
        if self.storage_identity().matches(&other.storage_identity()) {
            crate::frame_spans::note_storage_identity_match();
            return true;
        }

        #[cfg(target_os = "macos")]
        if self.image_buf_backing.is_some() || other.image_buf_backing.is_some() {
            if self.image_buf_backing.is_none() || other.image_buf_backing.is_none() {
                return false;
            }
            return self.digest_pixel_eq(other);
        }
        #[cfg(target_os = "windows")]
        if self.d3d11_texture_backing.is_some() || other.d3d11_texture_backing.is_some() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if self.cuda_nv12.is_some() || other.cuda_nv12.is_some() {
            return false;
        }

        self.digest_pixel_eq(other)
    }
}

pub(crate) fn content_fingerprint(parts: &[&[u8]]) -> Fingerprint {
    #[cfg(target_arch = "aarch64")]
    {
        unsafe { content_fingerprint_neon(parts) }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        content_fingerprint_portable(parts)
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn content_fingerprint_neon(parts: &[&[u8]]) -> Fingerprint {
    use std::arch::aarch64::*;

    unsafe {
        let mut acc0 = vld1q_u32([0x9e37_79b9u32, 0x85eb_ca6b, 0xc2b2_ae35, 0x27d4_eb2f].as_ptr());
        let mut acc1 = vld1q_u32([0x1656_67b1u32, 0xd3a2_6453, 0xfd70_4dd7, 0x94d0_49bb].as_ptr());
        let mut acc2 = vld1q_u32([0xbf58_476du32, 0x1ce4_e5b9, 0x94d0_49bb, 0x1331_11eb].as_ptr());
        let mut acc3 = vld1q_u32([0x243f_6a88u32, 0x85a3_08d3, 0x1319_8a2e, 0x0370_7344].as_ptr());
        let mul0 = vdupq_n_u32(0x9e37_79b9);
        let mul1 = vdupq_n_u32(0x85eb_ca77);
        let mul2 = vdupq_n_u32(0xc2b2_ae3d);
        let mul3 = vdupq_n_u32(0x27d4_eb2f);
        let mut total_bytes = 0u64;
        let mut slice_count = 0u64;

        for bytes in parts {
            total_bytes = total_bytes.wrapping_add(bytes.len() as u64);
            slice_count = slice_count.wrapping_add(1);
            let mut offset = 0usize;
            while offset + 64 <= bytes.len() {
                let ptr = bytes.as_ptr().add(offset);
                let v0 = vld1q_u32(ptr.cast());
                let v1 = vld1q_u32(ptr.add(16).cast());
                let v2 = vld1q_u32(ptr.add(32).cast());
                let v3 = vld1q_u32(ptr.add(48).cast());
                acc0 = vmulq_u32(veorq_u32(acc0, v0), mul0);
                acc1 = vmulq_u32(veorq_u32(acc1, v1), mul1);
                acc2 = vmulq_u32(veorq_u32(acc2, v2), mul2);
                acc3 = vmulq_u32(veorq_u32(acc3, v3), mul3);
                acc0 = veorq_u32(acc0, vorrq_u32(vshlq_n_u32(acc0, 7), vshrq_n_u32(acc0, 25)));
                acc1 = veorq_u32(
                    acc1,
                    vorrq_u32(vshlq_n_u32(acc1, 11), vshrq_n_u32(acc1, 21)),
                );
                acc2 = veorq_u32(
                    acc2,
                    vorrq_u32(vshlq_n_u32(acc2, 19), vshrq_n_u32(acc2, 13)),
                );
                acc3 = veorq_u32(acc3, vorrq_u32(vshlq_n_u32(acc3, 29), vshrq_n_u32(acc3, 3)));
                offset += 64;
            }
            let remaining = bytes.len() - offset;
            if remaining > 0 {
                let mut tail = [0u8; 64];
                tail[..remaining].copy_from_slice(&bytes[offset..]);
                let rem_vec = vdupq_n_u32(remaining as u32 ^ 0x5bd1_e995);
                acc0 = veorq_u32(acc0, rem_vec);
                let ptr = tail.as_ptr();
                let v0 = vld1q_u32(ptr.cast());
                let v1 = vld1q_u32(ptr.add(16).cast());
                let v2 = vld1q_u32(ptr.add(32).cast());
                let v3 = vld1q_u32(ptr.add(48).cast());
                acc0 = vmulq_u32(veorq_u32(acc0, v0), mul0);
                acc1 = vmulq_u32(veorq_u32(acc1, v1), mul1);
                acc2 = vmulq_u32(veorq_u32(acc2, v2), mul2);
                acc3 = vmulq_u32(veorq_u32(acc3, v3), mul3);
                acc0 = veorq_u32(acc0, vorrq_u32(vshlq_n_u32(acc0, 7), vshrq_n_u32(acc0, 25)));
                acc1 = veorq_u32(
                    acc1,
                    vorrq_u32(vshlq_n_u32(acc1, 11), vshrq_n_u32(acc1, 21)),
                );
                acc2 = veorq_u32(
                    acc2,
                    vorrq_u32(vshlq_n_u32(acc2, 19), vshrq_n_u32(acc2, 13)),
                );
                acc3 = veorq_u32(acc3, vorrq_u32(vshlq_n_u32(acc3, 29), vshrq_n_u32(acc3, 3)));
            }
        }

        let mut lanes = [0u32; 16];
        vst1q_u32(lanes.as_mut_ptr(), acc0);
        vst1q_u32(lanes.as_mut_ptr().add(4), acc1);
        vst1q_u32(lanes.as_mut_ptr().add(8), acc2);
        vst1q_u32(lanes.as_mut_ptr().add(12), acc3);
        let mut hasher = FingerprintHasher::new();
        for lane in lanes {
            hasher.write_u32(lane);
        }
        hasher.write_u64(total_bytes);
        hasher.write_u64(slice_count);
        hasher.finish()
    }
}

#[cfg_attr(target_arch = "aarch64", allow(dead_code))]
fn content_fingerprint_portable(parts: &[&[u8]]) -> Fingerprint {
    // xxHash-style 4-lane mixing. Each 32-byte stripe is multiplied into the
    // lanes, so changes anywhere in a large frame remain observable (the
    // previous rotate/xor formulation was nilpotent over GF(2) and forgot all
    // but the last ~16 chunks).
    const P1: u64 = 0x9e37_79b1_85eb_ca87;
    const P2: u64 = 0xc2b2_ae3d_27d4_eb4f;
    const P3: u64 = 0x1656_67b1_9e37_79f9;
    const P4: u64 = 0x85eb_ca77_c2b2_ae63;
    const P5: u64 = 0x27d4_eb2f_1656_67c5;
    let mut acc = [P1 ^ P2, P2 ^ P3, P3 ^ P4, P4 ^ P5];
    let mut total_bytes = 0u64;
    let mut slice_count = 0u64;
    for bytes in parts {
        total_bytes = total_bytes.wrapping_add(bytes.len() as u64);
        slice_count = slice_count.wrapping_add(1);
        let mut chunks = bytes.chunks_exact(32);
        for chunk in &mut chunks {
            for (lane, word) in chunk.chunks_exact(8).enumerate() {
                let value = u64::from_le_bytes(word.try_into().expect("eight bytes"));
                acc[lane] = acc[lane]
                    .wrapping_add(value.wrapping_mul(P2))
                    .rotate_left(31)
                    .wrapping_mul(P1);
            }
        }
        let mut remainder = chunks.remainder();
        if !remainder.is_empty() {
            acc[0] = acc[0].wrapping_add((remainder.len() as u64).wrapping_mul(P5));
            while remainder.len() >= 8 {
                let value = u64::from_le_bytes(remainder[..8].try_into().expect("eight bytes"));
                acc[0] = acc[0]
                    .wrapping_add(value.wrapping_mul(P2))
                    .rotate_left(27)
                    .wrapping_mul(P1);
                remainder = &remainder[8..];
            }
            if !remainder.is_empty() {
                let mut tail = [0u8; 8];
                tail[..remainder.len()].copy_from_slice(remainder);
                let value = u64::from_le_bytes(tail);
                acc[1] = acc[1]
                    .wrapping_add(value.wrapping_mul(P3))
                    .rotate_left(29)
                    .wrapping_mul(P4)
                    ^ ((remainder.len() as u64) << 8);
            }
        }
    }
    let mut hasher = FingerprintHasher::new();
    for lane in acc {
        hasher.write_u64(lane);
    }
    hasher.write_u64(total_bytes);
    hasher.write_u64(slice_count);
    hasher.finish()
}

pub enum VideoDecoderMessage {
    GetFrame(
        f32,
        FrameRequest,
        tokio::sync::oneshot::Sender<DecodedFrame>,
    ),
}

pub struct FrameRequest {
    pub max_fallback_distance: u32,
    pub exact: Option<ExactFrame>,
}

impl FrameRequest {
    pub fn new(max_fallback_distance: u32) -> Self {
        Self {
            max_fallback_distance,
            exact: None,
        }
    }
}

/// Set on an offline export request. The FFmpeg reader answers it with the
/// frame on screen at the requested time, never an older one passed off after
/// a decode error. When decoding fails it decodes again in software from the
/// keyframe before the request; when that fails too it marks the request
/// failed and drops the reply.
#[derive(Clone, Default)]
pub struct ExactFrame {
    failed: Arc<std::sync::atomic::AtomicBool>,
    clip_end: Option<f64>,
}

impl ExactFrame {
    pub(crate) fn fail(&self) {
        self.failed
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn failed(&self) -> bool {
        self.failed.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// The source's Y'CbCr matrix from its colour tag, for decoders that do not
/// see FFmpeg frames (Media Foundation), and whether its chroma is 4:2:0.
/// BT.601 and unknown chroma when the file cannot be read.
#[cfg(target_os = "windows")]
pub(crate) fn probe_yuv_layout(path: &std::path::Path) -> (YuvMatrix, Option<bool>) {
    ::ffmpeg::format::input(path)
        .ok()
        .and_then(|input| {
            let stream = input.streams().best(::ffmpeg::media::Type::Video)?;
            let context = ::ffmpeg::codec::Context::from_parameters(stream.parameters()).ok()?;
            let video = context.decoder().video().ok()?;
            Some((
                YuvMatrix::from_color_space(video.color_space()),
                cap_video_decode::ffmpeg::chroma_is_420(video.format(), unsafe {
                    &*stream.parameters().as_ptr()
                }),
            ))
        })
        .unwrap_or_default()
}

/// f32 steps of slack in [`request_frame`]. The time of frame `n` is the
/// f32 nearest `n / fps`, up to half a step below it (126 / 30 s is
/// 4.1999998 s), plus a step or two from the offsets added on the way; a
/// plain floor then asks for the frame before.
const REQUEST_SLACK_STEPS: f32 = 4.0;
/// Most slack, in frames. Past two hours at 240 fps four f32 steps near a
/// whole frame while half a step is still under a tenth of one, so the cap
/// keeps an aligned request off the next frame.
const REQUEST_SLACK_MAX_FRAMES: f64 = 0.25;

/// The decoder grid index a request for `time` asks for: the frame on screen
/// at `time`, `floor(time * fps)` once `time` is lifted by
/// [`REQUEST_SLACK_STEPS`] f32 steps, at most [`REQUEST_SLACK_MAX_FRAMES`].
pub fn request_frame(time: f32, fps: u32) -> u32 {
    (f64::from(time) * f64::from(fps) + request_slack_frames(time, fps)).floor() as u32
}

fn request_slack_frames(time: f32, fps: u32) -> f64 {
    let magnitude = time.abs();
    let step = f32::from_bits(magnitude.to_bits() + 1) - magnitude;
    (f64::from(step * REQUEST_SLACK_STEPS) * f64::from(fps)).min(REQUEST_SLACK_MAX_FRAMES)
}

/// The grid index past [`request_frame`] whose sample may already be on
/// screen at `time`. Samples are filed under the nearest grid index
/// ([`pts_to_frame`]), so one captured in the second half of the cell
/// before index `n + 1` is filed under `n + 1` even though it is on screen
/// at a request time between its capture and `n + 1`. That only happens
/// when the request itself lands past the middle of its cell, which grid
/// aligned requests never do: their answers depend on [`request_frame`]
/// alone.
pub fn request_next_frame(time: f32, fps: u32) -> Option<u32> {
    let frame = request_frame(time, fps);
    let into_cell = f64::from(time) * f64::from(fps) - f64::from(frame);
    // A time past the grid's range saturates `frame`, which leaves the cell
    // (or is not a number) and has no next index.
    if !(into_cell > 0.5 + request_slack_frames(time, fps) && into_cell < 1.0) {
        return None;
    }
    frame.checked_add(1)
}

/// Whether a sample presented at `secs` is on screen at request `time`.
pub fn presented_by(secs: f64, time: f32, fps: u32) -> bool {
    secs <= f64::from(time) + request_slack_frames(time, fps) / f64::from(fps)
}

fn matches_presentation_time(secs: f64, time: f32, fps: u32) -> bool {
    fps != 0 && (secs - f64::from(time)).abs() <= request_slack_frames(time, fps) / f64::from(fps)
}

fn in_requested_cell(secs: f64, time: f32, fps: u32) -> bool {
    fps != 0 && (secs * f64::from(fps)).round() as u32 == request_frame(time, fps)
}

impl SamplePresentation {
    fn covers_clip_time(self, time: f32, fps: u32, end: f64) -> bool {
        if self.damaged || !self.secs.is_finite() || self.secs >= end {
            return false;
        }
        if matches_presentation_time(self.secs, time, fps) {
            return true;
        }
        let next = self.secs + self.duration_secs;
        presented_by(self.secs, time, fps)
            && !presented_by(next, time, fps)
            && (in_requested_cell(self.secs, time, fps)
                || next >= end
                || !in_requested_cell(next, time, fps))
    }
}

fn answered_frame(frame: &DecodedFrame) -> Option<&DecodedFrame> {
    Some(frame)
}

/// How long a playback or preview request waits for the next grid index
/// ([`request_next_frame`]) before it settles for the grid answer. Exports
/// wait as long as for any frame, so their output does not depend on load.
const LOOKAHEAD_TIMEOUT_MS: u64 = 250;

/// Callers box this future: it holds both reads, and the export future that
/// awaits it is already deep on debug-build stacks.
/// Reads the newest sample on screen at `time` through `fetch`, which takes
/// a time before the decoder's offset is added (`decoder_time` is `time`
/// with it). A request past the middle of its grid cell also asks for the
/// next grid index: a sample filed there can have been captured before
/// `time` ([`request_next_frame`]), and answering with the one before it
/// would show the screen a frame behind the cursor, which is drawn at
/// `time` exactly. Every decoder handle reads through here, so the editor,
/// the preparing preview and exports pick the same sample.
///
/// `fetch_next` reads the next index: `Ok(None)` when it has nothing to
/// offer (missing, slow, failed), which keeps the grid answer. Only an
/// export returns `Err` from it, for a decode that really stalled.
async fn read_presented_frame<T, E, Fut, NextFut>(
    decoder_time: f32,
    fps: u32,
    time: f32,
    frame_of: for<'a> fn(&'a T) -> Option<&'a DecodedFrame>,
    into_answer: fn(DecodedFrame) -> T,
    fetch: impl FnOnce(f32) -> Fut,
    fetch_next: impl FnOnce(f32) -> NextFut,
) -> Result<T, E>
where
    Fut: std::future::Future<Output = Result<T, E>>,
    NextFut: std::future::Future<Output = Result<Option<DecodedFrame>, E>>,
{
    let Some(next_frame) = (fps > 0)
        .then(|| request_next_frame(decoder_time, fps))
        .flatten()
    else {
        return fetch(time).await;
    };
    // A quarter into the next cell, so the f32 offset round trip cannot land
    // the request back on this cell.
    let next_cell_time = (f64::from(next_frame) + 0.25) / f64::from(fps);
    let next_time = time + (next_cell_time - f64::from(decoder_time)) as f32;
    // One after the other: sent together, the two requests reach the
    // AVAssetReader decoder in one batch or two depending on timing, and the
    // two take different reader paths.
    let frame = fetch(time).await;
    if frame
        .as_ref()
        .ok()
        .and_then(frame_of)
        .and_then(|frame| frame.presentation)
        .is_some_and(|sample| sample.verified_clip)
    {
        return frame;
    }
    // A hold of two cells or more (past the stream's end, or a long gap) has
    // nothing filed under the next index, and the AVAssetReader decoder
    // counts each empty read past the end towards recreating its reader.
    let holding = frame
        .as_ref()
        .ok()
        .and_then(frame_of)
        .and_then(DecodedFrame::presentation_secs)
        .is_none_or(|secs| (secs * f64::from(fps)).round() + 1.0 < f64::from(next_frame - 1));
    if holding {
        return frame;
    }
    let Some(next) = fetch_next(next_time).await? else {
        return frame;
    };
    if next
        .presentation_secs()
        .is_some_and(|secs| presented_by(secs, decoder_time, fps))
    {
        return Ok(into_answer(next));
    }
    frame
}

pub(crate) fn pts_secs(pts: i64, time_base: Rational) -> f64 {
    pts as f64 * f64::from(time_base.numerator()) / f64::from(time_base.denominator())
}

pub fn pts_to_frame(pts: i64, time_base: Rational, fps: u32) -> u32 {
    (fps as f64 * ((pts as f64 * time_base.numerator() as f64) / (time_base.denominator() as f64)))
        .round() as u32
}

/// The largest frame, in pixels, that takes the full-chroma conversion and
/// that an import keeps unconverted: the media server's decode limit, which
/// fits 8K in either orientation. Larger frames convert as they always have.
pub const FULL_CHROMA_MAX_PIXELS: usize = 40_000_000;

pub const FRAME_CACHE_SIZE: usize = 90;
const DEFAULT_MAX_FALLBACK_DISTANCE: u32 = 90;

/// Bounds the pts-hole map. Holes are facts about the file, and a pooled
/// reader parked past a hole never re-vends it, so the map keeps every hole a
/// realistic recording has and only evicts on pathological inputs.
const MAX_TRACKED_HOLES: usize = 1 << 14;

/// Records a pts hole discovered from a decode-order vend jump (frames vend
/// in pts order, so a jump means no samples exist in between). When the map
/// is full it drops the hole farthest from the one just recorded: requests
/// trail the reader, so the newest holes are the ones about to be asked for.
pub(super) fn record_pts_hole(
    holes: &mut std::collections::BTreeMap<u32, u32>,
    start: u32,
    end: u32,
) {
    holes.insert(start, end);
    if holes.len() > MAX_TRACKED_HOLES
        && let (Some(&first), Some(&last)) = (holes.keys().next(), holes.keys().next_back())
    {
        let farthest = if start.abs_diff(first) >= start.abs_diff(last) {
            first
        } else {
            last
        };
        holes.remove(&farthest);
    }
}

/// How long an offline export waits for one decoded frame or one GPU readback
/// before it stops with an error. Deadlines shorter than this only log there:
/// export output must not depend on how loaded the machine is.
pub(crate) const EXPORT_STALL_LIMIT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq)]
enum FrameDeadline {
    /// Playback: a missed deadline returns no frame so the caller can move on.
    Drop,
    /// The first frame after a seek or for a paused preview. Nothing asks for
    /// it again, so on macOS a missed deadline switches to software decoding
    /// at once, which then answers it.
    Initial,
    /// Offline export: a missed deadline keeps waiting for the same reply.
    Wait,
    Clip {
        end: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportDecodeError {
    /// No answer within [`EXPORT_STALL_LIMIT`].
    Stalled { waited: Duration },
    /// The frame on screen at the requested time could not be decoded.
    Failed,
}

struct PreviewVerifier {
    name: &'static str,
    path: PathBuf,
    decoder: tokio::sync::OnceCell<Result<AsyncVideoDecoderHandle, String>>,
}

#[derive(Clone)]
pub struct AsyncVideoDecoderHandle {
    preview_verifier: Option<Arc<PreviewVerifier>>,
    sender: mpsc::Sender<VideoDecoderMessage>,
    offset: f64,
    status: DecoderStatus,
    max_fallback_distance: u32,
    /// The decoder's grid rate; 0 when unknown, which turns off the
    /// [`request_next_frame`] check.
    fps: u32,
    #[cfg(target_os = "macos")]
    fallback: Option<Arc<MacOsDecoderFallback>>,
    #[cfg(target_os = "macos")]
    sequential_access: Option<Arc<AtomicBool>>,
}

#[cfg(target_os = "macos")]
struct MacOsDecoderFallback {
    name: &'static str,
    path: PathBuf,
    fps: u32,
    decoder: tokio::sync::OnceCell<Result<AsyncVideoDecoderHandle, String>>,
    stall: Mutex<PrimaryStall>,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct PrimaryStall {
    timed_out_rounds: u32,
    last_timeout: Option<tokio::time::Instant>,
}

#[cfg(target_os = "macos")]
impl MacOsDecoderFallback {
    /// A single playback timeout is a busy machine, not a dead reader: only a
    /// reader that misses this many playback rounds in a row without
    /// delivering any frame is replaced by software decoding.
    const MAX_TIMED_OUT_ROUNDS: u32 = 3;

    fn new(name: &'static str, path: PathBuf, fps: u32) -> Self {
        Self {
            name,
            path,
            fps,
            decoder: tokio::sync::OnceCell::new(),
            stall: Mutex::new(PrimaryStall::default()),
        }
    }

    fn primary_answered(&self) {
        *self
            .stall
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = PrimaryStall::default();
    }

    /// Playback keeps many requests in flight, and one slow decode times them
    /// out together; only a request sent after the previous timeout starts a
    /// new round.
    fn primary_stalled(&self, sent_at: tokio::time::Instant) -> bool {
        let mut stall = self
            .stall
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if stall.last_timeout.is_none_or(|last| sent_at >= last) {
            stall.timed_out_rounds += 1;
            stall.last_timeout = Some(tokio::time::Instant::now());
        }
        stall.timed_out_rounds >= Self::MAX_TIMED_OUT_ROUNDS
    }
}

enum FrameReply {
    Frame(DecodedFrame),
    NoFrame,
    TimedOut,
}

impl AsyncVideoDecoderHandle {
    const INITIAL_SEEK_TIMEOUT_MS: u64 = 10000;
    const INITIAL_MAX_FALLBACK_DISTANCE: u32 = 2;

    fn normal_timeout_ms(&self) -> u64 {
        let pixels = (self.status.video_width as u64) * (self.status.video_height as u64);
        if pixels > 4_000_000 {
            4000
        } else if pixels > 2_000_000 {
            3000
        } else {
            2000
        }
    }

    pub async fn get_frame(&self, time: f32) -> Option<DecodedFrame> {
        self.get_frame_with_timeout(
            time,
            self.normal_timeout_ms(),
            self.max_fallback_distance,
            FrameDeadline::Drop,
        )
        .await
        .ok()
        .flatten()
    }

    pub async fn get_frame_initial(&self, time: f32) -> Option<DecodedFrame> {
        self.get_frame_with_timeout(
            time,
            Self::INITIAL_SEEK_TIMEOUT_MS,
            self.max_fallback_distance
                .min(Self::INITIAL_MAX_FALLBACK_DISTANCE),
            FrameDeadline::Initial,
        )
        .await
        .ok()
        .flatten()
    }

    /// Offline export: the decode deadline only triggers a warning. The same
    /// request keeps waiting, so a slow machine gets the same frame later
    /// instead of none. `Err` after `EXPORT_STALL_LIMIT`, or when the frame
    /// cannot be decoded (see [`ExactFrame`]).
    async fn get_frame_for_export(
        &self,
        time: f32,
        initial: bool,
        clip_end: Option<f64>,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        let (timeout_ms, max_fallback_distance) = if initial {
            (
                Self::INITIAL_SEEK_TIMEOUT_MS,
                self.max_fallback_distance
                    .min(Self::INITIAL_MAX_FALLBACK_DISTANCE),
            )
        } else {
            (self.normal_timeout_ms(), self.max_fallback_distance)
        };
        let deadline = clip_end.map_or(FrameDeadline::Wait, |end| FrameDeadline::Clip { end });
        self.get_frame_with_timeout(time, timeout_ms, max_fallback_distance, deadline)
            .await
    }

    pub(crate) async fn get_frame_for_clip(
        &self,
        time: f32,
        initial: bool,
        end: f64,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        let decoder_time = self.get_time(time);
        let clip_end = end + self.offset;
        let mut answer = self
            .get_frame_for_export(time, initial, Some(clip_end))
            .await?;
        if let Some(verifier) = self.native_preview_verifier()
            && !answer
                .as_ref()
                .and_then(|frame| frame.presentation)
                .is_some_and(|sample| {
                    sample.verified_clip
                        || sample.covers_clip_time(decoder_time, self.fps, clip_end)
                })
        {
            let decoder = verifier
                .decoder
                .get_or_init(|| async {
                    spawn_ffmpeg_decoder(
                        verifier.name,
                        verifier.path.clone(),
                        self.fps,
                        self.offset,
                        Duration::from_secs(30),
                        false,
                    )
                    .await
                })
                .await
                .as_ref()
                .map_err(|error| {
                    tracing::warn!(%error, "Could not verify the video sample for a clip");
                    ExportDecodeError::Failed
                })?;
            answer = decoder
                .get_frame_for_export(time, initial, Some(clip_end))
                .await?;
        }
        if answer
            .as_ref()
            .and_then(DecodedFrame::presentation_secs)
            .is_some_and(|pts| pts >= clip_end)
        {
            return Err(ExportDecodeError::Failed);
        }
        Ok(answer)
    }

    pub(crate) async fn get_frame_for_exact_preview(
        &self,
        time: f32,
        initial: bool,
        end: f64,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        let Some(frame) = self.get_frame_for_clip(time, initial, end).await? else {
            return Ok(None);
        };
        let decoder_time = self.get_time(time);
        if !frame.presentation.is_some_and(|sample| {
            !sample.damaged
                && sample.secs.is_finite()
                && (sample.verified_start
                    || (sample.verified_clip
                        && in_requested_cell(sample.secs, decoder_time, self.fps))
                    || self.fps == 0
                    || presented_by(sample.secs, decoder_time, self.fps))
        }) {
            tracing::warn!(decoder_time, presentation_secs = ?frame.presentation_secs(),
                "Exact preview received a substitute for a missing source frame");
            return Err(ExportDecodeError::Failed);
        }
        Ok(Some(frame))
    }

    fn native_preview_verifier(&self) -> Option<&PreviewVerifier> {
        #[cfg(target_os = "macos")]
        if self
            .fallback
            .as_ref()
            .is_some_and(|fallback| fallback.decoder.get().is_some())
        {
            return None;
        }
        self.preview_verifier.as_deref()
    }

    /// The newest sample on screen at `time` (see [`read_presented_frame`]).
    async fn get_frame_with_timeout(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
        deadline: FrameDeadline,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        Box::pin(read_presented_frame(
            self.get_time(time),
            self.fps,
            time,
            Option::as_ref,
            Some,
            |time| self.fetch_frame_with_timeout(time, timeout_ms, max_fallback_distance, deadline),
            |time| self.fetch_next_frame(time, timeout_ms, max_fallback_distance, deadline),
        ))
        .await
    }

    /// The next-index read of [`read_presented_frame`]. An export waits for
    /// it like for any frame, and a stall fails the export. Playback and
    /// previews give it [`LOOKAHEAD_TIMEOUT_MS`], and a miss neither fails
    /// the request nor counts towards replacing the AVAssetReader decoder.
    async fn fetch_next_frame(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
        deadline: FrameDeadline,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        if matches!(deadline, FrameDeadline::Wait | FrameDeadline::Clip { .. }) {
            return self
                .fetch_frame_with_timeout(time, timeout_ms, max_fallback_distance, deadline)
                .await;
        }
        let timeout_ms = timeout_ms.min(LOOKAHEAD_TIMEOUT_MS);
        #[cfg(target_os = "macos")]
        if let Some(fallback) = &self.fallback
            && let Some(result) = fallback.decoder.get()
        {
            let Ok(decoder) = result else {
                return Ok(None);
            };
            return Ok(decoder
                .request_frame(time, timeout_ms, max_fallback_distance, FrameDeadline::Drop)
                .await
                .ok()
                .flatten());
        }
        Ok(self
            .request_frame(time, timeout_ms, max_fallback_distance, FrameDeadline::Drop)
            .await
            .ok()
            .flatten())
    }

    async fn fetch_frame_with_timeout(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
        deadline: FrameDeadline,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        #[cfg(target_os = "macos")]
        if let Some(fallback) = &self.fallback {
            if let Some(result) = fallback.decoder.get() {
                return match result {
                    Ok(decoder) => {
                        decoder
                            .request_frame(time, timeout_ms, max_fallback_distance, deadline)
                            .await
                    }
                    Err(_) => Ok(None),
                };
            }
            let sent_at = tokio::time::Instant::now();
            let (fallback_reason, primary) = match self
                .send_frame_request(time, timeout_ms, max_fallback_distance, deadline)
                .await
            {
                Ok(FrameReply::Frame(frame)) => {
                    fallback.primary_answered();
                    return Ok(Some(frame));
                }
                Ok(FrameReply::TimedOut)
                    if deadline == FrameDeadline::Drop && !fallback.primary_stalled(sent_at) =>
                {
                    return Ok(None);
                }
                Ok(FrameReply::TimedOut) => ("AVAssetReader stopped answering", Ok(None)),
                Ok(FrameReply::NoFrame) => ("AVAssetReader returned no frame", Ok(None)),
                Err(error) => ("AVAssetReader stalled", Err(error)),
            };
            let result = fallback
                .decoder
                .get_or_init(|| async {
                    tracing::warn!(
                        name = fallback.name,
                        "Video reader stopped returning frames; switching to software decoding"
                    );
                    let mut decoder = spawn_ffmpeg_decoder(
                        fallback.name,
                        fallback.path.clone(),
                        fallback.fps,
                        self.offset,
                        Duration::from_secs(30),
                        false,
                    )
                    .await?;
                    decoder.status.fallback_reason = Some(fallback_reason.to_string());
                    Ok(decoder)
                })
                .await;
            return match result {
                Ok(decoder) => {
                    decoder
                        .request_frame(time, timeout_ms, max_fallback_distance, deadline)
                        .await
                }
                Err(error) => {
                    tracing::warn!(%error, "Software video decoder fallback failed");
                    primary
                }
            };
        }
        self.request_frame(time, timeout_ms, max_fallback_distance, deadline)
            .await
    }

    async fn request_frame(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
        deadline: FrameDeadline,
    ) -> Result<Option<DecodedFrame>, ExportDecodeError> {
        self.send_frame_request(time, timeout_ms, max_fallback_distance, deadline)
            .await
            .map(|reply| match reply {
                FrameReply::Frame(frame) => Some(frame),
                FrameReply::NoFrame | FrameReply::TimedOut => None,
            })
    }

    async fn send_frame_request(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
        deadline: FrameDeadline,
    ) -> Result<FrameReply, ExportDecodeError> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let adjusted_time = self.get_time(time);
        let exact = match deadline {
            FrameDeadline::Wait => Some(ExactFrame::default()),
            FrameDeadline::Clip { end } => Some(ExactFrame {
                clip_end: Some(end),
                ..Default::default()
            }),
            _ => None,
        };

        if self
            .sender
            .send(VideoDecoderMessage::GetFrame(
                adjusted_time,
                FrameRequest {
                    max_fallback_distance,
                    exact: exact.clone(),
                },
                tx,
            ))
            .is_err()
        {
            tracing::warn!(
                time = adjusted_time,
                "decoder thread is gone; frame request dropped"
            );
            if matches!(deadline, FrameDeadline::Clip { .. }) && self.preview_verifier.is_none() {
                return Err(ExportDecodeError::Failed);
            }
            return Ok(FrameReply::NoFrame);
        }

        let started = tokio::time::Instant::now();
        loop {
            match tokio::time::timeout(Duration::from_millis(timeout_ms), &mut rx).await {
                Ok(Ok(frame)) => return Ok(FrameReply::Frame(frame)),
                Ok(Err(_)) if exact.as_ref().is_some_and(ExactFrame::failed) => {
                    tracing::error!(time = adjusted_time, "Frame could not be decoded");
                    return Err(ExportDecodeError::Failed);
                }
                Ok(Err(_)) => return Ok(FrameReply::NoFrame),
                Err(_) if exact.is_some() => {
                    let waited = started.elapsed();
                    if waited >= EXPORT_STALL_LIMIT {
                        tracing::error!(
                            time = adjusted_time,
                            waited_ms = waited.as_millis() as u64,
                            "Frame decode request stalled"
                        );
                        return Err(ExportDecodeError::Stalled { waited });
                    }
                    tracing::warn!(
                        time = adjusted_time,
                        timeout_ms = timeout_ms,
                        waited_ms = waited.as_millis() as u64,
                        "Frame decode is slow; still waiting for the same frame"
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        time = adjusted_time,
                        timeout_ms = timeout_ms,
                        "Frame decode request timed out"
                    );
                    return Ok(FrameReply::TimedOut);
                }
            }
        }
    }

    pub fn get_time(&self, time: f32) -> f32 {
        time + self.offset as f32
    }

    /// Sets the grid rate of a [`Self::for_test`] handle, which turns on the
    /// [`request_next_frame`] check.
    #[cfg(test)]
    pub(crate) fn with_test_fps(mut self, fps: u32) -> Self {
        self.fps = fps;
        self
    }

    /// A handle served by a test thread instead of a real decoder.
    #[cfg(test)]
    pub(crate) fn for_test(
        sender: mpsc::Sender<VideoDecoderMessage>,
        video_width: u32,
        video_height: u32,
    ) -> Self {
        Self {
            preview_verifier: None,
            sender,
            offset: 0.0,
            status: DecoderStatus {
                decoder_type: DecoderType::FFmpegSoftware,
                video_width,
                video_height,
                fallback_reason: None,
            },
            max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
            fps: 0,
            #[cfg(target_os = "macos")]
            fallback: None,
            #[cfg(target_os = "macos")]
            sequential_access: None,
        }
    }

    pub fn decoder_status(&self) -> &DecoderStatus {
        #[cfg(target_os = "macos")]
        if let Some(Ok(decoder)) = self
            .fallback
            .as_ref()
            .and_then(|fallback| fallback.decoder.get())
        {
            return &decoder.status;
        }
        &self.status
    }

    pub fn decoder_type(&self) -> DecoderType {
        self.decoder_status().decoder_type
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.decoder_type().is_hardware_accelerated()
    }

    pub fn video_dimensions(&self) -> (u32, u32) {
        (self.status.video_width, self.status.video_height)
    }

    pub fn fallback_reason(&self) -> Option<&str> {
        self.decoder_status().fallback_reason.as_deref()
    }

    pub fn with_max_fallback_distance(mut self, max_fallback_distance: u32) -> Self {
        self.max_fallback_distance = max_fallback_distance;
        self
    }

    /// For consumers that read front to back, such as export. The native
    /// reader then keeps only a few decoded frames behind the newest request
    /// instead of a playback-sized cache, and returns to the playback cache
    /// if a request ever moves backwards.
    pub fn prefer_sequential_access(&self) {
        #[cfg(target_os = "macos")]
        if let Some(sequential_access) = &self.sequential_access {
            sequential_access.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManagedVideoError {
    #[error("Managed video initialization failed: {0}")]
    Initialization(String),
    #[error("Managed video decode failed: {0}")]
    Decode(String),
    #[error("Managed video seek failed: {0}")]
    Seek(String),
    #[error("Managed video contains no decodable frames")]
    NoFrames,
    #[error("Managed video was cancelled")]
    Cancelled,
    #[error("Managed video worker panicked")]
    WorkerPanicked,
    #[error("Managed video worker exited")]
    WorkerExited,
    #[error("Managed video is not initialized")]
    NotReady,
    #[error("Managed video initialization timed out")]
    InitializationTimeout,
    #[error("Managed video frame request timed out")]
    FrameTimeout,
}

#[derive(Clone, Debug)]
pub struct ManagedVideoExit {
    pub terminal: ManagedVideoError,
}

#[derive(Clone, Default)]
struct ManagedVideoState {
    terminal: Option<ManagedVideoError>,
    exit: Option<ManagedVideoExit>,
}

struct ManagedVideoControl {
    cancelled: std::sync::atomic::AtomicBool,
    state: tokio::sync::watch::Sender<ManagedVideoState>,
    join: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl ManagedVideoControl {
    fn new() -> Arc<Self> {
        let (state, _) = tokio::sync::watch::channel(ManagedVideoState::default());
        Arc::new(Self {
            cancelled: std::sync::atomic::AtomicBool::new(false),
            state,
            join: std::sync::Mutex::new(None),
        })
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    fn terminal(&self) -> Option<ManagedVideoError> {
        self.state.borrow().terminal.clone()
    }

    fn fail(&self, error: ManagedVideoError) -> ManagedVideoError {
        self.state.send_if_modified(|state| {
            if state.terminal.is_some() {
                false
            } else {
                state.terminal = Some(error.clone());
                true
            }
        });
        self.terminal().unwrap_or(error)
    }

    fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        self.fail(ManagedVideoError::Cancelled);
    }

    fn run_worker(&self, work: impl FnOnce()) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
        self.finished_after_drop(result.is_err());
    }

    fn finished_after_drop(&self, panicked: bool) {
        self.fail(if panicked {
            ManagedVideoError::WorkerPanicked
        } else if self.is_cancelled() {
            ManagedVideoError::Cancelled
        } else {
            ManagedVideoError::WorkerExited
        });
    }

    fn joined(&self, panicked: bool) {
        self.finished_after_drop(panicked);
        self.state.send_modify(|state| {
            state.exit = Some(ManagedVideoExit {
                terminal: state
                    .terminal
                    .clone()
                    .unwrap_or(ManagedVideoError::WorkerExited),
            });
        });
    }
}

#[derive(Clone)]
pub struct ManagedVideoStopHandle {
    control: Arc<ManagedVideoControl>,
    wake: mpsc::Sender<VideoDecoderMessage>,
}

impl ManagedVideoStopHandle {
    pub fn cancel(&self) {
        self.control.cancel();
        let (reply, receiver) = oneshot::channel();
        drop(receiver);
        let _ = self.wake.send(VideoDecoderMessage::GetFrame(
            0.0,
            FrameRequest::new(0),
            reply,
        ));
    }

    pub fn terminal_error(&self) -> Option<ManagedVideoError> {
        self.control.terminal()
    }

    pub async fn wait_for_terminal(&self) -> ManagedVideoError {
        let mut state = self.control.state.subscribe();
        loop {
            if let Some(error) = state.borrow_and_update().terminal.clone() {
                return error;
            }
            state
                .changed()
                .await
                .expect("Managed worker owner retains its status sender");
        }
    }

    pub async fn stop_and_wait(&self) -> ManagedVideoExit {
        self.cancel();
        let join = self
            .control
            .join
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(join) = join {
            let control = self.control.clone();
            drop(tokio::task::spawn_blocking(move || {
                let panicked = join.join().is_err();
                control.joined(panicked);
            }));
        }
        let mut state = self.control.state.subscribe();
        loop {
            if let Some(exit) = state.borrow_and_update().exit.clone() {
                return exit;
            }
            state
                .changed()
                .await
                .expect("Managed worker owner retains its status sender");
        }
    }
}

struct CancelManagedReadiness(Option<ManagedVideoStopHandle>);

impl Drop for CancelManagedReadiness {
    fn drop(&mut self) {
        if let Some(worker) = self.0.take() {
            worker.cancel();
        }
    }
}

struct ManagedVideoInput {
    source: cap_enc_ffmpeg::RelocatableSource,
    paths: Vec<PathBuf>,
}

pub struct ManagedVideoDecoder {
    worker: ManagedVideoStopHandle,
    ready: Option<oneshot::Receiver<Result<DecoderInitResult, String>>>,
    decoder: Option<AsyncVideoDecoderHandle>,
    offset: f64,
    fps: u32,
    max_fallback_distance: u32,
}

impl ManagedVideoDecoder {
    pub(super) fn get_time(&self, time: f32) -> f32 {
        time + self.offset as f32
    }

    pub fn with_max_fallback_distance(mut self, max_fallback_distance: u32) -> Self {
        self.max_fallback_distance = max_fallback_distance.min(DEFAULT_MAX_FALLBACK_DISTANCE);
        if let Some(decoder) = self.decoder.as_mut() {
            decoder.max_fallback_distance = self.max_fallback_distance;
        }
        self
    }

    pub fn stop_handle(&self) -> ManagedVideoStopHandle {
        self.worker.clone()
    }

    pub fn terminal_error(&self) -> Option<ManagedVideoError> {
        self.worker.terminal_error()
    }

    pub async fn wait_ready(&mut self) -> Result<DecoderStatus, ManagedVideoError> {
        if let Some(error) = self.terminal_error() {
            self.stop_and_wait().await;
            return Err(error);
        }
        if let Some(decoder) = &self.decoder {
            return Ok(decoder.status.clone());
        }
        let ready = self.ready.as_mut().ok_or(ManagedVideoError::NotReady)?;
        let mut cancellation = CancelManagedReadiness(Some(self.worker.clone()));
        let result = tokio::time::timeout(Duration::from_secs(30), ready).await;
        cancellation.0 = None;
        let _ = self.ready.take();
        let initialized = match result {
            Ok(Ok(Ok(initialized))) => initialized,
            result => {
                let error = match result {
                    Ok(Ok(Err(error))) => ManagedVideoError::Initialization(error),
                    Ok(Err(_)) => ManagedVideoError::WorkerExited,
                    Err(_) => ManagedVideoError::InitializationTimeout,
                    Ok(Ok(Ok(_))) => unreachable!(),
                };
                let error = self.worker.control.fail(error);
                self.stop_and_wait().await;
                return Err(error);
            }
        };
        if let Some(error) = self.terminal_error() {
            self.stop_and_wait().await;
            return Err(error);
        }
        let status = DecoderStatus {
            decoder_type: initialized.decoder_type,
            video_width: initialized.width,
            video_height: initialized.height,
            fallback_reason: None,
        };
        self.decoder = Some(AsyncVideoDecoderHandle {
            preview_verifier: None,
            sender: self.worker.wake.clone(),
            offset: self.offset,
            status: status.clone(),
            max_fallback_distance: self.max_fallback_distance,
            fps: self.fps,
            #[cfg(target_os = "macos")]
            fallback: None,
            #[cfg(target_os = "macos")]
            sequential_access: None,
        });
        Ok(status)
    }

    pub fn decoder_status(&self) -> Option<&DecoderStatus> {
        self.decoder
            .as_ref()
            .map(AsyncVideoDecoderHandle::decoder_status)
    }

    pub async fn get_frame(&self, time: f32) -> Result<DecodedFrame, ManagedVideoError> {
        if let Some(error) = self.terminal_error() {
            return Err(error);
        }
        let decoder = self.decoder.as_ref().ok_or(ManagedVideoError::NotReady)?;
        self.get_frame_with_timeout(
            time,
            decoder.normal_timeout_ms(),
            decoder.max_fallback_distance,
        )
        .await
    }

    pub async fn get_frame_initial(&self, time: f32) -> Result<DecodedFrame, ManagedVideoError> {
        if let Some(error) = self.terminal_error() {
            return Err(error);
        }
        let decoder = self.decoder.as_ref().ok_or(ManagedVideoError::NotReady)?;
        self.get_frame_with_timeout(
            time,
            AsyncVideoDecoderHandle::INITIAL_SEEK_TIMEOUT_MS,
            decoder
                .max_fallback_distance
                .min(AsyncVideoDecoderHandle::INITIAL_MAX_FALLBACK_DISTANCE),
        )
        .await
    }

    async fn get_frame_with_timeout(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
    ) -> Result<DecodedFrame, ManagedVideoError> {
        if let Some(error) = self.terminal_error() {
            return Err(error);
        }
        let decoder = self.decoder.as_ref().ok_or(ManagedVideoError::NotReady)?;
        Box::pin(read_presented_frame(
            decoder.get_time(time),
            decoder.fps,
            time,
            answered_frame,
            std::convert::identity,
            |time| self.fetch_frame_with_timeout(time, timeout_ms, max_fallback_distance),
            |time| self.fetch_next_frame(time, timeout_ms, max_fallback_distance),
        ))
        .await
    }

    /// The next-index read of [`read_presented_frame`] for a managed worker:
    /// at most [`LOOKAHEAD_TIMEOUT_MS`], and a miss or an error keeps the
    /// grid answer without failing or stopping the worker. A worker that
    /// really failed fails the next request instead.
    async fn fetch_next_frame(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
    ) -> Result<Option<DecodedFrame>, ManagedVideoError> {
        if self.terminal_error().is_some() {
            return Ok(None);
        }
        let Some(decoder) = self.decoder.as_ref() else {
            return Ok(None);
        };
        let (reply, receiver) = oneshot::channel();
        if decoder
            .sender
            .send(VideoDecoderMessage::GetFrame(
                decoder.get_time(time),
                FrameRequest::new(max_fallback_distance),
                reply,
            ))
            .is_err()
        {
            return Ok(None);
        }
        let wait = Duration::from_millis(timeout_ms.min(LOOKAHEAD_TIMEOUT_MS));
        Ok(tokio::time::timeout(wait, receiver)
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|_| self.terminal_error().is_none()))
    }

    async fn fetch_frame_with_timeout(
        &self,
        time: f32,
        timeout_ms: u64,
        max_fallback_distance: u32,
    ) -> Result<DecodedFrame, ManagedVideoError> {
        if let Some(error) = self.terminal_error() {
            return Err(error);
        }
        let decoder = self.decoder.as_ref().ok_or(ManagedVideoError::NotReady)?;
        let (reply, mut receiver) = oneshot::channel();
        let mut state = self.worker.control.state.subscribe();
        if decoder
            .sender
            .send(VideoDecoderMessage::GetFrame(
                decoder.get_time(time),
                FrameRequest::new(max_fallback_distance),
                reply,
            ))
            .is_err()
        {
            let error = self.worker.control.fail(ManagedVideoError::WorkerExited);
            self.stop_and_wait().await;
            return Err(error);
        }
        let timeout = tokio::time::sleep(Duration::from_millis(timeout_ms));
        tokio::pin!(timeout);
        loop {
            if let Some(error) = self.terminal_error() {
                return Err(error);
            }
            tokio::select! {
                result = &mut receiver => {
                    if let Some(error) = self.terminal_error() {
                        return Err(error);
                    }
                    match result {
                        Ok(frame) => return Ok(frame),
                        Err(_) => {
                            let error = self.worker.control.fail(ManagedVideoError::WorkerExited);
                            self.stop_and_wait().await;
                            return Err(error);
                        }
                    }
                }
                _ = &mut timeout => {
                    let error = self.worker.control.fail(ManagedVideoError::FrameTimeout);
                    self.stop_and_wait().await;
                    return Err(error);
                }
                changed = state.changed() => {
                    changed.expect("Managed worker owner retains its status sender");
                }
            }
        }
    }

    pub async fn stop_and_wait(&self) -> ManagedVideoExit {
        self.worker.stop_and_wait().await
    }
}

impl Drop for ManagedVideoDecoder {
    fn drop(&mut self) {
        self.worker.cancel();
    }
}

pub fn spawn_managed_decoder<'a>(
    name: &'static str,
    source: cap_enc_ffmpeg::RelocatableSource,
    paths: impl IntoIterator<Item = &'a std::path::Path>,
    fps: u32,
    offset: f64,
    use_hw_acceleration: bool,
) -> Result<ManagedVideoDecoder, ManagedVideoError> {
    let input = ManagedVideoInput {
        source,
        paths: paths
            .into_iter()
            .map(std::path::Path::to_path_buf)
            .collect(),
    };
    let control = ManagedVideoControl::new();
    let (sender, receiver) = mpsc::channel();
    let (ready_tx, ready_rx) = oneshot::channel();
    let worker = ManagedVideoStopHandle {
        control: control.clone(),
        wake: sender,
    };
    let join = ffmpeg::FfmpegDecoder::spawn_managed(
        name,
        input,
        fps,
        receiver,
        ready_tx,
        use_hw_acceleration,
        control.clone(),
    )
    .map_err(ManagedVideoError::Initialization)?;
    *control
        .join
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(join);
    Ok(ManagedVideoDecoder {
        worker,
        ready: Some(ready_rx),
        decoder: None,
        offset,
        max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
        fps,
    })
}

async fn spawn_ffmpeg_decoder(
    name: &'static str,
    path: PathBuf,
    fps: u32,
    offset: f64,
    timeout_duration: Duration,
    use_hw_acceleration: bool,
) -> Result<AsyncVideoDecoderHandle, String> {
    let path_display = path.display().to_string();
    let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
    let (tx, rx) = mpsc::channel();

    ffmpeg::FfmpegDecoder::spawn_with_hw_config(name, path, fps, rx, ready_tx, use_hw_acceleration)
        .map_err(|e| format!("'{name}' FFmpeg decoder / {e}"))?;

    match tokio::time::timeout(timeout_duration, ready_rx).await {
        Ok(Ok(Ok(init_result))) => {
            info!(
                "Video '{}' using {} decoder ({}x{})",
                name, init_result.decoder_type, init_result.width, init_result.height
            );
            let status = DecoderStatus {
                decoder_type: init_result.decoder_type,
                video_width: init_result.width,
                video_height: init_result.height,
                fallback_reason: None,
            };
            Ok(AsyncVideoDecoderHandle {
                preview_verifier: None,
                sender: tx,
                offset,
                status,
                max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                fps,
                #[cfg(target_os = "macos")]
                fallback: None,
                #[cfg(target_os = "macos")]
                sequential_access: None,
            })
        }
        Ok(Ok(Err(e))) => Err(format!(
            "'{name}' FFmpeg decoder initialization failed: {e}"
        )),
        Ok(Err(e)) => Err(format!("'{name}' FFmpeg decoder channel closed: {e}")),
        Err(_) => Err(format!(
            "'{name}' FFmpeg decoder timed out after 30s initializing: {path_display}"
        )),
    }
}

pub async fn spawn_decoder(
    name: &'static str,
    path: PathBuf,
    fps: u32,
    offset: f64,
    force_ffmpeg: bool,
) -> Result<AsyncVideoDecoderHandle, String> {
    let path_display = path.display().to_string();
    let timeout_duration = Duration::from_secs(30);

    #[cfg(target_os = "macos")]
    {
        if force_ffmpeg || path.is_dir() {
            info!(
                force_ffmpeg,
                segmented = path.is_dir(),
                "Video '{}' using FFmpeg decoder",
                name
            );
            return spawn_ffmpeg_decoder(name, path, fps, offset, timeout_duration, true).await;
        }

        let avasset_result = {
            let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
            let (tx, rx) = mpsc::channel();
            let sequential_access = Arc::new(AtomicBool::new(false));

            avassetreader::AVAssetReaderDecoder::spawn(
                name,
                path.clone(),
                fps,
                rx,
                ready_tx,
                sequential_access.clone(),
            );

            match tokio::time::timeout(timeout_duration, ready_rx).await {
                Ok(Ok(Ok(init_result))) => {
                    info!(
                        "Video '{}' using {} decoder ({}x{})",
                        name, init_result.decoder_type, init_result.width, init_result.height
                    );
                    let status = DecoderStatus {
                        decoder_type: init_result.decoder_type,
                        video_width: init_result.width,
                        video_height: init_result.height,
                        fallback_reason: None,
                    };
                    Ok(AsyncVideoDecoderHandle {
                        preview_verifier: Some(Arc::new(PreviewVerifier {
                            name,
                            path: path.clone(),
                            decoder: tokio::sync::OnceCell::new(),
                        })),
                        sender: tx,
                        offset,
                        status,
                        max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                        fps,
                        #[cfg(target_os = "macos")]
                        fallback: Some(Arc::new(MacOsDecoderFallback::new(
                            name,
                            path.clone(),
                            fps,
                        ))),
                        #[cfg(target_os = "macos")]
                        sequential_access: Some(sequential_access),
                    })
                }
                Ok(Ok(Err(e))) => Err(format!("AVAssetReader initialization failed: {e}")),
                Ok(Err(e)) => Err(format!("AVAssetReader channel closed: {e}")),
                Err(_) => Err(format!(
                    "AVAssetReader timed out after 30s initializing: {path_display}"
                )),
            }
        };

        match avasset_result {
            Ok(handle) => Ok(handle),
            Err(avasset_error) => {
                tracing::warn!(
                    name = name,
                    error = %avasset_error,
                    "AVAssetReader failed, falling back to FFmpeg decoder"
                );

                let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
                let (tx, rx) = mpsc::channel();

                if let Err(e) = ffmpeg::FfmpegDecoder::spawn(name, path, fps, rx, ready_tx) {
                    return Err(format!(
                        "'{name}' decoder failed - AVAssetReader: {avasset_error}, FFmpeg: {e}"
                    ));
                }

                match tokio::time::timeout(timeout_duration, ready_rx).await {
                    Ok(Ok(Ok(init_result))) => {
                        info!(
                            "Video '{}' using {} decoder ({}x{}) after AVAssetReader failure",
                            name, init_result.decoder_type, init_result.width, init_result.height
                        );
                        let status = DecoderStatus {
                            decoder_type: init_result.decoder_type,
                            video_width: init_result.width,
                            video_height: init_result.height,
                            fallback_reason: Some(avasset_error),
                        };
                        Ok(AsyncVideoDecoderHandle {
                            preview_verifier: None,
                            sender: tx,
                            offset,
                            status,
                            max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                            fps,
                            #[cfg(target_os = "macos")]
                            fallback: None,
                            #[cfg(target_os = "macos")]
                            sequential_access: None,
                        })
                    }
                    Ok(Ok(Err(e))) => Err(format!(
                        "'{name}' decoder failed - AVAssetReader: {avasset_error}, FFmpeg: {e}"
                    )),
                    Ok(Err(e)) => Err(format!(
                        "'{name}' decoder failed - AVAssetReader: {avasset_error}, FFmpeg channel: {e}"
                    )),
                    Err(_) => Err(format!(
                        "'{name}' decoder failed - AVAssetReader: {avasset_error}, FFmpeg timed out"
                    )),
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if force_ffmpeg {
            info!("Video '{}' using FFmpeg software decoder (forced)", name);
            let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
            let (tx, rx) = mpsc::channel();

            ffmpeg::FfmpegDecoder::spawn_with_hw_config(name, path, fps, rx, ready_tx, false)
                .map_err(|e| format!("'{name}' FFmpeg decoder / {e}"))?;

            return match tokio::time::timeout(timeout_duration, ready_rx).await {
                Ok(Ok(Ok(init_result))) => {
                    info!(
                        "Video '{}' using {} decoder ({}x{})",
                        name, init_result.decoder_type, init_result.width, init_result.height
                    );
                    let status = DecoderStatus {
                        decoder_type: init_result.decoder_type,
                        video_width: init_result.width,
                        video_height: init_result.height,
                        fallback_reason: None,
                    };
                    Ok(AsyncVideoDecoderHandle {
                        preview_verifier: None,
                        sender: tx,
                        offset,
                        status,
                        max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                        fps,
                        #[cfg(target_os = "macos")]
                        fallback: None,
                        #[cfg(target_os = "macos")]
                        sequential_access: None,
                    })
                }
                Ok(Ok(Err(e))) => Err(format!(
                    "'{name}' FFmpeg decoder initialization failed: {e}"
                )),
                Ok(Err(e)) => Err(format!("'{name}' FFmpeg decoder channel closed: {e}")),
                Err(_) => Err(format!(
                    "'{name}' FFmpeg decoder timed out after 30s initializing: {path_display}"
                )),
            };
        }

        let mf_result = {
            let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
            let (tx, rx) = mpsc::channel();

            match media_foundation::MFDecoder::spawn(name, path.clone(), fps, rx, ready_tx) {
                Ok(()) => match tokio::time::timeout(timeout_duration, ready_rx).await {
                    Ok(Ok(Ok(init_result))) => {
                        info!(
                            "Video '{}' using {} decoder ({}x{})",
                            name, init_result.decoder_type, init_result.width, init_result.height
                        );
                        let status = DecoderStatus {
                            decoder_type: init_result.decoder_type,
                            video_width: init_result.width,
                            video_height: init_result.height,
                            fallback_reason: None,
                        };
                        Ok(AsyncVideoDecoderHandle {
                            preview_verifier: Some(Arc::new(PreviewVerifier {
                                name,
                                path: path.clone(),
                                decoder: tokio::sync::OnceCell::new(),
                            })),
                            sender: tx,
                            offset,
                            status,
                            max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                            fps,
                            #[cfg(target_os = "macos")]
                            fallback: None,
                            #[cfg(target_os = "macos")]
                            sequential_access: None,
                        })
                    }
                    Ok(Ok(Err(e))) => Err(format!(
                        "'{name}' MediaFoundation initialization failed: {e} ({path_display})"
                    )),
                    Ok(Err(e)) => Err(format!(
                        "'{name}' MediaFoundation channel closed: {e} ({path_display})"
                    )),
                    Err(_) => Err(format!(
                        "'{name}' MediaFoundation timed out after 30s initializing: {path_display}"
                    )),
                },
                Err(e) => Err(format!(
                    "'{name}' MediaFoundation spawn failed: {e} ({path_display})"
                )),
            }
        };

        match mf_result {
            Ok(handle) => Ok(handle),
            Err(mf_error) => {
                tracing::warn!(
                    name = name,
                    error = %mf_error,
                    "MediaFoundation failed, falling back to FFmpeg decoder"
                );

                let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
                let (tx, rx) = mpsc::channel();

                if let Err(e) = ffmpeg::FfmpegDecoder::spawn(name, path, fps, rx, ready_tx) {
                    return Err(format!(
                        "'{name}' decoder failed - MediaFoundation: {mf_error}, FFmpeg: {e}"
                    ));
                }

                match tokio::time::timeout(timeout_duration, ready_rx).await {
                    Ok(Ok(Ok(init_result))) => {
                        info!(
                            "Video '{}' using {} decoder ({}x{}) after MediaFoundation failure",
                            name, init_result.decoder_type, init_result.width, init_result.height
                        );
                        let status = DecoderStatus {
                            decoder_type: init_result.decoder_type,
                            video_width: init_result.width,
                            video_height: init_result.height,
                            fallback_reason: Some(mf_error),
                        };
                        Ok(AsyncVideoDecoderHandle {
                            preview_verifier: None,
                            sender: tx,
                            offset,
                            status,
                            max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                            fps,
                            #[cfg(target_os = "macos")]
                            fallback: None,
                            #[cfg(target_os = "macos")]
                            sequential_access: None,
                        })
                    }
                    Ok(Ok(Err(e))) => Err(format!(
                        "'{name}' decoder failed - MediaFoundation: {mf_error}, FFmpeg: {e}"
                    )),
                    Ok(Err(e)) => Err(format!(
                        "'{name}' decoder failed - MediaFoundation: {mf_error}, FFmpeg channel: {e}"
                    )),
                    Err(_) => Err(format!(
                        "'{name}' decoder failed - MediaFoundation: {mf_error}, FFmpeg timed out"
                    )),
                }
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = force_ffmpeg;
        let (ready_tx, ready_rx) = oneshot::channel::<Result<DecoderInitResult, String>>();
        let (tx, rx) = mpsc::channel();

        ffmpeg::FfmpegDecoder::spawn(name, path, fps, rx, ready_tx)
            .map_err(|e| format!("'{name}' decoder / {e}"))?;

        match tokio::time::timeout(timeout_duration, ready_rx).await {
            Ok(Ok(Ok(init_result))) => {
                info!(
                    "Video '{}' using {} decoder ({}x{})",
                    name, init_result.decoder_type, init_result.width, init_result.height
                );
                let status = DecoderStatus {
                    decoder_type: init_result.decoder_type,
                    video_width: init_result.width,
                    video_height: init_result.height,
                    fallback_reason: None,
                };
                Ok(AsyncVideoDecoderHandle {
                    preview_verifier: None,
                    sender: tx,
                    offset,
                    status,
                    max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                    fps,
                    #[cfg(target_os = "macos")]
                    fallback: None,
                    #[cfg(target_os = "macos")]
                    sequential_access: None,
                })
            }
            Ok(Ok(Err(e))) => Err(format!("'{name}' decoder initialization failed: {e}")),
            Ok(Err(e)) => Err(format!("'{name}' decoder channel closed: {e}")),
            Err(_) => Err(format!(
                "'{name}' decoder timed out after 30s initializing: {path_display}"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pts_hole_tracking_keeps_the_newest_holes_when_full() {
        let mut holes = std::collections::BTreeMap::new();
        let mut frame = 0u32;
        for i in 0..(MAX_TRACKED_HOLES as u32 + 1000) {
            let width = if i % 4 == 0 { 3 } else { 2 };
            record_pts_hole(&mut holes, frame, frame + width);
            assert_eq!(holes.get(&frame), Some(&(frame + width)));
            frame += width;
        }
        assert_eq!(holes.len(), MAX_TRACKED_HOLES);
        assert!(
            holes
                .keys()
                .all(|&start| start as usize + 3 * MAX_TRACKED_HOLES >= frame as usize)
        );
    }

    #[test]
    fn pts_hole_tracking_drops_the_farthest_hole_after_a_backward_seek() {
        let mut holes = std::collections::BTreeMap::new();
        let last = MAX_TRACKED_HOLES as u32 - 1;
        for i in 0..=last {
            record_pts_hole(&mut holes, 1000 + i * 2, 1000 + i * 2 + 2);
        }
        record_pts_hole(&mut holes, 10, 40);
        assert_eq!(holes.len(), MAX_TRACKED_HOLES);
        assert_eq!(holes.get(&10), Some(&40));
        assert!(holes.contains_key(&1000));
        assert!(!holes.contains_key(&(1000 + last * 2)));
    }

    #[test]
    fn pts_hole_tracking_keeps_an_old_static_hold_while_later_holes_arrive() {
        let mut holes = std::collections::BTreeMap::new();
        record_pts_hole(&mut holes, 1797, 2402);
        let mut frame = 2402u32;
        for i in 0..2000u32 {
            let width = 2 + i % 7;
            record_pts_hole(&mut holes, frame, frame + width);
            frame += width;
        }
        assert_eq!(holes.get(&1797), Some(&2402));
    }

    #[test]
    fn decoded_frame_storage_identity_matches_clones() {
        let frame = DecodedFrame::new_nv12(vec![0; 6], 2, 2, 2, 2);
        let cloned = frame.clone();

        assert!(frame.storage_identity().matches(&cloned.storage_identity()));
    }

    #[test]
    fn decoded_frame_storage_identity_rejects_distinct_or_reinterpreted_frames() {
        let data = Arc::new(vec![0; 16]);
        let original = DecodedFrame::new_with_arc(Arc::clone(&data), 2, 2);
        let reinterpreted = DecodedFrame::new_with_arc(Arc::clone(&data), 1, 4);
        let distinct = DecodedFrame::new(vec![0; 16], 2, 2);

        assert!(
            !original
                .storage_identity()
                .matches(&reinterpreted.storage_identity())
        );
        assert!(
            !original
                .storage_identity()
                .matches(&distinct.storage_identity())
        );
    }

    #[test]
    fn portable_content_fingerprint_mixes_every_chunk() {
        let width = 256usize;
        let height = 16usize;
        let mut base = vec![0u32; width * height];
        for (index, value) in base.iter_mut().enumerate() {
            *value = (index as u32).wrapping_mul(0x9e37_79b1);
        }
        let bytes =
            |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
        let baseline = bytes(&base);
        let baseline_hash = content_fingerprint_portable(&[&baseline]);
        for index in [0usize, 7, 64, 1024, 2048, width * height - 1] {
            let mut changed = base.clone();
            changed[index] ^= 0x0001_0001;
            let changed_bytes = bytes(&changed);
            assert_ne!(
                content_fingerprint_portable(&[&changed_bytes]),
                baseline_hash,
                "change at {index} must invalidate the fingerprint"
            );
        }
        let mut changed_tail = baseline.clone();
        changed_tail.push(7);
        assert_ne!(
            content_fingerprint_portable(&[&changed_tail]),
            baseline_hash
        );
    }

    #[test]
    fn decoded_frame_content_digest_invalidates_content_and_preserves_storage_identity() {
        let width = 128u32;
        let height = 32u32;
        let data: Vec<u8> = (0..(width * height * 4) as usize)
            .map(|index| (index * 31 % 251) as u8)
            .collect();
        let frame = DecodedFrame::new(data.clone(), width, height);
        let clone = frame.clone();
        assert!(frame.content_digest.get().is_none());

        let same_content = DecodedFrame::new(data.clone(), width, height);
        assert!(frame.pixel_content_eq(&same_content));
        assert!(frame.content_digest.get().is_some());
        assert!(clone.content_digest.get().is_some());

        let mut changed_last = data.clone();
        *changed_last.last_mut().unwrap() ^= 1;
        let changed_last = DecodedFrame::new(changed_last, width, height);
        assert!(!frame.pixel_content_eq(&changed_last));

        let mut changed_first = data.clone();
        changed_first[0] ^= 1;
        let changed_first = DecodedFrame::new(changed_first, width, height);
        assert!(!frame.pixel_content_eq(&changed_first));

        let shared = Arc::new(data.clone());
        let original = DecodedFrame::new_with_arc(Arc::clone(&shared), width, height);
        let repeated = DecodedFrame::new_with_arc(Arc::clone(&shared), width, height);
        let reinterpreted = DecodedFrame::new_with_arc(shared, height, width);
        assert!(original.pixel_content_eq(&repeated));
        assert!(!original.pixel_content_eq(&reinterpreted));

        let nv12_len = (width * height + width * height / 2) as usize;
        let nv12: Vec<u8> = (0..nv12_len).map(|index| (index % 239) as u8).collect();
        let nv12_frame = DecodedFrame::new_nv12(nv12.clone(), width, height, width, width);
        let nv12_same = DecodedFrame::new_nv12(nv12.clone(), width, height, width, width);
        let mut nv12_changed = nv12;
        *nv12_changed.last_mut().unwrap() ^= 1;
        let nv12_changed = DecodedFrame::new_nv12(nv12_changed, width, height, width, width);
        assert!(nv12_frame.pixel_content_eq(&nv12_same));
        assert!(!nv12_frame.pixel_content_eq(&nv12_changed));

        let yuv_len = (width * height * 3) as usize / 2;
        let yuv: Vec<u8> = (0..yuv_len).map(|index| (index % 233) as u8).collect();
        let yuv_frame = DecodedFrame::new_yuv420p(yuv.clone(), width, height, width, width / 2);
        let yuv_same = DecodedFrame::new_yuv420p(yuv.clone(), width, height, width, width / 2);
        let mut yuv_changed = yuv;
        *yuv_changed.last_mut().unwrap() ^= 1;
        let yuv_changed = DecodedFrame::new_yuv420p(yuv_changed, width, height, width, width / 2);
        assert!(yuv_frame.pixel_content_eq(&yuv_same));
        assert!(!yuv_frame.pixel_content_eq(&yuv_changed));
    }

    #[test]
    fn ffmpeg_backed_content_digest_compares_planes_and_ignores_borrowed_storage() {
        let width = 64u32;
        let height = 64u32;
        let make_video = |fill: u8, change_uv: bool| {
            let mut video =
                ::ffmpeg::frame::Video::new(::ffmpeg::format::Pixel::NV12, width, height);
            for index in 0..(width * height) as usize {
                video.data_mut(0)[index] = fill.wrapping_add((index * 13) as u8);
            }
            for index in 0..(width * height / 2) as usize {
                video.data_mut(1)[index] = fill.wrapping_add((index * 7) as u8);
            }
            if change_uv {
                video.data_mut(1)[(width * height / 2) as usize - 1] ^= 1;
            }
            video
        };
        let build = |video: ::ffmpeg::frame::Video| {
            let y_stride = video.stride(0) as u32;
            let uv_stride = video.stride(1) as u32;
            DecodedFrame::new_nv12_with_ffmpeg_frame(
                Arc::new(video),
                width,
                height,
                y_stride,
                uv_stride,
            )
        };
        let first = build(make_video(7, false));
        let same = build(make_video(7, false));
        let changed = build(make_video(7, true));
        assert!(first.pixel_content_eq(&same));
        assert!(!first.pixel_content_eq(&changed));

        let changed_y = {
            let mut video = make_video(7, false);
            let last = (width * height) as usize - 1;
            video.data_mut(0)[last] ^= 1;
            build(video)
        };
        assert!(!first.pixel_content_eq(&changed_y));
    }

    #[test]
    fn ffmpeg_backed_storage_identity_follows_the_shared_planes() {
        let width = 4;
        let height = 4;
        let backing = Arc::new(::ffmpeg::frame::Video::new(
            ::ffmpeg::format::Pixel::NV12,
            width,
            height,
        ));
        let y_stride = backing.stride(0) as u32;
        let uv_stride = backing.stride(1) as u32;
        let first = DecodedFrame::new_nv12_with_ffmpeg_frame(
            Arc::clone(&backing),
            width,
            height,
            y_stride,
            uv_stride,
        );
        let repeated = DecodedFrame::new_nv12_with_ffmpeg_frame(
            Arc::clone(&backing),
            width,
            height,
            y_stride,
            uv_stride,
        );
        let distinct = DecodedFrame::new_nv12_with_ffmpeg_frame(
            Arc::new(::ffmpeg::frame::Video::new(
                ::ffmpeg::format::Pixel::NV12,
                width,
                height,
            )),
            width,
            height,
            y_stride,
            uv_stride,
        );

        assert!(
            first
                .storage_identity()
                .matches(&repeated.storage_identity())
        );
        assert!(
            !first
                .storage_identity()
                .matches(&distinct.storage_identity())
        );
        assert!(
            !first.storage_identity().matches(
                &DecodedFrame::new_nv12(vec![0; 24], width, height, y_stride, uv_stride)
                    .storage_identity()
            )
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn iosurface_backed_nv12_materializes_raw_planes_only_on_demand() {
        let mut image_buf = cv::ImageBuf::new(4, 2, cv::PixelFormat::_420V, None).unwrap();

        unsafe {
            image_buf
                .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                .result()
                .unwrap();
        }

        let y_stride = image_buf.plane_bytes_per_row(0);
        let uv_stride = image_buf.plane_bytes_per_row(1);
        let y_size = y_stride * image_buf.plane_height(0);
        let uv_size = uv_stride * image_buf.plane_height(1);
        unsafe {
            std::ptr::write_bytes(image_buf.plane_base_address(0).cast_mut(), 0x11, y_size);
            std::ptr::write_bytes(image_buf.plane_base_address(1).cast_mut(), 0x22, uv_size);
            image_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
        }

        let frame = DecodedFrame::new_nv12_with_image_buf(
            4,
            2,
            y_stride as u32,
            uv_stride as u32,
            image_buf,
            None,
        );

        assert_eq!(frame.byte_len(), y_size + uv_size);
        assert!(frame.with_image_buf(|_| ()).is_some());
        assert_eq!(frame.y_plane().unwrap(), vec![0x11; y_size]);
        assert_eq!(frame.uv_plane().unwrap(), vec![0x22; uv_size]);
        assert_eq!(frame.data().len(), y_size + uv_size);
        assert!(frame.with_image_buf(|_| ()).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn frames_do_not_keep_a_replaced_readers_imports() {
        let imports = Arc::new(crate::yuv_converter::IOSurfaceImports::default());
        let image_buf = cv::ImageBuf::new(4, 2, cv::PixelFormat::_420V, None).unwrap();
        let frame = DecodedFrame::new_nv12_with_image_buf(
            4,
            2,
            image_buf.plane_bytes_per_row(0) as u32,
            image_buf.plane_bytes_per_row(1) as u32,
            image_buf,
            Some(Arc::downgrade(&imports)),
        );
        let held = frame.clone();

        assert!(
            frame
                .iosurface_imports()
                .is_some_and(|found| Arc::ptr_eq(&found, &imports))
        );
        drop(imports);
        assert!(frame.iosurface_imports().is_none());
        assert!(held.iosurface_imports().is_none());
    }

    #[test]
    fn request_frame_maps_every_frame_time_back_to_its_frame() {
        // Frame times as the renderer sends them: n / fps in an f32, for
        // three hours. A plain f32 floor maps 126 / 30 s (4.1999998) to frame
        // 125; uncapped slack maps frame 1,966,082 at 240 fps (8192.0088 s)
        // to the next.
        for fps in [24, 25, 30, 50, 60, 120, 144, 240] {
            let frames = 3 * 3600 * fps;
            for n in 0..frames {
                let time = (f64::from(n) / f64::from(fps)) as f32;
                assert_eq!(request_frame(time, fps), n, "{n} at {fps} fps");
            }
        }
    }

    #[test]
    fn request_frame_keeps_times_inside_a_frame_on_that_frame() {
        for (time, fps, frame) in [
            (0.0, 30, 0),
            (0.031, 30, 0),
            (0.034, 30, 1),
            (4.22, 30, 126),
        ] {
            assert_eq!(request_frame(time, fps), frame, "{time} at {fps} fps");
        }
        assert_eq!(request_frame(-0.5, 30), 0);
    }

    #[test]
    fn request_next_frame_only_past_the_middle_of_a_cell() {
        assert_eq!(request_next_frame(0.0, 60), None);
        assert_eq!(request_next_frame(10.25 / 60.0, 60), None);
        assert_eq!(request_next_frame(10.98 / 60.0, 60), Some(11));
        // 60 fps output over a 30 fps grid lands exactly on the middle.
        for n in 0..3 * 3600 * 60 {
            let time = (f64::from(n) / 60.0) as f32;
            assert_eq!(request_next_frame(time, 30), None, "{n}");
        }
        for time in [f32::INFINITY, f32::NAN, -1.0, f32::MAX] {
            assert_eq!(request_next_frame(time, 60), None, "{time}");
        }
        assert_eq!(request_next_frame(1.0, u32::MAX), None);
    }

    #[test]
    fn presented_by_allows_the_request_slack() {
        let time = (10.98 / 60.0) as f32;
        assert!(presented_by(10.75 / 60.0, time, 60));
        assert!(presented_by(f64::from(time), time, 60));
        assert!(!presented_by(10.99 / 60.0, time, 60));
    }

    #[test]
    fn pts_to_frame_maps_real_presentation_time_to_index() {
        let tb = Rational::new(1, 600);
        assert_eq!(pts_to_frame(0, tb, 30), 0);
        assert_eq!(pts_to_frame(300, tb, 30), 15); // 0.5s
        assert_eq!(pts_to_frame(600, tb, 30), 30); // 1.0s
    }

    // The frame index is `round(fps * real_pts_seconds)` — a function of the
    // frame's real presentation time, independent of the stream time_base and of
    // the frame's ordinal position. This is why selection on the nominal-fps grid
    // does not accumulate A/V drift: a request for output time T (`floor(T*fps)`)
    // resolves to the source frame whose real PTS is nearest T.
    #[test]
    fn pts_to_frame_is_anchored_to_time_not_timebase() {
        // Same real time (1.0s) in two different time bases -> same index...
        assert_eq!(
            pts_to_frame(600, Rational::new(1, 600), 30),
            pts_to_frame(1000, Rational::new(1, 1000), 30),
        );
        // ...and that index is the real one (round(30 * 1.0)), not a constant.
        assert_eq!(pts_to_frame(600, Rational::new(1, 600), 30), 30);
        assert_ne!(
            pts_to_frame(600, Rational::new(1, 600), 30),
            pts_to_frame(900, Rational::new(1, 600), 30),
        );
    }

    // A source whose real rate (26.44fps) differs from the nominal grid (30fps):
    // each source frame's index tracks its real time, so frames are held/dropped
    // to the grid (a cadence artifact) but never drift out of time alignment.
    #[test]
    fn pts_to_frame_follows_real_time_for_off_nominal_source() {
        let real_fps = 26.44_f64;
        let tb = Rational::new(1, 1_000_000); // microseconds
        let mut prev = 0u32;
        for ordinal in 0..200u32 {
            let t = ordinal as f64 / real_fps;
            let pts = (t * 1_000_000.0).round() as i64;
            let idx = pts_to_frame(pts, tb, 30);
            assert_eq!(idx, (30.0 * t).round() as u32, "ordinal {ordinal}");
            assert!(idx >= prev, "index must be monotonic non-decreasing");
            prev = idx;
        }
    }
}

#[cfg(test)]
mod managed_worker_tests {
    mod segment_terminal_tests {
        use super::*;
        use crate::{
            ManagedRecordingSegmentDecoders, ManagedSegmentVideoError, ManagedSegmentVideoExit,
        };

        enum TerminalWorkerCommand {
            ReplyFrame,
            Fail(ManagedVideoError),
            Finish,
        }

        struct TerminalWorkerDriver {
            worker: ManagedVideoStopHandle,
            commands: mpsc::Sender<TerminalWorkerCommand>,
            release: mpsc::Sender<()>,
            dropped: Arc<AtomicBool>,
        }

        impl TerminalWorkerDriver {
            fn reply_frame(&self) {
                self.commands
                    .send(TerminalWorkerCommand::ReplyFrame)
                    .unwrap();
            }

            fn fail(&self, error: ManagedVideoError) {
                self.commands
                    .send(TerminalWorkerCommand::Fail(error))
                    .unwrap();
            }

            fn release(&self) {
                self.commands.send(TerminalWorkerCommand::Finish).unwrap();
                self.release.send(()).unwrap();
            }

            fn assert_healthy(&self) {
                assert!(!self.worker.control.is_cancelled());
                assert_eq!(self.worker.terminal_error(), None);
                assert!(!self.dropped.load(Ordering::Acquire));
                assert!(self.worker.control.state.borrow().exit.is_none());
            }
        }

        impl Drop for TerminalWorkerDriver {
            fn drop(&mut self) {
                self.worker.cancel();
                let _ = self.commands.send(TerminalWorkerCommand::Finish);
                let _ = self.release.send(());
            }
        }

        fn terminal_worker() -> (ManagedVideoDecoder, TerminalWorkerDriver) {
            let control = ManagedVideoControl::new();
            let (wake, requests) = mpsc::channel();
            let (commands, requested_commands) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let (ready_sender, ready_receiver) = oneshot::channel();
            let dropped = Arc::new(AtomicBool::new(false));
            let worker_control = control.clone();
            let worker_dropped = dropped.clone();
            let join = std::thread::spawn(move || {
                worker_control.run_worker(|| {
                    let _resource = DropSignal(worker_dropped);
                    let _ = ready_sender.send(Ok(DecoderInitResult {
                        width: 2,
                        height: 2,
                        decoder_type: DecoderType::FFmpegSoftware,
                    }));
                    while let Ok(command) = requested_commands.recv() {
                        match command {
                            TerminalWorkerCommand::ReplyFrame => {
                                if let Ok(VideoDecoderMessage::GetFrame(_, _, reply)) =
                                    requests.recv()
                                {
                                    let _ = reply.send(DecodedFrame::new(vec![73; 16], 2, 2));
                                }
                            }
                            TerminalWorkerCommand::Fail(error) => {
                                worker_control.fail(error);
                            }
                            TerminalWorkerCommand::Finish => break,
                        }
                    }
                    let _ = released.recv();
                });
            });
            *control.join.lock().unwrap() = Some(join);
            let worker = ManagedVideoStopHandle { control, wake };
            let mut decoder = pending_decoder(worker.clone());
            decoder.ready = Some(ready_receiver);
            (
                decoder,
                TerminalWorkerDriver {
                    worker,
                    commands,
                    release,
                    dropped,
                },
            )
        }

        async fn ready_segment() -> (
            ManagedRecordingSegmentDecoders,
            TerminalWorkerDriver,
            TerminalWorkerDriver,
        ) {
            let (display, display_driver) = terminal_worker();
            let (camera, camera_driver) = terminal_worker();
            let mut segment = ManagedRecordingSegmentDecoders::from_test_workers(display, camera);
            let status = tokio::time::timeout(Duration::from_secs(5), segment.wait_ready())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (status.display.video_width, status.display.video_height),
                (2, 2)
            );
            assert_eq!(
                status.camera.unwrap().decoder_type,
                DecoderType::FFmpegSoftware
            );
            display_driver.assert_healthy();
            camera_driver.assert_healthy();
            (segment, display_driver, camera_driver)
        }

        async fn reply_frames(
            segment: &ManagedRecordingSegmentDecoders,
            display: &TerminalWorkerDriver,
            camera: &TerminalWorkerDriver,
        ) -> crate::DecodedSegmentFrames {
            display.reply_frame();
            camera.reply_frame();
            let frames = tokio::time::timeout(
                Duration::from_secs(5),
                segment.get_frames(0.0, true, true, Default::default()),
            )
            .await
            .unwrap()
            .unwrap();
            for frame in [&frames.screen_frame, &frames.camera_frame] {
                let frame = frame.as_ref().unwrap();
                assert_eq!(
                    (frame.width(), frame.height(), frame.byte_len()),
                    (2, 2, 16)
                );
                assert_eq!(frame.data(), &[73; 16]);
            }
            frames
        }

        async fn join_both(
            segment: &ManagedRecordingSegmentDecoders,
            display: &TerminalWorkerDriver,
            camera: &TerminalWorkerDriver,
        ) -> ManagedSegmentVideoExit {
            let stops = segment.stop_handles();
            let mut first = Box::pin(segment.stop_and_wait());
            let mut second = Box::pin(stops.stop_and_wait());
            assert!(futures::poll!(&mut first).is_pending());
            assert!(futures::poll!(&mut second).is_pending());
            for driver in [display, camera] {
                assert!(!driver.dropped.load(Ordering::Acquire));
                assert!(driver.worker.control.state.borrow().exit.is_none());
            }
            display.release();
            camera.release();
            let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(first, second)
            })
            .await
            .unwrap();
            assert_eq!(
                first.display.as_ref().unwrap().terminal,
                second.display.unwrap().terminal
            );
            assert_eq!(
                first.camera.as_ref().unwrap().terminal,
                second.camera.unwrap().terminal
            );
            for driver in [display, camera] {
                assert!(driver.dropped.load(Ordering::Acquire));
                assert!(driver.worker.control.state.borrow().exit.is_some());
                assert!(driver.worker.control.join.lock().unwrap().is_none());
            }
            first
        }

        async fn idle_terminal_failure(camera_fails: bool, decoded_frame_retained: bool) {
            let (segment, display, camera) = ready_segment().await;
            let retained = if decoded_frame_retained {
                Some(reply_frames(&segment, &display, &camera).await)
            } else {
                None
            };
            let mut observer = Box::pin(segment.wait_for_terminal());
            assert!(futures::poll!(&mut observer).is_pending());
            let native_error = ManagedVideoError::Decode("Controlled idle source failure".into());
            let expected = if camera_fails {
                camera.fail(native_error.clone());
                ManagedSegmentVideoError::Camera(native_error.clone())
            } else {
                display.fail(native_error.clone());
                ManagedSegmentVideoError::Display(native_error.clone())
            };
            let observed = tokio::time::timeout(Duration::from_secs(5), observer)
                .await
                .unwrap();
            assert_eq!(observed, expected);
            assert_eq!(segment.terminal_error(), Some(expected.clone()));
            let healthy = if camera_fails { &display } else { &camera };
            healthy.assert_healthy();
            assert!(matches!(
                segment.get_frames(0.0, false, false, Default::default()).await,
                Err(actual) if actual == expected
            ));
            assert_eq!(segment.wait_for_terminal().await, expected);
            let exit = join_both(&segment, &display, &camera).await;
            let (failed, cancelled) = if camera_fails {
                (exit.camera.unwrap(), exit.display.unwrap())
            } else {
                (exit.display.unwrap(), exit.camera.unwrap())
            };
            assert_eq!(failed.terminal, native_error);
            assert_eq!(cancelled.terminal, ManagedVideoError::Cancelled);
            assert_eq!(segment.terminal_error(), Some(expected.clone()));
            assert_eq!(segment.wait_for_terminal().await, expected);
            drop(retained);
        }

        #[tokio::test]
        async fn managed_segment_terminal_wait_observes_display_idle_failure_after_ready() {
            idle_terminal_failure(false, false).await;
        }

        #[tokio::test]
        async fn managed_segment_terminal_wait_observes_camera_idle_failure_after_ready() {
            idle_terminal_failure(true, false).await;
        }

        #[tokio::test]
        async fn managed_segment_terminal_wait_observes_decode_ahead_failure_with_retained_frame() {
            idle_terminal_failure(true, true).await;
        }

        #[tokio::test]
        async fn managed_segment_dropped_and_cancelled_terminal_waiters_leave_both_workers_healthy()
        {
            let (segment, display, camera) = ready_segment().await;
            let mut dropped = Box::pin(segment.wait_for_terminal());
            assert!(futures::poll!(&mut dropped).is_pending());
            drop(dropped);
            let mut cancelled = Box::pin(segment.wait_for_terminal());
            assert!(futures::poll!(&mut cancelled).is_pending());
            tokio::select! {
                error = &mut cancelled => panic!("Healthy terminal waiter completed: {error:?}"),
                _ = std::future::ready(()) => {},
            }
            drop(cancelled);
            display.assert_healthy();
            camera.assert_healthy();
            drop(reply_frames(&segment, &display, &camera).await);
            display.assert_healthy();
            camera.assert_healthy();
            let exit = join_both(&segment, &display, &camera).await;
            assert_eq!(exit.display.unwrap().terminal, ManagedVideoError::Cancelled);
            assert_eq!(exit.camera.unwrap().terminal, ManagedVideoError::Cancelled);
        }
    }
    use super::*;
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct DropSignal(Arc<AtomicBool>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    fn blocked_worker() -> (ManagedVideoStopHandle, mpsc::Sender<()>, Arc<AtomicBool>) {
        let control = ManagedVideoControl::new();
        let (wake, requests) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let dropped = Arc::new(AtomicBool::new(false));
        let worker_control = control.clone();
        let worker_dropped = dropped.clone();
        let join = std::thread::spawn(move || {
            worker_control.run_worker(|| {
                let _resource = DropSignal(worker_dropped);
                let _ = requests.recv();
                let _ = released.recv();
            });
        });
        *control.join.lock().unwrap() = Some(join);
        (ManagedVideoStopHandle { control, wake }, release, dropped)
    }

    fn pending_decoder(worker: ManagedVideoStopHandle) -> ManagedVideoDecoder {
        ManagedVideoDecoder {
            worker,
            ready: None,
            decoder: None,
            offset: 0.0,
            fps: 30,
            max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
        }
    }

    /// A managed worker whose samples sit 0.75 of a frame after each grid
    /// line, answering every grid index except `held`, which it keeps
    /// unanswered. Requests are served from a task on the paused clock, so
    /// only the held one lets time run.
    async fn lookahead_worker(held: u32) -> (ManagedVideoDecoder, mpsc::Sender<()>) {
        let (worker, requests, release) = {
            let control = ManagedVideoControl::new();
            let (wake, requests) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let (ready_sender, ready_receiver) = oneshot::channel();
            let (sent, ready_sent) = mpsc::channel();
            let worker_control = control.clone();
            let join = std::thread::spawn(move || {
                worker_control.run_worker(|| {
                    let _ = ready_sender.send(Ok(DecoderInitResult {
                        width: 2,
                        height: 2,
                        decoder_type: DecoderType::FFmpegSoftware,
                    }));
                    let _ = sent.send(());
                    while !worker_control.is_cancelled()
                        && released.recv_timeout(Duration::from_millis(5)).is_err()
                    {
                    }
                });
            });
            *control.join.lock().unwrap() = Some(join);
            ready_sent.recv().unwrap();
            let worker = ManagedVideoStopHandle { control, wake };
            let mut decoder = pending_decoder(worker);
            decoder.ready = Some(ready_receiver);
            decoder.wait_ready().await.unwrap();
            (decoder, requests, release)
        };
        tokio::spawn(async move {
            let mut kept = Vec::new();
            loop {
                match requests.try_recv() {
                    Ok(VideoDecoderMessage::GetFrame(time, _, reply)) => {
                        let index = request_frame(time, 30);
                        if index == held {
                            kept.push(reply);
                            continue;
                        }
                        let _ = reply.send(
                            DecodedFrame::new(vec![index as u8; 16], 2, 2)
                                .with_presentation_secs((f64::from(index) - 0.25) / 30.0),
                        );
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            }
        });
        (worker, release)
    }

    #[tokio::test(start_paused = true)]
    async fn managed_lookahead_past_its_wait_keeps_the_grid_frame_and_the_worker() {
        let (decoder, release) = lookahead_worker(11).await;
        let started = tokio::time::Instant::now();
        let frame = decoder.get_frame(10.98 / 30.0).await.unwrap();
        assert_eq!(frame.data()[0], 10);
        assert!(started.elapsed() <= Duration::from_millis(LOOKAHEAD_TIMEOUT_MS + 50));
        assert_eq!(decoder.terminal_error(), None);
        assert!(!decoder.worker.control.is_cancelled());
        let frame = decoder.get_frame_initial(10.98 / 30.0).await.unwrap();
        assert_eq!(frame.data()[0], 10);
        let frame = decoder.get_frame(5.98 / 30.0).await.unwrap();
        assert_eq!(
            frame.data()[0],
            6,
            "sample 6 is captured at 5.75, before 5.98"
        );
        assert_eq!(decoder.terminal_error(), None);
        let _ = release.send(());
    }

    #[tokio::test(start_paused = true)]
    async fn managed_grid_timeout_still_fails_the_worker() {
        let (decoder, release) = lookahead_worker(10).await;
        assert_eq!(
            decoder.get_frame(10.98 / 30.0).await.unwrap_err(),
            ManagedVideoError::FrameTimeout
        );
        let _ = release.send(());
    }

    #[tokio::test]
    async fn managed_concurrent_stop_waiters_observe_native_drop_and_join() {
        let (worker, release, dropped) = blocked_worker();
        let mut first = Box::pin(worker.stop_and_wait());
        let mut second = Box::pin(worker.stop_and_wait());
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        assert!(!dropped.load(Ordering::Acquire));
        assert!(worker.control.state.borrow().exit.is_none());
        assert_eq!(
            worker.wait_for_terminal().await,
            ManagedVideoError::Cancelled
        );
        release.send(()).unwrap();
        let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(first, second)
        })
        .await
        .unwrap();
        assert_eq!(first.terminal, ManagedVideoError::Cancelled);
        assert_eq!(second.terminal, first.terminal);
        assert!(dropped.load(Ordering::Acquire));
        assert!(worker.control.join.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn managed_dropped_stop_waiter_does_not_abandon_the_join() {
        let (worker, release, dropped) = blocked_worker();
        let mut first = Box::pin(worker.stop_and_wait());
        assert!(futures::poll!(&mut first).is_pending());
        drop(first);
        assert!(!dropped.load(Ordering::Acquire));
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker.stop_and_wait())
            .await
            .unwrap();
        assert!(dropped.load(Ordering::Acquire));
        assert!(worker.control.state.borrow().exit.is_some());
    }

    #[tokio::test]
    async fn managed_dropped_readiness_future_cancels_but_retains_cleanup_owner() {
        let (worker, release, dropped) = blocked_worker();
        let (ready_sender, ready_receiver) = oneshot::channel();
        let mut decoder = pending_decoder(worker.clone());
        decoder.ready = Some(ready_receiver);
        let mut readiness = Box::pin(decoder.wait_ready());
        assert!(futures::poll!(&mut readiness).is_pending());
        drop(readiness);
        assert_eq!(
            worker.wait_for_terminal().await,
            ManagedVideoError::Cancelled
        );
        assert!(!dropped.load(Ordering::Acquire));
        assert!(worker.control.state.borrow().exit.is_none());
        drop(decoder);
        drop(ready_sender);
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), worker.stop_and_wait())
            .await
            .unwrap();
        assert!(dropped.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn managed_worker_panic_is_terminal_after_resource_drop_before_join_ack() {
        let control = ManagedVideoControl::new();
        let (wake, requests) = mpsc::channel();
        let worker_control = control.clone();
        let dropped = Arc::new(AtomicBool::new(false));
        let worker_dropped = dropped.clone();
        let join = std::thread::spawn(move || {
            worker_control.run_worker(|| {
                let _resource = DropSignal(worker_dropped);
                drop(requests);
                panic!("Managed worker panic probe");
            });
        });
        *control.join.lock().unwrap() = Some(join);
        let worker = ManagedVideoStopHandle { control, wake };
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), worker.wait_for_terminal())
                .await
                .unwrap(),
            ManagedVideoError::WorkerPanicked
        );
        assert!(dropped.load(Ordering::Acquire));
        assert!(worker.control.state.borrow().exit.is_none());
        assert_eq!(
            worker.stop_and_wait().await.terminal,
            ManagedVideoError::WorkerPanicked
        );
    }

    #[tokio::test]
    async fn managed_terminal_error_is_preserved_through_cancel_and_unready_requests() {
        let (worker, release, _) = blocked_worker();
        let error = ManagedVideoError::Decode("Source identity changed".to_string());
        worker.control.fail(error.clone());
        let decoder = pending_decoder(worker.clone());
        assert!(matches!(decoder.get_frame(0.0).await, Err(actual) if actual == error));
        assert!(matches!(decoder.get_frame_initial(0.0).await, Err(actual) if actual == error));
        worker.cancel();
        assert_eq!(worker.wait_for_terminal().await, error);
        release.send(()).unwrap();
        assert_eq!(worker.stop_and_wait().await.terminal, error);
    }

    fn encode_gapped_segments(directory: &std::path::Path) -> Vec<PathBuf> {
        ::ffmpeg::init().unwrap();
        let mut encoder = SegmentedVideoEncoder::init(
            directory.to_path_buf(),
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 160,
                height: 120,
                time_base: Rational(1, 1_000_000),
                frame_rate: Rational(30, 1),
            },
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                bpp: 4.0,
                ..Default::default()
            },
        )
        .unwrap();
        let mut noise = 123456789_u32;
        for index in (0..90_u64).chain(180..300) {
            let mut frame = ::ffmpeg::frame::Video::new(::ffmpeg::format::Pixel::NV12, 160, 120);
            for byte in frame.data_mut(0) {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                *byte = (noise % 220 + 16) as u8;
            }
            frame.data_mut(1).fill(128);
            encoder
                .queue_frame(frame, Duration::from_micros(index * 1_000_000 / 30))
                .unwrap();
        }
        encoder.finish().unwrap();
        let mut paths = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "m4s"))
            .map(|path| PathBuf::from(path.file_name().unwrap()))
            .collect::<Vec<_>>();
        paths.sort();
        assert!(paths.len() >= 3);
        assert!(
            std::fs::metadata(directory.join(paths.last().unwrap()))
                .unwrap()
                .len()
                > 65_536
        );
        paths.insert(0, PathBuf::from("init.mp4"));
        paths
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn stalled_native_decoder_falls_back_once_and_preserves_offsets_across_clones() {
        let directory = tempfile::tempdir().unwrap();
        encode_gapped_segments(directory.path());
        let (sender, receiver) = mpsc::channel();
        let decoder = AsyncVideoDecoderHandle {
            preview_verifier: None,
            sender,
            offset: 0.25,
            status: DecoderStatus {
                decoder_type: DecoderType::AVAssetReader,
                video_width: 160,
                video_height: 120,
                fallback_reason: None,
            },
            max_fallback_distance: 2,
            fps: 30,
            fallback: Some(Arc::new(MacOsDecoderFallback::new(
                "screen",
                directory.path().to_path_buf(),
                30,
            ))),
            sequential_access: None,
        };
        let cloned = decoder.clone();
        for _ in 1..MacOsDecoderFallback::MAX_TIMED_OUT_ROUNDS {
            let (first, second) = tokio::join!(
                decoder.get_frame_with_timeout(0.0, 200, 2, FrameDeadline::Drop),
                cloned.get_frame_with_timeout(0.0, 200, 2, FrameDeadline::Drop)
            );
            assert!(matches!((first, second), (Ok(None), Ok(None))));
            assert_eq!(decoder.decoder_type(), DecoderType::AVAssetReader);
        }
        let (first, second) = tokio::join!(
            decoder.get_frame_with_timeout(0.0, 200, 2, FrameDeadline::Drop),
            cloned.get_frame_with_timeout(0.0, 200, 2, FrameDeadline::Drop)
        );
        let first = first.unwrap().unwrap();
        assert_eq!(
            frame_pixels(&first),
            frame_pixels(&second.unwrap().unwrap())
        );
        assert_eq!(decoder.decoder_type(), DecoderType::FFmpegSoftware);
        assert_eq!(cloned.decoder_type(), DecoderType::FFmpegSoftware);
        assert_eq!(
            decoder.fallback_reason(),
            Some("AVAssetReader stopped answering")
        );
        let (reference, join) = ordinary_worker(directory.path().to_path_buf(), 0.25, false).await;
        assert_eq!(
            frame_pixels(&first),
            frame_pixels(&reference.get_frame_initial(0.0).await.unwrap())
        );
        let pending_before = receiver.try_iter().count();
        assert_eq!(
            pending_before,
            2 * MacOsDecoderFallback::MAX_TIMED_OUT_ROUNDS as usize
        );
        assert!(decoder.get_frame_initial(0.5).await.is_some());
        assert_eq!(receiver.try_iter().count(), 0);
        drop(reference);
        join.join().unwrap();
    }

    async fn ordinary_worker(
        path: PathBuf,
        offset: f64,
        hardware: bool,
    ) -> (AsyncVideoDecoderHandle, std::thread::JoinHandle<()>) {
        ordinary_worker_with_fps(path, offset, hardware, 30).await
    }

    async fn ordinary_worker_with_fps(
        path: PathBuf,
        offset: f64,
        hardware: bool,
        fps: u32,
    ) -> (AsyncVideoDecoderHandle, std::thread::JoinHandle<()>) {
        let (sender, receiver) = mpsc::channel();
        let (ready_sender, ready_receiver) = oneshot::channel();
        let join = ffmpeg::FfmpegDecoder::spawn_ordinary_test_worker(
            path,
            fps,
            receiver,
            ready_sender,
            hardware,
        );
        let initialized = tokio::time::timeout(Duration::from_secs(30), ready_receiver)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        (
            AsyncVideoDecoderHandle {
                preview_verifier: None,
                sender,
                offset,
                status: DecoderStatus {
                    decoder_type: initialized.decoder_type,
                    video_width: initialized.width,
                    video_height: initialized.height,
                    fallback_reason: None,
                },
                max_fallback_distance: DEFAULT_MAX_FALLBACK_DISTANCE,
                fps,
                #[cfg(target_os = "macos")]
                fallback: None,
                #[cfg(target_os = "macos")]
                sequential_access: None,
            },
            join,
        )
    }

    fn frame_pixels(frame: &DecodedFrame) -> Vec<u8> {
        let mut pixels = Vec::new();
        let width = frame.width as usize;
        let height = frame.height as usize;
        let mut append_rows = |plane: &[u8], stride: usize, row_bytes: usize, rows: usize| {
            for row in plane.chunks(stride).take(rows) {
                pixels.extend_from_slice(&row[..row_bytes]);
            }
        };
        match frame.format {
            PixelFormat::Rgba => append_rows(frame.data(), width * 4, width * 4, height),
            PixelFormat::Nv12 => {
                append_rows(
                    frame.y_plane().unwrap(),
                    frame.y_stride as usize,
                    width,
                    height,
                );
                append_rows(
                    frame.uv_plane().unwrap(),
                    frame.uv_stride as usize,
                    width,
                    height / 2,
                );
            }
            PixelFormat::Yuv420p => {
                append_rows(
                    frame.y_plane().unwrap(),
                    frame.y_stride as usize,
                    width,
                    height,
                );
                append_rows(
                    frame.u_plane().unwrap(),
                    frame.uv_stride as usize,
                    width / 2,
                    height / 2,
                );
                append_rows(
                    frame.v_plane().unwrap(),
                    frame.uv_stride as usize,
                    width / 2,
                    height / 2,
                );
            }
        }
        let expected_bytes = match frame.format {
            PixelFormat::Rgba => width * height * 4,
            PixelFormat::Nv12 | PixelFormat::Yuv420p => width * height * 3 / 2,
        };
        assert_eq!(pixels.len(), expected_bytes);
        pixels
    }

    async fn compare_gapped_workers(hardware: bool) {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let reference = directory.path().join("reference");
        let retained = directory.path().join("retained");
        let paths = encode_gapped_segments(&original);
        std::fs::create_dir(&reference).unwrap();
        for path in &paths {
            std::fs::copy(original.join(path), reference.join(path)).unwrap();
        }
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let (ordinary, join) = ordinary_worker(reference, 0.25, hardware).await;
        let mut managed = spawn_managed_decoder(
            "gapped-test",
            source.clone(),
            paths.iter().map(PathBuf::as_path),
            30,
            0.25,
            hardware,
        )
        .unwrap();
        let status = managed.wait_ready().await.unwrap();
        println!(
            "{}",
            serde_json::json!({
                "probe": "managed-async-worker",
                "hardwareRequested": hardware,
                "ordinaryDecoder": ordinary.status.decoder_type.to_string(),
                "managedDecoder": status.decoder_type.to_string(),
                "width": status.video_width,
                "height": status.video_height,
                "offsetSeconds": 0.25,
                "gapStartSeconds": 3.0,
                "gapEndSeconds": 6.0,
            })
        );
        assert_eq!(status.decoder_type, ordinary.status.decoder_type);
        assert_eq!(status.video_width, ordinary.status.video_width);
        assert_eq!(status.video_height, ordinary.status.video_height);
        for cycle in 0..3 {
            let destination = if cycle % 2 == 0 { &retained } else { &original };
            source.relocate(destination.clone()).unwrap();
            for time in [0.0, 2.6, 3.0, 4.0, 5.5, 6.0, 9.5, 0.5, 4.0, 8.0, 2.6] {
                let expected = ordinary.get_frame_initial(time).await.unwrap();
                let actual = managed.get_frame_initial(time).await.unwrap();
                assert_eq!(
                    (actual.width, actual.height, actual.format),
                    (expected.width, expected.height, expected.format),
                    "cycle {cycle}, time {time}"
                );
                assert_eq!(
                    frame_pixels(&actual),
                    frame_pixels(&expected),
                    "cycle {cycle}, time {time}"
                );
            }
        }
        let exit = managed.stop_and_wait().await;
        assert_eq!(exit.terminal, ManagedVideoError::Cancelled);
        drop(managed);
        drop(ordinary);
        tokio::task::spawn_blocking(move || join.join().unwrap())
            .await
            .unwrap();
        for path in &paths {
            assert_eq!(
                std::fs::read(retained.join(path)).unwrap(),
                std::fs::read(directory.path().join("reference").join(path)).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn managed_async_worker_preserves_software_frames_offsets_seeks_and_vfr_holds() {
        compare_gapped_workers(false).await;
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn managed_async_worker_preserves_hardware_frames_offsets_seeks_and_vfr_holds() {
        compare_gapped_workers(true).await;
    }

    fn last_fragment_request_time(directory: &std::path::Path, paths: &[PathBuf], fps: u32) -> f32 {
        let last_start = paths[..paths.len() - 1]
            .iter()
            .map(|path| std::fs::metadata(directory.join(path)).unwrap().len())
            .sum::<u64>();
        let absolute_paths = paths
            .iter()
            .map(|path| directory.join(path))
            .collect::<Vec<_>>();
        let mut input =
            cap_enc_ffmpeg::SegmentedInput::open(absolute_paths.iter().map(PathBuf::as_path))
                .unwrap();
        let (stream_index, start_time, time_base) = {
            let stream = input
                .input()
                .streams()
                .best(::ffmpeg::media::Type::Video)
                .unwrap();
            (stream.index(), stream.start_time(), stream.time_base())
        };
        let mut packet = ::ffmpeg::Packet::empty();
        loop {
            input.read_packet(&mut packet).unwrap();
            if packet.stream() == stream_index
                && u64::try_from(packet.position()).is_ok_and(|position| position >= last_start)
            {
                let pts = packet.pts().unwrap();
                let frame = pts_to_frame(pts.checked_sub(start_time).unwrap(), time_base, fps);
                let requested_time = ((f64::from(frame) + 0.25) / f64::from(fps)) as f32;
                assert_eq!(request_frame(requested_time, fps), frame);
                println!(
                    "{}",
                    serde_json::json!({
                        "probe": "missing-fragment-target",
                        "fragment": paths.last().unwrap(),
                        "fragmentStartBytes": last_start,
                        "packetPosition": packet.position(),
                        "packetPts": pts,
                        "streamStart": start_time,
                        "timeBase": [time_base.numerator(), time_base.denominator()],
                        "renderFrame": frame,
                        "requestedTime": requested_time,
                    })
                );
                return requested_time;
            }
        }
    }

    #[tokio::test]
    async fn managed_async_worker_missing_lazy_fragment_is_terminal_without_fallback_frame() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let retained = directory.path().join("retained");
        let paths = encode_gapped_segments(&original);
        let requested_time = last_fragment_request_time(&original, &paths, 30);
        let source = cap_enc_ffmpeg::RelocatableSource::new(original).unwrap();
        let mut input_probe = cap_enc_ffmpeg::SegmentedInput::open_relocatable(
            &source,
            paths.iter().map(PathBuf::as_path),
        )
        .unwrap();
        let mut managed = spawn_managed_decoder(
            "missing-fragment-test",
            source.clone(),
            paths.iter().map(PathBuf::as_path),
            30,
            0.0,
            false,
        )
        .unwrap();
        managed.wait_ready().await.unwrap();
        let initial = managed.get_frame_initial(0.0).await.unwrap();
        assert!(!frame_pixels(&initial).is_empty());
        source.relocate(retained.clone()).unwrap();
        std::fs::remove_file(retained.join(paths.last().unwrap())).unwrap();
        let input_error = loop {
            match input_probe.read_packet(&mut ::ffmpeg::Packet::empty()) {
                Ok(()) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(
            input_probe.io_error().unwrap().kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(
            matches!(input_error, ::ffmpeg::Error::Other { errno } if errno == ::ffmpeg::ffi::EIO)
        );
        println!(
            "{}",
            serde_json::json!({
                "probe": "missing-fragment-io-error",
                "error": input_error.to_string(),
                "sourceError": input_probe.io_error().unwrap().to_string(),
            })
        );
        let error = managed
            .get_frame_initial(requested_time)
            .await
            .err()
            .unwrap();
        assert!(
            matches!(
                error,
                ManagedVideoError::Decode(_) | ManagedVideoError::Seek(_)
            ),
            "{error:?}"
        );
        assert!(matches!(managed.get_frame(0.0).await, Err(actual) if actual == error));
        assert_eq!(managed.stop_handle().wait_for_terminal().await, error);
        assert_eq!(managed.stop_and_wait().await.terminal, error);
    }
    fn segment_wrapper_metadata(camera: bool) -> cap_project::StudioRecordingMeta {
        serde_json::from_value(serde_json::json!({
            "segments": [{
                "display": {"path":"display.mp4", "fps":30, "start_time":10.0},
                "camera": camera.then(|| serde_json::json!({"path":"camera.mp4", "fps":24, "start_time":10.125})),
                "mic": {"path":"mic.aac", "start_time":10.25}
            }]
        })).unwrap()
    }

    #[tokio::test]
    async fn managed_segment_matches_ordinary_camera_offsets_masks_gaps_and_relocation() {
        use crate::{
            ManagedRecordingSegmentDecoders, ManagedSegmentVideoInput, ManagedVideoTrackInput,
            RecordingSegmentDecoders,
        };
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let retained = directory.path().join("retained");
        let reference = directory.path().join("reference");
        let paths = encode_gapped_segments(&original);
        std::fs::create_dir(&reference).unwrap();
        for path in &paths {
            std::fs::copy(original.join(path), reference.join(path)).unwrap();
        }
        let source = cap_enc_ffmpeg::RelocatableSource::new(original.clone()).unwrap();
        let (display, display_join) =
            ordinary_worker_with_fps(reference.clone(), 0.25, false, 30).await;
        let (camera, camera_join) = ordinary_worker_with_fps(reference, 0.125, false, 24).await;
        let ordinary = RecordingSegmentDecoders {
            screen: display.with_max_fallback_distance(crate::SCREEN_MAX_FALLBACK_DISTANCE),
            display_placeholder: false,
            camera: Some(camera.with_max_fallback_distance(crate::CAMERA_MAX_FALLBACK_DISTANCE)),
            source_video: None,
            segment_offset: 10.25,
            transition_readers: None,
        };
        let input = ManagedSegmentVideoInput::new(
            0,
            &segment_wrapper_metadata(true),
            ManagedVideoTrackInput::new(source.clone(), paths.clone()).unwrap(),
            Some(ManagedVideoTrackInput::new(source.clone(), paths.clone()).unwrap()),
        )
        .unwrap();
        let mut managed = ManagedRecordingSegmentDecoders::spawn(input, false);
        let stops = managed.stop_handles();
        let status = managed.wait_ready().await.unwrap();
        assert_eq!(status.segment_index, 0);
        assert_eq!(
            (status.display.video_width, status.display.video_height),
            ordinary.screen_video_dimensions()
        );
        assert_eq!(
            status
                .camera
                .as_ref()
                .map(|camera| (camera.video_width, camera.video_height)),
            ordinary.camera_video_dimensions()
        );
        let offsets = cap_project::ClipOffsets {
            camera: 0.125,
            ..Default::default()
        };
        for cycle in 0..2 {
            source
                .relocate(if cycle == 0 {
                    retained.clone()
                } else {
                    original.clone()
                })
                .unwrap();
            for (time, needs_camera, needs_display) in [
                (0.0, true, true),
                (2.6, true, true),
                (4.0, true, true),
                (5.5, false, true),
                (6.0, true, false),
                (9.5, true, true),
                (0.5, true, true),
                (4.0, false, false),
            ] {
                let expected = if cycle == 0 {
                    ordinary
                        .get_frames_initial(time, needs_camera, needs_display, offsets)
                        .await
                } else {
                    ordinary
                        .get_frames(time, needs_camera, needs_display, offsets)
                        .await
                }
                .unwrap();
                let actual = if cycle == 0 {
                    managed
                        .get_frames_initial(time, needs_camera, needs_display, offsets)
                        .await
                } else {
                    managed
                        .get_frames(time, needs_camera, needs_display, offsets)
                        .await
                }
                .unwrap();
                assert_eq!(actual.screen_size, expected.screen_size);
                assert_eq!(
                    actual.segment_time.to_bits(),
                    expected.segment_time.to_bits()
                );
                assert_eq!(
                    actual.recording_time.to_bits(),
                    expected.recording_time.to_bits()
                );
                assert_eq!(actual.segment_has_camera, expected.segment_has_camera);
                for (actual, expected) in [
                    (actual.screen_frame, expected.screen_frame),
                    (actual.camera_frame, expected.camera_frame),
                ] {
                    assert_eq!(actual.is_some(), expected.is_some());
                    if let (Some(actual), Some(expected)) = (actual, expected) {
                        assert_eq!(
                            (actual.width, actual.height, actual.format),
                            (expected.width, expected.height, expected.format)
                        );
                        assert_eq!(frame_pixels(&actual), frame_pixels(&expected));
                    }
                }
            }
        }
        let (first, second) = tokio::join!(managed.stop_and_wait(), stops.stop_and_wait());
        assert_eq!(
            first.display.unwrap().terminal,
            ManagedVideoError::Cancelled
        );
        assert_eq!(first.camera.unwrap().terminal, ManagedVideoError::Cancelled);
        assert_eq!(
            second.display.unwrap().terminal,
            ManagedVideoError::Cancelled
        );
        assert_eq!(
            second.camera.unwrap().terminal,
            ManagedVideoError::Cancelled
        );
        drop(managed);
        drop(ordinary);
        tokio::task::spawn_blocking(move || {
            display_join.join().unwrap();
            camera_join.join().unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn managed_segment_missing_camera_joins_both_workers_and_never_returns_display_only() {
        use crate::{
            ManagedRecordingSegmentDecoders, ManagedSegmentVideoError, ManagedSegmentVideoInput,
            ManagedVideoTrackInput,
        };
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("original");
        let paths = encode_gapped_segments(&original);
        let source = cap_enc_ffmpeg::RelocatableSource::new(original).unwrap();
        let input = ManagedSegmentVideoInput::new(
            0,
            &segment_wrapper_metadata(true),
            ManagedVideoTrackInput::new(source.clone(), paths).unwrap(),
            Some(
                ManagedVideoTrackInput::new(source, vec![PathBuf::from("missing-init.mp4")])
                    .unwrap(),
            ),
        )
        .unwrap();
        let mut managed = ManagedRecordingSegmentDecoders::spawn(input, false);
        let stops = managed.stop_handles();
        let error = managed.wait_ready().await.unwrap_err();
        assert!(
            matches!(error, ManagedSegmentVideoError::Camera(_)),
            "{error:?}"
        );
        assert_eq!(managed.terminal_error(), Some(error.clone()));
        assert!(
            matches!(managed.get_frames_initial(0.0, false, true, Default::default()).await, Err(actual) if actual == error)
        );
        let (first, second) = tokio::join!(managed.stop_and_wait(), stops.stop_and_wait());
        assert!(first.display.is_some() && first.camera.is_some());
        assert!(second.display.is_some() && second.camera.is_some());
    }

    #[tokio::test]
    async fn managed_segment_readiness_drop_cancels_both_and_retained_handles_join_after_owner_drop()
     {
        use crate::ManagedRecordingSegmentDecoders;
        let (display_worker, display_release, display_dropped) = blocked_worker();
        let (camera_worker, camera_release, camera_dropped) = blocked_worker();
        let (display_sender, display_receiver) = oneshot::channel();
        let (camera_sender, camera_receiver) = oneshot::channel();
        let mut display = pending_decoder(display_worker.clone());
        let mut camera = pending_decoder(camera_worker.clone());
        display.ready = Some(display_receiver);
        camera.ready = Some(camera_receiver);
        let mut managed = ManagedRecordingSegmentDecoders::from_test_workers(display, camera);
        let stops = managed.stop_handles();
        let mut readiness = Box::pin(managed.wait_ready());
        assert!(futures::poll!(&mut readiness).is_pending());
        drop(readiness);
        assert_eq!(
            display_worker.terminal_error(),
            Some(ManagedVideoError::Cancelled)
        );
        assert_eq!(
            camera_worker.terminal_error(),
            Some(ManagedVideoError::Cancelled)
        );
        assert!(!display_dropped.load(Ordering::Acquire));
        assert!(!camera_dropped.load(Ordering::Acquire));
        drop(managed);
        drop(display_sender);
        drop(camera_sender);
        let mut stopped = Box::pin(stops.stop_and_wait());
        assert!(futures::poll!(&mut stopped).is_pending());
        display_release.send(()).unwrap();
        camera_release.send(()).unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(5), stopped)
            .await
            .unwrap();
        assert_eq!(exit.display.unwrap().terminal, ManagedVideoError::Cancelled);
        assert_eq!(exit.camera.unwrap().terminal, ManagedVideoError::Cancelled);
        assert!(display_dropped.load(Ordering::Acquire));
        assert!(camera_dropped.load(Ordering::Acquire));
    }

    /// Samples 0..180 at 30 fps with a keyframe every 61, so a decode error
    /// from sample 158 lasts to the end of the file.
    fn keyframe_every_61() -> cap_video_decode::scripted::Script {
        cap_video_decode::scripted::Script {
            time_base: (1, 30),
            frames: (0..180)
                .map(|pts| cap_video_decode::scripted::ScriptFrame {
                    pts,
                    keyframe: pts % 61 == 0,
                })
                .collect(),
            last_duration: 1,
        }
    }

    fn scripted_sample(frame: &DecodedFrame) -> Option<u32> {
        let data = frame.y_plane().unwrap_or_else(|| frame.data());
        cap_video_decode::scripted::frame_id(&data[..data.len().min(16)])
    }

    #[tokio::test]
    async fn exact_preview_rejects_a_damaged_opening_gop_and_synthetic_black() {
        for has_second_gop in [true, false] {
            let mut script = keyframe_every_61();
            script.time_base = (1, 60);
            script
                .frames
                .truncate(if has_second_gop { 120 } else { 60 });
            for frame in &mut script.frames {
                frame.keyframe = frame.pts % 60 == 0;
            }
            let registration = cap_video_decode::scripted::register(script);
            registration.fail_ffmpeg_decode_from(0);
            let (decoder, join) =
                ordinary_worker_with_fps(registration.path().to_owned(), 0.0, false, 60).await;
            for frame in [0, 1, 30, 44] {
                assert!(
                    matches!(
                        decoder
                            .get_frame_for_exact_preview(frame as f32 / 60.0, true, f64::INFINITY)
                            .await,
                        Err(ExportDecodeError::Failed)
                    ),
                    "frame {frame}, second GOP: {has_second_gop}"
                );
            }
            if has_second_gop {
                let blue = decoder
                    .get_frame_for_exact_preview(1.0, true, f64::INFINITY)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(scripted_sample(&blue), Some(60));
            }
            drop(decoder);
            join.join().unwrap();
        }
    }

    #[tokio::test]
    async fn exact_preview_preserves_verified_preroll_vfr_holds_and_track_offsets() {
        let mut script = keyframe_every_61();
        script
            .frames
            .retain(|frame| matches!(frame.pts, 15 | 75 | 120));
        for frame in &mut script.frames {
            frame.keyframe = true;
        }
        let registration = cap_video_decode::scripted::register(script);
        let (decoder, join) = ordinary_worker(registration.path().to_owned(), 0.25, false).await;
        for (time, expected) in [(0.0, 0), (1.0, 0), (2.25, 1), (3.0, 1), (3.75, 2), (4.5, 2)] {
            let frame = decoder
                .get_frame_for_exact_preview(time, true, f64::INFINITY)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(scripted_sample(&frame), Some(expected), "time {time}");
        }
        drop(decoder);
        join.join().unwrap();
    }

    #[tokio::test]
    async fn exact_preview_only_holds_a_late_opening_picture_when_it_is_the_first_packet() {
        for damaged in [false, true] {
            let mut script = keyframe_every_61();
            for frame in &mut script.frames {
                frame.pts += 1;
            }
            let registration = cap_video_decode::scripted::register_with_stream_start(script, 0);
            if damaged {
                registration.fail_ffmpeg_decode_from(0);
            }
            let (decoder, join) = ordinary_worker(registration.path().to_owned(), 0.0, false).await;
            for time in [0.0, 4.0, 0.0] {
                let frame = decoder.get_frame_for_exact_preview(time, true, 5.0).await;
                let export = decoder.get_frame_for_clip(time, true, 5.0).await;
                for result in [frame, export] {
                    if damaged && time == 0.0 {
                        assert!(matches!(result, Err(ExportDecodeError::Failed)));
                    } else {
                        let expected = if time == 0.0 { 0 } else { 119 };
                        assert_eq!(scripted_sample(&result.unwrap().unwrap()), Some(expected));
                    }
                }
            }
            assert!(
                decoder
                    .get_frame_for_exact_preview(0.0, true, 0.02)
                    .await
                    .is_err()
            );
            drop(decoder);
            join.join().unwrap();
        }
    }

    #[tokio::test]
    async fn exact_preview_rejects_a_disconnected_video_track() {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        let decoder = AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(30);
        assert!(matches!(
            decoder.get_frame_for_exact_preview(0.0, true, 1.0).await,
            Err(ExportDecodeError::Failed)
        ));
    }

    #[tokio::test]
    async fn preview_and_export_verify_a_disconnected_native_track_in_software() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        let mut decoder = AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(30);
        decoder.offset = 0.5;
        decoder.preview_verifier = Some(Arc::new(PreviewVerifier {
            name: "camera",
            path: registration.path().to_owned(),
            decoder: tokio::sync::OnceCell::new(),
        }));
        let preview = decoder
            .get_frame_for_exact_preview(0.0, true, 1.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scripted_sample(&preview), Some(15));
        let export = decoder
            .get_frame_for_clip(0.5, false, 1.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scripted_sample(&export), Some(30));
    }

    #[tokio::test]
    async fn exact_preview_honors_the_exclusive_cut_inside_a_rounded_frame_cell() {
        let script = cap_video_decode::scripted::Script {
            time_base: (1, 1000),
            frames: [0, 483, 506, 523]
                .into_iter()
                .map(|pts| cap_video_decode::scripted::ScriptFrame {
                    pts,
                    keyframe: true,
                })
                .collect(),
            last_duration: 17,
        };
        let registration = cap_video_decode::scripted::register(script);
        let (decoder, join) =
            ordinary_worker_with_fps(registration.path().to_owned(), 0.25, false, 60).await;
        for end in [0.25, 0.251, 0.256] {
            let frame = decoder
                .get_frame_for_exact_preview(0.25, true, end)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(scripted_sample(&frame), Some(1));
            let exported = decoder
                .get_frame_for_clip(0.25, false, end)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(scripted_sample(&exported), Some(1));
        }
        let kept = decoder
            .get_frame_for_exact_preview(0.25, true, 0.265)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scripted_sample(&kept), Some(2));
        let frame = decoder
            .get_frame_for_exact_preview(0.26, true, 0.3)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scripted_sample(&frame), Some(2));
        drop(decoder);
        join.join().unwrap();
    }

    #[tokio::test]
    async fn exact_preview_and_export_keep_both_samples_in_a_repeated_vfr_cut() {
        let script = cap_video_decode::scripted::Script {
            time_base: (1, 30_000),
            frames: (0..30)
                .map(|index| cap_video_decode::scripted::ScriptFrame {
                    pts: match index {
                        14 => 14_760,
                        15 => 15_180,
                        _ => index * 1_000,
                    },
                    keyframe: index == 0,
                })
                .collect(),
            last_duration: 1_000,
        };
        let registration = cap_video_decode::scripted::register(script);
        let (decoder, join) = ordinary_worker(registration.path().to_owned(), 0.0, false).await;
        for preview in [true, false] {
            for index in 0..18 {
                let offset = index % 6;
                let time = (0.492 + offset as f64 / 60.0) as f32;
                let answer = if preview {
                    decoder
                        .get_frame_for_exact_preview(time, index == 0, 0.592)
                        .await
                } else {
                    decoder.get_frame_for_clip(time, index == 0, 0.592).await
                }
                .unwrap()
                .unwrap();
                assert_eq!(
                    scripted_sample(&answer),
                    Some([14, 15, 15, 16, 16, 17][offset]),
                    "frame {index}, preview {preview}"
                );
            }
            for (time, end, expected) in [
                (0.506, 0.506, 14),
                (0.506, 0.592, 15),
                (0.49, 0.592, 13),
                (0.50, 0.592, 14),
                (0.99, 1.0, 29),
                (0.492, 0.592, 14),
            ] {
                let answer = decoder
                    .get_frame_for_clip(time, false, end)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    scripted_sample(&answer),
                    Some(expected),
                    "time {time}, end {end}"
                );
            }
            let grid = decoder
                .get_frame_for_export(0.0, true, None)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(scripted_sample(&grid), Some(0));
        }
        drop(decoder);
        join.join().unwrap();
    }

    #[tokio::test]
    async fn exact_preview_keeps_native_samples_through_their_presentation_interval() {
        let (sender, receiver) = mpsc::channel();
        let join = std::thread::spawn(move || {
            while let Ok(VideoDecoderMessage::GetFrame(_, _, reply)) = receiver.recv() {
                let frame = DecodedFrame::new(vec![1; 16 * 16 * 4], 16, 16)
                    .with_presentation_secs(0.492)
                    .with_sample_duration(0.014);
                let _ = reply.send(frame);
            }
        });
        let mut decoder = AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(30);
        decoder.preview_verifier = Some(Arc::new(PreviewVerifier {
            name: "screen",
            path: PathBuf::new(),
            decoder: tokio::sync::OnceCell::new(),
        }));
        for time in [0.492, 0.5, 0.505] {
            let frame = decoder
                .get_frame_for_exact_preview(time, true, 0.592)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(frame.presentation_secs(), Some(0.492));
        }
        assert!(
            decoder
                .preview_verifier
                .as_ref()
                .unwrap()
                .decoder
                .get()
                .is_none()
        );
        drop(decoder);
        join.join().unwrap();
    }

    #[tokio::test]
    async fn exact_preview_rechecks_native_holds_and_rejects_a_damaged_final_gop() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        registration.fail_ffmpeg_decode_from(158);
        let (sender, receiver) = mpsc::channel();
        let join = std::thread::spawn(move || {
            while let Ok(VideoDecoderMessage::GetFrame(_, _, reply)) = receiver.recv() {
                let stale =
                    DecodedFrame::new(vec![0; 16 * 16 * 4], 16, 16).with_presentation_secs(0.0);
                let _ = reply.send(stale);
            }
        });
        let mut decoder = AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(30);
        decoder.offset = 0.5;
        decoder.preview_verifier = Some(Arc::new(PreviewVerifier {
            name: "screen",
            path: registration.path().to_owned(),
            decoder: tokio::sync::OnceCell::new(),
        }));
        let corrected = decoder
            .get_frame_for_exact_preview(0.0, true, f64::INFINITY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(scripted_sample(&corrected), Some(15));
        assert!(matches!(
            decoder
                .get_frame_for_exact_preview(5.0, true, f64::INFINITY)
                .await,
            Err(ExportDecodeError::Failed)
        ));
        let export = decoder
            .get_frame_for_export(5.0, true, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(export.presentation_secs(), Some(0.0));
        assert!(matches!(
            decoder.get_frame_for_clip(5.0, true, f64::INFINITY).await,
            Err(ExportDecodeError::Failed)
        ));
        drop(decoder);
        join.join().unwrap();
    }

    /// A decode error leaves no correct picture for the samples after it until
    /// the next keyframe. An export must then get the exact frame or an error,
    /// never an older picture passed off as the frame on screen.
    #[tokio::test]
    async fn ffmpeg_export_never_passes_off_an_older_frame_after_a_decode_error() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        registration.fail_ffmpeg_decode_from(158);
        let handle = spawn_decoder("model", registration.path().to_path_buf(), 30, 0.0, true)
            .await
            .unwrap();
        let mut wrong = Vec::new();
        let mut failed = Vec::new();
        for k in 0..360u32 {
            let expected = k / 2;
            let time = (k as f32 + 0.25) / 60.0;
            match handle.get_frame_for_export(time, k == 0, None).await {
                Ok(Some(frame)) if scripted_sample(&frame) == Some(expected) => {}
                Ok(frame) => wrong.push((expected, frame.and_then(|f| scripted_sample(&f)))),
                Err(_) => failed.push(k),
            }
        }
        assert!(wrong.is_empty(), "export answers not on screen: {wrong:?}");
        // Every request from sample 158 on fails. So does the last request in
        // sample 157, whose next-index check reads sample 158.
        assert_eq!(failed, (315..360).collect::<Vec<_>>());
    }

    /// A hardware decode error during an export switches that stream to
    /// software decoding from the keyframe before the request, so every answer
    /// is still the frame on screen. Linux asks for no hardware device unless
    /// told to.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn ffmpeg_export_decodes_in_software_after_a_hardware_decode_error() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        registration.fail_ffmpeg_hardware_decode_from(158);
        let (handle, join) =
            ordinary_worker_with_fps(registration.path().to_path_buf(), 0.0, true, 30).await;
        assert_eq!(handle.decoder_type(), DecoderType::FFmpegHardware);
        let mut wrong = Vec::new();
        for k in 0..360u32 {
            let expected = k / 2;
            let time = (k as f32 + 0.25) / 60.0;
            match handle.get_frame_for_export(time, k == 0, None).await {
                Ok(Some(frame)) if scripted_sample(&frame) == Some(expected) => {}
                other => wrong.push((expected, other.map(|f| f.and_then(|f| scripted_sample(&f))))),
            }
        }
        assert!(wrong.is_empty(), "export answers not on screen: {wrong:?}");
        drop(handle);
        join.join().unwrap();
    }

    /// Hardware that fails before its first picture decodes the whole file in
    /// software, so an export from the start gets every frame.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn ffmpeg_export_decodes_in_software_after_a_hardware_error_at_open() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        registration.fail_ffmpeg_hardware_decode_from(0);
        let (handle, join) =
            ordinary_worker_with_fps(registration.path().to_path_buf(), 0.0, true, 30).await;
        let mut wrong = Vec::new();
        for k in 0..360u32 {
            let expected = k / 2;
            let time = (k as f32 + 0.25) / 60.0;
            match handle.get_frame_for_export(time, k == 0, None).await {
                Ok(Some(frame)) if scripted_sample(&frame) == Some(expected) => {}
                other => wrong.push((expected, other.map(|f| f.and_then(|f| scripted_sample(&f))))),
            }
        }
        assert!(wrong.is_empty(), "export answers not on screen: {wrong:?}");
        drop(handle);
        join.join().unwrap();
    }

    /// Playback is unchanged by a decode error: it keeps showing the newest
    /// good frame until the next keyframe.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn ffmpeg_playback_holds_the_last_good_frame_after_a_hardware_decode_error() {
        let registration = cap_video_decode::scripted::register(keyframe_every_61());
        registration.fail_ffmpeg_hardware_decode_from(158);
        let (handle, join) =
            ordinary_worker_with_fps(registration.path().to_path_buf(), 0.0, true, 30).await;
        for sample in 150..170u32 {
            let time = (sample as f32 + 0.25) / 30.0;
            let frame = handle.get_frame(time).await.expect("playback frame");
            assert_eq!(
                scripted_sample(&frame),
                Some(sample.min(157)),
                "sample {sample}"
            );
        }
        drop(handle);
        join.join().unwrap();
    }
}
