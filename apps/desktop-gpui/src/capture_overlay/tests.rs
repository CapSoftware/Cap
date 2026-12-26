use std::sync::Arc;
use std::time::Duration;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{Modifiers, RenderImage};
use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};
use serde_json::json;

use super::*;

fn section(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    value.as_object().cloned().unwrap()
}

#[test]
fn nothing_saved_means_freeze_on_everything_else_off_and_a_five_second_timer() {
    let settings = CaptureSettings::from_section(&serde_json::Map::new());
    assert_eq!(settings, CaptureSettings::default());
    assert_eq!(settings.crosshair, CrosshairMode::Disabled);
    assert!(settings.freeze && settings.magnifier);
    assert!(!settings.show_cursor);
    assert!(!settings.show_coordinates);
    assert_eq!(settings.timer_seconds, 5);
    assert_eq!(settings.magnifier_enabled(), magnifier_supported());
    assert_eq!(settings.freeze_enabled(), freeze_supported());
    assert!(!settings.cursor_enabled());
}

#[test]
fn saved_capture_settings_read_back_and_bad_values_fall_back() {
    let settings = CaptureSettings::from_section(&section(json!({
        "crosshairMode": "holdPlatformKey",
        "showMagnifier": true,
        "freezeScreen": true,
        "selfTimerSeconds": 12,
        "showCursor": true,
        "showCoordinates": true,
    })));
    assert_eq!(settings.crosshair, CrosshairMode::HoldPlatformKey);
    assert!(settings.magnifier && settings.freeze && settings.show_cursor);
    assert!(settings.show_coordinates);
    assert_eq!(settings.timer_seconds, 12);
    assert_eq!(settings.magnifier_enabled(), magnifier_supported());
    assert_eq!(settings.freeze_enabled(), freeze_supported());
    assert_eq!(settings.cursor_enabled(), cursor_supported());

    let bad = CaptureSettings::from_section(&section(json!({
        "crosshairMode": "sometimes",
        "showMagnifier": "yes",
        "selfTimerSeconds": 0,
    })));
    assert_eq!(bad.crosshair, CrosshairMode::Disabled);
    assert_eq!(bad.magnifier, CaptureSettings::default().magnifier);
    assert_eq!(bad.timer_seconds, TIMER_MIN);
    let long = CaptureSettings::from_section(&section(json!({ "selfTimerSeconds": 5000 })));
    assert_eq!(long.timer_seconds, TIMER_MAX);
}

#[test]
fn a_drag_onto_another_display_keeps_following_the_pointer_on_the_free_axis() {
    // The selection a drag from `start` to `end` (global points) draws on the
    // display it started on.
    let drawn = |origin: (f64, f64), size: (f32, f32), start: (f64, f64), end: (f64, f64)| {
        let anchor = ((start.0 - origin.0) as f32, (start.1 - origin.1) as f32);
        let corner = drag_point_off_display(origin, size, end).expect("off the display");
        (
            anchor.0.min(corner.0),
            anchor.1.min(corner.1),
            (corner.0 - anchor.0).abs(),
            (corner.1 - anchor.1).abs(),
        )
    };
    let main = ((0., 0.), (1920., 1080.));
    // A Retina display to the left of the main one.
    let left = ((-1512., 0.), (1512., 982.));
    assert_eq!(
        drawn(left.0, left.1, (-300., 300.), (300., 600.)),
        (1212., 300., 300., 300.)
    );
    assert_eq!(
        drawn(main.0, main.1, (300., 600.), (-300., 300.)),
        (0., 300., 300., 300.)
    );
    // A display stacked above the main one.
    let above = ((0., -1080.), (1920., 1080.));
    assert_eq!(
        drawn(above.0, above.1, (300., -300.), (700., 300.)),
        (300., 780., 400., 300.)
    );
    assert_eq!(
        drawn(main.0, main.1, (700., 300.), (300., -300.)),
        (300., 0., 400., 300.)
    );
    // On the display, its own events place the pointer.
    assert_eq!(drag_point_off_display(main.0, main.1, (500., 500.)), None);
    assert_eq!(drag_point_off_display(left.0, left.1, (-1., 981.)), None);
}

#[test]
fn the_magnifier_shows_with_or_without_crosshair_lines() {
    for crosshair in [
        CrosshairMode::Disabled,
        CrosshairMode::Always,
        CrosshairMode::HoldPlatformKey,
    ] {
        let on = CaptureSettings {
            magnifier: true,
            crosshair,
            ..CaptureSettings::default()
        };
        assert_eq!(on.magnifier_enabled(), magnifier_supported());
        let off = CaptureSettings {
            magnifier: false,
            ..on
        };
        assert!(!off.magnifier_enabled());
    }
}

#[test]
fn c_copies_the_colour_under_the_magnifier_as_hex() {
    let plain = gpui::Modifiers::default();
    assert_eq!(picker_key("c", &plain, false, false, false), PickerKey::CopyColor);
    assert_eq!(picker_key("c", &plain, true, true, true), PickerKey::CopyColor);
    let command = gpui::Modifiers {
        platform: true,
        ..Default::default()
    };
    assert_eq!(picker_key("c", &command, false, false, false), PickerKey::Pass);
    // A 2 x 1 BGRA frame on a 2 x 1 pt display: #2C3561 then white.
    let frame = image::RgbaImage::from_raw(2, 1, vec![0x61, 0x35, 0x2C, 255, 255, 255, 255, 255])
        .unwrap();
    let image = RenderImage::new(smallvec::smallvec![image::Frame::new(frame)]);
    assert_eq!(pixel_hex(&image, (0.5, 0.5), (2., 1.)).as_deref(), Some("#2C3561"));
    assert_eq!(pixel_hex(&image, (1.5, 0.5), (2., 1.)).as_deref(), Some("#FFFFFF"));
    assert_eq!(pixel_hex(&image, (2.5, 0.5), (2., 1.)), None);
    assert_eq!(
        tr::capture_overlay::magnifier::hex_hint("#2C3561"),
        "#2C3561 · C copies"
    );
}

#[test]
fn crosshair_modes_round_trip_and_show_when_they_should() {
    for mode in CrosshairMode::ALL {
        assert_eq!(CrosshairMode::from_key(mode.key()), Some(mode));
        assert!(!mode.label().is_empty());
    }
    assert!(!CrosshairMode::Disabled.shows(true));
    assert!(CrosshairMode::Always.shows(false));
    assert!(CrosshairMode::HoldPlatformKey.shows(true));
    assert!(!CrosshairMode::HoldPlatformKey.shows(false));
}

