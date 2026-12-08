//! Ctrl+W on Linux closes the focused window, as Cmd+W does on macOS, only
//! for windows that can close without ending or losing anything, and the same
//! way on X11 and Wayland.
//!
//! The global close binding (`cmd-w` in `crate::menus`) is Super+W on Linux,
//! so Ctrl+W only did something where a window handled it itself. This
//! watches the keystrokes no window used: a window, a text field or a binding
//! that takes Ctrl+W keeps it. Anything not named in [`rule`] is left alone
//! here, so the recording controls, the camera and the capture overlays never
//! close on it.

use gpui::{AnyWindowHandle, App, KeystrokeEvent, Window};

use crate::{
    editor_window::EditorWindow, library_window::LibraryWindow, main_window::MainWindow,
    screenshot_editor::ScreenshotEditorWindow, settings_window::SettingsWindow,
};

/// Every kind of window Cap opens on Linux, as Ctrl+W sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Main,
    Settings,
    Editor,
    ScreenshotEditor,
    Library,
    /// Cap Notes and the meeting setup, which close on Ctrl+W themselves.
    Notes,
    Onboarding,
    ModeSelect,
    Teleprompter,
    RecordingControls,
    Camera,
    /// Target picker, area selection, countdown and the screenshot picker.
    CaptureOverlay,
    Pin,
    ScreenshotCard,
    /// Recent captures, menus, tooltips, toasts, prompts and the rest.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    /// Ctrl+W closes it here, as its own close does.
    Close,
    /// It handles Ctrl+W itself.
    OwnHandler,
    /// Ctrl+W leaves it open.
    Never,
}

pub(crate) fn rule(kind: Kind) -> Rule {
    match kind {
        Kind::Main | Kind::Editor | Kind::ScreenshotEditor | Kind::Library => Rule::Close,
        Kind::Settings | Kind::Notes => Rule::OwnHandler,
        Kind::Onboarding
        | Kind::ModeSelect
        | Kind::Teleprompter
        | Kind::RecordingControls
        | Kind::Camera
        | Kind::CaptureOverlay
        | Kind::Pin
        | Kind::ScreenshotCard
        | Kind::Other => Rule::Never,
    }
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

/// Only the kinds [`rule`] closes or must tell apart; the rest are
/// [`Kind::Other`] and stay open.
fn kind_of(window: &Window) -> Kind {
    if window.root::<MainWindow>().flatten().is_some() {
        Kind::Main
    } else if window.root::<SettingsWindow>().flatten().is_some() {
        Kind::Settings
    } else if window.root::<EditorWindow>().flatten().is_some() {
        Kind::Editor
    } else if window.root::<ScreenshotEditorWindow>().flatten().is_some() {
        Kind::ScreenshotEditor
    } else if window.root::<LibraryWindow>().flatten().is_some() {
        Kind::Library
    } else {
        Kind::Other
    }
}

pub(crate) fn init(cx: &mut App) {
    cx.observe_keystrokes(|event, window, cx| {
        // A binding that used it (Cap Notes' close) already acted.
        if event.action.is_some() || !is_close_chord(event) {
            return;
        }
        let kind = kind_of(window);
        if rule(kind) != Rule::Close {
            return;
        }
        tracing::info!(?kind, "ctrl+w: closing the focused window");
        let handle = window.window_handle();
        // Deferred: the keystroke's dispatch still holds this window.
        cx.defer(move |cx| close(kind, handle, cx));
    })
    .detach();
}

fn close(kind: Kind, handle: AnyWindowHandle, cx: &mut App) {
    match kind {
        // The main window hides, as its close button and Super+W hide it.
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
        // Saves the edits and closes, as Esc does.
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
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Kind; 15] = [
        Kind::Main,
        Kind::Settings,
        Kind::Editor,
        Kind::ScreenshotEditor,
        Kind::Library,
        Kind::Notes,
        Kind::Onboarding,
        Kind::ModeSelect,
        Kind::Teleprompter,
        Kind::RecordingControls,
        Kind::Camera,
        Kind::CaptureOverlay,
        Kind::Pin,
        Kind::ScreenshotCard,
        Kind::Other,
    ];

    #[test]
    fn ctrl_w_closes_only_windows_that_are_safe_to_close() {
        for kind in ALL {
            let expected = match kind {
                Kind::Main | Kind::Editor | Kind::ScreenshotEditor | Kind::Library => Rule::Close,
                Kind::Settings | Kind::Notes => Rule::OwnHandler,
                _ => Rule::Never,
            };
            assert_eq!(rule(kind), expected, "{kind:?}");
        }
        for kind in [
            Kind::RecordingControls,
            Kind::Camera,
            Kind::CaptureOverlay,
            Kind::Pin,
            Kind::ScreenshotCard,
        ] {
            assert_eq!(rule(kind), Rule::Never, "{kind:?}");
        }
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
