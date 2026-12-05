//! `CAP_PICKER_PROBE_DISPLAY_HIDES_MAIN=1`: Display from the menu with the
//! main window up leaves the window out of the capture and puts it back.
//! The fixture is a Display capture of the same screen with the window
//! hidden; the main window's region must match it.

use std::collections::HashSet;
use std::path::Path;

use gpui::AsyncApp;

use super::sleep;
use crate::{
    app_windows,
    screenshot_card::settings,
    screenshot_entry::{self, ShotAction},
};

/// A channel difference above this counts as a changed pixel.
const TOLERANCE: u8 = 24;
/// Share of the main window's region allowed to differ from the fixture.
const ALLOWED: f64 = 0.005;
/// Image pixels kept in from the window's edges, for its shadow and corners.
const INSET: f64 = 16.;

pub async fn run(cx: &mut AsyncApp) -> serde_json::Value {
    // A fresh profile opens the editor after a capture, which keeps the main
    // window away and would be in the next capture. Copy leaves nothing on
    // screen.
    let copy_only = settings::AfterCapture {
        copy: true,
        ..settings::AfterCapture::NONE
    };
    if !settings::set_after_capture(copy_only) {
        return serde_json::json!({ "passed": false, "error": "could not set the after-capture choice" });
    }
    let directory = crate::library::screenshots_dir();
    cx.update(app_windows::hide_main_window);
    sleep(cx, 1500).await;
    let Some(fixture) = capture(&directory, cx).await else {
        return serde_json::json!({ "passed": false, "error": "no fixture capture" });
    };
    cx.update(app_windows::show_main_window);
    sleep(cx, 2500).await;
    let Some(frame) = cx.update(main_frame) else {
        return serde_json::json!({ "passed": false, "error": "main window not on screen" });
    };
    let Some(shot) = capture(&directory, cx).await else {
        return serde_json::json!({ "passed": false, "error": "no capture with the main window up" });
    };
    sleep(cx, 1500).await;
    let back = cx.update(app_windows::main_on_screen);
    let (region, differing) = compare(&fixture, &shot, frame);
    let share = differing as f64 / region.max(1) as f64;
    serde_json::json!({
        "passed": region > 0 && share <= ALLOWED && back,
        "mainFrame": [frame.0, frame.1, frame.2, frame.3],
        "size": [shot.width(), shot.height()],
        "regionPixels": region,
        "differingPixels": differing,
        "mainBack": back,
    })
}

/// The main window's frame as a share of its display: x, y, width, height.
fn main_frame(cx: &mut gpui::App) -> Option<(f64, f64, f64, f64)> {
    if !app_windows::main_on_screen(cx) {
        return None;
    }
    let main = cx.global::<app_windows::AppWindows>().main;
    let bounds = main.update(cx, |_, window, _| window.bounds()).ok()?;
    let display = scap_targets::Display::get_containing_cursor()
        .unwrap_or_else(scap_targets::Display::primary);
    let screen = display.raw_handle().logical_bounds()?;
    let (left, top) = (screen.position().x(), screen.position().y());
    let (width, height) = (screen.size().width(), screen.size().height());
    Some((
        (f64::from(f32::from(bounds.origin.x)) - left) / width,
        (f64::from(f32::from(bounds.origin.y)) - top) / height,
        f64::from(f32::from(bounds.size.width)) / width,
        f64::from(f32::from(bounds.size.height)) / height,
    ))
}

async fn capture(directory: &Path, cx: &mut AsyncApp) -> Option<image::RgbaImage> {
    let before: HashSet<String> = display_captures(directory).into_iter().collect();
    cx.update(|cx| screenshot_entry::run(ShotAction::Fullscreen, cx));
    for _ in 0..40 {
        sleep(cx, 250).await;
        let taken: Vec<_> = display_captures(directory)
            .into_iter()
            .filter(|name| !before.contains(name))
            .collect();
        if let [name] = taken.as_slice()
            && let Ok(image) = image::open(directory.join(name).join("original.png"))
        {
            return Some(image.to_rgba8());
        }
    }
    None
}

fn display_captures(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.contains("(Display)"))
                .collect()
        })
        .unwrap_or_default()
}

/// Pixels inside the main window's frame, and how many of them differ.
fn compare(
    fixture: &image::RgbaImage,
    shot: &image::RgbaImage,
    frame: (f64, f64, f64, f64),
) -> (u64, u64) {
    if fixture.dimensions() != shot.dimensions() {
        return (0, 0);
    }
    let (width, height) = (f64::from(shot.width()), f64::from(shot.height()));
    let x0 = (frame.0 * width + INSET).max(0.) as u32;
    let y0 = (frame.1 * height + INSET).max(0.) as u32;
    let x1 = ((frame.0 + frame.2) * width - INSET).min(width) as u32;
    let y1 = ((frame.1 + frame.3) * height - INSET).min(height) as u32;
    let (mut region, mut differing) = (0, 0);
    for y in y0..y1 {
        for x in x0..x1 {
            region += 1;
            let (a, b) = (fixture.get_pixel(x, y).0, shot.get_pixel(x, y).0);
            if (0..3).any(|channel| a[channel].abs_diff(b[channel]) > TOLERANCE) {
                differing += 1;
            }
        }
    }
    (region, differing)
}
