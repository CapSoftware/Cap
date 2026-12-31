use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

fn component_len(name: &std::ffi::OsStr) -> usize {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        name.encode_wide().count()
    }
    #[cfg(not(windows))]
    {
        name.len()
    }
}

fn copy_path(source: &Path, number: u64) -> PathBuf {
    copy_path_with_limit(source, number, component_len)
}

fn copy_path_with_limit(
    source: &Path,
    number: u64,
    component_len: impl Fn(&std::ffi::OsStr) -> usize,
) -> PathBuf {
    let mut suffix = OsString::from(" copy");
    if number > 1 {
        suffix.push(format!(" {number}"));
    }
    if let Some(extension) = source.extension() {
        suffix.push(".");
        suffix.push(extension);
    }
    let stem = source.file_stem().unwrap_or_default();
    let available = 255usize.saturating_sub(component_len(&suffix));
    let mut name = if component_len(stem) > available {
        let mut stem = stem.to_string_lossy().into_owned();
        while component_len(stem.as_ref()) > available && stem.pop().is_some() {}
        OsString::from(stem)
    } else {
        stem.to_os_string()
    };
    name.push(suffix);
    source.with_file_name(name)
}

pub fn duplicate_file(source: &Path) -> Result<PathBuf, String> {
    duplicate(source).map_err(|error| format!("Failed to copy file: {error}"))
}

fn duplicate(source: &Path) -> io::Result<PathBuf> {
    let mut input = File::open(source)?;
    if !input.metadata()?.is_file() {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "only files can be copied",
        ));
    }
    let mut number = 1;
    loop {
        let destination = copy_path(source, number);
        let open = |path: &Path| OpenOptions::new().write(true).create_new(true).open(path);
        let result = open(&destination);
        #[cfg(windows)]
        let (destination, result) = if result
            .as_ref()
            .is_err_and(|err| matches!(err.raw_os_error(), Some(123 | 206)))
            && destination.file_name().is_some_and(|name| name.len() > 255)
        {
            let shorter = copy_path_with_limit(source, number, std::ffi::OsStr::len);
            let retry = open(&shorter);
            (shorter, retry)
        } else {
            (destination, result)
        };
        match result {
            Ok(mut output) => {
                if let Err(error) = io::copy(&mut input, &mut output) {
                    drop(output);
                    let _ = std::fs::remove_file(&destination);
                    return Err(error);
                }
                return Ok(destination);
            }
            // Windows reports a directory already at the name as access denied.
            Err(error)
                if error.kind() == ErrorKind::AlreadyExists
                    || (error.kind() == ErrorKind::PermissionDenied && destination.is_dir()) =>
            {
                number += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_names_preserve_extensions() {
        for (source, expected) in [
            ("video.mp4", "video copy.mp4"),
            ("video.final.mp4", "video.final copy.mp4"),
            ("recording", "recording copy"),
            (".hidden", ".hidden copy"),
            ("日本語.png", "日本語 copy.png"),
            ("video copy.mp4", "video copy copy.mp4"),
        ] {
            assert_eq!(copy_path(Path::new(source), 1), Path::new(expected));
        }
        assert_eq!(
            copy_path(Path::new("/output/video.mp4"), 2),
            Path::new("/output/video copy 2.mp4")
        );
    }

    #[test]
    fn copy_suffix_fits_a_byte_limited_share() {
        let source = PathBuf::from(format!("{}.mp4", "日".repeat(83)));
        let copy = copy_path_with_limit(&source, 1, std::ffi::OsStr::len);
        assert_eq!(copy, PathBuf::from(format!("{} copy.mp4", "日".repeat(82))));
    }

    #[cfg(windows)]
    #[test]
    fn copy_suffix_fits_when_unicode_uses_more_bytes_than_windows_units() {
        for stem in ["日".repeat(90), "😀".repeat(123)] {
            let source = PathBuf::from(format!("{stem}.mp4"));
            assert_eq!(
                copy_path(&source, 1),
                PathBuf::from(format!("{stem} copy.mp4"))
            );
        }
    }

    #[test]
    fn copies_of_the_longest_names_still_fit() {
        let dir = tempfile::tempdir().unwrap();
        for stem in ["a".repeat(251), "日".repeat(83)] {
            let source = dir.path().join(format!("{stem}.mp4"));
            std::fs::write(&source, b"frames").unwrap();
            let first = duplicate_file(&source).unwrap();
            let second = duplicate_file(&source).unwrap();
            for (copy, suffix) in [(first, " copy.mp4"), (second, " copy 2.mp4")] {
                let name = copy.file_name().unwrap().to_str().unwrap();
                assert!(component_len(name.as_ref()) <= 255, "{name}");
                assert!(name.ends_with(suffix), "{name}");
                assert_eq!(std::fs::read(copy).unwrap(), b"frames");
            }
        }
    }

    #[test]
    fn existing_copies_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("video.final.mp4");
        std::fs::write(&source, b"original").unwrap();
        std::fs::write(dir.path().join("video.final copy.mp4"), b"first").unwrap();
        std::fs::create_dir(dir.path().join("video.final copy 2.mp4")).unwrap();
        let copy = duplicate_file(&source).unwrap();
        assert_eq!(copy, dir.path().join("video.final copy 3.mp4"));
        assert_eq!(std::fs::read(copy).unwrap(), b"original");
        assert_eq!(
            std::fs::read(dir.path().join("video.final copy.mp4")).unwrap(),
            b"first"
        );
        assert_eq!(std::fs::read(source).unwrap(), b"original");
        assert!(dir.path().join("video.final copy 2.mp4").is_dir());
    }

    #[test]
    fn concurrent_copies_get_distinct_names() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("screenshot.png");
        std::fs::write(&source, b"pixels").unwrap();
        let copies = std::thread::scope(|scope| {
            let first = scope.spawn(|| duplicate_file(&source).unwrap());
            let second = scope.spawn(|| duplicate_file(&source).unwrap());
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_ne!(copies[0], copies[1]);
        for copy in copies {
            assert_eq!(std::fs::read(copy).unwrap(), b"pixels");
        }
    }

    #[test]
    fn missing_files_and_project_directories_fail_without_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            duplicate_file(&dir.path().join("missing.mp4"))
                .unwrap_err()
                .starts_with("Failed to copy file:")
        );
        let project = dir.path().join("recording.cap");
        std::fs::create_dir(&project).unwrap();
        assert!(duplicate_file(&project).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
