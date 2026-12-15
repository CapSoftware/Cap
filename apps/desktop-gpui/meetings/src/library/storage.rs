//! Snapshot manifest + append-only meta log with group-committed fsyncs.
//!
//! Layout under `<root>/.meta/` (hidden from `doc_names()` because `.meta` is
//! not a valid id):
//! - `snapshot`: binary, versioned, full state as of `seq` and `generation`.
//! - `log`: sequence of CRC-protected frames (`generation`, `seq`, ops).
//! - `lock`: advisory cross-process writer lock.
//! - `deleted/`: staged document folders waiting for background removal.
//!
//! `save`/`write_payload` updates memory and queues an op; a flusher thread
//! writes one frame + one fsync per 25ms window (or on explicit `flush`).
//! Process crashes lose nothing already written to page cache; OS/power loss
//! can lose up to one 25ms window of queued ops that were not flushed by a
//! sync operation, `Library::flush`, or close. Structural operations
//! (create/trash/restore/move/delete/folder changes) flush synchronously.
//! Per-doc `doc.json` files remain a compatibility mirror, written
//! synchronously for structural/rename saves and materialized in the
//! background (or on flush/close) for bulk/autosave updates.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
#[cfg(not(unix))]
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::StopReason;
use crate::transcript::Source;

use super::{
    ATTACHMENTS_DIR, AUDIO_DIR, Attendee, AudioTrack, BrokenEntry, Cleaned, DAMAGED_DOC_FILE,
    DAMAGED_KEY, DOC_FILE, DocKind, DocMeta, EventSnapshot, LibraryError, ListFilter, Listing,
    MeetingDetails, Result, TRASH_RETENTION_DAYS, TrashFilter, is_valid_id, recover_meta_in,
};

const META_DIR: &str = ".meta";
const SNAPSHOT_FILE: &str = "snapshot";
const LOG_FILE: &str = "log";
const LOCK_FILE: &str = "lock";
const DELETED_DIR: &str = "deleted";
const SNAPSHOT_MAGIC: &[u8; 8] = b"CAPSNAP\0";
const SNAPSHOT_VERSION: u32 = 1;
const GROUP_WINDOW: Duration = Duration::from_millis(25);
const COMPACT_LOG_BYTES: u64 = 2 * 1024 * 1024;
const COMPACT_LOG_FRAMES: u32 = 4096;
const MAX_PENDING_OPS: usize = 4096;
const SMALL_LIB_VERIFY: usize = 256;
const VERIFY_INTERVAL: Duration = Duration::from_secs(5);
const MAX_FRAME_LEN: u32 = 256 * 1024 * 1024;

static STORE_REGISTRY: Mutex<Option<HashMap<PathBuf, Weak<Store>>>> = Mutex::new(None);
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
mod metrics {
    use std::cell::Cell;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub(crate) struct Counters {
        pub fsyncs: u64,
        pub doc_reads: u64,
        pub doc_writes: u64,
        pub doc_bytes: u64,
        pub log_appends: u64,
        pub log_fsyncs: u64,
        pub log_bytes: u64,
        pub snapshot_writes: u64,
        pub snapshot_bytes: u64,
        pub payload_writes: u64,
        pub payload_bytes: u64,
    }

    thread_local! {
        static COUNTERS: Cell<Counters> = const { Cell::new(Counters {
            fsyncs: 0,
            doc_reads: 0,
            doc_writes: 0,
            doc_bytes: 0,
            log_appends: 0,
            log_fsyncs: 0,
            log_bytes: 0,
            snapshot_writes: 0,
            snapshot_bytes: 0,
            payload_writes: 0,
            payload_bytes: 0,
        }) };
    }

    pub(super) fn update(f: impl FnOnce(&mut Counters)) {
        COUNTERS.with(|cell| {
            let mut counters = cell.get();
            f(&mut counters);
            cell.set(counters);
        });
    }

    pub(crate) fn reset() {
        update(|c| *c = Counters::default());
    }

    pub(crate) fn read() -> Counters {
        COUNTERS.with(Cell::get)
    }
}

#[cfg(test)]
pub(crate) fn reset_stats() {
    metrics::reset();
}

#[cfg(test)]
pub(crate) fn stats() -> metrics::Counters {
    metrics::read()
}

fn bump_fsync() {
    #[cfg(test)]
    metrics::update(|c| c.fsyncs += 1);
}

fn bump_doc_read(bytes: u64) {
    #[cfg(test)]
    metrics::update(|c| {
        c.doc_reads += 1;
        let _ = bytes;
    });
    #[cfg(not(test))]
    let _ = bytes;
}

fn bump_doc_write(bytes: u64) {
    #[cfg(test)]
    metrics::update(|c| {
        c.doc_writes += 1;
        c.doc_bytes += bytes;
    });
    #[cfg(not(test))]
    let _ = bytes;
}

fn bump_log_append(bytes: u64) {
    #[cfg(test)]
    metrics::update(|c| {
        c.log_appends += 1;
        c.log_bytes += bytes;
    });
    #[cfg(not(test))]
    let _ = bytes;
}

fn bump_log_fsync() {
    #[cfg(test)]
    metrics::update(|c| c.log_fsyncs += 1);
}

fn bump_snapshot_write(bytes: u64) {
    #[cfg(test)]
    metrics::update(|c| {
        c.snapshot_writes += 1;
        c.snapshot_bytes += bytes;
    });
    #[cfg(not(test))]
    let _ = bytes;
}

fn bump_payload_write(bytes: u64) {
    #[cfg(test)]
    metrics::update(|c| {
        c.payload_writes += 1;
        c.payload_bytes += bytes;
    });
    #[cfg(not(test))]
    let _ = bytes;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    len: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
    ino: u64,
}

impl FileStamp {
    fn from_metadata(meta: &Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                len: meta.len(),
                mtime: meta.mtime(),
                mtime_ns: meta.mtime_nsec(),
                ctime: meta.ctime(),
                ctime_ns: meta.ctime_nsec(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let (secs, nanos) = system_time_parts(meta.modified().ok());
            Self {
                len: meta.len(),
                mtime: secs,
                mtime_ns: i64::from(nanos),
                ctime: secs,
                ctime_ns: i64::from(nanos),
                ino: 0,
            }
        }
    }
}

#[cfg(not(unix))]
fn system_time_parts(time: Option<SystemTime>) -> (i64, u32) {
    match time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
        Some(d) => (d.as_secs() as i64, d.subsec_nanos()),
        None => (0, 0),
    }
}

fn stamp_path(path: &Path) -> io::Result<Option<FileStamp>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(FileStamp::from_metadata(&meta))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum BrokenKind {
    Missing,
    Json,
    Io,
}

impl BrokenKind {
    fn code(self) -> u8 {
        match self {
            BrokenKind::Missing => 0,
            BrokenKind::Json => 1,
            BrokenKind::Io => 2,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(BrokenKind::Missing),
            1 => Some(BrokenKind::Json),
            2 => Some(BrokenKind::Io),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
struct CachedDoc {
    meta: Arc<DocMeta>,
    stamp: Option<FileStamp>,
    dirty: bool,
    version: u64,
}

#[derive(Clone, Debug)]
struct CachedBroken {
    stamp: Option<FileStamp>,
    kind: BrokenKind,
    error: String,
}

#[derive(Clone)]
enum LogOp {
    Put {
        id: String,
        meta: Arc<DocMeta>,
        stamp: Option<FileStamp>,
        dirty: bool,
    },
    Remove {
        id: String,
    },
    Broken {
        id: String,
        stamp: Option<FileStamp>,
        kind: BrokenKind,
        error: String,
    },
    Payload {
        id: String,
        file: String,
        data: String,
    },
}

struct LogFrame {
    generation: u64,
    seq: u64,
    ops: Vec<LogOp>,
}

struct Paths {
    root: PathBuf,
    meta: PathBuf,
    snapshot: PathBuf,
    log: PathBuf,
    lock: PathBuf,
    deleted: PathBuf,
}

impl Paths {
    fn new(root: PathBuf) -> Self {
        let meta = root.join(META_DIR);
        let snapshot = meta.join(SNAPSHOT_FILE);
        let log = meta.join(LOG_FILE);
        let lock = meta.join(LOCK_FILE);
        let deleted = meta.join(DELETED_DIR);
        Self {
            root,
            meta,
            snapshot,
            log,
            lock,
            deleted,
        }
    }
}

struct State {
    entries: HashMap<String, CachedDoc>,
    broken: HashMap<String, CachedBroken>,
    snapshot_stamp: Option<FileStamp>,
    root_stamp: Option<FileStamp>,
    generation: u64,
    last_seq: u64,
    log_pos: u64,
    log_seen_len: u64,
    log_stale_only: bool,
    log_frames: u32,
    next_version: u64,
    pending_ops: Vec<LogOp>,
    dirty_docs: BTreeSet<String>,
    order: Vec<String>,
    order_dirty: bool,
    pending_payloads: HashMap<PathBuf, (String, u64)>,
    pending_payload_paths: HashSet<PathBuf>,
    staged_deletes: VecDeque<PathBuf>,
    last_verify: Instant,
    snapshot_dirty: bool,
    snapshot_preserve: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            broken: HashMap::new(),
            snapshot_stamp: None,
            root_stamp: None,
            generation: 1,
            last_seq: 0,
            log_pos: 0,
            log_seen_len: 0,
            log_stale_only: false,
            log_frames: 0,
            next_version: 1,
            pending_ops: Vec::new(),
            dirty_docs: BTreeSet::new(),
            order: Vec::new(),
            order_dirty: true,
            pending_payloads: HashMap::new(),
            pending_payload_paths: HashSet::new(),
            staged_deletes: VecDeque::new(),
            last_verify: Instant::now(),
            snapshot_dirty: false,
            snapshot_preserve: false,
        }
    }
}

impl State {
    fn next_version(&mut self) -> u64 {
        self.order_dirty = true;
        let v = self.next_version;
        self.next_version = self.next_version.wrapping_add(1);
        v
    }

    fn queue_op(&mut self, op: LogOp) {
        self.pending_ops.push(op);
    }
}

struct Inner {
    paths: Paths,
    state: Mutex<State>,
    cv: Condvar,
    mirror_lock: Mutex<()>,
    stop: AtomicBool,
    #[cfg(test)]
    paused: AtomicBool,
    #[cfg(test)]
    skip_flush_on_drop: AtomicBool,
}

pub(crate) struct Store {
    root: PathBuf,
    root_id: Option<(u64, u64)>,
    inner: Arc<Inner>,
    flusher: Mutex<Option<JoinHandle<()>>>,
    legacy_only: AtomicBool,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("root", &self.root)
            .field("legacy_only", &self.legacy_only.load(Ordering::Relaxed))
            .finish()
    }
}

