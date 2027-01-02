use std::sync::{Mutex, MutexGuard, PoisonError};

const MAX_POOLED_READBACK_BUFFERS: usize = 8;
const MAX_POOLED_READBACK_BUFFER_BYTES: usize = 16 * 1024 * 1024;
const MAX_POOLED_READBACK_BYTES: usize = 32 * 1024 * 1024;

struct Pool {
    editors: usize,
    buffers: Vec<Vec<u8>>,
    retained_bytes: usize,
}

impl Pool {
    const fn new() -> Self {
        Self {
            editors: 0,
            buffers: Vec::new(),
            retained_bytes: 0,
        }
    }

    fn acquire(&mut self, min_capacity: usize) -> Vec<u8> {
        let mut buffer = self
            .buffers
            .iter()
            .rposition(|buffer| buffer.capacity() >= min_capacity)
            .map(|index| self.buffers.remove(index))
            .or_else(|| self.buffers.pop())
            .unwrap_or_default();
        self.retained_bytes = self.retained_bytes.saturating_sub(buffer.capacity());
        buffer.clear();
        buffer
    }

    fn release(&mut self, mut buffer: Vec<u8>) {
        let capacity = buffer.capacity();
        if capacity == 0 || capacity > MAX_POOLED_READBACK_BUFFER_BYTES {
            return;
        }
        buffer.clear();
        self.retained_bytes = self.retained_bytes.saturating_add(capacity);
        self.buffers.push(buffer);
        while self.buffers.len() > MAX_POOLED_READBACK_BUFFERS
            || self.retained_bytes > MAX_POOLED_READBACK_BYTES
        {
            let evicted = self.buffers.remove(0);
            self.retained_bytes = self.retained_bytes.saturating_sub(evicted.capacity());
        }
    }
}

static POOL: Mutex<Pool> = Mutex::new(Pool::new());

fn lock_pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(PoisonError::into_inner)
}

struct EditorSession<'a>(&'a Mutex<Pool>);

impl<'a> EditorSession<'a> {
    fn open(pool: &'a Mutex<Pool>) -> Self {
        pool.lock().unwrap_or_else(PoisonError::into_inner).editors += 1;
        Self(pool)
    }
}

impl Drop for EditorSession<'_> {
    fn drop(&mut self) {
        let mut pool = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pool.editors -= 1;
        if pool.editors == 0 {
            *pool = Pool::new();
        }
    }
}

pub fn retain_readback_buffers() -> impl Drop {
    EditorSession::open(&POOL)
}

pub(crate) fn acquire(min_capacity: usize) -> Vec<u8> {
    lock_pool().acquire(min_capacity)
}

