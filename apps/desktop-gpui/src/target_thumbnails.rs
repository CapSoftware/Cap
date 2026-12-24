//! Live thumbnails for the display and window pickers.
//!
//! A port of the Tauri app's `thumbnails` module
//! (`apps/desktop/src-tauri/src/thumbnails/{mod,mac}.rs`) plus the refresh
//! policy the frontend wraps around it (`utils/queries.ts:29-77` and
//! `routes/(window-chrome)/new-main/index.tsx`).
//!
//! What is ported literally:
//!
//! * `THUMBNAIL_WIDTH`/`THUMBNAIL_HEIGHT` = 320x180 (`mod.rs:21-22`) and
//!   `normalize_thumbnail_dimensions` (`mod.rs:44-87`) — a uniform Lanczos3
//!   downscale to *fit* 320x180, centre-composited onto a fully transparent
//!   320x180 canvas. Never upscales past the box, but *does* upscale a smaller
//!   source: the scale is `min(320/w, 180/h)` with no `.min(1.0)` clamp, so a
//!   160x90 capture comes back as a full-bleed 320x180.
//! * The capture itself (`mac.rs:7-42`): a display filter with **no** window
//!   exclusions — Cap's own windows deliberately appear in display thumbnails —
//!   a `with_desktop_independent_window` filter for windows. The pixel buffer
//!   is requested at thumbnail size with the cursor hidden.
//! * The pixel conversions (`mac.rs:111-275`): the four 32-bit channel orders
//!   and video-range NV12, through the same RAII `CVPixelBufferLock`.
//! * Sequencing: one shareable-content fetch per batch and one capture at a
//!   time within each batch (`mod.rs:88-137`).
//! * The refresh policy: 5s cheap-list staleness, 10s thumbnail staleness, an
//!   idle prewarm shortly after launch, and signature-driven refetch while a
//!   picker is open (see the constants and `*_signature` below).
//!
//! Deliberate deviations:
//!
//! * Windows and Linux capture at full resolution, so a source more than
//!   eight times the thumbnail is box-averaged before the Lanczos3 pass
//!   (`cap_gpui_kernels::thumbnail::fit_centered_capture`).
//! * No base64 and no PNG round-trip. The Tauri command has to hand bytes to a
//!   webview; here the RGBA buffer goes straight to `RenderImage`, which skips
//!   a PNG encode and a base64 encode per target per refresh.
//! * Results stream out of the batch one target at a time instead of landing as
//!   one `Vec` at the end. The order and the concurrency are unchanged — this
//!   only means a 40-window picker fills in progressively instead of staying
//!   blank for the whole sweep, which a single IPC reply could not do.
//! * App icons cross the channel as PNG bytes rather than as `gpui::Image`; the
//!   wrap is free and it keeps the capture future's captured state boring.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use gpui::RenderImage;
use image::RgbaImage;
use scap_targets::{DisplayId, WindowId};

use crate::devices::{DisplayOption, WindowOption};

/// `THUMBNAIL_WIDTH` (`thumbnails/mod.rs:21`).
pub const THUMBNAIL_WIDTH: u32 = 320;
/// `THUMBNAIL_HEIGHT` (`thumbnails/mod.rs:22`).
pub const THUMBNAIL_HEIGHT: u32 = 180;

/// `CAPTURE_LIST_STALE_TIME` (`new-main/index.tsx:131`) — how often the cheap,
/// thumbnail-less target list is re-read while a picker is open.
pub const LIST_STALE_TIME: Duration = Duration::from_secs(5);

/// `CAPTURE_THUMBNAIL_STALE_TIME` (`new-main/index.tsx:133`), which is also the
/// `refetchInterval` on `listDisplaysWithThumbnails` (`utils/queries.ts:75`)
/// that the editor sidebar inherits — display thumbnails go stale on a timer,
/// window thumbnails only on a signature change.
pub const THUMBNAIL_STALE_TIME: Duration = Duration::from_secs(10);

/// `window.setTimeout(run, 250)` — the fallback branch of
/// `scheduleTargetListPrewarm` (`new-main/index.tsx:1955-1959`). gpui has no
/// `requestIdleCallback`, so the fallback *is* the implementation; the 1500ms
/// idle timeout is the deadline that branch would have used anyway.
pub const PREWARM_DELAY: Duration = Duration::from_millis(250);

/// A ScreenCaptureKit request that has not answered by now is treated as hung.
/// A healthy 320x180 thumbnail or shareable-content read takes milliseconds.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long thumbnail captures stay paused after a native operation stalls.
const CAPTURE_HANG_PAUSE: Duration = Duration::from_secs(5 * 60);

static CAPTURE_PAUSE: CapturePause = CapturePause::new();

pub fn captures_paused() -> bool {
    CAPTURE_PAUSE.active_at(std::time::Instant::now())
}

struct CapturePause(std::sync::Mutex<Option<std::time::Instant>>);

impl CapturePause {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(None))
    }

    fn active_at(&self, now: std::time::Instant) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|until| now < until)
    }

    fn start_at(&self, now: std::time::Instant) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(now + CAPTURE_HANG_PAUSE);
    }
}

/// `None` when `future` outlives `limit`, which also starts `pause`.
async fn within_capture_timeout<T>(
    what: &'static str,
    limit: Duration,
    pause: &CapturePause,
    future: impl std::future::Future<Output = T>,
) -> Option<T> {
    match tokio::time::timeout(limit, future).await {
        Ok(value) => Some(value),
        Err(_) => {
            tracing::warn!(
                what,
                timeout_ms = limit.as_millis() as u64,
                pause_secs = CAPTURE_HANG_PAUSE.as_secs(),
                "thumbnail capture did not answer; pausing thumbnail captures"
            );
            pause.start_at(std::time::Instant::now());
            None
        }
    }
}

#[cfg(any(target_os = "macos", test))]
async fn finish_thumbnail_capture<T, E, Stop>(
    captured: Option<Result<T, E>>,
    limit: Duration,
    pause: &CapturePause,
    request_stop: impl FnOnce() -> Stop,
) -> Option<Result<T, E>>
where
    Stop: std::future::Future<Output = anyhow::Result<()>>,
{
    if matches!(captured, Some(Err(_))) {
        return captured;
    }

    if let Some(Err(error)) =
        within_capture_timeout("stopping thumbnail stream", limit, pause, request_stop()).await
    {
        tracing::warn!(
            ?error,
            "could not stop thumbnail stream; pausing thumbnail captures"
        );
        pause.start_at(std::time::Instant::now());
    }
    captured
}

/// A card's images. Both halves are optional and independent: a window can have
/// an icon and no thumbnail (capture refused) or the reverse (no bundle icon).
#[derive(Clone, Default)]
pub struct TargetThumb {
    pub image: Option<Arc<RenderImage>>,
    pub app_icon: Option<Arc<gpui::Image>>,
}

/// One display's worth of progress from a capture batch.
pub enum DisplayEvent {
    /// The freshly enumerated list this batch is capturing from, sent before
    /// the first capture. `collect_displays_with_thumbnails` re-lists rather
    /// than trusting the caller's list (`thumbnails/mod.rs:91`), so the rows and
    /// their thumbnails always agree.
    Listed(Vec<DisplayOption>),
    Captured(DisplayId, Arc<RenderImage>),
}

/// One window's worth of progress from a capture batch.
pub enum WindowEvent {
    Listed(Vec<WindowOption>),
    Captured {
        id: WindowId,
        image: Option<Arc<RenderImage>>,
        /// Raw PNG bytes from `Window::app_icon()` (`thumbnails/mod.rs:113-122`).
        app_icon: Option<Vec<u8>>,
        entry: CapturedWindow,
    },
}

/// What a window thumbnail was captured from: the row's
/// [`window_entry_signature`] and the capture time.
#[derive(Clone, Debug)]
pub struct CapturedWindow {
    signature: String,
    at: std::time::Instant,
}

impl CapturedWindow {
    pub fn new(window: &WindowOption, at: std::time::Instant) -> Self {
        Self {
            signature: window_entry_signature(window),
            at,
        }
    }
}

/// Per-view thumbnail state.
///
/// Deliberately *not* an app-global. gpui's sprite atlas is per-window
/// (`Window::drop_image` evicts from the calling window's atlas only), so an
/// `Arc<RenderImage>` shared between the main window and the editor would need
/// every eviction fanned out to every window that had ever painted it. Keeping
/// one cache per view makes replacement a local `window.drop_image(old)`, the
/// same shape `MainWindow::set_recents` already uses.
///
/// It also happens to be what the Tauri app does: the main window and the
/// editor are separate webviews with separate TanStack `QueryClient`s, so
/// `listWindowsWithThumbnails` is cached — and captured — once per window there
/// too.
#[derive(Default)]
pub struct ThumbnailCache {
    displays: HashMap<String, Arc<RenderImage>>,
    windows: HashMap<String, TargetThumb>,
    /// What each window thumbnail in `windows` was captured from, so a sweep
    /// only re-captures the windows that changed or have gone stale.
    window_entries: HashMap<String, CapturedWindow>,
    /// Signature of the list the cached display thumbnails were captured from.
    display_signature: Option<String>,
    window_signature: Option<String>,
    display_inflight: bool,
    window_inflight: bool,
    /// Set once the launch prewarm has been scheduled, so it never runs twice.
    prewarmed: bool,
}

