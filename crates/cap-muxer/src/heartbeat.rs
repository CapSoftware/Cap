//! Protected recording's writer reports that it is alive while it has work:
//! a frame taken from the queue, or the files being finished. It is silent
//! while it waits for input, when the parent's writes never block. A frozen
//! process reports nothing.
//!
//! A live process can still be stuck: a write to a volume that stopped
//! answering, or a muxer that never returns. So it reports only while its
//! work moves: a frame younger than the work limit, or one whose output files
//! grew within the work limit (a slow disk). On a frame with neither it says
//! so and exits, and the parent replaces it as it would a crashed writer,
//! whether or not its own writes have backed up yet.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// A frame busy this long has its output files checked for growth.
const PROBE_AFTER: Duration = Duration::from_millis(500);
const PROBE_EVERY: Duration = Duration::from_millis(250);

/// A segment being made durable counts as work moving for at least this long,
/// and for as long as its bytes take at `SYNC_FLOOR_RATE`. Past that the
/// writer is held to the work limit again, so a volume that stopped answering
/// mid-sync still ends the writer.
const SYNC_FLOOR_WINDOW: Duration = Duration::from_secs(10);
/// Half the slowest disk a take must survive (0.25 MB/s).
const SYNC_FLOOR_RATE: u64 = 128 * 1024;

/// Starts a named thread running the work; false if it could not.
type SpawnThread<'a> = dyn Fn(&str, Box<dyn FnOnce() + Send>) -> bool + 'a;

pub(crate) struct Heartbeat {
    epoch: Instant,
    /// When the current frame was taken, in nanoseconds after `epoch` plus
    /// one; zero while waiting for input.
    busy_since: AtomicU64,
    /// When the output files last grew, in the same units; zero before then.
    grew_at: AtomicU64,
    /// The longest the current frame has gone without its output growing,
    /// in nanoseconds, for the slow write log line.
    longest_still: AtomicU64,
    /// Until when a segment sync counts as work moving, in the same units;
    /// zero while none runs.
    sync_until: AtomicU64,
    output: Mutex<Option<PathBuf>>,
    limit: Duration,
}

/// What the heartbeat says on one tick.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Quiet,
    Alive,
    Stuck(Duration),
}

/// A segment sync in progress; dropping it ends the window and counts as
/// output growth.
pub(crate) struct SyncWindow(Arc<Heartbeat>);

impl Drop for SyncWindow {
    fn drop(&mut self) {
        self.0.sync_until.store(0, Ordering::Release);
        self.0.grew_at.store(self.0.now(), Ordering::Release);
    }
}

fn sync_window(bytes: u64) -> Duration {
    SYNC_FLOOR_WINDOW.max(Duration::from_secs(bytes / SYNC_FLOOR_RATE))
}

impl Heartbeat {
    /// Starts reporting when the parent asked for it, with the work limit it
    /// gave.
    pub(crate) fn start() -> Option<Arc<Self>> {
        let limit = std::env::var(cap_muxer_protocol::HEARTBEAT_ENV)
            .ok()?
            .parse::<u64>()
            .ok()
            .filter(|ms| *ms > 0)
            .unwrap_or(cap_muxer_protocol::WORK_LIMIT_MS);
        Self::start_with(Duration::from_millis(limit), &|name, work| {
            std::thread::Builder::new()
                .name(name.to_string())
                .spawn(work)
                .is_ok()
        })
    }

    fn start_with(limit: Duration, spawn: &SpawnThread<'_>) -> Option<Arc<Self>> {
        let heartbeat = Arc::new(Self {
            epoch: Instant::now(),
            busy_since: AtomicU64::new(1),
            grew_at: AtomicU64::new(0),
            longest_still: AtomicU64::new(0),
            sync_until: AtomicU64::new(0),
            output: Mutex::new(None),
            limit,
        });
        let beat = Arc::clone(&heartbeat);
        if !spawn("cap-muxer-heartbeat", Box::new(move || beat.beat())) {
            return None;
        }
        // Checking the files can block on a volume that stopped answering;
        // only this thread waits then, and the beat stops at the work limit.
        // Without it the beat stays truthful, and a slow write just gets no
        // credit for growing output.
        let probe = Arc::clone(&heartbeat);
        if !spawn("cap-muxer-progress", Box::new(move || probe.probe())) {
            crate::report(format_args!(
                "cap-muxer could not start its progress check; slow writes get no credit"
            ));
        }
        Some(heartbeat)
    }

