//! Tells a late Studio stop that is slow from one that is stuck.
//!
//! A stop whose tracks are still finishing at the stop limit is waited for.
//! That wait is only worth its time while the tracks are getting somewhere,
//! so the stop path reports what it does here and the waiter gives up once
//! nothing has moved for a while.

use crate::{AudioFrame, AudioMuxer, Muxer, TaskPool, output_pipeline::HealthSender};
use cap_enc_ffmpeg::StorageCall;
use cap_media_info::{AudioInfo, VideoInfo};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const UNCHANGED_SAMPLES_FOR_A_STALL: u32 = 2;
/// In a folder with more files than this, only the newest are read one by
/// one: older segments are closed, and their listed size is final.
const FILES_READ_PER_FOLDER: usize = 16;

/// What the tracks of one recording have done on their way to a stop.
#[derive(Clone, Debug, Default)]
pub(crate) struct StopProgress(Arc<Inner>);

#[derive(Debug, Default)]
struct Inner {
    steps: AtomicU64,
    storage_stages: AtomicU32,
    packets: Mutex<Vec<Arc<AtomicU64>>>,
    storage_calls: Mutex<Vec<StorageCall>>,
    storage_held: Mutex<Vec<(String, Duration)>>,
    tracks_finished: AtomicBool,
    stop_began: AtomicBool,
}

/// Held while a track's finish writes out what its encoder still holds and
/// then waits on storage (trailer, segment bookkeeping, fsync, manifest). A
/// file held open by a scan moves nothing in that time, on disk or in the
/// process, so the track counts as alive for as long as one of these exists.
pub(crate) struct StorageStage {
    progress: StopProgress,
    label: String,
    started: Instant,
}

impl Drop for StorageStage {
    fn drop(&mut self) {
        self.progress
            .0
            .storage_held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((std::mem::take(&mut self.label), self.started.elapsed()));
        self.progress
            .0
            .storage_stages
            .fetch_sub(1, Ordering::AcqRel);
        self.progress.step();
    }
}

impl StopProgress {
    /// Counts every packet `written` gains as progress.
    pub(crate) fn watch_packets(&self, written: Arc<AtomicU64>) {
        self.0
            .packets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(written);
    }

    /// Counts a write `call` reports as not returned yet as progress: the
    /// encoder making it is waiting on storage, not stuck.
    pub(crate) fn watch_storage_calls(&self, call: StorageCall) {
        self.0
            .storage_calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
    }

