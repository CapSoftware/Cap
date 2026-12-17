use ffmpeg::{format, frame};

pub mod colour;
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

fn is_420(format: ffmpeg::format::Pixel) -> bool {
    format
        .descriptor()
        .map(|desc| desc.log2_chroma_w() == 1 && desc.log2_chroma_h() == 1)
        .unwrap_or(false)
}

fn positive_linesize(frame: &frame::Video, plane: usize) -> Option<usize> {
    if plane >= frame.planes() {
        return None;
    }
    let raw = unsafe { (*frame.as_ptr()).linesize[plane] };
    if raw <= 0 { None } else { Some(raw as usize) }
}

fn covers(stride: usize, row_bytes: usize, height: usize, len: usize) -> bool {
    if row_bytes == 0 || height == 0 {
        return true;
    }
    if stride < row_bytes {
        return false;
    }
    stride
        .checked_mul(height - 1)
        .and_then(|last| last.checked_add(row_bytes))
        .is_some_and(|need| need <= len)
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

/// Hands an encoder the frame it takes: a GPU surface for encoders that only
/// encode those (VA-API), the software frame itself for every other.
#[derive(Default)]
pub(crate) struct HwUpload {
    #[cfg(target_os = "linux")]
    pub(crate) vaapi: Option<vaapi::VaapiFrames>,
}

impl HwUpload {
    pub(crate) fn frame<'a>(
        &'a mut self,
        frame: &'a frame::Video,
    ) -> Result<&'a frame::Video, ffmpeg::Error> {
        #[cfg(target_os = "linux")]
        if let Some(vaapi) = &mut self.vaapi {
            return vaapi.upload(frame);
        }
        Ok(frame)
    }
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
