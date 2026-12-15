//! Whether ScreenCaptureKit can actually capture, on top of
//! `CGPreflightScreenCaptureAccess`.
//!
//! The preflight can report a grant that ScreenCaptureKit does not honour (a
//! stale TCC entry after an update, or a grant made in this session that
//! needs a relaunch): every capture then fails or comes back empty. The Tauri
//! app treated that state as "not granted" so onboarding sent the user back
//! through the grant and relaunch path; this is the same check
//! (`macos_screen_recording_available` in `src-tauri/src/permissions.rs`).
//!
//! `SCShareableContent` materialises the whole window/display graph, so it is
//! never polled: a success is cached until preflight observes a revocation,
//! a failure is retried at most once per
//! [`RETRY_INTERVAL`], and each query runs bounded by [`TIMEOUT`] inside an
//! autorelease pool on a thread of its own.

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const RETRY_INTERVAL: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Outcome {
    #[default]
    Unknown,
    Available,
    Failed,
}

#[derive(Default)]
struct Validation {
    generation: u64,
    outcome: Outcome,
    last_attempt: Option<Instant>,
}

impl Validation {
    fn revoke(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.outcome = Outcome::Unknown;
        self.last_attempt = None;
    }

    fn finish(&mut self, generation: u64, available: bool) -> bool {
        if self.generation != generation {
            return false;
        }
        if available {
            self.outcome = Outcome::Available;
        } else if self.outcome != Outcome::Available {
            self.outcome = Outcome::Failed;
        }
        self.last_attempt = Some(Instant::now());
        self.outcome == Outcome::Available
    }
}

fn validation() -> std::sync::MutexGuard<'static, Validation> {
    static STATE: std::sync::LazyLock<Mutex<Validation>> = std::sync::LazyLock::new(Mutex::default);
    STATE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

static IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static QUERIES_ALIVE: AtomicU8 = AtomicU8::new(0);
const MAX_QUERIES_ALIVE: u8 = 3;

pub(super) fn observe_preflight(granted: bool) -> bool {
    if !granted {
        validation().revoke();
    }
    granted
}

pub(crate) fn confirmed() -> bool {
    validation().outcome == Outcome::Available
}

pub(crate) fn failed() -> bool {
    validation().outcome == Outcome::Failed
}

pub(super) fn available(preflight_granted: bool) -> bool {
    let state = validation();
    let generation = state.generation;
    let outcome = state.outcome;
    drop(state);
    available_with(
        preflight_granted,
        outcome,
        objc2_foundation::MainThreadMarker::new().is_some(),
        || spawn_validation(generation),
        || validate(generation),
    )
}

/// SCShareableContent's completion needs the main run loop, so the main
/// thread never waits on it. Onboarding also requires a confirmed answer.
fn available_with(
    preflight_granted: bool,
    outcome: Outcome,
    on_main_thread: bool,
    spawn_validation: impl FnOnce(),
    validate: impl FnOnce() -> bool,
) -> bool {
    if !preflight_granted {
        return false;
    }
    if outcome == Outcome::Available {
        return true;
    }
    if on_main_thread {
        spawn_validation();
        return outcome != Outcome::Failed;
    }
    validate()
}

struct InFlightReset;