pub(crate) fn flush_all_stores() {
    let stores = active_stores();
    for store in stores {
        let _ = store.flush_all();
    }
}

fn active_stores() -> Vec<Arc<Store>> {
    let Ok(mut registry) = STORE_REGISTRY.lock() else {
        return Vec::new();
    };
    registry.get_or_insert_with(HashMap::new);
    let Some(map) = registry.as_mut() else {
        return Vec::new();
    };
    let mut stores = Vec::new();
    map.retain(|_, weak| {
        if let Some(store) = weak.upgrade() {
            stores.push(store);
            true
        } else {
            false
        }
    });
    stores
}

fn root_identity(root: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::metadata(root).ok()?;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        None
    }
}

impl Store {
    pub(crate) fn open(root: &Path) -> Result<Arc<Store>> {
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let id = root_identity(&canonical);
        let mut registry = STORE_REGISTRY
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let map = registry.get_or_insert_with(HashMap::new);
        if let Some(existing) = map.get(&canonical).and_then(Weak::upgrade)
            && existing.root_id == id
        {
            return Ok(existing);
        }
        let store = Arc::new(Self::create(canonical.clone(), id)?);
        map.insert(canonical, Arc::downgrade(&store));
        Ok(store)
    }

    #[cfg(test)]
    pub(crate) fn open_isolated(root: &Path) -> Result<Arc<Store>> {
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let id = root_identity(&canonical);
        Ok(Arc::new(Self::create(canonical, id)?))
    }

    fn create(canonical: PathBuf, root_id: Option<(u64, u64)>) -> Result<Self> {
        let paths = Paths::new(canonical.clone());
        fs::create_dir_all(&paths.meta)?;
        fs::create_dir_all(&paths.deleted)?;
        let legacy_only = detect_unsupported_snapshot(&paths.snapshot);
        let inner = Arc::new(Inner {
            paths,
            state: Mutex::new(State::default()),
            cv: Condvar::new(),
            mirror_lock: Mutex::new(()),
            stop: AtomicBool::new(false),
            #[cfg(test)]
            paused: AtomicBool::new(false),
            #[cfg(test)]
            skip_flush_on_drop: AtomicBool::new(false),
        });
        let store = Self {
            root: canonical,
            root_id,
            inner,
            flusher: Mutex::new(None),
            legacy_only: AtomicBool::new(legacy_only),
        };
        if !legacy_only {
            store.initialize()?;
        }
        let weak = Arc::downgrade(&store.inner);
        let handle = thread::Builder::new()
            .name("cap-library-store".into())
            .spawn(move || flusher_loop(weak))
            .ok();
        *store.flusher.lock().unwrap_or_else(PoisonError::into_inner) = handle;
        Ok(store)
    }

    fn initialize(&self) -> Result<()> {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let paths = &self.inner.paths;
        let snap_stamp = stamp_path(&paths.snapshot)?;
        let mut loaded_snapshot = false;
        if let Some(stamp) = snap_stamp.clone() {
            match fs::read(&paths.snapshot) {
                Ok(bytes) => {
                    let mut decoded = decode_snapshot(&bytes);
                    if decoded.is_none() && is_unsupported_snapshot(&bytes) {
                        state.snapshot_preserve = true;
                    }
                    if let Some(snap) = decoded.take() {
                        apply_snapshot(&mut state, snap);
                        state.snapshot_stamp = Some(stamp);
                        loaded_snapshot = true;
                    }
                }
                Err(_) => {
                    if is_unsupported_snapshot_file(&paths.snapshot) {
                        state.snapshot_preserve = true;
                    }
                }
            }
        }
        if !loaded_snapshot && !state.snapshot_preserve {
            legacy_scan_locked(&self.inner.paths, &mut state)?;
            state.generation = 1;
            state.last_seq = 0;
            state.log_pos = 0;
            state.log_seen_len = 0;
            state.snapshot_stamp = None;
        }
        read_log_locked(&self.inner.paths, &mut state, true)?;
        let current_root = stamp_path(&paths.root)?;
        if state.root_stamp != current_root {
            reconcile_root_locked(&self.inner.paths, &mut state)?;
        }
        let total = state.entries.len() + state.broken.len();
        if !state.snapshot_preserve && !loaded_snapshot && total > 0 {
            state.snapshot_dirty = true;
        }
        if !state.snapshot_preserve && (state.snapshot_dirty || !state.pending_ops.is_empty()) {
            flush_log_locked(&self.inner.paths, &mut state)?;
        }
        let _ = total;
        drop(state);
        Ok(())
    }

    fn check_legacy(&self) -> bool {
        self.legacy_only.load(Ordering::SeqCst)
    }

    pub(crate) fn save_meta(&self, meta: &DocMeta) -> Result<()> {
        if !is_valid_id(&meta.id) {
            return Err(LibraryError::InvalidId(meta.id.clone()));
        }
        if self.check_legacy() {
            return legacy_save(&self.root, meta);
        }
        let dir = self.root.join(&meta.id);
        let doc_path = dir.join(DOC_FILE);
        let damaged = meta.extra.contains_key(DAMAGED_KEY);
        let stored: Arc<DocMeta> = if damaged {
            let mut clean = meta.clone();
            clean.extra.remove(DAMAGED_KEY);
            Arc::new(clean)
        } else {
            Arc::new(meta.clone())
        };
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let prev = state.entries.get(&meta.id).cloned();
        let mirror_now = match &prev {
            Some(old) => mirror_now(old.meta.as_ref(), stored.as_ref()) || damaged,
            None => true,
        };
        let sync_mirror = match &prev {
            None => true,
            Some(_) => mirror_now,
        };
        if prev.is_none() {
            fs::create_dir_all(&dir)?;
        }
        let (stamp, dirty) = if sync_mirror {
            if damaged {
                let kept = dir.join(DAMAGED_DOC_FILE);
                if doc_path.exists() && !kept.exists() {
                    fs::copy(&doc_path, &kept)?;
                }
            }
            write_doc_mirror(&dir, stored.as_ref())?;
            let stamp = stamp_path(&doc_path)?;
            (stamp, false)
        } else {
            (prev.as_ref().and_then(|old| old.stamp.clone()), true)
        };
        let version = state.next_version();
        state.entries.insert(
            meta.id.clone(),
            CachedDoc {
                meta: stored.clone(),
                stamp: stamp.clone(),
                dirty,
                version,
            },
        );
        state.broken.remove(&meta.id);
        if dirty {
            state.dirty_docs.insert(meta.id.clone());
        } else {
            state.dirty_docs.remove(&meta.id);
        }
        if prev.is_none() {
            state.root_stamp = stamp_path(&self.root)?;
        }
        state.queue_op(LogOp::Put {
            id: meta.id.clone(),
            meta: stored,
            stamp,
            dirty,
        });
        let many = state.pending_ops.len() >= MAX_PENDING_OPS;
        drop(state);
        if many {
            self.flush_log()?;
        }
        Ok(())
    }

    pub(crate) fn load_meta(&self, id: &str) -> Result<DocMeta> {
        if !is_valid_id(id) {
            return Err(LibraryError::InvalidId(id.to_string()));
        }
        if self.check_legacy() {
            return legacy_load(&self.root, id);
        }
        let dir = self.root.join(id);
        let doc_path = dir.join(DOC_FILE);
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sync_disk_locked(&self.inner.paths, &mut state)?;
        let current_stamp = stamp_path(&doc_path).ok().flatten();
        if let Some(entry) = state.entries.get(id).cloned() {
            if entry.stamp == current_stamp {
                return Ok(entry.meta.as_ref().clone());
            }
            if entry.dirty {
                state.dirty_docs.insert(id.to_string());
                return Ok(entry.meta.as_ref().clone());
            }
        }
        match read_doc_from_disk(&dir, id) {
            Ok((meta, stamp)) => {
                if let Some(old) = state.entries.get_mut(id)
                    && old.dirty
                    && old.meta.as_ref() == &meta
                {
                    old.stamp = Some(stamp);
                    old.dirty = false;
                    state.dirty_docs.remove(id);
                    return Ok(meta);
                }
                let version = state.next_version();
                state.entries.insert(
                    id.to_string(),
                    CachedDoc {
                        meta: Arc::new(meta.clone()),
                        stamp: Some(stamp.clone()),
                        dirty: false,
                        version,
                    },
                );
                state.broken.remove(id);
                state.dirty_docs.remove(id);
                state.queue_op(LogOp::Put {
                    id: id.to_string(),
                    meta: Arc::new(meta.clone()),
                    stamp: Some(stamp),
                    dirty: false,
                });
                Ok(meta)
            }
            Err(error) => {
                let stamp = current_stamp;
                let (kind, message) = broken_from_error(&error);
                if dir.is_dir() {
                    state.entries.remove(id);
                    state.dirty_docs.remove(id);
                    state.broken.insert(
                        id.to_string(),
                        CachedBroken {
                            stamp: stamp.clone(),
                            kind,
                            error: message.clone(),
                        },
                    );
                    state.queue_op(LogOp::Broken {
                        id: id.to_string(),
                        stamp,
                        kind,
                        error: message,
                    });
                } else {
                    state.entries.remove(id);
                    state.broken.remove(id);
                    state.dirty_docs.remove(id);
                    state.queue_op(LogOp::Remove { id: id.to_string() });
                }
                Err(error)
            }
        }
    }

