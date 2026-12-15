use crate::ConversionConfig;
use ffmpeg::format::Pixel;
use ffmpeg::frame;

mod packed_yuv;
mod rgb_to_yuv;
mod yuv_planar;

pub fn try_convert(src: &frame::Video, dst: &mut frame::Video) -> bool {
    packed_yuv::try_convert(src, dst)
        || rgb_to_yuv::try_convert(src, dst)
        || yuv_planar::try_convert(src, dst)
}

#[cfg(test)]
pub(crate) fn convert_or_scale(
    src: &frame::Video,
    dst: &mut frame::Video,
    scaler: &mut ffmpeg::software::scaling::Context,
) -> Result<(), ffmpeg::Error> {
    if try_convert(src, dst) {
        Ok(())
    } else {
        scaler.run(src, dst)
    }
}

pub fn supports(config: &ConversionConfig) -> bool {
    let same =
        config.input_width == config.output_width && config.input_height == config.output_height;
    let exact_2x = config.output_width > 0
        && config.output_height > 0
        && config.input_width == config.output_width.saturating_mul(2)
        && config.input_height == config.output_height.saturating_mul(2);

    let even_out = config.output_width.is_multiple_of(2) && config.output_height.is_multiple_of(2);
    if !even_out {
        return false;
    }

    let yuv_planar_pair = same
        && matches!(
            (config.input_format, config.output_format),
            (Pixel::YUV420P, Pixel::NV12) | (Pixel::NV12, Pixel::YUV420P)
        );
    if yuv_planar_pair {
        return true;
    }

    #[cfg(target_arch = "x86_64")]
    {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return false;
        }
        let packed_ok = same
            && matches!(config.input_format, Pixel::UYVY422 | Pixel::YUYV422)
            && matches!(config.output_format, Pixel::YUV420P | Pixel::NV12);
        let rgb_ok = (same || exact_2x)
            && matches!(
                config.input_format,
                Pixel::BGRA | Pixel::BGRZ | Pixel::RGBA | Pixel::RGBZ
            )
            && matches!(config.output_format, Pixel::YUV420P | Pixel::NV12);
        packed_ok || rgb_ok
    }

    #[cfg(not(target_arch = "x86_64"))]
    {
        let _ = exact_2x;
        false
    }
}

pub(crate) fn use_bt709_for_rgb_input(
    converter: &mut ffmpeg::software::scaling::Context,
    input: Pixel,
    output: Pixel,
) -> Result<(), ffmpeg::Error> {
    let is_rgb = |format: Pixel| {
        format.descriptor().is_some_and(|descriptor| unsafe {
            (*descriptor.as_ptr()).flags & ffmpeg::ffi::AV_PIX_FMT_FLAG_RGB as u64 != 0
        })
    };
    if !is_rgb(input) || is_rgb(output) {
        return Ok(());
    }
    let result = unsafe {
        let coefficients = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
        ffmpeg::ffi::sws_setColorspaceDetails(
            converter.as_mut_ptr(),
            coefficients,
            1,
            coefficients,
            0,
            0,
            1 << 16,
            1 << 16,
        )
    };
    if result < 0 {
        return Err(ffmpeg::Error::from(result));
    }
    Ok(())
}
