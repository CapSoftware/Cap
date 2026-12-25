
use gpui::{App, Context, Window};

use super::settings::EditorSettings;
use crate::app_windows::AppWindows;
use crate::screenshot_editor::ScreenshotEditorWindow;

#[cfg(target_os = "macos")]
const NORMAL_LEVEL: isize = 0;
#[cfg(target_os = "macos")]
const FLOATING_LEVEL: isize = 3;

pub(crate) fn apply_to_window(
    view: &mut ScreenshotEditorWindow,
    window: &mut Window,
    _cx: &mut Context<ScreenshotEditorWindow>,
) {
    let on_top = view.canvas.settings.always_on_top;
    if view.canvas.applied_on_top == Some(on_top) {
        return;
    }
    if view.canvas.applied_on_top.is_none() && !on_top {
        view.canvas.applied_on_top = Some(false);
        return;
    }
    set_always_on_top(window, on_top);
    view.canvas.applied_on_top = Some(on_top);
}

#[cfg(target_os = "macos")]
fn set_always_on_top(window: &Window, on_top: bool) {
    if let Some(ns) = crate::platform::ns_window(window) {
        ns.setLevel(if on_top { FLOATING_LEVEL } else { NORMAL_LEVEL });
    }
}

/// X11 asks the window manager; Wayland has no such request, so the setting
/// is not offered there and this does nothing.
#[cfg(target_os = "linux")]
fn set_always_on_top(window: &Window, on_top: bool) {
    crate::platform::set_x11_always_on_top(window, on_top);
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn set_always_on_top(_window: &Window, on_top: bool) {
    tracing::debug!(on_top, "always-on-top for screenshot editors is macOS only");
}

pub fn apply_window_settings(settings: EditorSettings, cx: &mut App) {
    let handles: Vec<_> = cx
        .global::<AppWindows>()
        .screenshot_editors
        .iter()
        .map(|(_, handle)| *handle)
        .collect();
    for handle in handles {
        handle
            .update(cx, |view, window, cx| {
                view.canvas.settings = settings;
                apply_to_window(view, window, cx);
                cx.notify();
            })
            .ok();
    }
    crate::menus::schedule_dock_sync(cx);
}

pub fn editors_want_dock(cx: &App) -> bool {
    !cx.global::<AppWindows>().screenshot_editors.is_empty()
        && EditorSettings::load().show_dock_icon
}

#[cfg(target_os = "linux")]
thread_local! {
    /// A press on an empty top bar that waits for the pointer to move before
    /// the desktop takes the window: a move started on the press itself
    /// would swallow the second click of a double-click.
    static MOVE_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The empty part of a top bar: drags the window, and a double-click does
/// the system title-bar action (on Linux, maximize and restore). Controls
/// above it occlude it.
pub(crate) fn title_drag_layer() -> gpui::Div {
    use gpui::{InteractiveElement as _, Styled as _};
    let layer = gpui::div().absolute().inset_0().on_mouse_down(
        gpui::MouseButton::Left,
        |event: &gpui::MouseDownEvent, window, _| {
            if !cfg!(any(target_os = "macos", target_os = "linux")) {
                return;
            }
            #[cfg(target_os = "linux")]
            {
                MOVE_ARMED.set(event.click_count == 1);
                if event.click_count == 2 {
                    window.zoom_window();
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                if event.click_count == 2 {
                    window.titlebar_double_click();
                } else {
                    window.start_window_move();
                }
            }
        },
    );
    #[cfg(target_os = "linux")]
    let layer = layer
        .on_mouse_move(|event: &gpui::MouseMoveEvent, window, _| {
            if event.pressed_button == Some(gpui::MouseButton::Left) && MOVE_ARMED.replace(false) {
                window.start_window_move();
            }
        })
        .on_mouse_up(gpui::MouseButton::Left, |_, _, _| MOVE_ARMED.set(false))
        .on_mouse_up_out(gpui::MouseButton::Left, |_, _, _| MOVE_ARMED.set(false));
    layer
}

/// How long a new editor stays hidden waiting for its first image.
const REVEAL_FALLBACK: std::time::Duration = std::time::Duration::from_millis(1000);

/// A new editor window stays transparent until its image has been drawn, so
/// chrome and image appear in the same frame; the main window goes away in
/// that frame too. Returns false where the window cannot be hidden, and the
/// caller puts the main window away itself.
pub(crate) fn hide_until_first_frame(
    view: &mut ScreenshotEditorWindow,
    window: &mut Window,
    cx: &mut Context<ScreenshotEditorWindow>,
) -> bool {
    let Some(native) = fade_handle(window) else {
        return false;
    };
    native.set(0.);
    view.canvas.revealed = false;
    cx.spawn_in(window, async move |this, cx| {
        cx.background_executor().timer(REVEAL_FALLBACK).await;
        this.update_in(cx, |this, window, cx| this.reveal_window(window, cx)).ok();
    })
    .detach();
    true
}

impl ScreenshotEditorWindow {
    pub(crate) fn reveal_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.revealed {
            return;
        }
        self.canvas.revealed = true;
        let Some(native) = fade_handle(window) else {
            return;
        };
        tracing::info!("screenshot editor revealed");
        // The main window hides and the editor shows in one run-loop turn, so
        // they change on screen together.
        crate::app_windows::hide_main_window_then(cx, move || native.set(1.));
    }

    /// Reveal on the frame after the first image (or an error) was painted.
    pub(crate) fn reveal_after_first_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.revealed || self.canvas.reveal_scheduled {
            return;
        }
        if self.frame.is_none() && self.error.is_none() {
            return;
        }
        self.canvas.reveal_scheduled = true;
        let entity = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |this, cx| this.reveal_window(window, cx)).ok();
        });
    }

    pub(crate) fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bundle = self.bundle.clone();
        let handle = window.window_handle();
        cx.defer(move |cx| {
            super::combine::cancel_pending_capture(cx);
            handle.update(cx, |_, window, _| window.remove_window()).ok();
            crate::app_windows::screenshot_editor_closed(&bundle, cx);
        });
    }
}

