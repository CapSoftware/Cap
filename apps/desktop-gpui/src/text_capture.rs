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
pub const WARMED_FOR_KEY: &str = "warmedForOs";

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

    #[cfg(target_os = "macos")]
    fn warmed_for() -> Option<String> {
        store::store_section(STORE_SECTION)
            .get(WARMED_FOR_KEY)
            .and_then(Value::as_str)
            .map(str::to_string)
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
    // The last result's bubble would sit over the new picker.
    toast::close(cx);
    #[cfg(target_os = "macos")]
    warm_up_if_cold();
    app_windows::arm_screenshot_picker(TargetType::Area, cx);
    // After arming: arming drops whatever was pending before.
    set_pending(Some(line_breaks));
}

pub fn cancel_pending() {
    if set_pending(None).is_some() {
        tracing::info!("capture text cancelled");
    }
}

/// Vision compiles its accurate text model on its first use by an app, once
/// per macOS build, and caches it per app: measured 24 s on an M4 mini (a
/// system compiler busy on one core, out of Cap's process), then under 0.1 s.
/// The older engine (21 s) and CPU-only (24 s) compile too, and the fast level
/// misreads words, so the compile is done once in the background instead, from
/// launch and from the picker if it has not run yet. A launch that finds the
/// marker for this macOS build does nothing.
#[cfg(target_os = "macos")]
pub fn warm_up_after_launch(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(1))
            .await;
        warm_up_if_cold();
    })
    .detach();
}

#[cfg(target_os = "macos")]
static WARMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "macos")]
fn warm_up_if_cold() {
    use std::sync::atomic::Ordering;

    let Some(os) = os_build() else {
        return;
    };
    if Settings::warmed_for().as_deref() == Some(os.as_str())
        || WARMING.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("text-capture-warm-up".into())
        .spawn(move || {
            // SAFETY: sets this thread's own QoS class.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let started = std::time::Instant::now();
            match warm_up() {
                Ok(()) => {
                    mark_warm();
                    tracing::info!(
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        os,
                        "text recognition warmed up"
                    );
                }
                Err(error) => tracing::warn!("text recognition warm-up failed: {error}"),
            }
            WARMING.store(false, Ordering::Release);
        });
    if let Err(error) = spawned {
        WARMING.store(false, Ordering::Release);
        tracing::warn!("could not start the text recognition warm-up: {error}");
    }
}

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

#[cfg(target_os = "macos")]
fn is_warm() -> bool {
    os_build().is_some_and(|os| Settings::warmed_for().as_deref() == Some(os.as_str()))
}

#[cfg(target_os = "macos")]
fn mark_warm() {
    if let Some(os) = os_build()
        && Settings::warmed_for().as_deref() != Some(os.as_str())
    {
        save(WARMED_FOR_KEY, Value::String(os));
    }
}

/// `kern.osversion`, the macOS build (`26A434`), which Vision's compiled
/// models are keyed on.
#[cfg(target_os = "macos")]
fn os_build() -> Option<String> {
    let mut buffer = [0u8; 64];
    let mut size = buffer.len();
    // SAFETY: the name is NUL-terminated and the buffer and its size match.
    let status = unsafe {
        libc::sysctlbyname(
            c"kern.osversion".as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let end = buffer[..size].iter().position(|b| *b == 0).unwrap_or(size);
    std::str::from_utf8(&buffer[..end])
        .ok()
        .map(str::to_string)
        .filter(|build| !build.is_empty())
}

/// Said in the same bubble as a text capture's result, where the pointer is.
pub fn show_display_disconnected(cx: &mut App) {
    toast::show(toast::Kind::DisplayDisconnected, None, cx);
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

pub fn capture(target: ScreenCaptureTarget, line_breaks: LineBreaks, cx: &mut App) {
    // Wayland lets only a focused app set the clipboard, and Cap is focused
    // through its picker: the picker stays up, drawing nothing, until the text
    // is on the clipboard.
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal()
        && let Some(emptied) = app_windows::empty_overlays_for_screenshot(cx)
    {
        cx.spawn(async move |cx| {
            emptied.await;
            cx.update(|cx| recognise(target, line_breaks, true, cx));
        })
        .detach();
        return;
    }
    recognise(target, line_breaks, false, cx);
}

/// `picker_held`: the picker is still up (emptied) and closes once the text
/// is on the clipboard.
fn recognise(
    target: ScreenCaptureTarget,
    line_breaks: LineBreaks,
    picker_held: bool,
    cx: &mut App,
) {
    let anchor = toast::Anchor::for_target(&target, cx);
    // Before the one-time model compile for this macOS build has finished, the
    // first recognition waits for it (up to ~25 s), so say so.
    #[cfg(target_os = "macos")]
    if !is_warm() {
        toast::show(toast::Kind::Initializing, anchor, cx);
    }
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    let settle = (!picker_held && app_windows::prepare_for_screenshot_capture(cx))
        | crate::pinned_screenshots::hide_chrome_for_capture(cx)
        | bar_hold.was_up;
    let settings = Settings::load();
    let keep_line_breaks = line_breaks.keep(&settings);
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            // The closed overlays need the same beat a screenshot gives them to
            // leave the screen before the grab.
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let image = crate::screenshot::capture_screen(target)
            .await
            .map_err(|error| anyhow::anyhow!("capturing the selection: {error:#}"))?;
        let started = std::time::Instant::now();
        let found = tokio::task::spawn_blocking(move || {
            let found = recognize_image(image, settings.language.as_deref());
            #[cfg(target_os = "macos")]
            release_freed_frames();
            let found = found?;
            #[cfg(target_os = "macos")]
            mark_warm();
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
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            crate::controls_window::show_after_capture(bar_hold, cx);
            let written = if picker_held {
                let written = write_while_focused(&result, cx);
                app_windows::prepare_for_screenshot_capture(cx);
                written
            } else {
                None
            };
            finished(result, anchor, written, cx)
        });
    })
    .detach();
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
    let windows = cx.global_mut::<AppWindows>();
    let hidden = std::mem::take(&mut windows.main_hidden_for_picker);
    let was_visible = std::mem::take(&mut windows.main_visible_before_picker);
    if hidden && was_visible && RecordingSession::global(cx).read(cx).phase == Phase::Idle {
        app_windows::show_main_window(cx);
    }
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
            toast::show(toast::Kind::Failed, anchor, cx);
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
    #[cfg(target_os = "macos")]
    if !is_warm() {
        toast::show(toast::Kind::Initializing, None, cx);
    }
    let task = cx.background_executor().spawn(async move {
        let found = found_from_file(&path);
        #[cfg(target_os = "macos")]
        if found.is_ok() {
            mark_warm();
        }
        found
    });
    cx.spawn(async move |cx| {
        let result = task.await.map_err(anyhow::Error::msg);
        cx.update(|cx| deliver(result, None, None, cx));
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
        let recognized = recognize_path(path, settings.language.as_deref(), false)?;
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
    recognize_path(file.path(), language, false)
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
        let found = recognize_path(path, settings.language.as_deref(), false)?;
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
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(clip.text().to_string()));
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
