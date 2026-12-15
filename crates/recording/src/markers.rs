use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread::JoinHandle,
    time::Instant,
};

use cap_project::TimelineMarker;
use cap_timestamp::Timestamps;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::RecordingStartGate;

/// Written beside the segments while a Studio recording runs, so crash
/// recovery keeps the markers a normal stop would have saved into the
/// project. Lives under `content/` because recovery stages that directory.
pub const RECORDING_MARKERS_FILE: &str = "content/markers.json";

/// One record per marker update, appended while recording and folded into
/// [`RECORDING_MARKERS_FILE`] when the last handle drops. Readers prefer it
/// so a crash keeps every complete record, ignoring a torn trailing one.
const RECORDING_MARKERS_JOURNAL: &str = "content/markers.journal";

/// A runaway key repeat must not grow the sidecar without bound.
const MAX_RECORDING_MARKERS: usize = 10_000;

/// A marker as captured: seconds since its segment's capture epoch, the
/// clock every track's start time is measured on, or `None` for a marker
/// pressed while paused, which belongs at the end of the segment before.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordedMarker {
    pub segment: u32,
    pub offset: Option<f64>,
}

#[derive(Serialize, Deserialize)]
struct MarkerFile {
    markers: Vec<RecordedMarker>,
}

#[derive(Serialize)]
struct MarkerFileRef<'a> {
    markers: &'a [RecordedMarker],
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum MarkerUpdate {
    Append { marker: RecordedMarker },
    Replace { markers: Vec<RecordedMarker> },
}

struct SegmentClock {
    segment: u32,
    start_time: Timestamps,
    start_gate: Option<RecordingStartGate>,
    paused_at: Option<Instant>,
}

struct State {
    segments: Vec<SegmentClock>,
    stopped_at: Option<Instant>,
    markers: Vec<RecordedMarker>,
    updates: Option<Sender<MarkerUpdate>>,
}

impl State {
    /// Placed by the clock that was running at `at`, not the current one: a
    /// press can reach here after a pause or resume it happened before.
    fn locate(&self, at: Instant) -> Option<RecordedMarker> {
        if self.stopped_at.is_some_and(|stopped| at >= stopped) {
            return None;
        }
        let clock = self
            .segments
            .iter()
            .rev()
            .find(|clock| clock.start_time.instant() <= at)
            .or_else(|| self.segments.first())?;
        if clock.paused_at.is_some_and(|paused| at >= paused) {
            return Some(RecordedMarker {
                segment: clock.segment,
                offset: None,
            });
        }
        let epoch =
            crate::studio_recording::pipeline_epoch(clock.start_time, clock.start_gate.as_ref())
                .instant();
        let offset = match at.checked_duration_since(epoch) {
            Some(elapsed) => elapsed.as_secs_f64(),
            None => -epoch.saturating_duration_since(at).as_secs_f64(),
        };
        Some(RecordedMarker {
            segment: clock.segment,
            offset: Some(offset),
        })
    }
}

struct Inner {
    state: Mutex<State>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let updates = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .updates
            .take();
        drop(updates);
        let handle = self
            .writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(handle) = handle
            && handle.join().is_err()
        {
            warn!("Recording marker writer stopped unexpectedly");
        }
    }
}

/// The marker log of one Studio recording. The actor moves its clock as
/// segments start and pause; the app adds markers without going through the
/// actor's mailbox, so a press during a slow pause or resume still lands at
/// the instant it happened. Nothing here touches the capture pipelines.
#[derive(Clone)]
pub struct RecordingMarkers(Arc<Inner>);

impl RecordingMarkers {
    pub(crate) fn new(recording_dir: Option<&Path>) -> Self {
        let (updates, writer) = match recording_dir {
            Some(dir) => match spawn_marker_writer(dir.to_path_buf()) {
                Ok((updates, handle)) => (Some(updates), Some(handle)),
                Err(error) => {
                    warn!(%error, "Could not start saving recording markers");
                    (None, None)
                }
            },
            None => (None, None),
        };
        Self(Arc::new(Inner {
            state: Mutex::new(State {
                segments: Vec::new(),
                stopped_at: None,
                markers: Vec::new(),
                updates,
            }),
            writer: Mutex::new(writer),
        }))
    }

