use cap_enc_ffmpeg::h264_packet::worker::WritableFrame;
use cidre::cv::{self, pixel_buffer::LockFlags};

pub(crate) fn copy_plane_data(
    src: &[u8],
    dest: &mut [u8],
    height: usize,
    row_width: usize,
    src_stride: usize,
    dest_stride: usize,
) {
    // A source that grew mid-recording (the pool frame keeps the size the
    // encoder was opened with) is cropped to the frame instead of copied
    // past it; anything that fits copies exactly as before.
    if src_stride == row_width && dest_stride == row_width {
        let total_bytes = height
            .saturating_mul(row_width)
            .min(src.len())
            .min(dest.len());
        dest[..total_bytes].copy_from_slice(&src[..total_bytes]);
    } else if src_stride == dest_stride {
        let total_bytes = height
            .saturating_mul(src_stride)
            .min(src.len())
            .min(dest.len());
        dest[..total_bytes].copy_from_slice(&src[..total_bytes]);
    } else {
        let row_width = row_width.min(src_stride).min(dest_stride);
        for (src_row, dest_row) in src
            .chunks(src_stride.max(1))
            .zip(dest.chunks_mut(dest_stride.max(1)))
            .take(height)
        {
            let len = row_width.min(src_row.len()).min(dest_row.len());
            dest_row[..len].copy_from_slice(&src_row[..len]);
        }
    }
}

pub(crate) struct FramePool {
    frame: Option<ffmpeg::frame::Video>,
    pixel_format: ffmpeg::format::Pixel,
    width: u32,
    height: u32,
}

impl FramePool {
    pub(crate) fn new(pixel_format: ffmpeg::format::Pixel, width: u32, height: u32) -> Self {
        Self {
            frame: Some(ffmpeg::frame::Video::new(pixel_format, width, height)),
            pixel_format,
            width,
            height,
        }
    }

    pub(crate) fn get_frame(&mut self) -> &mut ffmpeg::frame::Video {
        if self.frame.is_none() {
            self.frame = Some(ffmpeg::frame::Video::new(
                self.pixel_format,
                self.width,
                self.height,
            ));
        }
        self.frame.as_mut().expect("frame initialized above")
    }

    pub(crate) fn take_frame(&mut self) -> ffmpeg::frame::Video {
        self.frame.take().unwrap_or_else(|| {
            ffmpeg::frame::Video::new(self.pixel_format, self.width, self.height)
        })
    }
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVPixelBufferGetBaseAddress(pixel_buffer: &cv::ImageBuf) -> *const u8;
    fn CVPixelBufferGetBytesPerRow(pixel_buffer: &cv::ImageBuf) -> usize;
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) enum SampleBufConversionError {
    UnsupportedFormat(cv::PixelFormat),
    BaseAddrLock(cidre::os::Error),
    NoImageBuffer,
    NullBaseAddress,
    FormatMismatch {
        source: cv::PixelFormat,
        frame: ffmpeg::format::Pixel,
    },
}

struct BaseAddrLockGuard<'a>(&'a mut cv::ImageBuf, LockFlags);

impl<'a> BaseAddrLockGuard<'a> {
    fn lock(image_buf: &'a mut cv::ImageBuf, flags: LockFlags) -> cidre::os::Result<Self> {
        unsafe { image_buf.lock_base_addr(flags) }.result()?;
        Ok(Self(image_buf, flags))
    }

    fn plane_data(&self, index: usize) -> Option<(&[u8], usize)> {
        let base_addr = self.0.plane_base_address(index);
        if base_addr.is_null() {
            return None;
        }
        let stride = self.0.plane_bytes_per_row(index);
        let len = stride.checked_mul(self.0.plane_height(index))?;
        let slice = unsafe { std::slice::from_raw_parts(base_addr, len) };
        Some((slice, stride))
    }

