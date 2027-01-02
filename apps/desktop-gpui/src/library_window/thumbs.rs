//! Small decoded thumbnails for the cards and rows on screen.
//!
//! Pictures come from `library::decode_thumbnail` (the same 392x224 JPEG
//! cache the recordings panel uses), never the full-size PNG. At most `CAP`
//! stay decoded; the oldest are handed back so the window can free them from
//! the GPU atlas. Asking for a picture never decodes on the main thread: it is
//! queued and drawn when the decode lands.
//!
//! Each picture remembers the file version it was decoded for. When a scan
//! finds the file rewritten in place (an edited screenshot, a new recording
//! preview), the picture is decoded again; the old one stays on screen until
//! the new one lands, so nothing flashes.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui::RenderImage;

/// Enough for several screens of the densest grid.
pub const CAP: usize = 240;

pub enum Picture {
    Ready(Arc<RenderImage>),
    Loading,
    /// The file is missing or unreadable.
    Failed,
}

#[derive(Default)]
pub struct Thumbs {
    ready: HashMap<PathBuf, (Arc<RenderImage>, Option<u128>)>,
    order: VecDeque<PathBuf>,
    loading: HashMap<PathBuf, Option<u128>>,
    failed: HashSet<PathBuf>,
    wanted: RefCell<Vec<PathBuf>>,
    evicted: Vec<Arc<RenderImage>>,
    versions: HashMap<PathBuf, u128>,
    /// Ready pictures decoded for an older version, worked out once per scan
    /// so drawing never looks versions up.
    stale: HashSet<PathBuf>,
}

#[derive(Default)]
pub(crate) struct ViewportQueue {
    pending: VecDeque<PathBuf>,
    pending_keys: HashSet<PathBuf>,
    busy: usize,
    foreground_streak: usize,
    pub(crate) generation: u64,
}

impl ViewportQueue {
    pub(crate) fn enqueue(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            if !self.pending_keys.contains(&path) {
                self.pending_keys.insert(path.clone());
                self.pending.push_back(path);
            }
        }
    }

    pub(crate) fn clear_pending(&mut self) {
        self.pending.clear();
        self.pending_keys.clear();
        self.foreground_streak = 0;
    }

    pub(crate) fn retain_collection<'a>(
        &mut self,
        thumbs: &mut Thumbs,
        paths: impl Iterator<Item = &'a Path>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let wanted = thumbs.wanted.get_mut();
        if self.pending.is_empty() && wanted.is_empty() {
            return;
        }

        let paths: HashSet<_> = paths.collect();
        self.pending.retain(|path| {
            if paths.contains(path.as_path()) {
                true
            } else {
                self.pending_keys.remove(path);
                false
            }
        });
        wanted.retain(|path| paths.contains(path.as_path()));
        if self.pending.is_empty() {
            self.foreground_streak = 0;
        }
    }

    pub(crate) fn can_dispatch(&self, limit: usize) -> bool {
        self.busy < limit && !self.pending.is_empty()
    }

    pub(crate) fn next_batch(&mut self, visible: &[PathBuf], limit: usize) -> Vec<PathBuf> {
        let mut jobs = Vec::new();
        while self.can_dispatch(limit) {
            let index = if self.foreground_streak >= 3 {
                0
            } else {
                visible
                    .iter()
                    .filter(|&path| self.pending_keys.contains(path))
                    .find_map(|path| self.pending.iter().position(|pending| pending == path))
                    .unwrap_or(0)
            };
            self.foreground_streak = if index == 0 {
                0
            } else {
                self.foreground_streak + 1
            };
            if let Some(path) = self.pending.remove(index) {
                self.pending_keys.remove(&path);
                jobs.push(path);
                self.busy += 1;
            }
        }
        jobs
    }

    pub(crate) fn release_abandoned(&mut self, thumbs: &mut Thumbs, paths: HashSet<PathBuf>) {
        self.complete(paths.len());
        for path in paths {
            thumbs.fail_viewport(path);
        }
    }

    pub(crate) fn complete(&mut self, count: usize) {
        self.busy -= count;
    }
}

impl Thumbs {
    /// The decoded picture, or `None` while it loads (queued on first ask).
    #[cfg(test)]
    pub fn get(&self, path: &Path) -> Option<Arc<RenderImage>> {
        match self.picture(path) {
            Picture::Ready(image) => Some(image),
            _ => None,
        }
    }

