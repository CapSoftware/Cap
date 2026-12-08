//! Connects the screenshot features to each other at startup: the menu and
//! shortcut slots, the capture history's Restore and Pin, and the
//! All-In-One HUD's Timer, Scrolling and Text buttons.

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;

use crate::capture_overlay::{CaptureOptions, CaptureSettings};
use crate::screenshot_entry::{self, Hook, ShotAction};

pub(crate) const AFTER_CAPTURE_SETTINGS_PAGE: crate::settings_window::Page =
    crate::settings_window::Page::ScreenshotSettings;

pub fn init(cx: &mut App) {
    register_entry_points(cx);
    register_history(cx);
    register_all_in_one(cx);
    register_card_hooks(cx);
    register_main_window(cx);
    if crate::pinned_screenshots::available() {
        crate::pinned_screenshots::register_save_as(save_as_defaults, cx);
    }
}

/// The main window's screenshot mode: Scrolling, Text and Timer fill the
/// second tile row, with the after-capture summary and its rows below.
/// Only where all three run; otherwise screenshot mode keeps three tiles.
fn register_main_window(cx: &mut App) {
    use crate::main_window::{
        AfterStep, FreezeHook, ScreenshotModeHooks, ScreenshotTileHook, register_screenshot_mode,
    };
    let tiles = [
        ShotAction::Scrolling,
        ShotAction::Text,
        ShotAction::SelfTimer,
    ];
    if !tiles
        .iter()
        .all(|action| screenshot_entry::available(*action, cx))
    {
        return;
    }
    register_screenshot_mode(
        ScreenshotModeHooks {
            tiles: [
                ScreenshotTileHook {
                    run: |cx| screenshot_entry::run(ShotAction::Scrolling, cx),
                    store_key: ShotAction::Scrolling.store_key(),
                },
                ScreenshotTileHook {
                    run: |cx| screenshot_entry::run(ShotAction::Text, cx),
                    store_key: ShotAction::Text.store_key(),
                },
                ScreenshotTileHook {
                    run: |cx| screenshot_entry::run(ShotAction::SelfTimer, cx),
                    store_key: ShotAction::SelfTimer.store_key(),
                },
            ],
            after_capture: || {
                use crate::screenshot_card::settings::{Action, Settings};
                let after = Settings::load().after;
                [
                    (Action::ShowCard, AfterStep::ShowCard),
                    (Action::Copy, AfterStep::Copy),
                    (Action::Save, AfterStep::Save),
                    (Action::Upload, AfterStep::Upload),
                    (Action::OpenEditor, AfterStep::OpenEditor),
                    (Action::Pin, AfterStep::Pin),
                ]
                .into_iter()
                .filter(|(action, _)| action.available() && after.get(*action))
                .map(|(_, step)| step)
                .collect()
            },
            open_after_capture_settings: |cx| {
                crate::app_windows::open_settings(AFTER_CAPTURE_SETTINGS_PAGE, cx)
            },
            freeze: crate::capture_overlay::freeze_supported().then_some(FreezeHook {
                // The user's choice: a desktop without a compositor freezes
                // anyway, which the toggle does not claim.
                get: || CaptureSettings::load().freeze,
                set: crate::capture_overlay::set_freeze,
            }),
            open_recent: |cx| screenshot_entry::run(ShotAction::CaptureHistory, cx),
        },
        cx,
    );
}

/// Reset All Warning Dialogs: every screenshot confirm with a "Don't ask"
/// box asks again. Closing all cards no longer asks, so History's remove is
/// the only one.
pub fn reset_warning_dialogs() -> bool {
    crate::capture_history::reset_warning_dialogs()
}

/// Where Save As starts and the name it suggests for a capture's bundle:
/// the export folder and the output settings' file-name template. The card
/// and the pin both use it.
fn save_as_defaults(bundle: &std::path::Path) -> (std::path::PathBuf, String) {
    let settings = crate::screenshot_output::OutputSettings::load();
    let info = crate::screenshot_output::CaptureInfo::load(bundle);
    let name = format!(
        "{}.{}",
        crate::screenshot_output::template_stem(&settings, &info),
        settings.file_format.extension()
    );
    (settings.export_dir(), name)
}