    fn single_plane_data(&self) -> Option<(&[u8], usize)> {
        if self.0.plane_count() > 0 {
            return self.plane_data(0);
        }
        // Non-planar CoreVideo buffers (32BGRA, 2vuy) have plane_count == 0
        // and return NULL/0 from CVPixelBufferGet*OfPlane.
        let base_addr = unsafe { CVPixelBufferGetBaseAddress(self.0) };
        if base_addr.is_null() {
            return None;
        }
        let stride = unsafe { CVPixelBufferGetBytesPerRow(self.0) };
        let len = stride.checked_mul(self.0.height())?;
        let slice = unsafe { std::slice::from_raw_parts(base_addr, len) };
        Some((slice, stride))
    }
}

impl Drop for BaseAddrLockGuard<'_> {
    fn drop(&mut self) {
        unsafe { self.0.unlock_lock_base_addr(self.1) };
    }
}

pub(crate) fn fill_frame_from_sample_buf<'a>(
    sample_buf: &cidre::cm::SampleBuf,
    frame: impl Into<WritableFrame<'a>>,
) -> Result<(), SampleBufConversionError> {
    let mut frame = frame.into();
    let Some(image_buf_ref) = sample_buf.image_buf() else {
        return Err(SampleBufConversionError::NoImageBuffer);
    };
    let mut image_buf = image_buf_ref.retained();

    let width = image_buf.width();
    let height = image_buf.height();
    let pixel_format = image_buf.pixel_format();

    let expected_format = match pixel_format {
        cv::PixelFormat::_420V => ffmpeg::format::Pixel::NV12,
        cv::PixelFormat::_32_BGRA => ffmpeg::format::Pixel::BGRA,
        cv::PixelFormat::_2VUY => ffmpeg::format::Pixel::UYVY422,
        format => return Err(SampleBufConversionError::UnsupportedFormat(format)),
    };
    if frame.format() != expected_format {
        return Err(SampleBufConversionError::FormatMismatch {
            source: pixel_format,
            frame: frame.format(),
        });
    }

    let bytes_lock = BaseAddrLockGuard::lock(image_buf.as_mut(), LockFlags::READ_ONLY)
        .map_err(SampleBufConversionError::BaseAddrLock)?;

    match pixel_format {
        cv::PixelFormat::_420V => {
            let (plane0, plane0_stride) = bytes_lock
                .plane_data(0)
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            let (plane1, plane1_stride) = bytes_lock
                .plane_data(1)
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            let dest_stride0 = frame.stride(0);
            let dest_stride1 = frame.stride(1);

            copy_plane_data(
                plane0,
                frame.data_mut(0),
                height,
                width,
                plane0_stride,
                dest_stride0,
            );

            copy_plane_data(
                plane1,
                frame.data_mut(1),
                height.div_ceil(2),
                width.div_ceil(2) * 2,
                plane1_stride,
                dest_stride1,
            );
        }
        cv::PixelFormat::_32_BGRA => {
            let (plane0, plane0_stride) = bytes_lock
                .single_plane_data()
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            let row_width = width * 4;
            let dest_stride = frame.stride(0);
            copy_plane_data(
                plane0,
                frame.data_mut(0),
                height,
                row_width,
                plane0_stride,
                dest_stride,
            );
        }
        cv::PixelFormat::_2VUY => {
            let (plane0, plane0_stride) = bytes_lock
                .single_plane_data()
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            let row_width = width * 2;
            let dest_stride = frame.stride(0);
            copy_plane_data(
                plane0,
                frame.data_mut(0),
                height,
                row_width,
                plane0_stride,
                dest_stride,
            );
        }
        format => return Err(SampleBufConversionError::UnsupportedFormat(format)),
    }

    if width < frame.width() as usize || height < frame.height() as usize {
        clear_uncovered(&mut frame, width, height);
    }
    Ok(())
}

pub(crate) fn ffmpeg_pixel_format_for_cap(
    cap_pixel: cap_media_info::Pixel,
) -> ffmpeg::format::Pixel {
    match cap_pixel {
        cap_media_info::Pixel::NV12 => ffmpeg::format::Pixel::NV12,
        cap_media_info::Pixel::BGRA => ffmpeg::format::Pixel::BGRA,
        cap_media_info::Pixel::UYVY422 => ffmpeg::format::Pixel::UYVY422,
        _ => ffmpeg::format::Pixel::NV12,
    }
}