    fn refresh(&self, force_verify: bool) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sync_disk_locked(&self.inner.paths, &mut state)?;
        let current_root = stamp_path(&self.inner.paths.root)?;
        if state.root_stamp != current_root {
            reconcile_root_locked(&self.inner.paths, &mut state)?;
        }
        let total = state.entries.len() + state.broken.len();
        if force_verify || total <= SMALL_LIB_VERIFY {
            verify_legacy_locked(&self.inner.paths, &mut state)?;
            state.last_verify = Instant::now();
        }
        if state.pending_ops.len() > MAX_PENDING_OPS {
            flush_log_locked(&self.inner.paths, &mut state)?;
        }
        Ok(())
    }

    pub(crate) fn list(&self, filter: &ListFilter) -> Result<Listing> {
        if self.check_legacy() {
            return legacy_list(&self.root, filter);
        }
        self.refresh(false)?;
        let has_pending_payloads = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            !state.pending_payloads.is_empty()
        };
        if has_pending_payloads {
            let _ = self.inner.materialize_payloads(None);
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ensure_order(&mut state);
        let mut listing = Listing::default();
        listing.docs.reserve(state.entries.len());
        for id in &state.order {
            if let Some(doc) = state.entries.get(id)
                && filter.matches(&doc.meta)
            {
                listing.docs.push(doc.meta.as_ref().clone());
            }
        }
        for (name, broken) in &state.broken {
            listing.broken.push(BrokenEntry {
                name: name.clone(),
                error: broken.error.clone(),
            });
        }
        drop(state);
        listing.broken.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(listing)
    }

    pub(crate) fn list_or_recover(&self, filter: &ListFilter) -> Result<Listing> {
        if self.check_legacy() {
            let mut listing = legacy_list(&self.root, filter)?;
            let broken = std::mem::take(&mut listing.broken);
            for entry in broken {
                let dir = self.root.join(&entry.name);
                if !dir.is_dir() {
                    continue;
                }
                let meta = recover_meta_in(&dir, &entry.name);
                if filter.matches(&meta) {
                    listing.docs.push(meta);
                }
            }
            listing
                .docs
                .sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
            return Ok(listing);
        }
        self.refresh(false)?;
        let has_pending_payloads = {
            let state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            !state.pending_payloads.is_empty()
        };
        if has_pending_payloads {
            let _ = self.inner.materialize_payloads(None);
        }
        let (mut listing, json_broken) = {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            ensure_order(&mut state);
            let mut listing = Listing::default();
            listing.docs.reserve(state.entries.len());
            for id in &state.order {
                if let Some(doc) = state.entries.get(id)
                    && filter.matches(&doc.meta)
                {
                    listing.docs.push(doc.meta.as_ref().clone());
                }
            }
            let json_broken: Vec<String> = state
                .broken
                .iter()
                .filter(|(_, b)| b.kind == BrokenKind::Json)
                .map(|(id, _)| id.clone())
                .collect();
            (listing, json_broken)
        };
        for id in json_broken {
            let dir = self.root.join(&id);
            if dir.is_dir() {
                let meta = recover_meta_in(&dir, &id);
                if filter.matches(&meta) {
                    listing.docs.push(meta);
                }
            }
        }
        listing
            .docs
            .sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
        Ok(listing)
    }

    pub(crate) fn write_payload(&self, id: &str, file: &str, json: &str) -> Result<()> {
        serde_json::from_str::<serde::de::IgnoredAny>(json)?;
        if !is_valid_id(id) {
            return Err(LibraryError::InvalidId(id.to_string()));
        }
        let dir = self.root.join(id);
        if !dir.join(DOC_FILE).exists() {
            return Err(LibraryError::NotFound(id.to_string()));
        }
        if self.check_legacy() {
            super::atomic_write(&dir.join(file), json.as_bytes())?;
            bump_payload_write(json.len() as u64);
            return Ok(());
        }
        let path = dir.join(file);
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let version = state.next_version();
        state
            .pending_payloads
            .insert(path.clone(), (json.to_string(), version));
        state.pending_payload_paths.insert(path);
        bump_payload_write(json.len() as u64);
        state.queue_op(LogOp::Payload {
            id: id.to_string(),
            file: file.to_string(),
            data: json.to_string(),
        });
        let many = state.pending_ops.len() >= MAX_PENDING_OPS;
        drop(state);
        if many {
            self.flush_log()?;
        }
        Ok(())
    }

    pub(crate) fn read_payload(&self, id: &str, file: &str) -> Result<Option<String>> {
        if !is_valid_id(id) {
            return Err(LibraryError::InvalidId(id.to_string()));
        }
        let path = self.root.join(id).join(file);
        if !self.check_legacy() {
            let pending = {
                let state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                state
                    .pending_payloads
                    .get(&path)
                    .map(|(data, _)| data.clone())
            };
            if let Some(data) = pending {
                return Ok(Some(data));
            }
        }
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn delete_permanently(&self, id: &str) -> Result<()> {
        if !is_valid_id(id) {
            return Err(LibraryError::InvalidId(id.to_string()));
        }
        if self.check_legacy() {
            let dir = self.root.join(id);
            return match fs::remove_dir_all(&dir) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            };
        }
        let dir = self.root.join(id);
        let removed = self.remove_doc_dir(&dir)?;
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.entries.remove(id);
            state.broken.remove(id);
            state.dirty_docs.remove(id);
            if removed {
                state.queue_op(LogOp::Remove { id: id.to_string() });
            }
            state.root_stamp = stamp_path(&self.root)?;
        }
        self.flush_log()?;
        Ok(())
    }

    fn remove_doc_dir(&self, dir: &Path) -> Result<bool> {
        self.remove_staged_or_sync(dir, "doc")
    }

    fn remove_staged_or_sync(&self, dir: &Path, tag: &str) -> Result<bool> {
        let exists = dir.is_dir();
        if !exists {
            return Ok(false);
        }
        if tree_has_readonly_dir(dir) {
            match fs::remove_dir_all(dir) {
                Ok(()) => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
                Err(e) => return Err(e.into()),
            }
        }
        let name = format!(
            "{tag}-{}-{}-{}",
            dir.file_name().and_then(|n| n.to_str()).unwrap_or("dir"),
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let staged = self.inner.paths.deleted.join(name);
        match fs::rename(dir, &staged) {
            Ok(()) => {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                state.staged_deletes.push_back(staged);
                Ok(true)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
            Err(e) => {
                let _ = fs::create_dir_all(&self.inner.paths.deleted);
                match fs::remove_dir_all(dir) {
                    Ok(()) => Ok(true),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
                    Err(_) => Err(e.into()),
                }
            }
        }
    }

    pub(crate) fn purge_trash_claimed<G>(
        &self,
        now: DateTime<Utc>,
        claim: impl Fn(&DocMeta) -> Option<G>,
    ) -> Result<Cleaned> {
        if self.check_legacy() {
            let listing = legacy_list(
                &self.root,
                &ListFilter {
                    trash: TrashFilter::Only,
                    ..ListFilter::default()
                },
            )?;
            let mut purged = Cleaned::default();
            for meta in listing.docs {
                let Some(_claim) = claim(&meta) else {
                    continue;
                };
                let expired = meta
                    .trashed_at
                    .is_some_and(|t| (now - t).num_days() >= TRASH_RETENTION_DAYS);
                if !expired {
                    continue;
                }
                match self.delete_permanently(&meta.id) {
                    Ok(()) => purged.done.push(meta.id),
                    Err(error) => purged.failed.push((meta.id, error.to_string())),
                }
            }
            return Ok(purged);
        }
        let listing = self.list(&ListFilter {
            trash: TrashFilter::Only,
            ..ListFilter::default()
        })?;
        let mut purged = Cleaned::default();
        let mut removed_any = false;
        for meta in listing.docs {
            let Some(_claim) = claim(&meta) else {
                continue;
            };
            let expired = meta
                .trashed_at
                .is_some_and(|t| (now - t).num_days() >= TRASH_RETENTION_DAYS);
            if !expired {
                continue;
            }
            let dir = self.root.join(&meta.id);
            match self.remove_doc_dir(&dir) {
                Ok(removed) => {
                    {
                        let mut state = self
                            .inner
                            .state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        state.entries.remove(&meta.id);
                        state.broken.remove(&meta.id);
                        state.dirty_docs.remove(&meta.id);
                        if removed {
                            state.queue_op(LogOp::Remove {
                                id: meta.id.clone(),
                            });
                        }
                    }
                    removed_any = true;
                    purged.done.push(meta.id);
                }
                Err(error) => purged.failed.push((meta.id, error.to_string())),
            }
        }
        if removed_any {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.root_stamp = stamp_path(&self.root)?;
            drop(state);
            self.flush_log()?;
        }
        Ok(purged)
    }

    pub(crate) fn sweep_audio_claimed<G>(
        &self,
        now: DateTime<Utc>,
        retention_days: u32,
        claim: impl Fn(&DocMeta) -> Option<G>,
    ) -> Result<Cleaned> {
        if self.check_legacy() {
            let listing = legacy_list(
                &self.root,
                &ListFilter {
                    kind: Some(DocKind::Meeting),
                    trash: TrashFilter::Include,
                    folder_id: None,
                },
            )?;
            let mut swept = Cleaned::default();
            for meta in listing.docs {
                let Some(_claim) = claim(&meta) else {
                    continue;
                };
                let Some(meeting) = meta.meeting.as_ref() else {
                    continue;
                };
                let Some(ended_at) = meeting.ended_at else {
                    continue;
                };
                if (now - ended_at).num_days() < i64::from(retention_days) {
                    continue;
                }
                let audio_dir = match self.audio_dir_path(&meta.id) {
                    Ok(dir) => dir,
                    Err(error) => {
                        swept.failed.push((meta.id, error.to_string()));
                        continue;
                    }
                };
                let had_dir = audio_dir.exists();
                if !had_dir && meeting.audio.is_empty() {
                    continue;
                }
                if had_dir && let Err(error) = fs::remove_dir_all(&audio_dir) {
                    swept.failed.push((meta.id, error.to_string()));
                    continue;
                }
                let _lock = super::lock_meta();
                let saved = legacy_load(&self.root, &meta.id).and_then(|mut meta| {
                    if let Some(meeting) = meta.meeting.as_mut() {
                        meeting.audio.clear();
                    }
                    legacy_save(&self.root, &meta)
                });
                match saved {
                    Ok(()) => swept.done.push(meta.id),
                    Err(error) => swept.failed.push((meta.id, error.to_string())),
                }
            }
            return Ok(swept);
        }
        let listing = self.list(&ListFilter {
            kind: Some(DocKind::Meeting),
            trash: TrashFilter::Include,
            folder_id: None,
        })?;
        let mut swept = Cleaned::default();
        let mut changed_any = false;
        for meta in listing.docs {
            let Some(_claim) = claim(&meta) else {
                continue;
            };
            let Some(meeting) = meta.meeting.as_ref() else {
                continue;
            };
            let Some(ended_at) = meeting.ended_at else {
                continue;
            };
            if (now - ended_at).num_days() < i64::from(retention_days) {
                continue;
            }
            let audio_dir = match self.audio_dir_path(&meta.id) {
                Ok(dir) => dir,
                Err(error) => {
                    swept.failed.push((meta.id, error.to_string()));
                    continue;
                }
            };
            let had_dir = audio_dir.exists();
            if !had_dir && meeting.audio.is_empty() {
                continue;
            }
            if had_dir && let Err(error) = self.remove_staged_or_sync(&audio_dir, "audio") {
                swept.failed.push((meta.id, error.to_string()));
                continue;
            }
            let changed = {
                let mut state = self
                    .inner
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let version = state.next_version();
                let updated = match state.entries.get_mut(&meta.id) {
                    Some(entry) => {
                        let inner = Arc::make_mut(&mut entry.meta);
                        if let Some(meeting) = inner.meeting.as_mut() {
                            meeting.audio.clear();
                        }
                        entry.dirty = true;
                        entry.version = version;
                        Some((entry.meta.clone(), entry.stamp.clone()))
                    }
                    None => None,
                };
                let changed = updated.is_some();
                if let Some((meta_arc, stamp)) = updated {
                    state.dirty_docs.insert(meta.id.clone());
                    state.queue_op(LogOp::Put {
                        id: meta.id.clone(),
                        meta: meta_arc,
                        stamp,
                        dirty: true,
                    });
                }
                changed
            };
            if changed {
                changed_any = true;
                swept.done.push(meta.id);
            }
        }
        if changed_any {
            self.flush_log()?;
        }
        Ok(swept)
    }

    fn audio_dir_path(&self, id: &str) -> Result<PathBuf> {
        if !is_valid_id(id) {
            return Err(LibraryError::InvalidId(id.to_string()));
        }
        Ok(self.root.join(id).join(super::AUDIO_DIR))
    }

    pub(crate) fn clear_folder(
        &self,
        folder_id: &str,
        parent_id: Option<&str>,
    ) -> Result<Vec<String>> {
        if self.check_legacy() {
            let listing = legacy_list(
                &self.root,
                &ListFilter {
                    trash: TrashFilter::Include,
                    folder_id: Some(folder_id.to_string()),
                    ..ListFilter::default()
                },
            )?;
            let mut moved = Vec::new();
            for listed in listing.docs {
                let _lock = super::lock_meta();
                let mut meta = match legacy_load(&self.root, &listed.id) {
                    Ok(meta) if meta.folder_id.as_deref() == Some(folder_id) => meta,
                    Ok(_) | Err(LibraryError::NotFound(_)) => continue,
                    Err(error) => return Err(error),
                };
                meta.folder_id = parent_id.map(str::to_string);
                legacy_save(&self.root, &meta)?;
                moved.push(meta.id);
            }
            return Ok(moved);
        }
        self.refresh(false)?;
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut matched: Vec<(String, DateTime<Utc>)> = state
            .entries
            .iter()
            .filter(|(_, entry)| entry.meta.folder_id.as_deref() == Some(folder_id))
            .map(|(id, entry)| (id.clone(), entry.meta.sort_time()))
            .collect();
        matched.sort_by(|a, b| b.1.cmp(&a.1).then(b.0.cmp(&a.0)));
        let mut moved = Vec::with_capacity(matched.len());
        for (id, _) in matched {
            let version = state.next_version();
            let queued = if let Some(entry) = state.entries.get_mut(&id) {
                let meta = Arc::make_mut(&mut entry.meta);
                meta.folder_id = parent_id.map(str::to_string);
                meta.updated_at = Utc::now();
                entry.dirty = true;
                entry.version = version;
                Some((entry.meta.clone(), entry.stamp.clone()))
            } else {
                None
            };
            if let Some((meta, stamp)) = queued {
                state.dirty_docs.insert(id.clone());
                state.queue_op(LogOp::Put {
                    id: id.clone(),
                    meta,
                    stamp,
                    dirty: true,
                });
                moved.push(id);
            }
        }
        state.root_stamp = stamp_path(&self.root)?;
        drop(state);
        self.flush_log()?;
        Ok(moved)
    }

    pub(crate) fn flush_log(&self) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        flush_log_locked(&self.inner.paths, &mut state)
    }

    pub(crate) fn flush_all(&self) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        self.flush_log()?;
        self.inner.materialize_dirty(None)?;
        self.inner.materialize_payloads(None)?;
        self.flush_log()?;
        self.inner.process_staged_deletes(None);
        Ok(())
    }

    pub(crate) fn flush_pending_payloads(&self) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        self.inner.materialize_payloads(None)
    }

    pub(crate) fn verify_disk(&self) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sync_disk_locked(&self.inner.paths, &mut state)?;
        let current_root = stamp_path(&self.inner.paths.root)?;
        if state.root_stamp != current_root {
            reconcile_root_locked(&self.inner.paths, &mut state)?;
        }
        verify_legacy_locked(&self.inner.paths, &mut state)?;
        state.last_verify = Instant::now();
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn set_paused(&self, paused: bool) {
        self.inner.paused.store(paused, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn simulate_crash(&self) {
        self.inner.paused.store(true, Ordering::SeqCst);
        self.inner.skip_flush_on_drop.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn compact_now(&self) -> Result<()> {
        if self.check_legacy() {
            return Ok(());
        }
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sync_disk_locked(&self.inner.paths, &mut state)?;
        if !state.pending_ops.is_empty() {
            flush_log_locked(&self.inner.paths, &mut state)?;
        }
        state.snapshot_dirty = true;
        flush_log_locked(&self.inner.paths, &mut state)
    }
}

impl Inner {
    fn materialize_dirty(&self, limit: Option<usize>) -> Result<()> {
        let Ok(_mirror) = self.mirror_lock.lock() else {
            return Ok(());
        };
        loop {
            let batch: Vec<(String, DocMeta, u64)> = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let ids: Vec<String> = match limit {
                    Some(n) => state.dirty_docs.iter().take(n).cloned().collect(),
                    None => state.dirty_docs.iter().cloned().collect(),
                };
                let mut batch = Vec::new();
                for id in ids {
                    match state.entries.get(&id) {
                        Some(entry) if entry.dirty => {
                            batch.push((id, entry.meta.as_ref().clone(), entry.version));
                        }
                        _ => {
                            state.dirty_docs.remove(&id);
                        }
                    }
                }
                batch
            };
            if batch.is_empty() {
                break;
            }
            for (id, meta, version) in &batch {
                let dir = self.paths.root.join(id);
                let result = write_doc_mirror(&dir, meta);
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                match result {
                    Ok(_) => {
                        let stamp = stamp_path(&dir.join(DOC_FILE)).ok().flatten();
                        if let Some(entry) = state.entries.get_mut(id) {
                            entry.stamp = stamp;
                            if entry.version == *version {
                                entry.dirty = false;
                                state.dirty_docs.remove(id);
                            }
                        } else {
                            state.dirty_docs.remove(id);
                        }
                    }
                    Err(_) => {
                        state.dirty_docs.remove(id);
                    }
                }
            }
            if limit.is_some() {
                break;
            }
        }
        Ok(())
    }

    fn materialize_payloads(&self, limit: Option<usize>) -> Result<()> {
        let Ok(_mirror) = self.mirror_lock.lock() else {
            return Ok(());
        };
        loop {
            let batch: Vec<(PathBuf, String, u64)> = {
                let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let mut batch: Vec<(PathBuf, String, u64)> = state
                    .pending_payloads
                    .iter()
                    .map(|(path, (data, version))| (path.clone(), data.clone(), *version))
                    .collect();
                batch.sort_by(|a, b| a.0.cmp(&b.0));
                if let Some(n) = limit {
                    batch.truncate(n);
                }
                batch
            };
            if batch.is_empty() {
                break;
            }
            for (path, data, version) in &batch {
                if path.parent().is_some_and(Path::is_dir) {
                    let _ = super::atomic_write_mirror(path, data.as_bytes());
                }
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state
                    .pending_payloads
                    .get(path)
                    .is_some_and(|(_, current)| current == version)
                {
                    state.pending_payloads.remove(path);
                }
            }
            if limit.is_some() {
                break;
            }
        }
        Ok(())
    }

    fn process_staged_deletes(&self, limit: Option<usize>) {
        loop {
            let batch: Vec<PathBuf> = {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                let mut batch = Vec::new();
                match limit {
                    Some(n) => {
                        for _ in 0..n {
                            if let Some(path) = state.staged_deletes.pop_front() {
                                batch.push(path);
                            } else {
                                break;
                            }
                        }
                    }
                    None => batch.extend(state.staged_deletes.drain(..)),
                }
                batch
            };
            if batch.is_empty() {
                break;
            }
            for path in batch {
                let _ = fs::remove_dir_all(&path);
            }
            if limit.is_some() {
                break;
            }
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        self.inner.cv.notify_all();
        if let Some(handle) = self
            .flusher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
        #[cfg(test)]
        if self.inner.skip_flush_on_drop.load(Ordering::SeqCst) {
            return;
        }
        let _ = self.flush_all();
    }
}

fn flusher_loop(weak: Weak<Inner>) {
    loop {
        let Some(inner) = weak.upgrade() else {
            break;
        };
        {
            let guard = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok((guard, _)) = inner.cv.wait_timeout(guard, GROUP_WINDOW) else {
                break;
            };
            if inner.stop.load(Ordering::SeqCst) {
                break;
            }
            #[cfg(test)]
            if inner.paused.load(Ordering::SeqCst) {
                continue;
            }
            let has_work = !guard.pending_ops.is_empty()
                || guard.snapshot_dirty
                || !guard.dirty_docs.is_empty()
                || !guard.staged_deletes.is_empty()
                || (guard.entries.len() + guard.broken.len() > SMALL_LIB_VERIFY
                    && guard.last_verify.elapsed() >= VERIFY_INTERVAL);
            if !has_work {
                continue;
            }
            drop(guard);
        }
        let mirror_free = match inner.mirror_lock.try_lock() {
            Ok(guard) => {
                drop(guard);
                true
            }
            Err(_) => false,
        };
        if mirror_free {
            let _ = inner.materialize_dirty(Some(256));
            let _ = inner.materialize_payloads(Some(256));
        }
        let mut state = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = flush_log_locked(&inner.paths, &mut state);
        if state.entries.len() + state.broken.len() > SMALL_LIB_VERIFY
            && state.last_verify.elapsed() >= VERIFY_INTERVAL
        {
            let _ = verify_legacy_locked(&inner.paths, &mut state);
            state.last_verify = Instant::now();
        }
        drop(state);
        inner.process_staged_deletes(Some(64));
    }
}

fn mirror_now(old: &DocMeta, new: &DocMeta) -> bool {
    old.id != new.id
        || old.kind != new.kind
        || old.title_is_auto != new.title_is_auto
        || old.created_at != new.created_at
        || old.folder_id != new.folder_id
        || old.pinned != new.pinned
        || old.trashed_at != new.trashed_at
        || old.template_id != new.template_id
        || old.meeting.is_some() != new.meeting.is_some()
}

fn write_doc_mirror(dir: &Path, meta: &DocMeta) -> Result<usize> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let path = dir.join(DOC_FILE);
    let bytes = if meta.extra.contains_key(DAMAGED_KEY) {
        let kept = dir.join(DAMAGED_DOC_FILE);
        if path.exists() && !kept.exists() {
            fs::copy(&path, &kept)?;
        }
        let mut clean = meta.clone();
        clean.extra.remove(DAMAGED_KEY);
        serde_json::to_vec_pretty(&clean)?
    } else {
        serde_json::to_vec_pretty(meta)?
    };
    super::atomic_write_mirror(&path, &bytes)?;
    bump_doc_write(bytes.len() as u64);
    Ok(bytes.len())
}

fn read_doc_from_disk(dir: &Path, id: &str) -> Result<(DocMeta, FileStamp)> {
    let path = dir.join(DOC_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(LibraryError::NotFound(id.to_string()));
        }
        Err(e) => return Err(e.into()),
    };
    bump_doc_read(bytes.len() as u64);
    let mut meta: DocMeta = serde_json::from_slice(&bytes)?;
    meta.id = id.to_string();
    let stamp = stamp_path(&path)?.ok_or_else(|| {
        LibraryError::Io(io::Error::new(io::ErrorKind::NotFound, "doc.json gone"))
    })?;
    Ok((meta, stamp))
}

