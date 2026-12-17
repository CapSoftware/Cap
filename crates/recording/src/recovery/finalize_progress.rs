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
    shown_millionths: AtomicU32,
}

impl Progress {
    fn fraction(&self) -> f32 {
        let passes = self.passes.load(Ordering::Relaxed);
        let total = self.recording_bytes.load(Ordering::Relaxed);
        if passes == 0 || total == 0 {
            return 0.0;
        }
        let completed = self.completed.load(Ordering::Acquire).min(passes);
        let current = (self.pass_bytes.load(Ordering::Relaxed) as f64 / total as f64).min(1.0);
        let fraction = ((f64::from(completed) + current) / f64::from(passes)).min(0.99);
        // A pass resets its byte count and bumps the pass index in two
        // stores, so a read between them would dip; never show less than before.
        let millionths = (fraction * 1_000_000.0) as u32;
        let shown = self
            .shown_millionths
            .fetch_max(millionths, Ordering::Relaxed)
            .max(millionths);
        (f64::from(shown) / 1_000_000.0) as f32
    }
}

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
        self.progress.completed.store(index, Ordering::Release);
    }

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

/// A save running in another process (the macOS recording host), shown to
/// this process's readers of [`studio_finalization_progress`] until dropped.
pub struct MirroredFinalization(Finalizing);

impl MirroredFinalization {
    const SCALE: u64 = 1_000_000;

    pub fn begin(project: &Path) -> Self {
        let finalizing = Finalizing::begin(project, 1);
        finalizing.observe_recording_bytes(Self::SCALE);
        Self(finalizing)
    }

    pub fn report(&self, fraction: f32) {
        let value = f64::from(fraction.clamp(0.0, 1.0)) * Self::SCALE as f64;
        self.0.counter().store(value as u64, Ordering::Relaxed);
    }
}

pub fn studio_finalization_progress(project: &Path) -> Option<f32> {
    let progress = match find_active(|path, _| path == project) {
        (true, _) => return None,
        (false, Some(progress)) => progress,
        (false, None) => {
            let wanted = project.canonicalize().ok()?;
            find_active(|_, canonical| canonical == Some(wanted.as_path())).1?
        }
    };
    Some(progress.fraction())
}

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
        finalizing.counter().store(0, Ordering::Relaxed);
        assert_eq!(finalizing.fraction(), 0.25);
        finalizing.start_pass(1);
        assert_eq!(finalizing.fraction(), 0.25);
        finalizing.start_pass(3);
        finalizing.counter().fetch_add(1000, Ordering::Relaxed);
        assert_eq!(studio_finalization_progress(project), Some(0.99));
        drop(finalizing);
        assert_eq!(studio_finalization_progress(project), None);
    }

    #[test]
    fn a_mirrored_save_shows_the_other_process_fraction_and_ends_on_drop() {
        let project = Path::new("/tmp/finalize-progress-mirror-test.cap");
        let mirror = MirroredFinalization::begin(project);
        assert_eq!(studio_finalization_progress(project), Some(0.0));
        mirror.report(0.5);
        assert_eq!(studio_finalization_progress(project), Some(0.5));
        mirror.report(0.25);
        assert_eq!(studio_finalization_progress(project), Some(0.5));
        mirror.report(1.0);
        assert_eq!(studio_finalization_progress(project), Some(0.99));
        drop(mirror);
        assert_eq!(studio_finalization_progress(project), None);
    }
}
