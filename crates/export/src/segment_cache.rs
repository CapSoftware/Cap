use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cap_enc_ffmpeg::aac::AacStreamParams;

pub(crate) type CacheKey = [u8; 32];
type OwnerTag = [u8; 8];
type EntryId = (Option<OwnerTag>, CacheKey);

const MAGIC_VERSION: &[u8; 8] = b"CAPSEGC1";
const HEADER_LEN: usize = 88;
const KIND_VIDEO: u8 = 1;
const KIND_AUDIO: u8 = 2;
const TEMP_PREFIX: &str = ".cap-seg-";
const VIDEO_EXT: &str = "vseg";
const AUDIO_EXT: &str = "aseg";
const STALE_TEMP_AGE: Duration = Duration::from_secs(600);
const MTIME_TOUCH_INTERVAL: Duration = Duration::from_secs(60);

static OPEN_CACHES: LazyLock<Mutex<HashMap<PathBuf, Weak<SegmentCacheInner>>>> =
    LazyLock::new(Default::default);
static EVICTED_ENTRIES: AtomicU64 = AtomicU64::new(0);

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SegmentCache>();
};

#[derive(Clone)]
pub struct SegmentCache {
    inner: Arc<SegmentCacheInner>,
    owner: Option<OwnerTag>,
    recording_deleted: Arc<AtomicBool>,
    keeps_other_recordings: bool,
}

struct SegmentCacheInner {
    directory: PathBuf,
    budget_bytes: AtomicU64,
    pinned: Mutex<HashMap<EntryId, usize>>,
    lru_clock: AtomicU64,
    lru_order: Mutex<HashMap<EntryId, (u128, u64)>>,
    used_bytes: Mutex<u64>,
    recordings: Mutex<HashMap<OwnerTag, Arc<AtomicBool>>>,
}

struct CacheFile {
    id: EntryId,
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedPacket {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub is_key: bool,
    pub data: Vec<u8>,
}

impl CachedPacket {
    pub(crate) fn from_ffmpeg(packet: &ffmpeg::Packet) -> Self {
        Self {
            pts: packet.pts().unwrap_or(0),
            dts: packet.dts().unwrap_or(0),
            duration: packet.duration(),
            is_key: packet.is_key(),
            data: packet.data().unwrap_or_default().to_vec(),
        }
    }

    pub(crate) fn from_local_video(local_idx: i64, packet: &ffmpeg::Packet) -> Self {
        Self {
            pts: local_idx,
            dts: local_idx,
            duration: 1,
            is_key: packet.is_key(),
            data: packet.data().unwrap_or_default().to_vec(),
        }
    }

