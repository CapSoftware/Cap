use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use super::{RECOVERY_INPUTS, RecoveryError, is_apple_double, reject_recovery_link};

const MAX_HASHED_CONTROL_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceState {
    entries: BTreeMap<PathBuf, SourceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceEntry {
    Directory,
    Hashed([u8; 32], u64),
    MediaStamp(MediaFileStamp),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MediaFileStamp {
    size: u64,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(unix)]
    modified: (i64, i64),
    #[cfg(unix)]
    changed: (i64, i64),
    #[cfg(windows)]
    volume: u32,
    #[cfg(windows)]
    file_id: Option<i64>,
    #[cfg(windows)]
    modified: i64,
    #[cfg(windows)]
    changed: Option<i64>,
    #[cfg(windows)]
    attributes: u32,
}

impl SourceState {
    pub(super) fn capture(project: &Path) -> Result<Self, RecoveryError> {
        let mut entries = BTreeMap::new();
        for name in RECOVERY_INPUTS {
            let path = project.join(name);
            let metadata = match path.symlink_metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            reject_recovery_link(&metadata)?;
            let relative = PathBuf::from(name);
            if metadata.is_dir() {
                let _ = entries.insert(relative.clone(), SourceEntry::Directory);
                visit_directory(&path, &relative, &mut entries)?;
            } else if metadata.is_file() {
                let entry = capture_file_entry(&path, &metadata)?;
                let _ = entries.insert(relative, entry);
            } else {
                return Err(RecoveryError::Validation(format!(
                    "Unsupported recovery input: {}",
                    path.display()
                )));
            }
        }
        Ok(Self { entries })
    }

    pub(super) fn has_pending_tmp_fragments(&self) -> bool {
        self.entries.keys().any(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("segment_") && name.ends_with(".m4s.tmp"))
        })
    }

    pub(super) fn contains_key(&self, relative: &Path) -> bool {
        self.entries.contains_key(relative)
    }

    pub(super) fn any_key(&self, predicate: impl Fn(&Path) -> bool) -> bool {
        self.entries.keys().any(|path| predicate(path))
    }

    pub(super) fn file_size(&self, relative: &Path) -> Option<u64> {
        match self.entries.get(relative)? {
            SourceEntry::Hashed(_, size) => Some(*size),
            SourceEntry::MediaStamp(stamp) => Some(stamp.size),
            SourceEntry::Directory => None,
        }
    }

    pub(super) fn media_files_directly_in<'a>(
        &'a self,
        relative_dir: &'a Path,
    ) -> impl Iterator<Item = &'a Path> {
        self.entries.iter().filter_map(move |(path, entry)| {
            if matches!(entry, SourceEntry::Directory) {
                return None;
            }
            (path.parent() == Some(relative_dir)).then_some(path.as_path())
        })
    }
}

fn should_hash_file(path: &Path, size: u64) -> bool {
    if path
        .file_name()
        .is_some_and(|name| name == "init.mp4" || name == "manifest.json")
    {
        return size <= MAX_HASHED_CONTROL_FILE_BYTES;
    }
    let is_media = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("m4s")
                || ext.eq_ignore_ascii_case("mp4")
                || ext.eq_ignore_ascii_case("ogg")
                || ext.eq_ignore_ascii_case("m4a")
                || ext.eq_ignore_ascii_case("mp3")
                || ext.eq_ignore_ascii_case("tmp")
        });
    !is_media && size <= MAX_HASHED_CONTROL_FILE_BYTES
}

fn hash_file_bytes(path: &Path) -> Result<[u8; 32], RecoveryError> {
    let mut input = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0_u8; 65536];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(*hasher.finalize().as_bytes())
}

#[cfg(unix)]
fn capture_file_entry(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> Result<SourceEntry, RecoveryError> {
    use std::os::unix::fs::MetadataExt;
    if should_hash_file(path, metadata.len()) {
        return Ok(SourceEntry::Hashed(hash_file_bytes(path)?, metadata.len()));
    }
    Ok(SourceEntry::MediaStamp(MediaFileStamp {
        size: metadata.len(),
        identity: (metadata.dev(), metadata.ino()),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        changed: (metadata.ctime(), metadata.ctime_nsec()),
    }))
}

#[cfg(unix)]
fn visit_directory(
    dir: &Path,
    relative_dir: &Path,
    entries: &mut BTreeMap<PathBuf, SourceEntry>,
) -> Result<(), RecoveryError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if is_apple_double(&name) {
            continue;
        }
        let child = entry.path();
        let metadata = child.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        let relative = relative_dir.join(name);
        if metadata.is_dir() {
            let _ = entries.insert(relative.clone(), SourceEntry::Directory);
            visit_directory(&child, &relative, entries)?;
        } else if metadata.is_file() {
            let captured = capture_file_entry(&child, &metadata)?;
            let _ = entries.insert(relative, captured);
        } else {
            return Err(RecoveryError::Validation(format!(
                "Unsupported recovery input: {}",
                child.display()
            )));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn capture_file_entry(
    path: &Path,
    metadata: &std::fs::Metadata,
) -> Result<SourceEntry, RecoveryError> {
    use std::os::windows::fs::MetadataExt;
    if should_hash_file(path, metadata.len()) {
        return Ok(SourceEntry::Hashed(hash_file_bytes(path)?, metadata.len()));
    }
    let (volume, file_id, changed) = read_windows_file_identity_and_change_time(path);
    Ok(SourceEntry::MediaStamp(MediaFileStamp {
        size: metadata.len(),
        volume,
        file_id,
        modified: metadata.last_write_time() as i64,
        changed,
        attributes: metadata.file_attributes(),
    }))
}

#[cfg(windows)]
fn read_windows_file_identity_and_change_time(path: &Path) -> (u32, Option<i64>, Option<i64>) {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        },
    };
    let Ok(file) = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    else {
        return (0, None, None);
    };
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let (volume, file_id) = if unsafe { GetFileInformationByHandle(handle, &mut info) }.is_ok() {
        let id = ((info.nFileIndexHigh as i64) << 32) | (info.nFileIndexLow as u64 as i64);
        (info.dwVolumeSerialNumber, Some(id))
    } else {
        (0, None)
    };
    let mut basic = FILE_BASIC_INFO::default();
    let changed = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            std::ptr::from_mut(&mut basic).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    }
    .ok()
    .map(|()| basic.ChangeTime);
    (volume, file_id, changed)
}