    pub(crate) fn segment_started(
        &self,
        segment: u32,
        start_time: Timestamps,
        start_gate: Option<RecordingStartGate>,
    ) {
        self.lock().segments.push(SegmentClock {
            segment,
            start_time,
            start_gate,
            paused_at: None,
        });
    }

    pub(crate) fn segment_paused(&self, segment: u32) {
        let mut state = self.lock();
        if let Some(clock) = state.segments.last_mut()
            && clock.segment == segment
            && clock.paused_at.is_none()
        {
            clock.paused_at = Some(Instant::now());
        }
    }

    /// The segment was left out of the recording (its screen captured no
    /// frame) and the next segment takes its index. Markers pressed in it
    /// move to the end of the segment before, or go when it was the first.
    pub(crate) fn segment_dropped(&self, segment: u32) {
        let mut state = self.lock();
        state.segments.retain(|clock| clock.segment != segment);
        if !state.markers.iter().any(|marker| marker.segment == segment) {
            return;
        }
        let before = segment.checked_sub(1);
        state.markers = std::mem::take(&mut state.markers)
            .into_iter()
            .filter_map(|marker| {
                if marker.segment != segment {
                    return Some(marker);
                }
                before.map(|segment| RecordedMarker {
                    segment,
                    offset: None,
                })
            })
            .collect();
        if let Some(updates) = &state.updates {
            let update = MarkerUpdate::Replace {
                markers: state.markers.clone(),
            };
            if let Err(error) = updates.send(update) {
                warn!(%error, "Could not queue recording markers for saving");
            }
        }
    }

    pub(crate) fn stopped(&self) {
        self.lock().stopped_at.get_or_insert_with(Instant::now);
    }

    pub(crate) fn snapshot(&self) -> Vec<RecordedMarker> {
        self.lock().markers.clone()
    }

    pub fn count(&self) -> usize {
        self.lock().markers.len()
    }

