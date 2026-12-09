use std::{
    fs::File,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};

use ::windows::{
    Win32::{
        Foundation::{HANDLE, HLOCAL, LocalFree},
        Security::{
            ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo},
            CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GROUP_SECURITY_INFORMATION,
            GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
            InitializeSecurityDescriptor, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
            SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
            SetSecurityDescriptorControl, SetSecurityDescriptorDacl, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        Storage::FileSystem::{
            CreateDirectoryW, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_ENCRYPTED,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_STANDARD_INFO, FILE_WRITE_DATA, FileDispositionInfo, FileIdInfo, FileRenameInfo,
            FileStandardInfo, GetFileInformationByHandleEx, READ_CONTROL,
            SetFileInformationByHandle, WRITE_DAC,
        },
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    },
    core::HSTRING,
};
use uuid::Uuid;

const PIN_SHARE: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
const OPEN_DIRECTORY: u32 = FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0;

fn changed() -> io::Error {
    io::Error::other("Export staging directory or file changed during rendering")
}

fn handle(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

fn private_directory(path: &Path) -> io::Result<()> {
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
    let mut acl_storage = [0u32; 32];
    let acl = acl_storage.as_mut_ptr().cast::<ACL>();
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let security = PSECURITY_DESCRIPTOR(ptr::from_mut(&mut descriptor).cast());
    // Install the protected DACL during creation, before a shared output folder
    // could grant other users access to the render.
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
        InitializeAcl(acl, size_of_val(&acl_storage) as u32, ACL_REVISION)?;
        AddAccessAllowedAceEx(
            acl,
            ACL_REVISION,
            OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
            FILE_ALL_ACCESS.0,
            user.token.User.Sid,
        )?;
        InitializeSecurityDescriptor(security, 1)?;
        SetSecurityDescriptorDacl(security, true, Some(acl), false)?;
        SetSecurityDescriptorControl(security, SE_DACL_PROTECTED, SE_DACL_PROTECTED)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: security.0,
            ..Default::default()
        };
        CreateDirectoryW(&HSTRING::from(path), Some(&attributes))?;
    }
    Ok(())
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

fn delete(file: &File) {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let _ = unsafe {
        SetFileInformationByHandle(
            handle(file),
            FileDispositionInfo,
            ptr::from_ref(&info).cast(),
            size_of_val(&info) as u32,
        )
    };
}

fn rename(file: &File, target: &Path, replace: bool) -> io::Result<()> {
    let name = std::path::absolute(target)?
        .as_os_str()
        .encode_wide()
        .collect::<Vec<_>>();
    if name.len() > 32_767 || name.contains(&0) {
        return Err(io::Error::other("Invalid export destination"));
    }
    // FILE_RENAME_INFO ends with a variable-length UTF-16 name.
    let bytes = size_of_val(name.as_slice());
    let size = size_of::<FILE_RENAME_INFO>() + bytes;
    let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).Anonymous.ReplaceIfExists = replace;
        (*info).FileNameLength = bytes as u32;
        ptr::copy_nonoverlapping(
            name.as_ptr(),
            ptr::addr_of_mut!((*info).FileName).cast(),
            name.len(),
        );
        SetFileInformationByHandle(handle(file), FileRenameInfo, info.cast(), size as u32)?;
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
        self.same_owner(other) && self.protected == other.protected && self.acl() == other.acl()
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
        let mut flags = DACL_SECURITY_INFORMATION;
        if self.protected {
            flags |= PROTECTED_DACL_SECURITY_INFORMATION;
        }
        unsafe {
            SetSecurityInfo(
                handle(file),
                SE_FILE_OBJECT,
                flags,
                None,
                None,
                Some(self.dacl),
                None,
            )
            .ok()?;
        }
        if !self.matches(&Self::read(file)?) {
            return Err(io::Error::other(
                "Cannot preserve the existing file's access permissions",
            ));
        }
        Ok(())
    }
}

fn copy_permissions(path: &Path, expected: FILE_ID_INFO, replacement: &File) -> io::Result<()> {
    let original = File::options()
        .access_mode(READ_CONTROL.0 | FILE_READ_ATTRIBUTES.0 | FILE_WRITE_DATA.0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    check_type(&original, false)?;
    if id(&original)? != expected {
        return Err(io::Error::other(
            "Export destination changed during rendering",
        ));
    }
    if original.metadata()?.file_attributes() & FILE_ATTRIBUTE_ENCRYPTED.0 != 0 {
        return Err(io::Error::other(
            "Cannot safely replace an encrypted export",
        ));
    }
    Access::read(&original)?.apply(replacement)
}

struct Directory {
    file: File,
    owner: bool,
}

impl Drop for Directory {
    fn drop(&mut self) {
        if self.owner {
            delete(&self.file);
        }
    }
}

pub(super) struct Stage {
    path: PathBuf,
    pin: Option<File>,
    witness: File,
    directory: Directory,
    original: Option<FILE_ID_INFO>,
}

impl Stage {
    pub(super) fn create(parent: &Path, extension: &str) -> io::Result<Self> {
        if extension.is_empty() || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(changed());
        }
        let root = std::path::absolute(parent)?.join(format!(".cap-export-{}", Uuid::new_v4()));
        private_directory(&root)?;
        let file = File::options()
            .access_mode(FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0)
            .share_mode(PIN_SHARE)
            .custom_flags(OPEN_DIRECTORY)
            .open(&root)?;
        check_type(&file, true)?;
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

    pub(super) fn expect_original(&mut self, file: &File) -> io::Result<()> {
        self.original = Some(id(file)?);
        Ok(())
    }

    fn discard_render(&self) {
        if let Ok(file) = take_for_delete(&self.path, &self.witness, false) {
            delete(&file);
        }
    }

    pub(super) fn publish(mut self, destination: &Path, replace: bool) -> io::Result<()> {
        if !self.directory.owner || self.validate()? == 0 || self.original.is_some() != replace {
            return Err(changed());
        }
        // Keep a share-delete witness across the handoff. FFmpeg opens its
        // output without sharing DELETE, so the render pin cannot request it.
        drop(self.pin.take());
        let file = take_for_delete(&self.path, &self.witness, replace).inspect_err(|_| {
            if replace {
                self.discard_render();
            }
        })?;
        // ReplaceFileW reopens the render by name without sharing. Keep the
        // verified handle instead, including for cleanup after any DACL change.
        let result = self
            .original
            .map_or(Ok(()), |original| {
                copy_permissions(destination, original, &file)
            })
            .and_then(|()| rename(&file, destination, replace));
        if result.is_err() {
            delete(&file);
        }
        result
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
    use std::{fs, io::Write};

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
                let access = Access::read(&original).unwrap();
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
                        handle(&original),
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
        }
    }
}