#[test]
fn the_crosshair_hold_key_is_command_or_win_and_ctrl_on_linux() {
    let platform = gpui::Modifiers {
        platform: true,
        ..Default::default()
    };
    let control = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    assert!(!hold_key_held(&gpui::Modifiers::default()));
    if cfg!(target_os = "linux") {
        assert!(hold_key_held(&control));
        assert!(!hold_key_held(&platform));
        assert_eq!(
            CrosshairMode::HoldPlatformKey.label(),
            "While holding Ctrl"
        );
    } else {
        assert!(hold_key_held(&platform));
        assert!(!hold_key_held(&control));
    }
}

#[test]
fn the_timer_interval_stays_between_one_and_ninety_nine_seconds() {
    assert_eq!(clamp_timer(0), 1);
    assert_eq!(clamp_timer(1), 1);
    assert_eq!(clamp_timer(5), 5);
    assert_eq!(clamp_timer(99), 99);
    assert_eq!(clamp_timer(100), 99);
}

#[test]
fn the_countdown_reads_whole_seconds_down_to_zero() {
    assert_eq!(remaining_seconds(5, Duration::ZERO), 5);
    assert_eq!(remaining_seconds(5, Duration::from_millis(1)), 5);
    assert_eq!(remaining_seconds(5, Duration::from_millis(999)), 5);
    assert_eq!(remaining_seconds(5, Duration::from_millis(1000)), 4);
    assert_eq!(remaining_seconds(5, Duration::from_millis(4001)), 1);
    assert_eq!(remaining_seconds(5, Duration::from_millis(5000)), 0);
    assert_eq!(remaining_seconds(5, Duration::from_secs(60)), 0);
    assert_eq!(remaining_seconds(1, Duration::from_millis(500)), 1);
}

#[test]
fn readout_numbers_group_thousands_with_a_narrow_space() {
    assert_eq!(format_points(0.), "0");
    assert_eq!(format_points(320.4), "320");
    assert_eq!(format_points(999.6), "1\u{202F}000");
    assert_eq!(format_points(1044.), "1\u{202F}044");
    assert_eq!(format_points(1_234_567.), "1\u{202F}234\u{202F}567");
    assert_eq!(format_points(-3.), "0");
}

#[test]
fn the_pill_shows_the_size_while_drawing_and_coordinates_only_when_asked() {
    assert_eq!(
        readout_label((1044., 320.), Some((255.2, 190.)), false),
        Some("255 \u{00D7} 190".to_string())
    );
    assert_eq!(
        readout_label((1044., 320.), Some((1280., 720.)), true),
        Some("1\u{202F}280 \u{00D7} 720".to_string())
    );
    assert_eq!(readout_label((1044., 320.), None, false), None);
    assert_eq!(
        readout_label((1044., 320.), None, true),
        Some("1\u{202F}044, 320".to_string())
    );
}

#[test]
fn the_pill_sits_below_right_and_flips_at_the_edges() {
    let display = (1512., 982.);
    let width = readout_width("255 \u{00D7} 190");
    assert!(width >= 9. * 5.);
    assert_eq!(readout_origin((100., 100.), width, display), (107., 107.));
    let (x, y) = readout_origin((1500., 975.), width, display);
    assert_eq!(x, 1500. - READOUT_OFFSET.0 - width);
    assert_eq!(y, 975. - READOUT_OFFSET.1 - READOUT_HEIGHT);
    // Never off the top-left either.
    assert_eq!(readout_origin((0., 0.), 60., (40., 20.)), (0., 0.));
}

#[test]
fn the_magnifier_sits_below_right_and_flips_at_the_edges() {
    let display = (1512., 982.);
    assert_eq!(loupe_origin((100., 100.), display), (107., 107.));
    assert_eq!(LOUPE_SIZE, 146.);
    let (x, y) = loupe_origin((1450., 900.), display);
    assert!(x + LOUPE_SIZE <= 1450.);
    assert!(y + LOUPE_SIZE <= 900.);
    let (x, y) = loupe_origin((1450., 100.), display);
    assert!(x + LOUPE_SIZE <= 1450.);
    assert_eq!(y, 107.);
}

#[test]
fn the_magnifier_shows_each_pixel_at_8x_with_the_centre_one_in_the_middle() {
    assert_eq!(LOUPE_CELL, 8.);
    assert_eq!(LOUPE_CELLS % 2, 1);
    // The grid covers the inside on every side, with no cell wholly cut.
    assert!(LOUPE_GRID_ORIGIN <= 0. && LOUPE_GRID_ORIGIN > -LOUPE_CELL);
    let end = LOUPE_GRID_ORIGIN + LOUPE_CELLS as f32 * LOUPE_CELL;
    assert!(end >= LOUPE_INNER && end < LOUPE_INNER + LOUPE_CELL);
    let centre_cell = LOUPE_GRID_ORIGIN + (LOUPE_CELLS / 2) as f32 * LOUPE_CELL;
    assert_eq!(centre_cell + LOUPE_CELL / 2., LOUPE_INNER / 2.);
}

#[test]
fn the_size_pill_and_magnifier_mirror_their_offset_at_each_edge() {
    let display = (1920., 1080.);
    let width = readout_width("255 \u{00D7} 190");
    // Right edge: left of the pointer, still below it.
    let (x, y) = readout_origin((1915., 500.), width, display);
    assert_eq!((x, y), (1915. - 7. - width, 507.));
    // Bottom edge: above it, still to the right.
    let (x, y) = readout_origin((600., 1075.), width, display);
    assert_eq!((x, y), (607., 1075. - 7. - READOUT_HEIGHT));
    // Corner: up and left.
    let (x, y) = loupe_origin((1915., 1075.), display);
    assert_eq!((x, y), (1915. - 7. - LOUPE_SIZE, 1075. - 7. - LOUPE_SIZE));
}

#[test]
fn shift_keeps_the_axis_that_has_moved_less() {
    // Moving mostly right keeps the height.
    assert_eq!(axis_locked((900., 300.), (950., 320.)), (950., 300.));
    // Mostly down keeps the width.
    assert_eq!(axis_locked((900., 300.), (920., 420.)), (900., 420.));
    // Held from the start of a mostly sideways drag: a flat line.
    assert_eq!(axis_locked((640., 150.), (900., 230.)), (900., 150.));
}

