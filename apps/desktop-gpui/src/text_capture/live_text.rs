//! Live Text, through `native/live_text.swift`: text read in the system's
//! media analysis service, whose models come compiled with macOS. It gives
//! the text without line boxes, so its lines are laid out evenly here.

use std::ffi::{CStr, CString, c_char};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use super::format::{Recognized, TextLine};

/// Measured 0.05-0.4 s, the first read in a fresh process included; once in
/// 16 reads the service did not answer, and Vision reads instead.
const TIMEOUT: Duration = Duration::from_secs(4);

unsafe extern "C" {
    fn cap_live_text_available() -> bool;
    fn cap_live_text_read(
        path: *const c_char,
        language: *const c_char,
        timeout_ms: u32,
    ) -> *mut c_char;
    fn cap_live_text_free(text: *mut c_char);
}

pub fn available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: takes nothing and only asks VisionKit whether it can analyse.
    *AVAILABLE.get_or_init(|| unsafe { cap_live_text_available() })
}

/// The text in the image at `path`, or `None` when Live Text is not available
/// or fails. The analysis finishes on the main thread: never call this on it.
pub fn read(path: &Path, language: Option<&str>) -> Option<Recognized> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let language = language.map(CString::new).transpose().ok()?;
    let started = Instant::now();
    // SAFETY: both strings are NUL-terminated and outlive the call; the
    // returned string is ours until handed back to `cap_live_text_free`.
    let text = unsafe {
        let text = cap_live_text_read(
            path.as_ptr(),
            language
                .as_ref()
                .map_or(std::ptr::null(), |code| code.as_ptr()),
            TIMEOUT.as_millis() as u32,
        );
        if text.is_null() {
            None
        } else {
            let owned = CStr::from_ptr(text).to_string_lossy().into_owned();
            cap_live_text_free(text);
            Some(owned)
        }
    };
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        read = text.is_some(),
        "text capture live text"
    );
    text.map(|text| from_transcript(&text))
}

/// Live Text gives its transcript without line boxes and with a paragraph's
/// lines already joined, so the lines are kept as it laid them out; a run of
/// blank lines between them stays one empty line.
pub(super) fn from_transcript(text: &str) -> Recognized {
    let mut lines: Vec<TextLine> = Vec::new();
    let mut blank = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            blank = !lines.is_empty();
            continue;
        }
        if std::mem::take(&mut blank) {
            lines.push(transcript_line("", lines.len()));
        }
        lines.push(transcript_line(line, lines.len()));
    }
    Recognized {
        lines,
        codes: Vec::new(),
        transcript: true,
    }
}

fn transcript_line(text: &str, row: usize) -> TextLine {
    TextLine::new(text, 0., row as f32 * 20., 0., 16.)
}