impl Drop for InFlightReset {
    fn drop(&mut self) {
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

fn spawn_validation(generation: u64) {
    if IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cap-screen-capture-check".into())
        .spawn(move || {
            let _reset = InFlightReset;
            validate(generation);
        });
    if spawned.is_err() {
        IN_FLIGHT.store(false, Ordering::Release);
    }
}

fn validate(generation: u64) -> bool {
    static QUERY: Mutex<()> = Mutex::new(());
    let _query = QUERY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    {
        let state = validation();
        if generation != state.generation {
            return false;
        }
        if state.outcome == Outcome::Available {
            return true;
        }
        if state
            .last_attempt
            .is_some_and(|attempted| attempted.elapsed() < RETRY_INTERVAL)
        {
            return false;
        }
    }

    let available = query_displays(TIMEOUT, generation).is_some_and(|displays| displays > 0);
    if !available {
        tracing::warn!(
            "screen recording is granted, but ScreenCaptureKit has no displays to capture"
        );
    }
    validation().finish(generation, available)
}

/// Display count, or `None` on an error or timeout. A wedged `replayd` can
/// leave the query unresolved forever, so it runs on a thread of its own that
/// is abandoned at the timeout. An abandoned query that answers later still
/// records the grant, and at most [`MAX_QUERIES_ALIVE`] are left waiting, so a
/// replayd that never recovers strands a bounded number of threads.
fn query_displays(timeout: Duration, generation: u64) -> Option<usize> {
    if QUERIES_ALIVE
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |alive| {
            (alive < MAX_QUERIES_ALIVE).then_some(alive + 1)
        })
        .is_err()
    {
        tracing::debug!("ScreenCaptureKit shareable content queries are still pending");
        return None;
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("cap-screen-capture-query".into())
        .spawn(move || {
            struct AliveReset;
            impl Drop for AliveReset {
                fn drop(&mut self) {
                    QUERIES_ALIVE.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _alive = AliveReset;
            let displays = objc2::rc::autoreleasepool(|_| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .ok()?;
                runtime.block_on(async {
                    match cidre::sc::ShareableContent::current().await {
                        Ok(content) => Some(content.displays().len()),
                        Err(error) => {
                            tracing::debug!(error = ?error, "ScreenCaptureKit shareable content unavailable");
                            None
                        }
                    }
                })
            });
            if displays.is_some_and(|displays| displays > 0) {
                validation().finish(generation, true);
            }
            let _ = sender.send(displays);
        });
    if spawned.is_err() {
        QUERIES_ALIVE.fetch_sub(1, Ordering::AcqRel);
        return None;
    }
    match receiver.recv_timeout(timeout) {
        Ok(displays) => displays,
        Err(_) => {
            tracing::warn!(
                timeout_ms = timeout.as_millis() as u64,
                "ScreenCaptureKit shareable content query timed out"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn decide(preflight: bool, last: Outcome, main: bool, validation: bool) -> (bool, bool, bool) {
        let spawned = Cell::new(false);
        let validated_inline = Cell::new(false);
        let available = available_with(
            preflight,
            last,
            main,
            || spawned.set(true),
            || {
                validated_inline.set(true);
                validation
            },
        );
        (available, spawned.get(), validated_inline.get())
    }

    #[test]
    fn a_denied_preflight_never_queries_screen_capture_kit() {
        for main in [false, true] {
            assert_eq!(
                decide(false, Outcome::Unknown, main, true),
                (false, false, false)
            );
        }
    }

    #[test]
    fn a_cached_validation_short_circuits() {
        for main in [false, true] {
            assert_eq!(
                decide(true, Outcome::Available, main, false),
                (true, false, false)
            );
        }
    }

    #[test]
    fn the_main_thread_never_validates_inline_and_reports_the_last_strict_outcome() {
        assert_eq!(
            decide(true, Outcome::Unknown, true, false),
            (true, true, false)
        );
        assert_eq!(
            decide(true, Outcome::Available, true, false),
            (true, false, false)
        );
        assert_eq!(
            decide(true, Outcome::Failed, true, true),
            (false, true, false)
        );
    }

    #[test]
    fn other_threads_take_the_strict_answer() {
        assert_eq!(
            decide(true, Outcome::Unknown, false, true),
            (true, false, true)
        );
        assert_eq!(
            decide(true, Outcome::Failed, false, false),
            (false, false, true)
        );
    }

    #[test]
    fn revocation_discards_cached_success_and_late_replies_from_the_prior_grant() {
        let mut state = Validation::default();
        let old = state.generation;
        assert!(state.finish(old, true));
        state.revoke();
        assert!(!state.finish(old, true));
        assert!(state.outcome == Outcome::Unknown);
        assert!(state.last_attempt.is_none());
        assert!(!state.finish(state.generation, false));
        assert!(state.outcome == Outcome::Failed);
        assert!(state.finish(state.generation, true));
        assert!(state.finish(state.generation, false));
        assert!(state.outcome == Outcome::Available);
    }

    #[test]
    fn the_query_timeout_fits_inside_the_retry_backoff() {
        assert!(TIMEOUT < RETRY_INTERVAL);
    }
}