    /// The picture, or whether it is still loading or will never come (a
    /// missing or unreadable file). Queued on first ask.
    pub fn picture(&self, path: &Path) -> Picture {
        if let Some((image, _)) = self.ready.get(path) {
            if !self.stale.is_empty()
                && self.stale.contains(path)
                && !self.loading.contains_key(path)
                && !self.failed.contains(path)
            {
                self.wanted.borrow_mut().push(path.to_path_buf());
            }
            return Picture::Ready(image.clone());
        }
        if self.failed.contains(path) {
            return Picture::Failed;
        }
        if !self.loading.contains_key(path) {
            self.wanted.borrow_mut().push(path.to_path_buf());
        }
        Picture::Loading
    }

    pub fn set_versions(&mut self, versions: HashMap<PathBuf, u128>) {
        self.stale = self
            .ready
            .iter()
            .filter(|(path, (_, version))| is_stale(&versions, path, *version))
            .map(|(path, _)| path.clone())
            .collect();
        self.versions = versions;
    }

    /// Paths asked for since the last call, each once, now marked loading.
    pub fn take_wanted(&mut self) -> Vec<PathBuf> {
        let mut wanted = std::mem::take(self.wanted.get_mut());
        wanted.sort();
        wanted.dedup();
        wanted.retain(|p| {
            let fresh = self.ready.contains_key(p) && !self.stale.contains(p);
            if fresh || self.loading.contains_key(p) {
                return false;
            }
            self.loading
                .insert(p.clone(), self.versions.get(p).copied());
            true
        });
        wanted
    }

    pub(crate) fn clear_viewport_wanted(&mut self) {
        self.wanted.get_mut().clear();
    }

    pub(crate) fn take_viewport_wanted(&mut self) -> Vec<PathBuf> {
        let mut wanted = std::mem::take(self.wanted.get_mut());
        wanted.sort();
        wanted.dedup();
        wanted.retain(|path| self.can_load_viewport(path));
        wanted
    }

    fn can_load_viewport(&self, path: &Path) -> bool {
        !(self.failed.contains(path)
            || self.loading.contains_key(path)
            || (self.ready.contains_key(path) && !self.stale.contains(path)))
    }

    pub(crate) fn reserve_viewport(&mut self, path: &Path) -> bool {
        if !self.can_load_viewport(path) {
            return false;
        }
        self.loading
            .insert(path.to_path_buf(), self.versions.get(path).copied());
        true
    }

    pub(crate) fn fail_viewport(&mut self, path: PathBuf) {
        if let Some(version) = self.loading.remove(&path)
            && version == self.versions.get(&path).copied()
        {
            self.failed.insert(path);
        }
    }

    pub fn insert(&mut self, path: PathBuf, image: Arc<RenderImage>) {
        let version = self.loading.remove(&path).flatten();
        // A scan that landed while this decoded may already know a newer file.
        if is_stale(&self.versions, &path, version) {
            self.stale.insert(path.clone());
        } else {
            self.stale.remove(&path);
        }
        if let Some((old, _)) = self.ready.insert(path.clone(), (image, version)) {
            self.evicted.push(old);
        } else {
            self.order.push_back(path);
        }
        while self.ready.len() > CAP {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some((image, _)) = self.ready.remove(&oldest) {
                self.evicted.push(image);
            }
            self.stale.remove(&oldest);
        }
    }

    pub fn fail(&mut self, path: PathBuf) {
        self.loading.remove(&path);
        // A rewrite that could not be read keeps the picture already shown
        // and is not asked for again until the next scan.
        self.failed.insert(path);
    }

    /// A rescan may have rewritten files: forget failures so they are tried
    /// again (the decode cache itself checks each file's version).
    pub fn forget_failures(&mut self) {
        self.failed.clear();
    }

    /// Pictures no longer kept, for `Window::drop_image`.
    pub fn take_evicted(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.evicted)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.ready.len()
    }
}