#[test]
fn no_magnified_pixel_shows_past_the_rounded_corners() {
    let shape = rounded_square(LOUPE_INNER, LOUPE_INNER_RADIUS, 8);
    // Every point of a cut cell lies on or inside the rounded inside.
    let centre_of_corner = LOUPE_INNER_RADIUS;
    let mut cut = 0;
    for row in 0..LOUPE_CELLS {
        for column in 0..LOUPE_CELLS {
            let origin = (
                LOUPE_GRID_ORIGIN + column as f32 * LOUPE_CELL,
                LOUPE_GRID_ORIGIN + row as f32 * LOUPE_CELL,
            );
            if let CellFit::Cut(points) = cell_fit(origin, &shape) {
                cut += 1;
                for (x, y) in points {
                    assert!((-0.01..=LOUPE_INNER + 0.01).contains(&x), "{origin:?}");
                    assert!((-0.01..=LOUPE_INNER + 0.01).contains(&y), "{origin:?}");
                    // In the top-left corner square, within the arc.
                    if x < centre_of_corner && y < centre_of_corner {
                        let d = ((x - centre_of_corner).powi(2) + (y - centre_of_corner).powi(2))
                            .sqrt();
                        assert!(d <= LOUPE_INNER_RADIUS + 0.01, "{origin:?} {x},{y} {d}");
                    }
                }
            }
        }
    }
    assert!(cut > 0);
    // The very corner cell is wholly outside; the middle one wholly inside.
    assert_eq!(
        cell_fit((LOUPE_GRID_ORIGIN, LOUPE_GRID_ORIGIN), &shape),
        CellFit::Outside
    );
    let middle = LOUPE_GRID_ORIGIN + (LOUPE_CELLS / 2) as f32 * LOUPE_CELL;
    assert_eq!(cell_fit((middle, middle), &shape), CellFit::Inside);
    // A cell hanging over the straight top edge is cut to it.
    match cell_fit((middle, LOUPE_GRID_ORIGIN), &shape) {
        CellFit::Cut(points) => assert!(points.iter().all(|(_, y)| *y >= -0.01)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn control_held_at_release_counts_whatever_the_event_says() {
    const CONTROL: u64 = 0x0004_0000;
    const SHIFT: u64 = 0x0002_0000;
    let none = Modifiers::default();
    // gpui clears ⌃ on the remapped release; the held keys put it back.
    let keys = with_held_keys(none, Some(CONTROL));
    assert!(keys.control && !keys.shift);
    assert!(CaptureOptions::from_modifiers(&keys).copy_to_clipboard);
    let keys = with_held_keys(none, Some(SHIFT));
    assert!(CaptureOptions::from_modifiers(&keys).skip_preset);
    // Nothing held, nothing added; no reading, the event as it was.
    assert_eq!(with_held_keys(none, Some(0)), none);
    let shift = Modifiers {
        shift: true,
        ..Default::default()
    };
    assert_eq!(with_held_keys(shift, None), shift);
    assert!(with_control(shift).control && with_control(shift).shift);
}

#[test]
fn a_real_right_click_is_not_taken_for_a_control_click() {
    const CONTROL: u64 = 0x0004_0000;
    // ⌃ + primary press: gpui says secondary, but that button is up.
    assert!(is_control_click(Some(true), Some(false), Some(CONTROL)));
    // ⌃ only on the event: the primary button is still down.
    assert!(is_control_click(Some(true), Some(false), Some(0)));
    // ⌃ held, the primary press already released when it was handled.
    assert!(is_control_click(Some(false), Some(false), Some(CONTROL)));
    // A real secondary press, with or without ⌃.
    assert!(!is_control_click(Some(false), Some(true), Some(CONTROL)));
    assert!(!is_control_click(Some(false), Some(true), Some(0)));
    assert!(!is_control_click(Some(true), Some(true), Some(0)));
    // A quick secondary click already released before it was handled.
    assert!(!is_control_click(Some(false), Some(false), Some(0)));
    // Where the window server cannot be asked, no remap happens.
    assert!(!is_control_click(None, None, None));
}

#[test]
fn only_screenshot_pickers_grab_the_screen_before_opening() {
    use crate::main_window::{Mode, TargetType};
    assert_eq!(opening_grab(TargetType::Area, Mode::Screenshot, true), Some(OpeningGrab::Freeze));
    assert_eq!(opening_grab(TargetType::Window, Mode::Screenshot, true), Some(OpeningGrab::Freeze));
    // Freeze off: the area picker's glass starts from a still; the window
    // picker draws on the live screen with nothing to wait for.
    assert_eq!(opening_grab(TargetType::Area, Mode::Screenshot, false), Some(OpeningGrab::Backdrop));
    assert_eq!(opening_grab(TargetType::Window, Mode::Screenshot, false), None);
    assert_eq!(opening_grab(TargetType::Display, Mode::Screenshot, true), None);
    // Recording pickers never wait.
    assert_eq!(opening_grab(TargetType::Area, Mode::Studio, true), None);
    assert_eq!(opening_grab(TargetType::Window, Mode::Instant, false), None);
}

#[test]
fn a_still_under_a_live_picker_is_grabbed_only_where_something_reads_it() {
    // A freeze is always grabbed.
    assert!(opening_grab_needed(OpeningGrab::Freeze, false));
    assert!(opening_grab_needed(OpeningGrab::Freeze, true));
    assert!(opening_grab_needed(OpeningGrab::Backdrop, true));
    assert_eq!(
        opening_grab_needed(OpeningGrab::Backdrop, false),
        crate::overlay_backdrop::SUPPORTED || stills_under_gnome_picker()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn gnome_picker_backdrop_covers_display_area_and_window_overlays() {
    for mode in [TargetType::Area, TargetType::Display, TargetType::Window] {
        assert_eq!(gnome_backdrop(mode, false, || panic!()), None);
        assert_eq!(gnome_backdrop(mode, true, || false), None);
        assert_eq!(
            gnome_backdrop(mode, true, || true),
            Some(OpeningGrab::Backdrop)
        );
    }
    for mode in [TargetType::CameraOnly, TargetType::AudioOnly] {
        assert_eq!(gnome_backdrop(mode, true, || true), None);
    }
}

#[test]
fn freeze_and_magnifier_follow_the_still_grab() {
    let on = CaptureSettings {
        crosshair: CrosshairMode::Always,
        ..CaptureSettings::default()
    };
    assert_eq!(on.freeze_enabled(), crate::overlay_backdrop::still_supported());
    assert_eq!(on.magnifier_enabled(), crate::overlay_backdrop::still_supported());
    // macOS and Windows keep both whatever the session.
    if cfg!(any(target_os = "macos", windows)) {
        assert!(on.freeze_enabled() && on.magnifier_enabled());
    }
}

#[test]
fn the_desktop_is_what_sits_below_app_windows() {
    // kCGDesktopWindowLevel, kCGDesktopIconWindowLevel and the icon cover.
    assert!(is_desktop_layer(-2_147_483_623));
    assert!(is_desktop_layer(-2_147_483_603));
    assert!(is_desktop_layer(-2_147_483_600));
    // App windows, the Dock, the menu bar.
    assert!(!is_desktop_layer(0));
    assert!(!is_desktop_layer(20));
    assert!(!is_desktop_layer(25));
}

/// Press at `p`, the 30 drag moves a synthetic drag makes, release at the
/// end: what the picker does with it.
fn drag_and_release(p: (f32, f32), end: (f32, f32), shift: bool, alt: bool) -> bool {
    let display = (1920., 1080.);
    // ⇧ held from the press holds an axis from the press point.
    let mut lock = shift.then_some(p);
    for step in 1..=30 {
        let t = step as f32 / 30.;
        let point = (p.0 + (end.0 - p.0) * t, p.1 + (end.1 - p.1) * t);
        if shift && lock.is_none() {
            lock = Some(point);
        }
    }
    release_takes_capture(p, end, lock, alt, display)
}

#[test]
fn a_five_point_drag_takes_five_by_five_and_four_takes_nothing() {
    let p = (500., 500.);
    assert!(drag_and_release(p, (505., 505.), false, false));
    assert!(drag_and_release(p, (506., 506.), false, false));
    assert!(!drag_and_release(p, (504., 504.), false, false));
    // Up-left of the press, and a release a hair short of the point.
    assert!(drag_and_release(p, (495., 495.), false, false));
    assert!(drag_and_release(p, (504.999, 504.98), false, false));
    // ⌥ doubles about the press: 2.5 pt each way draws 5 x 5.
    assert!(drag_and_release(p, (502.5, 502.5), false, true));
    // ⇧ from the press: a diagonal drag is a flat line, which takes nothing.
    assert!(!drag_and_release(p, (520., 510.), true, false));
}

#[test]
fn a_late_desktop_grab_lands_only_on_the_picker_that_froze_it() {
    let still = |byte: u8| {
        Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([byte, byte, byte, 255]))
        )]))
    };
    let then = still(10);
    // The same picker, still showing its freeze.
    assert!(same_frozen_picker(Some(&then.clone()), Some(&then)));
    // Closed since: nothing frozen.
    assert!(!same_frozen_picker(None, Some(&then)));
    // A new picker froze again, even an identical screen.
    let again = still(10);
    assert!(!same_frozen_picker(Some(&again), Some(&then)));
    // This display was never grabbed by that freeze.
    assert!(!same_frozen_picker(Some(&then), None));
}

