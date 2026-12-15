use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use super::cache::{self, TextCache, TranscriptCache};
use super::catalog::{self, CatalogState, FieldStamps, Stamp};
use super::{
    BEST_SCORE, BrokenEntry, DocKind, DocMeta, Library, LibraryError, ListFilter, Listing,
    NOTES_FILE, SearchField, SearchHit, SearchOptions, TRANSCRIPT_FILE,
};
use crate::text::{find_ci, fold_query, snippet};

const INDEX_FILE: &str = ".search-index";
const INDEX_MAGIC: &[u8; 8] = b"CAPIDX01";
const INDEX_VERSION: u32 = 1;
const FIELD_TITLE: u8 = 0;
const FIELD_TAG: u8 = 1;
const FIELD_NOTES: u8 = 2;
const FIELD_TRANSCRIPT: u8 = 3;
const MAX_OFFSET: u32 = (1 << 30) - 1;
const MAX_OVERLAY_DOCS: usize = 512;
const MAX_OVERLAY_POSTINGS: usize = 2_000_000;
const MAX_REMOVED_SLOTS: usize = 512;
const SIDECAR_LRU_BYTES: usize = 32 * 1024 * 1024;
const SIDECAR_LRU_ENTRIES: usize = 256;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchMetrics {
    pub indexed: bool,
    pub candidates_verified: usize,
    pub docs_parsed: usize,
    pub source_bytes_read: u64,
    pub sidecar_bytes_read: u64,
    pub postings_decoded: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Gram {
    len: u8,
    chars: [char; 3],
}

impl Gram {
    fn from_chars(chars: &[char]) -> Self {
        debug_assert!(!chars.is_empty() && chars.len() <= 3);
        let mut packed = ['\0'; 3];
        for (slot, ch) in packed.iter_mut().zip(chars) {
            *slot = *ch;
        }
        Self {
            len: chars.len() as u8,
            chars: packed,
        }
    }
}

struct BinWriter {
    bytes: Vec<u8>,
}

impl BinWriter {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn uvarint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.bytes.push((value as u8) | 0x80);
            value >>= 7;
        }
        self.bytes.push(value as u8);
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.uvarint(bytes.len() as u64);
        self.bytes.extend_from_slice(bytes);
    }

    fn stamp(&mut self, stamp: Option<Stamp>) {
        match stamp {
            Some(stamp) => {
                self.u8(1);
                self.uvarint(stamp.len);
                self.uvarint(stamp.mtime_ns);
            }
            None => self.u8(0),
        }
    }

    fn gram(&mut self, gram: Gram) {
        self.u8(gram.len);
        for ch in gram.chars {
            self.u32(ch as u32);
        }
    }
}

struct BinReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn is_empty(&self) -> bool {
        self.pos == self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn uvarint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        let mut shift = 0u32;
        loop {
            let byte = self.u8()?;
            if shift >= 64 {
                return None;
            }
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
            shift += 7;
        }
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.uvarint()?).ok()?;
        self.take(len)
    }

    fn stamp(&mut self) -> Option<Option<Stamp>> {
        match self.u8()? {
            0 => Some(None),
            1 => Some(Some(Stamp {
                len: self.uvarint()?,
                mtime_ns: self.uvarint()?,
            })),
            _ => None,
        }
    }

    fn gram(&mut self) -> Option<Gram> {
        let len = self.u8()?;
        if !(1..=3).contains(&len) {
            return None;
        }
        let mut chars = ['\0'; 3];
        for (index, slot) in chars.iter_mut().enumerate() {
            let raw = self.u32()?;
            let ch = char::from_u32(raw)?;
            if (index as u8) < len {
                *slot = ch;
            } else if raw != 0 {
                return None;
            }
        }
        Some(Gram { len, chars })
    }
}

#[derive(Clone, Debug)]
struct BaseSlot {
    id: String,
    stamps: FieldStamps,
}

#[derive(Clone, Copy, Debug)]
struct GramEntry {
    slot_offset: u32,
    slot_len: u32,
    detail_offset: u32,
    detail_len: u32,
    count: u32,
}

struct BaseIndex {
    slots: Vec<BaseSlot>,
    grams: HashMap<Gram, GramEntry>,
    slot_blob: Vec<u8>,
    detail_blob: Vec<u8>,
}

impl BaseIndex {
    fn from_postings(slots: Vec<BaseSlot>, mut posting_map: HashMap<Gram, Vec<u64>>) -> Self {
        let mut gram_keys: Vec<Gram> = posting_map.keys().copied().collect();
        gram_keys.sort_unstable();
        let mut grams = HashMap::with_capacity(gram_keys.len());
        let mut slot_blob = Vec::new();
        let mut detail_blob = Vec::new();
        for gram in gram_keys {
            let Some(mut postings) = posting_map.remove(&gram) else {
                continue;
            };
            let slot_offset = u32::try_from(slot_blob.len()).unwrap_or(u32::MAX);
            let detail_offset = u32::try_from(detail_blob.len()).unwrap_or(u32::MAX);
            let count = postings.len() as u32;
            let mut prev_slot: i64 = -1;
            let mut writer = BinWriter::new();
            let mut detail_writer = BinWriter::new();
            for packed in postings.drain(..) {
                let slot = (packed >> 32) as u32;
                let field = ((packed >> 30) & 0x3) as u8;
                let offset = (packed & u64::from(MAX_OFFSET)) as u32;
                let delta = u64::try_from(i64::from(slot) - prev_slot).unwrap_or(0);
                writer.uvarint(delta);
                prev_slot = i64::from(slot);
                detail_writer.u8(field);
                detail_writer.uvarint(u64::from(offset));
            }
            let slot_len = u32::try_from(writer.bytes.len()).unwrap_or(u32::MAX);
            let detail_len = u32::try_from(detail_writer.bytes.len()).unwrap_or(u32::MAX);
            slot_blob.extend_from_slice(&writer.bytes);
            detail_blob.extend_from_slice(&detail_writer.bytes);
            grams.insert(
                gram,
                GramEntry {
                    slot_offset,
                    slot_len,
                    detail_offset,
                    detail_len,
                    count,
                },
            );
        }
        Self {
            slots,
            grams,
            slot_blob,
            detail_blob,
        }
    }

    fn decode_slots(
        &self,
        entry: &GramEntry,
        active: &[Option<u32>],
        metrics: &mut SearchMetrics,
    ) -> Option<Vec<u32>> {
        let start = entry.slot_offset as usize;
        let end = start.checked_add(entry.slot_len as usize)?;
        let slice = self.slot_blob.get(start..end)?;
        let mut reader = BinReader::new(slice);
        let mut slots = Vec::with_capacity(entry.count as usize);
        let mut prev: i64 = -1;
        for _ in 0..entry.count {
            let delta = reader.uvarint()?;
            if delta == 0 {
                return None;
            }
            let next = prev.checked_add(i64::try_from(delta).ok()?)?;
            let slot = u32::try_from(next).ok()?;
            if slot as usize >= self.slots.len() {
                return None;
            }
            prev = next;
            metrics.postings_decoded += 1;
            if active.get(slot as usize).is_some_and(Option::is_some) {
                slots.push(slot);
            }
        }
        reader.is_empty().then_some(slots)
    }

