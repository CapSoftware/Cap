//! The desktop under a picker overlay, for the overlay's glass to read.
//!
//! The overlay is a transparent window, so its glass panes would otherwise
//! read only the overlay's own dimming. The overlay asks the window server
//! to leave it out of screen captures for a moment (`NSWindowSharingNone`
//! on macOS, `WDA_EXCLUDEFROMCAPTURE` on Windows: neither changes what is on
//! screen), captures its display, and paints that capture beneath its panes
//! through [`crate::ui::glass::Backdrop`].
//!
//! Linux has no way to leave a window out of a capture short of unmapping
//! it, so its panes keep the plain fallback fill. X11 can still grab a
//! display before a picker maps over it, which is all a frozen screen needs
//! ([`still_supported`]).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use gpui::{AsyncApp, RenderImage, Window};
use scap_targets::DisplayId;

/// A capture older than this is retaken the next time the overlay draws.
pub const STALE_AFTER: Duration = Duration::from_secs(3);

/// How long the panels must hold still before a stale capture is retaken.
pub const SETTLE: Duration = Duration::from_millis(400);

/// The longest a capture may take before the panes give up on it.
const TIMEOUT: Duration = Duration::from_millis(1500);

/// Wayland captures encode and decode a full-layout PNG through the desktop
/// portal, which can exceed `TIMEOUT` on multi-monitor or 4K desktops.
#[cfg(target_os = "linux")]
const WAYLAND_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the main thread runs between leaving the overlay out of captures
/// and capturing. The window server only learns of the change once the run
/// loop turns over: a capture started straight away held the overlay every
/// time on macOS 27, and painted its dimming back under itself. One frame was
/// enough there; this leaves margin.
const EXCLUDE_SETTLE: Duration = Duration::from_millis(40);

pub const SUPPORTED: bool = cfg!(any(target_os = "macos", windows));

/// Set by the picker probe to measure the picker without captures.
static DISABLED: AtomicBool = AtomicBool::new(false);

/// How long the last capture took, start to GPU-ready image, for the probe.
static LAST_CAPTURE_MS: AtomicU64 = AtomicU64::new(0);

pub fn enabled() -> bool {
    SUPPORTED && !DISABLED.load(Ordering::Relaxed)
}

/// Whether a display can be grabbed before a picker opens over it
/// ([`capture_display_bgra`]): everywhere the backdrop works, and on Linux,
/// where nothing has to be left out of a grab taken before the picker maps
/// (X11 directly, Wayland through one portal screenshot of the desktop).
pub fn still_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        SUPPORTED
    }
}

/// [`capture_display_bgra`] for every display. On Wayland one portal
/// screenshot covers them all, so the picker waits for one round trip.
pub async fn capture_displays_bgra(
    mut displays: Vec<DisplayId>,
    cx: &mut AsyncApp,
) -> Vec<(DisplayId, image::RgbaImage)> {
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        return capture_wayland_bgra(displays, cx).await;
    }
    if displays.len() <= 1 {
        let Some(display) = displays.pop() else {
            return Vec::new();
        };
        return match capture_display_bgra(display.clone(), cx).await {
            Some(image) => vec![(display, image)],
            None => Vec::new(),
        };
    }
    if !still_supported() {
        return Vec::new();
    }
    capture_displays_concurrently(displays, |display| spawn_capture_bgra(display.clone(), cx)).await
}

async fn capture_displays_concurrently<D, T, Fut>(
    displays: Vec<D>,
    mut spawn_capture: impl FnMut(&D) -> Fut,
) -> Vec<(D, T)>
where
    Fut: std::future::Future<Output = Option<T>>,
{
    if displays.len() <= 1 {
        let Some(display) = displays.into_iter().next() else {
            return Vec::new();
        };
        let capture = spawn_capture(&display);
        drop(spawn_capture);
        return match capture.await {
            Some(image) => vec![(display, image)],
            None => Vec::new(),
        };
    }
    let captures: Vec<_> = displays.iter().map(&mut spawn_capture).collect();
    drop(spawn_capture);
    let results = futures_util::future::join_all(captures).await;
    displays
        .into_iter()
        .zip(results)
        .filter_map(|(display, image)| image.map(|image| (display, image)))
        .collect()
}