#[test]
fn a_selection_under_five_points_takes_nothing() {
    assert!(big_enough_to_capture(5., 5.));
    assert!(!big_enough_to_capture(4., 4.));
    // A release a hair short of the point still draws 5 × 5.
    assert!(big_enough_to_capture(4.999, 4.98));
    assert!(!big_enough_to_capture(4.4, 4.4));
    assert!(!big_enough_to_capture(260., 0.));
    assert!(!big_enough_to_capture(4.4, 200.));
}

#[test]
fn option_grows_the_selection_from_where_the_drag_started() {
    let display = (1000., 800.);
    assert_eq!(centred_rect((500., 400.), (600., 450.), display), (400., 350., 200., 100.));
    assert_eq!(centred_rect((500., 400.), (400., 350.), display), (400., 350., 200., 100.));
    // Kept on the display: the reach stops at the nearest edge.
    assert_eq!(centred_rect((100., 100.), (400., 150.), display), (0., 50., 200., 100.));
    assert_eq!(centred_rect((500., 400.), (500., 400.), display), (500., 400., 0., 0.));
}

#[test]
fn the_timer_ring_sits_in_the_middle_of_the_area_and_on_the_display() {
    let display = (1512., 982.);
    assert_eq!(ring_center((300., 300., 400., 200.), display), (500., 400.));
    let half = RING_SIZE / 2.;
    // A sliver at the corner: the ring stays whole on the display.
    assert_eq!(ring_center((0., 0., 20., 20.), display), (half, half));
    assert_eq!(
        ring_center((1500., 970., 12., 12.), display),
        (1512. - half, 982. - half)
    );
    // The key line goes under the ring, or above it at the bottom.
    assert_eq!(ring_keys_top(340., 982.), 340. + RING_SIZE + 14.);
    let bottom = 982. - RING_SIZE;
    let above = ring_keys_top(bottom, 982.);
    assert_eq!(above, bottom - 14. - 28.);
    assert!(above + 28. <= 982.);
}

#[test]
fn a_ring_beside_the_area_leaves_it_clear() {
    let display = (1920., 1080.);
    let half = RING_SIZE / 2.;
    let reach = 16. + half;
    let clear = |region: (f32, f32, f32, f32), (cx, cy): (f32, f32)| {
        let (x, y, w, h) = region;
        cx + half <= x || cx - half >= x + w || cy + half <= y || cy - half >= y + h
    };
    // Under the area when it fits there.
    let region = (300., 200., 400., 300.);
    let center = ring_center_beside(region, display);
    assert_eq!(center, (500., 500. + reach));
    assert!(clear(region, center));
    // Above an area at the bottom, right of one as tall as the display,
    // left of one that also reaches the right edge.
    let region = (300., 700., 400., 380.);
    assert_eq!(ring_center_beside(region, display), (500., 700. - reach));
    let region = (300., 0., 400., 1080.);
    assert_eq!(ring_center_beside(region, display), (700. + reach, 540.));
    let region = (600., 0., 1320., 1080.);
    assert_eq!(ring_center_beside(region, display), (600. - reach, 540.));
    // The whole display: in the middle, as the composited ring.
    let region = (0., 0., 1920., 1080.);
    assert_eq!(
        ring_center_beside(region, display),
        ring_center(region, display)
    );
    // Whole on the display under an area at the left edge.
    let center = ring_center_beside((0., 0., 20., 20.), display);
    assert!(center.0 - half >= 0. && clear((0., 0., 20., 20.), center));
}

