//! The picker is the screenshot one. Arming it here leaves a pending request
//! that `screenshot::take_screenshot` hands back to [`capture`] in place of a
//! screenshot; dismissing or re-arming the picker drops it.

#[cfg(debug_assertions)]
pub mod demo;
mod format;
mod settings_section;
mod sound;
mod toast;

pub use toast::LinkNotice;

#[cfg(target_os = "macos")]
mod child;
#[cfg(target_os = "macos")]
mod live_text;
#[cfg(target_os = "macos")]
mod reader_macos;
#[cfg(target_os = "macos")]
#[path = "text_capture/engine_macos.rs"]
mod engine;
#[cfg(windows)]
#[path = "text_capture/engine_windows.rs"]
mod engine;
#[cfg(target_os = "linux")]
#[path = "text_capture/engine_linux.rs"]
mod engine;
#[cfg(not(target_os = "macos"))]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
mod qr;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;
use serde_json::{Map, Value};

use crate::app_windows::{self, AppWindows};
use crate::main_window::TargetType;
use crate::session::{Phase, RecordingSession};
use crate::store;

pub use format::{Clip, Recognized, clip_for};

pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));
/// Whether recognition reads QR and other codes too: Vision on macOS, the
/// shared QR decoder beside the Windows and Linux text recognisers.
pub const READS_CODES: bool = cfg!(any(target_os = "macos", windows, target_os = "linux"));

pub const STORE_SECTION: &str = "text_recognition";
pub const KEEP_LINE_BREAKS_KEY: &str = "keepLineBreaks";
pub const DETECT_LINKS_KEY: &str = "detectLinks";
pub const LANGUAGE_KEY: &str = "language";
pub const NEVER_OPEN_LINKS_KEY: &str = "neverOpenLinks";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub keep_line_breaks: bool,
    pub detect_links: bool,
    pub language: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            keep_line_breaks: false,
            detect_links: true,
            language: None,
        }
    }
}

impl Settings {
    pub fn from_map(map: &Map<String, Value>) -> Self {
        let defaults = Self::default();
        Self {
            keep_line_breaks: map
                .get(KEEP_LINE_BREAKS_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(defaults.keep_line_breaks),
            detect_links: map
                .get(DETECT_LINKS_KEY)
                .and_then(Value::as_bool)
                .unwrap_or(defaults.detect_links),
            language: map
                .get(LANGUAGE_KEY)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|code| !code.is_empty())
                .map(str::to_string),
        }
    }

    pub fn load() -> Self {
        Self::from_map(&store::store_section(STORE_SECTION))
    }
}

