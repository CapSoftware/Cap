//! What a standby keeps. Above 60 fps its ring holds
//! `standby::ring_depth(fps)` frames, more than ScreenCaptureKit lends a
//! stream at once (its queue is at most 8 buffers deep and needs two free to
//! keep capturing). Past `CAPTURE_BUFFERS` the oldest kept frames are copied
//! into the helper's own IOSurface pool, so their capture buffers go back.

use crate::standby::{self, RING_MAX, RING_MIN, Ring};
use cidre::{arc, cm, cv, io as cio};
use std::ffi::c_void;

/// Capture buffers a standby holds at most.
pub(super) const CAPTURE_BUFFERS: usize = RING_MIN;

/// The standby's ring. Up to 60 fps `CAPTURE_BUFFERS` frames already cover a
/// switch, so the ring holds only capture buffers and copies nothing; faster
/// takes keep `standby::ring_depth(fps)` and copy the rest.
pub(super) fn ring_depth(fps: u32) -> usize {
    if fps > 60 {
        standby::ring_depth(fps)
    } else {
        CAPTURE_BUFFERS
    }
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CVBufferPropagateAttachments(source: *const c_void, destination: *const c_void);
}

pub(super) enum Kept {
    /// ScreenCaptureKit's own buffer.
    Capture(arc::R<cm::SampleBuf>),
    /// A copy in the helper's pool.
    Copy(arc::R<cv::PixelBuf>),
    /// A frame that could not be copied: given back, never sent.
    Gone,
}

impl Kept {
    pub(super) fn surface(&self) -> Option<&cio::Surf> {
        match self {
            Self::Capture(sample) => sample.image_buf().and_then(|image| image.io_surf()),
            Self::Copy(image) => image.io_surf(),
            Self::Gone => None,
        }
    }
}

/// The helper's pool of copies, made for the size of the frames it copies.
#[derive(Default)]
pub(super) struct Copies {
    pool: Option<(usize, usize, arc::R<cv::PixelBufPool>)>,
    pub(super) made: u64,
    pub(super) failed: u64,
}

impl Copies {
    /// Copies the oldest capture buffers in `ring` until it holds no more
    /// than `CAPTURE_BUFFERS` of them.
    pub(super) fn limit(&mut self, ring: &mut Ring<Kept>) {
        let held = ring
            .iter_mut()
            .filter(|(_, kept)| matches!(kept, Kept::Capture(_)))
            .count();
        let mut excess = held.saturating_sub(CAPTURE_BUFFERS);
        for (_, kept) in ring.iter_mut() {
            if excess == 0 {
                break;
            }
            let Kept::Capture(sample) = kept else {
                continue;
            };
            *kept = match self.copy(sample) {
                Some(copy) => {
                    self.made += 1;
                    Kept::Copy(copy)
                }
                None => {
                    self.failed += 1;
                    Kept::Gone
                }
            };
            excess -= 1;
        }
    }

    fn copy(&mut self, sample: &cm::SampleBuf) -> Option<arc::R<cv::PixelBuf>> {
        let mut source = sample.image_buf()?.retained();
        if source.pixel_format() != cv::PixelFormat::_420V || source.plane_count() != 2 {
            return None;
        }
        let (width, height) = (source.width(), source.height());
        if !matches!(&self.pool, Some((w, h, _)) if *w == width && *h == height) {
            let pool = crate::sources::screen_capture::create_pixel_buffer_pool(
                width,
                height,
                RING_MAX - CAPTURE_BUFFERS + 2,
            )?;
            self.pool = Some((width, height, pool));
        }
        let (_, _, pool) = self.pool.as_ref()?;
        let mut copy = pool.pixel_buf().ok()?;
        copy_planes(&mut source, &mut copy)?;
        unsafe {
            CVBufferPropagateAttachments(
                (&*source as *const cv::ImageBuf).cast(),
                (&*copy as *const cv::ImageBuf).cast(),
            );
        }
        Some(copy)
    }
}

fn copy_planes(source: &mut cv::ImageBuf, copy: &mut cv::ImageBuf) -> Option<()> {
    use cv::pixel_buffer::LockFlags;
    unsafe { source.lock_base_addr(LockFlags::READ_ONLY) }
        .result()
        .ok()?;
    if unsafe { copy.lock_base_addr(LockFlags::DEFAULT) }
        .result()
        .is_err()
    {
        unsafe { source.unlock_lock_base_addr(LockFlags::READ_ONLY) };
        return None;
    }
    let mut copied = true;
    for plane in 0..2 {
        let from = source.plane_base_address(plane);
        let to = copy.plane_base_address(plane) as *mut u8;
        if from.is_null() || to.is_null() {
            copied = false;
            break;
        }
        let from_stride = source.plane_bytes_per_row(plane);
        let to_stride = copy.plane_bytes_per_row(plane);
        let rows = source.plane_height(plane).min(copy.plane_height(plane));
        if from_stride == to_stride {
            unsafe { std::ptr::copy_nonoverlapping(from, to, from_stride * rows) };
        } else {
            let row = from_stride.min(to_stride);
            for y in 0..rows {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        from.add(y * from_stride),
                        to.add(y * to_stride),
                        row,
                    )
                };
            }
        }
    }
    unsafe {
        copy.unlock_lock_base_addr(LockFlags::DEFAULT);
        source.unlock_lock_base_addr(LockFlags::READ_ONLY);
    }
    copied.then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_up_to_60_fps_keep_only_capture_buffers() {
        for fps in [0, 24, 30, 50, 60] {
            assert_eq!(ring_depth(fps), CAPTURE_BUFFERS, "{fps} fps");
        }
        assert_eq!(ring_depth(120), standby::ring_depth(120));
        assert!(ring_depth(120) > CAPTURE_BUFFERS);
    }
}
