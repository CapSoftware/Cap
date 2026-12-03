//! `CAP_GPUI_TEXT_CAPTURE_DEMO="x,y,w,h[:keep|:join];..."`: runs Capture Text
//! over each display-local area in turn through the real picker (seeded
//! selection, then its Start button), for recorded demos on machines where
//! synthetic input is not allowed. With `CAP_GPUI_TEXT_CAPTURE_DEMO_OUT` set,
//! each step appends what the system clipboard then holds as a JSON line.
//! `CAP_GPUI_TEXT_CAPTURE_DEMO_DELAY_MS` sets the wait before the first step.

use std::io::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::App;

use super::LineBreaks;
use crate::app_windows;
use crate::target_overlay::AreaRect;

static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn parse(spec: &str) -> Vec<(AreaRect, LineBreaks)> {
    spec.split(';')
        .filter_map(|step| {
            let (area, mode) = step.trim().split_once(':').unwrap_or((step.trim(), ""));
            let breaks = match mode {
                "keep" => LineBreaks::Keep,
                "join" => LineBreaks::Remove,
                _ => LineBreaks::FromSettings,
            };
            Some((AreaRect::parse(area)?, breaks))
        })
        .collect()
}

pub fn drive_from_env(cx: &mut App) {
    let Ok(spec) = std::env::var("CAP_GPUI_TEXT_CAPTURE_DEMO") else {
        return;
    };
    let steps = parse(&spec);
    if steps.is_empty() {
        tracing::error!(spec, "CAP_GPUI_TEXT_CAPTURE_DEMO: no areas");
        return;
    }
    ACTIVE.store(true, Ordering::Relaxed);
    let out = std::env::var_os("CAP_GPUI_TEXT_CAPTURE_DEMO_OUT").map(std::path::PathBuf::from);
    let delay = std::env::var("CAP_GPUI_TEXT_CAPTURE_DEMO_DELAY_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .unwrap_or(4000);
    cx.spawn(async move |cx| {
        let executor = cx.background_executor().clone();
        let pause = |ms| executor.timer(Duration::from_millis(ms));
        pause(delay).await;
        for (index, (area, breaks)) in steps.into_iter().enumerate() {
            tracing::info!(index, ?area, ?breaks, "text capture demo step");
            cx.update(|cx| super::start(breaks, cx));
            pause(1500).await;
            cx.update(|cx| app_windows::seed_area_selection(None, area, cx));
            pause(1200).await;
            cx.update(|cx| app_windows::start_from_overlay(None, cx));
            pause(6000).await;
            let copied = cx.update(|cx| {
                cx.read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default()
            });
            let line = serde_json::json!({
                "step": index,
                "area": [area.x, area.y, area.width, area.height],
                "line_breaks": format!("{breaks:?}"),
                "clipboard": copied,
                "types": pasteboard_types(),
            });
            tracing::info!(%line, "text capture demo result");
            if let Some(path) = &out
                && let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
        ACTIVE.store(false, Ordering::Relaxed);
        tracing::info!("text capture demo done");
    })
    .detach();
}

#[cfg(target_os = "macos")]
fn pasteboard_types() -> Vec<String> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::NSString;

    objc2::rc::autoreleasepool(|_| unsafe {
        let pasteboard: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
        if pasteboard.is_null() {
            return Vec::new();
        }
        let types: *mut AnyObject = msg_send![pasteboard, types];
        if types.is_null() {
            return Vec::new();
        }
        let count: usize = msg_send![types, count];
        (0..count)
            .filter_map(|index| {
                let item: *mut AnyObject = msg_send![types, objectAtIndex: index];
                (!item.is_null()).then(|| (*(item as *const NSString)).to_string())
            })
            .collect()
    })
}

#[cfg(not(target_os = "macos"))]
fn pasteboard_types() -> Vec<String> {
    Vec::new()
}

/// The link prompt's modal loop blocks the demo, so in a demo it presses its
/// own Copy to Clipboard after a beat, from inside that loop.
#[cfg(target_os = "macos")]
pub(super) unsafe fn press_copy_later(alert: &objc2::runtime::AnyObject) {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSString;

    unsafe {
        let buttons: *mut AnyObject = msg_send![alert, buttons];
        let count: usize = msg_send![buttons, count];
        if count < 2 {
            return;
        }
        let copy: *mut AnyObject = msg_send![buttons, objectAtIndex: 1usize];
        let mode = NSString::from_str("NSModalPanelRunLoopMode");
        let modes: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject: &*mode];
        let _: () = msg_send![
            copy,
            performSelector: sel!(performClick:),
            withObject: std::ptr::null_mut::<AnyObject>(),
            afterDelay: 2.5f64,
            inModes: modes
        ];
    }
}
