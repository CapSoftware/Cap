use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct ProbeLease {
    identifier: u64,
    cancelled: Arc<AtomicBool>,
}

impl ProbeLease {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

#[derive(Default)]
struct State {
    identifier: u64,
    recording: bool,
    active: Option<ProbeLease>,
}

#[derive(Default)]
pub struct ProbeLifecycle {
    state: Mutex<State>,
}

impl ProbeLifecycle {
    pub fn begin_probe(&self) -> Option<ProbeLease> {
        let mut state = self.state.lock().unwrap();
        if state.recording || state.active.is_some() {
            return None;
        }
        state.identifier = state.identifier.checked_add(1)?;
        let lease = ProbeLease {
            identifier: state.identifier,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        state.active = Some(lease.clone());
        Some(lease)
    }

    pub fn begin_recording(&self) {
        let mut state = self.state.lock().unwrap();
        state.recording = true;
        if let Some(lease) = state.active.take() {
            lease.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn end_recording(&self) {
        self.state.lock().unwrap().recording = false;
    }

    pub fn cancel_probe(&self) {
        if let Some(lease) = self.state.lock().unwrap().active.take() {
            lease.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn finish_probe(&self, lease: &ProbeLease) -> bool {
        self.finish_probe_with(lease, || {})
    }

    pub fn finish_probe_with(&self, lease: &ProbeLease, publish: impl FnOnce()) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.recording
            || lease.is_cancelled()
            || !state
                .active
                .as_ref()
                .is_some_and(|active| active.identifier == lease.identifier)
        {
            return false;
        }
        publish();
        state.active = None;
        true
    }
}

pub fn upload_mbps(sent_bytes: usize, received_bytes: usize, elapsed: Duration) -> Option<f64> {
    if sent_bytes == 0 || sent_bytes != received_bytes || elapsed.is_zero() {
        return None;
    }
    let speed = received_bytes as f64 * 8.0 / elapsed.as_secs_f64() / 1_000_000.0;
    (speed.is_finite() && speed > 0.0).then_some(speed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_probe_cannot_publish_a_cached_result() {
        let lifecycle = ProbeLifecycle::default();
        let lease = lifecycle.begin_probe().unwrap();
        lifecycle.begin_recording();
        let published = AtomicBool::new(false);
        assert!(!lifecycle.finish_probe_with(&lease, || published.store(true, Ordering::Release)));
        assert!(!published.load(Ordering::Acquire));
    }

    #[test]
    fn successful_probe_publishes_once() {
        let lifecycle = ProbeLifecycle::default();
        let lease = lifecycle.begin_probe().unwrap();
        let published = std::sync::atomic::AtomicUsize::new(0);
        assert!(lifecycle.finish_probe_with(&lease, || {
            published.fetch_add(1, Ordering::AcqRel);
        }));
        assert!(!lifecycle.finish_probe_with(&lease, || {
            published.fetch_add(1, Ordering::AcqRel);
        }));
        assert_eq!(published.load(Ordering::Acquire), 1);
    }

    #[test]
    fn overlapping_probes_are_rejected() {
        let lifecycle = ProbeLifecycle::default();
        let lease = lifecycle.begin_probe().unwrap();
        assert!(lifecycle.begin_probe().is_none());
        assert!(lifecycle.finish_probe(&lease));
        assert!(lifecycle.begin_probe().is_some());
    }

    #[test]
    fn recording_cancels_in_flight_result_and_blocks_new_probes() {
        let lifecycle = ProbeLifecycle::default();
        let lease = lifecycle.begin_probe().unwrap();
        lifecycle.begin_recording();
        assert!(lease.is_cancelled());
        assert!(!lifecycle.finish_probe(&lease));
        assert!(lifecycle.begin_probe().is_none());
    }

    #[test]
    fn stale_result_cannot_finish_a_new_probe_after_recording() {
        let lifecycle = ProbeLifecycle::default();
        let stale = lifecycle.begin_probe().unwrap();
        lifecycle.begin_recording();
        lifecycle.end_recording();
        let current = lifecycle.begin_probe().unwrap();
        assert!(!lifecycle.finish_probe(&stale));
        assert!(lifecycle.begin_probe().is_none());
        assert!(lifecycle.finish_probe(&current));
    }

    #[test]
    fn throughput_is_megabits_per_second() {
        assert_eq!(
            upload_mbps(1_000_000, 1_000_000, Duration::from_secs(2)),
            Some(4.0)
        );
    }

    #[test]
    fn incomplete_or_invalid_measurements_are_rejected() {
        assert!(upload_mbps(100, 101, Duration::from_secs(1)).is_none());
        assert!(upload_mbps(100, 99, Duration::from_secs(1)).is_none());
        assert!(upload_mbps(100, 100, Duration::ZERO).is_none());
        assert!(upload_mbps(0, 0, Duration::from_secs(1)).is_none());
    }
}
