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
