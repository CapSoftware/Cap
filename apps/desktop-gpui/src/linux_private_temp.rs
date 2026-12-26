use std::{
    fs::{DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

pub fn root() -> io::Result<PathBuf> {
    root_from(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        dirs::cache_dir(),
    )
}

fn root_from(runtime: Option<PathBuf>, cache: Option<PathBuf>) -> io::Result<PathBuf> {
    let mut last = io::Error::new(
        io::ErrorKind::NotFound,
        "no private folder for temporary files",
    );
    if let Some(runtime) = runtime.filter(|dir| dir.is_absolute()) {
        match private_dir(&runtime.join("cap")) {
            Ok(dir) => return Ok(dir),
            Err(error) => last = error,
        }
    }
    if let Some(cache) = cache.filter(|dir| dir.is_absolute()) {
        match cache_subdir(&cache, "temp") {
            Ok(dir) => return Ok(dir),
            Err(error) => last = error,
        }
    }
    Err(last)
}

/// For large files: the runtime folder `root` prefers is memory (tmpfs).
pub fn on_disk(name: &str) -> io::Result<PathBuf> {
    let cache = if cfg!(test) || crate::store::app_data_override().is_some() {
        crate::store::app_data_dir()
    } else {
        dirs::cache_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no cache folder"))?
    };
    cache_subdir(&cache, name)
}

pub fn temp_tmpfs_size(path: &Path, temp: &Path, audio: &[PathBuf]) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let device = |path: &Path| {
        let mut made = path
            .ancestors()
            .filter_map(|dir| std::fs::metadata(dir).ok());
        made.next().map(|meta| meta.dev())
    };
    let own = device(path)?;
    if device(temp)? != own
        || audio
            .iter()
            .any(|dir| device(dir).is_none_or(|dev| dev == own))
    {
        return None;
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 || stat.f_type != libc::TMPFS_MAGIC {
        return None;
    }
    Some((stat.f_blocks as u64).saturating_mul(stat.f_bsize as u64))
}

fn cache_subdir(cache: &Path, name: &str) -> io::Result<PathBuf> {
    let parent = cache.join("so.cap.desktop");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&parent)?;
    close_to_others(&parent)?;
    private_dir(&parent.join(name))
}

pub fn subdir(name: &str) -> io::Result<PathBuf> {
    private_dir(&root()?.join(name))
}

fn private_dir(path: &Path) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent folder"))?;
    let parent_meta = std::fs::metadata(parent)?;
    if !(parent_meta.uid() == euid() || parent_meta.uid() == 0) || parent_meta.mode() & 0o022 != 0 {
        return Err(refused(parent));
    }
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| refused(path))?;
    let meta = dir.metadata()?;
    if !is_private(meta.is_dir(), meta.uid(), meta.mode(), euid()) {
        return Err(refused(path));
    }
    Ok(path.to_path_buf())
}

fn is_private(is_dir: bool, owner: u32, mode: u32, uid: u32) -> bool {
    is_dir && owner == uid && mode & 0o077 == 0
}

fn refused(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} is not a private folder", path.display()),
    )
}

fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

/// Cap's own folder in the cache folder may have been made group-writable by
/// a umask of 002 (other code creates it too).
fn close_to_others(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = std::fs::symlink_metadata(dir)?;
    if meta.is_dir() && meta.uid() == euid() && meta.mode() & 0o022 != 0 {
        let mode = meta.mode() & 0o7777 & !0o022;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// The file keeps the usual mode: a drop copies it into the person's own
/// folder with that mode, and the 0700 folders already keep it private.
pub fn create_file(name: &str) -> io::Result<(PathBuf, File)> {
    create_file_in(&root()?, name)
}

pub fn create_file_in(root: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    if name.is_empty() || Path::new(name).file_name() != Some(name.as_ref()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a file name",
        ));
    }
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(io::Error::other)?;
    let folder: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let dir = root.join(folder);
    DirBuilder::new().mode(0o700).create(&dir)?;
    let path = dir.join(name);
    match open_new(&path) {
        Ok(file) => Ok((path, file)),
        Err(error) => {
            let _ = std::fs::remove_dir(&dir);
            Err(error)
        }
    }
}

fn open_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o666)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

