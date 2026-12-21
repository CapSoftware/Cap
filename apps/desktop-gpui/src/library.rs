//! The recordings library -- the filesystem scan behind Recents.
//!
//! The Tauri main window's Recents is not backed by an index or a database. It
//! is two `std::fs::read_dir` walks (`list_recordings` and `list_screenshots`,
//! `apps/desktop/src-tauri/src/lib.rs:3974-4092`), each bundle's
//! `recording-meta.json` parsed through `RecordingMeta::load_for_project`,
//! sorted descending by `sort_time_millis` -- which is not stored data either
//! but the bundle directory's own `created()` (falling back to `modified()`),
//! recomputed on every call (`media_sort_time_millis`, `lib.rs:3955-3972`).
//! The `recentMedia` query (`new-main/index.tsx:2217-2263`) then takes the
//! first `RECENT_MEDIA_LIMIT` of each list, merges them, re-sorts by the same
//! key and re-slices.
//!
//! Everything in this module runs on the background executor --
//! [`spawn_decode_pool`] is the one function called from the foreground, and
//! all it does is fan jobs out to that executor. Nothing here touches gpui
//! state.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cap_project::{
    InstantRecordingMeta, RecordingMeta, RecordingMetaInner, StudioRecordingMeta,
    StudioRecordingStatus,
};
use cap_recording::{ProjectEditLock, recovery::RecoveryManager, upload_resume::UploadLock};
use gpui::{App, RenderImage};

use crate::i18n::tr;
use crate::instant_integrity::Loss;

/// `RECENT_MEDIA_LIMIT` in `new-main/index.tsx:129`.
pub const RECENT_MEDIA_LIMIT: usize = 9;

/// Main-window recordings/screenshots panels slice to this many
/// (`new-main/index.tsx:2377-2393`).
pub const LIBRARY_PANEL_LIMIT: usize = 20;

/// Which of the three card shapes `RecentCard` draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Studio,
    Instant,
    Screenshot,
}

/// One `RecentMediaItem`.
#[derive(Debug, Clone, PartialEq)]
pub struct RecentItem {
    pub kind: MediaKind,
    /// The `.cap` bundle. `openRecentMedia` routes on this; here it is what
    /// the card reveals in Finder (see the README's deviation).
    pub bundle: PathBuf,
    /// `target.pretty_name` -- the card's title.
    pub pretty_name: String,
    /// `clip_count`, which drives the `"N clips"` sub-line for multi-segment
    /// studio recordings.
    pub clip_count: u32,
    /// `sort_time_millis`, and therefore `createdAt`.
    pub sort_time_millis: f64,
    /// The pre-baked thumbnail file, when the bundle actually has one. The
    /// TSX always builds the path and lets `<img onError>` fall back; the
    /// existence check happens here instead, on the same background pass that
    /// already stat'd the directory.
    pub thumbnail: Option<PathBuf>,
    pub thumbnail_version: Option<u128>,
    /// `meta.sharing.link` -- Instant Mode cards open this in the browser.
    pub sharing: Option<String>,
}

/// `media_sort_time_millis` (`lib.rs:3966-3972`): the filesystem `created()`
/// time of the path, falling back to `modified()`, then to the epoch.
fn media_sort_time_millis(path: &Path) -> f64 {
    path.metadata()
        .map_or(0.0, |metadata| metadata_sort_time_millis(&metadata))
}

fn metadata_sort_time_millis(metadata: &std::fs::Metadata) -> f64 {
    metadata
        .created()
        .or_else(|_| metadata.modified())
        .unwrap_or(UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0
}

/// `recordings_locations::known_recordings_dirs`: the active recordings
/// directory first, then the default location, then any previously used custom
/// folders -- so switching the storage folder never hides existing recordings.
/// Deduplicated by canonical path; directories that do not exist are skipped.
///
/// `CAP_GPUI_RECORDINGS_DIR` collapses the whole list to that one directory.
/// The override exists so a verification run stays out of the user's library,
/// and a scan that still walked the real one would defeat it.
pub fn known_recordings_dirs() -> Vec<PathBuf> {
    if let Some(dir) = cap_cli_install::recordings_override() {
        return dedupe_existing_dirs(vec![dir]);
    }

    let mut dirs = vec![
        crate::recording::recordings_dir(),
        crate::store::app_data_dir().join("recordings"),
    ];
    dirs.extend(
        crate::store::GeneralSettings::load()
            .previous_recordings_paths
            .iter()
            .map(PathBuf::from)
            .filter(|path| path.is_absolute()),
    );
    dedupe_existing_dirs(dirs)
}

fn dedupe_existing_dirs(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        // Canonicalize so one folder reached by two spellings is scanned once;
        // otherwise every recording in it would be listed twice.
        let key = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        if seen.insert(key) {
            out.push(dir);
        }
    }
    out
}

/// `screenshots_path(app)` (`lib.rs:6721-6726`): `<app data>/screenshots`.
/// Unlike recordings this one is not configurable -- the custom storage folder
/// setting only moves recordings.
pub fn screenshots_dir() -> PathBuf {
    crate::store::app_data_dir().join("screenshots")
}

/// `list_recordings`, narrowed to what a Recents card draws.
///
/// The scan itself is [`recording_items_in`] -- one implementation, so the
/// carousel and the settings page can never disagree about what is in the
/// library.
fn scan_recordings(dirs: &[PathBuf], out: &mut Vec<RecentItem>) {
    out.extend(
        recording_items_in(dirs)
            .take(RECENT_MEDIA_LIMIT)
            .map(|item| RecentItem {
                kind: match item.mode {
                    RecordingMode::Studio => MediaKind::Studio,
                    RecordingMode::Instant => MediaKind::Instant,
                },
                pretty_name: item.pretty_name,
                clip_count: item.clip_count,
                sort_time_millis: item.sort_time_millis,
                thumbnail: item.thumbnail,
                thumbnail_version: item.thumbnail_version,
                sharing: item.sharing,
                bundle: item.path,
            }),
    );
}

// ---------------------------------------------------------------------------
// The whole library -- what the settings Recordings page lists
// ---------------------------------------------------------------------------

/// `RecordingMode`, i.e. `RecordingMetaWithMetadata::mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordingMode {
    Studio,
    Instant,
}

impl RecordingMode {
    /// The tab id and the serialized value: `meta.mode === activeTab()`
    /// compares against `"studio"` / `"instant"`.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Studio => "studio",
            Self::Instant => "instant",
        }
    }

    /// `firstLetterUpperCase()` on the badge -- the mode with its first letter
    /// capitalized, which for these two values is just the label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Studio => "Studio",
            Self::Instant => "Instant",
        }
    }

    /// `IconCapInstant` / `IconCapFilmCut`, the badge and tab glyphs.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Studio => "icons/film-cut.svg",
            Self::Instant => "icons/instant.svg",
        }
    }
}

/// `StudioRecordingStatus` as the page reads it -- the enum is shared by both
/// modes in `RecordingMetaWithMetadata` (an instant recording's own
/// `InProgress` / `Failed` / `Complete` is mapped onto it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingStatus {
    InProgress,
    NeedsRemux,
    Failed { error: String },
    Complete,
}

impl RecordingStatus {
    pub fn is_complete(&self) -> bool {
        matches!(self, Self::Complete)
    }

    pub fn is_in_progress(&self) -> bool {
        matches!(self, Self::InProgress)
    }

    /// The tooltip text on the "Recording failed" badge.
    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Failed { error } => Some(error.as_str()),
            _ => None,
        }
    }
}

/// One `(path, RecordingMetaWithMetadata)` pair out of `list_recordings`,
/// carrying only the fields `recordings.tsx` reads.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingItem {
    /// The `.cap` bundle -- the `path` half of the tuple, and what every row
    /// action takes.
    pub path: PathBuf,
    pub mode: RecordingMode,
    pub status: RecordingStatus,
    pub upload: Option<crate::upload::queue::UploadState>,
    /// `clip_count`, which drives the `"N clips"` badge.
    pub clip_count: u32,
    pub pretty_name: String,
    /// `meta.sharing.link`, which the "Open link" button opens. The id and the
    /// content hash are not read by this page.
    pub sharing: Option<String>,
    pub sort_time_millis: f64,
    /// `${path}/screenshots/display.jpg`, existence-checked here rather than
    /// left to an `<img onError>`.
    pub thumbnail: Option<PathBuf>,
    pub thumbnail_version: Option<u128>,
    pub audio_only: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IncompleteRecordingItem {
    pub(crate) loss: Option<Loss>,
    pub project_path: PathBuf,
    pub pretty_name: String,
    pub segment_count: usize,
    pub estimated_duration_secs: f64,
}

impl RecordingItem {
    pub fn is_active(&self) -> bool {
        self.status == RecordingStatus::InProgress
            || self
                .upload
                .as_ref()
                .is_some_and(crate::upload::queue::UploadState::is_pending)
    }

    /// Complete studio rows open the editor, and so do interrupted ones (a
    /// failed or unfinished recording): the editor recovers them first. Only
    /// the recording being captured right now stays inert.
    pub fn opens_editor(&self, active_recording: Option<&Path>) -> bool {
        self.mode == RecordingMode::Studio
            && !(self.status.is_in_progress() && active_recording == Some(self.path.as_path()))
    }
}

/// `RecordingMetaWithMetadata::new`'s mode (`lib.rs:3888-3925`).
fn recording_mode(meta: &RecordingMeta) -> RecordingMode {
    match &meta.inner {
        RecordingMetaInner::Studio(_) => RecordingMode::Studio,
        RecordingMetaInner::Instant(_) => RecordingMode::Instant,
    }
}

/// `RecordingMetaWithMetadata::new`'s status (`lib.rs:3888-3925`).
fn recording_status(meta: &RecordingMeta) -> RecordingStatus {
    match &meta.inner {
        RecordingMetaInner::Studio(studio) => match &**studio {
            // A `MultipleSegments` meta with no `status` key at all is
            // Complete -- `.unwrap_or(StudioRecordingStatus::Complete)`.
            StudioRecordingMeta::MultipleSegments { inner } => match &inner.status {
                Some(StudioRecordingStatus::InProgress) => RecordingStatus::InProgress,
                Some(StudioRecordingStatus::NeedsRemux) => RecordingStatus::NeedsRemux,
                Some(StudioRecordingStatus::Failed { error }) => RecordingStatus::Failed {
                    error: error.clone(),
                },
                Some(StudioRecordingStatus::Complete) | None => RecordingStatus::Complete,
            },
            StudioRecordingMeta::SingleSegment { .. } => RecordingStatus::Complete,
        },
        RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: false }) => {
            RecordingStatus::NeedsRemux
        }
        RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: true }) => {
            RecordingStatus::InProgress
        }
        RecordingMetaInner::Instant(InstantRecordingMeta::Failed { error }) => {
            RecordingStatus::Failed {
                error: error.clone(),
            }
        }
        RecordingMetaInner::Instant(InstantRecordingMeta::Complete { .. }) => {
            RecordingStatus::Complete
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

const META_MTIME_SETTLE: Duration = Duration::from_secs(3);
const MAX_CACHED_RECORDING_METAS: usize = 4096;
const PARALLEL_SCAN_THRESHOLD: usize = 16;

impl FileStamp {
    fn of(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }

    fn settled_before(&self, read_at: SystemTime) -> bool {
        self.modified
            .and_then(|modified| modified.checked_add(META_MTIME_SETTLE))
            .is_some_and(|settled| settled < read_at)
    }
}

struct CachedRecordingMeta {
    stamp: FileStamp,
    read_at: SystemTime,
    bytes: Option<Arc<[u8]>>,
    meta: Arc<RecordingMeta>,
    last_used: AtomicU64,
}

static RECORDING_META_CACHE: LazyLock<RwLock<HashMap<PathBuf, CachedRecordingMeta>>> =
    LazyLock::new(Default::default);
static RECORDING_META_CLOCK: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
struct ParseCounterGuard(u64);

#[cfg(test)]
impl Drop for ParseCounterGuard {
    fn drop(&mut self) {
        RECORDING_META_PARSE_WATCHERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _, _)| *id != self.0);
    }
}

#[cfg(test)]
type ParseWatcher = (u64, PathBuf, Arc<std::sync::atomic::AtomicUsize>);

#[cfg(test)]
static RECORDING_META_PARSE_WATCHERS: LazyLock<std::sync::Mutex<Vec<ParseWatcher>>> =
    LazyLock::new(Default::default);

#[cfg(test)]
static RECORDING_META_PARSE_WATCHER_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
pub(crate) fn clear_recording_meta_cache_under(root: &Path) {
    RECORDING_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|path, _| !path.starts_with(root));
}

#[cfg(test)]
pub(crate) fn count_recording_meta_parses_under<T>(
    root: &Path,
    run: impl FnOnce() -> T,
) -> (T, usize) {
    let id = RECORDING_META_PARSE_WATCHER_ID.fetch_add(1, Ordering::Relaxed);
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    RECORDING_META_PARSE_WATCHERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((id, root.to_path_buf(), Arc::clone(&count)));
    let _guard = ParseCounterGuard(id);
    let result = run();
    (result, count.load(Ordering::Relaxed))
}

#[cfg(test)]
pub(crate) fn list_recordings_serial_uncached_in(
    dirs: &[PathBuf],
) -> Vec<(RecordingItem, Option<u128>)> {
    let mut paths = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || is_fresh_blank(&path) {
                continue;
            }
            let sort_time_millis = media_sort_time_millis(&path);
            paths.push((path, sort_time_millis));
        }
    }
    paths.sort_by(|(_, a), (_, b)| b.total_cmp(a));
    paths
        .into_iter()
        .filter_map(|(path, sort_time_millis)| {
            let meta = RecordingMeta::load_for_project(&path).ok()?;
            let item = recording_item(path, &meta, sort_time_millis);
            let version = item.thumbnail.as_deref().and_then(source_version);
            Some((item, version))
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn list_screenshots_serial_uncached_in(dir: &Path) -> Vec<ScreenshotItem> {
    let mut bundles = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let bundle = entry.path();
            if bundle.extension().and_then(|ext| ext.to_str()) != Some("cap") || !bundle.is_dir() {
                continue;
            }
            if let Some((png, sort_time_millis)) = screenshot_png(&bundle) {
                bundles.push((bundle, png, sort_time_millis));
            }
        }
    }
    bundles.sort_by(|(_, _, a), (_, _, b)| b.total_cmp(a));
    bundles
        .into_iter()
        .filter_map(|(bundle, png, sort_time_millis)| {
            let meta = RecordingMeta::load_for_project(&bundle).ok()?;
            let thumbnail = if crate::screenshot_canvas::stale_edit::is_stale(&bundle) {
                crate::screenshot_canvas::stale_edit::request(&bundle);
                None
            } else {
                Some(
                    crate::screenshot_canvas::output::edited_image(&bundle)
                        .unwrap_or_else(|| png.clone()),
                )
            };
            Some(ScreenshotItem {
                hdr_original: crate::screenshot::hdr_original_path(&png),
                path: png,
                pretty_name: meta.pretty_name,
                sort_time_millis,
                thumbnail_version: thumbnail.as_deref().and_then(source_version),
                thumbnail,
                bundle,
            })
        })
        .collect()
}

fn next_meta_cache_tick() -> u64 {
    RECORDING_META_CLOCK.fetch_add(1, Ordering::Relaxed)
}

fn evict_recording_meta_cache(project_path: &Path) {
    let present = RECORDING_META_CACHE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(project_path);
    if present {
        RECORDING_META_CACHE
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(project_path);
    }
}

fn insert_recording_meta_cache(entries: Vec<(PathBuf, CachedRecordingMeta)>) {
    if entries.is_empty() {
        return;
    }
    let mut cache = RECORDING_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (path, entry) in entries {
        cache.insert(path, entry);
    }
    if cache.len() > MAX_CACHED_RECORDING_METAS {
        let mut ages: Vec<u64> = cache
            .values()
            .map(|entry| entry.last_used.load(Ordering::Relaxed))
            .collect();
        ages.sort_unstable();
        let target = MAX_CACHED_RECORDING_METAS / 2;
        let remove_count = cache.len().saturating_sub(target);
        let cutoff = ages[remove_count.min(ages.len().saturating_sub(1))];
        cache.retain(|_, entry| entry.last_used.load(Ordering::Relaxed) > cutoff);
        if cache.len() > MAX_CACHED_RECORDING_METAS {
            let excess = cache.len() - MAX_CACHED_RECORDING_METAS;
            let to_remove: Vec<PathBuf> = cache.keys().take(excess).cloned().collect();
            for key in to_remove {
                cache.remove(&key);
            }
        }
    }
}

fn load_recording_meta_uncached(project_path: &Path) -> Option<RecordingMeta> {
    #[cfg(test)]
    {
        let watchers = RECORDING_META_PARSE_WATCHERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (_, root, count) in watchers.iter() {
            if project_path.starts_with(root) {
                count.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    RecordingMeta::load_for_project(project_path).ok()
}

fn load_recording_meta_cached(project_path: &Path) -> Option<Arc<RecordingMeta>> {
    load_recording_meta_with_batch(project_path, None)
}

fn load_recording_meta_with_batch(
    project_path: &Path,
    batch: Option<&mut Vec<(PathBuf, CachedRecordingMeta)>>,
) -> Option<Arc<RecordingMeta>> {
    let meta_path = project_path.join("recording-meta.json");
    let read_at = SystemTime::now();
    let stamp = match std::fs::metadata(&meta_path) {
        Ok(metadata) => FileStamp::of(&metadata),
        Err(_) => {
            evict_recording_meta_cache(project_path);
            return None;
        }
    };

    let cached_hit = {
        let cache = RECORDING_META_CACHE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get(project_path).and_then(|entry| {
            if entry.stamp != stamp {
                return None;
            }
            if entry.stamp.settled_before(entry.read_at) {
                entry
                    .last_used
                    .store(next_meta_cache_tick(), Ordering::Relaxed);
                return Some((None, Arc::clone(&entry.meta)));
            }
            entry
                .bytes
                .as_ref()
                .map(|bytes| (Some(Arc::clone(bytes)), Arc::clone(&entry.meta)))
        })
    };

    if let Some((unsettled_bytes, cached_meta)) = cached_hit {
        let Some(expected_bytes) = unsettled_bytes else {
            return Some(cached_meta);
        };
        if let Ok(bytes) = std::fs::read(&meta_path)
            && bytes.as_slice() == expected_bytes.as_ref()
        {
            if stamp.settled_before(read_at) {
                let promoted = CachedRecordingMeta {
                    stamp,
                    read_at,
                    bytes: None,
                    meta: Arc::clone(&cached_meta),
                    last_used: AtomicU64::new(next_meta_cache_tick()),
                };
                match batch {
                    Some(pending) => pending.push((project_path.to_path_buf(), promoted)),
                    None => {
                        insert_recording_meta_cache(vec![(project_path.to_path_buf(), promoted)])
                    }
                }
            }
            return Some(cached_meta);
        }
    }

    let settled = stamp.settled_before(read_at);
    let bytes_before = (!settled).then(|| std::fs::read(&meta_path).ok()).flatten();
    let Some(meta) = load_recording_meta_uncached(project_path) else {
        evict_recording_meta_cache(project_path);
        return None;
    };
    let meta = Arc::new(meta);
    let should_cache = if settled {
        true
    } else {
        bytes_before.is_some()
            && std::fs::metadata(&meta_path)
                .ok()
                .is_some_and(|after| FileStamp::of(&after) == stamp)
    };
    if should_cache {
        let entry = CachedRecordingMeta {
            stamp,
            read_at,
            bytes: bytes_before.map(Arc::from),
            meta: Arc::clone(&meta),
            last_used: AtomicU64::new(next_meta_cache_tick()),
        };
        match batch {
            Some(pending) => pending.push((project_path.to_path_buf(), entry)),
            None => insert_recording_meta_cache(vec![(project_path.to_path_buf(), entry)]),
        }
    }
    Some(meta)
}

fn map_chunks_ordered<T, U, F>(items: Vec<T>, worker: F) -> Vec<U>
where
    T: Sync,
    U: Send,
    F: Fn(&[T]) -> Vec<U> + Sync,
{
    if items.len() < PARALLEL_SCAN_THRESHOLD {
        return worker(&items);
    }
    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8)
        .min(items.len());
    if threads <= 1 {
        return worker(&items);
    }
    let chunk_size = items.len().div_ceil(threads);
    let chunks: Vec<&[T]> = items.chunks(chunk_size).collect();
    std::thread::scope(|scope| {
        let (&first, rest) = chunks.split_first().expect("non-empty chunks");
        let mut handles = Vec::with_capacity(rest.len());
        for (idx, &chunk) in rest.iter().enumerate() {
            let worker_ref = &worker;
            let handle = std::thread::Builder::new()
                .name("library-scan".into())
                .spawn_scoped(scope, move || worker_ref(chunk))
                .ok();
            handles.push((idx + 1, handle));
        }
        let mut out = worker(first);
        for (chunk_idx, handle) in handles {
            let part = match handle {
                Some(handle) => handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
                None => worker(chunks[chunk_idx]),
            };
            out.extend(part);
        }
        out
    })
}

fn is_dir_entry(entry: &std::fs::DirEntry, path: &Path) -> bool {
    match entry.file_type() {
        Ok(ft) if ft.is_dir() => true,
        Ok(ft) if ft.is_symlink() => path.is_dir(),
        Ok(_) => false,
        Err(_) => path.is_dir(),
    }
}

fn collect_recording_candidates(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let is_candidate = match entry.file_type() {
                Ok(ft) => ft.is_dir() || ft.is_symlink(),
                Err(_) => true,
            };
            if is_candidate {
                candidates.push(entry.path());
            }
        }
    }
    candidates
}

#[cfg(test)]
thread_local! {
    /// Full [`RecordingItem`]s built on this test thread. Recovery must stay on
    /// [`ScannedRecording`], so its tests can pin that this does not move.
    static RECORDING_ITEM_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `RecordingMetaWithMetadata::new` (`lib.rs:3888-3925`), plus the filesystem
/// lookups a card needs.
fn recording_item(path: PathBuf, meta: &RecordingMeta, sort_time_millis: f64) -> RecordingItem {
    recording_item_with_version(path, meta, sort_time_millis).0
}

fn recording_item_with_version(
    path: PathBuf,
    meta: &RecordingMeta,
    sort_time_millis: f64,
) -> (RecordingItem, Option<u128>) {
    let mode = recording_mode(meta);
    let clip_count = match &meta.inner {
        RecordingMetaInner::Studio(studio) => match &**studio {
            StudioRecordingMeta::MultipleSegments { inner } => inner.segments.len() as u32,
            StudioRecordingMeta::SingleSegment { .. } => 1,
        },
        RecordingMetaInner::Instant(_) => 1,
    };
    let status = recording_status(meta);
    let audio_only = meta
        .studio_meta()
        .is_some_and(StudioRecordingMeta::is_audio_only);

    #[cfg(test)]
    RECORDING_ITEM_BUILDS.with(|builds| builds.set(builds.get() + 1));

    let (thumbnail, thumbnail_version, thumb_source_version) = if audio_only {
        (None, None, None)
    } else {
        let preview = path.join("screenshots/preview.jpg");
        let chosen = match preview.metadata() {
            Ok(metadata) if metadata.is_file() => Some((preview, metadata)),
            _ => {
                let display = bundle_thumbnail_path(&path);
                match display.metadata() {
                    Ok(metadata) if metadata.is_file() => Some((display, metadata)),
                    _ => None,
                }
            }
        };
        match chosen {
            Some((thumb, metadata)) => (
                Some(thumb),
                metadata_mtime_nanos(&metadata),
                metadata_source_version(&metadata),
            ),
            None => (None, None, None),
        }
    };
    let (status, upload, sharing) = match crate::upload::queue::status(&path, meta) {
        Ok(_)
            if mode == RecordingMode::Instant
                && cap_recording::instant_video::ensure_finished(&path.join("content"))
                    .is_err() =>
        {
            (RecordingStatus::InProgress, None, None)
        }
        Ok(upload) => {
            let upload = if mode == RecordingMode::Instant {
                upload.or_else(|| crate::upload::queue::legacy_state(meta))
            } else {
                None
            };
            (
                status,
                upload,
                meta.sharing.as_ref().map(|sharing| sharing.link.clone()),
            )
        }
        Err(loss) => {
            let status = match status {
                RecordingStatus::Complete | RecordingStatus::Failed { .. } => {
                    RecordingStatus::Failed {
                        error: loss.message().into(),
                    }
                }
                status => status,
            };
            (status, None, None)
        }
    };
    (
        RecordingItem {
            upload,
            mode,
            status,
            clip_count,
            pretty_name: meta.pretty_name.clone(),
            sharing,
            sort_time_millis,
            thumbnail_version,
            thumbnail,
            audio_only,
            path,
        },
        thumb_source_version,
    )
}

/// `list_recordings` (`lib.rs:3971-3999`), against explicit directories.
///
/// Every subdirectory of every known recordings folder whose
/// `recording-meta.json` parses; a directory whose meta is missing or corrupt
/// is skipped without a word, because `get_recording_meta` returns `Err` and
/// the `if let Ok` drops it. There is no `.cap` extension filter -- that is the
/// screenshots scan's rule, not this one. Sorted newest first by
/// `sort_time_millis`, which is the directory's own creation time recomputed on
/// every call.
///
/// Recordings only: `list_screenshots` is a separate command behind a separate
/// settings page.
pub fn list_recordings_in(dirs: &[PathBuf]) -> Vec<RecordingItem> {
    list_recordings_for_library_scan_in(dirs)
        .into_iter()
        .map(|(item, _)| item)
        .collect()
}

pub(crate) fn list_recordings_for_library_scan_in(
    dirs: &[PathBuf],
) -> Vec<(RecordingItem, Option<u128>)> {
    let candidates = collect_recording_candidates(dirs);
    let mut items = map_chunks_ordered(candidates, |chunk| {
        let mut pending = Vec::new();
        let mut out = Vec::with_capacity(chunk.len());
        for path in chunk {
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if !metadata.is_dir() || is_fresh_blank(path) {
                continue;
            }
            let sort_time_millis = metadata_sort_time_millis(&metadata);
            let Some(meta) = load_recording_meta_with_batch(path, Some(&mut pending)) else {
                continue;
            };
            out.push(recording_item_with_version(
                path.clone(),
                &meta,
                sort_time_millis,
            ));
        }
        insert_recording_meta_cache(pending);
        out
    });
    items.sort_by(|(a, _), (b, _)| b.sort_time_millis.total_cmp(&a.sort_time_millis));
    items
}

fn recording_items_in(dirs: &[PathBuf]) -> impl Iterator<Item = RecordingItem> {
    scanned_recordings_in(dirs).map(ScannedRecording::into_item)
}

/// A recording directory after its metadata has been parsed, before the
/// filesystem work a card needs (upload state, thumbnails, preview mtimes).
///
/// Both the library listing and the recovery scan walk every bundle, but
/// recovery drops complete recordings before it needs any of those fields.
/// Keeping this intermediate means the scan parses each `recording-meta.json`
/// once and recovery only pays for recordings it can actually return.
///
/// Skipping the fields is state-neutral: `upload::queue::status` only reads the
/// saved upload state (and settings for legacy records), and the thumbnail
/// checks are `stat`s.
struct ScannedRecording {
    path: PathBuf,
    meta: Arc<RecordingMeta>,
    sort_time_millis: f64,
}

impl ScannedRecording {
    fn status(&self) -> RecordingStatus {
        recording_status(&self.meta)
    }

    fn into_item(self) -> RecordingItem {
        recording_item(self.path, &self.meta, self.sort_time_millis)
    }
}

fn scanned_recordings_in(dirs: &[PathBuf]) -> impl Iterator<Item = ScannedRecording> {
    let mut paths = Vec::new();
    for path in collect_recording_candidates(dirs) {
        let Ok(metadata) = path.metadata() else {
            continue;
        };
        if !metadata.is_dir() || is_fresh_blank(&path) {
            continue;
        }
        let sort_time_millis = metadata_sort_time_millis(&metadata);
        paths.push((path, sort_time_millis));
    }
    paths.sort_by(|(_, a), (_, b)| b.total_cmp(a));
    paths.into_iter().filter_map(|(path, sort_time_millis)| {
        let meta = load_recording_meta_cached(&path)?;
        Some(ScannedRecording {
            path,
            meta,
            sort_time_millis,
        })
    })
}

fn scanned_recordings_all_in(dirs: &[PathBuf]) -> Vec<ScannedRecording> {
    let candidates = collect_recording_candidates(dirs);
    let mut recordings = map_chunks_ordered(candidates, |chunk| {
        let mut pending = Vec::new();
        let mut out = Vec::with_capacity(chunk.len());
        for path in chunk {
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if !metadata.is_dir() || is_fresh_blank(path) {
                continue;
            }
            let sort_time_millis = metadata_sort_time_millis(&metadata);
            let Some(meta) = load_recording_meta_with_batch(path, Some(&mut pending)) else {
                continue;
            };
            out.push(ScannedRecording {
                path: path.clone(),
                meta,
                sort_time_millis,
            });
        }
        insert_recording_meta_cache(pending);
        out
    });
    recordings.sort_by(|a, b| b.sort_time_millis.total_cmp(&a.sort_time_millis));
    recordings
}

pub fn recording_at(path: &Path) -> Option<RecordingItem> {
    let meta = load_recording_meta_cached(path)?;
    Some(recording_item(
        path.to_path_buf(),
        &meta,
        media_sort_time_millis(path),
    ))
}

/// `list_recordings` against the real library.
pub fn list_recordings() -> Vec<RecordingItem> {
    list_recordings_in(&known_recordings_dirs())
}

pub fn list_recordings_limited(limit: usize) -> Vec<RecordingItem> {
    recording_items_in(&known_recordings_dirs())
        .take(limit)
        .collect()
}

pub fn find_incomplete_recordings_in(
    dirs: &[PathBuf],
    active_recording: Option<&Path>,
) -> Vec<IncompleteRecordingItem> {
    scanned_recordings_all_in(dirs)
        .into_iter()
        .filter(|recording| {
            let status = recording.status();
            (matches!(
                status,
                RecordingStatus::InProgress | RecordingStatus::NeedsRemux
            ) || (matches!(status, RecordingStatus::Failed { .. })
                && (recording_mode(&recording.meta) == RecordingMode::Studio
                    || (Loss::salvage_reason(&recording.meta).is_some()
                        && recording
                            .path
                            .join("content/output.mp4")
                            .symlink_metadata()
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)))))
                && active_recording != Some(recording.path.as_path())
                && is_recording_after_recovery_cutoff(
                    &recording.meta.pretty_name,
                    recording.sort_time_millis,
                )
                && !cap_recording::recovery::is_recording_elsewhere(&recording.path)
        })
        .filter_map(|recording| {
            let ScannedRecording { path, meta, .. } = recording;
            if recording_mode(&meta) == RecordingMode::Instant {
                cap_recording::instant_video::ensure_finished(&path.join("content")).ok()?;
                let display = path.join("content/display");
                if !display.join("init.mp4").is_file() {
                    return None;
                }
                let segment_count = std::fs::read_dir(display)
                    .ok()?
                    .filter_map(Result::ok)
                    .filter(|entry| RecoveryManager::is_m4s_complete(&entry.path()))
                    .count();
                return (segment_count > 0).then_some(IncompleteRecordingItem {
                    loss: Loss::for_recovery(&path, &meta),
                    project_path: path,
                    pretty_name: meta.pretty_name.clone(),
                    segment_count,
                    estimated_duration_secs: 0.0,
                });
            }
            let incomplete = RecoveryManager::inspect_recording(&path)?;
            (!incomplete.recoverable_segments.is_empty()).then_some(IncompleteRecordingItem {
                loss: None,
                project_path: path,
                pretty_name: meta.pretty_name.clone(),
                segment_count: incomplete.recoverable_segments.len(),
                estimated_duration_secs: incomplete.estimated_duration.as_secs_f64(),
            })
        })
        .collect()
}

