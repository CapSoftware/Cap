use cidre::{
    cv::{self, pixel_buffer::LockFlags},
    os,
};

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferGetBaseAddress(pixel_buffer: &cv::ImageBuf) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: &cv::ImageBuf) -> usize;
}

#[derive(Debug)]
pub enum AsFFmpegError {
    UnsupportedFormat(cv::PixelFormat),
    BaseAddrLock(os::Error),
    NoImageBuffer,
    NullBaseAddress,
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

fn image_buf_to_ffmpeg(
    image_buf: &mut cv::ImageBuf,
) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
    let width = image_buf.width();
    let height = image_buf.height();
    let pixel_format = image_buf.pixel_format();
    let plane1_height = image_buf.plane_height(1);

    let bytes_lock = ImageBufExt::base_addr_lock(image_buf, cv::pixel_buffer::LockFlags::READ_ONLY)
        .map_err(AsFFmpegError::BaseAddrLock)?;

    Ok(match pixel_format {
        cv::PixelFormat::_420V | cv::PixelFormat::_420F => {
            let mut ff_frame =
                ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width as u32, height as u32);
            ff_frame.set_color_range(if pixel_format == cv::PixelFormat::_420F {
                ffmpeg::color::Range::JPEG
            } else {
                ffmpeg::color::Range::MPEG
            });

            let (y_src, y_stride) = bytes_lock
                .plane_data_with_stride(0)
                .ok_or(AsFFmpegError::NullBaseAddress)?;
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
                .ok_or(AsFFmpegError::NullBaseAddress)?;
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
        cv::PixelFormat::_32_BGRA => {
            let mut ff_frame =
                ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, width as u32, height as u32);

            let (src_bytes, src_stride) = bytes_lock
                .plane_data_with_stride(0)
                .ok_or(AsFFmpegError::NullBaseAddress)?;
            let dest_stride = ff_frame.stride(0);
            copy_plane(
                src_bytes,
                src_stride,
                ff_frame.data_mut(0),
                dest_stride,
                width * 4,
                height,
            );

            ff_frame
        }
        format => return Err(AsFFmpegError::UnsupportedFormat(format)),
    })
}

impl super::AsFFmpeg for scap_screencapturekit::VideoFrame {
    fn as_ffmpeg(&self) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
        let Some(image_buf_ref) = self.image_buf() else {
            return Err(AsFFmpegError::NoImageBuffer);
        };
        let mut image_buf = image_buf_ref.retained();
        image_buf_to_ffmpeg(image_buf.as_mut())
    }
}

pub trait ImageBufExt {
    fn base_addr_lock<'a>(
        &'a mut self,
        flags: LockFlags,
    ) -> cidre::os::Result<BaseAddrLockGuard<'a>>;
}

impl ImageBufExt for cv::ImageBuf {
    fn base_addr_lock<'a>(
        &'a mut self,
        flags: LockFlags,
    ) -> cidre::os::Result<BaseAddrLockGuard<'a>> {
        unsafe { self.lock_base_addr(flags) }.result()?;

        Ok(BaseAddrLockGuard(self, flags))
    }
}

pub struct BaseAddrLockGuard<'a>(&'a mut cv::ImageBuf, LockFlags);

impl<'a> BaseAddrLockGuard<'a> {
    pub fn plane_data(&self, index: usize) -> &[u8] {
        self.plane_data_with_stride(index)
            .map(|(data, _)| data)
            .unwrap_or(&[])
    }

    pub fn plane_data_with_stride(&self, index: usize) -> Option<(&[u8], usize)> {
        if self.0.plane_count() > 0 {
            let base_addr = self.0.plane_base_address(index);
            if base_addr.is_null() {
                return None;
            }
            let stride = self.0.plane_bytes_per_row(index);
            let len = stride.checked_mul(self.0.plane_height(index))?;
            Some((
                unsafe { std::slice::from_raw_parts(base_addr, len) },
                stride,
            ))
        } else if index == 0 {
            // Non-planar CoreVideo buffers (32BGRA) have plane_count == 0
            // and return NULL/0 from CVPixelBufferGet*OfPlane.
            let base_addr = unsafe { CVPixelBufferGetBaseAddress(self.0) };
            if base_addr.is_null() {
                return None;
            }
            let stride = unsafe { CVPixelBufferGetBytesPerRow(self.0) };
            let len = stride.checked_mul(self.0.height())?;
            Some((
                unsafe { std::slice::from_raw_parts(base_addr, len) },
                stride,
            ))
        } else {
            None
        }
    }
}

