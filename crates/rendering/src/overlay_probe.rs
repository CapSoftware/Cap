use std::sync::atomic::{AtomicU64, Ordering};

static SEGMENTS_SCANNED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn add_scans(count: usize) {
    SEGMENTS_SCANNED.fetch_add(count as u64, Ordering::Relaxed);
}

pub(crate) fn reset_scans() {
    SEGMENTS_SCANNED.store(0, Ordering::Relaxed);
}

pub(crate) fn scan_count() -> u64 {
    SEGMENTS_SCANNED.load(Ordering::Relaxed)
}