impl ThumbnailCache {
    pub fn display(&self, id: &DisplayId) -> TargetThumb {
        TargetThumb {
            image: self.displays.get(&id.to_string()).cloned(),
            app_icon: None,
        }
    }

    pub fn window(&self, id: &WindowId) -> TargetThumb {
        self.windows
            .get(&id.to_string())
            .cloned()
            .unwrap_or_default()
    }

    /// Install a display thumbnail, handing back whatever it replaced so the
    /// caller can evict it from the window's atlas.
    #[must_use = "the replaced image has to be dropped from the window's atlas"]
    pub fn insert_display(
        &mut self,
        id: &DisplayId,
        image: Arc<RenderImage>,
    ) -> Option<Arc<RenderImage>> {
        self.displays.insert(id.to_string(), image)
    }

    #[must_use = "the replaced image has to be dropped from the window's atlas"]
    pub fn insert_window(
        &mut self,
        id: &WindowId,
        image: Option<Arc<RenderImage>>,
        app_icon: Option<Arc<gpui::Image>>,
        entry: CapturedWindow,
    ) -> Option<Arc<RenderImage>> {
        let key = id.to_string();
        let slot = self.windows.entry(key.clone()).or_default();
        // A refresh that failed to capture must not blank a thumbnail that is
        // already on screen: only a real capture replaces one. Same for the
        // icon, which the Tauri card keeps for the life of the row.
        let replaced = match image {
            Some(image) => {
                self.window_entries.insert(key, entry);
                slot.image.replace(image)
            }
            None => None,
        };
        if app_icon.is_some() {
            slot.app_icon = app_icon;
        }
        replaced
    }

    /// Drop cache entries for targets that are no longer in the list, handing
    /// the images back for atlas eviction. Reconciliation is by id, so a
    /// refresh only ever *adds* to what is already showing.
    #[must_use = "the pruned images have to be dropped from the window's atlas"]
    pub fn retain_displays(&mut self, list: &[DisplayOption]) -> Vec<Arc<RenderImage>> {
        let live: std::collections::HashSet<String> =
            list.iter().map(|display| display.id.to_string()).collect();
        let mut dropped = Vec::new();
        self.displays.retain(|id, image| {
            if live.contains(id) {
                true
            } else {
                dropped.push(image.clone());
                false
            }
        });
        dropped
    }

    #[must_use = "the pruned images have to be dropped from the window's atlas"]
    pub fn retain_windows(&mut self, list: &[WindowOption]) -> Vec<Arc<RenderImage>> {
        let live: std::collections::HashSet<String> =
            list.iter().map(|window| window.id.to_string()).collect();
        let mut dropped = Vec::new();
        self.windows.retain(|id, thumb| {
            if live.contains(id) {
                true
            } else {
                dropped.extend(thumb.image.clone());
                false
            }
        });
        self.window_entries.retain(|id, _| live.contains(id));
        dropped
    }

    pub fn captured_windows(&self) -> HashMap<String, CapturedWindow> {
        self.window_entries.clone()
    }

    pub fn display_inflight(&self) -> bool {
        self.display_inflight
    }

    pub fn window_inflight(&self) -> bool {
        self.window_inflight
    }

    pub fn set_display_inflight(&mut self, inflight: bool) {
        self.display_inflight = inflight;
    }

    pub fn set_window_inflight(&mut self, inflight: bool) {
        self.window_inflight = inflight;
    }

    /// `displayThumbnailsSignature` (`new-main/index.tsx:2617-2620`): the
    /// signature of the list the last successful capture ran against.
    pub fn set_display_signature(&mut self, signature: String) {
        self.display_signature = Some(signature);
    }

    pub fn set_window_signature(&mut self, signature: String) {
        self.window_signature = Some(signature);
    }

    /// The `signature !== undefined && thumbnailsSignature() !== signature`
    /// half of the refetch effects (`new-main/index.tsx:2621-2639`).
    pub fn displays_stale(&self, list: &[DisplayOption]) -> bool {
        self.display_signature.as_deref() != Some(display_signature(list).as_str())
    }

    pub fn windows_stale(&self, list: &[WindowOption]) -> bool {
        self.window_signature.as_deref() != Some(window_signature(list).as_str())
    }

    /// `cancelScheduledTargetListPrewarm` guards the Tauri prewarm against
    /// re-entry; this is the same one-shot latch.
    pub fn take_prewarm(&mut self) -> bool {
        if self.prewarmed {
            return false;
        }
        self.prewarmed = true;
        true
    }
}

/// The card's thumbnail block, shared by the main window's picker and the
/// editor's "record a new clip" picker because both render `TargetCard`.
///
/// A 1:1 read of `TargetCard.tsx:366-401`:
///
/// * `relative h-19 w-full overflow-hidden bg-gray-4/40` — the 76px block.
/// * the thumbnail as `object-cover w-full h-full`, or, when there is none (or
///   the `<img>` errored), `flex items-center justify-center bg-gray-4` with a
///   24px icon at `text-gray-9 opacity-70`.
/// * the app icon `absolute inset-0` on a `bg-black/45` scrim, drawn
///   `h-16 w-16 max-h-[55%] max-w-[55%] rounded-lg border border-black/20
///   object-contain`. 55% of 76px is what actually binds, so it lands at ~42px.
/// * `absolute inset-0 border border-black/5 opacity-60` — a hairline that
///   keeps a pale thumbnail from bleeding into the card.
/// * `absolute inset-x-0 bottom-0 h-10 bg-linear-to-t from-black/40` — the
///   scrim under the labels.
///
/// The card's `overflow-hidden rounded-lg` does the corner clipping in the
/// Tauri app. gpui content masks are rectangles — a child's paint (and an
/// `img()` above all) is *not* clipped to the parent's rounded corners — so
/// every full-bleed layer here carries the card's top rounding itself: 7px,
/// the card's 8px radius minus the 1px border the slot sits inside. The
/// slot's bottom edge is mid-card and stays square, exactly like the `h-19`
/// block over there.
pub fn render_thumbnail_slot(
    thumb: TargetThumb,
    icon: &'static str,
    theme: crate::theme::Theme,
) -> gpui::Div {
    use gpui::prelude::FluentBuilder as _;
    use gpui::{
        Hsla, IntoElement as _, ParentElement as _, Styled as _, StyledImage as _, div, hsla, img,
        linear_color_stop, linear_gradient, px, svg,
    };

    let black = |alpha: f32| hsla(0., 0., 0., alpha);
    const RADIUS: f32 = 8.;
    let glass = |light: f32, dark: f32| {
        if theme.is_dark() {
            hsla(0., 0., 1., dark)
        } else {
            hsla(0., 0., 0., light)
        }
    };

    div()
        .relative()
        .w_full()
        .h(px(84.))
        .overflow_hidden()
        .rounded(px(RADIUS))
        .bg(glass(0.04, 0.08))
        .child(match thumb.image {
            Some(image) => img(image)
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .rounded(px(RADIUS))
                .into_any_element(),
            None => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS))
                .bg(glass(0.04, 0.08))
                .child(
                    // `svg()` does not inherit `text_color`; the fallback icon
                    // has to set its own or it paints black.
                    svg()
                        .path(icon)
                        .size(px(24.))
                        .text_color(Hsla::from(theme.gray_9)),
                )
                .into_any_element(),
        })
        .when_some(thumb.app_icon, |this, app_icon| {
            this.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(RADIUS))
                    .bg(black(0.45))
                    .child(
                        img(app_icon)
                            .w(px(64.))
                            .h(px(64.))
                            .max_w(gpui::relative(0.55))
                            .max_h(gpui::relative(0.55))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(black(0.2))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
            )
        })
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(RADIUS))
                .border_1()
                .border_color(glass(0.08, 0.1)),
        )
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(40.))
                .rounded_b(px(RADIUS))
                .bg(linear_gradient(
                    0.,
                    linear_color_stop(black(0.4), 0.),
                    linear_color_stop(black(0.), 1.),
                )),
        )
}

/// `createWindowSignature` (`new-main/index.tsx:376-398`): every field that can
/// change what a window's thumbnail should look like, joined per item with `:`
/// and across items with `|`.
///
/// The join characters and the field order are the source's; the *numeric*
/// formatting is Rust's, because the string never leaves this process — it is
/// only ever compared against another string this function produced.
pub fn window_signature(list: &[WindowOption]) -> String {
    list.iter()
        .map(window_entry_signature)
        .collect::<Vec<_>>()
        .join("|")
}

pub fn window_entry_signature(window: &WindowOption) -> String {
    let (x, y) = window.position.unwrap_or((0., 0.));
    let (width, height) = window.size.unwrap_or((0, 0));
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}",
        window.id,
        window.app,
        window.label,
        x,
        y,
        width,
        height,
        window.refresh_rate.unwrap_or(0.),
    )
}

