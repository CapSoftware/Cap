//! The picker is the screenshot one. Arming it here leaves a pending request
//! that `screenshot::take_screenshot` hands back to [`capture`] in place of a
//! screenshot; dismissing or re-arming the picker drops it.

#[cfg(debug_assertions)]
pub mod demo;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod download;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod download_view;
mod format;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod model_files;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod offline;
mod settings_section;
mod sound;
mod toast;

pub use toast::LinkNotice;

#[cfg(target_os = "macos")]
mod child;
#[cfg(target_os = "macos")]
#[path = "text_capture/engine_macos.rs"]
mod engine;
#[cfg(windows)]
#[path = "text_capture/engine_windows.rs"]
mod engine;
#[cfg(target_os = "linux")]
#[path = "text_capture/engine_linux.rs"]
mod engine;
#[cfg(target_os = "macos")]
mod live_text;
#[cfg(not(target_os = "macos"))]
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
mod qr;
#[cfg(target_os = "macos")]
mod reader_macos;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;
use serde_json::{Map, Value};

use crate::app_windows::{self, AppWindows, CaptureTurn};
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
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(wait) = download::prompt(false, cx) {
        let turn = CaptureTurn::current(cx);
        cx.spawn(async move |cx| {
            if wait.await.is_ok() {
                cx.update(|cx| {
                    if turn.is_current(cx)
                        && RecordingSession::global(cx).read(cx).phase == Phase::Idle
                    {
                        arm_reader(line_breaks, cx);
                    }
                });
            }
        })
        .detach();
        return;
    }
    arm_reader(line_breaks, cx);
}

fn arm_reader(line_breaks: LineBreaks, cx: &mut App) {
    tracing::info!(?line_breaks, "capture text");
    // The last result's bubble, or a read's notice still to come, would sit
    // over the new picker.
    READS.fetch_add(1, Ordering::Relaxed);
    toast::close(cx);
    #[cfg(target_os = "macos")]
    prepare_recognition(cx);
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    // After arming: arming drops whatever was pending before.
    set_pending(Some(line_breaks));
}

pub fn cancel_pending() {
    if set_pending(None).is_some() {
        tracing::info!("capture text cancelled");
    }
}

#[cfg(target_os = "macos")]
fn warmup_image() -> Result<tempfile::NamedTempFile, String> {
    const IMAGE: &[u8] = include_bytes!("text_capture/warmup.png");
    let file = tempfile::Builder::new()
        .prefix("cap-text-warm-up-")
        .suffix(".png")
        .tempfile()
        .map_err(|error| format!("Could not stage the warm-up image: {error}"))?;
    std::fs::write(file.path(), IMAGE)
        .map_err(|error| format!("Could not stage the warm-up image: {error}"))?;
    Ok(file)
}

#[cfg(target_os = "macos")]
fn warm_up(cancel: std::io::PipeReader) -> Result<(), String> {
    let file = warmup_image()?;
    let result = recognize_path(
        file.path(),
        None,
        Some(child::Parent::Background(cancel)),
        child::VISION_TIMEOUT,
    )?;
    if !result.lines.iter().any(|line| !line.text.trim().is_empty()) {
        return Err("Text recognition returned an empty warm-up".into());
    }
    Ok(())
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
fn recognize_path(
    path: &Path,
    language: Option<&str>,
    parent: Option<child::Parent>,
    limit: Duration,
) -> Result<Recognized, String> {
    #[cfg(test)]
    {
        let _ = (parent, limit);
        engine::recognize_file(path, language)
    }
    #[cfg(not(test))]
    {
        child::recognize(path, language, parent, limit)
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

pub(crate) fn close_reading(cx: &mut App) {
    READS.fetch_add(1, Ordering::Relaxed);
    toast::close_reading(cx);
}

/// Recognition still going this long after it started says so in its bubble;
/// a read of a compiled model takes about 0.2 s.
const READING_NOTICE_AFTER: Duration = Duration::from_millis(300);

/// Starts a read's notice: at once when it waits for Vision's compile, else
/// only if recognition is still going [`READING_NOTICE_AFTER`] after
/// `started` fires (dropped unsent: the capture failed, no notice). Returns
/// the identifier used by [`finish_current_read`].
fn begin_read(
    anchor: Option<toast::Anchor>,
    started: Option<tokio::sync::oneshot::Receiver<()>>,
    cx: &mut App,
) -> u64 {
    let read = READS.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let turn = started.as_ref().map(|_| CaptureTurn::current(cx));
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
            if READS.load(Ordering::Relaxed) == read && turn.is_none_or(|turn| turn.is_current(cx))
            {
                #[cfg(target_os = "macos")]
                if reader_macos::waits_for_compile() {
                    toast::show(toast::Kind::Initializing, anchor, cx);
                    return;
                }
                toast::show(toast::Kind::Reading, anchor, cx);
            }
        });
    })
    .detach();
    read
}

