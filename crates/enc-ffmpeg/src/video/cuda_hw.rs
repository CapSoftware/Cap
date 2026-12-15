use std::ptr::{null, null_mut};

use ffmpeg::frame;
use ffmpeg::sys::{
    AVBufferRef, AVCodecContext, AVColorPrimaries, AVColorRange, AVColorSpace,
    AVColorTransferCharacteristic, AVHWDeviceType, AVHWFramesContext, AVPixelFormat, av_buffer_ref,
    av_buffer_unref, av_dict_free, av_dict_set, av_hwdevice_ctx_create, av_hwframe_ctx_alloc,
    av_hwframe_ctx_init, av_hwframe_get_buffer, av_hwframe_transfer_data,
};

#[derive(thiserror::Error, Debug)]
pub enum CudaHwError {
    #[error("Failed to create CUDA hardware device context: {0}")]
    DeviceCreation(i32),
    #[error("Failed to allocate CUDA hardware frames context")]
    FramesAllocation,
    #[error("Failed to initialize CUDA hardware frames context: {0}")]
    FramesInit(i32),
    #[error("Failed to allocate CUDA surface: {0}")]
    SurfaceAllocation(i32),
    #[error("Failed to upload frame to CUDA surface: {0}")]
    SurfaceUpload(i32),
}

pub struct CudaHwFrames {
    device_ctx: *mut AVBufferRef,
    frames_ctx: *mut AVBufferRef,
}

unsafe impl Send for CudaHwFrames {}
unsafe impl Sync for CudaHwFrames {}

impl CudaHwFrames {
    pub fn new(width: u32, height: u32) -> Result<Self, CudaHwError> {
        unsafe {
            let mut device_ctx: *mut AVBufferRef = null_mut();
            let mut options = null_mut();
            av_dict_set(&mut options, c"primary_ctx".as_ptr(), c"1".as_ptr(), 0);
            let created = av_hwdevice_ctx_create(
                &mut device_ctx,
                AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
                null(),
                options,
                0,
            );
            av_dict_free(&mut options);
            if created < 0 {
                return Err(CudaHwError::DeviceCreation(created));
            }

            let frames_ctx = av_hwframe_ctx_alloc(device_ctx);
            if frames_ctx.is_null() {
                let mut device_ctx = device_ctx;
                av_buffer_unref(&mut device_ctx);
                return Err(CudaHwError::FramesAllocation);
            }

            let ctx = (*frames_ctx).data as *mut AVHWFramesContext;
            (*ctx).format = AVPixelFormat::AV_PIX_FMT_CUDA;
            (*ctx).sw_format = AVPixelFormat::AV_PIX_FMT_NV12;
            (*ctx).width = width as i32;
            (*ctx).height = height as i32;
            (*ctx).initial_pool_size = 8;

            let init_result = av_hwframe_ctx_init(frames_ctx);
            if init_result < 0 {
                let mut frames_ctx = frames_ctx;
                av_buffer_unref(&mut frames_ctx);
                let mut device_ctx = device_ctx;
                av_buffer_unref(&mut device_ctx);
                return Err(CudaHwError::FramesInit(init_result));
            }

            Ok(Self {
                device_ctx,
                frames_ctx,
            })
        }
    }

    pub(crate) unsafe fn attach_to_encoder(&self, encoder_ctx: *mut AVCodecContext) {
        unsafe {
            (*encoder_ctx).hw_frames_ctx = av_buffer_ref(self.frames_ctx);
        }
    }

    pub fn allocate_surface(&self) -> Result<frame::Video, CudaHwError> {
        let mut surface = frame::Video::empty();
        unsafe {
            let result = av_hwframe_get_buffer(self.frames_ctx, surface.as_mut_ptr(), 0);
            if result < 0 {
                return Err(CudaHwError::SurfaceAllocation(result));
            }
            let raw = surface.as_mut_ptr();
            (*raw).color_range = AVColorRange::AVCOL_RANGE_MPEG;
            (*raw).colorspace = AVColorSpace::AVCOL_SPC_BT709;
            (*raw).color_primaries = AVColorPrimaries::AVCOL_PRI_BT709;
            (*raw).color_trc = AVColorTransferCharacteristic::AVCOL_TRC_BT709;
        }
        Ok(surface)
    }

    pub fn upload_frame(&self, src: &frame::Video) -> Result<frame::Video, CudaHwError> {
        let mut surface = self.allocate_surface()?;
        unsafe {
            let result = av_hwframe_transfer_data(surface.as_mut_ptr(), src.as_ptr(), 0);
            if result < 0 {
                return Err(CudaHwError::SurfaceUpload(result));
            }
        }
        surface.set_pts(src.pts());
        Ok(surface)
    }
}

impl Drop for CudaHwFrames {
    fn drop(&mut self) {
        unsafe {
            av_buffer_unref(&mut self.frames_ctx);
            av_buffer_unref(&mut self.device_ctx);
        }
    }
}
