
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

#[cfg(not(target_os = "macos"))]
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

impl ScreenshotEditorWindow {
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
const CHROME_HEIGHT: f32 = 104.;

/// Grow downward, keeping the title bar where it is (AppKit's own resize
/// keeps the bottom edge instead).
pub(crate) fn grow_for_panel(window: &mut Window, cx: &mut gpui::App) {
    let size = window.bounds().size;
    if f32::from(size.height) >= PANEL_WINDOW_HEIGHT {
        return;
    }
    #[cfg(target_os = "macos")]
    if let Some(native) = crate::platform::native_window(window) {
        let (x, y, width, height) = crate::platform::window_frame(&native);
        let grow = f64::from(PANEL_WINDOW_HEIGHT) - height;
        // `setFrame:` re-enters gpui's window callbacks, so it runs from a
        // fresh run-loop turn with no app borrow held.
        cx.spawn(async move |_| {
            crate::platform::set_window_frame(&native, x, y - grow, width, height + grow);
        })
        .detach();
        return;
    }
    let _ = cx;
    window.resize(gpui::size(size.width, gpui::px(PANEL_WINDOW_HEIGHT)));
}

pub fn opening_size(image_points: (f32, f32)) -> (f32, f32) {
    (
        (image_points.0 + CANVAS_MARGIN * 2.).max(MIN_WINDOW_WIDTH),
        (image_points.1 + CANVAS_MARGIN * 2. + CHROME_HEIGHT)
            .max(crate::screenshot_editor::SCREENSHOT_EDITOR_MIN_HEIGHT),
    )
}

/// [`opening_size`] for a bundle, in points on the display under the pointer.
pub fn opening_size_for(bundle: &std::path::Path) -> Option<gpui::Size<gpui::Pixels>> {
    let image = crate::screenshot_editor::bundle_image_path(bundle)?;
    let (width, height) = image::image_dimensions(image).ok()?;
    let scale = scap_targets::Display::get_containing_cursor()
        .and_then(|display| {
            let physical = display.physical_size()?;
            let logical = display.logical_size()?;
            (logical.width() > 0.).then(|| physical.width() / logical.width())
        })
        .unwrap_or(1.)
        .max(1.);
    let (w, h) = opening_size((
        (f64::from(width) / scale) as f32,
        (f64::from(height) / scale) as f32,
    ));
    Some(gpui::size(gpui::px(w), gpui::px(h)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_600_by_300_shot_opens_at_the_reference_size() {
        assert_eq!(super::opening_size((600., 300.)), (990., 504.));
        assert_eq!(super::opening_size((1400., 700.)), (1500., 904.));
        assert_eq!(super::opening_size((200., 40.)), (990., 420.));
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