pub fn remove(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

pub fn sweep() {
    match root() {
        Ok(root) => sweep_in(&root, KEEP, SystemTime::now()),
        Err(error) => tracing::warn!(%error, "no private folder for temporary files"),
    }
}

fn sweep_in(root: &Path, keep: Duration, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > keep);
        if !old {
            continue;
        }
        let _ = if meta.is_dir() {
            std::fs::remove_dir_all(entry.path())
        } else {
            std::fs::remove_file(entry.path())
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    fn private_tempdir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    #[test]
    fn only_a_temp_tmpfs_without_the_audio_has_a_size() {
        let (shm, proc) = (Path::new("/dev/shm"), Path::new("/proc"));
        let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap();
        if mounts.contains(" /dev/shm tmpfs ") {
            assert!(temp_tmpfs_size(shm, shm, &[proc.into()]).is_some());
            assert!(temp_tmpfs_size(shm, shm, &["/proc/not/made".into()]).is_some());
        }
        assert_eq!(temp_tmpfs_size(shm, shm, &[proc.into(), shm.into()]), None);
        assert_eq!(temp_tmpfs_size(shm, shm, &[shm.join("not/made")]), None);
        assert_eq!(temp_tmpfs_size(shm, proc, &[proc.into()]), None);
        assert_eq!(temp_tmpfs_size(proc, proc, &[shm.into()]), None);
    }

    #[test]
    fn the_runtime_folder_comes_first_and_is_made_0700() {
        let (runtime, cache) = (private_tempdir(), private_tempdir());
        let root = root_from(Some(runtime.path().into()), Some(cache.path().into())).unwrap();
        assert_eq!(root, runtime.path().join("cap"));
        assert_eq!(mode(&root), 0o700);
    }

    #[test]
    fn without_a_runtime_folder_the_cache_folder_is_used() {
        let cache = private_tempdir();
        let root = root_from(None, Some(cache.path().into())).unwrap();
        assert_eq!(root, cache.path().join("so.cap.desktop").join("temp"));
        assert_eq!(mode(&root), 0o700);
        let relative = root_from(Some("run/user".into()), Some(cache.path().into())).unwrap();
        assert_eq!(relative, root);
    }

    #[test]
    fn a_link_in_place_of_the_folder_is_refused() {
        let (runtime, elsewhere) = (private_tempdir(), private_tempdir());
        std::os::unix::fs::symlink(elsewhere.path(), runtime.path().join("cap")).unwrap();
        assert_eq!(
            private_dir(&runtime.path().join("cap")).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let cache = private_tempdir();
        let root = root_from(Some(runtime.path().into()), Some(cache.path().into())).unwrap();
        assert!(
            root.starts_with(cache.path()),
            "falls back to the cache folder"
        );
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_others_own_or_can_open_is_refused() {
        assert!(!is_private(true, euid().wrapping_add(1), 0o40700, euid()));
        assert!(!is_private(true, euid(), 0o40750, euid()));
        assert!(!is_private(false, euid(), 0o100600, euid()));
        assert!(is_private(true, euid(), 0o40700, euid()));
        if euid() != 0 {
            // Owned by root.
            assert!(private_dir(Path::new("/proc/self")).is_err());
            assert!(root_from(Some("/".into()), None).is_err());
        }
        let runtime = private_tempdir();
        let open = runtime.path().join("cap");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&open).is_err());
    }

    #[test]
    fn a_planted_open_folder_is_refused_at_every_level() {
        let (runtime, cache) = (private_tempdir(), private_tempdir());
        for planted in [
            runtime.path().join("cap"),
            cache.path().join("so.cap.desktop").join("temp"),
        ] {
            DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(&planted)
                .unwrap();
            std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(root_from(Some(runtime.path().into()), Some(cache.path().into())).is_err());
        let root = private_tempdir();
        let inner = root.path().join("recent-drag");
        std::fs::create_dir(&inner).unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(private_dir(&inner).is_err());
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(private_dir(&inner).unwrap(), inner);
    }

    #[test]
    fn a_parent_others_can_write_to_is_refused() {
        for mode in [0o1777, 0o770, 0o2775] {
            let shared = tempfile::tempdir().unwrap();
            std::fs::set_permissions(shared.path(), std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(private_dir(&shared.path().join("cap")).is_err(), "{mode:o}");
            assert!(!shared.path().join("cap").exists());
        }
    }

    #[test]
    fn the_cache_fallback_closes_its_own_group_writable_folder() {
        let cache = private_tempdir();
        let own = cache.path().join("so.cap.desktop");
        std::fs::create_dir(&own).unwrap();
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o775)).unwrap();
        let root = root_from(None, Some(cache.path().into())).unwrap();
        assert_eq!(root, own.join("temp"));
        assert_eq!(mode(&own), 0o755);
        assert_eq!(mode(&root), 0o700);
    }

    #[test]
    fn a_folder_on_disk_is_the_cache_folders_own_and_0700() {
        let (cache, elsewhere) = (private_tempdir(), private_tempdir());
        let dir = cache_subdir(cache.path(), "speech").unwrap();
        assert_eq!(dir, cache.path().join("so.cap.desktop").join("speech"));
        assert_eq!(mode(&dir), 0o700);
        std::os::unix::fs::symlink(elsewhere.path(), dir.with_file_name("link")).unwrap();
        assert!(cache_subdir(cache.path(), "link").is_err());
    }

    #[test]
    fn files_are_new_in_new_0700_folders_with_random_names() {
        let root = private_tempdir();
        let plain = root.path().join("plain");
        std::fs::write(&plain, b"").unwrap();
        let (first, _) = create_file_in(root.path(), "Shot.png").unwrap();
        let (second, _) = create_file_in(root.path(), "Shot.png").unwrap();
        assert_ne!(first.parent(), second.parent());
        for file in [&first, &second] {
            assert_eq!(file.file_name().unwrap(), "Shot.png");
            assert_eq!(file.parent().unwrap().parent().unwrap(), root.path());
            assert_eq!(file.parent().unwrap().file_name().unwrap().len(), 32);
            assert_eq!(mode(file), mode(&plain));
            assert_eq!(mode(file.parent().unwrap()), 0o700);
        }
        remove(&first);
        assert!(!first.parent().unwrap().exists());
        assert!(create_file_in(root.path(), "../Shot.png").is_err());
        assert!(create_file_in(root.path(), "").is_err());
    }

    #[test]
    fn a_new_file_never_opens_an_existing_file_or_link() {
        let root = private_tempdir();
        let target = root.path().join("target");
        std::fs::write(&target, b"keep").unwrap();
        let link = root.path().join("link.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_new(&link).is_err());
        assert!(open_new(&target).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    }

    #[test]
    fn the_sweep_removes_only_what_is_older_than_a_day() {
        let root = private_tempdir();
        let (old, _) = create_file_in(root.path(), "Old.png").unwrap();
        let (new, _) = create_file_in(root.path(), "New.png").unwrap();
        let day_ago = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        File::open(old.parent().unwrap())
            .unwrap()
            .set_modified(day_ago)
            .unwrap();
        sweep_in(root.path(), KEEP, SystemTime::now());
        assert!(!old.parent().unwrap().exists());
        assert!(new.exists());
    }
}
