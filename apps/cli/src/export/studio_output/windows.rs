mod inheritance;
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
    sync::Arc,
};

use ::windows::{
    Wdk::Storage::FileSystem::NtSetSecurityObject,
    Win32::{
        Foundation::{HANDLE, HLOCAL, LocalFree},
        Security::{
            ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GROUP_SECURITY_INFORMATION,
            GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, IsValidAcl, OBJECT_INHERIT_ACE,
            OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_AUTO_INHERIT_REQ,
            SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR,
            SECURITY_MAX_SID_SIZE, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
            SetSecurityDescriptorOwner, TOKEN_QUERY, TOKEN_USER, TokenUser,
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
use parent::{EncoderRoot, Parent, recovery_path};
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

struct Ace<'a> {
    kind: u8,
    flags: u8,
    body: &'a [u8],
}

fn split_ace(entries: &[u8]) -> io::Result<(Ace<'_>, &[u8])> {
    let [kind, flags, low, high, ..] = entries else {
        return Err(changed());
    };
    let size = usize::from(u16::from_le_bytes([*low, *high]));
    if !size.is_multiple_of(size_of::<u32>()) {
        return Err(changed());
    }
    let (entry, remaining) = entries.split_at_checked(size).ok_or_else(changed)?;
    let body = entry.get(size_of::<ACE_HEADER>()..).ok_or_else(changed)?;
    Ok((
        Ace {
            kind: *kind,
            flags: *flags,
            body,
        },
        remaining,
    ))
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

    fn ace_data(&self) -> io::Result<(u16, &[u8])> {
        if !unsafe { IsValidAcl(self.dacl) }.as_bool() {
            return Err(changed());
        }
        let entries = self.acl().get(size_of::<ACL>()..).ok_or_else(changed)?;
        Ok((unsafe { (*self.dacl).AceCount }, entries))
    }

    fn matches(&self, other: &Self) -> bool {
        self.same_owner(other)
            && self.protected == other.protected
            && self.inherited == other.inherited
            && self.acl() == other.acl()
    }

    fn verify_pair(original: &File, replacement: &File) -> io::Result<()> {
        Self::read(original)?.verify(replacement)
    }

    fn verify(&self, replacement: &File) -> io::Result<()> {
        if !self.matches(&Self::read(replacement)?) {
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

struct DirectoryCleanup {
    path: PathBuf,
    witness: File,
}

impl Drop for DirectoryCleanup {
    fn drop(&mut self) {
        let directory = File::options()
            .access_mode((DELETE | FILE_READ_ATTRIBUTES).0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(OPEN_DIRECTORY)
            .open(&self.path);
        if let Ok(directory) = directory
            && let (Ok(actual), Ok(expected)) = (id(&directory), id(&self.witness))
            && actual == expected
        {
            let _ = delete(&directory);
        }
    }
}

struct Directory {
    // Both processes deny delete sharing. Release this pin before the
    // identity-checked cleanup opens the directory for DELETE.
    file: File,
    cleanup: Option<DirectoryCleanup>,
    _root: EncoderRoot,
}

impl Directory {
    fn open(root: EncoderRoot, path: &Path, owner: bool) -> io::Result<Self> {
        let file = File::options()
            .access_mode((FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL).0)
            .share_mode(PIN_SHARE)
            .custom_flags(OPEN_DIRECTORY)
            .open(path)?;
        check_type(&file, true)?;
        private::verify(&file)?;
        let cleanup = if owner {
            let witness = observe(path, true)?;
            if id(&file)? != id(&witness)? {
                return Err(changed());
            }
            Some(DirectoryCleanup {
                path: path.to_owned(),
                witness,
            })
        } else {
            None
        };
        Ok(Self {
            file,
            cleanup,
            _root: root,
        })
    }
}

struct EncoderPins {
    path: PathBuf,
    pin: Option<File>,
    witness: File,
    directory: Directory,
}

impl EncoderPins {
    fn discard_render(&self) {
        if let Ok(file) = take_for_delete(&self.path, &self.witness, false) {
            let _ = delete(&file);
        }
    }
}

pub(super) struct Stage {
    pins: Arc<EncoderPins>,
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
        let parent = EncoderRoot::pin(parent)?;
        let root = parent.path.join(format!(".cap-export-{}", Uuid::new_v4()));
        private_directory(&root)?;
        after_creation(&root);
        let directory = Directory::open(parent, &root, true)?;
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
        let directory = path.parent().ok_or_else(changed)?;
        let parent = EncoderRoot::pin(directory.parent().ok_or_else(changed)?)?;
        let root = parent.path.join(directory.file_name().ok_or_else(changed)?);
        let directory = Directory::open(parent, &root, false)?;
        let stage = Self::pin(root.join(path.file_name().ok_or_else(changed)?), directory)?;
        if stage.identity()? != expected || stage.validate()? != 0 {
            return Err(changed());
        }
        Ok(stage)
    }

    fn pin(path: PathBuf, directory: Directory) -> io::Result<Self> {
        let pin = File::options()
            .read(true)
            .write(true)
            .create_new(directory.cleanup.is_some())
            .share_mode(PIN_SHARE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)?;
        check_type(&pin, false)?;
        let witness = observe(&path, false)?;
        if id(&pin)? != id(&witness)? {
            return Err(changed());
        }
        Ok(Self {
            pins: Arc::new(EncoderPins {
                path,
                pin: Some(pin),
                witness,
                directory,
            }),
            original: None,
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.pins.path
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
            component(&self.pins.directory.file)?,
            component(&self.pins.witness)?
        ))
    }

    pub(super) fn encoder_path(&self) -> io::Result<PathBuf> {
        self.validate()?;
        Ok(self.pins.path.clone())
    }

    pub(super) fn validate(&self) -> io::Result<u64> {
        let root = self.pins.path.parent().ok_or_else(changed)?;
        if id(&self.pins.directory.file)? != id(&observe(root, true)?)?
            || id(&self.pins.witness)? != id(&observe(&self.pins.path, false)?)?
        {
            return Err(changed());
        }
        let mut info = FILE_STANDARD_INFO::default();
        unsafe {
            GetFileInformationByHandleEx(
                handle(&self.pins.witness),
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

    pub(super) fn encoder_guard(&self) -> Arc<dyn Send + Sync> {
        self.pins.clone()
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
        self,
        destination: &Path,
        replace: bool,
        before_publish: impl FnOnce(&Path) -> io::Result<()>,
        after_publish: impl FnOnce(),
    ) -> io::Result<()> {
        if self.pins.directory.cleanup.is_none()
            || self.validate()? == 0
            || self.original.is_some() != replace
        {
            return Err(changed());
        }
        let mut pins = Arc::try_unwrap(self.pins).map_err(|_| {
            io::Error::other("The export encoder is still using the reserved output")
        })?;
        let destination = std::path::absolute(destination)?;
        let parent = Parent::pin(&destination)?;
        parent.verify(
            pins.path.parent().ok_or_else(changed)?,
            &pins.directory.file,
            true,
        )?;
        pins.pin.as_ref().ok_or_else(changed)?.sync_all()?;
        // Keep a share-delete witness across the handoff. FFmpeg opens its
        // output without sharing DELETE, so the render pin cannot request it.
        drop(pins.pin.take());
        let file = take_for_delete(&pins.path, &pins.witness, true)
            .inspect_err(|_| pins.discard_render())?;
        let mut published = false;
        let publish = |original: Option<&File>| {
            before_publish(&destination)?;
            parent.check_current(&destination)?;
            let expected = if let Some(original) = original {
                Access::verify_pair(original, &file)?;
                streams::check(original, &file)?;
                None
            } else {
                let template = inheritance::template(parent.as_file())?;
                let access = Access::read(&template)?;
                access.apply(&file)?;
                Access::verify_pair(&template, &file)?;
                Some(access)
            };
            parent.rename_exclusive(&file, &destination)?;
            published = true;
            after_publish();
            if let Some(expected) = expected {
                parent.verify(&destination, &file, false)?;
                parent.check_current(&destination)?;
                expected.verify(&file)?;
            }
            Ok(())
        };
        let result = match &self.original {
            Some(original) => {
                original.replace(&parent, &destination, &file, |pinned| publish(Some(pinned)))
            }
            None => publish(None),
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

impl Drop for EncoderPins {
    fn drop(&mut self) {
        if self.directory.cleanup.is_none() || self.pin.is_none() {
            return;
        }
        drop(self.pin.take());
        self.discard_render();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::windows::Win32::{
        Foundation::STATUS_ACCESS_DENIED,
        Security::{
            AddAccessDeniedAceEx, Authorization::SetSecurityInfo, INHERIT_ONLY_ACE, INHERITED_ACE,
            PROTECTED_DACL_SECURITY_INFORMATION, UNPROTECTED_DACL_SECURITY_INFORMATION,
        },
        Storage::FileSystem::{
            CREATE_NEW, CreateFileW, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_NORMAL, FILE_EXECUTE,
            FILE_TRAVERSE, FILE_WRITE_DATA, FILE_WRITE_EA, SYNCHRONIZE,
        },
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
    fn cached_owner_and_worker_encoder_paths_survive_a_junction_redirect() {
        for extension in ["gif", "mp4", "mov"] {
            let root = tempfile::tempdir().unwrap();
            let first = root.path().join("first");
            let foreign = root.path().join("foreign");
            fs::create_dir(&first).unwrap();
            fs::create_dir(&foreign).unwrap();
            junction(root.path(), "first");
            let alias = root.path().join("alias");
            let stage = Stage::create(&alias, extension).unwrap();
            let identity = stage.identity().unwrap();
            let directory_name = stage.path().parent().unwrap().file_name().unwrap();
            let leaf = stage.path().file_name().unwrap();
            let relative = Path::new(directory_name).join(leaf);
            let worker = Stage::reopen(stage.path(), &identity).unwrap();
            let via_alias = Stage::reopen(&alias.join(&relative), &identity).unwrap();
            let cached = [
                stage.encoder_path().unwrap(),
                worker.encoder_path().unwrap(),
                via_alias.encoder_path().unwrap(),
            ];
            let worker_guard = worker.encoder_guard();
            drop(worker);
            drop(via_alias);
            let victim = root.path().join("unrelated");
            fs::write(&victim, b"private").unwrap();
            fs::create_dir(foreign.join(directory_name)).unwrap();
            let decoy = foreign.join(&relative);
            fs::hard_link(&victim, &decoy).unwrap();
            let redirected = redirect(root.path());
            if redirected {
                assert!(Stage::reopen(&alias.join(&relative), &identity).is_err());
            }
            let late_worker = Stage::reopen(stage.path(), &identity).unwrap();
            for path in cached
                .into_iter()
                .chain([late_worker.encoder_path().unwrap()])
            {
                File::create(path).unwrap().write_all(b"render").unwrap();
                assert_eq!(fs::read(&victim).unwrap(), b"private");
                assert_eq!(fs::read(first.join(&relative)).unwrap(), b"render");
            }
            drop(late_worker);
            drop(worker_guard);
            if redirected {
                assert!(stage.publish(&alias.join("out.mp4"), false).is_err());
            } else {
                drop(stage);
            }
            assert_eq!(fs::read_dir(&first).unwrap().count(), 0);
            assert_eq!(fs::read(&decoy).unwrap(), b"private");
            assert_eq!(fs::read(&victim).unwrap(), b"private");
            fs::remove_dir(alias).unwrap();
        }
    }

    #[test]
    fn cancelled_caller_keeps_the_whole_encoder_path_pinned_until_the_last_writer_exits() {
        let root = tempfile::tempdir().unwrap();
        let ancestor = root.path().join("ancestor");
        let parent = ancestor.join("parent");
        fs::create_dir_all(&parent).unwrap();
        let stage = Stage::create(&parent, "mp4").unwrap();
        let path = stage.encoder_path().unwrap();
        let guard = stage.encoder_guard();
        drop(stage);
        let moved = root.path().join("moved");
        for pinned in [&ancestor, &parent, path.parent().unwrap(), &path] {
            assert!(fs::rename(pinned, &moved).is_err(), "{pinned:?}");
        }
        let mut encoder = File::options()
            .write(true)
            .truncate(true)
            .share_mode(PIN_SHARE)
            .open(&path)
            .unwrap();
        encoder.write_all(b"final frame").unwrap();
        drop(encoder);
        assert_eq!(fs::read(&path).unwrap(), b"final frame");
        drop(guard);
        assert_eq!(fs::read_dir(&parent).unwrap().count(), 0);
        fs::rename(ancestor, moved).unwrap();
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
        drop(Arc::get_mut(&mut stage.pins).unwrap().pin.take());
        let replacement = take_for_delete(&stage.pins.path, &stage.pins.witness, true).unwrap();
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
    fn new_export_rechecks_permissions_after_rename_and_keeps_the_render_on_change() {
        for change_access in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let sibling = root.path().join("ordinary.mp4");
            fs::write(&sibling, b"ordinary").unwrap();
            let expected = Access::read(&File::open(&sibling).unwrap()).unwrap();
            assert!(!expected.protected);

            let stage = Stage::create(root.path(), "mp4").unwrap();
            fs::write(stage.path(), b"replacement").unwrap();
            let editor = File::options()
                .access_mode((READ_CONTROL | WRITE_DAC).0)
                .open(stage.path())
                .unwrap();
            let output = root.path().join("final.mp4");
            let result = stage.publish_with_hooks(
                &output,
                false,
                |_| Ok(()),
                || {
                    assert!(output.is_file());
                    assert!(expected.matches(&Access::read(&editor).unwrap()));
                    if change_access {
                        protect_owner(&editor);
                        assert!(!expected.matches(&Access::read(&editor).unwrap()));
                    }
                },
            );
            drop(editor);

            let actual = Access::read(&File::open(&output).unwrap()).unwrap();
            if change_access {
                let error = result.unwrap_err();
                assert!(error.to_string().contains("permissions changed"), "{error}");
                assert_export_retained(&error, &output);
                assert!(actual.protected);
                assert!(!expected.matches(&actual));
            } else {
                result.unwrap();
                assert!(expected.matches(&actual));
            }
            assert_eq!(fs::read(&output).unwrap(), b"replacement");
            assert_eq!(fs::read(&sibling).unwrap(), b"ordinary");
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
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

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct AceCounts {
        explicit: u16,
        inherited: u16,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct AccessState {
        protected: bool,
        inherited: Option<bool>,
        aces: AceCounts,
        deny_write_ea: bool,
        deny_execute: bool,
    }

    fn ace_counts(access: &Access) -> AceCounts {
        let (total, mut entries) = access.ace_data().unwrap();
        let mut inherited = 0;
        for _ in 0..total {
            let (ace, remaining) = split_ace(entries).unwrap();
            if u32::from(ace.flags) & INHERITED_ACE.0 != 0 {
                inherited += 1;
            }
            entries = remaining;
        }
        AceCounts {
            explicit: total - inherited,
            inherited,
        }
    }

    #[test]
    fn ace_reads_stay_within_each_entry() {
        let entries = [0, 3, 8, 0, 1, 2, 3, 4, 1, 16, 4, 0, 0, 0, 0, 0];
        let (first, remaining) = split_ace(&entries).unwrap();
        assert_eq!(
            (first.kind, first.flags, first.body),
            (0, 3, &entries[4..8])
        );
        let (second, slack) = split_ace(remaining).unwrap();
        assert_eq!((second.kind, second.flags), (1, 16));
        assert!(second.body.is_empty());
        assert_eq!(slack, &[0; 4]);
    }

    #[test]
    fn refuses_invalid_ace_lengths() {
        for length in 0..4 {
            assert!(split_ace(&[0, 0, 4, 0][..length]).is_err());
        }
        for size in [0u16, 1, 2, 3, 5, 12, 256, u16::MAX] {
            let [low, high] = size.to_le_bytes();
            assert!(split_ace(&[0, 3, low, high, 1, 2, 3, 4]).is_err());
        }
    }

    fn open_access(path: &Path, rights: FILE_ACCESS_RIGHTS) -> io::Result<File> {
        File::options().access_mode(rights.0).open(path)
    }

    fn read_access(path: &Path) -> Access {
        Access::read(&open_access(path, READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap()).unwrap()
    }

    fn assert_access_rights(path: &Path, deny_write_ea: bool, deny_execute: bool) {
        for (rights, denied) in [(FILE_WRITE_EA, deny_write_ea), (FILE_EXECUTE, deny_execute)] {
            let result = open_access(path, rights);
            if denied {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            } else {
                result.unwrap();
            }
        }
    }

    fn assert_access_state(path: &Path, access: &Access, expected: AccessState) {
        assert_eq!(access.protected, expected.protected);
        if let Some(inherited) = expected.inherited {
            assert_eq!(access.inherited, inherited);
        }
        assert_eq!(ace_counts(access), expected.aces);
        assert_access_rights(path, expected.deny_write_ea, expected.deny_execute);
    }

    fn configure_inheriting_parent(root: &Path) -> PathBuf {
        let parent = root.join("parent");
        fs::create_dir(&parent).unwrap();
        let dir = File::options()
            .access_mode((FILE_TRAVERSE | READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES).0)
            .custom_flags(OPEN_DIRECTORY)
            .open(&parent)
            .unwrap();
        with_current_user(|sid| unsafe {
            let mut storage = [0u32; 64];
            let acl = storage.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION)?;
            AddAccessDeniedAceEx(
                acl,
                ACL_REVISION,
                OBJECT_INHERIT_ACE | INHERIT_ONLY_ACE,
                FILE_EXECUTE.0,
                sid,
            )?;
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                FILE_ALL_ACCESS.0,
                sid,
            )?;
            SetSecurityInfo(
                handle(&dir),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            )
            .ok()?;
            Ok(())
        })
        .unwrap();
        let access = Access::read(&dir).unwrap();
        assert!(access.protected);
        assert_eq!(
            ace_counts(&access),
            AceCounts {
                explicit: 2,
                inherited: 0,
            }
        );
        parent
    }

    fn create_explicit_file(
        path: &Path,
        contents: &[u8],
        denied: FILE_ACCESS_RIGHTS,
        protected: bool,
    ) {
        let mut storage = [0u32; 64];
        let acl = storage.as_mut_ptr().cast::<ACL>();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let security = PSECURITY_DESCRIPTOR(ptr::from_mut(&mut descriptor).cast());
        let mut created = None;
        with_current_user(|sid| unsafe {
            InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION)?;
            AddAccessDeniedAceEx(acl, ACL_REVISION, Default::default(), denied.0, sid)?;
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                Default::default(),
                FILE_ALL_ACCESS.0,
                sid,
            )?;
            InitializeSecurityDescriptor(security, 1)?;
            SetSecurityDescriptorDacl(security, true, Some(acl), false)?;
            if protected {
                SetSecurityDescriptorControl(security, SE_DACL_PROTECTED, SE_DACL_PROTECTED)?;
            }
            let attributes = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: security.0,
                ..Default::default()
            };
            let raw = CreateFileW(
                &HSTRING::from(path),
                (FILE_WRITE_DATA
                    | READ_CONTROL
                    | WRITE_DAC
                    | FILE_READ_ATTRIBUTES
                    | DELETE
                    | SYNCHRONIZE)
                    .0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                Some(&attributes),
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )?;
            let file = File::from_raw_handle(raw.0);
            if !protected {
                let auto = SE_DACL_AUTO_INHERIT_REQ | SE_DACL_AUTO_INHERITED;
                SetSecurityDescriptorControl(security, auto, auto)?;
                NtSetSecurityObject(handle(&file), DACL_SECURITY_INFORMATION.0, security).ok()?;
            }
            created = Some(file);
            Ok(())
        })
        .unwrap();
        let mut file = created.unwrap();
        file.write_all(contents).unwrap();
        file.sync_all().unwrap();
    }

    fn set_explicit_dacl(
        file: &File,
        denied: FILE_ACCESS_RIGHTS,
        allow_all: bool,
        protected: bool,
    ) {
        let flag = if protected {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        with_current_user(|sid| unsafe {
            let mut storage = [0u32; 64];
            let acl = storage.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION)?;
            AddAccessDeniedAceEx(acl, ACL_REVISION, Default::default(), denied.0, sid)?;
            if allow_all {
                AddAccessAllowedAceEx(
                    acl,
                    ACL_REVISION,
                    Default::default(),
                    FILE_ALL_ACCESS.0,
                    sid,
                )?;
            }
            SetSecurityInfo(
                handle(file),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | flag,
                None,
                None,
                Some(acl),
                None,
            )
            .ok()?;
            Ok(())
        })
        .unwrap();
    }

    fn explicit_state(protected: bool) -> AccessState {
        AccessState {
            protected,
            inherited: Some(!protected),
            aces: AceCounts {
                explicit: 2,
                inherited: 0,
            },
            deny_write_ea: true,
            deny_execute: protected,
        }
    }

    #[test]
    fn access_apply_transitions_protection_and_inheritance_controls_and_aces() {
        let root = tempfile::tempdir().unwrap();
        let parent = configure_inheriting_parent(root.path());

        let inherited_state = AccessState {
            protected: false,
            inherited: Some(true),
            aces: AceCounts {
                explicit: 0,
                inherited: 2,
            },
            deny_write_ea: false,
            deny_execute: true,
        };
        let explicit_unprotected_state = explicit_state(false);
        let protected_plain_state = explicit_state(true);
        let protected_api_state = AccessState {
            protected: true,
            inherited: None,
            aces: AceCounts {
                explicit: 2,
                inherited: 0,
            },
            deny_write_ea: true,
            deny_execute: true,
        };

        let inherited_path = parent.join("inherited.mp4");
        fs::write(&inherited_path, b"inherited").unwrap();
        let inherited_src = read_access(&inherited_path);
        assert_access_state(&inherited_path, &inherited_src, inherited_state);

        let explicit_path = parent.join("explicit.mp4");
        create_explicit_file(&explicit_path, b"explicit", FILE_WRITE_EA, false);
        let explicit_src = read_access(&explicit_path);
        assert_access_state(&explicit_path, &explicit_src, explicit_unprotected_state);

        let protected_plain_path = parent.join("protected-plain.mp4");
        create_explicit_file(
            &protected_plain_path,
            b"protected-plain",
            FILE_WRITE_EA | FILE_EXECUTE,
            true,
        );
        let protected_plain_src = read_access(&protected_plain_path);
        assert_access_state(
            &protected_plain_path,
            &protected_plain_src,
            protected_plain_state,
        );

        let protected_api_path = parent.join("protected-api.mp4");
        fs::write(&protected_api_path, b"protected-api").unwrap();
        let protected_api_file = open_access(
            &protected_api_path,
            READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
        )
        .unwrap();
        set_explicit_dacl(
            &protected_api_file,
            FILE_WRITE_EA | FILE_EXECUTE,
            true,
            true,
        );
        let protected_api_src = Access::read(&protected_api_file).unwrap();
        drop(protected_api_file);
        assert_access_state(&protected_api_path, &protected_api_src, protected_api_state);

        let target_path = parent.join("target.mp4");
        fs::write(&target_path, b"target").unwrap();
        let target = open_access(
            &target_path,
            READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES,
        )
        .unwrap();
        assert_access_state(
            &target_path,
            &Access::read(&target).unwrap(),
            inherited_state,
        );

        for (source, expected) in [
            (&explicit_src, explicit_unprotected_state),
            (&protected_plain_src, protected_plain_state),
            (&inherited_src, inherited_state),
            (&protected_api_src, protected_api_state),
            (&explicit_src, explicit_unprotected_state),
        ] {
            let before = Access::read(&target).unwrap();
            assert!(!source.matches(&before));
            source.apply(&target).unwrap();
            let after = Access::read(&target).unwrap();
            assert!(source.matches(&after));
            assert_eq!(after.inherited, source.inherited);
            assert_access_state(&target_path, &after, expected);
        }
    }

    #[test]
    fn existing_replacement_preserves_explicit_protected_and_inherited_controls() {
        #[derive(Clone, Copy)]
        enum Case {
            ExplicitUnprotected,
            ProtectedExplicit,
            ProtectedSetSecurityInfo,
            InheritedOnly,
            MixedExplicitAndInherited,
        }

        for case in [
            Case::ExplicitUnprotected,
            Case::ProtectedExplicit,
            Case::ProtectedSetSecurityInfo,
            Case::InheritedOnly,
            Case::MixedExplicitAndInherited,
        ] {
            let root = tempfile::tempdir().unwrap();
            let parent = configure_inheriting_parent(root.path());
            let output = parent.join("final.mp4");

            let expected = match case {
                Case::ExplicitUnprotected => {
                    create_explicit_file(&output, b"original", FILE_WRITE_EA, false);
                    explicit_state(false)
                }
                Case::ProtectedExplicit => {
                    create_explicit_file(&output, b"original", FILE_WRITE_EA | FILE_EXECUTE, true);
                    explicit_state(true)
                }
                Case::ProtectedSetSecurityInfo => {
                    fs::write(&output, b"original").unwrap();
                    let file =
                        open_access(&output, READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
                            .unwrap();
                    set_explicit_dacl(&file, FILE_WRITE_EA | FILE_EXECUTE, true, true);
                    AccessState {
                        protected: true,
                        inherited: None,
                        aces: AceCounts {
                            explicit: 2,
                            inherited: 0,
                        },
                        deny_write_ea: true,
                        deny_execute: true,
                    }
                }
                Case::InheritedOnly => {
                    fs::write(&output, b"original").unwrap();
                    AccessState {
                        protected: false,
                        inherited: Some(true),
                        aces: AceCounts {
                            explicit: 0,
                            inherited: 2,
                        },
                        deny_write_ea: false,
                        deny_execute: true,
                    }
                }
                Case::MixedExplicitAndInherited => {
                    fs::write(&output, b"original").unwrap();
                    let file =
                        open_access(&output, READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES)
                            .unwrap();
                    set_explicit_dacl(&file, FILE_WRITE_EA, false, false);
                    AccessState {
                        protected: false,
                        inherited: Some(true),
                        aces: AceCounts {
                            explicit: 1,
                            inherited: 2,
                        },
                        deny_write_ea: true,
                        deny_execute: true,
                    }
                }
            };

            let original = open_access(&output, READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap();
            let before = Access::read(&original).unwrap();
            assert_access_state(&output, &before, expected);

            let mut stage = Stage::create(&parent, "mp4").unwrap();
            stage.expect_original(&original).unwrap();
            drop(original);
            fs::write(stage.path(), b"replacement").unwrap();

            let render_before = read_access(stage.path());
            assert!(!render_before.protected);
            assert!(!before.matches(&render_before));
            assert_access_rights(stage.path(), false, false);

            stage.publish(&output, true).unwrap();

            let after = read_access(&output);
            assert!(before.matches(&after));
            assert_eq!(after.inherited, before.inherited);
            assert_eq!(after.acl(), before.acl());
            assert_access_state(&output, &after, expected);
            assert_eq!(fs::read(&output).unwrap(), b"replacement");
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        }
    }

    #[test]
    fn rejected_access_apply_keeps_original_and_render_intact() {
        for protected in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let parent = configure_inheriting_parent(root.path());
            let output = parent.join("final.mp4");
            let denied = if protected {
                FILE_WRITE_EA | FILE_EXECUTE
            } else {
                FILE_WRITE_EA
            };
            let expected = explicit_state(protected);
            create_explicit_file(&output, b"original", denied, protected);
            let original = open_access(&output, READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap();
            let before = Access::read(&original).unwrap();
            assert_access_state(&output, &before, expected);

            let mut stage = Stage::create(&parent, "mp4").unwrap();
            stage.expect_original(&original).unwrap();
            drop(original);
            fs::write(stage.path(), b"replacement").unwrap();

            let render_before = read_access(stage.path());
            assert!(!render_before.protected);
            assert!(!before.matches(&render_before));

            let pinned_parent = Parent::pin(&output).unwrap();
            let replacement =
                open_access(stage.path(), READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap();
            let mut publish_called = false;
            let error = stage
                .original
                .as_ref()
                .unwrap()
                .replace(&pinned_parent, &output, &replacement, |_| {
                    publish_called = true;
                    Ok(())
                })
                .unwrap_err();
            drop(replacement);
            drop(pinned_parent);

            assert!(!publish_called);
            assert_eq!(
                error.raw_os_error(),
                Some(STATUS_ACCESS_DENIED.to_hresult().0)
            );
            let after_original = read_access(&output);
            assert!(before.matches(&after_original));
            assert_access_state(&output, &after_original, expected);
            assert_eq!(fs::read(&output).unwrap(), b"original");

            let after_render = read_access(stage.path());
            assert!(render_before.matches(&after_render));
            assert_eq!(fs::read(stage.path()).unwrap(), b"replacement");
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);

            drop(stage);
            assert_eq!(fs::read(&output).unwrap(), b"original");
            assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
        }
    }

    #[test]
    fn rejected_publication_of_explicit_or_protected_original_keeps_original_and_recovers_render() {
        for protected in [false, true] {
            for after_publish in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let parent = configure_inheriting_parent(root.path());
                let output = parent.join("final.mp4");
                let denied = if protected {
                    FILE_WRITE_EA | FILE_EXECUTE
                } else {
                    FILE_WRITE_EA
                };
                let expected = explicit_state(protected);
                create_explicit_file(&output, b"original", denied, protected);
                let original = open_access(&output, READ_CONTROL | FILE_READ_ATTRIBUTES).unwrap();
                let before = Access::read(&original).unwrap();
                assert_access_state(&output, &before, expected);

                let mut stage = Stage::create(&parent, "mp4").unwrap();
                stage.expect_original(&original).unwrap();
                drop(original);
                fs::write(stage.path(), b"replacement").unwrap();

                let render_before = read_access(stage.path());
                assert!(!render_before.protected);
                assert!(!before.matches(&render_before));

                let editor = open_access(&output, READ_CONTROL | WRITE_DAC).unwrap();
                let error = stage
                    .publish_with_hooks(
                        &output,
                        true,
                        |_| {
                            if !after_publish {
                                return Err(io::Error::other("rejected before rename"));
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

                if after_publish {
                    assert!(error.to_string().contains("permissions changed"), "{error}");
                    assert_export_retained(&error, &output);
                    let retained_render = read_access(&output);
                    assert!(before.matches(&retained_render));
                    assert_access_state(&output, &retained_render, expected);
                    assert_eq!(fs::read(&output).unwrap(), b"replacement");

                    let saved = backup(&parent);
                    assert_recovery(&error, &saved);
                    assert_eq!(fs::read(&saved).unwrap(), b"original");
                    assert!(read_access(&saved).protected);
                    assert_eq!(fs::read_dir(&parent).unwrap().count(), 2);
                } else {
                    assert_eq!(error.to_string(), "rejected before rename");
                    let preserved = read_access(&output);
                    assert!(before.matches(&preserved));
                    assert_access_state(&output, &preserved, expected);
                    assert_eq!(fs::read(&output).unwrap(), b"original");
                    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
                }
            }
        }
    }
}
