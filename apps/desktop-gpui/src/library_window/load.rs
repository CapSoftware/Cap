//! Building the item list from disk, off the main thread.

use std::{
    collections::{BTreeMap, HashMap},
    hash::{Hash as _, Hasher as _},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration as StdDuration, SystemTime},
};

use cap_meetings::apps::{self, AppInfo, AppKind};
use cap_meetings::library::{DocKind, DocMeta, Folder, Library, MeetingDetails};
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::Value;

use super::items::{EventFacts, Item, ItemFacts, ItemKey, ItemKind, sort_newest_first};
use super::visuals;

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub items: Vec<Item>,
    pub folders: Vec<Folder>,
    /// The notes library opened and its folder list was read, so `folders`
    /// is the whole truth. False means "unknown", never "none".
    pub folders_loaded: bool,
    pub visual_jobs: Vec<visuals::Job>,
    pub seed_visuals: std::collections::HashMap<ItemKey, visuals::Visual>,
    /// Part of the fingerprint: a picture rewritten in place changes nothing
    /// else in the scan.
    pub thumb_versions: Vec<(PathBuf, u128)>,
    /// Recordings whose upload is not done, with what to say about it.
    pub uploads: std::collections::BTreeMap<PathBuf, String>,
}

#[derive(Default)]
struct FingerprintHasher(u64);

impl FingerprintHasher {
    const SEED: u64 = 0x517c_c1b7_2722_0a95;

    #[inline]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(Self::SEED);
    }
}

impl std::hash::Hasher for FingerprintHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut z = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.mix(bytes.len() as u64);
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let mut word = [0u8; 8];
            word.copy_from_slice(chunk);
            self.mix(u64::from_le_bytes(word));
        }
        let rem = chunks.remainder();
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            self.mix(u64::from_le_bytes(tail));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.mix(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline]
    fn write_u128(&mut self, i: u128) {
        self.mix(i as u64);
        self.mix((i >> 64) as u64);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i8(&mut self, i: i8) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i16(&mut self, i: i16) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i128(&mut self, i: i128) {
        self.mix(i as u64);
        self.mix((i >> 64) as u64);
    }

    #[inline]
    fn write_isize(&mut self, i: isize) {
        self.mix(i as u64);
    }
}

/// Everything a scan found, as one number: two scans of a library that did
/// not change on disk give the same one. Worked out with the scan, off the
/// main thread.
pub fn fingerprint(scan: &Scan) -> u64 {
    let mut hasher = FingerprintHasher::default();
    scan.items.hash(&mut hasher);
    scan.folders.len().hash(&mut hasher);
    for folder in &scan.folders {
        hash_folder(folder, &mut hasher);
    }
    scan.folders_loaded.hash(&mut hasher);
    scan.visual_jobs.hash(&mut hasher);
    scan.thumb_versions.hash(&mut hasher);
    scan.uploads.hash(&mut hasher);
    hasher.finish()
}

fn hash_folder<H: std::hash::Hasher>(folder: &Folder, state: &mut H) {
    let Folder {
        id,
        name,
        parent_id,
        pinned,
        created_at,
        extra,
    } = folder;
    id.hash(state);
    name.hash(state);
    parent_id.hash(state);
    pinned.hash(state);
    created_at.hash(state);
    extra.len().hash(state);
    for (key, value) in extra {
        key.hash(state);
        hash_json_value(value, state);
    }
}

fn hash_json_value<H: std::hash::Hasher>(value: &Value, state: &mut H) {
    match value {
        Value::Null => 0u8.hash(state),
        Value::Bool(flag) => {
            1u8.hash(state);
            flag.hash(state);
        }
        Value::Number(number) => {
            2u8.hash(state);
            if let Some(unsigned) = number.as_u64() {
                0u8.hash(state);
                unsigned.hash(state);
            } else if let Some(signed) = number.as_i64() {
                1u8.hash(state);
                signed.hash(state);
            } else if let Some(float) = number.as_f64() {
                2u8.hash(state);
                float.to_bits().hash(state);
            }
        }
        Value::String(text) => {
            3u8.hash(state);
            text.hash(state);
        }
        Value::Array(items) => {
            4u8.hash(state);
            items.len().hash(state);
            for item in items {
                hash_json_value(item, state);
            }
        }
        Value::Object(map) => {
            5u8.hash(state);
            map.len().hash(state);
            for (key, entry) in map {
                key.hash(state);
                hash_json_value(entry, state);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NoteFileStamp {
    len: u64,
    modified: Option<SystemTime>,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

const NOTE_MTIME_SETTLE: StdDuration = StdDuration::from_secs(3);
const MAX_CACHED_NOTE_EXCERPTS: usize = 4096;
const PARALLEL_DOC_THRESHOLD: usize = 16;

impl NoteFileStamp {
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
            .and_then(|modified| modified.checked_add(NOTE_MTIME_SETTLE))
            .is_some_and(|settled| settled < read_at)
    }
}

struct CachedNoteExcerpt {
    stamp: NoteFileStamp,
    read_at: SystemTime,
    bytes: Option<Arc<[u8]>>,
    excerpt: Option<String>,
    last_used: AtomicU64,
}

static NOTE_EXCERPT_CACHE: LazyLock<RwLock<HashMap<PathBuf, CachedNoteExcerpt>>> =
    LazyLock::new(Default::default);
static NOTE_EXCERPT_CLOCK: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
pub(crate) fn clear_note_excerpt_cache_under(root: &Path) {
    NOTE_EXCERPT_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|path, _| !path.starts_with(root));
}

fn next_note_cache_tick() -> u64 {
    NOTE_EXCERPT_CLOCK.fetch_add(1, Ordering::Relaxed)
}

fn insert_note_excerpt_cache(path: PathBuf, entry: CachedNoteExcerpt) {
    let mut cache = NOTE_EXCERPT_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.insert(path, entry);
    if cache.len() > MAX_CACHED_NOTE_EXCERPTS {
        let mut ages: Vec<u64> = cache
            .values()
            .map(|item| item.last_used.load(Ordering::Relaxed))
            .collect();
        ages.sort_unstable();
        let cutoff = ages[ages.len() / 2];
        cache.retain(|_, item| item.last_used.load(Ordering::Relaxed) > cutoff);
    }
}

fn note_excerpt_cached(path: &Path, metadata: &std::fs::Metadata) -> Option<String> {
    let read_at = SystemTime::now();
    let stamp = NoteFileStamp::of(metadata);

    let cached_hit = {
        let cache = NOTE_EXCERPT_CACHE
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get(path).and_then(|entry| {
            if entry.stamp != stamp {
                return None;
            }
            if entry.stamp.settled_before(entry.read_at) {
                entry
                    .last_used
                    .store(next_note_cache_tick(), Ordering::Relaxed);
                return Some((None, entry.excerpt.clone()));
            }
            entry
                .bytes
                .as_ref()
                .map(|bytes| (Some(Arc::clone(bytes)), entry.excerpt.clone()))
        })
    };

    if let Some((unsettled_bytes, cached_excerpt)) = cached_hit {
        let Some(expected_bytes) = unsettled_bytes else {
            return cached_excerpt;
        };
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.as_slice() == expected_bytes.as_ref() {
                if stamp.settled_before(read_at) {
                    insert_note_excerpt_cache(
                        path.to_path_buf(),
                        CachedNoteExcerpt {
                            stamp,
                            read_at,
                            bytes: None,
                            excerpt: cached_excerpt.clone(),
                            last_used: AtomicU64::new(next_note_cache_tick()),
                        },
                    );
                }
                return cached_excerpt;
            }
            let excerpt = std::str::from_utf8(&bytes).ok().and_then(note_excerpt);
            let actual_stamp = std::fs::metadata(path)
                .ok()
                .map_or(stamp, |meta| NoteFileStamp::of(&meta));
            let retained = (!actual_stamp.settled_before(read_at)).then(|| Arc::from(bytes));
            insert_note_excerpt_cache(
                path.to_path_buf(),
                CachedNoteExcerpt {
                    stamp: actual_stamp,
                    read_at,
                    bytes: retained,
                    excerpt: excerpt.clone(),
                    last_used: AtomicU64::new(next_note_cache_tick()),
                },
            );
            return excerpt;
        }
    }

    let bytes = std::fs::read(path).ok()?;
    let excerpt = std::str::from_utf8(&bytes).ok().and_then(note_excerpt);
    let actual_stamp = std::fs::metadata(path)
        .ok()
        .map_or(stamp, |meta| NoteFileStamp::of(&meta));
    let retained = (!actual_stamp.settled_before(read_at)).then(|| Arc::from(bytes));
    insert_note_excerpt_cache(
        path.to_path_buf(),
        CachedNoteExcerpt {
            stamp: actual_stamp,
            read_at,
            bytes: retained,
            excerpt: excerpt.clone(),
            last_used: AtomicU64::new(next_note_cache_tick()),
        },
    );
    excerpt
}

fn millis_to_utc(ms: f64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms as i64)
        .single()
        .unwrap_or_else(Utc::now)
}

pub fn doc_item(library: Option<&Library>, meta: &DocMeta) -> Item {
    let kind = if meta.kind == DocKind::Meeting || meta.meeting.is_some() {
        ItemKind::Meeting
    } else {
        ItemKind::Note
    };
    let meeting = meta.meeting.as_ref();
    let notes_file = library
        .and_then(|l| l.doc_dir(&meta.id).ok())
        .map(|dir| dir.join(cap_meetings::library::NOTES_FILE));
    let notes_meta = notes_file
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok());
    let notes_len = notes_meta.as_ref().map_or(0, std::fs::Metadata::len);
    let has_notes = notes_len > 64;
    let preview = meta
        .extra
        .get(crate::meetings_ui::documents::PREVIEW_KEY)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    let excerpt = preview.or_else(|| {
        (kind == ItemKind::Note && has_notes && notes_len <= NOTE_EXCERPT_MAX_FILE)
            .then(|| note_excerpt_cached(notes_file.as_ref()?, notes_meta.as_ref()?))
            .flatten()
    });
    let title = meta.title.trim();
    Item::new(
        ItemKey::Doc(meta.id.clone()),
        kind,
        if title.is_empty() {
            crate::i18n::tr::documents::untitled().to_string()
        } else {
            title.to_string()
        },
        meta.sort_time(),
        ItemFacts {
            duration_ms: meeting.map(|m| m.duration_ms).filter(|d| *d > 0),
            recording_mode: None,
            people: crate::meetings_ui::documents::export::participants(meta),
            app: meeting.and_then(|m| m.app_name.clone()),
            has_transcript: meeting.is_some_and(|m| m.transcript_chars > 0),
            has_summary: meeting.is_some_and(|m| m.has_enhanced),
            has_notes,
            pinned: meta.pinned,
            trashed: meta.is_trashed(),
            damaged: meta.extra.contains_key(cap_meetings::library::DAMAGED_KEY),
            notes_folder: meta.folder_id.clone(),
            thumbnail: None,
            excerpt,
            meeting_app: meeting.and_then(meeting_app),
            event: meeting.and_then(|m| m.event.as_ref()).and_then(|e| {
                Some(EventFacts {
                    start: e.start?,
                    end: e.end,
                    calendar: e.calendar_name.clone().filter(|c| !c.trim().is_empty()),
                })
            }),
        },
    )
}