#[test]
fn the_ring_empties_in_one_sweep_and_leaves_before_the_capture() {
    assert_eq!(countdown_left(5, Duration::ZERO), 1.);
    assert!((countdown_left(5, Duration::from_millis(2500)) - 0.5).abs() < 1e-4);
    assert!((countdown_left(5, Duration::from_millis(4000)) - 0.2).abs() < 1e-4);
    assert_eq!(countdown_left(5, Duration::from_secs(9)), 0.);
    assert!(ring_shown(5, Duration::from_millis(4499)));
    assert!(!ring_shown(5, Duration::from_millis(4500)));

    let full = ring_arc((100., 100.), 50., 1.);
    let first = full[0];
    assert!((first.0 - 100.).abs() < 1e-3 && (first.1 - 50.).abs() < 1e-3, "{first:?}");
    let last = *full.last().unwrap();
    assert!((last.0 - 100.).abs() < 1e-3 && (last.1 - 50.).abs() < 1e-3, "{last:?}");
    // Every point is on the circle.
    for (x, y) in &full {
        assert!((((x - 100.).powi(2) + (y - 100.).powi(2)).sqrt() - 50.).abs() < 1e-3);
    }
    // A quarter is at three o'clock, half at six.
    let quarter = *ring_arc((100., 100.), 50., 0.25).last().unwrap();
    assert!((quarter.0 - 150.).abs() < 1e-3 && (quarter.1 - 100.).abs() < 1e-3);
    let half = *ring_arc((100., 100.), 50., 0.5).last().unwrap();
    assert!((half.0 - 100.).abs() < 1e-3 && (half.1 - 150.).abs() < 1e-3);
    assert_eq!(
        tr::capture_overlay::timer::keys(),
        "Space capture now · Esc cancel"
    );
}

#[test]
fn magnifier_pixels_stay_inside_the_frame() {
    let cells = LOUPE_CELLS;
    let middle = (cells / 2) as usize;
    let inside = loupe_pixels((50, 40), (100, 80), cells);
    assert_eq!(inside.len(), (cells * cells) as usize);
    let half = middle as u32;
    let filled = (middle + 1) * (middle + 1);
    assert_eq!(inside[middle * cells as usize + middle], Some((50, 40)));
    assert_eq!(inside[0], Some((50 - half, 40 - half)));
    assert!(inside.iter().all(Option::is_some));

    // The top-left corner: the cells before the frame are empty.
    let corner = loupe_pixels((0, 0), (100, 80), cells);
    assert_eq!(corner[middle * cells as usize + middle], Some((0, 0)));
    assert_eq!(corner[0], None);
    assert_eq!(corner.iter().filter(|pixel| pixel.is_some()).count(), filled);

    // The bottom-right corner.
    let corner = loupe_pixels((99, 79), (100, 80), cells);
    assert_eq!(corner[middle * cells as usize + middle], Some((99, 79)));
    assert_eq!(corner.iter().filter(|pixel| pixel.is_some()).count(), filled);
    assert!(corner
        .iter()
        .flatten()
        .all(|(x, y)| *x < 100 && *y < 80));

    // Wholly outside, nothing.
    assert!(loupe_pixels((500, 500), (100, 80), cells)
        .iter()
        .all(Option::is_none));
}

#[test]
fn the_pixel_under_the_pointer_follows_the_frame_scale() {
    assert_eq!(pixel_under((10.4, 20.9), (1512., 982.), (3024, 1964)), (20, 41));
    assert_eq!(pixel_under((10.4, 20.9), (1920., 1080.), (1920, 1080)), (10, 20));
    assert_eq!(pixel_under((5., 5.), (0., 0.), (10, 10)), (5, 5));
}

#[test]
fn a_selection_maps_onto_frozen_pixels_and_is_clipped() {
    assert_eq!(
        pixel_rect((10., 20., 100., 50.), (1512., 982.), (3024, 1964)),
        Some(PixelRect {
            x: 20,
            y: 40,
            width: 200,
            height: 100
        })
    );
    assert_eq!(
        pixel_rect((1500., 970., 100., 100.), (1512., 982.), (3024, 1964)),
        Some(PixelRect {
            x: 3000,
            y: 1940,
            width: 24,
            height: 24
        })
    );
    assert_eq!(pixel_rect((2000., 0., 10., 10.), (1512., 982.), (3024, 1964)), None);
    assert_eq!(pixel_rect((0., 0., 10., 10.), (0., 982.), (3024, 1964)), None);
}

#[test]
fn a_frozen_crop_is_cut_from_bgra_into_rgb() {
    // 3x2 frame, BGRA, each pixel's blue byte its index.
    let mut bytes = Vec::new();
    for index in 0..6u8 {
        bytes.extend_from_slice(&[index, 100, 200, 255]);
    }
    let frame = image::RgbaImage::from_raw(3, 2, bytes).unwrap();
    let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        frame
    )]));
    let crop = FrozenCrop {
        image: image.clone(),
        rect: PixelRect {
            x: 1,
            y: 1,
            width: 2,
            height: 1,
        },
    };
    let rgb = crop_frozen(&crop).unwrap().into_rgb8();
    assert_eq!(rgb.dimensions(), (2, 1));
    assert_eq!(rgb.get_pixel(0, 0).0, [200, 100, 4]);
    assert_eq!(rgb.get_pixel(1, 0).0, [200, 100, 5]);

    let outside = FrozenCrop {
        image,
        rect: PixelRect {
            x: 2,
            y: 0,
            width: 2,
            height: 1,
        },
    };
    assert!(crop_frozen(&outside).is_none());
}

fn area(x: f64, y: f64, width: f64, height: f64) -> ScreenCaptureTarget {
    ScreenCaptureTarget::Area {
        screen: "7".parse().unwrap(),
        bounds: LogicalBounds::new(LogicalPosition::new(x, y), LogicalSize::new(width, height)),
    }
}

#[test]
fn the_previous_area_survives_the_store_and_returns_to_its_display() {
    let target = area(10., 20., 300., 200.);
    let previous = PreviousArea::of(&target).unwrap();
    let stored = previous.to_json();
    let read = PreviousArea::from_json(&stored).unwrap();
    assert_eq!(read, previous);

    let displays: Vec<DisplayId> = vec!["3".parse().unwrap(), "7".parse().unwrap()];
    let Some(ScreenCaptureTarget::Area { screen, bounds }) = read.target(&displays) else {
        panic!("the area should come back");
    };
    assert_eq!(screen.to_string(), "7");
    assert_eq!(bounds.position().x(), 10.);
    assert_eq!(bounds.position().y(), 20.);
    assert_eq!(bounds.size().width(), 300.);
    assert_eq!(bounds.size().height(), 200.);

    // Its display was unplugged.
    assert!(read.target(&["3".parse::<DisplayId>().unwrap()]).is_none());
}