#[cfg(windows)]
fn visit_directory(
    dir: &Path,
    relative_dir: &Path,
    entries: &mut BTreeMap<PathBuf, SourceEntry>,
) -> Result<(), RecoveryError> {
    if try_visit_directory_bulk(dir, relative_dir, entries)? {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if is_apple_double(&name) {
            continue;
        }
        let child = entry.path();
        let metadata = child.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        let relative = relative_dir.join(name);
        if metadata.is_dir() {
            let _ = entries.insert(relative.clone(), SourceEntry::Directory);
            visit_directory(&child, &relative, entries)?;
        } else if metadata.is_file() {
            let captured = capture_file_entry(&child, &metadata)?;
            let _ = entries.insert(relative, captured);
        } else {
            return Err(RecoveryError::Validation(format!(
                "Unsupported recovery input: {}",
                child.display()
            )));
        }
    }
    Ok(())
}

// Enumerates FileId, EndOfFile, LastWriteTime, ChangeTime and FileAttributes in
// one kernel buffer per directory so thousands of .m4s fragments require zero
// per-file CreateFileW calls and trigger no antivirus data-open callbacks.
#[cfg(windows)]
fn try_visit_directory_bulk(
    dir: &Path,
    relative_dir: &Path,
    entries: &mut BTreeMap<PathBuf, SourceEntry>,
) -> Result<bool, RecoveryError> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::{ERROR_NO_MORE_FILES, HANDLE},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
            GetFileInformationByHandle, GetFileInformationByHandleEx,
        },
    };

    let Ok(handle_file) = std::fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0)
        .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(dir)
    else {
        return Ok(false);
    };
    let handle = HANDLE(handle_file.as_raw_handle());
    let mut dir_info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(handle, &mut dir_info) }.is_err() {
        return Ok(false);
    }
    if dir_info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(RecoveryError::Validation(
            "Recovery input is a reparse point".into(),
        ));
    }
    let volume = dir_info.dwVolumeSerialNumber;

    let mut buffer = vec![0u64; 8192];
    let buf_bytes = (buffer.len() * std::mem::size_of::<u64>()) as u32;
    let mut first = true;
    let mut subdirs = Vec::new();
    let mut collected = Vec::new();

    loop {
        let class = if first {
            first = false;
            FileIdBothDirectoryRestartInfo
        } else {
            FileIdBothDirectoryInfo
        };
        let call = unsafe {
            GetFileInformationByHandleEx(handle, class, buffer.as_mut_ptr().cast(), buf_bytes)
        };
        if let Err(error) = call {
            if error.code() == ERROR_NO_MORE_FILES.to_hresult() {
                break;
            }
            if collected.is_empty() && subdirs.is_empty() {
                return Ok(false);
            }
            return Err(std::io::Error::other(error).into());
        }

        let base = buffer.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        let name_field_offset = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        loop {
            if offset % std::mem::align_of::<FILE_ID_BOTH_DIR_INFO>() != 0
                || offset + std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>() > buf_bytes as usize
            {
                break;
            }
            let entry = unsafe { &*base.add(offset).cast::<FILE_ID_BOTH_DIR_INFO>() };
            let name_bytes = entry.FileNameLength as usize;
            if offset + name_field_offset + name_bytes > buf_bytes as usize {
                break;
            }
            let name_units = name_bytes / 2;
            let name_ptr = std::ptr::addr_of!(entry.FileName).cast::<u16>();
            let name_slice = unsafe { std::slice::from_raw_parts(name_ptr, name_units) };
            let is_dot = name_slice == [b'.' as u16] || name_slice == [b'.' as u16, b'.' as u16];
            if !is_dot {
                let name = OsString::from_wide(name_slice);
                if !is_apple_double(&name) {
                    if entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                        return Err(RecoveryError::Validation(
                            "Recovery input is a reparse point".into(),
                        ));
                    }
                    let relative = relative_dir.join(&name);
                    let child = dir.join(&name);
                    if entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                        subdirs.push((child, relative));
                    } else {
                        let size = u64::try_from(entry.EndOfFile).unwrap_or(0);
                        let source_entry = if should_hash_file(&child, size) {
                            SourceEntry::Hashed(hash_file_bytes(&child)?, size)
                        } else {
                            SourceEntry::MediaStamp(MediaFileStamp {
                                size,
                                volume,
                                file_id: Some(entry.FileId),
                                modified: entry.LastWriteTime,
                                changed: Some(entry.ChangeTime),
                                attributes: entry.FileAttributes,
                            })
                        };
                        collected.push((relative, source_entry));
                    }
                }
            }
            if entry.NextEntryOffset == 0 {
                break;
            }
            offset = offset.saturating_add(entry.NextEntryOffset as usize);
        }
    }
    drop(handle_file);

    for (relative, source_entry) in collected {
        let _ = entries.insert(relative, source_entry);
    }
    for (child, relative) in subdirs {
        let _ = entries.insert(relative.clone(), SourceEntry::Directory);
        visit_directory(&child, &relative, entries)?;
    }
    Ok(true)
}
