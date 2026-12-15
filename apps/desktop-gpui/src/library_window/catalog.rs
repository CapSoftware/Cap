//! Stamp-keyed on-disk catalog of what the library scan found: per-bundle
//! stamps and the facts, visual jobs and thumbnail versions derived from
//! them. A warm scan stats the roots and rebuilds only bundles whose stamps
//! changed instead of reading every metadata and notes file again.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};

use cap_meetings::apps;
use cap_meetings::library::{DAMAGED_KEY, Folder, Library, is_valid_id};
use serde::{Deserialize, Serialize};

use super::items::{Item, ItemKey, sort_newest_first};
use super::load::{self, Scan};
use super::visuals;
use crate::library::{RecordingItem, RecordingMode, ScreenshotItem};

const CATALOG_FILE: &str = ".library-catalog.json";
const CATALOG_VERSION: u32 = 1;

pub fn default_path() -> PathBuf {
    crate::store::app_data_dir().join(CATALOG_FILE)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    len: u64,
    mtime_ns: u64,
    ino: u64,
}

impl Stamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_nanos() as u64);
        #[cfg(unix)]
        let ino = {
            use std::os::unix::fs::MetadataExt as _;
            meta.ino()
        };
        #[cfg(not(unix))]
        let ino = 0;
        Some(Self {
            len: meta.len(),
            mtime_ns: modified,
            ino,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Roots {
    recordings: Vec<PathBuf>,
    screenshots: PathBuf,
    library: Option<PathBuf>,
}

impl Roots {
    fn current(library: Option<&Library>) -> Self {
        Self {
            recordings: crate::library::known_recordings_dirs(),
            screenshots: crate::library::screenshots_dir(),
            library: library.map(|library| library.root().to_path_buf()),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RecordingEntry {
    dir: Option<Stamp>,
    meta: Option<Stamp>,
    item: RecordingItem,
    job: visuals::Job,
    thumb_version: Option<(PathBuf, u128)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct ScreenshotEntry {
    dir: Option<Stamp>,
    meta: Option<Stamp>,
    png: Option<Stamp>,
    thumb: Option<Stamp>,
    item: ScreenshotItem,
    thumb_version: Option<(PathBuf, u128)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct DocEntry {
    dir: Option<Stamp>,
    doc: Option<Stamp>,
    notes: Option<Stamp>,
    damaged: bool,
    item: Item,
    job: Option<visuals::Job>,
    meeting_app: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Catalog {
    version: u32,
    roots: Roots,
    recordings: BTreeMap<PathBuf, RecordingEntry>,
    screenshots: BTreeMap<PathBuf, ScreenshotEntry>,
    docs: BTreeMap<String, DocEntry>,
    folders: Vec<Folder>,
    folders_loaded: bool,
}

impl Catalog {
    fn empty(roots: Roots) -> Self {
        Self {
            version: CATALOG_VERSION,
            roots,
            recordings: BTreeMap::new(),
            screenshots: BTreeMap::new(),
            docs: BTreeMap::new(),
            folders: Vec::new(),
            folders_loaded: false,
        }
    }

    fn read(path: &Path, roots: &Roots) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let catalog: Self = serde_json::from_slice(&bytes).ok()?;
        (catalog.version == CATALOG_VERSION && &catalog.roots == roots).then_some(catalog)
    }

    fn write(&self, path: &Path) {
        let Ok(bytes) = serde_json::to_vec(self) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return;
        };
        let temp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
        if std::fs::write(&temp, &bytes).is_ok() && std::fs::rename(&temp, path).is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    }
}

fn parallel_map<T: Send + Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .clamp(1, 8);
    if items.len() <= 2 || threads == 1 {
        return items.iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|part| scope.spawn(|| part.iter().map(&f).collect::<Vec<_>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    })
}

fn rec_thumb_version(item: &RecordingItem) -> Option<(PathBuf, u128)> {
    let path = item.thumbnail.as_ref()?;
    crate::library::source_version(path).map(|version| (path.clone(), version))
}

fn shot_thumb_version(item: &ScreenshotItem) -> Option<(PathBuf, u128)> {
    let version = item.thumbnail_version?;
    let picture = item.thumbnail.as_ref().unwrap_or(&item.path);
    Some((picture.clone(), version))
}

fn recording_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !crate::library::is_fresh_blank(&path) {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn build_recording(path: &Path) -> Option<RecordingEntry> {
    let meta = path.join("recording-meta.json");
    let dir_stamp = Stamp::of(path);
    let meta_stamp = Stamp::of(&meta);
    let item = crate::library::recording_at(path)?;
    let job = visuals::recording_job(
        ItemKey::Path(path.to_path_buf()),
        path.to_path_buf(),
        item.thumbnail.is_some() || item.audio_only,
    );
    let thumb_version = rec_thumb_version(&item);
    Some(RecordingEntry {
        dir: dir_stamp,
        meta: meta_stamp,
        item,
        job,
        thumb_version,
    })
}

fn refresh_studio_recording(path: &Path, entry: &mut RecordingEntry) {
    let had_picture = entry.item.thumbnail.is_some();
    let preview = path.join("screenshots/preview.jpg");
    let thumbnail = if entry.item.audio_only {
        None
    } else if preview.is_file() {
        Some(preview)
    } else {
        let display = crate::library::bundle_thumbnail_path(path);
        display.is_file().then_some(display)
    };
    entry.item.thumbnail_version = thumbnail
        .as_deref()
        .and_then(crate::library::source_mtime_nanos);
    let job_picture = thumbnail.is_some() || entry.item.audio_only;
    let picture_changed = had_picture != (job_picture && !entry.item.audio_only);
    entry.item.thumbnail = thumbnail;
    if picture_changed {
        entry.job = visuals::recording_job(
            ItemKey::Path(path.to_path_buf()),
            path.to_path_buf(),
            job_picture,
        );
    }
    entry.thumb_version = rec_thumb_version(&entry.item);
}

fn scan_recordings(
    catalog: &mut Catalog,
    recordings_root: &[PathBuf],
    dirty: &mut bool,
) -> Vec<RecordingEntry> {
    let paths = recording_dirs(recordings_root);
    let mut kept: BTreeMap<PathBuf, RecordingEntry> = BTreeMap::new();
    let mut changed_paths: Vec<PathBuf> = Vec::new();
    let old_len = catalog.recordings.len();
    let mut old = std::mem::take(&mut catalog.recordings);
    for path in &paths {
        let meta = path.join("recording-meta.json");
        let dir_stamp = Stamp::of(path);
        let meta_stamp = Stamp::of(&meta);
        let mut cached = old.remove(path);
        let reusable = cached.as_ref().is_some_and(|entry| {
            entry.dir == dir_stamp
                && entry.meta == meta_stamp
                && entry.item.mode == RecordingMode::Studio
        });
        if reusable {
            if let Some(entry) = cached.as_mut() {
                refresh_studio_recording(path, entry);
                kept.insert(path.clone(), entry.clone());
            }
        } else {
            changed_paths.push(path.clone());
        }
    }
    let built = parallel_map(&changed_paths, |path| build_recording(path));
    let rebuilt = !changed_paths.is_empty();
    for (path, entry) in changed_paths.into_iter().zip(built) {
        if let Some(entry) = entry {
            kept.insert(path, entry);
        }
    }
    if rebuilt || !old.is_empty() || kept.len() != old_len {
        *dirty = true;
    }
    catalog.recordings = kept;
    catalog.recordings.values().cloned().collect()
}

fn screenshot_bundles(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut bundles: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|bundle| {
            bundle.extension().and_then(|ext| ext.to_str()) == Some("cap") && bundle.is_dir()
        })
        .collect();
    bundles.sort();
    bundles
}

fn build_screenshot(bundle: &Path) -> Option<ScreenshotEntry> {
    let meta = bundle.join("recording-meta.json");
    let dir = Stamp::of(bundle);
    let meta_stamp = Stamp::of(&meta);
    let item = crate::library::screenshot_item_at(bundle)?;
    let png = Stamp::of(&item.path);
    let thumb = item.thumbnail.as_deref().and_then(Stamp::of);
    let thumb_version = shot_thumb_version(&item);
    Some(ScreenshotEntry {
        dir,
        meta: meta_stamp,
        png,
        thumb,
        item,
        thumb_version,
    })
}

fn scan_screenshots(catalog: &mut Catalog, dir: &Path, dirty: &mut bool) -> Vec<ScreenshotEntry> {
    let bundles = screenshot_bundles(dir);
    let old_len = catalog.screenshots.len();
    let mut old = std::mem::take(&mut catalog.screenshots);
    let mut kept: BTreeMap<PathBuf, ScreenshotEntry> = BTreeMap::new();
    let mut changed: Vec<PathBuf> = Vec::new();
    for bundle in &bundles {
        let meta = bundle.join("recording-meta.json");
        let dir_stamp = Stamp::of(bundle);
        let meta_stamp = Stamp::of(&meta);
        let cached = old.remove(bundle);
        let reusable = cached.as_ref().is_some_and(|entry| {
            entry.dir == dir_stamp
                && entry.meta == meta_stamp
                && entry.png == Stamp::of(&entry.item.path)
                && entry.thumb == entry.item.thumbnail.as_deref().and_then(Stamp::of)
        });
        if reusable {
            if let Some(entry) = cached {
                kept.insert(bundle.clone(), entry);
            }
        } else {
            changed.push(bundle.clone());
        }
    }
    let built = parallel_map(&changed, |bundle| build_screenshot(bundle));
    let rebuilt = !changed.is_empty();
    for (bundle, entry) in changed.into_iter().zip(built) {
        if let Some(entry) = entry {
            kept.insert(bundle, entry);
        }
    }
    if rebuilt || !old.is_empty() || kept.len() != old_len {
        *dirty = true;
    }
    catalog.screenshots = kept;
    catalog.screenshots.values().cloned().collect()
}

fn doc_names(library: &Library) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(library.root())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| is_valid_id(name))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn build_doc(library: &Library, id: &str) -> Option<DocEntry> {
    let dir = library.doc_dir(id).ok()?;
    let dir_stamp = Stamp::of(&dir);
    let doc_stamp = Stamp::of(&dir.join(cap_meetings::library::DOC_FILE));
    let notes_stamp = Stamp::of(&dir.join(cap_meetings::library::NOTES_FILE));
    let meta = library.load_or_recover(id).ok()?;
    let item = load::doc_item(Some(library), &meta);
    let job = meta.meeting.as_ref().and_then(|meeting| {
        visuals::meeting_job(
            item.key.clone(),
            dir.clone(),
            meeting,
            item.excerpt.is_none() && meeting.transcript_chars > 0,
        )
    });
    let meeting_app = item.meeting_app.map(|app| app.id.to_string());
    Some(DocEntry {
        dir: dir_stamp,
        doc: doc_stamp,
        notes: notes_stamp,
        damaged: meta.extra.contains_key(DAMAGED_KEY),
        item,
        job,
        meeting_app,
    })
}

fn scan_docs(catalog: &mut Catalog, library: &Library, dirty: &mut bool) -> Vec<DocEntry> {
    let names = doc_names(library);
    let old_len = catalog.docs.len();
    let mut old = std::mem::take(&mut catalog.docs);
    let mut kept: BTreeMap<String, DocEntry> = BTreeMap::new();
    let mut changed: Vec<String> = Vec::new();
    for id in &names {
        let Ok(dir) = library.doc_dir(id) else {
            continue;
        };
        let dir_stamp = Stamp::of(&dir);
        let doc_stamp = Stamp::of(&dir.join(cap_meetings::library::DOC_FILE));
        let notes_stamp = Stamp::of(&dir.join(cap_meetings::library::NOTES_FILE));
        let cached = old.remove(id);
        let reusable = cached.as_ref().is_some_and(|entry| {
            !entry.damaged
                && entry.dir == dir_stamp
                && entry.doc == doc_stamp
                && entry.notes == notes_stamp
        });
        if reusable {
            if let Some(entry) = cached {
                kept.insert(id.clone(), entry);
            }
        } else {
            changed.push(id.clone());
        }
    }
    let built = parallel_map(&changed, |id| build_doc(library, id));
    let rebuilt = !changed.is_empty();
    for (id, entry) in changed.into_iter().zip(built) {
        if let Some(entry) = entry {
            kept.insert(id, entry);
        }
    }
    if rebuilt || !old.is_empty() || kept.len() != old_len {
        *dirty = true;
    }
    catalog.docs = kept;
    catalog.docs.values().cloned().collect()
}

fn upload_note(rec: &RecordingItem) -> Option<String> {
    if rec.mode == RecordingMode::Instant
        && let Some(loss) = rec
            .status
            .error()
            .and_then(crate::instant_integrity::Loss::from_message)
    {
        return Some(loss.local_warning());
    }
    let upload = rec.upload.as_ref()?;
    if upload.label() == crate::i18n::tr::upload::status::uploaded() {
        return None;
    }
    Some(upload.last_error.as_deref().map_or_else(
        || upload.label().to_string(),
        crate::i18n::messages::localize,
    ))
}

fn restore_item(item: &mut Item, meeting_app: &Option<String>) {
    item.meeting_app = meeting_app.as_deref().and_then(apps::app_by_id);
}

fn from_entries(
    recordings: &[RecordingEntry],
    screenshots: &[ScreenshotEntry],
    docs: &[DocEntry],
    folders: Vec<Folder>,
    folders_loaded: bool,
) -> Scan {
    let mut items: Vec<Arc<Item>> =
        Vec::with_capacity(recordings.len() + screenshots.len() + docs.len());
    let mut visual_jobs = Vec::new();
    let mut thumb_versions = Vec::new();
    let mut uploads = BTreeMap::new();
    for entry in recordings {
        if let Some(note) = upload_note(&entry.item) {
            uploads.insert(entry.item.path.clone(), note);
        }
        if let Some(version) = &entry.thumb_version {
            thumb_versions.push(version.clone());
        }
        visual_jobs.push(entry.job.clone());
        items.push(Arc::new(Item::new(
            ItemKey::Path(entry.item.path.clone()),
            super::items::ItemKind::Recording,
            entry.item.pretty_name.clone(),
            load::millis_to_utc(entry.item.sort_time_millis),
            super::items::ItemFacts {
                thumbnail: entry.item.thumbnail.clone(),
                recording_mode: Some(entry.item.mode),
                ..Default::default()
            },
        )));
    }
    for entry in screenshots {
        if let Some(version) = &entry.thumb_version {
            thumb_versions.push(version.clone());
        }
        let shot = &entry.item;
        items.push(Arc::new(Item::new(
            ItemKey::Path(shot.bundle.clone()),
            super::items::ItemKind::Screenshot,
            shot.pretty_name.clone(),
            load::millis_to_utc(shot.sort_time_millis),
            super::items::ItemFacts {
                thumbnail: shot
                    .thumbnail
                    .clone()
                    .or_else(|| crate::screenshot_canvas::output::display_image(&shot.bundle)),
                ..Default::default()
            },
        )));
    }
    for entry in docs {
        if let Some(job) = &entry.job {
            visual_jobs.push(job.clone());
        }
        let mut item = entry.item.clone();
        restore_item(&mut item, &entry.meeting_app);
        items.push(Arc::new(item));
    }
    sort_newest_first(&mut items);
    Scan {
        items,
        folders,
        folders_loaded,
        visual_jobs,
        seed_visuals: Default::default(),
        thumb_versions,
        uploads,
    }
}

pub fn scan(library: Option<Library>, path: &Path) -> Scan {
    let roots = Roots::current(library.as_ref());
    scan_in(library, path, roots)
}

fn scan_in(library: Option<Library>, path: &Path, roots: Roots) -> Scan {
    let loaded = Catalog::read(path, &roots);
    let was_loaded = loaded.is_some();
    let mut catalog = loaded.unwrap_or_else(|| Catalog::empty(roots.clone()));
    let mut dirty = !was_loaded;
    let recordings = scan_recordings(&mut catalog, &roots.recordings, &mut dirty);
    let screenshots = scan_screenshots(&mut catalog, &roots.screenshots, &mut dirty);
    let docs = match library.as_ref() {
        Some(library) => scan_docs(&mut catalog, library, &mut dirty),
        None => Vec::new(),
    };
    let (folders, folders_loaded) = match library.as_ref() {
        Some(library) => load::read_folders_once(|| library.folders()),
        None => (Vec::new(), false),
    };
    if catalog.folders != folders || catalog.folders_loaded != folders_loaded {
        catalog.folders = folders.clone();
        catalog.folders_loaded = folders_loaded;
        dirty = true;
    }
    if dirty {
        catalog.write(path);
    }
    from_entries(&recordings, &screenshots, &docs, folders, folders_loaded)
}

/// The last saved scan, without touching the filesystem beyond reading the
/// catalog itself: enough for a first paint before validation swaps in diffs.
pub fn warm(library: Option<Library>, path: &Path) -> Option<Scan> {
    let roots = Roots::current(library.as_ref());
    warm_in(library, path, roots)
}

fn warm_in(library: Option<Library>, path: &Path, roots: Roots) -> Option<Scan> {
    let catalog = Catalog::read(path, &roots)?;
    let recordings: Vec<_> = catalog.recordings.values().cloned().collect();
    let screenshots: Vec<_> = catalog.screenshots.values().cloned().collect();
    let docs: Vec<_> = catalog.docs.values().cloned().collect();
    let _ = library;
    Some(from_entries(
        &recordings,
        &screenshots,
        &docs,
        catalog.folders,
        catalog.folders_loaded,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_meetings::library::{DocKind, Library};
    use chrono::Utc;

    fn write_meta(bundle: &Path, pretty: &str) {
        std::fs::write(
            bundle.join("recording-meta.json"),
            serde_json::json!({
                "prettyName": pretty,
                "segments": [],
                "status": {"status": "Complete"},
            })
            .to_string(),
        )
        .unwrap();
    }

    fn write_recording(root: &Path, name: &str, pretty: &str) -> PathBuf {
        let bundle = root.join(name);
        std::fs::create_dir_all(bundle.join("screenshots")).unwrap();
        write_meta(&bundle, pretty);
        std::fs::write(bundle.join("screenshots/display.jpg"), b"picture").unwrap();
        bundle
    }

    fn write_screenshot(root: &Path, name: &str, pretty: &str) -> PathBuf {
        let bundle = root.join(name);
        std::fs::create_dir_all(&bundle).unwrap();
        write_meta(&bundle, pretty);
        std::fs::write(bundle.join("original.png"), b"png-one").unwrap();
        bundle
    }

    fn write_note(library: &Library, title: &str, text: &str, entropy: u64) -> String {
        let mut meta = library.create(DocKind::Note, Utc::now(), entropy).unwrap();
        meta.title = title.into();
        meta.title_is_auto = false;
        library.save(&meta).unwrap();
        library
            .write_notes(
                &meta.id,
                &cap_notes::Document::from_markdown(text).to_json(),
            )
            .unwrap();
        meta.id
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        roots: Roots,
        library: Option<Library>,
        catalog: PathBuf,
        recordings: PathBuf,
        screenshots: PathBuf,
        docs: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let recordings = dir.path().join("recordings");
            let screenshots = dir.path().join("screenshots");
            let docs = dir.path().join("documents");
            std::fs::create_dir_all(&recordings).unwrap();
            std::fs::create_dir_all(&screenshots).unwrap();
            let library = Library::open(&docs).unwrap();
            let roots = Roots {
                recordings: vec![recordings.clone()],
                screenshots: screenshots.clone(),
                library: Some(docs.clone()),
            };
            let catalog = dir.path().join("catalog.json");
            Self {
                _dir: dir,
                roots,
                library: Some(library),
                catalog,
                recordings,
                screenshots,
                docs,
            }
        }

        fn scan(&self) -> Scan {
            scan_in(self.library.clone(), &self.catalog, self.roots.clone())
        }

        fn cold(&self) -> Scan {
            let cold_path = self._dir.path().join("cold-catalog.json");
            let _ = std::fs::remove_file(&cold_path);
            scan_in(self.library.clone(), &cold_path, self.roots.clone())
        }

        fn assert_matches_cold(&self) -> Scan {
            let incremental = self.scan();
            let cold = self.cold();
            assert_eq!(
                load::fingerprint(&incremental),
                load::fingerprint(&cold),
                "warm/incremental scan must match a cold scan"
            );
            assert_eq!(incremental.items, cold.items);
            assert_eq!(incremental.visual_jobs, cold.visual_jobs);
            assert_eq!(incremental.thumb_versions, cold.thumb_versions);
            assert_eq!(incremental.uploads, cold.uploads);
            if let Some(warm) = warm_in(self.library.clone(), &self.catalog, self.roots.clone()) {
                assert_eq!(
                    load::fingerprint(&warm),
                    load::fingerprint(&incremental),
                    "sync warm snapshot must match the validated scan"
                );
            }
            incremental
        }
    }

    #[test]
    fn rescan_rebuilds_only_changed_entries_in_each_root() {
        let fixture = Fixture::new();
        let rec = write_recording(&fixture.recordings, "one.cap", "Rec one");
        write_recording(&fixture.recordings, "two.cap", "Rec two");
        let shot = write_screenshot(&fixture.screenshots, "shot.cap", "Shot one");
        let library = fixture.library.as_ref().unwrap();
        let note_id = write_note(
            library,
            "Note one",
            "First paragraph with plenty of words to show on the card.\n\nSecond block.",
            11,
        );
        let meeting_id = write_note(library, "Meeting one", "Summary line.", 12);

        let cold = fixture.scan();
        assert_eq!(cold.items.len(), 5);
        let warm = fixture.assert_matches_cold();
        assert_eq!(load::fingerprint(&warm), load::fingerprint(&cold));
        assert!(fixture.catalog.is_file());
        let before = std::fs::read(&fixture.catalog).unwrap();
        fixture.assert_matches_cold();
        assert_eq!(
            std::fs::read(&fixture.catalog).unwrap(),
            before,
            "unchanged scan leaves the catalog untouched"
        );

        let rec_item = &cold
            .items
            .iter()
            .find(|i| i.key == ItemKey::Path(rec.clone()))
            .unwrap();
        assert_eq!(rec_item.title, "Rec one");

        std::thread::sleep(std::time::Duration::from_millis(15));
        write_meta(&rec, "Rec one renamed");
        fixture.assert_matches_cold();

        write_recording(&fixture.recordings, "three.cap", "Rec three");
        fixture.assert_matches_cold();
        std::fs::remove_dir_all(&rec).unwrap();
        fixture.assert_matches_cold();

        std::thread::sleep(std::time::Duration::from_millis(15));
        std::fs::write(shot.join("original.png"), b"png-two-longer").unwrap();
        fixture.assert_matches_cold();
        write_meta(&shot, "Shot renamed");
        fixture.assert_matches_cold();
        write_screenshot(&fixture.screenshots, "shot2.cap", "Shot two");
        fixture.assert_matches_cold();
        std::fs::remove_dir_all(&shot).unwrap();
        fixture.assert_matches_cold();

        write_note(
            library,
            "Note changed",
            "Changed words entirely different.",
            13,
        );
        fixture.assert_matches_cold();
        std::fs::remove_file(fixture.docs.join(&note_id).join("notes.json")).unwrap();
        fixture.assert_matches_cold();
        library.delete_permanently(&meeting_id).unwrap();
        fixture.assert_matches_cold();
        write_note(library, "New note", "A new note appears.", 14);
        let last = fixture.assert_matches_cold();
        assert!(last.items.iter().any(|item| item.title == "New note"));
    }

    #[test]
    fn note_excerpt_changes_without_touching_doc_json() {
        let fixture = Fixture::new();
        let library = fixture.library.as_ref().unwrap();
        let note_id = write_note(library, "Note", "Alpha beta gamma.", 21);
        let first = fixture.assert_matches_cold();
        let item = first
            .items
            .iter()
            .find(|i| i.key == ItemKey::Doc(note_id.clone()))
            .unwrap();
        assert_eq!(item.excerpt.as_deref(), Some("Alpha beta gamma."));

        std::thread::sleep(std::time::Duration::from_millis(15));
        library
            .write_notes(
                &note_id,
                &cap_notes::Document::from_markdown("Delta epsilon zeta.").to_json(),
            )
            .unwrap();
        let second = fixture.assert_matches_cold();
        let item = second
            .items
            .iter()
            .find(|i| i.key == ItemKey::Doc(note_id.clone()))
            .unwrap();
        assert_eq!(item.excerpt.as_deref(), Some("Delta epsilon zeta."));
    }

    #[test]
    fn corrupt_or_missing_catalog_falls_back_to_a_cold_scan() {
        let fixture = Fixture::new();
        write_recording(&fixture.recordings, "one.cap", "Rec one");
        write_screenshot(&fixture.screenshots, "shot.cap", "Shot one");
        let library = fixture.library.as_ref().unwrap();
        write_note(library, "Note", "Body text here.", 31);
        let cold = fixture.cold();

        std::fs::write(&fixture.catalog, b"{ not a catalog").unwrap();
        let after_garbage = fixture.scan();
        assert_eq!(load::fingerprint(&after_garbage), load::fingerprint(&cold));
        assert_eq!(after_garbage.items, cold.items);

        std::fs::write(&fixture.catalog, b"{}").unwrap();
        let after_empty = fixture.scan();
        assert_eq!(load::fingerprint(&after_empty), load::fingerprint(&cold));

        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&fixture.catalog).unwrap()).unwrap();
        value["version"] = serde_json::json!(CATALOG_VERSION.wrapping_sub(1));
        std::fs::write(&fixture.catalog, serde_json::to_vec(&value).unwrap()).unwrap();
        let after_old_version = fixture.scan();
        assert_eq!(
            load::fingerprint(&after_old_version),
            load::fingerprint(&cold)
        );

        std::fs::remove_file(&fixture.catalog).unwrap();
        let after_missing = fixture.scan();
        assert_eq!(load::fingerprint(&after_missing), load::fingerprint(&cold));
    }

    fn legacy_note_excerpt(json: &str) -> Option<String> {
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
            if text.chars().count() > 220 {
                break;
            }
        }
        if text.is_empty() {
            return None;
        }
        if text.chars().count() <= 220 {
            return Some(text);
        }
        let cut: String = text.chars().take(220).collect();
        let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
        Some(format!("{}\u{2026}", cut.trim_end()))
    }

    fn legacy_doc_item(library: &Library, meta: &cap_meetings::library::DocMeta) -> Item {
        use crate::library_window::items::{ItemFacts, ItemKey, ItemKind};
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
            .get("summaryPreview")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        let excerpt = preview.or_else(|| {
            (kind == ItemKind::Note && has_notes && notes_len <= 256 * 1024)
                .then(|| std::fs::read_to_string(notes_file.as_ref()?).ok())
                .flatten()
                .and_then(|json| legacy_note_excerpt(&json))
        });
        let title = meta.title.trim();
        Item::new(
            ItemKey::Doc(meta.id.clone()),
            kind,
            if title.is_empty() {
                "Untitled".to_string()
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
                damaged: meta.extra.contains_key(DAMAGED_KEY),
                notes_folder: meta.folder_id.clone(),
                thumbnail: None,
                excerpt,
                meeting_app: meeting.and_then(super::super::load::meeting_app),
                event: meeting.and_then(|m| m.event.as_ref()).and_then(|e| {
                    Some(super::super::items::EventFacts {
                        start: e.start?,
                        end: e.end,
                        calendar: e.calendar_name.clone().filter(|c| !c.trim().is_empty()),
                    })
                }),
            },
        )
    }

    fn legacy_scan(library: &Library, roots: &Roots) -> Scan {
        use crate::library_window::items::ItemKey;
        let mut items: Vec<Arc<Item>> = Vec::new();
        let mut visual_jobs = Vec::new();
        let mut thumb_versions = Vec::new();
        let mut uploads = BTreeMap::new();
        for rec in crate::library::list_recordings_in(&roots.recordings) {
            if rec.mode == RecordingMode::Instant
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
            if let Some(path) = &rec.thumbnail
                && let Some(version) = crate::library::source_version(path)
            {
                thumb_versions.push((path.clone(), version));
            }
            visual_jobs.push(visuals::recording_job(
                ItemKey::Path(rec.path.clone()),
                rec.path.clone(),
                rec.thumbnail.is_some() || rec.audio_only,
            ));
            items.push(Arc::new(Item::new(
                ItemKey::Path(rec.path.clone()),
                super::super::items::ItemKind::Recording,
                rec.pretty_name.clone(),
                load::millis_to_utc(rec.sort_time_millis),
                super::super::items::ItemFacts {
                    thumbnail: rec.thumbnail.clone(),
                    recording_mode: Some(rec.mode),
                    ..Default::default()
                },
            )));
        }
        for shot in crate::library::list_screenshots_in(&roots.screenshots) {
            if let Some(version) = shot.thumbnail_version {
                let picture = shot.thumbnail.as_ref().unwrap_or(&shot.path);
                thumb_versions.push((picture.clone(), version));
            }
            items.push(Arc::new(Item::new(
                ItemKey::Path(shot.bundle.clone()),
                super::super::items::ItemKind::Screenshot,
                shot.pretty_name.clone(),
                load::millis_to_utc(shot.sort_time_millis),
                super::super::items::ItemFacts {
                    thumbnail: shot
                        .thumbnail
                        .clone()
                        .or_else(|| crate::screenshot_canvas::output::display_image(&shot.bundle)),
                    ..Default::default()
                },
            )));
        }
        let snapshot = crate::meetings_ui::documents::store::load_snapshot(library);
        for meta in snapshot.docs.iter().chain(snapshot.trashed.iter()) {
            let item = legacy_doc_item(library, meta);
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
            items.push(Arc::new(item));
        }
        let (folders, folders_loaded) = load::read_folders_once(|| library.folders());
        super::super::items::sort_newest_first(&mut items);
        Scan {
            items,
            folders,
            folders_loaded,
            visual_jobs,
            seed_visuals: Default::default(),
            thumb_versions,
            uploads,
        }
    }

    fn legacy_fingerprint(scan: &Scan) -> u64 {
        use std::hash::Hasher as _;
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
        std::hash::Hash::hash(&scan.thumb_versions, &mut hasher.0);
        std::hash::Hash::hash(&scan.uploads, &mut hasher.0);
        hasher.0.finish()
    }

    fn median_ms(samples: &mut [f64]) -> f64 {
        samples.sort_by(f64::total_cmp);
        samples[samples.len() / 2]
    }

    #[test]
    #[ignore]
    fn benchmark_catalog_scan_against_legacy_scan() {
        let base = std::path::PathBuf::from(
            std::env::var("CAP_GPUI_LIBRARY_CATALOG_BENCH_DIR")
                .expect("set CAP_GPUI_LIBRARY_CATALOG_BENCH_DIR to the scratch corpus"),
        );
        let appdata = base.join("appdata");
        let roots = Roots {
            recordings: vec![appdata.join("recordings")],
            screenshots: appdata.join("screenshots"),
            library: Some(appdata.join("documents")),
        };
        let library = Library::open(appdata.join("documents")).ok();
        let catalog = base.join("bench-catalog.json");
        let _ = std::fs::remove_file(&catalog);

        let mut legacy_ms = Vec::new();
        let mut legacy_fp_ms = Vec::new();
        let mut legacy_total = 0usize;
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let scan = legacy_scan(library.as_ref().unwrap(), &roots);
            legacy_ms.push(started.elapsed().as_secs_f64() * 1e3);
            legacy_total = scan.items.len();
            let started = std::time::Instant::now();
            let _ = std::hint::black_box(legacy_fingerprint(&scan));
            legacy_fp_ms.push(started.elapsed().as_secs_f64() * 1e3);
        }
        let mut cold_ms = Vec::new();
        for _ in 0..5 {
            let _ = std::fs::remove_file(&catalog);
            let started = std::time::Instant::now();
            let scan = scan_in(library.clone(), &catalog, roots.clone());
            cold_ms.push(started.elapsed().as_secs_f64() * 1e3);
            assert_eq!(scan.items.len(), legacy_total);
        }
        let _ = scan_in(library.clone(), &catalog, roots.clone());
        let mut warm_ms = Vec::new();
        let mut fp_ms = Vec::new();
        for _ in 0..15 {
            let started = std::time::Instant::now();
            let scan = scan_in(library.clone(), &catalog, roots.clone());
            warm_ms.push(started.elapsed().as_secs_f64() * 1e3);
            let started = std::time::Instant::now();
            let _ = std::hint::black_box(load::fingerprint(&scan));
            fp_ms.push(started.elapsed().as_secs_f64() * 1e3);
        }
        let mut warm_sync_ms = Vec::new();
        for _ in 0..15 {
            let started = std::time::Instant::now();
            let scan = warm_in(library.clone(), &catalog, roots.clone()).unwrap();
            warm_sync_ms.push(started.elapsed().as_secs_f64() * 1e3);
            assert_eq!(scan.items.len(), legacy_total);
        }
        let mut single_doc_ms = Vec::new();
        let mut single_cold_ms = Vec::new();
        if let Some(items) = library.as_ref().map(|library| {
            crate::meetings_ui::documents::store::load_snapshot(library)
                .docs
                .into_iter()
                .find(|meta| {
                    meta.kind == DocKind::Note && meta.extra.get("summaryPreview").is_none()
                })
                .unwrap()
        }) {
            for _ in 0..5 {
                let started = std::time::Instant::now();
                let _ = std::hint::black_box(legacy_doc_item(library.as_ref().unwrap(), &items));
                single_doc_ms.push(started.elapsed().as_secs_f64() * 1e3);
                let started = std::time::Instant::now();
                let _ = std::hint::black_box(load::doc_item(library.as_ref(), &items));
                single_cold_ms.push(started.elapsed().as_secs_f64() * 1e3);
            }
        }
        let legacy = median_ms(&mut legacy_ms);
        let cold = median_ms(&mut cold_ms);
        let warm = median_ms(&mut warm_ms);
        println!(
            "{}",
            serde_json::json!({
                "items": legacy_total,
                "legacy_scan_ms": legacy,
                "legacy_scan_samples_ms": legacy_ms,
                "catalog_cold_ms": cold,
                "catalog_cold_samples_ms": cold_ms,
                "catalog_warm_ms": warm,
                "catalog_warm_samples_ms": warm_ms,
                "catalog_warm_sync_ms": median_ms(&mut warm_sync_ms),
                "legacy_fingerprint_ms": median_ms(&mut legacy_fp_ms),
                "new_fingerprint_ms": median_ms(&mut fp_ms),
                "note_item_legacy_full_parse_ms": median_ms(&mut single_doc_ms),
                "note_item_streamed_ms": median_ms(&mut single_cold_ms),
            })
        );
    }

    #[test]
    fn stamps_change_when_a_file_changes_length_and_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.json");
        let before = Stamp::of(&file);
        assert!(before.is_none());
        std::fs::write(&file, "{}").unwrap();
        let first = Stamp::of(&file).unwrap();
        assert_eq!(first.len, 2);
        std::fs::write(&file, "{\"a\":1}").unwrap();
        let second = Stamp::of(&file).unwrap();
        assert_ne!(first, second);
    }
}