pub fn save(key: &str, value: Value) -> bool {
    store::set_store_setting(STORE_SECTION, key, value)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBreaks {
    FromSettings,
    Keep,
    Remove,
}

impl LineBreaks {
    pub fn keep(self, settings: &Settings) -> bool {
        match self {
            Self::FromSettings => settings.keep_line_breaks,
            Self::Keep => true,
            Self::Remove => false,
        }
    }
}

static PENDING: Mutex<Option<LineBreaks>> = Mutex::new(None);

fn set_pending(value: Option<LineBreaks>) -> Option<LineBreaks> {
    match PENDING.lock() {
        Ok(mut pending) => std::mem::replace(&mut *pending, value),
        Err(poisoned) => std::mem::replace(&mut *poisoned.into_inner(), value),
    }
}

pub fn start(line_breaks: LineBreaks, cx: &mut App) {
    if !SUPPORTED {
        return;
    }
    if RecordingSession::global(cx).read(cx).phase != Phase::Idle {
        tracing::info!("capture text ignored while a recording runs");
        return;
    }
    tracing::info!(?line_breaks, "capture text");
    // The last result's bubble, or a read's notice still to come, would sit
    // over the new picker.
    READS.fetch_add(1, Ordering::Relaxed);
    toast::close(cx);
    #[cfg(target_os = "macos")]
    reader_macos::warm_up();
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    // After arming: arming drops whatever was pending before.
    set_pending(Some(line_breaks));
}

pub fn cancel_pending() {
    if set_pending(None).is_some() {
        tracing::info!("capture text cancelled");
    }
}

/// One read of the bundled image, which compiles Vision's model if it is not.
#[cfg(target_os = "macos")]
fn warm_up() -> Result<(), String> {
    const IMAGE: &[u8] = include_bytes!("text_capture/warmup.png");
    let file = tempfile::Builder::new()
        .prefix("cap-text-warm-up-")
        .suffix(".png")
        .tempfile()
        .map_err(|error| format!("Could not stage the warm-up image: {error}"))?;
    std::fs::write(file.path(), IMAGE)
        .map_err(|error| format!("Could not stage the warm-up image: {error}"))?;
    recognize_path(file.path(), None, true).map(|_| ())
}

/// In a copy of Cap started to read one image: does that and returns its exit
/// code, before anything else in `main` runs.
#[cfg(target_os = "macos")]
pub fn run_recognition_child() -> Option<i32> {
    child::run_from_args()
}

/// Vision runs in a short-lived copy of Cap (`child`), so its model never stays
/// in this process. Tests run it in place: the test binary is not Cap.
#[cfg(target_os = "macos")]
fn recognize_path(path: &Path, language: Option<&str>, background: bool) -> Result<Recognized, String> {
    #[cfg(test)]
    {
        let _ = background;
        engine::recognize_file(path, language)
    }
    #[cfg(not(test))]
    {
        child::recognize(path, language, background)
    }
}

/// Only the codes in the image, without compiling the text model.
#[cfg(target_os = "macos")]
fn recognize_codes(path: &Path) -> Result<Recognized, String> {
    #[cfg(test)]
    {
        engine::recognize_codes(path)
    }
    #[cfg(not(test))]
    {
        child::recognize_codes(path)
    }
}

/// Bumped by every read's end and every new picker, so a notice meant for an
/// earlier read never shows.
static READS: AtomicU64 = AtomicU64::new(0);

/// Recognition still going this long after it started says so in its bubble;
/// a read of a compiled model takes about 0.2 s.
const READING_NOTICE_AFTER: Duration = Duration::from_millis(300);

/// Starts a read's notice: at once when it waits for Vision's compile, else
/// only if recognition is still going [`READING_NOTICE_AFTER`] after
/// `started` fires (dropped unsent: the capture failed, no notice). Returns
/// the read, for [`end_read`].
fn begin_read(
    anchor: Option<toast::Anchor>,
    started: Option<tokio::sync::oneshot::Receiver<()>>,
    cx: &mut App,
) -> u64 {
    let read = READS.fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(target_os = "macos")]
    if reader_macos::waits_for_compile() {
        toast::show(toast::Kind::Initializing, anchor, cx);
        return read;
    }
    cx.spawn(async move |cx| {
        if let Some(started) = started
            && started.await.is_err()
        {
            return;
        }
        cx.background_executor().timer(READING_NOTICE_AFTER).await;
        cx.update(|cx| {
            if READS.load(Ordering::Relaxed) == read {
                toast::show(toast::Kind::Reading, anchor, cx);
            }
        });
    })
    .detach();
    read
}

fn end_read(read: u64) {
    let _ = READS.compare_exchange(read, read + 1, Ordering::Relaxed, Ordering::Relaxed);
}

/// Said in the same bubble as a text capture's result, where the pointer is.
pub fn show_display_disconnected(cx: &mut App) {
    toast::show(toast::Kind::DisplayDisconnected, None, cx);
}

/// Linux: the last try's failure notice goes before the next capture.
#[cfg(target_os = "linux")]
pub fn close_capture_failed(cx: &mut App) {
    toast::close_failure(cx);
}

/// Linux: a capture that failed, said where the pointer is rather than only
/// logged. `picker` when the picker could not open on a display.
#[cfg(target_os = "linux")]
pub fn show_capture_failed(picker: bool, cx: &mut App) {
    let kind = if picker {
        toast::Kind::PickerUnavailable
    } else {
        toast::Kind::ScreenshotFailed
    };
    toast::show(kind, None, cx);
}

pub fn take_pending() -> Option<LineBreaks> {
    set_pending(None)
}