fn broken_from_error(error: &LibraryError) -> (BrokenKind, String) {
    match error {
        LibraryError::Json(_) => (BrokenKind::Json, error.to_string()),
        LibraryError::NotFound(_) => (BrokenKind::Missing, error.to_string()),
        _ => (BrokenKind::Io, error.to_string()),
    }
}

fn scan_root_ids(root: &Path) -> io::Result<Vec<String>> {
    let mut ids: Vec<String> = fs::read_dir(root)?
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_valid_id(name))
        .collect();
    ids.sort();
    Ok(ids)
}

fn legacy_scan_locked(paths: &Paths, state: &mut State) -> Result<()> {
    state.entries.clear();
    state.broken.clear();
    state.dirty_docs.clear();
    for id in scan_root_ids(&paths.root)? {
        let dir = paths.root.join(&id);
        match read_doc_from_disk(&dir, &id) {
            Ok((meta, stamp)) => {
                let version = state.next_version();
                state.entries.insert(
                    id,
                    CachedDoc {
                        meta: Arc::new(meta),
                        stamp: Some(stamp),
                        dirty: false,
                        version,
                    },
                );
            }
            Err(error) => {
                let stamp = stamp_path(&dir.join(DOC_FILE)).ok().flatten();
                let (kind, message) = broken_from_error(&error);
                state.broken.insert(
                    id,
                    CachedBroken {
                        stamp,
                        kind,
                        error: message,
                    },
                );
            }
        }
    }
    state.root_stamp = stamp_path(&paths.root)?;
    Ok(())
}

