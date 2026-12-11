//! Live Text, through `native/live_text.swift`: text read in the system's
//! media analysis service, whose models come compiled with macOS. It gives
//! the text without line boxes, so its lines are laid out evenly here.

use std::ffi::{CStr, CString, c_char};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use super::format::{Recognized, TextLine};

const IN_PROCESS_TIMEOUT: Duration = Duration::from_millis(350);
pub(super) const HELPER_TIMEOUT: Duration = Duration::from_millis(3_500);

unsafe extern "C" {
    fn cap_live_text_available() -> bool;
    fn cap_live_text_read(
        path: *const c_char,
        language: *const c_char,
        timeout_ms: u32,
    ) -> *mut c_char;
    fn cap_live_text_free(text: *mut c_char);
}

static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn known_unavailable() -> bool {
    AVAILABLE.get() == Some(&false)
}

pub fn prepare() {
    static PROBE: std::sync::Once = std::sync::Once::new();
    PROBE.call_once(|| {
        if let Err(error) = std::thread::Builder::new()
            .name("live-text-support".into())
            .spawn(|| {
                let _ = available();
            })
        {
            tracing::warn!("could not check Live Text support: {error}");
        }
    });
}

pub(super) fn prime() {
    if cfg!(test) {
        return;
    }
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        if let Err(error) = std::thread::Builder::new()
            .name("live-text-prime".into())
            .spawn(|| {
                if available()
                    && let Ok(image) = super::warmup_image()
                {
                    let started = Instant::now();
                    let result = read_with_timeout(image.path(), None, HELPER_TIMEOUT);
                    tracing::info!(
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        ready = result.is_some_and(|found| !found.lines.is_empty()),
                        "text capture Live Text preparation"
                    );
                }
            })
        {
            tracing::warn!(%error, "could not prepare Live Text");
        }
    });
}

fn available() -> bool {
    // SAFETY: takes nothing and only asks VisionKit whether it can analyse.
    *AVAILABLE.get_or_init(|| unsafe { cap_live_text_available() })
}

pub(super) fn read(path: &Path, language: Option<&str>) -> Option<Recognized> {
    // The native support check runs outside VisionKit's analysis deadline.
    // Until it finishes, use the helper with its own process deadline.
    if AVAILABLE.get() != Some(&true) {
        return None;
    }
    let started = Instant::now();
    let found = read_with_timeout(path, language, IN_PROCESS_TIMEOUT);
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        read = found.is_some(),
        "text capture live text"
    );
    found
}

pub(super) fn read_with_timeout(
    path: &Path,
    language: Option<&str>,
    timeout: Duration,
) -> Option<Recognized> {
    if !available() {
        return None;
    }
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let language = language.map(CString::new).transpose().ok()?;
    // SAFETY: both strings are NUL-terminated and outlive the call; the
    // returned string is ours until handed back to `cap_live_text_free`.
    let text = unsafe {
        let text = cap_live_text_read(
            path.as_ptr(),
            language
                .as_ref()
                .map_or(std::ptr::null(), |code| code.as_ptr()),
            timeout.as_millis() as u32,
        );
        if text.is_null() {
            None
        } else {
            let owned = CStr::from_ptr(text).to_string_lossy().into_owned();
            cap_live_text_free(text);
            Some(owned)
        }
    };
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