#[cfg(target_os = "linux")]
async fn capture_wayland_bgra(
    displays: Vec<DisplayId>,
    cx: &mut AsyncApp,
) -> Vec<(DisplayId, image::RgbaImage)> {
    let captured = gpui_tokio::Tokio::spawn(cx, async move {
        let captured = tokio::time::timeout(
            WAYLAND_TIMEOUT,
            cap_recording::screenshot::capture_wayland_displays(),
        )
        .await;
        if let Ok(Ok(images)) = &captured {
            let images = images.clone();
            tokio::task::spawn_blocking(move || {
                crate::target_thumbnails::wayland_desktop::remember(images)
            });
        }
        captured
    })
    .await;
    let images = match captured {
        Ok(Ok(Ok(images))) => {
            crate::screenshot::wayland_screenshots_allowed();
            images
        }
        Ok(Ok(Err(error))) => {
            tracing::info!("overlay backdrop: Wayland desktop capture failed: {error:#}");
            return Vec::new();
        }
        Ok(Err(_)) => {
            tracing::info!("overlay backdrop: Wayland desktop capture timed out");
            return Vec::new();
        }
        Err(error) => {
            tracing::debug!(%error, "overlay backdrop: capture task failed");
            return Vec::new();
        }
    };
    cx.background_executor()
        .spawn(async move {
            images
                .into_iter()
                .filter(|(id, _)| displays.contains(id))
                .map(|(id, image)| {
                    let mut image = image::DynamicImage::ImageRgb8(image).into_rgba8();
                    cap_gpui_kernels::frame::swap_red_blue(&mut image);
                    (id, image)
                })
                .collect()
        })
        .await
}

#[cfg(debug_assertions)]
pub fn set_disabled(disabled: bool) {
    DISABLED.store(disabled, Ordering::Relaxed);
}

#[cfg(debug_assertions)]
pub fn last_capture_ms() -> u64 {
    LAST_CAPTURE_MS.load(Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
const CAPTURE_HIDDEN: usize = 0;
#[cfg(windows)]
const CAPTURE_HIDDEN: usize =
    windows_sys::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE as usize;

/// Leave `window` out of screen captures, or put it back. True when the
/// window server now leaves it out: a Windows remote session keeps windows
/// in captures, and then a capture would hold the overlay itself.
#[cfg(any(target_os = "macos", windows))]
fn set_capture_hidden(window: &crate::platform::NativeWindow, hidden: bool) -> bool {
    let reported = crate::platform::set_window_capture_hidden(window, hidden);
    !hidden || reported == CAPTURE_HIDDEN
}

/// Capture `display` with `window` (the overlay on it) left out, at the
/// display's full resolution, ready for the GPU. `None` when the platform
/// cannot leave the overlay out or the capture fails.
///
/// `above` are Cap windows that sit over the overlay (the camera bubble):
/// they are left out too, or the capture would keep them where they were
/// and show them there after they move. One already left out (a Studio
/// camera is) stays that way.
///
/// `stay_hidden` is asked once the capture is done: an overlay that became a
/// recording's outline meanwhile must stay out of captures.
pub async fn capture(
    window: Option<crate::platform::NativeWindow>,
    above: Vec<crate::platform::NativeWindow>,
    display: DisplayId,
    stay_hidden: impl FnOnce(&mut AsyncApp) -> bool,
    cx: &mut AsyncApp,
) -> Option<Arc<RenderImage>> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let window = window?;
        // The overlay must be hidden from captures before one starts and
        // shown again whatever happens to it, so both run here on the main
        // thread with no gpui borrow held: AppKit calls back into gpui.
        if !set_capture_hidden(&window, true) {
            set_capture_hidden(&window, false);
            tracing::debug!("overlay backdrop: this session keeps windows in captures");
            return None;
        }
        let above: Vec<_> = above
            .into_iter()
            .filter(|window| !crate::platform::window_capture_hidden(window))
            .collect();
        for window in &above {
            set_capture_hidden(window, true);
        }
        cx.background_executor().timer(EXCLUDE_SETTLE).await;
        let started = std::time::Instant::now();
        let image = capture_bgra(display, cx).await;
        if !stay_hidden(cx) {
            set_capture_hidden(&window, false);
        }
        for window in &above {
            set_capture_hidden(window, false);
        }
        let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image?
        )]));
        let elapsed_ms = started.elapsed().as_millis() as u64;
        LAST_CAPTURE_MS.store(elapsed_ms, Ordering::Relaxed);
        tracing::debug!(elapsed_ms, "overlay backdrop captured");
        Some(image)
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (window, above, display, stay_hidden, cx);
        None
    }
}