#[test]
fn only_real_areas_are_remembered() {
    assert!(PreviousArea::of(&ScreenCaptureTarget::Display { id: "1".parse().unwrap() }).is_none());
    assert!(PreviousArea::of(&area(0., 0., 0.5, 10.)).is_none());
    assert!(PreviousArea::from_json(&json!({ "screenId": "1", "x": 0, "y": 0 })).is_none());
    assert!(
        PreviousArea::from_json(&json!({
            "screenId": "1", "x": 0, "y": 0, "width": 0, "height": 10
        }))
        .is_none()
    );
}

fn mods(shift: bool, control: bool, alt: bool) -> Modifiers {
    Modifiers {
        shift,
        control,
        alt,
        ..Modifiers::default()
    }
}

#[test]
fn space_switches_to_window_picking_unless_dragging() {
    let none = Modifiers::default();
    assert_eq!(
        picker_key("space", &none, false, false, false),
        PickerKey::WindowMode
    );
    assert_eq!(
        picker_key("space", &none, true, false, false),
        PickerKey::WindowMode
    );
    assert_eq!(picker_key("space", &none, true, true, true), PickerKey::Pass);
    assert_eq!(
        picker_key("space", &mods(true, false, false), false, false, false),
        PickerKey::Pass
    );
}

#[test]
fn arrows_move_the_pointer_until_there_is_a_selection_to_nudge() {
    let none = Modifiers::default();
    assert_eq!(
        picker_key("left", &none, false, false, false),
        PickerKey::MovePointer(-1., 0.)
    );
    assert_eq!(
        picker_key("down", &mods(true, false, false), false, false, false),
        PickerKey::MovePointer(0., 10.)
    );
    // Drawing: the arrows move the corner being drawn.
    assert_eq!(
        picker_key("right", &none, true, true, true),
        PickerKey::MovePointer(1., 0.)
    );
    // A finished selection keeps Cap's nudge.
    assert_eq!(picker_key("up", &none, true, false, false), PickerKey::Pass);
    // A move or resize drag is left alone.
    assert_eq!(picker_key("up", &none, true, false, true), PickerKey::Pass);
    for key in ["enter", "escape", "a"] {
        assert_eq!(picker_key(key, &none, false, false, false), PickerKey::Pass);
    }
}

#[test]
fn held_keys_become_capture_options() {
    let plain = CaptureOptions::from_modifiers(&Modifiers::default());
    assert!(!plain.copy_to_clipboard && !plain.skip_preset);
    let control = CaptureOptions::from_modifiers(&mods(false, true, false));
    assert!(control.copy_to_clipboard && !control.skip_preset);
    let shift = CaptureOptions::from_modifiers(&mods(true, false, false));
    assert!(shift.skip_preset && !shift.copy_to_clipboard);
}

#[test]
fn the_cursor_goes_in_full_display_and_timer_captures_only() {
    let on = CaptureSettings {
        show_cursor: true,
        ..CaptureSettings::default()
    };
    let display = ScreenCaptureTarget::Display { id: "1".parse().unwrap() };
    let region = area(0., 0., 10., 10.);
    let plain = CaptureOptions::default();
    assert_eq!(plain.draws_cursor(&display, &on), cursor_supported());
    assert!(!plain.draws_cursor(&region, &on));
    let timer = CaptureOptions {
        cursor: Some(true),
        ..CaptureOptions::default()
    };
    assert_eq!(timer.draws_cursor(&region, &on), cursor_supported());
    assert!(!timer.draws_cursor(&region, &CaptureSettings::default()));
}

#[test]
fn the_cursor_is_drawn_at_its_hotspot_at_capture_scale() {
    // A 2x2 opaque red cursor (premultiplied), hotspot at its top-left, 1pt
    // on screen, drawn into a 2x-scale capture whose top-left is at (100, 50).
    let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
    let shot = cursor::CursorShot {
        pixels,
        size: (1., 1.),
        hotspot: (0., 0.),
        location: (103., 52.),
        physical: None,
    };
    let capture = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        20,
        20,
        image::Rgb([0, 0, 255]),
    ));
    let drawn = cursor::composite(capture, &shot, (100., 50.), 2.).into_rgb8();
    assert_eq!(drawn.get_pixel(6, 4).0, [255, 0, 0]);
    assert_eq!(drawn.get_pixel(7, 5).0, [255, 0, 0]);
    assert_eq!(drawn.get_pixel(5, 4).0, [0, 0, 255]);
    assert_eq!(drawn.get_pixel(8, 5).0, [0, 0, 255]);

    // Half transparent over blue, and partly off the capture.
    let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([128, 0, 0, 128]));
    let shot = cursor::CursorShot {
        pixels,
        size: (2., 2.),
        hotspot: (0., 0.),
        location: (119., 119.),
        physical: None,
    };
    let capture = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        20,
        20,
        image::Rgb([0, 0, 255]),
    ));
    let drawn = cursor::composite(capture, &shot, (100., 100.), 1.).into_rgb8();
    let pixel = drawn.get_pixel(19, 19).0;
    assert_eq!(pixel[0], 128);
    assert!(pixel[2] > 120 && pixel[2] < 130);
}

#[test]
fn a_few_points_of_jitter_is_a_click_and_more_is_a_drag() {
    assert!(is_click((100., 100.), (100., 100.)));
    assert!(is_click((100., 100.), (104., 96.)));
    assert!(!is_click((100., 100.), (104.5, 100.)));
    assert!(!is_click((100., 100.), (100., 90.)));
    assert_eq!(CLICK_SLOP, 4.);
    assert_eq!(
        tr::capture_overlay::picker::idle(),
        "Drag to select an area or click a window"
    );
}

#[test]
fn the_key_hints_show_for_the_first_three_area_captures() {
    assert!(key_hints_due_after(0));
    assert!(key_hints_due_after(2));
    assert!(!key_hints_due_after(3));
    assert!(!key_hints_due_after(40));
    // Clear of the Dock: 16 pt above the bottom of the usable area.
    assert_eq!(key_hint_bottom(1080., 1010.), 86.);
    // Nothing covers the bottom (the Dock hidden or elsewhere).
    assert_eq!(key_hint_bottom(1080., 1080.), 16.);
    assert_eq!(
        tr::capture_overlay::hints::keys_mac(),
        "Hold ⌃ to copy · ⇧ no background · arrows nudge 1 pt"
    );
    assert_eq!(
        tr::capture_overlay::hints::keys(),
        "Hold Ctrl to copy · Shift no background · arrows nudge 1 pt"
    );
}

#[test]
fn the_picker_mode_follows_text_capture_then_the_timer() {
    assert_eq!(PickerMode::of(false, None), PickerMode::Area);
    assert_eq!(PickerMode::of(false, Some(3)), PickerMode::Timer(3));
    assert_eq!(PickerMode::of(true, None), PickerMode::Text);
    assert_eq!(PickerMode::of(true, Some(3)), PickerMode::Text);
}

