use cidre::cv::{self, pixel_buffer::LockFlags};

fn copy_plane_rows(
    src: &[u8],
    dest: &mut [u8],
    height: usize,
    row_width: usize,
    src_stride: usize,
    dest_stride: usize,
) {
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
        copy_plane_rows(src, dest, height, row_width, src_stride, dest_stride);
    }
}

const MAX_FRAME_POOL_SLOTS: usize = 8;

pub(crate) struct FramePool {
    frames: Vec<ffmpeg::frame::Video>,
    pixel_format: ffmpeg::format::Pixel,
    width: u32,
    height: u32,
    next_slot: usize,
}

impl FramePool {
    pub(crate) fn new(pixel_format: ffmpeg::format::Pixel, width: u32, height: u32) -> Self {
        Self {
            frames: vec![ffmpeg::frame::Video::new(pixel_format, width, height)],
            pixel_format,
            width,
            height,
            next_slot: 0,
        }
    }

    pub(crate) fn acquire_writable(&mut self) -> &mut ffmpeg::frame::Video {
        let len = self.frames.len();
        for offset in 0..len {
            let idx = (self.next_slot + offset) % len;
            if unsafe { ffmpeg::ffi::av_frame_is_writable(self.frames[idx].as_mut_ptr()) } != 0 {
                self.next_slot = (idx + 1) % len;
                return &mut self.frames[idx];
            }
        }
        if len < MAX_FRAME_POOL_SLOTS {
            self.frames.push(ffmpeg::frame::Video::new(
                self.pixel_format,
                self.width,
                self.height,
            ));
            return self.frames.last_mut().expect("frame just pushed");
        }
        let idx = self.next_slot % len;
        self.next_slot = (idx + 1) % len;
        let frame = &mut self.frames[idx];
        *frame = ffmpeg::frame::Video::new(self.pixel_format, self.width, self.height);
        frame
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

    let needs_clear = width < frame.width() as usize || height < frame.height() as usize;
    let copy_plane = if needs_clear {
        copy_plane_rows
    } else {
        copy_plane_data
    };

    match pixel_format {
        cv::PixelFormat::_420V => {
            let (plane0, plane0_stride) = bytes_lock
                .plane_data(0)
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            let (plane1, plane1_stride) = bytes_lock
                .plane_data(1)
                .ok_or(SampleBufConversionError::NullBaseAddress)?;
            if needs_clear {
                frame.data_mut(0).fill(16);
                frame.data_mut(1).fill(128);
            }
            let dest_stride0 = frame.stride(0);
            let dest_stride1 = frame.stride(1);

            copy_plane(
                plane0,
                frame.data_mut(0),
                height,
                width,
                plane0_stride,
                dest_stride0,
            );

            copy_plane(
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
            if needs_clear {
                frame.data_mut(0).fill(0);
            }
            let row_width = width * 4;
            let dest_stride = frame.stride(0);
            copy_plane(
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
            if needs_clear {
                for pair in frame.data_mut(0).chunks_exact_mut(2) {
                    pair[0] = 128;
                    pair[1] = 16;
                }
            }
            let row_width = width * 2;
            let dest_stride = frame.stride(0);
            copy_plane(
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

    #[test]
    fn frame_pool_reuses_writable_slots_and_preserves_referenced_frames() {
        ffmpeg::init().ok();
        let mut pool = super::FramePool::new(ffmpeg::format::Pixel::NV12, 64, 64);

        let first_ptr = pool.acquire_writable().data(0).as_ptr();
        let second_ptr = pool.acquire_writable().data(0).as_ptr();
        assert_eq!(first_ptr, second_ptr);
        assert_eq!(pool.frames.len(), 1);

        let mut held = ffmpeg::frame::Video::empty();
        let frame = pool.acquire_writable();
        frame.data_mut(0).fill(42);
        let ref_result = unsafe { ffmpeg::ffi::av_frame_ref(held.as_mut_ptr(), frame.as_ptr()) };
        assert!(ref_result >= 0);

        let next = pool.acquire_writable();
        assert_ne!(next.data(0).as_ptr(), first_ptr);
        next.data_mut(0).fill(99);
        assert_eq!(pool.frames.len(), 2);
        assert!(held.data(0).iter().all(|&b| b == 42));

        drop(held);
        let reused_ptr = pool.acquire_writable().data(0).as_ptr();
        assert_eq!(reused_ptr, first_ptr);
        assert_eq!(pool.frames.len(), 2);
    }

    fn make_sample_buf(
        width: usize,
        height: usize,
        cv_fmt: cidre::cv::PixelFormat,
        fill_byte: u8,
        pad_byte: u8,
    ) -> cidre::arc::R<cidre::cm::SampleBuf> {
        use cidre::{cm, cv};

        let mut pixel_buf = cv::PixelBuf::new(width, height, cv_fmt, None).unwrap();
        unsafe {
            pixel_buf
                .lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT)
                .result()
                .unwrap();
            match cv_fmt {
                cv::PixelFormat::_420V => {
                    let y_stride = pixel_buf.plane_bytes_per_row(0);
                    let y_base = pixel_buf.plane_base_address(0).cast_mut();
                    for y in 0..height {
                        std::ptr::write_bytes(y_base.add(y * y_stride), pad_byte, y_stride);
                        std::ptr::write_bytes(y_base.add(y * y_stride), fill_byte, width);
                    }
                    let uv_stride = pixel_buf.plane_bytes_per_row(1);
                    let uv_base = pixel_buf.plane_base_address(1).cast_mut();
                    let uv_height = height.div_ceil(2);
                    let uv_width = width.div_ceil(2) * 2;
                    for y in 0..uv_height {
                        std::ptr::write_bytes(uv_base.add(y * uv_stride), pad_byte, uv_stride);
                        std::ptr::write_bytes(
                            uv_base.add(y * uv_stride),
                            fill_byte.wrapping_add(1),
                            uv_width,
                        );
                    }
                }
                cv::PixelFormat::_32_BGRA | cv::PixelFormat::_2VUY => {
                    let bpp = if cv_fmt == cv::PixelFormat::_32_BGRA {
                        4
                    } else {
                        2
                    };
                    let stride = super::CVPixelBufferGetBytesPerRow(pixel_buf.as_ref());
                    let base = super::CVPixelBufferGetBaseAddress(pixel_buf.as_ref()) as *mut u8;
                    for y in 0..height {
                        std::ptr::write_bytes(base.add(y * stride), pad_byte, stride);
                        std::ptr::write_bytes(base.add(y * stride), fill_byte, width * bpp);
                    }
                }
                _ => unreachable!(),
            }
            pixel_buf.unlock_lock_base_addr(cv::pixel_buffer::LockFlags::DEFAULT);
        }
        let format_desc = cm::VideoFormatDesc::with_image_buf(pixel_buf.as_ref()).unwrap();
        let timing = cm::SampleTimingInfo {
            duration: cm::Time::new(1, 30),
            pts: cm::Time::zero(),
            dts: cm::Time::invalid(),
        };
        cm::SampleBuf::with_image_buf(
            pixel_buf.as_ref(),
            true,
            None,
            std::ptr::null(),
            format_desc.as_ref(),
            &timing,
        )
        .unwrap()
    }

    #[test]
    fn frame_pool_full_of_held_frames_hands_out_fresh_writable_frames() {
        ffmpeg::init().ok();
        let mut pool = super::FramePool::new(ffmpeg::format::Pixel::NV12, 64, 64);
        let mut held = Vec::new();
        for value in 0..super::MAX_FRAME_POOL_SLOTS as u8 {
            let frame = pool.acquire_writable();
            frame.data_mut(0).fill(value);
            let mut reference = ffmpeg::frame::Video::empty();
            assert!(
                unsafe { ffmpeg::ffi::av_frame_ref(reference.as_mut_ptr(), frame.as_ptr()) } >= 0
            );
            held.push(reference);
        }
        assert_eq!(pool.frames.len(), super::MAX_FRAME_POOL_SLOTS);

        for _ in 0..20 {
            let frame = pool.acquire_writable();
            assert_ne!(
                unsafe { ffmpeg::ffi::av_frame_is_writable(frame.as_mut_ptr()) },
                0
            );
            frame.data_mut(0).fill(0xFF);
        }
        assert_eq!(pool.frames.len(), super::MAX_FRAME_POOL_SLOTS);
        for (value, reference) in held.iter().enumerate() {
            assert!(reference.data(0).iter().all(|&b| b == value as u8));
        }
    }

    #[test]
    fn frame_pool_frames_queued_by_reference_encode_their_own_content() {
        use cap_enc_ffmpeg::h264::{H264Encoder, H264Preset};
        use std::collections::VecDeque;

        ffmpeg::init().ok();
        let (width, height) = (64usize, 64usize);
        let directory = tempfile::tempdir().unwrap();
        let mut output =
            ffmpeg::format::output_as(&directory.path().join("reuse.mp4"), "mp4").unwrap();
        let info = cap_media_info::VideoInfo::from_raw_ffmpeg(
            ffmpeg::format::Pixel::NV12,
            width as u32,
            height as u32,
            30,
        );
        let mut encoder = H264Encoder::builder(info)
            .with_preset(H264Preset::Ultrafast)
            .with_crf(18)
            .with_encoder_priority_override(&["libx264"])
            .build(&mut output)
            .unwrap();
        let mut pool = super::FramePool::new(ffmpeg::format::Pixel::NV12, 64, 64);
        let mut sink = cap_enc_ffmpeg::PacketQueue::new(ffmpeg::Rational(1, 90_000));
        let mut retained: VecDeque<(u8, ffmpeg::frame::Video)> = VecDeque::new();
        let lumas: Vec<u8> = (0..12).map(|i| 40 + i * 15).collect();

        for (index, &luma) in lumas.iter().enumerate() {
            let sample = make_sample_buf(width, height, cidre::cv::PixelFormat::_420V, luma, 0);
            let frame = pool.acquire_writable();
            super::fill_frame_from_sample_buf(sample.as_ref(), frame).unwrap();
            encoder
                .queue_frame_ref_to(
                    frame,
                    std::time::Duration::from_millis(index as u64 * 33),
                    &mut sink,
                )
                .unwrap();

            let mut held = ffmpeg::frame::Video::empty();
            let ref_result =
                unsafe { ffmpeg::ffi::av_frame_ref(held.as_mut_ptr(), frame.as_ptr()) };
            assert!(ref_result >= 0);
            retained.push_back((luma, held));
            if retained.len() > 3 {
                retained.pop_front();
            }
            for (expected, held) in &retained {
                assert_eq!(held.data(0)[0], *expected);
            }
        }
        assert_eq!(pool.frames.len(), 4);
        encoder.flush_to(&mut sink).unwrap();

        let codec = ffmpeg::decoder::find(ffmpeg::codec::Id::H264).unwrap();
        let mut decoder = ffmpeg::codec::context::Context::new_with_codec(codec)
            .decoder()
            .video()
            .unwrap();
        let mut decoded = Vec::new();
        let mut receive = |decoder: &mut ffmpeg::decoder::Video| {
            loop {
                let mut frame = ffmpeg::frame::Video::empty();
                if decoder.receive_frame(&mut frame).is_err() {
                    break;
                }
                decoded.push(frame.data(0)[(height / 2) * frame.stride(0) + width / 2]);
            }
        };
        for packet in sink.take() {
            decoder.send_packet(&packet).unwrap();
            receive(&mut decoder);
        }
        decoder.send_eof().unwrap();
        receive(&mut decoder);

        assert_eq!(decoded.len(), lumas.len());
        for (index, (actual, expected)) in decoded.iter().zip(&lumas).enumerate() {
            assert!(
                actual.abs_diff(*expected) <= 3,
                "frame {index} decoded luma {actual}, expected {expected}"
            );
        }
    }

    #[test]
    fn frame_pool_smaller_sample_after_larger_frame_clears_stale_pixels() {
        use cidre::cv;

        ffmpeg::init().ok();

        let (pool_w, pool_h) = (64usize, 64usize);
        let (small_w, small_h) = (32usize, 24usize);

        for (cv_fmt, ff_fmt) in [
            (cv::PixelFormat::_420V, ffmpeg::format::Pixel::NV12),
            (cv::PixelFormat::_32_BGRA, ffmpeg::format::Pixel::BGRA),
            (cv::PixelFormat::_2VUY, ffmpeg::format::Pixel::UYVY422),
        ] {
            let mut pool = super::FramePool::new(ff_fmt, pool_w as u32, pool_h as u32);
            let large = make_sample_buf(pool_w, pool_h, cv_fmt, 0xA5, 0xDD);
            let small = make_sample_buf(small_w, small_h, cv_fmt, 0x33, 0xEE);

            let first_slot = pool.acquire_writable();
            let first_ptr = first_slot.data(0).as_ptr();
            super::fill_frame_from_sample_buf(large.as_ref(), first_slot).unwrap();

            let reused_slot = pool.acquire_writable();
            assert_eq!(reused_slot.data(0).as_ptr(), first_ptr);
            super::fill_frame_from_sample_buf(small.as_ref(), reused_slot).unwrap();

            match ff_fmt {
                ffmpeg::format::Pixel::NV12 => {
                    let y_stride = reused_slot.stride(0);
                    let y_plane = reused_slot.data(0);
                    for y in 0..pool_h {
                        for x in 0..pool_w {
                            let expected = if y < small_h && x < small_w { 0x33 } else { 16 };
                            assert_eq!(
                                y_plane[y * y_stride + x],
                                expected,
                                "NV12 Y bleed at ({x}, {y})"
                            );
                        }
                    }
                    let uv_stride = reused_slot.stride(1);
                    let uv_plane = reused_slot.data(1);
                    for y in 0..pool_h / 2 {
                        for x in 0..pool_w {
                            let expected = if y < small_h / 2 && x < small_w {
                                0x34
                            } else {
                                128
                            };
                            assert_eq!(
                                uv_plane[y * uv_stride + x],
                                expected,
                                "NV12 UV bleed at ({x}, {y})"
                            );
                        }
                    }
                }
                ffmpeg::format::Pixel::BGRA => {
                    let stride = reused_slot.stride(0);
                    let plane = reused_slot.data(0);
                    for y in 0..pool_h {
                        for x in 0..pool_w * 4 {
                            let expected = if y < small_h && x < small_w * 4 {
                                0x33
                            } else {
                                0
                            };
                            assert_eq!(plane[y * stride + x], expected, "BGRA bleed at ({x}, {y})");
                        }
                    }
                }
                ffmpeg::format::Pixel::UYVY422 => {
                    let stride = reused_slot.stride(0);
                    let plane = reused_slot.data(0);
                    for y in 0..pool_h {
                        for x in 0..pool_w * 2 {
                            let expected = if y < small_h && x < small_w * 2 {
                                0x33
                            } else if x % 2 == 0 {
                                128
                            } else {
                                16
                            };
                            assert_eq!(
                                plane[y * stride + x],
                                expected,
                                "UYVY422 bleed at ({x}, {y})"
                            );
                        }
                    }
                }
                _ => unreachable!(),
            }
            assert_eq!(pool.frames.len(), 1);
        }
    }
}
