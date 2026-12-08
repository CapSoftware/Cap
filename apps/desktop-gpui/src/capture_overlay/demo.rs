//! `CAP_GPUI_CAPTURE_DEMO` (debug builds): walks the screenshot picker
//! through the crosshair and magnifier, a frozen screen, the self-timer and
//! Capture Previous Area on the primary display, through the overlay's own
//! handlers, moving the real pointer along. Synthetic clicks from another
//! process are dropped, which is why this lives in the app.

use std::time::Duration;

use gpui::{App, AsyncApp, Modifiers};

use crate::main_window::TargetType;
use crate::target_overlay::ProbeDrag;

pub fn run(cx: &mut App) {
    let Ok(spec) = std::env::var("CAP_GPUI_CAPTURE_DEMO") else {
        return;
    };
    // `1` is the whole walk-through; a comma list (`idle,track,pill,freeze,
    // timer,window`) runs single interactions for the 60 fps parity rig.
    let scenes: Vec<String> = if spec == "1" {
        vec!["walkthrough".into()]
    } else {
        spec.split(',').map(|scene| scene.trim().to_string()).collect()
    };
    cx.spawn(async move |cx| {
        pause(cx, 4000).await;
        for scene in scenes {
            step(&scene);
            match scene.as_str() {
                "walkthrough" => walkthrough(cx).await,
                "idle" => idle(cx).await,
                "track" => track(cx).await,
                "pill" => pill(cx).await,
                "freeze" => freeze(cx).await,
                "timer" => timer(cx).await,
                "window" => window(cx).await,
                "listen" => listen(cx).await,
                other => tracing::warn!(scene = other, "capture demo: unknown scene"),
            }
            pause(cx, 1500).await;
        }
        step("done");
    })
    .detach();
}

/// For the parity rig, which drives the pointer with the same synthetic
/// events as the reference recording: opens a picker, or takes a fullscreen
/// shot, whenever the file named by `CAP_DEMO_TRIGGER` appears (its text:
/// `area`, `timer`, `window`, `display` or `quit`), and appends `<host seconds> url cap://<kind>` to `$EVLOG` on the
/// clock the recorder stamps frames with.
async fn listen(cx: &mut AsyncApp) {
    let Ok(trigger) = std::env::var("CAP_DEMO_TRIGGER") else {
        tracing::warn!("capture demo: listen needs CAP_DEMO_TRIGGER");
        return;
    };
    let trigger = std::path::PathBuf::from(trigger);
    if std::env::var("CAP_DEMO_KEEP_MAIN").is_err() {
        cx.update(crate::app_windows::hide_main_window);
    }
    loop {
        pause(cx, 4).await;
        let Ok(kind) = std::fs::read_to_string(&trigger) else {
            continue;
        };
        if std::fs::remove_file(&trigger).is_err() {
            continue;
        }
        let kind = kind.trim().to_string();
        log_event(&format!("url cap://{kind}"));
        match kind.as_str() {
            "area" => cx.update(|cx| {
                crate::app_windows::arm_screenshot_picker(TargetType::Area, cx)
            }),
            "timer" => cx.update(super::start_self_timer),
            "window" => cx.update(|cx| {
                crate::app_windows::arm_screenshot_picker(TargetType::Window, cx)
            }),
            // What the Capture Fullscreen shortcut does.
            "display" => cx.update(|cx| {
                let display = scap_targets::Display::get_containing_cursor()
                    .unwrap_or_else(scap_targets::Display::primary);
                crate::screenshot::take_screenshot(
                    cap_recording::sources::screen_capture::ScreenCaptureTarget::Display {
                        id: display.id(),
                    },
                    cx,
                );
            }),
            "quit" => return,
            other => tracing::warn!(kind = other, "capture demo: unknown trigger"),
        }
    }
}

fn log_event(line: &str) {
    let Ok(path) = std::env::var("EVLOG") else {
        return;
    };
    let entry = format!("{:.6} {line}\n", host_seconds());
    use std::io::Write as _;
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(entry.as_bytes());
    }
}

/// `CACurrentMediaTime`'s clock.
#[cfg(target_os = "macos")]
fn host_seconds() -> f64 {
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }
    let mut info = Timebase { numer: 0, denom: 0 };
    unsafe {
        mach_timebase_info(&mut info);
        mach_absolute_time() as f64 * info.numer as f64 / info.denom.max(1) as f64 / 1e9
    }
}

#[cfg(not(target_os = "macos"))]
fn host_seconds() -> f64 {
    0.
}