    fn encode(&self) -> Vec<u8> {
        let mut body = BinWriter::new();
        body.uvarint(self.slots.len() as u64);
        for slot in &self.slots {
            body.bytes(slot.id.as_bytes());
            body.stamp(slot.stamps.doc);
            body.stamp(slot.stamps.notes);
            body.stamp(slot.stamps.transcript);
        }
        let mut gram_list: Vec<(&Gram, &GramEntry)> = self.grams.iter().collect();
        gram_list.sort_unstable_by_key(|(gram, _)| **gram);
        body.uvarint(gram_list.len() as u64);
        for (gram, entry) in gram_list {
            body.gram(*gram);
            body.uvarint(u64::from(entry.slot_offset));
            body.uvarint(u64::from(entry.slot_len));
            body.uvarint(u64::from(entry.detail_offset));
            body.uvarint(u64::from(entry.detail_len));
            body.uvarint(u64::from(entry.count));
        }
        body.bytes(&self.slot_blob);
        body.bytes(&self.detail_blob);
        let mut file = Vec::with_capacity(28 + body.bytes.len());
        file.extend_from_slice(INDEX_MAGIC);
        file.extend_from_slice(&INDEX_VERSION.to_le_bytes());
        file.extend_from_slice(&catalog::hash64(&body.bytes).to_le_bytes());
        file.extend_from_slice(&(body.bytes.len() as u64).to_le_bytes());
        file.extend_from_slice(&body.bytes);
        file
    }

    fn decode(bytes: Vec<u8>) -> Option<Self> {
        if bytes.len() < 28 || &bytes[..8] != INDEX_MAGIC {
            return None;
        }
        let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
        if version != INDEX_VERSION {
            return None;
        }
        let expected_hash = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
        let body_len = u64::from_le_bytes(bytes[20..28].try_into().ok()?);
        let body = bytes.get(28..)?;
        if body.len() as u64 != body_len || catalog::hash64(body) != expected_hash {
            return None;
        }
        let mut reader = BinReader::new(body);
        let slot_count = usize::try_from(reader.uvarint()?).ok()?;
        if slot_count > 10_000_000 {
            return None;
        }
        let mut slots = Vec::with_capacity(slot_count);
        let mut seen_ids = HashSet::with_capacity(slot_count);
        for _ in 0..slot_count {
            let id = std::str::from_utf8(reader.bytes()?).ok()?.to_string();
            if id.is_empty() || !seen_ids.insert(id.clone()) {
                return None;
            }
            let doc = reader.stamp()?;
            let notes = reader.stamp()?;
            let transcript = reader.stamp()?;
            slots.push(BaseSlot {
                id,
                stamps: FieldStamps {
                    doc,
                    notes,
                    transcript,
                },
            });
        }
        let gram_count = usize::try_from(reader.uvarint()?).ok()?;
        if gram_count > 10_000_000 {
            return None;
        }
        let mut table = Vec::with_capacity(gram_count);
        for _ in 0..gram_count {
            let gram = reader.gram()?;
            let slot_offset = u32::try_from(reader.uvarint()?).ok()?;
            let slot_len = u32::try_from(reader.uvarint()?).ok()?;
            let detail_offset = u32::try_from(reader.uvarint()?).ok()?;
            let detail_len = u32::try_from(reader.uvarint()?).ok()?;
            let count = u32::try_from(reader.uvarint()?).ok()?;
            if count == 0 || slot_len == 0 {
                return None;
            }
            table.push((
                gram,
                GramEntry {
                    slot_offset,
                    slot_len,
                    detail_offset,
                    detail_len,
                    count,
                },
            ));
        }
        let slot_blob = reader.bytes()?.to_vec();
        let detail_blob = reader.bytes()?.to_vec();
        if !reader.is_empty() {
            return None;
        }
        let mut grams = HashMap::with_capacity(table.len());
        let mut previous: Option<Gram> = None;
        for (gram, entry) in table {
            let slot_end = (entry.slot_offset as usize).checked_add(entry.slot_len as usize)?;
            let detail_end =
                (entry.detail_offset as usize).checked_add(entry.detail_len as usize)?;
            if slot_end > slot_blob.len() || detail_end > detail_blob.len() {
                return None;
            }
            if previous.is_some_and(|prev| gram <= prev) {
                return None;
            }
            previous = Some(gram);
            grams.insert(gram, entry);
        }
        Some(Self {
            slots,
            grams,
            slot_blob,
            detail_blob,
        })
    }
}

fn load_base_index(root: &Path) -> Option<BaseIndex> {
    let bytes = fs::read(root.join(INDEX_FILE)).ok()?;
    BaseIndex::decode(bytes)
}

fn write_base_index(root: &Path, base: &BaseIndex) {
    let bytes = base.encode();
    let _ = fs::write(root.join(INDEX_FILE), bytes);
}

#[derive(Default)]
struct OverlayIndex {
    grams: HashMap<Gram, Vec<u32>>,
    doc_grams: HashMap<u32, Vec<Gram>>,
    postings: usize,
}

impl OverlayIndex {
    fn remove_doc(&mut self, uid: u32) {
        let Some(grams) = self.doc_grams.remove(&uid) else {
            return;
        };
        for gram in grams {
            let mut empty = false;
            if let Some(list) = self.grams.get_mut(&gram) {
                if let Ok(position) = list.binary_search(&uid) {
                    list.remove(position);
                    self.postings = self.postings.saturating_sub(1);
                }
                empty = list.is_empty();
            }
            if empty {
                self.grams.remove(&gram);
            }
        }
    }

    fn insert_doc(&mut self, uid: u32, grams: Vec<Gram>) {
        self.remove_doc(uid);
        for gram in &grams {
            let list = self.grams.entry(*gram).or_default();
            match list.binary_search(&uid) {
                Ok(_) => {}
                Err(position) => {
                    list.insert(position, uid);
                    self.postings = self.postings.saturating_add(1);
                }
            }
        }
        self.doc_grams.insert(uid, grams);
    }

    fn candidates(&self, query_grams: &[Gram]) -> Vec<u32> {
        if query_grams.is_empty() {
            return Vec::new();
        }
        let mut lists: Vec<&Vec<u32>> = Vec::with_capacity(query_grams.len());
        for gram in query_grams {
            let Some(list) = self.grams.get(gram) else {
                return Vec::new();
            };
            lists.push(list);
        }
        lists.sort_unstable_by_key(|list| list.len());
        let Some((first, rest)) = lists.split_first() else {
            return Vec::new();
        };
        let mut acc = (*first).clone();
        for list in rest {
            if acc.is_empty() {
                break;
            }
            acc = intersect_sorted(&acc, list);
        }
        acc
    }
}

fn intersect_sorted(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(left.len().min(right.len()));
    let mut i = 0usize;
    let mut j = 0usize;
    while let (Some(&a), Some(&b)) = (left.get(i), right.get(j)) {
        match a.cmp(&b) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                out.push(a);
                i += 1;
                j += 1;
            }
        }
    }
    out
}

struct LiveIndex {
    base: Arc<BaseIndex>,
    slot_uid: Vec<Option<u32>>,
    id_to_slot: HashMap<String, u32>,
    overlay: OverlayIndex,
    removed_slots: usize,
}

