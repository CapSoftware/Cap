mod parent;
mod private;
mod streams;

use std::{
    fs::File,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};

use ::windows::{
    Wdk::Storage::FileSystem::NtSetSecurityObject,
    Win32::{
        Foundation::{HANDLE, HLOCAL, LocalFree},
        Security::{
            ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GROUP_SECURITY_INFORMATION,
            GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
            PSECURITY_DESCRIPTOR, PSID, SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED,
            SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
            SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
            TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateDirectoryW, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_ENCRYPTED,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO,
            FileDispositionInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx,
            READ_CONTROL, ReOpenFile, SetFileInformationByHandle, WRITE_DAC,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::HSTRING,
};
use parent::{Parent, recovery_path};
use uuid::Uuid;

const PIN_SHARE: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
const OPEN_DIRECTORY: u32 = FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0;

fn changed() -> io::Error {
    io::Error::other("Export staging directory or file changed during rendering")
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn with_current_user(operation: impl FnOnce(PSID) -> io::Result<()>) -> io::Result<()> {
    #[repr(C)]
    struct User {
        token: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut user = User {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = HANDLE::default();
    let mut needed = 0;
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        GetTokenInformation(
            token,
            TokenUser,
            Some(ptr::from_mut(&mut user).cast()),
            size_of::<User>() as u32,
            &mut needed,
        )?;
    }
    operation(user.token.User.Sid)
}

fn private_directory(path: &Path) -> io::Result<()> {
    let mut acl_storage = [0u32; 32];
    let acl = acl_storage.as_mut_ptr().cast::<ACL>();
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let security = PSECURITY_DESCRIPTOR(ptr::from_mut(&mut descriptor).cast());
    // Install the protected DACL during creation, before a shared output folder
    // could grant other users access to the render.
    with_current_user(|sid| unsafe {
        InitializeAcl(acl, size_of_val(&acl_storage) as u32, ACL_REVISION)?;
        AddAccessAllowedAceEx(
            acl,
            ACL_REVISION,
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            FILE_ALL_ACCESS.0,
            sid,
        )?;
        InitializeSecurityDescriptor(security, 1)?;
        SetSecurityDescriptorOwner(security, Some(sid), false)?;
        SetSecurityDescriptorDacl(security, true, Some(acl), false)?;
        SetSecurityDescriptorControl(security, SE_DACL_PROTECTED, SE_DACL_PROTECTED)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0,
            ..Default::default()
        };
        CreateDirectoryW(&HSTRING::from(path), Some(&attributes))?;
        Ok(())
    })
}

fn id(file: &File) -> io::Result<FILE_ID_INFO> {
    let mut id = FILE_ID_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileIdInfo,
            ptr::from_mut(&mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )?;
    }
    Ok(id)
}

fn check_type(file: &File, directory: bool) -> io::Result<()> {
    let metadata = file.metadata()?;
    let expected_type = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    if !expected_type || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(changed());
    }
    Ok(())
}

fn observe(path: &Path, directory: bool) -> io::Result<File> {
    let file = File::options()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(PIN_SHARE | FILE_SHARE_DELETE.0)
        .custom_flags(if directory {
            OPEN_DIRECTORY
        } else {
            FILE_FLAG_OPEN_REPARSE_POINT.0
        })
        .open(path)?;
    check_type(&file, directory)?;
    Ok(file)
}

fn take_for_delete(path: &Path, expected: &File, copy_acl: bool) -> io::Result<File> {
    let mut access = DELETE | FILE_READ_ATTRIBUTES;
    if copy_acl {
        access |= READ_CONTROL | WRITE_DAC;
    }
    let file = File::options()
        .access_mode(access.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    check_type(&file, false)?;
    if id(&file)? != id(expected)? {
        return Err(changed());
    }
    Ok(file)
}

fn delete(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(
            handle(file),
            FileDispositionInfo,
            ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )?;
    }
    Ok(())
}

#[derive(Default)]
struct Access {
    descriptor: PSECURITY_DESCRIPTOR,
    owner: PSID,
    group: PSID,
    dacl: *mut ACL,
    protected: bool,
    inherited: bool,
}

impl Drop for Access {
    fn drop(&mut self) {
        if !self.descriptor.0.is_null() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
        }
    }
}