/// `display` as it is now, in gpui's BGRA order, for a picker that has not
/// opened yet (the frozen screen). `None` where there is no such capture.
/// The desktop of `display` alone, as `capture_display_bgra` lays it out:
/// the wallpaper and the desktop icons, no app windows.
#[cfg(target_os = "macos")]
pub fn desktop_bgra(display: &DisplayId) -> Option<image::RgbaImage> {
    mac::desktop_bgra(display)
}

pub async fn capture_display_bgra(
    display: DisplayId,
    cx: &mut AsyncApp,
) -> Option<image::RgbaImage> {
    if !still_supported() {
        return None;
    }
    capture_bgra(display, cx).await
}

/// The display's pixels in gpui's BGRA order. macOS hands them over in
/// that order already; elsewhere the shared screenshot path is RGB.
async fn capture_bgra(display: DisplayId, cx: &mut AsyncApp) -> Option<image::RgbaImage> {
    spawn_capture_bgra(display, cx).await
}

#[cfg(target_os = "macos")]
fn spawn_capture_bgra(
    display: DisplayId,
    cx: &AsyncApp,
) -> impl std::future::Future<Output = Option<image::RgbaImage>> + use<> {
    let captured = cx
        .background_executor()
        .spawn(async move { mac::display_bgra(&display) });
    let timeout = cx.background_executor().timer(TIMEOUT);
    async move {
        match futures_util::future::select(std::pin::pin!(captured), std::pin::pin!(timeout)).await
        {
            futures_util::future::Either::Left((image, _)) => image,
            futures_util::future::Either::Right(_) => {
                tracing::debug!("overlay backdrop: capture timed out");
                None
            }
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn spawn_capture_bgra(
    display: DisplayId,
    cx: &AsyncApp,
) -> impl std::future::Future<Output = Option<image::RgbaImage>> + use<> {
    let executor = cx.background_executor().clone();
    let captured = gpui_tokio::Tokio::spawn(cx, async move {
        tokio::time::timeout(
            TIMEOUT,
            cap_recording::screenshot::capture_screenshot(
                cap_recording::sources::screen_capture::ScreenCaptureTarget::Display {
                    id: display,
                },
            ),
        )
        .await
    });
    async move {
        let image = match captured.await {
            Ok(Ok(Ok(image))) => image,
            Ok(Ok(Err(error))) => {
                tracing::debug!("overlay backdrop: capture failed: {error:#}");
                return None;
            }
            Ok(Err(_)) => {
                tracing::debug!("overlay backdrop: capture timed out");
                return None;
            }
            Err(error) => {
                tracing::debug!(%error, "overlay backdrop: capture task failed");
                return None;
            }
        };
        Some(
            executor
                .spawn(async move {
                    let mut image = image.into_rgba8();
                    cap_gpui_kernels::frame::swap_red_blue(&mut image);
                    image
                })
                .await,
        )
    }
}

#[cfg(any(target_os = "macos", test))]
fn opaque_bgra(bytes: &[u8], width: usize, height: usize, stride: usize) -> Vec<u8> {
    let row_bytes = width * 4;
    let mut pixels = Vec::with_capacity(width * height);
    for row in bytes.chunks_exact(stride).take(height) {
        pixels.extend(
            row[..row_bytes]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&[b, g, r, _]| [b, g, r, 255]),
        );
    }
    pixels.into_flattened()
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;

    use core_foundation::base::TCFType;
    use core_foundation::data::{CFData, CFDataRef};
    use scap_targets::DisplayId;

    type CGImageRef = *const c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateImage(display: u32) -> CGImageRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
        fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
        fn CGImageGetDataProvider(image: CGImageRef) -> *const c_void;
        fn CGDataProviderCopyData(provider: *const c_void) -> CFDataRef;
        fn CGImageRelease(image: CGImageRef);
    }

    /// Display images are 32-bit little-endian with the alpha byte skipped,
    /// so in memory they are BGRX: one copy per row, and alpha set opaque.
    /// While [`super::exclude_from_grabs`] names windows, the display is put
    /// together from every other on-screen window instead.
    pub fn display_bgra(display: &DisplayId) -> Option<image::RgbaImage> {
        let excluded = super::excluded_windows();
        if !excluded.is_empty() {
            return display_bgra_without(display, &excluded);
        }
        let display = scap_targets::Display::from_id(display)?;
        let image = unsafe { CGDisplayCreateImage(display.raw_handle().inner().id) };
        unsafe { image_bgra(image) }
    }

    /// The display as on screen, less the windows numbered in `excluded`,
    /// at the display's full size.
    fn display_bgra_without(display: &DisplayId, excluded: &[u32]) -> Option<image::RgbaImage> {
        on_screen_bgra(display, None, |_, number| {
            !excluded.contains(&(number as u32))
        })
    }

    /// The display's desktop alone: every on-screen window below the normal
    /// level (the wallpaper, the desktop icons, anything covering them), no
    /// app windows and no menu bar, at the display's full size.
    pub fn desktop_bgra(display: &DisplayId) -> Option<image::RgbaImage> {
        on_screen_bgra(display, None, |layer, _| {
            crate::capture_overlay::is_desktop_layer(layer)
        })
    }

    /// The on-screen windows `keep` accepts (by layer and window number),
    /// drawn front to back over the display's bounds at its full size.
    /// `rect` is a part of the display in points from its top-left; `None`
    /// takes the whole display.
    pub(super) fn on_screen_bgra(
        display: &DisplayId,
        rect: Option<(f64, f64, f64, f64)>,
        keep: impl Fn(i64, i64) -> bool,
    ) -> Option<image::RgbaImage> {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::CFType;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::number::CFNumber;
        use core_foundation::string::{CFString, CFStringRef};

        #[repr(C)]
        #[derive(Clone, Copy)]
        struct CGRect {
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        }
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
            fn CGWindowListCreateImageFromArray(
                bounds: CGRect,
                windows: CFArrayRef,
                options: u32,
            ) -> CGImageRef;
            fn CGDisplayBounds(display: u32) -> CGRect;
            fn CGWindowLevelForKey(key: i32) -> i32;
            static kCGWindowNumber: CFStringRef;
            static kCGWindowLayer: CFStringRef;
        }
        #[link(name = "CoreFoundation", kind = "framework")]
        unsafe extern "C" {
            fn CFArrayCreate(
                allocator: *const c_void,
                values: *const *const c_void,
                count: isize,
                callbacks: *const c_void,
            ) -> CFArrayRef;
        }
        const ON_SCREEN_ONLY: u32 = 1 << 0;
        const BEST_RESOLUTION: u32 = 1 << 3;
        const CURSOR_LEVEL_KEY: i32 = 19;

        let display = scap_targets::Display::from_id(display)?;
        let screen = unsafe { CGDisplayBounds(display.raw_handle().inner().id) };
        let bounds = match rect {
            Some((x, y, width, height)) => CGRect {
                x: screen.x + x,
                y: screen.y + y,
                width,
                height,
            },
            None => screen,
        };
        let list = unsafe {
            let raw = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY, 0);
            if raw.is_null() {
                return None;
            }
            CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
        };
        let (number_key, layer_key) = unsafe {
            (
                CFString::wrap_under_get_rule(kCGWindowNumber),
                CFString::wrap_under_get_rule(kCGWindowLayer),
            )
        };
        // The window server lists its cursor as a window while it draws it
        // in software; a capture never shows it unless asked.
        let cursor_level = i64::from(unsafe { CGWindowLevelForKey(CURSOR_LEVEL_KEY) });
        // Front to back, as listed; the image draws them in that order.
        let ids: Vec<*const c_void> = list
            .iter()
            .filter_map(|window| {
                let field = |key: &CFString| window.find(key)?.downcast::<CFNumber>()?.to_i64();
                let number = field(&number_key)?;
                let layer = field(&layer_key)?;
                (super::below_cursor(layer, cursor_level) && keep(layer, number))
                    .then_some(number as usize as *const c_void)
            })
            .collect();
        if ids.is_empty() {
            return None;
        }
        let image = unsafe {
            let array = CFArrayCreate(
                std::ptr::null(),
                ids.as_ptr(),
                ids.len() as isize,
                std::ptr::null(),
            );
            if array.is_null() {
                return None;
            }
            let array = CFArray::<CFType>::wrap_under_create_rule(array);
            CGWindowListCreateImageFromArray(bounds, array.as_concrete_TypeRef(), BEST_RESOLUTION)
        };
        unsafe { image_bgra(image) }
    }

    /// Whether any window numbered in `numbers` is in the window server's
    /// on-screen list.
    pub fn any_on_screen(numbers: &[u32]) -> bool {
        use core_foundation::array::{CFArray, CFArrayRef};
        use core_foundation::base::CFType;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::number::CFNumber;
        use core_foundation::string::{CFString, CFStringRef};

        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
            static kCGWindowNumber: CFStringRef;
        }
        const ON_SCREEN_ONLY: u32 = 1 << 0;
        const EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

        let list = unsafe {
            let raw = CGWindowListCopyWindowInfo(ON_SCREEN_ONLY | EXCLUDE_DESKTOP_ELEMENTS, 0);
            if raw.is_null() {
                return false;
            }
            CFArray::<CFDictionary<CFString, CFType>>::wrap_under_create_rule(raw)
        };
        let number_key = unsafe { CFString::wrap_under_get_rule(kCGWindowNumber) };
        list.iter().any(|window| {
            window
                .find(&number_key)
                .and_then(|number| number.downcast::<CFNumber>())
                .and_then(|number| number.to_i64())
                .is_some_and(|number| numbers.contains(&(number as u32)))
        })
    }

    /// A 32-bit CGImage as BGRA rows, opaque; the image is released.
    unsafe fn image_bgra(image: CGImageRef) -> Option<image::RgbaImage> {
        if image.is_null() {
            return None;
        }
        let pixels = unsafe {
            let (width, height) = (CGImageGetWidth(image), CGImageGetHeight(image));
            let stride = CGImageGetBytesPerRow(image);
            let data = (CGImageGetBitsPerPixel(image) == 32)
                .then(|| CGDataProviderCopyData(CGImageGetDataProvider(image)))
                .filter(|data| !data.is_null())
                .map(|data| CFData::wrap_under_create_rule(data));
            CGImageRelease(image);
            let data = data?;
            let bytes = data.bytes();
            if width == 0 || height == 0 || stride < width * 4 || bytes.len() < stride * height {
                return None;
            }
            let pixels = super::opaque_bgra(bytes, width, height, stride);
            image::RgbaImage::from_raw(width as u32, height as u32, pixels)
        };
        pixels
    }
}

