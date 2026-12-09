//! GNOME asks before every screen share, so Cap asks once, when Show cursor is
//! turned on, and keeps that approval; a screenshot never asks. When the
//! desktop stops honouring it, the setting turns off so it does not claim a
//! pointer the screenshots no longer get.

use cap_recording::screenshot::WaylandCursor;
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;

pub fn ask(cx: &mut App) {
    if !cap_recording::screenshot::wayland_cursor_needs_grant() {
        return;
    }
    let task = gpui_tokio::Tokio::spawn_result(cx, async {
        cap_recording::sources::screen_capture::ask_wayland_cursor_grant().await
    });
    cx.spawn(async move |cx| {
        let granted = match task.await {
            Ok(granted) => granted,
            Err(error) => {
                tracing::warn!("Show cursor approval failed: {error:#}");
                false
            }
        };
        tracing::info!(granted, "Show cursor screen share approval");
        if !granted {
            turn_off(cx);
        }
    })
    .detach();
}

pub async fn capture(target: ScreenCaptureTarget) -> anyhow::Result<image::DynamicImage> {
    let (image, cursor) = cap_recording::screenshot::capture_screenshot_with_cursor(target).await?;
    tracing::info!(?cursor, "Wayland screenshot pointer");
    if cursor == WaylandCursor::GrantDropped {
        crate::capture_overlay::set_show_cursor(false);
    }
    Ok(image)
}

fn turn_off(cx: &mut gpui::AsyncApp) {
    crate::capture_overlay::set_show_cursor(false);
    let _ = cx.update(|cx| cx.refresh_windows());
}