fn is_stale(versions: &HashMap<PathBuf, u128>, path: &Path, version: Option<u128>) -> bool {
    versions
        .get(path)
        .is_some_and(|current| version != Some(*current))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image() -> Arc<RenderImage> {
        let rgba = image::RgbaImage::new(2, 2);
        crate::library::rgba_to_render_image(rgba)
    }

    #[test]
    fn asking_queues_once_and_never_twice_while_loading() {
        let mut thumbs = Thumbs::default();
        let a = PathBuf::from("/a.png");
        assert!(thumbs.get(&a).is_none());
        assert!(thumbs.get(&a).is_none());
        assert_eq!(thumbs.take_wanted(), vec![a.clone()]);
        assert!(thumbs.get(&a).is_none());
        assert!(thumbs.take_wanted().is_empty());
        thumbs.insert(a.clone(), image());
        assert!(thumbs.get(&a).is_some());
    }

    #[test]
    fn a_missing_picture_says_so_instead_of_loading_forever() {
        let mut thumbs = Thumbs::default();
        let b = PathBuf::from("/gone.png");
        assert!(matches!(thumbs.picture(&b), Picture::Loading));
        thumbs.take_wanted();
        thumbs.fail(b.clone());
        assert!(matches!(thumbs.picture(&b), Picture::Failed));
    }

    #[test]
    fn failures_are_not_retried_until_a_rescan() {
        let mut thumbs = Thumbs::default();
        let a = PathBuf::from("/broken.png");
        thumbs.get(&a);
        thumbs.take_wanted();
        thumbs.fail(a.clone());
        thumbs.get(&a);
        assert!(thumbs.take_wanted().is_empty());
        thumbs.forget_failures();
        thumbs.get(&a);
        assert_eq!(thumbs.take_wanted(), vec![a]);
    }

    #[test]
    fn a_file_rewritten_in_place_is_decoded_again_without_a_blank_frame() {
        let mut thumbs = Thumbs::default();
        let a = PathBuf::from("/shot.png");
        thumbs.set_versions(HashMap::from([(a.clone(), 1)]));
        thumbs.get(&a);
        assert_eq!(thumbs.take_wanted(), vec![a.clone()]);
        thumbs.insert(a.clone(), image());
        // The same version: drawn from memory, never decoded again.
        assert!(thumbs.get(&a).is_some());
        assert!(thumbs.take_wanted().is_empty());

        // A rescan found the file edited: the old picture stays up while
        // the new one decodes, once.
        thumbs.set_versions(HashMap::from([(a.clone(), 2)]));
        assert!(thumbs.get(&a).is_some());
        assert!(thumbs.get(&a).is_some());
        assert_eq!(thumbs.take_wanted(), vec![a.clone()]);
        assert!(thumbs.get(&a).is_some());
        assert!(thumbs.take_wanted().is_empty());
        thumbs.insert(a.clone(), image());
        assert_eq!(thumbs.take_evicted().len(), 1, "the old picture is freed");
        assert!(thumbs.get(&a).is_some());
        assert!(thumbs.take_wanted().is_empty());
    }

    #[test]
    fn a_decode_that_lands_after_a_newer_scan_is_decoded_again() {
        let mut thumbs = Thumbs::default();
        let a = PathBuf::from("/shot.png");
        thumbs.set_versions(HashMap::from([(a.clone(), 1)]));
        thumbs.get(&a);
        thumbs.take_wanted();
        thumbs.set_versions(HashMap::from([(a.clone(), 2)]));
        thumbs.insert(a.clone(), image());
        assert!(thumbs.get(&a).is_some());
        assert_eq!(thumbs.take_wanted(), vec![a]);
    }

    #[test]
    fn a_rewrite_that_cannot_be_read_keeps_the_picture_shown() {
        let mut thumbs = Thumbs::default();
        let a = PathBuf::from("/shot.png");
        thumbs.set_versions(HashMap::from([(a.clone(), 1)]));
        thumbs.get(&a);
        thumbs.take_wanted();
        thumbs.insert(a.clone(), image());
        thumbs.set_versions(HashMap::from([(a.clone(), 2)]));
        thumbs.get(&a);
        thumbs.take_wanted();
        thumbs.fail(a.clone());
        assert!(matches!(thumbs.picture(&a), Picture::Ready(_)));
        assert!(thumbs.take_wanted().is_empty(), "not retried every frame");
    }

    #[test]
    fn memory_stays_bounded_and_evicted_pictures_are_handed_back() {
        let mut thumbs = Thumbs::default();
        for i in 0..(CAP + 50) {
            thumbs.insert(PathBuf::from(format!("/{i}.png")), image());
        }
        assert_eq!(thumbs.len(), CAP);
        assert_eq!(thumbs.take_evicted().len(), 50);
        assert!(thumbs.take_evicted().is_empty());
        // The newest are kept, the oldest went.
        assert!(
            thumbs
                .get(Path::new(&format!("/{}.png", CAP + 49)))
                .is_some()
        );
        assert!(thumbs.get(Path::new("/0.png")).is_none());
    }
}