/// Whether any window numbered in `numbers` is on screen, as the window
/// server lists them. False where it cannot be asked.
pub fn any_on_screen(numbers: &[u32]) -> bool {
    #[cfg(target_os = "macos")]
    {
        mac::any_on_screen(numbers)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = numbers;
        false
    }
}

/// Cap's own windows to leave out of the screen grabs above (the
/// screenshot cards, History and the Studio stack while a picker opens).
static EXCLUDED: std::sync::Mutex<Vec<u32>> = std::sync::Mutex::new(Vec::new());

/// Names the windows the next grabs leave out; an empty list ends it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn below_cursor(layer: i64, cursor_level: i64) -> bool {
    layer < cursor_level
}

pub fn exclude_from_grabs(windows: Vec<u32>) {
    if let Ok(mut excluded) = EXCLUDED.lock() {
        *excluded = windows;
    }
}

/// The recording controls bar, which a recording always leaves out of its own
/// capture. Every grab leaves it out while it is up, picker or not.
static CONTROLS: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

pub fn exclude_controls_from_grabs(window: Option<u32>) {
    if let Ok(mut controls) = CONTROLS.lock() {
        *controls = window;
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn controls_window() -> Option<u32> {
    CONTROLS.lock().ok().and_then(|controls| *controls)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn excluded_windows() -> Vec<u32> {
    let mut excluded = EXCLUDED
        .lock()
        .map(|excluded| excluded.clone())
        .unwrap_or_default();
    with_controls(&mut excluded, controls_window());
    excluded
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn with_controls(excluded: &mut Vec<u32>, controls: Option<u32>) {
    if let Some(controls) = controls
        && !excluded.contains(&controls)
    {
        excluded.push(controls);
    }
}

/// `display`, or `rect` of it in points from its top-left, as on screen less
/// the recording controls bar. `None` while no bar is up.
#[cfg(target_os = "macos")]
pub fn grab_without_controls(
    display: &DisplayId,
    rect: Option<(f64, f64, f64, f64)>,
) -> Option<image::RgbaImage> {
    let controls = controls_window()?;
    mac::on_screen_bgra(display, rect, |_, number| number as u32 != controls)
}

#[cfg(target_os = "macos")]
pub(crate) fn grab_without_picker(
    display: &DisplayId,
    rect: (f64, f64, f64, f64),
    picker: &[u32],
) -> Option<image::RgbaImage> {
    if picker.is_empty() {
        return None;
    }
    let controls = controls_window();
    mac::on_screen_bgra(display, Some(rect), |_, number| {
        let id = number as u32;
        !picker.contains(&id) && controls != Some(id)
    })
}

/// Whether a capture of `size` pixels can stand in for an overlay drawn at
/// `logical` points: the same shape, within a pixel's rounding.
pub fn fits(size: (u32, u32), logical: (f32, f32)) -> bool {
    if size.0 == 0 || size.1 == 0 || logical.0 <= 0. || logical.1 <= 0. {
        return false;
    }
    let scale_x = size.0 as f32 / logical.0;
    let scale_y = size.1 as f32 / logical.1;
    (scale_x / scale_y - 1.).abs() < 0.01
}

/// The overlay's own window, for [`capture`].
pub fn native(window: &Window) -> Option<crate::platform::NativeWindow> {
    crate::platform::native_window(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_keeps_bgra_order_and_skips_row_padding() {
        let bytes = [1, 2, 3, 0, 9, 9, 4, 5, 6, 128, 8, 8];
        assert_eq!(opaque_bgra(&bytes, 1, 2, 6), [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn the_controls_bar_joins_every_grab_exclusion_while_it_is_up() {
        let mut picker = vec![7, 9];
        with_controls(&mut picker, Some(42));
        assert_eq!(picker, vec![7, 9, 42]);
        with_controls(&mut picker, Some(42));
        assert_eq!(picker, vec![7, 9, 42]);
        let mut none = Vec::new();
        with_controls(&mut none, None);
        assert!(none.is_empty());

        exclude_controls_from_grabs(Some(42));
        assert_eq!(controls_window(), Some(42));
        assert!(excluded_windows().contains(&42));
        exclude_controls_from_grabs(None);
        assert_eq!(controls_window(), None);
        assert!(!excluded_windows().contains(&42));
    }

    #[test]
    fn a_rebuilt_display_leaves_the_cursor_out() {
        let cursor = 2_147_483_630;
        assert!(below_cursor(0, cursor));
        assert!(below_cursor(25, cursor));
        assert!(below_cursor(-2_147_483_623, cursor));
        assert!(!below_cursor(cursor, cursor));
        assert!(!below_cursor(cursor + 1, cursor));
    }

    #[test]
    fn a_capture_fits_an_overlay_of_the_same_shape() {
        assert!(fits((3024, 1964), (1512., 982.)));
        assert!(fits((1920, 1080), (1920., 1080.)));
        assert!(fits((3841, 2160), (1920., 1080.)));
        assert!(!fits((1920, 1200), (1920., 1080.)));
        assert!(!fits((0, 1080), (1920., 1080.)));
        assert!(!fits((1920, 1080), (0., 1080.)));
    }

    #[test]
    fn concurrent_display_capture_overlaps_preserves_order_and_skips_none() {
        use std::sync::atomic::AtomicUsize;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let displays = vec![10u32, 20, 30, 40];
            let spawned = Arc::new(AtomicUsize::new(0));
            let active = Arc::new(AtomicUsize::new(0));
            let peak_active = Arc::new(AtomicUsize::new(0));
            let enter_barrier = Arc::new(tokio::sync::Barrier::new(displays.len()));
            let all_active_barrier = Arc::new(tokio::sync::Barrier::new(displays.len()));

            let mut release_txs = Vec::with_capacity(displays.len());
            let mut release_rxs = Vec::with_capacity(displays.len());
            for _ in &displays {
                let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
                release_txs.push(tx);
                release_rxs.push(Some(rx));
            }

            let expected_count = displays.len();
            let handle = tokio::spawn({
                let spawned = Arc::clone(&spawned);
                let active = Arc::clone(&active);
                let peak_active = Arc::clone(&peak_active);
                let enter_barrier = Arc::clone(&enter_barrier);
                let all_active_barrier = Arc::clone(&all_active_barrier);
                async move {
                    let mut idx = 0usize;
                    capture_displays_concurrently(displays, |&_display| {
                        let my_idx = idx;
                        idx += 1;
                        let rx = release_rxs[my_idx].take().unwrap();
                        spawned.fetch_add(1, Ordering::SeqCst);
                        let spawned = Arc::clone(&spawned);
                        let active = Arc::clone(&active);
                        let peak_active = Arc::clone(&peak_active);
                        let enter_barrier = Arc::clone(&enter_barrier);
                        let all_active_barrier = Arc::clone(&all_active_barrier);
                        let task = tokio::spawn(async move {
                            enter_barrier.wait().await;
                            assert_eq!(spawned.load(Ordering::SeqCst), expected_count);
                            let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                            peak_active.fetch_max(now_active, Ordering::SeqCst);
                            all_active_barrier.wait().await;
                            let result = rx.await.unwrap();
                            active.fetch_sub(1, Ordering::SeqCst);
                            result
                        });
                        async move { task.await.unwrap() }
                    })
                    .await
                }
            });

            let mut release_txs = release_txs.into_iter();
            let tx0 = release_txs.next().unwrap();
            let tx1 = release_txs.next().unwrap();
            let tx2 = release_txs.next().unwrap();
            let tx3 = release_txs.next().unwrap();

            tx3.send(Some("img-40".into())).unwrap();
            tx2.send(None).unwrap();
            tx1.send(Some("img-20".into())).unwrap();
            tx0.send(Some("img-10".into())).unwrap();

            let joined = tokio::time::timeout(Duration::from_secs(2), handle)
                .await
                .expect("concurrent capture must not deadlock")
                .unwrap();

            assert_eq!(peak_active.load(Ordering::SeqCst), 4);
            assert_eq!(
                joined,
                vec![
                    (10, "img-10".to_string()),
                    (20, "img-20".to_string()),
                    (40, "img-40".to_string()),
                ]
            );
        });
    }

    #[test]
    fn concurrent_display_capture_handles_empty_and_single_display() {
        use std::sync::atomic::AtomicUsize;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async {
            let calls = AtomicUsize::new(0);
            let empty: Vec<(u32, u32)> = capture_displays_concurrently(Vec::<u32>::new(), |&id| {
                calls.fetch_add(1, Ordering::SeqCst);
                async move { Some(id * 2) }
            })
            .await;
            assert!(empty.is_empty());
            assert_eq!(calls.load(Ordering::SeqCst), 0);

            let single_some = capture_displays_concurrently(vec![7u32], |&id| {
                calls.fetch_add(1, Ordering::SeqCst);
                async move { Some(id * 3) }
            })
            .await;
            assert_eq!(single_some, vec![(7, 21)]);
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            let single_none: Vec<(u32, u32)> = capture_displays_concurrently(vec![9u32], |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { None }
            })
            .await;
            assert!(single_none.is_empty());
            assert_eq!(calls.load(Ordering::SeqCst), 2);
        });
    }
}
