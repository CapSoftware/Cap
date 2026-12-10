use std::{fs::File, io, mem::offset_of, ptr};

use ::windows::Win32::{
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, CONTAINER_INHERIT_ACE, EqualSid, GetAce, GetLengthSid,
        IsValidAcl, OBJECT_INHERIT_ACE,
    },
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
};

use super::{Access, changed, with_current_user};

pub(super) fn verify(file: &File) -> io::Result<()> {
    let access = Access::read(file)?;
    with_current_user(|sid| unsafe {
        if !access.protected || !IsValidAcl(access.dacl).as_bool() || (*access.dacl).AceCount != 1 {
            return Err(changed());
        }
        if EqualSid(access.owner, sid).is_err() {
            return Err(changed());
        }
        let mut ace = ptr::null_mut();
        GetAce(access.dacl, 0, &mut ace)?;
        let header = &*ace.cast::<ACE_HEADER>();
        let sid_offset = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
        let sid_len = GetLengthSid(sid) as usize;
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
            || u32::from(header.AceFlags) != (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE).0
            || usize::from(header.AceSize) != sid_offset + sid_len
            || (*ace.cast::<ACCESS_ALLOWED_ACE>()).Mask != FILE_ALL_ACCESS.0
        {
            return Err(changed());
        }
        // SidStart is the first DWORD of a variable-length SID in this ACE.
        let granted = std::slice::from_raw_parts(ace.cast::<u8>().add(sid_offset), sid_len);
        let expected = std::slice::from_raw_parts(sid.0.cast::<u8>(), sid_len);
        if granted != expected {
            return Err(changed());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::Stage;
    use super::verify;
    use std::fs;

    #[test]
    fn accepts_the_private_directory_on_its_pinned_handle() {
        let root = tempfile::tempdir().unwrap();
        let stage = Stage::create(root.path(), "mp4").unwrap();
        verify(&stage.pins.directory.file).unwrap();
        assert!(stage.path().is_file());
        drop(stage);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    #[test]
    fn refuses_to_adopt_a_substituted_directory_even_when_empty() {
        for populated in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let original = root.path().join("original");
            let mut replacement = None;
            let result = Stage::create_with(root.path(), "mp4", |path| {
                fs::rename(path, &original).unwrap();
                fs::create_dir(path).unwrap();
                if populated {
                    fs::write(path.join("keep"), b"unrelated").unwrap();
                }
                replacement = Some(path.to_owned());
            });
            assert!(result.is_err());
            let replacement = replacement.unwrap();
            assert!(replacement.is_dir());
            assert!(!replacement.join("render.mp4").exists());
            assert_eq!(
                fs::read_dir(&replacement).unwrap().count(),
                usize::from(populated)
            );
            if populated {
                assert_eq!(fs::read(replacement.join("keep")).unwrap(), b"unrelated");
            }
            assert!(original.is_dir());
        }
    }

    #[test]
    fn rejects_a_protected_grant_that_will_not_secure_child_files() {
        use super::super::{Access, FILE_ALL_ACCESS, OPEN_DIRECTORY, handle, private_directory};
        use ::windows::Win32::Security::{
            ACL, ACL_REVISION, AddAccessAllowedAceEx,
            Authorization::{SE_FILE_OBJECT, SetSecurityInfo},
            DACL_SECURITY_INFORMATION, InitializeAcl, PROTECTED_DACL_SECURITY_INFORMATION,
        };
        use std::os::windows::fs::OpenOptionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("replacement");
        private_directory(&path).unwrap();
        let file = fs::File::options()
            .access_mode(FILE_ALL_ACCESS.0)
            .custom_flags(OPEN_DIRECTORY)
            .open(path)
            .unwrap();
        let access = Access::read(&file).unwrap();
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
                handle(&file),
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
        assert!(Access::read(&file).unwrap().protected);
        assert!(verify(&file).is_err());
    }
}