fn clear_uncovered(frame: &mut WritableFrame<'_>, width: usize, height: usize) {
    for i in 0..frame.planes() {
        let (row_bytes, rows, black): (_, _, &[u8]) = match (frame.format(), i) {
            (ffmpeg::format::Pixel::NV12, 0) => (width, height, &[16]),
            (ffmpeg::format::Pixel::NV12, _) => (width.div_ceil(2) * 2, height.div_ceil(2), &[128]),
            (ffmpeg::format::Pixel::BGRA, _) => (width * 4, height, &[0, 0, 0, 255]),
            (ffmpeg::format::Pixel::UYVY422, _) => (width * 2, height, &[128, 16]),
            _ => unreachable!(),
        };
        let stride = frame.stride(i);
        for (y, row) in frame.data_mut(i).chunks_exact_mut(stride).enumerate() {
            let start = if y < rows { row_bytes.min(stride) } else { 0 };
            let gap = &mut row[start..];
            if black.len() == 1 {
                gap.fill(black[0]);
            } else {
                for pixel in gap.chunks_exact_mut(black.len()) {
                    pixel.copy_from_slice(black);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::copy_plane_data;

    fn plane(rows: usize, stride: usize) -> Vec<u8> {
        (0..rows * stride).map(|i| (i % 251) as u8).collect()
    }

    /// A window that shrinks mid-take hands the encoder a smaller picture
    /// than the pooled frames it reuses. What the picture does not cover is
    /// black, not what an earlier, larger picture left in the reused frame
    /// (which is what the encoder got before).
    #[test]
    fn a_shrunken_window_leaves_nothing_of_an_earlier_picture() {
        use cidre::{cm, cv::pixel_buffer::LockFlags};
        let pool = crate::sources::screen_capture::create_pixel_buffer_pool(16, 4, 1).unwrap();
        let mut image = pool.pixel_buf().unwrap();
        unsafe { image.lock_base_addr(LockFlags::DEFAULT) }
            .result()
            .unwrap();
        for (plane, value) in [(0, 200u8), (1, 60u8)] {
            let rows = image.plane_height(plane);
            let stride = image.plane_bytes_per_row(plane);
            let base = image.plane_base_address(plane) as *mut u8;
            unsafe { std::ptr::write_bytes(base, value, rows * stride) };
        }
        unsafe { image.unlock_lock_base_addr(LockFlags::DEFAULT) };
        let desc = cm::VideoFormatDesc::with_image_buf(&image).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::invalid(),
            pts: cm::Time::new(0, 1_000_000_000),
            dts: cm::Time::invalid(),
        };
        let sample =
            cm::SampleBuf::with_image_buf(&image, true, None, std::ptr::null(), &desc, &timing)
                .unwrap();

        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 32, 8);
        for plane in 0..2 {
            frame.data_mut(plane).fill(92);
        }
        super::fill_frame_from_sample_buf(&sample, &mut frame).unwrap();

        for (plane, covered_bytes, covered_rows, picture, black) in
            [(0, 16, 4, 200, 16), (1, 16, 2, 60, 128)]
        {
            let stride = frame.stride(plane);
            for (y, row) in frame.data(plane).chunks_exact(stride).enumerate() {
                let covered = if y < covered_rows { covered_bytes } else { 0 };
                assert!(
                    row[..covered].iter().all(|b| *b == picture),
                    "plane {plane} row {y}"
                );
                assert!(
                    row[covered..].iter().all(|b| *b == black),
                    "plane {plane} row {y}"
                );
            }
        }
    }

    #[test]
    fn smaller_sources_cannot_reveal_old_pixels_or_source_padding() {
        use ffmpeg::format::Pixel;
        for (format, plane, bytes, rows, black) in [
            (Pixel::NV12, 0, 17, 5, &[16][..]),
            (Pixel::NV12, 1, 18, 3, &[128][..]),
            (Pixel::BGRA, 0, 68, 5, &[0, 0, 0, 255][..]),
            (Pixel::UYVY422, 0, 34, 5, &[128, 16][..]),
        ] {
            let mut frame = ffmpeg::frame::Video::new(format, 32, 8);
            for i in 0..frame.planes() {
                frame.data_mut(i).fill(92);
            }
            super::clear_uncovered(&mut (&mut frame).into(), 17, 5);
            for (y, row) in frame
                .data(plane)
                .chunks_exact(frame.stride(plane))
                .enumerate()
            {
                let start = if y < rows { bytes } else { 0 };
                assert!(row[..start].iter().all(|b| *b == 92));
                assert!(
                    row[start..]
                        .chunks_exact(black.len())
                        .all(|pixel| pixel == black)
                );
            }
        }
    }

    #[test]
    fn fitting_planes_copy_every_layout_byte_for_byte() {
        for (src_stride, dest_stride) in [(64, 64), (80, 64), (64, 96)] {
            let src = plane(10, src_stride);
            let mut dest = vec![0; 10 * dest_stride];
            copy_plane_data(&src, &mut dest, 10, 64, src_stride, dest_stride);
            for y in 0..10 {
                assert_eq!(
                    dest[y * dest_stride..y * dest_stride + 64],
                    src[y * src_stride..y * src_stride + 64]
                );
            }
        }
    }

    #[test]
    fn a_source_larger_than_the_frame_is_cropped_not_overrun() {
        for (src_stride, dest_stride, row_width) in [
            (128, 128, 128),
            (160, 160, 128),
            (192, 64, 160),
            (64, 64, 200),
        ] {
            let src = plane(40, src_stride);
            let mut dest = vec![0; 10 * dest_stride];
            copy_plane_data(&src, &mut dest, 40, row_width, src_stride, dest_stride);
            let width = row_width.min(src_stride).min(dest_stride);
            assert_eq!(dest[..width], src[..width]);
        }
    }

    #[test]
    fn empty_and_degenerate_planes_do_not_panic() {
        let mut dest = vec![0; 64];
        copy_plane_data(&[], &mut dest, 8, 8, 8, 8);
        copy_plane_data(&plane(8, 8), &mut [], 8, 8, 8, 8);
        copy_plane_data(&plane(8, 8), &mut dest, 8, 8, 0, 16);
        copy_plane_data(&plane(8, 8), &mut dest, usize::MAX / 2, 8, 9, 16);
        copy_plane_data(&plane(8, 8), &mut dest, usize::MAX / 2, 8, 8, 8);
        copy_plane_data(&plane(8, 8), &mut dest, usize::MAX / 2, 4, 8, 8);
    }

    #[test]
    fn fills_non_planar_bgra_and_2vuy_pixel_buffers() {
        use cidre::{cm, cv};

        for (cv_fmt, ff_fmt, bpp) in [
            (
                cv::PixelFormat::_32_BGRA,
                ffmpeg::format::Pixel::BGRA,
                4usize,
            ),
            (
                cv::PixelFormat::_2VUY,
                ffmpeg::format::Pixel::UYVY422,
                2usize,
            ),
        ] {
            let (width, height) = (16usize, 8usize);
            let mut pixel_buf = cv::PixelBuf::new(width, height, cv_fmt, None).unwrap();
            assert_eq!(pixel_buf.plane_count(), 0);
            unsafe {
                pixel_buf
                    .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                    .result()
                    .unwrap();
                let base = super::CVPixelBufferGetBaseAddress(pixel_buf.as_ref()) as *mut u8;
                let stride = super::CVPixelBufferGetBytesPerRow(pixel_buf.as_ref());
                assert!(!base.is_null());
                assert!(stride >= width * bpp);
                for y in 0..height {
                    for x in 0..width * bpp {
                        *base.add(y * stride + x) = ((y * 37 + x * 13 + 7) & 0xff) as u8;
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

            let mut frame = ffmpeg::frame::Video::new(ff_fmt, width as u32, height as u32);
            super::fill_frame_from_sample_buf(sample_buf.as_ref(), &mut frame).unwrap();
            let dst_stride = frame.stride(0);
            let dst = frame.data(0);
            for y in 0..height {
                for x in 0..width * bpp {
                    let expected = ((y * 37 + x * 13 + 7) & 0xff) as u8;
                    assert_eq!(
                        dst[y * dst_stride + x],
                        expected,
                        "fmt={cv_fmt:?} y={y} x={x}"
                    );
                }
            }
        }
    }
}