/// What the card borrows from the other features: Capture Text for Extract
/// text, the output settings for Save As, and History for Restore Last.
fn register_card_hooks(cx: &mut App) {
    crate::screenshot_card::register_hooks(
        crate::screenshot_card::Hooks {
            extract_text: crate::text_capture::SUPPORTED
                .then_some(crate::text_capture::recognize_file as fn(_, &mut App)),
            save_as: Some(save_as_defaults),
            history_off: Some(|| {
                (crate::capture_history::keep() == crate::capture_history::Keep::Never)
                    .then(crate::capture_history::disabled_message)
            }),
            latest_capture: Some(|| match crate::capture_history::latest_restorable() {
                crate::capture_history::Restorable::Disabled => {
                    crate::screenshot_card::LatestCapture::Disabled(
                        crate::capture_history::disabled_message(),
                    )
                }
                crate::capture_history::Restorable::Empty => {
                    crate::screenshot_card::LatestCapture::Empty
                }
                crate::capture_history::Restorable::Item(item) => {
                    crate::screenshot_card::LatestCapture::Item(Box::new(move |cx| {
                        crate::capture_history::restore(&item, cx)
                    }))
                }
            }),
        },
        cx,
    );
    // Recent Captures' Get link (L): a screenshot goes to its card for the
    // one-click upload with the ring; recordings keep their own share paths.
    crate::capture_history::set_link_handler(
        |item, cx| match item.kind {
            crate::capture_history::Kind::Screenshot => {
                crate::screenshot_card::get_link(item.path.clone(), cx)
            }
            crate::capture_history::Kind::Studio => {
                crate::recordings_overlay::share_recording_from(item.bundle.clone(), cx)
            }
            crate::capture_history::Kind::Instant => {
                crate::tray::open_previous_item(item.bundle.clone(), cx)
            }
        },
        cx,
    );
    crate::screenshot_card::resume_link_updates(cx);
}

/// The editor's Done: an open card and any open pin of the capture show
/// the edit. Registered as the editor's card hook in `main.rs`.
pub fn editor_done(original: &std::path::Path, edited: &std::path::Path, cx: &mut App) {
    crate::screenshot_card::edited(original, edited, cx);
    crate::pinned_screenshots::edited(original, edited, cx);
    // The Library window, the main window and Settings lists, and the tray
    // rows list the capture again, so their pictures become the edit. Done
    // runs inside the editor window's update: the others update after it.
    cx.defer(crate::app_windows::refresh_screenshot_surfaces);
}