#[test]
fn the_area_picker_reads_as_before() {
    assert_eq!(PickerMode::Area.help(), tr::capture_overlay::picker::idle());
    assert_eq!(
        PickerMode::Area.keys(true),
        tr::capture_overlay::hints::keys_mac()
    );
    assert_eq!(
        PickerMode::Area.keys(false),
        tr::capture_overlay::hints::keys()
    );
    assert_eq!(PickerMode::Area.badge(), None);
}

#[test]
fn the_timer_picker_says_when_it_captures() {
    let timer = PickerMode::Timer(3);
    assert_eq!(
        timer.help(),
        "Drag for an area · click a window · captured after 3 s"
    );
    assert_ne!(timer.help(), PickerMode::Area.help());
    // ⌃ and ⇧ still apply to the screenshot the countdown takes.
    assert_eq!(timer.keys(true), tr::capture_overlay::hints::keys_mac());
    assert_eq!(timer.keys(false), tr::capture_overlay::hints::keys());
    assert_eq!(timer.badge(), Some(("icons/timer.svg", "Timer")));
}

#[test]
fn the_text_picker_says_it_copies_text_and_drops_screenshot_keys() {
    let text = PickerMode::Text;
    assert_eq!(
        text.help(),
        "Drag over text or click a window to copy its text"
    );
    for mac in [true, false] {
        let keys = text.keys(mac);
        assert_eq!(keys, "Arrows nudge 1 pt · Esc cancels");
        assert!(!keys.contains('⌃') && !keys.contains("Ctrl"));
        assert!(!keys.contains("background"));
    }
    assert_eq!(text.badge(), Some(("icons/scan-text.svg", "Copy text")));
}

#[test]
fn capture_strings_read_as_written_in_english() {
    assert_eq!(tr::capture_overlay::action::previous_area(), "Same area again");
    assert_eq!(tr::capture_overlay::action::self_timer(), "Timer");
    assert_eq!(tr::capture_overlay::crosshair::hold_command(), "While holding ⌘");
    assert_eq!(tr::capture_overlay::crosshair::always(), "Always");
    assert_eq!(tr::capture_overlay::crosshair::disabled(), "Off");
    assert_eq!(tr::capture_overlay::settings::crosshair_label(), "Crosshair lines");
    assert_eq!(tr::capture_overlay::settings::timer_label(), "Timer length");
    assert_eq!(tr::capture_overlay::settings::timer_value(5), "5 seconds");
    assert_eq!(
        tr::capture_overlay::settings::freeze_label(),
        "Freeze the screen while you select"
    );
}

fn hovered(id: &str, bounds: (f32, f32, f32, f32)) -> crate::target_overlay::HoveredWindow {
    crate::target_overlay::HoveredWindow {
        id: id.parse().unwrap(),
        app_name: id.into(),
        display_id: "1".parse().unwrap(),
        bounds: crate::target_overlay::AreaRect {
            x: bounds.0,
            y: bounds.1,
            width: bounds.2,
            height: bounds.3,
        },
    }
}

#[test]
fn the_window_picker_takes_the_frontmost_window_under_the_pointer() {
    let stack = vec![
        hovered("2", (1150., 640., 560., 380.)),
        hovered("1", (0., 30., 1920., 1050.)),
    ];
    assert_eq!(window_at(&stack, (1300., 900.), 1.).map(|w| w.app_name.as_str()), Some("2"));
    assert_eq!(window_at(&stack, (400., 900.), 1.).map(|w| w.app_name.as_str()), Some("1"));
    assert_eq!(window_at(&stack, (400., 10.), 1.), None);
    // X11 bounds are physical pixels.
    assert_eq!(window_at(&stack, (650., 450.), 2.).map(|w| w.app_name.as_str()), Some("2"));
}

#[test]
fn the_window_tint_matches_the_reference_samples() {
    let tint: gpui::Rgba = window_tint().into();
    let blend = |under: f32, over: f32| under * (1. - tint.a) + over * 255. * tint.a;
    for (under, want) in [
        ([243., 239., 233.], [202., 228., 243.]),
        ([253., 253., 253.], [207., 233., 254.]),
        // The desktop wallpaper and the page, from the later reference takes.
        ([47., 89., 121.], [100., 141., 179.]),
        ([243., 241., 235.], [208., 225., 242.]),
    ] {
        let got = [
            blend(under[0], tint.r),
            blend(under[1], tint.g),
            blend(under[2], tint.b),
        ];
        for channel in 0..3 {
            assert!((got[channel] - want[channel]).abs() <= 4., "{got:?} vs {want:?}");
        }
    }
}

#[test]
fn the_tint_covers_only_what_windows_in_front_leave_visible() {
    let area = |parts: &[(f32, f32, f32, f32)]| parts.iter().map(|p| p.2 * p.3).sum::<f32>();
    let whole = (0., 0., 100., 100.);
    assert_eq!(visible_parts(whole, &[]), vec![whole]);
    let parts = visible_parts(whole, &[(25., 25., 50., 50.)]);
    assert_eq!(area(&parts), 10_000. - 2_500.);
    // A window in front that runs off the edge, and one that misses.
    let parts = visible_parts(whole, &[(80., -10., 50., 200.), (300., 300., 10., 10.)]);
    assert_eq!(area(&parts), 8_000.);
    // Fully covered.
    assert!(visible_parts(whole, &[(-1., -1., 200., 200.)]).is_empty());
    // No overlaps between the pieces.
    let parts = visible_parts(whole, &[(10., 10., 20., 20.), (50., 0., 10., 100.)]);
    assert_eq!(area(&parts), 10_000. - 400. - 1_000.);
}

#[test]
fn new_installs_get_freeze_and_the_magnifier_and_existing_ones_keep_the_old_picker() {
    let fresh = seeded_section(&serde_json::Map::new(), &serde_json::Map::new()).unwrap();
    let settings = CaptureSettings::from_section(&fresh);
    assert!(settings.freeze && settings.magnifier);
    assert_eq!(seeded_section(&fresh, &serde_json::Map::new()), None);

    for flag in ["hasCompletedStartup", "hasCompletedOnboarding"] {
        let general = section(json!({ flag: true }));
        let existing = seeded_section(&serde_json::Map::new(), &general).unwrap();
        let settings = CaptureSettings::from_section(&existing);
        assert!(!settings.freeze && !settings.magnifier, "{flag}");
        assert_eq!(existing.get("freezeScreen"), Some(&json!(false)));
        assert_eq!(existing.get("showMagnifier"), Some(&json!(false)));
        // Seeded once: a second launch changes nothing.
        assert_eq!(seeded_section(&existing, &general), None);
    }
}

