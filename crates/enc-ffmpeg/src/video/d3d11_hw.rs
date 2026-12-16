//! Direct3D 11 hardware-frame input for FFmpeg H.264 encoders on Windows.
//!
//! Wraps an existing `ID3D11Device` into an `AV_HWDEVICE_TYPE_D3D11VA` context
//! and wraps externally-owned `DXGI_FORMAT_NV12` `ID3D11Texture2D` surfaces as
//! `AV_PIX_FMT_D3D11` frames so `h264_nvenc` / `h264_amf` / `h264_mf` can
//! encode directly from VRAM with zero CPU readback or re-upload.

use std::ffi::c_void;
use std::ptr::null_mut;

use ffmpeg::sys::{
    AVBufferRef, AVCodecContext, AVHWDeviceContext, AVHWDeviceType, AVHWFramesContext,
    AVPixelFormat, av_buffer_create, av_buffer_ref, av_buffer_unref, av_hwdevice_ctx_alloc,
    av_hwdevice_ctx_init, av_hwframe_ctx_alloc, av_hwframe_ctx_init, av_hwframe_get_buffer,
    av_hwframe_transfer_data,
};

/// First field of AVD3D11VADeviceContext in libavutil/hwcontext_d3d11va.h.
#[repr(C)]
struct AvD3d11vaDeviceContext {
    device: *mut c_void,
}

#[derive(thiserror::Error, Debug)]
pub enum D3D11HwError {
    #[error("Failed to allocate D3D11VA hardware device context")]
    DeviceAllocation,
    #[error("Failed to initialize D3D11VA hardware device context: {0}")]
    DeviceInit(i32),
    #[error("Failed to allocate D3D11VA hardware frames context")]
    FramesAllocation,
    #[error("Failed to initialize D3D11VA hardware frames context: {0}")]
    FramesInit(i32),
    #[error("Failed to wrap ID3D11Texture2D into an AVFrame")]
    FrameWrap,
    #[error("D3D11 texture belongs to a different ID3D11Device than the encoder")]
    DeviceMismatch,
    #[error("Failed to upload test frame to D3D11 surface: {0}")]
    FrameUpload(i32),
}

/// An `AVHWFramesContext` backed by an externally-owned `ID3D11Device` for
/// feeding `AV_PIX_FMT_D3D11` NV12 frames into Windows hardware encoders.
///
/// `_ring_owner` outlives the FFmpeg contexts (dropped last) so any registered
/// ring textures remain valid while `avcodec_free_context` unregisters them.
pub struct D3D11HwFrames {
    device_ctx: *mut AVBufferRef,
    frames_ctx: *mut AVBufferRef,
    raw_device: *mut c_void,
    width: u32,
    height: u32,
    _ring_owner: Box<dyn Send + Sync>,
}

// SAFETY: AVBufferRef reference counts are atomic, the underlying ID3D11Device
// has ID3D11Multithread protection enabled by the creator, and `_ring_owner` is
// `Send + Sync`.
unsafe impl Send for D3D11HwFrames {}
unsafe impl Sync for D3D11HwFrames {}

unsafe extern "C" fn drop_frame_guard(opaque: *mut c_void, _data: *mut u8) {
    if !opaque.is_null() {
        unsafe {
            drop(Box::from_raw(opaque.cast::<Box<dyn Send>>()));
        }
    }
}

impl D3D11HwFrames {
    /// Creates an `AVHWFramesContext` (`AV_PIX_FMT_D3D11`, `sw_format = NV12`)
    /// on an existing `ID3D11Device`.
    ///
    /// # Safety
    /// `acquire_device` must return an already-`AddRef`'d `ID3D11Device*`
    /// created with multithread protection enabled (`SetMultithreadProtected`).
    /// FFmpeg's `AVHWDeviceContext` takes ownership of that single COM
    /// reference and calls `ID3D11Device::Release` when freed.
    pub unsafe fn from_device(
        acquire_device: impl FnOnce() -> *mut c_void,
        ring_owner: Box<dyn Send + Sync>,
        width: u32,
        height: u32,
    ) -> Result<Self, D3D11HwError> {
        unsafe {
            let mut device_ctx = av_hwdevice_ctx_alloc(AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA);
            if device_ctx.is_null() {
                return Err(D3D11HwError::DeviceAllocation);
            }

            let raw_device = acquire_device();
            if raw_device.is_null() {
                av_buffer_unref(&mut device_ctx);
                return Err(D3D11HwError::DeviceAllocation);
            }

            let dev = (*device_ctx).data.cast::<AVHWDeviceContext>();
            let hwctx = (*dev).hwctx.cast::<AvD3d11vaDeviceContext>();
            (*hwctx).device = raw_device;

            let init_ret = av_hwdevice_ctx_init(device_ctx);
            if init_ret < 0 {
                // `d3d11va_device_uninit` releases `hwctx->device` on unref.
                av_buffer_unref(&mut device_ctx);
                return Err(D3D11HwError::DeviceInit(init_ret));
            }

            Self::from_initialized_device(device_ctx, ring_owner, width, height)
        }
    }