impl LiveIndex {
    fn new(base: Arc<BaseIndex>, catalog: &CatalogState) -> Self {
        let mut id_to_slot = HashMap::with_capacity(base.slots.len());
        let mut slot_uid = vec![None; base.slots.len()];
        let mut removed_slots = 0usize;
        for (index, slot) in base.slots.iter().enumerate() {
            id_to_slot.insert(slot.id.clone(), index as u32);
            match catalog.entries.get(&slot.id) {
                Some(entry) if entry.stamps == slot.stamps => {
                    slot_uid[index] = Some(entry.uid);
                }
                Some(_) => {}
                None => removed_slots += 1,
            }
        }
        Self {
            base,
            slot_uid,
            id_to_slot,
            overlay: OverlayIndex::default(),
            removed_slots,
        }
    }

    fn active_uids(&self) -> HashSet<u32> {
        self.slot_uid
            .iter()
            .filter_map(|uid| *uid)
            .chain(self.overlay.doc_grams.keys().copied())
            .collect()
    }

    fn deactivate(&mut self, id: &str, uid: u32) {
        if let Some(&slot) = self.id_to_slot.get(id)
            && let Some(active) = self.slot_uid.get_mut(slot as usize)
            && *active == Some(uid)
        {
            *active = None;
        }
        self.overlay.remove_doc(uid);
    }
}

struct State {
    catalog: CatalogState,
    catalog_loaded: bool,
    base_checked: bool,
    index: Option<LiveIndex>,
    generation: u64,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct QueryKey {
    needle: Vec<char>,
    kind: Option<DocKind>,
    include_trashed: bool,
    limit: usize,
}

struct CachedQuery {
    epoch: u64,
    hits: Vec<SearchHit>,
}

const QUERY_CACHE_ENTRIES: usize = 24;

#[derive(Default)]
struct QueryCache {
    entries: HashMap<QueryKey, CachedQuery>,
    order: VecDeque<QueryKey>,
}

impl QueryCache {
    fn get(&mut self, key: &QueryKey, epoch: u64) -> Option<Vec<SearchHit>> {
        let entry = self.entries.get(key)?;
        if entry.epoch != epoch {
            return None;
        }
        let hits = entry.hits.clone();
        if let Some(position) = self.order.iter().position(|item| item == key) {
            self.order.remove(position);
        }
        self.order.push_back(key.clone());
        Some(hits)
    }

    fn insert(&mut self, key: QueryKey, epoch: u64, hits: Vec<SearchHit>) {
        if self.entries.remove(&key).is_some()
            && let Some(position) = self.order.iter().position(|item| item == &key)
        {
            self.order.remove(position);
        }
        self.entries
            .insert(key.clone(), CachedQuery { epoch, hits });
        self.order.push_back(key);
        while self.entries.len() > QUERY_CACHE_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }
}

pub(super) struct Shared {
    root: PathBuf,
    state: RwLock<State>,
    cache: Mutex<SidecarLru>,
    epoch: AtomicU64,
    queries: Mutex<QueryCache>,
    build_running: AtomicBool,
    build_lock: Mutex<()>,
    ready: Mutex<()>,
    ready_cv: Condvar,
}

impl Shared {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            state: RwLock::new(State {
                catalog: CatalogState::default(),
                catalog_loaded: false,
                base_checked: false,
                index: None,
                generation: 0,
            }),
            cache: Mutex::new(SidecarLru::default()),
            epoch: AtomicU64::new(0),
            queries: Mutex::new(QueryCache::default()),
            build_running: AtomicBool::new(false),
            build_lock: Mutex::new(()),
            ready: Mutex::new(()),
            ready_cv: Condvar::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum CacheKind {
    Notes,
    Transcript,
}

enum CachedValue {
    Notes(Option<Arc<TextCache>>),
    Transcript(Option<Arc<TranscriptCache>>),
}

struct CacheSlot {
    stamp: Option<Stamp>,
    value: CachedValue,
    bytes: usize,
}

#[derive(Default)]
struct SidecarLru {
    entries: HashMap<(String, CacheKind), CacheSlot>,
    order: VecDeque<(String, CacheKind)>,
    bytes: usize,
}

impl SidecarLru {
    fn touch(&mut self, key: &(String, CacheKind)) {
        if let Some(position) = self.order.iter().position(|item| item == key) {
            self.order.remove(position);
        }
        self.order.push_back(key.clone());
    }

    fn get_notes(&mut self, id: &str, stamp: Option<Stamp>) -> Option<Option<Arc<TextCache>>> {
        let key = (id.to_string(), CacheKind::Notes);
        let slot = self.entries.get(&key)?;
        if slot.stamp != stamp {
            return None;
        }
        let value = match &slot.value {
            CachedValue::Notes(value) => value.clone(),
            CachedValue::Transcript(_) => return None,
        };
        self.touch(&key);
        Some(value)
    }

    fn get_transcript(
        &mut self,
        id: &str,
        stamp: Option<Stamp>,
    ) -> Option<Option<Arc<TranscriptCache>>> {
        let key = (id.to_string(), CacheKind::Transcript);
        let slot = self.entries.get(&key)?;
        if slot.stamp != stamp {
            return None;
        }
        let value = match &slot.value {
            CachedValue::Transcript(value) => value.clone(),
            CachedValue::Notes(_) => return None,
        };
        self.touch(&key);
        Some(value)
    }

    fn insert(
        &mut self,
        key: (String, CacheKind),
        stamp: Option<Stamp>,
        value: CachedValue,
        bytes: usize,
    ) {
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
            if let Some(position) = self.order.iter().position(|item| item == &key) {
                self.order.remove(position);
            }
        }
        self.entries.insert(
            key.clone(),
            CacheSlot {
                stamp,
                value,
                bytes,
            },
        );
        self.bytes += bytes;
        self.order.push_back(key);
        while self.bytes > SIDECAR_LRU_BYTES || self.entries.len() > SIDECAR_LRU_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(old.bytes);
            }
        }
    }

    fn invalidate(&mut self, id: &str) {
        let keys: Vec<(String, CacheKind)> = self
            .entries
            .keys()
            .filter(|(key_id, _)| key_id == id)
            .cloned()
            .collect();
        for key in keys {
            if let Some(old) = self.entries.remove(&key) {
                self.bytes = self.bytes.saturating_sub(old.bytes);
            }
            if let Some(position) = self.order.iter().position(|item| item == &key) {
                self.order.remove(position);
            }
        }
    }
}

type Registry = Mutex<HashMap<PathBuf, Weak<Shared>>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn bump_epoch(shared: &Shared) {
    shared.epoch.fetch_add(1, Ordering::SeqCst);
    let mut queries = lock(&shared.queries);
    queries.clear();
}

pub(super) fn open_shared(root: &Path) -> Result<Arc<Shared>, LibraryError> {
    let key = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let shared = {
        let mut registry = lock(registry());
        registry.retain(|_, weak| weak.strong_count() > 0);
        match registry.get(&key).and_then(Weak::upgrade) {
            Some(shared) => shared,
            None => {
                let shared = Arc::new(Shared::new(key.clone()));
                registry.insert(key.clone(), Arc::downgrade(&shared));
                shared
            }
        }
    };
    initialize(&shared)?;
    Ok(shared)
}