/// Bigger notes files are not read just for a card's first lines.
const NOTE_EXCERPT_MAX_FILE: u64 = 256 * 1024;
const NOTE_EXCERPT_CHARS: usize = 220;

/// The first lines of a note, as one line of text: headings and blocks
/// joined, cut on a word.
pub fn note_excerpt(json: &str) -> Option<String> {
    let doc = cap_notes::Document::from_json(json).ok()?;
    let mut text = String::new();
    for block in &doc.blocks {
        let line = block.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str(" \u{00b7} ");
        }
        text.push_str(&line);
        if text.chars().count() > NOTE_EXCERPT_CHARS {
            break;
        }
    }
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= NOTE_EXCERPT_CHARS {
        return Some(text);
    }
    let cut: String = text.chars().take(NOTE_EXCERPT_CHARS).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
    Some(format!("{}\u{2026}", cut.trim_end()))
}

/// The app the meeting ran in, for its icon. A call in a browser counts as
/// the browser only when nothing better is known: the event's link says
/// which service it was (a Meet link in Chrome is Google Meet).
pub fn meeting_app(meeting: &MeetingDetails) -> Option<&'static AppInfo> {
    let recorded = meeting
        .app_id
        .as_deref()
        .and_then(apps::app_by_id)
        .or_else(|| {
            let name = meeting.app_name.as_deref()?.trim();
            apps::all_apps()
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(name))
        });
    if recorded.is_some_and(|a| a.kind != AppKind::Browser) {
        return recorded;
    }
    meeting
        .event
        .as_ref()
        .and_then(|e| e.link.as_deref())
        .and_then(app_for_link)
}

/// The meeting service a join link points at.
pub fn app_for_link(link: &str) -> Option<&'static AppInfo> {
    let rest = link.trim().split_once("://").map_or(link, |(_, r)| r);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let on = |domain: &str| host == domain || host.ends_with(&format!(".{domain}"));
    let id = if on("meet.google.com") {
        apps::GOOGLE_MEET_APP_ID
    } else if on("zoom.us") || on("zoom.com") || on("zoomgov.com") {
        "zoom"
    } else if on("teams.microsoft.com") || on("teams.live.com") {
        "teams"
    } else if on("webex.com") {
        "webex"
    } else if on("whereby.com") {
        "whereby"
    } else if on("facetime.apple.com") {
        "facetime"
    } else {
        return None;
    };
    apps::app_by_id(id)
}

/// The folder list from exactly one read: the folders sorted by name and
/// `true`, or nothing and `false` when the read failed. A failure is
/// "unknown", so callers keep every membership.
pub fn read_folders_once<E>(read: impl FnOnce() -> Result<Vec<Folder>, E>) -> (Vec<Folder>, bool) {
    match read() {
        Ok(mut folders) => {
            folders.sort_by(|a, b| super::text::natural_cmp(&a.name, &b.name));
            (folders, true)
        }
        Err(_) => (Vec::new(), false),
    }
}

/// Everything on disk. Each source is read independently: one failing (a
/// missing notes library, an unreadable recordings folder) leaves the others.
pub fn scan(library: Option<Library>) -> Scan {
    let recording_dirs = crate::library::known_recordings_dirs();
    let screenshots_dir = crate::library::screenshots_dir();
    scan_in(
        &recording_dirs,
        &screenshots_dir,
        library.as_ref(),
        seed_from_env(),
    )
}

struct RecordingScanPart {
    items: Vec<Item>,
    visual_jobs: Vec<visuals::Job>,
    thumb_versions: Vec<(PathBuf, u128)>,
    uploads: BTreeMap<PathBuf, String>,
}

struct ScreenshotScanPart {
    items: Vec<Item>,
    thumb_versions: Vec<(PathBuf, u128)>,
}

struct DocScanPart {
    items: Vec<Item>,
    visual_jobs: Vec<visuals::Job>,
    folders: Vec<Folder>,
    folders_loaded: bool,
}

