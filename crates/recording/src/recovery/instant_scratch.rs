#[cfg(windows)]
use super::prefix;
use super::{
    MIN_VALID_TMP_SIZE, RecoveryCopyDurability, RecoveryError, RecoveryManager, SalvageDirectory,
    create_private_recovery_dir, is_apple_double, open_recovery_publication_file,
    reject_recovery_link,
};
use std::path::{Path, PathBuf};
use tracing::warn;

#[cfg(unix)]
type ScratchId = (u64, u64);
#[cfg(windows)]
type ScratchId = (u32, u32, u32);

struct ScratchCopy {
    name: std::ffi::OsString,
    identity: ScratchId,
    size: u64,
    modified: std::time::SystemTime,
}

impl ScratchCopy {
    fn check(&self, file: &std::fs::File) -> std::io::Result<()> {
        let now = file.metadata()?;
        if !now.is_file()
            || SalvageDirectory::identity(file)? != self.identity
            || now.len() != self.size
            || now.modified()? != self.modified
        {
            return Err(std::io::Error::other("Recovery copy replaced"));
        }
        Ok(())
    }
}

fn scratch_tail_is_complete(
    file: &mut (impl std::io::Read + std::io::Seek),
    size: u64,
) -> std::io::Result<bool> {
    use std::io::SeekFrom;

    let saved = file.stream_position()?;
    let result = (|| {
        let mut offset = 0;
        let mut previous_moof = false;
        let mut complete = false;
        while offset < size {
            let remaining = size - offset;
            if remaining < 8 {
                return Ok(false);
            }
            file.seek(SeekFrom::Start(offset))?;
            let mut header = [0; 8];
            file.read_exact(&mut header)?;
            let (length, minimum) = match u32::from_be_bytes(header[..4].try_into().unwrap()) {
                0 => (size, 8),
                1 => {
                    if remaining < 16 {
                        return Ok(false);
                    }
                    let mut extended = [0; 8];
                    file.read_exact(&mut extended)?;
                    (u64::from_be_bytes(extended), 16)
                }
                length => (u64::from(length), 8),
            };
            if length < minimum || length > remaining {
                return Ok(false);
            }
            complete = previous_moof && &header[4..] == b"mdat";
            previous_moof = &header[4..] == b"moof";
            offset += length;
        }
        Ok(complete)
    })();
    file.seek(SeekFrom::Start(saved))?;
    result
}

struct GeneratedOutput {
    held: std::fs::File,
    copy: ScratchCopy,
}

pub(super) struct ScratchDirectory {
    pin: SalvageDirectory,
    path: PathBuf,
    files: Vec<ScratchCopy>,
    generated: Vec<GeneratedOutput>,
    children: Vec<ScratchDirectory>,
}

pub(super) fn is_pending(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("segment_") && name.ends_with(".m4s.tmp"))
}

impl ScratchDirectory {
    pub(super) fn create(path: &Path) -> std::io::Result<Self> {
        create_private_recovery_dir(path)?;
        Ok(Self {
            pin: SalvageDirectory::open(path)?,
            path: path.to_owned(),
            files: Vec::new(),
            generated: Vec::new(),
            children: Vec::new(),
        })
    }

    pub(super) fn stage_content(
        &mut self,
        content: &Path,
        durability: RecoveryCopyDurability,
    ) -> Result<(), RecoveryError> {
        self.pin.require_directory(&self.path)?;
        self.children
            .push(Self::copy(content, &self.path.join("content"), durability)?);
        self.pin.require_directory(&self.path)?;
        Ok(())
    }

    pub(super) fn backup_output(&mut self, output: &Path) -> Result<(), RecoveryError> {
        self.pin.require_directory(&self.path)?;
        self.stage_file(
            output,
            "original-output.mp4".into(),
            output.symlink_metadata()?.len(),
            RecoveryCopyDurability::Durable,
        )
    }

    pub(super) fn prepare_content(
        &mut self,
        content: &Path,
        display: &Path,
        audio: &Path,
    ) -> Result<(), RecoveryError> {
        self.pin.require_directory(&self.path)?;
        self.track(content)?.prepare_tracks(display, audio)
    }

    fn checked_content(&self, content: &Path) -> std::io::Result<&Self> {
        self.pin.require_directory(&self.path)?;
        let staged = self
            .children
            .iter()
            .find(|entry| entry.path == content)
            .ok_or_else(|| std::io::Error::other("Unrecognized recovery content"))?;
        staged.pin.require_directory(content)?;
        Ok(staged)
    }

