use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::{DOC_FILE, DocMeta, LibraryError, NOTES_FILE, TRANSCRIPT_FILE};

pub(super) const CATALOG_FILE: &str = ".search-catalog";
const MAGIC: &[u8; 8] = b"CAPCAT01";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Stamp {
    pub len: u64,
    pub mtime_ns: u64,
}

impl Stamp {
    pub fn from_metadata(meta: &fs::Metadata) -> Self {
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| {
                d.as_secs()
                    .saturating_mul(1_000_000_000)
                    .saturating_add(u64::from(d.subsec_nanos()))
            });
        Self {
            len: meta.len(),
            mtime_ns,
        }
    }

    pub fn of(path: &Path) -> io::Result<Option<Self>> {
        match fs::metadata(path) {
            Ok(meta) => Ok(Some(Self::from_metadata(&meta))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn to_array(self) -> [u64; 2] {
        [self.len, self.mtime_ns]
    }

    fn from_array(values: [u64; 2]) -> Self {
        Self {
            len: values[0],
            mtime_ns: values[1],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FieldStamps {
    pub doc: Option<Stamp>,
    pub notes: Option<Stamp>,
    pub transcript: Option<Stamp>,
}

impl FieldStamps {
    pub fn current(doc_dir: &Path) -> io::Result<Self> {
        Ok(Self {
            doc: Stamp::of(&doc_dir.join(DOC_FILE))?,
            notes: Stamp::of(&doc_dir.join(NOTES_FILE))?,
            transcript: Stamp::of(&doc_dir.join(TRANSCRIPT_FILE))?,
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct CatalogEntry {
    pub meta: DocMeta,
    pub stamps: FieldStamps,
    pub uid: u32,
}

#[derive(Debug, Default)]
pub(super) struct CatalogState {
    pub entries: BTreeMap<String, CatalogEntry>,
    pub uid_to_id: HashMap<u32, String>,
    pub next_uid: u32,
    pub broken: BTreeMap<String, String>,
    pub root_stamp: Option<Stamp>,
}

impl CatalogState {
    pub fn alloc_uid(&mut self) -> u32 {
        let uid = self.next_uid;
        self.next_uid = self.next_uid.wrapping_add(1);
        uid
    }

    pub fn insert_entry(&mut self, id: String, meta: DocMeta, stamps: FieldStamps) -> u32 {
        if let Some(old) = self.entries.remove(&id) {
            self.uid_to_id.remove(&old.uid);
        }
        let uid = self.alloc_uid();
        self.uid_to_id.insert(uid, id.clone());
        self.entries.insert(id, CatalogEntry { meta, stamps, uid });
        uid
    }

    pub fn remove_entry(&mut self, id: &str) -> Option<CatalogEntry> {
        let entry = self.entries.remove(id)?;
        self.uid_to_id.remove(&entry.uid);
        Some(entry)
    }
}

#[derive(Serialize, Deserialize)]
struct CatalogFile {
    version: u32,
    entries: Vec<CatalogEntryWire>,
    root_stamp: Option<[u64; 2]>,
    #[serde(default)]
    broken: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
struct CatalogEntryWire {
    meta: DocMeta,
    doc: Option<[u64; 2]>,
    notes: Option<[u64; 2]>,
    transcript: Option<[u64; 2]>,
}

pub(super) fn hash64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let word = u64::from_le_bytes(*chunk);
        hash ^= word;
        hash = hash.wrapping_mul(0x100_0000_01b3);
        hash ^= hash >> 29;
    }
    for byte in remainder {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash ^ (bytes.len() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

pub(super) fn read_doc_meta(root: &Path, id: &str) -> Result<DocMeta, LibraryError> {
    if !super::is_valid_id(id) {
        return Err(LibraryError::InvalidId(id.to_string()));
    }
    let path = root.join(id).join(DOC_FILE);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(LibraryError::NotFound(id.to_string()));
        }
        Err(error) => return Err(error.into()),
    };
    let mut meta: DocMeta = serde_json::from_slice(&bytes)?;
    meta.id = id.to_string();
    Ok(meta)
}

pub(super) fn load_catalog(root: &Path) -> Option<CatalogState> {
    let bytes = fs::read(root.join(CATALOG_FILE)).ok()?;
    parse_catalog(&bytes)
}

fn parse_catalog(bytes: &[u8]) -> Option<CatalogState> {
    if bytes.len() < 28 || &bytes[..8] != MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != VERSION {
        return None;
    }
    let expected_hash = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
    let payload_len = u64::from_le_bytes(bytes[20..28].try_into().ok()?);
    let payload = bytes.get(28..)?;
    if payload.len() as u64 != payload_len || hash64(payload) != expected_hash {
        return None;
    }
    let file: CatalogFile = serde_json::from_slice(payload).ok()?;
    if file.version != VERSION {
        return None;
    }
    let mut state = CatalogState {
        root_stamp: file.root_stamp.map(Stamp::from_array),
        ..CatalogState::default()
    };
    for (name, error) in file.broken {
        if !super::is_valid_id(&name) {
            return None;
        }
        state.broken.insert(name, error);
    }
    for wire in file.entries {
        let id = wire.meta.id.clone();
        if !super::is_valid_id(&id) || state.entries.contains_key(&id) {
            return None;
        }
        let stamps = FieldStamps {
            doc: wire.doc.map(Stamp::from_array),
            notes: wire.notes.map(Stamp::from_array),
            transcript: wire.transcript.map(Stamp::from_array),
        };
        state.insert_entry(id, wire.meta, stamps);
    }
    Some(state)
}

pub(super) fn save_catalog(root: &Path, catalog: &CatalogState) -> io::Result<()> {
    let entries: Vec<CatalogEntryWire> = catalog
        .entries
        .values()
        .map(|entry| CatalogEntryWire {
            meta: entry.meta.clone(),
            doc: entry.stamps.doc.map(Stamp::to_array),
            notes: entry.stamps.notes.map(Stamp::to_array),
            transcript: entry.stamps.transcript.map(Stamp::to_array),
        })
        .collect();
    let file = CatalogFile {
        version: VERSION,
        entries,
        root_stamp: catalog.root_stamp.map(Stamp::to_array),
        broken: catalog
            .broken
            .iter()
            .map(|(name, error)| (name.clone(), error.clone()))
            .collect(),
    };
    let payload = serde_json::to_vec(&file)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut bytes = Vec::with_capacity(28 + payload.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&hash64(&payload).to_le_bytes());
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&payload);
    fs::write(root.join(CATALOG_FILE), bytes)
}

pub(super) fn scan_catalog(root: &Path) -> CatalogState {
    let mut state = CatalogState::default();
    let Ok(entries) = fs::read_dir(root) else {
        return state;
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| super::is_valid_id(name))
        .collect();
    names.sort();
    for name in names {
        match read_doc_meta(root, &name) {
            Ok(meta) => {
                let stamps = FieldStamps::current(&root.join(&name)).unwrap_or_default();
                state.insert_entry(name, meta, stamps);
            }
            Err(error) => {
                state.broken.insert(name, error.to_string());
            }
        }
    }
    state.root_stamp = Stamp::of(root).ok().flatten();
    state
}