pub fn find_incomplete_recordings() -> Vec<IncompleteRecordingItem> {
    find_incomplete_recordings_in(&known_recordings_dirs(), None)
}

fn is_recording_after_recovery_cutoff(pretty_name: &str, sort_time_millis: f64) -> bool {
    let Some(date) = pretty_name
        .strip_prefix("Cap ")
        .and_then(|name| name.split(" at ").next())
        .and_then(|value| chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").ok())
        .or_else(|| {
            chrono::DateTime::from_timestamp_millis(sort_time_millis as i64)
                .map(|timestamp| timestamp.date_naive())
        })
    else {
        return false;
    };

    chrono::NaiveDate::from_ymd_opt(2025, 12, 31).is_some_and(|cutoff| date > cutoff)
}

pub(crate) fn recover_incomplete_recording(
    project_path: &Path,
) -> Result<(PathBuf, Option<Loss>), String> {
    let path = recover_incomplete_recording_in(&known_recordings_dirs(), project_path)?;
    let loss = recovered_recording_loss(&path);
    Ok((path, loss))
}

fn recovered_recording_loss(project: &Path) -> Option<Loss> {
    if !project.join("content/output.mp4").is_file() {
        return None;
    }
    match RecordingMeta::load_for_project(project) {
        Ok(meta) => Loss::for_recovery(project, &meta),
        Err(_) => Some(Loss::Unverified),
    }
}

fn recover_incomplete_recording_in(
    dirs: &[PathBuf],
    project_path: &Path,
) -> Result<PathBuf, String> {
    if project_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
        || !dirs.iter().any(|dir| project_path.starts_with(dir))
    {
        return Err("Path is not inside a recordings directory".to_string());
    }

    let canonical_path = project_path
        .canonicalize()
        .map_err(|error| format!("Failed to resolve recording path: {error}"))?;
    if !dirs.iter().any(|dir| {
        dir.canonicalize()
            .is_ok_and(|canonical_dir| canonical_path.starts_with(canonical_dir))
    }) {
        return Err("Path is not inside a recordings directory".to_string());
    }

    if cap_recording::recovery::is_recording_elsewhere(&canonical_path) {
        return Err(tr::main::recovery::error::still_recording().to_string());
    }
    let meta = RecordingMeta::load_for_project(&canonical_path)
        .map_err(|error| format!("Failed to load recording metadata: {error}"))?;
    if matches!(meta.inner, RecordingMetaInner::Instant(_)) {
        cap_recording::recovery::validate_recovery_paths(project_path)
            .map_err(|error| recovery_failure_message(&error, project_path))?;
        let _upload_lock = UploadLock::acquire(&canonical_path).map_err(|error| {
            format!("Could not lock the instant recording for recovery: {error}")
        })?;
        return crate::recording::recover_instant_recording(&canonical_path)
            .map_err(|error| format!("Could not save the instant recording: {error:#}"));
    }
    let Some(studio) = meta.studio_meta() else {
        return Err("Only incomplete studio recordings can be recovered".to_string());
    };
    if matches!(studio.status(), StudioRecordingStatus::Complete) {
        return Ok(canonical_path);
    }

    let incomplete = RecoveryManager::inspect_recording(project_path).ok_or_else(|| {
        tr::main::recovery::error::nothing_saved(canonical_path.display()).to_string()
    })?;
    crate::recording::ensure_finalization_storage(
        &canonical_path,
        cap_utils::disk_space::FinalizationKind::Studio,
    )
    .map_err(|error| {
        tr::main::recovery::error::storage(format!("{error:#}"), canonical_path.display())
            .to_string()
    })?;
    let recovered = RecoveryManager::salvage(&incomplete)
        .map_err(|error| recovery_failure_message(&error, &canonical_path))?;
    let display = match &recovered.meta {
        StudioRecordingMeta::SingleSegment { segment } => {
            segment.display.path.to_path(&recovered.project_path)
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .first()
            .map(|segment| segment.display.path.to_path(&recovered.project_path))
            .ok_or_else(|| "Recovered recording has no display segments".to_string())?,
    };
    if let Err(error) = create_screenshot(
        &display,
        &bundle_thumbnail_path(&recovered.project_path),
        None,
    ) {
        tracing::warn!(path = %recovered.project_path.display(), %error, "failed to create recovered recording thumbnail");
    }

    Ok(recovered.project_path)
}

fn recovery_failure_message(
    error: &cap_recording::recovery::RecoveryError,
    project_path: &Path,
) -> String {
    use cap_recording::recovery::RecoveryError;
    let path = project_path.display();
    match error {
        RecoveryError::NoRecoverableSegments => {
            tr::main::recovery::error::nothing_saved(path).to_string()
        }
        error if is_storage_full(error) => {
            tr::main::recovery::error::storage(error.to_string(), path).to_string()
        }
        error => tr::main::recovery::error::rebuild_failed(error.to_string(), path).to_string(),
    }
}

/// A full disk can surface as the recovery's own IO error or inside the FFmpeg
/// remux that rebuilds a track, so the remux error's chain is checked too.
fn is_storage_full(error: &cap_recording::recovery::RecoveryError) -> bool {
    use cap_recording::recovery::RecoveryError;
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(match error {
        RecoveryError::VideoConcat(remux)
        | RecoveryError::AudioConcat(remux)
        | RecoveryError::MediaMerge(remux) => remux,
        error => error,
    });
    while let Some(error) = current {
        if error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::StorageFull)
            || error.to_string().contains("No space left on device")
        {
            return true;
        }
        current = error.source();
    }
    false
}

/// Recovers a studio recording that a crash, a force quit or a failed stop left
/// unfinished, so the editor can open it. Returns whether it recovered
/// anything. Complete recordings, the recording being captured right now and
/// bundles outside the library are left alone, and so is a recording that
/// still needs its remux but `opens_as_is` (the editor reads its fragments
/// directly, as it always has) and holds no footage that direct read skips.
pub fn recover_interrupted_for_editing(
    project_path: &Path,
    active_recording: Option<&Path>,
    opens_as_is: impl FnOnce(&Path) -> bool,
) -> Result<bool, String> {
    recover_interrupted_for_editing_in(
        &known_recordings_dirs(),
        project_path,
        active_recording,
        opens_as_is,
    )
}

fn recover_interrupted_for_editing_in(
    dirs: &[PathBuf],
    project_path: &Path,
    active_recording: Option<&Path>,
    opens_as_is: impl FnOnce(&Path) -> bool,
) -> Result<bool, String> {
    let active = active_recording.is_some_and(|active| {
        active == project_path || active.canonicalize().ok() == project_path.canonicalize().ok()
    });
    let library_path = project_path.canonicalize().ok().and_then(|canonical| {
        dirs.iter().find_map(|dir| {
            let relative = canonical.strip_prefix(dir.canonicalize().ok()?).ok()?;
            Some(dir.join(relative))
        })
    });
    let Some(library_path) = library_path.filter(|_| !active) else {
        return Ok(false);
    };
    // A recovery an earlier run left part way (or an older build stranded)
    // is put back first, so everything below sees the original layout.
    RecoveryManager::restore_interrupted_recovery(project_path)
        .map_err(|error| recovery_failure_message(&error, project_path))?;
    let Ok(meta) = RecordingMeta::load_for_project(project_path) else {
        return Ok(false);
    };
    let Some(studio) = meta.studio_meta() else {
        return Ok(false);
    };
    if !matches!(studio.status(), StudioRecordingStatus::Complete)
        && cap_recording::recovery::is_recording_elsewhere(project_path)
    {
        return Err(tr::main::recovery::error::still_recording().to_string());
    }
    let interrupted = match studio.status() {
        StudioRecordingStatus::Complete => false,
        // The editor reads only the top-level fragments, so footage from a
        // restarted muxer or a pending fragment needs recovery to join it.
        StudioRecordingStatus::NeedsRemux => {
            (studio.is_audio_only()
                && RecoveryManager::audio_only_needs_recovery(project_path, &meta))
                || RecoveryManager::has_media_beyond_direct_read(project_path, studio)
                || !opens_as_is(project_path)
        }
        StudioRecordingStatus::Failed { .. } | StudioRecordingStatus::InProgress => true,
    };
    if !interrupted {
        return Ok(false);
    }
    #[cfg(windows)]
    if cap_recording::recovery::finishing::contains(project_path) {
        return Err(tr::dialog::saving::in_background().to_string());
    }
    if RecoveryManager::inspect_recording(project_path).is_none() {
        let has_segments = match studio {
            StudioRecordingMeta::MultipleSegments { inner } => !inner.segments.is_empty(),
            StudioRecordingMeta::SingleSegment { .. } => true,
        };
        return match studio.status() {
            StudioRecordingStatus::Failed { .. } if has_segments && !studio.is_audio_only() => {
                Ok(false)
            }
            _ => Err(tr::main::recovery::error::nothing_saved(project_path.display()).to_string()),
        };
    }
    tracing::info!(path = %project_path.display(), "recovering an interrupted recording before editing");
    recover_incomplete_recording_in(dirs, &library_path).map(|_| true)
}

struct HeldProject {
    id: u64,
    path: PathBuf,
    resolved: Option<PathBuf>,
}

/// A project folder's real location: its parent resolved through symlinks,
/// plus its own name. A recording registers its folder before creating it, so
/// this cannot canonicalize the folder itself.
fn resolved_project_path(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?.canonicalize().ok()?;
    Some(parent.join(path.file_name()?))
}

/// Project folders that something in the app owns for a while.
struct HeldProjects(std::sync::Mutex<Vec<HeldProject>>);

impl HeldProjects {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(Vec::new()))
    }

    fn projects(&self) -> std::sync::MutexGuard<'_, Vec<HeldProject>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn hold(&self, project_dir: &Path) -> u64 {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let resolved = resolved_project_path(project_dir);
        self.projects().push(HeldProject {
            id,
            path: project_dir.to_path_buf(),
            resolved,
        });
        id
    }

    fn release(&self, id: u64) {
        self.projects().retain(|project| project.id != id);
    }

    /// Compares `path` with the spelling the folder was held under and with
    /// its resolved location, without touching the filesystem.
    fn holds(&self, path: &Path) -> bool {
        self.projects()
            .iter()
            .any(|project| project.path == path || project.resolved.as_deref() == Some(path))
    }

    /// Whether the folder is held under any path that leads to it.
    fn holds_resolved(&self, path: &Path) -> bool {
        self.holds(path)
            || [path.canonicalize().ok(), resolved_project_path(path)]
                .iter()
                .flatten()
                .any(|resolved| self.holds(resolved))
    }
}

static IN_PROGRESS_PROJECTS: HeldProjects = HeldProjects::new();
static EDITOR_PROJECTS: HeldProjects = HeldProjects::new();
static DELETING_PROJECTS: HeldProjects = HeldProjects::new();

fn fresh_blank_key(path: &Path) -> PathBuf {
    path.canonicalize()
        .or_else(|_| resolved_project_path(path).ok_or(()))
        .unwrap_or_else(|_| path.to_path_buf())
}

struct FreshBlankProjects(std::sync::Mutex<HashSet<PathBuf>>);

impl FreshBlankProjects {
    fn new() -> Self {
        Self(std::sync::Mutex::new(HashSet::new()))
    }

    fn projects(&self) -> std::sync::MutexGuard<'_, HashSet<PathBuf>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn mark(&self, path: &Path) {
        let key = fresh_blank_key(path);
        self.projects().insert(key);
    }

    fn contains(&self, path: &Path) -> bool {
        {
            let projects = self.projects();
            if projects.is_empty() {
                return false;
            }
            if projects.contains(path) {
                return true;
            }
        }
        let key = fresh_blank_key(path);
        self.projects().contains(&key)
    }

    fn take(&self, path: &Path) -> bool {
        {
            let mut projects = self.projects();
            if projects.is_empty() {
                return false;
            }
            if projects.remove(path) {
                return true;
            }
        }
        let key = fresh_blank_key(path);
        let mut projects = self.projects();
        projects.remove(&key) || projects.remove(path)
    }

    fn take_key(&self, key: &Path, raw: &Path) -> bool {
        let mut projects = self.projects();
        if projects.is_empty() {
            return false;
        }
        projects.remove(key) || projects.remove(raw)
    }
}

static FRESH_BLANK_PROJECTS: std::sync::LazyLock<FreshBlankProjects> =
    std::sync::LazyLock::new(FreshBlankProjects::new);

/// Held while an editor or a delete looks for the other and registers itself,
/// so one of the two always sees the other.
static EDITOR_OR_DELETE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn editor_or_delete() -> std::sync::MutexGuard<'static, ()> {
    EDITOR_OR_DELETE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Marks a project folder as owned by a live recording until dropped. The
/// recording holds it from start until its stop, including Studio
/// finalization, has finished, so the library cannot delete the folder out
/// from under the capture or the finalizer.
pub struct RecordingInProgress(u64);

impl RecordingInProgress {
    pub fn begin(project_dir: &Path) -> Self {
        Self(IN_PROGRESS_PROJECTS.hold(project_dir))
    }
}

impl Drop for RecordingInProgress {
    fn drop(&mut self) {
        IN_PROGRESS_PROJECTS.release(self.0);
    }
}

/// Whether a live recording (or its stop) still owns `path`. Compares `path`
/// with the spelling the recording started under and with its resolved
/// location, without touching the filesystem, so it is cheap enough for a
/// render. [`ensure_not_recording_in_progress`] resolves `path` as well.
pub fn is_recording_in_progress(path: &Path) -> bool {
    IN_PROGRESS_PROJECTS.holds(path)
}

/// Refuses a project folder a live recording still owns, under any path that
/// leads to it.
pub fn ensure_not_recording_in_progress(path: &Path) -> Result<(), String> {
    if IN_PROGRESS_PROJECTS.holds_resolved(path)
        || cap_recording::recovery::is_recording_elsewhere(path)
    {
        return Err(tr::dialog::delete_recording::recording_active().to_string());
    }
    Ok(())
}

/// Marks a project folder as open in an editor window until dropped. The
/// editor keeps the project's media open and writes its edits back into the
/// folder, so the library refuses to delete it from under the window. The
/// editor's own Delete and a delete from the Settings recordings row or a
/// library card close the window, which lets go, before they delete.
pub struct ProjectOpenInEditor {
    id: u64,
    _edit_lock: Option<ProjectEditLock>,
}

impl ProjectOpenInEditor {
    pub fn begin(project_dir: &Path) -> Option<Self> {
        let _claim = editor_or_delete();
        if DELETING_PROJECTS.holds_resolved(project_dir) {
            return None;
        }
        let edit_lock = match ProjectEditLock::try_acquire(project_dir) {
            Ok(guard) => Some(guard),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return None,
            Err(error) => {
                tracing::warn!(path = %project_dir.display(), %error, "Opening editor without a project edit lock");
                None
            }
        };
        Some(Self {
            id: EDITOR_PROJECTS.hold(project_dir),
            _edit_lock: edit_lock,
        })
    }
}

impl Drop for ProjectOpenInEditor {
    fn drop(&mut self) {
        EDITOR_PROJECTS.release(self.id);
    }
}

/// Refuses a project folder an editor window has open, under any path that
/// leads to it.
pub fn ensure_not_open_in_editor(path: &Path) -> Result<(), String> {
    if EDITOR_PROJECTS.holds_resolved(path) {
        return Err(tr::dialog::delete_recording::open_in_editor().to_string());
    }
    Ok(())
}

/// Reserves a project folder for a delete until dropped. It is refused while
/// an editor window has the folder open, and no editor can open the folder
/// while it is held, so a delete that waits (on an upload to cancel, on a
/// thumbnail still being written) cannot pull the folder from under an editor
/// that opened in the meantime.
pub struct ProjectBeingDeleted(u64);

impl ProjectBeingDeleted {
    pub fn begin(path: &Path) -> Result<Self, String> {
        let _claim = editor_or_delete();
        ensure_not_open_in_editor(path)?;
        let resolved = path.canonicalize();
        Ok(Self(
            DELETING_PROJECTS.hold(resolved.as_deref().unwrap_or(path)),
        ))
    }
}

impl Drop for ProjectBeingDeleted {
    fn drop(&mut self) {
        DELETING_PROJECTS.release(self.0);
    }
}

pub fn is_being_deleted(path: &Path) -> bool {
    DELETING_PROJECTS.holds_resolved(path)
}

pub fn mark_fresh_blank(path: &Path) {
    FRESH_BLANK_PROJECTS.mark(path);
}

pub fn is_fresh_blank(path: &Path) -> bool {
    FRESH_BLANK_PROJECTS.contains(path)
}

pub fn take_fresh_blank(path: &Path) -> bool {
    FRESH_BLANK_PROJECTS.take(path)
}

pub fn release_fresh_blank(path: &Path, cx: &mut App) -> bool {
    if !take_fresh_blank(path) {
        return false;
    }
    let path = path.to_path_buf();
    cx.defer(move |cx| {
        cx.add_recent_document(dunce::simplified(&path));
        crate::import::refresh_libraries(cx);
    });
    true
}

fn delete_fresh_blank_with(
    path: &Path,
    delete: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<bool, String> {
    if !is_fresh_blank(path) {
        return Ok(false);
    }
    let key = fresh_blank_key(path);
    let result = delete(path);
    FRESH_BLANK_PROJECTS.take_key(&key, path);
    result.map(|()| true)
}

pub fn delete_fresh_blank_directory(path: &Path) -> Result<bool, String> {
    delete_fresh_blank_with(path, delete_recording_directory)
}

/// Existing targets and roots are canonicalized before containment is checked.
/// This keeps symlink escapes outside the allow-list while accepting Windows
/// editor paths whose canonical form has a `\\?\` prefix. A missing strict child
/// of an allowed root remains a no-op success.
pub fn delete_recording_directory_in(dirs: &[PathBuf], path: &Path) -> Result<(), String> {
    delete_recording_after_check(dirs, path, |_| Ok(()))
}

pub(crate) fn delete_recording_directory_for_automation(path: &Path) -> Result<(), String> {
    crate::transcription::cancel_refinement(path);
    delete_recording_after_check(
        &known_recordings_dirs(),
        path,
        crate::upload::require_project_uploadable,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn delete_cancelled_countdown(
    project: &Path,
    original: &std::fs::File,
) -> Result<(), String> {
    delete_recording_after_check(&known_recordings_dirs(), project, |path| {
        check_cancelled_countdown(path, original).map_err(|error| error.to_string())
    })
}

#[cfg(target_os = "linux")]
fn empty_countdown_audio(path: &Path) -> anyhow::Result<bool> {
    use std::io::Read as _;
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 8192 {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(8193).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Ok(false);
    }
    let mut remaining = bytes.as_slice();
    for kind in [b"ftyp", b"moov"] {
        let Some(header) = remaining.get(..8) else {
            return Ok(false);
        };
        let size = u32::from_be_bytes(header[..4].try_into()?) as usize;
        if &header[4..] != kind || size < 8 || size > remaining.len() {
            return Ok(false);
        }
        remaining = &remaining[size..];
    }
    Ok(remaining.is_empty())
}

#[cfg(target_os = "linux")]
fn check_cancelled_countdown(path: &Path, original: &std::fs::File) -> anyhow::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let expected = original.metadata()?;
    let current = path.symlink_metadata()?;
    anyhow::ensure!(
        current.is_dir() && current.dev() == expected.dev() && current.ino() == expected.ino(),
        "The countdown project changed"
    );
    let mut pending = vec![PathBuf::new()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(path.join(&dir))? {
            let entry = entry?;
            let relative = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            let name = relative.to_str().unwrap_or_default();
            if kind.is_dir()
                && matches!(
                    name,
                    "content"
                        | "content/cursors"
                        | "content/segments"
                        | "content/empty-segments"
                        | "content/empty-segments/segment-0-0"
                        | "content/empty-segments/segment-0-0/display"
                        | "content/empty-segments/segment-0-0/camera"
                )
            {
                pending.push(relative);
                continue;
            }
            if kind.is_file()
                && matches!(
                    name,
                    "content/empty-segments/segment-0-0/audio-input.m4a"
                        | "content/empty-segments/segment-0-0/system_audio.m4a"
                )
                && empty_countdown_audio(&entry.path())?
            {
                continue;
            }
            let cursor = name
                .strip_prefix("content/cursors/cursor_")
                .and_then(|name| name.strip_suffix(".png"))
                .is_some_and(|id| id.parse::<u32>().is_ok());
            anyhow::ensure!(
                kind.is_file()
                    && (cursor
                        || matches!(
                            name,
                            ".recovery.lock"
                                | "recording-meta.json"
                                | "content/empty-segments/segment-0-0/cursor.json"
                        )),
                "The countdown project contains unexpected files"
            );
        }
    }
    let metadata: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path.join("recording-meta.json"))?)?;
    anyhow::ensure!(
        metadata["segments"].as_array().is_some_and(Vec::is_empty)
            && metadata["status"]["status"] == "Failed",
        "The countdown project is not empty"
    );
    Ok(())
}

fn delete_recording_after_check(
    dirs: &[PathBuf],
    path: &Path,
    before_removal: impl Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("Invalid path".to_string());
    }
    ensure_not_recording_in_progress(path)?;
    let _deleting = ProjectBeingDeleted::begin(path)?;

    let canonical_dirs: Vec<_> = dirs
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    if dirs.iter().chain(&canonical_dirs).any(|dir| path == dir) {
        return Err("Path is not inside a recordings directory".to_string());
    }

    let canonical_path = if path
        .try_exists()
        .map_err(|error| format!("Failed to inspect recording path: {error}"))?
    {
        let canonical_path = path
            .canonicalize()
            .map_err(|error| format!("Failed to resolve recording path: {error}"))?;
        if canonical_dirs.iter().any(|dir| &canonical_path == dir)
            || !canonical_dirs
                .iter()
                .any(|dir| canonical_path.starts_with(dir))
        {
            return Err("Path is not inside a recordings directory".to_string());
        }
        Some(canonical_path)
    } else if dirs
        .iter()
        .chain(&canonical_dirs)
        .any(|dir| path.starts_with(dir))
    {
        None
    } else {
        return Err("Path is not inside a recordings directory".to_string());
    };

    let key = canonical_path
        .as_deref()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| fresh_blank_key(path));

    if let Some(canonical_path) = canonical_path {
        let _thumbnails = crate::recording::hold_studio_thumbnail_writes().ok_or_else(|| {
            "Timed out waiting for the recording's thumbnail to finish writing".to_string()
        })?;
        before_removal(&canonical_path)?;
        remove_recording_directory(&canonical_path, &before_removal)
            .map_err(|error| format!("Failed to delete recording: {error}"))?;
        evict_recording_meta_cache(&canonical_path);
    }

    evict_recording_meta_cache(path);
    FRESH_BLANK_PROJECTS.take_key(&key, path);
    Ok(())
}

const DELETING_DIR: &str = ".cap-deleting";

/// Removes a recording folder as a unit: it is first moved into a holding
/// folder beside it, which either moves every file or none, and only then
/// removed. Removing it in place stops at the first file something still has
/// open, which on Windows left a recording with half its files (the cursor
/// data gone, the video and metadata still there).
fn remove_recording_directory(
    path: &Path,
    before_removal: &impl Fn(&Path) -> Result<(), String>,
) -> std::io::Result<()> {
    match move_recording_aside(path, before_removal) {
        Ok(aside) => {
            discard_moved_recording(&aside);
            Ok(())
        }
        Err(error) => remove_unmoved_recording(path, error, before_removal),
    }
}

fn move_recording_aside(
    path: &Path,
    before_removal: &impl Fn(&Path) -> Result<(), String>,
) -> std::io::Result<PathBuf> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let holding = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Recording has no parent directory"))?
        .join(DELETING_DIR);
    if let Err(error) = std::fs::create_dir(&holding)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    if !std::fs::symlink_metadata(&holding)?.file_type().is_dir() {
        return Err(std::io::Error::other(
            "The recordings directory's deleting folder is not a directory",
        ));
    }
    let aside = holding.join(format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos()),
        NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    debug_assert!(aside.file_name().is_some_and(is_staged_recording));
    match before_removal(path)
        .map_err(std::io::Error::other)
        .and_then(|()| std::fs::rename(path, &aside))
    {
        Ok(()) => Ok(aside),
        Err(error) => {
            let _ = std::fs::remove_dir(&holding);
            Err(error)
        }
    }
}