/// Whether a sweep has to capture `window` again: it is new, its last capture
/// missed, it moved, resized, or changed since, or its thumbnail is at least
/// [`THUMBNAIL_STALE_TIME`] old. A sweep only runs when the list signature
/// changed, so the age rule keeps the refresh that any list change (a focus
/// switch reorders it) used to give every window, without re-capturing a
/// window captured moments ago on every step of a drag.
pub fn window_needs_capture(
    captured: &HashMap<String, CapturedWindow>,
    window: &WindowOption,
    now: std::time::Instant,
) -> bool {
    captured.get(&window.id.to_string()).is_none_or(|entry| {
        entry.signature != window_entry_signature(window)
            || now.saturating_duration_since(entry.at) >= THUMBNAIL_STALE_TIME
    })
}

/// `createDisplaySignature` (`new-main/index.tsx:400-408`): id, name, refresh
/// rate. A display has no position to move to, so those three are the whole
/// identity as far as its thumbnail is concerned.
pub fn display_signature(list: &[DisplayOption]) -> String {
    list.iter()
        .map(|display| format!("{}:{}:{}", display.id, display.label, display.refresh_rate))
        .collect::<Vec<_>>()
        .join("|")
}

/// The source's aspect ratio fitted inside the 320x180 thumbnail canvas.
#[cfg(any(target_os = "macos", test))]
pub fn fitted_capture_size(source: Option<(f64, f64)>) -> (usize, usize) {
    let Some((width, height)) = source else {
        return (THUMBNAIL_WIDTH as usize, THUMBNAIL_HEIGHT as usize);
    };
    if width <= 0. || height <= 0. {
        return (THUMBNAIL_WIDTH as usize, THUMBNAIL_HEIGHT as usize);
    }
    let scale = (THUMBNAIL_WIDTH as f64 / width).min(THUMBNAIL_HEIGHT as f64 / height);
    (
        (width * scale).round().clamp(1., THUMBNAIL_WIDTH as f64) as usize,
        (height * scale).round().clamp(1., THUMBNAIL_HEIGHT as f64) as usize,
    )
}

/// `normalize_thumbnail_dimensions` (`thumbnails/mod.rs:44-87`), verbatim.
#[cfg(any(target_os = "macos", test))]
pub fn normalize_thumbnail_dimensions(image: &RgbaImage) -> RgbaImage {
    cap_gpui_kernels::thumbnail::fit_centered(image, THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT)
}

/// Run a capture sweep somewhere it is allowed to be non-`Send`.
///
/// ScreenCaptureKit handles are held across awaits on a single-threaded
/// runtime. The completion callbacks can wake it from their dispatch queue.
///
/// The consequence is that a sweep cannot be aborted mid-capture — dropping the
/// caller's task closes the `flume` receiver instead, and the very next `send`
/// ends the loop. Sweeps are one capture deep, so that is at most one wasted
/// screenshot.
async fn run_capture<F, Fut>(make: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    let joined = tokio::task::spawn_blocking(move || {
        match tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
        {
            Ok(runtime) => runtime.block_on(make()),
            Err(error) => tracing::error!("could not start the thumbnail runtime: {error}"),
        }
    })
    .await;
    if let Err(error) = joined {
        tracing::error!("thumbnail capture task failed: {error}");
    }
}

/// Enumerate the displays, then capture each one in turn, streaming the
/// results. `collect_displays_with_thumbnails` (`thumbnails/mod.rs:88-105`).
pub async fn capture_displays(events: flume::Sender<DisplayEvent>) {
    // On the app's runtime: KWin is asked over D-Bus, which the sweep's own
    // runtime has no reactor for.
    #[cfg(target_os = "linux")]
    wayland_desktop::refresh().await;
    run_capture(move || capture_displays_inner(events)).await
}

/// On GNOME every portal screenshot flashes the screen, plays the shutter
/// sound and may ask the user first, so a Wayland display thumbnail never
/// takes one of its own: it is cut from a grab Cap made anyway. KWin answers
/// without any of that, so on Plasma the thumbnails stay live.
#[cfg(target_os = "linux")]
pub mod wayland_desktop {
    use std::sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    };

    use image::{DynamicImage, RgbImage, RgbaImage};
    use scap_targets::DisplayId;

    static LATEST: Mutex<Vec<(DisplayId, RgbaImage)>> = Mutex::new(Vec::new());

    pub fn remember(images: Vec<(DisplayId, RgbImage)>) {
        for (id, image) in images {
            remember_display(id, DynamicImage::ImageRgb8(image));
        }
    }

    pub fn remember_display(id: DisplayId, image: DynamicImage) {
        if image.width() == 0 || image.height() == 0 {
            return;
        }
        let thumbnail = cap_gpui_kernels::thumbnail::fit_centered_capture(
            image,
            super::THUMBNAIL_WIDTH,
            super::THUMBNAIL_HEIGHT,
        );
        let mut latest = LATEST.lock().unwrap_or_else(PoisonError::into_inner);
        match latest.iter_mut().find(|(known, _)| *known == id) {
            Some(slot) => slot.1 = thumbnail,
            None => latest.push((id, thumbnail)),
        }
    }

    /// Only a Display screenshot is a whole display: a Window or Area one
    /// would put part of the screen in the display's card.
    pub fn remember_screenshot(
        target: &cap_recording::sources::screen_capture::ScreenCaptureTarget,
        image: &DynamicImage,
    ) -> Option<std::thread::JoinHandle<()>> {
        let cap_recording::sources::screen_capture::ScreenCaptureTarget::Display { id } = target
        else {
            return None;
        };
        let (id, image) = (id.clone(), image.clone());
        std::thread::Builder::new()
            .name("display-thumbnail".into())
            .spawn(move || remember_display(id, image))
            .inspect_err(
                |error| tracing::debug!(%error, "display thumbnails: could not start the cut"),
            )
            .ok()
    }

    pub fn thumbnail(id: &DisplayId) -> Option<RgbaImage> {
        LATEST
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, thumbnail)| thumbnail.clone())
    }

    static NO_LIVE_GRAB: AtomicBool = AtomicBool::new(false);

    pub async fn refresh() {
        if !cap_recording::screenshot::uses_wayland_portal() || NO_LIVE_GRAB.load(Ordering::Relaxed)
        {
            return;
        }
        match cap_recording::screenshot::capture_kwin_displays().await {
            Ok(images) => {
                if let Err(error) = tokio::task::spawn_blocking(move || remember(images)).await {
                    tracing::debug!(%error, "display thumbnails: KWin grab task failed");
                }
            }
            Err(error) => {
                if !cap_recording::screenshot::kwin_screenshots_wanted() {
                    NO_LIVE_GRAB.store(true, Ordering::Relaxed);
                }
                tracing::debug!("display thumbnails: no live grab: {error:#}");
            }
        }
    }
}

/// The window twin. `collect_windows_with_thumbnails` (`thumbnails/mod.rs:107-137`)
/// also reads `Window::app_icon()` per row, which is what the card's centred
/// icon-on-scrim overlay paints. Windows whose thumbnail in `current` is still
/// up to date are listed but not captured again.
pub async fn capture_windows(
    events: flume::Sender<WindowEvent>,
    current: HashMap<String, CapturedWindow>,
) {
    run_capture(move || capture_windows_inner(events, current)).await
}

async fn capture_displays_inner(events: flume::Sender<DisplayEvent>) {
    let targets = crate::devices::list_display_targets();
    if events
        .send(DisplayEvent::Listed(
            targets.iter().map(|(option, _)| option.clone()).collect(),
        ))
        .is_err()
    {
        return;
    }

    let Some(Some(content)) = within_capture_timeout(
        "shareable content",
        CAPTURE_TIMEOUT,
        &CAPTURE_PAUSE,
        shareable_content(),
    )
    .await
    else {
        return;
    };

    let total = targets.len();
    let mut captured = 0usize;
    for (option, display) in targets {
        if captures_paused() {
            return;
        }
        let Some(capture) = capture_display_thumbnail(&display, content.retained()).await else {
            return;
        };
        let Some(rgba) = capture else {
            tracing::debug!(id = %option.id, "display thumbnail capture missed");
            continue;
        };
        captured += 1;
        if events
            .send(DisplayEvent::Captured(
                option.id,
                crate::library::rgba_to_render_image(rgba),
            ))
            .is_err()
        {
            return;
        }
    }
    tracing::debug!(captured, total, "display thumbnail sweep finished");
}