    fn now(&self) -> u64 {
        u64::try_from(self.epoch.elapsed().as_nanos())
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1)
    }

    fn verdict(&self, now: u64) -> Verdict {
        if now < self.sync_until.load(Ordering::Acquire) {
            return Verdict::Alive;
        }
        let since = self.busy_since.load(Ordering::Acquire);
        let grew_at = self.grew_at.load(Ordering::Acquire);
        match still_for(since, grew_at, now) {
            None => Verdict::Quiet,
            Some(still) => {
                let nanos = u64::try_from(still.as_nanos()).unwrap_or(u64::MAX);
                self.longest_still.fetch_max(nanos, Ordering::AcqRel);
                if still < self.limit {
                    Verdict::Alive
                } else {
                    Verdict::Stuck(still)
                }
            }
        }
    }

    fn beat(&self) {
        let every = Duration::from_millis(cap_muxer_protocol::HEARTBEAT_EVERY_MS);
        loop {
            std::thread::sleep(every);
            match self.verdict(self.now()) {
                Verdict::Alive => {
                    crate::report(format_args!("{}", cap_muxer_protocol::HEARTBEAT));
                }
                Verdict::Stuck(still) => {
                    crate::report(format_args!(
                        "cap-muxer stuck on one frame: no output for {} ms; exiting",
                        still.as_millis()
                    ));
                    // The stuck thread may hold locks an orderly exit would
                    // wait on.
                    unsafe { libc::_exit(i32::from(crate::EXIT_STUCK)) };
                }
                Verdict::Quiet => {}
            }
        }
    }

    /// Opens the window in which making `bytes` of a closed segment durable
    /// counts as work moving; it closes when the returned value drops.
    pub(crate) fn syncing(heartbeat: &Option<Arc<Self>>, bytes: u64) -> Option<SyncWindow> {
        let heartbeat = heartbeat.as_ref()?;
        let window = u64::try_from(sync_window(bytes).as_nanos()).unwrap_or(u64::MAX);
        heartbeat
            .sync_until
            .store(heartbeat.now().saturating_add(window), Ordering::Release);
        Some(SyncWindow(Arc::clone(heartbeat)))
    }

    fn probe(&self) {
        let mut last = None;
        loop {
            std::thread::sleep(PROBE_EVERY);
            let since = self.busy_since.load(Ordering::Acquire);
            let busy = still_for(since, 0, self.now());
            if busy.is_none_or(|busy| busy < PROBE_AFTER) {
                continue;
            }
            let Some(directory) = self.output.lock().ok().and_then(|output| output.clone()) else {
                continue;
            };
            let size = output_size(&directory);
            if last.is_some() && size != last {
                self.grew_at.store(self.now(), Ordering::Release);
            }
            last = size;
        }
    }

    pub(crate) fn set_output(heartbeat: &Option<Arc<Self>>, directory: &Path) {
        if let Some(heartbeat) = heartbeat
            && let Ok(mut output) = heartbeat.output.lock()
        {
            *output = Some(directory.to_path_buf());
        }
    }

    pub(crate) fn set_busy(heartbeat: &Option<Arc<Self>>, busy: bool) {
        if let Some(heartbeat) = heartbeat {
            let since = if busy { heartbeat.now() } else { 0 };
            if busy {
                heartbeat.longest_still.store(0, Ordering::Release);
            }
            heartbeat.busy_since.store(since, Ordering::Release);
        }
    }

    /// Reports a frame or flush that kept the writer busy for over a second,
    /// so a slow output disk shows in the log.
    pub(crate) fn note_slow(heartbeat: &Option<Arc<Self>>, what: &str) {
        let Some(heartbeat) = heartbeat else {
            return;
        };
        let since = heartbeat.busy_since.load(Ordering::Acquire);
        if let Some(busy) = still_for(since, 0, heartbeat.now())
            && busy >= Duration::from_secs(1)
        {
            let still = heartbeat.longest_still.load(Ordering::Acquire) / 1_000_000;
            crate::report(format_args!(
                "cap-muxer slow {what}: {} ms, at most {still} ms without output",
                busy.as_millis()
            ));
        }
    }
}

/// How long the current frame has gone without its output growing: since it
/// was taken, or since the output last grew while it was being written.
/// `None` while waiting for input. Times are nanoseconds plus one; zero means
/// never.
fn still_for(busy_since: u64, grew_at: u64, now: u64) -> Option<Duration> {
    if busy_since == 0 {
        return None;
    }
    Some(Duration::from_nanos(
        now.saturating_sub(busy_since.max(grew_at)),
    ))
}

