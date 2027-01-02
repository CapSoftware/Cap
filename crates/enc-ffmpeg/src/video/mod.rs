use ffmpeg::{format::Pixel, frame};

pub mod colour;
#[cfg(target_os = "windows")]
pub mod d3d11_hw;
pub mod h264;
pub mod h264_packet;
pub mod hardware_crash;
pub mod hevc;
pub mod isolated_self_test;
mod packed_yuv;
pub mod prores;
#[cfg(windows)]
pub mod retired_encoder;
mod rgb_to_yuv;
pub mod standin;
#[cfg(target_os = "linux")]
pub mod vaapi;
#[cfg(target_os = "linux")]
pub use vaapi::decode_render_nodes as vaapi_decode_render_nodes;
#[cfg(target_os = "linux")]
pub use vaapi::render_nodes as vaapi_render_nodes;
#[cfg(target_os = "macos")]
pub mod videotoolbox_hw;

/// Hands an encoder the frame it takes: a GPU surface for encoders opened on
/// those (VA-API, D3D11), the software frame itself for every other.
#[derive(Default)]
pub(crate) struct HwUpload {
    #[cfg(target_os = "linux")]
    pub(crate) vaapi: Option<vaapi::VaapiFrames>,
    #[cfg(target_os = "windows")]
    d3d11: Option<d3d11_hw::D3D11HwFrames>,
    #[cfg(target_os = "windows")]
    uploaded: Option<frame::Video>,
}

impl HwUpload {
    #[cfg(target_os = "windows")]
    pub(crate) fn on_d3d11(frames: d3d11_hw::D3D11HwFrames) -> Self {
        Self {
            d3d11: Some(frames),
            uploaded: None,
        }
    }

    /// Another upload to the same caller-owned surfaces, if these are.
    pub(crate) fn share(&self) -> Self {
        #[cfg(target_os = "windows")]
        if let Some(frames) = &self.d3d11 {
            return Self::on_d3d11(frames.clone());
        }
        Self::default()
    }

    pub(crate) fn frame<'a>(
        &'a mut self,
        frame: &'a frame::Video,
    ) -> Result<&'a frame::Video, ffmpeg::Error> {
        #[cfg(target_os = "linux")]
        if let Some(vaapi) = &mut self.vaapi {
            return vaapi.upload(frame);
        }
        #[cfg(target_os = "windows")]
        if let Some(d3d11) = &self.d3d11
            && frame.format() != Pixel::D3D11
        {
            return Ok(self.uploaded.insert(d3d11.upload(frame)?));
        }
        Ok(frame)
    }

    /// The format of the surfaces the encoder is opened on, if it is.
    pub(crate) fn surface_format(&self) -> Option<Pixel> {
        #[cfg(target_os = "linux")]
        if self.vaapi.is_some() {
            return Some(Pixel::VAAPI);
        }
        #[cfg(target_os = "windows")]
        if self.d3d11.is_some() {
            return Some(Pixel::D3D11);
        }
        None
    }

    /// The GPU the caller's surfaces are on, if these are the caller's.
    pub(crate) fn adapter(&self) -> Option<(i32, u32)> {
        #[cfg(target_os = "windows")]
        if let Some(d3d11) = &self.d3d11 {
            return Some(d3d11.adapter());
        }
        None
    }

    /// # Safety
    /// `encoder` must be an unopened codec context.
    pub(crate) unsafe fn attach(&self, encoder: *mut ffmpeg::ffi::AVCodecContext) {
        #[cfg(target_os = "linux")]
        if let Some(vaapi) = &self.vaapi {
            unsafe { vaapi.attach(encoder) };
        }
        #[cfg(target_os = "windows")]
        if let Some(d3d11) = &self.d3d11 {
            unsafe { d3d11.attach(encoder) };
        }
        #[cfg(target_os = "macos")]
        let _ = encoder;
    }
}

/// Copies a GPU frame into system memory.
#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn download_hw_frame(frame: &frame::Video) -> Result<frame::Video, ffmpeg::Error> {
    let mut software = frame::Video::empty();
    let result =
        unsafe { ffmpeg::ffi::av_hwframe_transfer_data(software.as_mut_ptr(), frame.as_ptr(), 0) };
    if result < 0 {
        return Err(ffmpeg::Error::from(result));
    }
    Ok(software)
}

pub(crate) fn convert_or_scale(
    src: &frame::Video,
    dst: &mut frame::Video,
    scaler: &mut ffmpeg::software::scaling::Context,
) -> Result<(), ffmpeg::Error> {
    if packed_yuv::try_convert(src, dst) || rgb_to_yuv::try_convert(src, dst) {
        Ok(())
    } else {
        scaler.run(src, dst)
    }
}
