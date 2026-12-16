use cap_camera::CapturedFrame;
use cap_camera_avfoundation::ImageBufExt;
use cidre::*;
use ffmpeg::{format::Pixel, software::scaling};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, Ordering},
};

use crate::CapturedFrameExt;

type CachedScaler = (Pixel, u32, u32, scaling::Context);

#[derive(thiserror::Error, Debug)]
pub enum AsFFmpegError {
    #[error("Unsupported media subtype '{0}'")]
    UnsupportedSubType(String),
    #[error("Insufficient plane count for format '{format}': expected {expected}, found {found}")]
    InsufficientPlaneCount {
        format: String,
        expected: usize,
        found: usize,
    },
    #[error("Swscale fallback failed for format '{format}': {reason}")]
    SwscaleFallbackFailed { format: String, reason: String },
    #[error("{0}")]
    Native(#[from] cidre::os::Error),
    #[error("No image buffer available")]
    NoImageBuffer,
    #[error("Null base address on plane {plane}")]
    NullBaseAddress { plane: usize },
}

fn copy_plane(
    src: &[u8],
    src_stride: usize,
    dest: &mut [u8],
    dest_stride: usize,
    row_width: usize,
    height: usize,
) {
    if height == 0 || row_width == 0 || src_stride == 0 || dest_stride == 0 {
        return;
    }
    if src_stride == dest_stride && src_stride == row_width {
        let bytes = height
            .saturating_mul(row_width)
            .min(src.len())
            .min(dest.len());
        dest[..bytes].copy_from_slice(&src[..bytes]);
        return;
    }
    let copy_width = row_width.min(src_stride).min(dest_stride);
    for (src_row, dest_row) in src
        .chunks(src_stride)
        .zip(dest.chunks_mut(dest_stride))
        .take(height)
    {
        let len = copy_width.min(src_row.len()).min(dest_row.len());
        dest_row[..len].copy_from_slice(&src_row[..len]);
    }
}

fn copy_single_plane_frame(
    bytes_lock: &cap_camera_avfoundation::BaseAddrLockGuard<'_>,
    pixel: Pixel,
    width: usize,
    height: usize,
    bytes_per_pixel: usize,
) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
    let mut ff_frame = ffmpeg::frame::Video::new(pixel, width as u32, height as u32);
    let (src_bytes, src_stride) = bytes_lock
        .plane_data_with_stride(0)
        .ok_or(AsFFmpegError::NullBaseAddress { plane: 0 })?;
    let dest_stride = ff_frame.stride(0);
    copy_plane(
        src_bytes,
        src_stride,
        ff_frame.data_mut(0),
        dest_stride,
        width * bytes_per_pixel,
        height,
    );
    Ok(ff_frame)
}

struct FourccInfo {
    pixel: Pixel,
    bytes_per_pixel: usize,
}

fn fourcc_to_pixel_format(fourcc: &str) -> Option<FourccInfo> {
    match fourcc {
        "ABGR" => Some(FourccInfo {
            pixel: Pixel::ABGR,
            bytes_per_pixel: 4,
        }),
        "b64a" => Some(FourccInfo {
            pixel: Pixel::RGBA64BE,
            bytes_per_pixel: 8,
        }),
        "b48r" => Some(FourccInfo {
            pixel: Pixel::RGB48BE,
            bytes_per_pixel: 6,
        }),
        "L016" => Some(FourccInfo {
            pixel: Pixel::GRAY16LE,
            bytes_per_pixel: 2,
        }),
        _ => None,
    }
}

static FALLBACK_WARNING_LOGGED: AtomicBool = AtomicBool::new(false);

impl CapturedFrameExt for CapturedFrame {
    fn as_ffmpeg(&self) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
        sample_buf_as_ffmpeg(self.native().sample_buf())
    }

    fn as_ffmpeg_covering(
        &self,
        _max_width: u32,
        _max_height: u32,
    ) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
        self.as_ffmpeg()
    }
}