async fn capture_windows_inner(
    events: flume::Sender<WindowEvent>,
    current: HashMap<String, CapturedWindow>,
) {
    #[cfg(target_os = "windows")]
    let mut window_cache = scap_targets::platform::WindowListCache::default();
    #[cfg(target_os = "windows")]
    let targets = crate::devices::list_window_targets_inner(&mut window_cache);
    #[cfg(not(target_os = "windows"))]
    let targets = crate::devices::list_window_targets();
    let total = targets.len();
    let mut captured = 0usize;
    if events
        .send(WindowEvent::Listed(
            targets.iter().map(|(option, _)| option.clone()).collect(),
        ))
        .is_err()
    {
        return;
    }
    let now = std::time::Instant::now();
    let targets: Vec<_> = targets
        .into_iter()
        .filter(|(option, _)| window_needs_capture(&current, option, now))
        .collect();
    if targets.is_empty() {
        tracing::debug!(total, "window thumbnails all current");
        return;
    }

    let Some(Some(content)) = within_capture_timeout(
        "shareable content",
        CAPTURE_TIMEOUT,
        &CAPTURE_PAUSE,
        shareable_content(),
    )
    .await
    else {
        return;
    };

    for (option, window) in targets {
        if captures_paused() {
            return;
        }
        let Some(capture) = capture_window_thumbnail(&window, content.retained()).await else {
            return;
        };
        let image = capture.map(crate::library::rgba_to_render_image);
        #[cfg(target_os = "windows")]
        let app_icon = window_cache.app_icon(&window);
        #[cfg(not(target_os = "windows"))]
        let app_icon = window.app_icon();
        let app_icon = app_icon.filter(|bytes| !bytes.is_empty());
        if image.is_some() {
            captured += 1;
        }
        if image.is_none() && app_icon.is_none() {
            tracing::debug!(id = %option.id, app = %option.app, "window thumbnail capture missed");
            continue;
        }
        if events
            .send(WindowEvent::Captured {
                entry: CapturedWindow::new(&option, std::time::Instant::now()),
                id: option.id,
                image,
                app_icon,
            })
            .is_err()
        {
            return;
        }
    }
    tracing::debug!(captured, total, "window thumbnail sweep finished");
}

// -- macOS capture ---------------------------------------------------------

#[cfg(target_os = "macos")]
mod platform {
    use cidre::{arc, cv, sc};
    use image::RgbaImage;
    use scap_screencapturekit::{Capturer, Frame, VideoFrame};
    use tracing::warn;

    use super::normalize_thumbnail_dimensions;

    /// The shareable content one capture batch shares, the way
    /// `capture_*_thumbnail` in `thumbnails/mac.rs:7-20` shares the Tauri app's
    /// cached `get_shareable_content()`. This app has no such cache, so the
    /// batch fetches once and hands the same handle to every target rather than
    /// paying for a window-server round trip per card.
    ///
    /// The `current_process` fallback is `recording.rs:684-697`'s: a machine
    /// that has not granted screen recording yet answers `current()` with an
    /// empty display list.
    pub async fn shareable_content() -> Option<arc::R<sc::ShareableContent>> {
        match sc::ShareableContent::current().await {
            Ok(content) if !content.displays().is_empty() => {
                tracing::debug!(
                    displays = content.displays().len(),
                    windows = content.windows().len(),
                    "thumbnail sweep shareable content"
                );
                Some(content)
            }
            Ok(content) => match sc::ShareableContent::current_process().await {
                Ok(process) if !process.displays().is_empty() => Some(process),
                // Empty content resolves every capture to a silent `None`;
                // say so once per sweep or a permission gap looks like a
                // rendering bug.
                _ => {
                    warn!(
                        "shareable content came back empty; thumbnail captures will all miss \
                         (screen-recording permission?)"
                    );
                    Some(content)
                }
            },
            Err(error) => {
                warn!(error = ?error, "could not read shareable content for thumbnails");
                None
            }
        }
    }

    /// `capture_display_thumbnail` (`mac.rs:7-12`).
    ///
    /// `as_content_filter` excludes nothing, which is not an oversight: Cap's
    /// own windows show up in display thumbnails in the Tauri app and the
    /// picker is expected to look the same here.
    pub async fn capture_display_thumbnail(
        display: &scap_targets::Display,
        content: arc::R<sc::ShareableContent>,
    ) -> Option<Option<RgbaImage>> {
        let size = display
            .physical_size()
            .map(|size| (size.width(), size.height()));
        let Some(filter) = display.raw_handle().as_content_filter(content) else {
            return Some(None);
        };
        capture_thumbnail_from_filter(
            "display thumbnail",
            filter,
            super::fitted_capture_size(size),
        )
        .await
    }

    /// `capture_window_thumbnail` (`mac.rs:14-20`).
    pub async fn capture_window_thumbnail(
        window: &scap_targets::Window,
        content: arc::R<sc::ShareableContent>,
    ) -> Option<Option<RgbaImage>> {
        let size = window
            .physical_size()
            .map(|size| (size.width(), size.height()));
        let Some(sc_window) = window.raw_handle().as_sc(content) else {
            return Some(None);
        };
        let filter = sc::ContentFilter::with_desktop_independent_window(&sc_window);
        capture_thumbnail_from_filter("window thumbnail", filter, super::fitted_capture_size(size))
            .await
    }

    // An owned stream lets us request a stop even when no frame arrives.
    // SCScreenshotManager's single-frame API has no cancellation handle (#2339).
    async fn capture_thumbnail_from_filter(
        what: &'static str,
        filter: arc::R<sc::ContentFilter>,
        (width, height): (usize, usize),
    ) -> Option<Option<RgbaImage>> {
        let mut config = sc::StreamCfg::new();
        config.set_width(width);
        config.set_height(height);
        config.set_pixel_format(cv::PixelFormat::_32_BGRA);
        config.set_scales_to_fit(true);
        config.set_shows_cursor(false);

        let (sender, receiver) = flume::bounded(1);
        let mut frame_sender = Some(sender.clone());
        let capturer = match Capturer::builder(filter, config)
            .with_output_sample_buf_cb(move |frame| {
                if let Frame::Screen(frame) = frame
                    && matches!(
                        frame.info().status,
                        None | Some(sc::FrameStatus::Complete | sc::FrameStatus::Started)
                    )
                    && let Some(sender) = frame_sender.take()
                {
                    let _ = sender.try_send(Ok(frame));
                }
            })
            .with_stop_with_err_cb(move |_, error| {
                let _ = sender.try_send(Err(error.retained()));
            })
            .build()
        {
            Ok(capturer) => capturer,
            Err(error) => {
                warn!(?error, "could not create thumbnail stream");
                return Some(None);
            }
        };

        let captured = super::within_capture_timeout(
            what,
            super::CAPTURE_TIMEOUT,
            &super::CAPTURE_PAUSE,
            async {
                capturer.start().await?;
                receiver.recv_async().await.ok().transpose()
            },
        )
        .await;
        let captured = super::finish_thumbnail_capture(
            captured,
            super::CAPTURE_TIMEOUT,
            &super::CAPTURE_PAUSE,
            || {
                let (completed, acknowledgement) = tokio::sync::oneshot::channel();
                capturer.stop_with_completion(move |error| {
                    let result = error.map_or(Ok(()), |error| Err(error.retained().into()));
                    let _ = completed.send(result);
                });
                async move { acknowledgement.await? }
            },
        )
        .await?;
        match captured {
            Ok(frame) => Some(frame.and_then(thumbnail_from_frame)),
            Err(error) => {
                warn!(?error, "thumbnail stream failed");
                Some(None)
            }
        }
    }

    fn thumbnail_from_frame(frame: VideoFrame) -> Option<RgbaImage> {
        let Some(image_buf) = frame.image_buf() else {
            warn!("Sample buffer missing image data");
            return None;
        };
        let mut image_buf = image_buf.retained();

        let width = image_buf.width();
        let height = image_buf.height();
        if width == 0 || height == 0 {
            warn!(
                width = width,
                height = height,
                "Captured thumbnail had empty dimensions"
            );
            return None;
        }

        let pixel_format = image_buf.pixel_format();

        let lock = match PixelBufferLock::new(
            image_buf.as_mut(),
            cv::pixel_buffer::LockFlags::READ_ONLY,
        ) {
            Ok(lock) => lock,
            Err(err) => {
                warn!(error = ?err, "Failed to lock pixel buffer for thumbnail");
                return None;
            }
        };

        let rgba_data = match pixel_format {
            cv::PixelFormat::_32_BGRA
            | cv::PixelFormat::_32_RGBA
            | cv::PixelFormat::_32_ARGB
            | cv::PixelFormat::_32_ABGR => {
                // Safe: `lock` is live for the whole call, so the base address
                // and stride it reports describe a readable mapping.
                unsafe {
                    super::convert_32bit_pixel_buffer(
                        lock.base_address(),
                        lock.bytes_per_row(),
                        width,
                        height,
                        channel_order(pixel_format),
                    )
                }?
            }
            cv::PixelFormat::_420V => unsafe {
                super::convert_nv12_pixel_buffer(
                    super::Nv12Planes {
                        y: lock.base_address_of_plane(0),
                        y_stride: lock.bytes_per_row_of_plane(0),
                        y_height: lock.height_of_plane(0),
                        uv: lock.base_address_of_plane(1),
                        uv_stride: lock.bytes_per_row_of_plane(1),
                        uv_height: lock.height_of_plane(1),
                    },
                    width,
                    height,
                    super::Nv12Range::Video,
                )
            }?,
            other => {
                warn!(?other, "Unsupported pixel format for thumbnail capture");
                return None;
            }
        };

        let Some(img) = RgbaImage::from_raw(width as u32, height as u32, rgba_data) else {
            warn!("Failed to construct RGBA image for thumbnail");
            return None;
        };
        Some(normalize_thumbnail_dimensions(&img))
    }

