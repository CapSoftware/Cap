use std::path::PathBuf;

use gpui::{Bounds, point, px, size};

use super::*;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn settings_default_to_rounded_without_shadow_or_border() {
    let defaults = PinSettings::default();
    assert!(defaults.rounded_corners);
    assert!(!defaults.shadow);
    assert!(!defaults.border);
}

#[test]
fn settings_missing_from_the_state_file_read_as_defaults() {
    let state: crate::store::PersistedState = serde_json::from_str("{}").unwrap();
    assert_eq!(state.pinned_screenshots, None);
    assert_eq!(
        state.pinned_screenshots.unwrap_or_default(),
        PinSettings::default()
    );
    let partial: PinSettings = serde_json::from_str(r#"{ "shadow": true }"#).unwrap();
    assert_eq!(
        partial,
        PinSettings {
            shadow: true,
            ..PinSettings::default()
        }
    );
}

#[test]
fn settings_roundtrip_through_the_state_file() {
    let state = crate::store::PersistedState {
        pinned_screenshots: Some(PinSettings {
            rounded_corners: false,
            shadow: true,
            border: true,
        }),
        ..Default::default()
    };
    let json = serde_json::to_string(&state).unwrap();
    assert!(json.contains("\"pinned_screenshots\""));
    let back: crate::store::PersistedState = serde_json::from_str(&json).unwrap();
    assert_eq!(back.pinned_screenshots, state.pinned_screenshots);
    // Nothing is written for people who never touched the section.
    let untouched = serde_json::to_string(&crate::store::PersistedState::default()).unwrap();
    assert!(!untouched.contains("pinned_screenshots"));
}

#[test]
fn opacity_stays_between_the_floor_and_solid() {
    assert!(close(clamp_opacity(2.), 1.));
    assert!(close(clamp_opacity(-1.), MIN_OPACITY));
    assert!(close(clamp_opacity(f32::NAN), 1.));
    assert!(close(opacity_after_scroll(1., 50.), 1.));
    assert!(close(opacity_after_scroll(1., -100.), 0.75));
    assert!(close(opacity_after_scroll(0.5, 100.), 0.75));
    assert!(close(opacity_after_scroll(0.15, -10_000.), MIN_OPACITY));
}

#[test]
fn zoom_stays_in_range_and_never_below_a_grabbable_size() {
    let base = (800., 600.);
    assert!(close(clamp_zoom(100., base), MAX_ZOOM));
    assert!(close(clamp_zoom(0.0001, base), MIN_ZOOM));
    assert!(close(clamp_zoom(f32::NAN, base), 1.));
    // A small image's floor is the minimum side, not the zoom floor.
    let small = (100., 60.);
    assert!(close(clamp_zoom(0.1, small), MIN_SIDE / 60.));
    let (_, height) = scaled(small, clamp_zoom(0.1, small));
    assert!(height >= MIN_SIDE);
    // An image far below the minimum side shows as large as the zoom range
    // allows, never past it.
    let tiny = (4., 4.);
    assert!(close(clamp_zoom(1., tiny), MAX_ZOOM));
}

#[test]
fn zoom_percent_rounds() {
    assert_eq!(zoom_percent(1.), 100);
    assert_eq!(zoom_percent(0.666), 67);
    assert_eq!(zoom_percent(2.5), 250);
}

#[test]
fn scroll_and_pinch_zoom_both_directions() {
    let base = (400., 300.);
    assert!(zoom_after_scroll(1., 300., base) > 1.99);
    assert!(zoom_after_scroll(1., -300., base) < 0.51);
    assert!(close(zoom_after_pinch(1., 0.1, base), 1.1));
    assert!(close(zoom_after_pinch(1., -0.5, base), 0.5));
    assert!(close(zoom_after_pinch(4.9, 1., base), MAX_ZOOM));
}

#[test]
fn a_new_pin_opens_at_its_point_size_or_fits_the_display() {
    // A Retina capture: 2 pixels per point.
    let base = point_size((1600, 1000), 2.);
    assert_eq!(base, (800., 500.));
    assert!(close(opening_zoom(base, (1440., 900.)), 1.));
    // Too big for the display: shrinks to 90% of the work area.
    let big = point_size((3000, 2000), 1.);
    let zoom = opening_zoom(big, (1440., 900.));
    let (width, height) = scaled(big, zoom);
    assert!(width <= 1440. * 0.9 + 0.5 && height <= 900. * 0.9 + 0.5);
    assert!(close(height, 810.));
    // A bad scale factor falls back to 1.
    assert_eq!(point_size((10, 20), 0.), (10., 20.));
    assert_eq!(point_size((10, 20), f32::NAN), (10., 20.));
}

#[test]
fn a_new_pin_is_centred_in_the_work_area() {
    let area = Bounds {
        origin: point(px(100.), px(25.)),
        size: size(px(1000.), px(800.)),
    };
    assert_eq!(centred(area, (200., 100.)), (500., 375.));
}

#[test]
fn arrow_keys_move_one_point_or_ten_with_shift() {
    assert_eq!(nudge((10., 10.), Arrow::Left, false), (9., 10.));
    assert_eq!(nudge((10., 10.), Arrow::Right, false), (11., 10.));
    assert_eq!(nudge((10., 10.), Arrow::Up, false), (10., 9.));
    assert_eq!(nudge((10., 10.), Arrow::Down, false), (10., 11.));
    assert_eq!(nudge((10., 10.), Arrow::Left, true), (0., 10.));
    assert_eq!(nudge((10., 10.), Arrow::Down, true), (10., 20.));
    assert_eq!(Arrow::from_key("up"), Some(Arrow::Up));
    assert_eq!(Arrow::from_key("a"), None);
}

#[test]
fn corner_drags_scale_with_the_aspect_and_hold_the_opposite_corner() {
    let base = (200., 100.);
    // Bottom-right, dragged 100 right: twice as wide.
    let zoom = zoom_after_corner_drag(1., base, Corner::BottomRight, (100., 0.));
    assert!(close(zoom, 1.5));
    // Top-left, dragged up and left by 50: the larger relative change wins
    // (height doubles before width does).
    let zoom = zoom_after_corner_drag(1., base, Corner::TopLeft, (-50., -50.));
    assert!(close(zoom, 1.5));
    // Dragging inward shrinks.
    let zoom = zoom_after_corner_drag(1., base, Corner::BottomRight, (-100., -50.));
    assert!(close(zoom, 0.5));
    // Holding the corner opposite the dragged one.
    let start = (200., 100.);
    let next = (300., 150.);
    assert_eq!(
        anchored_origin((10., 10.), start, next, Corner::BottomRight),
        (10., 10.)
    );
    assert_eq!(
        anchored_origin((10., 10.), start, next, Corner::TopLeft),
        (-90., -40.)
    );
    assert_eq!(
        anchored_origin((10., 10.), start, next, Corner::TopRight),
        (10., -40.)
    );
    assert_eq!(
        anchored_origin((10., 10.), start, next, Corner::BottomLeft),
        (-90., 10.)
    );
    assert_eq!(centred_origin((10., 10.), start, next), (-40., -15.));
}

#[test]
fn the_menu_offers_every_action_and_ticks_lock() {
    let ids: Vec<u32> = menu_rows(false).into_iter().flatten().map(|row| row.id).collect();
    let actions: Vec<MenuAction> = ids.iter().filter_map(|id| MenuAction::from_id(*id)).collect();
    assert_eq!(
        actions,
        vec![
            MenuAction::Copy,
            MenuAction::Save,
            MenuAction::OpenInEditor,
            MenuAction::Lock,
            MenuAction::Close,
        ]
    );
    let lock_checked = |locked| {
        menu_rows(locked)
            .into_iter()
            .flatten()
            .find(|row| MenuAction::from_id(row.id) == Some(MenuAction::Lock))
            .unwrap()
            .checked
    };
    assert!(!lock_checked(false));
    assert!(lock_checked(true));
    assert_eq!(MenuAction::from_id(0), None);
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("cap-pins-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_bundle_pins_its_png_and_a_png_pins_itself() {
    let dir = temp_dir("bundle");
    let bundle = dir.join("Shot.cap");
    std::fs::create_dir_all(&bundle).unwrap();
    std::fs::write(bundle.join("original.png"), b"png").unwrap();
    assert_eq!(image_path(&bundle), bundle.join("original.png"));
    assert_eq!(
        image_path(&bundle.join("original.png")),
        bundle.join("original.png")
    );
    assert_eq!(owning_bundle(&bundle.join("original.png")), Some(bundle.clone()));
    let loose = dir.join("photo.jpg");
    std::fs::write(&loose, b"jpg").unwrap();
    assert_eq!(image_path(&loose), loose);
    assert_eq!(owning_bundle(&loose), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_last_screenshot_is_the_newest_bundle() {
    let dir = temp_dir("latest");
    assert_eq!(latest_screenshot_in(&dir), None);
    let older = dir.join("A.cap");
    let newer = dir.join("B.cap");
    for bundle in [&older, &newer] {
        std::fs::create_dir_all(bundle).unwrap();
    }
    std::fs::write(older.join("original.png"), b"a").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(newer.join("original.png"), b"b").unwrap();
    // A stray file and a bundle with no image are skipped.
    std::fs::write(dir.join("notes.txt"), b"x").unwrap();
    std::fs::create_dir_all(dir.join("Empty.cap")).unwrap();
    assert_eq!(latest_screenshot_in(&dir), Some(newer.join("original.png")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hotkey_names_are_stable() {
    assert_eq!(
        HOTKEYS,
        [
            "pinImage",
            "pinLastScreenshot",
            "togglePinsVisibility",
            "closeAllPins",
        ]
    );
}

#[test]
fn harness_steps_parse() {
    assert_eq!(
        parse_steps("wait:500; zoom:1.5;opacity:0.4;nudge:right;nudge:down:fast;lock;unlock;toggle;close_all;log;bogus"),
        vec![
            HarnessStep::Wait(500),
            HarnessStep::Zoom(1.5),
            HarnessStep::Opacity(0.4),
            HarnessStep::Nudge(Arrow::Right, false),
            HarnessStep::Nudge(Arrow::Down, true),
            HarnessStep::Lock(true),
            HarnessStep::Lock(false),
            HarnessStep::Toggle,
            HarnessStep::CloseAll,
            HarnessStep::Log,
        ]
    );
}