    fn capture_output(
        &self,
        output: &Path,
        reserved: Option<std::fs::File>,
    ) -> std::io::Result<GeneratedOutput> {
        let staged = self.checked_content(&self.path.join("content"))?;
        if output.parent() != Some(&staged.path)
            || output.extension().is_none_or(|ext| ext != "mp4")
        {
            return Err(std::io::Error::other("Unexpected Instant output path"));
        }
        let held = open_recovery_publication_file(output)?;
        if let Some(reserved) = reserved {
            if SalvageDirectory::identity(&held)? != SalvageDirectory::identity(&reserved)? {
                return Err(std::io::Error::other(
                    "Recovery movie replaced during remux",
                ));
            }
            drop(reserved);
        }
        let metadata = held.metadata()?;
        let copy = ScratchCopy {
            name: output.file_name().unwrap().to_owned(),
            identity: SalvageDirectory::identity(&held)?,
            size: metadata.len(),
            modified: metadata.modified()?,
        };
        copy.check(&staged.open_child(&copy.name, false)?)?;
        Ok(GeneratedOutput { held, copy })
    }

    pub(super) fn remember_output(&mut self, output: &Path) {
        match self.capture_output(output, None) {
            Ok(movie) => self.generated.push(movie),
            Err(error) => {
                warn!(path = %output.display(), %error, "Preserving unverified Instant recovery output")
            }
        }
    }

    pub(super) fn write_validated_video(
        &mut self,
        init: &Path,
        fragments: &[PathBuf],
        output: &Path,
    ) -> Result<(), RecoveryError> {
        let staged = self.checked_content(&self.path.join("content"))?;
        let name = output
            .file_name()
            .ok_or_else(|| std::io::Error::other("Missing movie name"))?;
        if output.parent() != Some(&staged.path) {
            return Err(RecoveryError::Validation(
                "Unexpected recovery movie location".into(),
            ));
        }
        let reserved = if staged.copied_or_absent(output)? {
            let mut options = std::fs::OpenOptions::new();
            options.read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows::Win32::Storage::FileSystem::{
                    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
                };
                options
                    .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
            }
            let file = options.open(output)?;
            let copy = staged
                .files
                .iter()
                .find(|file| file.name == name)
                .ok_or_else(|| std::io::Error::other("Unrecognized recovery movie"))?;
            copy.check(&file)?;
            file.set_len(0)?;
            file
        } else {
            staged.create_leaf(name)?
        };
        #[cfg(unix)]
        let dest = {
            use std::os::fd::AsRawFd;
            #[cfg(target_os = "linux")]
            let directory = "/proc/self/fd";
            #[cfg(not(target_os = "linux"))]
            let directory = "/dev/fd";
            Path::new(directory).join(reserved.as_raw_fd().to_string())
        };
        #[cfg(windows)]
        let dest = output.to_path_buf();

