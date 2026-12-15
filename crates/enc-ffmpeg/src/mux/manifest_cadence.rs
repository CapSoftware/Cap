use std::cell::Cell;

/// In-progress manifest snapshots double in spacing, so a recording with S
/// segments serializes O(S) entries in total instead of O(S²) while
/// `manifest.json` stays valid throughout.
#[derive(Debug)]
pub struct InProgressManifestCadence {
    next_segment_count: Cell<u32>,
}

impl Default for InProgressManifestCadence {
    fn default() -> Self {
        Self::new()
    }
}

impl InProgressManifestCadence {
    pub const fn new() -> Self {
        Self {
            next_segment_count: Cell::new(1),
        }
    }

    pub fn should_write(&self, completed_segments: usize) -> bool {
        let completed = u32::try_from(completed_segments).unwrap_or(u32::MAX);
        completed >= self.next_segment_count.get()
    }

    pub fn record_write(&self, completed_segments: usize) {
        let completed = u32::try_from(completed_segments).unwrap_or(u32::MAX);
        let next = if completed == 0 {
            1
        } else {
            completed.saturating_mul(2)
        };
        self.next_segment_count
            .set(next.max(completed.saturating_add(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_double_in_spacing_and_stay_bounded() {
        let cadence = InProgressManifestCadence::new();
        let mut written_at = Vec::new();
        let mut entries = 0usize;
        for completed in 0..=1024 {
            if cadence.should_write(completed) {
                cadence.record_write(completed);
                written_at.push(completed);
                entries += completed + 1;
            }
        }
        assert_eq!(written_at, [1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024]);
        assert!(entries <= 3 * 1024);
    }

    #[test]
    fn forced_write_advances_the_next_threshold() {
        let cadence = InProgressManifestCadence::new();
        cadence.record_write(0);
        assert!(cadence.should_write(1));
        cadence.record_write(3);
        assert!(!cadence.should_write(5));
        assert!(cadence.should_write(6));
    }
}