fn reconcile_root_locked(paths: &Paths, state: &mut State) -> Result<()> {
    let current = scan_root_ids(&paths.root)?;
    let current_set: HashSet<&str> = current.iter().map(String::as_str).collect();
    let known: Vec<String> = state
        .entries
        .keys()
        .chain(state.broken.keys())
        .cloned()
        .collect();
    let known_set: HashSet<&str> = known.iter().map(String::as_str).collect();
    for id in &current {
        if known_set.contains(id.as_str()) {
            continue;
        }
        let dir = paths.root.join(id);
        match read_doc_from_disk(&dir, id) {
            Ok((meta, stamp)) => {
                let version = state.next_version();
                state.entries.insert(
                    id.clone(),
                    CachedDoc {
                        meta: Arc::new(meta.clone()),
                        stamp: Some(stamp.clone()),
                        dirty: false,
                        version,
                    },
                );
                state.broken.remove(id);
                state.queue_op(LogOp::Put {
                    id: id.clone(),
                    meta: Arc::new(meta),
                    stamp: Some(stamp),
                    dirty: false,
                });
            }
            Err(error) => {
                let stamp = stamp_path(&dir.join(DOC_FILE)).ok().flatten();
                let (kind, message) = broken_from_error(&error);
                state.entries.remove(id);
                state.dirty_docs.remove(id);
                state.broken.insert(
                    id.clone(),
                    CachedBroken {
                        stamp: stamp.clone(),
                        kind,
                        error: message.clone(),
                    },
                );
                state.queue_op(LogOp::Broken {
                    id: id.clone(),
                    stamp,
                    kind,
                    error: message,
                });
            }
        }
    }
    for id in known {
        if !current_set.contains(id.as_str()) {
            state.entries.remove(&id);
            state.broken.remove(&id);
            state.dirty_docs.remove(&id);
            state.queue_op(LogOp::Remove { id });
        }
    }
    state.root_stamp = stamp_path(&paths.root)?;
    state.snapshot_dirty = true;
    Ok(())
}

fn verify_legacy_locked(paths: &Paths, state: &mut State) -> Result<()> {
    let entry_ids: Vec<String> = state.entries.keys().cloned().collect();
    for id in entry_ids {
        let dir = paths.root.join(&id);
        let current = stamp_path(&dir.join(DOC_FILE)).ok().flatten();
        let Some(entry) = state.entries.get(&id).cloned() else {
            continue;
        };
        if entry.stamp == current {
            continue;
        }
        match current {
            None => {
                if !dir.is_dir() {
                    state.entries.remove(&id);
                    state.dirty_docs.remove(&id);
                    state.broken.remove(&id);
                    state.queue_op(LogOp::Remove { id });
                } else {
                    let (kind, message) = broken_from_error(&LibraryError::NotFound(id.clone()));
                    state.entries.remove(&id);
                    state.dirty_docs.remove(&id);
                    state.broken.insert(
                        id.clone(),
                        CachedBroken {
                            stamp: None,
                            kind,
                            error: message.clone(),
                        },
                    );
                    state.queue_op(LogOp::Broken {
                        id,
                        stamp: None,
                        kind,
                        error: message,
                    });
                }
            }
            Some(stamp) => {
                if entry.dirty {
                    state.dirty_docs.insert(id.clone());
                    continue;
                }
                match read_doc_from_disk(&dir, &id) {
                    Ok((meta, actual)) => {
                        if entry.dirty && meta == *entry.meta {
                            if let Some(live) = state.entries.get_mut(&id) {
                                live.stamp = Some(actual);
                                live.dirty = false;
                            }
                            state.dirty_docs.remove(&id);
                        } else {
                            let version = state.next_version();
                            state.entries.insert(
                                id.clone(),
                                CachedDoc {
                                    meta: Arc::new(meta.clone()),
                                    stamp: Some(actual.clone()),
                                    dirty: false,
                                    version,
                                },
                            );
                            state.broken.remove(&id);
                            state.dirty_docs.remove(&id);
                            state.queue_op(LogOp::Put {
                                id,
                                meta: Arc::new(meta),
                                stamp: Some(actual),
                                dirty: false,
                            });
                        }
                    }
                    Err(error) => {
                        let (kind, message) = broken_from_error(&error);
                        state.entries.remove(&id);
                        state.dirty_docs.remove(&id);
                        state.broken.insert(
                            id.clone(),
                            CachedBroken {
                                stamp: Some(stamp.clone()),
                                kind,
                                error: message.clone(),
                            },
                        );
                        state.queue_op(LogOp::Broken {
                            id,
                            stamp: Some(stamp),
                            kind,
                            error: message,
                        });
                    }
                }
            }
        }
    }
    let broken_ids: Vec<String> = state.broken.keys().cloned().collect();
    for id in broken_ids {
        let dir = paths.root.join(&id);
        let current = stamp_path(&dir.join(DOC_FILE)).ok().flatten();
        let Some(broken) = state.broken.get(&id).cloned() else {
            continue;
        };
        if broken.stamp == current {
            continue;
        }
        if !dir.is_dir() {
            state.broken.remove(&id);
            state.queue_op(LogOp::Remove { id });
            continue;
        }
        match current {
            None => {
                let (kind, message) = broken_from_error(&LibraryError::NotFound(id.clone()));
                state.broken.insert(
                    id.clone(),
                    CachedBroken {
                        stamp: None,
                        kind,
                        error: message.clone(),
                    },
                );
                state.queue_op(LogOp::Broken {
                    id,
                    stamp: None,
                    kind,
                    error: message,
                });
            }
            Some(stamp) => match read_doc_from_disk(&dir, &id) {
                Ok((meta, actual)) => {
                    let version = state.next_version();
                    state.broken.remove(&id);
                    state.dirty_docs.remove(&id);
                    state.entries.insert(
                        id.clone(),
                        CachedDoc {
                            meta: Arc::new(meta.clone()),
                            stamp: Some(actual.clone()),
                            dirty: false,
                            version,
                        },
                    );
                    state.queue_op(LogOp::Put {
                        id,
                        meta: Arc::new(meta),
                        stamp: Some(actual),
                        dirty: false,
                    });
                }
                Err(error) => {
                    let (kind, message) = broken_from_error(&error);
                    state.broken.insert(
                        id.clone(),
                        CachedBroken {
                            stamp: Some(stamp.clone()),
                            kind,
                            error: message.clone(),
                        },
                    );
                    state.queue_op(LogOp::Broken {
                        id,
                        stamp: Some(stamp),
                        kind,
                        error: message,
                    });
                }
            },
        }
    }
    Ok(())
}

fn ensure_order(state: &mut State) {
    if !state.order_dirty && state.order.len() == state.entries.len() {
        return;
    }
    let mut ids: Vec<String> = state.entries.keys().cloned().collect();
    ids.sort_by(|a, b| {
        let ea = state.entries.get(a);
        let eb = state.entries.get(b);
        let ta = ea.map(|e| e.meta.sort_time());
        let tb = eb.map(|e| e.meta.sort_time());
        tb.cmp(&ta).then(b.cmp(a))
    });
    state.order = ids;
    state.order_dirty = false;
}

