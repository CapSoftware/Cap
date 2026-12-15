use std::{
    collections::HashMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::{
        LazyLock, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const STAMP_FILE: &str = ".verified";
const STAMP_VERSION: u32 = 1;
const STAMP_READ_LIMIT: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ExpectedFile<'a> {
    pub name: &'a str,
    pub size: u64,
    pub sha256: &'a str,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct HashStats {
    pub files: u64,
    pub bytes: u64,
}

static HASHED_FILES: AtomicU64 = AtomicU64::new(0);
static HASHED_BYTES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn hash_stats() -> HashStats {
    HashStats {
        files: HASHED_FILES.load(Ordering::Relaxed),
        bytes: HASHED_BYTES.load(Ordering::Relaxed),
    }
}

pub(crate) fn reset_hash_stats() {
    HASHED_FILES.store(0, Ordering::Relaxed);
    HASHED_BYTES.store(0, Ordering::Relaxed);
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PlatformFingerprint {
    #[serde(default)]
    device: u64,
    #[serde(default)]
    inode: u64,
    #[serde(default)]
    changed_ns: u64,
    #[serde(default)]
    created_ns: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Fingerprint {
    len: u64,
    modified_ns: u64,
    #[serde(default)]
    platform: PlatformFingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StampEntry {
    name: String,
    size: u64,
    sha256: String,
    fingerprint: Fingerprint,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Stamp {
    version: u32,
    entries: Vec<StampEntry>,
}

#[derive(Clone)]
struct VerifiedEntry {
    size: u64,
    sha256: String,
    fingerprint: Fingerprint,
}

static MEMORY: LazyLock<Mutex<HashMap<PathBuf, VerifiedEntry>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) fn clear_memory_cache() {
    MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();
}

#[cfg(unix)]
fn time_ns(secs: i64, nanos: i64) -> u64 {
    u64::try_from(secs)
        .unwrap_or(0)
        .saturating_mul(1_000_000_000)
        .saturating_add(u64::try_from(nanos).unwrap_or(0))
}

#[cfg(unix)]
fn fingerprint(metadata: &fs::Metadata) -> Fingerprint {
    use std::os::unix::fs::MetadataExt;
    Fingerprint {
        len: metadata.len(),
        modified_ns: time_ns(metadata.mtime(), metadata.mtime_nsec()),
        platform: PlatformFingerprint {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed_ns: time_ns(metadata.ctime(), metadata.ctime_nsec()),
            created_ns: 0,
        },
    }
}

#[cfg(windows)]
fn fingerprint(metadata: &fs::Metadata) -> Fingerprint {
    use std::os::windows::fs::MetadataExt;
    Fingerprint {
        len: metadata.len(),
        modified_ns: metadata.last_write_time(),
        platform: PlatformFingerprint {
            created_ns: metadata.creation_time(),
            ..PlatformFingerprint::default()
        },
    }
}

#[cfg(not(any(unix, windows)))]
fn fingerprint(metadata: &fs::Metadata) -> Fingerprint {
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| {
            u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
        });
    Fingerprint {
        len: metadata.len(),
        modified_ns,
        platform: PlatformFingerprint::default(),
    }
}

fn load_stamp(dir: &Path) -> Option<Stamp> {
    let path = dir.join(STAMP_FILE);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > STAMP_READ_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(&path)
        .ok()?
        .take(STAMP_READ_LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    let stamp: Stamp = serde_json::from_slice(&bytes).ok()?;
    (stamp.version == STAMP_VERSION).then_some(stamp)
}

fn write_stamp(dir: &Path, stamp: &Stamp) -> std::io::Result<()> {
    let json = serde_json::to_vec(stamp)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let tmp = dir.join(format!(
        "{STAMP_FILE}.tmp.{}.{}",
        std::process::id(),
        WRITE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&tmp, &json)?;
    let target = dir.join(STAMP_FILE);
    let result = fs::rename(&tmp, &target).or_else(|_| {
        let _ = fs::remove_file(&target);
        fs::rename(&tmp, &target)
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn looks_like_sha256(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn hash_file(path: &Path, size: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    HASHED_FILES.fetch_add(1, Ordering::Relaxed);
    HASHED_BYTES.fetch_add(size, Ordering::Relaxed);
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Some(format!("{:x}", hash.finalize()))
}

fn memory_entry(path: &Path, size: u64, sha256: &str, fingerprint: &Fingerprint) -> Option<()> {
    let cache = MEMORY.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = cache.get(path)?;
    (entry.size == size && entry.sha256 == sha256 && &entry.fingerprint == fingerprint)
        .then_some(())
}

fn remember(path: &Path, size: u64, sha256: &str, fingerprint: &Fingerprint) -> VerifiedEntry {
    let entry = VerifiedEntry {
        size,
        sha256: sha256.to_string(),
        fingerprint: fingerprint.clone(),
    };
    MEMORY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(path.to_path_buf(), entry.clone());
    entry
}

fn metadata_fingerprint(path: &Path, expected: &ExpectedFile<'_>) -> Result<Fingerprint, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| expected.name.to_string())?;
    if !metadata.is_file() || metadata.len() != expected.size {
        return Err(expected.name.to_string());
    }
    Ok(fingerprint(&metadata))
}

fn verify_files_inner(dir: &Path, files: &[ExpectedFile<'_>], persist: bool) -> Result<(), String> {
    let mut fingerprints = Vec::with_capacity(files.len());
    for expected in files {
        if !looks_like_sha256(expected.sha256) {
            return Err(expected.name.to_string());
        }
        fingerprints.push(metadata_fingerprint(&dir.join(expected.name), expected)?);
    }

    let mut stamp = if persist { load_stamp(dir) } else { None };
    let mut stamp_changed = false;
    for (expected, fingerprint) in files.iter().zip(&fingerprints) {
        let path = dir.join(expected.name);
        if memory_entry(&path, expected.size, expected.sha256, fingerprint).is_some() {
            continue;
        }
        let stamped = stamp.as_ref().is_some_and(|stamp| {
            stamp.entries.iter().any(|entry| {
                entry.name == expected.name
                    && entry.size == expected.size
                    && entry.sha256.eq_ignore_ascii_case(expected.sha256)
                    && &entry.fingerprint == fingerprint
            })
        });
        if stamped {
            remember(&path, expected.size, expected.sha256, fingerprint);
            continue;
        }

        let digest = hash_file(&path, expected.size).ok_or_else(|| expected.name.to_string())?;
        if !digest.eq_ignore_ascii_case(expected.sha256) {
            return Err(expected.name.to_string());
        }
        remember(&path, expected.size, expected.sha256, fingerprint);
        let entry = StampEntry {
            name: expected.name.to_string(),
            size: expected.size,
            sha256: expected.sha256.to_ascii_lowercase(),
            fingerprint: fingerprint.clone(),
        };
        let stamp = stamp.get_or_insert_with(|| Stamp {
            version: STAMP_VERSION,
            entries: Vec::new(),
        });
        stamp.entries.retain(|existing| existing.name != entry.name);
        stamp.entries.push(entry);
        stamp_changed = true;
    }

    if persist
        && stamp_changed
        && let Some(stamp) = stamp
        && let Err(error) = write_stamp(dir, &stamp)
    {
        tracing::debug!(%error, dir = %dir.display(), "model verification stamp not written");
    }
    Ok(())
}

/// A stable identity for one file's current metadata, used to invalidate warm
/// loaded models when the file on disk is replaced.
pub(crate) fn metadata_token(path: &Path) -> Option<String> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    serde_json::to_string(&fingerprint(&metadata)).ok()
}

/// Checks `files` in `dir` against their pinned sizes and SHA-256 digests.
/// Files whose metadata fingerprint matches an earlier in-memory or on-disk
/// stamp with the same digest are trusted without reading their bytes. A
/// changed fingerprint forces a fresh hash; a rewritten stamp is best-effort
/// so read-only model folders still verify in memory.
pub(crate) fn verify_files(dir: &Path, files: &[ExpectedFile<'_>]) -> Result<(), String> {
    verify_files_inner(dir, files, true)
}

pub(crate) fn verify_file(path: &Path, expected: &ExpectedFile<'_>) -> Result<(), String> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|name| name.to_str());
    if name != Some(expected.name) {
        let fingerprint = metadata_fingerprint(path, expected)?;
        if memory_entry(path, expected.size, expected.sha256, &fingerprint).is_some() {
            return Ok(());
        }
        let digest = hash_file(path, expected.size).ok_or_else(|| expected.name.to_string())?;
        if !digest.eq_ignore_ascii_case(expected.sha256) {
            return Err(expected.name.to_string());
        }
        remember(path, expected.size, expected.sha256, &fingerprint);
        return Ok(());
    }
    verify_files_inner(dir, std::slice::from_ref(expected), true)
}

/// Records files that a download already checked, writing their stamp without
/// hashing them again so the first load after a download is also instant.
pub(crate) fn record_verified(dir: &Path, files: &[ExpectedFile<'_>]) -> Result<(), String> {
    let mut entries = Vec::with_capacity(files.len());
    for expected in files {
        if !looks_like_sha256(expected.sha256) {
            return Err(expected.name.to_string());
        }
        let fingerprint = metadata_fingerprint(&dir.join(expected.name), expected)?;
        remember(
            &dir.join(expected.name),
            expected.size,
            expected.sha256,
            &fingerprint,
        );
        entries.push(StampEntry {
            name: expected.name.to_string(),
            size: expected.size,
            sha256: expected.sha256.to_ascii_lowercase(),
            fingerprint,
        });
    }
    let mut stamp = load_stamp(dir).unwrap_or(Stamp {
        version: STAMP_VERSION,
        entries: Vec::new(),
    });
    for entry in entries {
        stamp.entries.retain(|existing| existing.name != entry.name);
        stamp.entries.push(entry);
    }
    if let Err(error) = write_stamp(dir, &stamp) {
        tracing::debug!(%error, dir = %dir.display(), "model verification stamp not written");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn serial() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn digest(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn write_model(dir: &Path, name: &str, bytes: &[u8]) -> ExpectedFile<'static> {
        fs::write(dir.join(name), bytes).unwrap();
        ExpectedFile {
            name: Box::leak(name.to_string().into_boxed_str()),
            size: bytes.len() as u64,
            sha256: Box::leak(digest(bytes).into_boxed_str()),
        }
    }

    #[test]
    fn second_load_trusts_the_stamp_and_hashes_nothing() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let files = [
            write_model(dir.path(), "weights.bin", &[7u8; 256 * 1024]),
            write_model(dir.path(), "index.json", br#"{"model":"tiny"}"#),
        ];
        clear_memory_cache();
        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        let first = hash_stats();
        assert_eq!(first.files, 2);
        assert_eq!(first.bytes, files.iter().map(|f| f.size).sum::<u64>());
        assert!(dir.path().join(STAMP_FILE).is_file());

        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());

        clear_memory_cache();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
    }

    #[test]
    fn updated_tampered_and_corrupt_stamp_paths_reverify() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let files = [write_model(dir.path(), "weights.bin", &[1u8; 4096])];
        clear_memory_cache();
        verify_files(dir.path(), &files).unwrap();

        let path = dir.path().join("weights.bin");
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(&[2u8; 16]).unwrap();
        // Coarse filesystem clocks (ext4/NTFS test filesystems) can keep the
        // same mtime for an immediate same-size rewrite; advance it explicitly
        // so this exercises fingerprint invalidation deterministically.
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(2))
            .unwrap();
        drop(file);
        reset_hash_stats();
        assert!(verify_files(dir.path(), &files).is_err());
        assert_eq!(hash_stats().files, 1);

        fs::write(&path, [3u8; 4096]).unwrap();
        clear_memory_cache();
        fs::write(dir.path().join(STAMP_FILE), b"{\"version\":1,\"entries\":[").unwrap();
        reset_hash_stats();
        assert!(verify_files(dir.path(), &files).is_err());
        assert_eq!(
            hash_stats(),
            HashStats {
                files: 1,
                bytes: 4096
            }
        );

        let updated = write_model(dir.path(), "weights.bin", &[9u8; 4096]);
        clear_memory_cache();
        reset_hash_stats();
        verify_files(dir.path(), &[updated]).unwrap();
        assert_eq!(
            hash_stats(),
            HashStats {
                files: 1,
                bytes: 4096
            }
        );
        reset_hash_stats();
        verify_files(dir.path(), &[updated]).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
    }

    #[test]
    fn truncated_or_garbage_stamp_falls_back_to_hashing() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let files = [write_model(dir.path(), "vocab.json", b"hello")];
        clear_memory_cache();
        verify_files(dir.path(), &files).unwrap();
        for garbage in [
            &b""[..],
            &b"\x00\xff"[..],
            &b"{}"[..],
            &b"{\"version\":2,\"entries\":[]}"[..],
        ] {
            fs::write(dir.path().join(STAMP_FILE), garbage).unwrap();
            clear_memory_cache();
            reset_hash_stats();
            verify_files(dir.path(), &files).unwrap();
            assert_eq!(hash_stats().files, 1);
            let parsed: Stamp =
                serde_json::from_slice(&fs::read(dir.path().join(STAMP_FILE)).unwrap()).unwrap();
            assert_eq!(parsed.version, STAMP_VERSION);
        }
    }

    #[test]
    fn recorded_downloads_verify_without_reading_the_file() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let files = [write_model(dir.path(), "speaker.onnx", &[5u8; 8192])];
        clear_memory_cache();
        reset_hash_stats();
        record_verified(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
        clear_memory_cache();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
    }

    #[cfg(unix)]
    #[test]
    fn read_only_directories_fall_back_to_the_in_memory_cache() {
        use std::os::unix::fs::PermissionsExt;
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let files = [write_model(dir.path(), "weights.bin", &[4u8; 4096])];
        clear_memory_cache();
        let original = fs::metadata(dir.path()).unwrap().permissions();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(
            hash_stats(),
            HashStats {
                files: 1,
                bytes: 4096
            }
        );
        assert!(!dir.path().join(STAMP_FILE).exists());
        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats(), HashStats::default());
        fs::set_permissions(dir.path(), original).unwrap();
        clear_memory_cache();
        reset_hash_stats();
        verify_files(dir.path(), &files).unwrap();
        assert_eq!(hash_stats().files, 1);
        assert!(dir.path().join(STAMP_FILE).is_file());
    }

    #[test]
    fn wrong_size_and_missing_files_are_rejected() {
        let _guard = serial();
        let dir = tempfile::tempdir().unwrap();
        let expected = write_model(dir.path(), "weights.bin", &[1u8; 10]);
        fs::write(dir.path().join("weights.bin"), [1u8; 11]).unwrap();
        assert!(verify_files(dir.path(), &[expected]).is_err());
        fs::remove_file(dir.path().join("weights.bin")).unwrap();
        assert!(verify_files(dir.path(), &[expected]).is_err());
    }
}
