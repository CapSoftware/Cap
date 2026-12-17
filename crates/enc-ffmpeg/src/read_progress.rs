//! Counts bytes read from files under a folder, so a long job that joins
//! them (Studio finalization) can report progress without threading a
//! callback through every remux helper.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

static TRACKED: Mutex<Vec<(PathBuf, Arc<AtomicU64>)>> = Mutex::new(Vec::new());

/// Adds every byte later read from a file under `folder` to `counter`, until
/// the returned guard drops. Readers look the counter up when they open.
#[must_use]
pub fn track(folder: &Path, counter: Arc<AtomicU64>) -> Tracking {
    let folder = folder.to_path_buf();
    TRACKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((folder.clone(), counter.clone()));
    Tracking { folder, counter }
}

pub fn counter_for(path: &Path) -> Option<Arc<AtomicU64>> {
    TRACKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .rev()
        .find(|(folder, _)| path.starts_with(folder))
        .map(|(_, counter)| counter.clone())
}

pub fn add(counter: Option<&Arc<AtomicU64>>, bytes: u64) {
    if let Some(counter) = counter {
        counter.fetch_add(bytes, Ordering::Relaxed);
    }
}

pub struct Tracking {
    folder: PathBuf,
    counter: Arc<AtomicU64>,
}

impl Drop for Tracking {
    fn drop(&mut self) {
        let mut tracked = TRACKED.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(index) = tracked.iter().rposition(|(folder, counter)| {
            folder == &self.folder && Arc::ptr_eq(counter, &self.counter)
        }) {
            tracked.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_under_the_tracked_folder_while_tracked() {
        let counter = Arc::new(AtomicU64::new(0));
        let folder = Path::new("/tmp/read-progress-test/staged");
        {
            let _tracking = track(folder, counter.clone());
            add(counter_for(&folder.join("a/b.m4s")).as_ref(), 7);
            add(
                counter_for(Path::new("/tmp/read-progress-test/content/b.m4s")).as_ref(),
                100,
            );
        }
        add(counter_for(&folder.join("a/b.m4s")).as_ref(), 100);
        assert_eq!(counter.load(Ordering::Relaxed), 7);
    }
}