pub(super) fn search(
    library: &Library,
    query: &str,
    options: &SearchOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<SearchHit>, LibraryError> {
    Ok(search_with_metrics(library, query, options, cancelled)?.0)
}

pub(super) fn search_with_metrics(
    library: &Library,
    query: &str,
    options: &SearchOptions,
    cancelled: &dyn Fn() -> bool,
) -> Result<(Vec<SearchHit>, SearchMetrics), LibraryError> {
    let needle = fold_query(query);
    if needle.is_empty() || options.limit == 0 {
        return Ok((Vec::new(), SearchMetrics::default()));
    }
    let shared = &library.shared;
    ensure_root_synced(shared)?;
    let mut metrics = SearchMetrics::default();
    if cancelled() {
        return Ok((Vec::new(), metrics));
    }
    let key = QueryKey {
        needle: needle.clone(),
        kind: options.kind.clone(),
        include_trashed: options.include_trashed,
        limit: options.limit,
    };
    let epoch = shared.epoch.load(Ordering::SeqCst);
    if index_ready(shared)
        && let Some(hits) = lock(&shared.queries).get(&key, epoch)
    {
        metrics.indexed = true;
        return Ok((hits, metrics));
    }
    match try_indexed_search(shared, &needle, options, cancelled, &mut metrics)? {
        Some(hits) => {
            metrics.indexed = true;
            if !cancelled() {
                lock(&shared.queries).insert(key, epoch, hits.clone());
            }
            Ok((hits, metrics))
        }
        None => {
            let mut scan_metrics = SearchMetrics::default();
            let hits = library.search_scan(&needle, options, cancelled, &mut scan_metrics)?;
            Ok((hits, scan_metrics))
        }
    }
}

fn try_indexed_search(
    shared: &Arc<Shared>,
    needle: &[char],
    options: &SearchOptions,
    cancelled: &dyn Fn() -> bool,
    metrics: &mut SearchMetrics,
) -> Result<Option<Vec<SearchHit>>, LibraryError> {
    let candidates = {
        let state = shared.state.read().unwrap_or_else(PoisonError::into_inner);
        let Some(live) = state.index.as_ref() else {
            drop(state);
            spawn_build(Arc::clone(shared));
            return Ok(None);
        };
        let grams = query_grams(needle);
        let mut base_uids = Vec::new();
        let mut entries: Vec<&GramEntry> = Vec::with_capacity(grams.len());
        let mut all_base = true;
        for gram in &grams {
            match live.base.grams.get(gram) {
                Some(entry) => entries.push(entry),
                None => {
                    all_base = false;
                    break;
                }
            }
        }
        if all_base && !entries.is_empty() {
            entries.sort_unstable_by_key(|entry| entry.count);
            let Some(first) = entries.first() else {
                return Ok(Some(Vec::new()));
            };
            let Some(mut acc) = live.base.decode_slots(first, &live.slot_uid, metrics) else {
                return Ok(None);
            };
            for entry in entries.iter().skip(1) {
                if acc.is_empty() {
                    break;
                }
                let Some(other) = live.base.decode_slots(entry, &live.slot_uid, metrics) else {
                    return Ok(None);
                };
                acc = intersect_sorted(&acc, &other);
            }
            base_uids = acc
                .into_iter()
                .filter_map(|slot| live.slot_uid.get(slot as usize).copied().flatten())
                .collect();
        }
        let mut uids = base_uids;
        uids.extend(live.overlay.candidates(&grams));
        uids.sort_unstable();
        uids.dedup();
        let mut candidates = Vec::with_capacity(uids.len());
        for uid in uids {
            let Some(id) = state.catalog.uid_to_id.get(&uid) else {
                continue;
            };
            let Some(entry) = state.catalog.entries.get(id) else {
                continue;
            };
            if !search_filter_matches(&entry.meta, options) {
                continue;
            }
            candidates.push(entry.meta.clone());
        }
        candidates
    };
    let root = shared.root.as_path();
    let mut candidates = candidates;
    candidates.sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
    let needle_text: String = needle.iter().collect();
    let needle_view = Needle {
        chars: needle,
        text: &needle_text,
    };
    let mut kept: BinaryHeap<Reverse<super::Ranked>> = BinaryHeap::new();
    for meta in candidates {
        if cancelled() {
            return Ok(Some(Vec::new()));
        }
        let floor = (kept.len() >= options.limit)
            .then(|| kept.peek().map(|worst| worst.0.0.score))
            .flatten();
        if floor.is_some_and(|floor| floor >= BEST_SCORE) {
            break;
        }
        metrics.candidates_verified += 1;
        if let Some(hit) = verify_doc(shared, root, &meta, &needle_view, floor, cancelled, metrics)
        {
            kept.push(Reverse(super::Ranked(hit)));
            if kept.len() > options.limit {
                kept.pop();
            }
        }
        if cancelled() {
            return Ok(Some(Vec::new()));
        }
    }
    let mut hits: Vec<SearchHit> = kept.into_iter().map(|ranked| ranked.0.0).collect();
    hits.sort_by(|a, b| super::rank(b, a));
    Ok(Some(hits))
}

fn search_filter_matches(meta: &DocMeta, options: &SearchOptions) -> bool {
    let kind = options.kind.as_ref().is_none_or(|kind| *kind == meta.kind);
    let trash = options.include_trashed || !meta.is_trashed();
    kind && trash
}

fn query_grams(needle: &[char]) -> Vec<Gram> {
    let width = needle.len().min(3);
    if width == 0 {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut grams = Vec::new();
    for start in 0..=needle.len() - width {
        let gram = Gram::from_chars(&needle[start..start + width]);
        if seen.insert(gram) {
            grams.push(gram);
        }
    }
    grams
}

fn find_ascii_ci(haystack: &str, needle_lower: &str) -> Option<(usize, usize)> {
    let haystack = haystack.as_bytes();
    let needle = needle_lower.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let last = haystack.len() - needle.len();
    for start in 0..=last {
        if haystack[start].to_ascii_lowercase() == needle[0]
            && haystack[start..start + needle.len()]
                .iter()
                .zip(needle)
                .all(|(byte, target)| byte.to_ascii_lowercase() == *target)
        {
            return Some((start, start + needle.len()));
        }
    }
    None
}

struct Needle<'a> {
    chars: &'a [char],
    text: &'a str,
}

fn verify_doc(
    shared: &Shared,
    root: &Path,
    meta: &DocMeta,
    needle: &Needle<'_>,
    floor: Option<u32>,
    cancelled: &dyn Fn() -> bool,
    metrics: &mut SearchMetrics,
) -> Option<SearchHit> {
    let needle_chars = needle.chars;
    let needle_text = needle.text;
    let wanted = |score: u32| floor.is_none_or(|floor| score > floor);
    let hit = |field, score, text: &str, (start, end): (usize, usize)| SearchHit {
        id: meta.id.clone(),
        kind: meta.kind.clone(),
        title: meta.title.clone(),
        field,
        snippet: snippet(text, start, end, 40),
        score,
        sort_time: meta.sort_time(),
    };
    let ascii_fast = needle_text.is_ascii();
    if wanted(super::TITLE_SCORE) {
        let range = if ascii_fast && meta.title.is_ascii() {
            find_ascii_ci(&meta.title, needle_text)
        } else {
            find_ci(&meta.title, needle_chars)
        };
        if let Some(range) = range {
            let score = if range.0 == 0 {
                BEST_SCORE
            } else {
                super::TITLE_SCORE
            };
            if wanted(score) {
                return Some(hit(SearchField::Title, score, &meta.title, range));
            }
        }
    }
    if wanted(super::TAG_SCORE) {
        for tag in &meta.tags {
            let range = if ascii_fast && tag.is_ascii() {
                find_ascii_ci(tag, needle_text)
            } else {
                find_ci(tag, needle_chars)
            };
            if let Some(range) = range {
                return Some(hit(SearchField::Title, super::TAG_SCORE, tag, range));
            }
        }
    }
    let doc_dir = root.join(&meta.id);
    if wanted(super::NOTES_SCORE)
        && let Some(cache) = cached_notes(shared, &meta.id, &doc_dir, metrics)
        && let Some(range) = cache.find_str(needle_text, needle_chars.len())
    {
        return Some(hit(
            SearchField::Notes,
            super::NOTES_SCORE,
            &cache.text,
            range,
        ));
    }
    if wanted(super::TRANSCRIPT_SCORE)
        && meta.kind == DocKind::Meeting
        && let Some(cache) = cached_transcript(shared, &meta.id, &doc_dir, metrics)
    {
        for (index, line) in cache.lines.iter().enumerate() {
            if index % 64 == 0 && cancelled() {
                return None;
            }
            if let Some(range) = line.find_str(needle_text, needle_chars.len()) {
                return Some(hit(
                    SearchField::Transcript,
                    super::TRANSCRIPT_SCORE,
                    &line.text,
                    range,
                ));
            }
        }
    }
    None
}

fn cached_notes(
    shared: &Shared,
    id: &str,
    doc_dir: &Path,
    metrics: &mut SearchMetrics,
) -> Option<Arc<TextCache>> {
    let source = doc_dir.join(NOTES_FILE);
    let stamp = Stamp::of(&source).ok().flatten();
    if let Some(value) = lock(&shared.cache).get_notes(id, stamp) {
        return value;
    }
    let (value, sidecar_bytes, source_bytes, parsed) = match stamp {
        Some(stamp) => {
            if let Some((cache, bytes)) = cache::read_notes_cache(doc_dir, stamp) {
                (Some(Arc::new(cache)), bytes, 0, false)
            } else {
                let (value, source_bytes, parsed) = cache::build_notes_from_source(doc_dir, stamp);
                (value, 0, source_bytes, parsed)
            }
        }
        None => (None, 0, 0, false),
    };
    metrics.sidecar_bytes_read += sidecar_bytes;
    metrics.source_bytes_read += source_bytes;
    if parsed {
        metrics.docs_parsed += 1;
    }
    let bytes = value.as_ref().map_or(0, |cache| cache.approx_bytes());
    lock(&shared.cache).insert(
        (id.to_string(), CacheKind::Notes),
        stamp,
        CachedValue::Notes(value.clone()),
        bytes,
    );
    value
}

fn cached_transcript(
    shared: &Shared,
    id: &str,
    doc_dir: &Path,
    metrics: &mut SearchMetrics,
) -> Option<Arc<TranscriptCache>> {
    let source = doc_dir.join(TRANSCRIPT_FILE);
    let stamp = Stamp::of(&source).ok().flatten();
    if let Some(value) = lock(&shared.cache).get_transcript(id, stamp) {
        return value;
    }
    let (value, sidecar_bytes, source_bytes, parsed) = match stamp {
        Some(stamp) => {
            if let Some((cache, bytes)) = cache::read_transcript_cache(doc_dir, stamp) {
                (Some(Arc::new(cache)), bytes, 0, false)
            } else {
                let (value, source_bytes, parsed) =
                    cache::build_transcript_from_source(doc_dir, stamp);
                (value, 0, source_bytes, parsed)
            }
        }
        None => (None, 0, 0, false),
    };
    metrics.sidecar_bytes_read += sidecar_bytes;
    metrics.source_bytes_read += source_bytes;
    if parsed {
        metrics.docs_parsed += 1;
    }
    let bytes = value.as_ref().map_or(0, |cache| cache.approx_bytes());
    lock(&shared.cache).insert(
        (id.to_string(), CacheKind::Transcript),
        stamp,
        CachedValue::Transcript(value.clone()),
        bytes,
    );
    value
}

fn add_unit_grams(text: &str, field: u8, map: &mut HashMap<Gram, (u8, u32)>) {
    let units = crate::text::search_units(text);
    let chars: Vec<char> = units.iter().map(|unit| unit.2).collect();
    for (index, ch) in chars.iter().enumerate() {
        let offset = u32::try_from(units[index].0).unwrap_or(MAX_OFFSET);
        map.entry(Gram::from_chars(&[*ch]))
            .or_insert((field, offset));
        if let Some(next) = chars.get(index + 1) {
            map.entry(Gram::from_chars(&[*ch, *next]))
                .or_insert((field, offset));
        }
        if let (Some(second), Some(third)) = (chars.get(index + 1), chars.get(index + 2)) {
            map.entry(Gram::from_chars(&[*ch, *second, *third]))
                .or_insert((field, offset));
        }
    }
}

fn add_cached_grams(cache_text: &TextCache, field: u8, map: &mut HashMap<Gram, (u8, u32)>) {
    let chars: Vec<char> = cache_text.folded_str().chars().collect();
    let starts = cache_text.unit_starts();
    for (index, ch) in chars.iter().enumerate() {
        let offset = starts.get(index).copied().unwrap_or(MAX_OFFSET);
        map.entry(Gram::from_chars(&[*ch]))
            .or_insert((field, offset));
        if let Some(next) = chars.get(index + 1) {
            map.entry(Gram::from_chars(&[*ch, *next]))
                .or_insert((field, offset));
        }
        if let (Some(second), Some(third)) = (chars.get(index + 1), chars.get(index + 2)) {
            map.entry(Gram::from_chars(&[*ch, *second, *third]))
                .or_insert((field, offset));
        }
    }
}

fn doc_grams_with_offsets(
    meta: &DocMeta,
    notes: Option<&TextCache>,
    transcript: Option<&TranscriptCache>,
) -> Vec<(Gram, u8, u32)> {
    let mut map: HashMap<Gram, (u8, u32)> = HashMap::new();
    add_unit_grams(&meta.title, FIELD_TITLE, &mut map);
    for tag in &meta.tags {
        add_unit_grams(tag, FIELD_TAG, &mut map);
    }
    if let Some(notes) = notes {
        add_cached_grams(notes, FIELD_NOTES, &mut map);
    }
    if meta.kind == DocKind::Meeting
        && let Some(transcript) = transcript
    {
        for line in &transcript.lines {
            add_cached_grams(line, FIELD_TRANSCRIPT, &mut map);
        }
    }
    map.into_iter()
        .map(|(gram, (field, offset))| (gram, field, offset))
        .collect()
}

fn doc_grams_for_disk(
    root: &Path,
    id: &str,
    meta: &DocMeta,
    doc_stamp: Option<Stamp>,
) -> (Vec<(Gram, u8, u32)>, FieldStamps) {
    let doc_dir = root.join(id);
    let notes = cache::load_or_build_notes(&doc_dir);
    let (transcript_stamp, transcript_value) = if meta.kind == DocKind::Meeting {
        let transcript = cache::load_or_build_transcript(&doc_dir);
        (transcript.stamp, transcript.value)
    } else {
        (
            Stamp::of(&doc_dir.join(TRANSCRIPT_FILE)).ok().flatten(),
            None,
        )
    };
    let grams = doc_grams_with_offsets(meta, notes.value.as_deref(), transcript_value.as_deref());
    let stamps = FieldStamps {
        doc: doc_stamp,
        notes: notes.stamp,
        transcript: transcript_stamp,
    };
    (grams, stamps)
}

fn rebuild_overlay_in_live(
    root: &Path,
    catalog: &mut CatalogState,
    live: &mut LiveIndex,
    uid: u32,
) {
    let Some(id) = catalog.uid_to_id.get(&uid).cloned() else {
        return;
    };
    if let Some(&slot) = live.id_to_slot.get(&id)
        && let Some(active) = live.slot_uid.get_mut(slot as usize)
    {
        *active = None;
    }
    live.overlay.remove_doc(uid);
    let Some(entry) = catalog.entries.get(&id) else {
        return;
    };
    let meta = entry.meta.clone();
    let doc_stamp = entry.stamps.doc;
    let (grams_with_offsets, stamps) = doc_grams_for_disk(root, &id, &meta, doc_stamp);
    if let Some(entry) = catalog.entries.get_mut(&id) {
        entry.stamps = stamps;
    }
    let grams = grams_with_offsets
        .into_iter()
        .map(|(gram, _, _)| gram)
        .collect();
    live.overlay.insert_doc(uid, grams);
}

fn dirty_doc(state: &mut State, root: &Path, uid: u32, need_build: &mut bool) {
    let over_cap = {
        let State { catalog, index, .. } = state;
        match index {
            Some(live) => {
                rebuild_overlay_in_live(root, catalog, live, uid);
                live.overlay.doc_grams.len() > MAX_OVERLAY_DOCS
                    || live.overlay.postings > MAX_OVERLAY_POSTINGS
                    || live.removed_slots > MAX_REMOVED_SLOTS
            }
            None => false,
        }
    };
    if over_cap {
        state.index = None;
        *need_build = true;
    }
}

fn deactivate_in_state(state: &mut State, id: &str, uid: u32) {
    if let Some(live) = state.index.as_mut() {
        live.deactivate(id, uid);
        live.removed_slots += 1;
    }
}

struct RootSync {
    entries_changed: bool,
    added: Vec<u32>,
    removed: Vec<(String, u32)>,
}

fn sync_root_locked(root: &Path, catalog: &mut CatalogState) -> RootSync {
    let mut sync = RootSync {
        entries_changed: false,
        added: Vec::new(),
        removed: Vec::new(),
    };
    let current = Stamp::of(root).ok().flatten();
    if catalog.root_stamp == current {
        return sync;
    }
    let Ok(read_dir) = fs::read_dir(root) else {
        catalog.root_stamp = current;
        return sync;
    };
    let mut names: Vec<String> = read_dir
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| super::is_valid_id(name))
        .collect();
    names.sort();
    let name_set: HashSet<&str> = names.iter().map(String::as_str).collect();
    let entry_ids: Vec<String> = catalog.entries.keys().cloned().collect();
    for id in entry_ids {
        if !name_set.contains(id.as_str())
            && let Some(entry) = catalog.remove_entry(&id)
        {
            sync.removed.push((id, entry.uid));
            sync.entries_changed = true;
        }
    }
    let broken_names: Vec<String> = catalog.broken.keys().cloned().collect();
    for name in broken_names {
        if !name_set.contains(name.as_str()) {
            catalog.broken.remove(&name);
            sync.entries_changed = true;
        }
    }
    for name in &names {
        if catalog.entries.contains_key(name) {
            continue;
        }
        match catalog::read_doc_meta(root, name) {
            Ok(meta) => {
                catalog.broken.remove(name);
                let stamps = FieldStamps::current(&root.join(name)).unwrap_or_default();
                let uid = catalog.insert_entry(name.clone(), meta, stamps);
                sync.added.push(uid);
                sync.entries_changed = true;
            }
            Err(error) => {
                let message = error.to_string();
                if catalog.broken.get(name) != Some(&message) {
                    catalog.broken.insert(name.clone(), message);
                    sync.entries_changed = true;
                }
            }
        }
    }
    catalog.root_stamp = current;
    sync
}