    fn channel_order(value: cv::PixelFormat) -> super::ChannelOrder {
        match value {
            cv::PixelFormat::_32_BGRA => super::ChannelOrder::Bgra,
            cv::PixelFormat::_32_RGBA => super::ChannelOrder::Rgba,
            cv::PixelFormat::_32_ARGB => super::ChannelOrder::Argb,
            cv::PixelFormat::_32_ABGR => super::ChannelOrder::Abgr,
            // `capture_thumbnail_from_filter` only reaches the conversion
            // for the four 32-bit orders; anything else has already
            // returned. Mirrors the source's `_ => unreachable!()`.
            other => unreachable!("unsupported 32-bit pixel format {other:?}"),
        }
    }

    /// `PixelBufferLock` (`mac.rs:277-318`) and the `CVPixelBuffer*` externs
    /// below it — cidre does not surface the plane accessors, so the C
    /// functions are declared here exactly as the Tauri module declares them.
    struct PixelBufferLock<'a> {
        buffer: &'a mut cv::PixelBuf,
        flags: cv::pixel_buffer::LockFlags,
    }

    impl<'a> PixelBufferLock<'a> {
        fn new(
            buffer: &'a mut cv::PixelBuf,
            flags: cv::pixel_buffer::LockFlags,
        ) -> cidre::os::Result<Self> {
            unsafe { buffer.lock_base_addr(flags) }.result()?;
            Ok(Self { buffer, flags })
        }

        fn base_address(&self) -> *const u8 {
            unsafe { cv_pixel_buffer_get_base_address(self.buffer) as *const u8 }
        }

        fn bytes_per_row(&self) -> usize {
            unsafe { cv_pixel_buffer_get_bytes_per_row(self.buffer) }
        }

        fn base_address_of_plane(&self, plane_index: usize) -> *const u8 {
            unsafe {
                cv_pixel_buffer_get_base_address_of_plane(self.buffer, plane_index) as *const u8
            }
        }

        fn bytes_per_row_of_plane(&self, plane_index: usize) -> usize {
            unsafe { cv_pixel_buffer_get_bytes_per_row_of_plane(self.buffer, plane_index) }
        }

        fn height_of_plane(&self, plane_index: usize) -> usize {
            unsafe { cv_pixel_buffer_get_height_of_plane(self.buffer, plane_index) }
        }
    }

    impl Drop for PixelBufferLock<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = self.buffer.unlock_lock_base_addr(self.flags);
            }
        }
    }

    unsafe fn cv_pixel_buffer_get_base_address(buffer: &cv::PixelBuf) -> *mut std::ffi::c_void {
        unsafe extern "C" {
            fn CVPixelBufferGetBaseAddress(pixel_buffer: &cv::PixelBuf) -> *mut std::ffi::c_void;
        }

        unsafe { CVPixelBufferGetBaseAddress(buffer) }
    }

    unsafe fn cv_pixel_buffer_get_bytes_per_row(buffer: &cv::PixelBuf) -> usize {
        unsafe extern "C" {
            fn CVPixelBufferGetBytesPerRow(pixel_buffer: &cv::PixelBuf) -> usize;
        }

        unsafe { CVPixelBufferGetBytesPerRow(buffer) }
    }

    unsafe fn cv_pixel_buffer_get_base_address_of_plane(
        buffer: &cv::PixelBuf,
        plane_index: usize,
    ) -> *mut std::ffi::c_void {
        unsafe extern "C" {
            fn CVPixelBufferGetBaseAddressOfPlane(
                pixel_buffer: &cv::PixelBuf,
                plane_index: usize,
            ) -> *mut std::ffi::c_void;
        }

        unsafe { CVPixelBufferGetBaseAddressOfPlane(buffer, plane_index) }
    }

    unsafe fn cv_pixel_buffer_get_bytes_per_row_of_plane(
        buffer: &cv::PixelBuf,
        plane_index: usize,
    ) -> usize {
        unsafe extern "C" {
            fn CVPixelBufferGetBytesPerRowOfPlane(
                pixel_buffer: &cv::PixelBuf,
                plane_index: usize,
            ) -> usize;
        }

        unsafe { CVPixelBufferGetBytesPerRowOfPlane(buffer, plane_index) }
    }

    unsafe fn cv_pixel_buffer_get_height_of_plane(
        buffer: &cv::PixelBuf,
        plane_index: usize,
    ) -> usize {
        unsafe extern "C" {
            fn CVPixelBufferGetHeightOfPlane(
                pixel_buffer: &cv::PixelBuf,
                plane_index: usize,
            ) -> usize;
        }

        unsafe { CVPixelBufferGetHeightOfPlane(buffer, plane_index) }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use cap_recording::screenshot::capture_screenshot;
    use cap_recording::sources::screen_capture::ScreenCaptureTarget;
    use image::RgbaImage;

    #[derive(Clone)]
    pub struct ShareableContent;

    impl ShareableContent {
        pub fn retained(&self) -> Self {
            self.clone()
        }
    }

    pub async fn shareable_content() -> Option<ShareableContent> {
        Some(ShareableContent)
    }

    pub async fn capture_display_thumbnail(
        display: &scap_targets::Display,
        _content: ShareableContent,
    ) -> Option<Option<RgbaImage>> {
        super::within_capture_timeout(
            "display thumbnail",
            super::CAPTURE_TIMEOUT,
            &super::CAPTURE_PAUSE,
            capture_target_thumbnail(ScreenCaptureTarget::Display { id: display.id() }),
        )
        .await
    }

    pub async fn capture_window_thumbnail(
        window: &scap_targets::Window,
        _content: ShareableContent,
    ) -> Option<Option<RgbaImage>> {
        super::within_capture_timeout(
            "window thumbnail",
            super::CAPTURE_TIMEOUT,
            &super::CAPTURE_PAUSE,
            capture_target_thumbnail(ScreenCaptureTarget::Window { id: window.id() }),
        )
        .await
    }

    async fn capture_target_thumbnail(target: ScreenCaptureTarget) -> Option<RgbaImage> {
        #[cfg(target_os = "linux")]
        if cap_recording::screenshot::uses_wayland_portal() {
            return super::wayland_desktop_thumbnail(&target);
        }

        let image = match capture_screenshot(target).await {
            Ok(image) => image,
            Err(error) => {
                tracing::warn!(%error, "target thumbnail capture failed");
                return None;
            }
        };

        if image.width() == 0 || image.height() == 0 {
            return None;
        }

        Some(cap_gpui_kernels::thumbnail::fit_centered_capture(
            image,
            super::THUMBNAIL_WIDTH,
            super::THUMBNAIL_HEIGHT,
        ))
    }
}

use platform::{capture_display_thumbnail, capture_window_thumbnail, shareable_content};

#[cfg(target_os = "linux")]
fn wayland_desktop_thumbnail(
    target: &cap_recording::sources::screen_capture::ScreenCaptureTarget,
) -> Option<RgbaImage> {
    match target {
        cap_recording::sources::screen_capture::ScreenCaptureTarget::Display { id } => {
            wayland_desktop::thumbnail(id)
        }
        _ => None,
    }
}

// -- pixel conversion ------------------------------------------------------
//
// Split out of the macOS module and taking raw pointers rather than a
// `PixelBufferLock` so the arithmetic can be unit tested against hand-built
// buffers on any host.

#[cfg(test)]
use cap_gpui_kernels::frame::ycbcr_to_rgb;
#[cfg(any(target_os = "macos", test))]
pub use cap_gpui_kernels::frame::{ChannelOrder, Nv12Range};
#[cfg(any(target_os = "macos", test))]
use cap_gpui_kernels::frame::{convert_32bit_rows, convert_nv12_planes};

/// `convert_32bit_pixel_buffer` (`thumbnails/mac.rs:111-160`).
///
/// # Safety
/// `base_ptr` must be the base address of a locked pixel buffer holding at
/// least `bytes_per_row * height` readable bytes.
#[cfg(target_os = "macos")]
unsafe fn convert_32bit_pixel_buffer(
    base_ptr: *const u8,
    bytes_per_row: usize,
    width: usize,
    height: usize,
    order: ChannelOrder,
) -> Option<Vec<u8>> {
    if base_ptr.is_null() {
        tracing::warn!("Pixel buffer base address was null");
        return None;
    }

    let total_len = bytes_per_row.checked_mul(height)?;
    let raw_data = unsafe { std::slice::from_raw_parts(base_ptr, total_len) };
    convert_32bit_rows(raw_data, bytes_per_row, width, height, order)
}

/// The plane geometry `convert_nv12_pixel_buffer` reads out of the lock.
#[cfg(target_os = "macos")]
struct Nv12Planes {
    y: *const u8,
    y_stride: usize,
    y_height: usize,
    uv: *const u8,
    uv_stride: usize,
    uv_height: usize,
}