#[cfg(test)]
mod viewport_queue_tests {
    use super::*;

    #[test]
    fn clear_drops_only_unstarted_work_and_pending_dedup_resets() {
        let mut queue = ViewportQueue::default();
        queue.enqueue(["running", "old", "old"].map(PathBuf::from).to_vec());
        assert_eq!(queue.next_batch(&[], 1), ["running"].map(PathBuf::from));
        queue.clear_pending();
        assert!(queue.next_batch(&[], 1).is_empty());
        queue.enqueue(["new", "old"].map(PathBuf::from).to_vec());
        assert!(queue.next_batch(&[], 1).is_empty());
        queue.complete(1);
        assert_eq!(queue.next_batch(&[], 2), ["new", "old"].map(PathBuf::from));
    }

    #[test]
    fn partial_collection_change_prunes_unstarted_work_without_releasing_active_slots() {
        let [running, removed, fifo, foreground, wanted, stale_wanted] = [
            "running",
            "removed",
            "fifo",
            "foreground",
            "wanted",
            "stale-wanted",
        ]
        .map(PathBuf::from);
        let mut queue = ViewportQueue::default();
        let mut thumbs = Thumbs::default();
        queue.enqueue(vec![
            running.clone(),
            removed.clone(),
            fifo.clone(),
            foreground.clone(),
        ]);
        assert_eq!(queue.next_batch(&[], 1), [running.clone()]);
        assert!(thumbs.reserve_viewport(&running));
        assert!(matches!(thumbs.picture(&wanted), Picture::Loading));
        assert!(matches!(thumbs.picture(&stale_wanted), Picture::Loading));

        let generation = queue.generation;
        queue.retain_collection(
            &mut thumbs,
            [&fifo, &foreground, &wanted]
                .into_iter()
                .map(PathBuf::as_path),
        );

        assert_ne!(queue.generation, generation);
        assert!(!queue.can_dispatch(1));
        assert!(!thumbs.reserve_viewport(&running));
        assert_eq!(thumbs.take_viewport_wanted(), [wanted]);
        queue.complete(1);
        assert_eq!(
            queue.next_batch(std::slice::from_ref(&foreground), 1),
            [foreground]
        );
        queue.complete(1);
        assert_eq!(queue.next_batch(&[], 1), [fifo]);
        queue.complete(1);
        assert!(!queue.can_dispatch(1));
        queue.enqueue(vec![removed.clone()]);
        assert_eq!(queue.next_batch(&[], 1), [removed]);
    }

    #[test]
    fn pruning_the_last_pending_row_resets_priority_for_the_next_collection() {
        let [removed, first, second, third, offscreen, visible] = [
            "removed",
            "first",
            "second",
            "third",
            "offscreen",
            "visible",
        ]
        .map(PathBuf::from);
        let mut queue = ViewportQueue::default();
        let mut thumbs = Thumbs::default();
        let running = [first, second, third];
        queue.enqueue(
            std::iter::once(removed)
                .chain(running.iter().cloned())
                .collect(),
        );
        assert_eq!(queue.next_batch(&running, 3), running);
        for path in &running {
            assert!(thumbs.reserve_viewport(path));
        }

        queue.retain_collection(&mut thumbs, running.iter().map(PathBuf::as_path));
        queue.enqueue(vec![offscreen, visible.clone()]);
        assert!(!queue.can_dispatch(3));
        for path in &running {
            assert!(!thumbs.reserve_viewport(path));
        }

        queue.complete(1);
        assert_eq!(
            queue.next_batch(std::slice::from_ref(&visible), 3),
            [visible]
        );
    }

    #[test]
    fn stale_failure_does_not_poison_next_reservation() {
        let p = PathBuf::from("thumb");
        let mut thumbs = Thumbs::default();
        thumbs.set_versions(HashMap::from([(p.clone(), 1)]));
        assert!(matches!(thumbs.picture(&p), Picture::Loading));
        assert_eq!(thumbs.take_viewport_wanted(), [p.clone()]);
        assert!(thumbs.loading.is_empty());
        assert!(thumbs.reserve_viewport(&p));
        thumbs.set_versions(HashMap::from([(p.clone(), 2)]));
        thumbs.fail_viewport(p.clone());
        assert!(thumbs.reserve_viewport(&p));
        thumbs.fail_viewport(p.clone());
        assert!(matches!(thumbs.picture(&p), Picture::Failed));
    }

