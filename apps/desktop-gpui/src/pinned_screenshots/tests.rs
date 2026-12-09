use std::path::PathBuf;

use gpui::{Bounds, point, px, size};

use super::*;

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

#[test]
fn settings_default_to_rounded_with_shadow_and_border() {
    let defaults = PinSettings::default();
    assert!(defaults.rounded_corners);
    assert!(defaults.shadow);
    assert!(defaults.border);
}

#[test]
fn settings_missing_from_the_state_file_read_as_defaults() {
    let state: crate::store::PersistedState = serde_json::from_str("{}").unwrap();
    assert_eq!(state.pinned_screenshots, None);
    assert_eq!(
        state.pinned_screenshots.unwrap_or_default(),
        PinSettings::default()
    );
    let partial: PinSettings = serde_json::from_str(r#"{ "border": false }"#).unwrap();
    assert_eq!(
        partial,
        PinSettings {
            border: false,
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
    let untouched = serde_json::to_string(&crate::store::PersistedState::default()).unwrap();
    assert!(!untouched.contains("pinned_screenshots"));
}

#[test]
fn opacity_steps_per_scroll_event_down_to_the_two_preset() {
    assert!(close(clamp_opacity(2.), 1.));
    assert!(close(clamp_opacity(-1.), MIN_OPACITY));
    assert!(close(MIN_OPACITY, 0.2));
    assert!(close(clamp_opacity(f32::NAN), 1.));
    assert!(close(opacity_after_scroll(1., -3.), 0.95));
    assert!(close(opacity_after_scroll(1., -300.), 0.95));
    assert!(close(opacity_after_scroll(0.5, 1.), 0.55));
    assert!(close(opacity_after_scroll(1., 5.), 1.));
    assert!(close(opacity_after_scroll(0.22, -1.), MIN_OPACITY));
    assert!(close(opacity_after_scroll(0.6, 0.), 0.6));
}

#[test]
fn zoom_stops_at_the_minimum_size_and_the_usable_height() {
    let base = (520., 163.);
    let floor = clamp_zoom(0.01, base, 10.);
    let (w, h) = scaled(base, floor);
    assert!((w - 64.).abs() <= 1. && (h - 20.).abs() <= 1.5, "{w}x{h}");
    // The shorter side stops at 20 pt, whichever side it is.
    assert_eq!(scaled((600., 300.), clamp_zoom(0.01, (600., 300.), 10.)), (40., 20.));
    assert_eq!(scaled((200., 800.), clamp_zoom(0.01, (200., 800.), 10.)), (20., 80.));
    let max = max_zoom_for((600., 300.), 1410.);
    assert!(close(max, 4.7));
    assert!(close(clamp_zoom(9., (600., 300.), max), 4.7));
    assert!(close(clamp_zoom(f32::NAN, base, 10.), 1.));
    assert!(close(max_zoom_for((600., 0.), 1410.), MAX_ZOOM));
}

#[test]
fn zoom_keys_step_by_a_fifth() {
    assert!(close(ZOOM_STEP, 1.2));
    assert_eq!(scaled((600., 300.), ZOOM_STEP), (720., 360.));
    assert!(close(1. / ZOOM_STEP, 0.8333));
}

#[test]
fn scroll_and_pinch_zoom_both_directions() {
    let base = (400., 300.);
    assert!(zoom_after_scroll(1., 300., base, 5.) > 1.99);
    assert!(zoom_after_scroll(1., -300., base, 5.) < 0.51);
    assert!(close(zoom_after_pinch(1., 0.1, base, 5.), 1.1));
    assert!(close(zoom_after_pinch(1., -0.5, base, 5.), 0.5));
    assert!(close(zoom_after_pinch(4.9, 1., base, 3.), 3.));
}

#[test]
fn corner_drags_scale_with_the_aspect_and_hold_the_opposite_corner() {
    let base = (200., 100.);
    let zoom = zoom_after_corner_drag(1., base, Corner::BottomRight, (100., 0.), 5.);
    assert!(close(zoom, 1.5));
    let zoom = zoom_after_corner_drag(1., base, Corner::TopLeft, (-50., -50.), 5.);
    assert!(close(zoom, 1.5));
    let zoom = zoom_after_corner_drag(1., base, Corner::BottomRight, (-100., -50.), 5.);
    assert!(close(zoom, 0.5));
    let zoom = zoom_after_corner_drag(1., base, Corner::BottomRight, (-100., 0.), 5.);
    assert!(close(zoom, 0.5));
    let zoom = zoom_after_corner_drag(1., base, Corner::TopLeft, (0., 30.), 5.);
    assert!(close(zoom, 0.7));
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
fn zoom_percent_rounds() {
    assert_eq!(zoom_percent(1.), 100);
    assert_eq!(zoom_percent(0.666), 67);
    assert_eq!(zoom_percent(2.5), 250);
}

#[test]
fn a_new_pin_opens_at_its_point_size_or_fits_the_display() {
    let base = point_size((1600, 1000), 2.);
    assert_eq!(base, (800., 500.));
    assert!(close(opening_zoom(base, (1440., 900.)), 1.));
    let big = point_size((3000, 2000), 1.);
    let zoom = opening_zoom(big, (1440., 900.));
    let (width, height) = scaled(big, zoom);
    assert!(width <= 1440. * 0.9 + 0.5 && height <= 900. * 0.9 + 0.5);
    assert!(close(height, 810.));
    let narrow = (4000., 50.);
    let zoom = opening_zoom(narrow, (1440., 900.));
    assert!(scaled(narrow, zoom).0 <= 1440. * 0.9 + 0.5);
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

fn state(locked: bool, settings: PinSettings) -> MenuState {
    MenuState {
        locked,
        settings,
        shadow_option: true,
    }
}

#[test]
fn the_shadow_row_is_left_out_where_it_does_nothing() {
    let rows = menu_rows(MenuState {
        shadow_option: false,
        ..state(false, PinSettings::default())
    });
    assert!(!picked(&rows).contains(&MenuAction::Shadow));
    assert!(picked(&rows).contains(&MenuAction::Border));
}

/// Linux pins draw their own shadow: Settings and the pin's menu offer it.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_pins_offer_their_shadow() {
    const { assert!(SHADOW_SUPPORTED) };
    let rows = menu_rows(MenuState {
        shadow_option: SHADOW_SUPPORTED,
        ..state(false, PinSettings::default())
    });
    assert!(picked(&rows).contains(&MenuAction::Shadow));
}

/// The pin's frame is its image: the window around it has the shadow's
/// margin on every side, and the image is where a window of its own size
/// would put it.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_pin_window_holds_the_image_in_its_margin() {
    let image = Bounds {
        origin: point(px(120.), px(80.)),
        size: size(px(300.), px(200.)),
    };
    use super::linux_shadow;
    let margin = linux_shadow::MARGIN;
    let window = linux_shadow::outset(image, margin);
    assert_eq!(f32::from(window.origin.x), 120. - margin);
    assert_eq!(f32::from(window.size.width), 300. + 2. * margin);
    assert_eq!(linux_shadow::inset(window, margin), image);
    // The controls fit the image, not the window.
    let inner = linux_shadow::image_size(window.size, margin);
    assert_eq!(
        controls_fit((f32::from(inner.width), f32::from(inner.height))),
        controls_fit((300., 200.))
    );
}

fn picked(rows: &[MenuRow]) -> Vec<MenuAction> {
    rows.iter()
        .filter_map(|row| match row {
            MenuRow::Item { id, .. } => MenuAction::from_id(*id),
            _ => None,
        })
        .collect()
}

#[test]
fn the_menu_matches_the_reference_layout() {
    let rows = menu_rows(state(false, PinSettings::default()));
    let mut middle = vec![MenuAction::Upload];
    if crate::text_capture::SUPPORTED {
        middle.push(MenuAction::ExtractText);
    }
    let mut expected = vec![
        MenuAction::Close,
        MenuAction::OpenInEditor,
        MenuAction::Copy,
    ];
    expected.extend(middle);
    assert_eq!(
        picked(&rows)[..expected.len()],
        expected[..],
        "Upload to Cloud and Extract text follow Copy"
    );
    assert_eq!(
        picked(&rows)
            .into_iter()
            .filter(|action| !matches!(action, MenuAction::Upload | MenuAction::ExtractText))
            .collect::<Vec<_>>(),
        vec![
            MenuAction::Close,
            MenuAction::OpenInEditor,
            MenuAction::Copy,
            MenuAction::Save,
            MenuAction::Lock,
            MenuAction::Zoom(50),
            MenuAction::Zoom(100),
            MenuAction::Zoom(200),
            MenuAction::Opacity(20),
            MenuAction::Opacity(50),
            MenuAction::Opacity(100),
            MenuAction::Shadow,
            MenuAction::RoundedCorners,
            MenuAction::Border,
        ]
    );
    for row in &rows {
        if let MenuRow::Item { id, .. } = row {
            assert!(MenuAction::from_id(*id).is_some(), "{id}");
        }
    }
    assert_eq!(rows.iter().filter(|row| matches!(row, MenuRow::Header(_))).count(), 2);
    assert_eq!(MenuAction::from_id(0), None);
    assert_eq!(MenuAction::from_id(1000 + 75), None);
    assert_eq!(MenuAction::from_id(2000 + 20), Some(MenuAction::Opacity(20)));
}

/// Ctrl+W leaves pins open on Linux, so the menu does not offer it there;
/// the other keys keep their Ctrl.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_menu_does_not_offer_ctrl_w() {
    use crate::linux_menu::Entry;
    let rows = menu_rows(state(false, PinSettings::default()));
    let entries = linux_menu_entries(&rows);
    let keys_of = |action: MenuAction| {
        rows.iter()
            .zip(&entries)
            .find_map(|(row, entry)| match (row, entry) {
                (MenuRow::Item { id, .. }, Entry::Item { keys, .. })
                    if MenuAction::from_id(*id) == Some(action) =>
                {
                    Some(keys.clone())
                }
                _ => None,
            })
            .expect("the menu has the row")
    };
    assert_eq!(keys_of(MenuAction::Close), None);
    assert_eq!(keys_of(MenuAction::Copy), Some("Ctrl+C".into()));
    assert_eq!(keys_of(MenuAction::Save), Some("Ctrl+S".into()));
    assert!(
        !entries
            .iter()
            .any(|entry| matches!(entry, Entry::Item { keys: Some(keys), .. } if keys.as_ref() == "Ctrl+W"))
    );
}

#[test]
fn the_menu_shows_the_keys() {
    let key = |action: MenuAction| {
        menu_rows(state(false, PinSettings::default()))
            .into_iter()
            .find_map(|row| match row {
                MenuRow::Item { id, key, .. } if MenuAction::from_id(id) == Some(action) => key,
                _ => None,
            })
    };
    let command = |key| Some(MenuKey { key, command: true });
    let bare = |key| Some(MenuKey { key, command: false });
    assert_eq!(key(MenuAction::Close), command("w"));
    assert_eq!(key(MenuAction::OpenInEditor), command("e"));
    assert_eq!(key(MenuAction::Copy), command("c"));
    assert_eq!(key(MenuAction::Save), command("s"));
    assert_eq!(key(MenuAction::Lock), command("l"));
    assert_eq!(key(MenuAction::Zoom(100)), command("0"));
    assert_eq!(key(MenuAction::Zoom(50)), None);
    assert_eq!(key(MenuAction::Opacity(20)), bare("2"));
    assert_eq!(key(MenuAction::Opacity(50)), bare("5"));
    assert_eq!(key(MenuAction::Opacity(100)), bare("0"));
}

#[test]
fn the_menu_ticks_lock_and_the_look_toggles() {
    let checked = |rows: Vec<MenuRow>, action: MenuAction| {
        rows.into_iter().any(|row| {
            matches!(row, MenuRow::Item { id, checked: true, .. } if MenuAction::from_id(id) == Some(action))
        })
    };
    let plain = PinSettings {
        rounded_corners: false,
        shadow: false,
        border: false,
    };
    let lock_title = |locked| {
        menu_rows(state(locked, plain))
            .into_iter()
            .find_map(|row| match row {
                MenuRow::Item { id, title, checked, .. }
                    if MenuAction::from_id(id) == Some(MenuAction::Lock) =>
                {
                    Some((title, checked))
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(
        lock_title(false),
        (tr::pinned_screenshots::menu::lock().to_string(), false)
    );
    assert_eq!(
        lock_title(true),
        (tr::pinned_screenshots::menu::lock().to_string(), true)
    );
    for action in [MenuAction::Shadow, MenuAction::RoundedCorners, MenuAction::Border] {
        assert!(!checked(menu_rows(state(false, plain)), action));
        assert!(checked(menu_rows(state(false, PinSettings::default())), action));
    }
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
    let stamp = |png: PathBuf, secs: u64| {
        std::fs::write(&png, b"png").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&png)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    };
    stamp(older.join("original.png"), 2_000_000_000);
    stamp(newer.join("original.png"), 2_000_000_100);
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

#[test]
fn small_pins_drop_the_controls_that_do_not_fit() {
    let all = controls_fit((600., 300.));
    assert_eq!(
        all,
        ControlsFit {
            buttons: true,
            badge: true,
            handle: true,
        }
    );
    let floor = controls_fit((64., 20.));
    assert_eq!(
        floor,
        ControlsFit {
            buttons: false,
            badge: false,
            handle: false,
        }
    );
    let short = controls_fit((300., 50.));
    assert!(short.buttons && short.badge && !short.handle);
    let narrow = controls_fit((70., 200.));
    assert!(narrow.buttons && !narrow.badge && !narrow.handle);
}

/// Done after a crop in the editor: the pin takes the cropped image's size,
/// at the zoom it had.
#[test]
fn a_cropped_edit_resizes_the_pin() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.png");
    let edited = dir.path().join("edited.png");
    image::RgbaImage::new(400, 300).save(&original).unwrap();
    image::RgbaImage::new(200, 100).save(&edited).unwrap();
    let before = image_base(&original, 2.).unwrap();
    let after = image_base(&edited, 2.).unwrap();
    assert_eq!(before, (200., 150.));
    assert_eq!(after, (100., 50.));
    assert_eq!(scaled(after, 1.5), (150., 75.));
    assert!(image_base(&dir.path().join("missing.png"), 2.).is_none());
}

fn close_to(actual: [f32; 3], expected: [f32; 3], tolerance: f32) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| (actual - expected).abs() <= tolerance)
}

#[test]
fn control_fill_is_neutral_until_the_image_is_read_and_over_neutral_images() {
    assert_eq!(tint::fill(None), tint::fill(Some([255.; 3])));
    assert_eq!(tint::target([247.5, 246.4, 243.2]), tint::BASE);
    assert_eq!(tint::target([128.; 3]), tint::BASE);
    assert_eq!(tint::target([0.; 3]), tint::BASE);
}

#[test]
fn control_fill_keeps_the_image_hue_over_saturated_images() {
    // The reference's measured fills over solid red, green and yellow pins,
    // converted from its display space to sRGB.
    for (image, reference) in [
        ([229., 57., 53.], [228.5, 205.2, 204.6]),
        ([67., 160., 71.], [199.5, 225.1, 203.7]),
        ([253., 216., 53.], [222.3, 224.1, 201.9]),
    ] {
        let fill = tint::target(image);
        // Within 5 levels a channel (ΔE2000 under 1.5 for all three).
        assert!(close_to(fill, reference, 5.), "{image:?} gave {fill:?}");
    }
    // Over yellow the fill is cream: blue is the weak channel, never red or
    // green (no turn toward pink).
    let cream = tint::target([253., 216., 53.]);
    assert!(cream[2] < cream[0] - 15. && cream[2] < cream[1] - 15.);
    assert!((cream[0] - cream[1]).abs() < 3.);
}

#[test]
fn control_fill_tint_grows_with_saturation() {
    let pale = tint::target([250., 235., 235.]);
    let strong = tint::target([250., 60., 60.]);
    assert!(tint::BASE[1] - pale[1] < tint::BASE[1] - strong[1]);
    assert!(strong.iter().all(|value| (200. ..=230.).contains(value)));
}

#[test]
fn backdrop_averages_the_area_around_a_point() {
    // 100 x 40 px: white on the left half, red on the right, and one
    // transparent column that counts as white.
    let (width, height) = (100, 40);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for _ in 0..height {
        for x in 0..width {
            pixels.extend_from_slice(match x {
                0 => &[0, 0, 0, 0],
                x if x < 50 => &[255, 255, 255, 255],
                _ => &[200, 0, 0, 255],
            });
        }
    }
    let backdrop = tint::Backdrop::from_rgba(width, height, &pixels);
    // Drawn at twice the image's size: the 20 pt half-area is 10 px.
    let pin = (200., 80.);
    assert!(close_to(backdrop.mean((50., 40.), pin), [255.; 3], 0.01));
    assert!(close_to(
        backdrop.mean((150., 40.), pin),
        [200., 0., 0.],
        0.01
    ));
    assert!(close_to(
        backdrop.mean((100., 40.), pin),
        [227.5, 127.5, 127.5],
        0.01
    ));
    assert!(close_to(backdrop.mean((0., 0.), pin), [255.; 3], 0.01));
}

#[test]
fn the_bar_sits_centred_above_the_pin_or_below_it_at_the_top() {
    let area = (0., 25., 1920., 1030.);
    // Room above: centred, 6 pt over the pin's top edge.
    let (x, y) = bar::bar_origin((660., 360., 600., 300.), 340., area);
    assert_eq!((x, y), (790., 360. - bar::BAR_GAP - bar::BAR_HEIGHT));
    // No room above: below the pin instead, still outside the image.
    let (_, y) = bar::bar_origin((660., 40., 600., 300.), 340., area);
    assert_eq!(y, 40. + 300. + bar::BAR_GAP);
    // A pin at the screen's edge keeps its bar on the display.
    let (x, _) = bar::bar_origin((-200., 400., 300., 200.), 340., area);
    assert_eq!(x, 0.);
    let (x, _) = bar::bar_origin((1800., 400., 300., 200.), 340., area);
    assert_eq!(x, 1920. - 340.);
    // No room above or below (a pin filling the display's height): inside
    // the pin's top edge, on the display.
    let (_, y) = bar::bar_origin((660., 25., 600., 1030.), 340., area);
    assert_eq!(y, 25. + bar::BAR_GAP);
    // A pin taller than the display and starting above it: still on screen.
    let (_, y) = bar::bar_origin((660., -300., 600., 1600.), 340., area);
    assert_eq!(y, 25. + bar::BAR_GAP);
    let (_, y) = bar::bar_origin((660., 900., 600., 1600.), 340., area);
    assert!(y >= 25. && y + bar::BAR_HEIGHT <= 25. + 1030.);
}

#[test]
fn the_bar_follows_its_pin_onto_another_display() {
    let main = ((0., 0., 1920., 1080.), (0., 25., 1920., 1055.));
    let right = ((1920., 0., 1920., 1080.), (1920., 0., 1920., 1080.));
    let above = ((120., -1080., 1920., 1080.), (120., -1080., 1920., 1080.));
    let displays = [main, right, above];
    // Centre on the right display: its area.
    assert_eq!(bar::display_area((2400., 300., 600., 300.), &displays), Some(right.1));
    // Centre on the display above (negative origin).
    assert_eq!(bar::display_area((400., -900., 600., 300.), &displays), Some(above.1));
    // Still on main.
    assert_eq!(bar::display_area((660., 405., 600., 300.), &displays), Some(main.1));
    // Centre off every display: the one it overlaps most (380 x 80 on the
    // right one against 220 x 80 on main).
    assert_eq!(bar::display_area((1700., 1000., 600., 300.), &displays), Some(right.1));
    // Nowhere near a display.
    assert_eq!(bar::display_area((9000., 9000., 10., 10.), &displays), None);
    // The bar then sits on that display.
    let area = bar::display_area((2400., 300., 600., 300.), &displays).unwrap();
    let (x, _) = bar::bar_origin((2400., 300., 600., 300.), 380., area);
    assert!(x >= 1920.);
}

#[test]
fn the_bar_slider_spans_the_pin_opacity_range() {
    assert!(close(bar::opacity_fraction(1.), 1.));
    assert!(close(bar::opacity_fraction(MIN_OPACITY), 0.));
    assert!(close(bar::opacity_fraction(0.05), 0.));
    for fraction in [0., 0.25, 0.5, 1.] {
        assert!(close(bar::opacity_fraction(bar::opacity_at(fraction)), fraction));
    }
    assert!(close(bar::opacity_at(2.), 1.));
}

#[cfg(target_os = "macos")]
#[test]
fn pins_sit_over_the_menu_bar_under_menus_and_the_picker() {
    const MAIN_MENU_LEVEL: isize = 24;
    const POP_UP_MENU_LEVEL: isize = 101;
    let pin = pin_level();
    assert!(pin > MAIN_MENU_LEVEL);
    assert!(pin < POP_UP_MENU_LEVEL);
    assert!(pin < platform::target_overlay_level());
    assert!(pin < platform::screenshot_picker_level());
}

#[cfg(target_os = "linux")]
#[test]
fn pin_layer_is_placed_from_the_display_edge_not_below_bars() {
    let display = Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)));
    let bounds = Bounds::new(point(px(810.), px(440.)), size(px(300.), px(200.)));
    let WindowKind::LayerShell(options) = wayland_layer_kind(bounds, display) else {
        panic!("the pin is not a layer-shell surface");
    };
    assert_eq!(options.exclusive_zone, Some(px(-1.)));
    assert_eq!(options.margin, Some((px(440.), px(0.), px(0.), px(810.))));
}

#[cfg(target_os = "linux")]
#[test]
fn pins_offer_the_drag_out_handle_on_linux() {
    assert!(DRAG_OUT_SUPPORTED);
}
