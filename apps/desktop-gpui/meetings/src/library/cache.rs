use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::catalog::{Stamp, hash64};
use super::{NOTES_FILE, TRANSCRIPT_FILE};

pub(super) const SIDECAR_DIR: &str = ".search";
const NOTES_CACHE_FILE: &str = "notes.cache";
const TRANSCRIPT_CACHE_FILE: &str = "transcript.cache";
const ENVELOPE_MAGIC: &[u8; 8] = b"CAPSIDC1";
const ENVELOPE_VERSION: u32 = 2;
const KIND_NOTES: u8 = 1;
const KIND_TRANSCRIPT: u8 = 2;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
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
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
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
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    let mut value = 0u32;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        if shift >= 32 {
            return None;
        }
        value |= u32::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

#[derive(Clone, Debug)]
enum Starts {
    Simple,
    Encoded(Vec<u8>),
}

#[derive(Clone, Debug)]
pub(super) struct TextCache {
    pub text: String,
    folded: String,
    starts: Starts,
    unit_count: usize,
}

impl TextCache {
    pub fn from_text(text: &str) -> Self {
        let units = crate::text::search_units(text);
        let simple = text.is_ascii()
            && units.len() == text.len()
            && units
                .iter()
                .enumerate()
                .all(|(index, unit)| unit.0 == index);
        let mut folded = String::with_capacity(text.len());
        let starts = if simple {
            for unit in &units {
                folded.push(unit.2);
            }
            Starts::Simple
        } else {
            let mut encoded = Writer::new();
            let mut prev = 0u32;
            for unit in &units {
                folded.push(unit.2);
                let start = u32::try_from(unit.0).unwrap_or(u32::MAX);
                encoded.uvarint(u64::from(start.saturating_sub(prev)));
                prev = start;
            }
            Starts::Encoded(encoded.bytes)
        };
        Self {
            text: text.to_string(),
            folded,
            starts,
            unit_count: units.len(),
        }
    }

    pub fn approx_bytes(&self) -> usize {
        self.text.len()
            + self.folded.len()
            + match &self.starts {
                Starts::Simple => 0,
                Starts::Encoded(bytes) => bytes.len(),
            }
    }

    pub(super) fn folded_str(&self) -> &str {
        &self.folded
    }

    pub(super) fn unit_starts(&self) -> Vec<u32> {
        match &self.starts {
            Starts::Simple => (0..self.folded.len() as u32).collect(),
            Starts::Encoded(bytes) => {
                let mut starts = Vec::with_capacity(self.unit_count);
                let mut pos = 0usize;
                let mut prev = 0u32;
                while starts.len() < self.unit_count {
                    let Some(delta) = read_varint(bytes, &mut pos) else {
                        break;
                    };
                    let Some(start) = prev.checked_add(delta) else {
                        break;
                    };
                    starts.push(start);
                    prev = start;
                }
                starts
            }
        }
    }

    fn unit_start_at(&self, target: usize) -> Option<u32> {
        match &self.starts {
            Starts::Simple => u32::try_from(target).ok(),
            Starts::Encoded(bytes) => {
                let mut pos = 0usize;
                let mut prev = 0u32;
                for _ in 0..=target {
                    let delta = read_varint(bytes, &mut pos)?;
                    prev = prev.checked_add(delta)?;
                }
                Some(prev)
            }
        }
    }

    fn unit_end(&self, unit: usize) -> Option<usize> {
        let start = self.unit_start_at(unit)? as usize;
        let len = self
            .text
            .get(start..)
            .and_then(|rest| rest.chars().next())
            .map_or(0, char::len_utf8);
        Some(start.saturating_add(len))
    }

    pub fn find_str(&self, needle_text: &str, needle_units: usize) -> Option<(usize, usize)> {
        if needle_text.is_empty() || needle_units == 0 || needle_units > self.unit_count {
            return None;
        }
        let from = self.folded.find(needle_text)?;
        let folded_end = from + needle_text.len();
        match &self.starts {
            Starts::Simple => Some((from, folded_end)),
            Starts::Encoded(_) => {
                let first_unit = self.folded.get(..from)?.chars().count();
                let end_unit = self.folded.get(..folded_end)?.chars().count();
                let last_unit = end_unit.checked_sub(1)?;
                let start = self.unit_start_at(first_unit)? as usize;
                let last_end = self.unit_end(last_unit)?;
                let to = if end_unit < self.unit_count {
                    (self.unit_start_at(end_unit)? as usize).max(last_end)
                } else {
                    self.text.len()
                };
                Some((start, to))
            }
        }
    }