    pub(crate) fn to_ffmpeg_rescaled(
        &self,
        stream_idx: usize,
        in_tb: ffmpeg::Rational,
        out_tb: ffmpeg::Rational,
    ) -> ffmpeg::Packet {
        let mut pkt = ffmpeg::Packet::copy(&self.data);
        pkt.set_pts(Some(self.pts));
        pkt.set_dts(Some(self.dts));
        pkt.set_duration(self.duration);
        if self.is_key {
            pkt.set_flags(ffmpeg::packet::Flags::KEY);
        }
        pkt.set_stream(stream_idx);
        pkt.rescale_ts(in_tb, out_tb);
        pkt
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CachedVideoSegment {
    pub frame_count: u32,
    pub extradata: Vec<u8>,
    pub thumbnail_jpeg: Vec<u8>,
    pub packets: Vec<CachedPacket>,
}

#[derive(Clone, Debug)]
pub(crate) struct VerifiedVideoMeta {
    pub extradata: Vec<u8>,
    pub first_packet: Vec<u8>,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedAudioTrack {
    pub params: Option<AacStreamParams>,
    pub packets: Vec<CachedPacket>,
}

pub(crate) struct PinGuard {
    cache: SegmentCache,
    entries: Vec<EntryId>,
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        let mut used_bytes = self.cache.inner.lock_used_bytes();
        let mut pinned = self.cache.lock_pinned();
        for entry in &self.entries {
            if let Some(count) = pinned.get_mut(entry) {
                *count = count.saturating_sub(1);
            }
        }
        pinned.retain(|_, count| *count > 0);
        if self.cache.recording_deleted.load(Ordering::Acquire) {
            for entry in &self.entries {
                if !pinned.contains_key(entry) {
                    let (_, key) = entry;
                    for path in [self.cache.video_path(key), self.cache.audio_path(key)] {
                        self.cache.discard(&path, &mut used_bytes);
                    }
                    self.cache.forget_touched(entry);
                }
            }
        }
        drop(pinned);
        drop(used_bytes);
        self.cache.trim();
    }
}

fn packets_len(packets: &[CachedPacket]) -> usize {
    packets.iter().map(|p| 29 + p.data.len()).sum()
}

impl CachedVideoSegment {
    pub(crate) fn stored_bytes(&self) -> u64 {
        let metadata = HEADER_LEN + 12 + self.extradata.len() + self.thumbnail_jpeg.len();
        (metadata + packets_len(&self.packets)) as u64
    }
}

impl CachedAudioTrack {
    pub(crate) fn stored_bytes(&self) -> u64 {
        let track = self.params.as_ref().map_or(0, |params| {
            42 + params.codec_name.len() + params.extradata.len() + packets_len(&self.packets)
        });
        (HEADER_LEN + 1 + track) as u64
    }
}

impl SegmentCacheInner {
    fn lock_used_bytes(&self) -> MutexGuard<'_, u64> {
        self.used_bytes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl SegmentCache {
    pub fn open(directory: PathBuf, budget_bytes: u64) -> io::Result<Self> {
        let cache = Self::open_untrimmed(directory)?;
        cache.set_budget(budget_bytes);
        cache.trim();
        Ok(cache)
    }

    pub fn open_untrimmed(directory: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let inner = {
            let mut open_caches = OPEN_CACHES.lock().unwrap_or_else(PoisonError::into_inner);
            open_caches.retain(|_, cache| cache.strong_count() > 0);
            let key = fs::canonicalize(&directory).unwrap_or_else(|_| directory.clone());
            open_caches
                .get(&key)
                .and_then(Weak::upgrade)
                .unwrap_or_else(|| {
                    let inner = Arc::new(SegmentCacheInner {
                        directory,
                        budget_bytes: AtomicU64::new(u64::MAX),
                        pinned: Mutex::new(HashMap::new()),
                        lru_clock: AtomicU64::new(1),
                        lru_order: Mutex::new(HashMap::new()),
                        used_bytes: Mutex::new(0),
                        recordings: Mutex::new(HashMap::new()),
                    });
                    let _closed = open_caches.insert(key, Arc::downgrade(&inner));
                    inner
                })
        };
        let mut used_bytes = inner.lock_used_bytes();
        *used_bytes = scan_directory_bytes(&inner.directory);
        drop(used_bytes);
        Ok(Self {
            inner,
            owner: None,
            recording_deleted: Arc::default(),
            keeps_other_recordings: false,
        })
    }

    pub fn is_open(directory: &Path) -> bool {
        let key = fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
        OPEN_CACHES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .is_some_and(|cache| cache.strong_count() > 0)
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.inner.directory
    }

    pub fn used_bytes(&self) -> u64 {
        *self.inner.lock_used_bytes()
    }

    pub fn set_budget(&self, budget_bytes: u64) {
        self.inner
            .budget_bytes
            .store(budget_bytes, Ordering::Relaxed);
    }

    pub fn trim(&self) {
        self.make_room_for(0, &mut self.inner.lock_used_bytes());
    }

    pub fn evicted_entries() -> u64 {
        EVICTED_ENTRIES.load(Ordering::Acquire)
    }

    pub fn for_recording(&self, project_path: impl AsRef<Path>) -> Self {
        let owner = owner_tag_for_project(project_path.as_ref());
        let recording_deleted = Arc::clone(self.lock_recordings().entry(owner).or_default());
        Self {
            inner: Arc::clone(&self.inner),
            owner: Some(owner),
            recording_deleted,
            keeps_other_recordings: false,
        }
    }

    pub(crate) fn scoped_to(&self, project_path: &Path) -> Self {
        if self.owner.is_some() {
            self.clone()
        } else {
            self.for_recording(project_path)
        }
    }

    pub(crate) fn keeping_other_recordings(&self) -> Self {
        Self {
            keeps_other_recordings: true,
            ..self.clone()
        }
    }

    pub fn remove_recording(&self, project_path: impl AsRef<Path>) -> io::Result<()> {
        let target_owner = owner_tag_for_project(project_path.as_ref());
        let mut used_bytes = self.inner.lock_used_bytes();
        if let Some(deleted) = self.lock_recordings().remove(&target_owner) {
            deleted.store(true, Ordering::Release);
        }
        let entries = match fs::read_dir(&self.inner.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let pinned = self.lock_pinned();
        let mut removed_bytes = 0u64;
        let mut removed_ids = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let path = entry.path();
            let Some((Some(owner), key)) = parse_cache_filename(&path) else {
                continue;
            };
            if owner != target_owner || pinned.contains_key(&(Some(owner), key)) {
                continue;
            }
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(&path) {
                Ok(()) => {
                    EVICTED_ENTRIES.fetch_add(1, Ordering::AcqRel);
                    removed_bytes = removed_bytes.saturating_add(len);
                    removed_ids.push((Some(owner), key));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    removed_ids.push((Some(owner), key));
                }
                Err(error) => return Err(error),
            }
        }
        if !removed_ids.is_empty() {
            let mut lru = self
                .inner
                .lru_order
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for id in removed_ids {
                let _forgotten = lru.remove(&id);
            }
        }
        *used_bytes = used_bytes.saturating_sub(removed_bytes);
        Ok(())
    }

    pub fn remove_unused(&self, max_age: Duration) -> io::Result<usize> {
        let now = SystemTime::now();
        let mut used_bytes = self.inner.lock_used_bytes();
        let entries = self.list_entries()?;
        let pinned = self.lock_pinned();
        let mut removed = 0;
        for entry in entries {
            let unused = now
                .duration_since(entry.modified)
                .is_ok_and(|age| age >= max_age);
            if unused && !pinned.contains_key(&entry.id) && fs::remove_file(&entry.path).is_ok() {
                EVICTED_ENTRIES.fetch_add(1, Ordering::AcqRel);
                self.forget_touched(&entry.id);
                *used_bytes = used_bytes.saturating_sub(entry.len);
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub(crate) fn has_any_video_entries(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.inner.directory) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some(VIDEO_EXT) {
                continue;
            }
            if let Some(expected_owner) = self.owner {
                if let Some((Some(owner), _)) = parse_cache_filename(&path)
                    && owner == expected_owner
                {
                    return true;
                }
            } else if parse_cache_filename(&path).is_some() {
                return true;
            }
        }
        false
    }

    pub fn remove_all(&self) -> io::Result<()> {
        let mut used_bytes = self.inner.lock_used_bytes();
        let entries = match fs::read_dir(&self.inner.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let path = entry.path();
            if is_cache_file(&path) || is_temp_file(&path) {
                match fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
        }
        self.inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        *used_bytes = 0;
        Ok(())
    }

    pub(crate) fn pin(&self, keys: impl IntoIterator<Item = CacheKey>) -> PinGuard {
        let entries: Vec<EntryId> = keys.into_iter().map(|key| (self.owner, key)).collect();
        let mut pinned = self.lock_pinned();
        for entry in &entries {
            *pinned.entry(*entry).or_insert(0) += 1;
        }
        PinGuard {
            cache: self.clone(),
            entries,
        }
    }

    fn entry_id(&self, key: &CacheKey) -> EntryId {
        (self.owner, *key)
    }

    fn entry_filename(&self, key: &CacheKey, ext: &str) -> String {
        match self.owner {
            Some(owner) => format!("{}-{}.{ext}", hex_bytes(&owner), hex_key(key)),
            None => format!("{}.{ext}", hex_key(key)),
        }
    }

    pub fn video_path(&self, key: &CacheKey) -> PathBuf {
        self.inner
            .directory
            .join(self.entry_filename(key, VIDEO_EXT))
    }

    pub fn audio_path(&self, key: &CacheKey) -> PathBuf {
        self.inner
            .directory
            .join(self.entry_filename(key, AUDIO_EXT))
    }

    pub(crate) fn delete_video_segment(&self, key: &CacheKey) {
        self.discard(&self.video_path(key), &mut self.inner.lock_used_bytes());
    }

    pub(crate) fn put_video_segment(
        &self,
        key: &CacheKey,
        segment: &CachedVideoSegment,
    ) -> io::Result<u64> {
        if segment.packets.len() != segment.frame_count as usize || segment.frame_count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Video segment packet count mismatch",
            ));
        }
        let mut payload = Vec::with_capacity(segment.stored_bytes() as usize - HEADER_LEN);
        write_bytes(&mut payload, &segment.extradata);
        write_bytes(&mut payload, &segment.thumbnail_jpeg);
        payload.extend_from_slice(&(segment.packets.len() as u32).to_le_bytes());
        for packet in &segment.packets {
            write_packet(&mut payload, packet);
        }
        let path = self.video_path(key);
        self.store_entry(&path, KIND_VIDEO, segment.frame_count, key, &payload)
    }

    pub(crate) fn get_video_segment(
        &self,
        key: &CacheKey,
        expected_frame_count: u32,
    ) -> Option<CachedVideoSegment> {
        self.load_entry(
            &self.video_path(key),
            KIND_VIDEO,
            key,
            Some(expected_frame_count),
            decode_video_payload,
        )
    }

    pub(crate) fn verify_video_segment(
        &self,
        key: &CacheKey,
        expected_frame_count: u32,
        keep_packets: bool,
    ) -> Option<(VerifiedVideoMeta, Option<CachedVideoSegment>)> {
        self.load_entry(
            &self.video_path(key),
            KIND_VIDEO,
            key,
            Some(expected_frame_count),
            |frame_count, payload| {
                if !keep_packets {
                    return Some((verify_video_payload_only(frame_count, payload)?, None));
                }
                let segment = decode_video_payload(frame_count, payload)?;
                let meta = VerifiedVideoMeta {
                    extradata: segment.extradata.clone(),
                    first_packet: segment.packets.first()?.data.clone(),
                };
                Some((meta, Some(segment)))
            },
        )
    }

    pub(crate) fn put_audio_track(
        &self,
        key: &CacheKey,
        track: &CachedAudioTrack,
    ) -> io::Result<u64> {
        let mut payload = Vec::with_capacity(track.stored_bytes() as usize - HEADER_LEN);
        match &track.params {
            None => {
                payload.push(0);
            }
            Some(params) => {
                payload.push(1);
                write_bytes(&mut payload, params.codec_name.as_bytes());
                payload.extend_from_slice(&params.sample_rate.to_le_bytes());
                payload.extend_from_slice(&params.channels.to_le_bytes());
                payload.extend_from_slice(&params.frame_size.to_le_bytes());
                payload.extend_from_slice(&params.initial_padding.to_le_bytes());
                payload.extend_from_slice(&params.bit_rate.to_le_bytes());
                payload.extend_from_slice(&params.time_base.numerator().to_le_bytes());
                payload.extend_from_slice(&params.time_base.denominator().to_le_bytes());
                write_bytes(&mut payload, &params.extradata);
                payload.extend_from_slice(&(track.packets.len() as u32).to_le_bytes());
                for packet in &track.packets {
                    write_packet(&mut payload, packet);
                }
            }
        }
        let path = self.audio_path(key);
        self.store_entry(&path, KIND_AUDIO, track.packets.len() as u32, key, &payload)
    }

    pub(crate) fn get_audio_track(&self, key: &CacheKey) -> Option<CachedAudioTrack> {
        self.load_entry(
            &self.audio_path(key),
            KIND_AUDIO,
            key,
            None,
            decode_audio_payload,
        )
    }

    pub(crate) fn has_valid_audio_track(&self, key: &CacheKey) -> bool {
        self.get_audio_track(key).is_some()
    }

    fn store_entry(
        &self,
        path: &Path,
        kind: u8,
        frame_count: u32,
        key: &CacheKey,
        payload: &[u8],
    ) -> io::Result<u64> {
        let _pin = self.pin([*key]);
        let mut used_bytes = self.inner.lock_used_bytes();
        if self.recording_deleted.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The recording was deleted",
            ));
        }
        if let Ok((_, stored)) = read_entry(path, kind, key, Some(frame_count)) {
            self.note_touched(self.entry_id(key));
            return Ok((HEADER_LEN + stored.len()) as u64);
        }
        self.discard(path, &mut used_bytes);
        if !self.make_room_for((HEADER_LEN + payload.len()) as u64, &mut used_bytes) {
            return Err(io::Error::new(
                io::ErrorKind::QuotaExceeded,
                "The segment cache has no room for this entry",
            ));
        }
        let written = self.write_entry(path, kind, frame_count, key, payload)?;
        self.note_touched(self.entry_id(key));
        *used_bytes = used_bytes.saturating_add(written);
        Ok(written)
    }

