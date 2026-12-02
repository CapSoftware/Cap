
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
