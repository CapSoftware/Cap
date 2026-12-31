use std::{fs::File, io, os::windows::io::FromRawHandle};

use ::windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_DELETE_ON_CLOSE, FILE_NON_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
        },
    },
    Win32::{
        Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING},
        Storage::FileSystem::{
            DELETE, FILE_ATTRIBUTE_NORMAL, FILE_READ_ATTRIBUTES, FILE_SHARE_MODE, READ_CONTROL,
            SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
    core::PWSTR,
};
use uuid::Uuid;

use super::handle;

pub(super) fn template(parent: &File) -> io::Result<File> {
    // A rename on the same volume keeps the render's private ACL. Let Windows
    // compute the ordinary child ACL with the caller's actual token instead.
    let mut name: Vec<_> = format!(".cap-inheritance-{}.tmp", Uuid::new_v4())
        .encode_utf16()
        .collect();
    let length = size_of_val(name.as_slice()) as u16;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: PWSTR(name.as_mut_ptr()),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: handle(parent),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut child = HANDLE::default();
    let mut status = IO_STATUS_BLOCK::default();
    unsafe {
        let result = NtCreateFile(
            &mut child,
            DELETE | READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut status,
            None,
            FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_MODE(0),
            FILE_CREATE,
            FILE_NON_DIRECTORY_FILE
                | FILE_OPEN_REPARSE_POINT
                | FILE_SYNCHRONOUS_IO_NONALERT
                | FILE_DELETE_ON_CLOSE,
            None,
            0,
        );
        if result.is_err() {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(result) as i32
            ));
        }
        Ok(File::from_raw_handle(child.0))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Access, OPEN_DIRECTORY, Stage, with_current_user};
    use super::*;
    use ::windows::Win32::{
        Security::{
            ACL, ACL_REVISION, AddAccessAllowedAceEx, AddAccessDeniedAceEx,
            Authorization::{SE_FILE_OBJECT, SetSecurityInfo},
            CONTAINER_INHERIT_ACE, CreateWellKnownSid, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE,
            InitializeAcl, OBJECT_INHERIT_ACE, PROTECTED_DACL_SECURITY_INFORMATION, PSID,
            SECURITY_MAX_SID_SIZE, WinLocalServiceSid,
        },
        Storage::FileSystem::{FILE_ALL_ACCESS, FILE_READ_DATA, FILE_TRAVERSE, WRITE_DAC},
    };
    use std::{
        fs,
        os::windows::fs::OpenOptionsExt,
        path::{Path, PathBuf},
    };

    fn directory(path: &Path) -> File {
        File::options()
            .access_mode((FILE_TRAVERSE | READ_CONTROL | WRITE_DAC | FILE_READ_ATTRIBUTES).0)
            .custom_flags(OPEN_DIRECTORY)
            .open(path)
            .unwrap()
    }

    fn file_access(path: &Path) -> Access {
        let file = File::options()
            .access_mode((READ_CONTROL | FILE_READ_ATTRIBUTES).0)
            .open(path)
            .unwrap();
        Access::read(&file).unwrap()
    }

    fn check_publication(root: &Path, parent: &File) -> (PathBuf, PathBuf) {
        let ordinary = root.join("ordinary.mp4");
        fs::write(&ordinary, b"ordinary").unwrap();
        let expected = file_access(&ordinary);
        let probe = template(parent).unwrap();
        assert!(expected.matches(&Access::read(&probe).unwrap()));
        drop(probe);
        assert_eq!(fs::read_dir(root).unwrap().count(), 1);
        let stage = Stage::create(root, "mp4").unwrap();
        fs::write(stage.path(), b"export").unwrap();
        let output = root.join("export.mp4");
        stage.publish(&output, false).unwrap();
        assert!(expected.matches(&file_access(&output)));
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
        (ordinary, output)
    }

    fn file_only_rule(parent: &File, deny: bool) {
        with_current_user(|user| unsafe {
            let mut storage = [0u32; 64];
            let acl = storage.as_mut_ptr().cast::<ACL>();
            InitializeAcl(acl, size_of_val(&storage) as u32, ACL_REVISION)?;
            let files = OBJECT_INHERIT_ACE | INHERIT_ONLY_ACE;
            if deny {
                AddAccessDeniedAceEx(acl, ACL_REVISION, files, FILE_READ_DATA.0, user)?;
            } else {
                let mut sid = [0u32; SECURITY_MAX_SID_SIZE as usize / size_of::<u32>()];
                let mut size = size_of_val(&sid) as u32;
                let service = PSID(sid.as_mut_ptr().cast());
                CreateWellKnownSid(WinLocalServiceSid, None, Some(service), &mut size)?;
                AddAccessAllowedAceEx(acl, ACL_REVISION, files, FILE_READ_DATA.0, service)?;
            }
            AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE,
                FILE_ALL_ACCESS.0,
                user,
            )?;
            SetSecurityInfo(
                handle(parent),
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
    }

    #[test]
    fn new_export_matches_an_ordinary_sibling_and_leaves_no_template() {
        let root = tempfile::tempdir().unwrap();
        let (_, output) = check_publication(root.path(), &directory(root.path()));
        assert_eq!(fs::read(output).unwrap(), b"export");
    }

    #[test]
    fn new_export_honors_a_files_only_read_denial() {
        let root = tempfile::tempdir().unwrap();
        let parent = directory(root.path());
        file_only_rule(&parent, true);
        let (ordinary, output) = check_publication(root.path(), &parent);
        for path in [ordinary, output] {
            assert_eq!(
                File::open(path).unwrap_err().kind(),
                io::ErrorKind::PermissionDenied
            );
        }
    }

    #[test]
    fn new_export_keeps_an_additional_inherited_grant() {
        let root = tempfile::tempdir().unwrap();
        let parent = directory(root.path());
        file_only_rule(&parent, false);
        let (_, output) = check_publication(root.path(), &parent);
        let access = file_access(&output);
        assert_eq!(unsafe { (*access.dacl).AceCount }, 2);
        assert_eq!(fs::read(output).unwrap(), b"export");
    }
}
