use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, SystemTime},
};

use blake3::Hasher;
use serde::{Deserialize, Serialize};

pub const CACHE_FORMAT_VERSION: u32 = 1;
const DEFAULT_CACHE_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const LOCK_STALE_AFTER: Duration = Duration::from_secs(60 * 60);
const MAX_FIRST_PACKET_BYTES: usize = 16 * 1024 * 1024;
const SPOOL_HEADER_BYTES: usize = 29;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheKind {
    Export,
    Chunk,
}

impl CacheKind {
    fn dir_name(self) -> &'static str {
        match self {
            Self::Export => "exports",
            Self::Chunk => "chunks",
        }
    }

    fn artifact_extension(self) -> &'static str {
        match self {
            Self::Export => "mp4",
            Self::Chunk => "packets",
        }
    }

    fn lock_prefix(self) -> &'static str {
        match self {
            Self::Export => "export",
            Self::Chunk => "chunk",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneKind {
    Reflink,
    Copy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CacheStamp {
    format_version: u32,
    kind: CacheKind,
    key: String,
    size: u64,
    blake3: String,
    created_unix_ms: u128,
    #[serde(default)]
    packet_count: Option<u32>,
}

impl CacheStamp {
    fn valid_for(&self, kind: CacheKind, key: &str) -> bool {
        self.format_version == CACHE_FORMAT_VERSION
            && self.kind == kind
            && self.key == key
            && self.blake3.len() == 64
            && self.size > 0
    }
}

#[derive(Debug)]
pub struct CachedChunk {
    path: PathBuf,
    file: File,
    first_packet: Vec<u8>,
    pub packet_count: u32,
}

impl CachedChunk {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn first_packet(&self) -> Option<&[u8]> {
        (!self.first_packet.is_empty()).then_some(self.first_packet.as_slice())
    }

    pub fn try_clone_file(&self) -> io::Result<File> {
        self.file.try_clone()
    }
}

#[derive(Clone, Debug)]
pub struct ExportCache {
    root: PathBuf,
}

impl ExportCache {
    pub fn for_project(project_path: &Path) -> Self {
        if let Some(root) = std::env::var_os("CAP_EXPORT_CACHE_DIR")
            && !root.is_empty()
        {
            return Self {
                root: PathBuf::from(root),
            };
        }
        Self {
            root: project_path
                .join("derived")
                .join("export-cache")
                .join(format!("v{CACHE_FORMAT_VERSION}")),
        }
    }

    pub fn with_root(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn directory(&self, kind: CacheKind) -> PathBuf {
        self.root.join(kind.dir_name())
    }

    fn artifact_path(&self, kind: CacheKind, key: &str) -> PathBuf {
        self.directory(kind)
            .join(format!("{key}.{}", kind.artifact_extension()))
    }

    fn stamp_path(&self, kind: CacheKind, key: &str) -> PathBuf {
        self.directory(kind).join(format!("{key}.json"))
    }

    fn locks_dir(&self) -> PathBuf {
        self.root.join("locks")
    }

    pub async fn lock_key(&self, kind: CacheKind, key: &str) -> Option<KeyLockGuard> {
        let path = self
            .locks_dir()
            .join(format!("{}-{key}.lock", kind.lock_prefix()));
        let in_process = in_process_lock(&path);
        let guard = in_process.lock_owned().await;
        let file = acquire_file_lock(&path).await.ok()?;
        Some(KeyLockGuard {
            _in_process: guard,
            _file: FileLockGuard { path: file },
        })
    }

    pub fn lookup_export(&self, key: &str) -> Option<PathBuf> {
        let stamp_path = self.stamp_path(CacheKind::Export, key);
        let stamp = self.read_stamp(&stamp_path, CacheKind::Export, key)?;
        let artifact = self.artifact_path(CacheKind::Export, key);
        if !verify_file(&artifact, &stamp) {
            self.invalidate(CacheKind::Export, key);
            return None;
        }
        touch(&stamp_path);
        Some(artifact)
    }

    pub fn store_export(&self, key: &str, source: &Path) -> io::Result<PathBuf> {
        self.store_artifact(CacheKind::Export, key, source, None)
    }

    pub fn lookup_chunk(&self, key: &str, expected_packets: u32) -> Option<CachedChunk> {
        let stamp_path = self.stamp_path(CacheKind::Chunk, key);
        let stamp = self.read_stamp(&stamp_path, CacheKind::Chunk, key)?;
        if stamp.packet_count != Some(expected_packets) || expected_packets == 0 {
            return None;
        }
        let artifact = self.artifact_path(CacheKind::Chunk, key);
        if !verify_file(&artifact, &stamp) {
            self.invalidate(CacheKind::Chunk, key);
            return None;
        }
        let file = File::open(&artifact).ok()?;
        let first_packet = read_first_packet(&file).ok()?;
        touch(&stamp_path);
        Some(CachedChunk {
            path: artifact,
            file,
            first_packet,
            packet_count: expected_packets,
        })
    }

    pub fn store_chunk(&self, key: &str, source: &Path, packet_count: u32) -> io::Result<PathBuf> {
        self.store_artifact(CacheKind::Chunk, key, source, Some(packet_count))
    }

    fn store_artifact(
        &self,
        kind: CacheKind,
        key: &str,
        source: &Path,
        packet_count: Option<u32>,
    ) -> io::Result<PathBuf> {
        let directory = self.directory(kind);
        fs::create_dir_all(&directory)?;
        let artifact = self.artifact_path(kind, key);
        let metadata = fs::metadata(source)?;
        if metadata.len() == 0 {
            return Err(io::Error::other("refusing to cache an empty artifact"));
        }
        let temp = directory.join(format!(
            ".tmp-{}-{}-{}",
            key,
            std::process::id(),
            unique_counter()
        ));
        let result = (|| -> io::Result<()> {
            clone_or_copy(source, &temp)?;
            let after = fs::metadata(source)?;
            if after.len() != metadata.len() || after.modified().ok() != metadata.modified().ok() {
                return Err(io::Error::other("cache source changed while copying"));
            }
            let size = fs::metadata(&temp)?.len();
            if size != metadata.len() {
                return Err(io::Error::other("cache copy size mismatch"));
            }
            let digest = hash_file(&temp)?;
            atomic_replace(&temp, &artifact)?;
            let stamp = CacheStamp {
                format_version: CACHE_FORMAT_VERSION,
                kind,
                key: key.to_string(),
                size,
                blake3: digest,
                created_unix_ms: unix_millis(),
                packet_count,
            };
            let stamp_path = self.stamp_path(kind, key);
            let bytes =
                serde_json::to_vec(&stamp).map_err(|error| io::Error::other(error.to_string()))?;
            atomic_write(&stamp_path, &bytes)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result?;
        self.gc();
        Ok(artifact)
    }

    fn read_stamp(&self, path: &Path, kind: CacheKind, key: &str) -> Option<CacheStamp> {
        let bytes = fs::read(path).ok()?;
        let stamp: CacheStamp = serde_json::from_slice(&bytes).ok()?;
        stamp.valid_for(kind, key).then_some(stamp)
    }

    fn invalidate(&self, kind: CacheKind, key: &str) {
        let _ = fs::remove_file(self.artifact_path(kind, key));
        let _ = fs::remove_file(self.stamp_path(kind, key));
    }

    pub fn remove_export(&self, key: &str) {
        self.invalidate(CacheKind::Export, key);
    }

    pub fn clear(&self) {
        let _ = fs::remove_dir_all(&self.root);
    }

    pub fn gc(&self) {
        let max_bytes = std::env::var("CAP_EXPORT_CACHE_MAX_BYTES")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(DEFAULT_CACHE_MAX_BYTES);
        self.gc_with_limit(max_bytes);
    }

    fn gc_with_limit(&self, max_bytes: u64) {
        let _ = fs::create_dir_all(self.locks_dir());
        let gc_lock = self.locks_dir().join("gc.lock");
        let _clear = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&gc_lock)
        {
            Ok(_) => Some(FileLockGuard {
                path: gc_lock.clone(),
            }),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if is_stale_lock(&gc_lock) {
                    let _ = fs::remove_file(&gc_lock);
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&gc_lock)
                        .ok()
                        .map(|_| FileLockGuard {
                            path: gc_lock.clone(),
                        })
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        let Some(_clear) = _clear else {
            return;
        };
        let mut entries = Vec::new();
        for kind in [CacheKind::Export, CacheKind::Chunk] {
            let directory = self.directory(kind);
            let Ok(read_dir) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|ext| ext != "json") {
                    continue;
                }
                let Some(key) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                let artifact = self.artifact_path(kind, key);
                let Some(stamp) = self.read_stamp(&path, kind, key) else {
                    let _ = fs::remove_file(&path);
                    let _ = fs::remove_file(&artifact);
                    continue;
                };
                match fs::metadata(&artifact) {
                    Ok(metadata) if metadata.len() == stamp.size => {
                        let last_used = fs::metadata(&path)
                            .and_then(|meta| meta.modified())
                            .unwrap_or(SystemTime::UNIX_EPOCH);
                        entries.push((last_used, stamp.size, artifact, path));
                    }
                    _ => {
                        let _ = fs::remove_file(&path);
                        let _ = fs::remove_file(&artifact);
                    }
                }
            }
            if let Ok(read_dir) = fs::read_dir(&directory) {
                for entry in read_dir.flatten() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with(".tmp-")
                        && entry
                            .metadata()
                            .and_then(|meta| meta.modified())
                            .ok()
                            .and_then(|modified| modified.elapsed().ok())
                            .is_some_and(|elapsed| elapsed > Duration::from_secs(60 * 60))
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }
        let mut total: u64 = entries.iter().map(|entry| entry.1).sum();
        if total <= max_bytes {
            return;
        }
        entries.sort_by_key(|entry| entry.0);
        for (_, size, artifact, stamp) in entries {
            if total <= max_bytes {
                break;
            }
            let _ = fs::remove_file(&artifact);
            let _ = fs::remove_file(&stamp);
            total = total.saturating_sub(size);
        }
    }
}

struct FileLockGuard {
    path: PathBuf,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub struct KeyLockGuard {
    _in_process: tokio::sync::OwnedMutexGuard<()>,
    _file: FileLockGuard,
}

static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn in_process_lock(path: &Path) -> Arc<tokio::sync::Mutex<()>> {
    let mut locks = LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = locks.get(path).and_then(Weak::upgrade) {
        return existing;
    }
    let lock = Arc::new(tokio::sync::Mutex::new(()));
    locks.insert(path.to_path_buf(), Arc::downgrade(&lock));
    if locks.len() > 256 {
        locks.retain(|_, value| value.strong_count() > 0);
    }
    lock
}

async fn acquire_file_lock(path: &Path) -> io::Result<PathBuf> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60 * 60);
    loop {
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Ok(mut file) => {
                let _ = writeln!(file, "{}", std::process::id());
                return Ok(path.to_path_buf());
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if is_stale_lock(path) {
                    let _ = fs::remove_file(path);
                    continue;
                }
                if tokio::time::Instant::now() >= deadline {
                    return Err(error);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(error) => return Err(error),
        }
    }
}

fn is_stale_lock(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let expired = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|elapsed| elapsed > LOCK_STALE_AFTER);
    if expired {
        return true;
    }
    #[cfg(unix)]
    {
        if let Ok(contents) = fs::read_to_string(path)
            && let Ok(pid) = contents.trim().parse::<i32>()
            && pid > 0
        {
            // SAFETY: kill with signal 0 only probes whether the pid exists.
            let alive = unsafe { libc::kill(pid, 0) } == 0
                || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            return !alive;
        }
    }
    false
}

fn unique_counter() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

fn touch(path: &Path) {
    if let Ok(file) = OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

pub(crate) fn hash_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Hasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn verify_file(path: &Path, stamp: &CacheStamp) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() != stamp.size {
        return false;
    }
    hash_file(path).is_ok_and(|digest| digest == stamp.blake3)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}-{}", std::process::id(), unique_counter()));
    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        atomic_replace(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::rename(source, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            #[cfg(windows)]
            {
                if destination.exists() {
                    let _ = fs::remove_file(destination);
                    return fs::rename(source, destination);
                }
            }
            Err(error)
        }
    }
}

fn read_first_packet(file: &File) -> io::Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut file = file.try_clone()?;
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; SPOOL_HEADER_BYTES];
    file.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header[25..29].try_into().unwrap()) as usize;
    if length > MAX_FIRST_PACKET_BYTES {
        return Err(io::Error::other("first packet too large"));
    }
    let mut data = vec![0u8; length];
    file.read_exact(&mut data)?;
    Ok(data)
}