/// The window height the background panel needs. The reference grows a 503 pt
/// window to 875 and keeps it there after the panel closes.
const PANEL_WINDOW_HEIGHT: f32 = 875.;
const MIN_WINDOW_WIDTH: f32 = crate::screenshot_editor::SCREENSHOT_EDITOR_MIN_WIDTH;
const CANVAS_MARGIN: f32 = 50.;
/// Above and below the image together: the reference shows a 300 pt image in
/// a 399 pt canvas between its 52 pt header and 52 pt bottom bar (503 pt).
const CANVAS_MARGIN_HEIGHT: f32 = 99.;
const CHROME_HEIGHT: f32 = 104.;
/// The largest window a capture opens in: what a full-screen shot gets on a
/// 1920 x 1080 display, so very wide or tall displays do not spread the
/// toolbar across the screen. A bigger image opens fitted inside it.
const MAX_OPENING_WIDTH: f32 = 1920.;
const MAX_OPENING_HEIGHT: f32 = 1200.;

/// The AppKit frame the window grows to for the panel, when it is shorter:
/// downward, keeping the title bar where it is (AppKit's own resize keeps the
/// bottom edge instead).
#[cfg(target_os = "macos")]
pub(crate) fn panel_growth(window: &Window) -> Option<(crate::platform::NativeWindow, (f64, f64, f64, f64))> {
    if f32::from(window.bounds().size.height) >= PANEL_WINDOW_HEIGHT {
        return None;
    }
    let native = crate::platform::native_window(window)?;
    let (x, y, width, height) = crate::platform::window_frame(&native);
    let visible = crate::platform::window_visible_frame(&native);
    let (new_y, new_height) = panel_frame(y, height, f64::from(PANEL_WINDOW_HEIGHT), visible);
    Some((native, (x, new_y, width, new_height)))
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn grow_for_panel(window: &mut Window) {
    let size = window.bounds().size;
    #[cfg(target_os = "linux")]
    let wayland = window.wayland_surface().is_some();
    #[cfg(not(target_os = "linux"))]
    let wayland = false;
    if let Some(height) = panel_resize_height(f32::from(size.height), wayland) {
        window.resize(gpui::size(size.width, gpui::px(height)));
    }
}

// Wayland cannot tell us how much room is below the editor or move it up.
// Keep the fitted size and let the background panel scroll.
#[cfg(not(target_os = "macos"))]
fn panel_resize_height(height: f32, wayland: bool) -> Option<f32> {
    (!wayland && height < PANEL_WINDOW_HEIGHT).then_some(PANEL_WINDOW_HEIGHT)
}

/// The grown window in AppKit coordinates (origin at the bottom): the top
/// stays put, and the window stays inside the screen's visible frame, moving
/// up or stopping short when the Dock or the screen edge is in the way.
pub fn panel_frame(y: f64, height: f64, target: f64, visible: Option<(f64, f64, f64, f64)>) -> (f64, f64) {
    let top = y + height;
    let Some((_, visible_y, _, visible_height)) = visible else {
        return (top - target, target);
    };
    let height = target.min(visible_height);
    let mut bottom = top - height;
    if bottom < visible_y {
        bottom = visible_y;
    }
    if bottom + height > visible_y + visible_height {
        bottom = visible_y + visible_height - height;
    }
    (bottom, height)
}

pub fn opening_size(image_points: (f32, f32)) -> (f32, f32) {
    (
        (image_points.0 + CANVAS_MARGIN * 2.).clamp(MIN_WINDOW_WIDTH, MAX_OPENING_WIDTH),
        (image_points.1 + CANVAS_MARGIN_HEIGHT + CHROME_HEIGHT).clamp(
            crate::screenshot_editor::SCREENSHOT_EDITOR_MIN_HEIGHT,
            MAX_OPENING_HEIGHT,
        ),
    )
}

/// [`opening_size`] for a bundle, in points: at the scale the capture was
/// taken at, else the scale of the display under the pointer.
pub fn opening_size_for(bundle: &std::path::Path) -> Option<gpui::Size<gpui::Pixels>> {
    let image = crate::screenshot_editor::bundle_image_path(bundle)?;
    let (width, height) = image::image_dimensions(image).ok()?;
    let scale = bundle_scale(bundle)
        .or_else(|| {
            scap_targets::Display::get_containing_cursor().and_then(|display| {
                let physical = display.physical_size()?;
                let logical = display.logical_size()?;
                (logical.width() > 0.).then(|| physical.width() / logical.width())
            })
        })
        .unwrap_or(1.)
        .max(1.);
    let (w, h) = opening_size((
        (f64::from(width) / scale) as f32,
        (f64::from(height) / scale) as f32,
    ));
    Some(gpui::size(gpui::px(w), gpui::px(h)))
}

/// The pixels-per-point a bundle's image was made at, from its capture
/// details: a capture records its display's scale, a video frame 1, so a
/// 1920 x 1080 frame opens at its full size on a 2x display.
fn bundle_scale(bundle: &std::path::Path) -> Option<f64> {
    let bytes = std::fs::read(bundle.join(crate::screenshot_output::CAPTURE_INFO_FILE)).ok()?;
    serde_json::from_slice::<crate::screenshot_output::CaptureInfo>(&bytes)
        .ok()?
        .scale
        .filter(|scale| scale.is_finite() && *scale >= 1.)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bundle_opens_at_the_scale_it_was_made_at() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        image::RgbaImage::new(1920, 1080).save(bundle.join("original.png")).unwrap();
        let info = |scale: f64| {
            std::fs::write(
                bundle.join(crate::screenshot_output::CAPTURE_INFO_FILE),
                format!(r#"{{"scale":{scale}}}"#),
            )
            .unwrap();
        };
        let size = || {
            let size = super::opening_size_for(bundle).unwrap();
            (f32::from(size.width), f32::from(size.height))
        };
        // A video frame: 1 px is 1 pt, whatever display it opens on.
        info(1.);
        assert_eq!(super::bundle_scale(bundle), Some(1.));
        assert_eq!(size(), (1920., 1200.));
        // A capture from a 2x display keeps its points.
        info(2.);
        assert_eq!(size(), (1060., 743.));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn opening_background_preserves_the_fitted_wayland_height() {
        for height in [503., 788., 875., 1080.] {
            assert_eq!(super::panel_resize_height(height, true), None);
        }
        assert_eq!(super::panel_resize_height(788., false), Some(875.));
        assert_eq!(super::panel_resize_height(875., false), None);
        assert_eq!(super::panel_resize_height(1080., false), None);
    }

    #[test]
    fn the_panel_grows_down_but_stays_above_the_dock() {
        // Room below: the top stays and the window grows down to 875.
        assert_eq!(super::panel_frame(500., 504., 875., Some((0., 78., 1920., 972.))), (129., 875.));
        // A 1080 pt display with a Dock: the bottom stops at the Dock and the
        // window moves up instead.
        assert_eq!(super::panel_frame(312., 504., 875., Some((0., 78., 1920., 972.))), (78., 875.));
        // Shorter than 875 to begin with: the window fills the visible height.
        assert_eq!(super::panel_frame(200., 504., 875., Some((0., 50., 1280., 700.))), (50., 700.));
    }

    #[test]
    fn a_600_by_300_shot_opens_at_the_reference_size() {
        assert_eq!(super::opening_size((600., 300.)), (990., 503.));
        assert_eq!(super::opening_size((1400., 700.)), (1500., 903.));
        assert_eq!(super::opening_size((200., 40.)), (990., 420.));
    }

    #[test]
    fn very_wide_or_tall_shots_open_no_bigger_than_a_1080p_full_screen() {
        // A 5120 x 1440 ultrawide full-screen shot.
        assert_eq!(super::opening_size((5120., 1440.)), (1920., 1200.));
        // A portrait display, and a long scrolling capture.
        assert_eq!(super::opening_size((1440., 2560.)), (1540., 1200.));
        assert_eq!(super::opening_size((800., 6000.)), (990., 1200.));
        // A 1080p full-screen shot is capped to the same size the 1080p
        // work area already limits it to, so that layout is unchanged.
        assert_eq!(super::opening_size((1920., 1080.)), (1920., 1200.));
        // Small and medium shots keep their size.
        assert_eq!(super::opening_size((1400., 700.)), (1500., 903.));
        assert_eq!(super::opening_size((1800., 990.)), (1900., 1193.));
    }
}

/// Window opacity for the close fade. The platform helper keeps a 45% floor
/// for the teleprompter; this one reaches zero.
#[cfg(target_os = "macos")]
pub(crate) struct FadeHandle(objc2::rc::Retained<objc2_app_kit::NSWindow>);

#[cfg(target_os = "macos")]
impl FadeHandle {
    pub(crate) fn set(&self, alpha: f64) {
        let alpha = alpha.clamp(0., 1.);
        unsafe {
            let _: () = objc2::msg_send![&*self.0, setAlphaValue: alpha];
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn fade_handle(window: &Window) -> Option<FadeHandle> {
    crate::platform::ns_window(window).map(FadeHandle)
}

#[cfg(not(target_os = "macos"))]
pub(crate) struct FadeHandle;

#[cfg(not(target_os = "macos"))]
impl FadeHandle {
    pub(crate) fn set(&self, _alpha: f64) {}
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn fade_handle(_window: &Window) -> Option<FadeHandle> {
    None
}
