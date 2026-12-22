use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use cap_enc_ffmpeg::aac::AacStreamParams;

pub(crate) type CacheKey = [u8; 32];

const MAGIC_VERSION: &[u8; 8] = b"CAPSEGC1";
const HEADER_LEN: usize = 88;
const KIND_VIDEO: u8 = 1;
const KIND_AUDIO: u8 = 2;
const TEMP_PREFIX: &str = ".cap-seg-";
const VIDEO_EXT: &str = "vseg";
const AUDIO_EXT: &str = "aseg";
const STALE_TEMP_AGE: Duration = Duration::from_secs(600);
const MTIME_TOUCH_INTERVAL: Duration = Duration::from_secs(60);

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SegmentCache>();
};

#[derive(Clone)]
pub struct SegmentCache {
    inner: Arc<SegmentCacheInner>,
}

struct SegmentCacheInner {
    directory: PathBuf,
    budget_bytes: u64,
    pinned: Mutex<HashMap<CacheKey, usize>>,
    lru_clock: AtomicU64,
    lru_order: Mutex<HashMap<CacheKey, (u128, u64)>>,
    approx_bytes: AtomicU64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedPacket {
    pub pts: i64,
    pub dts: i64,
    pub duration: i64,
    pub is_key: bool,
    pub data: Vec<u8>,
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
    cache: Arc<SegmentCacheInner>,
    keys: Vec<CacheKey>,
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        let mut pinned = self
            .cache
            .pinned
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for key in &self.keys {
            if let Some(count) = pinned.get_mut(key) {
                if *count <= 1 {
                    pinned.remove(key);
                } else {
                    *count -= 1;
                }
            }
        }
    }
}

impl SegmentCache {
    pub fn open(directory: PathBuf, budget_bytes: u64) -> io::Result<Self> {
        fs::create_dir_all(&directory)?;
        let initial_bytes = scan_directory_bytes(&directory);
        Ok(Self {
            inner: Arc::new(SegmentCacheInner {
                directory,
                budget_bytes,
                pinned: Mutex::new(HashMap::new()),
                lru_clock: AtomicU64::new(1),
                lru_order: Mutex::new(HashMap::new()),
                approx_bytes: AtomicU64::new(initial_bytes),
            }),
        })
    }