pub fn release_readback_buffer(buffer: Vec<u8>) {
    let mut pool = lock_pool();
    if pool.editors > 0 {
        pool.release(buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_editor_releases_the_pool() {
        let pool = Mutex::new(Pool::new());
        let first = EditorSession::open(&pool);
        let second = EditorSession::open(&pool);
        pool.lock().unwrap().release(Vec::with_capacity(128));
        drop(first);
        assert_eq!(pool.lock().unwrap().retained_bytes, 128);
        drop(second);
        let pool = pool.lock().unwrap();
        assert_eq!(pool.retained_bytes, 0);
        assert!(pool.buffers.is_empty());
    }

    #[test]
    fn acquire_from_an_empty_pool_returns_an_empty_vec() {
        let mut pool = Pool::new();
        let buffer = pool.acquire(64);
        assert!(buffer.is_empty());
        assert_eq!(buffer.capacity(), 0);
    }

    #[test]
    fn released_buffers_are_reused_with_the_same_allocation() {
        let mut pool = Pool::new();
        let mut buffer = Vec::with_capacity(128);
        buffer.extend_from_slice(&[7u8; 64]);
        let address = buffer.as_ptr();
        pool.release(buffer);

        let reused = pool.acquire(64);
        assert!(reused.is_empty());
        assert!(reused.capacity() >= 128);
        assert_eq!(reused.as_ptr(), address);
        assert_eq!(pool.acquire(64).capacity(), 0);
    }

    #[test]
    fn acquire_prefers_a_buffer_that_already_has_enough_capacity() {
        let mut pool = Pool::new();
        pool.release(Vec::with_capacity(32));
        let mut large = Vec::with_capacity(256);
        large.extend_from_slice(&[1u8; 16]);
        let large_address = large.as_ptr();
        pool.release(large);

        let reused = pool.acquire(128);
        assert_eq!(reused.as_ptr(), large_address);
        assert!(reused.capacity() >= 256);

        let leftover = pool.acquire(1);
        assert!(leftover.capacity() >= 32);
        assert!(leftover.capacity() < 256);
    }

    #[test]
    fn acquire_falls_back_to_any_pooled_buffer_when_none_are_large_enough() {
        let mut pool = Pool::new();
        pool.release(Vec::with_capacity(32));
        let reused = pool.acquire(128);
        assert!(reused.is_empty());
        assert!(reused.capacity() >= 32);
        assert!(reused.capacity() < 128);
    }

    #[test]
    fn the_pool_is_bounded() {
        let mut pool = Pool::new();
        for _ in 0..MAX_POOLED_READBACK_BUFFERS + 3 {
            pool.release(Vec::with_capacity(8));
        }
        assert_eq!(pool.buffers.len(), MAX_POOLED_READBACK_BUFFERS);
        for _ in 0..MAX_POOLED_READBACK_BUFFERS {
            assert!(pool.acquire(1).capacity() >= 8);
        }
        assert_eq!(pool.acquire(1).capacity(), 0);
    }

    #[test]
    fn zero_capacity_buffers_are_not_pooled() {
        let mut pool = Pool::new();
        pool.release(Vec::new());
        assert!(pool.buffers.is_empty());
        assert_eq!(pool.retained_bytes, 0);
    }

    #[test]
    fn oversized_buffers_are_dropped_without_evicting_existing_ones() {
        let mut pool = Pool::new();
        let existing = Vec::with_capacity(64);
        let existing_address = existing.as_ptr();
        pool.release(existing);

        pool.release(Vec::with_capacity(MAX_POOLED_READBACK_BUFFER_BYTES + 1));

        assert_eq!(pool.buffers.len(), 1);
        assert_eq!(pool.retained_bytes, 64);
        let reused = pool.acquire(1);
        assert_eq!(reused.as_ptr(), existing_address);
        assert_eq!(pool.retained_bytes, 0);
    }

    #[test]
    fn releasing_past_the_byte_cap_trims_the_oldest_buffers() {
        let mut pool = Pool::new();
        let chunk = 12 * 1024 * 1024;
        let first = Vec::with_capacity(chunk);
        let second = Vec::with_capacity(chunk);
        let third = Vec::with_capacity(chunk);
        let second_address = second.as_ptr();
        let third_address = third.as_ptr();

        pool.release(first);
        pool.release(second);
        pool.release(third);

        assert_eq!(pool.buffers.len(), 2);
        assert!(pool.retained_bytes <= MAX_POOLED_READBACK_BYTES);
        assert_eq!(pool.retained_bytes, chunk * 2);

        let newest = pool.acquire(chunk);
        assert_eq!(newest.as_ptr(), third_address);
        let older = pool.acquire(chunk);
        assert_eq!(older.as_ptr(), second_address);
        assert_eq!(pool.retained_bytes, 0);
    }

    #[test]
    fn acquire_tracks_retained_bytes_and_preserves_order() {
        let mut pool = Pool::new();
        let first = Vec::with_capacity(64);
        let second = Vec::with_capacity(128);
        let third = Vec::with_capacity(64);
        let first_address = first.as_ptr();
        let second_address = second.as_ptr();
        let third_address = third.as_ptr();

        pool.release(first);
        pool.release(second);
        pool.release(third);
        assert_eq!(pool.retained_bytes, 256);

        let matched = pool.acquire(128);
        assert_eq!(matched.as_ptr(), second_address);
        assert_eq!(pool.retained_bytes, 128);

        let next = pool.acquire(64);
        assert_eq!(next.as_ptr(), third_address);
        assert_eq!(pool.retained_bytes, 64);

        let last = pool.acquire(64);
        assert_eq!(last.as_ptr(), first_address);
        assert_eq!(pool.retained_bytes, 0);
    }
}