fn apply_log_op(state: &mut State, op: &LogOp, replay: bool, paths: &Paths) -> io::Result<()> {
    match op {
        LogOp::Put {
            id,
            meta,
            stamp,
            dirty,
        } => {
            let meta = meta.as_ref().clone();
            let version = state.next_version();
            state.entries.insert(
                id.clone(),
                CachedDoc {
                    meta: Arc::new(meta),
                    stamp: stamp.clone(),
                    dirty: *dirty,
                    version,
                },
            );
            state.broken.remove(id);
            if *dirty {
                state.dirty_docs.insert(id.clone());
            } else {
                state.dirty_docs.remove(id);
            }
        }
        LogOp::Remove { id } => {
            state.entries.remove(id);
            state.broken.remove(id);
            state.dirty_docs.remove(id);
        }
        LogOp::Broken {
            id,
            stamp,
            kind,
            error,
        } => {
            state.entries.remove(id);
            state.dirty_docs.remove(id);
            state.broken.insert(
                id.clone(),
                CachedBroken {
                    stamp: stamp.clone(),
                    kind: *kind,
                    error: error.clone(),
                },
            );
        }
        LogOp::Payload { id, file, data } => {
            let path = paths.root.join(id).join(file);
            state.pending_payload_paths.insert(path.clone());
            if replay && is_valid_id(id) && paths.root.join(id).is_dir() {
                let _ = super::atomic_write_mirror(&path, data.as_bytes());
            }
        }
    }
    Ok(())
}

fn sync_disk_locked(paths: &Paths, state: &mut State) -> Result<()> {
    let snap_stamp = stamp_path(&paths.snapshot)?;
    let snap_changed = snap_stamp != state.snapshot_stamp;
    let mut reloaded = false;
    if snap_changed {
        if let Some(stamp) = snap_stamp {
            if let Ok(bytes) = fs::read(&paths.snapshot) {
                if let Some(snap) = decode_snapshot(&bytes) {
                    apply_snapshot(state, snap);
                    state.snapshot_stamp = Some(stamp);
                    state.log_pos = 0;
                    state.log_seen_len = 0;
                    state.log_stale_only = false;
                    state.log_frames = 0;
                    reloaded = true;
                } else if is_unsupported_snapshot(&bytes) {
                    state.snapshot_preserve = true;
                    state.snapshot_stamp = Some(stamp);
                } else {
                    state.snapshot_stamp = Some(stamp);
                    state.snapshot_dirty = true;
                    legacy_scan_locked(paths, state)?;
                    state.generation = 1;
                    state.last_seq = 0;
                    state.log_pos = 0;
                    state.log_seen_len = 0;
                    reloaded = true;
                }
            }
        } else {
            state.snapshot_stamp = None;
            state.snapshot_dirty = true;
            legacy_scan_locked(paths, state)?;
            state.generation = 1;
            state.last_seq = 0;
            state.log_pos = 0;
            state.log_seen_len = 0;
            reloaded = true;
        }
    }
    let disk_len = fs::metadata(&paths.log).map(|m| m.len()).unwrap_or(0);
    let applied_remote = disk_len != state.log_seen_len || reloaded;
    if applied_remote {
        read_log_locked(paths, state, true)?;
    }
    if applied_remote && !state.pending_ops.is_empty() {
        let pending = state.pending_ops.clone();
        for op in &pending {
            let _ = apply_log_op(state, op, false, paths);
        }
    }
    Ok(())
}

fn read_log_locked(paths: &Paths, state: &mut State, replay: bool) -> Result<()> {
    let disk_len = match fs::metadata(&paths.log) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            state.log_seen_len = 0;
            state.log_pos = 0;
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    if disk_len < state.log_pos {
        state.log_pos = 0;
        state.log_frames = 0;
        state.log_stale_only = false;
    }
    if disk_len > state.log_pos {
        let mut file = File::open(&paths.log)?;
        file.seek(SeekFrom::Start(state.log_pos))?;
        let mut tail = Vec::new();
        file.read_to_end(&mut tail)?;
        let base = state.log_pos;
        let mut offset = 0usize;
        let mut saw_current = false;
        let mut stale_only = state.log_stale_only;
        while offset + 8 <= tail.len() {
            let len = u32::from_le_bytes([
                tail[offset],
                tail[offset + 1],
                tail[offset + 2],
                tail[offset + 3],
            ]);
            let crc = u32::from_le_bytes([
                tail[offset + 4],
                tail[offset + 5],
                tail[offset + 6],
                tail[offset + 7],
            ]);
            if len == 0 || len > MAX_FRAME_LEN {
                break;
            }
            let start = offset + 8;
            let end = start.saturating_add(len as usize);
            if end > tail.len() {
                break;
            }
            let body = &tail[start..end];
            if crc32(body) != crc {
                break;
            }
            let Ok(frame) = decode_frame(body) else {
                break;
            };
            let frame_len = 8 + len as usize;
            if frame.generation != state.generation {
                if frame.generation < state.generation {
                    stale_only = true;
                }
            } else {
                saw_current = true;
                if frame.seq > state.last_seq {
                    for op in &frame.ops {
                        let _ = apply_log_op(state, op, replay, paths);
                    }
                    state.last_seq = frame.seq;
                }
                state.log_frames = state.log_frames.saturating_add(1);
            }
            offset += frame_len;
        }
        state.log_pos = base + offset as u64;
        state.log_stale_only = stale_only && !saw_current;
    }
    state.log_seen_len = disk_len;
    Ok(())
}

fn flush_log_locked(paths: &Paths, state: &mut State) -> Result<()> {
    if state.snapshot_preserve {
        return Ok(());
    }
    let has_pending = !state.pending_ops.is_empty();
    let need_compact = state.snapshot_dirty
        || state.log_pos >= COMPACT_LOG_BYTES
        || state.log_frames >= COMPACT_LOG_FRAMES;
    if !has_pending && !need_compact {
        return Ok(());
    }
    let lock = FileLock::exclusive(&paths.lock)?;
    if has_pending {
        sync_disk_locked(paths, state)?;
        let ops = std::mem::take(&mut state.pending_ops);
        let seq = state.last_seq.saturating_add(1);
        let frame = LogFrame {
            generation: state.generation,
            seq,
            ops,
        };
        let body = encode_frame(&frame);
        let crc = crc32(&body);
        let mut bytes = Vec::with_capacity(body.len() + 8);
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&crc.to_le_bytes());
        bytes.extend_from_slice(&body);
        let disk_len = fs::metadata(&paths.log).map(|m| m.len()).unwrap_or(0);
        let reset = state.log_stale_only;
        let append_pos = if reset { 0 } else { state.log_pos };
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&paths.log)?;
        if disk_len != append_pos {
            file.set_len(append_pos)?;
        }
        file.seek(SeekFrom::Start(append_pos))?;
        file.write_all(&bytes)?;
        file.sync_data()?;
        bump_log_append(bytes.len() as u64);
        bump_log_fsync();
        bump_fsync();
        state.last_seq = seq;
        state.log_pos = append_pos + bytes.len() as u64;
        state.log_seen_len = state.log_pos;
        state.log_frames = if reset {
            1
        } else {
            state.log_frames.saturating_add(1)
        };
        state.log_stale_only = false;
    }
    let need_compact_after = state.snapshot_dirty
        || state.log_pos >= COMPACT_LOG_BYTES
        || state.log_frames >= COMPACT_LOG_FRAMES;
    if need_compact_after {
        compact_locked(paths, state, &lock)?;
    }
    drop(lock);
    Ok(())
}

fn compact_locked(paths: &Paths, state: &mut State, _lock: &FileLock) -> Result<()> {
    if state.snapshot_preserve {
        return Ok(());
    }
    let pending_payloads: Vec<(PathBuf, String)> = state
        .pending_payloads
        .drain()
        .map(|(path, (data, _))| (path, data))
        .collect();
    for (path, data) in pending_payloads {
        if path.parent().is_some_and(Path::is_dir) {
            let _ = super::atomic_write_mirror(&path, data.as_bytes());
            state.pending_payload_paths.insert(path);
        }
    }
    let payload_paths: Vec<PathBuf> = state.pending_payload_paths.drain().collect();
    for path in payload_paths {
        if let Ok(file) = File::open(&path) {
            file.sync_all()?;
            bump_fsync();
            if let Some(parent) = path.parent() {
                sync_dir(parent);
            }
        }
    }
    state.generation = state.generation.saturating_add(1);
    let snapshot = encode_state_snapshot(state);
    let bytes = encode_snapshot(&snapshot);
    let tmp = paths.meta.join(format!(
        ".snapshot.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        bump_sync();
        fs::rename(&tmp, &paths.snapshot)?;
        sync_dir(&paths.meta);
        Ok(())
    })();
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    bump_snapshot_write(bytes.len() as u64);
    let log = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&paths.log)?;
    log.set_len(0)?;
    log.sync_data()?;
    bump_log_fsync();
    bump_fsync();
    state.snapshot_stamp = stamp_path(&paths.snapshot)?;
    state.log_pos = 0;
    state.log_seen_len = 0;
    state.log_frames = 0;
    state.log_stale_only = false;
    state.snapshot_dirty = false;
    Ok(())
}