fn persist_catalog(root: &Path, catalog: &CatalogState) {
    let _ = catalog::save_catalog(root, catalog);
}

fn ensure_placeholder(root: &Path, name: &str) {
    let path = root.join(name);
    if !path.exists() {
        let _ = fs::File::create(path);
    }
}

fn apply_root_sync(
    state: &mut State,
    root: &Path,
    shared: &Arc<Shared>,
    sync: RootSync,
    need_build: &mut bool,
) -> bool {
    for (id, uid) in &sync.removed {
        deactivate_in_state(state, id, *uid);
    }
    for uid in &sync.added {
        let Some(id) = state.catalog.uid_to_id.get(uid).cloned() else {
            continue;
        };
        lock(&shared.cache).invalidate(&id);
        dirty_doc(state, root, *uid, need_build);
    }
    if state.index.is_none() && !state.catalog.entries.is_empty() {
        *need_build = true;
    }
    if sync.entries_changed {
        state.generation = state.generation.wrapping_add(1);
    }
    sync.entries_changed
}

fn ensure_root_synced(shared: &Arc<Shared>) -> Result<(), LibraryError> {
    let root = shared.root.as_path();
    let current = Stamp::of(root).ok().flatten();
    {
        let state = shared.state.read().unwrap_or_else(PoisonError::into_inner);
        if state.catalog_loaded && state.catalog.root_stamp == current {
            return Ok(());
        }
    }
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return Ok(());
        }
        let sync = {
            let State { catalog, .. } = &mut *state;
            sync_root_locked(root, catalog)
        };
        let changed = apply_root_sync(&mut state, root, shared, sync, &mut need_build);
        if changed {
            let State { catalog, .. } = &mut *state;
            persist_catalog(root, catalog);
            bump_epoch(shared);
        }
    }
    if need_build {
        spawn_build(Arc::clone(shared));
    }
    Ok(())
}

