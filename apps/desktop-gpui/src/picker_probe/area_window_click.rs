//! `CAP_PICKER_PROBE_AREA_WINDOW_CLICK=1`: a click inside the Screenshot
//! Area picker takes the window under it. The workflow opens a test window
//! (TextEdit, Notepad or xterm); the probe puts the pointer on it, presses
//! and releases there without moving, and checks that a Window capture was
//! written.

use std::path::Path;

use gpui::AsyncApp;

use super::sleep;
use crate::{
    app_windows,
    main_window::TargetType,
    target_overlay::{HoveredWindow, ProbeDrag},
};

pub async fn run(cx: &mut AsyncApp) -> serde_json::Value {
    let test_window = scap_targets::Window::list().into_iter().find(|window| {
        window.owner_name().is_some_and(|owner| {
            let owner = owner.to_lowercase();
            ["textedit", "notepad", "xterm"]
                .iter()
                .any(|name| owner.contains(name))
        })
    });
    let Some(window) = test_window.as_ref().and_then(HoveredWindow::from_window) else {
        return serde_json::json!({ "passed": false, "error": "no test window" });
    };
    let Some(origin) = scap_targets::Display::from_id(&window.display_id)
        .and_then(|display| display.raw_handle().logical_bounds())
        .map(|bounds| (bounds.position().x(), bounds.position().y()))
    else {
        return serde_json::json!({ "passed": false, "error": "no display for the test window" });
    };
    // The middle of the window, on its display and on the whole desktop.
    let local = (
        window.bounds.x + window.bounds.width / 2.,
        window.bounds.y + window.bounds.height / 2.,
    );
    let global = (origin.0 + local.0 as f64, origin.1 + local.1 as f64);
    if !warp_pointer(global) {
        return serde_json::json!({ "passed": false, "error": "could not move the pointer" });
    }
    let directory = crate::library::screenshots_dir();
    let before = window_captures(&directory);

    cx.update(|cx| app_windows::arm_screenshot_picker(TargetType::Area, cx));
    sleep(cx, 1500).await;
    let overlay = cx.update(|cx| {
        cx.global::<app_windows::AppWindows>()
            .overlays
            .iter()
            .find(|(display, _)| *display == window.display_id)
            .map(|(_, overlay)| *overlay)
    });
    let Some(overlay) = overlay else {
        return serde_json::json!({ "passed": false, "error": "no overlay on the window's display" });
    };
    // A click: press and release on the same point.
    overlay
        .update(cx, |view, _, cx| {
            view.probe_drag(ProbeDrag::Press, local, cx);
            view.probe_drag(ProbeDrag::Release, local, cx);
        })
        .ok();

    let mut taken = Vec::new();
    for _ in 0..40 {
        sleep(cx, 250).await;
        taken = window_captures(&directory)
            .into_iter()
            .filter(|name| !before.contains(name))
            .collect();
        if !taken.is_empty() {
            break;
        }
    }
    serde_json::json!({
        "passed": taken.len() == 1,
        "window": window.app_name,
        "click": [local.0, local.1],
        "windowCaptures": taken,
    })
}

/// The Window captures in the screenshots folder, by bundle name.
fn window_captures(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.contains("(Window)"))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn warp_pointer(point: (f64, f64)) -> bool {
    crate::capture_overlay::warp_pointer_to(point);
    true
}

#[cfg(windows)]
fn warp_pointer(point: (f64, f64)) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::SetCursorPos;
    unsafe { SetCursorPos(point.0.round() as i32, point.1.round() as i32) != 0 }
}

#[cfg(target_os = "linux")]
fn warp_pointer(point: (f64, f64)) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    let Ok((connection, screen)) = x11rb::connect(None) else {
        return false;
    };
    let root = connection.setup().roots[screen].root;
    connection
        .warp_pointer(
            x11rb::NONE,
            root,
            0,
            0,
            0,
            0,
            point.0.round() as i16,
            point.1.round() as i16,
        )
        .is_ok()
        && connection.flush().is_ok()
}
