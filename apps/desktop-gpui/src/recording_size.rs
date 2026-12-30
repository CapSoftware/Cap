use std::{fs, io, path::Path};

pub fn bytes(path: &Path) -> io::Result<u64> {
    let meta = fs::metadata(path)?;
    if meta.is_file() {
        return Ok(meta.len());
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    Ok(fs::read_dir(path)?
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => bytes(&entry.path()).unwrap_or_default(),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn follows_a_linked_bundle_but_skips_links_inside_it() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("original.cap");
        let linked = root.path().join("linked.cap");
        fs::create_dir(&bundle).unwrap();
        fs::write(bundle.join("video.mp4"), [0; 32]).unwrap();
        symlink(bundle.join("video.mp4"), bundle.join("alias.mp4")).unwrap();
        symlink(&bundle, &linked).unwrap();
        assert_eq!(bytes(&linked).unwrap(), 32);
    }

    #[test]
    fn measures_each_bundle_independently_including_nested_media() {
        let root = tempfile::tempdir().unwrap();
        let studio = root.path().join("Studio.cap");
        let instant = root.path().join("Instant.cap");
        fs::create_dir_all(studio.join("content/segments")).unwrap();
        fs::create_dir(&instant).unwrap();
        fs::write(studio.join("recording-meta.json"), b"{}").unwrap();
        fs::write(studio.join("content/segments/video.mp4"), [0; 32]).unwrap();
        fs::write(instant.join("output.mp4"), [0; 12]).unwrap();
        assert_eq!(bytes(&studio).unwrap(), 34);
        assert_eq!(bytes(&instant).unwrap(), 12);
        fs::remove_dir_all(&instant).unwrap();
        assert_eq!(bytes(&instant).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