    pub(crate) fn step(&self) {
        self.0.steps.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn storage_stage(&self, label: &str) -> StorageStage {
        self.0.storage_stages.fetch_add(1, Ordering::AcqRel);
        StorageStage {
            progress: self.clone(),
            label: label.to_string(),
            started: Instant::now(),
        }
    }

    /// From here on, an audio frame a track still muxes counts as progress.
    pub(crate) fn stop_began(&self) {
        self.0.stop_began.store(true, Ordering::Release);
    }

    pub(crate) fn tracks_finished(&self) {
        self.0.tracks_finished.store(true, Ordering::Release);
    }

    fn are_tracks_finished(&self) -> bool {
        self.0.tracks_finished.load(Ordering::Acquire)
    }

    fn sample(&self) -> InProcess {
        InProcess {
            packets: self
                .0
                .packets
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .map(|written| written.load(Ordering::Relaxed))
                .sum(),
            steps: self.0.steps.load(Ordering::Acquire),
            in_storage_stage: self.0.storage_stages.load(Ordering::Acquire) > 0,
            in_storage_call: self
                .0
                .storage_calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(StorageCall::in_progress),
        }
    }

    fn storage_held(&self) -> Vec<(String, Duration)> {
        self.0
            .storage_held
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether any muxer of the recording reports here. One whose muxers do
    /// not (a recording that is not written as segments) cannot show that it
    /// is waiting on storage, so it is never judged.
    fn has_sources(&self) -> bool {
        !self
            .0
            .packets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
            || !self
                .0
                .storage_calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
    }

    /// Resolves once the tracks have shown no progress for `window`. Stays
    /// pending for good once they finish, when no muxer reports here, and
    /// when it cannot watch.
    pub(crate) async fn stalled(&self, recording_dir: PathBuf, window: Duration) {
        if !self.has_sources() {
            return std::future::pending::<()>().await;
        }
        let (stalled_tx, stalled_rx) = tokio::sync::oneshot::channel();
        let progress = self.clone();
        let watcher = std::thread::Builder::new()
            .name("studio-stop-progress".to_string())
            .spawn(move || watch(&progress, &recording_dir, window, stalled_tx));
        if let Err(error) = watcher {
            tracing::warn!(%error, "Could not watch the progress of a late Studio stop");
        } else if stalled_rx.await.is_ok() {
            return;
        }
        std::future::pending::<()>().await;
    }
}

/// Reports the finish of the muxer it wraps as a storage stage, a frame it
/// is still writing as a write in flight, and the frames it muxes once the
/// stop has begun as steps. The audio muxers write on the thread that calls
/// them, so a write or a finish held by storage has no limit of its own, and
/// what a track still drains after the stop reaches the folder only once per
/// fragment.
pub(crate) struct StopReportingMuxer<M> {
    inner: M,
    progress: StopProgress,
    write: StorageCall,
    label: String,
}

impl<M: Muxer> Muxer for StopReportingMuxer<M>
where
    M::Config: Send,
{
    type Config = (M::Config, StopProgress);

    async fn setup(
        (config, progress): Self::Config,
        output_path: PathBuf,
        video_config: Option<VideoInfo>,
        audio_config: Option<AudioInfo>,
        pause_flag: Arc<AtomicBool>,
        tasks: &mut TaskPool,
    ) -> anyhow::Result<Self> {
        let label = output_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let inner = M::setup(
            config,
            output_path,
            video_config,
            audio_config,
            pause_flag,
            tasks,
        )
        .await?;
        let write = StorageCall::default();
        progress.watch_storage_calls(write.clone());
        Ok(Self {
            inner,
            progress,
            write,
            label,
        })
    }

    fn stop(&mut self) {
        self.inner.stop();
    }

    fn finish(&mut self, timestamp: Duration) -> anyhow::Result<anyhow::Result<()>> {
        let _storage_stage = self.progress.storage_stage(&self.label);
        self.inner.finish(timestamp)
    }

    fn set_health_sender(&mut self, tx: HealthSender) {
        self.inner.set_health_sender(tx);
    }
}

impl<M: AudioMuxer> AudioMuxer for StopReportingMuxer<M>
where
    M::Config: Send,
{
    fn send_audio_frame(&mut self, frame: AudioFrame, timestamp: Duration) -> anyhow::Result<()> {
        self.write.set(true);
        let sent = self.inner.send_audio_frame(frame, timestamp);
        self.write.set(false);
        if self.progress.0.stop_began.load(Ordering::Relaxed) {
            self.progress.step();
        }
        sent
    }
}

/// Samples until the tracks stall or finish, or until nobody waits for the
/// answer. Runs on its own thread: reading the folder can block behind the
/// same file scans that hold the tracks up.
fn watch(
    progress: &StopProgress,
    recording_dir: &Path,
    window: Duration,
    stalled_tx: tokio::sync::oneshot::Sender<()>,
) {
    let mut detector = StallDetector::new(window, Instant::now());
    let outcome = loop {
        if progress.are_tracks_finished() {
            break "finished";
        }
        if stalled_tx.is_closed() {
            break "abandoned";
        }
        let folder = FolderSample::read(recording_dir);
        if detector.observe(Instant::now(), progress.sample(), folder) {
            break "stalled";
        }
        std::thread::sleep(SAMPLE_INTERVAL);
    };
    let quiet = detector.finish(Instant::now());
    tracing::info!(
        path = %recording_dir.display(),
        outcome,
        samples = quiet.samples,
        folder_unknown = quiet.folder_unknown,
        storage_call_samples = quiet.storage_call_samples,
        longest_quiet_ms = quiet.overall.as_millis() as u64,
        longest_quiet_outside_storage_stages_ms = quiet.outside_storage_stages.as_millis() as u64,
        longest_quiet_packets_ms = quiet.packets.as_millis() as u64,
        longest_quiet_steps_ms = quiet.steps.as_millis() as u64,
        longest_quiet_folder_ms = quiet.folder.as_millis() as u64,
        storage_stages = ?progress.storage_held(),
        "Late Studio stop progress"
    );
    if outcome == "stalled" {
        tracing::warn!(
            path = %recording_dir.display(),
            window_ms = window.as_millis() as u64,
            "Studio tracks showed no progress; no longer waiting for them"
        );
        let _ = stalled_tx.send(());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct InProcess {
    packets: u64,
    steps: u64,
    in_storage_stage: bool,
    in_storage_call: bool,
}

impl InProcess {
    fn waits_on_storage(&self) -> bool {
        self.in_storage_stage || self.in_storage_call
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FolderSample {
    files: u64,
    bytes: u64,
    newest_modified: Option<SystemTime>,
}

impl FolderSample {
    /// `None` when the folder could not be read: its state is unknown, which
    /// is not the same as unchanged.
    fn read(dir: &Path) -> Option<Self> {
        let mut sample = Self {
            files: 0,
            bytes: 0,
            newest_modified: None,
        };
        sample.add_folder(dir).ok()?;
        Some(sample)
    }

    fn add_folder(&mut self, dir: &Path) -> std::io::Result<()> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let listed = entry.metadata()?;
            if listed.is_dir() {
                self.add_folder(&entry.path())?;
            } else {
                files.push((entry.path(), listed));
            }
        }
        // A listing reports the size a file had when it was last closed, so a
        // file still being written is read on its own. Only the newest files
        // of a folder can still be open.
        files.sort_by_key(|(_, listed)| std::cmp::Reverse(listed.created().ok()));
        for (index, (path, listed)) in files.into_iter().enumerate() {
            let metadata = if index < FILES_READ_PER_FOLDER {
                match std::fs::metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            } else {
                listed
            };
            self.files += 1;
            self.bytes += metadata.len();
            self.newest_modified = self.newest_modified.max(metadata.modified().ok());
        }
        Ok(())
    }
}

/// The longest stretches without progress one watch saw, by source.
#[derive(Clone, Copy, Debug, Default)]
struct QuietGaps {
    samples: u32,
    folder_unknown: u32,
    storage_call_samples: u32,
    overall: Duration,
    outside_storage_stages: Duration,
    packets: Duration,
    steps: Duration,
    folder: Duration,
}

struct Quiet {
    since: Instant,
    longest: Duration,
}

impl Quiet {
    fn new(at: Instant) -> Self {
        Self {
            since: at,
            longest: Duration::ZERO,
        }
    }

    fn close(&mut self, at: Instant) {
        self.longest = self.longest.max(at.saturating_duration_since(self.since));
    }

    fn moved(&mut self, at: Instant) {
        self.close(at);
        self.since = at;
    }
}

/// Decides a stall from samples. A stall takes a full window in which every
/// source was sampled and none moved, confirmed by at least
/// [`UNCHANGED_SAMPLES_FOR_A_STALL`] samples in a row equal to the one before
/// them. A sample that could not read the folder confirms nothing.
struct StallDetector {
    window: Duration,
    last: Option<(InProcess, FolderSample)>,
    unchanged: u32,
    overall: Quiet,
    outside_storage_stages: Quiet,
    packets: Quiet,
    steps: Quiet,
    folder: Quiet,
    samples: u32,
    folder_unknown: u32,
    storage_call_samples: u32,
    last_in_process: InProcess,
}

impl StallDetector {
    fn new(window: Duration, at: Instant) -> Self {
        Self {
            window,
            last: None,
            unchanged: 0,
            overall: Quiet::new(at),
            outside_storage_stages: Quiet::new(at),
            packets: Quiet::new(at),
            steps: Quiet::new(at),
            folder: Quiet::new(at),
            samples: 0,
            folder_unknown: 0,
            storage_call_samples: 0,
            last_in_process: InProcess::default(),
        }
    }

    fn observe(
        &mut self,
        at: Instant,
        in_process: InProcess,
        folder: Option<FolderSample>,
    ) -> bool {
        self.samples += 1;
        let first = self.samples == 1;
        let packets_moved = !first && in_process.packets != self.last_in_process.packets;
        let steps_moved = !first && in_process.steps != self.last_in_process.steps;
        self.last_in_process = in_process;
        if packets_moved {
            self.packets.moved(at);
        }
        if steps_moved {
            self.steps.moved(at);
        }
        let folder_moved = match (folder, &self.last) {
            (Some(folder), Some((_, last))) => folder != *last,
            _ => false,
        };
        if folder_moved {
            self.folder.moved(at);
        }
        if packets_moved || steps_moved || folder_moved {
            self.outside_storage_stages.moved(at);
        }
        if in_process.in_storage_call {
            self.storage_call_samples += 1;
        }
        if packets_moved || steps_moved || folder_moved || in_process.waits_on_storage() {
            self.overall.moved(at);
            self.unchanged = 0;
        }

        let Some(folder) = folder else {
            self.folder_unknown += 1;
            return false;
        };
        let unchanged = self.last.replace((in_process, folder)) == Some((in_process, folder))
            && !in_process.waits_on_storage();
        if !unchanged {
            self.unchanged = 0;
            return false;
        }
        self.unchanged += 1;
        self.unchanged >= UNCHANGED_SAMPLES_FOR_A_STALL
            && at.saturating_duration_since(self.overall.since) >= self.window
    }

    fn finish(mut self, at: Instant) -> QuietGaps {
        for quiet in [
            &mut self.overall,
            &mut self.outside_storage_stages,
            &mut self.packets,
            &mut self.steps,
            &mut self.folder,
        ] {
            quiet.close(at);
        }
        QuietGaps {
            samples: self.samples,
            folder_unknown: self.folder_unknown,
            storage_call_samples: self.storage_call_samples,
            overall: self.overall.longest,
            outside_storage_stages: self.outside_storage_stages.longest,
            packets: self.packets.longest,
            steps: self.steps.longest,
            folder: self.folder.longest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Duration = Duration::from_secs(10);

    fn folder(bytes: u64) -> Option<FolderSample> {
        Some(FolderSample {
            files: 3,
            bytes,
            newest_modified: None,
        })
    }

    fn in_process(packets: u64, steps: u64) -> InProcess {
        InProcess {
            packets,
            steps,
            in_storage_stage: false,
            in_storage_call: false,
        }
    }

    fn seconds(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn late_stop_stalls_after_a_window_in_which_nothing_moved() {
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        for second in 0..10 {
            assert!(
                !detector.observe(seconds(start, second), in_process(7, 1), folder(100)),
                "stalled after {second} s"
            );
        }
        assert!(detector.observe(seconds(start, 10), in_process(7, 1), folder(100)));
    }

    #[test]
    fn late_stop_stays_alive_while_any_one_source_moves() {
        type Step = fn(u64) -> (InProcess, Option<FolderSample>);
        let sources: [Step; 5] = [
            |second| (in_process(second, 0), folder(100)),
            |second| (in_process(0, second / 5), folder(100)),
            |second| (in_process(0, 0), folder(100 + second / 8)),
            |_| {
                (
                    InProcess {
                        in_storage_stage: true,
                        ..in_process(0, 0)
                    },
                    folder(100),
                )
            },
            |_| {
                (
                    InProcess {
                        in_storage_call: true,
                        ..in_process(0, 0)
                    },
                    folder(100),
                )
            },
        ];
        for source in sources {
            let start = Instant::now();
            let mut detector = StallDetector::new(WINDOW, start);
            for second in 0..600 {
                let (in_process, folder) = source(second);
                assert!(!detector.observe(seconds(start, second), in_process, folder));
            }
        }
    }

    #[test]
    fn late_stop_is_not_stalled_by_one_late_sample() {
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        assert!(!detector.observe(start, in_process(7, 1), folder(100)));
        assert!(!detector.observe(seconds(start, 45), in_process(7, 1), folder(100)));
        assert!(detector.observe(seconds(start, 46), in_process(7, 1), folder(100)));
    }

    #[test]
    fn late_stop_is_not_stalled_while_the_folder_cannot_be_read() {
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        assert!(!detector.observe(start, in_process(7, 1), folder(100)));
        for second in 1..300 {
            assert!(!detector.observe(seconds(start, second), in_process(7, 1), None));
        }
        assert!(!detector.observe(seconds(start, 300), in_process(7, 1), folder(100)));
        assert!(detector.observe(seconds(start, 301), in_process(7, 1), folder(100)));
        assert_eq!(detector.finish(seconds(start, 301)).folder_unknown, 299);
    }

    #[test]
    fn late_stop_counts_what_changed_while_the_folder_could_not_be_read() {
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        assert!(!detector.observe(start, in_process(7, 1), folder(100)));
        for second in 1..30 {
            assert!(!detector.observe(seconds(start, second), in_process(7, 1), None));
        }
        assert!(!detector.observe(seconds(start, 30), in_process(7, 1), folder(101)));
        assert!(!detector.observe(seconds(start, 31), in_process(7, 1), folder(101)));
        for second in 32..40 {
            assert!(!detector.observe(seconds(start, second), in_process(7, 1), folder(101)));
        }
        assert!(detector.observe(seconds(start, 40), in_process(7, 1), folder(101)));
    }

    #[test]
    fn late_stop_restarts_its_window_when_a_storage_stage_ends() {
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        let held = InProcess {
            in_storage_stage: true,
            ..in_process(7, 1)
        };
        for second in 0..100 {
            assert!(!detector.observe(seconds(start, second), held, folder(100)));
        }
        for second in 100..109 {
            assert!(!detector.observe(seconds(start, second), in_process(7, 2), folder(100)));
        }
        assert!(detector.observe(seconds(start, 110), in_process(7, 2), folder(100)));
        let quiet = detector.finish(seconds(start, 110));
        assert_eq!(quiet.overall, Duration::from_secs(10));
        assert_eq!(quiet.outside_storage_stages, Duration::from_secs(100));
    }

    #[test]
    fn late_stop_storage_stage_counts_until_it_is_dropped() {
        let progress = StopProgress::default();
        let written = Arc::new(AtomicU64::new(4));
        progress.watch_packets(written.clone());
        assert_eq!(progress.sample(), in_process(4, 0));
        let stage = progress.storage_stage("test");
        written.fetch_add(2, Ordering::Relaxed);
        assert_eq!(
            progress.sample(),
            InProcess {
                in_storage_stage: true,
                ..in_process(6, 0)
            }
        );
        drop(stage);
        assert_eq!(progress.sample(), in_process(6, 1));
        assert_eq!(progress.storage_held().len(), 1);
    }

    #[test]
    fn late_stop_write_that_has_not_returned_counts_until_it_returns() {
        let progress = StopProgress::default();
        let call = StorageCall::default();
        progress.watch_storage_calls(call.clone());
        assert!(!progress.sample().waits_on_storage());

        call.set(true);
        assert!(progress.sample().in_storage_call);
        let start = Instant::now();
        let mut detector = StallDetector::new(WINDOW, start);
        for second in 0..60 {
            assert!(!detector.observe(seconds(start, second), progress.sample(), folder(100)));
        }

        call.set(false);
        for second in 60..69 {
            assert!(!detector.observe(seconds(start, second), progress.sample(), folder(100)));
        }
        assert!(detector.observe(seconds(start, 69), progress.sample(), folder(100)));
        assert_eq!(detector.finish(seconds(start, 69)).storage_call_samples, 60);
    }

    #[test]
    fn late_stop_folder_sample_sees_bytes_written_to_an_open_file() {
        use std::io::Write as _;

        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("content/segments/segment-0/display");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("init.mp4"), [0u8; 10]).unwrap();
        let mut open = std::fs::File::create(nested.join("segment_000.m4s")).unwrap();
        let before = FolderSample::read(temp.path()).unwrap();
        assert_eq!((before.files, before.bytes), (2, 10));

        open.write_all(&[0u8; 4096]).unwrap();
        open.flush().unwrap();
        let after = FolderSample::read(temp.path()).unwrap();
        assert_eq!((after.files, after.bytes), (2, 4106));
        assert_ne!(before, after);

        assert!(FolderSample::read(&temp.path().join("missing")).is_none());
    }

    #[derive(Default)]
    struct Calls {
        stops: AtomicU32,
        finishes: AtomicU32,
        health_senders: AtomicU32,
        audio_frames: AtomicU32,
        frames_seen_as_a_write_in_flight: AtomicU32,
        progress: StopProgress,
    }

    struct CountingMuxer(Arc<Calls>);

    impl Muxer for CountingMuxer {
        type Config = Arc<Calls>;

        async fn setup(
            calls: Self::Config,
            _: PathBuf,
            _: Option<VideoInfo>,
            _: Option<AudioInfo>,
            _: Arc<AtomicBool>,
            _: &mut TaskPool,
        ) -> anyhow::Result<Self> {
            Ok(Self(calls))
        }

        fn stop(&mut self) {
            self.0.stops.fetch_add(1, Ordering::Relaxed);
        }

        fn finish(&mut self, _: Duration) -> anyhow::Result<anyhow::Result<()>> {
            self.0.finishes.fetch_add(1, Ordering::Relaxed);
            Ok(Ok(()))
        }

        fn set_health_sender(&mut self, _: HealthSender) {
            self.0.health_senders.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl AudioMuxer for CountingMuxer {
        fn send_audio_frame(&mut self, _: AudioFrame, _: Duration) -> anyhow::Result<()> {
            self.0.audio_frames.fetch_add(1, Ordering::Relaxed);
            if self.0.progress.sample().in_storage_call {
                self.0
                    .frames_seen_as_a_write_in_flight
                    .fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn late_stop_reporting_muxer_forwards_every_call_and_steps_only_once_the_stop_began() {
        let progress = StopProgress::default();
        let calls = Arc::new(Calls {
            progress: progress.clone(),
            ..Default::default()
        });
        let mut muxer = StopReportingMuxer::<CountingMuxer>::setup(
            (calls.clone(), progress.clone()),
            PathBuf::from("content/segments/segment-0/audio-input.m4a"),
            None,
            None,
            Arc::new(AtomicBool::new(false)),
            &mut TaskPool::default(),
        )
        .await
        .unwrap();
        let frame = || {
            AudioFrame::new(
                ffmpeg::frame::Audio::empty(),
                cap_timestamp::Timestamp::Instant(Instant::now()),
            )
        };

        muxer.set_health_sender(tokio::sync::mpsc::channel(1).0);
        muxer.send_audio_frame(frame(), Duration::ZERO).unwrap();
        muxer.send_audio_frame(frame(), Duration::ZERO).unwrap();
        assert_eq!(progress.sample(), in_process(0, 0));

        progress.stop_began();
        muxer.send_audio_frame(frame(), Duration::ZERO).unwrap();
        assert_eq!(progress.sample(), in_process(0, 1));

        muxer.stop();
        muxer.finish(Duration::ZERO).unwrap().unwrap();
        assert_eq!(progress.sample(), in_process(0, 2));
        assert_eq!(progress.storage_held()[0].0, "audio-input.m4a");

        assert_eq!(calls.stops.load(Ordering::Relaxed), 1);
        assert_eq!(calls.finishes.load(Ordering::Relaxed), 1);
        assert_eq!(calls.health_senders.load(Ordering::Relaxed), 1);
        assert_eq!(calls.audio_frames.load(Ordering::Relaxed), 3);
        assert_eq!(
            calls
                .frames_seen_as_a_write_in_flight
                .load(Ordering::Relaxed),
            3,
            "a frame being written counts as a write in flight, before and after the stop began"
        );
        assert!(!progress.sample().in_storage_call);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_stop_watch_reports_a_stall_and_ends_when_the_tracks_finish() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("display.mp4"), [0u8; 10]).unwrap();

        let unwatched = StopProgress::default();
        assert!(
            tokio::time::timeout(
                Duration::from_secs(5),
                unwatched.stalled(temp.path().to_path_buf(), Duration::from_secs(2)),
            )
            .await
            .is_err(),
            "a recording whose muxers report nothing must never be reported as stalled"
        );

        let stuck = StopProgress::default();
        stuck.watch_packets(Arc::new(AtomicU64::new(0)));
        tokio::time::timeout(
            Duration::from_secs(30),
            stuck.stalled(temp.path().to_path_buf(), Duration::from_secs(2)),
        )
        .await
        .expect("a track that never moves must be reported as stalled");

        let finishing = StopProgress::default();
        let written = Arc::new(AtomicU64::new(0));
        finishing.watch_packets(written.clone());
        let feeder = std::thread::spawn({
            let finishing = finishing.clone();
            move || {
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(250));
                    written.fetch_add(1, Ordering::Relaxed);
                }
                finishing.tracks_finished();
            }
        });
        assert!(
            tokio::time::timeout(
                Duration::from_secs(6),
                finishing.stalled(temp.path().to_path_buf(), Duration::from_secs(2)),
            )
            .await
            .is_err(),
            "a track that keeps writing and then finishes must never be reported as stalled"
        );
        feeder.join().unwrap();
    }
}