    #[test]
    fn worker_eof_releases_only_unreturned_slots_and_reservations() {
        let [finished, abandoned] = ["finished", "abandoned"].map(PathBuf::from);
        let mut thumbs = Thumbs::default();
        let mut queue = ViewportQueue::default();
        queue.enqueue(vec![finished.clone(), abandoned.clone()]);
        for path in queue.next_batch(&[], 2) {
            assert!(thumbs.reserve_viewport(&path));
        }
        thumbs.fail_viewport(finished.clone());
        queue.complete(1);
        queue.release_abandoned(&mut thumbs, HashSet::from([abandoned.clone()]));
        assert_eq!(queue.busy, 0);
        assert!(matches!(thumbs.picture(&abandoned), Picture::Failed));
        assert!(matches!(thumbs.picture(&finished), Picture::Failed));
        assert!(!thumbs.reserve_viewport(&abandoned));
    }

    #[test]
    fn worker_eof_does_not_poison_a_newer_version() {
        let path = PathBuf::from("rewritten");
        let mut thumbs = Thumbs::default();
        let mut queue = ViewportQueue::default();
        thumbs.set_versions(HashMap::from([(path.clone(), 1)]));
        queue.enqueue(vec![path.clone()]);
        assert_eq!(queue.next_batch(&[], 1), [path.clone()]);
        assert!(thumbs.reserve_viewport(&path));
        thumbs.set_versions(HashMap::from([(path.clone(), 2)]));

        queue.release_abandoned(&mut thumbs, HashSet::from([path.clone()]));
        assert_eq!(queue.busy, 0);
        assert!(matches!(thumbs.picture(&path), Picture::Loading));
        assert_eq!(thumbs.take_viewport_wanted(), [path.clone()]);
        assert!(thumbs.reserve_viewport(&path));
    }

    #[test]
    fn eof_from_all_workers_can_advance_already_pending_work() {
        let [first, waiting] = ["first", "waiting"].map(PathBuf::from);
        let mut thumbs = Thumbs::default();
        let mut queue = ViewportQueue::default();
        queue.enqueue(vec![first.clone(), waiting.clone()]);
        assert_eq!(queue.next_batch(&[], 1), [first.clone()]);
        assert!(thumbs.reserve_viewport(&first));
        assert!(!queue.can_dispatch(1));

        queue.release_abandoned(&mut thumbs, HashSet::from([first.clone()]));

        assert!(queue.can_dispatch(1));
        assert_eq!(queue.next_batch(&[], 1), [waiting]);
        assert!(!thumbs.loading.contains_key(&first));
    }

    #[test]
    fn occupied_slots_use_latest_visible_order_on_completion() {
        let mut queue = ViewportQueue::default();
        queue.enqueue(["a", "b", "c", "d", "e"].map(PathBuf::from).to_vec());
        assert_eq!(
            queue.next_batch(&["not-pending"].map(PathBuf::from), 2),
            ["a", "b"].map(PathBuf::from)
        );
        assert!(queue.next_batch(&["d"].map(PathBuf::from), 2).is_empty());
        queue.complete(1);
        assert_eq!(
            queue.next_batch(&["e", "c"].map(PathBuf::from), 2),
            ["e"].map(PathBuf::from)
        );
        queue.complete(1);
        assert_eq!(queue.next_batch(&[], 2), ["c"].map(PathBuf::from));
    }

    #[test]
    fn repeated_viewport_priority_leaves_room_for_oldest_request() {
        let mut queue = ViewportQueue::default();
        queue.enqueue(
            ["background", "a", "b", "c", "d"]
                .map(PathBuf::from)
                .to_vec(),
        );
        for path in ["a", "b", "c"] {
            assert_eq!(
                queue.next_batch(&[path].map(PathBuf::from), 1),
                [path].map(PathBuf::from)
            );
            queue.complete(1);
        }
        assert_eq!(
            queue.next_batch(&["d"].map(PathBuf::from), 1),
            ["background"].map(PathBuf::from)
        );
        queue.complete(1);
        assert_eq!(queue.next_batch(&[], 1), ["d"].map(PathBuf::from));
        assert!(!queue.can_dispatch(1));
        queue.complete(1);
        assert!(!queue.can_dispatch(1));
    }
}
