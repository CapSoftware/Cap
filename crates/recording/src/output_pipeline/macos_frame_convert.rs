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

pub(crate) fn fill_frame_from_sample_buf(
    sample_buf: &cidre::cm::SampleBuf,
    frame: &mut ffmpeg::frame::Video,
) -> Result<(), SampleBufConversionError> {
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

#[cfg(test)]
mod tests {
    use super::copy_plane_data;

    fn plane(rows: usize, stride: usize) -> Vec<u8> {
        (0..rows * stride).map(|i| (i % 251) as u8).collect()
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

pub(crate) fn observe_sample_buf_picture(
    deduper: &mut super::repeat_skip::PictureDeduper,
    sample_buf: &cidre::cm::SampleBuf,
) -> super::repeat_skip::PictureVerdict {
    use super::repeat_skip::{PictureKey, PictureVerdict, PlaneRef};

    let Some(image_buf_ref) = sample_buf.image_buf() else {
        return PictureVerdict::Unreadable;
    };
    let mut image_buf = image_buf_ref.retained();
    let width = image_buf.width() as u32;
    let height = image_buf.height() as u32;
    let pixel_format = image_buf.pixel_format();
    let Ok(bytes_lock) = BaseAddrLockGuard::lock(image_buf.as_mut(), LockFlags::READ_ONLY) else {
        return PictureVerdict::Unreadable;
    };

    match pixel_format {
        cv::PixelFormat::_420V => {
            let Some((plane0, stride0)) = bytes_lock.plane_data(0) else {
                return PictureVerdict::Unreadable;
            };
            let Some((plane1, stride1)) = bytes_lock.plane_data(1) else {
                return PictureVerdict::Unreadable;
            };
            let planes = [
                PlaneRef {
                    data: plane0,
                    stride: stride0,
                    row_width: width as usize,
                    rows: height as usize,
                },
                PlaneRef {
                    data: plane1,
                    stride: stride1,
                    row_width: width.div_ceil(2) as usize * 2,
                    rows: height.div_ceil(2) as usize,
                },
            ];
            deduper.observe(
                PictureKey {
                    tag: 0x4E,
                    width,
                    height,
                },
                &planes,
            )
        }
        cv::PixelFormat::_32_BGRA => {
            let Some((plane0, stride0)) = bytes_lock.single_plane_data() else {
                return PictureVerdict::Unreadable;
            };
            let planes = [PlaneRef {
                data: plane0,
                stride: stride0,
                row_width: width as usize * 4,
                rows: height as usize,
            }];
            deduper.observe(
                PictureKey {
                    tag: 0x42,
                    width,
                    height,
                },
                &planes,
            )
        }
        cv::PixelFormat::_2VUY => {
            let Some((plane0, stride0)) = bytes_lock.single_plane_data() else {
                return PictureVerdict::Unreadable;
            };
            let planes = [PlaneRef {
                data: plane0,
                stride: stride0,
                row_width: width as usize * 2,
                rows: height as usize,
            }];
            deduper.observe(
                PictureKey {
                    tag: 0x59,
                    width,
                    height,
                },
                &planes,
            )
        }
        _ => PictureVerdict::Unreadable,
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::output_pipeline::repeat_skip::{PictureDeduper, PictureVerdict};
    use cidre::{cm, cv};

    fn sample_buf_for(pixel_buf: &cv::PixelBuf) -> cidre::arc::R<cm::SampleBuf> {
        let format_desc = cm::VideoFormatDesc::with_image_buf(pixel_buf).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::zero(),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(
            pixel_buf,
            true,
            None,
            std::ptr::null(),
            format_desc.as_ref(),
            &timing,
        )
        .unwrap()
    }

    fn fill_bgra(pixel_buf: &mut cv::PixelBuf, width: usize, height: usize, value: u8, marker: u8) {
        unsafe {
            pixel_buf
                .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                .result()
                .unwrap();
            let base = super::CVPixelBufferGetBaseAddress(pixel_buf) as *mut u8;
            let stride = super::CVPixelBufferGetBytesPerRow(pixel_buf);
            for y in 0..height {
                for x in 0..width {
                    *base.add(y * stride + x * 4) = value;
                    *base.add(y * stride + x * 4 + 1) = 1;
                    *base.add(y * stride + x * 4 + 2) = 1;
                    *base.add(y * stride + x * 4 + 3) = 255;
                }
                for x in width * 4..stride {
                    *base.add(y * stride + x) = marker;
                }
            }
            pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
        }
    }

    #[test]
    fn sample_buf_pictures_match_only_identical_visible_pixels() {
        let (width, height) = (16usize, 8usize);
        let mut first = cv::PixelBuf::new(width, height, cv::PixelFormat::_32_BGRA, None).unwrap();
        fill_bgra(&mut first, width, height, 40, 1);
        let first_sample = sample_buf_for(&first);

        let mut deduper = PictureDeduper::default();
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &first_sample),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &first_sample),
            PictureVerdict::Same
        );

        let mut padding_changed =
            cv::PixelBuf::new(width, height, cv::PixelFormat::_32_BGRA, None).unwrap();
        fill_bgra(&mut padding_changed, width, height, 40, 7);
        let padding_sample = sample_buf_for(&padding_changed);
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &padding_sample),
            PictureVerdict::Same
        );

        let mut changed =
            cv::PixelBuf::new(width, height, cv::PixelFormat::_32_BGRA, None).unwrap();
        fill_bgra(&mut changed, width, height, 41, 1);
        let changed_sample = sample_buf_for(&changed);
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &changed_sample),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &changed_sample),
            PictureVerdict::Same
        );
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &first_sample),
            PictureVerdict::Changed
        );
    }

    #[test]
    fn planar_nv12_pictures_compare_both_planes() {
        let (width, height) = (16usize, 8usize);
        let make = |luma: u8, chroma: u8| {
            let mut pixel_buf =
                cv::PixelBuf::new(width, height, cv::PixelFormat::_420V, None).unwrap();
            unsafe {
                pixel_buf
                    .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                    .result()
                    .unwrap();
                let image = pixel_buf.as_ref();
                let y = image.plane_base_address(0) as *mut u8;
                let y_stride = image.plane_bytes_per_row(0);
                for row in 0..height {
                    for col in 0..width {
                        *y.add(row * y_stride + col) = luma;
                    }
                }
                let uv = image.plane_base_address(1) as *mut u8;
                let uv_stride = image.plane_bytes_per_row(1);
                for row in 0..height.div_ceil(2) {
                    for col in 0..width {
                        *uv.add(row * uv_stride + col) = chroma;
                    }
                }
                pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
            }
            pixel_buf
        };
        let a = make(70, 128);
        let a_sample = sample_buf_for(&a);
        let b = make(70, 129);
        let b_sample = sample_buf_for(&b);
        let mut deduper = PictureDeduper::default();
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &a_sample),
            PictureVerdict::Changed
        );
        deduper.commit();
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &a_sample),
            PictureVerdict::Same
        );
        assert_eq!(
            observe_sample_buf_picture(&mut deduper, &b_sample),
            PictureVerdict::Changed
        );
    }
}
