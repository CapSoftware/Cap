//! VideoToolbox hardware-frame input for ffmpeg encoders.
//!
//! ScreenCaptureKit and AVFoundation vend IOSurface-backed NV12
//! CVPixelBuffers; feeding them to `h264_videotoolbox` as software `AVFrame`s
//! costs a full-frame lock + memcpy per frame (and VideoToolbox copies the
//! planes again internally). Wrapping the CVPixelBuffer as an
//! `AV_PIX_FMT_VIDEOTOOLBOX` frame lets the encoder read the IOSurface
//! directly — zero CPU pixel work.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use cidre::{cf, cm, vt};
use ffmpeg::sys::{
    AVBufferRef, AVCodecContext, AVHWDeviceType, AVHWFramesContext, AVPixelFormat,
    av_buffer_create, av_buffer_ref, av_buffer_unref, av_hwdevice_ctx_create, av_hwframe_ctx_alloc,
    av_hwframe_ctx_init,
};

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFRelease(cf: *const c_void);
}

/// FFmpeg only logs a minimum QP the encoder rejects, so ask VideoToolbox
/// first. The property is newer than the oldest macOS Cap runs on, so it is
/// named here rather than linked.
pub(crate) fn supports_quality_floor(width: u32, height: u32, min_qp: u8) -> bool {
    const APPLE_SILICON_H264: &str = "com.apple.videotoolbox.videoencoder.ave.avc";

    let Ok(mut session) = vt::CompressionSession::new::<c_void>(
        width,
        height,
        cm::VideoCodec::H264,
        None,
        None,
        None,
        None,
        null_mut(),
    ) else {
        return false;
    };
    let min_qp = cf::Number::from_i32(min_qp.into());
    let property = cf::String::from_str("MinAllowedFrameQP");
    let on_apple_silicon = session
        .prop(vt::compression_properties::keys::encoder_id())
        .ok()
        .flatten()
        .and_then(|id| id.try_as_string().map(|id| id.to_string()))
        .is_some_and(|id| id == APPLE_SILICON_H264);
    let supported = on_apple_silicon
        && session.set_prop(&property, Some(&min_qp)).is_ok()
        && session
            .prop(&property)
            .ok()
            .flatten()
            .and_then(|value| value.try_as_number().and_then(|value| value.to_i32()))
            == min_qp.to_i32();
    session.invalidate();
    supported
}

#[derive(thiserror::Error, Debug)]
pub enum VideoToolboxHwError {
    #[error("Failed to create VideoToolbox hardware device context")]
    DeviceCreation,
    #[error("Failed to allocate VideoToolbox hardware frames context")]
    FramesAllocation,
    #[error("Failed to initialize VideoToolbox hardware frames context: {0}")]
    FramesInit(i32),
    #[error("Failed to wrap CVPixelBuffer into an AVFrame")]
    FrameWrap,
}

/// An `AVHWFramesContext` for wrapping externally-owned CVPixelBuffers as
/// `AV_PIX_FMT_VIDEOTOOLBOX` frames. The context never allocates buffers of
/// its own; every frame references a caller-provided CVPixelBuffer.
pub struct VideoToolboxHwFrames {
    device_ctx: *mut AVBufferRef,
    frames_ctx: *mut AVBufferRef,
    width: u32,
    height: u32,
}

// SAFETY: AVBufferRef reference counting is thread-safe, the wrapped contexts
// carry no thread affinity, and every method either takes ownership or only
// performs atomic refcount operations.
unsafe impl Send for VideoToolboxHwFrames {}
unsafe impl Sync for VideoToolboxHwFrames {}

unsafe extern "C" fn release_pixel_buffer(_opaque: *mut c_void, data: *mut u8) {
    unsafe { CFRelease(data as *const c_void) };
}