fn scan_recordings_part(recording_dirs: &[PathBuf]) -> RecordingScanPart {
    let mut items = Vec::new();
    let mut visual_jobs = Vec::new();
    let mut thumb_versions = Vec::new();
    let mut uploads = BTreeMap::new();
    for (rec, thumb_version) in crate::library::list_recordings_for_library_scan_in(recording_dirs)
    {
        if rec.mode == crate::library::RecordingMode::Instant
            && let Some(loss) = rec
                .status
                .error()
                .and_then(crate::instant_integrity::Loss::from_message)
        {
            uploads.insert(rec.path.clone(), loss.local_warning());
        } else if let Some(upload) = &rec.upload
            && upload.label() != crate::i18n::tr::upload::status::uploaded()
        {
            let note = upload.last_error.as_deref().map_or_else(
                || upload.label().to_string(),
                crate::i18n::messages::localize,
            );
            uploads.insert(rec.path.clone(), note);
        }
        let at = millis_to_utc(rec.sort_time_millis);
        if let Some(path) = &rec.thumbnail
            && let Some(version) = thumb_version
        {
            thumb_versions.push((path.clone(), version));
        }
        visual_jobs.push(visuals::recording_job(
            ItemKey::Path(rec.path.clone()),
            rec.path.clone(),
            rec.thumbnail.is_some() || rec.audio_only,
        ));
        items.push(Item::new(
            ItemKey::Path(rec.path.clone()),
            ItemKind::Recording,
            rec.pretty_name,
            at,
            ItemFacts {
                thumbnail: rec.thumbnail,
                recording_mode: Some(rec.mode),
                ..Default::default()
            },
        ));
    }
    RecordingScanPart {
        items,
        visual_jobs,
        thumb_versions,
        uploads,
    }
}

fn scan_screenshots_part(screenshots_dir: &Path) -> ScreenshotScanPart {
    let mut items = Vec::new();
    let mut thumb_versions = Vec::new();
    for shot in crate::library::list_screenshots_in(screenshots_dir) {
        if let Some(version) = shot.thumbnail_version {
            let picture = shot.thumbnail.as_ref().unwrap_or(&shot.path);
            thumb_versions.push((picture.clone(), version));
        }

        items.push(Item::new(
            ItemKey::Path(shot.bundle.clone()),
            ItemKind::Screenshot,
            shot.pretty_name,
            millis_to_utc(shot.sort_time_millis),
            ItemFacts {
                thumbnail: shot
                    .thumbnail
                    .or_else(|| crate::screenshot_canvas::output::display_image(&shot.bundle)),
                ..Default::default()
            },
        ));
    }
    ScreenshotScanPart {
        items,
        thumb_versions,
    }
}

fn build_doc_chunk(library: &Library, metas: &[&DocMeta]) -> (Vec<Item>, Vec<visuals::Job>) {
    let mut items = Vec::with_capacity(metas.len());
    let mut visual_jobs = Vec::new();
    for meta in metas {
        let item = doc_item(Some(library), meta);
        if let Some(meeting) = meta.meeting.as_ref()
            && let Ok(dir) = library.doc_dir(&meta.id)
            && let Some(job) = visuals::meeting_job(
                item.key.clone(),
                dir,
                meeting,
                item.excerpt.is_none() && meeting.transcript_chars > 0,
            )
        {
            visual_jobs.push(job);
        }
        items.push(item);
    }
    (items, visual_jobs)
}

fn scan_docs_part(library: Option<&Library>) -> DocScanPart {
    let Some(library) = library else {
        return DocScanPart {
            items: Vec::new(),
            visual_jobs: Vec::new(),
            folders: Vec::new(),
            folders_loaded: false,
        };
    };
    let snapshot = crate::meetings_ui::documents::store::load_snapshot(library);
    let all_metas: Vec<&DocMeta> = snapshot
        .docs
        .iter()
        .chain(snapshot.trashed.iter())
        .collect();
    let (items, visual_jobs) = if all_metas.len() < PARALLEL_DOC_THRESHOLD {
        build_doc_chunk(library, &all_metas)
    } else {
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(1, 8)
            .min(all_metas.len());
        let chunk_size = all_metas.len().div_ceil(threads);
        let chunks: Vec<&[&DocMeta]> = all_metas.chunks(chunk_size).collect();
        std::thread::scope(|scope| {
            let (&first, rest) = chunks.split_first().expect("non-empty chunks");
            let mut handles = Vec::with_capacity(rest.len());
            for (idx, &chunk) in rest.iter().enumerate() {
                let handle = std::thread::Builder::new()
                    .name("library-doc-scan".into())
                    .spawn_scoped(scope, move || build_doc_chunk(library, chunk))
                    .ok();
                handles.push((idx + 1, handle));
            }
            let (mut items, mut visual_jobs) = build_doc_chunk(library, first);
            for (chunk_idx, handle) in handles {
                let (part_items, part_jobs) = match handle {
                    Some(handle) => handle
                        .join()
                        .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
                    None => build_doc_chunk(library, chunks[chunk_idx]),
                };
                items.extend(part_items);
                visual_jobs.extend(part_jobs);
            }
            (items, visual_jobs)
        })
    };
    let (folders, folders_loaded) = read_folders_once(|| library.folders());
    DocScanPart {
        items,
        visual_jobs,
        folders,
        folders_loaded,
    }
}

pub(crate) fn scan_in(
    recording_dirs: &[PathBuf],
    screenshots_dir: &Path,
    library: Option<&Library>,
    seed: Option<Scan>,
) -> Scan {
    let (recordings, screenshots, docs) = std::thread::scope(|scope| {
        let screenshots_handle = std::thread::Builder::new()
            .name("library-scan-screenshots".into())
            .spawn_scoped(scope, || scan_screenshots_part(screenshots_dir))
            .ok();
        let docs_handle = std::thread::Builder::new()
            .name("library-scan-docs".into())
            .spawn_scoped(scope, || scan_docs_part(library))
            .ok();
        let recordings = scan_recordings_part(recording_dirs);
        let screenshots = match screenshots_handle {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
            None => scan_screenshots_part(screenshots_dir),
        };
        let docs = match docs_handle {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
            None => scan_docs_part(library),
        };
        (recordings, screenshots, docs)
    });

    let mut items = recordings.items;
    let mut visual_jobs = recordings.visual_jobs;
    let mut thumb_versions = recordings.thumb_versions;
    let uploads = recordings.uploads;
    items.extend(screenshots.items);
    thumb_versions.extend(screenshots.thumb_versions);
    items.extend(docs.items);
    visual_jobs.extend(docs.visual_jobs);
    let mut folders = docs.folders;
    let folders_loaded = docs.folders_loaded;

    let mut seed_visuals = Default::default();
    if let Some(seed) = seed {
        items.extend(seed.items);
        seed_visuals = seed.seed_visuals;
        if folders.is_empty() {
            folders = seed.folders;
        }
    }
    sort_newest_first(&mut items);
    Scan {
        items,
        folders,
        folders_loaded,
        visual_jobs,
        seed_visuals,
        thumb_versions,
        uploads,
    }
}

/// `CAP_GPUI_LIBRARY_SEED=<count>`: a made-up library for screenshots and
/// benchmarks, mixed into the real one. `CAP_GPUI_LIBRARY_SEED_IMAGES=<dir>`
/// gives recordings and screenshots real pictures.
pub fn seed_from_env() -> Option<Scan> {
    let count: usize = std::env::var("CAP_GPUI_LIBRARY_SEED").ok()?.parse().ok()?;
    let images: Vec<PathBuf> = std::env::var_os("CAP_GPUI_LIBRARY_SEED_IMAGES")
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .map(|entries| {
            let mut v: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| matches!(e, "png" | "jpg" | "jpeg"))
                })
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();
    Some(seed(count, &images, Utc::now()))
}