pub fn is_pending() -> bool {
    match PENDING.lock() {
        Ok(pending) => pending.is_some(),
        Err(poisoned) => poisoned.into_inner().is_some(),
    }
}

/// What a capture read, with the settings it was read under, so the result
/// can be laid out again from the toast.
#[derive(Clone, Debug)]
pub struct Found {
    pub recognized: Recognized,
    pub keep_line_breaks: bool,
    pub detect_links: bool,
}

impl Found {
    pub fn clip(&self) -> Option<Clip> {
        clip_for(&self.recognized, self.keep_line_breaks, self.detect_links)
    }
}

pub fn capture(
    target: ScreenCaptureTarget,
    line_breaks: LineBreaks,
    frozen: Option<crate::capture_overlay::FrozenCrop>,
    cx: &mut App,
) {
    // Wayland lets only a focused app set the clipboard, and Cap is focused
    // through its picker: the picker stays up, drawing nothing, until the text
    // is on the clipboard.
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal()
        && let Some(emptied) = app_windows::empty_overlays_for_screenshot(cx)
    {
        cx.spawn(async move |cx| {
            emptied.await;
            cx.update(|cx| recognise(target, line_breaks, frozen, true, cx));
        })
        .detach();
        return;
    }
    recognise(target, line_breaks, frozen, false, cx);
}

fn usable_frozen(
    target: &ScreenCaptureTarget,
    frozen: Option<crate::capture_overlay::FrozenCrop>,
) -> Option<crate::capture_overlay::FrozenCrop> {
    if matches!(target, ScreenCaptureTarget::Window { .. }) {
        None
    } else {
        frozen
    }
}

fn should_settle(chrome_was_up: bool, has_frozen: bool) -> bool {
    chrome_was_up && !has_frozen
}

async fn grab_image<F, Fut>(
    frozen: Option<crate::capture_overlay::FrozenCrop>,
    live: F,
) -> anyhow::Result<image::DynamicImage>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<image::DynamicImage>>,
{
    match frozen {
        Some(crop) => {
            tokio::task::spawn_blocking(move || crate::capture_overlay::crop_frozen(&crop))
                .await
                .map_err(|error| anyhow::anyhow!("the frozen crop task died: {error}"))?
                .ok_or_else(|| anyhow::anyhow!("cutting the selection from the frozen screen"))
        }
        None => live().await,
    }
}

/// `picker_held`: the picker is still up (emptied) and closes once the text
/// is on the clipboard.
fn recognise(
    target: ScreenCaptureTarget,
    line_breaks: LineBreaks,
    frozen: Option<crate::capture_overlay::FrozenCrop>,
    picker_held: bool,
    cx: &mut App,
) {
    let anchor = toast::Anchor::for_target(&target, cx);
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    // This capture's own picker windows, taken now: a picker opened during
    // the read is a new one and stays up when these close.
    #[cfg(target_os = "linux")]
    let held_picker: Vec<gpui::AnyWindowHandle> = if picker_held {
        app_windows::hold_picker_for_copy(cx)
            .into_iter()
            .map(Into::into)
            .collect()
    } else {
        Vec::new()
    };
    #[cfg(not(target_os = "linux"))]
    let held_picker: Vec<gpui::AnyWindowHandle> = Vec::new();
    let frozen = usable_frozen(&target, frozen);
    // A held picker has drawn its empty frame already; the pause stays for
    // what the compositor draws around the cards that leave now.
    let chrome_was_up = (picker_held || app_windows::prepare_for_screenshot_capture(cx))
        | crate::pinned_screenshots::hide_chrome_for_capture(cx)
        | bar_hold.was_up;
    let settle = should_settle(chrome_was_up, frozen.is_some());
    let settings = Settings::load();
    let keep_line_breaks = line_breaks.keep(&settings);
    let (started, started_receiver) = tokio::sync::oneshot::channel();
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            // The closed overlays need the same beat a screenshot gives them to
            // leave the screen before the grab.
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let image = grab_image(frozen, || async move {
            crate::screenshot::capture_screen(target)
                .await
                .map_err(|error| anyhow::anyhow!("capturing the selection: {error:#}"))
        })
        .await?;
        let _ = started.send(());
        let started = std::time::Instant::now();
        let found = tokio::task::spawn_blocking(move || {
            let found = recognize_image(image, settings.language.as_deref());
            #[cfg(target_os = "macos")]
            release_freed_frames();
            let found = found?;
            Ok::<_, String>(Found {
                recognized: found,
                keep_line_breaks,
                detect_links: settings.detect_links,
            })
        })
        .await
        .map_err(|error| anyhow::anyhow!("text recognition stopped: {error}"))?
        .map_err(|error| anyhow::anyhow!(error))?;
        tracing::info!(
            elapsed_ms = started.elapsed().as_millis() as u64,
            found = found.clip().is_some(),
            "text recognised"
        );
        Ok(found)
    });
    let read = begin_read(anchor, Some(started_receiver), cx);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            end_read(read);
            crate::controls_window::show_after_capture(bar_hold, cx);
            let written = if picker_held {
                finish_held_read(&result, held_picker, cx)
            } else {
                None
            };
            finished(result, anchor, written, cx)
        });
    })
    .detach();
}