#[cfg(target_os = "macos")]
struct PendingCopy {
    order: u64,
    change: Option<isize>,
}

#[cfg(target_os = "macos")]
impl PendingCopy {
    fn begin() -> Self {
        Self {
            order: crate::screenshot_output::clipboard::begin_copy(),
            change: Self::pasteboard_change(),
        }
    }

    fn pasteboard_change() -> Option<isize> {
        use objc2::runtime::AnyObject;
        use objc2::{class, msg_send};
        if cfg!(test) {
            return Some(0);
        }
        objc2::rc::autoreleasepool(|_| unsafe {
            let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            (!board.is_null()).then(|| msg_send![board, changeCount])
        })
    }

    fn unchanged(&self, latest: bool, current: Option<isize>) -> bool {
        latest && self.change.is_some() && self.change == current
    }

    fn is_current(&self) -> bool {
        self.unchanged(
            crate::screenshot_output::clipboard::is_latest(self.order),
            Self::pasteboard_change(),
        )
    }
}

fn finish_current_read(reads: &AtomicU64, read: u64) -> bool {
    reads
        .compare_exchange(
            read,
            read.wrapping_add(1),
            Ordering::Relaxed,
            Ordering::Relaxed,
        )
        .is_ok()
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
        let turn = CaptureTurn::current(cx);
        cx.spawn(async move |cx| {
            emptied.await;
            cx.update(|cx| {
                if turn.is_current(cx) {
                    recognise(target, line_breaks, frozen, true, cx);
                }
            });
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

const CAPTURE_SETTLE: Duration = Duration::from_millis(150);

#[cfg(target_os = "macos")]
fn live_area_without_picker(
    target: &ScreenCaptureTarget,
    picker: &[u32],
) -> Option<image::DynamicImage> {
    let ScreenCaptureTarget::Area { screen, bounds } = target else {
        return None;
    };
    let rect = (
        bounds.position().x(),
        bounds.position().y(),
        bounds.size().width(),
        bounds.size().height(),
    );
    let bgra = crate::overlay_backdrop::grab_without_picker(screen, rect, picker)?;
    let (width, height) = bgra.dimensions();
    let rgb =
        cap_gpui_kernels::frame::crop_bgra_to_rgb(&bgra, (width, height), (0, 0, width, height))?;
    image::RgbImage::from_raw(width, height, rgb).map(image::DynamicImage::ImageRgb8)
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
    let pickerless = !picker_held && cx.global::<AppWindows>().overlays.is_empty();
    #[cfg(target_os = "macos")]
    let cards_were_up = app_windows::hide_cards_for_screenshot(cx);
    #[cfg(target_os = "macos")]
    let picker_numbers = if frozen.is_none()
        && matches!(target, ScreenCaptureTarget::Area { .. })
        && !pickerless
        && !cards_were_up
        && !bar_hold.was_up
    {
        app_windows::picker_window_numbers(cx)
    } else {
        Vec::new()
    };
    #[cfg(target_os = "macos")]
    let picker_was_up = app_windows::hide_target_for_screenshot(cx) || cards_were_up;
    #[cfg(not(target_os = "macos"))]
    let picker_was_up = picker_held || app_windows::prepare_for_screenshot_capture(cx);
    let turn = CaptureTurn::current(cx);
    let chrome = crate::pinned_screenshots::hold_chrome_for_capture(cx);
    let chrome_was_up = picker_was_up || chrome.was_up || bar_hold.was_up;
    let settle = should_settle(chrome_was_up, frozen.is_some());
    let settings = Settings::load();
    let keep_line_breaks = line_breaks.keep(&settings);
    let (started, started_receiver) = tokio::sync::oneshot::channel();
    #[cfg(target_os = "macos")]
    let picker_numbers = if chrome.was_up {
        Vec::new()
    } else {
        picker_numbers
    };
    let grab = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            let started = std::time::Instant::now();
            #[cfg(target_os = "macos")]
            if !picker_numbers.is_empty() {
                let area = target.clone();
                let capture = tokio::task::spawn_blocking(move || {
                    live_area_without_picker(&area, &picker_numbers)
                });
                if let Ok(Ok(Some(image))) = tokio::time::timeout(CAPTURE_SETTLE, capture).await {
                    tracing::info!(
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "text capture excluded picker"
                    );
                    return Ok(image);
                }
            }
            let remaining = CAPTURE_SETTLE.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                tokio::time::sleep(remaining).await;
            }
        }
        grab_image(frozen, || async move {
            crate::screenshot::capture_screen(target)
                .await
                .map_err(|error| anyhow::anyhow!("capturing the selection: {error:#}"))
        })
        .await
    });
    let read = begin_read(anchor, Some(started_receiver), cx);
    #[cfg(target_os = "macos")]
    let pending = PendingCopy::begin();
    let activity = crate::screenshot::CaptureActivity::begin(cx);
    cx.spawn(async move |cx| {
        let _activity = activity;
        let image = grab.await;
        let current = cx.update(|cx| {
            crate::controls_window::show_after_capture(bar_hold, cx);
            chrome.release(cx);
            let current = turn.is_current(cx);
            if !picker_held {
                turn.restore_after_text_grab(pickerless, cx);
            }
            current && READS.load(Ordering::Relaxed) == read
        });
        let result = match image {
            Ok(image) if current => {
                #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
                if let Some(wait) = cx.update(|cx| download::prompt(false, cx))
                    && (wait.await.is_err()
                        || !cx.update(|cx| {
                            turn.is_current(cx)
                                && READS.load(Ordering::Relaxed) == read
                                && pending.is_current()
                                && RecordingSession::global(cx).read(cx).phase == Phase::Idle
                        }))
                {
                    cx.update(|cx| {
                        if finish_current_read(&READS, read) {
                            toast::close(cx);
                        }
                    });
                    return;
                }
                #[cfg(target_os = "macos")]
                cx.update(prepare_recognition);
                let _ = started.send(());
                Some(
                    gpui_tokio::Tokio::spawn_result(
                        cx,
                        read_image(image, settings, keep_line_breaks),
                    )
                    .await,
                )
            }
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        };
        cx.update(|cx| {
            let latest = finish_current_read(&READS, read);
            let result = result.filter(|_| latest && current && turn.is_current(cx));
            #[cfg(target_os = "macos")]
            let result = result.filter(|_| allow_delivery(&pending, cx));
            let written = if picker_held {
                let written = finish_held_read(result.as_ref(), held_picker, cx);
                turn.restore_after_text_grab(pickerless, cx);
                written
            } else {
                None
            };
            if let Some(result) = result {
                deliver(
                    result,
                    anchor,
                    written,
                    #[cfg(target_os = "macos")]
                    pending,
                    cx,
                );
            }
        });
    })
    .detach();
}