impl Access {
    fn read(file: &File) -> io::Result<Self> {
        let mut access = Self::default();
        let mut control = 0;
        let mut revision = 0;
        unsafe {
            GetSecurityInfo(
                handle(file),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut access.owner),
                Some(&mut access.group),
                Some(&mut access.dacl),
                None,
                Some(&mut access.descriptor),
            )
            .ok()?;
            if access.owner.0.is_null() || access.group.0.is_null() || access.dacl.is_null() {
                return Err(io::Error::other(
                    "Cannot safely copy missing file permissions",
                ));
            }
            GetSecurityDescriptorControl(access.descriptor, &mut control, &mut revision)?;
        }
        access.inherited = control & SE_DACL_AUTO_INHERITED.0 != 0;
        access.protected = control & SE_DACL_PROTECTED.0 != 0;
        Ok(access)
    }

    fn same_owner(&self, other: &Self) -> bool {
        unsafe {
            EqualSid(self.owner, other.owner).is_ok() && EqualSid(self.group, other.group).is_ok()
        }
    }

    fn acl(&self) -> &[u8] {
        // GetSecurityInfo owns this entire ACL inside the descriptor until LocalFree.
        unsafe { std::slice::from_raw_parts(self.dacl.cast(), (*self.dacl).AclSize as usize) }
    }

    fn matches(&self, other: &Self) -> bool {
        self.same_owner(other)
            && self.protected == other.protected
            && self.inherited == other.inherited
            && self.acl() == other.acl()
    }

    fn verify_pair(original: &File, replacement: &File) -> io::Result<()> {
        if !Self::read(original)?.matches(&Self::read(replacement)?) {
            return Err(io::Error::other("Export destination permissions changed"));
        }
        Ok(())
    }

    fn apply(&self, file: &File) -> io::Result<()> {
        let current = Self::read(file)?;
        if self.matches(&current) {
            return Ok(());
        }
        if !self.same_owner(&current) {
            return Err(io::Error::other(
                "Cannot preserve the existing file owner and group",
            ));
        }
        // SetSecurityInfo can recompute the inherited entries from the private
        // staging folder. Apply the original DACL directly and verify it by handle.
        unsafe {
            if self.inherited {
                SetSecurityDescriptorControl(
                    self.descriptor,
                    SE_DACL_AUTO_INHERIT_REQ,
                    SE_DACL_AUTO_INHERIT_REQ,
                )?;
            }
            NtSetSecurityObject(handle(file), DACL_SECURITY_INFORMATION.0, self.descriptor).ok()?;
        }
        let applied = Self::read(file)?;
        if !self.matches(&applied) {
            return Err(io::Error::other(format!(
                "Cannot preserve the existing file's access permissions (owner and group match: {}, protection matches: {}, inheritance matches: {}, ACL matches: {})",
                self.same_owner(&applied),
                self.protected == applied.protected,
                self.inherited == applied.inherited,
                self.acl() == applied.acl()
            )));
        }
        Ok(())
    }
}

struct Original {
    witness: File,
    size: u64,
    modified: u64,
}

impl Original {
    fn observe(file: &File, metadata: &std::fs::Metadata) -> io::Result<Self> {
        // A duplicate would keep the writer open and conflict with the exclusive handoff.
        let witness = unsafe {
            let reopened = ReOpenFile(
                handle(file),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_OPEN_REPARSE_POINT,
            )?;
            File::from_raw_handle(reopened.0)
        };
        Ok(Self {
            witness,
            size: metadata.len(),
            modified: metadata.last_write_time(),
        })
    }