fn reconcile_all(shared: &Arc<Shared>) -> Result<(), LibraryError> {
    let root = shared.root.clone();
    let mut need_build = false;
    let mut changed = false;
    let mut persist = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return Ok(());
        }
        let before = state.generation;
        reconcile_locked(shared, &root, &mut state, &mut persist, &mut need_build);
        changed = before != state.generation;
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
        if persist {
            let State { catalog, .. } = &*state;
            persist_catalog(&root, catalog);
        }
    }
    if changed {
        bump_epoch(shared);
    }
    if need_build {
        spawn_build(Arc::clone(shared));
    }
    Ok(())
}

pub(super) fn list(library: &Library, filter: &ListFilter) -> Result<Listing, LibraryError> {
    ensure_root_synced(&library.shared)?;
    reconcile_all(&library.shared)?;
    let shared = &library.shared;
    let state = shared.state.read().unwrap_or_else(PoisonError::into_inner);
    let mut docs = Vec::new();
    for entry in state.catalog.entries.values() {
        if filter.matches(&entry.meta) {
            docs.push(entry.meta.clone());
        }
    }
    let broken: Vec<BrokenEntry> = state
        .catalog
        .broken
        .iter()
        .map(|(name, error)| BrokenEntry {
            name: name.clone(),
            error: error.clone(),
        })
        .collect();
    drop(state);
    docs.sort_by(|a, b| b.sort_time().cmp(&a.sort_time()).then(b.id.cmp(&a.id)));
    Ok(Listing { docs, broken })
}

