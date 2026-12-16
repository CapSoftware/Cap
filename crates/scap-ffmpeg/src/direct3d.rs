use cap_media_info::{try_empty_video_frame, try_video_frame};
use ffmpeg::{format::Pixel, frame::Video};
use scap_direct3d::PixelFormat;
use windows::Win32::Foundation::{E_INVALIDARG, E_OUTOFMEMORY};

pub type AsFFmpegError = windows::core::Error;

#[inline]
fn copy_frame_data(
    src_bytes: &[u8],
    src_stride: usize,
    dest_bytes: &mut [u8],
    dest_stride: usize,
    row_length: usize,
    height: usize,
) -> Result<(), AsFFmpegError> {
    if row_length == 0
        || height == 0
        || src_stride < row_length
        || dest_stride < row_length
        || src_bytes.len() < src_stride.checked_mul(height).ok_or(E_INVALIDARG)?
        || dest_bytes.len() < dest_stride.checked_mul(height).ok_or(E_INVALIDARG)?
    {
        return Err(E_INVALIDARG.into());
    }
    if src_stride == row_length && dest_stride == row_length {
        let bytes = row_length * height;
        dest_bytes[..bytes].copy_from_slice(&src_bytes[..bytes]);
    } else {
        for (src, dest) in src_bytes
            .chunks_exact(src_stride)
            .zip(dest_bytes.chunks_exact_mut(dest_stride))
            .take(height)
        {
            dest[..row_length].copy_from_slice(&src[..row_length]);
        }
    }
    Ok(())
}

pub fn allocate_screen_frame(
    format: Pixel,
    width: u32,
    height: u32,
) -> Result<Video, AsFFmpegError> {
    try_video_frame(format, width, height).map_err(|error| match error {
        ffmpeg::Error::Other {
            errno: ffmpeg::error::ENOMEM,
        } => E_OUTOFMEMORY.into(),
        _ => E_INVALIDARG.into(),
    })
}

struct FramePool {
    key: (Pixel, u32, u32),
    linesize: usize,
    pool: *mut ffmpeg::ffi::AVBufferPool,
}

impl Drop for FramePool {
    fn drop(&mut self) {
        // Frees the pool once every buffer still referenced by an in-flight frame is returned.
        unsafe { ffmpeg::ffi::av_buffer_pool_uninit(&mut self.pool) };
    }
}

thread_local! {
    static FRAME_POOL: std::cell::RefCell<Option<FramePool>> = const { std::cell::RefCell::new(None) };
}

// A fresh multi-megabyte allocation per frame is served by fresh OS pages on Windows, so every
// capture paid page-fault and zeroing costs several times the copy itself (~2ms per 1080p frame).
pub fn pooled_frame(format: Pixel, width: u32, height: u32) -> Result<Video, AsFFmpegError> {
    debug_assert!(matches!(format, Pixel::RGBA | Pixel::BGRA));
    FRAME_POOL.with_borrow_mut(|slot| {
        if slot
            .as_ref()
            .is_none_or(|pool| pool.key != (format, width, height))
        {
            if unsafe { ffmpeg::ffi::av_image_check_size(width, height, 0, std::ptr::null_mut()) }
                < 0
            {
                return Err(E_INVALIDARG.into());
            }
            *slot = None;
            let linesize = (width as usize).next_multiple_of(32) * 4;
            let size =
                linesize * height as usize + ffmpeg::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
            let pool = unsafe { ffmpeg::ffi::av_buffer_pool_init(size, None) };
            if pool.is_null() {
                return allocate_screen_frame(format, width, height);
            }
            *slot = Some(FramePool {
                key: (format, width, height),
                linesize,
                pool,
            });
        }
        let pool = slot.as_ref().expect("frame pool initialized above");
        let mut frame = try_empty_video_frame().map_err(|_| E_OUTOFMEMORY)?;
        unsafe {
            let buffer = ffmpeg::ffi::av_buffer_pool_get(pool.pool);
            if buffer.is_null() {
                return allocate_screen_frame(format, width, height);
            }
            frame.set_format(format);
            frame.set_width(width);
            frame.set_height(height);
            let raw = frame.as_mut_ptr();
            (*raw).buf[0] = buffer;
            (*raw).data[0] = (*buffer).data;
            (*raw).linesize[0] = pool.linesize as i32;
            Ok(frame)
        }
    })
}

impl super::AsFFmpeg for scap_direct3d::Frame {
    fn as_ffmpeg(&self) -> Result<ffmpeg::frame::Video, AsFFmpegError> {
        let buffer = self.as_buffer()?;

        let width = self.width() as usize;
        let height = self.height() as usize;

        let src_bytes = buffer.data();
        let src_stride = buffer.stride() as usize;
        let row_length = width * 4;

        let mut frame = pooled_frame(self.pixel_format().as_ffmpeg(), self.width(), self.height())?;
        let dest_stride = frame.stride(0);
        copy_frame_data(
            src_bytes,
            src_stride,
            frame.data_mut(0),
            dest_stride,
            row_length,
            height,
        )?;
        Ok(frame)
    }
}

pub trait PixelFormatExt {
    fn as_ffmpeg(&self) -> Pixel;
}

impl PixelFormatExt for PixelFormat {
    fn as_ffmpeg(&self) -> Pixel {
        match self {
            PixelFormat::R8G8B8A8Unorm => Pixel::RGBA,
            PixelFormat::B8G8R8A8Unorm => Pixel::BGRA,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_frames_do_not_poison_the_pool() {
        assert!(pooled_frame(Pixel::BGRA, 0, 2).is_err());
        assert!(pooled_frame(Pixel::RGBA, u32::MAX, 2).is_err());
        assert_eq!(pooled_frame(Pixel::BGRA, 3, 2).unwrap().planes(), 1);
    }

    #[test]
    fn copy_rejects_missing_pixels_and_respects_padding() {
        let mut dest = [0; 6];
        assert!(copy_frame_data(&[1; 3], 2, &mut dest, 3, 2, 2).is_err());
        assert!(copy_frame_data(&[1; 6], 3, &mut dest, 1, 2, 2).is_err());
        copy_frame_data(&[1, 2, 3, 4], 2, &mut dest, 3, 2, 2).unwrap();
        assert_eq!(dest, [1, 2, 0, 3, 4, 0]);
    }

    #[test]
    fn pooled_frames_recycle_released_buffers() {
        let first = pooled_frame(Pixel::BGRA, 1001, 3).unwrap();
        assert_eq!(
            (first.format(), first.width(), first.height()),
            (Pixel::BGRA, 1001, 3)
        );
        assert!(first.stride(0) >= 1001 * 4);
        assert!(first.data(0).len() >= first.stride(0) * 3);
        let held = first.data(0).as_ptr();

        let second = pooled_frame(Pixel::BGRA, 1001, 3).unwrap();
        assert_ne!(second.data(0).as_ptr(), held);

        drop(first);
        let third = pooled_frame(Pixel::BGRA, 1001, 3).unwrap();
        assert_eq!(third.data(0).as_ptr(), held);

        let resized = pooled_frame(Pixel::BGRA, 640, 2).unwrap();
        assert_eq!((resized.width(), resized.height()), (640, 2));
        drop((second, third));
    }
}