    pub fn add(&self, at: Instant) -> Option<usize> {
        let mut state = self.lock();
        if state.markers.len() >= MAX_RECORDING_MARKERS {
            return None;
        }
        let marker = state.locate(at)?;
        state.markers.push(marker);
        let count = state.markers.len();
        if let Some(updates) = &state.updates
            && let Err(error) = updates.send(MarkerUpdate::Append { marker })
        {
            warn!(%error, "Could not queue recording marker for saving");
        }
        Some(count)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn spawn_marker_writer(
    recording_dir: PathBuf,
) -> std::io::Result<(Sender<MarkerUpdate>, JoinHandle<()>)> {
    let (updates, receiver) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("recording-markers".into())
        .spawn(move || run_marker_writer(recording_dir, receiver))?;
    #[cfg(test)]
    test_stats::THREADS_SPAWNED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok((updates, handle))
}

fn run_marker_writer(recording_dir: PathBuf, receiver: Receiver<MarkerUpdate>) {
    let markers_path = recording_dir.join(RECORDING_MARKERS_FILE);
    let journal_path = recording_dir.join(RECORDING_MARKERS_JOURNAL);
    let mut markers = Vec::new();
    let mut journal: Option<File> = None;
    let mut updated = false;

    while let Ok(first) = receiver.recv() {
        let mut batch = vec![first];
        let mut disconnected = false;
        loop {
            match receiver.try_recv() {
                Ok(update) => batch.push(update),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }

        let mut bytes = Vec::new();
        #[cfg(test)]
        let mut entries = 0usize;
        for update in batch {
            let Ok(encoded) = serde_json::to_vec(&update) else {
                warn!("Could not serialize recording marker update");
                continue;
            };
            #[cfg(test)]
            {
                entries += match &update {
                    MarkerUpdate::Append { .. } => 1,
                    MarkerUpdate::Replace { markers } => markers.len(),
                };
            }
            bytes.extend_from_slice(&encoded);
            bytes.push(b'\n');
            match update {
                MarkerUpdate::Append { marker } => markers.push(marker),
                MarkerUpdate::Replace {
                    markers: replacement,
                } => markers = replacement,
            }
        }

        if !bytes.is_empty() {
            updated = true;
            #[cfg(test)]
            test_stats::record(entries, bytes.len());
            write_marker_journal(&journal_path, &mut journal, &bytes);
        }
        if disconnected {
            break;
        }
    }

    if updated {
        drop(journal.take());
        if let Err(error) = write_marker_file(&markers_path, &markers) {
            warn!(%error, "Could not save recording markers");
        } else if let Err(error) = std::fs::remove_file(&journal_path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            warn!(%error, "Could not clear recording marker journal");
        }
    }
}

fn write_marker_journal(path: &Path, journal: &mut Option<File>, bytes: &[u8]) {
    if journal.is_none() {
        match File::create(path) {
            Ok(file) => *journal = Some(file),
            Err(error) => {
                warn!(%error, "Could not open recording marker journal");
            }
        }
    }
    let Some(file) = journal.as_mut() else {
        return;
    };
    if let Err(error) = file.write_all(bytes) {
        warn!(%error, "Could not append recording marker journal");
    }
}

fn write_marker_file(path: &Path, markers: &[RecordedMarker]) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&MarkerFileRef { markers }).map_err(std::io::Error::other)?;
    #[cfg(test)]
    test_stats::record(markers.len(), bytes.len());
    crate::cursor::write_atomically(path, &[&bytes])
}

pub fn read_recorded_markers(project_path: &Path) -> Vec<RecordedMarker> {
    if let Some(markers) = read_marker_journal(&project_path.join(RECORDING_MARKERS_JOURNAL)) {
        return markers;
    }
    let Ok(raw) = std::fs::read(project_path.join(RECORDING_MARKERS_FILE)) else {
        return Vec::new();
    };
    serde_json::from_slice::<MarkerFile>(&raw)
        .map(|file| file.markers)
        .inspect_err(|error| warn!(%error, "Ignoring unreadable recording markers"))
        .unwrap_or_default()
}

fn read_marker_journal(path: &Path) -> Option<Vec<RecordedMarker>> {
    let raw = std::fs::read(path).ok()?;
    let mut markers = Vec::new();
    let mut records = 0usize;
    for line in raw.split_inclusive(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice::<MarkerUpdate>(line) {
            Ok(MarkerUpdate::Append { marker }) => {
                markers.push(marker);
                records += 1;
            }
            Ok(MarkerUpdate::Replace {
                markers: replacement,
            }) => {
                markers = replacement;
                records += 1;
            }
            Err(error) => {
                if raw.ends_with(b"\n") {
                    warn!(%error, "Ignoring unreadable recording marker journal");
                }
                break;
            }
        }
    }
    (records > 0).then_some(markers)
}

/// Where a recorded segment sits in the editor's source clock: its latest
/// track start (source time zero) and the length the timeline gives it.
#[derive(Clone, Copy, Debug)]
pub struct MarkerSegmentClock {
    pub latest_start: Option<f64>,
    pub duration: f64,
}

/// Turns captured markers into project markers. `segment_position` maps a
/// captured segment index to its index in the saved meta, which differs
/// only when recovery dropped an unreadable segment.
pub fn place_recorded_markers(
    markers: &[RecordedMarker],
    segments: &[MarkerSegmentClock],
    segment_position: impl Fn(u32) -> Option<u32>,
) -> Vec<TimelineMarker> {
    markers
        .iter()
        .filter_map(|marker| {
            let position = segment_position(marker.segment)?;
            let clock = segments.get(position as usize)?;
            let duration = if clock.duration.is_finite() {
                clock.duration.max(0.0)
            } else {
                0.0
            };
            let time = match marker.offset {
                Some(offset) => offset - clock.latest_start.unwrap_or(0.0),
                None => duration,
            };
            let time = if time.is_finite() {
                time.clamp(0.0, duration)
            } else {
                duration
            };
            Some(TimelineMarker::new(position, time))
        })
        .collect()
}

#[cfg(test)]
mod test_stats {
    use std::sync::atomic::{AtomicU64, Ordering};

    pub static THREADS_SPAWNED: AtomicU64 = AtomicU64::new(0);
    static SERIALIZED_BYTES: AtomicU64 = AtomicU64::new(0);
    static SERIALIZED_ENTRIES: AtomicU64 = AtomicU64::new(0);

    pub fn reset() {
        THREADS_SPAWNED.store(0, Ordering::Relaxed);
        SERIALIZED_BYTES.store(0, Ordering::Relaxed);
        SERIALIZED_ENTRIES.store(0, Ordering::Relaxed);
    }