async fn read_image(
    image: image::DynamicImage,
    settings: Settings,
    keep_line_breaks: bool,
) -> anyhow::Result<Found> {
    let started = std::time::Instant::now();
    let found = tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        let found = recognize_image(image, settings.language.as_deref(), keep_line_breaks);
        #[cfg(not(target_os = "macos"))]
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
}

/// The end of a read the picker was held for: the clip goes on the clipboard
/// while Cap has the keyboard, then the windows this capture held close, and
/// only those.
fn finish_held_read(
    result: Option<&anyhow::Result<Found>>,
    held: Vec<gpui::AnyWindowHandle>,
    cx: &mut App,
) -> Option<Written> {
    let written = result.and_then(|result| write_while_focused(result, cx));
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

/// The bubble for a recognition that failed. Linux reads with the system's
/// Tesseract: the first time it is missing, the bubble says how to install it.
fn failed_kind(error: &anyhow::Error) -> toast::Kind {
    #[cfg(target_os = "linux")]
    if engine::needs_tesseract(error) {
        let (kind, mark_shown) = tesseract_hint(tesseract_hint_shown(), engine::install_command());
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

#[cfg(target_os = "macos")]
fn allow_delivery(pending: &PendingCopy, cx: &mut App) -> bool {
    if pending.is_current() {
        return true;
    }
    tracing::info!("text capture superseded by a newer copy");
    toast::close_reading(cx);
    false
}

/// What every recognition ends in: the result on the clipboard with the sound,
/// and a bubble at the selection saying what was copied or that nothing was
/// found there. A link from a code is offered (Open, Copy) rather than copied,
/// unless "Ask before opening links" is off.
fn deliver(
    result: anyhow::Result<Found>,
    anchor: Option<toast::Anchor>,
    written: Option<Written>,
    #[cfg(target_os = "macos")] pending: PendingCopy,
    cx: &mut App,
) {
    let found = match result {
        Ok(found) => found,
        Err(error) => {
            #[cfg(target_os = "macos")]
            if error.root_cause().to_string() == reader_macos::NOT_READY {
                tracing::info!("text capture reached its foreground deadline");
                toast::show(toast::Kind::NotReady, anchor, cx);
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    cx.update(|cx| start_apple_reader_if_idle(true, cx));
                })
                .detach();
                return;
            }
            tracing::error!("capture text failed: {error:#}");
            toast::show(failed_kind(&error), anchor, cx);
            return;
        }
    };
    let Some(clip) = found.clip() else {
        #[cfg(target_os = "macos")]
        prepare_layout_if_idle(reader_macos::needs_layout_model(&found.recognized), cx);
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
    let Written { before, result } = if let Some(written) = written {
        written
    } else {
        let before = cx.read_from_clipboard();
        #[cfg(target_os = "macos")]
        if !allow_delivery(&pending, cx) {
            return;
        }
        Written {
            before,
            result: write_clip(&clip, cx),
        }
    };
    if let Err(error) = result {
        tracing::error!("copying the recognised text failed: {error}");
        toast::show(toast::Kind::ClipboardFailed { before }, anchor, cx);
        return;
    }
    #[cfg(target_os = "macos")]
    if matches!(clip, Clip::Text(_)) {
        prepare_layout_if_idle(reader_macos::needs_layout_model(&found.recognized), cx);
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
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if let Some(wait) = download::prompt(false, cx) {
        let pending = PendingCopy::begin();
        let turn = CaptureTurn::current(cx);
        cx.spawn(async move |cx| {
            if wait.await.is_ok() {
                cx.update(|cx| {
                    if turn.is_current(cx) && pending.is_current() {
                        read_file(path, cx);
                    }
                });
            }
        })
        .detach();
        return;
    }
    read_file(path, cx);
}

fn read_file(path: std::path::PathBuf, cx: &mut App) {
    #[cfg(target_os = "macos")]
    prepare_recognition(cx);
    let read = begin_read(None, None, cx);
    #[cfg(target_os = "macos")]
    let pending = PendingCopy::begin();
    let task = cx
        .background_executor()
        .spawn(async move { found_from_file(&path) });
    let activity = crate::screenshot::CaptureActivity::begin(cx);
    cx.spawn(async move |cx| {
        let _activity = activity;
        let result = task.await.map_err(anyhow::Error::msg);
        cx.update(|cx| {
            if finish_current_read(&READS, read) {
                #[cfg(target_os = "macos")]
                if !allow_delivery(&pending, cx) {
                    return;
                }
                deliver(
                    result,
                    None,
                    None,
                    #[cfg(target_os = "macos")]
                    pending,
                    cx,
                );
            }
        });
    })
    .detach();
}

/// What recognition found in an image file, with the saved line-break and
/// link settings, as a live capture's `Found`.
fn found_from_file(path: &Path) -> Result<Found, String> {
    found_from_file_with(path, &Settings::load(), true)
}

fn found_from_file_with(
    path: &Path,
    settings: &Settings,
    interactive: bool,
) -> Result<Found, String> {
    #[cfg(not(target_os = "macos"))]
    let _ = interactive;
    #[cfg(any(target_os = "macos", windows, target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let recognized = reader_macos::read(
            reader_macos::Source::File(path.to_path_buf()),
            settings.language.as_deref(),
            settings.keep_line_breaks,
            interactive,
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
    keep_line_breaks: bool,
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
    drop(image);
    reader_macos::read(
        reader_macos::Source::Staged(std::sync::Arc::new(file)),
        language,
        keep_line_breaks,
        true,
    )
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

#[cfg(target_os = "macos")]
fn prepare_recognition(cx: &mut App) {
    if cfg!(test) || !SUPPORTED {
        return;
    }
    prepare_layout_if_idle(true, cx);
}

#[cfg(target_os = "macos")]
fn prepare_layout_if_idle(needed: bool, cx: &mut App) {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if download::uses_model(Settings::load().language.as_deref()) {
        return;
    }
    start_apple_reader_if_idle(needed, cx);
}

#[cfg(target_os = "macos")]
fn start_apple_reader_if_idle(needed: bool, cx: &mut App) {
    use crate::meetings_ui::live::{self, Live, LiveEvent};
    use std::cell::RefCell;
    use std::rc::Rc;

    let Some(session) = RecordingSession::try_global(cx) else {
        return;
    };
    if !needed || session.read(cx).phase != Phase::Idle || live::recording(cx) {
        return;
    }
    live_text::prime();
    let Some((writer, finished)) = reader_macos::prepare_layout() else {
        return;
    };
    let cancel = Rc::new(RefCell::new(Some(writer)));
    let screen = cancel.clone();
    let recording = cx.observe(&session, move |session, cx| {
        if session.read(cx).phase != Phase::Idle {
            drop(screen.take());
        }
    });
    let meeting = Live::global(cx).map(|live| {
        cx.subscribe(&live, move |_, event: &LiveEvent, cx| {
            if matches!(event, LiveEvent::Changed) && live::recording(cx) {
                drop(cancel.take());
            }
        })
    });
    cx.spawn(async move |_| {
        let _ = finished.await;
        drop((recording, meeting));
    })
    .detach();
}

pub struct FileClip {
    pub clip: Clip,
    #[cfg(target_os = "macos")]
    needs_layout: bool,
}

impl FileClip {
    pub fn write(&self, cx: &mut App) -> Result<(), String> {
        write_clip(&self.clip, cx)?;
        #[cfg(target_os = "macos")]
        prepare_layout_if_idle(self.needs_layout, cx);
        Ok(())
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn frame_reader(cx: &mut App) -> Option<tokio::sync::oneshot::Receiver<()>> {
    download::prompt(false, cx)
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn guard_frame_copy(order: u64) -> impl Fn() -> bool {
    let pending = PendingCopy {
        order,
        change: PendingCopy::pasteboard_change(),
    };
    move || pending.is_current()
}

pub(crate) fn clip_from_frame(path: &Path) -> Result<Option<FileClip>, String> {
    read_clip(path, &Settings::load(), true)
}

pub fn clip_from_file(path: &Path) -> Result<Option<FileClip>, String> {
    clip_from_file_with(path, &Settings::load())
}

fn clip_from_file_with(path: &Path, settings: &Settings) -> Result<Option<FileClip>, String> {
    read_clip(path, settings, false)
}

fn read_clip(
    path: &Path,
    settings: &Settings,
    interactive: bool,
) -> Result<Option<FileClip>, String> {
    let found = found_from_file_with(path, settings, interactive)?;
    Ok(found.clip().map(|clip| FileClip {
        #[cfg(target_os = "macos")]
        needs_layout: matches!(clip, Clip::Text(_))
            && reader_macos::needs_layout_model(&found.recognized),
        clip,
    }))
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
    if !cfg!(test) {
        return write_pasteboard(clip);
    }
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(clip.text().to_string()));
    Ok(())
}

#[cfg(target_os = "macos")]
fn write_pasteboard(clip: &Clip) -> Result<(), String> {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyObject, Bool};
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    autoreleasepool(|_| unsafe {
        let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pasteboard.is_null() {
            return Err(crate::i18n::tr::dialog::clipboard::unavailable().to_string());
        }
        let text_type = NSString::from_str("public.utf8-plain-text");
        let value = NSString::from_str(clip.text());
        let _: isize = msg_send![pasteboard, clearContents];
        let url_written = match clip {
            Clip::Text(_) => true,
            Clip::Link(_) | Clip::CodeLink(_) => {
                let url_type = NSString::from_str("public.url");
                let url: Bool = msg_send![pasteboard, setString: &*value, forType: &*url_type];
                url.as_bool()
            }
        };
        let text: Bool = msg_send![pasteboard, setString: &*value, forType: &*text_type];
        if url_written && text.as_bool() {
            Ok(())
        } else {
            Err(crate::i18n::tr::dialog::clipboard::unavailable().to_string())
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
