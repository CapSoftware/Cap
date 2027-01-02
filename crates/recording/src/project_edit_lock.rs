use std::{fs::File, io, path::Path};

#[derive(Debug)]
#[must_use]
pub struct ProjectEditLock {
    #[cfg(unix)]
    directory: File,
    #[cfg(windows)]
    _mutex: std::os::windows::io::OwnedHandle,
}

impl ProjectEditLock {
    #[cfg(unix)]
    pub fn try_acquire(project: &Path) -> io::Result<Self> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

        let directory = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY)
            .open(project)?;
        if unsafe { libc::flock(directory.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { directory })
    }

    #[cfg(windows)]
    pub fn try_acquire(project: &Path) -> io::Result<Self> {
        use std::os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        };
        use windows::{
            Win32::{
                Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
                Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FileIdInfo,
                    GetFileInformationByHandleEx,
                },
                System::Threading::CreateMutexW,
            },
            core::PCWSTR,
        };

        let directory = File::options()
            .access_mode(FILE_READ_ATTRIBUTES.0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
            .open(project)?;
        let mut id = FILE_ID_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                HANDLE(directory.as_raw_handle()),
                FileIdInfo,
                std::ptr::from_mut(&mut id).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            )
        }
        .map_err(io::Error::other)?;

        // Only the named object's lifetime matters. No thread owns the mutex, and no
        // open file in the bundle can prevent Windows from moving or deleting it.
        let name = format!(
            r"Global\CapProjectEdit-{:016x}-{}",
            id.VolumeSerialNumber,
            hex::encode(id.FileId.Identifier)
        )
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
        let raw = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .map_err(io::Error::other)?;
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let mutex = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        if existing {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(Self { _mutex: mutex })
    }
}

/// A child that another thread is starting has a copy of the open folder until
/// it runs. Closing ours would leave the lock with that copy for a moment.
#[cfg(unix)]
impl Drop for ProjectEditLock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe { libc::flock(self.directory.as_raw_fd(), libc::LOCK_UN) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn is_free_at_once_even_while_a_child_holds_a_copy() {
        let project = tempfile::tempdir().unwrap();
        let guard = ProjectEditLock::try_acquire(project.path()).unwrap();
        let _copy = guard.directory.try_clone().unwrap();
        drop(guard);
        let _next = ProjectEditLock::try_acquire(project.path()).unwrap();
    }

    #[test]
    fn lock_follows_renames_and_never_touches_project_files() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("first.cap");
        let moved = root.path().join("moved.cap");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join(".project-edit.lock"), "existing").unwrap();
        let guard = ProjectEditLock::try_acquire(&project).unwrap();
        std::fs::rename(&project, &moved).unwrap();
        assert_eq!(
            ProjectEditLock::try_acquire(&moved).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        std::fs::create_dir(&project).unwrap();
        let _other = ProjectEditLock::try_acquire(&project).unwrap();
        assert_eq!(std::fs::read_dir(&project).unwrap().count(), 0);
        assert_eq!(
            std::fs::read_to_string(moved.join(".project-edit.lock")).unwrap(),
            "existing"
        );
        std::fs::remove_dir_all(&moved).unwrap();
        drop(guard);
    }

    #[test]
    fn excludes_a_second_process() {
        const KEY: &str = "CAP_TEST_PROJECT_EDIT_LOCK";
        if let Some(project) = std::env::var_os(KEY) {
            assert_eq!(
                ProjectEditLock::try_acquire(Path::new(&project))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            println!("project edit blocked");
            return;
        }
        let project = tempfile::tempdir().unwrap();
        let _guard = ProjectEditLock::try_acquire(project.path()).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "project_edit_lock::tests::excludes_a_second_process",
                "--nocapture",
            ])
            .env(KEY, project.path())
            .output()
            .unwrap();
        assert!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).contains("project edit blocked"),
            "{output:?}"
        );
    }
}