    pub fn record(entries: usize, bytes: usize) {
        SERIALIZED_ENTRIES.fetch_add(entries as u64, Ordering::Relaxed);
        SERIALIZED_BYTES.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn snapshot() -> (u64, u64, u64) {
        (
            THREADS_SPAWNED.load(Ordering::Relaxed),
            SERIALIZED_ENTRIES.load(Ordering::Relaxed),
            SERIALIZED_BYTES.load(Ordering::Relaxed),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn clock(latest_start: f64, duration: f64) -> MarkerSegmentClock {
        MarkerSegmentClock {
            latest_start: Some(latest_start),
            duration,
        }
    }

    #[test]
    fn markers_need_a_running_segment() {
        let markers = RecordingMarkers::new(None);
        assert_eq!(markers.add(Instant::now()), None);
        markers.segment_started(0, Timestamps::now(), None);
        assert_eq!(markers.add(Instant::now()), Some(1));
        markers.stopped();
        assert_eq!(markers.add(Instant::now()), None);
        assert_eq!(markers.count(), 1);
    }

    #[test]
    fn markers_measure_from_the_segment_epoch() {
        let markers = RecordingMarkers::new(None);
        let start = Timestamps::now();
        markers.segment_started(2, start, None);
        markers.add(start.instant() + Duration::from_millis(1500));
        markers.add(
            start
                .instant()
                .checked_sub(Duration::from_millis(250))
                .unwrap(),
        );
        let snapshot = markers.snapshot();
        assert_eq!(snapshot[0].segment, 2);
        assert!((snapshot[0].offset.unwrap() - 1.5).abs() < 1e-9);
        assert!((snapshot[1].offset.unwrap() + 0.25).abs() < 1e-9);
    }

    #[test]
    fn the_armed_start_gate_moves_the_epoch() {
        let markers = RecordingMarkers::new(None);
        let start = Timestamps::now();
        let gate = RecordingStartGate::new();
        markers.segment_started(0, start, Some(gate.clone()));
        std::thread::sleep(Duration::from_millis(20));
        gate.arm();
        let armed = gate.armed_at().unwrap().instant();
        markers.add(armed + Duration::from_secs(1));
        let offset = markers.snapshot()[0].offset.unwrap();
        assert!((offset - 1.0).abs() < 1e-9, "{offset}");
    }

    #[test]
    fn a_late_press_uses_the_clock_of_the_moment_it_happened() {
        let markers = RecordingMarkers::new(None);
        let first = Timestamps::now();
        markers.segment_started(0, first, None);
        std::thread::sleep(Duration::from_millis(5));
        let before_pause = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        markers.segment_paused(0);
        std::thread::sleep(Duration::from_millis(5));
        let while_paused = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        markers.segment_started(1, Timestamps::now(), None);
        std::thread::sleep(Duration::from_millis(5));
        let after_resume = Instant::now();

        markers.add(before_pause);
        markers.add(while_paused);
        markers.add(after_resume);
        let snapshot = markers.snapshot();
        assert_eq!(snapshot[0].segment, 0);
        let offset = snapshot[0].offset.unwrap();
        assert!((offset - before_pause.duration_since(first.instant()).as_secs_f64()).abs() < 1e-9);
        assert_eq!(
            snapshot[1],
            RecordedMarker {
                segment: 0,
                offset: None
            }
        );
        assert_eq!(snapshot[2].segment, 1);
        assert!(snapshot[2].offset.unwrap() > 0.0);
    }

    #[test]
    fn a_press_before_stop_still_counts_and_one_after_does_not() {
        let markers = RecordingMarkers::new(None);
        markers.segment_started(0, Timestamps::now(), None);
        let pressed = Instant::now();
        std::thread::sleep(Duration::from_millis(2));
        markers.stopped();
        assert_eq!(markers.add(pressed), Some(1));
        assert_eq!(markers.add(Instant::now()), None);
    }

    #[test]
    fn a_paused_press_lands_on_the_pause_point() {
        let markers = RecordingMarkers::new(None);
        markers.segment_started(0, Timestamps::now(), None);
        markers.segment_paused(0);
        markers.add(Instant::now());
        markers.add(Instant::now());
        let placed = place_recorded_markers(&markers.snapshot(), &[clock(0.1, 4.0)], Some);
        assert_eq!(placed.len(), 2);
        assert!(placed.iter().all(|marker| marker.time == 4.0));
    }

    #[test]
    fn placement_subtracts_the_latest_track_start_and_clamps() {
        let recorded = [
            RecordedMarker {
                segment: 0,
                offset: Some(2.35),
            },
            RecordedMarker {
                segment: 0,
                offset: Some(0.01),
            },
            RecordedMarker {
                segment: 1,
                offset: Some(99.0),
            },
            RecordedMarker {
                segment: 1,
                offset: Some(f64::NAN),
            },
            RecordedMarker {
                segment: 7,
                offset: Some(1.0),
            },
        ];
        let placed = place_recorded_markers(&recorded, &[clock(0.1, 10.0), clock(0.0, 5.0)], Some);
        let times: Vec<_> = placed
            .iter()
            .map(|marker| (marker.recording_clip, marker.time))
            .collect();
        assert_eq!(times.len(), 4);
        assert_eq!(times[0].0, 0);
        assert!((times[0].1 - 2.25).abs() < 1e-9);
        assert_eq!(times[1], (0, 0.0));
        assert_eq!(times[2], (1, 5.0));
        assert_eq!(times[3], (1, 5.0));
    }

    #[test]
    fn a_dropped_segment_hands_its_markers_to_the_segment_before() {
        let markers = RecordingMarkers::new(None);
        let start = Timestamps::now();
        markers.segment_started(0, start, None);
        markers.add(start.instant() + Duration::from_millis(500));
        markers.segment_paused(0);
        let resumed = Timestamps::now();
        markers.segment_started(1, resumed, None);
        markers.add(resumed.instant() + Duration::from_millis(1));
        markers.segment_paused(1);

        markers.segment_dropped(1);
        let kept = markers.snapshot();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].segment, 0);
        assert!(kept[0].offset.is_some());
        assert_eq!(
            kept[1],
            RecordedMarker {
                segment: 0,
                offset: None
            }
        );

        let reused = Timestamps::now();
        markers.segment_started(1, reused, None);
        let placed = markers
            .add(reused.instant() + Duration::from_millis(1))
            .unwrap();
        assert_eq!(placed, 3);
        assert_eq!(markers.snapshot()[2].segment, 1);
        assert!(markers.snapshot()[2].offset.is_some());

        let first = RecordingMarkers::new(None);
        let start = Timestamps::now();
        first.segment_started(0, start, None);
        first.add(start.instant() + Duration::from_millis(1));
        first.segment_dropped(0);
        assert!(first.snapshot().is_empty());
    }

    #[test]
    fn recovery_renumbers_segments_it_kept() {
        let recorded = [
            RecordedMarker {
                segment: 0,
                offset: Some(1.0),
            },
            RecordedMarker {
                segment: 2,
                offset: Some(1.0),
            },
        ];
        let placed = place_recorded_markers(&recorded, &[clock(0.0, 3.0)], |segment| {
            (segment == 2).then_some(0)
        });
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0].recording_clip, 0);
    }

