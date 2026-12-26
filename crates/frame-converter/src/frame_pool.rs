use ffmpeg::{format::Pixel, frame};
use parking_lot::Mutex;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VideoFramePoolStats {
    pub allocations: u64,
    pub reuses: u64,
    pub returns: u64,
    pub discards: u64,
}

pub struct VideoFramePool {
    frames: Mutex<Vec<frame::Video>>,
    format: Pixel,
    width: u32,
    height: u32,
    capacity: usize,
    allocations: AtomicU64,
    reuses: AtomicU64,
    returns: AtomicU64,
    discards: AtomicU64,
}

impl VideoFramePool {
    pub fn new(capacity: usize, format: Pixel, width: u32, height: u32) -> Arc<Self> {
        Arc::new(Self {
            frames: Mutex::new(Vec::with_capacity(capacity)),
            format,
            width,
            height,
            capacity,
            allocations: AtomicU64::new(0),
            reuses: AtomicU64::new(0),
            returns: AtomicU64::new(0),
            discards: AtomicU64::new(0),
        })
    }

    pub fn get(&self) -> frame::Video {
        if let Some(frame) = self.frames.lock().pop() {
            self.reuses.fetch_add(1, Ordering::Relaxed);
            return frame;
        }
        self.allocations.fetch_add(1, Ordering::Relaxed);
        frame::Video::new(self.format, self.width, self.height)
    }

    pub fn put(&self, mut frame: frame::Video) {
        if frame.format() != self.format
            || frame.width() != self.width
            || frame.height() != self.height
        {
            self.discards.fetch_add(1, Ordering::Relaxed);
            return;
        }

        // Only recycle buffers that are exclusively owned (refcount == 1) so
        // downstream encoders retaining a reference never see their pixels mutated.
        let is_writable = unsafe { ffmpeg::ffi::av_frame_is_writable(frame.as_mut_ptr()) } != 0;
        if !is_writable {
            self.discards.fetch_add(1, Ordering::Relaxed);
            return;
        }

        let mut frames = self.frames.lock();
        if frames.len() < self.capacity {
            frames.push(frame);
            self.returns.fetch_add(1, Ordering::Relaxed);
        } else {
            self.discards.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn available(&self) -> usize {
        self.frames.lock().len()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn format(&self) -> Pixel {
        self.format
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn stats(&self) -> VideoFramePoolStats {
        VideoFramePoolStats {
            allocations: self.allocations.load(Ordering::Relaxed),
            reuses: self.reuses.load(Ordering::Relaxed),
            returns: self.returns.load(Ordering::Relaxed),
            discards: self.discards.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_allocates_lazily_and_reuses_returned_frames() {
        let pool = VideoFramePool::new(4, Pixel::NV12, 320, 180);
        assert_eq!(pool.available(), 0);

        let frame = pool.get();
        let ptr = frame.data(0).as_ptr();
        assert_eq!(pool.stats().allocations, 1);
        assert_eq!(pool.stats().reuses, 0);

        pool.put(frame);
        assert_eq!(pool.available(), 1);
        assert_eq!(pool.stats().returns, 1);

        let reused = pool.get();
        assert_eq!(reused.data(0).as_ptr(), ptr);
        assert_eq!(pool.stats().allocations, 1);
        assert_eq!(pool.stats().reuses, 1);
    }

    #[test]
    fn pool_discards_shared_and_mismatched_frames() {
        let pool = VideoFramePool::new(4, Pixel::NV12, 64, 64);

        let wrong_size = frame::Video::new(Pixel::NV12, 32, 32);
        pool.put(wrong_size);
        assert_eq!(pool.available(), 0);

        let original = frame::Video::new(Pixel::NV12, 64, 64);
        let mut shared_ref = frame::Video::empty();
        let rc = unsafe { ffmpeg::ffi::av_frame_ref(shared_ref.as_mut_ptr(), original.as_ptr()) };
        assert!(rc >= 0);

        // Buffer refcount is 2 -> not writable -> must not be recycled.
        pool.put(original);
        assert_eq!(pool.available(), 0);
        assert_eq!(pool.stats().discards, 2);

        // After original is dropped, shared_ref is sole owner -> writable -> recyclable.
        pool.put(shared_ref);
        assert_eq!(pool.available(), 1);
        assert_eq!(pool.stats().returns, 1);
    }
}