/// The end of a read the picker was held for: the clip goes on the clipboard
/// while Cap has the keyboard, then the windows this capture held close, and
/// only those.
fn finish_held_read(
    result: &anyhow::Result<Found>,
    held: Vec<gpui::AnyWindowHandle>,
    cx: &mut App,
) -> Option<Written> {
    let written = write_while_focused(result, cx);
    for handle in held {
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
    written
}

/// The clip written while Cap still had the keyboard (Wayland's held picker),
/// with what the clipboard held before it.
struct Written {
    before: Option<gpui::ClipboardItem>,
    result: Result<(), String>,
}

/// Wayland lets only a focused app set the clipboard, so the clip goes there
/// while the picker is still up; a link from a code is left for Open or Copy.
fn write_while_focused(result: &anyhow::Result<Found>, cx: &mut App) -> Option<Written> {
    let clip = result.as_ref().ok()?.clip()?;
    if offered_link(&clip, never_open_links()).is_some() {
        return None;
    }
    let before = cx.read_from_clipboard();
    let result = write_clip(&clip, cx);
    Some(Written { before, result })
}

fn finished(
    result: anyhow::Result<Found>,
    anchor: Option<toast::Anchor>,
    written: Option<Written>,
    cx: &mut App,
) {
    app_windows::restore_captures_after_capture(cx);
    deliver(result, anchor, written, cx);

    // Put the main window back only if it was on screen before the picker
    // hid it, so a shortcut pressed from another app leaves that app in front.
    // A picker opened during the read keeps it away: bringing it back would
    // close that picker, which puts it back itself when it ends.
    let windows = cx.global_mut::<AppWindows>();
    if !windows.overlays.is_empty() {
        return;
    }
    let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
    let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
    if hidden && was_visible && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        app_windows::show_main_window(cx);
    }
}