    fn write_entry(
        &self,
        final_path: &Path,
        kind: u8,
        frame_count: u32,
        key: &CacheKey,
        payload: &[u8],
    ) -> io::Result<u64> {
        fs::create_dir_all(&self.inner.directory)?;
        let header = build_header(kind, frame_count, key, payload);
        let total_len = (HEADER_LEN + payload.len()) as u64;
        let mut temp = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .suffix(".tmp")
            .tempfile_in(&self.inner.directory)?;
        {
            let mut writer = BufWriter::with_capacity(256 * 1024, temp.as_file_mut());
            writer.write_all(&header)?;
            writer.write_all(payload)?;
            writer.flush()?;
        }
        match temp.persist(final_path) {
            Ok(_) => Ok(total_len),
            Err(error) => {
                #[cfg(windows)]
                if final_path.is_file() {
                    return Ok(total_len);
                }
                Err(error.error)
            }
        }
    }

    fn load_entry<T>(
        &self,
        path: &Path,
        kind: u8,
        key: &CacheKey,
        expected_frame_count: Option<u32>,
        decode: impl FnOnce(u32, &[u8]) -> Option<T>,
    ) -> Option<T> {
        match read_entry(path, kind, key, expected_frame_count) {
            Ok((frame_count, payload)) => {
                if let Some(entry) = decode(frame_count, &payload) {
                    self.note_touched(self.entry_id(key));
                    return Some(entry);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {}
            Err(_) => return None,
        }
        self.discard(path, &mut self.inner.lock_used_bytes());
        None
    }

    fn discard(&self, path: &Path, used_bytes: &mut u64) {
        if let Ok(metadata) = fs::metadata(path)
            && fs::remove_file(path).is_ok()
        {
            *used_bytes = used_bytes.saturating_sub(metadata.len());
        }
    }

    fn note_touched(&self, entry_id: EntryId) {
        let tick = self.inner.lru_clock.fetch_add(1, Ordering::Relaxed);
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let _previous = self
            .inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(entry_id, (now_nanos, tick));
    }

    pub(crate) fn budget_bytes(&self) -> u64 {
        self.inner.budget_bytes.load(Ordering::Relaxed)
    }

    fn make_room_for(&self, bytes: u64, used_bytes: &mut u64) -> bool {
        let Some(limit) = self.budget_bytes().checked_sub(bytes) else {
            return false;
        };
        if *used_bytes > limit
            && let Ok(remaining) = self.evict_down_to(limit, bytes > 0)
        {
            *used_bytes = remaining;
        }
        *used_bytes <= limit
    }

    fn lock_recordings(&self) -> MutexGuard<'_, HashMap<OwnerTag, Arc<AtomicBool>>> {
        self.inner
            .recordings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_pinned(&self) -> MutexGuard<'_, HashMap<EntryId, usize>> {
        self.inner
            .pinned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn forget_touched(&self, entry_id: &EntryId) {
        let _forgotten = self
            .inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(entry_id);
    }

    fn list_entries(&self) -> io::Result<Vec<CacheFile>> {
        let now = SystemTime::now();
        let read_dir = match fs::read_dir(&self.inner.directory) {
            Ok(rd) => rd,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut entries = Vec::new();
        for item in read_dir.flatten() {
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let modified = meta.modified().unwrap_or(UNIX_EPOCH);
            if is_temp_file(&path) {
                if now
                    .duration_since(modified)
                    .is_ok_and(|age| age > STALE_TEMP_AGE)
                {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            if let Some(id) = parse_cache_filename(&path) {
                entries.push(CacheFile {
                    id,
                    path,
                    len: meta.len(),
                    modified,
                });
            }
        }
        Ok(entries)
    }

    fn evict_down_to(&self, budget: u64, only_if_reachable: bool) -> io::Result<u64> {
        let mut entries = self.list_entries()?;
        let mut total_bytes = entries
            .iter()
            .fold(0u64, |total, entry| total.saturating_add(entry.len));
        if total_bytes <= budget {
            return Ok(total_bytes);
        }

        let lru_snapshot: HashMap<EntryId, (u128, u64)> = self
            .inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        entries.sort_by_key(|entry| {
            let (mem_nanos, mem_tick) = lru_snapshot.get(&entry.id).copied().unwrap_or((0, 0));
            let modified_nanos = entry
                .modified
                .duration_since(UNIX_EPOCH)
                .map_or(0, |age| age.as_nanos());
            (modified_nanos.max(mem_nanos), mem_tick, entry.path.clone())
        });

        let pinned = self.lock_pinned();
        let is_kept = |id: &EntryId| {
            pinned.contains_key(id) || (self.keeps_other_recordings && id.0 != self.owner)
        };
        let kept_bytes: u64 = entries
            .iter()
            .filter(|entry| is_kept(&entry.id))
            .map(|entry| entry.len)
            .sum();
        if only_if_reachable && kept_bytes > budget {
            return Ok(total_bytes);
        }
        for entry in entries {
            if total_bytes <= budget {
                break;
            }
            if is_kept(&entry.id) {
                continue;
            }
            match fs::remove_file(&entry.path) {
                Ok(()) => {
                    EVICTED_ENTRIES.fetch_add(1, Ordering::AcqRel);
                    total_bytes = total_bytes.saturating_sub(entry.len);
                    self.forget_touched(&entry.id);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    total_bytes = total_bytes.saturating_sub(entry.len);
                }
                Err(_) => {}
            }
        }
        Ok(total_bytes)
    }
}

fn read_entry(
    path: &Path,
    expected_kind: u8,
    expected_key: &CacheKey,
    expected_frame_count: Option<u32>,
) -> io::Result<(u32, Vec<u8>)> {
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let payload_len = metadata
        .len()
        .checked_sub(HEADER_LEN as u64)
        .and_then(|len| usize::try_from(len).ok())
        .ok_or_else(invalid)?;
    let mut header = [0u8; HEADER_LEN];
    file.read_exact(&mut header)?;
    let frame_count = u32::from_le_bytes(header[12..16].try_into().unwrap());
    if &header[0..8] != MAGIC_VERSION
        || header[8] != expected_kind
        || expected_frame_count.is_some_and(|expected| frame_count != expected)
        || &header[16..48] != expected_key
        || header[48..56] != (payload_len as u64).to_le_bytes()
    {
        return Err(invalid());
    }
    let mut payload = vec![0u8; payload_len];
    file.read_exact(&mut payload)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&header[0..56]);
    hasher.update(&payload);
    if hasher.finalize().as_bytes() != &header[56..88] {
        return Err(invalid());
    }
    touch_file_mtime(path, &file, &metadata);
    Ok((frame_count, payload))
}

fn scan_directory_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            is_cache_file(&path)
                .then(|| e.metadata().ok().map(|m| m.len()))
                .flatten()
        })
        .fold(0u64, u64::saturating_add)
}

fn build_header(kind: u8, frame_count: u32, key: &CacheKey, payload: &[u8]) -> [u8; HEADER_LEN] {
    let mut header = [0u8; HEADER_LEN];
    header[0..8].copy_from_slice(MAGIC_VERSION);
    header[8] = kind;
    header[12..16].copy_from_slice(&frame_count.to_le_bytes());
    header[16..48].copy_from_slice(key);
    header[48..56].copy_from_slice(&(payload.len() as u64).to_le_bytes());
    let mut hasher = blake3::Hasher::new();
    hasher.update(&header[0..56]);
    hasher.update(payload);
    header[56..88].copy_from_slice(hasher.finalize().as_bytes());
    header
}

fn touch_file_mtime(path: &Path, file: &File, metadata: &fs::Metadata) {
    let now = SystemTime::now();
    if let Ok(modified) = metadata.modified()
        && now
            .duration_since(modified)
            .is_ok_and(|age| age < MTIME_TOUCH_INTERVAL)
    {
        return;
    }
    if file.set_modified(now).is_err()
        && let Ok(writable) = fs::OpenOptions::new().write(true).open(path)
    {
        let _ = writable.set_modified(now);
    }
}

fn write_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn write_packet(out: &mut Vec<u8>, packet: &CachedPacket) {
    out.extend_from_slice(&packet.pts.to_le_bytes());
    out.extend_from_slice(&packet.dts.to_le_bytes());
    out.extend_from_slice(&packet.duration.to_le_bytes());
    out.push(u8::from(packet.is_key));
    out.extend_from_slice(&(packet.data.len() as u32).to_le_bytes());
    out.extend_from_slice(&packet.data);
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.offset.checked_add(len)?;
        if end > self.bytes.len() {
            return None;
        }
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn read_u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn read_i32(&mut self) -> Option<i32> {
        Some(i32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn read_i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn read_vec(&mut self) -> Option<Vec<u8>> {
        let len = self.read_u32()? as usize;
        Some(self.take(len)?.to_vec())
    }

    fn read_packet(&mut self) -> Option<CachedPacket> {
        let pts = self.read_i64()?;
        let dts = self.read_i64()?;
        let duration = self.read_i64()?;
        let flags = self.read_u8()?;
        let data = self.read_vec()?;
        Some(CachedPacket {
            pts,
            dts,
            duration,
            is_key: flags & 1 != 0,
            data,
        })
    }

    fn at_end(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

fn decode_video_payload(expected_frame_count: u32, payload: &[u8]) -> Option<CachedVideoSegment> {
    let mut cursor = Cursor::new(payload);
    let extradata = cursor.read_vec()?;
    let thumbnail_jpeg = cursor.read_vec()?;
    let packet_count = cursor.read_u32()?;
    if packet_count != expected_frame_count || packet_count == 0 {
        return None;
    }
    let mut packets = Vec::with_capacity(packet_count as usize);
    for index in 0..packet_count {
        let packet = cursor.read_packet()?;
        if packet.pts != packet.dts || packet.pts != i64::from(index) {
            return None;
        }
        if index == 0 && !packet.is_key {
            return None;
        }
        packets.push(packet);
    }
    if !cursor.at_end() {
        return None;
    }
    Some(CachedVideoSegment {
        frame_count: expected_frame_count,
        extradata,
        thumbnail_jpeg,
        packets,
    })
}

fn verify_video_payload_only(
    expected_frame_count: u32,
    payload: &[u8],
) -> Option<VerifiedVideoMeta> {
    let mut cursor = Cursor::new(payload);
    let extradata = cursor.read_vec()?;
    let thumb_len = cursor.read_u32()? as usize;
    cursor.take(thumb_len)?;
    let packet_count = cursor.read_u32()?;
    if packet_count != expected_frame_count || packet_count == 0 {
        return None;
    }
    let mut first_packet = None;
    for index in 0..packet_count {
        let pts = cursor.read_i64()?;
        let dts = cursor.read_i64()?;
        let _duration = cursor.read_i64()?;
        let flags = cursor.read_u8()?;
        let data_len = cursor.read_u32()? as usize;
        let data = cursor.take(data_len)?;
        if pts != dts || pts != i64::from(index) {
            return None;
        }
        if index == 0 {
            if flags & 1 == 0 {
                return None;
            }
            first_packet = Some(data.to_vec());
        }
    }
    if !cursor.at_end() {
        return None;
    }
    Some(VerifiedVideoMeta {
        extradata,
        first_packet: first_packet?,
    })
}

fn decode_audio_payload(expected_packet_count: u32, payload: &[u8]) -> Option<CachedAudioTrack> {
    let mut cursor = Cursor::new(payload);
    let has_stream = cursor.read_u8()?;
    match has_stream {
        0 => {
            if expected_packet_count != 0 || !cursor.at_end() {
                return None;
            }
            Some(CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            })
        }
        1 => {
            let codec_name = String::from_utf8(cursor.read_vec()?).ok()?;
            let sample_rate = cursor.read_u32()?;
            let channels = cursor.read_u16()?;
            let frame_size = cursor.read_u32()?;
            let initial_padding = cursor.read_i32()?;
            let bit_rate = cursor.read_i64()?;
            let tb_num = cursor.read_i32()?;
            let tb_den = cursor.read_i32()?;
            if sample_rate == 0 || channels == 0 || tb_num <= 0 || tb_den <= 0 {
                return None;
            }
            let extradata = cursor.read_vec()?;
            let packet_count = cursor.read_u32()?;
            if packet_count != expected_packet_count {
                return None;
            }
            let mut packets = Vec::with_capacity(packet_count as usize);
            for _ in 0..packet_count {
                packets.push(cursor.read_packet()?);
            }
            if !cursor.at_end() {
                return None;
            }
            Some(CachedAudioTrack {
                params: Some(AacStreamParams {
                    codec_name,
                    sample_rate,
                    channels,
                    frame_size,
                    initial_padding,
                    bit_rate,
                    time_base: ffmpeg::Rational::new(tb_num, tb_den),
                    extradata,
                }),
                packets,
            })
        }
        _ => None,
    }
}

fn canonicalize_project_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };

    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }

    if let Ok(canonical) = fs::canonicalize(&normalized) {
        return canonical;
    }

    let mut suffix = Vec::new();
    let mut current = normalized.as_path();
    while let Some(name) = current.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        if let Ok(mut canonical_parent) = fs::canonicalize(parent) {
            for part in suffix.into_iter().rev() {
                canonical_parent.push(part);
            }
            return canonical_parent;
        }
        current = parent;
    }

