//! `CAP_GPUI_CAPTURE_DEMO=1` (debug builds): walks the screenshot picker
//! through the crosshair and magnifier, a frozen screen, the self-timer and
//! Capture Previous Area on the primary display, through the overlay's own
//! handlers, moving the real pointer along. Synthetic clicks from another
//! process are dropped, which is why this lives in the app.

use std::time::Duration;

use gpui::{App, AsyncApp, Modifiers};

use crate::main_window::TargetType;
use crate::target_overlay::ProbeDrag;

pub fn run(cx: &mut App) {
    if std::env::var("CAP_GPUI_CAPTURE_DEMO").ok().as_deref() != Some("1") {
        return;
    }
    cx.spawn(async move |cx| {
        pause(cx, 4000).await;

        step("crosshair, magnifier and the size pill");
        cx.update(|_| {
            super::set_crosshair(super::CrosshairMode::Always);
            super::set_magnifier(true);
            super::set_show_coordinates(true);
            super::set_freeze(false);
        });
        arm_area(cx).await;
        glide(cx, (260., 240.), (620., 380.), 60, Modifiers::default()).await;
        drag(cx, (620., 380.), (1040., 660.), Modifiers::default(), true).await;
        pause(cx, 2500).await;

        step("option grows the selection from its centre");
        arm_area(cx).await;
        glide(cx, (900., 300.), (700., 300.), 20, Modifiers::default()).await;
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        drag(cx, (700., 300.), (980., 470.), option, true).await;
        pause(cx, 2500).await;

        step("frozen screen");
        cx.update(|_| super::set_freeze(true));
        arm_area(cx).await;
        glide(cx, (300., 600.), (520., 520.), 40, Modifiers::default()).await;
        drag(cx, (520., 520.), (980., 820.), Modifiers::default(), true).await;
        pause(cx, 2500).await;
        cx.update(|_| super::set_freeze(false));

        step("self-timer");
        cx.update(super::start_self_timer);
        pause(cx, 1500).await;
        glide(cx, (400., 300.), (560., 320.), 30, Modifiers::default()).await;
        drag(cx, (560., 320.), (1200., 700.), Modifiers::default(), true).await;
        // The countdown runs, then the capture.
        pause(cx, 7000).await;

        step("capture previous area");
        cx.update(super::capture_previous_area);
        pause(cx, 2500).await;

        step("done");
        cx.update(|_| {
            super::set_crosshair(super::CrosshairMode::Disabled);
            super::set_magnifier(false);
            super::set_show_coordinates(false);
        });
    })
    .detach();
}

fn step(name: &str) {
    tracing::info!(step = name, "capture demo");
}

async fn pause(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

async fn arm_area(cx: &mut AsyncApp) {
    cx.update(|cx| crate::app_windows::arm_screenshot_picker(TargetType::Area, cx));
    pause(cx, 1500).await;
}

/// The primary display's overlay, and where its top-left is on screen.
fn overlay(
    cx: &mut AsyncApp,
) -> Option<gpui::WindowHandle<crate::target_overlay::OverlayWindow>> {
    cx.update(|cx| {
        let primary = scap_targets::Display::primary().id();
        let overlays = &cx.global::<crate::app_windows::AppWindows>().overlays;
        overlays
            .iter()
            .find(|(display, _)| *display == primary)
            .or(overlays.first())
            .map(|(_, handle)| *handle)
    })
}

fn point_at(
    cx: &mut AsyncApp,
    handle: gpui::WindowHandle<crate::target_overlay::OverlayWindow>,
    point: (f32, f32),
    modifiers: Modifiers,
) {
    #[cfg(target_os = "macos")]
    super::warp_pointer_to((point.0 as f64, point.1 as f64));
    cx.update(|cx| {
        handle
            .update(cx, |view, window, cx| {
                view.probe_pointer(point, modifiers, window, cx)
            })
            .ok();
    });
}

async fn glide(
    cx: &mut AsyncApp,
    from: (f32, f32),
    to: (f32, f32),
    steps: u32,
    modifiers: Modifiers,
) {
    let Some(handle) = overlay(cx) else {
        tracing::warn!("capture demo: no overlay");
        return;
    };
    for index in 0..=steps {
        let t = index as f32 / steps.max(1) as f32;
        let point = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        point_at(cx, handle, point, modifiers);
        pause(cx, 25).await;
    }
}

async fn drag(
    cx: &mut AsyncApp,
    from: (f32, f32),
    to: (f32, f32),
    modifiers: Modifiers,
    release: bool,
) {
    let Some(handle) = overlay(cx) else {
        tracing::warn!("capture demo: no overlay");
        return;
    };
    let probe = |step: ProbeDrag, point: (f32, f32), cx: &mut AsyncApp| {
        cx.update(|cx| {
            handle
                .update(cx, |view, _, cx| view.probe_drag(step, point, cx))
                .ok();
        });
    };
    point_at(cx, handle, from, modifiers);
    probe(ProbeDrag::Press, from, cx);
    let steps = 50;
    for index in 1..=steps {
        let t = index as f32 / steps as f32;
        let point = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        point_at(cx, handle, point, modifiers);
        pause(cx, 25).await;
    }
    pause(cx, 600).await;
    if release {
        probe(ProbeDrag::Release, to, cx);
    }
}