fn set_aids(crosshair: super::CrosshairMode, magnifier: bool, freeze: bool) {
    super::set_crosshair(crosshair);
    super::set_magnifier(magnifier);
    super::set_show_coordinates(false);
    super::set_freeze(freeze);
}

async fn dismiss(cx: &mut AsyncApp) {
    cx.update(crate::app_windows::dismiss_target_overlays);
    pause(cx, 800).await;
}

/// The picker open with the pointer still: cursor shape and the idle look.
async fn idle(cx: &mut AsyncApp) {
    cx.update(|_| set_aids(super::CrosshairMode::Disabled, true, false));
    arm_area(cx).await;
    glide(cx, (700., 500.), (700., 500.), 1, Modifiers::default()).await;
    pause(cx, 2000).await;
    dismiss(cx).await;
}

/// Crosshair and magnifier following a pointer at a steady 600 pt/s, then
/// standing still.
async fn track(cx: &mut AsyncApp) {
    cx.update(|_| set_aids(super::CrosshairMode::Always, true, false));
    arm_area(cx).await;
    glide(cx, (300., 400.), (1500., 400.), 120, Modifiers::default()).await;
    glide(cx, (1500., 400.), (900., 800.), 60, Modifiers::default()).await;
    pause(cx, 1000).await;
    dismiss(cx).await;
}

/// A drag from rest: when the wash and the size pill appear, how they track.
async fn pill(cx: &mut AsyncApp) {
    cx.update(|_| set_aids(super::CrosshairMode::Disabled, true, false));
    arm_area(cx).await;
    glide(cx, (500., 300.), (500., 300.), 1, Modifiers::default()).await;
    pause(cx, 500).await;
    drag(cx, (500., 300.), (1100., 700.), Modifiers::default(), false).await;
    pause(cx, 1000).await;
    dismiss(cx).await;
}

/// Opening the picker with Freeze on, over content that keeps moving.
async fn freeze(cx: &mut AsyncApp) {
    cx.update(|_| set_aids(super::CrosshairMode::Disabled, true, true));
    arm_area(cx).await;
    pause(cx, 2000).await;
    dismiss(cx).await;
}

/// A five-second countdown over a drawn area.
async fn timer(cx: &mut AsyncApp) {
    cx.update(|_| {
        set_aids(super::CrosshairMode::Disabled, true, false);
        super::set_timer_seconds(5);
    });
    cx.update(super::start_self_timer);
    pause(cx, 1500).await;
    glide(cx, (560., 360.), (560., 360.), 1, Modifiers::default()).await;
    drag(cx, (560., 360.), (1200., 720.), Modifiers::default(), true).await;
    pause(cx, 6500).await;
}

/// Space to the window picker, then the pointer across windows.
async fn window(cx: &mut AsyncApp) {
    cx.update(|_| set_aids(super::CrosshairMode::Disabled, true, false));
    arm_area(cx).await;
    cx.update(|cx| {
        crate::app_windows::open_target_overlays(
            crate::app_windows::OverlayRequest {
                mode: TargetType::Window,
                recording_mode: crate::main_window::Mode::Screenshot,
                display: None,
                pinned_window: None,
            },
            cx,
        )
    });
    pause(cx, 1200).await;
    for (from, to) in [((300., 300.), (900., 300.)), ((900., 300.), (1200., 700.))] {
        warp_glide(cx, from, to, 60).await;
        pause(cx, 1000).await;
    }
    dismiss(cx).await;
}

async fn walkthrough(cx: &mut AsyncApp) {
    cx.update(crate::app_windows::hide_main_window);
    // Let the hide land: a picker opened in the same moment still sees the
    // main window on screen and brings it back after each capture.
    pause(cx, 600).await;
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
    pause(cx, 7000).await;

    step("capture previous area");
    cx.update(super::capture_previous_area);
    pause(cx, 2500).await;

    cx.update(|_| {
        super::set_crosshair(super::CrosshairMode::Disabled);
        super::set_show_coordinates(false);
    });
}

/// The real pointer only: for the window picker, which follows the system
/// pointer through its own probe.
async fn warp_glide(cx: &mut AsyncApp, from: (f32, f32), to: (f32, f32), steps: u32) {
    for index in 0..=steps {
        let t = index as f32 / steps.max(1) as f32;
        let _point = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        #[cfg(target_os = "macos")]
        super::warp_pointer_to((_point.0 as f64, _point.1 as f64));
        pause(cx, 16).await;
    }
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
        pause(cx, 16).await;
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
        pause(cx, 16).await;
    }
    pause(cx, 600).await;
    if release {
        probe(ProbeDrag::Release, to, cx);
    }
}