fn register_entry_points(cx: &mut App) {
    screenshot_entry::register(ShotAction::AllInOne, Hook::new(crate::all_in_one::open), cx);
    screenshot_entry::register(
        ShotAction::PreviousArea,
        Hook {
            visible: |_| crate::capture_overlay::previous_area().is_some(),
            ..Hook::new(crate::capture_overlay::capture_previous_area)
        },
        cx,
    );
    if crate::capture_overlay::self_timer_supported() {
        screenshot_entry::register(
            ShotAction::SelfTimer,
            Hook::new(crate::capture_overlay::start_self_timer),
            cx,
        );
    }
    if crate::scrolling_capture::supported() {
        screenshot_entry::register(
            ShotAction::Scrolling,
            Hook::new(crate::scrolling_capture::start),
            cx,
        );
    }
    if crate::text_capture::SUPPORTED {
        screenshot_entry::register(
            ShotAction::Text,
            Hook::new(|cx| {
                crate::text_capture::start(crate::text_capture::LineBreaks::FromSettings, cx)
            }),
            cx,
        );
    }
    if crate::desktop_icons::SUPPORTED {
        screenshot_entry::register(
            ShotAction::ToggleDesktopIcons,
            Hook {
                active: crate::desktop_icons::hidden_by_user,
                ..Hook::new(crate::desktop_icons::toggle)
            },
            cx,
        );
    }
    if crate::pinned_screenshots::available() {
        screenshot_entry::register(
            ShotAction::PinImage,
            Hook::new(crate::pinned_screenshots::choose_and_pin),
            cx,
        );
        screenshot_entry::register_pin_capture(crate::pinned_screenshots::pin_screenshot, cx);
    }
    screenshot_entry::register(ShotAction::OpenFile, Hook::new(open_file), cx);
    screenshot_entry::register(
        ShotAction::OpenFromClipboard,
        Hook::new(open_from_clipboard),
        cx,
    );
    screenshot_entry::register(ShotAction::AnnotateLast, Hook::new(annotate_last), cx);
    // The card's Quick Access Overlay slots, unbound by default.
    for (action, overlay) in [
        (
            ShotAction::ToggleOverlays,
            crate::screenshot_card::OverlayAction::Toggle,
        ),
        (
            ShotAction::SaveAllOverlays,
            crate::screenshot_card::OverlayAction::SaveAll,
        ),
        (
            ShotAction::CloseAllOverlays,
            crate::screenshot_card::OverlayAction::CloseAll,
        ),
    ] {
        screenshot_entry::register(action, Hook::new(overlay.run()), cx);
    }
    screenshot_entry::register(
        ShotAction::CaptureHistory,
        Hook::new(crate::capture_history::toggle),
        cx,
    );
    screenshot_entry::register(
        ShotAction::RestoreLastCapture,
        Hook::new(crate::screenshot_card::restore_last),
        cx,
    );
}

fn register_history(cx: &mut App) {
    crate::capture_history::set_restore_handler(
        |item, cx| match item.kind {
            crate::capture_history::Kind::Screenshot => {
                crate::screenshot_card::restore(item.path.clone(), cx)
            }
            crate::capture_history::Kind::Studio => {
                crate::recordings_overlay::show_studio_recording(item.bundle.clone(), cx)
            }
            crate::capture_history::Kind::Instant => {
                crate::tray::open_previous_item(item.bundle.clone(), cx)
            }
        },
        cx,
    );
    if crate::pinned_screenshots::available() {
        crate::capture_history::set_pin_handler(
            |item, cx| {
                if item.kind == crate::capture_history::Kind::Screenshot {
                    crate::pinned_screenshots::pin_screenshot(item.path.clone(), cx);
                }
            },
            cx,
        );
    }
}

fn register_all_in_one(cx: &mut App) {
    use crate::all_in_one::{HudMode, register_hook, register_text_hook};
    if crate::capture_overlay::self_timer_supported() {
        register_hook(HudMode::Timer, start_timer, cx);
    }
    if crate::scrolling_capture::supported() {
        register_hook(HudMode::Scrolling, crate::scrolling_capture::begin, cx);
    }
    if crate::text_capture::SUPPORTED {
        register_text_hook(
            |target, frozen, cx| {
                crate::text_capture::capture(
                    target,
                    crate::text_capture::LineBreaks::FromSettings,
                    frozen,
                    cx,
                )
            },
            cx,
        );
    }
}

/// The HUD's Timer: the self-timer countdown on the HUD's selection, or on
/// its whole display when nothing is selected.
fn start_timer(target: ScreenCaptureTarget, cx: &mut App) {
    let Some((display, region)) = timer_region(&target) else {
        tracing::warn!(kind = target.kind_str(), "no region for the self-timer");
        return;
    };
    let options = CaptureOptions {
        cursor: Some(true),
        remember_area: matches!(target, ScreenCaptureTarget::Area { .. }),
        ..CaptureOptions::default()
    };
    let seconds = CaptureSettings::load().timer_seconds;
    crate::capture_overlay::start_countdown(target, options, display, region, seconds, cx);
}