/// The output directory's file count, plus the bytes of the files that can
/// still grow: the init segment and the `.tmp` file being written (segments
/// and manifests are renamed when closed). Closed segments are only counted,
/// so a long take on a network volume costs a few stats per check. Sizes are
/// read through each file, as Windows lists a file still open for writing
/// with its old size.
fn output_size(directory: &Path) -> Option<u64> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(directory).ok()?.flatten() {
        total = total.saturating_add(1);
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".tmp") || name.starts_with("init") {
            let length = std::fs::metadata(entry.path()).map_or(0, |metadata| metadata.len());
            total = total.saturating_add(length);
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn a_waiting_writer_is_never_still() {
        assert_eq!(still_for(0, 0, 500 * MS), None);
        assert_eq!(still_for(0, 400 * MS, 500 * MS), None);
    }

    #[test]
    fn a_frame_counts_from_when_it_was_taken() {
        assert_eq!(
            still_for(100 * MS, 0, 400 * MS),
            Some(Duration::from_millis(300))
        );
    }

    #[test]
    fn output_growth_during_the_frame_restarts_the_count() {
        assert_eq!(
            still_for(100 * MS, 350 * MS, 400 * MS),
            Some(Duration::from_millis(50))
        );
    }

    #[test]
    fn growth_before_the_frame_does_not_count() {
        assert_eq!(
            still_for(300 * MS, 100 * MS, 400 * MS),
            Some(Duration::from_millis(100))
        );
    }

    #[test]
    fn output_size_sees_new_files_and_growth() {
        let directory = tempfile::tempdir().unwrap();
        let empty = output_size(directory.path()).unwrap();
        let path = directory.path().join("segment_001.m4s.tmp");
        std::fs::write(&path, b"").unwrap();
        let created = output_size(directory.path()).unwrap();
        assert_ne!(created, empty);
        std::fs::write(&path, b"moov").unwrap();
        let grown = output_size(directory.path()).unwrap();
        assert_ne!(grown, created);
        std::fs::rename(&path, directory.path().join("segment_001.m4s")).unwrap();
        assert_ne!(
            output_size(directory.path()).unwrap(),
            grown,
            "a closed segment"
        );
        assert_eq!(output_size(&directory.path().join("missing")), None);
    }

    #[test]
    fn closed_segments_are_counted_not_read() {
        let directory = tempfile::tempdir().unwrap();
        let closed = directory.path().join("segment_001.m4s");
        std::fs::write(&closed, b"moof").unwrap();
        let before = output_size(directory.path()).unwrap();
        std::fs::write(&closed, b"moof and more").unwrap();
        assert_eq!(output_size(directory.path()).unwrap(), before);
    }

    #[test]
    fn a_failed_progress_check_leaves_a_truthful_heartbeat() {
        let spawned = Mutex::new(Vec::new());
        let heartbeat = Heartbeat::start_with(Duration::from_secs(6), &|name, _work| {
            spawned.lock().unwrap().push(name.to_string());
            name != "cap-muxer-progress"
        });
        let heartbeat = Some(heartbeat.expect("the writer keeps its heartbeat"));
        Heartbeat::set_busy(&heartbeat, false);
        let beat = heartbeat.as_ref().unwrap();
        assert_eq!(beat.busy_since.load(Ordering::Acquire), 0);
        assert_eq!(
            *spawned.lock().unwrap(),
            ["cap-muxer-heartbeat", "cap-muxer-progress"]
        );
    }

    #[test]
    fn a_writer_without_a_beat_has_no_heartbeat() {
        assert!(Heartbeat::start_with(Duration::from_secs(6), &|_, _| false).is_none());
    }

    #[test]
    fn a_sync_window_grows_with_the_bytes_at_the_floor_rate() {
        assert_eq!(sync_window(0), Duration::from_secs(10));
        assert_eq!(sync_window(1024 * 1024), Duration::from_secs(10));
        assert_eq!(sync_window(7 * 1024 * 1024), Duration::from_secs(56));
    }

    /// A heartbeat whose threads never start, so a test drives its clock.
    fn idle_heartbeat() -> Option<Arc<Heartbeat>> {
        Heartbeat::start_with(Duration::from_secs(6), &|_, _| true)
    }

    #[test]
    fn a_sync_counts_as_work_only_inside_its_window() {
        let heartbeat = idle_heartbeat();
        let beat = heartbeat.as_ref().unwrap();
        beat.busy_since.store(1, Ordering::Release);
        let late = 20_000 * MS;
        assert!(matches!(beat.verdict(late), Verdict::Stuck(_)));

        let window = Heartbeat::syncing(&heartbeat, 1024 * 1024).unwrap();
        let opened = beat.sync_until.load(Ordering::Acquire) - 10_000 * MS;
        assert_eq!(beat.verdict(opened + 9_000 * MS), Verdict::Alive);
        assert!(
            matches!(beat.verdict(opened + 10_000 * MS), Verdict::Stuck(_)),
            "a sync past its window is held to the work limit"
        );

        drop(window);
        assert_eq!(beat.sync_until.load(Ordering::Acquire), 0);
        let done = beat.grew_at.load(Ordering::Acquire);
        assert_eq!(
            beat.verdict(done + 5_000 * MS),
            Verdict::Alive,
            "a finished sync counts as output"
        );
    }
}
