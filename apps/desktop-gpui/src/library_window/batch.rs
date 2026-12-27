use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use super::items::{Item, ItemKey, ItemKind};
use crate::library::RecordingMode;

pub fn exportable(item: &Item) -> Option<PathBuf> {
    match &item.key {
        ItemKey::Path(path)
            if item.kind == ItemKind::Recording
                && item.recording_mode == Some(RecordingMode::Studio)
                && !item.trashed =>
        {
            Some(path.clone())
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Queued,
    Exporting(f32),
    Exported,
    Failed,
    Skipped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub exported: usize,
    pub failed: usize,
    pub skipped: usize,
}

pub struct Entry {
    pub project: PathBuf,
    pub state: State,
}

pub struct Batch {
    pub folder: PathBuf,
    pub entries: Vec<Entry>,
    cancel: Arc<AtomicBool>,
}

impl Batch {
    pub fn new(folder: PathBuf, projects: Vec<PathBuf>) -> Self {
        Self {
            folder,
            entries: projects
                .into_iter()
                .map(|project| Entry {
                    project,
                    state: State::Queued,
                })
                .collect(),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn current(&self) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry.state, State::Exporting(_)))
    }

    pub fn start_next(&mut self) -> Option<PathBuf> {
        if self.cancel.load(Ordering::Relaxed) || self.current().is_some() {
            return None;
        }
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.state == State::Queued)?;
        entry.state = State::Exporting(0.0);
        Some(entry.project.clone())
    }

    pub fn set_progress(&mut self, fraction: f32) {
        if let Some(index) = self.current() {
            self.entries[index].state = State::Exporting(fraction.clamp(0.0, 1.0));
        }
    }

    pub fn finish(&mut self, exported: bool) {
        let Some(index) = self.current() else {
            return;
        };
        self.entries[index].state = if exported {
            State::Exported
        } else if self.cancel.load(Ordering::Relaxed) {
            State::Skipped
        } else {
            State::Failed
        };
    }

    pub fn cancel(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        for entry in &mut self.entries {
            if entry.state == State::Queued {
                entry.state = State::Skipped;
            }
        }
    }

    pub fn finished(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| !matches!(entry.state, State::Queued | State::Exporting(_)))
    }

    pub fn progress(&self) -> f32 {
        if self.entries.is_empty() {
            return 1.0;
        }
        let done: f32 = self
            .entries
            .iter()
            .map(|entry| match entry.state {
                State::Queued => 0.0,
                State::Exporting(fraction) => fraction,
                _ => 1.0,
            })
            .sum();
        done / self.entries.len() as f32
    }

    pub fn summary(&self) -> Summary {
        let mut summary = Summary::default();
        for entry in &self.entries {
            match entry.state {
                State::Exported => summary.exported += 1,
                State::Failed => summary.failed += 1,
                State::Skipped => summary.skipped += 1,
                State::Queued | State::Exporting(_) => {}
            }
        }
        summary
    }
}

pub fn toggle(selection: &mut Vec<PathBuf>, path: PathBuf) {
    match selection.iter().position(|picked| *picked == path) {
        Some(index) => {
            selection.remove(index);
        }
        None => selection.push(path),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::Utc;

    use super::*;
    use crate::library::RecordingMode;
    use crate::library_window::items::{Item, ItemFacts, ItemKey, ItemKind};

    fn recording(path: &str, mode: RecordingMode, trashed: bool) -> Item {
        Item::new(
            ItemKey::Path(PathBuf::from(path)),
            ItemKind::Recording,
            path,
            Utc::now(),
            ItemFacts {
                recording_mode: Some(mode),
                trashed,
                ..Default::default()
            },
        )
    }

    #[test]
    fn only_studio_recordings_outside_the_trash_can_be_batch_exported() {
        assert_eq!(
            exportable(&recording("/a.cap", RecordingMode::Studio, false)),
            Some(PathBuf::from("/a.cap"))
        );
        assert_eq!(
            exportable(&recording("/b.cap", RecordingMode::Instant, false)),
            None
        );
        assert_eq!(
            exportable(&recording("/c.cap", RecordingMode::Studio, true)),
            None
        );
        let screenshot = Item::new(
            ItemKey::Path(PathBuf::from("/d.png")),
            ItemKind::Screenshot,
            "d",
            Utc::now(),
            ItemFacts::default(),
        );
        assert_eq!(exportable(&screenshot), None);
    }

    #[test]
    fn the_queue_exports_in_order_and_counts_partial_progress_towards_the_whole() {
        let mut batch = Batch::new(
            PathBuf::from("/out"),
            vec![
                PathBuf::from("/a.cap"),
                PathBuf::from("/b.cap"),
                PathBuf::from("/c.cap"),
            ],
        );
        assert_eq!(batch.start_next(), Some(PathBuf::from("/a.cap")));
        batch.set_progress(0.5);
        assert!((batch.progress() - 0.5 / 3.0).abs() < 1e-6);
        batch.finish(true);
        assert_eq!(batch.start_next(), Some(PathBuf::from("/b.cap")));
        batch.finish(false);
        assert!((batch.progress() - 2.0 / 3.0).abs() < 1e-6);
        assert!(!batch.finished());
        assert_eq!(batch.current(), None);
        assert_eq!(
            batch.summary(),
            Summary {
                exported: 1,
                failed: 1,
                skipped: 0
            }
        );
    }

    #[test]
    fn cancelling_stops_the_running_export_and_skips_the_rest() {
        let mut batch = Batch::new(
            PathBuf::from("/out"),
            vec![PathBuf::from("/a.cap"), PathBuf::from("/b.cap")],
        );
        batch.start_next();
        batch.cancel();
        assert!(
            batch
                .cancel_flag()
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        batch.finish(false);
        assert_eq!(batch.start_next(), None);
        assert!(batch.finished());
        assert_eq!(
            batch.summary(),
            Summary {
                exported: 0,
                failed: 0,
                skipped: 2
            }
        );
    }

    #[test]
    fn toggling_keeps_the_order_recordings_were_picked_in() {
        let mut selection = Vec::new();
        toggle(&mut selection, PathBuf::from("/b.cap"));
        toggle(&mut selection, PathBuf::from("/a.cap"));
        toggle(&mut selection, PathBuf::from("/c.cap"));
        toggle(&mut selection, PathBuf::from("/a.cap"));
        assert_eq!(
            selection,
            vec![PathBuf::from("/b.cap"), PathBuf::from("/c.cap")]
        );
    }
}