    fn pin(&self, parent: &Parent, path: &Path, replacement: &File) -> io::Result<File> {
        let original = parent.original(path)?;
        let metadata = original.metadata()?;
        if id(&original)? != id(&self.witness)?
            || metadata.len() != self.size
            || metadata.last_write_time() != self.modified
            || metadata.permissions().readonly()
        {
            return Err(io::Error::other(
                "Export destination changed during rendering",
            ));
        }
        if metadata.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 != 0 {
            return Err(io::Error::other(
                "Cannot safely replace an encrypted export",
            ));
        }
        streams::check(&original, replacement)?;
        Access::read(&original)?.apply(replacement)?;
        Ok(original)
    }

    fn replace(
        &self,
        parent: &Parent,
        destination: &Path,
        replacement: &File,
        publish: impl FnOnce(&File) -> io::Result<()>,
    ) -> io::Result<()> {
        let original = self.pin(parent, destination, replacement)?;
        // A crash between renames must leave a discoverable original outside staging.
        let name = destination
            .file_name()
            .ok_or_else(changed)?
            .to_string_lossy();
        let prefix: String = name.chars().take(96).collect();
        let backup =
            destination.with_file_name(format!(".cap-original-{}-{prefix}.bak", Uuid::new_v4()));
        Access::verify_pair(&original, replacement)?;
        parent.rename_exclusive(&original, &backup)?;
        if let Err(error) = publish(&original) {
            if let Err(restore) = parent.rename_exclusive(&original, destination) {
                return Err(io::Error::other(format!(
                    "{error}. Could not restore the original ({restore}). Original retained at {}",
                    recovery_path(&original, &backup).display()
                )));
            }
            return Err(error);
        }
        if let Err(error) = parent
            .verify(destination, replacement, false)
            .and_then(|()| parent.verify(&backup, &original, false))
            .and_then(|()| parent.check_current(destination))
            .and_then(|()| Access::verify_pair(&original, replacement))
            .and_then(|()| streams::check(&original, replacement))
        {
            return Err(io::Error::other(format!(
                "Could not verify the published export ({error}). Original retained at {}",
                recovery_path(&original, &backup).display()
            )));
        }
        if let Err(error) = delete(&original) {
            eprintln!(
                "Export saved. Could not remove the original at {}: {error}",
                recovery_path(&original, &backup).display()
            );
        }
        Ok(())
    }
}

struct Directory {
    file: File,
    owner: bool,
}

impl Drop for Directory {
    fn drop(&mut self) {
        if self.owner {
            let _ = delete(&self.file);
        }
    }
}

pub(super) struct Stage {
    path: PathBuf,
    pin: Option<File>,
    witness: File,
    directory: Directory,
    original: Option<Original>,
}

impl Stage {
    pub(super) fn create(parent: &Path, extension: &str) -> io::Result<Self> {
        Self::create_with(parent, extension, |_| {})
    }