fn timer_region(
    target: &ScreenCaptureTarget,
) -> Option<(scap_targets::DisplayId, (f32, f32, f32, f32))> {
    match target {
        ScreenCaptureTarget::Area { screen, bounds } => Some((
            screen.clone(),
            (
                bounds.position().x() as f32,
                bounds.position().y() as f32,
                bounds.size().width() as f32,
                bounds.size().height() as f32,
            ),
        )),
        ScreenCaptureTarget::Display { id } => {
            let size = scap_targets::Display::from_id(id)?.logical_size()?;
            Some((
                id.clone(),
                (0., 0., size.width() as f32, size.height() as f32),
            ))
        }
        _ => None,
    }
}

/// The keys held when the last menu item fired, and when.
static CLICK_KEYS: std::sync::Mutex<Option<(std::time::Instant, bool, bool)>> =
    std::sync::Mutex::new(None);

/// Called the moment a menu item fires, before the click is handled: a
/// key let go right after the click still counts.
pub fn note_click_keys() {
    let (control, shift) = held_control_shift();
    if let Ok(mut keys) = CLICK_KEYS.lock() {
        *keys = Some((std::time::Instant::now(), control, shift));
    }
}

/// ⌃ and ⇧ held with the menu click, for a capture it starts: ⌃ copies, ⇧
/// leaves the background preset off. Falls back to the keys held now when
/// no click was noted. Never read for a global shortcut, whose own combo
/// often includes ⇧. Linux reports nothing held.
pub fn held_capture_options() -> CaptureOptions {
    let noted = CLICK_KEYS
        .lock()
        .ok()
        .and_then(|mut keys| keys.take())
        .filter(|(at, _, _)| at.elapsed() < std::time::Duration::from_secs(2))
        .map(|(_, control, shift)| (control, shift));
    let (control, shift) = noted.unwrap_or_else(held_control_shift);
    CaptureOptions::from_modifiers(&gpui::Modifiers {
        control,
        shift,
        ..gpui::Modifiers::default()
    })
}

fn held_control_shift() -> (bool, bool) {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceFlagsState(state: i32) -> u64;
        }
        // `kCGEventSourceStateCombinedSessionState`; the control and shift
        // masks.
        let flags = unsafe { CGEventSourceFlagsState(0) };
        (flags & 0x0004_0000 != 0, flags & 0x0002_0000 != 0)
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_SHIFT,
        };
        let down = |key: u16| {
            let state = unsafe { GetAsyncKeyState(i32::from(key)) };
            (state as u16) & 0x8000 != 0
        };
        (down(VK_CONTROL), down(VK_SHIFT))
    }
    #[cfg(target_os = "linux")]
    {
        crate::x11_query::held().map_or((false, false), |held| (held.control, held.shift))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        (false, false)
    }
}

/// The menu's Open...: choose an image; it is imported as a screenshot and
/// opens in the editor once its bundle is written.
fn open_file(cx: &mut App) {
    cx.spawn(async move |cx| {
        let Some(path) = crate::import::pick_import_file(
            &[(
                crate::i18n::tr::import::filter::image(),
                crate::import::IMAGE_IMPORT_EXTENSIONS,
            )],
            cx,
        )
        .await
        else {
            return;
        };
        cx.update(|cx| crate::import::import_image_from_path(path, cx));
    })
    .detach();
}

/// Open From Clipboard: the clipboard's image becomes a new screenshot and
/// opens in the editor, the way Open File imports a file. Without an image
/// nothing happens.
fn open_from_clipboard(cx: &mut App) {
    let Some(image) = clipboard_image(cx.read_from_clipboard()) else {
        tracing::info!("no image on the clipboard to open");
        return;
    };
    cx.spawn(async move |cx| {
        let written = cx
            .background_executor()
            .spawn(async move { write_clipboard_png(&image) })
            .await;
        match written {
            Ok(path) => {
                cx.update(|cx| crate::import::import_image_from_path(path, cx));
            }
            Err(error) => tracing::warn!(%error, "could not open the clipboard image"),
        }
    })
    .detach();
}