impl<'a> Drop for BaseAddrLockGuard<'a> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.unlock_lock_base_addr(self.1) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_non_planar_bgra_pixel_buffer() {
        let (width, height) = (16usize, 8usize);
        let mut buf = cv::PixelBuf::new(width, height, cv::PixelFormat::_32_BGRA, None).unwrap();
        assert_eq!(buf.plane_count(), 0);
        unsafe {
            buf.lock_base_addr(LockFlags::DEFAULT).result().unwrap();
            let base = CVPixelBufferGetBaseAddress(buf.as_ref()) as *mut u8;
            let stride = CVPixelBufferGetBytesPerRow(buf.as_ref());
            for y in 0..height {
                for x in 0..width * 4 {
                    *base.add(y * stride + x) = ((y * 29 + x * 7 + 3) & 0xff) as u8;
                }
            }
            buf.unlock_lock_base_addr(LockFlags::DEFAULT);
        }

        let frame = image_buf_to_ffmpeg(buf.as_mut()).unwrap();
        assert_eq!(frame.format(), ffmpeg::format::Pixel::BGRA);
        assert_eq!(
            (frame.width(), frame.height()),
            (width as u32, height as u32)
        );
        let dst_stride = frame.stride(0);
        let dst = frame.data(0);
        for y in 0..height {
            for x in 0..width * 4 {
                assert_eq!(dst[y * dst_stride + x], ((y * 29 + x * 7 + 3) & 0xff) as u8);
            }
        }
    }

    #[test]
    fn converts_nv12_full_and_video_range_pixel_buffers() {
        for (cv_fmt, expected_range) in [
            (cv::PixelFormat::_420V, ffmpeg::color::Range::MPEG),
            (cv::PixelFormat::_420F, ffmpeg::color::Range::JPEG),
        ] {
            for (width, height) in [(18usize, 10usize), (19usize, 11usize)] {
                let mut buf = cv::PixelBuf::new(width, height, cv_fmt, None).unwrap();
                let uv_height = buf.plane_height(1);
                let uv_row_width = width.div_ceil(2) * 2;
                assert_eq!(uv_height, height.div_ceil(2));
                unsafe {
                    buf.lock_base_addr(LockFlags::DEFAULT).result().unwrap();
                    let y_base = buf.plane_base_address(0).cast_mut();
                    let y_stride = buf.plane_bytes_per_row(0);
                    for y in 0..height {
                        for x in 0..width {
                            *y_base.add(y * y_stride + x) = ((y * 17 + x) & 0xff) as u8;
                        }
                    }
                    let uv_base = buf.plane_base_address(1).cast_mut();
                    let uv_stride = buf.plane_bytes_per_row(1);
                    for y in 0..uv_height {
                        for x in 0..uv_row_width {
                            *uv_base.add(y * uv_stride + x) = ((y * 31 + x + 5) & 0xff) as u8;
                        }
                    }
                    buf.unlock_lock_base_addr(LockFlags::DEFAULT);
                }

                let frame = image_buf_to_ffmpeg(buf.as_mut()).unwrap();
                assert_eq!(frame.format(), ffmpeg::format::Pixel::NV12);
                assert_eq!(frame.color_range(), expected_range);
                let y_dst = frame.data(0);
                let y_stride = frame.stride(0);
                for y in 0..height {
                    for x in 0..width {
                        assert_eq!(y_dst[y * y_stride + x], ((y * 17 + x) & 0xff) as u8);
                    }
                }
                let uv_dst = frame.data(1);
                let uv_stride = frame.stride(1);
                for y in 0..uv_height {
                    for x in 0..uv_row_width {
                        assert_eq!(
                            uv_dst[y * uv_stride + x],
                            ((y * 31 + x + 5) & 0xff) as u8,
                            "dims={width}x{height} y={y} x={x}"
                        );
                    }
                }
            }
        }
    }
}