fn initialize(shared: &Arc<Shared>) -> Result<(), LibraryError> {
    let root = shared.root.clone();
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            ensure_placeholder(&root, catalog::CATALOG_FILE);
            ensure_placeholder(&root, INDEX_FILE);
            match catalog::load_catalog(&root) {
                Some(catalog) => state.catalog = catalog,
                None => {
                    let scanned = catalog::scan_catalog(&root);
                    persist_catalog(&root, &scanned);
                    state.catalog = scanned;
                }
            }
            state.catalog_loaded = true;
        }
        if !state.base_checked {
            state.base_checked = true;
            if state.index.is_none() {
                if let Some(base) = load_base_index(&root) {
                    let base = Arc::new(base);
                    let active = LiveIndex::new(Arc::clone(&base), &state.catalog).active_uids();
                    let dirty_uids: Vec<u32> = state
                        .catalog
                        .entries
                        .values()
                        .map(|entry| entry.uid)
                        .filter(|uid| !active.contains(uid))
                        .collect();
                    if dirty_uids.len() <= MAX_OVERLAY_DOCS {
                        let mut live = LiveIndex::new(base, &state.catalog);
                        {
                            let State { catalog, .. } = &mut *state;
                            for uid in dirty_uids {
                                rebuild_overlay_in_live(&root, catalog, &mut live, uid);
                            }
                        }
                        if live.overlay.doc_grams.len() <= MAX_OVERLAY_DOCS
                            && live.overlay.postings <= MAX_OVERLAY_POSTINGS
                            && live.removed_slots <= MAX_REMOVED_SLOTS
                        {
                            state.index = Some(live);
                        } else {
                            need_build = true;
                        }
                    } else {
                        need_build = true;
                    }
                } else {
                    need_build = true;
                }
            }
        }
        let mut persist = false;
        let mut extra_build = false;
        reconcile_locked(shared, &root, &mut state, &mut persist, &mut extra_build);
        need_build |= extra_build;
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
        if persist {
            let State { catalog, .. } = &*state;
            persist_catalog(&root, catalog);
        }
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    } else {
        shared.ready_cv.notify_all();
    }
    Ok(())
}

fn reconcile_locked(
    shared: &Arc<Shared>,
    root: &Path,
    state: &mut State,
    persist: &mut bool,
    need_build: &mut bool,
) {
    let mut mutated = false;
    let sync = {
        let State { catalog, .. } = &mut *state;
        sync_root_locked(root, catalog)
    };
    if apply_root_sync(state, root, shared, sync, need_build) {
        *persist = true;
        mutated = true;
    }
    let ids: Vec<String> = state.catalog.entries.keys().cloned().collect();
    for id in ids {
        let doc_dir = root.join(&id);
        let Ok(current) = FieldStamps::current(&doc_dir) else {
            continue;
        };
        let Some(entry) = state.catalog.entries.get(&id) else {
            continue;
        };
        let old = entry.stamps;
        let uid = entry.uid;
        if current.doc.is_none() {
            state.catalog.remove_entry(&id);
            if doc_dir.is_dir() {
                state
                    .catalog
                    .broken
                    .insert(id.clone(), LibraryError::NotFound(id.clone()).to_string());
            }
            *persist = true;
            mutated = true;
            lock(&shared.cache).invalidate(&id);
            deactivate_in_state(state, &id, uid);
            continue;
        }
        let mut meta_changed = false;
        let mut postings_changed = false;
        if current.doc != old.doc {
            match catalog::read_doc_meta(root, &id) {
                Ok(meta) => {
                    if let Some(entry) = state.catalog.entries.get_mut(&id) {
                        postings_changed = entry.meta.title != meta.title
                            || entry.meta.tags != meta.tags
                            || entry.meta.kind != meta.kind;
                        entry.meta = meta;
                        entry.stamps.doc = current.doc;
                    }
                    meta_changed = true;
                }
                Err(error) => {
                    state.catalog.remove_entry(&id);
                    state.catalog.broken.insert(id.clone(), error.to_string());
                    *persist = true;
                    mutated = true;
                    lock(&shared.cache).invalidate(&id);
                    deactivate_in_state(state, &id, uid);
                    continue;
                }
            }
        }
        if current.notes != old.notes || current.transcript != old.transcript {
            if let Some(entry) = state.catalog.entries.get_mut(&id) {
                entry.stamps.notes = current.notes;
                entry.stamps.transcript = current.transcript;
            }
            postings_changed = true;
            mutated = true;
        }
        if meta_changed {
            *persist = true;
            mutated = true;
        }
        if postings_changed {
            lock(&shared.cache).invalidate(&id);
            dirty_doc(state, root, uid, need_build);
        }
    }
    let broken_names: Vec<String> = state.catalog.broken.keys().cloned().collect();
    for name in broken_names {
        if !root.join(&name).is_dir() {
            state.catalog.broken.remove(&name);
            *persist = true;
            mutated = true;
            continue;
        }
        match catalog::read_doc_meta(root, &name) {
            Ok(meta) => {
                state.catalog.broken.remove(&name);
                let stamps = FieldStamps::current(&root.join(&name)).unwrap_or_default();
                let uid = state.catalog.insert_entry(name.clone(), meta, stamps);
                *persist = true;
                mutated = true;
                lock(&shared.cache).invalidate(&name);
                dirty_doc(state, root, uid, need_build);
            }
            Err(error) => {
                let message = error.to_string();
                if state.catalog.broken.get(&name) != Some(&message) {
                    state.catalog.broken.insert(name, message);
                }
            }
        }
    }
    if state.index.is_none() && !state.catalog.entries.is_empty() {
        *need_build = true;
    }
    if mutated {
        state.generation = state.generation.wrapping_add(1);
    }
}

pub(super) fn refresh(shared: &Arc<Shared>) -> Result<(), LibraryError> {
    let root = shared.root.clone();
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return Ok(());
        }
        let mut persist = false;
        reconcile_locked(shared, &root, &mut state, &mut persist, &mut need_build);
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
        if persist {
            let State { catalog, .. } = &*state;
            persist_catalog(&root, catalog);
        }
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    }
    Ok(())
}

pub(super) fn wait_for_index(shared: &Shared, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut guard = lock(&shared.ready);
    loop {
        if shared
            .state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .index
            .is_some()
        {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let wait = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(20));
        let (next, _) = shared
            .ready_cv
            .wait_timeout(guard, wait)
            .unwrap_or_else(PoisonError::into_inner);
        guard = next;
    }
}

