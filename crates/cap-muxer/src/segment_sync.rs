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
    /// checks (at finish). A segment that cannot be made durable is an error:
    /// its data may not be on disk.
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
            synced.map_err(|error| {
                std::io::Error::new(error.kind(), format!("{}: {error}", path.display()))
            })?;
            self.next += 1;
        }
        Ok(())
    }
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
    fn a_pattern_without_numbers_syncs_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let mut start = params(directory.path());
        start.media_segment_pattern = "segment.m4s".into();
        assert!(SegmentSync::new(&start).is_none());
    }
}
