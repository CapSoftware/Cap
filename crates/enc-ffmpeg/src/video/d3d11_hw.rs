//! A pool of NV12 textures on the caller's D3D11 device that `h264_nvenc`
//! encodes directly, without a copy through system memory.
//!
//! FFmpeg owns the textures: it creates one when none is free, reuses it once
//! the encoder and every frame have let go of it, and frees them all after the
//! last frame.

use std::{ffi::c_void, sync::Arc};

use ffmpeg::{ffi, frame};
use windows::{
    Win32::{
        Foundation::LUID,
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, ID3D11Device,
                ID3D11Multithread, ID3D11Texture2D,
            },
            Dxgi::IDXGIDevice,
        },
    },
    core::Interface,
};

/// The leading field of FFmpeg's `AVD3D11VADeviceContext`.
#[repr(C)]
struct DeviceContext {
    device: *mut c_void,
}

/// The leading fields of FFmpeg's `AVD3D11VAFramesContext`.
#[repr(C)]
struct FramesContext {
    texture: *mut c_void,
    bind_flags: u32,
}

struct BufferRef(*mut ffi::AVBufferRef);

// SAFETY: FFmpeg counts references and locks its pool, and `D3D11HwFrames::new`
// turns on the device's own multithread protection.
unsafe impl Send for BufferRef {}
unsafe impl Sync for BufferRef {}

impl Drop for BufferRef {
    fn drop(&mut self) {
        unsafe { ffi::av_buffer_unref(&mut self.0) };
    }
}

#[derive(Clone)]
pub struct D3D11HwFrames {
    frames: Arc<BufferRef>,
    width: u32,
    height: u32,
    adapter: LUID,
}

impl D3D11HwFrames {
    pub fn new(device: &ID3D11Device, width: u32, height: u32) -> Result<Self, ffmpeg::Error> {
        let multithread: ID3D11Multithread = device.cast().map_err(|_| ffmpeg::Error::External)?;
        let adapter = device
            .cast::<IDXGIDevice>()
            .and_then(|device| unsafe { device.GetAdapter()?.GetDesc() })
            .map_err(|_| ffmpeg::Error::External)?
            .AdapterLuid;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);

            let context = BufferRef(ffi::av_hwdevice_ctx_alloc(
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            ));
            if context.0.is_null() {
                return Err(ffmpeg::Error::Unknown);
            }
            let hwctx = (*(*context.0).data.cast::<ffi::AVHWDeviceContext>()).hwctx;
            // FFmpeg releases this reference with the context.
            (*hwctx.cast::<DeviceContext>()).device = device.clone().into_raw();
            check(ffi::av_hwdevice_ctx_init(context.0))?;

            let frames = BufferRef(ffi::av_hwframe_ctx_alloc(context.0));
            if frames.0.is_null() {
                return Err(ffmpeg::Error::Unknown);
            }
            let pool = (*frames.0).data.cast::<ffi::AVHWFramesContext>();
            (*pool).format = ffi::AVPixelFormat::AV_PIX_FMT_D3D11;
            (*pool).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*pool).width = width as i32;
            (*pool).height = height as i32;
            (*(*pool).hwctx.cast::<FramesContext>()).bind_flags =
                (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
            check(ffi::av_hwframe_ctx_init(frames.0))?;

            Ok(Self {
                frames: Arc::new(frames),
                width,
                height,
                adapter,
            })
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Identifies the GPU the textures are on until Windows restarts.
    pub(crate) fn adapter(&self) -> (i32, u32) {
        (self.adapter.HighPart, self.adapter.LowPart)
    }

    /// A frame on a free texture, whose contents are whatever it last held.
    pub fn frame(&self) -> Result<frame::Video, ffmpeg::Error> {
        let mut frame = frame::Video::empty();
        check(unsafe { ffi::av_hwframe_get_buffer(self.frames.0, frame.as_mut_ptr(), 0) })?;
        Ok(frame)
    }

    /// The texture behind a frame from [`Self::frame`].
    pub fn texture(frame: &frame::Video) -> Option<&ID3D11Texture2D> {
        if frame.format() != ffmpeg::format::Pixel::D3D11 {
            return None;
        }
        unsafe {
            ID3D11Texture2D::from_raw_borrowed(&*(&raw const (*frame.as_ptr()).data[0]).cast())
        }
    }

    pub(crate) fn upload(&self, source: &frame::Video) -> Result<frame::Video, ffmpeg::Error> {
        let mut frame = self.frame()?;
        unsafe {
            check(ffi::av_hwframe_transfer_data(
                frame.as_mut_ptr(),
                source.as_ptr(),
                0,
            ))?;
            check(ffi::av_frame_copy_props(
                frame.as_mut_ptr(),
                source.as_ptr(),
            ))?;
        }
        Ok(frame)
    }

    /// # Safety
    /// `encoder` must be an unopened codec context.
    pub(crate) unsafe fn attach(&self, encoder: *mut ffi::AVCodecContext) {
        unsafe { (*encoder).hw_frames_ctx = ffi::av_buffer_ref(self.frames.0) };
    }
}

fn check(status: i32) -> Result<(), ffmpeg::Error> {
    if status < 0 {
        return Err(ffmpeg::Error::from(status));
    }
    Ok(())
}
