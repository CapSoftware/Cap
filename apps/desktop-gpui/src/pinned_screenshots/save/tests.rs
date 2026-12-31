use super::*;

#[cfg(unix)]
#[test]
fn a_new_pin_save_respects_creation_permissions_and_the_source() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let reference = dir.path().join("reference.png");
    let destination = dir.path().join("destination.png");
    fs::write(&source, b"image").unwrap();
    fs::write(&reference, b"").unwrap();
    let default_mode = reference.metadata().unwrap().permissions().mode() & 0o777;

    for source_mode in [0o666, 0o644, 0o600] {
        fs::set_permissions(&source, fs::Permissions::from_mode(source_mode)).unwrap();
        save_pinned_image(&source, &destination).unwrap();
        assert_eq!(
            destination.metadata().unwrap().permissions().mode() & 0o777,
            source_mode & default_mode
        );
        fs::remove_file(&destination).unwrap();
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn saving_a_pin_creates_and_replaces_a_file_without_changing_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("保存.png");
    fs::write(&source, b"new").unwrap();
    save_pinned_image(&source, &destination).unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"new");
    fs::write(&destination, b"previous image").unwrap();
    save_pinned_image(&source, &destination).unwrap();
    assert_eq!(fs::read(&destination).unwrap(), b"new");
    assert_eq!(fs::read(&source).unwrap(), b"new");
}

#[test]
fn saving_a_pin_keeps_a_replacement_made_during_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    let other = dir.path().join("other.png");
    fs::write(&source, b"new").unwrap();
    fs::write(&destination, b"old").unwrap();
    fs::write(&other, b"newer image").unwrap();
    let result = save_pinned_image_with(&source, &destination, |parent, existing| {
        let staged = stage_pinned_image(&source, parent, existing)?;
        fs::rename(&other, &destination)?;
        Ok(staged)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&destination).unwrap(), b"newer image");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn a_failed_pin_copy_leaves_the_existing_image_intact() {
    use std::io::Write as _;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    std::fs::write(&source, b"new image").unwrap();
    std::fs::write(&destination, b"previous image").unwrap();

    let result = save_pinned_image_with(&source, &destination, |parent, _| {
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(b"new")?;
        Err(std::io::ErrorKind::StorageFull.into())
    });

    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::StorageFull);
    assert_eq!(std::fs::read(&destination).unwrap(), b"previous image");
    assert_eq!(std::fs::read(&source).unwrap(), b"new image");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn saving_a_pin_does_not_overwrite_a_file_created_during_the_copy() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    std::fs::write(&source, b"image").unwrap();

    let result = save_pinned_image_with(&source, &destination, |parent, existing| {
        let staged = stage_pinned_image(&source, parent, existing)?;
        std::fs::write(&destination, b"other image")?;
        Ok(staged)
    });

    assert!(result.is_err());
    assert_eq!(std::fs::read(&destination).unwrap(), b"other image");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn saving_a_pin_follows_the_destination_link_and_keeps_private_permissions() {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    let link = dir.path().join("link.png");
    std::fs::write(&source, b"image").unwrap();
    std::fs::write(&destination, b"previous").unwrap();
    std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&destination, &link).unwrap();

    save_pinned_image(&source, &link).unwrap();

    assert!(link.is_symlink());
    assert_eq!(std::fs::read(&destination).unwrap(), b"image");
    assert_eq!(
        destination.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(unix)]
#[test]
fn saving_a_pin_respects_permissions_changed_during_the_copy() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    fs::write(&source, b"new").unwrap();
    fs::write(&destination, b"old").unwrap();
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o644)).unwrap();
    let result = save_pinned_image_with(&source, &destination, |parent, existing| {
        let staged = stage_pinned_image(&source, parent, existing)?;
        fs::set_permissions(&destination, fs::Permissions::from_mode(0o600))?;
        Ok(staged)
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&destination).unwrap(), b"old");
    assert_eq!(
        destination.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[cfg(target_os = "macos")]
#[test]
fn saving_a_pin_preserves_an_explicit_read_denial() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    fs::write(&source, b"new").unwrap();
    fs::write(&destination, b"old").unwrap();
    let chmod = |args: &[&str]| {
        assert!(
            std::process::Command::new("/bin/chmod")
                .args(args)
                .arg(&destination)
                .status()
                .unwrap()
                .success()
        );
    };
    chmod(&["+a", "everyone deny read"]);
    assert_eq!(
        fs::read(&destination).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    save_pinned_image(&source, &destination).unwrap();
    assert_eq!(
        fs::read(&destination).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    chmod(&["-N"]);
    assert_eq!(fs::read(&destination).unwrap(), b"new");
}

#[cfg(target_os = "linux")]
#[test]
fn saving_a_pin_keeps_a_named_user_denial_even_on_a_world_readable_file() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.png");
    let destination = dir.path().join("destination.png");
    fs::write(&source, b"new").unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o644)).unwrap();
    let target = fs::File::create(&destination).unwrap();
    // Linux POSIX ACL xattr v2: owner, denied user, group, mask and other.
    let mut rules = 2u32.to_le_bytes().to_vec();
    for (tag, rights, id) in [
        (1u16, 6u16, u32::MAX),
        (2, 0, 65534),
        (4, 4, u32::MAX),
        (16, 4, u32::MAX),
        (32, 4, u32::MAX),
    ] {
        rules.extend(tag.to_le_bytes());
        rules.extend(rights.to_le_bytes());
        rules.extend(id.to_le_bytes());
    }
    if let Err(error) = acl::apply(&target, Some(&rules)) {
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        return;
    }
    assert_eq!(acl::read(&target).unwrap(), Some(rules.clone()));
    save_pinned_image(&source, &destination).unwrap();
    let saved = fs::File::open(&destination).unwrap();
    assert_eq!(acl::read(&saved).unwrap(), Some(rules));
    assert_eq!(fs::read(&destination).unwrap(), b"new");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}
