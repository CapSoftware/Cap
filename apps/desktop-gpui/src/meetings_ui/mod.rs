pub mod cap_ai;
pub mod documents;
pub mod doodles;
pub mod live;
pub mod main_row;
pub mod settings;
pub mod setup;

use gpui::{AnyWindowHandle, App, Global};

#[derive(Default)]
pub struct MeetingWindows {
    pub documents: Option<AnyWindowHandle>,
    pub setup: Option<AnyWindowHandle>,
    pub indicator: Option<AnyWindowHandle>,
    pub prompts: Vec<AnyWindowHandle>,
}

impl Global for MeetingWindows {}

impl MeetingWindows {
    pub fn get(cx: &mut App) -> &mut Self {
        cx.default_global::<Self>()
    }

    pub fn dock_windows(cx: &App) -> Vec<AnyWindowHandle> {
        cx.try_global::<Self>()
            .map(|windows| {
                windows
                    .documents
                    .iter()
                    .chain(&windows.setup)
                    .copied()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn panel_windows(cx: &App) -> Vec<AnyWindowHandle> {
        cx.try_global::<Self>()
            .map(|windows| {
                windows
                    .indicator
                    .iter()
                    .chain(&windows.prompts)
                    .copied()
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub fn init(cx: &mut App) {
    live::init(cx);
    cap_ai::init(cx);
}

/// Brings a notes or setup window to the front with the keyboard, after
/// [`crate::app_windows::hide_main_for_meeting_window`].
///
/// Cap's main window is a non-activating panel on macOS: a click in it
/// leaves another app active, so the window only comes in front once Cap is
/// activated. There the main window goes away first, the way it does for an
/// editor. Windows and Linux activate before the deferred hide instead:
/// Windows hands the foreground on only from the foreground window, and the
/// X11 and Wayland focus stealing checks trust a request made while Cap's
/// main window still has focus.
pub(crate) fn bring_to_front(handle: AnyWindowHandle, cx: &mut App) {
    let native = handle
        .update(cx, |_, window, _| {
            #[cfg(not(target_os = "macos"))]
            window.activate_window();
            crate::platform::native_window(window)
        })
        .ok()
        .flatten();
    #[cfg(target_os = "macos")]
    cx.defer(move |cx| finish_bring_to_front(handle, native, cx));
    #[cfg(not(target_os = "macos"))]
    finish_bring_to_front(handle, native, cx);
}

fn finish_bring_to_front(
    handle: AnyWindowHandle,
    native: Option<crate::platform::NativeWindow>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        if let Some(native) = &native {
            crate::platform::show_native_on_active_space(native);
        }
        cx.update(|cx| {
            cx.activate(true);
            let shown = handle.update(cx, |root, window, cx| {
                #[cfg(target_os = "macos")]
                window.activate_window();
                crate::platform::kick_display_link(window);
                cx.notify(root.entity_id());
                window.refresh();
            });
            tracing::info!(shown = shown.is_ok(), "meeting window brought to front");
            if cx.has_global::<crate::app_windows::AppWindows>() {
                crate::menus::schedule_dock_sync(cx);
            }
        });
    })
    .detach();
}
