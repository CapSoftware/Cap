//! Protected recording's writer makes each segment it closes durable before
//! it takes more input, so on a disk slower than the recording it waits for
//! the disk itself. Its small read-ahead then fills and the parent drops
//! frames, as the in-app writer does, instead of the writer running ahead and
//! leaving Stop to wait for everything it buffered.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use cap_muxer_protocol::StartParams;

use crate::heartbeat::Heartbeat;

/// Closed segments are looked for at most this often: one file check, cheap
/// on a network volume, against segments that close every second or two.
const CHECK_EVERY: Duration = Duration::from_millis(500);

pub(crate) struct SegmentSync {
    directory: PathBuf,
    pattern: String,
    next: u32,
    checked_at: Option<Instant>,
}

impl SegmentSync {
    /// `None` when the segment names cannot be told from the pattern.
    pub(crate) fn new(params: &StartParams) -> Option<Self> {
        segment_name(&params.media_segment_pattern, 1)?;
        Some(Self {
            directory: PathBuf::from(&params.output_directory),
            pattern: params.media_segment_pattern.clone(),
            next: 1,
            checked_at: None,
        })
    }

    /// Makes every newly closed segment durable; `now` skips the wait between
    /// checks (at finish). Only a full disk is an error; see `settle`.
    pub(crate) fn poll(
        &mut self,
        heartbeat: &Option<Arc<Heartbeat>>,
        now: bool,
    ) -> std::io::Result<()> {
        if !now && self.checked_at.is_some_and(|at| at.elapsed() < CHECK_EVERY) {
            return Ok(());
        }
        self.checked_at = Some(Instant::now());
        while let Some(name) = segment_name(&self.pattern, self.next) {
            let path = self.directory.join(name);
            let Ok(metadata) = std::fs::metadata(&path) else {
                return Ok(());
            };
            let window = Heartbeat::syncing(heartbeat, metadata.len());
            let synced = sync_file(&path);
            drop(window);
            settle(&path, synced)?;
            self.next += 1;
        }
        Ok(())
    }
}

/// A full disk fails the writer like a failed write. Any other sync error is
/// logged and the segment counts as done, as the in-app writer does: some
/// network and FUSE file systems reject fsync on every file.
fn settle(path: &Path, synced: std::io::Result<()>) -> std::io::Result<()> {
    let Err(error) = synced else {
        return Ok(());
    };
    if is_disk_full(&error) {
        return Err(std::io::Error::new(
            error.kind(),
            format!("{}: {error}", path.display()),
        ));
    }
    tracing::warn!(path = %path.display(), %error, "Could not make a closed segment durable");
    Ok(())
}

fn is_disk_full(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::StorageFull
        || error.raw_os_error() == Some(libc::ENOSPC)
        || (cfg!(windows) && matches!(error.raw_os_error(), Some(39 | 112)))
}

/// The same flush the recorder uses for finished media: FlushFileBuffers on
/// Windows (which needs a writable handle), fsync elsewhere (F_FULLFSYNC on
/// macOS through `sync_all`).
fn sync_file(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(cfg!(windows))
        .open(path)?
        .sync_all()
}

/// The name DASH gives segment `number` under a `...$Number%0Nd$...` pattern.
fn segment_name(pattern: &str, number: u32) -> Option<String> {
    let (head, rest) = pattern.split_once("$Number")?;
    let (format, tail) = rest.split_once('$')?;
    let width = match format {
        "" => 0,
        format => format
            .strip_prefix("%0")
            .and_then(|width| width.strip_suffix('d'))?
            .parse::<usize>()
            .ok()?,
    };
    Some(format!("{head}{number:0width$}{tail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(directory: &Path) -> StartParams {
        StartParams {
            output_directory: directory.to_string_lossy().into_owned(),
            init_segment_name: "init.mp4".into(),
            media_segment_pattern: "segment_$Number%03d$.m4s".into(),
        }
    }

    #[test]
    fn segment_names_follow_the_dash_pattern() {
        assert_eq!(
            segment_name("segment_$Number%03d$.m4s", 7).as_deref(),
            Some("segment_007.m4s")
        );
        assert_eq!(
            segment_name("chunk-$Number$.m4s", 12).as_deref(),
            Some("chunk-12.m4s")
        );
        assert_eq!(segment_name("segment.m4s", 1), None);
        assert_eq!(segment_name("segment_$Number%3x$.m4s", 1), None);
    }

    #[test]
    fn closed_segments_are_synced_once_in_order_and_open_ones_wait() {
        let directory = tempfile::tempdir().unwrap();
        let mut sync = SegmentSync::new(&params(directory.path())).unwrap();
        std::fs::write(directory.path().join("segment_001.m4s"), b"moof").unwrap();
        std::fs::write(directory.path().join("segment_002.m4s"), b"moof").unwrap();
        std::fs::write(directory.path().join("segment_003.m4s.tmp"), b"mo").unwrap();
        sync.poll(&None, true).unwrap();
        assert_eq!(sync.next, 3, "the open segment waits");

        std::fs::rename(
            directory.path().join("segment_003.m4s.tmp"),
            directory.path().join("segment_003.m4s"),
        )
        .unwrap();
        sync.poll(&None, false).unwrap();
        assert_eq!(sync.next, 3, "checks wait between polls");
        sync.poll(&None, true).unwrap();
        assert_eq!(sync.next, 4);
    }

    #[test]
    fn only_a_full_disk_fails_a_segment_sync() {
        let path = Path::new("segment_001.m4s");
        let unsupported = std::io::Error::from_raw_os_error(libc::EOPNOTSUPP);
        assert!(settle(path, Err(unsupported)).is_ok());
        let invalid = std::io::Error::from_raw_os_error(libc::EINVAL);
        assert!(settle(path, Err(invalid)).is_ok());
        let full = std::io::Error::from_raw_os_error(libc::ENOSPC);
        let error = settle(path, Err(full)).unwrap_err();
        assert!(error.to_string().contains("segment_001.m4s"));
        assert!(settle(path, Ok(())).is_ok());
    }

    #[test]
    fn a_pattern_without_numbers_syncs_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let mut start = params(directory.path());
        start.media_segment_pattern = "segment.m4s".into();
        assert!(SegmentSync::new(&start).is_none());
    }
}
