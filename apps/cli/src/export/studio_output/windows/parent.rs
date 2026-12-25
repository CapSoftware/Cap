use std::{
    ffi::OsString,
    fs::File,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::FromRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};

use ::windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
            FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation,
            NtOpenFile, NtSetInformationFile,
        },
    },
    Win32::{
        Foundation::{
            HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            DELETE, FILE_ACCESS_RIGHTS, FILE_FLAG_BACKUP_SEMANTICS, FILE_NAME_NORMALIZED,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_TRAVERSE, FILE_WRITE_DATA, GETFINALPATHNAMEBYHANDLE_FLAGS,
            GetFinalPathNameByHandleW, READ_CONTROL, SYNCHRONIZE, VOLUME_NAME_GUID,
        },
        System::IO::IO_STATUS_BLOCK,
    },
    core::PWSTR,
};

use super::{OPEN_DIRECTORY, PIN_SHARE, changed, check_type, handle, id};

fn checked(status: NTSTATUS) -> io::Result<()> {
    if status.is_err() {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    Ok(())
}

fn leaf(path: &Path) -> io::Result<Vec<u16>> {
    let name: Vec<_> = path
        .file_name()
        .ok_or_else(changed)?
        .encode_wide()
        .collect();
    if name.len() > 32_767 || name.contains(&0) || name.contains(&u16::from(b':')) {
        return Err(io::Error::other("Invalid export file name"));
    }
    Ok(name)
}

fn resolved_path(file: &File, flags: GETFINALPATHNAMEBYHANDLE_FLAGS) -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 32_768];
    let length = unsafe { GetFinalPathNameByHandleW(handle(file), &mut buffer, flags) } as usize;
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= buffer.len() {
        return Err(io::Error::other("Export directory path is too long"));
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length])))
}

pub(super) fn recovery_path(file: &File, backup: &Path) -> PathBuf {
    resolved_path(file, FILE_NAME_NORMALIZED).unwrap_or_else(|_| backup.to_owned())
}

pub(super) struct EncoderRoot {
    pub(super) path: PathBuf,
    _pins: Vec<File>,
}

impl EncoderRoot {
    pub(super) fn pin(path: &Path) -> io::Result<Self> {
        let resolved = open_directory(path, FILE_FLAG_BACKUP_SEMANTICS.0)?;
        let path = resolved_path(&resolved, VOLUME_NAME_GUID).or_else(|error| {
            let unc = resolved_path(&resolved, FILE_NAME_NORMALIZED)?;
            if let Some(Component::Prefix(prefix)) = unc.components().next()
                && matches!(prefix.kind(), Prefix::VerbatimUNC(..))
            {
                return Ok(unc);
            }
            Err(error)
        })?;

        // Encoders reopen this name, including during faststart. A final path
        // alone would still let another process move one of its ancestors.
        let mut pins = Vec::new();
        let ancestors: Vec<_> = path.ancestors().collect();
        for ancestor in ancestors.into_iter().rev() {
            if ancestor.file_name().is_some() {
                pins.push(open_directory(ancestor, OPEN_DIRECTORY)?);
            }
        }
        if let Some(parent) = pins.last()
            && id(parent)? != id(&resolved)?
        {
            return Err(changed());
        }
        Ok(Self { path, _pins: pins })
    }
}

fn open_directory(path: &Path, flags: u32) -> io::Result<File> {
    let file = File::options()
        .access_mode((FILE_TRAVERSE | FILE_READ_ATTRIBUTES).0)
        .share_mode(PIN_SHARE)
        .custom_flags(flags)
        .open(path)?;
    check_type(&file, true)?;
    Ok(file)
}

pub(super) struct Parent(File);

impl Parent {
    pub(super) fn as_file(&self) -> &File {
        &self.0
    }

    pub(super) fn pin(destination: &Path) -> io::Result<Self> {
        open_directory(
            destination.parent().ok_or_else(changed)?,
            FILE_FLAG_BACKUP_SEMANTICS.0,
        )
        .map(Self)
    }

    pub(super) fn check_current(&self, destination: &Path) -> io::Result<()> {
        if id(self.as_file())? != id(Self::pin(destination)?.as_file())? {
            return Err(io::Error::other("Export destination directory changed"));
        }
        Ok(())
    }

    fn open(
        &self,
        path: &Path,
        directory: bool,
        access: FILE_ACCESS_RIGHTS,
        share: FILE_SHARE_MODE,
    ) -> io::Result<File> {
        let mut name = leaf(path)?;
        let length = size_of_val(name.as_slice()) as u16;
        let name = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: PWSTR(name.as_mut_ptr()),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: handle(self.as_file()),
            ObjectName: &name,
            Attributes: OBJ_CASE_INSENSITIVE,
            ..Default::default()
        };
        let kind = if directory {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        let mut child = HANDLE::default();
        let mut status = IO_STATUS_BLOCK::default();
        let file = unsafe {
            checked(NtOpenFile(
                &mut child,
                (access | SYNCHRONIZE).0,
                &attributes,
                &mut status,
                share.0,
                (kind | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT).0,
            ))?;
            File::from_raw_handle(child.0)
        };
        check_type(&file, directory)?;
        Ok(file)
    }

    pub(super) fn original(&self, path: &Path) -> io::Result<File> {
        self.open(
            path,
            false,
            DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | FILE_WRITE_DATA,
            FILE_SHARE_READ,
        )
    }

    pub(super) fn verify(&self, path: &Path, expected: &File, directory: bool) -> io::Result<()> {
        let actual = self.open(
            path,
            directory,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
        )?;
        if id(&actual)? != id(expected)? {
            return Err(changed());
        }
        Ok(())
    }

    // A junction may change between backup and publish. Give the kernel only
    // the pinned parent and a single leaf, including when restoring a backup.
    pub(super) fn rename_exclusive(&self, file: &File, target: &Path) -> io::Result<()> {
        let name = leaf(target)?;
        let bytes = size_of_val(name.as_slice());
        let size = size_of::<FILE_RENAME_INFORMATION>() + bytes;
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        let mut status = IO_STATUS_BLOCK::default();
        unsafe {
            (*info).Anonymous.ReplaceIfExists = false;
            (*info).RootDirectory = handle(self.as_file());
            (*info).FileNameLength = bytes as u32;
            ptr::copy_nonoverlapping(
                name.as_ptr(),
                ptr::addr_of_mut!((*info).FileName).cast(),
                name.len(),
            );
            checked(NtSetInformationFile(
                handle(file),
                &mut status,
                info.cast(),
                size as u32,
                FileRenameInformation,
            ))
        }
    }
}