pub(crate) fn clone_or_copy(source: &Path, destination: &Path) -> io::Result<CloneKind> {
    if source == destination {
        return Err(io::Error::other("clone source and destination are equal"));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    if destination.exists() {
        let _ = fs::remove_file(destination);
    }
    #[cfg(target_os = "macos")]
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let source_c = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::other("invalid source path"))?;
        let destination_c = CString::new(destination.as_os_str().as_bytes())
            .map_err(|_| io::Error::other("invalid destination path"))?;
        // SAFETY: both pointers are valid NUL-terminated strings and clonefile
        // copies source into a new destination inode (copy-on-write).
        if unsafe { libc::clonefile(source_c.as_ptr(), destination_c.as_ptr(), 0) } == 0 {
            return Ok(CloneKind::Reflink);
        }
        let _ = fs::remove_file(destination);
    }
    #[cfg(target_os = "linux")]
    {
        const FICLONE: libc::c_ulong = 0x4004_9409;
        use std::os::fd::AsRawFd;
        if let (Ok(source_file), Ok(destination_file)) = (
            File::open(source),
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(destination),
        ) {
            // SAFETY: FICLONE only reads both descriptors, which are alive here.
            if unsafe {
                libc::ioctl(
                    destination_file.as_raw_fd(),
                    FICLONE,
                    source_file.as_raw_fd(),
                )
            } == 0
            {
                return Ok(CloneKind::Reflink);
            }
        }
        let _ = fs::remove_file(destination);
    }
    fs::copy(source, destination)?;
    Ok(CloneKind::Copy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn export_round_trip_clones_independent_inodes_and_never_hardlinks() {
        let directory = tempfile::tempdir().unwrap();
        let cache = ExportCache::with_root(directory.path().join("cache"));
        let source = directory.path().join("source.mp4");
        write(&source, b"first export bytes");
        let key = "a".repeat(64);
        let cached = cache.store_export(&key, &source).unwrap();
        assert_eq!(fs::read(&cached).unwrap(), b"first export bytes");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&cached).unwrap().nlink(), 1);
        }
        cache.store_export(&key, &source).unwrap();
        let hit = cache.lookup_export(&key).unwrap();
        let published = directory.path().join("published.mp4");
        clone_or_copy(&hit, &published).unwrap();
        fs::write(&published, b"user edited output").unwrap();
        assert_eq!(fs::read(&hit).unwrap(), b"first export bytes");
        assert_eq!(cache.lookup_export(&key).unwrap(), hit);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_ne!(
                fs::metadata(&hit).unwrap().ino(),
                fs::metadata(&published).unwrap().ino()
            );
            assert_eq!(fs::metadata(&published).unwrap().nlink(), 1);
        }
    }

    #[test]
    fn corrupt_partial_or_tampered_cache_entries_are_never_served() {
        let directory = tempfile::tempdir().unwrap();
        let cache = ExportCache::with_root(directory.path().join("cache"));
        let source = directory.path().join("source.mp4");
        write(&source, b"good export payload");
        let key = "b".repeat(64);
        let cached = cache.store_export(&key, &source).unwrap();
        assert!(cache.lookup_export(&key).is_some());

        fs::write(&cached, b"good export payloaX").unwrap();
        assert!(cache.lookup_export(&key).is_none());
        assert!(!cached.exists());

        let cached = cache.store_export(&key, &source).unwrap();
        let mut stamp: serde_json::Value =
            serde_json::from_slice(&fs::read(cache.stamp_path(CacheKind::Export, &key)).unwrap())
                .unwrap();
        stamp["format_version"] = serde_json::json!(CACHE_FORMAT_VERSION + 1);
        fs::write(
            cache.stamp_path(CacheKind::Export, &key),
            serde_json::to_vec(&stamp).unwrap(),
        )
        .unwrap();
        assert!(cache.lookup_export(&key).is_none());

        fs::write(&cached, b"").unwrap();
        assert!(cache.lookup_export(&key).is_none());

        let partial = cache.artifact_path(CacheKind::Export, &key);
        write(&partial, b"partial");
        assert!(cache.lookup_export(&key).is_none());
    }

    #[test]
    fn chunk_round_trip_checks_packet_count_and_detects_corruption() {
        let directory = tempfile::tempdir().unwrap();
        let cache = ExportCache::with_root(directory.path().join("cache"));
        let source = directory.path().join("chunk.packets");
        let mut bytes = vec![0u8; SPOOL_HEADER_BYTES];
        bytes[25..29].copy_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(b"data");
        write(&source, &bytes);
        let key = "c".repeat(64);
        cache.store_chunk(&key, &source, 7).unwrap();
        let hit = cache.lookup_chunk(&key, 7).unwrap();
        assert_eq!(hit.packet_count, 7);
        assert_eq!(hit.first_packet(), Some(&b"data"[..]));
        assert!(cache.lookup_chunk(&key, 8).is_none());
        let cached = cache.artifact_path(CacheKind::Chunk, &key);
        let mut corrupted = fs::read(&cached).unwrap();
        corrupted[30] ^= 0xff;
        fs::write(&cached, corrupted).unwrap();
        assert!(cache.lookup_chunk(&key, 7).is_none());
    }

    #[test]
    fn gc_evicts_least_recently_used_and_respects_size_cap() {
        let directory = tempfile::tempdir().unwrap();
        let cache = ExportCache::with_root(directory.path().join("cache"));
        let source = directory.path().join("source.mp4");
        write(&source, &[7u8; 100]);
        let keys = ["1".repeat(64), "2".repeat(64), "3".repeat(64)];
        for key in &keys {
            cache.store_export(key, &source).unwrap();
        }
        let old_stamp = cache.stamp_path(CacheKind::Export, &keys[0]);
        let old_file = OpenOptions::new().write(true).open(&old_stamp).unwrap();
        old_file
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(10))
            .unwrap();
        drop(old_file);
        let middle_stamp = cache.stamp_path(CacheKind::Export, &keys[1]);
        let middle_file = OpenOptions::new().write(true).open(&middle_stamp).unwrap();
        middle_file
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(20))
            .unwrap();
        drop(middle_file);
        assert!(cache.lookup_export(&keys[2]).is_some());
        cache.gc_with_limit(250);
        assert!(cache.lookup_export(&keys[0]).is_none());
        assert!(cache.lookup_export(&keys[1]).is_some());
        assert!(cache.lookup_export(&keys[2]).is_some());
        assert!(
            fs::read_dir(cache.directory(CacheKind::Export))
                .unwrap()
                .flatten()
                .all(|entry| !entry.file_name().to_string_lossy().contains(&keys[0]))
        );
    }

    #[tokio::test]
    async fn keyed_lock_serializes_concurrent_requests() {
        let directory = tempfile::tempdir().unwrap();
        let cache = ExportCache::with_root(directory.path().join("cache"));
        let key = "d".repeat(64);
        let first = cache.lock_key(CacheKind::Export, &key).await.unwrap();
        let second_cache = cache.clone();
        let second_key = key.clone();
        let task = tokio::spawn(async move {
            let _guard = second_cache
                .lock_key(CacheKind::Export, &second_key)
                .await
                .unwrap();
            42
        });
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        drop(first);
        assert_eq!(task.await.unwrap(), 42);
    }

    #[test]
    fn clone_fallback_copies_when_reflink_is_unavailable() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.bin");
        let destination = directory.path().join("nested/destination.bin");
        write(&source, b"clone payload");
        clone_or_copy(&source, &destination).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"clone payload");
        let overwritten = directory.path().join("overwrite.bin");
        write(&overwritten, b"old");
        clone_or_copy(&source, &overwritten).unwrap();
        assert_eq!(fs::read(&overwritten).unwrap(), b"clone payload");
    }
}
