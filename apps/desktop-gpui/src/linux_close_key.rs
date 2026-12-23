//! Ctrl+W on Linux closes the focused window, as Cmd+W does on macOS, only
//! for windows that can close without ending or losing anything, and the same
//! way on X11 and Wayland.
//!
//! The global close binding (`cmd-w` in `crate::menus`) is Super+W on Linux,
//! so Ctrl+W only did something where a window handled it itself. This
//! watches the keystrokes no window used: a window, a text field or a binding
//! that takes Ctrl+W keeps it. Any window not named in [`Kind`] is left alone,
//! so the recording controls, the camera and the capture overlays never close
//! on it.

use gpui::{AnyWindowHandle, App, KeystrokeEvent, Window};

use crate::{
    editor_window::EditorWindow, library_window::LibraryWindow, main_window::MainWindow,
    mode_select_window::ModeSelectWindow, screenshot_editor::ScreenshotEditorWindow,
    settings_window::SettingsWindow, teleprompter_window::TeleprompterWindow,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Main,
    Editor,
    ScreenshotEditor,
    Library,
    Settings,
    ModeSelect,
    Teleprompter,
}

fn is_close_chord(event: &KeystrokeEvent) -> bool {
    let keystroke = &event.keystroke;
    let modifiers = keystroke.modifiers;
    keystroke.key == "w"
        && modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.platform
        && !modifiers.function
}

fn kind_of(window: &Window) -> Option<Kind> {
    if window.root::<MainWindow>().flatten().is_some() {
        Some(Kind::Main)
    } else if window.root::<EditorWindow>().flatten().is_some() {
        Some(Kind::Editor)
    } else if window.root::<ScreenshotEditorWindow>().flatten().is_some() {
        Some(Kind::ScreenshotEditor)
    } else if window.root::<LibraryWindow>().flatten().is_some() {
        Some(Kind::Library)
    } else if window.root::<SettingsWindow>().flatten().is_some() {
        Some(Kind::Settings)
    } else if window.root::<ModeSelectWindow>().flatten().is_some() {
        Some(Kind::ModeSelect)
    } else if window.root::<TeleprompterWindow>().flatten().is_some() {
        Some(Kind::Teleprompter)
    } else {
        None
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.observe_keystrokes(|event, window, cx| {
        // A binding that used it (Cap Notes' close) already acted.
        if event.action.is_some() || !is_close_chord(event) {
            return;
        }
        let Some(kind) = kind_of(window) else {
            return;
        };
        tracing::info!(?kind, "ctrl+w: closing the focused window");
        let handle = window.window_handle();
        // Deferred: the keystroke's dispatch still holds this window.
        cx.defer(move |cx| close(kind, handle, cx));
    })
    .detach();
}

fn close(kind: Kind, handle: AnyWindowHandle, cx: &mut App) {
    match kind {
        Kind::Main => crate::app_windows::request_close_main(cx),
        Kind::Editor => {
            if let Some(handle) = handle.downcast::<EditorWindow>() {
                handle
                    .update(cx, |editor, window, cx| {
                        editor.close_from_keyboard(window, cx)
                    })
                    .ok();
            }
        }
        Kind::ScreenshotEditor => {
            if let Some(handle) = handle.downcast::<ScreenshotEditorWindow>() {
                handle
                    .update(cx, |editor, window, cx| {
                        editor.close_saving_edits(window, cx)
                    })
                    .ok();
            }
        }
        Kind::Library => {
            handle
                .update(cx, |_, window, _| window.remove_window())
                .ok();
        }
        Kind::Settings => crate::app_windows::close_settings(cx),
        Kind::ModeSelect => {
            if let Some(handle) = handle.downcast::<ModeSelectWindow>() {
                handle
                    .update(cx, |_, window, cx| {
                        cx.defer(crate::app_windows::mode_select_closed);
                        window.remove_window();
                    })
                    .ok();
            }
        }
        Kind::Teleprompter => {
            if let Some(handle) = handle.downcast::<TeleprompterWindow>() {
                handle
                    .update(cx, |view, window, cx| view.close_window(window, cx))
                    .ok();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OtherWindow;

    impl gpui::Render for OtherWindow {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::Empty
        }
    }

    #[gpui::test]
    fn ctrl_w_leaves_every_other_window_alone(cx: &mut gpui::TestAppContext) {
        let handle = cx.add_window(|_, _| OtherWindow);
        let kind = handle.update(cx, |_, window, _| kind_of(window)).unwrap();
        assert_eq!(kind, None);
    }

    #[test]
    fn only_plain_ctrl_w_is_the_close_chord() {
        let event = |source: &str| KeystrokeEvent {
            keystroke: gpui::Keystroke::parse(source).unwrap(),
            action: None,
            context_stack: Vec::new(),
        };
        assert!(is_close_chord(&event("ctrl-w")));
        for other in [
            "w",
            "ctrl-shift-w",
            "ctrl-alt-w",
            "cmd-w",
            "ctrl-q",
            "alt-w",
        ] {
            assert!(!is_close_chord(&event(other)), "{other}");
        }
    }
}
