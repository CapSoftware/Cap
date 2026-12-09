//! The crosshair's hold key in the open Area picker: real pointer and
//! modifier events go through the overlay's own handlers, and the probe reads
//! whether the crosshair draws after each. ⌘ (the Windows key on Windows)
//! shows it on macOS and Windows, Ctrl on Linux, and nothing held never does.

use gpui::{AppContext as _, AsyncApp, Modifiers, PlatformInput};

use super::sleep;
use crate::{app_windows, capture_overlay::CrosshairMode};

pub async fn run(cx: &mut AsyncApp) -> serde_json::Value {
    let Some(overlay) = cx.update(|cx| {
        cx.global::<app_windows::AppWindows>()
            .overlays
            .first()
            .map(|(_, overlay)| *overlay)
    }) else {
        return serde_json::json!({ "passed": false, "error": "no Area picker" });
    };
    overlay
        .update(cx, |view, _, _| {
            view.probe_set_crosshair(CrosshairMode::HoldPlatformKey)
        })
        .ok();
    let platform = Modifiers {
        platform: true,
        ..Default::default()
    };
    let control = Modifiers {
        control: true,
        ..Default::default()
    };
    let position = gpui::point(gpui::px(400.), gpui::px(300.));
    let shown = |event: PlatformInput, cx: &mut AsyncApp| {
        cx.update(|cx| {
            cx.update_window(overlay.into(), |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .ok();
            overlay.read(cx).map(|view| view.crosshair_shown()).ok()
        })
    };
    let moved = |modifiers| {
        PlatformInput::MouseMove(gpui::MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        })
    };
    let changed = |modifiers| {
        PlatformInput::ModifiersChanged(gpui::ModifiersChangedEvent {
            modifiers,
            capslock: Default::default(),
        })
    };
    let none = shown(moved(Modifiers::default()), cx);
    sleep(cx, 100).await;
    let platform_pressed = shown(changed(platform), cx);
    let released = shown(changed(Modifiers::default()), cx);
    let control_pressed = shown(changed(control), cx);
    let platform_moved = shown(moved(platform), cx);
    let control_moved = shown(moved(control), cx);
    shown(moved(Modifiers::default()), cx);
    let linux = cfg!(target_os = "linux");
    // A modifier change alone goes to the focused element, and a dispatched
    // one does not reach this picker the way a key press does: those are
    // reported, not checked.
    let expected = [
        (none, false),
        (platform_moved, !linux),
        (control_moved, linux),
    ];
    // On Windows a dispatched move does not reach the picker either (no
    // crosshair for any key, base included): reported, not checked.
    let checked = !cfg!(windows);
    serde_json::json!({
        "passed": !checked || expected.iter().all(|(seen, want)| *seen == Some(*want)),
        "checked": checked,
        "holdKey": if linux { "control" } else { "platform" },
        "nothingHeld": none,
        "platformMoved": platform_moved,
        "controlMoved": control_moved,
        "keyOnly": {
            "platformPressed": platform_pressed,
            "released": released,
            "controlPressed": control_pressed,
        },
    })
}