fn bump_sync() {
    bump_fsync();
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(handle) = File::open(dir) {
        let _ = handle.sync_all();
        bump_fsync();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

struct FileLock(File);

impl FileLock {
    fn exclusive(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(Self(file))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn tree_has_readonly_dir(dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fn readonly_dir(path: &Path) -> bool {
            fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o200 == 0)
        }
        if readonly_dir(dir) {
            return true;
        }
        if readonly_dir(&dir.join(AUDIO_DIR)) || readonly_dir(&dir.join(ATTACHMENTS_DIR)) {
            return true;
        }
        for sub in [AUDIO_DIR, ATTACHMENTS_DIR] {
            let Ok(entries) = fs::read_dir(dir.join(sub)) else {
                continue;
            };
            for entry in entries.filter_map(|e| e.ok()) {
                if entry.file_type().is_ok_and(|t| t.is_dir())
                    && tree_has_readonly_dir(&entry.path())
                {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        false
    }
}

fn apply_snapshot(state: &mut State, snap: SnapshotData) {
    state.entries.clear();
    state.broken.clear();
    state.dirty_docs.clear();
    state.pending_payload_paths.clear();
    state.generation = snap.generation;
    state.last_seq = snap.seq;
    state.root_stamp = snap.root_stamp;
    for doc in snap.docs {
        let version = state.next_version();
        let dirty = doc.dirty;
        let id = doc.meta.id.clone();
        state.entries.insert(
            id.clone(),
            CachedDoc {
                meta: Arc::new(doc.meta),
                stamp: doc.stamp,
                dirty,
                version,
            },
        );
        if dirty {
            state.dirty_docs.insert(id);
        }
    }
    for broken in snap.broken {
        state.broken.insert(
            broken.id,
            CachedBroken {
                stamp: broken.stamp,
                kind: broken.kind,
                error: broken.error,
            },
        );
    }
}

struct SnapshotData {
    generation: u64,
    seq: u64,
    root_stamp: Option<FileStamp>,
    docs: Vec<SnapDoc>,
    broken: Vec<SnapBroken>,
}

struct SnapDoc {
    meta: DocMeta,
    stamp: Option<FileStamp>,
    dirty: bool,
}

struct SnapBroken {
    id: String,
    stamp: Option<FileStamp>,
    kind: BrokenKind,
    error: String,
}

fn encode_state_snapshot(state: &State) -> SnapshotData {
    let mut docs: Vec<&CachedDoc> = state.entries.values().collect();
    docs.sort_by(|a, b| a.meta.id.cmp(&b.meta.id));
    let mut broken: Vec<(&String, &CachedBroken)> = state.broken.iter().collect();
    broken.sort_by(|a, b| a.0.cmp(b.0));
    SnapshotData {
        generation: state.generation,
        seq: state.last_seq,
        root_stamp: state.root_stamp.clone(),
        docs: docs
            .into_iter()
            .map(|doc| SnapDoc {
                meta: doc.meta.as_ref().clone(),
                stamp: doc.stamp.clone(),
                dirty: doc.dirty,
            })
            .collect(),
        broken: broken
            .into_iter()
            .map(|(id, b)| SnapBroken {
                id: id.clone(),
                stamp: b.stamp.clone(),
                kind: b.kind,
                error: b.error.clone(),
            })
            .collect(),
    }
}

struct Enc {
    buf: Vec<u8>,
}

impl Enc {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v);
    }

    fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }

    fn opt_str(&mut self, v: Option<&str>) {
        match v {
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
            None => self.u8(0),
        }
    }

    fn opt_time(&mut self, v: Option<DateTime<Utc>>) {
        match v {
            Some(t) => {
                self.u8(1);
                self.i64(t.timestamp());
                self.u32(t.timestamp_subsec_nanos());
            }
            None => self.u8(0),
        }
    }

    fn time(&mut self, t: DateTime<Utc>) {
        self.i64(t.timestamp());
        self.u32(t.timestamp_subsec_nanos());
    }

    fn stamp(&mut self, stamp: &Option<FileStamp>) {
        match stamp {
            Some(s) => {
                self.u8(1);
                self.u64(s.len);
                self.i64(s.mtime);
                self.i64(s.mtime_ns);
                self.i64(s.ctime);
                self.i64(s.ctime_ns);
                self.u64(s.ino);
            }
            None => self.u8(0),
        }
    }

    fn value_map(&mut self, map: &BTreeMap<String, Value>) {
        self.u32(map.len() as u32);
        for (key, value) in map {
            self.str(key);
            self.value(value);
        }
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Null => self.u8(0),
            Value::Bool(false) => self.u8(1),
            Value::Bool(true) => self.u8(2),
            Value::Number(number) => {
                if let Some(v) = number.as_i64() {
                    self.u8(3);
                    self.i64(v);
                } else if let Some(v) = number.as_u64() {
                    self.u8(4);
                    self.u64(v);
                } else if let Some(v) = number.as_f64() {
                    self.u8(5);
                    self.buf.extend_from_slice(&v.to_bits().to_le_bytes());
                } else {
                    self.u8(6);
                    self.str(&number.to_string());
                }
            }
            Value::String(text) => {
                self.u8(7);
                self.str(text);
            }
            Value::Array(items) => {
                self.u8(8);
                self.u32(items.len() as u32);
                for item in items {
                    self.value(item);
                }
            }
            Value::Object(map) => {
                self.u8(9);
                self.u32(map.len() as u32);
                for (key, item) in map {
                    self.str(key);
                    self.value(item);
                }
            }
        }
    }

    fn strings(&mut self, list: &[String]) {
        self.u32(list.len() as u32);
        for s in list {
            self.str(s);
        }
    }
}

struct Dec<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Dec<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> std::result::Result<&'a [u8], ()> {
        let end = self.pos.checked_add(n).ok_or(())?;
        if end > self.buf.len() {
            return Err(());
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> std::result::Result<u8, ()> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> std::result::Result<bool, ()> {
        Ok(self.u8()? != 0)
    }

    fn u32(&mut self) -> std::result::Result<u32, ()> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> std::result::Result<u64, ()> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn i64(&mut self) -> std::result::Result<i64, ()> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn bytes(&mut self) -> std::result::Result<&'a [u8], ()> {
        let len = self.u32()? as usize;
        self.take(len)
    }

    fn str(&mut self) -> std::result::Result<String, ()> {
        let bytes = self.bytes()?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ())
    }

    fn opt_str(&mut self) -> std::result::Result<Option<String>, ()> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(self.str()?))
    }

    fn opt_time(&mut self) -> std::result::Result<Option<DateTime<Utc>>, ()> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        let secs = self.i64()?;
        let nanos = self.u32()?;
        Ok(Some(
            DateTime::from_timestamp(secs, nanos).unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
        ))
    }

    fn time(&mut self) -> std::result::Result<DateTime<Utc>, ()> {
        let secs = self.i64()?;
        let nanos = self.u32()?;
        Ok(DateTime::from_timestamp(secs, nanos).unwrap_or(DateTime::<Utc>::UNIX_EPOCH))
    }

    fn stamp(&mut self) -> std::result::Result<Option<FileStamp>, ()> {
        if self.u8()? == 0 {
            return Ok(None);
        }
        Ok(Some(FileStamp {
            len: self.u64()?,
            mtime: self.i64()?,
            mtime_ns: self.i64()?,
            ctime: self.i64()?,
            ctime_ns: self.i64()?,
            ino: self.u64()?,
        }))
    }

    fn value_map(&mut self) -> std::result::Result<BTreeMap<String, Value>, ()> {
        let count = self.u32()? as usize;
        if count > 1_000_000 {
            return Err(());
        }
        let mut map = BTreeMap::new();
        for _ in 0..count {
            let key = self.str()?;
            let value = self.value()?;
            map.insert(key, value);
        }
        Ok(map)
    }

    fn value(&mut self) -> std::result::Result<Value, ()> {
        Ok(match self.u8()? {
            0 => Value::Null,
            1 => Value::Bool(false),
            2 => Value::Bool(true),
            3 => Value::Number(self.i64()?.into()),
            4 => Value::Number(self.u64()?.into()),
            5 => {
                let b = self.take(8)?;
                let mut bits = [0u8; 8];
                bits.copy_from_slice(b);
                Value::Number(
                    serde_json::Number::from_f64(f64::from_bits(u64::from_le_bytes(bits)))
                        .ok_or(())?,
                )
            }
            6 => {
                let text = self.str()?;
                Value::Number(text.parse::<serde_json::Number>().map_err(|_| ())?)
            }
            7 => Value::String(self.str()?),
            8 => {
                let count = self.u32()? as usize;
                if count > 1_000_000 {
                    return Err(());
                }
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    items.push(self.value()?);
                }
                Value::Array(items)
            }
            9 => {
                let count = self.u32()? as usize;
                if count > 1_000_000 {
                    return Err(());
                }
                let mut map = serde_json::Map::new();
                for _ in 0..count {
                    let key = self.str()?;
                    let item = self.value()?;
                    map.insert(key, item);
                }
                Value::Object(map)
            }
            _ => return Err(()),
        })
    }

    fn strings(&mut self) -> std::result::Result<Vec<String>, ()> {
        let count = self.u32()? as usize;
        if count > 1_000_000 {
            return Err(());
        }
        let mut out = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            out.push(self.str()?);
        }
        Ok(out)
    }
}

fn enc_kind(enc: &mut Enc, kind: &DocKind) {
    enc.str(kind.as_str());
}

fn dec_kind(dec: &mut Dec) -> std::result::Result<DocKind, ()> {
    Ok(DocKind::parse(&dec.str()?))
}

fn enc_source(enc: &mut Enc, source: Source) {
    enc.u8(match source {
        Source::Mic => 0,
        Source::System => 1,
    });
}

fn dec_source(dec: &mut Dec) -> std::result::Result<Source, ()> {
    Ok(match dec.u8()? {
        1 => Source::System,
        _ => Source::Mic,
    })
}

fn enc_stop_reason(enc: &mut Enc, reason: Option<StopReason>) {
    match reason.and_then(|r| serde_json::to_vec(&r).ok()) {
        Some(bytes) => {
            enc.u8(1);
            enc.bytes(&bytes);
        }
        None => enc.u8(0),
    }
}

fn dec_stop_reason(dec: &mut Dec) -> std::result::Result<Option<StopReason>, ()> {
    if dec.u8()? == 0 {
        return Ok(None);
    }
    let bytes = dec.bytes()?;
    Ok(serde_json::from_slice(bytes).ok())
}

fn enc_meta(enc: &mut Enc, meta: &DocMeta) {
    enc.str(&meta.id);
    enc_kind(enc, &meta.kind);
    enc.str(&meta.title);
    enc.bool(meta.title_is_auto);
    enc.time(meta.created_at);
    enc.time(meta.updated_at);
    enc.opt_str(meta.folder_id.as_deref());
    enc.strings(&meta.tags);
    enc.opt_str(meta.template_id.as_deref());
    enc.bool(meta.pinned);
    enc.opt_time(meta.trashed_at);
    match &meta.meeting {
        Some(meeting) => {
            enc.u8(1);
            enc_meeting(enc, meeting);
        }
        None => enc.u8(0),
    }
    enc.value_map(&meta.extra);
}

fn dec_meta(dec: &mut Dec) -> std::result::Result<DocMeta, ()> {
    let id = dec.str()?;
    let kind = dec_kind(dec)?;
    let title = dec.str()?;
    let title_is_auto = dec.bool()?;
    let created_at = dec.time()?;
    let updated_at = dec.time()?;
    let folder_id = dec.opt_str()?;
    let tags = dec.strings()?;
    let template_id = dec.opt_str()?;
    let pinned = dec.bool()?;
    let trashed_at = dec.opt_time()?;
    let meeting = if dec.u8()? == 0 {
        None
    } else {
        Some(dec_meeting(dec)?)
    };
    let extra = dec.value_map()?;
    Ok(DocMeta {
        id,
        kind,
        title,
        title_is_auto,
        created_at,
        updated_at,
        folder_id,
        tags,
        template_id,
        pinned,
        trashed_at,
        meeting,
        extra,
    })
}

