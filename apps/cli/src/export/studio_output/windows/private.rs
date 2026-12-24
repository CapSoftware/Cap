use std::{fs::File, io};

use ::windows::Win32::{
    Security::{CONTAINER_INHERIT_ACE, EqualSid, GetLengthSid, OBJECT_INHERIT_ACE},
    Storage::FileSystem::FILE_ALL_ACCESS,
    System::SystemServices::ACCESS_ALLOWED_ACE_TYPE,
};

use super::{Access, Ace, changed, split_ace, with_current_user};

fn grants_private_access(ace: &Ace<'_>, sid: &[u8]) -> bool {
    u32::from(ace.kind) == ACCESS_ALLOWED_ACE_TYPE
        && u32::from(ace.flags) == (OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE).0
        && ace.body.strip_prefix(&FILE_ALL_ACCESS.0.to_le_bytes()) == Some(sid)
}

pub(super) fn verify(file: &File) -> io::Result<()> {
    let access = Access::read(file)?;
    let (1, entries) = access.ace_data()? else {
        return Err(changed());
    };
    let (ace, _) = split_ace(entries)?;
    with_current_user(|sid| {
        if !access.protected || unsafe { EqualSid(access.owner, sid) }.is_err() {
            return Err(changed());
        }
        let expected =
            unsafe { std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize) };
        if !grants_private_access(&ace, expected) {
            return Err(changed());
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::super::Stage;
    use super::{FILE_ALL_ACCESS, grants_private_access, split_ace, verify};
    use std::fs;

    #[test]
    fn private_grant_requires_the_exact_mask_and_sid() {
        let sid = [1, 2, 3, 4];
        let mut entry = [0, 3, 12, 0, 0, 0, 0, 0, 1, 2, 3, 4];
        entry[4..8].copy_from_slice(&FILE_ALL_ACCESS.0.to_le_bytes());
        let valid = |bytes: &[u8]| grants_private_access(&split_ace(bytes).unwrap().0, &sid);
        assert!(valid(&entry));
        for index in [0, 1, 4, 7, 8, 11] {
            let mut changed = entry;
            changed[index] ^= 1;
            assert!(!valid(&changed));
        }
        for size in [4, 8, 16] {
            let mut resized = entry.to_vec();
            resized[2] = size;
            resized.resize(usize::from(size), 0);
            assert!(!valid(&resized));
        }
    }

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
