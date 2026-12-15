use super::{FileSnapshot, RelocatableReader, is_link};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    path::Path,
};

const MAX_RANGES: usize = 64;
const MAX_PROBE_BYTES: u64 = 4 * 1024 * 1024;

pub struct InputReadProof {
    snapshot: FileSnapshot,
    ranges: Vec<Range<u64>>,
    digest: blake3::Hash,
}

#[derive(Default)]
pub(crate) struct InputReads {
    ranges: Vec<Range<u64>>,
    hasher: blake3::Hasher,
    read_bytes: u64,
}

impl InputReads {
    pub(crate) fn record(&mut self, start: u64, data: &[u8], length: u64) -> bool {
        self.read_bytes += data.len() as u64;
        if self.read_bytes > length + MAX_PROBE_BYTES {
            return false;
        }
        let end = start + data.len() as u64;
        if let Some(last) = self.ranges.last_mut().filter(|last| last.end == start) {
            last.end = end;
        } else {
            if self.ranges.len() == MAX_RANGES {
                return false;
            }
            self.ranges.push(start..end);
        }
        self.hasher.update(data);
        true
    }

    pub(crate) fn finish(self, source: &RelocatableReader) -> Option<InputReadProof> {
        // FFmpeg can probe a file out of order and then seek back. Reproduce every
        // read in order, but only trust a transcript covering the whole file.
        let mut sorted = self.ranges.clone();
        sorted.sort_unstable_by_key(|r| r.start);
        let mut covered = 0;
        for range in sorted {
            if range.start > covered {
                return None;
            }
            covered = covered.max(range.end);
        }
        if covered == 0 || covered != source.len() {
            return None;
        }
        Some(InputReadProof {
            snapshot: source.snapshot,
            ranges: self.ranges,
            digest: self.hasher.finalize(),
        })
    }
}

impl InputReadProof {
    pub fn matches(&self, path: &Path, cancelled: impl Fn() -> bool) -> bool {
        self.verify(path, cancelled).unwrap_or(false)
    }

    fn verify(&self, path: &Path, cancelled: impl Fn() -> bool) -> io::Result<bool> {
        let open = || -> io::Result<File> {
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_file() || is_link(&meta) {
                return Err(io::Error::other("Expected a regular audio source"));
            }
            let mut options = File::options();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                use windows::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
                options.share_mode(FILE_SHARE_READ.0 | FILE_SHARE_DELETE.0);
            }
            let file = options.open(path)?;
            self.snapshot.validate(&file)?;
            Ok(file)
        };
        if cancelled() {
            return Ok(false);
        }
        let mut file = open()?;
        #[cfg(unix)]
        let before = change_time(&file)?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        for range in &self.ranges {
            file.seek(SeekFrom::Start(range.start))?;
            let mut remaining = range.end - range.start;
            while remaining > 0 {
                if cancelled() {
                    return Ok(false);
                }
                let count = remaining.min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..count])?;
                hasher.update(&buffer[..count]);
                remaining -= count as u64;
            }
        }
        #[cfg(unix)]
        if change_time(&file)? != before {
            return Ok(false);
        }
        Ok(!cancelled() && hasher.finalize() == self.digest && open().is_ok())
    }
}

#[cfg(unix)]
fn change_time(file: &File) -> io::Result<(i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.ctime(), meta.ctime_nsec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RelocatableSource;
    use std::{cell::Cell, io::Write};

    #[test]
    fn a_tail_probe_and_sequential_reads_must_cover_every_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.ogg");
        fs::write(&path, b"abcdefghij").unwrap();
        let source = RelocatableSource::new(dir.path().to_owned()).unwrap();
        let reader = source.reader(Path::new("track.ogg")).unwrap();
        for tail in [b"ij", b"jk"] {
            let mut reads = InputReads::default();
            assert!(reads.record(0, b"abc", reader.len()));
            assert!(reads.record(8, tail, reader.len()));
            assert!(reads.record(3, b"defghij", reader.len()));
            let proof = reads.finish(&reader).unwrap();
            assert_eq!(proof.matches(&path, || false), tail == b"ij");
        }
        let mut missing = InputReads::default();
        assert!(missing.record(0, b"abc", reader.len()));
        assert!(missing.record(0, b"abc", reader.len()));
        assert!(missing.record(6, b"ghij", reader.len()));
        assert!(missing.finish(&reader).is_none());

        let mut probes = InputReads::default();
        for _ in 0..MAX_RANGES {
            assert!(probes.record(0, b"abcd", reader.len()));
        }
        assert!(!probes.record(0, b"abcd", reader.len()));
    }

    #[test]
    fn changed_bytes_even_with_original_size_and_mtime_reject_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.ogg");
        let data = vec![42; 160_000];
        fs::write(&path, &data).unwrap();
        let source = RelocatableSource::new(dir.path().to_owned()).unwrap();
        let reader = source.reader(Path::new("track.ogg")).unwrap();
        let mut reads = InputReads::default();
        assert!(reads.record(0, &data, reader.len()));
        let proof = reads.finish(&reader).unwrap();
        let checks = Cell::new(0);
        assert!(!proof.matches(&path, || {
            checks.set(checks.get() + 1);
            checks.get() == 3
        }));
        assert!(proof.matches(&path, || false));

        #[cfg(unix)]
        {
            let link = dir.path().join("link.ogg");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(!proof.matches(&link, || false));
        }

        let mut file = File::options().write(true).open(&path).unwrap();
        file.seek(SeekFrom::End(-1)).unwrap();
        file.write_all(&[0]).unwrap();
        file.set_modified(proof.snapshot.modified).unwrap();
        drop(file);
        proof
            .snapshot
            .validate(&File::open(&path).unwrap())
            .unwrap();
        assert!(!proof.matches(&path, || false));
        fs::rename(&path, dir.path().join("old.ogg")).unwrap();
        fs::write(&path, data).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(proof.snapshot.modified)
            .unwrap();
        assert!(!proof.matches(&path, || false));
    }
}