fn enc_meeting(enc: &mut Enc, meeting: &MeetingDetails) {
    enc.opt_time(meeting.started_at);
    enc.opt_time(meeting.ended_at);
    enc.u64(meeting.duration_ms);
    enc.opt_str(meeting.app_id.as_deref());
    enc.opt_str(meeting.app_name.as_deref());
    match &meeting.event {
        Some(event) => {
            enc.u8(1);
            enc_event(enc, event);
        }
        None => enc.u8(0),
    }
    enc.strings(&meeting.participants);
    enc.opt_str(meeting.engine.as_deref());
    enc.opt_str(meeting.language.as_deref());
    enc_stop_reason(enc, meeting.stop_reason);
    enc.u64(meeting.transcript_chars);
    enc.u32(meeting.audio.len() as u32);
    for track in &meeting.audio {
        enc_source(enc, track.source);
        enc.str(&track.file);
        enc.str(&track.codec);
        enc.u64(track.duration_ms);
    }
    enc.bool(meeting.has_enhanced);
    enc.value_map(&meeting.extra);
}

fn dec_meeting(dec: &mut Dec) -> std::result::Result<MeetingDetails, ()> {
    let started_at = dec.opt_time()?;
    let ended_at = dec.opt_time()?;
    let duration_ms = dec.u64()?;
    let app_id = dec.opt_str()?;
    let app_name = dec.opt_str()?;
    let event = if dec.u8()? == 0 {
        None
    } else {
        Some(dec_event(dec)?)
    };
    let participants = dec.strings()?;
    let engine = dec.opt_str()?;
    let language = dec.opt_str()?;
    let stop_reason = dec_stop_reason(dec)?;
    let transcript_chars = dec.u64()?;
    let audio_count = dec.u32()? as usize;
    if audio_count > 1_000_000 {
        return Err(());
    }
    let mut audio = Vec::with_capacity(audio_count.min(1024));
    for _ in 0..audio_count {
        audio.push(AudioTrack {
            source: dec_source(dec)?,
            file: dec.str()?,
            codec: dec.str()?,
            duration_ms: dec.u64()?,
        });
    }
    let has_enhanced = dec.bool()?;
    let extra = dec.value_map()?;
    Ok(MeetingDetails {
        started_at,
        ended_at,
        duration_ms,
        app_id,
        app_name,
        event,
        participants,
        engine,
        language,
        stop_reason,
        transcript_chars,
        audio,
        has_enhanced,
        extra,
    })
}

fn enc_event(enc: &mut Enc, event: &EventSnapshot) {
    enc.str(&event.id);
    enc.str(&event.title);
    enc.opt_time(event.start);
    enc.opt_time(event.end);
    enc.opt_str(event.link.as_deref());
    enc.u32(event.attendees.len() as u32);
    for attendee in &event.attendees {
        enc_attendee(enc, attendee);
    }
    enc.opt_str(event.calendar_name.as_deref());
}

fn dec_event(dec: &mut Dec) -> std::result::Result<EventSnapshot, ()> {
    let id = dec.str()?;
    let title = dec.str()?;
    let start = dec.opt_time()?;
    let end = dec.opt_time()?;
    let link = dec.opt_str()?;
    let count = dec.u32()? as usize;
    if count > 1_000_000 {
        return Err(());
    }
    let mut attendees = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        attendees.push(dec_attendee(dec)?);
    }
    let calendar_name = dec.opt_str()?;
    Ok(EventSnapshot {
        id,
        title,
        start,
        end,
        link,
        attendees,
        calendar_name,
    })
}

fn enc_attendee(enc: &mut Enc, attendee: &Attendee) {
    enc.opt_str(attendee.name.as_deref());
    enc.opt_str(attendee.email.as_deref());
    enc.bool(attendee.is_self);
}

fn dec_attendee(dec: &mut Dec) -> std::result::Result<Attendee, ()> {
    Ok(Attendee {
        name: dec.opt_str()?,
        email: dec.opt_str()?,
        is_self: dec.bool()?,
    })
}

fn encode_frame(frame: &LogFrame) -> Vec<u8> {
    let mut enc = Enc::new();
    enc.u64(frame.generation);
    enc.u64(frame.seq);
    enc.u32(frame.ops.len() as u32);
    for op in &frame.ops {
        match op {
            LogOp::Put {
                meta, stamp, dirty, ..
            } => {
                enc.u8(0);
                enc_meta(&mut enc, meta.as_ref());
                enc.stamp(stamp);
                enc.bool(*dirty);
            }
            LogOp::Remove { id } => {
                enc.u8(1);
                enc.str(id);
            }
            LogOp::Broken {
                id,
                stamp,
                kind,
                error,
            } => {
                enc.u8(2);
                enc.str(id);
                enc.stamp(stamp);
                enc.u8(kind.code());
                enc.str(error);
            }
            LogOp::Payload { id, file, data } => {
                enc.u8(3);
                enc.str(id);
                enc.str(file);
                enc.bytes(data.as_bytes());
            }
        }
    }
    enc.buf
}

fn decode_frame(bytes: &[u8]) -> std::result::Result<LogFrame, ()> {
    let mut dec = Dec::new(bytes);
    let generation = dec.u64()?;
    let seq = dec.u64()?;
    let count = dec.u32()? as usize;
    if count > 1_000_000 {
        return Err(());
    }
    let mut ops = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let tag = dec.u8()?;
        let op = match tag {
            0 => {
                let meta = dec_meta(&mut dec)?;
                let stamp = dec.stamp()?;
                let dirty = dec.bool()?;
                let id = meta.id.clone();
                LogOp::Put {
                    id,
                    meta: Arc::new(meta),
                    stamp,
                    dirty,
                }
            }
            1 => LogOp::Remove { id: dec.str()? },
            2 => {
                let id = dec.str()?;
                let stamp = dec.stamp()?;
                let kind = BrokenKind::from_code(dec.u8()?).ok_or(())?;
                let error = dec.str()?;
                LogOp::Broken {
                    id,
                    stamp,
                    kind,
                    error,
                }
            }
            3 => {
                let id = dec.str()?;
                let file = dec.str()?;
                let data = std::str::from_utf8(dec.bytes()?)
                    .map(str::to_owned)
                    .map_err(|_| ())?;
                LogOp::Payload { id, file, data }
            }
            _ => return Err(()),
        };
        ops.push(op);
    }
    Ok(LogFrame {
        generation,
        seq,
        ops,
    })
}

fn encode_snapshot(snap: &SnapshotData) -> Vec<u8> {
    let mut enc = Enc::new();
    enc.buf.extend_from_slice(SNAPSHOT_MAGIC);
    enc.u32(SNAPSHOT_VERSION);
    enc.u64(snap.generation);
    enc.u64(snap.seq);
    enc.stamp(&snap.root_stamp);
    enc.u32(snap.docs.len() as u32);
    for doc in &snap.docs {
        enc_meta(&mut enc, &doc.meta);
        enc.stamp(&doc.stamp);
        enc.bool(doc.dirty);
    }
    enc.u32(snap.broken.len() as u32);
    for broken in &snap.broken {
        enc.str(&broken.id);
        enc.stamp(&broken.stamp);
        enc.u8(broken.kind.code());
        enc.str(&broken.error);
    }
    enc.buf
}

fn is_unsupported_snapshot(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[..8] != SNAPSHOT_MAGIC {
        return false;
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    version > SNAPSHOT_VERSION
}

fn is_unsupported_snapshot_file(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut head = [0u8; 12];
    file.read_exact(&mut head).is_ok() && is_unsupported_snapshot(&head)
}

fn detect_unsupported_snapshot(path: &Path) -> bool {
    is_unsupported_snapshot_file(path)
}

fn decode_snapshot(bytes: &[u8]) -> Option<SnapshotData> {
    if bytes.len() < 12 || &bytes[..8] != SNAPSHOT_MAGIC {
        return None;
    }
    let mut dec = Dec::new(&bytes[8..]);
    let version = dec.u32().ok()?;
    if version != SNAPSHOT_VERSION {
        return None;
    }
    let generation = dec.u64().ok()?;
    let seq = dec.u64().ok()?;
    let root_stamp = dec.stamp().ok()?;
    let doc_count = dec.u32().ok()? as usize;
    if doc_count > 2_000_000 {
        return None;
    }
    let mut docs = Vec::with_capacity(doc_count.min(4096));
    for _ in 0..doc_count {
        let meta = dec_meta(&mut dec).ok()?;
        let stamp = dec.stamp().ok()?;
        let dirty = dec.bool().ok()?;
        docs.push(SnapDoc { meta, stamp, dirty });
    }
    let broken_count = dec.u32().ok()? as usize;
    if broken_count > 2_000_000 {
        return None;
    }
    let mut broken = Vec::with_capacity(broken_count.min(1024));
    for _ in 0..broken_count {
        let id = dec.str().ok()?;
        let stamp = dec.stamp().ok()?;
        let kind = BrokenKind::from_code(dec.u8().ok()?)?;
        let error = dec.str().ok()?;
        broken.push(SnapBroken {
            id,
            stamp,
            kind,
            error,
        });
    }
    Some(SnapshotData {
        generation,
        seq,
        root_stamp,
        docs,
        broken,
    })
}

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut c = i;
        let mut j = 0;
        while j < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            j += 1;
        }
        table[i as usize] = c;
        i += 1;
    }
    table
};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc = CRC_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

fn legacy_save(root: &Path, meta: &DocMeta) -> Result<()> {
    let dir = root.join(&meta.id);
    fs::create_dir_all(&dir)?;
    let path = dir.join(DOC_FILE);
    let bytes = if meta.extra.contains_key(DAMAGED_KEY) {
        let kept = dir.join(DAMAGED_DOC_FILE);
        if path.exists() && !kept.exists() {
            fs::copy(&path, &kept)?;
        }
        let mut clean = meta.clone();
        clean.extra.remove(DAMAGED_KEY);
        serde_json::to_vec_pretty(&clean)?
    } else {
        serde_json::to_vec_pretty(meta)?
    };
    super::atomic_write(&path, &bytes)?;
    bump_doc_write(bytes.len() as u64);
    Ok(())
}

fn legacy_load(root: &Path, id: &str) -> Result<DocMeta> {
    let dir = root.join(id);
    match read_doc_from_disk(&dir, id) {
        Ok((meta, _)) => Ok(meta),
        Err(error) => Err(error),
    }
}

fn legacy_list(root: &Path, filter: &ListFilter) -> Result<Listing> {
    let mut listing = Listing::default();
    for name in scan_root_ids(root)? {
        match legacy_load(root, &name) {
            Ok(meta) => {
                if filter.matches(&meta) {
                    listing.docs.push(meta);
                }
            }
            Err(error) => listing.broken.push(BrokenEntry {
                name,
                error: error.to_string(),
            }),
        }
    }
    listing
        .docs
        .sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
    Ok(listing)
}