/// `convert_nv12_pixel_buffer` (`thumbnails/mac.rs:168-254`).
///
/// # Safety
/// Both plane pointers must address at least `stride * plane_height` readable
/// bytes of a locked pixel buffer.
#[cfg(target_os = "macos")]
unsafe fn convert_nv12_pixel_buffer(
    planes: Nv12Planes,
    width: usize,
    height: usize,
    range: Nv12Range,
) -> Option<Vec<u8>> {
    if planes.y.is_null() || planes.uv.is_null() {
        tracing::warn!("NV12 plane base address was null");
        return None;
    }

    if planes.y_stride == 0 || planes.uv_stride == 0 {
        tracing::warn!(
            planes.y_stride,
            planes.uv_stride,
            "NV12 plane bytes per row was zero"
        );
        return None;
    }

    if planes.y_height < height || planes.uv_height < height.div_ceil(2) {
        tracing::warn!(
            planes.y_height,
            planes.uv_height,
            expected_y = height,
            expected_uv = height.div_ceil(2),
            "NV12 plane height smaller than expected",
        );
        return None;
    }

    let y_plane =
        unsafe { std::slice::from_raw_parts(planes.y, planes.y_stride * planes.y_height) };
    let uv_plane =
        unsafe { std::slice::from_raw_parts(planes.uv, planes.uv_stride * planes.uv_height) };

    convert_nv12_planes(
        y_plane,
        planes.y_stride,
        uv_plane,
        planes.uv_stride,
        width,
        height,
        range,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use scap_targets::{DisplayId, WindowId};
    use std::str::FromStr;
    use std::time::Instant;

    fn solid(width: u32, height: u32, colour: [u8; 4]) -> RgbaImage {
        RgbaImage::from_pixel(width, height, image::Rgba(colour))
    }

    #[test]
    fn fitted_capture_size_keeps_the_source_aspect_inside_320x180() {
        // Exact 16:9 fills the whole request.
        assert_eq!(fitted_capture_size(Some((3200., 1800.))), (320, 180));
        // Squarer than 16:9 (the 1706x1410 Chrome window from the probe):
        // height binds, width shrinks -- no right-hand padding for SCK to add.
        assert_eq!(fitted_capture_size(Some((1706., 1410.))), (218, 180));
        // Wider than 16:9: width binds.
        assert_eq!(fitted_capture_size(Some((3440., 1440.))), (320, 134));
        // Tiny sources upscale, same as normalize's locked-in behaviour.
        assert_eq!(fitted_capture_size(Some((100., 50.))), (320, 160));
        // Unknown or degenerate sizes fall back to the flat request.
        assert_eq!(fitted_capture_size(None), (320, 180));
        assert_eq!(fitted_capture_size(Some((0., 1410.))), (320, 180));
    }

    #[test]
    fn normalize_passes_an_exact_target_through_untouched() {
        let source = solid(THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT, [10, 20, 30, 255]);
        let out = normalize_thumbnail_dimensions(&source);
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        assert_eq!(out.as_raw(), source.as_raw());
    }

    #[test]
    fn normalize_degenerate_dimensions_give_a_transparent_canvas() {
        let out = normalize_thumbnail_dimensions(&RgbaImage::new(0, 4));
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        assert!(out.pixels().all(|p| p.0 == [0, 0, 0, 0]));
    }

    /// 16:9 at any size fills the canvas edge to edge -- 3840x2160 scales by
    /// 320/3840 = 180/2160 = 0.0833, so 320x180 exactly, no letterbox.
    #[test]
    fn normalize_sixteen_by_nine_fills_the_canvas() {
        let out = normalize_thumbnail_dimensions(&solid(3840, 2160, [255, 0, 0, 255]));
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        // Every corner is opaque: nothing was letterboxed away.
        for (x, y) in [(0, 0), (319, 0), (0, 179), (319, 179)] {
            assert_eq!(
                out.get_pixel(x, y).0[3],
                255,
                "corner ({x},{y}) is transparent"
            );
        }
    }

    /// 1000x200 is wider than 16:9. scale = min(320/1000, 180/200) = 0.32, so
    /// 320x64 centred with (180-64)/2 = 58 transparent rows top and bottom.
    #[test]
    fn normalize_wide_source_letterboxes_top_and_bottom() {
        let out = normalize_thumbnail_dimensions(&solid(1000, 200, [0, 255, 0, 255]));
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        assert_eq!(
            out.get_pixel(160, 57).0,
            [0, 0, 0, 0],
            "row 57 should be padding"
        );
        assert_eq!(
            out.get_pixel(160, 90).0[3],
            255,
            "the centre row should be image"
        );
        assert_eq!(
            out.get_pixel(160, 122).0,
            [0, 0, 0, 0],
            "row 122 should be padding"
        );
        // Full width: 58 + 64 = 122, so 122..180 is padding again.
        assert_eq!(out.get_pixel(0, 90).0[3], 255);
        assert_eq!(out.get_pixel(319, 90).0[3], 255);
    }

    /// 200x1000 is taller than 16:9. scale = min(320/200, 180/1000) = 0.18, so
    /// 36x180 centred with (320-36)/2 = 142 transparent columns either side.
    #[test]
    fn normalize_tall_source_pillarboxes_left_and_right() {
        let out = normalize_thumbnail_dimensions(&solid(200, 1000, [0, 0, 255, 255]));
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        assert_eq!(
            out.get_pixel(141, 90).0,
            [0, 0, 0, 0],
            "column 141 should be padding"
        );
        assert_eq!(
            out.get_pixel(142, 90).0[3],
            255,
            "column 142 starts the image"
        );
        assert_eq!(
            out.get_pixel(177, 90).0[3],
            255,
            "column 177 ends the image"
        );
        assert_eq!(
            out.get_pixel(178, 90).0,
            [0, 0, 0, 0],
            "column 178 should be padding"
        );
    }

    /// The source clamps `scale` at `f32::MIN_POSITIVE` but never at 1.0, so a
    /// source smaller than the box is scaled *up* to fit it -- 160x90 doubles
    /// to a full-bleed 320x180. Locking that in because it is the behaviour the
    /// Tauri card renders, not because it is the obvious choice.
    #[test]
    fn normalize_upscales_a_smaller_source() {
        let out = normalize_thumbnail_dimensions(&solid(160, 90, [200, 100, 50, 255]));
        assert_eq!(out.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        for (x, y) in [(0, 0), (319, 0), (0, 179), (319, 179)] {
            assert_eq!(
                out.get_pixel(x, y).0[3],
                255,
                "corner ({x},{y}) is transparent"
            );
        }
    }

    /// A 2x1 buffer with a stride wider than the row, so the padding bytes have
    /// to be skipped. Channels: two pixels, hand-swizzled per order.
    #[test]
    fn thirty_two_bit_orders_swizzle_to_rgba() {
        // Pixel A = bytes 1,2,3,4; pixel B = bytes 5,6,7,8; then 4 stride bytes.
        let raw = vec![1, 2, 3, 4, 5, 6, 7, 8, 0xff, 0xff, 0xff, 0xff];

        let bgra = convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Bgra).unwrap();
        assert_eq!(bgra, vec![3, 2, 1, 4, 7, 6, 5, 8]);

        let rgba = convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Rgba).unwrap();
        assert_eq!(rgba, vec![1, 2, 3, 4, 5, 6, 7, 8]);

        let argb = convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Argb).unwrap();
        assert_eq!(argb, vec![2, 3, 4, 1, 6, 7, 8, 5]);

        let abgr = convert_32bit_rows(&raw, 12, 2, 1, ChannelOrder::Abgr).unwrap();
        assert_eq!(abgr, vec![4, 3, 2, 1, 8, 7, 6, 5]);
    }

    #[test]
    fn thirty_two_bit_rejects_a_short_buffer() {
        // One row of 2 pixels needs 8 bytes; give it 6.
        let raw = vec![1, 2, 3, 4, 5, 6];
        assert!(convert_32bit_rows(&raw, 8, 2, 1, ChannelOrder::Bgra).is_none());
    }

    /// Video-range NV12, hand-computed from the source's coefficients.
    ///
    /// Y=16, Cb=Cr=128 is the black point: y_value = 0, chroma = 0, so RGB = 0.
    /// Y=235, Cb=Cr=128 is the white point: 1.164383 * 219 = 254.999... -> 254
    /// after the `as u8` truncation the source uses (not a round).
    /// Y=81, Cb=90, Cr=240 is BT.601 video-range red: r = 1.164383*65 +
    /// 1.596027*112 = 75.68 + 178.75 = 254.4 -> 254; g = 75.68 - 0.391762*-38 -
    /// 0.812968*112 = 75.68 + 14.89 - 91.05 = -0.48 -> 0; b = 75.68 +
    /// 2.017232*-38 = 75.68 - 76.65 = -0.97 -> 0.
    #[test]
    fn nv12_video_range_converts_known_points() {
        assert_eq!(ycbcr_to_rgb(16, 128, 128, Nv12Range::Video), (0, 0, 0));
        assert_eq!(
            ycbcr_to_rgb(235, 128, 128, Nv12Range::Video),
            (254, 254, 254)
        );
        assert_eq!(ycbcr_to_rgb(81, 90, 240, Nv12Range::Video), (254, 0, 0));
        // Below the black point clamps at 0 rather than going negative.
        assert_eq!(ycbcr_to_rgb(0, 128, 128, Nv12Range::Video), (0, 0, 0));
    }

    #[test]
    fn nv12_full_range_leaves_luma_alone() {
        assert_eq!(
            ycbcr_to_rgb(255, 128, 128, Nv12Range::_Full),
            (255, 255, 255)
        );
        assert_eq!(ycbcr_to_rgb(0, 128, 128, Nv12Range::_Full), (0, 0, 0));
    }

    /// A 2x2 NV12 image with padded strides: one 2x2 chroma block, so all four
    /// pixels share Cb/Cr. Luma 16 then 235 across the top row proves the row
    /// stride is honoured and the UV row is reused for both luma rows.
    #[test]
    fn nv12_plane_walk_honours_strides() {
        // y_stride 4 for a width of 2: two padding bytes per row.
        let y_plane = vec![16, 235, 0xaa, 0xaa, 235, 16, 0xaa, 0xaa];
        // uv_stride 4, one chroma row for two luma rows.
        let uv_plane = vec![128, 128, 0xaa, 0xaa];

        let out = convert_nv12_planes(&y_plane, 4, &uv_plane, 4, 2, 2, Nv12Range::Video).unwrap();
        assert_eq!(out.len(), 2 * 2 * 4);
        assert_eq!(&out[0..4], &[0, 0, 0, 255]);
        assert_eq!(&out[4..8], &[254, 254, 254, 255]);
        assert_eq!(&out[8..12], &[254, 254, 254, 255]);
        assert_eq!(&out[12..16], &[0, 0, 0, 255]);
    }

    #[test]
    fn nv12_rejects_a_short_y_row() {
        let y_plane = vec![16];
        let uv_plane = vec![128, 128];
        assert!(convert_nv12_planes(&y_plane, 4, &uv_plane, 4, 2, 1, Nv12Range::Video).is_none());
    }

    fn window(id: &str, app: &str, label: &str) -> WindowOption {
        WindowOption {
            id: WindowId::from_str(id).unwrap(),
            label: label.into(),
            app: app.into(),
            size: Some((1920, 1080)),
            position: Some((0., 0.)),
            refresh_rate: Some(60.),
        }
    }

    fn display(id: &str, label: &str) -> DisplayOption {
        DisplayOption {
            id: DisplayId::from_str(id).unwrap(),
            label: label.into(),
            refresh_rate: 60.,
        }
    }

    #[test]
    fn window_signature_joins_every_field_the_source_joins() {
        let list = [window("1", "Cap", "Main"), window("2", "Cap", "Editor")];
        assert_eq!(
            window_signature(&list),
            "1:Cap:Main:0:0:1920:1080:60|2:Cap:Editor:0:0:1920:1080:60"
        );
    }

    #[test]
    fn window_signature_notices_a_move_a_resize_a_rename_and_a_reorder() {
        let base = [window("1", "Cap", "Main")];

        let mut moved = base.clone();
        moved[0].position = Some((10., 0.));
        assert_ne!(window_signature(&base), window_signature(&moved));

        let mut resized = base.clone();
        resized[0].size = Some((1280, 720));
        assert_ne!(window_signature(&base), window_signature(&resized));

        let mut renamed = base.clone();
        renamed[0].label = "Untitled".into();
        assert_ne!(window_signature(&base), window_signature(&renamed));

        let pair = [window("1", "Cap", "Main"), window("2", "Cap", "Editor")];
        let swapped = [window("2", "Cap", "Editor"), window("1", "Cap", "Main")];
        assert_ne!(window_signature(&pair), window_signature(&swapped));
    }

    #[test]
    fn display_signature_covers_id_name_and_refresh_rate() {
        let list = [display("1", "Built-in"), display("2", "Studio Display")];
        assert_eq!(
            display_signature(&list),
            "1:Built-in:60|2:Studio Display:60"
        );

        let mut renamed = list.clone();
        renamed[1].label = "Sidecar".into();
        assert_ne!(display_signature(&list), display_signature(&renamed));

        let mut slower = list.clone();
        slower[0].refresh_rate = 30.;
        assert_ne!(display_signature(&list), display_signature(&slower));
    }

    #[test]
    fn an_empty_list_has_an_empty_signature() {
        assert_eq!(window_signature(&[]), "");
        assert_eq!(display_signature(&[]), "");
    }

    /// The reconcile-by-id rule: a refresh that produced nothing for a target
    /// still on the list must leave that target's image alone.
    #[test]
    fn a_failed_capture_never_blanks_a_shown_thumbnail() {
        let mut cache = ThumbnailCache::default();
        let id = WindowId::from_str("7").unwrap();
        let image = crate::library::rgba_to_render_image(solid(2, 2, [1, 2, 3, 255]));

        assert!(
            cache
                .insert_window(
                    &id,
                    Some(image.clone()),
                    None,
                    CapturedWindow::new(&window("7", "Cap", "Main"), Instant::now())
                )
                .is_none()
        );
        assert!(cache.window(&id).image.is_some());

        // A refresh with no capture and no icon: the slot survives untouched.
        assert!(
            cache
                .insert_window(
                    &id,
                    None,
                    None,
                    CapturedWindow::new(&window("7", "Cap", "Main"), Instant::now())
                )
                .is_none()
        );
        assert!(cache.window(&id).image.is_some());

        // An icon arriving on its own does not disturb the thumbnail either.
        let icon = Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            vec![0u8; 4],
        ));
        assert!(
            cache
                .insert_window(
                    &id,
                    None,
                    Some(icon),
                    CapturedWindow::new(&window("7", "Cap", "Main"), Instant::now())
                )
                .is_none()
        );
        let thumb = cache.window(&id);
        assert!(thumb.image.is_some());
        assert!(thumb.app_icon.is_some());
    }

    #[test]
    fn replacing_a_thumbnail_hands_back_the_old_one_for_eviction() {
        let mut cache = ThumbnailCache::default();
        let id = DisplayId::from_str("1").unwrap();
        let first = crate::library::rgba_to_render_image(solid(2, 2, [1, 1, 1, 255]));
        let second = crate::library::rgba_to_render_image(solid(2, 2, [2, 2, 2, 255]));

        assert!(cache.insert_display(&id, first.clone()).is_none());
        let replaced = cache.insert_display(&id, second).expect("old image");
        assert!(Arc::ptr_eq(&replaced, &first));
    }

    #[test]
    fn pruning_returns_the_images_of_targets_that_went_away() {
        let mut cache = ThumbnailCache::default();
        let kept = DisplayId::from_str("1").unwrap();
        let gone = DisplayId::from_str("2").unwrap();
        let gone_image = crate::library::rgba_to_render_image(solid(2, 2, [9, 9, 9, 255]));
        let _ = cache.insert_display(
            &kept,
            crate::library::rgba_to_render_image(solid(2, 2, [1; 4])),
        );
        let _ = cache.insert_display(&gone, gone_image.clone());

        let dropped = cache.retain_displays(&[display("1", "Built-in")]);
        assert_eq!(dropped.len(), 1);
        assert!(Arc::ptr_eq(&dropped[0], &gone_image));
        assert!(cache.display(&kept).image.is_some());
        assert!(cache.display(&gone).image.is_none());
    }

    #[test]
    fn staleness_tracks_the_signature_of_the_captured_list() {
        let mut cache = ThumbnailCache::default();
        let list = [window("1", "Cap", "Main")];

        // Nothing captured yet: always stale.
        assert!(cache.windows_stale(&list));

        cache.set_window_signature(window_signature(&list));
        assert!(!cache.windows_stale(&list));

        let mut moved = list.clone();
        moved[0].position = Some((5., 5.));
        assert!(cache.windows_stale(&moved));
    }

    fn insert_captured(cache: &mut ThumbnailCache, window: &WindowOption, at: Instant) {
        let image = crate::library::rgba_to_render_image(solid(2, 2, [1, 2, 3, 255]));
        let _ = cache.insert_window(
            &window.id,
            Some(image),
            None,
            CapturedWindow::new(window, at),
        );
    }

    #[test]
    fn a_sweep_recaptures_only_the_windows_that_changed() {
        let now = Instant::now();
        let mut cache = ThumbnailCache::default();
        let list = [
            window("1", "Cap", "Main"),
            window("2", "Finder", "Downloads"),
            window("3", "Safari", "Docs"),
        ];
        assert!(list.iter().all(|window| window_needs_capture(
            &cache.captured_windows(),
            window,
            now
        )));

        for window in &list[..2] {
            insert_captured(&mut cache, window, now);
        }
        let _ = cache.insert_window(&list[2].id, None, None, CapturedWindow::new(&list[2], now));
        let current = cache.captured_windows();
        assert!(!window_needs_capture(&current, &list[0], now));
        assert!(!window_needs_capture(&current, &list[1], now));
        assert!(window_needs_capture(&current, &list[2], now));

        let mut moved = list[1].clone();
        moved.position = Some((40., 12.));
        let mut resized = list[0].clone();
        resized.size = Some((1280, 720));
        let mut renamed = list[0].clone();
        renamed.label = "Settings".into();
        for changed in [&moved, &resized, &renamed] {
            assert!(window_needs_capture(&current, changed, now));
        }

        cache.set_window_signature(window_signature(&list[..2]));
        let reordered = [list[1].clone(), list[0].clone()];
        assert!(cache.windows_stale(&reordered));
        assert!(
            reordered
                .iter()
                .all(|window| !window_needs_capture(&current, window, now))
        );

        let dropped = cache.retain_windows(&list[1..]);
        assert_eq!(dropped.len(), 1);
        assert!(window_needs_capture(
            &cache.captured_windows(),
            &list[0],
            now
        ));
        assert!(!window_needs_capture(
            &cache.captured_windows(),
            &list[1],
            now
        ));
    }

    #[test]
    fn a_sweep_recaptures_unchanged_windows_once_their_thumbnail_is_stale() {
        let captured_at = Instant::now();
        let mut cache = ThumbnailCache::default();
        let list = [
            window("1", "Cap", "Main"),
            window("2", "Finder", "Downloads"),
        ];
        insert_captured(&mut cache, &list[0], captured_at);
        insert_captured(&mut cache, &list[1], captured_at + Duration::from_secs(4));
        let current = cache.captured_windows();

        let fresh = captured_at + THUMBNAIL_STALE_TIME.saturating_sub(Duration::from_millis(1));
        assert!(!window_needs_capture(&current, &list[0], fresh));
        assert!(!window_needs_capture(&current, &list[1], fresh));

        let stale = captured_at + THUMBNAIL_STALE_TIME;
        assert!(window_needs_capture(&current, &list[0], stale));
        assert!(!window_needs_capture(&current, &list[1], stale));

        let later = captured_at + Duration::from_secs(4) + THUMBNAIL_STALE_TIME;
        assert!(window_needs_capture(&current, &list[1], later));

        insert_captured(&mut cache, &list[0], stale);
        assert!(!window_needs_capture(
            &cache.captured_windows(),
            &list[0],
            stale
        ));
    }

    #[test]
    fn window_signature_is_its_entries_joined() {
        let list = [window("1", "Cap", "Main"), window("2", "Cap", "Editor")];
        assert_eq!(
            window_signature(&list),
            format!(
                "{}|{}",
                window_entry_signature(&list[0]),
                window_entry_signature(&list[1])
            )
        );
    }

    #[test]
    fn prewarm_is_a_one_shot_latch() {
        let mut cache = ThumbnailCache::default();
        assert!(cache.take_prewarm());
        assert!(!cache.take_prewarm());
    }

    /// The nested-runtime trick `run_capture` leans on: a blocking-pool thread
    /// is allowed to stand up its own current-thread runtime and `block_on`,
    /// where a worker thread would panic with "cannot start a runtime from
    /// within a runtime". Asserted here rather than discovered at the first
    /// capture, because the capture itself needs a screen-recording grant and
    /// so cannot be exercised in a test.
    #[test]
    fn a_sweep_runs_on_a_blocking_thread_inside_a_multi_thread_runtime() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let (tx, rx) = flume::unbounded::<&'static str>();
        runtime.block_on(run_capture(move || async move {
            // A yield across an await point, so the inner runtime really has
            // to drive the future rather than complete it on first poll.
            tokio::task::yield_now().await;
            let _ = tx.send("captured");
        }));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec!["captured"]);
    }

    #[test]
    fn a_hung_capture_times_out_inside_a_sweep_and_pauses_captures() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .build()
            .unwrap();
        let pause = Arc::new(CapturePause::new());
        let sweep_pause = pause.clone();
        let (tx, rx) = flume::unbounded();
        runtime.block_on(run_capture(move || async move {
            let hung = within_capture_timeout(
                "test capture",
                Duration::from_millis(20),
                &sweep_pause,
                std::future::pending::<()>(),
            )
            .await;
            let answered = within_capture_timeout(
                "test capture",
                Duration::from_secs(5),
                &sweep_pause,
                async { 7 },
            )
            .await;
            let _ = tx.send((hung, answered));
        }));
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), vec![(None, Some(7))]);
        assert!(pause.active_at(std::time::Instant::now()));
    }

    #[test]
    fn capture_pause_lasts_for_the_hang_pause() {
        let pause = CapturePause::new();
        let now = std::time::Instant::now();
        assert!(!pause.active_at(now));
        pause.start_at(now);
        assert!(pause.active_at(now));
        assert!(pause.active_at(now + CAPTURE_HANG_PAUSE.saturating_sub(Duration::from_millis(1))));
        assert!(!pause.active_at(now + CAPTURE_HANG_PAUSE));
    }

    #[test]
    fn thumbnail_stream_stops_even_when_no_frame_arrives() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let pause = CapturePause::new();
        let stopped = std::cell::Cell::new(false);
        let captured = runtime.block_on(within_capture_timeout(
            "test thumbnail",
            Duration::ZERO,
            &pause,
            std::future::pending::<Result<(), ()>>(),
        ));
        let result = runtime.block_on(finish_thumbnail_capture(
            captured,
            Duration::ZERO,
            &pause,
            || {
                stopped.set(true);
                std::future::ready(Ok(()))
            },
        ));
        assert_eq!(result, None);
        assert!(stopped.get());
        assert!(pause.active_at(std::time::Instant::now()));
    }

    #[test]
    fn thumbnail_frame_survives_stop_acknowledgement_timeout() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let pause = CapturePause::new();
        let (completed, acknowledgement) = tokio::sync::oneshot::channel();
        let stop_requested = std::cell::Cell::new(false);
        let result = runtime.block_on(finish_thumbnail_capture(
            Some(Ok::<_, ()>(42)),
            Duration::ZERO,
            &pause,
            || {
                stop_requested.set(true);
                async move { acknowledgement.await? }
            },
        ));
        assert!(stop_requested.get());
        assert_eq!(result, Some(Ok(42)));
        assert!(pause.active_at(std::time::Instant::now()));
        assert!(completed.is_closed());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_display_thumbnails_come_from_the_last_desktop_grab() {
        use cap_recording::sources::screen_capture::ScreenCaptureTarget;
        let display = |id: &str| ScreenCaptureTarget::Display {
            id: DisplayId::from_str(id).unwrap(),
        };
        let grab = |id: &str, width, height, colour| {
            (
                DisplayId::from_str(id).unwrap(),
                image::RgbImage::from_pixel(width, height, image::Rgb(colour)),
            )
        };
        let centre = |id: &str| {
            let thumbnail = wayland_desktop_thumbnail(&display(id)).expect("a thumbnail");
            assert_eq!(thumbnail.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
            thumbnail
                .get_pixel(THUMBNAIL_WIDTH / 2, THUMBNAIL_HEIGHT / 2)
                .0
        };

        assert!(wayland_desktop_thumbnail(&display("16001")).is_none());

        wayland_desktop::remember(vec![grab("16001", 1920, 1080, [200, 10, 10])]);
        assert_eq!(centre("16001"), [200, 10, 10, 255]);
        assert!(wayland_desktop_thumbnail(&display("16002")).is_none());

        wayland_desktop::remember(vec![grab("16002", 1280, 1024, [10, 10, 200])]);
        assert_eq!(centre("16001"), [200, 10, 10, 255]);
        assert_eq!(centre("16002"), [10, 10, 200, 255]);
        wayland_desktop::remember(vec![grab("16001", 3840, 2160, [10, 200, 10])]);
        assert_eq!(centre("16001"), [10, 200, 10, 255]);
        wayland_desktop::remember(vec![grab("16001", 0, 0, [0, 0, 0])]);
        assert_eq!(centre("16001"), [10, 200, 10, 255]);

        let window = ScreenCaptureTarget::Window {
            id: WindowId::from_str("7").unwrap(),
        };
        assert!(wayland_desktop_thumbnail(&window).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_display_screenshot_feeds_its_wayland_thumbnail() {
        use cap_recording::sources::screen_capture::ScreenCaptureTarget;
        let id = DisplayId::from_str("16010").unwrap();
        let display = ScreenCaptureTarget::Display { id: id.clone() };
        let shot = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1920,
            1080,
            image::Rgb([30, 140, 60]),
        ));
        let area = ScreenCaptureTarget::Area {
            screen: id.clone(),
            bounds: scap_targets::bounds::LogicalBounds::new(
                scap_targets::bounds::LogicalPosition::new(0., 0.),
                scap_targets::bounds::LogicalSize::new(400., 300.),
            ),
        };
        assert!(wayland_desktop::remember_screenshot(&area, &shot).is_none());
        let window = ScreenCaptureTarget::Window {
            id: WindowId::from_str("7").unwrap(),
        };
        assert!(wayland_desktop::remember_screenshot(&window, &shot).is_none());
        assert!(wayland_desktop_thumbnail(&display).is_none());

        wayland_desktop::remember_screenshot(&display, &shot)
            .expect("a display screenshot is cut")
            .join()
            .expect("the cut finishes");
        let thumbnail = wayland_desktop_thumbnail(&display).expect("a thumbnail");
        assert_eq!(thumbnail.dimensions(), (THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT));
        assert_eq!(
            thumbnail
                .get_pixel(THUMBNAIL_WIDTH / 2, THUMBNAIL_HEIGHT / 2)
                .0,
            [30, 140, 60, 255]
        );
    }
}