/// Whether a holding folder entry has the name [`move_recording_aside`] gives
/// (`<process id>-<nanoseconds>-<counter>`). Nothing else in a holding folder
/// is this code's to remove.
fn is_staged_recording(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        let parts: Vec<&str> = name.split('-').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// The recording has left the library by now, so files that cannot be removed
/// are reported in the log instead of failing this delete. A later delete
/// removes what an earlier one staged and left, and the holding folder goes
/// once it is empty.
fn discard_moved_recording(aside: &Path) {
    if let Err(error) = retry_while_in_use(|| std::fs::remove_dir_all(aside)) {
        tracing::warn!(path = %aside.display(), %error, "a deleted recording's files could not all be removed");
    }
    let Some(holding) = aside.parent() else {
        return;
    };
    if let Ok(entries) = std::fs::read_dir(holding) {
        for entry in entries.flatten() {
            if is_staged_recording(&entry.file_name())
                && entry.file_type().is_ok_and(|file_type| file_type.is_dir())
            {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(holding);
}

#[cfg(windows)]
fn is_in_use(error: &std::io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    matches!(
        error.raw_os_error(),
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    )
}

/// Shorter under test: a delete holds the thumbnail lock while it waits, the
/// tests share that lock, and its other waiters give up after ten seconds.
#[cfg(windows)]
const IN_USE_RETRY: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 2 } else { 5 });

/// Antivirus or the search indexer can briefly open a file, so on Windows an
/// in-use error is retried for a few seconds before it is reported.
fn retry_while_in_use<T>(mut attempt: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    #[cfg(windows)]
    {
        let deadline = std::time::Instant::now() + IN_USE_RETRY;
        loop {
            match attempt() {
                Err(error) if is_in_use(&error) && std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    attempt()
}

/// Windows refuses to move a folder while any handle inside it is open, even
/// one that allows deletion. Those were deletable in place before, so the
/// folder is still removed in place, but only once every file and folder in
/// it is known to be deletable. One that is not (a decoder closes its file a
/// moment after its last handle is dropped) is waited on for a few seconds,
/// and if it stays open nothing has been removed.
#[cfg(windows)]
fn remove_unmoved_recording(
    path: &Path,
    mut error: std::io::Error,
    before_removal: &impl Fn(&Path) -> Result<(), String>,
) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + IN_USE_RETRY;
    loop {
        if !is_in_use(&error) {
            return Err(error);
        }
        match ensure_deletable(path) {
            Ok(()) => {
                return retry_while_in_use(|| {
                    before_removal(path).map_err(std::io::Error::other)?;
                    std::fs::remove_dir_all(path)
                });
            }
            Err(busy) if !is_in_use(&busy) || std::time::Instant::now() >= deadline => {
                return Err(busy);
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(50)),
        }
        match move_recording_aside(path, before_removal) {
            Ok(aside) => {
                discard_moved_recording(&aside);
                return Ok(());
            }
            Err(next) => error = next,
        }
    }
}

/// Opens the folder at `path` and everything in it for deletion, which
/// Windows refuses for a file or folder another handle holds without sharing
/// deletion (a decoder's file, a terminal's current directory).
#[cfg(windows)]
fn ensure_deletable(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x7;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let open_for_delete = |path: &Path| {
        std::fs::OpenOptions::new()
            .access_mode(DELETE)
            .share_mode(FILE_SHARE_READ_WRITE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    };
    open_for_delete(path)?;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            ensure_deletable(&entry.path())?;
        } else if file_type.is_file() {
            open_for_delete(&entry.path())?;
        }
    }
    Ok(())
}

/// A folder cannot be moved off a mount point of its own. Open files do not
/// block removal here, so it is removed in place as before.
#[cfg(not(windows))]
fn remove_unmoved_recording(
    path: &Path,
    error: std::io::Error,
    before_removal: &impl Fn(&Path) -> Result<(), String>,
) -> std::io::Result<()> {
    if error.kind() == std::io::ErrorKind::CrossesDevices {
        before_removal(path).map_err(std::io::Error::other)?;
        std::fs::remove_dir_all(path)
    } else {
        Err(error)
    }
}

/// `delete_recording_directory` against the real library.
///
/// The Tauri command also emits `RecordingDeleted`, which the page listens for
/// to refetch; here the caller refreshes its own list instead.
pub fn delete_recording_directory(path: &Path) -> Result<(), String> {
    crate::transcription::cancel_refinement(path);
    delete_recording_directory_in(&known_recordings_dirs(), path)
}

/// `openRecordingFolder` (`utils/recording.ts:53-70`).
///
/// An instant recording opens its `content` directory --
/// `commands.openFilePath` is `open <dir>` on macOS -- and anything else, or a
/// bundle with no `content` directory, is revealed in the file manager.
pub fn open_recording_folder(path: &Path, mode: RecordingMode, cx: &App) {
    let content = path.join("content");
    if mode == RecordingMode::Instant && content.is_dir() {
        open_with_system(&content, cx);
    } else {
        reveal_path(path, cx);
    }
}

// `std::fs::canonicalize` yields `\\?\` verbatim paths on Windows, which the
// shell APIs behind GPUI's reveal and open reject with E_INVALIDARG.
pub fn reveal_path(path: &Path, cx: &App) {
    cx.reveal_path(dunce::simplified(path));
}

pub fn open_with_system(path: &Path, cx: &App) {
    cx.open_with_system(dunce::simplified(path));
}

#[cfg(windows)]
pub(crate) fn screenshot_staging_dir(dest: &Path) -> std::io::Result<PathBuf> {
    use std::os::windows::ffi::OsStrExt;

    let parent = dest.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    // tempfile passes both paths directly to Win32. Leave room for the
    // temporary name, a numbered collision and the longer HEIC extension.
    if dest.is_absolute() && dest.as_os_str().encode_wide().count() < 248 {
        return Ok(parent.to_owned());
    }
    if parent.as_os_str().is_empty() {
        Path::new(".").canonicalize()
    } else {
        parent.canonicalize()
    }
}

pub(crate) fn check_screenshot_destination(
    bundle: &Path,
    destination: &Path,
) -> std::io::Result<()> {
    let original_png = bundle.join("original.png");
    let original_heic = bundle.join("original.heic");
    let conflict = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Choose a different file to keep the original screenshot.",
        )
    };
    if destination == original_png || destination == original_heic {
        return Err(conflict());
    }
    if !destination.try_exists()? {
        if destination.is_symlink() {
            return Err(conflict());
        }
        if let Some(name) = destination.file_name()
            && (name.eq_ignore_ascii_case("original.heic")
                || name.eq_ignore_ascii_case("original.png"))
        {
            let parent = destination
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            if crate::automation::is_same_file(bundle, parent)? {
                return Err(conflict());
            }
        }
        return Ok(());
    }
    for original in crate::screenshot_editor::bundle_image_path(bundle)
        .into_iter()
        .chain([original_heic])
    {
        if original.try_exists()? && crate::automation::is_same_file(&original, destination)? {
            return Err(conflict());
        }
    }
    Ok(())
}

pub fn copy_file_to_path(src: &Path, dest: &Path) -> std::io::Result<()> {
    let mut source = std::fs::File::open(src)?;
    if src == dest {
        return Ok(());
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    #[cfg(windows)]
    let parent = &screenshot_staging_dir(dest)?;
    #[cfg(windows)]
    let dest = &parent.join(dest.file_name().ok_or(std::io::ErrorKind::InvalidInput)?);
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut mode = source.metadata()?.permissions().mode() & 0o777;
        match dest.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                let existing = std::fs::OpenOptions::new()
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(dest)?;
                mode &= existing.metadata()?.permissions().mode();
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::Permissions::from_mode(mode)
    };
    let mut output = match tempfile::NamedTempFile::new_in(parent) {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return overwrite_existing_screenshot(source, dest);
        }
        Err(error) => return Err(error),
    };
    std::io::copy(&mut source, &mut output)?;
    #[cfg(unix)]
    output.as_file().set_permissions(permissions)?;
    drop(source);
    output.persist(dest)?;
    Ok(())
}

fn overwrite_existing_screenshot(source: std::fs::File, dest: &Path) -> std::io::Result<()> {
    use same_file::Handle;

    // A writable file can live in a folder that forbids staging a sibling.
    // Compare open handles before writing so aliases cannot truncate the original.
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    if !dest.symlink_metadata()?.is_file() || !source.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let source = Handle::from_file(source)?;
    let mut output = Handle::from_file(options.open(dest)?)?;
    if source == output {
        return Ok(());
    }
    if !output.as_file().metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let incoming = source.as_file().metadata()?.permissions().mode();
        let existing = output.as_file().metadata()?.permissions().mode();
        let private = std::fs::Permissions::from_mode(incoming & existing & 0o777);
        output.as_file().set_permissions(private)?;
    }
    let count = std::io::copy(&mut source.as_file(), output.as_file_mut())?;
    output.as_file().set_len(count)?;
    Ok(())
}

/// One `(png_path, ScreenshotMetaWithMetadata)` pair out of `list_screenshots`.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenshotItem {
    /// The PNG inside the `.cap` bundle -- the listed path the Tauri command
    /// returns, and what copy / save / the screenshot editor take.
    pub path: PathBuf,
    pub hdr_original: Option<PathBuf>,
    /// The `.cap` directory itself -- what delete and reveal operate on.
    pub bundle: PathBuf,
    pub pretty_name: String,
    pub sort_time_millis: f64,
    pub thumbnail: Option<PathBuf>,
    /// The thumbnail PNG's version (mtime plus length), so a row can tell a
    /// re-scan that found the same file from one whose screenshot was
    /// rewritten in place.
    pub thumbnail_version: Option<u128>,
}

/// Whether a library row can keep the image it already has for `item`.
///
/// The PNG path and its version both have to match, the previous row must have
/// finished decoding, and it must not already be waiting on a newer decode: a
/// row whose decode never landed (or was cancelled) still has to ask again.
pub(crate) fn screenshot_thumbnail_is_current(
    item: &ScreenshotItem,
    previous: Option<&ScreenshotItem>,
    previous_has_thumbnail: bool,
    previous_stale: bool,
) -> bool {
    !previous_stale
        && previous.is_some_and(|previous| {
            previous.thumbnail == item.thumbnail
                && previous.thumbnail_version.is_some()
                && previous.thumbnail_version == item.thumbnail_version
                && previous_has_thumbnail
        })
}

fn collect_screenshot_candidates(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let bundle = entry.path();
        if bundle.extension().and_then(|ext| ext.to_str()) != Some("cap")
            || !is_dir_entry(&entry, &bundle)
        {
            continue;
        }
        candidates.push(bundle);
    }
    candidates
}

fn edited_image_with_version(bundle: &Path) -> Option<(PathBuf, Option<u128>)> {
    let edited = crate::screenshot_canvas::output::edited_path(bundle);
    let metadata = edited.metadata().ok()?;
    metadata
        .is_file()
        .then(|| (edited, metadata_source_version(&metadata)))
}

fn build_screenshot_item(
    bundle: PathBuf,
    png: PathBuf,
    sort_time_millis: f64,
    png_version: Option<u128>,
    batch: Option<&mut Vec<(PathBuf, CachedRecordingMeta)>>,
) -> Option<ScreenshotItem> {
    let meta = load_recording_meta_with_batch(&bundle, batch)?;
    let (thumbnail, thumbnail_version) = if crate::screenshot_canvas::stale_edit::is_stale(&bundle)
    {
        crate::screenshot_canvas::stale_edit::request(&bundle);
        (None, None)
    } else if let Some((edited, edited_version)) = edited_image_with_version(&bundle) {
        (Some(edited), edited_version)
    } else {
        (Some(png.clone()), png_version)
    };
    Some(ScreenshotItem {
        hdr_original: crate::screenshot::hdr_original_path(&png),
        path: png,
        pretty_name: meta.pretty_name.clone(),
        sort_time_millis,
        thumbnail_version,
        thumbnail,
        bundle,
    })
}

/// `list_screenshots` (`lib.rs:4055-4091`): `*.cap` directories only, and the
/// sort key is the PNG's timestamp rather than the directory's.
pub fn list_screenshots_in(dir: &Path) -> Vec<ScreenshotItem> {
    let candidates = collect_screenshot_candidates(dir);
    let mut items = map_chunks_ordered(candidates, |chunk| {
        let mut pending = Vec::new();
        let mut out = Vec::with_capacity(chunk.len());
        for bundle in chunk {
            let Some((png, sort_time_millis, png_version)) = screenshot_png_with_version(bundle)
            else {
                continue;
            };
            if let Some(item) = build_screenshot_item(
                bundle.clone(),
                png,
                sort_time_millis,
                png_version,
                Some(&mut pending),
            ) {
                out.push(item);
            }
        }
        insert_recording_meta_cache(pending);
        out
    });
    items.sort_by(|a, b| b.sort_time_millis.total_cmp(&a.sort_time_millis));
    items
}

fn screenshot_items_in(dir: &Path) -> impl Iterator<Item = ScreenshotItem> {
    let mut bundles: Vec<_> = collect_screenshot_candidates(dir)
        .into_iter()
        .filter_map(|bundle| {
            let (png, sort_time_millis, png_version) = screenshot_png_with_version(&bundle)?;
            Some((bundle, png, sort_time_millis, png_version))
        })
        .collect();
    bundles.sort_by(|(_, _, a, _), (_, _, b, _)| b.total_cmp(a));
    bundles
        .into_iter()
        .filter_map(|(bundle, png, sort_time_millis, png_version)| {
            build_screenshot_item(bundle, png, sort_time_millis, png_version, None)
        })
}

pub fn screenshot_at(bundle: &Path) -> Option<ScreenshotItem> {
    let (png, sort_time_millis, png_version) = screenshot_png_with_version(bundle)?;
    let meta = load_recording_meta_cached(bundle)?;
    Some(ScreenshotItem {
        path: png.clone(),
        hdr_original: crate::screenshot::hdr_original_path(&png),
        pretty_name: meta.pretty_name.clone(),
        sort_time_millis,
        thumbnail_version: png_version,
        thumbnail: Some(png),
        bundle: bundle.to_path_buf(),
    })
}

/// Whether a `.cap` directory is a screenshot rather than a recording. The
/// same rule `list_screenshots` uses, so the two never disagree on a bundle.
pub fn is_screenshot_bundle(bundle: &Path) -> bool {
    bundle.extension().and_then(|ext| ext.to_str()) == Some("cap")
        && bundle.is_dir()
        && screenshot_png(bundle).is_some()
}

fn screenshot_png(bundle: &Path) -> Option<(PathBuf, f64)> {
    screenshot_png_with_version(bundle).map(|(png, sort_time_millis, _)| (png, sort_time_millis))
}

fn screenshot_png_with_version(bundle: &Path) -> Option<(PathBuf, f64, Option<u128>)> {
    let original = bundle.join("original.png");
    if let Ok(metadata) = original.metadata() {
        return Some((
            original,
            metadata_sort_time_millis(&metadata),
            metadata_source_version(&metadata),
        ));
    }
    let png = legacy_screenshot_png(bundle)?;
    let metadata = png.metadata().ok();
    let sort_time_millis = metadata.as_ref().map_or(0.0, metadata_sort_time_millis);
    let version = metadata.as_ref().and_then(metadata_source_version);
    Some((png, sort_time_millis, version))
}

pub(crate) fn legacy_screenshot_png(bundle: &Path) -> Option<PathBuf> {
    std::fs::read_dir(bundle)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| {
            if path.extension().and_then(|ext| ext.to_str()) != Some("png")
                || path
                    .file_name()
                    .is_some_and(cap_recording::recovery::is_apple_double)
                || crate::screenshot_canvas::output::is_canvas_file(path)
            {
                return false;
            }
            // Window sidecars can land before the capture itself.
            !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some(crate::window_shot::SIDECAR_IMAGE | "window-wallpaper.png")
            ) || !(bundle.join(crate::window_shot::SIDECAR_META).exists()
                || bundle
                    .join(crate::screenshot_output::CAPTURE_INFO_FILE)
                    .exists())
        })
}

pub fn list_screenshots() -> Vec<ScreenshotItem> {
    list_screenshots_in(&screenshots_dir())
}

pub fn list_screenshots_limited(limit: usize) -> Vec<ScreenshotItem> {
    screenshot_items_in(&screenshots_dir())
        .take(limit)
        .collect()
}

/// Screenshots taken at or after `since_millis`, newest first. The scan stops
/// at the first older bundle, so only recent bundles have their meta read.
pub fn screenshots_since(since_millis: f64, limit: usize) -> Vec<ScreenshotItem> {
    screenshot_items_in(&screenshots_dir())
        .take_while(|item| item.sort_time_millis >= since_millis)
        .take(limit)
        .collect()
}

/// Recordings created at or after `since_millis`, newest first, the same
/// early stop as [`screenshots_since`].
pub fn recordings_since(since_millis: f64, limit: usize) -> Vec<RecordingItem> {
    recording_items_in(&known_recordings_dirs())
        .take_while(|item| item.sort_time_millis >= since_millis)
        .take(limit)
        .collect()
}

/// Delete the `.cap` bundle that owns `path` (the PNG or the directory).
pub fn delete_screenshot(path: &Path) -> Result<(), String> {
    delete_screenshot_in(&screenshots_dir(), path)
}

fn delete_screenshot_in(screenshots: &Path, path: &Path) -> Result<(), String> {
    // A stale .cap path must never fall back to its parent, the whole library.
    let bundle = match path.extension().and_then(|ext| ext.to_str()) {
        Some("cap") => path,
        Some("png") => path.parent().ok_or("Invalid screenshot path")?,
        _ => return Err("Invalid screenshot path".to_string()),
    };
    let canonical_root = screenshots
        .canonicalize()
        .map_err(|error| format!("Failed to resolve screenshots directory: {error}"))?;
    if bundle.extension().is_none_or(|ext| ext != "cap")
        || (bundle.parent() != Some(screenshots)
            && bundle.parent() != Some(canonical_root.as_path()))
    {
        return Err("Path is not a screenshot bundle in this library".to_string());
    }

    match bundle.symlink_metadata() {
        Ok(meta) if !meta.is_dir() => return Err("Invalid screenshot bundle".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("Failed to inspect screenshot: {error}")),
        Ok(_) => {}
    }
    let canonical = bundle
        .canonicalize()
        .map_err(|error| format!("Failed to resolve screenshot path: {error}"))?;
    if canonical.parent() != Some(canonical_root.as_path()) {
        return Err("Path is not inside the screenshots directory".to_string());
    }
    match std::fs::remove_dir_all(bundle) {
        Ok(()) => {
            evict_recording_meta_cache(bundle);
            evict_recording_meta_cache(&canonical);
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            evict_recording_meta_cache(bundle);
            evict_recording_meta_cache(&canonical);
            Ok(())
        }
        Err(error) => Err(format!("Failed to delete screenshot: {error}")),
    }
}

fn scan_screenshots(dir: &Path, out: &mut Vec<RecentItem>) {
    out.extend(
        screenshot_items_in(dir)
            .take(RECENT_MEDIA_LIMIT)
            .map(|item| RecentItem {
                kind: MediaKind::Screenshot,
                bundle: item.bundle,
                pretty_name: item.pretty_name,
                clip_count: 1,
                sort_time_millis: item.sort_time_millis,
                thumbnail_version: item.thumbnail_version,
                thumbnail: item.thumbnail,
                sharing: None,
            }),
    );
}

fn newest_first(items: &mut [RecentItem]) {
    items.sort_by(|a, b| b.sort_time_millis.total_cmp(&a.sort_time_millis));
}

/// The `recentMedia` query, against explicit directories.
///
/// Faithful to the shape as well as the result: each list is independently
/// sorted and capped at `RECENT_MEDIA_LIMIT` *before* the merge, then the
/// merged list is sorted and capped again. Capping twice is not redundant --
/// it is what stops ten screenshots from crowding out a recording that is
/// newer than nine of them.
pub fn recent_media_in(recording_dirs: &[PathBuf], screenshots_dir: &Path) -> Vec<RecentItem> {
    let mut recordings = Vec::new();
    scan_recordings(recording_dirs, &mut recordings);

    let mut merged = recordings;
    scan_screenshots(screenshots_dir, &mut merged);
    newest_first(&mut merged);
    merged.truncate(RECENT_MEDIA_LIMIT);
    merged
}

/// The `recentMedia` query against the real library.
pub fn recent_media() -> Vec<RecentItem> {
    recent_media_in(&known_recordings_dirs(), &screenshots_dir())
}

/// The newest recordings, newest first, capped at `RECENT_MEDIA_LIMIT`.
/// Screenshots never take their places.
pub fn recent_recordings_in(recording_dirs: &[PathBuf]) -> Vec<RecentItem> {
    let mut recordings = Vec::new();
    scan_recordings(recording_dirs, &mut recordings);
    newest_first(&mut recordings);
    recordings
}

pub fn recent_recordings() -> Vec<RecentItem> {
    recent_recordings_in(&known_recordings_dirs())
}

// ---------------------------------------------------------------------------
// Thumbnails
// ---------------------------------------------------------------------------

/// The card is `h-28 w-[196px]`; this is that at 2x.
///
/// The bundle's `display.jpg` is written at the display's *native* resolution
/// (`create_screenshot(.., None)`), which on this machine is 3024x1964 -- nine
/// of those uploaded whole would be ~200MB of sprite atlas for nine 196x112
/// cards. Decoding is a background-executor job either way, so it downsamples
/// there too.
const THUMBNAIL_WIDTH: u32 = 392;
const THUMBNAIL_HEIGHT: u32 = 224;

/// Cached thumbnails re-encode at 80: `display.jpg` is itself a quality-75
/// JPEG, and at a few hundred pixels wide the double re-encode stays clean
/// while the biggest cache file lands around 25KB.
const THUMBNAIL_JPEG_QUALITY: u8 = 80;

/// Workers per [`spawn_decode_pool`]. The macOS dispatcher hands every spawn
/// to a GCD global queue and a decode never yields, so each worker occupies a
/// pool thread until the queue drains -- capped so a cold library scan cannot
/// crowd out the camera and recording tasks sharing that executor.
const MAX_DECODE_WORKERS: usize = 8;

/// Fan `jobs` out to the background executor through a bounded worker pool;
/// results come back over the receiver in completion order.
///
/// Callers keep the returned tasks alive while draining the receiver --
/// dropping them cancels whatever has not started, and dropping the receiver
/// stops each running worker after its current decode, the same
/// cancel-on-reassign contract the sequential await-per-item loops this
/// replaced had.
pub fn spawn_decode_pool<J, R>(
    executor: &gpui::BackgroundExecutor,
    jobs: Vec<J>,
    decode: impl Fn(J) -> Option<R> + Send + Sync + Clone + 'static,
) -> (Vec<gpui::Task<()>>, flume::Receiver<R>)
where
    J: Send + 'static,
    R: Send + 'static,
{
    spawn_decode_pool_limited(executor, jobs, MAX_DECODE_WORKERS, decode)
}

pub fn spawn_decode_pool_limited<J, R>(
    executor: &gpui::BackgroundExecutor,
    jobs: Vec<J>,
    max_workers: usize,
    decode: impl Fn(J) -> Option<R> + Send + Sync + Clone + 'static,
) -> (Vec<gpui::Task<()>>, flume::Receiver<R>)
where
    J: Send + 'static,
    R: Send + 'static,
{
    let (job_tx, job_rx) = flume::unbounded();
    for job in jobs {
        let _ = job_tx.send(job);
    }
    drop(job_tx);

    let (result_tx, result_rx) = flume::unbounded();
    let workers = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .min(max_workers.max(1))
        .min(job_rx.len().max(1));
    let tasks = (0..workers)
        .map(|_| {
            let job_rx = job_rx.clone();
            let result_tx = result_tx.clone();
            let decode = decode.clone();
            executor.spawn(async move { drain_decode_jobs(&job_rx, &result_tx, decode) })
        })
        .collect();
    (tasks, result_rx)
}

fn drain_decode_jobs<J, R>(
    jobs: &flume::Receiver<J>,
    results: &flume::Sender<R>,
    decode: impl Fn(J) -> Option<R>,
) {
    while !results.is_disconnected()
        && let Ok(job) = jobs.try_recv()
    {
        if let Some(result) = decode(job) {
            let _ = results.send(result);
        }
    }
}

/// Where the shared downscaled-thumbnail cache lives: the OS cache dir under
/// this app's own identifier (cache data is regenerable, so it belongs where
/// backups and migration skip it), not the `so.cap.desktop` app-data dir both
/// apps share.
pub(crate) fn thumbnail_cache_dir() -> PathBuf {
    // Verification runs point CAP_GPUI_APP_DATA_DIR at a sandbox; a cache that
    // still wrote to the user's real one would leak state across runs.
    if let Some(dir) = cap_cli_install::app_data_override() {
        return dir.join("thumbnail-cache");
    }
    dirs::cache_dir().map_or_else(
        || crate::store::app_data_dir().join("thumbnail-cache"),
        |base| base.join("so.cap.desktop.gpui").join("thumbnails"),
    )
}

fn metadata_mtime_nanos(metadata: &std::fs::Metadata) -> Option<u128> {
    metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_nanos())
}

fn metadata_source_version(metadata: &std::fs::Metadata) -> Option<u128> {
    Some(metadata_mtime_nanos(metadata)? ^ ((metadata.len() as u128) << 64))
}

/// A source file's version: its mtime plus its length, so a rewrite that
/// preserves the timestamp but changes the length (`cp -p` of a re-encoded
/// file, `touch -r` after an edit) still invalidates the image a screenshot
/// library row is holding and misses the decode cache. A rewrite that
/// preserves both is undetectable without reading the file. The high and low
/// halves cannot overlap (mtime is well under 2^64 nanos, length is shifted
/// above it), so this is a lossless encoding rather than a hash.
pub(crate) fn source_version(path: &Path) -> Option<u128> {
    let metadata = path.metadata().ok()?;
    metadata_source_version(&metadata)
}

/// FNV-1a, spelled out because `DefaultHasher`'s algorithm is unspecified
/// across Rust releases and a silent change would orphan every cached file.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// A recording bundle's pre-baked `screenshots/display.jpg`. Its cache can
/// live next to it: the Tauri app only ever touches that directory by exact
/// filename (`screenshots/display.jpg` at write and upload), never by listing
/// it -- the extension scans in both apps are over the *screenshot* bundle
/// root and the app-data screenshots dir, neither of which is this.
fn is_bundle_display(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "display.jpg" || name == "preview.jpg")
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == "screenshots")
}

/// One cache entry for a downscaled thumbnail: `<dir>/<prefix>-<version>.jpg`.
///
/// The source's version (mtime plus length) is baked into the file name, so
/// freshness is exact-name existence -- no comparison logic, and a source
/// whose version changes simply misses. [`Self::store`] sweeps the stale
/// version variants after writing.
pub struct CacheSlot {
    dir: PathBuf,
    prefix: String,
    version: u128,
}

impl CacheSlot {
    /// The slot [`decode_thumbnail`] uses: bundle-local for a recording's
    /// `display.jpg` (survives the bundle moving, dies with the bundle),
    /// shared-dir keyed by path hash + target size for everything else --
    /// screenshot PNGs live in bundles both apps extension-scan, so extra
    /// files are not written there.
    fn for_source(source: &Path) -> Option<Self> {
        let version = source_version(source)?;
        if is_bundle_display(source) {
            return Some(Self {
                dir: source.parent()?.to_path_buf(),
                prefix: if source.file_name().is_some_and(|name| name == "preview.jpg") {
                    "preview-thumbnail".to_string()
                } else {
                    "thumbnail".to_string()
                },
                version,
            });
        }
        Some(Self {
            dir: thumbnail_cache_dir(),
            prefix: format!(
                "{:016x}-{THUMBNAIL_WIDTH}x{THUMBNAIL_HEIGHT}",
                fnv1a64(source.to_string_lossy().as_bytes())
            ),
            version,
        })
    }

    /// A shared-dir slot under an explicit key -- the wallpaper tiles use
    /// this, keyed by wallpaper id, because the id is stabler (and more
    /// debuggable in the cache dir) than a hash of whichever install's asset
    /// path resolved this run.
    pub fn keyed(source: &Path, prefix: String) -> Option<Self> {
        Some(Self {
            dir: thumbnail_cache_dir(),
            prefix,
            version: source_version(source)?,
        })
    }

    fn file(&self) -> PathBuf {
        self.dir
            .join(format!("{}-{:x}.jpg", self.prefix, self.version))
    }

    pub fn load(&self) -> Option<Arc<RenderImage>> {
        self.load_rgba().map(rgba_to_render_image)
    }

    fn load_rgba(&self) -> Option<image::RgbaImage> {
        let bytes = std::fs::read(self.file()).ok()?;
        let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
        Some(decoded.into_rgba8())
    }

    /// Best effort throughout: a cache that cannot be written (read-only
    /// bundle, full disk) just means the next run decodes again, and a
    /// half-written file a parallel reader sees fails its JPEG decode and
    /// falls through to a fresh decode-and-store.
    pub fn store(&self, rgba: &image::RgbaImage) {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let Ok(encoded) =
            cap_gpui_kernels::codec::encode_jpeg_rgba_as_rgb(rgba, THUMBNAIL_JPEG_QUALITY)
        else {
            return;
        };
        let file = self.file();
        // The prefix keeps two same-version slots (wallpapers installed in one
        // copy) from interleaving writes into one tmp file.
        let tmp = self.dir.join(format!(
            "{}-{:x}.{}.tmp",
            self.prefix,
            self.version,
            std::process::id()
        ));
        if std::fs::write(&tmp, &encoded).is_err() || std::fs::rename(&tmp, &file).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        self.remove_stale_variants(&file);
    }