/// The bubble for a recognition that failed. Linux reads with the system's
/// Tesseract: the first time it is missing, the bubble says how to install it.
fn failed_kind(error: &anyhow::Error) -> toast::Kind {
    #[cfg(target_os = "linux")]
    if engine::needs_tesseract(error) {
        let (kind, mark_shown) =
            tesseract_hint(tesseract_hint_shown(), engine::install_command());
        if mark_shown {
            save(TESSERACT_HINT_SHOWN_KEY, Value::Bool(true));
            tracing::info!(
                command = engine::install_command().unwrap_or("none"),
                "tesseract install hint shown"
            );
        }
        return kind;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = error;
    toast::Kind::Failed
}

#[cfg(target_os = "linux")]
const TESSERACT_HINT_SHOWN_KEY: &str = "tesseractHintShown";

#[cfg(target_os = "linux")]
fn tesseract_hint_shown() -> bool {
    store::store_section(STORE_SECTION)
        .get(TESSERACT_HINT_SHOWN_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The bubble when Tesseract is missing, and whether to remember it was
/// shown: the hint with the install command the first time, the plain
/// failure after that.
#[cfg(target_os = "linux")]
fn tesseract_hint(shown: bool, command: Option<&str>) -> (toast::Kind, bool) {
    if shown {
        return (toast::Kind::Failed, false);
    }
    (
        toast::Kind::NeedsTesseract {
            command: command.map(str::to_string),
        },
        true,
    )
}

/// What every recognition ends in: the result on the clipboard with the sound,
/// and a bubble at the selection saying what was copied or that nothing was
/// found there. A link from a code is offered (Open, Copy) rather than copied,
/// unless "Ask before opening links" is off.
fn deliver(
    result: anyhow::Result<Found>,
    anchor: Option<toast::Anchor>,
    written: Option<Written>,
    cx: &mut App,
) {
    let found = match result {
        Ok(found) => found,
        Err(error) => {
            tracing::error!("capture text failed: {error:#}");
            toast::show(failed_kind(&error), anchor, cx);
            return;
        }
    };
    let Some(clip) = found.clip() else {
        tracing::info!("capture text found no text");
        toast::show(toast::Kind::NothingFound, anchor, cx);
        return;
    };
    if let Some(link) = offered_link(&clip, never_open_links()) {
        log_for_automation(&clip);
        sound::play();
        toast::show(
            toast::Kind::FoundLink {
                link: link.to_string(),
            },
            anchor,
            cx,
        );
        return;
    }
    let Written { before, result } = written.unwrap_or_else(|| Written {
        before: cx.read_from_clipboard(),
        result: write_clip(&clip, cx),
    });
    if let Err(error) = result {
        tracing::error!("copying the recognised text failed: {error}");
        toast::show(toast::Kind::ClipboardFailed, anchor, cx);
        return;
    }
    sound::play();
    match clip {
        Clip::Link(_) | Clip::CodeLink(_) => {
            toast::show(toast::Kind::CopiedLink { before }, anchor, cx)
        }
        Clip::Text(_) => toast::show(
            toast::Kind::Copied(toast::Copied { found, before }),
            anchor,
            cx,
        ),
    }
}

/// A link read from a code waits for Open or Copy instead of going straight
/// to the clipboard, unless the user turned that question off.
fn offered_link(clip: &Clip, never_open_links: bool) -> Option<&str> {
    match clip {
        Clip::CodeLink(link) if !never_open_links => Some(link),
        _ => None,
    }
}

/// Text recognition on an image file, such as a pinned screenshot's, ending
/// as Copy Text from Screen does: the clipboard, the sound and the result
/// bubble (no selection to anchor it to, so it takes the default place).
pub fn recognize_file(path: std::path::PathBuf, cx: &mut App) {
    if !SUPPORTED {
        return;
    }
    let read = begin_read(None, None, cx);
    let task = cx
        .background_executor()
        .spawn(async move { found_from_file(&path) });
    cx.spawn(async move |cx| {
        let result = task.await.map_err(anyhow::Error::msg);
        cx.update(|cx| {
            end_read(read);
            deliver(result, None, None, cx)
        });
    })
    .detach();
}

/// What recognition found in an image file, with the saved line-break and
/// link settings, as a live capture's `Found`.
fn found_from_file(path: &Path) -> Result<Found, String> {
    let settings = Settings::load();
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let recognized = reader_macos::read(
            reader_macos::Source::File(path.to_path_buf()),
            settings.language.as_deref(),
        )?;
        #[cfg(any(windows, target_os = "linux"))]
        let recognized = engine::recognize_file(path, settings.language.as_deref())?;
        Ok(Found {
            recognized,
            keep_line_breaks: settings.keep_line_breaks,
            detect_links: settings.detect_links,
        })
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (path, settings);
        Err(unsupported())
    }
}

pub fn never_open_links() -> bool {
    store::store_section(STORE_SECTION)
        .get(NEVER_OPEN_LINKS_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn recognize_image(
    image: image::DynamicImage,
    language: Option<&str>,
) -> Result<Recognized, String> {
    let started = std::time::Instant::now();
    let file = tempfile::Builder::new()
        .prefix("cap-text-")
        .suffix(".png")
        .tempfile()
        .map_err(|error| format!("Could not stage the selection: {error}"))?;
    image
        .save_with_format(file.path(), image::ImageFormat::Png)
        .map_err(|error| format!("Could not stage the selection: {error}"))?;
    tracing::info!(
        stage_ms = started.elapsed().as_millis() as u64,
        width = image.width(),
        height = image.height(),
        "text capture staged the selection"
    );
    reader_macos::read(reader_macos::Source::Staged(std::sync::Arc::new(file)), language)
}

/// The capture frees two full-display frames, and macOS malloc keeps freed
/// large blocks cached in the process: measured on an M4, +16 MB at idle for
/// the rest of the session (a plain screenshot keeps one, +8 MB, on base too).
/// Handing them back right away keeps idle memory where it was before.
#[cfg(target_os = "macos")]
fn release_freed_frames() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone asks every malloc zone, and a goal of 0 means as much
    // as each can release; no memory in use is touched.
    let released = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    tracing::debug!(released, "text capture returned freed memory");
}

#[cfg(any(windows, target_os = "linux"))]
fn recognize_image(
    image: image::DynamicImage,
    language: Option<&str>,
) -> Result<Recognized, String> {
    engine::recognize(image.into_rgba8(), language)
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn recognize_image(
    _image: image::DynamicImage,
    _language: Option<&str>,
) -> Result<Recognized, String> {
    Err(unsupported())
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn unsupported() -> String {
    "Recognizing text is not available on this platform".to_string()
}

pub fn clip_from_file(path: &Path) -> Result<Option<Clip>, String> {
    let settings = Settings::load();
    clip_from_file_with(path, &settings)
}

pub(crate) fn clip_from_file_with(path: &Path, settings: &Settings) -> Result<Option<Clip>, String> {
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let found = reader_macos::read(
            reader_macos::Source::File(path.to_path_buf()),
            settings.language.as_deref(),
        )?;
        #[cfg(any(windows, target_os = "linux"))]
        let found = engine::recognize_file(path, settings.language.as_deref())?;
        Ok(clip_for(
            &found,
            settings.keep_line_breaks,
            settings.detect_links,
        ))
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (path, settings);
        Err(unsupported())
    }
}

/// `CAP_GPUI_AUTO_TEXT_LOG=<file>` (debug builds): the harness reads what was
/// recognised where it cannot read the clipboard, a link offered for Open or
/// Copy included.
fn log_for_automation(clip: &Clip) {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("CAP_GPUI_AUTO_TEXT_LOG")
        && let Err(error) = std::fs::write(&path, clip.text())
    {
        tracing::warn!(%error, "CAP_GPUI_AUTO_TEXT_LOG not written");
    }
    #[cfg(not(debug_assertions))]
    let _ = clip;
}

pub fn write_clip(clip: &Clip, cx: &mut App) -> Result<(), String> {
    log_for_automation(clip);
    #[cfg(target_os = "macos")]
    if let Clip::Link(link) | Clip::CodeLink(link) = clip {
        return write_link(link);
    }
    let item = gpui::ClipboardItem::new_string(clip.text().to_string());
    // Wayland: through data control when no window of Cap's has the keyboard
    // (a notice's buttons are clicked without taking it).
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        return crate::wayland_clipboard::write(item, cx).map_err(|error| format!("{error:#}"));
    }
    cx.write_to_clipboard(item);
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_link(link: &str) -> Result<(), String> {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    autoreleasepool(|_| unsafe {
        let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pasteboard.is_null() {
            return Err(crate::i18n::tr::dialog::clipboard::unavailable().to_string());
        }
        let url_type = NSString::from_str("public.url");
        let text_type = NSString::from_str("public.utf8-plain-text");
        let value = NSString::from_str(link);
        let _: isize = msg_send![pasteboard, clearContents];
        let url: Bool = msg_send![pasteboard, setString: &*value, forType: &*url_type];
        let text: Bool = msg_send![pasteboard, setString: &*value, forType: &*text_type];
        if url.as_bool() && text.as_bool() {
            Ok(())
        } else {
            Err("Could not copy the link".to_string())
        }
    })
}

pub fn language_codes() -> &'static [String] {
    static CODES: OnceLock<Vec<String>> = OnceLock::new();
    CODES.get_or_init(|| {
        #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
        {
            let mut codes = engine::supported_languages();
            codes.dedup();
            codes
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        {
            Vec::new()
        }
    })
}

/// The recognition languages as `(code, name)`, alphabetical by name.
pub fn language_options() -> Vec<(String, String)> {
    let mut options: Vec<(String, String)> = language_codes()
        .iter()
        .map(|code| (code.clone(), language_name(code)))
        .collect();
    options.sort_by(|a, b| compare_names(&a.1, &b.1));
    options
}

pub fn language_name(code: &str) -> String {
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    {
        let ui_locale = crate::i18n::current().code();
        resolve_language_name(code, |code| engine::language_name(code, ui_locale))
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        resolve_language_name(code, |_| None)
    }
}

/// Vision lists codes the locale database cannot name (`vi-VT`, with a region
/// that does not exist), and the lookup then answers with the code itself or
/// with the bare subtag in the name. Those fall back to the language alone,
/// then to a fixed English name.
fn resolve_language_name(code: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    if let Some(name) = lookup(code).filter(|name| names_the_code(code, name)) {
        return name;
    }
    let language = primary_subtag(code);
    if language != code
        && let Some(name) = lookup(language).filter(|name| names_the_code(language, name))
    {
        return name;
    }
    fixed_language_name(language)
        .map(str::to_string)
        .unwrap_or_else(|| code.to_string())
}

fn primary_subtag(code: &str) -> &str {
    code.split(['-', '_']).next().unwrap_or(code)
}

fn names_the_code(code: &str, name: &str) -> bool {
    let name = name.trim();
    let looks_like_a_code = !name.contains(char::is_whitespace) && name.contains(['-', '_']);
    if name.is_empty() || name.eq_ignore_ascii_case(code) || looks_like_a_code {
        return false;
    }
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).collect();
    !code
        .split(['-', '_'])
        .skip(1)
        .filter(|subtag| subtag.len() <= 3)
        .any(|subtag| words.contains(&subtag))
}

fn fixed_language_name(language: &str) -> Option<&'static str> {
    Some(match language.to_ascii_lowercase().as_str() {
        "ar" => "Arabic",
        "ars" => "Arabic, Najdi",
        "bg" => "Bulgarian",
        "ca" => "Catalan",
        "cs" => "Czech",
        "da" => "Danish",
        "de" => "German",
        "el" => "Greek",
        "en" => "English",
        "es" => "Spanish",
        "fi" => "Finnish",
        "fr" => "French",
        "he" => "Hebrew",
        "hi" => "Hindi",
        "hr" => "Croatian",
        "hu" => "Hungarian",
        "id" => "Indonesian",
        "it" => "Italian",
        "ja" => "Japanese",
        "ko" => "Korean",
        "mr" => "Marathi",
        "ms" => "Malay",
        "nb" => "Norwegian Bokmål",
        "nl" => "Dutch",
        "nn" => "Norwegian Nynorsk",
        "no" => "Norwegian",
        "pl" => "Polish",
        "pt" => "Portuguese",
        "ro" => "Romanian",
        "ru" => "Russian",
        "sk" => "Slovak",
        "sl" => "Slovenian",
        "sr" => "Serbian",
        "sv" => "Swedish",
        "th" => "Thai",
        "tr" => "Turkish",
        "uk" => "Ukrainian",
        "vi" => "Vietnamese",
        "yue" => "Cantonese",
        "zh" => "Chinese",
        _ => return None,
    })
}

fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    #[cfg(target_os = "macos")]
    {
        engine::compare_names(a, b)
    }
    #[cfg(not(target_os = "macos"))]
    {
        a.to_lowercase().cmp(&b.to_lowercase())
    }
}

pub fn show_link_notice(notice: LinkNotice, cx: &mut App) {
    toast::show(toast::Kind::Link(notice), None, cx);
}

pub fn show_image_open_failed(reason: String, cx: &mut App) {
    toast::show(toast::Kind::ImageOpenFailed(reason), None, cx);
}

pub fn show_link_opening(name: String, cx: &mut App) {
    toast::show(toast::Kind::LinkOpening(name), None, cx);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn show_services_limit(opened: usize, cx: &mut App) {
    toast::show(toast::Kind::ServicesLimit(opened), None, cx);
}