        let result = cap_enc_ffmpeg::remux::concatenate_reserved_video(init, fragments, &dest);
        let captured = self
            .capture_output(output, Some(reserved))
            .map(|movie| self.generated.push(movie));
        result.map_err(RecoveryError::VideoConcat)?;
        captured.map_err(RecoveryError::Io)
    }

    pub(super) fn remove_intermediate(&mut self, path: &Path) -> std::io::Result<()> {
        let index = self
            .generated
            .iter()
            .rposition(|movie| Some(movie.copy.name.as_os_str()) == path.file_name())
            .ok_or_else(|| std::io::Error::other("Unverified recovery movie"))?;
        let movie = self.generated.swap_remove(index);
        let staged = self.checked_content(&self.path.join("content"))?;
        if path != staged.path.join(&movie.copy.name) {
            return Err(std::io::Error::other("Unexpected intermediate location"));
        }
        movie.copy.check(&movie.held)?;
        let removed = staged.retire_copy(&movie.copy);
        #[cfg(unix)]
        if let Err(error) = &removed
            && (error.kind() == std::io::ErrorKind::Unsupported
                || matches!(
                    error.raw_os_error(),
                    Some(libc::ENOSYS | libc::EINVAL | libc::ENOTSUP)
                ))
        {
            use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
            let leaf = std::ffi::CString::new(movie.copy.name.as_bytes())?;
            movie
                .copy
                .check(&staged.open_child(&movie.copy.name, false)?)?;
            if unsafe { libc::unlinkat(staged.pin.0.as_raw_fd(), leaf.as_ptr(), 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }
        removed
    }

    pub(super) fn retire_outputs(&mut self) {
        for output in std::mem::take(&mut self.generated).into_iter().rev() {
            let result = (|| {
                let staged = self.checked_content(&self.path.join("content"))?;
                output.copy.check(&output.held)?;
                staged.retire_copy(&output.copy)
            })();
            if let Err(error) = result {
                warn!(path = %self.path.display(), %error, "Preserving unverified Instant recovery output");
            }
        }
    }

    pub(super) fn verify_tracks(&self, content: &Path) -> std::io::Result<()> {
        let staged = self.checked_content(content)?;
        for track in &staged.children {
            track.verify_inputs()?;
        }
        Ok(())
    }

    fn verify_inputs(&self) -> std::io::Result<()> {
        self.pin.require_directory(&self.path)?;
        let mut entries = 0;
        for entry in std::fs::read_dir(&self.path)? {
            if !is_apple_double(&entry?.file_name()) {
                entries += 1;
            }
        }
        if entries != self.files.len() + self.children.len() {
            return Err(std::io::Error::other("Unexpected recovery inputs"));
        }
        for copy in &self.files {
            copy.check(&self.open_child(&copy.name, false)?)?;
        }
        for directory in &self.children {
            directory.verify_inputs()?;
        }
        Ok(())
    }

    fn prepare_tracks(&mut self, display: &Path, audio: &Path) -> Result<(), RecoveryError> {
        self.pin.require_directory(&self.path)?;
        let video = self.track(display)?;
        video.prepare_pending()?;
        for (_, path) in RecoveryManager::respawn_directories(display) {
            if path.join("init.mp4").try_exists()? {
                video.track(&path)?.prepare_pending()?;
            }
        }
        if audio.try_exists()? {
            self.track(audio)?.prepare_pending()?;
        }
        Ok(())
    }

    fn track(&mut self, path: &Path) -> std::io::Result<&mut Self> {
        self.children
            .iter_mut()
            .find(|child| child.path == path)
            .ok_or_else(|| std::io::Error::other("Unrecognized recovery track"))
    }

    fn copied_or_absent(&self, path: &Path) -> std::io::Result<bool> {
        let name = path
            .file_name()
            .ok_or_else(|| std::io::Error::other("Missing recovery leaf"))?;
        let tracked = self.files.iter().find(|file| file.name == name);
        match (tracked, self.open_child(name, false)) {
            (Some(copy), Ok(file)) => {
                copy.check(&file)?;
                Ok(true)
            }
            (None, Err(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            (_, Err(error)) => Err(error),
            (None, Ok(_)) => Err(std::io::Error::other("Unexpected recovery fragment")),
        }
    }

    fn promote_pending(
        &self,
        copy: &ScratchCopy,
        final_name: &std::ffi::OsStr,
    ) -> std::io::Result<()> {
        let claim = std::ffi::OsString::from(format!(".promoting-{}", uuid::Uuid::new_v4()));
        self.move_leaf(&copy.name, &claim)?;
        let promotion = (|| {
            self.pin.require_directory(&self.path)?;
            copy.check(&self.open_child(&claim, false)?)?;
            match self.open_child(&copy.name, false) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
                Ok(_) => return Err(std::io::Error::other("Recovery fragment name reused")),
            }
            self.move_leaf(&claim, final_name)
        })();
        if let Err(error) = &promotion
            && let Err(restore) = self.move_leaf(&claim, &copy.name)
        {
            let retained = self.path.join(&claim);
            let requested = self.path.join(&copy.name);
            return Err(std::io::Error::new(
                restore.kind(),
                format!(
                    "Recovery promotion failed ({error}). Could not restore {} to {}: {restore}",
                    retained.display(),
                    requested.display()
                ),
            ));
        }
        promotion
    }

    fn prepare_pending(&mut self) -> Result<(), RecoveryError> {
        self.pin.require_directory(&self.path)?;
        let pending: Vec<_> = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(position, copy)| {
                (copy.size >= MIN_VALID_TMP_SIZE && is_pending(Path::new(&copy.name)))
                    .then_some(position)
            })
            .collect();
        for position in pending {
            let copy = &self.files[position];
            let Some(name) = copy.name.to_str() else {
                continue;
            };
            let source = self.path.join(name);
            let pinned = self.open_child(&copy.name, false)?;
            copy.check(&pinned)?;
            let final_name = std::ffi::OsString::from(name.trim_end_matches(".tmp"));
            let destination = self.path.join(&final_name);
            if self.copied_or_absent(&self.path.join(format!("{name}.corrupt")))?
                || self.copied_or_absent(&destination)?
            {
                continue;
            }
            #[cfg(unix)]
            let mut reader = &pinned;
            #[cfg(windows)]
            let mut reader = {
                let file = open_recovery_publication_file(&source)?;
                copy.check(&file)?;
                file
            };
            let complete = scratch_tail_is_complete(&mut reader, copy.size)?;
            self.pin.require_directory(&self.path)?;
            copy.check(&pinned)?;
            copy.check(&self.open_child(&copy.name, false)?)?;
            if !complete {
                warn!(path = %source.display(), "Ignoring truncated recovery fragment");
                continue;
            }
            #[cfg(windows)]
            drop(pinned);
            if let Err(error) = self.promote_pending(copy, &final_name) {
                #[cfg(unix)]
                if error.kind() == std::io::ErrorKind::Unsupported
                    || matches!(
                        error.raw_os_error(),
                        Some(libc::ENOSYS | libc::EINVAL | libc::ENOTSUP)
                    )
                {
                    let fallback = self.copy_pending(copy, &pinned, final_name)?;
                    self.files.push(fallback);
                    continue;
                }
                return Err(error.into());
            }
            if let Err(error) = self
                .open_child(&final_name, false)
                .and_then(|moved| copy.check(&moved))
            {
                warn!(path = %destination.display(), %error, "Retaining unverified recovery fragment");
                return Err(error.into());
            }
            self.files[position].name = final_name;
        }
        Ok(())
    }

    #[cfg(windows)]
    fn move_leaf(&self, from: &std::ffi::OsStr, to: &std::ffi::OsStr) -> std::io::Result<()> {
        self.pin.require_directory(&self.path)?;
        prefix::publish(&self.path.join(from), &self.path.join(to))
    }

    #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
    fn move_leaf(&self, _from: &std::ffi::OsStr, _to: &std::ffi::OsStr) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Unsupported exclusive move",
        ))
    }

    #[cfg(target_os = "macos")]
    fn clone_file(
        &self,
        input: &std::fs::File,
        name: &std::ffi::OsStr,
    ) -> std::io::Result<Option<std::fs::File>> {
        use std::os::fd::AsRawFd;
        let temporary = format!(".cloning-{}", uuid::Uuid::new_v4());
        let leaf = std::ffi::CString::new(temporary.as_bytes())?;
        if unsafe {
            libc::fclonefileat(input.as_raw_fd(), self.pin.0.as_raw_fd(), leaf.as_ptr(), 0)
        } != 0
        {
            return Ok(None);
        }
        let file = self.open_child(temporary.as_ref(), false)?;
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::other("Invalid cloned recovery input"));
        }
        self.move_leaf(temporary.as_ref(), name)?;
        Ok(Some(file))
    }

    fn stage_file(
        &mut self,
        child: &Path,
        name: std::ffi::OsString,
        length: u64,
        durability: RecoveryCopyDurability,
    ) -> Result<(), RecoveryError> {
        let handle = self.copy_file(child, &name, durability)?;
        let written = handle.metadata()?;
        if !written.is_file() || written.len() != length {
            return Err(RecoveryError::Validation("Recovery copy changed".into()));
        }
        self.files.push(ScratchCopy {
            name,
            identity: SalvageDirectory::identity(&handle)?,
            size: written.len(),
            modified: written.modified()?,
        });
        Ok(())
    }

    #[cfg(windows)]
    fn create_leaf(&self, name: &std::ffi::OsStr) -> std::io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        self.pin.require_directory(&self.path)?;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .open(self.path.join(name))
    }

    #[cfg(unix)]
    fn create_leaf(&self, name: &std::ffi::OsStr) -> std::io::Result<std::fs::File> {
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        };
        let leaf = std::ffi::CString::new(name.as_bytes()).map_err(std::io::Error::other)?;
        let flags =
            libc::O_RDWR | libc::O_CLOEXEC | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        let fd = unsafe {
            libc::openat(
                self.pin.0.as_raw_fd(),
                leaf.as_ptr(),
                flags,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    #[cfg(unix)]
    fn copy_pending(
        &self,
        copy: &ScratchCopy,
        mut reader: &std::fs::File,
        final_name: std::ffi::OsString,
    ) -> Result<ScratchCopy, RecoveryError> {
        self.pin.require_directory(&self.path)?;
        copy.check(reader)?;
        copy.check(&self.open_child(&copy.name, false)?)?;
        let mut output = self.create_leaf(&final_name)?;
        if std::io::copy(&mut reader, &mut output)? != copy.size {
            return Err(RecoveryError::Validation(
                "Incomplete Instant recovery copy".into(),
            ));
        }
        output.sync_all()?;
        self.pin.require_directory(&self.path)?;
        copy.check(reader)?;
        copy.check(&self.open_child(&copy.name, false)?)?;
        SalvageDirectory::require_same_file(&self.open_child(&final_name, false)?, &output)?;
        let metadata = output.metadata()?;
        Ok(ScratchCopy {
            name: final_name,
            identity: SalvageDirectory::identity(&output)?,
            size: copy.size,
            modified: metadata.modified()?,
        })
    }

    fn copy_file(
        &self,
        source: &Path,
        name: &std::ffi::OsStr,
        durability: RecoveryCopyDurability,
    ) -> Result<std::fs::File, RecoveryError> {
        let mut input = open_recovery_publication_file(source)?;
        #[cfg(target_os = "macos")]
        let cloned = self.clone_file(&input, name)?;
        #[cfg(target_os = "macos")]
        let (mut created, needs_copy) = match cloned {
            Some(file) => (file, false),
            None => (self.create_leaf(name)?, true),
        };
        #[cfg(not(target_os = "macos"))]
        let mut created = self.create_leaf(name)?;
        #[cfg(not(target_os = "macos"))]
        let needs_copy = true;
        if needs_copy {
            std::io::copy(&mut input, &mut created)?;
        }
        if durability == RecoveryCopyDurability::Durable {
            created.sync_all()?;
        }
        let retained = self.open_child(name, false)?;
        SalvageDirectory::require_same_file(&retained, &created)?;
        drop(created);
        Ok(retained)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn move_leaf(&self, from: &std::ffi::OsStr, to: &std::ffi::OsStr) -> std::io::Result<()> {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let fd = self.pin.0.as_raw_fd();
        let from = std::ffi::CString::new(from.as_bytes())?;
        let to = std::ffi::CString::new(to.as_bytes())?;
        #[cfg(target_os = "macos")]
        let rc =
            unsafe { libc::renameatx_np(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_EXCL) };
        #[cfg(target_os = "linux")]
        let rc =
            unsafe { libc::renameat2(fd, from.as_ptr(), fd, to.as_ptr(), libc::RENAME_NOREPLACE) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn retire_leaf(&self, entry: &ScratchCopy) -> std::io::Result<()> {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let claimed = std::ffi::OsString::from(format!(".retiring-{}", uuid::Uuid::new_v4()));
        self.move_leaf(&entry.name, &claimed)?;
        let removed = (|| {
            let file = self.open_child(&claimed, false)?;
            entry.check(&file)?;
            let name = std::ffi::CString::new(claimed.as_bytes())?;
            if unsafe { libc::unlinkat(self.pin.0.as_raw_fd(), name.as_ptr(), 0) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        })();
        if removed.is_err()
            && let Err(restore) = self.move_leaf(&claimed, &entry.name)
        {
            let retained = self.path.join(&claimed);
            let requested = self.path.join(&entry.name);
            return Err(std::io::Error::new(
                restore.kind(),
                format!(
                    "Could not restore recovery file from {} to {}: {restore}",
                    retained.display(),
                    requested.display()
                ),
            ));
        }
        removed
    }

    fn copy(
        source: &Path,
        destination: &Path,
        durability: RecoveryCopyDurability,
    ) -> Result<Self, RecoveryError> {
        let metadata = source.symlink_metadata()?;
        reject_recovery_link(&metadata)?;
        if !metadata.is_dir() {
            return Err(RecoveryError::Validation(
                "Invalid recovery input directory".into(),
            ));
        }
        let mut directory = Self::create(destination)?;
        let copied = (|| {
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                let name = entry.file_name();
                if is_apple_double(&name) {
                    continue;
                }
                let child = entry.path();
                let output = destination.join(&name);
                let meta = child.symlink_metadata()?;
                reject_recovery_link(&meta)?;
                directory.pin.require_directory(destination)?;
                if meta.is_dir() {
                    directory
                        .children
                        .push(Self::copy(&child, &output, durability)?);
                } else if meta.is_file() {
                    directory.stage_file(&child, name, meta.len(), durability)?;
                } else {
                    return Err(RecoveryError::Validation(
                        "Unsupported recovery input".into(),
                    ));
                }
            }
            Ok::<_, RecoveryError>(())
        })();
        if let Err(error) = copied {
            if let Err(cleanup) = directory.clean_files() {
                warn!(%cleanup, "Preserving unverified recovery copies");
            }
            return Err(error);
        }
        Ok(directory)
    }

    #[cfg(unix)]
    fn open_child(&self, name: &std::ffi::OsStr, _delete: bool) -> std::io::Result<std::fs::File> {
        use std::os::{
            fd::{AsRawFd, FromRawFd},
            unix::ffi::OsStrExt,
        };
        let name = std::ffi::CString::new(name.as_bytes())?;
        let flags =
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NOCTTY;
        let fd = unsafe { libc::openat(self.pin.0.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }

    #[cfg(windows)]
    fn open_child(&self, name: &std::ffi::OsStr, delete: bool) -> std::io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        self.pin.require_directory(&self.path)?;
        let handle = std::fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES.0 | if delete { DELETE.0 } else { 0 })
            .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(self.path.join(name))?;
        reject_recovery_link(&handle.metadata()?)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(handle)
    }

    fn retire_copy(&self, entry: &ScratchCopy) -> std::io::Result<()> {
        let file = match self.open_child(&entry.name, true) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            other => other?,
        };
        entry.check(&file)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.retire_leaf(entry)?;
        #[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Recovery cleanup requires exclusive moves",
        ));
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows::Win32::{
                Foundation::HANDLE,
                Storage::FileSystem::{
                    FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
                },
            };
            let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
            unsafe {
                SetFileInformationByHandle(
                    HANDLE(file.as_raw_handle()),
                    FileDispositionInfo,
                    std::ptr::from_ref(&disposition).cast(),
                    std::mem::size_of_val(&disposition) as u32,
                )
            }
            .map_err(std::io::Error::other)?;
        }
        #[cfg(any(target_os = "macos", target_os = "linux", windows))]
        Ok(())
    }

    pub(super) fn clean_files(self) -> std::io::Result<()> {
        self.pin.require_directory(&self.path)?;
        let mut failure = None;
        for entry in &self.files {
            if let Err(error) = self.retire_copy(entry) {
                warn!(path = %self.path.join(&entry.name).display(), %error, "Preserving unverified recovery file");
                failure.get_or_insert(error);
            }
        }
        for directory in self.children {
            let path = directory.path.clone();
            if let Err(error) = directory.clean_files() {
                warn!(path = %path.display(), %error, "Preserving unverified recovery directory");
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        self.pin.require_directory(&self.path)?;
        drop(self.pin);
        std::fs::remove_dir(self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tail_is_complete;
    use super::*;
    use std::{fs, io};

    #[cfg(unix)]
    #[test]
    fn scratch_copy_fallback_uses_the_held_input_and_never_overwrites() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input");
        let staged = root.path().join("staged");
        fs::create_dir(&input).unwrap();
        let name = "segment_001.m4s.tmp";
        let final_name = "segment_001.m4s";
        fs::write(input.join(name), [4; 128]).unwrap();
        let mut ledger =
            ScratchDirectory::copy(&input, &staged, RecoveryCopyDurability::Deferred).unwrap();
        let file = ledger.open_child(name.as_ref(), false).unwrap();
        let original = &ledger.files[0];
        let fallback = ledger
            .copy_pending(original, &file, final_name.into())
            .unwrap();
        assert!(
            matches!(ledger.copy_pending(original,&file,final_name.into()),Err(RecoveryError::Io(e)) if e.kind()==io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(staged.join(name)).unwrap(), [4; 128]);
        assert_eq!(fs::read(staged.join(final_name)).unwrap(), [4; 128]);
        ledger.files.push(fallback);
        ledger.clean_files().unwrap();
        assert_eq!(fs::read(input.join(name)).unwrap(), [4; 128]);
    }

    #[test]
    fn intermediate_cleanup_requires_the_movie_that_was_written() {
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("content");
        let workspace = root.path().join("workspace");
        fs::create_dir(&input).unwrap();
        let mut ledger = ScratchDirectory::create(&workspace).unwrap();
        ledger
            .stage_content(&input, RecoveryCopyDurability::Deferred)
            .unwrap();
        let movie = workspace.join("content/output.video.mp4");
        fs::write(&movie, b"generated").unwrap();
        assert!(ledger.remove_intermediate(&movie).is_err());
        ledger.remember_output(&movie);
        let original = root.path().join("original.mp4");
        fs::rename(&movie, &original).unwrap();
        fs::write(&movie, b"unrelated").unwrap();
        assert!(ledger.remove_intermediate(&movie).is_err());
        ledger.retire_outputs();
        assert!(ledger.clean_files().is_err());
        assert_eq!(fs::read(&movie).unwrap(), b"unrelated");
        assert_eq!(fs::read(&original).unwrap(), b"generated");
    }

    #[test]
    fn scratch_stages_tracks_and_backup_without_changing_the_project() {
        for durability in [
            RecoveryCopyDurability::Deferred,
            RecoveryCopyDurability::Durable,
        ] {
            let root = tempfile::tempdir().unwrap();
            let input = root.path().join("content");
            let workspace = root.path().join("workspace");
            let staged = workspace.join("content");
            let tracks = ["display", "display/respawn-2", "audio"];
            let mut bytes = Vec::new();
            for kind in [b"moof", b"mdat"] {
                bytes.extend_from_slice(&64u32.to_be_bytes());
                bytes.extend_from_slice(kind);
                bytes.extend_from_slice(&[3; 56]);
            }
            for track in tracks {
                fs::create_dir_all(input.join(track)).unwrap();
                fs::write(input.join(track).join("init.mp4"), b"init").unwrap();
                fs::write(input.join(track).join("segment_001.m4s.tmp"), &bytes).unwrap();
                fs::write(input.join(track).join("segment_002.m4s.tmp"), &bytes[..127]).unwrap();
                fs::write(input.join(track).join("segment_003.m4s.tmp"), &bytes).unwrap();
                fs::write(
                    input.join(track).join("segment_003.m4s.tmp.corrupt"),
                    b"interrupted",
                )
                .unwrap();
            }
            let original = input.join("output.mp4");
            fs::write(&original, b"original").unwrap();
            let mut ledger = ScratchDirectory::create(&workspace).unwrap();
            ledger.stage_content(&input, durability).unwrap();
            ledger
                .prepare_content(&staged, &staged.join("display"), &staged.join("audio"))
                .unwrap();
            ledger.verify_tracks(&staged).unwrap();
            let extra = staged.join("display/segment_099.m4s");
            fs::write(&extra, &bytes).unwrap();
            assert!(ledger.verify_tracks(&staged).is_err());
            fs::remove_file(extra).unwrap();
            ledger.backup_output(&original).unwrap();
            assert_eq!(
                fs::read(workspace.join("original-output.mp4")).unwrap(),
                b"original"
            );
            for track in tracks {
                let complete = staged.join(track).join("segment_001.m4s");
                assert!(RecoveryManager::is_m4s_complete(&complete));
                assert_eq!(fs::read(complete).unwrap(), bytes);
                for index in ["002", "003"] {
                    assert!(
                        !staged
                            .join(track)
                            .join(format!("segment_{index}.m4s"))
                            .try_exists()
                            .unwrap()
                    );
                }
                assert!(input.join(track).join("segment_001.m4s.tmp").is_file());
                assert!(
                    !input
                        .join(track)
                        .join("segment_001.m4s")
                        .try_exists()
                        .unwrap()
                );
            }
            ledger.clean_files().unwrap();
            assert!(!workspace.try_exists().unwrap());
            assert_eq!(fs::read(&original).unwrap(), b"original");
        }
    }

    #[cfg(unix)]
    #[test]
    fn scratch_unreadable_input_is_not_quarantined_or_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let input = root.path().join("input");
        fs::create_dir(&input).unwrap();
        let file = input.join("segment_001.m4s.tmp");
        fs::write(&file, [7; 128]).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = fs::File::open(&file).is_err();
        let staged = root.path().join("staged");
        let result = ScratchDirectory::copy(&input, &staged, RecoveryCopyDurability::Deferred);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        if denied {
            assert!(
                matches!(result,Err(RecoveryError::Io(error)) if error.kind()==io::ErrorKind::PermissionDenied)
            );
            assert!(!staged.try_exists().unwrap());
        }
        assert_eq!(fs::read(file).unwrap(), [7; 128]);
        assert_eq!(fs::read_dir(input).unwrap().count(), 1);
    }

    #[test]
    fn scratch_removes_only_unchanged_copies_and_preserves_surprises() {
        for mutation in ["stable", "extra", "file", "edit"] {
            let root = tempfile::tempdir().unwrap();
            let input = root.path().join("input");
            fs::create_dir_all(input.join("display")).unwrap();
            fs::write(input.join("display/1.m4s"), b"first").unwrap();
            let staged = root.path().join("staged");
            let ledger =
                ScratchDirectory::copy(&input, &staged, RecoveryCopyDurability::Deferred).unwrap();
            let copy = staged.join("display/1.m4s");
            let sentinel = staged.join("display/other.m4s");
            match mutation {
                "stable" => {}
                "extra" => fs::write(&sentinel, b"spare").unwrap(),
                "edit" => fs::write(&copy, b"longer").unwrap(),
                "file" => {
                    fs::rename(&copy, root.path().join("original")).unwrap();
                    fs::write(&copy, b"other").unwrap();
                }
                _ => unreachable!(),
            }
            let result = ledger.clean_files();
            match mutation {
                "stable" => {
                    result.unwrap();
                    assert!(!staged.exists());
                }
                "extra" => {
                    assert!(result.is_err());
                    assert_eq!(fs::read(&sentinel).unwrap(), b"spare");
                    assert!(!copy.exists());
                }
                "edit" => {
                    assert!(result.is_err());
                    assert_eq!(fs::read(&copy).unwrap(), b"longer");
                }
                "file" => {
                    assert!(result.is_err());
                    assert_eq!(fs::read(&copy).unwrap(), b"other");
                }
                _ => unreachable!(),
            }
            assert_eq!(fs::read(input.join("display/1.m4s")).unwrap(), b"first");
        }
    }

    #[cfg(unix)]
    #[test]
    fn scratch_preserves_directory_and_symlink_replacements() {
        for mutation in ["root", "nested", "symlink"] {
            let root = tempfile::tempdir().unwrap();
            let input = root.path().join("input");
            fs::create_dir_all(input.join("display")).unwrap();
            fs::write(input.join("display/1.m4s"), b"old").unwrap();
            let staged = root.path().join("staged");
            let ledger =
                ScratchDirectory::copy(&input, &staged, RecoveryCopyDurability::Deferred).unwrap();
            let next = if mutation == "root" {
                staged.clone()
            } else {
                staged.join("display")
            };
            let old = root.path().join("retained");
            fs::rename(&next, &old).unwrap();
            if mutation == "symlink" {
                std::os::unix::fs::symlink(input.join("display"), &next).unwrap();
            } else {
                fs::create_dir_all(staged.join("display")).unwrap();
                fs::write(staged.join("display/1.m4s"), b"new").unwrap();
            }
            assert!(ledger.clean_files().is_err());
            let retained = if mutation == "root" {
                old.join("display")
            } else {
                old
            };
            assert_eq!(fs::read(retained.join("1.m4s")).unwrap(), b"old");
            let expected = if mutation == "symlink" {
                b"old"
            } else {
                b"new"
            };
            assert_eq!(fs::read(staged.join("display/1.m4s")).unwrap(), expected);
        }
    }

    #[test]
    fn scratch_tail_reader_preserves_box_rules_and_cursor() {
        use std::io::{Seek, SeekFrom};

        fn fragment_box(kind: &[u8; 4], extended: bool) -> Vec<u8> {
            let mut bytes = Vec::new();
            let length = if extended { 1u32 } else { 64u32 };
            bytes.extend_from_slice(&length.to_be_bytes());
            bytes.extend_from_slice(kind);
            if extended {
                bytes.extend_from_slice(&64u64.to_be_bytes());
            }
            bytes.resize(64, 9);
            bytes
        }

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("tail.m4s");
        let mut controls = Vec::new();
        for moof in [false, true] {
            for mdat in [false, true] {
                let mut valid = fragment_box(b"moof", moof);
                valid.extend_from_slice(&fragment_box(b"mdat", mdat));
                controls.push((valid.clone(), true));
                let mut prefixed = fragment_box(b"styp", false);
                prefixed.extend_from_slice(&valid);
                controls.push((prefixed, true));
                for end in [0, 1, 7, 8, 15, 16, 63, 64, 65, 71, 72, 79, 80, 127] {
                    controls.push((valid[..end].to_vec(), false));
                }
                let mut extra = valid.clone();
                extra.extend_from_slice(&fragment_box(b"free", false));
                controls.push((extra, false));
                let mut misplaced = valid.clone();
                misplaced[4..8].copy_from_slice(b"free");
                controls.push((misplaced, false));
                let mut wrong_end = valid.clone();
                wrong_end[68..72].copy_from_slice(b"moof");
                controls.push((wrong_end, false));
                for size in [0u32, 2, 7, 65, u32::MAX] {
                    let mut invalid = valid.clone();
                    invalid[64..68].copy_from_slice(&size.to_be_bytes());
                    controls.push((invalid, false));
                }
                if mdat {
                    for size in [0u64, 8, 15, 65, u64::MAX] {
                        let mut invalid = valid.clone();
                        invalid[72..80].copy_from_slice(&size.to_be_bytes());
                        controls.push((invalid, false));
                    }
                }
            }
        }

        assert_eq!(controls.len(), 106);
        for (index, (bytes, expected)) in controls.into_iter().enumerate() {
            fs::write(&path, &bytes).unwrap();
            let mut file = fs::File::open(&path).unwrap();
            file.seek(SeekFrom::Start(21)).unwrap();
            let length = file.metadata().unwrap().len();
            assert_eq!(tail_is_complete(&path).unwrap(), expected, "path {index}");
            assert_eq!(
                scratch_tail_is_complete(&mut file, length).unwrap(),
                expected,
                "held {index}"
            );
            assert_eq!(file.stream_position().unwrap(), 21, "cursor {index}");
        }
    }

    #[test]
    fn scratch_tail_reader_restores_cursor_after_failed_read() {
        let mut file = io::Cursor::new(b"short".as_slice());
        file.set_position(3);
        let error = scratch_tail_is_complete(&mut file, 8).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(file.position(), 3);
    }
}