    /// Sweep the other `<prefix>-<hex>.jpg` version variants. The remainder must
    /// parse as bare hex so that one key can never delete another key's files
    /// when it happens to be a string prefix of it (`wallpaper-a-128` vs a
    /// hypothetical `wallpaper-a-128-128`), and so `display.jpg` next to a
    /// bundle-local slot is untouchable by construction.
    fn remove_stale_variants(&self, keep: &Path) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let prefix = format!("{}-", self.prefix);
        for entry in entries.flatten() {
            let path = entry.path();
            if path.as_path() == keep {
                continue;
            }
            let is_stale_variant = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_prefix(&prefix))
                .and_then(|rest| rest.strip_suffix(".jpg"))
                .is_some_and(|hex| u128::from_str_radix(hex, 16).is_ok());
            if is_stale_variant {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// Drops every cached thumbnail of `source` but the one for its current
/// version: an image rewritten in place leaves none of its old pixels behind.
pub(crate) fn drop_cached_thumbnails(source: &Path) {
    if let Some(slot) = CacheSlot::for_source(source) {
        slot.remove_stale_variants(&slot.file());
    }
}

#[cfg(test)]
pub fn thumbnail_cache_file(source: &Path) -> Option<PathBuf> {
    CacheSlot::for_source(source).map(|slot| slot.file())
}

/// gpui's atlas takes BGRA; `image`'s RgbaImage is just the container (the
/// same swap gpui's own asset loader does after decoding).
pub fn rgba_to_render_image(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    cap_gpui_kernels::frame::swap_red_blue(&mut rgba);
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        rgba
    )]))
}

/// Decode a pre-baked bundle thumbnail into a gpui image, through the
/// persistent cache: a warm hit decodes a ~20KB JPEG instead of the
/// native-resolution original, which is what makes a revisit of Recents
/// effectively instant.
///
/// The scale factor covers the card rather than fitting inside it, because the
/// element paints with `ObjectFit::Cover` (`object-cover` on the TSX's `<img>`)
/// and a contain-fit source would letterbox. Never upscales: a thumbnail
/// smaller than the card is handed over as-is and the element stretches it,
/// same as the browser would.
pub fn decode_thumbnail(path: &Path) -> Option<Arc<RenderImage>> {
    thumbnail_rgba(path).map(rgba_to_render_image)
}

/// [`decode_thumbnail`]'s pixels before the BGRA swap, through the same cache.
pub fn thumbnail_rgba(path: &Path) -> Option<image::RgbaImage> {
    let cache = CacheSlot::for_source(path);
    if let Some(rgba) = cache.as_ref().and_then(CacheSlot::load_rgba) {
        return Some(rgba);
    }

    let bytes = std::fs::read(path).ok()?;
    // Sniff rather than trust the extension: `list_screenshots` finds the
    // preview by extension scan, and a bundle could hold a mislabelled file.
    let format = image::guess_format(&bytes).ok()?;
    let (decoded, width, height) = if format == image::ImageFormat::Jpeg {
        crate::jpeg_thumbnail::decode_jpeg_thumbnail(&bytes, |width, height| {
            let (_, target_width, target_height) = crate::jpeg_thumbnail::cover_target(
                width,
                height,
                THUMBNAIL_WIDTH,
                THUMBNAIL_HEIGHT,
            );
            (target_width, target_height)
        })
        .or_else(|| {
            let decoded = image::load_from_memory_with_format(&bytes, format).ok()?;
            let dimensions = (decoded.width(), decoded.height());
            Some((decoded, dimensions.0, dimensions.1))
        })?
    } else {
        let decoded = image::load_from_memory_with_format(&bytes, format).ok()?;
        let dimensions = (decoded.width(), decoded.height());
        (decoded, dimensions.0, dimensions.1)
    };
    let (width, height) = (width.max(1), height.max(1));
    let (_, target_width, target_height) =
        crate::jpeg_thumbnail::cover_target(width, height, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT);
    // Box sampling for the big ratios (one pass over a multi-megapixel
    // source, and at 8x down every output pixel averages a whole block);
    // Triangle when the sizes are close, where box would alias and costs
    // nothing to avoid.
    let rgba = match crate::jpeg_thumbnail::thumbnail_resize(
        decoded.width(),
        decoded.height(),
        target_width,
        target_height,
    ) {
        crate::jpeg_thumbnail::ThumbnailResize::Box => decoded
            .thumbnail_exact(target_width, target_height)
            .into_rgba8(),
        crate::jpeg_thumbnail::ThumbnailResize::Triangle => decoded
            .resize_exact(
                target_width,
                target_height,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8(),
        crate::jpeg_thumbnail::ThumbnailResize::Identity => decoded.into_rgba8(),
    };

    if let Some(cache) = &cache {
        cache.store(&rgba);
    }
    Some(rgba)
}

// ---------------------------------------------------------------------------
// Generating the thumbnail a recording made here would otherwise never have
// ---------------------------------------------------------------------------

/// `create_screenshot` (`apps/desktop/src-tauri/src/lib.rs:2582-2655`), ported.
///
/// The Tauri app writes `<bundle>/screenshots/display.jpg` from
/// `handle_recording_finish`; `cap-recording` itself never does, so a recording
/// made by *this* app would show the icon fallback in both apps' Recents
/// forever. The function has no Tauri dependency beyond living in that binary
/// -- it is `ffmpeg-next` (already built here, for the recorder) plus the
/// `image` crate (already here, for camera frames) -- so it is transcribed
/// rather than deferred.
///
/// Faithful in the parts that matter to the output: decode packets until the
/// *first* video frame comes out and save it as a JPEG at the source's own
/// size (`size: None` at every call site, so a native-resolution JPEG, not a
/// thumbnail). Blocking; callers hand it to `spawn_blocking`.
pub fn create_screenshot(
    input: &Path,
    output: &Path,
    size: Option<(u32, u32)>,
) -> Result<(), String> {
    let frame = first_video_frame(input)?;
    let size = size.unwrap_or((frame.width(), frame.height()));
    let jpeg = match encode_mjpeg(&frame, size) {
        Some(jpeg) => jpeg,
        None => encode_rgb_jpeg(&frame, size)?,
    };
    let parent = output.parent().ok_or("Missing screenshot directory")?;
    if is_bundle_display(output) {
        let project = parent.parent().ok_or("Missing recording directory")?;
        cap_recording::recovery::validate_recording_thumbnail(project)
            .map_err(|e| e.to_string())?;
    }
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut staged, &jpeg).map_err(|e| e.to_string())?;
    staged.persist(output).map_err(|e| e.to_string())?;
    Ok(())
}

/// Skips a near-black first frame (camera warm-up, fade in) for one a tenth
/// in. Only the Library uses it: `create_screenshot` keeps the first frame
/// so bundle thumbnails and uploads stay as they were.
pub fn write_representative_frame(input: &Path, output: &Path) -> Result<(), String> {
    let mut frame = first_video_frame(input)?;
    if mean_luma(&frame) < 0.08
        && let Ok(later) = video_frame_at_fraction(input, 0.1)
        && mean_luma(&later) > mean_luma(&frame)
    {
        frame = later;
    }
    let (w, h) = (frame.width().max(1), frame.height().max(1));
    let width = w.min(640);
    let height = ((u64::from(h) * u64::from(width) / u64::from(w)).max(2) as u32) & !1;
    let jpeg = match encode_mjpeg(&frame, (width & !1, height)) {
        Some(jpeg) => jpeg,
        None => encode_rgb_jpeg(&frame, (width & !1, height))?,
    };
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let staged = output.with_extension(format!("jpg.tmp-{}", crate::store::new_uuid_v4()));
    std::fs::write(&staged, jpeg)
        .and_then(|()| std::fs::rename(&staged, output))
        .map_err(|e| {
            let _ = std::fs::remove_file(&staged);
            e.to_string()
        })
}

fn mean_luma(frame: &ffmpeg::frame::Video) -> f32 {
    use ffmpeg::format::Pixel;
    let (plane, step, offset) = match frame.format() {
        Pixel::BGRA | Pixel::RGBA | Pixel::ARGB | Pixel::ABGR => (0, 4, 1),
        Pixel::RGB24 | Pixel::BGR24 => (0, 3, 1),
        _ => (0, 1, 0),
    };
    let data = frame.data(plane);
    let stride = frame.stride(plane).max(1);
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let mut sum = 0u64;
    let mut n = 0u64;
    for y in (0..h).step_by((h / 24).max(1)) {
        for x in (0..w).step_by((w / 32).max(1)) {
            if let Some(v) = data.get(y * stride + x * step + offset) {
                sum += u64::from(*v);
                n += 1;
            }
        }
    }
    if n == 0 {
        return 1.;
    }
    sum as f32 / n as f32 / 255.
}

fn video_frame_at_fraction(input: &Path, fraction: f64) -> Result<ffmpeg::frame::Video, String> {
    let mut ictx = ffmpeg::format::input(input).map_err(|e| e.to_string())?;
    let duration = ictx.duration();
    if duration > 0 {
        let at = (duration as f64 * fraction) as i64;
        ictx.seek(at, ..at).map_err(|e| e.to_string())?;
    }
    let input_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or("No video stream found")?;
    let video_stream_index = input_stream.index();
    let mut decoder = ffmpeg::codec::context::Context::from_parameters(input_stream.parameters())
        .map_err(|e| e.to_string())?
        .decoder()
        .video()
        .map_err(|e| e.to_string())?;
    let mut frame = ffmpeg::frame::Video::empty();
    for (stream, packet) in ictx.packets() {
        if stream.index() != video_stream_index {
            continue;
        }
        decoder.send_packet(&packet).map_err(|e| e.to_string())?;
        if decoder.receive_frame(&mut frame).is_ok() {
            return Ok(frame);
        }
    }
    Err("No frame there".to_string())
}

fn first_video_frame(input: &Path) -> Result<ffmpeg::frame::Video, String> {
    let mut ictx = ffmpeg::format::input(input).map_err(|e| e.to_string())?;
    let input_stream = ictx
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or("No video stream found")?;
    let video_stream_index = input_stream.index();

    let mut decoder = ffmpeg::codec::context::Context::from_parameters(input_stream.parameters())
        .map_err(|e| e.to_string())?
        .decoder()
        .video()
        .map_err(|e| e.to_string())?;

    let mut frame = ffmpeg::frame::Video::empty();
    for (stream, packet) in ictx.packets() {
        if stream.index() != video_stream_index {
            continue;
        }
        decoder.send_packet(&packet).map_err(|e| e.to_string())?;
        if decoder.receive_frame(&mut frame).is_ok() {
            return Ok(frame);
        }
    }

    Err("Failed to create screenshot".to_string())
}

/// FFmpeg's MJPEG encoder takes the decoded YUV frame directly, so a 4K
/// thumbnail skips the RGB round trip and `image`'s much slower JPEG encoder.
/// 4:4:4 at qscale 4 keeps the unsubsampled layout of the quality-75 JPEG
/// `image` wrote, with at least its quality.
fn encode_mjpeg(frame: &ffmpeg::frame::Video, (width, height): (u32, u32)) -> Option<Vec<u8>> {
    const QSCALE: i32 = 4;
    let format = ffmpeg::format::Pixel::YUV444P;
    let codec = ffmpeg::codec::encoder::find(ffmpeg::codec::Id::MJPEG)?;
    let mut scaler = ffmpeg::software::scaling::context::Context::get(
        frame.format(),
        frame.width(),
        frame.height(),
        format,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )
    .ok()?;
    write_full_range(&mut scaler)?;
    let mut yuv = ffmpeg::frame::Video::empty();
    scaler.run(frame, &mut yuv).ok()?;

    let mut encoder = ffmpeg::codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .ok()?;
    encoder.set_width(width);
    encoder.set_height(height);
    encoder.set_format(format);
    encoder.set_color_range(ffmpeg::color::Range::JPEG);
    encoder.set_time_base((1, 1));
    encoder.set_flags(ffmpeg::codec::Flags::QSCALE);
    encoder.set_global_quality(QSCALE * ffmpeg::ffi::FF_QP2LAMBDA);
    encoder.set_qmin(QSCALE);
    encoder.set_qmax(QSCALE);
    let mut encoder = encoder.open().ok()?;

    yuv.set_pts(Some(0));
    encoder.send_frame(&yuv).ok()?;
    encoder.send_eof().ok()?;
    let mut packet = ffmpeg::Packet::empty();
    encoder.receive_packet(&mut packet).ok()?;
    packet.data().map(<[u8]>::to_vec)
}

/// JPEG stores full-range YUV, while swscale writes limited range unless told
/// otherwise; the source keeps whatever range swscale detected for it.
fn write_full_range(scaler: &mut ffmpeg::software::scaling::context::Context) -> Option<()> {
    let mut inv_table = std::ptr::null_mut();
    let mut table = std::ptr::null_mut();
    let (mut src_range, mut dst_range) = (0, 0);
    let (mut brightness, mut contrast, mut saturation) = (0, 0, 0);
    unsafe {
        let context = scaler.as_mut_ptr();
        let read = ffmpeg::ffi::sws_getColorspaceDetails(
            context,
            &mut inv_table,
            &mut src_range,
            &mut table,
            &mut dst_range,
            &mut brightness,
            &mut contrast,
            &mut saturation,
        );
        (read >= 0
            && ffmpeg::ffi::sws_setColorspaceDetails(
                context, inv_table, src_range, table, 1, brightness, contrast, saturation,
            ) >= 0)
            .then_some(())
    }
}

/// The original path, for an FFmpeg build without the MJPEG encoder.
fn encode_rgb_jpeg(
    frame: &ffmpeg::frame::Video,
    (width, height): (u32, u32),
) -> Result<Vec<u8>, String> {
    let mut rgb_frame = ffmpeg::frame::Video::empty();
    ffmpeg::software::scaling::context::Context::get(
        frame.format(),
        frame.width(),
        frame.height(),
        ffmpeg::format::Pixel::RGB24,
        width,
        height,
        ffmpeg::software::scaling::flag::Flags::BILINEAR,
    )
    .map_err(|e| e.to_string())?
    .run(frame, &mut rgb_frame)
    .map_err(|e| e.to_string())?;

    // The scaler's rows are padded to its own stride; the image buffer is
    // tight, so the copy is row by row.
    let row_bytes = width as usize * 3;
    let buffer = cap_gpui_kernels::frame::copy_rows(
        rgb_frame.data(0),
        row_bytes,
        rgb_frame.stride(0),
        height as usize,
        false,
    )
    .ok_or("Failed to create image from frame data")?;
    cap_gpui_kernels::codec::encode_jpeg_rgb(&buffer, width, height, 75).map_err(|e| e.to_string())
}