/// The first image on the clipboard that decodes.
fn clipboard_image(item: Option<gpui::ClipboardItem>) -> Option<image::DynamicImage> {
    item?.entries().iter().find_map(|entry| match entry {
        gpui::ClipboardEntry::Image(image) => image::load_from_memory(&image.bytes).ok(),
        _ => None,
    })
}

/// A PNG of `image` in its own temporary folder, named so the imported
/// screenshot reads "Clipboard <date>".
fn write_clipboard_png(image: &image::DynamicImage) -> anyhow::Result<std::path::PathBuf> {
    let dir = tempfile::Builder::new()
        .prefix("cap-clipboard-")
        .tempdir()?
        .keep();
    let path = dir.join("Clipboard.png");
    image.save_with_format(&path, image::ImageFormat::Png)?;
    Ok(path)
}

/// Annotate Last Screenshot: the newest screenshot in the library, the list
/// the capture history shows, opens in the editor.
fn annotate_last(cx: &mut App) {
    cx.spawn(async move |cx| {
        let last = cx
            .background_executor()
            .spawn(async {
                crate::library::list_screenshots_limited(1)
                    .into_iter()
                    .next()
            })
            .await;
        match last {
            Some(item) => {
                cx.update(|cx| crate::app_windows::open_screenshot_editor(item.bundle, cx));
            }
            None => tracing::info!("no screenshot to annotate"),
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_as_starts_where_save_writes() {
        let bundle = tempfile::tempdir().unwrap();
        let settings = crate::screenshot_output::OutputSettings::load();
        let (dir, name) = save_as_defaults(bundle.path());
        assert_eq!(dir, settings.export_dir());
        assert!(
            name.ends_with(&format!(".{}", settings.file_format.extension())),
            "{name}"
        );
        assert!(name.len() > settings.file_format.extension().len() + 1);
    }

    #[test]
    fn open_from_clipboard_takes_only_an_image() {
        assert!(clipboard_image(None).is_none());
        assert!(clipboard_image(Some(gpui::ClipboardItem::new_string("hello".into()))).is_none());
        let mut png = Vec::new();
        image::DynamicImage::new_rgba8(3, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let item = gpui::ClipboardItem {
            entries: vec![gpui::ClipboardEntry::Image(gpui::Image::from_bytes(
                gpui::ImageFormat::Png,
                png,
            ))],
        };
        let image = clipboard_image(Some(item)).expect("the image");
        assert_eq!((image.width(), image.height()), (3, 2));
        let path = write_clipboard_png(&image).unwrap();
        assert_eq!(path.file_name().unwrap(), "Clipboard.png");
        assert_eq!(image::open(&path).unwrap().width(), 3);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[gpui::test]
    fn the_annotate_slots_are_wired(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            register_entry_points(cx);
            for action in [
                ShotAction::OpenFile,
                ShotAction::OpenFromClipboard,
                ShotAction::AnnotateLast,
            ] {
                assert!(screenshot_entry::available(action, cx), "{action:?}");
            }
        });
    }

    /// The keys noted when the menu item fired win over the keys held when
    /// the capture starts, once.
    #[test]
    fn a_menu_capture_uses_the_keys_held_at_the_click() {
        *CLICK_KEYS.lock().unwrap() = Some((std::time::Instant::now(), true, true));
        let options = held_capture_options();
        assert!(options.copy_to_clipboard && options.skip_preset);
        assert!(CLICK_KEYS.lock().unwrap().is_none(), "used once");

        let five_seconds_ago = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(5))
            .expect("the clock is at least five seconds past its origin");
        *CLICK_KEYS.lock().unwrap() = Some((five_seconds_ago, true, true));
        let stale = held_capture_options();
        let (control, shift) = held_control_shift();
        assert_eq!(stale.copy_to_clipboard, control, "a stale note is ignored");
        assert_eq!(stale.skip_preset, shift);
    }
}