const MEETINGS: [&str; 12] = [
    "Weekly product sync",
    "Design review: onboarding",
    "1:1 with Ana",
    "Roadmap planning",
    "Customer call: export questions",
    "Standup",
    "Hiring loop debrief",
    "Pricing workshop",
    "Launch checklist",
    "Sprint retro",
    "Standup",
    "Partner intro",
];
const RECORDINGS: [&str; 8] = [
    "Export flow walkthrough",
    "Bug repro: timeline stalls",
    "New editor tour",
    "Onboarding demo for sales",
    "Release notes video",
    "Feedback on the pricing page",
    "Captions in three languages",
    "Quick update for the team",
];
const SHOTS: [&str; 6] = [
    "Pricing page",
    "Settings, dark",
    "Figma handoff",
    "Crash dialog",
    "Dashboard numbers",
    "Calendar invite",
];
const NOTES: [(&str, &str); 5] = [
    (
        "Ideas for the library",
        "Smart folders by speaker, a calmer home, search that never shrinks.",
    ),
    (
        "Launch post draft",
        "Short, confident, one screenshot. Say what changed from today.",
    ),
    (
        "Interview questions",
        "Walk me through a bug you were proud to fix.",
    ),
    (
        "Reading list",
        "Liquid Glass guidelines, source lists, smart albums.",
    ),
    ("Groceries", "Oat milk, coffee, lemons."),
];
const PEOPLE: [&str; 7] = [
    "Ana Pérez",
    "Bo Chen",
    "Sam Okafor",
    "Priya Shah",
    "Leo Martin",
    "Mia Novak",
    "Kenji Sato",
];
/// The meeting apps the seed has always used (by detector id), so searches
/// and benchmarks match exactly what they did.
const APPS: [&str; 4] = ["zoom", "google-meet", "teams", "slack"];
/// With gaps on: every app the library draws differently. `None` is a
/// meeting with no app (in person, or the app was not known).
const SHOWCASE_APPS: [Option<&str>; 10] = [
    Some("zoom"),
    Some("google-meet"),
    Some("teams"),
    Some("slack"),
    Some("whatsapp"),
    Some("facetime"),
    Some("discord"),
    Some("webex"),
    Some("chrome"),
    None,
];
const CALENDARS: [&str; 3] = ["Work", "Team", "Personal"];

pub fn seed(count: usize, images: &[PathBuf], now: DateTime<Utc>) -> Scan {
    let gaps = std::env::var_os("CAP_GPUI_LIBRARY_SEED_GAPS").is_some();
    let folders = vec![
        seed_folder("f-seed-clients", "Clients"),
        seed_folder("f-seed-product", "Product"),
        seed_folder("f-seed-personal", "Personal"),
    ];
    let mut items = Vec::with_capacity(count);
    let mut seed_visuals = std::collections::HashMap::new();
    let mut image = 0usize;
    let mut next_image = |images: &[PathBuf]| {
        (!images.is_empty()).then(|| {
            image += 1;
            images[(image - 1) % images.len()].clone()
        })
    };
    for i in 0..count {
        // Dense today, thinning out over the weeks before.
        let minutes_ago = (i as i64) * (i as i64 + 6) * 7 + 25;
        let at = now - Duration::minutes(minutes_ago);
        let item = match i % 7 {
            0 | 3 | 5 => {
                let title = MEETINGS[(i / 7 * 3 + i % 7) % MEETINGS.len()];
                let app = if gaps {
                    SHOWCASE_APPS[(i / 7 * 3 + i % 7) % SHOWCASE_APPS.len()]
                } else {
                    Some(APPS[i % APPS.len()])
                }
                .and_then(apps::app_by_id);
                let n = 2 + i % 3;
                let people = (0..n)
                    .map(|k| PEOPLE[(i + k * 3) % PEOPLE.len()].to_string())
                    .collect();
                Item::new(
                    ItemKey::Doc(format!("seed-m-{i}")),
                    ItemKind::Meeting,
                    title,
                    at,
                    ItemFacts {
                        duration_ms: Some(((12 + (i * 13) % 50) as u64) * 60_000),
                        people,
                        app: app.map(|a| a.name.to_string()),
                        meeting_app: app.filter(|a| a.kind != AppKind::Browser),
                        // Every other meeting came from the calendar.
                        event: (i % 2 == 0).then(|| {
                            let start = at - Duration::minutes(2);
                            EventFacts {
                                start,
                                end: Some(start + Duration::minutes(30 + 15 * (i as i64 % 3))),
                                calendar: Some(CALENDARS[i % CALENDARS.len()].to_string()),
                            }
                        }),
                        has_transcript: true,
                        has_summary: i % 4 != 1,
                        has_notes: i % 3 == 0,
                        pinned: i == 5,
                        notes_folder: (i % 4 == 0).then(|| folders[i % 2].id.clone()),
                        excerpt: Some(
                            [
                                "Agreed to ship the calmer home first, smart folders next.",
                                "Ana owns the export follow-up. Revisit pricing on Friday.",
                                "Three blockers, two solved in the call.",
                            ][i % 3]
                                .to_string(),
                        ),
                        ..Default::default()
                    },
                )
            }
            1 | 4 => Item::new(
                ItemKey::Path(PathBuf::from(format!("/seed/recordings/{i}.cap"))),
                ItemKind::Recording,
                RECORDINGS[(i / 7 * 2 + usize::from(i % 7 == 4)) % RECORDINGS.len()],
                at,
                ItemFacts {
                    duration_ms: Some(((1 + (i * 7) % 9) as u64) * 60_000 + 23_000),
                    // With gaps on, some pictures are missing on disk, as
                    // after a crash. Off (benchmarks, before/after shots),
                    // the seed is exactly what it always was, and the
                    // pictures stay in the same order either way.
                    thumbnail: next_image(images)
                        .filter(|_| !(gaps && i % 4 == 1))
                        .map(|image| {
                            if gaps && i % 5 == 4 {
                                PathBuf::from(format!("/seed/missing/{i}.png"))
                            } else {
                                image
                            }
                        }),
                    pinned: i == 1,
                    ..Default::default()
                },
            ),
            2 => Item::new(
                ItemKey::Path(PathBuf::from(format!("/seed/screenshots/{i}.cap"))),
                ItemKind::Screenshot,
                SHOTS[(i / 7) % SHOTS.len()],
                at,
                ItemFacts {
                    thumbnail: next_image(images),
                    ..Default::default()
                },
            ),
            _ => {
                let (title, excerpt) = NOTES[(i / 7) % NOTES.len()];
                Item::new(
                    ItemKey::Doc(format!("seed-n-{i}")),
                    ItemKind::Note,
                    title,
                    at,
                    ItemFacts {
                        // With gaps on, some notes have nothing written yet.
                        has_notes: !(gaps && i % 4 == 2),
                        excerpt: (!(gaps && i % 4 == 2)).then(|| excerpt.to_string()),
                        notes_folder: (i % 3 == 0).then(|| folders[2].id.clone()),
                        ..Default::default()
                    },
                )
            }
        };
        // Every seeded meeting has its sound; with gaps on, every fourth
        // recording is sound only, the way a voice memo is.
        let wave = match item.kind {
            ItemKind::Meeting => Some(visuals::seed_wave(i)),
            ItemKind::Recording if gaps && i % 4 == 1 => Some(visuals::seed_wave(i)),
            _ => None,
        };
        if let Some(wave) = wave {
            seed_visuals.insert(
                item.key.clone(),
                visuals::Visual {
                    wave: Some(wave),
                    ..Default::default()
                },
            );
        }
        items.push(item);
    }
    Scan {
        items,
        folders,
        folders_loaded: false,
        visual_jobs: Vec::new(),
        seed_visuals,
        thumb_versions: Vec::new(),
        uploads: Default::default(),
    }
}