    normalized
}

fn owner_tag_for_project(project_path: &Path) -> OwnerTag {
    let canonical = canonicalize_project_path(project_path);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"cap-segment-cache-owner-v1\0");
    hasher.update(canonical.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    let mut tag = [0u8; 8];
    tag.copy_from_slice(&digest.as_bytes()[..8]);
    tag
}

fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn hex_key(key: &CacheKey) -> String {
    hex_bytes(key)
}

fn decode_hex_exact<const N: usize>(bytes: &[u8]) -> Option<[u8; N]> {
    if bytes.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (index, chunk) in bytes.chunks_exact(2).enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[index] = (hi << 4) | lo;
    }
    Some(out)
}

fn parse_cache_filename(path: &Path) -> Option<EntryId> {
    let ext = path.extension()?.to_str()?;
    if ext != VIDEO_EXT && ext != AUDIO_EXT {
        return None;
    }
    let stem = path.file_stem()?.to_str()?.as_bytes();
    if stem.len() == 81 && stem[16] == b'-' {
        let owner = decode_hex_exact::<8>(&stem[..16])?;
        let key = decode_hex_exact::<32>(&stem[17..])?;
        return Some((Some(owner), key));
    }
    if stem.len() == 64 {
        let key = decode_hex_exact::<32>(stem)?;
        return Some((None, key));
    }
    None
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_cache_file(path: &Path) -> bool {
    parse_cache_filename(path).is_some()
}

fn is_temp_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(TEMP_PREFIX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_video(frame_count: u32, payload_byte: u8, payload_len: usize) -> CachedVideoSegment {
        let packets = (0..frame_count)
            .map(|i| CachedPacket {
                pts: i64::from(i),
                dts: i64::from(i),
                duration: 1,
                is_key: i == 0,
                data: vec![payload_byte; payload_len],
            })
            .collect();
        CachedVideoSegment {
            frame_count,
            extradata: vec![1, 2, 3],
            thumbnail_jpeg: Vec::new(),
            packets,
        }
    }

    #[test]
    fn round_trip_and_corrupt_truncated_entries_are_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SegmentCache::open(dir.path().to_path_buf(), 10 * 1024 * 1024).unwrap();
        let key = [7u8; 32];
        let seg = sample_video(4, 0xAB, 64);
        cache.put_video_segment(&key, &seg).unwrap();

        let loaded = cache.get_video_segment(&key, 4).unwrap();
        assert_eq!(loaded.packets, seg.packets);
        assert_eq!(loaded.extradata, seg.extradata);

        let path = cache.video_path(&key);
        let mut bytes = fs::read(&path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        fs::write(&path, &bytes).unwrap();
        assert!(cache.get_video_segment(&key, 4).is_none());
        assert!(!path.exists());

        cache.put_video_segment(&key, &seg).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, &bytes[..bytes.len() - 10]).unwrap();
        assert!(cache.get_video_segment(&key, 4).is_none());
        assert!(!path.exists());

        cache.put_video_segment(&key, &seg).unwrap();
        assert!(cache.get_video_segment(&key, 5).is_none());
        assert!(!path.exists());
    }

    #[test]
    fn entries_written_again_after_being_dropped_are_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SegmentCache::open(dir.path().to_path_buf(), 10 * 1024 * 1024).unwrap();
        let key = [7u8; 32];
        let seg = sample_video(4, 0xAB, 64);
        let spoil = || {
            let path = cache.video_path(&key);
            let len = fs::metadata(&path).unwrap().len();
            fs::write(path, vec![0; len as usize]).unwrap();
        };
        let drops: [&dyn Fn(); 4] = [
            &|| cache.delete_video_segment(&key),
            &|| assert!(cache.get_video_segment(&key, 5).is_none()),
            &|| {
                spoil();
                assert!(cache.verify_video_segment(&key, 4, false).is_none());
            },
            &spoil,
        ];
        for drop_entry in drops {
            cache.put_video_segment(&key, &seg).unwrap();
            drop_entry();
            cache.put_video_segment(&key, &seg).unwrap();
            assert_eq!(cache.used_bytes(), seg.stored_bytes());
        }
    }

    #[test]
    fn lru_eviction_respects_budget_and_pinned_entries() {
        let dir = tempfile::tempdir().unwrap();
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        let k3 = [3u8; 32];
        let seg = sample_video(2, 0x42, 4096);
        let cache = SegmentCache::open(dir.path().to_path_buf(), 100 * 1024).unwrap();
        cache.put_video_segment(&k1, &seg).unwrap();
        let entry_size = fs::metadata(cache.video_path(&k1)).unwrap().len();
        drop(cache);

        let budget = entry_size * 2 + entry_size / 2;
        let cache = SegmentCache::open(dir.path().to_path_buf(), budget).unwrap();
        cache.remove_all().unwrap();

        cache.put_video_segment(&k1, &seg).unwrap();
        cache.put_video_segment(&k2, &seg).unwrap();
        assert!(cache.get_video_segment(&k1, 2).is_some());
        cache.put_video_segment(&k3, &seg).unwrap();

        assert!(cache.get_video_segment(&k1, 2).is_some());
        assert!(cache.get_video_segment(&k2, 2).is_none());
        assert!(cache.get_video_segment(&k3, 2).is_some());

        cache.remove_all().unwrap();
        cache.put_video_segment(&k1, &seg).unwrap();
        cache.put_video_segment(&k2, &seg).unwrap();
        let _pin = cache.pin([k1]);
        cache.put_video_segment(&k3, &seg).unwrap();

        assert!(cache.get_video_segment(&k1, 2).is_some());
        assert!(cache.get_video_segment(&k2, 2).is_none());
        assert!(cache.get_video_segment(&k3, 2).is_some());
    }

    #[test]
    fn remove_recording_isolates_owners_and_works_after_deletion() {
        let root = tempfile::tempdir().unwrap();
        let cache_dir = root.path().join("cache");
        let rec_a = root.path().join("recording-a.cap");
        let rec_b = root.path().join("recording-b.cap");
        fs::create_dir_all(&rec_a).unwrap();
        fs::create_dir_all(&rec_b).unwrap();

        let shared = SegmentCache::open(cache_dir.clone(), 10 * 1024 * 1024).unwrap();
        let cache_a = shared.for_recording(&rec_a);
        let cache_b = shared.for_recording(&rec_b);

        let k_shared = [9u8; 32];
        let k_audio = [10u8; 32];
        let seg_a = sample_video(2, 0xAA, 256);
        let seg_b = sample_video(2, 0xBB, 256);
        let empty_audio = CachedAudioTrack {
            params: None,
            packets: Vec::new(),
        };

        cache_a.put_video_segment(&k_shared, &seg_a).unwrap();
        cache_a.put_audio_track(&k_audio, &empty_audio).unwrap();
        cache_b.put_video_segment(&k_shared, &seg_b).unwrap();
        cache_b.put_audio_track(&k_audio, &empty_audio).unwrap();

        assert_ne!(cache_a.video_path(&k_shared), cache_b.video_path(&k_shared));
        assert!(cache_a.has_any_video_entries());
        assert!(cache_b.has_any_video_entries());

        fs::remove_dir_all(&rec_a).unwrap();
        assert!(!rec_a.exists());

        shared.remove_recording(&rec_a).unwrap();

        assert!(cache_a.get_video_segment(&k_shared, 2).is_none());
        assert!(cache_a.get_audio_track(&k_audio).is_none());
        assert!(!cache_a.has_any_video_entries());
        assert!(cache_a.put_video_segment(&k_shared, &seg_a).is_err());
        assert!(!cache_a.has_any_video_entries());
        shared
            .for_recording(&rec_a)
            .put_video_segment(&k_shared, &seg_a)
            .unwrap();

        let loaded_b = cache_b.get_video_segment(&k_shared, 2).unwrap();
        assert_eq!(loaded_b.packets[0].data[0], 0xBB);
        assert!(cache_b.get_audio_track(&k_audio).is_some());
        assert!(cache_b.has_any_video_entries());

        #[cfg(unix)]
        {
            let link_parent = root.path().join("alias");
            std::os::unix::fs::symlink(root.path().join("recording-b.cap"), &link_parent).unwrap();
            let rec_c_real_parent = root.path().join("real-parent");
            let rec_c_link_parent = root.path().join("link-parent");
            fs::create_dir_all(&rec_c_real_parent).unwrap();
            std::os::unix::fs::symlink(&rec_c_real_parent, &rec_c_link_parent).unwrap();
            let rec_c_real = rec_c_real_parent.join("recording-c.cap");
            let rec_c_via_link = rec_c_link_parent.join("recording-c.cap");
            fs::create_dir_all(&rec_c_real).unwrap();

            let cache_c = shared.for_recording(&rec_c_real);
            cache_c.put_video_segment(&k_shared, &seg_a).unwrap();
            fs::remove_dir_all(&rec_c_real).unwrap();
            shared.remove_recording(&rec_c_via_link).unwrap();
            assert!(cache_c.get_video_segment(&k_shared, 2).is_none());
        }
    }

    #[test]
    fn a_deleted_recording_stays_readable_until_its_export_ends() {
        let root = tempfile::tempdir().unwrap();
        let recording = root.path().join("recording.cap");
        let shared = SegmentCache::open(root.path().join("cache"), 1024 * 1024).unwrap();
        let cache = shared.for_recording(&recording);
        let [video, audio, unused] = [[1; 32], [2; 32], [3; 32]];
        let segment = sample_video(2, 0xAA, 256);
        let track = CachedAudioTrack {
            params: None,
            packets: Vec::new(),
        };
        let store = |cache: &SegmentCache| {
            cache.put_video_segment(&video, &segment).unwrap();
            cache.put_audio_track(&audio, &track).unwrap();
        };
        store(&cache);
        cache.put_video_segment(&unused, &segment).unwrap();

        let export = cache.pin([video, audio]);
        let other_export = cache.pin([video]);
        shared.remove_recording(&recording).unwrap();
        assert!(cache.get_video_segment(&unused, 2).is_none());
        assert!(cache.get_audio_track(&audio).is_some());
        assert!(cache.put_video_segment(&unused, &segment).is_err());

        drop(export);
        assert!(cache.get_audio_track(&audio).is_none());
        assert!(cache.get_video_segment(&video, 2).is_some());
        drop(other_export);
        assert!(!cache.has_any_video_entries());
        assert_eq!(shared.used_bytes(), 0);

        let recorded_again = shared.for_recording(&recording);
        store(&recorded_again);
        drop(recorded_again.pin([video, audio]));
        assert!(recorded_again.get_video_segment(&video, 2).is_some());
        assert!(recorded_again.get_audio_track(&audio).is_some());
    }

    #[test]
    fn shared_budget_lru_evicts_across_recordings() {
        let root = tempfile::tempdir().unwrap();
        let cache_dir = root.path().join("cache");
        let rec_a = root.path().join("rec-a.cap");
        let rec_b = root.path().join("rec-b.cap");
        fs::create_dir_all(&rec_a).unwrap();
        fs::create_dir_all(&rec_b).unwrap();

        let seg = sample_video(2, 0x55, 4096);
        let k1 = [1u8; 32];
        let k2 = [2u8; 32];
        let k3 = [3u8; 32];

        let probe = SegmentCache::open(cache_dir.clone(), 100 * 1024).unwrap();
        let probe_a = probe.for_recording(&rec_a);
        probe_a.put_video_segment(&k1, &seg).unwrap();
        let entry_size = fs::metadata(probe_a.video_path(&k1)).unwrap().len();
        probe.remove_all().unwrap();
        drop(probe);

        let budget = entry_size * 2 + entry_size / 2;
        let shared = SegmentCache::open(cache_dir, budget).unwrap();
        let cache_a = shared.for_recording(&rec_a);
        let cache_b = shared.for_recording(&rec_b);

        cache_a.put_video_segment(&k1, &seg).unwrap();
        cache_b.put_video_segment(&k2, &seg).unwrap();
        cache_b.put_video_segment(&k3, &seg).unwrap();

        assert!(cache_a.get_video_segment(&k1, 2).is_none());
        assert!(cache_b.get_video_segment(&k2, 2).is_some());
        assert!(cache_b.get_video_segment(&k3, 2).is_some());

        shared.remove_all().unwrap();
        cache_a.put_video_segment(&k1, &seg).unwrap();
        let _pin_a = cache_a.pin([k1]);
        cache_b.put_video_segment(&k2, &seg).unwrap();
        cache_b.put_video_segment(&k3, &seg).unwrap();

        assert!(cache_a.get_video_segment(&k1, 2).is_some());
        assert!(cache_b.get_video_segment(&k2, 2).is_none());
        assert!(cache_b.get_video_segment(&k3, 2).is_some());
    }

    #[test]
    fn entries_that_do_not_fit_are_refused_and_valid_ones_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let probe = SegmentCache::open(dir.path().to_path_buf(), 100 * 1024).unwrap();
        let entry_size = probe.put_video_segment(&[1; 32], &seg).unwrap();
        assert_eq!(entry_size, seg.stored_bytes());
        probe.remove_all().unwrap();

        let budget = entry_size * 2;
        let cache = SegmentCache::open(dir.path().to_path_buf(), budget).unwrap();
        let pin = cache.pin([[1; 32], [2; 32]]);
        for _ in 0..3 {
            cache.put_video_segment(&[1; 32], &seg).unwrap();
        }
        cache.put_video_segment(&[2; 32], &seg).unwrap();
        assert_eq!(scan_directory_bytes(dir.path()), budget);

        cache.put_video_segment(&[1; 32], &seg).unwrap();
        assert!(cache.get_video_segment(&[2; 32], 2).is_some());
        assert_eq!(scan_directory_bytes(dir.path()), budget);

        let refused = cache.put_video_segment(&[3; 32], &seg).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::QuotaExceeded);
        let refused = cache.put_audio_track(
            &[4; 32],
            &CachedAudioTrack {
                params: None,
                packets: Vec::new(),
            },
        );
        assert!(refused.is_err());
        assert_eq!(scan_directory_bytes(dir.path()), budget);

        drop(pin);
        let larger = sample_video(2, 0x43, 4097);
        assert_eq!(
            cache.put_video_segment(&[1; 32], &larger).unwrap(),
            entry_size
        );
        let kept = cache.get_video_segment(&[1; 32], 2).unwrap();
        assert_eq!(kept.packets, seg.packets);

        fs::write(cache.video_path(&[1; 32]), vec![0; entry_size as usize]).unwrap();
        cache.put_video_segment(&[1; 32], &seg).unwrap();
        assert!(cache.get_video_segment(&[2; 32], 2).is_some());
        assert_eq!(cache.used_bytes(), budget);

        fs::write(cache.video_path(&[1; 32]), vec![0; entry_size as usize]).unwrap();
        cache.put_video_segment(&[1; 32], &larger).unwrap();
        let rewritten = cache.get_video_segment(&[1; 32], 2).unwrap();
        assert_eq!(rewritten.packets, larger.packets);
        assert!(cache.get_video_segment(&[2; 32], 2).is_none());
        assert_eq!(scan_directory_bytes(dir.path()), larger.stored_bytes());
    }

    #[test]
    fn caches_opened_on_one_folder_share_pins_and_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let budget = seg.stored_bytes() * 2;
        let first = SegmentCache::open(dir.path().to_path_buf(), budget).unwrap();
        let second = SegmentCache::open(dir.path().join("."), budget).unwrap();
        let _pin = first.pin([[1; 32]]);
        first.put_video_segment(&[1; 32], &seg).unwrap();
        second.put_video_segment(&[2; 32], &seg).unwrap();

        let evicted = SegmentCache::evicted_entries();
        second.put_video_segment(&[3; 32], &seg).unwrap();
        assert!(SegmentCache::evicted_entries() > evicted);
        assert!(first.get_video_segment(&[1; 32], 2).is_some());
        assert!(first.get_video_segment(&[2; 32], 2).is_none());
        assert_eq!(scan_directory_bytes(dir.path()), budget);
    }

    #[test]
    fn opening_with_a_smaller_budget_evicts_unpinned_entries() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let open = |entries: u64| {
            SegmentCache::open(dir.path().to_path_buf(), seg.stored_bytes() * entries).unwrap()
        };
        let cache = open(3);
        for key in 1..=3 {
            cache.put_video_segment(&[key; 32], &seg).unwrap();
        }
        let pin = cache.pin([[1; 32], [2; 32]]);
        open(1);
        assert!(cache.video_path(&[1; 32]).exists());
        assert!(cache.video_path(&[2; 32]).exists());
        assert!(!cache.video_path(&[3; 32]).exists());

        drop(pin);
        assert!(!cache.video_path(&[1; 32]).exists());
        assert!(cache.video_path(&[2; 32]).exists());
        assert_eq!(*cache.inner.lock_used_bytes(), seg.stored_bytes());

        drop(cache);
        open(0);
        assert_eq!(scan_directory_bytes(dir.path()), 0);
    }

    #[test]
    fn a_deleted_recording_makes_room_before_others_are_evicted() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let cache = SegmentCache::open(dir.path().to_path_buf(), u64::MAX).unwrap();
        let kept = cache.for_recording("/recordings/kept.cap");
        let deleted = cache.for_recording("/recordings/deleted.cap");
        kept.put_video_segment(&[1; 32], &seg).unwrap();
        deleted.put_video_segment(&[2; 32], &seg).unwrap();
        let kept_path = kept.video_path(&[1; 32]);
        drop((cache, kept, deleted));

        assert!(!SegmentCache::is_open(dir.path()));
        let cache = SegmentCache::open_untrimmed(dir.path().to_path_buf()).unwrap();
        assert!(SegmentCache::is_open(dir.path()));
        let evicted = SegmentCache::evicted_entries();
        cache.remove_recording("/recordings/deleted.cap").unwrap();
        assert!(SegmentCache::evicted_entries() > evicted);
        cache.set_budget(seg.stored_bytes());
        cache.trim();
        assert!(kept_path.exists());
        assert_eq!(scan_directory_bytes(dir.path()), seg.stored_bytes());
    }

    #[test]
    fn a_smaller_budget_evicts_nothing_until_an_export_uses_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let cache = SegmentCache::open(dir.path().to_path_buf(), u64::MAX).unwrap();
        for key in 1..=2 {
            cache.put_video_segment(&[key; 32], &seg).unwrap();
        }
        cache.set_budget(seg.stored_bytes());
        assert_eq!(scan_directory_bytes(dir.path()), seg.stored_bytes() * 2);

        let pin = cache.pin([[1; 32]]);
        assert!(cache.get_video_segment(&[1; 32], 2).is_some());
        drop(pin);
        assert!(cache.video_path(&[1; 32]).exists());
        assert_eq!(scan_directory_bytes(dir.path()), seg.stored_bytes());
    }

    #[test]
    fn an_entry_that_cannot_fit_evicts_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let larger = sample_video(2, 0x43, 8192);
        let cache =
            SegmentCache::open(dir.path().to_path_buf(), seg.stored_bytes() * 2 + 100).unwrap();
        let _pin = cache.pin([[1; 32]]);
        for key in 1..=2 {
            cache.put_video_segment(&[key; 32], &seg).unwrap();
        }

        assert!(cache.put_video_segment(&[3; 32], &larger).is_err());
        assert!(cache.video_path(&[2; 32]).exists());
        cache.put_video_segment(&[3; 32], &seg).unwrap();
        assert!(!cache.video_path(&[2; 32]).exists());
    }

    #[test]
    fn a_cache_that_keeps_other_recordings_replaces_only_its_own_entries() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let budget = seg.stored_bytes() * 2 + 100;
        let shared = SegmentCache::open(dir.path().join("cache"), budget).unwrap();
        let other = shared.for_recording(dir.path().join("other.cap"));
        let own = shared.for_recording(dir.path().join("own.cap"));
        other.put_video_segment(&[1; 32], &seg).unwrap();
        own.put_video_segment(&[2; 32], &seg).unwrap();

        let careful = own.keeping_other_recordings();
        careful.put_video_segment(&[3; 32], &seg).unwrap();
        assert!(!own.video_path(&[2; 32]).exists());
        let _pin = own.pin([[3; 32]]);
        assert!(careful.put_video_segment(&[4; 32], &seg).is_err());
        assert!(other.video_path(&[1; 32]).exists());
        own.put_video_segment(&[4; 32], &seg).unwrap();
        assert!(!other.video_path(&[1; 32]).exists());
    }

    #[test]
    fn removing_unused_entries_keeps_pinned_and_recent_ones() {
        let dir = tempfile::tempdir().unwrap();
        let seg = sample_video(2, 0x42, 4096);
        let budget = seg.stored_bytes() * 2;
        let cache = SegmentCache::open(dir.path().to_path_buf(), budget * 2).unwrap();
        let max_age = Duration::from_secs(24 * 60 * 60);
        for key in 1..=3 {
            cache.put_video_segment(&[key; 32], &seg).unwrap();
        }
        for key in 1..=2 {
            let file = fs::File::options()
                .write(true)
                .open(cache.video_path(&[key; 32]))
                .unwrap();
            file.set_modified(SystemTime::now().checked_sub(max_age * 2).unwrap())
                .unwrap();
        }
        let _pin = cache.pin([[1; 32]]);

        assert_eq!(cache.remove_unused(max_age).unwrap(), 1);
        assert!(cache.video_path(&[1; 32]).exists());
        assert!(!cache.video_path(&[2; 32]).exists());
        assert!(cache.video_path(&[3; 32]).exists());
        assert_eq!(*cache.inner.lock_used_bytes(), budget);
    }

    #[test]
    fn storing_one_entry_from_many_threads_counts_it_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = SegmentCache::open(dir.path().to_path_buf(), 10 * 1024 * 1024).unwrap();
        let _pin = cache.pin([[1; 32]]);
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let cache = &cache;
                scope.spawn(move || {
                    for round in 0..20 {
                        let seg = sample_video(2, 0x42, 1000 + thread * 100 + round);
                        cache.put_video_segment(&[1; 32], &seg).unwrap();
                    }
                });
            }
        });
        assert_eq!(
            *cache.inner.lock_used_bytes(),
            scan_directory_bytes(dir.path())
        );
    }
}