pub fn bundle_thumbnail_path(project_dir: &Path) -> PathBuf {
    project_dir.join("screenshots").join("display.jpg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_screenshot_bundles_never_pick_an_apple_double_png() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        std::fs::write(bundle.join("._shot.png"), b"\x00\x05\x16\x07").unwrap();
        assert_eq!(legacy_screenshot_png(bundle), None);
        image::RgbaImage::new(4, 4)
            .save(bundle.join("shot.png"))
            .unwrap();
        assert_eq!(legacy_screenshot_png(bundle), Some(bundle.join("shot.png")));
    }

    /// Wait long enough that the next file gets a later timestamp. Kernels
    /// stamp files from a coarse clock (one 4 to 10 ms tick), so a shorter
    /// sleep can leave two bundles tied and sorted in directory order.
    fn next_timestamp() {
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancelled_countdown_requires_the_original_empty_failed_project() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("countdown.cap");
        let segment = project.join("content/empty-segments/segment-0-0");
        let display = segment.join("display");
        std::fs::create_dir_all(&display).unwrap();
        std::fs::write(segment.join("cursor.json"), "{}").unwrap();
        let original = std::fs::File::open(&project).unwrap();
        let metadata = project.join("recording-meta.json");
        std::fs::write(&metadata, r#"{"segments":[],"status":{"status":"Failed"}}"#).unwrap();
        check_cancelled_countdown(&project, &original).unwrap();
        let camera = segment.join("camera");
        std::fs::create_dir(&camera).unwrap();
        check_cancelled_countdown(&project, &original).unwrap();
        for track in ["audio-input.m4a", "system_audio.m4a"] {
            let path = segment.join(track);
            let header = b"\0\0\0\x0cftypM4A \0\0\0\x08moov";
            std::fs::write(&path, header).unwrap();
            check_cancelled_countdown(&project, &original).unwrap();
            std::fs::write(&path, [header.as_slice(), b"\0\0\0\x0cmdatkeep"].concat()).unwrap();
            assert!(check_cancelled_countdown(&project, &original).is_err());
            std::fs::write(&path, &header[..header.len() - 1]).unwrap();
            assert!(check_cancelled_countdown(&project, &original).is_err());
            std::fs::remove_file(path).unwrap();
        }
        let frame = camera.join("frame.m4s");
        std::fs::write(&frame, b"keep").unwrap();
        assert!(check_cancelled_countdown(&project, &original).is_err());
        std::fs::remove_file(frame).unwrap();
        let unexpected = display.join("video.m4s");
        std::fs::write(&unexpected, b"keep").unwrap();
        assert!(check_cancelled_countdown(&project, &original).is_err());
        std::fs::remove_file(&unexpected).unwrap();
        std::os::unix::fs::symlink(&metadata, project.join(".recovery.lock")).unwrap();
        assert!(check_cancelled_countdown(&project, &original).is_err());
        std::fs::remove_file(project.join(".recovery.lock")).unwrap();
        std::fs::write(
            &metadata,
            r#"{"segments":[{}],"status":{"status":"Failed"}}"#,
        )
        .unwrap();
        assert!(check_cancelled_countdown(&project, &original).is_err());
        std::fs::rename(&project, root.path().join("old.cap")).unwrap();
        std::fs::create_dir(&project).unwrap();
        std::fs::write(&metadata, r#"{"segments":[],"status":{"status":"Failed"}}"#).unwrap();
        assert!(check_cancelled_countdown(&project, &original).is_err());
    }

    #[test]
    fn decode_jobs_stop_once_nobody_takes_the_results() {
        let (job_tx, job_rx) = flume::unbounded();
        for job in 0..6_u32 {
            job_tx.send(job).unwrap();
        }
        let (result_tx, result_rx) = flume::unbounded();
        let receiver = std::cell::RefCell::new(Some(result_rx));
        let decoded = std::cell::RefCell::new(Vec::new());

        drain_decode_jobs(&job_rx, &result_tx, |job| {
            decoded.borrow_mut().push(job);
            if job == 2 {
                receiver.borrow_mut().take();
            }
            (job != 1).then_some(job)
        });

        assert_eq!(*decoded.borrow(), [0, 1, 2]);
        assert_eq!(job_rx.len(), 3);
    }

    /// A `.cap` bundle with a `recording-meta.json` the real parser accepts.
    /// `filetime` is not a dependency here, so the sort key -- the directory's
    /// own creation time -- is separated by creating the fixtures in order
    /// with a gap between them.
    fn write_studio_bundle(dir: &Path, name: &str, segments: usize) -> PathBuf {
        let bundle = dir.join(format!("{name}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        let segments: Vec<String> = (0..segments)
            .map(|i| {
                format!(
                    r#"{{"display":{{"path":"content/segments/segment-{i}/display.mp4","fps":30}}}}"#
                )
            })
            .collect();
        std::fs::write(
            bundle.join("recording-meta.json"),
            format!(
                r#"{{"pretty_name":"{name}","sharing":null,"segments":[{}]}}"#,
                segments.join(",")
            ),
        )
        .unwrap();
        bundle
    }

    fn write_screenshot_bundle(dir: &Path, name: &str) -> PathBuf {
        let bundle = dir.join(format!("{name}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("recording-meta.json"),
            format!(r#"{{"pretty_name":"{name}","sharing":null,"fps":0}}"#),
        )
        .unwrap();
        // The scan finds the preview by extension, not by name.
        std::fs::write(bundle.join("shot.png"), b"not really a png").unwrap();
        bundle
    }

    fn psnr(jpeg: &[u8], screen: &image::RgbImage) -> f64 {
        let decoded = image::load_from_memory(jpeg).unwrap().into_rgb8();
        assert_eq!(decoded.dimensions(), screen.dimensions());
        let squared: f64 = decoded
            .as_raw()
            .iter()
            .zip(screen.as_raw())
            .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
            .sum();
        10.0 * (255.0_f64.powi(2) * screen.as_raw().len() as f64 / squared).log10()
    }

    /// `screen` as a recording would hand it over: limited-range BT.709 4:2:0.
    fn recorded_frame(screen: &image::RgbImage) -> ffmpeg::frame::Video {
        let (width, height) = screen.dimensions();
        let mut rgb = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGB24, width, height);
        let stride = rgb.stride(0);
        for (row, pixels) in rgb
            .data_mut(0)
            .chunks_mut(stride)
            .zip(screen.as_raw().chunks(width as usize * 3))
        {
            row[..pixels.len()].copy_from_slice(pixels);
        }
        let mut scaler = ffmpeg::software::scaling::context::Context::get(
            ffmpeg::format::Pixel::RGB24,
            width,
            height,
            ffmpeg::format::Pixel::YUV420P,
            width,
            height,
            ffmpeg::software::scaling::flag::Flags::BILINEAR,
        )
        .unwrap();
        unsafe {
            let bt709 = ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709);
            let set = ffmpeg::ffi::sws_setColorspaceDetails(
                scaler.as_mut_ptr(),
                bt709,
                1,
                bt709,
                0,
                0,
                1 << 16,
                1 << 16,
            );
            assert!(set >= 0);
        }
        let mut frame = ffmpeg::frame::Video::empty();
        scaler.run(&rgb, &mut frame).unwrap();
        frame.set_color_space(ffmpeg::color::Space::BT709);
        frame.set_color_range(ffmpeg::color::Range::MPEG);
        frame
    }

    #[test]
    fn screenshot_is_written_with_the_mjpeg_encoder() {
        ffmpeg::init().unwrap();
        let root = temp_dir("mjpeg-screenshot");
        let source = root.join("display.mp4");
        std::fs::write(
            &source,
            include_bytes!("../../media-server/src/__tests__/fixtures/test-with-audio.mp4"),
        )
        .unwrap();
        let output = bundle_thumbnail_path(&root);

        create_screenshot(&source, &output, None).unwrap();

        let frame = first_video_frame(&source).unwrap();
        let written = std::fs::read(&output).unwrap();
        let size = (frame.width(), frame.height());
        assert_eq!(written, encode_mjpeg(&frame, size).unwrap());
        let decoded = image::load_from_memory_with_format(&written, image::ImageFormat::Jpeg);
        assert_eq!(decoded.unwrap().to_rgb8().dimensions(), size);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mjpeg_screenshot_is_at_least_as_close_to_the_screen() {
        ffmpeg::init().unwrap();
        let screen = image::RgbImage::from_fn(640, 360, |x, y| {
            let text = (x / 2 + y / 3) % 7 == 0 && y % 24 < 14;
            match (x / 160, text) {
                (0, _) => image::Rgb([61, 106, 242]),
                (_, true) => image::Rgb([212, 212, 212]),
                (3, false) => image::Rgb([(x - 480) as u8, 53, (y / 2) as u8 + 60]),
                _ => image::Rgb([30, 31, 34]),
            }
        });
        let frame = recorded_frame(&screen);
        let size = screen.dimensions();

        let mjpeg = psnr(&encode_mjpeg(&frame, size).unwrap(), &screen);
        let rgb = psnr(&encode_rgb_jpeg(&frame, size).unwrap(), &screen);

        assert!(mjpeg >= rgb, "mjpeg {mjpeg:.2} dB, rgb {rgb:.2} dB");
    }

    /// Each source is a video; a `.png` beside it with the same name is the
    /// screen it recorded, which both JPEGs are scored against.
    #[test]
    #[ignore = "needs CAP_SCREENSHOT_BENCH_SOURCES"]
    fn benchmark_create_screenshot() {
        ffmpeg::init().unwrap();
        let sources = std::env::var("CAP_SCREENSHOT_BENCH_SOURCES").unwrap();
        let median = |mut runs: Vec<f64>| {
            runs.sort_by(f64::total_cmp);
            runs[runs.len() / 2]
        };
        println!(
            "source,width,height,decode_ms,rgb_ms,mjpeg_ms,rgb_bytes,mjpeg_bytes,rgb_psnr,mjpeg_psnr"
        );
        for source in sources.split(',').map(Path::new) {
            let started = std::time::Instant::now();
            let frame = first_video_frame(source).unwrap();
            let decode = started.elapsed().as_secs_f64() * 1e3;
            let size = (frame.width(), frame.height());
            let rgb = || encode_rgb_jpeg(&frame, size).unwrap();
            let mjpeg = || encode_mjpeg(&frame, size).unwrap();
            let time = |encode: &dyn Fn() -> Vec<u8>| {
                let started = std::time::Instant::now();
                std::hint::black_box(encode());
                started.elapsed().as_secs_f64() * 1e3
            };
            let (mut rgb_runs, mut mjpeg_runs) = (Vec::new(), Vec::new());
            for run in 0..15 {
                if run % 2 == 0 {
                    rgb_runs.push(time(&rgb));
                    mjpeg_runs.push(time(&mjpeg));
                } else {
                    mjpeg_runs.push(time(&mjpeg));
                    rgb_runs.push(time(&rgb));
                }
            }
            let (rgb, mjpeg) = (rgb(), mjpeg());
            let screen = image::open(source.with_extension("png")).map(|png| png.into_rgb8());
            let score = |jpeg: &[u8]| {
                screen
                    .as_ref()
                    .map_or(String::new(), |screen| format!("{:.2}", psnr(jpeg, screen)))
            };
            println!(
                "{},{},{},{decode:.1},{:.1},{:.1},{},{},{},{}",
                source.display(),
                size.0,
                size.1,
                median(rgb_runs),
                median(mjpeg_runs),
                rgb.len(),
                mjpeg.len(),
                score(&rgb),
                score(&mjpeg),
            );
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cap-gpui-library-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn complete_m4s_fragment() -> Vec<u8> {
        let mut fragment = Vec::new();
        for name in [b"moof", b"mdat"] {
            fragment.extend_from_slice(&72u32.to_be_bytes());
            fragment.extend_from_slice(name);
            fragment.extend_from_slice(&[0; 64]);
        }
        fragment
    }

    #[test]
    fn recents_are_newest_first_and_capped_at_nine() {
        let root = temp_dir("cap");
        let recordings = root.join("recordings");
        let screenshots = root.join("screenshots");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&screenshots).unwrap();

        // Twelve recordings, oldest first, so the newest nine are 3..=11.
        for i in 0..12 {
            write_studio_bundle(&recordings, &format!("rec-{i:02}"), 1);
            next_timestamp();
        }

        let items = recent_media_in(std::slice::from_ref(&recordings), &screenshots);
        assert_eq!(items.len(), RECENT_MEDIA_LIMIT, "capped at the limit");
        assert_eq!(items[0].pretty_name, "rec-11", "newest first");
        assert_eq!(
            items[8].pretty_name, "rec-03",
            "oldest kept is the 9th newest"
        );
        assert!(
            items
                .windows(2)
                .all(|pair| pair[0].sort_time_millis >= pair[1].sort_time_millis),
            "descending by sort time"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recent_recordings_keep_a_recording_older_than_nine_screenshots() {
        let root = temp_dir("recordings-only");
        let recordings = root.join("recordings");
        let screenshots = root.join("screenshots");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&screenshots).unwrap();

        write_studio_bundle(&recordings, "recording", 1);
        next_timestamp();
        for i in 0..RECENT_MEDIA_LIMIT {
            write_screenshot_bundle(&screenshots, &format!("shot-{i}"));
            next_timestamp();
        }

        assert!(
            recent_media_in(std::slice::from_ref(&recordings), &screenshots)
                .iter()
                .all(|item| item.kind == MediaKind::Screenshot),
            "nine newer screenshots fill the mixed list"
        );
        let items = recent_recordings_in(std::slice::from_ref(&recordings));
        let names: Vec<&str> = items.iter().map(|item| item.pretty_name.as_str()).collect();
        assert_eq!(names, ["recording"]);

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recordings_and_screenshots_merge_into_one_ordering() {
        let root = temp_dir("merge");
        let recordings = root.join("recordings");
        let screenshots = root.join("screenshots");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&screenshots).unwrap();

        write_studio_bundle(&recordings, "old-recording", 1);
        next_timestamp();
        write_screenshot_bundle(&screenshots, "middle-screenshot");
        next_timestamp();
        write_studio_bundle(&recordings, "new-recording", 3);

        let items = recent_media_in(std::slice::from_ref(&recordings), &screenshots);
        let names: Vec<&str> = items.iter().map(|item| item.pretty_name.as_str()).collect();
        assert_eq!(
            names,
            ["new-recording", "middle-screenshot", "old-recording"],
            "one ordering across both kinds"
        );
        assert_eq!(items[0].kind, MediaKind::Studio);
        assert_eq!(
            items[0].clip_count, 3,
            "multi-segment studio meta counts segments"
        );
        assert_eq!(items[1].kind, MediaKind::Screenshot);
        assert!(
            items[1]
                .thumbnail
                .as_ref()
                .is_some_and(|path| path.extension().unwrap() == "png"),
            "a screenshot's own PNG is its thumbnail"
        );
        assert_eq!(items[2].clip_count, 1);
        assert!(
            items[2].thumbnail.is_none(),
            "no display.jpg on disk means the icon fallback, not a broken path"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_baked_thumbnail_is_found_and_junk_is_skipped() {
        let root = temp_dir("thumb");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();

        let bundle = write_studio_bundle(&recordings, "with-thumb", 1);
        let thumbnail = bundle_thumbnail_path(&bundle);
        std::fs::create_dir_all(thumbnail.parent().unwrap()).unwrap();
        std::fs::write(&thumbnail, b"jpeg bytes").unwrap();

        // Neither of these has a parseable meta, and neither may appear.
        std::fs::create_dir_all(recordings.join("not-a-recording")).unwrap();
        std::fs::write(recordings.join("loose-file.mp4"), b"").unwrap();

        let items = recent_media_in(
            std::slice::from_ref(&recordings),
            &root.join("missing-screenshots"),
        );
        assert_eq!(items.len(), 1, "only the bundle with a meta is listed");
        assert_eq!(items[0].thumbnail.as_deref(), Some(thumbnail.as_path()));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn edited_thumbnails_take_precedence_and_change_the_library_revision() {
        let root = temp_dir("edited-thumbnail");
        let bundle = write_studio_bundle(&root, "edited", 1);
        let original = bundle_thumbnail_path(&bundle);
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"original").unwrap();
        let before = list_recordings_in(std::slice::from_ref(&root)).remove(0);
        let preview = bundle.join("screenshots/preview.jpg");
        std::fs::write(&preview, b"edited preview").unwrap();
        let after = list_recordings_in(std::slice::from_ref(&root)).remove(0);
        assert_eq!(before.thumbnail.as_ref(), Some(&original));
        assert_eq!(after.thumbnail.as_ref(), Some(&preview));
        assert!(after.thumbnail_version.is_some());
        assert_ne!(before, after);
        let recent = recent_media_in(std::slice::from_ref(&root), &root.join("missing"));
        assert_eq!(recent[0].thumbnail.as_ref(), Some(&preview));
        assert_eq!(recent[0].thumbnail_version, after.thumbnail_version);
        std::fs::remove_dir_all(root).unwrap();
    }

    // -- The settings page's listing ------------------------------------

    /// A bundle with a hand-written meta, so a test can spell out exactly the
    /// JSON `RecordingMeta` has to survive.
    fn write_bundle(dir: &Path, name: &str, meta: &str) -> PathBuf {
        let bundle = dir.join(format!("{name}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("recording-meta.json"), meta).unwrap();
        bundle
    }

    #[test]
    fn bounded_recordings_fill_from_valid_bundles_across_directories() {
        let root = temp_dir("bounded-recordings");
        let active = root.join("active");
        let archived = root.join("archived");
        std::fs::create_dir_all(&active).unwrap();
        std::fs::create_dir_all(&archived).unwrap();
        write_studio_bundle(&active, "old-studio", 1);
        next_timestamp();
        write_studio_bundle(&archived, "new-studio", 3);
        next_timestamp();
        write_bundle(
            &active,
            "instant",
            r#"{"pretty_name":"Instant","sharing":null,"fps":30,"sample_rate":48000}"#,
        );
        next_timestamp();
        std::fs::create_dir_all(archived.join("missing-meta")).unwrap();
        write_bundle(&active, "corrupt-meta", "{ not json ");
        std::fs::write(archived.join("loose.mp4"), b"").unwrap();
        let dirs = [active, archived, root.join("missing-directory")];

        let full = list_recordings_in(&dirs);
        let bounded: Vec<_> = recording_items_in(&dirs).take(2).collect();
        assert_eq!(bounded, full[..2]);
        assert_eq!(bounded[0].pretty_name, "Instant");
        assert_eq!(bounded[1].pretty_name, "new-studio");
        assert_eq!(bounded[1].clip_count, 3);
        assert!(recording_items_in(&dirs).take(0).next().is_none());
        assert_eq!(recording_items_in(&dirs).take(20).collect::<Vec<_>>(), full);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn deleting_a_missing_screenshot_never_deletes_its_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let keep = write_screenshot_bundle(root, "keep");
        let gone = write_screenshot_bundle(root, "gone");
        std::fs::write(gone.join("original.heic"), b"hdr").unwrap();
        delete_screenshot_in(root, &gone.join("shot.png")).unwrap();
        assert!(!gone.exists());
        delete_screenshot_in(root, &gone).unwrap();
        assert!(delete_screenshot_in(root, root).is_err());
        assert!(delete_screenshot_in(root, &root.join("loose.png")).is_err());
        assert!(delete_screenshot_in(root, &keep.join("../keep.cap")).is_err());
        assert!(keep.join("shot.png").is_file());
        delete_screenshot_in(root, &keep.canonicalize().unwrap()).unwrap();
        assert!(!keep.exists());
        assert!(root.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn screenshot_deletion_rejects_links_to_the_library_or_another_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let keep = write_screenshot_bundle(root, "keep");
        for (name, target) in [("library.cap", root), ("alias.cap", keep.as_path())] {
            let link = root.join(name);
            std::os::unix::fs::symlink(target, &link).unwrap();
            assert!(delete_screenshot_in(root, &link).is_err());
            assert!(keep.join("shot.png").is_file());
        }
    }

    #[test]
    fn hdr_original_is_optional_and_keeps_the_png_as_the_library_source() {
        let root = temp_dir("hdr-screenshot");
        let bundle = write_screenshot_bundle(&root, "shot");
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        std::fs::rename(bundle.join("shot.png"), &png).unwrap();
        let before = list_screenshots_in(&root).pop().unwrap();
        assert_eq!(before.path, png);
        assert_eq!(before.thumbnail.as_ref(), Some(&png));
        assert!(before.hdr_original.is_none());

        std::fs::write(&heic, b"hdr original").unwrap();
        let mut after = list_screenshots_in(&root).pop().unwrap();
        assert_eq!(screenshot_at(&bundle).as_ref(), Some(&after));
        assert_eq!(after.hdr_original.take().as_ref(), Some(&heic));
        assert_eq!(after, before);

        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let edited = bundle.join("edited.png");
        std::fs::write(&edited, b"edited").unwrap();
        let with_edit = list_screenshots_in(&root).pop().unwrap();
        assert_eq!(with_edit.path, png);
        assert_eq!(with_edit.thumbnail, Some(edited));
        assert_eq!(with_edit.hdr_original, Some(heic));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn window_sidecars_are_never_offered_as_the_capture() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Shot.cap");
        std::fs::create_dir(&bundle).unwrap();
        let bare = bundle.join(crate::window_shot::SIDECAR_IMAGE);
        std::fs::write(&bare, b"legacy").unwrap();
        assert_eq!(screenshot_png(&bundle).unwrap().0, bare);
        std::fs::write(
            bundle.join(crate::screenshot_output::CAPTURE_INFO_FILE),
            b"{}",
        )
        .unwrap();
        std::fs::write(bundle.join("window-wallpaper.png"), b"wallpaper").unwrap();
        assert!(screenshot_png(&bundle).is_none());
        assert!(crate::screenshot_editor::bundle_image_path(&bundle).is_none());
        let png = bundle.join("original.png");
        std::fs::write(&png, b"shot").unwrap();
        assert_eq!(screenshot_png(&bundle).unwrap().0, png);
        assert_eq!(
            crate::screenshot_editor::bundle_image_path(&bundle),
            Some(png)
        );
    }

    #[test]
    fn edited_saves_cannot_replace_capture_files_or_their_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = write_screenshot_bundle(dir.path(), "shot");
        let legacy = bundle.join("shot.png");
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        let reject = |path: &Path| {
            assert_eq!(
                check_screenshot_destination(&bundle, path)
                    .unwrap_err()
                    .kind(),
                std::io::ErrorKind::InvalidInput
            );
        };
        reject(&legacy);
        std::fs::rename(&legacy, &png).unwrap();
        reject(&bundle.join("Original.HEIC"));
        check_screenshot_destination(&bundle, &dir.path().join("original.heic")).unwrap();
        #[cfg(unix)]
        {
            let via = dir.path().join("via");
            std::os::unix::fs::symlink(&bundle, &via).unwrap();
            reject(&via.join("original.heic"));
            let dangling = dir.path().join("dangling.heic");
            std::os::unix::fs::symlink(&heic, &dangling).unwrap();
            reject(&dangling);
        }
        std::fs::write(&heic, b"hdr").unwrap();
        for original in [&png, &heic] {
            reject(original);
            let alias = dir.path().join(original.file_name().unwrap());
            std::fs::hard_link(original, &alias).unwrap();
            reject(&alias);
            #[cfg(unix)]
            {
                std::fs::remove_file(&alias).unwrap();
                std::os::unix::fs::symlink(original, &alias).unwrap();
                reject(&alias);
            }
        }
        let export = dir.path().join("copy.png");
        check_screenshot_destination(&bundle, &export).unwrap();
        std::fs::write(&export, b"copy").unwrap();
        check_screenshot_destination(&bundle, &export).unwrap();
    }

    #[test]
    fn saving_a_screenshot_over_an_alias_preserves_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.heic");
        let alias = dir.path().join("ORIGINAL.HEIC");
        let export = dir.path().join("export.heic");
        std::fs::write(&original, b"hdr original").unwrap();
        copy_file_to_path(&original, &original).unwrap();
        if alias.exists() {
            copy_file_to_path(&original, &alias).unwrap();
        }
        std::fs::hard_link(&original, &export).unwrap();
        copy_file_to_path(&original, &export).unwrap();
        assert_eq!(std::fs::read(&export).unwrap(), b"hdr original");
        assert_eq!(std::fs::read(&original).unwrap(), b"hdr original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn screenshot_save_stages_and_replaces_files_in_deep_folders() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.png");
        let folder = dir.path().join("a".repeat(135)).join("b".repeat(135));
        let destination = folder.join("copy.png");
        std::fs::write(&original, b"first").unwrap();
        copy_file_to_path(&original, &destination).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"first");
        std::fs::write(&original, b"next").unwrap();
        copy_file_to_path(&original, &destination).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"next");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
    }

    #[test]
    fn screenshot_overwrite_checks_the_open_file_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.png");
        let destination = dir.path().join("destination.png");
        std::fs::write(&original, b"image").unwrap();
        let overwrite =
            || overwrite_existing_screenshot(std::fs::File::open(&original).unwrap(), &destination);
        assert!(overwrite().is_err());
        std::fs::hard_link(&original, &destination).unwrap();
        overwrite().unwrap();
        assert_eq!(std::fs::read(&original).unwrap(), b"image");
        std::fs::remove_file(&destination).unwrap();
        std::fs::write(&destination, b"longer old image").unwrap();
        overwrite().unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"image");
    }

    #[cfg(unix)]
    #[test]
    fn screenshot_save_preserves_source_permissions_and_respects_read_only_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.png");
        let destination = dir.path().join("export.png");
        std::fs::write(&original, b"image").unwrap();
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o640)).unwrap();
        copy_file_to_path(&original, &destination).unwrap();
        assert_eq!(
            destination.metadata().unwrap().permissions().mode() & 0o777,
            0o640
        );
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&destination)
            .is_err()
        {
            std::fs::write(&original, b"new image").unwrap();
            assert!(copy_file_to_path(&original, &destination).is_err());
            assert_eq!(std::fs::read(&destination).unwrap(), b"image");
        }
    }

    #[cfg(unix)]
    #[test]
    fn screenshot_overwrites_keep_private_destinations_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.heic");
        let destination = dir.path().join("export.heic");
        std::fs::write(&original, b"hdr").unwrap();
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o644)).unwrap();
        for staged in [true, false] {
            std::fs::write(&destination, b"private").unwrap();
            std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600)).unwrap();
            if staged {
                copy_file_to_path(&original, &destination).unwrap();
            } else {
                overwrite_existing_screenshot(
                    std::fs::File::open(&original).unwrap(),
                    &destination,
                )
                .unwrap();
            }
            assert_eq!(std::fs::read(&destination).unwrap(), b"hdr");
            assert_eq!(
                destination.metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn failed_screenshot_reads_never_make_old_contents_public() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.png");
        let destination = dir.path().join("destination.png");
        std::fs::write(&original, b"image").unwrap();
        std::fs::write(&destination, b"private").unwrap();
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600)).unwrap();
        let write_only = std::fs::OpenOptions::new()
            .write(true)
            .open(original)
            .unwrap();
        assert!(overwrite_existing_screenshot(write_only, &destination).is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"private");
        assert_eq!(
            destination.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[cfg(unix)]
    #[test]
    fn screenshot_save_can_replace_a_writable_file_in_a_restricted_folder() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original.png");
        let folder = dir.path().join("restricted");
        std::fs::create_dir(&folder).unwrap();
        let destination = folder.join("destination.png");
        let link = folder.join("link.png");
        std::fs::write(&original, b"image").unwrap();
        std::fs::set_permissions(&original, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&destination, b"longer old image").unwrap();
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&original, &link).unwrap();
        let permissions = folder.metadata().unwrap().permissions();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let saved = copy_file_to_path(&original, &destination);
        let link_result =
            overwrite_existing_screenshot(std::fs::File::open(&original).unwrap(), &link);
        std::fs::set_permissions(&folder, permissions).unwrap();
        saved.unwrap();
        assert!(link_result.is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"image");
        assert_eq!(std::fs::read(&destination).unwrap(), b"image");
        assert_eq!(
            destination.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn bounded_screenshots_match_the_full_listing_and_parse_lazily() {
        fn eager_listing(dir: &Path) -> Vec<ScreenshotItem> {
            let mut out = Vec::new();
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let bundle = entry.path();
                if !bundle.is_dir()
                    || bundle.extension().and_then(|ext| ext.to_str()) != Some("cap")
                {
                    continue;
                }
                let Ok(meta) = RecordingMeta::load_for_project(&bundle) else {
                    continue;
                };
                let Some(png) = std::fs::read_dir(&bundle)
                    .unwrap()
                    .flatten()
                    .find_map(|entry| {
                        let path = entry.path();
                        (path.extension().and_then(|ext| ext.to_str()) == Some("png"))
                            .then_some(path)
                    })
                else {
                    continue;
                };
                out.push(ScreenshotItem {
                    path: png.clone(),
                    hdr_original: None,
                    pretty_name: meta.pretty_name,
                    sort_time_millis: media_sort_time_millis(&png),
                    thumbnail_version: source_version(&png),
                    thumbnail: Some(png),
                    bundle,
                });
            }
            out.sort_by(|a, b| b.sort_time_millis.total_cmp(&a.sort_time_millis));
            out
        }

        fn write_shot(dir: &Path, name: &str) -> PathBuf {
            write_bundle(
                dir,
                name,
                &format!(r#"{{"pretty_name":"{name}","sharing":null,"fps":0}}"#),
            )
        }

        let root = temp_dir("bounded-screenshots");
        let legacy = write_shot(&root, "legacy");
        std::fs::write(legacy.join("shot.png"), b"png").unwrap();
        write_shot(&root, "no-png");
        let not_a_bundle = root.join("not-a-bundle");
        std::fs::create_dir_all(&not_a_bundle).unwrap();
        std::fs::write(not_a_bundle.join("original.png"), b"png").unwrap();
        std::fs::write(root.join("loose.cap"), b"").unwrap();
        for i in 0..30 {
            next_timestamp();
            let bundle = write_shot(&root, &format!("shot-{:02}", (i * 7) % 30));
            std::fs::write(bundle.join("original.png"), b"png").unwrap();
        }
        next_timestamp();
        let tie_a = write_shot(&root, "tie-a");
        std::fs::write(tie_a.join("original.png"), b"png").unwrap();
        let tie_b = write_shot(&root, "tie-b");
        std::fs::hard_link(tie_a.join("original.png"), tie_b.join("original.png")).unwrap();
        next_timestamp();
        let corrupt = write_bundle(&root, "corrupt", "{ not json ");
        std::fs::write(corrupt.join("original.png"), b"png").unwrap();

        let full = list_screenshots_in(&root);
        assert_eq!(full, eager_listing(&root));
        assert_eq!(full.len(), 33);
        assert!(full.iter().all(|item| item.bundle != corrupt));
        let legacy_item = full.iter().find(|item| item.bundle == legacy).unwrap();
        assert_eq!(legacy_item.path, legacy.join("shot.png"));

        let read_dir_order: Vec<PathBuf> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        let read_dir_position = |bundle: &Path| {
            read_dir_order
                .iter()
                .position(|path| path == bundle)
                .unwrap()
        };
        let tie_time = |bundle: &Path| {
            full.iter()
                .find(|item| item.bundle == bundle)
                .unwrap()
                .sort_time_millis
        };
        assert_eq!(tie_time(&tie_a), tie_time(&tie_b));
        assert!(
            full.windows(2).all(|pair| {
                pair[0].sort_time_millis > pair[1].sort_time_millis
                    || (pair[0].sort_time_millis == pair[1].sort_time_millis
                        && read_dir_position(&pair[0].bundle) < read_dir_position(&pair[1].bundle))
            }),
            "newest first, equal timestamps keep directory order"
        );

        for limit in [0, 1, 9, 20, 100] {
            assert_eq!(
                screenshot_items_in(&root).take(limit).collect::<Vec<_>>(),
                full[..limit.min(full.len())],
                "limit {limit}"
            );
        }

        let mut lazy = screenshot_items_in(&root);
        let head: Vec<_> = lazy.by_ref().take(RECENT_MEDIA_LIMIT).collect();
        assert_eq!(head, full[..RECENT_MEDIA_LIMIT]);
        for item in &full[RECENT_MEDIA_LIMIT..] {
            std::fs::remove_file(item.bundle.join("recording-meta.json")).unwrap();
        }
        assert!(
            lazy.next().is_none(),
            "metas past the consumed prefix are read on demand"
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    #[ignore = "manual filesystem benchmark; set CAP_GPUI_LIBRARY_BENCH_DIR and CAP_GPUI_LIBRARY_BENCH_MODE"]
    fn recording_scan_benchmark() {
        fn eager_scan(dirs: &[PathBuf]) -> Vec<RecordingItem> {
            let mut out = Vec::new();
            for dir in dirs {
                let Ok(entries) = std::fs::read_dir(dir) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() {
                        continue;
                    }
                    let Ok(meta) = RecordingMeta::load_for_project(&path) else {
                        continue;
                    };
                    let sort_time_millis = media_sort_time_millis(&path);
                    out.push(recording_item(path, &meta, sort_time_millis));
                }
            }
            out.sort_by(|a, b| b.sort_time_millis.total_cmp(&a.sort_time_millis));
            out
        }

        let dirs = [PathBuf::from(
            std::env::var("CAP_GPUI_LIBRARY_BENCH_DIR")
                .expect("Set the benchmark library directory"),
        )];
        let eager = match std::env::var("CAP_GPUI_LIBRARY_BENCH_MODE").as_deref() {
            Ok("eager") => true,
            Ok("bounded") => false,
            _ => panic!("CAP_GPUI_LIBRARY_BENCH_MODE must be eager or bounded"),
        };
        let limit = std::env::var("CAP_GPUI_LIBRARY_BENCH_LIMIT")
            .unwrap_or_else(|_| RECENT_MEDIA_LIMIT.to_string())
            .parse::<usize>()
            .expect("The benchmark limit must be an integer");
        let scan = || {
            if eager {
                let mut items = eager_scan(&dirs);
                items.truncate(limit);
                return items;
            }
            recording_items_in(&dirs).take(limit).collect()
        };
        let mut expected = eager_scan(&dirs);
        expected.truncate(limit);
        assert_eq!(
            recording_items_in(&dirs).take(limit).collect::<Vec<_>>(),
            expected
        );

        for _ in 0..3 {
            drop(std::hint::black_box(scan()));
        }
        let mut samples = Vec::new();
        for _ in 0..15 {
            let started = std::time::Instant::now();
            let items = std::hint::black_box(scan());
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(items, expected);
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "{}",
            serde_json::json!({
                "mode": if eager { "eager" } else { "bounded" },
                "limit": limit,
                "items": expected.len(),
                "samples": samples.len(),
                "median_ms": samples[samples.len() / 2],
                "p95_ms": samples[(samples.len() * 95).div_ceil(100) - 1],
            })
        );
    }

    /// Same-process old vs new benchmark for the startup recovery scan.
    ///
    /// Old is the pre-change implementation: `list_recordings_in` (a full
    /// `RecordingItem` per recording) followed by the recovery filter. New is
    /// `find_incomplete_recordings_in`, which filters on parsed metadata first.
    ///
    /// Set `CAP_GPUI_RECOVERY_BENCH_DIR` to measure a real library. Without it
    /// the benchmark generates 600 complete Studio + 300 complete Instant
    /// recordings, with thumbnails and saved upload state where real ones have
    /// them, plus four recoverable incomplete recordings, one pre-cutoff
    /// recording, one corrupt meta and one missing meta: 907 directories,
    /// 905 parsed recordings. Run with:
    ///
    /// `cargo test -p cap-desktop-gpui recovery_scan_benchmark -- --ignored --nocapture`
    #[test]
    #[ignore = "manual filesystem benchmark; set CAP_GPUI_RECOVERY_BENCH_DIR for a real library"]
    fn recovery_scan_benchmark() {
        fn write_complete_studio(recordings: &Path, index: usize) {
            let bundle = recordings.join(format!("complete-studio-{index:04}.cap"));
            std::fs::create_dir_all(&bundle).unwrap();
            let segment_count = if index.is_multiple_of(5) { 3 } else { 1 };
            let segments: Vec<String> = (0..segment_count)
                .map(|segment| {
                    format!(
                        r#"{{"display":{{"path":"content/segments/segment-{segment}/display.mp4","fps":30}}}}"#
                    )
                })
                .collect();
            let sharing = if index.is_multiple_of(4) {
                r#"{"id":"share","link":"https://cap.so/s/share"}"#
            } else {
                "null"
            };
            std::fs::write(
                bundle.join("recording-meta.json"),
                format!(
                    r#"{{"pretty_name":"Studio {index}","sharing":{sharing},"segments":[{}]}}"#,
                    segments.join(",")
                ),
            )
            .unwrap();
            if index.is_multiple_of(3) {
                let screenshots = bundle.join("screenshots");
                std::fs::create_dir_all(&screenshots).unwrap();
                std::fs::write(
                    screenshots.join(if index.is_multiple_of(6) {
                        "preview.jpg"
                    } else {
                        "display.jpg"
                    }),
                    b"thumbnail",
                )
                .unwrap();
            }
        }

        fn write_complete_instant(recordings: &Path, index: usize) {
            let bundle = recordings.join(format!("complete-instant-{index:04}.cap"));
            std::fs::create_dir_all(&bundle).unwrap();
            std::fs::write(
                bundle.join("recording-meta.json"),
                format!(
                    r#"{{"pretty_name":"Instant {index}","sharing":null,"fps":30,"sample_rate":48000}}"#
                ),
            )
            .unwrap();
            if index.is_multiple_of(2) {
                let state = serde_json::json!({
                    "version": 1,
                    "video_id": format!("bench-{index}"),
                    "server_url": "https://cap.example.invalid",
                    "owner_id": null,
                    "kind": "Mp4",
                    "requested_audio": null,
                    "preserve_local": true,
                    "phase": "Verified",
                    "attempt_count": 0,
                    "last_error": null,
                    "next_retry_at": null,
                    "verification": null,
                    "receipt": null,
                });
                std::fs::write(
                    bundle.join("instant-upload.json"),
                    serde_json::to_vec(&state).unwrap(),
                )
                .unwrap();
            }
            if index % 3 == 1 {
                let screenshots = bundle.join("screenshots");
                std::fs::create_dir_all(&screenshots).unwrap();
                std::fs::write(screenshots.join("display.jpg"), b"thumbnail").unwrap();
            }
        }

        let from_env = std::env::var("CAP_GPUI_RECOVERY_BENCH_DIR").ok();
        let generated = from_env.is_none().then(|| temp_dir("recovery-bench"));
        let dirs = match (&from_env, &generated) {
            (Some(dir), _) => vec![PathBuf::from(dir)],
            (None, Some(root)) => {
                let recordings = root.join("recordings");
                std::fs::create_dir_all(&recordings).unwrap();
                for index in 0..600 {
                    write_complete_studio(&recordings, index);
                }
                for index in 0..300 {
                    write_complete_instant(&recordings, index);
                }
                for index in 0..2 {
                    write_incomplete_bundle(
                        &recordings,
                        &format!("incomplete-studio-{index}"),
                        &format!("Cap 2026-02-0{index} at 10.00.00"),
                        "InProgress",
                        true,
                    );
                }
                write_incomplete_bundle(
                    &recordings,
                    "remux-studio",
                    "Cap 2026-02-03 at 10.00.00",
                    "NeedsRemux",
                    true,
                );
                write_incomplete_instant_bundle(
                    &recordings,
                    "incomplete-instant",
                    "Cap 2026-02-04 at 10.00.00",
                    false,
                );
                write_incomplete_bundle(
                    &recordings,
                    "pre-cutoff",
                    "Cap 2025-12-31 at 10.00.00",
                    "InProgress",
                    true,
                );
                write_bundle(&recordings, "corrupt-meta", "{ not json ");
                std::fs::create_dir_all(recordings.join("missing-meta")).unwrap();
                assert_eq!(
                    std::fs::read_dir(&recordings).unwrap().count(),
                    907,
                    "the generated fixture must keep its documented shape"
                );
                vec![recordings]
            }
            (None, None) => unreachable!(),
        };

        let expected = find_incomplete_recordings_in(&dirs, None);
        if from_env.is_none() {
            assert_eq!(
                expected.len(),
                4,
                "the generated fixture has four recoverable recordings"
            );
        }
        assert_eq!(
            find_incomplete_recordings_by_full_listing(&dirs, None),
            expected,
            "both implementations must agree before timing"
        );

        let old = || find_incomplete_recordings_by_full_listing(&dirs, None);
        let new = || find_incomplete_recordings_in(&dirs, None);
        let time = |scan: &dyn Fn() -> Vec<IncompleteRecordingItem>| {
            let started = std::time::Instant::now();
            let items = std::hint::black_box(scan());
            let millis = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(items, expected);
            millis
        };

        for _ in 0..3 {
            std::hint::black_box(old());
            std::hint::black_box(new());
        }
        let mut old_samples = Vec::new();
        let mut new_samples = Vec::new();
        for sample in 0..15 {
            // Alternate the order so neither side systematically warms the
            // directory and metadata caches for the other.
            let (old_ms, new_ms) = if sample % 2 == 0 {
                (time(&old), time(&new))
            } else {
                let new_ms = time(&new);
                let old_ms = time(&old);
                (old_ms, new_ms)
            };
            old_samples.push(old_ms);
            new_samples.push(new_ms);
        }
        old_samples.sort_by(f64::total_cmp);
        new_samples.sort_by(f64::total_cmp);
        let median = |samples: &[f64]| samples[samples.len() / 2];

        let recordings = scanned_recordings_in(&dirs).count();
        let complete = scanned_recordings_in(&dirs)
            .filter(|recording| recording.status() == RecordingStatus::Complete)
            .count();
        if from_env.is_none() {
            assert_eq!(recordings, 905, "the generated fixture parses 905 bundles");
            assert_eq!(
                complete, 900,
                "the generated fixture has 900 complete bundles"
            );
        }
        println!(
            "{}",
            serde_json::json!({
                "fixture": if from_env.is_some() { "env" } else { "generated" },
                "recordings": recordings,
                "complete_recordings": complete,
                "recovered_recordings": expected.len(),
                "samples": old_samples.len(),
                "old_median_ms": median(&old_samples),
                "new_median_ms": median(&new_samples),
                "speedup": median(&old_samples) / median(&new_samples),
            })
        );

        if let Some(root) = generated {
            std::fs::remove_dir_all(root).ok();
        }
    }

    /// `RecordingMetaWithMetadata::new`: the mode, the clip count and the
    /// status for each shape of meta the two recorders write.
    #[test]
    fn every_meta_shape_derives_its_mode_status_and_clip_count() {
        let root = temp_dir("listing");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();

        let segment = r#"{"display":{"path":"content/segments/segment-0/display.mp4","fps":30}}"#;
        // Oldest first, so the sort assertion below has something to do.
        write_bundle(
            &recordings,
            "studio-multi",
            &format!(
                r#"{{"pretty_name":"Studio multi","sharing":{{"id":"abc","link":"https://cap.so/s/abc"}},"segments":[{segment},{segment},{segment}]}}"#
            ),
        );
        next_timestamp();
        write_bundle(
            &recordings,
            "studio-single",
            r#"{"pretty_name":"Studio single","sharing":null,"display":{"path":"content/display.mp4","fps":30}}"#,
        );
        next_timestamp();
        write_bundle(
            &recordings,
            "studio-failed",
            &format!(
                r#"{{"pretty_name":"Studio failed","sharing":null,"segments":[{segment}],"status":{{"status":"Failed","error":"encoder died"}}}}"#
            ),
        );
        next_timestamp();
        write_bundle(
            &recordings,
            "studio-remux",
            &format!(
                r#"{{"pretty_name":"Studio remux","sharing":null,"segments":[{segment}],"status":{{"status":"NeedsRemux"}}}}"#
            ),
        );
        next_timestamp();
        let instant_complete = write_bundle(
            &recordings,
            "instant-complete",
            r#"{"pretty_name":"Instant complete","sharing":null,"fps":30,"sample_rate":48000}"#,
        );
        std::fs::write(
            instant_complete.join("instant-upload.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "video_id": "listing-instant",
                "server_url": "https://cap.example.invalid",
                "owner_id": null,
                "kind": "Mp4",
                "requested_audio": null,
                "preserve_local": true,
                "phase": "Verified",
                "attempt_count": 0,
                "last_error": null,
                "next_retry_at": null,
                "verification": null,
                "receipt": null,
            }))
            .unwrap(),
        )
        .unwrap();
        next_timestamp();
        write_bundle(
            &recordings,
            "instant-progress",
            r#"{"pretty_name":"Instant in progress","sharing":null,"recording":true}"#,
        );
        next_timestamp();
        write_bundle(
            &recordings,
            "instant-failed",
            r#"{"pretty_name":"Instant failed","sharing":null,"error":"upload died"}"#,
        );
        // Corrupt bundles are skipped in silence, exactly as `if let Ok` does.
        std::fs::create_dir_all(recordings.join("empty-dir")).unwrap();
        write_bundle(&recordings, "unparseable", "{ not json ");
        std::fs::write(recordings.join("loose-file.mp4"), b"").unwrap();

        let items = list_recordings_in(std::slice::from_ref(&recordings));
        let names: Vec<&str> = items.iter().map(|item| item.pretty_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Instant failed",
                "Instant in progress",
                "Instant complete",
                "Studio remux",
                "Studio failed",
                "Studio single",
                "Studio multi",
            ],
            "newest first, and only the seven parseable bundles"
        );

        let by_name = |name: &str| {
            items
                .iter()
                .find(|item| item.pretty_name == name)
                .unwrap_or_else(|| panic!("{name} missing"))
        };

        let multi = by_name("Studio multi");
        assert_eq!(multi.mode, RecordingMode::Studio);
        assert_eq!(multi.clip_count, 3, "one clip per segment");
        assert_eq!(
            multi.status,
            RecordingStatus::Complete,
            "a MultipleSegments meta with no status key is Complete"
        );
        assert_eq!(multi.sharing.as_deref(), Some("https://cap.so/s/abc"));
        assert!(
            multi.opens_editor(None),
            "studio + Complete is the clickable row"
        );
        assert!(!multi.is_active());

        let single = by_name("Studio single");
        assert_eq!(single.mode, RecordingMode::Studio);
        assert_eq!(single.clip_count, 1);
        assert_eq!(single.status, RecordingStatus::Complete);
        assert_eq!(single.sharing, None);

        let failed = by_name("Studio failed");
        assert_eq!(
            failed.status,
            RecordingStatus::Failed {
                error: "encoder died".to_string()
            }
        );
        assert_eq!(failed.status.error(), Some("encoder died"));
        assert!(
            failed.opens_editor(None),
            "a failed studio row opens the editor, which recovers it first"
        );
        assert!(!failed.is_active(), "Failed does not keep the poll running");

        let remux = by_name("Studio remux");
        assert_eq!(remux.status, RecordingStatus::NeedsRemux);
        assert!(remux.opens_editor(None));
        assert!(
            !remux.is_active(),
            "deferred finalization does not keep polling"
        );

        let complete = by_name("Instant complete");
        assert_eq!(complete.mode, RecordingMode::Instant);
        assert_eq!(complete.clip_count, 1, "an instant recording is one clip");
        assert_eq!(complete.status, RecordingStatus::Complete);
        assert!(
            complete.upload.is_some(),
            "the listing still reads saved instant upload state"
        );
        assert!(
            !complete.opens_editor(None),
            "instant rows never open the editor, complete or not"
        );

        let progress = by_name("Instant in progress");
        assert_eq!(progress.status, RecordingStatus::InProgress);
        assert!(progress.is_active());

        assert_eq!(
            by_name("Instant failed").status,
            RecordingStatus::Failed {
                error: "upload died".to_string()
            }
        );

        std::fs::remove_dir_all(&root).ok();
    }

    fn write_incomplete_bundle(
        recordings: &Path,
        name: &str,
        pretty_name: &str,
        status: &str,
        fragments: bool,
    ) -> PathBuf {
        let bundle = write_bundle(
            recordings,
            name,
            &format!(
                r#"{{"pretty_name":"{pretty_name}","sharing":null,"segments":[],"status":{{"status":"{status}"}}}}"#
            ),
        );
        if fragments {
            let display = bundle.join("content/segments/segment-0/display");
            let fragment = complete_m4s_fragment();
            std::fs::create_dir_all(&display).unwrap();
            std::fs::write(display.join("init.mp4"), vec![0u8; 128]).unwrap();
            std::fs::write(display.join("segment_001.m4s"), &fragment).unwrap();
            std::fs::write(
                display.join("manifest.json"),
                serde_json::to_vec(&serde_json::json!({
                    "version": 5,
                    "type": "m4s_segments",
                    "init_segment": "init.mp4",
                    "segments": [{
                        "path": "segment_001.m4s",
                        "is_complete": true,
                        "file_size": fragment.len()
                    }]
                }))
                .unwrap(),
            )
            .unwrap();
        }
        bundle
    }

    fn write_incomplete_instant_bundle(
        recordings: &Path,
        name: &str,
        pretty_name: &str,
        recording: bool,
    ) -> PathBuf {
        let bundle = write_bundle(
            recordings,
            name,
            &format!(r#"{{"pretty_name":"{pretty_name}","sharing":null,"recording":{recording}}}"#),
        );
        let display = bundle.join("content/display");
        std::fs::create_dir_all(&display).unwrap();
        std::fs::write(display.join("init.mp4"), [0; 8]).unwrap();
        std::fs::write(display.join("segment_001.m4s"), complete_m4s_fragment()).unwrap();
        bundle
    }

    /// The recovery scan before the lean path: list every recording (building
    /// every `RecordingItem`), then filter. This is the reference implementation
    /// production must agree with, and the "old" side of the benchmark.
    fn find_incomplete_recordings_by_full_listing(
        dirs: &[PathBuf],
        active_recording: Option<&Path>,
    ) -> Vec<IncompleteRecordingItem> {
        list_recordings_in(dirs)
            .into_iter()
            .filter(|item| {
                matches!(
                    item.status,
                    RecordingStatus::InProgress | RecordingStatus::NeedsRemux
                ) && active_recording != Some(item.path.as_path())
                    && is_recording_after_recovery_cutoff(&item.pretty_name, item.sort_time_millis)
            })
            .filter_map(|item| {
                if item.mode == RecordingMode::Instant {
                    let display = item.path.join("content/display");
                    if !display.join("init.mp4").is_file() {
                        return None;
                    }
                    let segment_count = std::fs::read_dir(display)
                        .ok()?
                        .filter_map(Result::ok)
                        .filter(|entry| RecoveryManager::is_m4s_complete(&entry.path()))
                        .count();
                    return (segment_count > 0).then_some(IncompleteRecordingItem {
                        loss: RecordingMeta::load_for_project(&item.path)
                            .map_or(Some(Loss::Unverified), |meta| {
                                Loss::for_recovery(&item.path, &meta)
                            }),
                        project_path: item.path,
                        pretty_name: item.pretty_name,
                        segment_count,
                        estimated_duration_secs: 0.0,
                    });
                }
                let incomplete = RecoveryManager::inspect_recording(&item.path)?;
                (!incomplete.recoverable_segments.is_empty()).then_some(IncompleteRecordingItem {
                    loss: None,
                    project_path: item.path,
                    pretty_name: item.pretty_name,
                    segment_count: incomplete.recoverable_segments.len(),
                    estimated_duration_secs: incomplete.estimated_duration.as_secs_f64(),
                })
            })
            .collect()
    }

    fn recording_item_builds() -> usize {
        RECORDING_ITEM_BUILDS.with(std::cell::Cell::get)
    }

    #[test]
    fn lean_recovery_matches_the_full_listing_on_a_mixed_library() {
        let root = temp_dir("recovery-equivalence");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();

        // Created oldest first; the recovery scan's order is creation order
        // reversed, so the expected output below is the reverse of the
        // recoverable fixtures' creation order.
        let pre_cutoff = write_incomplete_bundle(
            &recordings,
            "pre-cutoff",
            "Cap 2025-12-31 at 23.59.59",
            "InProgress",
            true,
        );
        next_timestamp();
        let complete_studio = write_incomplete_bundle(
            &recordings,
            "complete-studio",
            "Cap 2026-01-02 at 10.00.00",
            "Complete",
            true,
        );
        next_timestamp();
        write_bundle(&recordings, "corrupt-meta", "{ not json ");
        next_timestamp();
        std::fs::create_dir_all(recordings.join("missing-meta")).unwrap();
        next_timestamp();
        let active = write_incomplete_bundle(
            &recordings,
            "active",
            "Cap 2026-01-05 at 10.00.00",
            "InProgress",
            true,
        );
        next_timestamp();
        let in_progress = write_incomplete_bundle(
            &recordings,
            "in-progress",
            "Cap 2026-01-01 at 10.00.00",
            "InProgress",
            true,
        );
        next_timestamp();
        let remux = write_incomplete_bundle(
            &recordings,
            "remux",
            "Cap 2026-01-04 at 10.00.00",
            "NeedsRemux",
            true,
        );
        next_timestamp();
        let instant = write_incomplete_instant_bundle(
            &recordings,
            "instant-incomplete",
            "Cap 2026-01-03 at 10.00.00",
            false,
        );
        next_timestamp();
        let complete_instant = write_incomplete_instant_bundle(
            &recordings,
            "complete-instant",
            "Cap 2026-01-06 at 10.00.00",
            false,
        );
        // Complete status with fragments still on disk: recovery must trust
        // the metadata and leave them alone.
        std::fs::write(
            complete_instant.join("recording-meta.json"),
            r#"{"pretty_name":"Cap 2026-01-06 at 10.00.00","sharing":null,"fps":30,"sample_rate":48000}"#,
        )
        .unwrap();
        next_timestamp();
        let unrecoverable = write_incomplete_bundle(
            &recordings,
            "unrecoverable",
            "Cap 2026-01-07 at 10.00.00",
            "InProgress",
            false,
        );

        let dirs = std::slice::from_ref(&recordings);
        let found = find_incomplete_recordings_in(dirs, Some(active.as_path()));
        let reference = find_incomplete_recordings_by_full_listing(dirs, Some(active.as_path()));
        assert_eq!(
            found, reference,
            "the lean scan must stay byte-for-byte equivalent to listing everything"
        );

        let names: Vec<&str> = found.iter().map(|item| item.pretty_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Cap 2026-01-03 at 10.00.00",
                "Cap 2026-01-04 at 10.00.00",
                "Cap 2026-01-01 at 10.00.00",
            ],
            "newest first, with only the eligible recoverable recordings"
        );
        assert_eq!(
            found
                .iter()
                .map(|item| (item.project_path.clone(), item.segment_count))
                .collect::<Vec<_>>(),
            [
                (instant.clone(), 1),
                (remux.clone(), 1),
                (in_progress.clone(), 1),
            ]
        );
        assert!(
            found
                .iter()
                .find(|item| item.project_path == instant)
                .is_some_and(|item| item.estimated_duration_secs == 0.0),
            "an Instant recording reports its measured segment count and zero duration"
        );
        for excluded in [
            &pre_cutoff,
            &complete_studio,
            &complete_instant,
            &active,
            &unrecoverable,
        ] {
            assert!(
                !found.iter().any(|item| &item.project_path == excluded),
                "{} must not be recoverable",
                excluded.display()
            );
        }

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_cutoff_is_strictly_after_2025() {
        assert!(!is_recording_after_recovery_cutoff(
            "Cap 2025-12-31 at 23.59.59",
            0.0
        ));
        assert!(is_recording_after_recovery_cutoff(
            "Cap 2026-01-01 at 00.00.00",
            0.0
        ));
        assert!(
            !is_recording_after_recovery_cutoff("Custom instant recording", 0.0),
            "a name without a date falls back to the sort time"
        );
    }

    #[test]
    fn recovery_skips_full_item_work_and_inspection_for_complete_recordings() {
        let root = temp_dir("recovery-lean");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();

        // The complete Studio bundle contains exactly the fragments that make
        // `inspect_recording` return a recoverable recording. The complete
        // Instant bundle contains the init + m4s fragments the Instant path
        // counts. Recovery must filter both out on metadata alone.
        let complete_studio = write_incomplete_bundle(
            &recordings,
            "complete-studio",
            "Cap 2026-01-10 at 10.00.00",
            "Complete",
            true,
        );
        let complete_instant = write_incomplete_instant_bundle(
            &recordings,
            "complete-instant",
            "Cap 2026-01-11 at 10.00.00",
            false,
        );
        std::fs::write(
            complete_instant.join("recording-meta.json"),
            r#"{"pretty_name":"Cap 2026-01-11 at 10.00.00","sharing":null,"fps":30,"sample_rate":48000}"#,
        )
        .unwrap();
        let in_progress = write_incomplete_bundle(
            &recordings,
            "in-progress",
            "Cap 2026-01-12 at 10.00.00",
            "InProgress",
            true,
        );
        let remux_instant = write_incomplete_instant_bundle(
            &recordings,
            "remux-instant",
            "Cap 2026-01-13 at 10.00.00",
            false,
        );

        let builds_before = recording_item_builds();
        let found = find_incomplete_recordings_in(std::slice::from_ref(&recordings), None);
        assert_eq!(
            recording_item_builds(),
            builds_before,
            "recovery must not construct a full RecordingItem, even for complete recordings"
        );

        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|item| item.project_path == in_progress));
        assert!(found.iter().any(|item| item.project_path == remux_instant));

        // Behavior preservation: `inspect_recording` creates `.recovery.lock`
        // in the bundle it examines (and leaves it there after unlocking), so
        // a complete recording without one was never inspected.
        assert!(in_progress.join(".recovery.lock").is_file());
        assert!(!complete_studio.join(".recovery.lock").exists());
        assert!(!complete_instant.join(".recovery.lock").exists());
        assert!(
            !remux_instant.join(".recovery.lock").exists(),
            "instant recovery reads fragments directly and never calls inspect_recording"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_scan_preserves_active_terminal_legacy_and_unrecoverable_recordings() {
        let _ = ffmpeg::init();
        let root = temp_dir("recovery-scan");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let eligible = write_incomplete_bundle(
            &recordings,
            "eligible",
            "Cap 2026-01-02 at 10.00.00",
            "InProgress",
            true,
        );
        let active = write_incomplete_bundle(
            &recordings,
            "active",
            "Cap 2026-01-03 at 10.00.00",
            "InProgress",
            true,
        );
        let remux = write_incomplete_bundle(
            &recordings,
            "remux",
            "Cap 2026-01-04 at 10.00.00",
            "NeedsRemux",
            true,
        );
        write_incomplete_bundle(
            &recordings,
            "legacy",
            "Cap 2025-12-31 at 10.00.00",
            "InProgress",
            true,
        );
        write_incomplete_bundle(
            &recordings,
            "terminal",
            "Cap 2026-01-05 at 10.00.00",
            "Complete",
            true,
        );
        let corrupt = write_incomplete_bundle(
            &recordings,
            "unrecoverable",
            "Cap 2026-01-06 at 10.00.00",
            "InProgress",
            false,
        );
        let corrupt_before = std::fs::read(corrupt.join("recording-meta.json")).unwrap();

        let found = find_incomplete_recordings_in(
            std::slice::from_ref(&recordings),
            Some(active.as_path()),
        );

        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|item| item.project_path == eligible));
        assert!(found.iter().any(|item| item.project_path == remux));
        assert!(found.iter().all(|item| item.segment_count == 1));
        assert_eq!(
            std::fs::read(corrupt.join("recording-meta.json")).unwrap(),
            corrupt_before
        );
        assert!(active.exists());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_scan_offers_failed_studio_recordings_that_kept_their_media() {
        let _ = ffmpeg::init();
        let root = temp_dir("recovery-failed-scan");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let failed_meta = r#"{"pretty_name":"Cap 2026-11-03 at 15.51.00","sharing":null,"segments":[],"status":{"status":"Failed","error":"stop_pipeline: display: Task capture-video failed: Capture setup cancelled"}}"#;
        let failed = write_incomplete_bundle(
            &recordings,
            "failed",
            "Cap 2026-11-03 at 15.51.00",
            "InProgress",
            true,
        );
        std::fs::write(failed.join("recording-meta.json"), failed_meta).unwrap();
        let empty = write_incomplete_bundle(
            &recordings,
            "failed-empty",
            "Cap 2026-11-03 at 15.52.00",
            "InProgress",
            false,
        );
        std::fs::write(empty.join("recording-meta.json"), failed_meta).unwrap();

        let found = find_incomplete_recordings_in(std::slice::from_ref(&recordings), None);

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].project_path, failed);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_full_disk_inside_a_track_rebuild_gets_the_free_space_advice() {
        use cap_enc_ffmpeg::remux::RemuxError;
        use cap_recording::recovery::RecoveryError;
        let path = Path::new("/recordings/Cap.cap");
        let full = || std::io::Error::from(std::io::ErrorKind::StorageFull);
        for error in [
            RecoveryError::Io(full()),
            RecoveryError::VideoConcat(RemuxError::Io(full())),
            RecoveryError::AudioConcat(RemuxError::Io(full())),
            RecoveryError::MediaMerge(RemuxError::Io(full())),
        ] {
            let message = recovery_failure_message(&error, path);
            assert!(
                message.starts_with("There is not enough free space"),
                "{message}"
            );
        }
        let message =
            recovery_failure_message(&RecoveryError::VideoConcat(RemuxError::NoFragments), path);
        assert!(message.starts_with("Cap could not rebuild"), "{message}");
    }

    #[test]
    fn opening_an_interrupted_recording_recovers_it_or_explains_what_is_kept() {
        let _ = ffmpeg::init();
        let root = temp_dir("recovery-for-editing");
        let recordings = root.join("recordings");
        let outside = root.join("elsewhere");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let dirs = std::slice::from_ref(&recordings);

        let complete = write_incomplete_bundle(
            &recordings,
            "complete",
            "Cap 2026-11-03 at 10.00.00",
            "Complete",
            true,
        );
        assert_eq!(
            recover_interrupted_for_editing_in(dirs, &complete, None, |_| false),
            Ok(false)
        );

        let live = write_incomplete_bundle(
            &recordings,
            "live",
            "Cap 2026-11-03 at 10.01.00",
            "InProgress",
            true,
        );
        let live_before = std::fs::read(live.join("recording-meta.json")).unwrap();
        assert_eq!(
            recover_interrupted_for_editing_in(dirs, &live, Some(&live), |_| false),
            Ok(false)
        );
        assert_eq!(
            std::fs::read(live.join("recording-meta.json")).unwrap(),
            live_before
        );

        let foreign = write_incomplete_bundle(
            &outside,
            "foreign",
            "Cap 2026-11-03 at 10.02.00",
            "InProgress",
            true,
        );
        assert_eq!(
            recover_interrupted_for_editing_in(dirs, &foreign, None, |_| false),
            Ok(false)
        );

        let empty = write_incomplete_bundle(
            &recordings,
            "empty",
            "Cap 2026-11-03 at 10.03.00",
            "InProgress",
            false,
        );
        let error = recover_interrupted_for_editing_in(dirs, &empty, None, |_| false).unwrap_err();
        assert!(error.starts_with("No video was saved"), "{error}");
        assert!(error.contains(&empty.display().to_string()), "{error}");

        let damaged = write_incomplete_bundle(
            &recordings,
            "damaged",
            "Cap 2026-11-03 at 10.04.00",
            "InProgress",
            true,
        );
        let fragment = damaged.join("content/segments/segment-0/display/segment_001.m4s");
        let fragment_before = std::fs::read(&fragment).unwrap();
        let error =
            recover_interrupted_for_editing_in(dirs, &damaged, None, |_| false).unwrap_err();
        assert!(error.contains("Nothing was deleted"), "{error}");
        assert_eq!(std::fs::read(&fragment).unwrap(), fragment_before);

        #[cfg(unix)]
        {
            let linked = root.join("linked-recordings");
            std::os::unix::fs::symlink(&recordings, &linked).unwrap();
            let error = recover_interrupted_for_editing_in(
                std::slice::from_ref(&linked),
                &damaged.canonicalize().unwrap(),
                None,
                |_| false,
            )
            .unwrap_err();
            assert!(
                error.contains("Nothing was deleted"),
                "an editor path in canonical form still reaches recovery: {error}"
            );
        }

        std::fs::remove_dir_all(root).unwrap();
    }

    fn bundle_files(bundle: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut pending = vec![bundle.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path
                    .file_name()
                    .is_some_and(|name| name != ".recovery.lock")
                {
                    let bytes = std::fs::read(&path).unwrap();
                    files.insert(path.strip_prefix(bundle).unwrap().to_path_buf(), bytes);
                }
            }
        }
        files
    }

    fn needs_remux_bundle(recordings: &Path, name: &str) -> PathBuf {
        let bundle = write_bundle(
            recordings,
            name,
            r#"{"pretty_name":"Cap 2026-11-10 at 09.00.00","sharing":null,"segments":[{"display":{"path":"content/segments/segment-0/display","fps":30}}],"status":{"status":"NeedsRemux"}}"#,
        );
        let display = bundle.join("content/segments/segment-0/display");
        std::fs::create_dir_all(&display).unwrap();
        std::fs::write(display.join("init.mp4"), vec![0u8; 128]).unwrap();
        for index in 1..=3 {
            std::fs::write(
                display.join(format!("segment_{index:03}.m4s")),
                complete_m4s_fragment(),
            )
            .unwrap();
        }
        bundle
    }

    #[test]
    fn a_recording_that_still_needs_its_remux_opens_as_it_did_before_0_6_3() {
        let root = temp_dir("needs-remux-open");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = std::slice::from_ref(&recordings);
        let bundle = needs_remux_bundle(&recordings, "Google Flow - Copy (2)");
        let before = bundle_files(&bundle);

        let mut asked = None;
        let opened = recover_interrupted_for_editing_in(dirs, &bundle, None, |path| {
            asked = Some(path.to_path_buf());
            true
        });
        assert_eq!(opened, Ok(false));
        assert_eq!(asked.as_deref(), Some(bundle.as_path()));
        assert_eq!(bundle_files(&bundle), before, "nothing was rewritten");

        // One the editor cannot read goes through recovery, and a recovery
        // that fails leaves every file where it was.
        let error = recover_interrupted_for_editing_in(dirs, &bundle, None, |_| false).unwrap_err();
        assert!(error.contains("Nothing was deleted"), "{error}");
        assert_eq!(bundle_files(&bundle), before);
        assert!(
            std::fs::read_dir(&bundle)
                .unwrap()
                .flatten()
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".recovery-")),
            "a failed recovery leaves no copy behind"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_recording_whose_muxer_restarted_goes_through_recovery_instead_of_opening_part_of_it() {
        let root = temp_dir("needs-remux-restarted");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = std::slice::from_ref(&recordings);
        let bundle = needs_remux_bundle(&recordings, "restarted");
        let respawn = bundle.join("content/segments/segment-0/display/respawn-1");
        std::fs::create_dir_all(&respawn).unwrap();
        std::fs::write(respawn.join("init.mp4"), vec![0u8; 128]).unwrap();
        std::fs::write(respawn.join("segment_001.m4s"), complete_m4s_fragment()).unwrap();
        let before = bundle_files(&bundle);

        // The editor would read only the footage before the restart, so it is
        // not even asked; recovery runs, and failing, changes nothing.
        let error = recover_interrupted_for_editing_in(dirs, &bundle, None, |_| {
            panic!("a restarted recording must not open from its first muxer alone")
        })
        .unwrap_err();
        assert!(error.contains("Nothing was deleted"), "{error}");
        assert_eq!(bundle_files(&bundle), before);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_recording_an_older_build_left_without_its_media_is_restored_when_opened() {
        let root = temp_dir("stranded-open");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = std::slice::from_ref(&recordings);
        let bundle = needs_remux_bundle(&recordings, "stranded");
        let before = bundle_files(&bundle);

        // The 0.6.3 layout: the original fragments in the recovery backup, the
        // rebuilt output (and an emptied fragment folder) in the project, and
        // the original metadata, since the publication never replaced it.
        let workspace = bundle.join(".recovery-5f0b7c1e-2d4a-4c8e-9a61-3b7d2e9f4c10");
        std::fs::create_dir_all(workspace.join("staged/content")).unwrap();
        std::fs::rename(
            bundle.join("content/segments"),
            workspace.join("original-segments"),
        )
        .unwrap();
        std::fs::copy(
            bundle.join("recording-meta.json"),
            workspace.join("original-recording-meta.json"),
        )
        .unwrap();
        let rebuilt = bundle.join("content/segments/segment-0");
        std::fs::create_dir_all(rebuilt.join("display")).unwrap();
        std::fs::write(rebuilt.join("display.mp4"), b"rebuilt output").unwrap();

        let opened = recover_interrupted_for_editing_in(dirs, &bundle, None, |path| {
            path.join("content/segments/segment-0/display/segment_003.m4s")
                .is_file()
        });
        assert_eq!(opened, Ok(false), "the editor opens the restored fragments");
        let after = bundle_files(&bundle);
        for (path, bytes) in &before {
            assert_eq!(after.get(path), Some(bytes), "{path:?}");
        }
        assert_eq!(
            std::fs::read(workspace.join("displaced-segments/segment-0/display.mp4")).unwrap(),
            b"rebuilt output",
            "nothing is deleted"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    fn shared_instant_bundle(root: &Path) -> PathBuf {
        write_bundle(
            root,
            "instant",
            r#"{"pretty_name":"Instant","fps":30,"sharing":{"id":"video","link":"https://example.invalid/s/video"},"upload":{"state":"Failed","error":"retry"}}"#,
        )
    }

    #[test]
    fn automated_removal_rechecks_the_marker_but_explicit_deletion_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let dirs = [dir.path().to_path_buf()];
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        crate::upload::require_project_uploadable(&project).unwrap();
        let result = delete_recording_after_check(&dirs, &project, |current| {
            std::fs::write(current.join("content/.instant-video-incomplete"), []).unwrap();
            crate::upload::require_project_uploadable(current)
        });
        assert_eq!(result.unwrap_err(), Loss::Video.message());
        assert!(project.join("recording-meta.json").is_file());
        delete_recording_directory_in(&dirs, &project).unwrap();
        assert!(!project.exists());
    }

    #[test]
    fn recovery_result_includes_loss_discovered_while_saving() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        std::fs::write(content.join("output.mp4"), b"local recording").unwrap();
        assert_eq!(recovered_recording_loss(&project), None);
        std::fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        assert_eq!(recovered_recording_loss(&project), Some(Loss::Video));
        std::fs::write(content.join(".instant-audio-incomplete"), []).unwrap();
        assert_eq!(recovered_recording_loss(&project), Some(Loss::Both));
    }

    #[test]
    fn late_loss_blocks_staging_and_in_place_removal() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        let media = content.join("output.mp4");
        std::fs::write(&media, b"local recording").unwrap();
        crate::upload::require_project_uploadable(&project).unwrap();
        let marker = content.join(".instant-video-incomplete");
        std::fs::write(&marker, b"late").unwrap();
        let before = &crate::upload::require_project_uploadable;
        let error = move_recording_aside(&project, before).unwrap_err();
        assert_eq!(error.to_string(), Loss::Video.message());
        #[cfg(windows)]
        let unavailable = std::io::Error::from_raw_os_error(32);
        #[cfg(not(windows))]
        let unavailable = std::io::Error::from(std::io::ErrorKind::CrossesDevices);
        let error = remove_unmoved_recording(&project, unavailable, before).unwrap_err();
        assert_eq!(error.to_string(), Loss::Video.message());
        assert_eq!(std::fs::read(&marker).unwrap(), b"late");
        assert_eq!(std::fs::read(&media).unwrap(), b"local recording");
        delete_recording_directory_in(&[dir.path().to_path_buf()], &project).unwrap();
        assert!(!project.exists());
    }

    #[test]
    fn damaged_journal_and_saved_upload_failure_hide_cached_links() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let journal = project.join("instant-upload.json");
        std::fs::write(&journal, b"{").unwrap();
        let item = recording_at(&project).unwrap();
        assert_eq!(item.status.error(), Some(Loss::Unverified.message()));
        assert!(item.sharing.is_none() && item.upload.is_none());
        std::fs::remove_file(journal).unwrap();
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        meta.upload = Some(cap_project::UploadMeta::Failed {
            error: Loss::Video.message().into(),
        });
        meta.save_for_project().unwrap();
        assert_eq!(
            crate::upload::require_project_uploadable(&project).unwrap_err(),
            Loss::Video.message()
        );
        let item = recording_at(&project).unwrap();
        assert_eq!(item.status.error(), Some(Loss::Video.message()));
        assert!(item.sharing.is_none() && item.upload.is_none());
    }

    #[test]
    fn mixed_persisted_and_late_track_warnings_are_both_visible() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        let mut meta = RecordingMeta::load_for_project(&project).unwrap();
        meta.inner = RecordingMetaInner::Instant(InstantRecordingMeta::Failed {
            error: Loss::Audio.message().into(),
        });
        meta.save_for_project().unwrap();
        std::fs::write(content.join(".instant-video-incomplete"), []).unwrap();
        let item = recording_at(&project).unwrap();
        assert_eq!(item.status.error(), Some(Loss::Both.message()));
        assert!(item.upload.is_none() && item.sharing.is_none());
    }

    #[test]
    fn video_marker_blocks_a_cached_link_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let project = shared_instant_bundle(dir.path());
        let link = recording_at(&project).unwrap().sharing.unwrap();
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        let marker = content.join(".instant-video-incomplete");
        std::fs::write(&marker, []).unwrap();
        let saved = std::fs::read(project.join("recording-meta.json")).unwrap();
        for _ in 0..2 {
            let item = recording_at(&project).unwrap();
            assert_eq!(item.status.error(), Some(Loss::Video.message()));
            assert!(item.sharing.is_none() && item.upload.is_none());
            assert_ne!(item.sharing.as_ref(), Some(&link));
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                saved
            );
        }
        std::fs::write(content.join(".instant-audio-incomplete"), []).unwrap();
        assert_eq!(
            recording_at(&project).unwrap().status.error(),
            Some(Loss::Both.message())
        );
    }

    #[test]
    fn incomplete_audio_overrides_stale_complete_library_rows_without_changing_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = shared_instant_bundle(dir.path());
        let content = bundle.join("content");
        std::fs::create_dir(&content).unwrap();
        std::fs::write(content.join(".instant-audio-incomplete"), []).unwrap();
        let mut meta = RecordingMeta::load_for_project(&bundle).unwrap();
        for upload in [
            meta.upload.take(),
            None,
            Some(cap_project::UploadMeta::Complete),
        ] {
            meta.upload = upload;
            meta.save_for_project().unwrap();
            let saved = std::fs::read(bundle.join("recording-meta.json")).unwrap();
            let item = recording_at(&bundle).unwrap();
            assert_eq!(
                item.status.error(),
                Some(cap_recording::instant_audio::INCOMPLETE_MESSAGE)
            );
            assert!(item.sharing.is_none() && item.upload.is_none());
            assert_eq!(
                std::fs::read(bundle.join("recording-meta.json")).unwrap(),
                saved
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_instant_audio_marker_hides_remote_actions_until_the_next_good_scan() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = shared_instant_bundle(dir.path());
        let content = bundle.join("content");
        std::fs::write(&content, []).unwrap();
        assert!(cap_recording::instant_audio::is_incomplete(&bundle).is_err());
        let item = recording_at(&bundle).unwrap();
        assert_eq!(
            item.status.error(),
            Some(crate::instant_integrity::Loss::Unverified.message())
        );
        assert!(item.sharing.is_none() && item.upload.is_none());
        std::fs::remove_file(&content).unwrap();
        std::fs::create_dir(&content).unwrap();
        let item = recording_at(&bundle).unwrap();
        assert!(item.status.is_complete());
        assert!(item.sharing.is_some() && item.upload.is_some());
    }

    #[test]
    fn incomplete_audio_keeps_interrupted_instant_recordings_recoverable() {
        for recording in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let bundle = write_incomplete_instant_bundle(
                dir.path(),
                "instant",
                "Cap 2026-01-02 at 10.00",
                recording,
            );
            std::fs::write(bundle.join("content/.instant-audio-incomplete"), []).unwrap();
            let item = recording_at(&bundle).unwrap();
            assert_eq!(
                item.status,
                if recording {
                    RecordingStatus::InProgress
                } else {
                    RecordingStatus::NeedsRemux
                }
            );
            let pending = find_incomplete_recordings_in(&[dir.path().to_path_buf()], None);
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].loss, Some(Loss::Audio));
        }
    }

    #[test]
    fn interrupted_instant_recordings_are_recoverable_but_active_recordings_are_excluded() {
        for recording in [false, true] {
            let root = temp_dir("instant-storage-recovery");
            let metadata = serde_json::json!({
                "pretty_name": "Custom instant recording",
                "sharing": null,
                "recording": recording,
            })
            .to_string();
            let bundle = write_bundle(&root, "deferred-instant", &metadata);
            let display = bundle.join("content/display");
            std::fs::create_dir_all(&display).unwrap();
            std::fs::write(display.join("init.mp4"), [0; 8]).unwrap();
            let fragment = complete_m4s_fragment();
            std::fs::write(display.join("segment_001.m4s"), &fragment).unwrap();
            std::fs::write(
                display.join("segment_002.m4s"),
                &fragment[..fragment.len() - 1],
            )
            .unwrap();
            let items = list_recordings_in(std::slice::from_ref(&root));
            if !recording {
                assert_eq!(items[0].status, RecordingStatus::NeedsRemux);
                assert!(!items[0].is_active());
            }
            let recoverable = find_incomplete_recordings_in(std::slice::from_ref(&root), None);
            assert_eq!(recoverable.len(), 1);
            assert_eq!(recoverable[0].project_path, bundle);
            assert_eq!(recoverable[0].segment_count, 1);
            assert!(
                find_incomplete_recordings_in(std::slice::from_ref(&root), Some(&bundle))
                    .is_empty()
            );
            assert!(display.join("segment_001.m4s").is_file());
            assert!(display.join("segment_002.m4s").is_file());
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn interrupted_instant_recordings_with_only_partial_fragments_are_not_recoverable() {
        let root = temp_dir("instant-partial-recovery");
        let metadata = serde_json::json!({
            "pretty_name": "Custom instant recording",
            "sharing": null,
            "recording": false,
        })
        .to_string();
        let bundle = write_bundle(&root, "deferred-instant", &metadata);
        let display = bundle.join("content/display");
        std::fs::create_dir_all(&display).unwrap();
        std::fs::write(display.join("init.mp4"), [0; 8]).unwrap();
        let fragment = complete_m4s_fragment();
        std::fs::write(
            display.join("segment_001.m4s"),
            &fragment[..fragment.len() - 1],
        )
        .unwrap();

        let recoverable = find_incomplete_recordings_in(std::slice::from_ref(&root), None);

        assert!(recoverable.is_empty());
        assert!(display.join("segment_001.m4s").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_rejects_paths_outside_the_recording_library() {
        let root = temp_dir("recovery-path");
        let recordings = root.join("recordings");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();

        let result = recover_incomplete_recording_in(std::slice::from_ref(&recordings), &elsewhere);

        assert_eq!(
            result,
            Err("Path is not inside a recordings directory".to_string())
        );
        assert!(elsewhere.is_dir());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn instant_recovery_preserves_live_recording_while_its_upload_lock_is_held() {
        fn snapshot(directory: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
            let mut entries = std::collections::BTreeMap::new();
            let mut pending = vec![directory.to_path_buf()];
            while let Some(parent) = pending.pop() {
                for entry in std::fs::read_dir(parent).unwrap() {
                    let entry = entry.unwrap();
                    let path = entry.path();
                    let relative = path.strip_prefix(directory).unwrap().to_path_buf();
                    if entry.file_type().unwrap().is_dir() {
                        assert!(entries.insert(relative, None).is_none());
                        pending.push(path);
                    } else {
                        assert!(
                            entries
                                .insert(relative, Some(std::fs::read(path).unwrap()))
                                .is_none()
                        );
                    }
                }
            }
            entries
        }

        let root = temp_dir("instant-recovery-owned");
        let recordings = root.join("recordings");
        let metadata = serde_json::json!({
            "pretty_name": "Live instant recording",
            "sharing": null,
            "recording": true,
        })
        .to_string();
        let bundle = write_bundle(&recordings, "live-instant", &metadata);
        for (relative, contents) in [
            (
                "content/display/init.mp4",
                b"unfinished video init".as_slice(),
            ),
            (
                "content/display/segment_001.m4s",
                b"unfinished video fragment",
            ),
            (
                "content/audio/segment_001.m4s",
                b"unfinished audio fragment",
            ),
            ("content/output.mp4", b"existing partial output"),
        ] {
            let path = bundle.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let before = snapshot(&bundle);
        let owner = UploadLock::acquire(&bundle).unwrap();

        let result = recover_incomplete_recording_in(std::slice::from_ref(&recordings), &bundle);

        assert_eq!(
            result,
            Err("Could not lock the instant recording for recovery: Another upload owns this recording".to_string())
        );
        assert_eq!(snapshot(&bundle), before);
        assert!(matches!(
            RecordingMeta::load_for_project(&bundle).unwrap().inner,
            RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: true })
        ));

        drop(owner);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_restores_interrupted_real_recording_when_fixture_is_provided() {
        let Ok(source) = std::env::var("CAP_GPUI_RECOVERY_FIXTURE") else {
            return;
        };
        let _ = ffmpeg::init();
        let source = PathBuf::from(source);
        let root = temp_dir("recovery-real");
        let recordings = root.join("recordings");
        let copy = recordings.join("interrupted.cap");
        std::fs::create_dir_all(&copy).unwrap();

        let mut pending = vec![(source, copy.clone())];
        while let Some((from, to)) = pending.pop() {
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let destination = to.join(entry.file_name());
                if entry.file_type().unwrap().is_dir() {
                    std::fs::create_dir_all(&destination).unwrap();
                    pending.push((entry.path(), destination));
                } else {
                    std::fs::copy(entry.path(), destination).unwrap();
                }
            }
        }

        let mut interrupted = RecordingMeta::load_for_project(&copy).unwrap();
        if matches!(interrupted.inner, RecordingMetaInner::Instant(_)) {
            interrupted.inner =
                RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording: true });
            interrupted.save_for_project().unwrap();
        }

        let dirs = std::slice::from_ref(&recordings);
        let found = find_incomplete_recordings_in(dirs, None);
        assert_eq!(found.len(), 1);
        assert!(found[0].segment_count > 0);

        let recovered = recover_incomplete_recording_in(dirs, &copy).unwrap();
        let meta = RecordingMeta::load_for_project(&recovered).unwrap();

        match &meta.inner {
            RecordingMetaInner::Studio(studio) => {
                assert!(matches!(studio.status(), StudioRecordingStatus::Complete));
                assert!(
                    recovered
                        .join("content/segments/segment-0/display.mp4")
                        .is_file()
                );
                assert!(recovered.join("project-config.json").is_file());
            }
            RecordingMetaInner::Instant(InstantRecordingMeta::Complete { fps, sample_rate }) => {
                assert_eq!(*fps, 30);
                assert_eq!(*sample_rate, Some(48_000));
                let output = recovered.join("content/output.mp4");
                assert!(output.is_file());
                assert!(ffmpeg::format::input(&output).unwrap().duration() >= 2_900_000);
                assert!(recovered.join("content/display/segment_001.m4s").is_file());
                assert!(recovered.join("content/audio/segment_001.m4s").is_file());
                let status = std::process::Command::new("ffmpeg")
                    .args(["-v", "error", "-xerror", "-i"])
                    .arg(output)
                    .args(["-f", "null", "-"])
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            _ => panic!("Recovery left incomplete metadata"),
        }
        assert!(bundle_thumbnail_path(&recovered).is_file());
        assert!(find_incomplete_recordings_in(dirs, None).is_empty());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// The folder of a recording still being captured or finalized is not
    /// deletable through any path that leads to it until the recording lets
    /// go. The recording registers the folder before creating it, as
    /// `start_attempt_with_upload` does.
    #[test]
    fn delete_refuses_the_recording_in_progress() {
        let root = temp_dir("delete-active");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut dirs = vec![recordings.clone()];
        let live = recordings.join("live.cap");
        let other = write_studio_bundle(&recordings, "other", 1);

        let recording = RecordingInProgress::begin(&live);
        let media = live.join("content/segments/segment-0/display.mp4");
        std::fs::create_dir_all(media.parent().unwrap()).unwrap();
        std::fs::write(&media, b"live").unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut spellings = vec![live.clone(), live.canonicalize().unwrap()];
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&recordings, &alias).unwrap();
            spellings.push(alias.join("live.cap"));
            dirs.push(alias);
        }
        assert!(is_recording_in_progress(&live));
        for spelling in &spellings {
            assert_eq!(
                delete_recording_directory_in(&dirs, spelling),
                Err(tr::dialog::delete_recording::recording_active().to_string()),
                "{}",
                spelling.display()
            );
            assert!(media.is_file(), "{}", spelling.display());
        }
        assert_eq!(delete_recording_directory_in(&dirs, &other), Ok(()));
        assert!(!other.exists(), "other recordings stay deletable");

        drop(recording);
        assert!(!is_recording_in_progress(&live));
        assert_eq!(delete_recording_directory_in(&dirs, &live), Ok(()));
        assert!(!live.exists());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// A studio bundle with the files a finished recording has around its
    /// video, and their paths relative to the bundle.
    fn write_recorded_bundle(dir: &Path, name: &str) -> (PathBuf, Vec<PathBuf>) {
        let bundle = write_studio_bundle(dir, name, 1);
        for file in [
            "content/cursors/cursor_0.png",
            "content/segments/segment-0/cursor.json",
            "content/segments/segment-0/display.mp4",
            "content/segments/segment-0/keyboard.bin",
            "project-config.json",
            "screenshots/display.jpg",
        ] {
            let path = bundle.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"recorded").unwrap();
        }
        let files = files_under(&bundle);
        assert_eq!(files.len(), 7);
        (bundle, files)
    }

    fn files_under(dir: &Path) -> Vec<PathBuf> {
        fn collect(dir: &Path, root: &Path, files: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, root, files);
                } else {
                    files.push(path.strip_prefix(root).unwrap().to_path_buf());
                }
            }
        }
        let mut files = Vec::new();
        collect(dir, dir, &mut files);
        files.sort();
        files
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    struct FreshBlankGuard(PathBuf);

    impl FreshBlankGuard {
        fn mark(path: &Path) -> Self {
            mark_fresh_blank(path);
            Self(path.to_path_buf())
        }
    }

    impl Drop for FreshBlankGuard {
        fn drop(&mut self) {
            take_fresh_blank(&self.0);
        }
    }

    fn write_blank_bundle(dir: &Path, name: &str) -> PathBuf {
        let bundle = dir.join(format!("{name}.cap"));
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("recording-meta.json"),
            format!(
                r#"{{"pretty_name":"{name}","sharing":null,"segments":[{{"display":{{"path":"content/segments/segment-0/display.mp4","fps":30}}}}],"blank":true}}"#
            ),
        )
        .unwrap();
        cap_export::audio_project::blank_project_config()
            .write(&bundle)
            .unwrap();
        bundle
    }

    #[test]
    fn fresh_blank_mark_hides_only_marked_blank_in_library_scan() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let fresh = write_blank_bundle(&dir, "fresh-blank");
        let reopened = write_blank_bundle(&dir, "reopened-blank");
        let fresh_meta = RecordingMeta::load_for_project(&fresh).unwrap();
        let reopened_meta = RecordingMeta::load_for_project(&reopened).unwrap();
        assert!(fresh_meta.studio_meta().unwrap().is_blank());
        assert!(reopened_meta.studio_meta().unwrap().is_blank());
        let config = cap_export::audio_project::blank_project_config();
        let untouched = crate::editor_window::blank_canvas_untouched;
        assert!(untouched(&config, true, false, 1, false));

        let _fresh_guard = FreshBlankGuard::mark(&fresh);
        assert!(is_fresh_blank(&fresh));
        assert!(is_fresh_blank(&fresh.canonicalize().unwrap()));
        assert!(!is_fresh_blank(&reopened));

        let dirs = std::slice::from_ref(&dir);
        let scanned: Vec<String> = scanned_recordings_in(dirs)
            .map(|recording| recording.meta.pretty_name.clone())
            .collect();
        assert_eq!(scanned, ["reopened-blank"]);
        let listed: Vec<String> = list_recordings_in(dirs)
            .into_iter()
            .map(|item| item.pretty_name)
            .collect();
        assert_eq!(listed, ["reopened-blank"]);

        assert!(take_fresh_blank(&fresh));
        assert!(!take_fresh_blank(&fresh));
        assert!(!is_fresh_blank(&fresh));

        let mut after: Vec<String> = list_recordings_in(dirs)
            .into_iter()
            .map(|item| item.pretty_name)
            .collect();
        after.sort();
        assert_eq!(after, ["fresh-blank", "reopened-blank"]);
    }

    #[test]
    fn fresh_blank_take_is_idempotent_and_matches_canonical_paths() {
        let root = tempfile::tempdir().unwrap();
        let bundle = write_blank_bundle(root.path(), "canonical-blank");
        let canonical = bundle.canonicalize().unwrap();

        let _guard = FreshBlankGuard::mark(&bundle);
        assert!(is_fresh_blank(&bundle));
        assert!(is_fresh_blank(&canonical));
        assert!(take_fresh_blank(&canonical));
        assert!(!take_fresh_blank(&bundle));
        assert!(!is_fresh_blank(&bundle));
        assert!(!is_fresh_blank(&canonical));

        let _second_guard = FreshBlankGuard::mark(&canonical);
        assert!(is_fresh_blank(&bundle));
        assert!(take_fresh_blank(&bundle));
        assert!(!take_fresh_blank(&canonical));
        assert!(!take_fresh_blank(Path::new(
            "/nonexistent-fresh-blank-fast-path/Untitled.cap"
        )));
    }

    #[test]
    fn fresh_blank_deleted_path_reuse_is_not_treated_as_fresh() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let dirs = std::slice::from_ref(&dir);
        let first = write_blank_bundle(&dir, "Untitled");
        let _guard = FreshBlankGuard::mark(&first);

        assert_eq!(
            delete_fresh_blank_with(&first, |path| delete_recording_directory_in(dirs, path)),
            Ok(true)
        );
        assert!(!first.exists());

        let recreated = write_blank_bundle(&dir, "Untitled");
        assert_eq!(recreated, first);
        assert!(!is_fresh_blank(&recreated));
        let listed: Vec<String> = list_recordings_in(dirs)
            .into_iter()
            .map(|item| item.pretty_name)
            .collect();
        assert_eq!(listed, ["Untitled"]);

        mark_fresh_blank(&recreated);
        assert!(is_fresh_blank(&recreated));
        assert_eq!(delete_recording_directory_in(dirs, &recreated), Ok(()));
        assert!(!recreated.exists());
        let again = write_blank_bundle(&dir, "Untitled");
        assert!(!is_fresh_blank(&again));

        mark_fresh_blank(&again);
        assert!(is_fresh_blank(&again));
        std::fs::rename(&again, root.path().join("vanished-aside")).unwrap();
        assert_eq!(delete_recording_directory_in(dirs, &again), Ok(()));
        let after_vanished = write_blank_bundle(&dir, "Untitled");
        assert!(!is_fresh_blank(&after_vanished));
    }

    #[test]
    fn two_fresh_blanks_release_and_close_independently() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let first = write_blank_bundle(&dir, "blank-one");
        let second = write_blank_bundle(&dir, "blank-two");
        let _first_guard = FreshBlankGuard::mark(&first);
        let _second_guard = FreshBlankGuard::mark(&second);

        let dirs = std::slice::from_ref(&dir);
        assert!(list_recordings_in(dirs).is_empty());

        assert!(take_fresh_blank(&first));
        assert!(!is_fresh_blank(&first));
        assert!(is_fresh_blank(&second));
        let listed: Vec<String> = list_recordings_in(dirs)
            .into_iter()
            .map(|item| item.pretty_name)
            .collect();
        assert_eq!(listed, ["blank-one"]);

        mark_fresh_blank(&first);
        assert_eq!(
            delete_fresh_blank_with(&first, |path| delete_recording_directory_in(dirs, path)),
            Ok(true)
        );
        assert!(!first.exists());
        assert!(second.exists());
        assert!(!is_fresh_blank(&first));
        assert!(is_fresh_blank(&second));
    }

    #[test]
    fn fresh_blank_close_delete_only_removes_marked_projects_and_releases_on_error() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let marked = write_blank_bundle(&dir, "marked-blank");
        let unmarked = write_blank_bundle(&dir, "unmarked-blank");
        let dirs = std::slice::from_ref(&dir);

        let config = cap_export::audio_project::blank_project_config();
        let untouched = crate::editor_window::blank_canvas_untouched;
        assert!(untouched(&config, true, false, 1, false));
        assert!(!is_fresh_blank(&unmarked));
        assert_eq!(
            delete_fresh_blank_with(&unmarked, |path| delete_recording_directory_in(dirs, path)),
            Ok(false)
        );
        assert!(unmarked.exists());

        let _marked_guard = FreshBlankGuard::mark(&marked);
        let open = ProjectOpenInEditor::begin(&marked).unwrap();
        let blocked =
            delete_fresh_blank_with(&marked, |path| delete_recording_directory_in(dirs, path));
        assert!(blocked.is_err());
        assert!(marked.exists());
        assert!(!is_fresh_blank(&marked));
        let mut visible: Vec<String> = list_recordings_in(dirs)
            .into_iter()
            .map(|item| item.pretty_name)
            .collect();
        visible.sort();
        assert_eq!(visible, ["marked-blank", "unmarked-blank"]);

        drop(open);
        mark_fresh_blank(&marked);
        assert_eq!(
            delete_fresh_blank_with(&marked, |path| delete_recording_directory_in(dirs, path)),
            Ok(true)
        );
        assert!(!marked.exists());
        assert!(!is_fresh_blank(&marked));
        assert!(unmarked.exists());
    }

    #[test]
    fn editor_and_external_edits_exclude_each_other_until_released() {
        let root = tempfile::tempdir().unwrap();
        let project = write_blank_bundle(root.path(), "blank");
        let writer = ProjectEditLock::try_acquire(&project).unwrap();
        assert!(ProjectOpenInEditor::begin(&project).is_none());
        drop(writer);
        let editor = ProjectOpenInEditor::begin(&project).unwrap();
        assert_eq!(
            ProjectEditLock::try_acquire(&project.canonicalize().unwrap())
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(editor);
        assert!(ProjectEditLock::try_acquire(&project).is_ok());
    }

    #[test]
    fn unavailable_filesystem_lock_keeps_the_desktop_editor_guard() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("blank.cap");
        let editor = ProjectOpenInEditor::begin(&project).unwrap();
        assert!(ensure_not_open_in_editor(&project).is_err());
        assert!(!project.exists());
        drop(editor);
        assert!(ensure_not_open_in_editor(&project).is_ok());
    }

    /// A recording an editor window has open is not deletable through any
    /// path that leads to it, and none of its files are touched, until the
    /// window lets go. The editor registers the canonical path it opened.
    #[test]
    fn delete_refuses_a_recording_open_in_the_editor() {
        let root = temp_dir("delete-open-in-editor");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut dirs = vec![recordings.clone()];
        let (open, files) = write_recorded_bundle(&recordings, "open");
        let (other, _) = write_recorded_bundle(&recordings, "other");

        let editor = ProjectOpenInEditor::begin(&open.canonicalize().unwrap()).unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut spellings = vec![open.clone(), open.canonicalize().unwrap()];
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&recordings, &alias).unwrap();
            spellings.push(alias.join("open.cap"));
            dirs.push(alias);
        }
        for spelling in &spellings {
            assert_eq!(
                delete_recording_directory_in(&dirs, spelling),
                Err(tr::dialog::delete_recording::open_in_editor().to_string()),
                "{}",
                spelling.display()
            );
            assert_eq!(files_under(&open), files, "{}", spelling.display());
        }
        assert_eq!(delete_recording_directory_in(&dirs, &other), Ok(()));
        assert!(!other.exists(), "other recordings stay deletable");

        drop(editor);
        assert_eq!(delete_recording_directory_in(&dirs, &open), Ok(()));
        assert!(!open.exists());
        assert_eq!(names_in(&recordings), Vec::<String>::new());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// While a delete has a recording reserved, which covers its wait on a
    /// thumbnail still being written, an editor cannot open that recording
    /// under any path that leads to it. Other recordings still open.
    #[test]
    fn an_editor_cannot_open_a_recording_that_is_being_deleted() {
        let root = temp_dir("delete-reserved");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let (doomed, _) = write_recorded_bundle(&recordings, "doomed");
        let (other, _) = write_recorded_bundle(&recordings, "other");
        let key = doomed.canonicalize().unwrap();

        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut spellings = vec![doomed.clone(), key.clone()];
        #[cfg(unix)]
        {
            let alias = root.join("alias");
            std::os::unix::fs::symlink(&recordings, &alias).unwrap();
            spellings.push(alias.join("doomed.cap"));
        }
        for spelling in &spellings {
            let deleting = ProjectBeingDeleted::begin(spelling).unwrap();
            assert!(
                ProjectOpenInEditor::begin(&key).is_none(),
                "{}",
                spelling.display()
            );
            assert!(ProjectOpenInEditor::begin(&other.canonicalize().unwrap()).is_some());
            drop(deleting);
            assert!(
                ProjectOpenInEditor::begin(&key).is_some(),
                "{}",
                spelling.display()
            );
        }

        let editor = ProjectOpenInEditor::begin(&key).unwrap();
        assert_eq!(
            ProjectBeingDeleted::begin(&doomed).err(),
            Some(tr::dialog::delete_recording::open_in_editor().to_string())
        );
        drop(editor);

        std::fs::remove_dir_all(root).unwrap();
    }

    /// A delete moves the recording into a holding folder beside it before
    /// removing it. Nothing of that is left behind, and what an earlier delete
    /// staged there and could not remove goes with it.
    #[test]
    fn delete_leaves_no_holding_folder_and_sweeps_an_earlier_one() {
        let root = temp_dir("delete-holding");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = vec![recordings.clone()];
        let (first, _) = write_recorded_bundle(&recordings, "first");
        let (second, _) = write_recorded_bundle(&recordings, "second");

        assert_eq!(delete_recording_directory_in(&dirs, &first), Ok(()));
        assert_eq!(names_in(&recordings), ["second.cap"]);

        let stale = recordings
            .join(DELETING_DIR)
            .join("4242-1700000000000000000-7/content");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join("display.mp4"), b"left behind").unwrap();
        assert_eq!(delete_recording_directory_in(&dirs, &second), Ok(()));
        assert_eq!(names_in(&recordings), Vec::<String>::new());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn delete_right_after_a_stop_removes_the_recording_while_its_lock_is_held() {
        let root = temp_dir("delete-locked");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = vec![recordings.clone()];
        let (project, _) = write_recorded_bundle(&recordings, "stopped");
        let lock = cap_recording::recovery::RecordingLock::acquire(&project).unwrap();

        assert_eq!(delete_recording_directory_in(&dirs, &project), Ok(()));
        assert!(!project.exists());
        drop(lock);
        assert_eq!(names_in(&recordings), Vec::<String>::new());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// A folder that already has the holding folder's name is not Cap's to
    /// empty. The delete goes through it and removes only what it staged.
    #[test]
    fn delete_keeps_what_it_did_not_stage_in_the_holding_folder() {
        let root = temp_dir("delete-holding-unowned");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = vec![recordings.clone()];
        let (bundle, _) = write_recorded_bundle(&recordings, "doomed");
        let holding = recordings.join(DELETING_DIR);
        for kept in [
            "notes/todo.txt",
            "1-2-3-4/display.mp4",
            "12-ab-3/display.mp4",
        ] {
            let path = holding.join(kept);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"not staged by a delete").unwrap();
        }
        std::fs::write(holding.join("1-2-3"), b"a file, not a staged folder").unwrap();
        let kept = files_under(&holding);

        assert_eq!(delete_recording_directory_in(&dirs, &bundle), Ok(()));
        assert_eq!(names_in(&recordings), [DELETING_DIR]);
        assert_eq!(files_under(&holding), kept);

        std::fs::remove_dir_all(root).unwrap();
    }

    /// The holding folder is created by the delete itself. Something else
    /// under its name, here a link out of the library, is neither followed
    /// nor removed, and the recording stays whole.
    #[cfg(unix)]
    #[test]
    fn delete_refuses_a_holding_folder_that_is_a_link() {
        let root = temp_dir("delete-holding-link");
        let recordings = root.join("recordings");
        let outside = root.join("outside");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let dirs = vec![recordings.clone()];
        let (bundle, files) = write_recorded_bundle(&recordings, "linked");
        std::os::unix::fs::symlink(&outside, recordings.join(DELETING_DIR)).unwrap();

        let error = delete_recording_directory_in(&dirs, &bundle).unwrap_err();
        assert!(error.starts_with("Failed to delete recording"), "{error}");
        assert_eq!(files_under(&bundle), files);
        assert_eq!(names_in(&outside), ["keep.txt"]);

        std::fs::remove_dir_all(root).unwrap();
    }

    /// Windows will not delete a file or folder another handle has open
    /// without sharing deletion, which is how a decoder or a media player
    /// opens a file and how a terminal holds its current directory. Removing
    /// the folder in place stopped there with the files before it already
    /// gone: the recording was left with its video and metadata but no cursor
    /// data.
    #[cfg(windows)]
    #[test]
    fn delete_removes_nothing_when_something_in_the_recording_is_held_open() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_WRITE: u32 = 0x3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        for held in ["content/segments/segment-0/display.mp4", "content/segments"] {
            let root = temp_dir("delete-held-open");
            let recordings = root.join("recordings");
            std::fs::create_dir_all(&recordings).unwrap();
            let dirs = vec![recordings.clone()];
            let (bundle, files) = write_recorded_bundle(&recordings, "open");

            let handle = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(bundle.join(held))
                .unwrap();
            let error = delete_recording_directory_in(&dirs, &bundle).unwrap_err();
            assert!(error.contains("os error 32"), "{held}: {error}");
            assert_eq!(files_under(&bundle), files, "{held}: {error}");
            assert_eq!(names_in(&recordings), ["open.cap"], "{held}");

            drop(handle);
            assert_eq!(
                delete_recording_directory_in(&dirs, &bundle),
                Ok(()),
                "{held}"
            );
            assert_eq!(names_in(&recordings), Vec::<String>::new(), "{held}");

            std::fs::remove_dir_all(root).unwrap();
        }
    }

    /// A handle that shares deletion (an Explorer window on a folder inside,
    /// a file this app opened) stops Windows moving the folder but not
    /// deleting it. Such a recording was deletable before and still is.
    #[cfg(windows)]
    #[test]
    fn delete_removes_a_recording_with_handles_that_share_deletion() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let root = temp_dir("delete-shared-handles");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let dirs = vec![recordings.clone()];
        let (bundle, _) = write_recorded_bundle(&recordings, "shared");

        let file =
            std::fs::File::open(bundle.join("content/segments/segment-0/display.mp4")).unwrap();
        let folder = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(bundle.join("content"))
            .unwrap();
        assert_eq!(delete_recording_directory_in(&dirs, &bundle), Ok(()));
        drop((file, folder));
        assert_eq!(names_in(&recordings), Vec::<String>::new());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// A recording started through a symlinked library folder is recognised
    /// when the library lists it under the real folder, where the row decides
    /// whether to offer Delete without resolving anything.
    #[cfg(unix)]
    #[test]
    fn a_recording_started_through_a_symlink_is_in_progress_under_its_real_path() {
        let root = temp_dir("delete-active-alias");
        let recordings = root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&recordings, &alias).unwrap();

        let recording = RecordingInProgress::begin(&alias.join("live.cap"));
        let real = recordings.canonicalize().unwrap().join("live.cap");
        assert!(is_recording_in_progress(&alias.join("live.cap")));
        assert!(is_recording_in_progress(&real));
        assert!(!is_recording_in_progress(&real.with_file_name("other.cap")));
        drop(recording);
        assert!(!is_recording_in_progress(&real));

        std::fs::remove_dir_all(root).unwrap();
    }

    /// The three `delete_recording_directory` guards, one test each.
    #[test]
    fn delete_rejects_traversal_paths_outside_and_symlink_escapes() {
        let root = temp_dir("delete");
        let recordings = root.join("recordings");
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        let dirs = vec![recordings.clone()];

        // 1. A `..` component anywhere, even one that resolves back inside.
        let bundle = write_studio_bundle(&recordings, "keep-me", 1);
        let traversal = recordings.join("..").join("elsewhere");
        assert_eq!(
            delete_recording_directory_in(&dirs, &traversal),
            Err("Invalid path".to_string())
        );
        assert!(elsewhere.is_dir(), "the traversal target survives");

        // 2. A real path that is simply not in a recordings directory.
        assert_eq!(
            delete_recording_directory_in(&dirs, &elsewhere),
            Err("Path is not inside a recordings directory".to_string())
        );
        assert!(elsewhere.is_dir());

        // 3. A symlink *inside* the recordings directory pointing out of it.
        let victim = elsewhere.join("precious");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("recording.mp4"), b"irreplaceable").unwrap();
        let escape = recordings.join("escape.cap");
        #[cfg(unix)]
        let symlink = std::os::unix::fs::symlink(&victim, &escape);
        #[cfg(windows)]
        let symlink = std::os::windows::fs::symlink_dir(&victim, &escape);
        match symlink {
            Ok(()) => assert_eq!(
                delete_recording_directory_in(&dirs, &escape),
                Err("Path is not inside a recordings directory".to_string()),
                "canonicalizing catches the symlink the prefix check let through"
            ),
            #[cfg(windows)]
            Err(error) if error.raw_os_error() == Some(1314) => {
                eprintln!("Skipping symlink assertion: Windows symlink privilege unavailable");
            }
            Err(error) => panic!("Failed to create symlink fixture: {error}"),
        }
        assert!(
            victim.join("recording.mp4").is_file(),
            "the symlink's target is untouched"
        );

        assert_eq!(
            delete_recording_directory_in(&dirs, &recordings),
            Err("Path is not inside a recordings directory".to_string())
        );
        assert!(recordings.is_dir(), "the recordings root survives");

        // And the happy path still deletes.
        assert_eq!(delete_recording_directory_in(&dirs, &bundle), Ok(()));
        assert!(!bundle.exists());
        // A path that is already gone is a no-op success, as it is there.
        assert_eq!(delete_recording_directory_in(&dirs, &bundle), Ok(()));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn delete_rejects_an_allowed_root_nested_in_another_allowed_root() {
        let root = temp_dir("delete-nested-roots");
        let recordings = root.join("recordings");
        let nested = recordings.join("nested");
        let bundle = write_studio_bundle(&nested, "keep-me", 1);
        let dirs = [recordings, nested.clone()];

        for path in [&nested, &nested.canonicalize().unwrap()] {
            assert_eq!(
                delete_recording_directory_in(&dirs, path),
                Err("Path is not inside a recordings directory".to_string())
            );
            assert!(bundle.is_dir());
        }

        assert_eq!(delete_recording_directory_in(&dirs, &bundle), Ok(()));
        assert!(nested.is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn delete_accepts_a_canonical_windows_project_under_a_raw_root() {
        let root = temp_dir("delete-canonical-windows");
        let recordings = root.join("recordings");
        let bundle = write_studio_bundle(&recordings, "delete-me", 1);
        let canonical_bundle = bundle.canonicalize().unwrap();

        assert_eq!(
            delete_recording_directory_in(std::slice::from_ref(&recordings), &canonical_bundle),
            Ok(())
        );
        assert!(!canonical_bundle.exists());
        assert_eq!(
            delete_recording_directory_in(&[recordings], &canonical_bundle),
            Ok(())
        );

        std::fs::remove_dir_all(root).ok();
    }

    // -- The thumbnail cache ---------------------------------------------

    #[test]
    fn fnv1a64_matches_the_reference_vectors() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x85944171f73967e8);
    }

    #[test]
    fn a_bundle_display_caches_next_to_itself_and_a_png_does_not() {
        let root = temp_dir("slot");
        let screenshots = root.join("bundle.cap").join("screenshots");
        std::fs::create_dir_all(&screenshots).unwrap();
        let display = screenshots.join("display.jpg");
        std::fs::write(&display, b"jpeg bytes").unwrap();

        let slot = CacheSlot::for_source(&display).unwrap();
        let file = slot.file();
        assert_eq!(file.parent(), Some(screenshots.as_path()));
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("thumbnail-") && name.ends_with(".jpg"));

        let png = root.join("shot.png");
        std::fs::write(&png, b"png bytes").unwrap();
        let shared = CacheSlot::for_source(&png).unwrap();
        assert_ne!(
            shared.file().parent(),
            Some(root.as_path()),
            "a non-display source caches in the shared dir, not beside itself"
        );
        assert!(
            shared
                .prefix
                .contains(&format!("{THUMBNAIL_WIDTH}x{THUMBNAIL_HEIGHT}")),
            "the target size is part of the key, so a size change re-decodes"
        );

        assert!(
            CacheSlot::for_source(&root.join("missing.jpg")).is_none(),
            "no version, no slot"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn store_sweeps_stale_version_variants_but_not_lookalike_keys() {
        let root = temp_dir("sweep");
        let rgba = image::RgbaImage::from_pixel(8, 6, image::Rgba([200, 40, 40, 255]));

        let stale = CacheSlot {
            dir: root.clone(),
            prefix: "wallpaper-a-128".to_string(),
            version: 1,
        };
        stale.store(&rgba);
        assert!(stale.file().is_file());

        // A different key that the sweep prefix happens to be a string prefix
        // of, and a non-hex sibling; neither may be swept.
        let lookalike = root.join("wallpaper-a-128-128-ff.jpg");
        std::fs::write(&lookalike, b"other key").unwrap();
        let display = root.join("display.jpg");
        std::fs::write(&display, b"not a variant").unwrap();

        let fresh = CacheSlot {
            dir: root.clone(),
            prefix: "wallpaper-a-128".to_string(),
            version: 2,
        };
        fresh.store(&rgba);

        assert!(!stale.file().exists(), "the old version variant is swept");
        assert!(fresh.file().is_file());
        assert!(lookalike.is_file(), "another key's file survives the sweep");
        assert!(display.is_file());

        let loaded = fresh.load().expect("a stored thumbnail loads back");
        assert_eq!(loaded.size(0).width.0, 8);
        assert_eq!(loaded.size(0).height.0, 6);
        let missing = CacheSlot {
            dir: root.clone(),
            prefix: "wallpaper-a-128".to_string(),
            version: 3,
        };
        assert!(
            missing.load().is_none(),
            "a missing version variant is a miss, not a fallback"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn decode_thumbnail_writes_reuses_and_invalidates_the_bundle_cache() {
        let root = temp_dir("decode");
        let screenshots = root.join("bundle.cap").join("screenshots");
        std::fs::create_dir_all(&screenshots).unwrap();
        let display = screenshots.join("display.jpg");
        image::RgbImage::from_pixel(800, 600, image::Rgb([10, 120, 240]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();

        let cached_thumbs = || -> Vec<PathBuf> {
            std::fs::read_dir(&screenshots)
                .unwrap()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with("thumbnail-"))
                })
                .collect()
        };

        assert!(decode_thumbnail(&display).is_some());
        let first = cached_thumbs();
        assert_eq!(first.len(), 1, "one decode, one cached variant");
        // 800x600 covering 392x224: scale = 392/800, so 392x294.
        assert_eq!(image::image_dimensions(&first[0]).unwrap(), (392, 294));

        let image = decode_thumbnail(&display).expect("the warm path decodes the cache");
        assert_eq!(image.size(0).width.0, 392);
        assert_eq!(image.size(0).height.0, 294);
        assert_eq!(cached_thumbs(), first, "a hit rewrites nothing");

        // A regenerated display.jpg (new mtime) misses and re-caches.
        std::thread::sleep(std::time::Duration::from_millis(20));
        image::RgbImage::from_pixel(600, 600, image::Rgb([240, 120, 10]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();
        assert!(decode_thumbnail(&display).is_some());
        let second = cached_thumbs();
        assert_eq!(second.len(), 1, "the stale variant is swept");
        assert_ne!(second, first);
        // 600x600 covering 392x224: scale = 392/600, so 392x392.
        assert_eq!(image::image_dimensions(&second[0]).unwrap(), (392, 392));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_rewritten_image_leaves_no_older_thumbnail_behind() {
        let root = temp_dir("drop-thumbnails");
        let screenshots = root.join("bundle.cap").join("screenshots");
        std::fs::create_dir_all(&screenshots).unwrap();
        let display = screenshots.join("display.jpg");
        image::RgbImage::from_pixel(800, 600, image::Rgb([10, 120, 240]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();
        assert!(decode_thumbnail(&display).is_some());
        let older = thumbnail_cache_file(&display).expect("a cache slot");
        assert!(older.is_file());

        std::thread::sleep(std::time::Duration::from_millis(20));
        image::RgbImage::from_pixel(600, 600, image::Rgb([240, 120, 10]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();
        drop_cached_thumbnails(&display);
        assert!(!older.exists(), "the older thumbnail is gone");
        assert!(display.is_file(), "the image itself stays");

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_same_mtime_length_change_misses_the_decode_cache() {
        let root = temp_dir("same-mtime-cache");
        let screenshots = root.join("bundle.cap").join("screenshots");
        std::fs::create_dir_all(&screenshots).unwrap();
        let display = screenshots.join("display.jpg");
        image::RgbImage::from_pixel(800, 600, image::Rgb([10, 120, 240]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();
        let modified = std::fs::metadata(&display).unwrap().modified().unwrap();
        let first_len = std::fs::metadata(&display).unwrap().len();

        assert!(decode_thumbnail(&display).is_some());
        let first = thumbnail_cache_file(&display).expect("a cache slot");
        assert_eq!(image::image_dimensions(&first).unwrap(), (392, 294));

        // Rewrite the pixels, then put the old timestamp back: the only
        // difference the scan can see is the length.
        image::RgbImage::from_pixel(600, 600, image::Rgb([240, 120, 10]))
            .save_with_format(&display, image::ImageFormat::Jpeg)
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&display)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_ne!(
            std::fs::metadata(&display).unwrap().len(),
            first_len,
            "the test needs a length change"
        );

        assert!(decode_thumbnail(&display).is_some());
        let second = thumbnail_cache_file(&display).expect("a cache slot");
        assert_ne!(
            second, first,
            "a length change at the same mtime is a new cache slot"
        );
        assert_eq!(
            image::image_dimensions(&second).unwrap(),
            (392, 392),
            "the new pixels are decoded, not the old cache entry"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn screenshot_thumbnail_reuse_tracks_the_png_version() {
        let item = ScreenshotItem {
            path: PathBuf::from("/lib/shot.cap/original.png"),
            hdr_original: None,
            bundle: PathBuf::from("/lib/shot.cap"),
            pretty_name: "shot".into(),
            sort_time_millis: 1.,
            thumbnail: Some(PathBuf::from("/lib/shot.cap/original.png")),
            thumbnail_version: Some(1),
        };
        assert!(!screenshot_thumbnail_is_current(&item, None, false, false));
        assert!(
            !screenshot_thumbnail_is_current(&item, Some(&item), false, false),
            "a row whose decode never landed still asks for one"
        );
        assert!(
            !screenshot_thumbnail_is_current(&item, Some(&item), true, true),
            "a row already waiting on a newer decode asks again"
        );
        assert!(screenshot_thumbnail_is_current(
            &item,
            Some(&item),
            true,
            false
        ));

        let mut changed = item.clone();
        changed.thumbnail_version = Some(2);
        assert!(
            !screenshot_thumbnail_is_current(&changed, Some(&item), true, false),
            "a rewritten png is a new version"
        );

        let mut moved = item.clone();
        moved.thumbnail = Some(PathBuf::from("/lib/other.cap/original.png"));
        assert!(
            !screenshot_thumbnail_is_current(&moved, Some(&item), true, false),
            "a different png path is a new source"
        );

        let mut unknown = item.clone();
        unknown.thumbnail_version = None;
        assert!(
            !screenshot_thumbnail_is_current(&unknown, Some(&unknown), true, false),
            "an unknown version cannot be reused"
        );
    }

    #[test]
    fn screenshot_items_stamp_the_png_they_thumbnail() {
        let root = temp_dir("screenshot-version");
        let bundle = write_screenshot_bundle(&root, "shot");
        let png = bundle.join("shot.png");
        let items = list_screenshots_in(&root);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].thumbnail.as_deref(), Some(png.as_path()));
        assert_eq!(items[0].thumbnail_version, source_version(&png));

        let modified = std::fs::metadata(&png).unwrap().modified().unwrap();
        let original_len = std::fs::metadata(&png).unwrap().len();
        std::fs::write(&png, b"new png with a different length").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&png)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_ne!(
            std::fs::metadata(&png).unwrap().len(),
            original_len,
            "the test needs a length change"
        );
        let rewritten = list_screenshots_in(&root);
        assert_eq!(rewritten.len(), 1);
        assert_ne!(
            rewritten[0].thumbnail_version, items[0].thumbnail_version,
            "a length change bumps the version even at the same mtime"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_edited_screenshot_shows_its_edit_and_keeps_its_capture() {
        let root = temp_dir("screenshot-edited");
        let bundle = write_screenshot_bundle(&root, "shot");
        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        let png = bundle.join("shot.png");
        let edited = bundle.join("edited.png");
        std::fs::write(&edited, b"edited").unwrap();
        std::fs::write(bundle.join("layer-1.png"), b"layer").unwrap();
        for _ in 0..3 {
            let items = list_screenshots_in(&root);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].path, png, "the capture stays the row's file");
            assert_eq!(items[0].thumbnail.as_deref(), Some(edited.as_path()));
            assert_eq!(items[0].thumbnail_version, source_version(&edited));
        }
        assert_eq!(
            crate::screenshot_editor::bundle_image_path(&bundle).as_deref(),
            Some(png.as_path())
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    fn masked_config() -> cap_project::ProjectConfiguration {
        let mut config = crate::screenshot_output::capture_config();
        config.annotations.push(cap_project::Annotation {
            id: "mask".into(),
            annotation_type: cap_project::AnnotationType::Mask,
            x: 0.,
            y: 0.,
            width: 4.,
            height: 4.,
            stroke_color: "#000000".into(),
            stroke_width: 0.,
            fill_color: "transparent".into(),
            opacity: 1.,
            rotation: 0.,
            text: None,
            mask_type: Some(cap_project::MaskType::Pixelate),
            mask_level: Some(4.),
            points: None,
            style: Some(cap_project::AnnotationStyle {
                redact_style: Some(cap_project::RedactStyle::Pixelate),
                ..Default::default()
            }),
        });
        config
    }

    /// A solid PNG; with `drawn_from`, marked as an edit drawn from that
    /// bundle's current project, the way Done writes one.
    fn solid_png(path: &Path, color: [u8; 3], drawn_from: Option<&Path>) {
        use crate::screenshot_canvas::{output, stale_edit};
        let rgb: Vec<u8> = std::iter::repeat_n(color, 64 * 64).flatten().collect();
        let png =
            cap_gpui_kernels::png::encode(&rgb, 64, 64, image::ExtendedColorType::Rgb8).unwrap();
        let png = match drawn_from {
            Some(bundle) => stale_edit::with_project(
                stale_edit::mark(png),
                output::project_digest(bundle).as_deref(),
            ),
            None => png,
        };
        std::fs::write(path, png).unwrap();
    }

    #[test]
    fn a_masked_capture_without_its_edit_never_thumbnails_the_capture() {
        let root = temp_dir("screenshot-masked-unedited");
        let bundle = write_screenshot_bundle(&root, "shot");
        let png = bundle.join("shot.png");

        masked_config().write(&bundle).unwrap();
        let items = list_screenshots_in(&root);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, png, "the row still lists the capture");
        assert_eq!(items[0].thumbnail, None, "a masked capture before Done");

        crate::screenshot_output::capture_config()
            .write(&bundle)
            .unwrap();
        // The stale check is remembered per project mtime, and two writes
        // this close can share one on a coarse clock.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(bundle.join("project-config.json"))
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(later))
            .unwrap();
        assert_eq!(
            list_screenshots_in(&root)[0].thumbnail.as_deref(),
            Some(png.as_path()),
            "a capture with nothing masked shows itself"
        );

        std::fs::remove_file(bundle.join("project-config.json")).unwrap();
        assert_eq!(
            list_screenshots_in(&root)[0].thumbnail.as_deref(),
            Some(png.as_path()),
            "a capture never opened in the editor shows itself"
        );

        // Last: reading it keeps a copy aside, which marks the project lost.
        std::fs::write(bundle.join("project-config.json"), b"{ not json").unwrap();
        assert_eq!(
            list_screenshots_in(&root)[0].thumbnail,
            None,
            "an unreadable project"
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_edit_written_after_the_thumbnail_replaces_its_pixels() {
        let root = temp_dir("screenshot-edit-after-thumbnail");
        let bundle = write_screenshot_bundle(&root, "shot");
        let png = bundle.join("shot.png");
        solid_png(&png, [250, 10, 10], None);

        let before = list_screenshots_in(&root);
        let first = before[0].thumbnail.clone().expect("the capture thumbnails");
        assert_eq!(first, png);
        let shown = thumbnail_rgba(&first).unwrap();
        assert!(shown.get_pixel(0, 0)[0] > 200, "the capture's red");

        masked_config().write(&bundle).unwrap();
        let edited = crate::screenshot_canvas::output::edited_path(&bundle);
        solid_png(&edited, [10, 10, 250], Some(&bundle));

        let after = list_screenshots_in(&root);
        assert_eq!(after[0].thumbnail.as_deref(), Some(edited.as_path()));
        assert_ne!(after[0].thumbnail_version, before[0].thumbnail_version);
        let shown = thumbnail_rgba(after[0].thumbnail.as_deref().unwrap()).unwrap();
        let pixel = shown.get_pixel(0, 0);
        assert!(
            pixel[2] > 200 && pixel[0] < 60,
            "the edit's blue, not the capture: {pixel:?}"
        );

        for path in [&png, &edited] {
            if let Some(cache) = thumbnail_cache_file(path) {
                std::fs::remove_file(cache).ok();
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The library panel drops and rebuilds its rows on every open; before
    /// the reconcile, that re-decoded all 20 thumbnails (a native PNG decode
    /// on the first pass, then a cache JPEG decode plus an atlas upload).
    #[test]
    #[ignore = "manual screenshot thumbnail reuse benchmark"]
    fn benchmark_screenshot_thumbnail_reuse() {
        let root = temp_dir("screenshot-bench");
        let dir = root.join("screenshots");
        std::fs::create_dir_all(&dir).unwrap();
        let source = root.join("source.png");
        image::RgbaImage::from_pixel(3024, 1964, image::Rgba([120, 90, 60, 255]))
            .save_with_format(&source, image::ImageFormat::Png)
            .unwrap();
        for i in 0..20 {
            let bundle = write_screenshot_bundle(&dir, &format!("shot-{i:02}"));
            std::fs::copy(&source, bundle.join("shot.png")).unwrap();
        }
        let items = list_screenshots_in(&dir);
        assert_eq!(items.len(), 20);
        let thumbnails: Vec<_> = items
            .iter()
            .filter_map(|item| item.thumbnail.as_deref())
            .collect();
        assert_eq!(thumbnails.len(), 20);
        for path in &thumbnails {
            if let Some(cache) = thumbnail_cache_file(path) {
                std::fs::remove_file(cache).ok();
            }
        }

        let cold_start = std::time::Instant::now();
        for path in &thumbnails {
            assert!(decode_thumbnail(path).is_some());
        }
        let cold = cold_start.elapsed();

        let warm_start = std::time::Instant::now();
        for path in &thumbnails {
            assert!(decode_thumbnail(path).is_some());
        }
        let warm = warm_start.elapsed();

        println!(
            "screenshots=20 first_open_cold={:.1}ms reopen_warm={:.1}ms",
            cold.as_secs_f64() * 1e3,
            warm.as_secs_f64() * 1e3,
        );

        for path in &thumbnails {
            if let Some(cache) = thumbnail_cache_file(path) {
                std::fs::remove_file(cache).ok();
            }
        }
        std::fs::remove_dir_all(root).ok();
    }

    fn backdate_file(path: &Path, seconds_ago: u64) {
        let target = SystemTime::now()
            .checked_sub(Duration::from_secs(seconds_ago))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(target)
            .unwrap();
    }

    #[test]
    fn parallel_recording_and_screenshot_scans_match_sequential_order_including_ties() {
        let root = temp_dir("parallel-parity");
        let recordings = root.join("recordings");
        let screenshots = root.join("screenshots");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&screenshots).unwrap();

        for i in 0..180 {
            let bundle = write_studio_bundle(&recordings, &format!("studio-{i:03}"), (i % 3) + 1);
            if i % 2 == 0 {
                let thumb = bundle_thumbnail_path(&bundle);
                std::fs::create_dir_all(thumb.parent().unwrap()).unwrap();
                std::fs::write(&thumb, format!("thumb-{i}")).unwrap();
            }
            backdate_file(&bundle.join("recording-meta.json"), 60);
        }
        for i in 0..30 {
            let bundle = write_bundle(
                &recordings,
                &format!("instant-{i:03}"),
                &format!(
                    r#"{{"pretty_name":"instant-{i:03}","sharing":null,"fps":30,"sample_rate":48000}}"#
                ),
            );
            backdate_file(&bundle.join("recording-meta.json"), 60);
        }
        write_bundle(&recordings, "corrupt-rec", "{ broken");
        std::fs::create_dir_all(recordings.join("empty-rec")).unwrap();
        std::fs::write(recordings.join("loose.mp4"), b"x").unwrap();

        let shared_png_bundle = write_bundle(
            &screenshots,
            "shot-tie-0",
            r#"{"pretty_name":"shot-tie-0","sharing":null,"fps":0}"#,
        );
        std::fs::write(shared_png_bundle.join("original.png"), b"tie-png").unwrap();
        backdate_file(&shared_png_bundle.join("recording-meta.json"), 60);

        for i in 1..60 {
            let bundle = write_bundle(
                &screenshots,
                &format!("shot-{i:03}"),
                &format!(r#"{{"pretty_name":"shot-{i:03}","sharing":null,"fps":0}}"#),
            );
            if i % 5 == 0 {
                std::fs::hard_link(
                    shared_png_bundle.join("original.png"),
                    bundle.join("original.png"),
                )
                .unwrap();
            } else {
                std::fs::write(bundle.join("original.png"), format!("png-{i}")).unwrap();
            }
            backdate_file(&bundle.join("recording-meta.json"), 60);
        }
        let corrupt_shot = write_bundle(&screenshots, "corrupt-shot", "{ not json");
        std::fs::write(corrupt_shot.join("original.png"), b"png").unwrap();

        let dirs = std::slice::from_ref(&recordings);
        let expected_recs = list_recordings_serial_uncached_in(dirs);
        let expected_shots = list_screenshots_serial_uncached_in(&screenshots);

        clear_recording_meta_cache_under(&root);
        let ((cold_recs, cold_shots), cold_parses) =
            count_recording_meta_parses_under(&root, || {
                (
                    list_recordings_for_library_scan_in(dirs),
                    list_screenshots_in(&screenshots),
                )
            });
        assert_eq!(cold_recs, expected_recs);
        assert_eq!(cold_shots, expected_shots);
        assert_eq!(cold_parses, 272);

        let ((warm_recs, warm_shots), warm_parses) =
            count_recording_meta_parses_under(&root, || {
                (
                    list_recordings_for_library_scan_in(dirs),
                    list_screenshots_in(&screenshots),
                )
            });
        assert_eq!(warm_recs, expected_recs);
        assert_eq!(warm_shots, expected_shots);
        assert_eq!(
            warm_parses, 2,
            "warm settled scan must serve all 270 valid bundles from cache and only re-attempt the 2 corrupt bundles"
        );

        let target_rec = recordings.join("studio-005.cap");
        std::fs::write(
            target_rec.join("recording-meta.json"),
            r#"{"pretty_name":"studio-renamed","sharing":null,"segments":[{"display":{"path":"content/segments/segment-0/display.mp4","fps":30}}]}"#,
        )
        .unwrap();
        assert_eq!(
            list_recordings_for_library_scan_in(dirs),
            list_recordings_serial_uncached_in(dirs)
        );
        assert!(
            list_recordings_in(dirs)
                .iter()
                .any(|item| item.pretty_name == "studio-renamed")
        );

        let target_shot = screenshots.join("shot-004.cap");
        std::fs::write(
            target_shot.join("recording-meta.json"),
            r#"{"pretty_name":"shot-renamed","sharing":null,"fps":0}"#,
        )
        .unwrap();
        assert_eq!(
            list_screenshots_in(&screenshots),
            list_screenshots_serial_uncached_in(&screenshots)
        );
        assert!(
            list_screenshots_in(&screenshots)
                .iter()
                .any(|item| item.pretty_name == "shot-renamed")
        );

        std::fs::remove_dir_all(&root).ok();
    }
}