    pub(crate) fn has_any_video_entries(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.inner.directory) else {
            return false;
        };
        for entry in entries.flatten() {
            if entry.path().extension().and_then(|ext| ext.to_str()) == Some(VIDEO_EXT) {
                return true;
            }
        }
        false
    }

    pub fn remove_all(&self) -> io::Result<()> {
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
        self.inner.approx_bytes.store(0, Ordering::Relaxed);
        Ok(())
    }

    pub(crate) fn pin(&self, keys: impl IntoIterator<Item = CacheKey>) -> PinGuard {
        let keys: Vec<CacheKey> = keys.into_iter().collect();
        let mut pinned = self
            .inner
            .pinned
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for key in &keys {
            *pinned.entry(*key).or_insert(0) += 1;
        }
        PinGuard {
            cache: Arc::clone(&self.inner),
            keys,
        }
    }

    pub(crate) fn video_path(&self, key: &CacheKey) -> PathBuf {
        self.inner
            .directory
            .join(format!("{}.{VIDEO_EXT}", hex_key(key)))
    }

    pub(crate) fn audio_path(&self, key: &CacheKey) -> PathBuf {
        self.inner
            .directory
            .join(format!("{}.{AUDIO_EXT}", hex_key(key)))
    }

    pub(crate) fn delete_video_segment(&self, key: &CacheKey) {
        let _ = fs::remove_file(self.video_path(key));
    }

    pub(crate) fn put_video_segment(
        &self,
        key: &CacheKey,
        segment: &CachedVideoSegment,
    ) -> io::Result<()> {
        if segment.packets.len() != segment.frame_count as usize || segment.frame_count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Video segment packet count mismatch",
            ));
        }
        let mut payload = Vec::with_capacity(
            12 + segment.extradata.len()
                + segment.thumbnail_jpeg.len()
                + segment
                    .packets
                    .iter()
                    .map(|p| 29 + p.data.len())
                    .sum::<usize>(),
        );
        write_bytes(&mut payload, &segment.extradata);
        write_bytes(&mut payload, &segment.thumbnail_jpeg);
        payload.extend_from_slice(&(segment.packets.len() as u32).to_le_bytes());
        for packet in &segment.packets {
            write_packet(&mut payload, packet);
        }
        let path = self.video_path(key);
        let written = self.write_entry(&path, KIND_VIDEO, segment.frame_count, key, &payload)?;
        self.note_touched(key);
        let approx = self
            .inner
            .approx_bytes
            .fetch_add(written, Ordering::Relaxed)
            .saturating_add(written);
        if approx > self.inner.budget_bytes {
            let _ = self.evict_if_needed(Some(*key));
        }
        Ok(())
    }

    pub(crate) fn get_video_segment(
        &self,
        key: &CacheKey,
        expected_frame_count: u32,
    ) -> Option<CachedVideoSegment> {
        let path = self.video_path(key);
        let (frame_count, payload) =
            self.read_and_verify(&path, KIND_VIDEO, key, Some(expected_frame_count))?;
        match decode_video_payload(frame_count, &payload) {
            Some(segment) => {
                self.note_touched(key);
                Some(segment)
            }
            None => {
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    pub(crate) fn verify_video_segment(
        &self,
        key: &CacheKey,
        expected_frame_count: u32,
        keep_packets: bool,
    ) -> Option<(VerifiedVideoMeta, Option<CachedVideoSegment>)> {
        let path = self.video_path(key);
        let (frame_count, _file_bytes, payload) =
            self.read_and_verify_with_size(&path, KIND_VIDEO, key, Some(expected_frame_count))?;
        if keep_packets {
            let Some(segment) = decode_video_payload(frame_count, &payload) else {
                let _ = fs::remove_file(&path);
                return None;
            };
            let first_packet = segment.packets.first()?.data.clone();
            let meta = VerifiedVideoMeta {
                extradata: segment.extradata.clone(),
                first_packet,
            };
            self.note_touched(key);
            Some((meta, Some(segment)))
        } else {
            let Some(meta) = verify_video_payload_only(frame_count, &payload) else {
                let _ = fs::remove_file(&path);
                return None;
            };
            self.note_touched(key);
            Some((meta, None))
        }
    }

    pub(crate) fn put_audio_track(
        &self,
        key: &CacheKey,
        track: &CachedAudioTrack,
    ) -> io::Result<()> {
        let mut payload = Vec::with_capacity(
            64 + track
                .packets
                .iter()
                .map(|p| 29 + p.data.len())
                .sum::<usize>(),
        );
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
        let written =
            self.write_entry(&path, KIND_AUDIO, track.packets.len() as u32, key, &payload)?;
        self.note_touched(key);
        let approx = self
            .inner
            .approx_bytes
            .fetch_add(written, Ordering::Relaxed)
            .saturating_add(written);
        if approx > self.inner.budget_bytes {
            let _ = self.evict_if_needed(Some(*key));
        }
        Ok(())
    }

    pub(crate) fn get_audio_track(&self, key: &CacheKey) -> Option<CachedAudioTrack> {
        let path = self.audio_path(key);
        let (packet_count, payload) = self.read_and_verify(&path, KIND_AUDIO, key, None)?;
        match decode_audio_payload(packet_count, &payload) {
            Some(track) => {
                self.note_touched(key);
                Some(track)
            }
            None => {
                let _ = fs::remove_file(&path);
                None
            }
        }
    }

    pub(crate) fn has_valid_audio_track(&self, key: &CacheKey) -> bool {
        self.get_audio_track(key).is_some()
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

    fn read_and_verify(
        &self,
        path: &Path,
        expected_kind: u8,
        expected_key: &CacheKey,
        expected_frame_count: Option<u32>,
    ) -> Option<(u32, Vec<u8>)> {
        let (frame_count, _, payload) = self.read_and_verify_with_size(
            path,
            expected_kind,
            expected_key,
            expected_frame_count,
        )?;
        Some((frame_count, payload))
    }

    fn read_and_verify_with_size(
        &self,
        path: &Path,
        expected_kind: u8,
        expected_key: &CacheKey,
        expected_frame_count: Option<u32>,
    ) -> Option<(u32, u64, Vec<u8>)> {
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(_) => return None,
        };
        let metadata = match file.metadata() {
            Ok(meta) if meta.is_file() => meta,
            _ => {
                let _ = fs::remove_file(path);
                return None;
            }
        };
        let file_len = metadata.len();
        if file_len < HEADER_LEN as u64 {
            let _ = fs::remove_file(path);
            return None;
        }
        let mut header = [0u8; HEADER_LEN];
        if file.read_exact(&mut header).is_err() {
            let _ = fs::remove_file(path);
            return None;
        }
        if &header[0..8] != MAGIC_VERSION || header[8] != expected_kind {
            let _ = fs::remove_file(path);
            return None;
        }
        let frame_count = u32::from_le_bytes(header[12..16].try_into().unwrap());
        if let Some(expected) = expected_frame_count
            && frame_count != expected
        {
            let _ = fs::remove_file(path);
            return None;
        }
        if &header[16..48] != expected_key {
            let _ = fs::remove_file(path);
            return None;
        }
        let payload_len = u64::from_le_bytes(header[48..56].try_into().unwrap());
        if HEADER_LEN as u64 + payload_len != file_len {
            let _ = fs::remove_file(path);
            return None;
        }
        let Ok(payload_usize) = usize::try_from(payload_len) else {
            let _ = fs::remove_file(path);
            return None;
        };
        let mut payload = vec![0u8; payload_usize];
        if file.read_exact(&mut payload).is_err() {
            let _ = fs::remove_file(path);
            return None;
        }
        let mut extra = [0u8; 1];
        if file.read(&mut extra).unwrap_or(1) != 0 {
            let _ = fs::remove_file(path);
            return None;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(&header[0..56]);
        hasher.update(&payload);
        let digest = hasher.finalize();
        if digest.as_bytes() != &header[56..88] {
            let _ = fs::remove_file(path);
            return None;
        }
        touch_file_mtime(path, &file, &metadata);
        Some((frame_count, file_len, payload))
    }

    fn note_touched(&self, key: &CacheKey) {
        let tick = self.inner.lru_clock.fetch_add(1, Ordering::Relaxed);
        let now_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        self.inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(*key, (now_nanos, tick));
    }

    fn evict_if_needed(&self, protect: Option<CacheKey>) -> io::Result<()> {
        let budget = self.inner.budget_bytes;
        let now = SystemTime::now();
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;

        let read_dir = match fs::read_dir(&self.inner.directory) {
            Ok(rd) => rd,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };

        for item in read_dir {
            let Ok(item) = item else { continue };
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            if is_temp_file(&path) {
                if meta
                    .modified()
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age > STALE_TEMP_AGE)
                {
                    let _ = fs::remove_file(&path);
                }
                continue;
            }
            let Some(key) = parse_cache_filename(&path) else {
                continue;
            };
            let len = meta.len();
            total_bytes = total_bytes.saturating_add(len);
            let mtime_nanos = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            entries.push((key, path, len, mtime_nanos));
        }

        if total_bytes <= budget {
            self.inner
                .approx_bytes
                .store(total_bytes, Ordering::Relaxed);
            return Ok(());
        }

        let pinned_keys: Vec<CacheKey> = self
            .inner
            .pinned
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .copied()
            .collect();
        let lru_snapshot: HashMap<CacheKey, (u128, u64)> = self
            .inner
            .lru_order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        entries.sort_by_key(|(key, path, _, mtime_nanos)| {
            let (mem_nanos, mem_tick) = lru_snapshot.get(key).copied().unwrap_or((0, 0));
            ((*mtime_nanos).max(mem_nanos), mem_tick, path.clone())
        });

        for (key, path, len, _) in entries {
            if total_bytes <= budget {
                break;
            }
            if protect == Some(key) || pinned_keys.contains(&key) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    total_bytes = total_bytes.saturating_sub(len);
                    self.inner
                        .lru_order
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&key);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    total_bytes = total_bytes.saturating_sub(len);
                }
                Err(_) => {}
            }
        }
        self.inner
            .approx_bytes
            .store(total_bytes, Ordering::Relaxed);
        Ok(())
    }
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
    let _ = cursor.take(thumb_len)?;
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

pub(crate) fn hex_key(key: &CacheKey) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in key {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn parse_cache_filename(path: &Path) -> Option<CacheKey> {
    let ext = path.extension()?.to_str()?;
    if ext != VIDEO_EXT && ext != AUDIO_EXT {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    if stem.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, chunk) in stem.as_bytes().chunks_exact(2).enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        key[index] = (hi << 4) | lo;
    }
    Some(key)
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
}