    #[test]
    fn the_sidecar_survives_a_crash_and_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        let markers = RecordingMarkers::new(Some(dir.path()));
        markers.segment_started(0, Timestamps::now(), None);
        for _ in 0..25 {
            markers.add(Instant::now());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while read_recorded_markers(dir.path()).len() != 25 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(read_recorded_markers(dir.path()), markers.snapshot());
    }

    #[test]
    fn finalizing_writes_the_sidecar_and_clears_the_journal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        let markers = RecordingMarkers::new(Some(dir.path()));
        let start = Timestamps::now();
        markers.segment_started(0, start, None);
        for index in 0..64 {
            markers.add(start.instant() + Duration::from_millis(index));
        }
        let expected = markers.snapshot();
        drop(markers);

        let raw = std::fs::read(dir.path().join(RECORDING_MARKERS_FILE)).unwrap();
        let file: MarkerFile = serde_json::from_slice(&raw).unwrap();
        assert_eq!(file.markers, expected);
        assert_eq!(read_recorded_markers(dir.path()), expected);
        assert!(!dir.path().join(RECORDING_MARKERS_JOURNAL).exists());
    }

    #[test]
    fn a_dropped_segment_replaces_the_persisted_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        let markers = RecordingMarkers::new(Some(dir.path()));
        let start = Timestamps::now();
        markers.segment_started(0, start, None);
        markers.add(start.instant() + Duration::from_millis(10));
        markers.segment_paused(0);
        let next = Timestamps::now();
        markers.segment_started(1, next, None);
        markers.add(next.instant() + Duration::from_millis(10));
        markers.segment_paused(1);
        markers.segment_dropped(1);
        let expected = markers.snapshot();
        let deadline = Instant::now() + Duration::from_secs(5);
        while read_recorded_markers(dir.path()) != expected && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(read_recorded_markers(dir.path()), expected);
        drop(markers);
        assert_eq!(read_recorded_markers(dir.path()), expected);
        assert_eq!(expected.len(), 2);
        assert!(expected.iter().all(|marker| marker.segment == 0));
    }

    #[test]
    fn concurrent_adds_flush_in_snapshot_order() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        let markers = RecordingMarkers::new(Some(dir.path()));
        let start = Timestamps::now();
        markers.segment_started(0, start, None);
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                let markers = markers.clone();
                let base = start.instant();
                std::thread::spawn(move || {
                    for index in 0..50 {
                        markers.add(base + Duration::from_micros(worker * 1000 + index));
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let expected = markers.snapshot();
        drop(markers);
        assert_eq!(expected.len(), 200);
        assert_eq!(read_recorded_markers(dir.path()), expected);
    }

    #[test]
    fn a_torn_journal_tail_keeps_earlier_markers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        let journal = dir.path().join(RECORDING_MARKERS_JOURNAL);
        let first = serde_json::to_vec(&MarkerUpdate::Append {
            marker: RecordedMarker {
                segment: 0,
                offset: Some(1.0),
            },
        })
        .unwrap();
        let second = serde_json::to_vec(&MarkerUpdate::Append {
            marker: RecordedMarker {
                segment: 0,
                offset: Some(2.0),
            },
        })
        .unwrap();
        let mut raw = first;
        raw.push(b'\n');
        raw.extend_from_slice(&second[..second.len() / 2]);
        std::fs::write(&journal, raw).unwrap();
        assert_eq!(
            read_recorded_markers(dir.path()),
            vec![RecordedMarker {
                segment: 0,
                offset: Some(1.0),
            }]
        );
    }

    #[test]
    fn a_damaged_sidecar_reads_as_no_markers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("content")).unwrap();
        std::fs::write(dir.path().join(RECORDING_MARKERS_FILE), b"{oops").unwrap();
        assert!(read_recorded_markers(dir.path()).is_empty());
        assert!(read_recorded_markers(&dir.path().join("missing")).is_empty());
    }

    #[test]
    #[ignore = "release benchmark"]
    fn benchmark_marker_burst_persistence() {
        for count in [1_000usize, 3_000] {
            test_stats::reset();
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("content")).unwrap();
            let markers = RecordingMarkers::new(Some(dir.path()));
            let start_time = Timestamps::now();
            markers.segment_started(0, start_time, None);
            let started = Instant::now();
            for index in 0..count {
                let at = start_time.instant() + Duration::from_micros((index as u64 + 1) * 10);
                assert_eq!(markers.add(at), Some(index + 1));
            }
            let add_elapsed = started.elapsed();
            let expected = markers.snapshot();
            let drop_started = Instant::now();
            drop(markers);
            let drop_elapsed = drop_started.elapsed();
            let deadline = Instant::now() + Duration::from_secs(120);
            while read_recorded_markers(dir.path()) != expected && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let total_elapsed = started.elapsed();
            assert_eq!(read_recorded_markers(dir.path()), expected);
            let final_raw = std::fs::read(dir.path().join(RECORDING_MARKERS_FILE)).unwrap();
            let expected_raw = serde_json::to_vec(&MarkerFile {
                markers: expected.clone(),
            })
            .unwrap();
            assert_eq!(final_raw, expected_raw);
            let (threads, entries, bytes) = test_stats::snapshot();
            println!(
                "M={count} add={add_elapsed:?} drop={drop_elapsed:?} total={total_elapsed:?} threads={threads} entries={entries} bytes={bytes} file_bytes={}",
                final_raw.len()
            );
        }
    }
}