impl VideoToolboxHwFrames {
    pub fn new(width: u32, height: u32) -> Result<Self, VideoToolboxHwError> {
        unsafe {
            let mut device_ctx: *mut AVBufferRef = null_mut();
            if av_hwdevice_ctx_create(
                &mut device_ctx,
                AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
                null(),
                null_mut(),
                0,
            ) < 0
            {
                return Err(VideoToolboxHwError::DeviceCreation);
            }

            let frames_ctx = av_hwframe_ctx_alloc(device_ctx);
            if frames_ctx.is_null() {
                let mut device_ctx = device_ctx;
                av_buffer_unref(&mut device_ctx);
                return Err(VideoToolboxHwError::FramesAllocation);
            }

            let ctx = (*frames_ctx).data as *mut AVHWFramesContext;
            (*ctx).format = AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX;
            (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_NV12;
            (*ctx).width = width as i32;
            (*ctx).height = height as i32;

            let init_result = av_hwframe_ctx_init(frames_ctx);
            if init_result < 0 {
                let mut frames_ctx = frames_ctx;
                av_buffer_unref(&mut frames_ctx);
                let mut device_ctx = device_ctx;
                av_buffer_unref(&mut device_ctx);
                return Err(VideoToolboxHwError::FramesInit(init_result));
            }

            Ok(Self {
                device_ctx,
                frames_ctx,
                width,
                height,
            })
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Attaches the frames context to an encoder that will be opened with
    /// `AV_PIX_FMT_VIDEOTOOLBOX`. Must run before `avcodec_open2`.
    ///
    /// # Safety
    /// `encoder_ctx` must be a valid, not-yet-opened `AVCodecContext`.
    pub(crate) unsafe fn attach_to_encoder(&self, encoder_ctx: *mut AVCodecContext) {
        unsafe {
            (*encoder_ctx).hw_frames_ctx = av_buffer_ref(self.frames_ctx);
        }
    }

    /// Wraps a retained CVPixelBuffer as an `AV_PIX_FMT_VIDEOTOOLBOX` frame.
    /// The buffer is CFRetained for the frame's lifetime and released when the
    /// frame's backing `AVBufferRef` drops.
    ///
    /// # Safety
    /// `pixel_buffer` must be a valid `CVPixelBufferRef` whose dimensions
    /// match this context and whose pixel format is biplanar 4:2:0 (`420v` /
    /// `420f`, ffmpeg `NV12`).
    pub unsafe fn wrap_pixel_buffer(
        &self,
        pixel_buffer: *mut c_void,
    ) -> Result<ffmpeg::frame::Video, VideoToolboxHwError> {
        if pixel_buffer.is_null() {
            return Err(VideoToolboxHwError::FrameWrap);
        }
        let mut frame = ffmpeg::frame::Video::empty();
        unsafe {
            let ptr = frame.as_mut_ptr();
            let retained = CFRetain(pixel_buffer);
            let buf = av_buffer_create(
                retained as *mut u8,
                size_of::<*mut c_void>(),
                Some(release_pixel_buffer),
                null_mut(),
                0,
            );
            if buf.is_null() {
                CFRelease(retained);
                return Err(VideoToolboxHwError::FrameWrap);
            }
            (*ptr).buf[0] = buf;
            (*ptr).data[3] = retained as *mut u8;
            (*ptr).format = AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX as i32;
            (*ptr).width = self.width as i32;
            (*ptr).height = self.height as i32;
            (*ptr).hw_frames_ctx = av_buffer_ref(self.frames_ctx);
            if (*ptr).hw_frames_ctx.is_null() {
                return Err(VideoToolboxHwError::FrameWrap);
            }
        }
        Ok(frame)
    }
}

#[cfg(test)]
impl VideoToolboxHwFrames {
    pub(crate) fn upload(&self, software: &ffmpeg::frame::Video) -> ffmpeg::frame::Video {
        let mut frame = ffmpeg::frame::Video::empty();
        unsafe {
            assert!(
                ffmpeg::sys::av_hwframe_get_buffer(self.frames_ctx, frame.as_mut_ptr(), 0) >= 0
            );
            assert!(
                ffmpeg::sys::av_hwframe_transfer_data(frame.as_mut_ptr(), software.as_ptr(), 0)
                    >= 0
            );
        }
        frame
    }
}

impl Drop for VideoToolboxHwFrames {
    fn drop(&mut self) {
        unsafe {
            av_buffer_unref(&mut self.frames_ctx);
            av_buffer_unref(&mut self.device_ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hw_frames_context_initializes() {
        ffmpeg::init().ok();
        let frames = VideoToolboxHwFrames::new(1920, 1080).expect("hw frames context");
        assert_eq!(frames.width(), 1920);
        assert_eq!(frames.height(), 1080);
    }
}
