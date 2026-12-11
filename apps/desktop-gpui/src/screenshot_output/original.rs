use std::{
    collections::VecDeque,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use sha2::{Digest, Sha256};

use super::{
    CaptureInfo, FileFormat, OutputSettings, canvas_untouched, is_unstyled, leaves_pixels_alone,
};
use crate::screenshot_canvas;

static RECENT: Mutex<VecDeque<(PathBuf, Stamp)>> = Mutex::new(VecDeque::new());

pub(crate) struct Writer<W> {
    inner: W,
    hash: Sha256,
    size: u64,
}

impl<W> Writer<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            hash: Sha256::new(),
            size: 0,
        }
    }

    pub(crate) fn finish(self) -> Stamp {
        Stamp {
            digest: self.hash.finalize().into(),
            size: self.size,
        }
    }
}

impl<W: Write> Write for Writer<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.hash.update(&buf[..written]);
        self.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Stamp {
    digest: [u8; 32],
    size: u64,
}

impl Stamp {
    pub(crate) fn remember(self, path: &Path) {
        if let Ok(mut entries) = RECENT.lock() {
            entries.retain(|(key, _)| key != path);
            entries.push_front((path.to_owned(), self));
            entries.truncate(32);
        }
    }
}

pub(super) fn unedited(bundle: &Path) -> bool {
    let loaded = cap_project::ProjectConfiguration::load_read_only(bundle);
    !screenshot_canvas::stale_edit::project_lost(bundle, &loaded)
        && loaded.as_ref().is_ok_and(is_unstyled)
        && matches!(std::fs::symlink_metadata(screenshot_canvas::output::edited_path(bundle)), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        && canvas_untouched(bundle)
        && !screenshot_canvas::stale_edit::is_stale(bundle)
}

pub(crate) fn reusable(
    bundle: &Path,
    settings: &OutputSettings,
    info: &CaptureInfo,
) -> Option<Vec<u8>> {
    if settings.file_format != FileFormat::Png || !leaves_pixels_alone(settings, info) {
        return None;
    }
    let path = bundle.join("original.png");
    let stamp = RECENT
        .lock()
        .ok()?
        .iter()
        .find_map(|(key, stamp)| (key == &path).then_some(*stamp))?;
    if !unedited(bundle) || !std::fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        open.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        open.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = open.open(&path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() != stamp.size {
        return None;
    }
    let mut bytes = Vec::with_capacity(stamp.size as usize + 1);
    file.take(stamp.size + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == stamp.size
        && <[u8; 32]>::from(Sha256::digest(&bytes)) == stamp.digest
        && unedited(bundle))
    .then_some(bytes)
}
