//! Connects the screenshot features to each other at startup: the menu and
//! shortcut slots, the capture history's Restore and Pin, and the
//! All-In-One HUD's Timer, Scrolling and Text buttons.

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;

use crate::capture_overlay::{CaptureOptions, CaptureSettings};
use crate::screenshot_entry::{self, Hook, ShotAction};

pub fn init(cx: &mut App) {
    register_entry_points(cx);
    register_history(cx);
    register_all_in_one(cx);
}

fn register_entry_points(cx: &mut App) {
    screenshot_entry::register(
        ShotAction::AllInOne,
        Hook::new(crate::all_in_one::open),
        cx,
    );
    screenshot_entry::register(
        ShotAction::PreviousArea,
        Hook {
            visible: |_| crate::capture_overlay::previous_area().is_some(),
            ..Hook::new(crate::capture_overlay::capture_previous_area)
        },
        cx,
    );
    if cfg!(any(target_os = "macos", windows)) {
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
    if crate::pinned_screenshots::SUPPORTED {
        screenshot_entry::register(
            ShotAction::PinImage,
            Hook::new(crate::pinned_screenshots::choose_and_pin),
            cx,
        );
        screenshot_entry::register_pin_capture(crate::pinned_screenshots::pin_screenshot, cx);
    }
    screenshot_entry::register(ShotAction::OpenFile, Hook::new(open_file), cx);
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
    if crate::pinned_screenshots::SUPPORTED {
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
    use crate::all_in_one::{HudMode, register_hook};
    if cfg!(any(target_os = "macos", windows)) {
        register_hook(HudMode::Timer, start_timer, cx);
    }
    if crate::scrolling_capture::supported() {
        register_hook(HudMode::Scrolling, crate::scrolling_capture::begin, cx);
    }
    if crate::text_capture::SUPPORTED {
        register_hook(
            HudMode::Text,
            |target, cx| {
                crate::text_capture::capture(
                    target,
                    crate::text_capture::LineBreaks::FromSettings,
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

/// ⌃ and ⇧ held right now, for a capture started by a menu click: ⌃ copies,
/// ⇧ leaves the background preset off. Never read for a global shortcut,
/// whose own combo often includes ⇧. Linux reports nothing held.
pub fn held_capture_options() -> CaptureOptions {
    let (control, shift) = held_control_shift();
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
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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
