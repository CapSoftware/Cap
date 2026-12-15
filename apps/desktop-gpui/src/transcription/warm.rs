//! Warm-model retention policy shared by transcription and speaker models.
//!
//! Models stay loaded after a meeting for an idle TTL so the next meeting
//! starts without reloading. Retention is skipped on machines with 8 GB of
//! RAM or less, and whenever available memory falls below 1 GB, where the old
//! release-at-meeting-end behavior is kept.
//!
//! Configuration:
//! - `CAP_GPUI_MODEL_WARM=0` disables warm retention (release after every
//!   meeting, the old behavior).
//! - `CAP_GPUI_MODEL_WARM_TTL_SECS=<seconds>` changes the idle TTL from its
//!   10 minute default.

use std::{
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

#[cfg(not(test))]
use sysinfo::{MemoryRefreshKind, RefreshKind, System};

pub(crate) const WARM_ENV: &str = "CAP_GPUI_MODEL_WARM";
pub(crate) const WARM_TTL_ENV: &str = "CAP_GPUI_MODEL_WARM_TTL_SECS";
pub(crate) const DEFAULT_TTL_SECS: u64 = 600;

const LOW_MEMORY_MACHINE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MIN_AVAILABLE_MEMORY_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Memory {
    pub total: u64,
    pub available: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WarmPolicy {
    pub enabled: bool,
    pub ttl: Duration,
}

impl WarmPolicy {
    pub(crate) fn from_env() -> Self {
        let enabled = !matches!(
            std::env::var(WARM_ENV).ok().as_deref(),
            Some("0" | "false" | "off")
        );
        let ttl = std::env::var(WARM_TTL_ENV)
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .map_or(Duration::from_secs(DEFAULT_TTL_SECS), Duration::from_secs);
        Self { enabled, ttl }
    }

    pub(crate) fn can_retain(self, memory: Option<Memory>) -> bool {
        self.enabled
            && memory.is_some_and(|memory| {
                memory.total > LOW_MEMORY_MACHINE_BYTES
                    && memory.available >= MIN_AVAILABLE_MEMORY_BYTES
            })
    }
}

#[cfg(not(test))]
pub(crate) fn memory() -> Option<Memory> {
    let mut system = System::new_with_specifics(
        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    let total = system.total_memory();
    (total > 0).then(|| Memory {
        total,
        available: system.available_memory(),
    })
}

#[cfg(test)]
pub(crate) fn memory() -> Option<Memory> {
    Some(Memory {
        total: 32 * 1024 * 1024 * 1024,
        available: 16 * 1024 * 1024 * 1024,
    })
}

pub(crate) fn retain_allowed() -> bool {
    WarmPolicy::from_env().can_retain(memory())
}

static CLOCK: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);

fn now_ms() -> u64 {
    u64::try_from(CLOCK.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// A single background timer that calls `release` once the warm models have
/// gone unused for the idle TTL. `release` returns false when something still
/// needs the models and the timer should try again later.
pub(crate) struct IdleReleaser {
    name: &'static str,
    release: fn() -> bool,
    armed: AtomicBool,
    running: AtomicBool,
    last_use_ms: AtomicU64,
}

impl IdleReleaser {
    pub(crate) const fn new(name: &'static str, release: fn() -> bool) -> Self {
        Self {
            name,
            release,
            armed: AtomicBool::new(false),
            running: AtomicBool::new(false),
            last_use_ms: AtomicU64::new(0),
        }
    }

    pub(crate) fn arm(&'static self) {
        let policy = WarmPolicy::from_env();
        if !retain_allowed() {
            self.armed.store(false, Ordering::Release);
            let _ = (self.release)();
            return;
        }
        self.arm_with_ttl(policy.ttl);
    }

    fn arm_with_ttl(&'static self, ttl: Duration) {
        self.last_use_ms.store(now_ms(), Ordering::Release);
        self.armed.store(true, Ordering::Release);
        if self.running.swap(true, Ordering::AcqRel) {
            return;
        }
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX).max(1);
        let spawned = std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || {
                loop {
                    let armed_at = self.last_use_ms.load(Ordering::Acquire);
                    let elapsed = now_ms().saturating_sub(armed_at);
                    if elapsed < ttl_ms {
                        std::thread::sleep(Duration::from_millis(ttl_ms - elapsed));
                        continue;
                    }
                    if !self.armed.load(Ordering::Acquire) {
                        break;
                    }
                    if (self.release)() {
                        if self.last_use_ms.load(Ordering::Acquire) == armed_at {
                            self.armed.store(false, Ordering::Release);
                        }
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(ttl_ms.min(1_000)));
                }
                self.running.store(false, Ordering::Release);
                if self.armed.load(Ordering::Acquire) {
                    self.arm();
                }
            });
        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            tracing::warn!(%error, name = self.name, "could not schedule warm model release");
        }
    }

    pub(crate) fn disarm(&self) {
        self.armed.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, PoisonError, atomic::AtomicUsize};

    static RELEASES: AtomicUsize = AtomicUsize::new(0);
    static IDLE: AtomicBool = AtomicBool::new(false);

    fn test_release() -> bool {
        if !IDLE.load(Ordering::Acquire) {
            return false;
        }
        RELEASES.fetch_add(1, Ordering::AcqRel);
        true
    }

    static TEST_RELEASER: IdleReleaser = IdleReleaser::new("cap-test-warm-release", test_release);
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn memory(gib: u64) -> Memory {
        Memory {
            total: 32 * 1024 * 1024 * 1024,
            available: gib * 1024 * 1024 * 1024,
        }
    }

    #[test]
    fn low_memory_and_disabled_policies_preserve_immediate_release() {
        let policy = WarmPolicy {
            enabled: true,
            ttl: Duration::from_secs(600),
        };
        assert!(policy.can_retain(Some(memory(4))));
        assert!(!policy.can_retain(Some(memory(0))));
        assert!(!policy.can_retain(None));
        assert!(!policy.can_retain(Some(Memory {
            total: 8 * 1024 * 1024 * 1024,
            available: 6 * 1024 * 1024 * 1024,
        })));
        assert!(
            !WarmPolicy {
                enabled: false,
                ttl: Duration::from_secs(600),
            }
            .can_retain(Some(memory(16)))
        );
    }

    #[test]
    fn idle_releaser_retries_while_busy_then_releases_after_the_ttl() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        IDLE.store(false, Ordering::Release);
        RELEASES.store(0, Ordering::Release);
        TEST_RELEASER.disarm();
        std::thread::sleep(Duration::from_millis(60));
        TEST_RELEASER.arm_with_ttl(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(70));
        assert_eq!(RELEASES.load(Ordering::Acquire), 0);
        IDLE.store(true, Ordering::Release);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while (RELEASES.load(Ordering::Acquire) == 0
            || TEST_RELEASER.running.load(Ordering::Acquire))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(RELEASES.load(Ordering::Acquire) >= 1);
        TEST_RELEASER.disarm();
    }

    #[test]
    fn disarm_prevents_a_pending_release() {
        let _lock = TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        IDLE.store(true, Ordering::Release);
        RELEASES.store(0, Ordering::Release);
        TEST_RELEASER.disarm();
        std::thread::sleep(Duration::from_millis(60));
        TEST_RELEASER.arm_with_ttl(Duration::from_millis(30));
        TEST_RELEASER.disarm();
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(RELEASES.load(Ordering::Acquire), 0);
    }
}