pub(super) fn index_ready(shared: &Shared) -> bool {
    shared
        .state
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .index
        .is_some()
}

struct BuildGuard {
    shared: Arc<Shared>,
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        self.shared.build_running.store(false, Ordering::Release);
        self.shared.ready_cv.notify_all();
    }
}

pub(super) fn spawn_build(shared: Arc<Shared>) {
    if shared.build_running.swap(true, Ordering::AcqRel) {
        return;
    }
    let worker_shared = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("cap-search-index".into())
        .spawn(move || {
            let _guard = BuildGuard {
                shared: Arc::clone(&worker_shared),
            };
            build_until_installed(&worker_shared);
        });
    if spawned.is_err() {
        shared.build_running.store(false, Ordering::Release);
    }
}

fn build_until_installed(shared: &Arc<Shared>) {
    let _build_lock = lock(&shared.build_lock);
    for _attempt in 0..4 {
        let root = shared.root.clone();
        let (snapshot, generation) = {
            let state = shared.state.read().unwrap_or_else(PoisonError::into_inner);
            let snapshot: Vec<(String, DocMeta, Option<Stamp>)> = state
                .catalog
                .entries
                .values()
                .map(|entry| (entry.meta.id.clone(), entry.meta.clone(), entry.stamps.doc))
                .collect();
            (snapshot, state.generation)
        };
        let base = build_base_index(&root, &snapshot);
        write_base_index(&root, &base);
        let base = Arc::new(base);
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if state.generation != generation {
            continue;
        }
        for slot in &base.slots {
            if let Some(entry) = state.catalog.entries.get_mut(&slot.id) {
                entry.stamps.notes = slot.stamps.notes;
                entry.stamps.transcript = slot.stamps.transcript;
            }
        }
        let live = LiveIndex::new(base, &state.catalog);
        state.index = Some(live);
        let State { catalog, .. } = &mut *state;
        persist_catalog(&root, catalog);
        drop(state);
        bump_epoch(shared);
        shared.ready_cv.notify_all();
        return;
    }
}

fn build_base_index(root: &Path, snapshot: &[(String, DocMeta, Option<Stamp>)]) -> BaseIndex {
    let mut slots = Vec::with_capacity(snapshot.len());
    let mut posting_map: HashMap<Gram, Vec<u64>> = HashMap::new();
    for (slot_index, (id, meta, doc_stamp)) in snapshot.iter().enumerate() {
        let (grams, stamps) = doc_grams_for_disk(root, id, meta, *doc_stamp);
        slots.push(BaseSlot {
            id: id.clone(),
            stamps,
        });
        let slot_bits = (slot_index as u64) << 32;
        for (gram, field, offset) in grams {
            let packed = slot_bits | (u64::from(field) << 30) | u64::from(offset.min(MAX_OFFSET));
            posting_map.entry(gram).or_default().push(packed);
        }
    }
    BaseIndex::from_postings(slots, posting_map)
}

pub(super) fn on_doc_saved(
    shared: &Arc<Shared>,
    id: &str,
    meta: &DocMeta,
    doc_stamp: Option<Stamp>,
) {
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return;
        }
        let existing = state
            .catalog
            .entries
            .get(id)
            .map(|entry| (entry.meta.clone(), entry.uid));
        let (uid, postings_changed) = match existing {
            Some((old_meta, uid)) => {
                let changed = old_meta.title != meta.title
                    || old_meta.tags != meta.tags
                    || old_meta.kind != meta.kind;
                if let Some(entry) = state.catalog.entries.get_mut(id) {
                    entry.meta = meta.clone();
                    entry.stamps.doc = doc_stamp;
                }
                (uid, changed)
            }
            None => {
                let stamps = FieldStamps {
                    doc: doc_stamp,
                    notes: None,
                    transcript: None,
                };
                (
                    state
                        .catalog
                        .insert_entry(id.to_string(), meta.clone(), stamps),
                    true,
                )
            }
        };
        state.catalog.broken.remove(id);
        state.generation = state.generation.wrapping_add(1);
        if postings_changed {
            dirty_doc(&mut state, &shared.root, uid, &mut need_build);
        }
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
        let State { catalog, .. } = &mut *state;
        persist_catalog(&shared.root, catalog);
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    }
}

pub(super) fn on_notes_written(shared: &Arc<Shared>, id: &str, json: &str) {
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return;
        }
        let Some(uid) = state.catalog.entries.get(id).map(|entry| entry.uid) else {
            return;
        };
        let doc_dir = shared.root.join(id);
        let stamp = Stamp::of(&doc_dir.join(NOTES_FILE)).ok().flatten();
        if let Some(stamp) = stamp {
            let _cache = cache::write_notes_text_cache(&doc_dir, stamp, json);
        }
        if let Some(entry) = state.catalog.entries.get_mut(id) {
            entry.stamps.notes = stamp;
        }
        state.generation = state.generation.wrapping_add(1);
        lock(&shared.cache).invalidate(id);
        dirty_doc(&mut state, &shared.root, uid, &mut need_build);
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    }
}

pub(super) fn on_transcript_written(shared: &Arc<Shared>, id: &str) {
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return;
        }
        let Some(uid) = state.catalog.entries.get(id).map(|entry| entry.uid) else {
            return;
        };
        let doc_dir = shared.root.join(id);
        let stamp = Stamp::of(&doc_dir.join(TRANSCRIPT_FILE)).ok().flatten();
        if let Some(stamp) = stamp {
            let _cache = cache::update_transcript_after_append(&doc_dir, stamp);
        }
        if let Some(entry) = state.catalog.entries.get_mut(id) {
            entry.stamps.transcript = stamp;
        }
        state.generation = state.generation.wrapping_add(1);
        lock(&shared.cache).invalidate(id);
        dirty_doc(&mut state, &shared.root, uid, &mut need_build);
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    }
}

pub(super) fn on_deleted(shared: &Arc<Shared>, id: &str) {
    let mut need_build = false;
    {
        let mut state = shared.state.write().unwrap_or_else(PoisonError::into_inner);
        if !state.catalog_loaded {
            return;
        }
        let Some(entry) = state.catalog.remove_entry(id) else {
            return;
        };
        state.catalog.broken.remove(id);
        state.generation = state.generation.wrapping_add(1);
        lock(&shared.cache).invalidate(id);
        deactivate_in_state(&mut state, id, entry.uid);
        if let Some(live) = state.index.as_ref()
            && live.removed_slots > MAX_REMOVED_SLOTS
        {
            state.index = None;
        }
        if state.index.is_none() && !state.catalog.entries.is_empty() {
            need_build = true;
        }
        let State { catalog, .. } = &mut *state;
        persist_catalog(&shared.root, catalog);
    }
    bump_epoch(shared);
    if need_build {
        spawn_build(Arc::clone(shared));
    }
}

pub(super) fn notify_transcript_appended(path: &Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let Some(doc_id) = parent.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let Some(root) = parent.parent() else {
        return;
    };
    let Ok(key) = fs::canonicalize(root) else {
        return;
    };
    let shared = {
        let registry = lock(registry());
        registry.get(&key).and_then(Weak::upgrade)
    };
    if let Some(shared) = shared {
        on_transcript_written(&shared, doc_id);
    }
}