    fn create_with(
        parent: &Path,
        extension: &str,
        after_creation: impl FnOnce(&Path),
    ) -> io::Result<Self> {
        if extension.is_empty() || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(changed());
        }
        let root = std::path::absolute(parent)?.join(format!(".cap-export-{}", Uuid::new_v4()));
        private_directory(&root)?;
        after_creation(&root);
        let file = File::options()
            .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0 | READ_CONTROL.0)
            .share_mode(PIN_SHARE)
            .custom_flags(OPEN_DIRECTORY)
            .open(&root)?;
        check_type(&file, true)?;
        private::verify(&file)?;
        let directory = Directory { file, owner: true };
        let path = root.join(format!("render.{extension}"));
        Self::pin(path, directory)
    }

    pub(super) fn reopen(path: &Path, expected: &str) -> io::Result<Self> {
        // NTFS alternate streams have the same file ID as the default stream.
        if !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("render.") && !name.contains(':'))
        {
            return Err(changed());
        }
        let directory = Directory {
            file: observe(path.parent().ok_or_else(changed)?, true)?,
            owner: false,
        };
        let stage = Self::pin(path.to_owned(), directory)?;
        if stage.identity()? != expected || stage.validate()? != 0 {
            return Err(changed());
        }
        Ok(stage)
    }

    fn pin(path: PathBuf, directory: Directory) -> io::Result<Self> {
        let pin = File::options()
            .read(true)
            .write(true)
            .create_new(directory.owner)
            .share_mode(PIN_SHARE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)?;
        check_type(&pin, false)?;
        let witness = observe(&path, false)?;
        if id(&pin)? != id(&witness)? {
            return Err(changed());
        }
        Ok(Self {
            path,
            pin: Some(pin),
            witness,
            directory,
            original: None,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn identity(&self) -> io::Result<String> {
        let component = |file: &File| -> io::Result<String> {
            let id = id(file)?;
            Ok(format!(
                "{:016x}:{:032x}",
                id.VolumeSerialNumber,
                u128::from_be_bytes(id.FileId.Identifier)
            ))
        };
        Ok(format!(
            "{}:{}",
            component(&self.directory.file)?,
            component(&self.witness)?
        ))
    }

    pub(super) fn encoder_path(&self) -> io::Result<PathBuf> {
        self.validate()?;
        Ok(self.path.clone())
    }

    pub(super) fn validate(&self) -> io::Result<u64> {
        let root = self.path.parent().ok_or_else(changed)?;
        if id(&self.directory.file)? != id(&observe(root, true)?)?
            || id(&self.witness)? != id(&observe(&self.path, false)?)?
        {
            return Err(changed());
        }
        let mut info = FILE_STANDARD_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                handle(&self.witness),
                FileStandardInfo,
                ptr::from_mut(&mut info).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )?;
        }
        if info.NumberOfLinks != 1 || info.DeletePending || info.EndOfFile < 0 {
            return Err(changed());
        }
        Ok(info.EndOfFile as u64)
    }

    pub(super) fn expect_existing(
        &mut self,
        file: &File,
        metadata: &std::fs::Metadata,
    ) -> io::Result<()> {
        self.original = Some(Original::observe(file, metadata)?);
        Ok(())
    }

    #[cfg(test)]
    fn expect_original(&mut self, file: &File) -> io::Result<()> {
        self.expect_existing(file, &file.metadata()?)
    }

    fn discard_render(&self) {
        if let Ok(file) = take_for_delete(&self.path, &self.witness, false) {
            let _ = delete(&file);
        }
    }

    pub(super) fn publish(self, destination: &Path, replace: bool) -> io::Result<()> {
        self.publish_with(destination, replace, |_| Ok(()))
    }

    fn publish_with(
        self,
        destination: &Path,
        replace: bool,
        before_publish: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<()> {
        self.publish_with_hooks(destination, replace, before_publish, || {})
    }

    fn publish_with_hooks(
        mut self,
        destination: &Path,
        replace: bool,
        before_publish: impl FnOnce(&Path) -> io::Result<()>,
        after_publish: impl FnOnce(),
    ) -> io::Result<()> {
        if !self.directory.owner || self.validate()? == 0 || self.original.is_some() != replace {
            return Err(changed());
        }
        let destination = std::path::absolute(destination)?;
        let parent = Parent::pin(&destination)?;
        parent.verify(
            self.path.parent().ok_or_else(changed)?,
            &self.directory.file,
            true,
        )?;
        self.pin.as_ref().ok_or_else(changed)?.sync_all()?;
        // Keep a share-delete witness across the handoff. FFmpeg opens its
        // output without sharing DELETE, so the render pin cannot request it.
        drop(self.pin.take());
        let file = take_for_delete(&self.path, &self.witness, replace).inspect_err(|_| {
            if replace {
                self.discard_render();
            }
        })?;
        let mut published = false;
        let publish = |original: Option<&File>| {
            before_publish(&destination)?;
            parent.check_current(&destination)?;
            if let Some(original) = original {
                Access::verify_pair(original, &file)?;
                streams::check(original, &file)?;
            }
            parent.rename_exclusive(&file, &destination)?;
            published = true;
            after_publish();
            Ok(())
        };
        let result = match &self.original {
            Some(original) => {
                original.replace(&parent, &destination, &file, |pinned| publish(Some(pinned)))
            }
            None => publish(None)
                .and_then(|()| parent.verify(&destination, &file, false))
                .and_then(|()| parent.check_current(&destination)),
        };
        result.map_err(|error| {
            if published {
                io::Error::other(format!(
                    "Export retained at {}\n{error}",
                    recovery_path(&file, &destination).display()
                ))
            } else {
                let _ = delete(&file);
                error
            }
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.directory.owner || self.pin.is_none() {
            return;
        }
        drop(self.pin.take());
        self.discard_render();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::windows::Win32::Security::{
        Authorization::SetSecurityInfo, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    use std::{fs, io::Write, process::Command};

    #[test]
    fn worker_and_encoder_can_write_while_neither_stage_name_can_move() {
        let root = tempfile::tempdir().unwrap();
        let stage = Stage::create(root.path(), "mp4").unwrap();
        let path = stage.path();
        assert!(fs::rename(path, root.path().join("swapped")).is_err());
        assert!(fs::rename(path.parent().unwrap(), root.path().join("moved")).is_err());
        let identity = stage.identity().unwrap();
        let worker = Stage::reopen(path, &identity).unwrap();
        let mut encoder = File::options()
            .write(true)
            .truncate(true)
            .share_mode(PIN_SHARE)
            .open(worker.encoder_path().unwrap())
            .unwrap();
        encoder.write_all(b"render").unwrap();
        drop(encoder);
        drop(worker);
        let output = root.path().join("final.mp4");
        stage.publish(&output, false).unwrap();
        assert_eq!(fs::read(output).unwrap(), b"render");
    }

    #[test]
    fn publication_never_replaces_an_unexpected_file() {
        let root = tempfile::tempdir().unwrap();
        let stage = Stage::create(root.path(), "mov").unwrap();
        fs::write(stage.path(), b"render").unwrap();
        let output = root.path().join("final.mov");
        fs::write(&output, b"unrelated").unwrap();
        assert!(stage.publish(&output, false).is_err());
        assert_eq!(fs::read(output).unwrap(), b"unrelated");
    }

    #[test]
    fn replacement_rechecks_the_destination_identity_before_copying_permissions() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("final.mp4");
        fs::write(&output, b"original").unwrap();
        let mut stage = Stage::create(root.path(), "mp4").unwrap();
        let render = stage.path().to_owned();
        fs::write(&render, b"replacement").unwrap();
        stage
            .expect_original(&File::open(&output).unwrap())
            .unwrap();
        let moved = root.path().join("moved");
        fs::rename(&output, &moved).unwrap();
        fs::write(&output, b"unrelated").unwrap();
        assert!(stage.publish(&output, true).is_err());
        assert_eq!(fs::read(output).unwrap(), b"unrelated");
        assert_eq!(fs::read(moved).unwrap(), b"original");
        assert!(!render.exists());
    }

    fn existing(root: &Path) -> (Stage, PathBuf) {
        let output = root.join("final.mp4");
        fs::write(&output, b"original").unwrap();
        let mut stage = Stage::create(root, "mp4").unwrap();
        stage
            .expect_original(&File::open(&output).unwrap())
            .unwrap();
        fs::write(stage.path(), b"replacement").unwrap();
        (stage, output)
    }

    fn backup(root: &Path) -> PathBuf {
        let mut backups = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".cap-original-")
            });
        let path = backups.next().unwrap();
        assert!(backups.next().is_none());
        assert!(path.to_string_lossy().ends_with("-final.mp4.bak"));
        path
    }

    fn assert_recovery(error: &io::Error, saved: &Path) {
        let message = error.to_string();
        let (_, reported) = message
            .split_once("Original retained at ")
            .unwrap_or_else(|| panic!("{message}"));
        assert_eq!(
            Path::new(reported).canonicalize().unwrap(),
            saved.canonicalize().unwrap()
        );
    }

    #[test]
    fn original_cannot_be_swapped_after_copying_permissions() {
        let root = tempfile::tempdir().unwrap();
        let (stage, output) = existing(root.path());
        let replacement = File::options()
            .access_mode((READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES).0)
            .open(stage.path())
            .unwrap();
        let pin = stage
            .original
            .as_ref()
            .unwrap()
            .pin(&Parent::pin(&output).unwrap(), &output, &replacement)
            .unwrap();
        assert!(fs::rename(&output, root.path().join("moved")).is_err());
        drop(pin);
        assert_eq!(fs::read(output).unwrap(), b"original");
    }

    #[test]
    fn concurrent_arrival_after_permissions_keeps_both_files_and_reports_recovery_path() {
        let root = tempfile::tempdir().unwrap();
        let (stage, output) = existing(root.path());
        let render = stage.path().to_owned();
        let error = stage
            .publish_with(&output, true, |path| {
                File::create_new(path)?.write_all(b"unrelated")
            })
            .unwrap_err();
        let saved = backup(root.path());
        assert_recovery(&error, &saved);
        assert_eq!(fs::read(&output).unwrap(), b"unrelated");
        assert_eq!(fs::read(saved).unwrap(), b"original");
        assert!(!render.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn interrupted_publish_restores_the_original_without_leaving_a_backup() {
        let root = tempfile::tempdir().unwrap();
        let (stage, output) = existing(root.path());
        let error = stage
            .publish_with(&output, true, |path| {
                assert!(!path.exists());
                assert!(backup(root.path()).is_file());
                Err(io::Error::other("simulated failure"))
            })
            .unwrap_err();
        assert_eq!(error.to_string(), "simulated failure");
        assert_eq!(fs::read(output).unwrap(), b"original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn unwinding_between_renames_cannot_delete_the_original() {
        let root = tempfile::tempdir().unwrap();
        let (stage, output) = existing(root.path());
        let interrupted = std::panic::catch_unwind(|| {
            stage.publish_with(&output, true, |_| panic!("interrupted"))
        });
        assert!(interrupted.is_err());
        assert_eq!(fs::read(backup(root.path())).unwrap(), b"original");
        assert!(!output.exists());
    }

    #[test]
    fn late_write_to_the_same_destination_is_preserved() {
        let root = tempfile::tempdir().unwrap();
        let (stage, output) = existing(root.path());
        fs::write(&output, b"changed during handoff").unwrap();
        assert!(stage.publish(&output, true).is_err());
        assert_eq!(fs::read(output).unwrap(), b"changed during handoff");
    }

    #[test]
    fn late_write_before_witness_creation_cannot_become_the_baseline() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("final.mp4");
        fs::write(&output, b"original").unwrap();
        let writer = File::options().write(true).open(&output).unwrap();
        let before = writer.metadata().unwrap();
        let mut stage = Stage::create(root.path(), "mp4").unwrap();
        fs::write(stage.path(), b"replacement").unwrap();
        fs::write(&output, b"a concurrent longer edit").unwrap();
        stage.expect_existing(&writer, &before).unwrap();
        drop(writer);
        assert!(stage.publish(&output, true).is_err());
        assert_eq!(fs::read(output).unwrap(), b"a concurrent longer edit");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    fn junction(root: &Path, target: &str) {
        let system = std::env::var_os("SystemRoot").unwrap();
        let result = Command::new(Path::new(&system).join("System32").join("cmd.exe"))
            .current_dir(root)
            .args(["/D", "/C", "mklink", "/J", "alias", target])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }

    fn redirect(root: &Path) -> bool {
        match fs::remove_dir(root.join("alias")) {
            Ok(()) => {
                junction(root, "foreign");
                true
            }
            Err(error) if matches!(error.raw_os_error(), Some(5 | 32)) => false,
            Err(error) => panic!("Could not remove junction: {error}"),
        }
    }

    #[test]
    fn retarget_after_backup_cannot_publish_or_restore_in_another_directory() {
        for fail_publish in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let first = root.path().join("first");
            let foreign = root.path().join("foreign");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&foreign).unwrap();
            junction(root.path(), "first");
            let alias = root.path().join("alias");
            let (stage, output) = existing(&alias);
            let mut redirected = false;
            let result = stage.publish_with(&output, true, |_| {
                assert!(backup(&first).is_file());
                redirected = redirect(root.path());
                if fail_publish {
                    return Err(io::Error::other("injected failure after backup"));
                }
                Ok(())
            });
            assert_eq!(fs::read_dir(&foreign).unwrap().count(), 0, "{result:?}");
            let saved = fs::read(first.join("final.mp4")).unwrap();
            if redirected || fail_publish {
                assert!(result.is_err());
                assert_eq!(saved, b"original");
            } else {
                result.unwrap();
                assert_eq!(saved, b"replacement");
            }
            assert_eq!(fs::read_dir(&first).unwrap().count(), 1);
            fs::remove_dir(alias).unwrap();
        }
    }

    #[test]
    fn rollback_cannot_overwrite_an_arrival_in_either_directory() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let foreign = root.path().join("foreign");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&foreign).unwrap();
        junction(root.path(), "first");
        let alias = root.path().join("alias");
        let (stage, output) = existing(&alias);
        let error = stage
            .publish_with(&output, true, |_| {
                assert!(backup(&first).is_file());
                redirect(root.path());
                File::create_new(first.join("final.mp4"))?.write_all(b"first arrival")?;
                File::create_new(foreign.join("final.mp4"))?.write_all(b"second arrival")?;
                Err(io::Error::other("interrupted before rollback"))
            })
            .unwrap_err();
        assert_eq!(fs::read(first.join("final.mp4")).unwrap(), b"first arrival");
        assert_eq!(
            fs::read(foreign.join("final.mp4")).unwrap(),
            b"second arrival"
        );
        let saved = backup(&first);
        assert_recovery(&error, &saved);
        assert_eq!(fs::read(saved).unwrap(), b"original");
        fs::remove_dir(alias).unwrap();
    }

    #[test]
    fn retarget_at_the_rename_keeps_the_render_and_backup_in_the_pinned_parent() {
        let root = tempfile::tempdir().unwrap();
        let first = root.path().join("first");
        let foreign = root.path().join("foreign");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&foreign).unwrap();
        junction(root.path(), "first");
        let alias = root.path().join("alias");
        let (mut stage, output) = existing(&alias);
        let parent = Parent::pin(&output).unwrap();
        drop(stage.pin.take());
        let replacement = take_for_delete(&stage.path, &stage.witness, true).unwrap();
        let mut redirected = false;
        let result =
            stage
                .original
                .as_ref()
                .unwrap()
                .replace(&parent, &output, &replacement, |_| {
                    redirected = redirect(root.path());
                    parent.rename_exclusive(&replacement, &output)
                });
        drop(replacement);
        drop(stage);
        drop(parent);
        assert_eq!(fs::read_dir(&foreign).unwrap().count(), 0, "{result:?}");
        assert_eq!(fs::read(first.join("final.mp4")).unwrap(), b"replacement");
        if redirected {
            let error = result.unwrap_err();
            let saved = backup(&first);
            assert_recovery(&error, &saved);
            assert_eq!(fs::read(saved).unwrap(), b"original");
        } else {
            result.unwrap();
        }
        fs::remove_dir(alias).unwrap();
    }

    fn assert_export_retained(error: &io::Error, saved: &Path) {
        let message = error.to_string();
        let reported = message
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("Export retained at "))
            .unwrap_or_else(|| panic!("{message}"));
        assert_eq!(
            Path::new(reported).canonicalize().unwrap(),
            saved.canonicalize().unwrap()
        );
    }

    #[test]
    fn post_rename_redirect_preserves_the_published_export_and_any_original() {
        for replace in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let first = root.path().join("first");
            let foreign = root.path().join("foreign");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&foreign).unwrap();
            junction(root.path(), "first");
            let alias = root.path().join("alias");
            let (stage, output) = if replace {
                existing(&alias)
            } else {
                let stage = Stage::create(&alias, "mp4").unwrap();
                fs::write(stage.path(), b"replacement").unwrap();
                (stage, alias.join("final.mp4"))
            };
            let saved = first.join("final.mp4");
            let mut redirected = false;
            let result = stage.publish_with_hooks(
                &output,
                replace,
                |_| Ok(()),
                || {
                    assert!(saved.is_file());
                    redirected = redirect(root.path());
                },
            );
            assert_eq!(fs::read_dir(&foreign).unwrap().count(), 0, "{result:?}");
            assert_eq!(fs::read(&saved).unwrap(), b"replacement");
            if redirected {
                let error = result.unwrap_err();
                assert_export_retained(&error, &saved);
                if replace {
                    let original = backup(&first);
                    assert_recovery(&error, &original);
                    assert_eq!(fs::read(original).unwrap(), b"original");
                }
            } else {
                result.unwrap();
            }
            assert_eq!(
                fs::read_dir(&first).unwrap().count(),
                1 + usize::from(replace && redirected)
            );
            fs::remove_dir(alias).unwrap();
        }
    }

    fn protect_owner(original: &File) {
        let access = Access::read(original).unwrap();
        let mut storage = [0u32; 32];
        let acl = storage.as_mut_ptr().cast::<ACL>();
        unsafe {
            InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION).unwrap();
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                Default::default(),
                FILE_ALL_ACCESS.0,
                access.owner,
            )
            .unwrap();
            SetSecurityInfo(
                handle(original),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
            .ok()
            .unwrap();
        }
    }

    #[test]
    fn acl_only_change_rolls_back_before_publish_or_preserves_both_files_afterward() {
        for after_publish in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (stage, output) = existing(root.path());
            let editor = File::options()
                .access_mode((READ_CONTROL | WRITE_DAC).0)
                .open(&output)
                .unwrap();
            let error = stage
                .publish_with_hooks(
                    &output,
                    true,
                    |_| {
                        if !after_publish {
                            protect_owner(&editor);
                        }
                        Ok(())
                    },
                    || {
                        if after_publish {
                            protect_owner(&editor);
                        }
                    },
                )
                .unwrap_err();
            drop(editor);
            assert!(error.to_string().contains("permissions changed"), "{error}");
            let original = if after_publish {
                assert_export_retained(&error, &output);
                assert_eq!(fs::read(&output).unwrap(), b"replacement");
                let saved = backup(root.path());
                assert_recovery(&error, &saved);
                saved
            } else {
                output
            };
            assert_eq!(fs::read(&original).unwrap(), b"original");
            assert!(
                Access::read(&File::open(original).unwrap())
                    .unwrap()
                    .protected
            );
            assert_eq!(
                fs::read_dir(root.path()).unwrap().count(),
                1 + usize::from(after_publish)
            );
        }
    }

    #[test]
    fn replacements_preserve_inherited_and_protected_access() {
        for protected in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let output = root.path().join("final.mp4");
            fs::write(&output, b"old").unwrap();
            let original = File::options()
                .access_mode(FILE_ALL_ACCESS.0)
                .open(&output)
                .unwrap();
            if protected {
                protect_owner(&original);
            }
            let before = Access::read(&original).unwrap();
            assert_eq!(before.protected, protected);
            let mut stage = Stage::create(root.path(), "mp4").unwrap();
            stage.expect_original(&original).unwrap();
            drop(original);
            fs::write(stage.path(), b"replacement").unwrap();
            stage.publish(&output, true).unwrap();
            let after = Access::read(&File::open(&output).unwrap()).unwrap();
            assert!(before.matches(&after));
            assert_eq!(fs::read(output).unwrap(), b"replacement");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        }
    }
}