    #[cfg(test)]
    pub fn find(&self, needle: &[char]) -> Option<(usize, usize)> {
        let needle_text: String = needle.iter().collect();
        self.find_str(&needle_text, needle.len())
    }

    fn encode(&self, writer: &mut Writer) {
        writer.bytes(self.text.as_bytes());
        writer.bytes(self.folded.as_bytes());
        match &self.starts {
            Starts::Simple => writer.u8(0),
            Starts::Encoded(bytes) => {
                writer.u8(1);
                writer.uvarint(self.unit_count as u64);
                writer.bytes(bytes);
            }
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Option<Self> {
        let text = std::str::from_utf8(reader.bytes()?).ok()?.to_string();
        let folded = std::str::from_utf8(reader.bytes()?).ok()?.to_string();
        let (starts, unit_count) = match reader.u8()? {
            0 => {
                if !text.is_ascii() || folded.len() != text.len() || !folded.is_ascii() {
                    return None;
                }
                (Starts::Simple, folded.len())
            }
            1 => {
                let unit_count = usize::try_from(reader.uvarint()?).ok()?;
                let bytes = reader.bytes()?;
                if bytes.is_empty() || unit_count == 0 {
                    return None;
                }
                (Starts::Encoded(bytes.to_vec()), unit_count)
            }
            _ => return None,
        };
        Some(Self {
            text,
            folded,
            starts,
            unit_count,
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct TranscriptCache {
    pub lines: Vec<TextCache>,
}

impl TranscriptCache {
    fn from_bytes(bytes: &[u8]) -> Self {
        let mut cache = Self::default();
        cache.extend_from_bytes(bytes);
        cache
    }

    fn extend_from_bytes(&mut self, bytes: &[u8]) {
        for chunk in bytes.split(|byte| *byte == b'\n') {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(chunk) else {
                continue;
            };
            let text = value
                .pointer("/utterance/text")
                .or_else(|| value.get("text"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if text.is_empty() {
                continue;
            }
            self.lines.push(TextCache::from_text(text));
        }
    }

    pub fn approx_bytes(&self) -> usize {
        self.lines.iter().map(TextCache::approx_bytes).sum()
    }

    fn encode(&self, writer: &mut Writer) {
        writer.uvarint(self.lines.len() as u64);
        for line in &self.lines {
            line.encode(writer);
        }
    }

    fn decode(reader: &mut Reader<'_>) -> Option<Self> {
        let count = usize::try_from(reader.uvarint()?).ok()?;
        let mut lines = Vec::with_capacity(count.min(1_000_000));
        for _ in 0..count {
            lines.push(TextCache::decode(reader)?);
        }
        Some(Self { lines })
    }
}

pub(super) struct Loaded<T> {
    pub stamp: Option<Stamp>,
    pub value: Option<Arc<T>>,
}

struct Envelope {
    kind: u8,
    stamp: Option<Stamp>,
    source_hash: u64,
    body_start: usize,
    bytes: Vec<u8>,
}

fn parse_envelope(bytes: Vec<u8>) -> Option<Envelope> {
    if bytes.len() < 28 || &bytes[..8] != ENVELOPE_MAGIC {
        return None;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    if version != ENVELOPE_VERSION {
        return None;
    }
    let expected_hash = u64::from_le_bytes(bytes[12..20].try_into().ok()?);
    let payload_len = u64::from_le_bytes(bytes[20..28].try_into().ok()?);
    let payload = bytes.get(28..)?;
    if payload.len() as u64 != payload_len || hash64(payload) != expected_hash {
        return None;
    }
    let mut reader = Reader::new(payload);
    let kind = reader.u8()?;
    let stamp = reader.stamp()?;
    let source_hash = reader.uvarint()?;
    let body_start = 28 + reader.pos;
    Some(Envelope {
        kind,
        stamp,
        source_hash,
        body_start,
        bytes,
    })
}

fn encode_envelope(kind: u8, stamp: Option<Stamp>, source_hash: u64, body: &[u8]) -> Vec<u8> {
    let mut payload_writer = Writer::new();
    payload_writer.u8(kind);
    payload_writer.stamp(stamp);
    payload_writer.uvarint(source_hash);
    let header_len = payload_writer.bytes.len();
    let payload_len = header_len + body.len();
    let mut payload = Vec::with_capacity(payload_len);
    payload.extend_from_slice(&payload_writer.bytes);
    payload.extend_from_slice(body);
    let mut bytes = Vec::with_capacity(28 + payload.len());
    bytes.extend_from_slice(ENVELOPE_MAGIC);
    bytes.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
    bytes.extend_from_slice(&hash64(&payload).to_le_bytes());
    bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&payload);
    bytes
}

fn sidecar_dir(doc_dir: &Path) -> io::Result<std::path::PathBuf> {
    let dir = doc_dir.join(SIDECAR_DIR);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn write_sidecar(doc_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dir = sidecar_dir(doc_dir)?;
    let tmp = dir.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        drop(file);
        fs::rename(&tmp, dir.join(name))
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn read_sidecar(doc_dir: &Path, name: &str, kind: u8) -> Option<Envelope> {
    let bytes = fs::read(doc_dir.join(SIDECAR_DIR).join(name)).ok()?;
    let envelope = parse_envelope(bytes)?;
    (envelope.kind == kind).then_some(envelope)
}

pub(super) fn read_notes_cache(doc_dir: &Path, stamp: Stamp) -> Option<(TextCache, u64)> {
    let envelope = read_sidecar(doc_dir, NOTES_CACHE_FILE, KIND_NOTES)?;
    if envelope.stamp != Some(stamp) {
        return None;
    }
    let bytes_read = envelope.bytes.len() as u64;
    let mut reader = Reader::new(&envelope.bytes[envelope.body_start..]);
    let cache = TextCache::decode(&mut reader)?;
    reader.is_empty().then_some((cache, bytes_read))
}

pub(super) fn build_notes_from_source(
    doc_dir: &Path,
    stamp: Stamp,
) -> (Option<Arc<TextCache>>, u64, bool) {
    let path = doc_dir.join(NOTES_FILE);
    let Ok(json) = fs::read_to_string(&path) else {
        return (None, 0, false);
    };
    let source_bytes = json.len() as u64;
    let text = super::notes_text(&json);
    let cache = Arc::new(TextCache::from_text(&text));
    let mut writer = Writer::new();
    cache.encode(&mut writer);
    let bytes = encode_envelope(
        KIND_NOTES,
        Some(stamp),
        hash64(json.as_bytes()),
        &writer.bytes,
    );
    let _ = write_sidecar(doc_dir, NOTES_CACHE_FILE, &bytes);
    (Some(cache), source_bytes, true)
}

pub(super) fn load_or_build_notes(doc_dir: &Path) -> Loaded<TextCache> {
    let path = doc_dir.join(NOTES_FILE);
    let stamp = Stamp::of(&path).unwrap_or_default();
    let Some(stamp) = stamp else {
        return Loaded {
            stamp: None,
            value: None,
        };
    };
    if let Some((cache, _)) = read_notes_cache(doc_dir, stamp) {
        return Loaded {
            stamp: Some(stamp),
            value: Some(Arc::new(cache)),
        };
    }
    let (value, _, _) = build_notes_from_source(doc_dir, stamp);
    Loaded {
        stamp: Some(stamp),
        value,
    }
}

pub(super) fn read_transcript_cache(
    doc_dir: &Path,
    stamp: Stamp,
) -> Option<(TranscriptCache, u64)> {
    let envelope = read_sidecar(doc_dir, TRANSCRIPT_CACHE_FILE, KIND_TRANSCRIPT)?;
    if envelope.stamp != Some(stamp) {
        return None;
    }
    let bytes_read = envelope.bytes.len() as u64;
    let mut reader = Reader::new(&envelope.bytes[envelope.body_start..]);
    let cache = TranscriptCache::decode(&mut reader)?;
    reader.is_empty().then_some((cache, bytes_read))
}

fn read_transcript_cache_any(doc_dir: &Path) -> Option<(Option<Stamp>, u64, TranscriptCache, u64)> {
    let envelope = read_sidecar(doc_dir, TRANSCRIPT_CACHE_FILE, KIND_TRANSCRIPT)?;
    let bytes_read = envelope.bytes.len() as u64;
    let mut reader = Reader::new(&envelope.bytes[envelope.body_start..]);
    let cache = TranscriptCache::decode(&mut reader)?;
    reader
        .is_empty()
        .then_some((envelope.stamp, envelope.source_hash, cache, bytes_read))
}

pub(super) fn build_transcript_from_source(
    doc_dir: &Path,
    stamp: Stamp,
) -> (Option<Arc<TranscriptCache>>, u64, bool) {
    let path = doc_dir.join(TRANSCRIPT_FILE);
    let Ok(bytes) = fs::read(&path) else {
        return (None, 0, false);
    };
    let source_bytes = bytes.len() as u64;
    let cache = Arc::new(TranscriptCache::from_bytes(&bytes));
    let mut writer = Writer::new();
    cache.encode(&mut writer);
    let envelope = encode_envelope(KIND_TRANSCRIPT, Some(stamp), hash64(&bytes), &writer.bytes);
    let _ = write_sidecar(doc_dir, TRANSCRIPT_CACHE_FILE, &envelope);
    (Some(cache), source_bytes, true)
}

pub(super) fn load_or_build_transcript(doc_dir: &Path) -> Loaded<TranscriptCache> {
    let path = doc_dir.join(TRANSCRIPT_FILE);
    let stamp = Stamp::of(&path).unwrap_or_default();
    let Some(stamp) = stamp else {
        return Loaded {
            stamp: None,
            value: None,
        };
    };
    if let Some((cache, _)) = read_transcript_cache(doc_dir, stamp) {
        return Loaded {
            stamp: Some(stamp),
            value: Some(Arc::new(cache)),
        };
    }
    let (value, _, _) = build_transcript_from_source(doc_dir, stamp);
    Loaded {
        stamp: Some(stamp),
        value,
    }
}

pub(super) fn update_transcript_after_append(
    doc_dir: &Path,
    new_stamp: Stamp,
) -> Option<Arc<TranscriptCache>> {
    let path = doc_dir.join(TRANSCRIPT_FILE);
    if let Some((Some(old_stamp), old_hash, mut old_cache, _)) = read_transcript_cache_any(doc_dir)
    {
        if old_stamp == new_stamp {
            return Some(Arc::new(old_cache));
        }
        if old_stamp.len < new_stamp.len {
            let Ok(bytes) = fs::read(&path) else {
                return None;
            };
            let old_len = usize::try_from(old_stamp.len).ok()?;
            if bytes.len() as u64 >= new_stamp.len && hash64(bytes.get(..old_len)?) == old_hash {
                old_cache.extend_from_bytes(bytes.get(old_len..)?);
                let mut writer = Writer::new();
                old_cache.encode(&mut writer);
                let envelope = encode_envelope(
                    KIND_TRANSCRIPT,
                    Some(new_stamp),
                    hash64(&bytes),
                    &writer.bytes,
                );
                let _ = write_sidecar(doc_dir, TRANSCRIPT_CACHE_FILE, &envelope);
                return Some(Arc::new(old_cache));
            }
        }
    }
    let (value, _, _) = build_transcript_from_source(doc_dir, new_stamp);
    value
}

pub(super) fn write_notes_text_cache(doc_dir: &Path, stamp: Stamp, json: &str) -> Arc<TextCache> {
    let text = super::notes_text(json);
    let cache = Arc::new(TextCache::from_text(&text));
    let mut writer = Writer::new();
    cache.encode(&mut writer);
    let bytes = encode_envelope(
        KIND_NOTES,
        Some(stamp),
        hash64(json.as_bytes()),
        &writer.bytes,
    );
    let _ = write_sidecar(doc_dir, NOTES_CACHE_FILE, &bytes);
    cache
}