// Standalone so consumers holding a bare retained CMSampleBuffer (e.g. the
// native camera preview's CPU fallback) can reuse the same conversion.
pub fn sample_buf_as_ffmpeg(
    sample_buf: &cm::SampleBuf,
) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
    {
        let mut image_buf = sample_buf
            .image_buf()
            .map(|b| b.retained())
            .ok_or(AsFFmpegError::NoImageBuffer)?;

        let width = image_buf.width();
        let height = image_buf.height();
        let plane_count = image_buf.plane_count();
        let plane1_height = image_buf.plane_height(1);
        let plane_info: [(usize, usize); 3] = [
            (image_buf.plane_height(0), image_buf.plane_width(0)),
            (image_buf.plane_height(1), image_buf.plane_width(1)),
            (image_buf.plane_height(2), image_buf.plane_width(2)),
        ];

        let format_desc = sample_buf
            .format_desc()
            .ok_or(AsFFmpegError::NoImageBuffer)?;

        let bytes_lock = ImageBufExt::base_addr_lock(
            image_buf.as_mut(),
            cv::pixel_buffer::LockFlags::READ_ONLY,
        )?;

        let res = match cidre::four_cc_to_str(&mut format_desc.media_sub_type().to_be_bytes()) {
            "2vuy" => copy_single_plane_frame(
                &bytes_lock,
                ffmpeg::format::Pixel::UYVY422,
                width,
                height,
                2,
            )?,
            format @ ("420v" | "420f") => {
                let mut ff_frame = ffmpeg::frame::Video::new(
                    ffmpeg::format::Pixel::NV12,
                    width as u32,
                    height as u32,
                );
                ff_frame.set_color_range(if format == "420f" {
                    ffmpeg::color::Range::JPEG
                } else {
                    ffmpeg::color::Range::MPEG
                });

                let (y_src, y_stride) = bytes_lock
                    .plane_data_with_stride(0)
                    .ok_or(AsFFmpegError::NullBaseAddress { plane: 0 })?;
                let y_dest_stride = ff_frame.stride(0);
                copy_plane(
                    y_src,
                    y_stride,
                    ff_frame.data_mut(0),
                    y_dest_stride,
                    width,
                    height,
                );

                let (uv_src, uv_stride) = bytes_lock
                    .plane_data_with_stride(1)
                    .ok_or(AsFFmpegError::NullBaseAddress { plane: 1 })?;
                let uv_dest_stride = ff_frame.stride(1);
                let uv_height = if plane1_height > 0 {
                    plane1_height.min(height.div_ceil(2))
                } else {
                    height.div_ceil(2)
                };
                let uv_row_width = width.div_ceil(2) * 2;
                copy_plane(
                    uv_src,
                    uv_stride,
                    ff_frame.data_mut(1),
                    uv_dest_stride,
                    uv_row_width,
                    uv_height,
                );

                ff_frame
            }
            "yuvs" => copy_single_plane_frame(
                &bytes_lock,
                ffmpeg::format::Pixel::YUYV422,
                width,
                height,
                2,
            )?,
            "BGRA" => {
                copy_single_plane_frame(&bytes_lock, ffmpeg::format::Pixel::BGRA, width, height, 4)?
            }
            "ARGB" => {
                copy_single_plane_frame(&bytes_lock, ffmpeg::format::Pixel::ARGB, width, height, 4)?
            }
            "RGBA" => {
                copy_single_plane_frame(&bytes_lock, ffmpeg::format::Pixel::RGBA, width, height, 4)?
            }
            "24BG" => copy_single_plane_frame(
                &bytes_lock,
                ffmpeg::format::Pixel::BGR24,
                width,
                height,
                3,
            )?,
            "24RG" => copy_single_plane_frame(
                &bytes_lock,
                ffmpeg::format::Pixel::RGB24,
                width,
                height,
                3,
            )?,
            "y420" => {
                if plane_count < 3 {
                    return Err(AsFFmpegError::InsufficientPlaneCount {
                        format: "y420".to_string(),
                        expected: 3,
                        found: plane_count,
                    });
                }

                let mut ff_frame = ffmpeg::frame::Video::new(
                    ffmpeg::format::Pixel::YUV420P,
                    width as u32,
                    height as u32,
                );

                for (plane, &(plane_height, row_width)) in plane_info.iter().enumerate() {
                    let (src_bytes, src_stride) = bytes_lock
                        .plane_data_with_stride(plane)
                        .ok_or(AsFFmpegError::NullBaseAddress { plane })?;
                    let dest_stride = ff_frame.stride(plane);
                    copy_plane(
                        src_bytes,
                        src_stride,
                        ff_frame.data_mut(plane),
                        dest_stride,
                        row_width,
                        plane_height,
                    );
                }

                ff_frame
            }
            "L008" | "GRAY" => copy_single_plane_frame(
                &bytes_lock,
                ffmpeg::format::Pixel::GRAY8,
                width,
                height,
                1,
            )?,
            format => {
                if let Some(info) = fourcc_to_pixel_format(format) {
                    if !FALLBACK_WARNING_LOGGED.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            "Using swscale fallback for camera format '{}' - this may impact performance",
                            format
                        );
                    }

                    let src_frame = copy_single_plane_frame(
                        &bytes_lock,
                        info.pixel,
                        width,
                        height,
                        info.bytes_per_pixel,
                    )?;

                    thread_local! {
                        static FALLBACK_SCALER: RefCell<Option<CachedScaler>> = const { RefCell::new(None) };
                    }

                    FALLBACK_SCALER.with(|cell| {
                        let mut cached = cell.borrow_mut();

                        let w = width as u32;
                        let h = height as u32;

                        let needs_reinit = cached
                            .as_ref()
                            .is_none_or(|(p, cw, ch, _)| *p != info.pixel || *cw != w || *ch != h);

                        if needs_reinit {
                            let scaler = scaling::Context::get(
                                info.pixel,
                                w,
                                h,
                                Pixel::RGBA,
                                w,
                                h,
                                scaling::flag::Flags::FAST_BILINEAR,
                            )
                            .map_err(|e| {
                                AsFFmpegError::SwscaleFallbackFailed {
                                    format: format.to_string(),
                                    reason: format!("Failed to create scaler: {e}"),
                                }
                            })?;

                            *cached = Some((info.pixel, w, h, scaler));
                        }

                        let (_, _, _, scaler) = cached.as_mut().unwrap();

                        let mut output = ffmpeg::frame::Video::new(Pixel::RGBA, w, h);
                        scaler.run(&src_frame, &mut output).map_err(|e| {
                            AsFFmpegError::SwscaleFallbackFailed {
                                format: format.to_string(),
                                reason: format!("Conversion failed: {e}"),
                            }
                        })?;

                        Ok::<_, AsFFmpegError>(output)
                    })?
                } else {
                    return Err(AsFFmpegError::UnsupportedSubType(format.to_string()));
                }
            }
        };

        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferGetBaseAddress(pixel_buffer: &cv::PixelBuf) -> *const u8;
        fn CVPixelBufferGetBytesPerRow(pixel_buffer: &cv::PixelBuf) -> usize;
    }

    #[test]
    fn converts_non_planar_camera_pixel_buffers() {
        for (cv_fmt, ff_fmt, bpp) in [
            (cv::PixelFormat::_2VUY, Pixel::UYVY422, 2usize),
            (
                cv::PixelFormat(u32::from_be_bytes(*b"yuvs")),
                Pixel::YUYV422,
                2usize,
            ),
            (cv::PixelFormat::_32_BGRA, Pixel::BGRA, 4usize),
        ] {
            let (width, height) = (16usize, 8usize);
            let mut pixel_buf = cv::PixelBuf::new(width, height, cv_fmt, None)
                .unwrap_or_else(|e| panic!("CVPixelBufferCreate failed for {cv_fmt:?}: {e:?}"));
            assert_eq!(pixel_buf.plane_count(), 0);
            unsafe {
                pixel_buf
                    .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                    .result()
                    .unwrap();
                let base = CVPixelBufferGetBaseAddress(pixel_buf.as_ref()).cast_mut();
                let stride = CVPixelBufferGetBytesPerRow(pixel_buf.as_ref());
                for y in 0..height {
                    for x in 0..width * bpp {
                        *base.add(y * stride + x) = ((y * 41 + x * 11 + 5) & 0xff) as u8;
                    }
                }
                pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
            }

            let format_desc = cm::VideoFormatDesc::with_image_buf(pixel_buf.as_ref()).unwrap();
            let timing = cm::SampleTimingInfo {
                duration: cm::Time::new(1, 30),
                pts: cm::Time::zero(),
                dts: cm::Time::invalid(),
            };
            let sample_buf = cm::SampleBuf::with_image_buf(
                pixel_buf.as_ref(),
                true,
                None,
                std::ptr::null(),
                format_desc.as_ref(),
                &timing,
            )
            .unwrap();

            let frame = sample_buf_as_ffmpeg(sample_buf.as_ref()).unwrap();
            assert_eq!(frame.format(), ff_fmt);
            assert_eq!(
                (frame.width(), frame.height()),
                (width as u32, height as u32)
            );
            let dst_stride = frame.stride(0);
            let dst = frame.data(0);
            for y in 0..height {
                for x in 0..width * bpp {
                    assert_eq!(
                        dst[y * dst_stride + x],
                        ((y * 41 + x * 11 + 5) & 0xff) as u8,
                        "fmt={cv_fmt:?} y={y} x={x}"
                    );
                }
            }
        }
    }

    #[test]
    fn converts_odd_dimension_nv12_camera_pixel_buffers() {
        for (cv_fmt, expected_range) in [
            (cv::PixelFormat::_420V, ffmpeg::color::Range::MPEG),
            (cv::PixelFormat::_420F, ffmpeg::color::Range::JPEG),
        ] {
            let (width, height) = (19usize, 11usize);
            let mut pixel_buf = cv::PixelBuf::new(width, height, cv_fmt, None).unwrap();
            let uv_height = pixel_buf.plane_height(1);
            let uv_row_width = width.div_ceil(2) * 2;
            assert_eq!(uv_height, height.div_ceil(2));
            unsafe {
                pixel_buf
                    .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                    .result()
                    .unwrap();
                let y_base = pixel_buf.plane_base_address(0).cast_mut();
                let y_stride = pixel_buf.plane_bytes_per_row(0);
                for y in 0..height {
                    for x in 0..width {
                        *y_base.add(y * y_stride + x) = ((y * 19 + x + 3) & 0xff) as u8;
                    }
                }
                let uv_base = pixel_buf.plane_base_address(1).cast_mut();
                let uv_stride = pixel_buf.plane_bytes_per_row(1);
                for y in 0..uv_height {
                    for x in 0..uv_row_width {
                        *uv_base.add(y * uv_stride + x) = ((y * 23 + x + 7) & 0xff) as u8;
                    }
                }
                pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
            }

            let format_desc = cm::VideoFormatDesc::with_image_buf(pixel_buf.as_ref()).unwrap();
            let timing = cm::SampleTimingInfo {
                duration: cm::Time::new(1, 30),
                pts: cm::Time::zero(),
                dts: cm::Time::invalid(),
            };
            let sample_buf = cm::SampleBuf::with_image_buf(
                pixel_buf.as_ref(),
                true,
                None,
                std::ptr::null(),
                format_desc.as_ref(),
                &timing,
            )
            .unwrap();

            let frame = sample_buf_as_ffmpeg(sample_buf.as_ref()).unwrap();
            assert_eq!(frame.format(), Pixel::NV12);
            assert_eq!(frame.color_range(), expected_range);
            let y_dst = frame.data(0);
            let y_stride = frame.stride(0);
            for y in 0..height {
                for x in 0..width {
                    assert_eq!(
                        y_dst[y * y_stride + x],
                        ((y * 19 + x + 3) & 0xff) as u8,
                        "fmt={cv_fmt:?} y={y} x={x}"
                    );
                }
            }
            let uv_dst = frame.data(1);
            let uv_stride = frame.stride(1);
            for y in 0..uv_height {
                for x in 0..uv_row_width {
                    assert_eq!(
                        uv_dst[y * uv_stride + x],
                        ((y * 23 + x + 7) & 0xff) as u8,
                        "fmt={cv_fmt:?} uv y={y} x={x}"
                    );
                }
            }
        }
    }
}
