//! How far a Studio finalization has got, looked up by project folder, so the
//! stop button and the preparing editor can show it.
//!
//! Finalization reads the whole recording several times (integrity snapshot,
//! staging copy, staged snapshot, join, recheck). Each pass counts the bytes
//! it handles; progress is the share of passes done plus the share of the
//! current pass.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
};

static ACTIVE: Mutex<Vec<Active>> = Mutex::new(Vec::new());

struct Active {
    project: PathBuf,
    canonical: Option<PathBuf>,
    progress: Arc<Progress>,
}

#[derive(Default)]
struct Progress {
    recording_bytes: AtomicU64,
    passes: AtomicU32,
    completed: AtomicU32,
    pass_bytes: Arc<AtomicU64>,
}

impl Progress {
    fn fraction(&self) -> f32 {
        let passes = self.passes.load(Ordering::Relaxed);
        let total = self.recording_bytes.load(Ordering::Relaxed);
        if passes == 0 || total == 0 {
            return 0.0;
        }
        let completed = self.completed.load(Ordering::Relaxed).min(passes);
        let current = (self.pass_bytes.load(Ordering::Relaxed) as f64 / total as f64).min(1.0);
        ((f64::from(completed) + current) / f64::from(passes)).min(0.99) as f32
    }
}

/// Registers a finalization for `project` until it drops.
pub(crate) struct Finalizing {
    project: PathBuf,
    progress: Arc<Progress>,
}

impl Finalizing {
    pub(crate) fn begin(project: &Path, passes: u32) -> Self {
        let progress = Arc::new(Progress::default());
        progress.passes.store(passes, Ordering::Relaxed);
        let canonical = project.canonicalize().ok();
        ACTIVE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Active {
                project: project.to_path_buf(),
                canonical,
                progress: progress.clone(),
            });
        Self {
            project: project.to_path_buf(),
            progress,
        }
    }

    /// Sets the size one pass covers, the first time it is known.
    pub(crate) fn observe_recording_bytes(&self, bytes: u64) {
        let _ = self.progress.recording_bytes.compare_exchange(
            0,
            bytes,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }

    pub(crate) fn start_pass(&self, index: u32) {
        self.progress.pass_bytes.store(0, Ordering::Relaxed);
        self.progress.completed.store(index, Ordering::Relaxed);
    }

    /// Bytes the current pass has handled.
    pub(crate) fn counter(&self) -> &Arc<AtomicU64> {
        &self.progress.pass_bytes
    }

    #[cfg(test)]
    fn fraction(&self) -> f32 {
        self.progress.fraction()
    }
}

impl Drop for Finalizing {
    fn drop(&mut self) {
        let mut active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = active.iter().rposition(|entry| {
            entry.project == self.project && Arc::ptr_eq(&entry.progress, &self.progress)
        }) {
            active.remove(index);
        }
    }
}

/// How far the running Studio finalization of `project` has got, from 0 to
/// just under 1, or `None` when none is running.
pub fn studio_finalization_progress(project: &Path) -> Option<f32> {
    let progress = match find_active(|path, _| path == project) {
        (true, _) => return None,
        (false, Some(progress)) => progress,
        // Resolve the path outside the lock, only when a finalization runs.
        (false, None) => {
            let wanted = project.canonicalize().ok()?;
            find_active(|_, canonical| canonical == Some(wanted.as_path())).1?
        }
    };
    Some(progress.fraction())
}

/// Whether no finalization is running, and the newest one `matches` accepts.
fn find_active(matches: impl Fn(&Path, Option<&Path>) -> bool) -> (bool, Option<Arc<Progress>>) {
    let active = ACTIVE.lock().unwrap_or_else(PoisonError::into_inner);
    let found = active
        .iter()
        .rev()
        .find(|entry| matches(&entry.project, entry.canonical.as_deref()))
        .map(|entry| entry.progress.clone());
    (active.is_empty(), found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_moves_forward_through_passes_and_ends_with_the_job() {
        let project = Path::new("/tmp/finalize-progress-test.cap");
        assert_eq!(studio_finalization_progress(project), None);
        let finalizing = Finalizing::begin(project, 4);
        assert_eq!(studio_finalization_progress(project), Some(0.0));
        finalizing.observe_recording_bytes(1000);
        finalizing.observe_recording_bytes(5);
        finalizing.counter().fetch_add(500, Ordering::Relaxed);
        assert_eq!(finalizing.fraction(), 0.125);
        finalizing.counter().fetch_add(5000, Ordering::Relaxed);
        assert_eq!(finalizing.fraction(), 0.25);
        finalizing.start_pass(1);
        assert_eq!(finalizing.fraction(), 0.25);
        finalizing.start_pass(3);
        finalizing.counter().fetch_add(1000, Ordering::Relaxed);
        assert_eq!(studio_finalization_progress(project), Some(0.99));
        drop(finalizing);
        assert_eq!(studio_finalization_progress(project), None);
    }
}