fn seed_folder(id: &str, name: &str) -> Folder {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "name": name,
        "createdAt": "2026-11-01T00:00:00Z",
    }))
    .expect("seed folder")
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn a_failed_folder_read_is_unknown_even_if_a_second_read_would_succeed() {
        let reads = Cell::new(0);
        // Fails the first time, would succeed after: only the first counts.
        let flaky = || {
            reads.set(reads.get() + 1);
            if reads.get() == 1 {
                Err("busy")
            } else {
                Ok(vec![seed_folder("f-1", "Work")])
            }
        };
        let (folders, loaded) = read_folders_once(flaky);
        assert_eq!(reads.get(), 1);
        assert!(folders.is_empty());
        assert!(!loaded);

        // And unknown folders keep every membership.
        let mut file = super::super::store::LibraryFile::default();
        file.members
            .insert("f-1".into(), ["path:/kept.cap".to_string()].into());
        let ids: Option<std::collections::BTreeSet<String>> =
            loaded.then(|| folders.iter().map(|f| f.id.clone()).collect());
        assert!(!super::super::store::prune_members(
            &mut file,
            ids.as_ref(),
            |_| false
        ));
        assert_eq!(file.members["f-1"].len(), 1);
    }

    #[test]
    fn a_good_folder_read_is_sorted_by_name() {
        let (folders, loaded) = read_folders_once(|| {
            Ok::<_, ()>(vec![seed_folder("b", "beta"), seed_folder("a", "Alpha")])
        });
        assert!(loaded);
        assert_eq!(
            folders.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["Alpha", "beta"]
        );
    }

    #[test]
    fn a_meeting_rebuilt_from_its_folder_is_a_damaged_item() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(dir.path()).unwrap();
        let meta = library
            .create(
                DocKind::Meeting,
                Utc.with_ymd_and_hms(2026, 11, 20, 9, 0, 0).unwrap(),
                1,
            )
            .unwrap();
        assert!(!doc_item(Some(&library), &meta).damaged);
        std::fs::write(library.transcript_path(&meta.id).unwrap(), "{}\n").unwrap();
        let doc_json = library.doc_dir(&meta.id).unwrap().join("doc.json");
        std::fs::write(&doc_json, "{\"id\": \"cut").unwrap();
        let recovered = library.load_or_recover(&meta.id).unwrap();
        let item = doc_item(Some(&library), &recovered);
        assert!(item.damaged);
        assert_eq!(item.kind, ItemKind::Meeting);
        assert!(item.has_transcript);
    }

    #[test]
    fn a_rescan_of_an_unchanged_library_has_the_same_fingerprint() {
        let at = Utc.timestamp_opt(1_700_000_000, 0).unwrap();
        let scan = |title: &str, bundle: &str| Scan {
            items: vec![Item::new(
                ItemKey::Path(bundle.into()),
                ItemKind::Recording,
                title,
                at,
                ItemFacts::default(),
            )],
            visual_jobs: vec![visuals::recording_job(
                ItemKey::Path(bundle.into()),
                bundle.into(),
                false,
            )],
            folders_loaded: true,
            ..Scan::default()
        };
        let shown = fingerprint(&scan("Demo", "/r/a.cap"));
        assert_eq!(fingerprint(&scan("Demo", "/r/a.cap")), shown);
        assert_ne!(fingerprint(&scan("Demo 2", "/r/a.cap")), shown, "renamed");
        let mut moved = scan("Demo", "/r/a.cap");
        moved.visual_jobs[0] =
            visuals::recording_job(ItemKey::Path("/r/a.cap".into()), "/r/b.cap".into(), false);
        assert_ne!(fingerprint(&moved), shown, "a visual job changed");
        let mut unknown = scan("Demo", "/r/a.cap");
        unknown.folders_loaded = false;
        assert_ne!(fingerprint(&unknown), shown, "folders no longer known");
        let mut edited = scan("Demo", "/r/a.cap");
        edited.thumb_versions = vec![("/r/a.cap/screenshots/display.jpg".into(), 2)];
        assert_ne!(
            fingerprint(&edited),
            shown,
            "a picture was rewritten in place"
        );
    }

    fn fingerprint_debug(scan: &Scan) -> u64 {
        struct Hasher(std::collections::hash_map::DefaultHasher);
        impl std::fmt::Write for Hasher {
            fn write_str(&mut self, s: &str) -> std::fmt::Result {
                self.0.write(s.as_bytes());
                Ok(())
            }
        }
        let mut hasher = Hasher(Default::default());
        let _ = std::fmt::Write::write_fmt(
            &mut hasher,
            format_args!(
                "{:?}{:?}{}{:?}",
                scan.items, scan.folders, scan.folders_loaded, scan.visual_jobs
            ),
        );
        scan.thumb_versions.hash(&mut hasher.0);
        scan.uploads.hash(&mut hasher.0);
        hasher.0.finish()
    }

    #[test]
    fn fingerprint_changes_for_every_field_and_is_stable_for_identical_scans() {
        let at = Utc.timestamp_opt(1_700_000_000, 123_000_000).unwrap();
        let later = Utc.timestamp_opt(1_700_003_600, 0).unwrap();
        let make_meeting_job =
            |dir: &str, audio: &str, offset: u64, duration_ms: u64, want_text: bool| {
                let meeting: MeetingDetails = serde_json::from_value(serde_json::json!({
                    "durationMs": duration_ms,
                    "audioParts": [{ "file": audio, "offsetMs": offset }],
                }))
                .unwrap();
                visuals::meeting_job(
                    ItemKey::Doc("doc-1".into()),
                    PathBuf::from(dir),
                    &meeting,
                    want_text,
                )
                .unwrap()
            };

        let make_base = || {
            let mut folder = seed_folder("f-1", "Clients");
            folder.parent_id = Some("f-parent".into());
            folder.pinned = true;
            folder.extra.insert("nullKey".into(), Value::Null);
            folder.extra.insert("boolKey".into(), Value::Bool(true));
            folder
                .extra
                .insert("u64Key".into(), serde_json::json!(42u64));
            folder
                .extra
                .insert("i64Key".into(), serde_json::json!(-7i64));
            folder
                .extra
                .insert("f64Key".into(), serde_json::json!(1.25f64));
            folder
                .extra
                .insert("strKey".into(), Value::String("abc".into()));
            folder
                .extra
                .insert("arrKey".into(), serde_json::json!([1, "two", false]));
            folder
                .extra
                .insert("objKey".into(), serde_json::json!({"nested": 3.5}));

            let item = Item::new(
                ItemKey::Doc("doc-1".into()),
                ItemKind::Meeting,
                "Weekly Sync",
                at,
                ItemFacts {
                    duration_ms: Some(1_800_000),
                    recording_mode: Some(crate::library::RecordingMode::Studio),
                    people: vec!["Ana".into()],
                    app: Some("Zoom".into()),
                    has_transcript: true,
                    has_summary: true,
                    has_notes: true,
                    pinned: true,
                    trashed: false,
                    damaged: false,
                    notes_folder: Some("f-1".into()),
                    thumbnail: Some(PathBuf::from("/thumbs/a.jpg")),
                    excerpt: Some("Summary line".into()),
                    meeting_app: apps::app_by_id("zoom"),
                    event: Some(EventFacts {
                        start: at,
                        end: Some(later),
                        calendar: Some("Work".into()),
                    }),
                },
            );

            let mut uploads = BTreeMap::new();
            uploads.insert(PathBuf::from("/r/a.cap"), "Uploading".into());

            Scan {
                items: vec![item],
                folders: vec![folder],
                folders_loaded: true,
                visual_jobs: vec![
                    visuals::recording_job(
                        ItemKey::Path("/r/a.cap".into()),
                        "/r/a.cap".into(),
                        false,
                    ),
                    make_meeting_job("/docs/doc-1", "mic.wav", 0, 120_000, true),
                ],
                seed_visuals: HashMap::new(),
                thumb_versions: vec![(PathBuf::from("/thumbs/a.jpg"), 100)],
                uploads,
            }
        };

        let base = make_base();
        let base_print = fingerprint(&base);
        assert_eq!(fingerprint(&make_base()), base_print);

        type ScanMutation<'a> = (&'static str, Box<dyn FnOnce(&mut Scan) + 'a>);
        let mutations: Vec<ScanMutation<'_>> = vec![
            (
                "item.key",
                Box::new(|s| s.items[0].key = ItemKey::Doc("doc-2".into())),
            ),
            ("item.kind", Box::new(|s| s.items[0].kind = ItemKind::Note)),
            (
                "item.title",
                Box::new(|s| s.items[0].title = "Renamed".into()),
            ),
            ("item.at", Box::new(|s| s.items[0].at = later)),
            (
                "item.duration_ms",
                Box::new(|s| s.items[0].duration_ms = Some(900_000)),
            ),
            (
                "item.recording_mode",
                Box::new(|s| {
                    s.items[0].recording_mode = Some(crate::library::RecordingMode::Instant)
                }),
            ),
            (
                "item.people",
                Box::new(|s| s.items[0].people.push("Bo".into())),
            ),
            (
                "item.app",
                Box::new(|s| s.items[0].app = Some("Meet".into())),
            ),
            (
                "item.has_transcript",
                Box::new(|s| s.items[0].has_transcript = false),
            ),
            (
                "item.has_summary",
                Box::new(|s| s.items[0].has_summary = false),
            ),
            ("item.has_notes", Box::new(|s| s.items[0].has_notes = false)),
            ("item.pinned", Box::new(|s| s.items[0].pinned = false)),
            ("item.trashed", Box::new(|s| s.items[0].trashed = true)),
            ("item.damaged", Box::new(|s| s.items[0].damaged = true)),
            (
                "item.notes_folder",
                Box::new(|s| s.items[0].notes_folder = Some("f-2".into())),
            ),
            (
                "item.thumbnail",
                Box::new(|s| s.items[0].thumbnail = Some(PathBuf::from("/thumbs/b.jpg"))),
            ),
            (
                "item.excerpt",
                Box::new(|s| s.items[0].excerpt = Some("Other".into())),
            ),
            (
                "item.meeting_app",
                Box::new(|s| s.items[0].meeting_app = apps::app_by_id("teams")),
            ),
            (
                "item.event.start",
                Box::new(|s| s.items[0].event.as_mut().unwrap().start = later),
            ),
            (
                "item.event.end",
                Box::new(|s| s.items[0].event.as_mut().unwrap().end = None),
            ),
            (
                "item.event.calendar",
                Box::new(|s| s.items[0].event.as_mut().unwrap().calendar = Some("Personal".into())),
            ),
            (
                "item.folded",
                Box::new(|s| s.items[0].add_people(&["Heard Speaker".into()])),
            ),
            ("folder.id", Box::new(|s| s.folders[0].id = "f-2".into())),
            (
                "folder.name",
                Box::new(|s| s.folders[0].name = "Team".into()),
            ),
            (
                "folder.parent_id",
                Box::new(|s| s.folders[0].parent_id = None),
            ),
            ("folder.pinned", Box::new(|s| s.folders[0].pinned = false)),
            (
                "folder.created_at",
                Box::new(|s| s.folders[0].created_at = later),
            ),
            (
                "folder.extra.bool",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("boolKey".into(), Value::Bool(false));
                }),
            ),
            (
                "folder.extra.u64",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("u64Key".into(), serde_json::json!(43u64));
                }),
            ),
            (
                "folder.extra.i64",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("i64Key".into(), serde_json::json!(-8i64));
                }),
            ),
            (
                "folder.extra.f64",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("f64Key".into(), serde_json::json!(1.5f64));
                }),
            ),
            (
                "folder.extra.str",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("strKey".into(), Value::String("def".into()));
                }),
            ),
            (
                "folder.extra.arr",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("arrKey".into(), serde_json::json!([1, "two", true]));
                }),
            ),
            (
                "folder.extra.obj",
                Box::new(|s| {
                    s.folders[0]
                        .extra
                        .insert("objKey".into(), serde_json::json!({"nested": 4.5}));
                }),
            ),
            ("folders_loaded", Box::new(|s| s.folders_loaded = false)),
            (
                "visual_job.recording.has_picture",
                Box::new(|s| {
                    s.visual_jobs[0] = visuals::recording_job(
                        ItemKey::Path("/r/a.cap".into()),
                        "/r/a.cap".into(),
                        true,
                    );
                }),
            ),
            (
                "visual_job.meeting.audio",
                Box::new(move |s| {
                    s.visual_jobs[1] = make_meeting_job("/docs/doc-1", "sys.wav", 0, 120_000, true);
                }),
            ),
            (
                "visual_job.meeting.offset",
                Box::new(move |s| {
                    s.visual_jobs[1] =
                        make_meeting_job("/docs/doc-1", "mic.wav", 500, 120_000, true);
                }),
            ),
            (
                "visual_job.meeting.duration",
                Box::new(move |s| {
                    s.visual_jobs[1] = make_meeting_job("/docs/doc-1", "mic.wav", 0, 240_000, true);
                }),
            ),
            (
                "visual_job.meeting.want_text",
                Box::new(move |s| {
                    s.visual_jobs[1] =
                        make_meeting_job("/docs/doc-1", "mic.wav", 0, 120_000, false);
                }),
            ),
            ("thumb_versions", Box::new(|s| s.thumb_versions[0].1 = 101)),
            (
                "uploads",
                Box::new(|s| {
                    s.uploads.insert(PathBuf::from("/r/a.cap"), "Failed".into());
                }),
            ),
        ];

        for (label, mutate) in mutations {
            let mut mutated = make_base();
            mutate(&mut mutated);
            assert_ne!(
                fingerprint(&mutated),
                base_print,
                "mutating {label} must change fingerprint"
            );
        }
    }

    fn backdate_path(path: &Path, seconds_ago: u64) {
        let target = SystemTime::now()
            .checked_sub(StdDuration::from_secs(seconds_ago))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(target)
            .unwrap();
    }

    fn build_synthetic_library(
        root: &Path,
        recording_count: usize,
        screenshot_count: usize,
        note_count: usize,
    ) -> (PathBuf, PathBuf, Library) {
        let recordings = root.join("recordings");
        let screenshots = root.join("screenshots");
        let docs_dir = root.join("documents");
        std::fs::create_dir_all(&recordings).unwrap();
        std::fs::create_dir_all(&screenshots).unwrap();
        std::fs::create_dir_all(&docs_dir).unwrap();

        for i in 0..recording_count {
            let bundle = recordings.join(format!("rec-{i:04}.cap"));
            std::fs::create_dir_all(&bundle).unwrap();
            if i % 4 == 0 {
                std::fs::write(
                    bundle.join("recording-meta.json"),
                    format!(
                        r#"{{"pretty_name":"Instant {i:04}","sharing":null,"fps":30,"sample_rate":48000}}"#
                    ),
                )
                .unwrap();
            } else {
                let segments: Vec<String> = (0..(i % 3) + 1)
                    .map(|seg| {
                        format!(
                            r#"{{"display":{{"path":"content/segments/segment-{seg}/display.mp4","fps":30}}}}"#
                        )
                    })
                    .collect();
                std::fs::write(
                    bundle.join("recording-meta.json"),
                    format!(
                        r#"{{"pretty_name":"Studio {i:04}","sharing":null,"segments":[{}]}}"#,
                        segments.join(",")
                    ),
                )
                .unwrap();
            }
            backdate_path(&bundle.join("recording-meta.json"), 60);
            if i % 2 == 0 {
                let thumbs = bundle.join("screenshots");
                std::fs::create_dir_all(&thumbs).unwrap();
                let thumb = thumbs.join("display.jpg");
                std::fs::write(&thumb, format!("jpeg-bytes-{i}")).unwrap();
                backdate_path(&thumb, 60);
            }
        }

        for i in 0..screenshot_count {
            let bundle = screenshots.join(format!("shot-{i:04}.cap"));
            std::fs::create_dir_all(&bundle).unwrap();
            let meta = bundle.join("recording-meta.json");
            std::fs::write(
                &meta,
                format!(r#"{{"pretty_name":"Shot {i:04}","sharing":null,"fps":0}}"#),
            )
            .unwrap();
            backdate_path(&meta, 60);
            let png = bundle.join("original.png");
            std::fs::write(&png, format!("png-bytes-{i}")).unwrap();
            backdate_path(&png, 60);
        }

        let library = Library::open(&docs_dir).unwrap();
        let base_time = Utc.with_ymd_and_hms(2026, 6, 1, 10, 0, 0).unwrap();
        for i in 0..note_count {
            let mut meta = library
                .create(
                    DocKind::Note,
                    base_time + Duration::minutes(i as i64),
                    i as u64 + 1,
                )
                .unwrap();
            meta.title = format!("Note {i:04}");
            library.save(&meta).unwrap();
            let notes_path = library
                .doc_dir(&meta.id)
                .unwrap()
                .join(cap_meetings::library::NOTES_FILE);
            let body = cap_notes::Document::from_markdown(&format!(
                "# Note {i:04}\n\nThis note contains enough text to exceed sixty four bytes so the library excerpt runs for item {i}."
            ))
            .to_json();
            std::fs::write(&notes_path, body).unwrap();
            backdate_path(&notes_path, 60);
        }

        (recordings, screenshots, library)
    }

    fn scan_serial_uncached(
        recording_dirs: &[PathBuf],
        screenshots_dir: &Path,
        library: Option<&Library>,
    ) -> Scan {
        let mut items = Vec::new();
        let mut visual_jobs = Vec::new();
        let mut thumb_versions = Vec::new();
        let mut uploads = BTreeMap::new();
        for (rec, thumb_version) in
            crate::library::list_recordings_serial_uncached_in(recording_dirs)
        {
            if rec.mode == crate::library::RecordingMode::Instant
                && let Some(loss) = rec
                    .status
                    .error()
                    .and_then(crate::instant_integrity::Loss::from_message)
            {
                uploads.insert(rec.path.clone(), loss.local_warning());
            } else if let Some(upload) = &rec.upload
                && upload.label() != crate::i18n::tr::upload::status::uploaded()
            {
                let note = upload.last_error.as_deref().map_or_else(
                    || upload.label().to_string(),
                    crate::i18n::messages::localize,
                );
                uploads.insert(rec.path.clone(), note);
            }
            let at = millis_to_utc(rec.sort_time_millis);
            if let Some(path) = &rec.thumbnail
                && let Some(version) = thumb_version
            {
                thumb_versions.push((path.clone(), version));
            }
            visual_jobs.push(visuals::recording_job(
                ItemKey::Path(rec.path.clone()),
                rec.path.clone(),
                rec.thumbnail.is_some() || rec.audio_only,
            ));
            items.push(Item::new(
                ItemKey::Path(rec.path.clone()),
                ItemKind::Recording,
                rec.pretty_name,
                at,
                ItemFacts {
                    thumbnail: rec.thumbnail,
                    recording_mode: Some(rec.mode),
                    ..Default::default()
                },
            ));
        }
        for shot in crate::library::list_screenshots_serial_uncached_in(screenshots_dir) {
            if let Some(version) = shot.thumbnail_version {
                let picture = shot.thumbnail.as_ref().unwrap_or(&shot.path);
                thumb_versions.push((picture.clone(), version));
            }
            items.push(Item::new(
                ItemKey::Path(shot.bundle.clone()),
                ItemKind::Screenshot,
                shot.pretty_name,
                millis_to_utc(shot.sort_time_millis),
                ItemFacts {
                    thumbnail: shot
                        .thumbnail
                        .or_else(|| crate::screenshot_canvas::output::display_image(&shot.bundle)),
                    ..Default::default()
                },
            ));
        }
        let mut folders = Vec::new();
        let mut folders_loaded = false;
        if let Some(library) = library {
            let snapshot = crate::meetings_ui::documents::store::load_snapshot(library);
            for meta in snapshot.docs.iter().chain(snapshot.trashed.iter()) {
                let kind = if meta.kind == DocKind::Meeting || meta.meeting.is_some() {
                    ItemKind::Meeting
                } else {
                    ItemKind::Note
                };
                let meeting = meta.meeting.as_ref();
                let notes_file = library
                    .doc_dir(&meta.id)
                    .ok()
                    .map(|dir| dir.join(cap_meetings::library::NOTES_FILE));
                let notes_len = notes_file
                    .as_ref()
                    .and_then(|path| std::fs::metadata(path).ok())
                    .map_or(0, |m| m.len());
                let has_notes = notes_len > 64;
                let preview = meta
                    .extra
                    .get(crate::meetings_ui::documents::PREVIEW_KEY)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                    .map(str::to_string);
                let excerpt = preview.or_else(|| {
                    (kind == ItemKind::Note && has_notes && notes_len <= NOTE_EXCERPT_MAX_FILE)
                        .then(|| std::fs::read_to_string(notes_file.as_ref()?).ok())
                        .flatten()
                        .and_then(|json| note_excerpt(&json))
                });
                let title = meta.title.trim();
                let item = Item::new(
                    ItemKey::Doc(meta.id.clone()),
                    kind,
                    if title.is_empty() {
                        crate::i18n::tr::documents::untitled().to_string()
                    } else {
                        title.to_string()
                    },
                    meta.sort_time(),
                    ItemFacts {
                        duration_ms: meeting.map(|m| m.duration_ms).filter(|d| *d > 0),
                        recording_mode: None,
                        people: crate::meetings_ui::documents::export::participants(meta),
                        app: meeting.and_then(|m| m.app_name.clone()),
                        has_transcript: meeting.is_some_and(|m| m.transcript_chars > 0),
                        has_summary: meeting.is_some_and(|m| m.has_enhanced),
                        has_notes,
                        pinned: meta.pinned,
                        trashed: meta.is_trashed(),
                        damaged: meta.extra.contains_key(cap_meetings::library::DAMAGED_KEY),
                        notes_folder: meta.folder_id.clone(),
                        thumbnail: None,
                        excerpt,
                        meeting_app: meeting.and_then(meeting_app),
                        event: meeting.and_then(|m| m.event.as_ref()).and_then(|e| {
                            Some(EventFacts {
                                start: e.start?,
                                end: e.end,
                                calendar: e.calendar_name.clone().filter(|c| !c.trim().is_empty()),
                            })
                        }),
                    },
                );
                if let Some(meeting) = meta.meeting.as_ref()
                    && let Ok(dir) = library.doc_dir(&meta.id)
                    && let Some(job) = visuals::meeting_job(
                        item.key.clone(),
                        dir,
                        meeting,
                        item.excerpt.is_none() && meeting.transcript_chars > 0,
                    )
                {
                    visual_jobs.push(job);
                }
                items.push(item);
            }
            (folders, folders_loaded) = read_folders_once(|| library.folders());
        }
        sort_newest_first(&mut items);
        Scan {
            items,
            folders,
            folders_loaded,
            visual_jobs,
            seed_visuals: HashMap::new(),
            thumb_versions,
            uploads,
        }
    }

    #[test]
    fn parallel_and_cached_library_scan_matches_sequential_uncached_and_invalidates_on_change() {
        let dir = tempfile::tempdir().unwrap();
        let (recordings, screenshots, library) = build_synthetic_library(dir.path(), 170, 50, 30);
        let rec_dirs = std::slice::from_ref(&recordings);

        let baseline = scan_serial_uncached(rec_dirs, &screenshots, Some(&library));
        assert_eq!(baseline.items.len(), 250);

        crate::library::clear_recording_meta_cache_under(dir.path());
        clear_note_excerpt_cache_under(dir.path());
        let (cold, cold_parses) =
            crate::library::count_recording_meta_parses_under(dir.path(), || {
                scan_in(rec_dirs, &screenshots, Some(&library), None)
            });
        assert_eq!(cold.items, baseline.items);
        assert_eq!(cold.folders, baseline.folders);
        assert_eq!(cold.folders_loaded, baseline.folders_loaded);
        assert_eq!(cold.thumb_versions, baseline.thumb_versions);
        assert_eq!(cold.uploads, baseline.uploads);
        assert_eq!(fingerprint(&cold), fingerprint(&baseline));
        assert_eq!(cold_parses, 220);

        let (warm, warm_parses) =
            crate::library::count_recording_meta_parses_under(dir.path(), || {
                scan_in(rec_dirs, &screenshots, Some(&library), None)
            });
        assert_eq!(warm.items, baseline.items);
        assert_eq!(fingerprint(&warm), fingerprint(&baseline));
        assert_eq!(
            warm_parses, 0,
            "warm library scan must reuse cached bundle metadata"
        );

        let before_print = fingerprint(&warm);
        let edited_rec = recordings.join("rec-0010.cap/recording-meta.json");
        std::fs::write(
            &edited_rec,
            r#"{"pretty_name":"Renamed Studio","sharing":null,"segments":[{"display":{"path":"content/segments/segment-0/display.mp4","fps":30}}]}"#,
        )
        .unwrap();
        let edited_shot_png = screenshots.join("shot-0005.cap/original.png");
        std::fs::write(&edited_shot_png, b"updated-png-payload-longer").unwrap();
        let note_id = warm
            .items
            .iter()
            .find_map(|item| match &item.key {
                ItemKey::Doc(id) => Some(id.clone()),
                ItemKey::Path(_) => None,
            })
            .unwrap();
        let note_path = library
            .doc_dir(&note_id)
            .unwrap()
            .join(cap_meetings::library::NOTES_FILE);
        std::fs::write(
            &note_path,
            cap_notes::Document::from_markdown(
                "# Updated\n\nBrand new body text exceeding sixty four bytes so the note excerpt updates cleanly.",
            )
            .to_json(),
        )
        .unwrap();

        let expected_after = scan_serial_uncached(rec_dirs, &screenshots, Some(&library));
        let actual_after = scan_in(rec_dirs, &screenshots, Some(&library), None);
        assert_eq!(actual_after.items, expected_after.items);
        assert_eq!(actual_after.thumb_versions, expected_after.thumb_versions);
        assert_eq!(fingerprint(&actual_after), fingerprint(&expected_after));
        assert_ne!(fingerprint(&actual_after), before_print);
        assert!(
            actual_after
                .items
                .iter()
                .any(|item| item.title == "Renamed Studio")
        );
        assert!(actual_after.items.iter().any(|item| {
            item.excerpt
                .as_deref()
                .is_some_and(|text| text.contains("Brand new body text"))
        }));
    }

    #[test]
    #[ignore = "interleaved fingerprint release benchmark"]
    fn benchmark_fingerprint_direct_hash_vs_debug() {
        use std::{hint::black_box, time::Instant};

        let median = |mut runs: Vec<f64>| {
            runs.sort_by(f64::total_cmp);
            runs[runs.len() / 2]
        };
        let now = Utc::now();
        for count in [200usize, 1000usize] {
            let mut scan = seed(count, &[PathBuf::from("/seed/a.png")], now);
            scan.folders_loaded = true;
            scan.visual_jobs = (0..count / 2)
                .map(|i| {
                    visuals::recording_job(
                        ItemKey::Path(PathBuf::from(format!("/seed/recordings/{i}.cap"))),
                        PathBuf::from(format!("/seed/recordings/{i}.cap")),
                        i % 2 == 0,
                    )
                })
                .collect();
            scan.thumb_versions = (0..count / 2)
                .map(|i| (PathBuf::from(format!("/seed/thumb-{i}.jpg")), i as u128 + 1))
                .collect();
            scan.uploads
                .insert(PathBuf::from("/seed/recordings/1.cap"), "Uploading".into());

            let iters = if count <= 200 { 200usize } else { 50usize };
            let measure_us = |run: &dyn Fn(&Scan) -> u64| {
                let started = Instant::now();
                for _ in 0..iters {
                    black_box(run(&scan));
                }
                started.elapsed().as_secs_f64() * 1_000_000.0 / iters as f64
            };

            let mut debug_runs = Vec::new();
            let mut hash_runs = Vec::new();
            for round in 0..5 {
                if round % 2 == 0 {
                    debug_runs.push(measure_us(&fingerprint_debug));
                    hash_runs.push(measure_us(&fingerprint));
                } else {
                    hash_runs.push(measure_us(&fingerprint));
                    debug_runs.push(measure_us(&fingerprint_debug));
                }
            }
            let d_med = median(debug_runs.clone());
            let h_med = median(hash_runs.clone());
            println!(
                "fingerprint items={count} debug_median_us={d_med:.3} direct_hash_median_us={h_med:.3} speedup={:.2}x debug_runs={debug_runs:.3?} hash_runs={hash_runs:.3?}",
                d_med / h_med
            );
        }
    }

    #[test]
    #[ignore = "interleaved 250-bundle library scan release benchmark"]
    fn benchmark_library_scan_250_bundles() {
        use std::{hint::black_box, time::Instant};

        let dir = tempfile::tempdir().unwrap();
        let (recordings, screenshots, library) = build_synthetic_library(dir.path(), 180, 70, 25);
        let rec_dirs = std::slice::from_ref(&recordings);

        let baseline = scan_serial_uncached(rec_dirs, &screenshots, Some(&library));
        crate::library::clear_recording_meta_cache_under(dir.path());
        clear_note_excerpt_cache_under(dir.path());
        let cold_check = scan_in(rec_dirs, &screenshots, Some(&library), None);
        let warm_check = scan_in(rec_dirs, &screenshots, Some(&library), None);
        assert_eq!(cold_check.items, baseline.items);
        assert_eq!(warm_check.items, baseline.items);
        assert_eq!(fingerprint(&cold_check), fingerprint(&baseline));
        assert_eq!(fingerprint(&warm_check), fingerprint(&baseline));

        let run_serial = || {
            let started = Instant::now();
            let scan = black_box(scan_serial_uncached(rec_dirs, &screenshots, Some(&library)));
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(scan.items.len(), baseline.items.len());
            ms
        };
        let run_parallel_cold = || {
            crate::library::clear_recording_meta_cache_under(dir.path());
            clear_note_excerpt_cache_under(dir.path());
            let started = Instant::now();
            let scan = black_box(scan_in(rec_dirs, &screenshots, Some(&library), None));
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(scan.items.len(), baseline.items.len());
            ms
        };
        let run_warm = || {
            let _ = scan_in(rec_dirs, &screenshots, Some(&library), None);
            let started = Instant::now();
            let scan = black_box(scan_in(rec_dirs, &screenshots, Some(&library), None));
            let ms = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(scan.items.len(), baseline.items.len());
            ms
        };

        let mut serial_runs = Vec::new();
        let mut cold_runs = Vec::new();
        let mut warm_runs = Vec::new();

        for round in 0..5 {
            match round % 3 {
                0 => {
                    serial_runs.push(run_serial());
                    cold_runs.push(run_parallel_cold());
                    warm_runs.push(run_warm());
                }
                1 => {
                    cold_runs.push(run_parallel_cold());
                    warm_runs.push(run_warm());
                    serial_runs.push(run_serial());
                }
                _ => {
                    warm_runs.push(run_warm());
                    serial_runs.push(run_serial());
                    cold_runs.push(run_parallel_cold());
                }
            }
        }

        let median = |mut runs: Vec<f64>| {
            runs.sort_by(f64::total_cmp);
            runs[runs.len() / 2]
        };
        let s_med = median(serial_runs.clone());
        let c_med = median(cold_runs.clone());
        let w_med = median(warm_runs.clone());
        println!(
            "library_scan bundles=250 notes=25 serial_uncached_median_ms={s_med:.3} parallel_cold_median_ms={c_med:.3} ({:.2}x) warm_cached_median_ms={w_med:.3} ({:.2}x) serial_runs={serial_runs:.3?} cold_runs={cold_runs:.3?} warm_runs={warm_runs:.3?}",
            s_med / c_med,
            s_med / w_med
        );
    }
}