    pub(super) unsafe fn from_initialized_device(
        mut device_ctx: *mut AVBufferRef,
        ring_owner: Box<dyn Send + Sync>,
        width: u32,
        height: u32,
    ) -> Result<Self, D3D11HwError> {
        unsafe {
            let dev = (*device_ctx).data.cast::<AVHWDeviceContext>();
            let raw_device = (*(*dev).hwctx.cast::<AvD3d11vaDeviceContext>()).device;
            let mut frames_ctx = av_hwframe_ctx_alloc(device_ctx);
            if frames_ctx.is_null() {
                av_buffer_unref(&mut device_ctx);
                return Err(D3D11HwError::FramesAllocation);
            }

            let ctx = (*frames_ctx).data.cast::<AVHWFramesContext>();
            (*ctx).format = AVPixelFormat::AV_PIX_FMT_D3D11;
            (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_NV12;
            (*ctx).width = width as i32;
            (*ctx).height = height as i32;
            (*ctx).initial_pool_size = 0;

            let frames_ret = av_hwframe_ctx_init(frames_ctx);
            if frames_ret < 0 {
                av_buffer_unref(&mut frames_ctx);
                av_buffer_unref(&mut device_ctx);
                return Err(D3D11HwError::FramesInit(frames_ret));
            }

            Ok(Self {
                device_ctx,
                frames_ctx,
                raw_device,
                width,
                height,
                _ring_owner: ring_owner,
            })
        }
    }

    #[cfg(test)]
    pub(super) fn device_ptr(&self) -> *mut c_void {
        self.raw_device
    }

    pub fn matches_device(&self, device: *mut c_void) -> bool {
        !device.is_null() && self.raw_device == device
    }

    /// Attaches the frames context to an unopened `AVCodecContext` configured
    /// with `AV_PIX_FMT_D3D11`.
    ///
    /// # Safety
    /// `encoder_ctx` must be a valid, not-yet-opened `AVCodecContext`.
    pub(crate) unsafe fn attach_to_encoder(&self, encoder_ctx: *mut AVCodecContext) {
        unsafe {
            (*encoder_ctx).hw_frames_ctx = av_buffer_ref(self.frames_ctx);
        }
    }

    /// Wraps an `ID3D11Texture2D` (array index 0) as an `AV_PIX_FMT_D3D11`
    /// frame. `guard` is kept alive in `AVFrame.buf[0]` until FFmpeg and the
    /// hardware encoder release every reference to the frame.
    ///
    /// # Safety
    /// `texture` must be a valid `DXGI_FORMAT_NV12` `ID3D11Texture2D` created
    /// on the same `ID3D11Device` as this context with dimensions matching
    /// `(self.width, self.height)`, and `guard` must keep it alive and
    /// unmodified until dropped.
    pub unsafe fn wrap_texture(
        &self,
        device: *mut c_void,
        texture: *mut c_void,
        guard: Box<dyn Send>,
    ) -> Result<ffmpeg::frame::Video, D3D11HwError> {
        if !self.matches_device(device) {
            return Err(D3D11HwError::DeviceMismatch);
        }
        if texture.is_null() {
            return Err(D3D11HwError::FrameWrap);
        }
        let mut frame = ffmpeg::frame::Video::empty();
        unsafe {
            let ptr = frame.as_mut_ptr();
            let boxed_guard = Box::into_raw(Box::new(guard));
            let buf = av_buffer_create(
                texture.cast::<u8>(),
                size_of::<*mut c_void>(),
                Some(drop_frame_guard),
                boxed_guard.cast::<c_void>(),
                0,
            );
            if buf.is_null() {
                drop(Box::from_raw(boxed_guard));
                return Err(D3D11HwError::FrameWrap);
            }
            (*ptr).buf[0] = buf;
            (*ptr).data[0] = texture.cast::<u8>();
            (*ptr).data[1] = null_mut();
            (*ptr).format = AVPixelFormat::AV_PIX_FMT_D3D11 as i32;
            (*ptr).width = self.width as i32;
            (*ptr).height = self.height as i32;
            (*ptr).hw_frames_ctx = av_buffer_ref(self.frames_ctx);
            if (*ptr).hw_frames_ctx.is_null() {
                return Err(D3D11HwError::FrameWrap);
            }
        }
        Ok(frame)
    }

    /// Uploads a software NV12 frame into a temporary D3D11 surface allocated
    /// from this frames context (used by the hardware encoder self-test and
    /// fallback frames after a GPU renderer retry).
    pub fn upload_software(
        &self,
        software: &ffmpeg::frame::Video,
    ) -> Result<ffmpeg::frame::Video, D3D11HwError> {
        let mut frame = ffmpeg::frame::Video::empty();
        unsafe {
            let ret = av_hwframe_get_buffer(self.frames_ctx, frame.as_mut_ptr(), 0);
            if ret < 0 {
                return Err(D3D11HwError::FrameUpload(ret));
            }
            let ret = av_hwframe_transfer_data(frame.as_mut_ptr(), software.as_ptr(), 0);
            if ret < 0 {
                return Err(D3D11HwError::FrameUpload(ret));
            }
        }
        Ok(frame)
    }
}

impl Drop for D3D11HwFrames {
    fn drop(&mut self) {
        unsafe {
            av_buffer_unref(&mut self.frames_ctx);
            av_buffer_unref(&mut self.device_ctx);
        }
    }
}
