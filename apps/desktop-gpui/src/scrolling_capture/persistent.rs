use std::time::{Duration, Instant};

const MAX_RECOVERY_FAILURES: u32 = 3;
const RECOVERY_BACKOFF: Duration = Duration::from_millis(500);

pub(super) enum InitError {
    Permanent(anyhow::Error),
    Transient(anyhow::Error),
}

enum State<T> {
    Uninitialized,
    Active(T),
    RetryAfter(Instant),
    Disabled,
}

pub(super) struct PersistentController<T> {
    state: State<T>,
    failures: u32,
}

impl<T> PersistentController<T> {
    pub(super) fn new() -> Self {
        Self {
            state: State::Uninitialized,
            failures: 0,
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) fn disabled() -> Self {
        Self {
            state: State::Disabled,
            failures: MAX_RECOVERY_FAILURES,
        }
    }

    pub(super) fn grab<R>(
        &mut self,
        mut clock: impl FnMut() -> Instant,
        init: impl FnOnce() -> Result<T, InitError>,
        mut grab: impl FnMut(&mut T) -> anyhow::Result<R>,
        label: &'static str,
    ) -> Option<R> {
        let now = clock();
        match &mut self.state {
            State::Disabled => return None,
            State::RetryAfter(next_try) if now < *next_try => return None,
            State::Active(session) => match grab(session) {
                Ok(frame) => return Some(frame),
                Err(error) => {
                    tracing::warn!(
                        backend = label,
                        error = %format!("{error:#}"),
                        "persistent scrolling capture grab failed; falling back"
                    );
                    self.record_transient_failure(clock());
                    return None;
                }
            },
            State::Uninitialized | State::RetryAfter(_) => {}
        }

        let mut session = match init() {
            Ok(session) => session,
            Err(InitError::Permanent(error)) => {
                tracing::info!(
                    backend = label,
                    error = %format!("{error:#}"),
                    "persistent scrolling capture unavailable; using fallback"
                );
                self.state = State::Disabled;
                return None;
            }
            Err(InitError::Transient(error)) => {
                tracing::debug!(
                    backend = label,
                    error = %format!("{error:#}"),
                    "persistent scrolling capture init failed; falling back"
                );
                self.record_transient_failure(clock());
                return None;
            }
        };

        match grab(&mut session) {
            Ok(frame) => {
                self.state = State::Active(session);
                Some(frame)
            }
            Err(error) => {
                tracing::warn!(
                    backend = label,
                    error = %format!("{error:#}"),
                    "persistent scrolling capture initial grab failed; falling back"
                );
                drop(session);
                self.record_transient_failure(clock());
                None
            }
        }
    }

    fn record_transient_failure(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= MAX_RECOVERY_FAILURES {
            self.state = State::Disabled;
        } else {
            self.state = State::RetryAfter(now + RECOVERY_BACKOFF);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    struct MockSession {
        generation: usize,
        drops: Arc<AtomicUsize>,
        remaining_ok: usize,
    }

    impl Drop for MockSession {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[test]
    fn reuses_active_session_without_reinitializing() {
        let mut controller = PersistentController::new();
        let drops = Arc::new(AtomicUsize::new(0));
        let mut inits = 0usize;
        let start = Instant::now();

        for i in 0..5 {
            let at = start + Duration::from_millis(i * 16);
            let value = controller.grab(
                || at,
                || {
                    inits += 1;
                    Ok(MockSession {
                        generation: inits,
                        drops: Arc::clone(&drops),
                        remaining_ok: 10,
                    })
                },
                |session| {
                    session.remaining_ok -= 1;
                    Ok(session.remaining_ok)
                },
                "test",
            );
            assert_eq!(value, Some(9 - i as usize));
        }

        assert_eq!(inits, 1);
        assert_eq!(drops.load(Ordering::Acquire), 0);
        drop(controller);
        assert_eq!(drops.load(Ordering::Acquire), 1);
    }

    #[test]
    fn permanent_init_error_disables_without_retrying() {
        let mut controller = PersistentController::<()>::new();
        let mut inits = 0usize;
        let start = Instant::now();

        for step in 0..4 {
            let at = start + Duration::from_secs(step);
            let result = controller.grab(
                || at,
                || {
                    inits += 1;
                    Err(InitError::Permanent(anyhow::anyhow!("unsupported")))
                },
                |()| Ok(1u32),
                "test",
            );
            assert_eq!(result, None);
        }

        assert_eq!(inits, 1);
    }

    #[test]
    fn disabled_controller_never_initializes() {
        let mut controller = PersistentController::<()>::disabled();
        let mut inits = 0usize;

        let result = controller.grab(
            Instant::now,
            || {
                inits += 1;
                Ok(())
            },
            |()| Ok(1u32),
            "test",
        );

        assert_eq!(result, None);
        assert_eq!(inits, 0);
    }

    #[test]
    fn transient_grab_failure_drops_session_backs_off_and_recovers() {
        let mut controller = PersistentController::new();
        let drops = Arc::new(AtomicUsize::new(0));
        let mut inits = 0usize;
        let start = Instant::now();

        let first = controller.grab(
            || start,
            || {
                inits += 1;
                Ok(MockSession {
                    generation: inits,
                    drops: Arc::clone(&drops),
                    remaining_ok: 1,
                })
            },
            |session| {
                if session.remaining_ok == 0 {
                    anyhow::bail!("device lost");
                }
                session.remaining_ok -= 1;
                Ok(session.generation)
            },
            "test",
        );
        assert_eq!(first, Some(1));
        assert_eq!(drops.load(Ordering::Acquire), 0);

        let fail_at = start + Duration::from_millis(16);
        let failed = controller.grab(
            || fail_at,
            || panic!("should not re-init while active"),
            |session| {
                if session.remaining_ok == 0 {
                    anyhow::bail!("device lost");
                }
                Ok(0)
            },
            "test",
        );
        assert_eq!(failed, None);
        assert_eq!(drops.load(Ordering::Acquire), 1);

        let backoff_at = start + Duration::from_millis(200);
        let during_backoff = controller.grab(
            || backoff_at,
            || {
                inits += 1;
                Ok(MockSession {
                    generation: inits,
                    drops: Arc::clone(&drops),
                    remaining_ok: 5,
                })
            },
            |_| Ok(99),
            "test",
        );
        assert_eq!(during_backoff, None);
        assert_eq!(inits, 1);

        let recover_at = fail_at + RECOVERY_BACKOFF;
        let recovered = controller.grab(
            || recover_at,
            || {
                inits += 1;
                Ok(MockSession {
                    generation: inits,
                    drops: Arc::clone(&drops),
                    remaining_ok: 5,
                })
            },
            |session| Ok(session.generation),
            "test",
        );
        assert_eq!(recovered, Some(2));
        assert_eq!(inits, 2);
    }

    #[test]
    fn repeated_transient_failures_disable_after_limit() {
        let mut controller = PersistentController::<()>::new();
        let mut inits = 0usize;
        let mut now = Instant::now();

        for _ in 0..6 {
            let at = now;
            let result = controller.grab(
                || at,
                || {
                    inits += 1;
                    Err(InitError::Transient(anyhow::anyhow!("transient")))
                },
                |()| Ok(1u32),
                "test",
            );
            assert_eq!(result, None);
            now += RECOVERY_BACKOFF;
        }

        assert_eq!(inits, MAX_RECOVERY_FAILURES as usize);
    }

    #[test]
    fn initial_grab_error_drops_session_and_counts_failure() {
        let mut controller = PersistentController::new();
        let drops = Arc::new(AtomicUsize::new(0));
        let start = Instant::now();

        let result: Option<u32> = controller.grab(
            || start,
            || {
                Ok(MockSession {
                    generation: 1,
                    drops: Arc::clone(&drops),
                    remaining_ok: 0,
                })
            },
            |_| anyhow::bail!("first frame timeout"),
            "test",
        );

        assert_eq!(result, None);
        assert_eq!(drops.load(Ordering::Acquire), 1);
    }

    #[test]
    fn slow_failure_backoff_starts_after_teardown() {
        let mut controller = PersistentController::<()>::new();
        let start = Instant::now();
        let after_slow_grab = start + RECOVERY_BACKOFF + Duration::from_millis(50);
        let mut ticks = [start, after_slow_grab].into_iter();
        let mut inits = 0usize;

        let failed: Option<u32> = controller.grab(
            || ticks.next().unwrap(),
            || {
                inits += 1;
                Ok(())
            },
            |()| anyhow::bail!("slow timeout"),
            "test",
        );
        assert_eq!(failed, None);
        assert_eq!(inits, 1);

        let next_tick = after_slow_grab + Duration::from_millis(16);
        let suppressed: Option<u32> = controller.grab(
            || next_tick,
            || {
                inits += 1;
                Ok(())
            },
            |()| Ok(1),
            "test",
        );
        assert_eq!(suppressed, None);
        assert_eq!(inits, 1);

        let after_backoff = after_slow_grab + RECOVERY_BACKOFF;
        let retried: Option<u32> = controller.grab(
            || after_backoff,
            || {
                inits += 1;
                Ok(())
            },
            |()| Ok(2),
            "test",
        );
        assert_eq!(retried, Some(2));
        assert_eq!(inits, 2);
    }
}