#[test]
fn seeding_keeps_a_value_already_chosen() {
    let general = section(json!({ "hasCompletedOnboarding": true }));
    let chosen = section(json!({ "freezeScreen": true }));
    let seeded = seeded_section(&chosen, &general).unwrap();
    let settings = CaptureSettings::from_section(&seeded);
    assert!(settings.freeze);
    assert!(!settings.magnifier);
}

struct TempStore(std::path::PathBuf);

impl TempStore {
    fn new(contents: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "cap-capture-defaults-{}.json",
            crate::store::new_uuid_v4()
        ));
        std::fs::write(&path, contents).unwrap();
        crate::store::set_test_tauri_store_path(Some(path.clone()));
        Self(path)
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        crate::store::set_test_tauri_store_path(None);
    }
}

#[test]
fn launch_seeding_through_the_store_is_written_once() {
    {
        let _store = TempStore::new("{}");
        seed_defaults();
        let first = CaptureSettings::load();
        assert!(first.freeze && first.magnifier);
        seed_defaults();
        assert_eq!(CaptureSettings::load(), first);
    }
    {
        let _store = TempStore::new(r#"{"general_settings":{"hasCompletedOnboarding":true}}"#);
        seed_defaults();
        let first = CaptureSettings::load();
        assert!(!first.freeze && !first.magnifier);
        // The person turns freeze on; a later launch keeps it.
        set_freeze(true);
        seed_defaults();
        let later = CaptureSettings::load();
        assert!(later.freeze && !later.magnifier);
    }
}

/// Fresh, onboarded, started but not onboarded: the shared existing-install
/// test decides whether the old picker's values are written out.
#[test]
fn capture_defaults_follow_the_shared_install_test() {
    for (name, general, existing) in crate::store::install_profiles() {
        let seeded = seeded_section(&serde_json::Map::new(), &general).expect("seeded once");
        assert_eq!(seeded.contains_key(FREEZE_KEY), existing, "{name}");
        assert_eq!(seeded.contains_key(MAGNIFIER_KEY), existing, "{name}");
    }
}


#[cfg(target_os = "linux")]
#[test]
fn keys_held_on_x11_reach_the_capture() {
    use crate::x11_query::Held;
    let none = with_held_keys(Modifiers::default(), Some(flags_of(Held::default())));
    assert_eq!(none, Modifiers::default());
    let held = with_held_keys(
        Modifiers::default(),
        Some(flags_of(Held {
            control: true,
            shift: true,
            alt: false,
        })),
    );
    let options = CaptureOptions::from_modifiers(&held);
    assert!(options.copy_to_clipboard && options.skip_preset);
    assert!(!held.alt);
    let alt = with_held_keys(
        Modifiers::default(),
        Some(flags_of(Held {
            alt: true,
            ..Held::default()
        })),
    );
    assert!(alt.alt && !alt.control && !alt.shift);
}

#[test]
fn only_display_and_area_captures_read_a_display() {
    let display: DisplayId = "4".parse().unwrap();
    assert_eq!(
        capture_screen(&ScreenCaptureTarget::Display {
            id: display.clone()
        }),
        Some(&display)
    );
    assert_eq!(
        capture_screen(&area(0., 0., 10., 10.)),
        Some(&"7".parse().unwrap())
    );
    let window = ScreenCaptureTarget::Window {
        id: "12".parse().unwrap(),
    };
    assert_eq!(capture_screen(&window), None);
}

#[test]
fn an_unplugged_display_drops_only_its_own_overlay() {
    let ids =
        |list: &[&str]| -> Vec<DisplayId> { list.iter().map(|id| id.parse().unwrap()).collect() };
    assert_eq!(
        unplugged_displays(&ids(&["1", "2"]), &ids(&["1"])),
        ids(&["2"])
    );
    assert!(unplugged_displays(&ids(&["1", "2"]), &ids(&["2", "1", "3"])).is_empty());
    assert_eq!(unplugged_displays(&ids(&["2"]), &ids(&["1"])), ids(&["2"]));
    assert!(unplugged_displays(&ids(&["1", "2"]), &[]).is_empty());
}

/// GNOME and KDE on Wayland deliver the countdown's Escape and Space through
/// the desktop's shortcuts; each press counts once, as a fresh key press.
#[cfg(target_os = "linux")]
#[test]
fn desktop_shortcuts_count_as_the_countdown_keys() {
    let [cancel, now] = crate::self_timer_keys::SHORTCUT_IDS;
    assert!(!escape_held());
    assert!(!space_held());
    crate::self_timer_keys::deliver(cancel);
    assert!(escape_held());
    assert!(!escape_held());
    assert!(!space_held());
    crate::self_timer_keys::deliver(now);
    assert!(space_held());
    assert!(!space_held());
    crate::self_timer_keys::deliver("cap-recording-stop");
    assert!(!escape_held());
    assert!(!space_held());
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "live macOS desktop parity check"]
fn macos_window_stacks_match_legacy_per_display_enumeration() {
    let displays: Vec<DisplayId> = scap_targets::Display::list()
        .into_iter()
        .map(|display| display.id())
        .collect();
    assert!(!displays.is_empty());

    let own_pid = std::process::id() as i32;
    let legacy: HashMap<String, Vec<crate::target_overlay::HoveredWindow>> = displays
        .iter()
        .map(|display| {
            let mut windows: Vec<_> = scap_targets::Window::list()
                .into_iter()
                .filter_map(|window| {
                    let level = window.raw_handle().level()?;
                    if level > 5 || window.raw_handle().owner_pid() == Some(own_pid) {
                        return None;
                    }
                    let hovered = crate::target_overlay::HoveredWindow::from_window(&window)?;
                    (&hovered.display_id == display).then_some((hovered, level))
                })
                .collect();
            windows.sort_by_key(|(_, level)| std::cmp::Reverse(*level));
            (
                display.to_string(),
                windows.into_iter().map(|(window, _)| window).collect(),
            )
        })
        .collect();

    let fast = window_stacks_for_displays(&displays);
    assert_eq!(fast.len(), legacy.len());
    for display in &displays {
        let key = display.to_string();
        assert_eq!(
            fast.get(&key),
            legacy.get(&key),
            "stack mismatch on display {key}"
        );
        assert_eq!(
            window_stack(display),
            legacy.get(&key).cloned().unwrap_or_default(),
            "single-display window_stack mismatch on display {key}"
        );
    }
}
