//! Screenshot capture -- `take_screenshot` (`recording.rs:2852-3057` in the
//! Tauri app), the path Screenshot mode takes instead of the recording
//! actors.
//!
//! The Tauri command hides the picker overlays, waits 150ms for the fade,
//! captures through `cap_recording::screenshot::capture_screenshot`, and
//! writes the same bundle shape image import writes: `<app data>/screenshots/
//! {name}.cap/` holding `original.png`, a Studio `SingleSegment` meta whose
//! display track is the PNG at `fps: 0`, and a project config whose
//! background is transparent white with no shadow (`recording.rs:2963-2985`).
//! Known deviation from that command: no native notification.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::{App, Context, Window};

use crate::app_windows;
use crate::capture_overlay::{CaptureOptions, FrozenCrop};
use capture::Screenshot;
pub use hdr::{hdr_capture_supported, hdr_original_path};

mod capture;
mod hdr;

pub fn save_original<V: 'static>(
    src: PathBuf,
    name: String,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    cx.spawn_in(window, async move |this, cx| {
        let extension = src
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("png");
        let Some(dest) = crate::platform::save_file_panel_async(
            &crate::editor_export::export_file_name(&name, extension),
            &[extension],
            cx,
        )
        .await
        else {
            return;
        };
        if this.update_in(cx, |_, _, _| ()).is_err() {
            return;
        }
        let saved = cx
            .background_executor()
            .spawn(async move { save_original_to_path(&src, &dest) })
            .await;
        if let Err(error) = saved {
            tracing::error!("saving screenshot failed: {error}");
            crate::platform::alert_dialog(crate::i18n::tr::common::save(), &error.to_string());
        }
    })
    .detach();
}

fn save_original_to_path(src: &Path, dest: &Path) -> std::io::Result<()> {
    let bundle = src.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    if !src.symlink_metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    if src == dest || (dest.try_exists()? && crate::automation::is_same_file(src, dest)?) {
        return Ok(());
    }
    crate::library::check_screenshot_destination(bundle, dest)?;
    crate::library::copy_file_to_path(src, dest)
}

#[cfg(target_os = "linux")]
pub(crate) use cap_recording::screenshot::CAPTURE_VISIBILITY;

#[derive(Default)]
struct PendingScreenshots(Rc<()>);

impl gpui::Global for PendingScreenshots {}

fn begin_screenshot(cx: &mut App) -> Rc<()> {
    Rc::clone(&cx.default_global::<PendingScreenshots>().0)
}

pub(crate) fn in_flight(cx: &App) -> bool {
    cx.try_global::<PendingScreenshots>()
        .is_some_and(|pending| Rc::strong_count(&pending.0) > 1)
}

pub fn take_screenshot(target: ScreenCaptureTarget, cx: &mut App) {
    take_screenshot_with(target, CaptureOptions::default(), cx);
}

/// A window screenshot on Wayland: the desktop's window picker (the
/// ScreenCast portal) chooses the window once the capture starts.
#[cfg(target_os = "linux")]
pub(crate) fn take_wayland_window_screenshot(cx: &mut App) {
    let Some(window) = scap_targets::Window::list().into_iter().next() else {
        tracing::error!("screenshot capture failed: no Wayland session to pick a window in");
        return;
    };
    tracing::info!("window screenshot through the desktop's window picker");
    let turn = app_windows::CaptureTurn::begin_wait(cx);
    cx.defer(move |cx| {
        turn.resume(cx, |cx| {
            take_screenshot(ScreenCaptureTarget::Window { id: window.id() }, cx);
        });
    });
}

/// [`take_screenshot`] with what this one capture adds: the keys held, a
/// frozen frame to cut it from, the cursor.
pub fn take_screenshot_with(target: ScreenCaptureTarget, options: CaptureOptions, cx: &mut App) {
    #[cfg(target_os = "linux")]
    if CAPTURE_VISIBILITY.try_read().is_err() {
        return;
    }
    // The last try's failure notice would be in this one.
    #[cfg(target_os = "linux")]
    crate::text_capture::close_capture_failed(cx);
    if crate::scrolling_capture::claim(&target, cx) {
        return;
    }
    if matches!(
        target,
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
    ) {
        // `capture_screenshot` rejects it too; failing here keeps the pickers
        // up instead of tearing them down for nothing.
        tracing::error!(kind = target.kind_str(), "not a screenshot target");
        return;
    }
    if let Some(line_breaks) = crate::text_capture::take_pending() {
        crate::text_capture::capture(target, line_breaks, options.frozen, cx);
        return;
    }
    tracing::info!(kind = target.kind_str(), "taking a screenshot");
    tracing::debug!(?target, "screenshot target");
    let (after, armed_for) = crate::screenshot_entry::take_armed();
    #[cfg(not(target_os = "linux"))]
    let _ = armed_for;
    // Read now, while the keys that picked the window are still down.
    let window_shot = window_shot_plan(&target, options.desktop);

    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal()
        && matches!(
            target,
            ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. }
        )
        && !WAYLAND_SCREENSHOTS_ALLOWED.load(std::sync::atomic::Ordering::Acquire)
    {
        // Asked while the picker still has focus: GNOME Shell shows the
        // permission question only for the focused app, and the capture below
        // hides the picker first.
        let turn = app_windows::CaptureTurn::begin_wait(cx);
        let request = gpui_tokio::Tokio::spawn_result(
            cx,
            cap_recording::screenshot::request_wayland_screenshot_permission(),
        );
        let pending = begin_screenshot(cx);
        cx.spawn(async move |cx| {
            let _pending = pending;
            let answer = request.await;
            cx.update(|cx| {
                turn.resume(cx, |cx| match answer {
                    Ok(()) => {
                        wayland_screenshots_allowed();
                        tracing::info!("the desktop allows Cap's screenshots");
                        capture(target, after, options, window_shot, cx);
                    }
                    Err(error) => {
                        crate::screenshot_entry::rearm(after, armed_for);
                        tracing::error!("screenshot capture failed: {error:#}");
                        if !portal_cancelled(&error) {
                            crate::text_capture::show_capture_failed(false, cx);
                        }
                    }
                });
            });
        })
        .detach();
        return;
    }
    capture(target, after, options, window_shot, cx);
}

#[derive(Clone)]
struct WindowShotPlan {
    settings: crate::window_shot::Settings,
    wallpaper: crate::capture_wallpaper::Source,
}

fn window_shot_plan(target: &ScreenCaptureTarget, desktop: bool) -> Option<WindowShotPlan> {
    (desktop || matches!(target, ScreenCaptureTarget::Window { .. })).then(|| WindowShotPlan {
        settings: crate::window_shot::Settings::load()
            .with_modifiers(crate::window_shot::held_keys()),
        wallpaper: crate::capture_wallpaper::Settings::load().source,
    })
}

/// Set once the screenshot portal has answered a request: the permission it
/// may have asked for is granted for the rest of the session.
#[cfg(target_os = "linux")]
static WAYLAND_SCREENSHOTS_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
static WAYLAND_RECORDING_BACKDROP_DECLINED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "linux")]
pub(crate) fn can_grab_picker_backdrop() -> bool {
    WAYLAND_SCREENSHOTS_ALLOWED.load(std::sync::atomic::Ordering::Acquire)
}

#[cfg(target_os = "linux")]
fn should_request_picker_permission(
    recording_mode: crate::main_window::Mode,
    mode: crate::main_window::TargetType,
    allowed: bool,
    recording_declined: bool,
    needs_still: bool,
) -> bool {
    if allowed
        || !needs_still
        || !matches!(
            mode,
            crate::main_window::TargetType::Area
                | crate::main_window::TargetType::Display
                | crate::main_window::TargetType::Window
        )
    {
        return false;
    }
    recording_mode == crate::main_window::Mode::Screenshot || !recording_declined
}

#[cfg(target_os = "linux")]
pub(crate) fn permission_for_picker(request: app_windows::OverlayRequest, cx: &mut App) -> bool {
    let reopen = request.clone();
    permission_for_picker_with(
        request,
        move |cx| app_windows::open_target_overlays(reopen, cx),
        cx,
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn permission_for_picker_with(
    request: app_windows::OverlayRequest,
    reopen: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) -> bool {
    if !should_request_picker_permission(
        request.recording_mode,
        request.mode,
        can_grab_picker_backdrop(),
        WAYLAND_RECORDING_BACKDROP_DECLINED.load(std::sync::atomic::Ordering::Acquire),
        crate::capture_overlay::stills_under_gnome_picker(),
    ) || !cx.global::<app_windows::AppWindows>().overlays.is_empty()
        || crate::session::RecordingSession::global(cx).read(cx).phase
            != crate::session::Phase::Idle
    {
        return false;
    }
    // The picker needs a still before it covers the desktop. The 1.5 s frame
    // budget cannot include the time a person spends granting permission.
    let turn = app_windows::CaptureTurn::begin_wait(cx);
    let permission = gpui_tokio::Tokio::spawn_result(
        cx,
        cap_recording::screenshot::request_wayland_screenshot_permission(),
    );
    cx.spawn(async move |cx| {
        let result = permission.await;
        cx.update(|cx| {
            turn.resume(cx, |cx| {
                if crate::session::RecordingSession::global(cx).read(cx).phase
                    != crate::session::Phase::Idle
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        wayland_screenshots_allowed();
                        reopen(cx);
                    }
                    Err(error) => {
                        if request.recording_mode == crate::main_window::Mode::Screenshot {
                            app_windows::dismiss_target_overlays(cx);
                            if !portal_cancelled(&error) {
                                crate::text_capture::show_capture_failed(false, cx);
                            }
                        } else {
                            WAYLAND_RECORDING_BACKDROP_DECLINED
                                .store(true, std::sync::atomic::Ordering::Release);
                            tracing::info!(
                                "recording picker proceeds without a GNOME backdrop: {error:#}"
                            );
                            reopen(cx);
                        }
                    }
                }
            })
        });
    })
    .detach();
    true
}

/// A portal screenshot came back, so the desktop allows Cap's screenshots.
#[cfg(target_os = "linux")]
pub fn wayland_screenshots_allowed() {
    WAYLAND_SCREENSHOTS_ALLOWED.store(true, std::sync::atomic::Ordering::Release);
    WAYLAND_RECORDING_BACKDROP_DECLINED.store(false, std::sync::atomic::Ordering::Release);
}

/// Wayland: the picker opened without its still, and the desktop has not
/// allowed Cap's screenshots yet. GNOME Shell asks only while Cap is focused,
/// which the picker now is, so ask here: the capture then needs no question,
/// and the next picker freezes.
#[cfg(target_os = "linux")]
pub fn ask_for_wayland_screenshots_with_picker(cx: &mut App) {
    if !cap_recording::screenshot::uses_wayland_portal()
        || WAYLAND_SCREENSHOTS_ALLOWED.load(std::sync::atomic::Ordering::Acquire)
    {
        return;
    }
    let request = gpui_tokio::Tokio::spawn_result(cx, async {
        // The picker takes the focus once the desktop has shown it.
        tokio::time::sleep(Duration::from_millis(300)).await;
        cap_recording::screenshot::request_wayland_screenshot_permission().await
    });
    cx.spawn(async move |_| match request.await {
        Ok(()) => {
            wayland_screenshots_allowed();
            tracing::info!("the desktop allows Cap's screenshots");
        }
        Err(error) => tracing::info!("the desktop has not allowed Cap's screenshots: {error:#}"),
    })
    .detach();
}

fn capture(
    target: ScreenCaptureTarget,
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: CaptureOptions,
    window_shot: Option<WindowShotPlan>,
    cx: &mut App,
) {
    // A Wayland compositor keeps drawing a closed window while it animates it
    // away, and the animation can outlast the pause below (KWin's fade does
    // at slower animation speeds), which left the selection overlay in the
    // screenshot. The overlays present an empty frame first and are closed
    // once the compositor has shown it, so nothing of theirs is left to
    // animate. The pause stays for what the compositor itself draws around a
    // closing window, such as Hyprland's border.
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal()
        && let Some(emptied) = app_windows::empty_overlays_for_screenshot(cx)
    {
        let turn = app_windows::CaptureTurn::begin_wait(cx);
        let hold = copies_on_landing(after, &options);
        let pending = begin_screenshot(cx);
        cx.spawn(async move |cx| {
            let _pending = pending;
            emptied.await;
            cx.update(|cx| {
                turn.resume(cx, |cx| {
                    capture_without_overlays(target, after, options, window_shot, hold, cx);
                });
            });
        })
        .detach();
        return;
    }
    capture_without_overlays(target, after, options, window_shot, false, cx);
}

/// Wayland: whether the screenshot is copied as soon as it lands, with no
/// name asked for first. Only a focused app may set the clipboard there, and
/// Cap is focused through its picker, so the emptied picker stays up until
/// the copy is written.
#[cfg(target_os = "linux")]
fn copies_on_landing(
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: &CaptureOptions,
) -> bool {
    let mut actions = crate::screenshot_card::settings::Settings::load().after;
    if let Some(after) = after {
        actions = after.card_actions(actions);
    }
    (actions.copy || options.copy_to_clipboard)
        && !crate::screenshot_output::OutputSettings::load().ask_for_name
}

/// `picker_held`: the picker stays up, emptied, and closes once the
/// screenshot is copied (`app_windows::screenshot_finished`).
fn capture_without_overlays(
    target: ScreenCaptureTarget,
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: CaptureOptions,
    window_shot: Option<WindowShotPlan>,
    picker_held: bool,
    cx: &mut App,
) {
    // ⇧ held as it was taken: the output settings leave the background
    // preset off this one capture.
    if options.skip_preset {
        crate::screenshot_output::skip_background_preset_for_next_capture();
    }
    let bar_hold = crate::controls_window::hide_for_capture(cx);
    let chrome_was_up = crate::pinned_screenshots::hide_chrome_for_capture(cx) | bar_hold.was_up;
    #[cfg(target_os = "linux")]
    let (settle, held_picker) = if picker_held {
        // It has drawn its empty frame already; the pause stays for what
        // the compositor draws around the cards that leave now.
        (true, app_windows::hold_picker_for_copy(cx))
    } else {
        (
            app_windows::prepare_for_screenshot_capture(cx) | chrome_was_up,
            Vec::new(),
        )
    };
    #[cfg(not(target_os = "linux"))]
    let (settle, held_picker) = {
        let _ = picker_held;
        (
            app_windows::prepare_for_screenshot_capture(cx) | chrome_was_up,
            Vec::new(),
        )
    };
    let copy_turn = app_windows::CaptureTurn::current(cx);
    // As the overlays leave, not after the capture: the shutter follows the
    // picker's exit by a frame or two, before the settle pause below. A
    // Wayland window is still to be picked in the desktop's own picker, so
    // there the shutter waits for the capture.
    #[cfg(target_os = "linux")]
    let shutter_on_capture = cap_recording::screenshot::uses_wayland_portal()
        && matches!(target, ScreenCaptureTarget::Window { .. });
    #[cfg(not(target_os = "linux"))]
    let shutter_on_capture = false;
    // GNOME's screenshot portal plays the desktop's own shutter as it grabs
    // the screen, so a live grab there already has the System default sound.
    // A window comes through the ScreenCast portal, which plays none.
    #[cfg(target_os = "linux")]
    let desktop_sounds = options.frozen.is_none()
        && !matches!(target, ScreenCaptureTarget::Window { .. })
        && cap_recording::screenshot::uses_wayland_portal()
        && crate::linux_portal_id::is_gnome_session();
    #[cfg(not(target_os = "linux"))]
    let desktop_sounds = false;
    #[cfg(target_os = "linux")]
    let says_failure = cap_recording::screenshot::uses_wayland_portal();
    if !shutter_on_capture {
        crate::screenshot_output::shutter::play_shutter(desktop_sounds);
    }
    let automation_target = crate::automation::screenshot_target(&target);
    if options.remember_area {
        crate::capture_overlay::remember_previous_area(&target);
    }
    let settings = crate::capture_overlay::CaptureSettings::load();
    let cursor = options
        .draws_cursor(&target, &settings)
        .then(crate::capture_overlay::cursor::snapshot)
        .flatten()
        .filter(|shot| crate::capture_overlay::cursor::on_target(shot, &target))
        .zip(crate::capture_overlay::cursor::target_frame(&target));
    // Wayland hands no app its pointer: the desktop draws it into the capture.
    #[cfg(target_os = "linux")]
    let wayland_cursor = cap_recording::screenshot::uses_wayland_portal()
        && options.draws_cursor(&target, &settings);
    #[cfg(not(target_os = "linux"))]
    let wayland_cursor = false;
    let frozen = options.frozen.clone();
    let finish = options.clone();
    let notch = window_shot
        .is_none()
        .then(|| crate::notch_crop::band_for(&target))
        .flatten();
    let icons_hiding = crate::desktop_icons::begin_capture(cx);
    // The settle is for a live grab only: pixels cut from the frozen frame
    // were taken before anything here was on screen.
    #[cfg(target_os = "macos")]
    let settle = settle
        && (chrome_was_up
            || !matches!(
                &target,
                ScreenCaptureTarget::Window { id }
                    if scap_targets::Window::from_id(id)
                        .and_then(|window| window.raw_handle().owner_pid())
                        .is_some_and(|pid| pid > 0 && pid as u32 != std::process::id())
            ));
    let settle = (settle && frozen.is_none()) || icons_hiding.is_some();

    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if let Some(hidden) = icons_hiding
            && tokio::time::timeout(crate::desktop_icons::COVER_TIMEOUT, hidden.recv_async())
                .await
                .is_err()
        {
            tracing::warn!("desktop icons did not hide in time; capturing anyway");
        }
        if settle {
            // The 150ms the Tauri command sleeps after hiding overlays
            // (`recording.rs:2893-2895`): the windows close synchronously but
            // the compositor needs a beat to actually drop them from screen.
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let png =
            capture_and_write(target, frozen, cursor, wayland_cursor, window_shot, notch).await?;
        if shutter_on_capture {
            crate::screenshot_output::shutter::play_shutter(desktop_sounds);
        }
        Ok(png)
    });
    deliver(
        task,
        automation_target,
        Finish {
            after,
            options: finish,
            pending: None,
            turn: None,
            copy_turn,
            ends_icon_capture: true,
            held_picker,
            bar_hold,
            #[cfg(target_os = "linux")]
            says_failure,
        },
        cx,
    );
}

pub(crate) fn write_scrolling(
    image: image::DynamicImage,
    target: ScreenCaptureTarget,
    cx: &mut App,
) -> gpui::Task<anyhow::Result<PathBuf>> {
    gpui_tokio::Tokio::spawn_result(cx, async move {
        crate::screenshot_output::play_screenshot_sound(
            crate::screenshot_output::ScreenshotSound::Shutter,
        );
        let capture_info = crate::screenshot_output::capture_info(&target);
        write_bundle(
            &crate::library::screenshots_dir(),
            &target,
            Screenshot::Standard(image),
            capture_info,
            None,
        )
        .await
    })
}

pub(crate) fn deliver_scrolling(
    task: gpui::Task<anyhow::Result<PathBuf>>,
    target: ScreenCaptureTarget,
    after: Option<crate::screenshot_entry::AfterCapture>,
    pending: Option<crate::screenshot_card::PendingCapture>,
    turn: app_windows::CaptureTurn,
    cx: &mut App,
) {
    let automation_target = crate::automation::screenshot_target(&target);
    deliver(
        task,
        automation_target,
        Finish {
            after,
            options: CaptureOptions::default(),
            pending,
            turn: Some(turn),
            copy_turn: turn,
            ends_icon_capture: false,
            held_picker: Vec::new(),
            bar_hold: Default::default(),
            #[cfg(target_os = "linux")]
            says_failure: false,
        },
        cx,
    );
}

/// The person closed the desktop's own dialog: nothing failed.
#[cfg(target_os = "linux")]
pub(crate) fn portal_cancelled(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<ashpd::Error>(),
            Some(ashpd::Error::Response(
                ashpd::desktop::ResponseError::Cancelled
            ))
        )
    })
}

/// How a finished capture is handed on.
struct Finish {
    pending: Option<crate::screenshot_card::PendingCapture>,
    turn: Option<app_windows::CaptureTurn>,
    copy_turn: app_windows::CaptureTurn,
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: CaptureOptions,
    /// Pairs the desktop-icons `begin_capture` this capture made.
    ends_icon_capture: bool,
    /// Wayland: the emptied picker windows kept up until the copy is written.
    held_picker: Vec<gpui::WindowHandle<crate::target_overlay::OverlayWindow>>,
    /// Linux: the recording bar, off screen until the grab has its pixels.
    bar_hold: crate::controls_window::CaptureHold,
    /// Linux: a failed Wayland screenshot is said, not only
    /// logged. A Window is picked in the desktop's own picker, and some
    /// desktops report a cancelled pick as an error.
    #[cfg(target_os = "linux")]
    says_failure: bool,
}

#[derive(Default)]
pub(crate) struct Delivery {
    pub png: Option<PathBuf>,
    pub arrival: crate::screenshot_card::Arrival,
    pub turn: Option<app_windows::CaptureTurn>,
    pub copy_turn: app_windows::CaptureTurn,
}

fn deliver(
    task: gpui::Task<anyhow::Result<PathBuf>>,
    automation_target: Option<crate::automation::ScreenshotTarget>,
    finish: Finish,
    cx: &mut App,
) {
    let bar_hold = finish.bar_hold;
    #[cfg(target_os = "linux")]
    let says_failure = finish.says_failure;
    let pending = begin_screenshot(cx);
    cx.spawn(async move |cx| {
        let _pending = pending;
        let captured = task.await;
        let failed = captured.is_err();
        cx.update(|cx| crate::controls_window::show_after_capture(bar_hold, cx));
        let captured = match captured {
            Ok(png) => {
                tracing::info!(path = %png.display(), "screenshot captured");
                Some(png)
            }
            Err(error) => {
                tracing::error!("screenshot capture failed: {error:#}");
                #[cfg(target_os = "linux")]
                if says_failure && !portal_cancelled(&error) {
                    cx.update(|cx| crate::text_capture::show_capture_failed(false, cx));
                }
                None
            }
        };
        let captured = match captured {
            Some(png) => {
                cx.update(|cx| crate::screenshot_output::name_prompt::ask(png, cx))
                    .await
            }
            None => None,
        };
        let (editor_choice, rule_deletes) = match (&captured, automation_target) {
            (Some(png), Some(target)) => {
                let choice = crate::automation::screenshot_editor_choice(Some(&target), png);
                let deletes = crate::automation::screenshot_rule_deletes(Some(&target), png);
                crate::automation::screenshot_taken(png.clone(), target);
                (choice, deletes)
            }
            _ => (None, false),
        };
        cx.update(|cx| {
            let Finish {
                after,
                options,
                ends_icon_capture,
                held_picker,
                ..
            } = finish;
            if ends_icon_capture {
                crate::desktop_icons::end_capture(cx);
            }
            let arrival = match finish.pending {
                Some(row) if failed => {
                    row.fail(cx);
                    Default::default()
                }
                Some(row) => row.resolve(cx),
                None => Default::default(),
            };
            app_windows::screenshot_finished(
                Delivery {
                    png: captured,
                    arrival,
                    turn: finish.turn,
                    copy_turn: finish.copy_turn,
                },
                editor_choice,
                rule_deletes,
                after,
                options,
                held_picker,
                cx,
            );
        });
    })
    .detach();
}

/// Capture, then write the `.cap` bundle. Returns the PNG path, which is what
/// the Tauri command returns (`NewScreenshotAdded.path` is the PNG, not the
/// bundle).
/// A live grab. While a recording's controls bar is up, a display or an area
/// of one is put together without it, the way the recording leaves it out;
/// anything else, or a grab that gives nothing back, takes the plain path.
pub(crate) async fn capture_screen(
    target: ScreenCaptureTarget,
) -> anyhow::Result<image::DynamicImage> {
    #[cfg(target_os = "macos")]
    if let Some(image) = without_controls(&target) {
        return Ok(image);
    }
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal()
        && matches!(target, ScreenCaptureTarget::Display { .. })
    {
        let image = cap_recording::screenshot::capture_screenshot(target.clone()).await;
        if let Ok(image) = &image {
            let _ = crate::target_thumbnails::wayland_desktop::remember_screenshot(&target, image);
        }
        return image;
    }
    cap_recording::screenshot::capture_screenshot(target).await
}

#[cfg(target_os = "macos")]
fn without_controls(target: &ScreenCaptureTarget) -> Option<image::DynamicImage> {
    let (display, rect) = match target {
        ScreenCaptureTarget::Display { id } => (id, None),
        ScreenCaptureTarget::Area { screen, bounds } => (
            screen,
            Some((
                bounds.position().x(),
                bounds.position().y(),
                bounds.size().width(),
                bounds.size().height(),
            )),
        ),
        _ => return None,
    };
    let bgra = crate::overlay_backdrop::grab_without_controls(display, rect)?;
    let (width, height) = bgra.dimensions();
    let rgb = bgra
        .pixels()
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0]])
        .collect();
    tracing::debug!(width, height, "grabbed without the recording controls");
    image::RgbImage::from_raw(width, height, rgb).map(image::DynamicImage::ImageRgb8)
}

type CaptureCursor = (
    crate::capture_overlay::cursor::CursorShot,
    ((f64, f64), f64),
);

async fn capture_and_write(
    target: ScreenCaptureTarget,
    frozen: Option<FrozenCrop>,
    cursor: Option<CaptureCursor>,
    wayland_cursor: bool,
    window_shot: Option<WindowShotPlan>,
    notch: Option<crate::notch_crop::Band>,
) -> anyhow::Result<PathBuf> {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    if capture::can_capture_hdr(
        &target,
        frozen.is_some(),
        crate::overlay_backdrop::controls_window().is_some(),
    ) && hdr_capture_supported()
        && crate::store::GeneralSettings::load().capture_hdr_screenshots
        && let Some(pair) = capture::capture_hdr(&target).await
    {
        let (image, bare_window) = pair.prepare(&target, window_shot, cursor, notch).await?;
        return write_bundle(
            &crate::library::screenshots_dir(),
            &target,
            image,
            crate::screenshot_output::capture_info(&target),
            bare_window,
        )
        .await;
    }

    let (image, bare_window) = match (window_shot, frozen) {
        // The desktop clicked in the window picker: the wallpaper and icons,
        // placed with the window screenshot's padding, shadow and background.
        (Some(plan), frozen) if matches!(target, ScreenCaptureTarget::Display { .. }) => {
            let desktop = match frozen {
                Some(frozen) => tokio::task::spawn_blocking(move || {
                    crate::capture_overlay::crop_frozen(&frozen)
                })
                .await
                .context("the frozen crop task died")?
                .context("cutting the desktop from the frozen screen")?,
                None => capture_screen(target.clone())
                    .await
                    .context("capturing the desktop")?,
            };
            let composed = place_desktop(desktop, &target, plan).await?;
            (composed, None)
        }
        // A window screenshot grabs the window alone, for its background and
        // shadow, even when the picker froze the screen.
        (Some(plan), _) => {
            crate::window_shot::capture(target.clone(), plan.settings, plan.wallpaper)
                .await
                .context("capturing the window screenshot")?
        }
        // Cut from the still the picker showed: what was on screen when it
        // opened, not what is there now.
        (None, Some(frozen)) => (
            tokio::task::spawn_blocking(move || crate::capture_overlay::crop_frozen(&frozen))
                .await
                .context("the frozen crop task died")?
                .context("cutting the screenshot from the frozen screen")?,
            None,
        ),
        #[cfg(target_os = "linux")]
        (None, None) if wayland_cursor => (
            crate::wayland_cursor_grant::capture(target.clone())
                .await
                .context("capturing the screenshot")?,
            None,
        ),
        (None, None) => {
            let _ = wayland_cursor;
            (
                capture_screen(target.clone())
                    .await
                    .context("capturing the screenshot")?,
                None,
            )
        }
    };
    let image = finish_capture(image, cursor, notch);
    write_bundle(
        &crate::library::screenshots_dir(),
        &target,
        Screenshot::Standard(image),
        crate::screenshot_output::capture_info(&target),
        bare_window,
    )
    .await
}

async fn place_desktop(
    desktop: image::DynamicImage,
    target: &ScreenCaptureTarget,
    plan: WindowShotPlan,
) -> anyhow::Result<image::DynamicImage> {
    let display = target.display().map(|display| display.id());
    tokio::task::spawn_blocking(move || {
        crate::window_shot::compose_desktop(
            desktop,
            display.as_ref(),
            plan.settings,
            &plan.wallpaper,
        )
    })
    .await
    .context("the desktop placement task died")
}

fn finish_capture(
    image: image::DynamicImage,
    cursor: Option<CaptureCursor>,
    notch: Option<crate::notch_crop::Band>,
) -> image::DynamicImage {
    // Read before the pointer is drawn in, so a pointer over the strip
    // does not keep it.
    let notch_rows = crate::notch_crop::rows_to_crop(&image, notch);
    let image = match cursor {
        Some((shot, (origin, points_wide))) if points_wide > 0. => {
            let scale = image.width() as f64 / points_wide;
            crate::capture_overlay::cursor::composite(image, &shot, origin, scale)
        }
        _ => image,
    };
    crate::notch_crop::crop(image, notch_rows)
}

/// The new capture's name in the UI language. Only new captures take it:
/// a saved bundle keeps the name it was written with. `.` stands in for
/// `:` so the name stays a safe folder name.
fn capture_name(
    target_name: &str,
    target: &ScreenCaptureTarget,
    at: chrono::NaiveDateTime,
) -> String {
    let kind = match target {
        ScreenCaptureTarget::Area { .. } => crate::i18n::tr::screenshot_name::area(),
        ScreenCaptureTarget::Display { .. } => crate::i18n::tr::screenshot_name::display(),
        ScreenCaptureTarget::Window { .. } => crate::i18n::tr::screenshot_name::window(),
        other => other.kind_str(),
    };
    let time = if crate::meetings_ui::documents::format::uses_12_hour(crate::i18n::current()) {
        at.format("%I.%M %p")
    } else {
        at.format("%H.%M")
    };
    crate::i18n::tr::screenshot_name::name(target_name, kind, at.format("%Y-%m-%d"), time)
}

async fn write_bundle(
    base: &std::path::Path,
    target: &ScreenCaptureTarget,
    image: Screenshot,
    capture_info: crate::screenshot_output::CaptureInfo,
    bare_window: Option<crate::window_shot::Sidecar>,
) -> anyhow::Result<PathBuf> {
    let (dimensions, capture_info) = image.dimensions_and_info(capture_info)?;
    std::fs::create_dir_all(base)
        .with_context(|| format!("creating screenshots dir {}", base.display()))?;

    // The same naming chain `create_project_dir` uses for recordings: default
    // template only (the custom-template deviation recordings already have),
    // then sanitized and uniqued against the directory.
    let target_name = target.title().unwrap_or_else(|| "Unknown".into());
    let pretty_name = capture_name(&target_name, target, chrono::Local::now().naive_local());
    let filename = crate::recording::project_bundle_filename(&pretty_name);
    let bundle = crate::screenshot_output::claim_new_dir(base, &filename)
        .map_err(|e| anyhow!("creating screenshot bundle: {e}"))?;

    let meta = cap_project::RecordingMeta {
        platform: Some(cap_project::Platform::default()),
        project_path: bundle.clone(),
        pretty_name,
        sharing: None,
        inner: cap_project::RecordingMetaInner::Studio(Box::new(
            cap_project::StudioRecordingMeta::SingleSegment {
                segment: cap_project::SingleSegment {
                    display: cap_project::VideoMeta {
                        path: "original.png".into(),
                        fps: 0,
                        start_time: Some(0.0),
                        device_id: None,
                    },
                    camera: None,
                    audio: None,
                    cursor: None,
                },
            },
        )),
        upload: None,
    };
    meta.save_for_project()
        .map_err(|e| anyhow!("saving screenshot meta: {e}"))?;

    let mut config = cap_project::ProjectConfiguration::default();
    config.background.source = cap_project::BackgroundSource::Color {
        value: [255, 255, 255],
        alpha: 0,
    };
    config.background.shadow = 0.0;
    // The Settings preset wins; the editor's Default Preset fills in when
    // Settings has none. ⇧ at capture skips both.
    if crate::screenshot_output::prepare_capture(&bundle, &capture_info, &mut config, dimensions) {
        crate::screenshot_canvas::background::apply_default_preset(&mut config, dimensions);
    }
    config
        .write(&bundle)
        .map_err(|e| anyhow!("saving screenshot project config: {e}"))?;

    let meta = if capture_info.srgb {
        crate::screenshot_output::pixel_meta(None, &capture_info)
    } else {
        crate::screenshot_output::capture_meta(&capture_info)
    };
    write_image_and_sidecar(&bundle, image, bare_window, meta).await
}

/// Writes the screenshot and, for a window capture, the bare window beside
/// it, side by side, and returns only once both are on disk: whatever opens
/// the bundle next (the editor, the card) finds them whole. Side by side,
/// the wait is the slower of the two writes, not both.
async fn write_image_and_sidecar(
    bundle: &std::path::Path,
    image: Screenshot,
    bare_window: Option<crate::window_shot::Sidecar>,
    meta: cap_gpui_kernels::image_meta::ImageMeta,
) -> anyhow::Result<PathBuf> {
    let sidecar = bare_window.map(|sidecar| {
        let bundle = bundle.to_path_buf();
        tokio::task::spawn_blocking(move || crate::window_shot::write_sidecar(&bundle, sidecar))
    });
    let png = bundle.join("original.png");
    match image {
        Screenshot::Standard(image) => write_png(png.clone(), image, meta).await?,
        #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
        Screenshot::Encoded(pair) => {
            let path = png.clone();
            tokio::task::spawn_blocking(move || {
                let standard = cap_gpui_kernels::image_meta::tag_png(pair.png, &meta);
                hdr::write_encoded(&path, &standard, pair.heic.as_deref())
            })
            .await
            .context("the HDR screenshot write task died")?
            .context("saving the screenshot")?;
        }
    }
    if let Some(sidecar) = sidecar {
        match sidecar.await {
            Ok(Some(wallpaper)) => {
                tokio::task::spawn_blocking(move || wallpaper.write());
            }
            Ok(None) => {}
            Err(error) => tracing::warn!("the bare window task died: {error}"),
        }
    }
    Ok(png)
}

async fn write_png(
    path: PathBuf,
    image: image::DynamicImage,
    meta: cap_gpui_kernels::image_meta::ImageMeta,
) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || {
        let color = match image {
            image::DynamicImage::ImageRgb8(_) => image::ExtendedColorType::Rgb8,
            image::DynamicImage::ImageRgba8(_) => image::ExtendedColorType::Rgba8,
            _ => return Err(anyhow!("Unsupported screenshot pixel format")),
        };
        #[cfg(windows)]
        let dir = &crate::library::screenshot_staging_dir(&path)?;
        #[cfg(not(windows))]
        let dir = path.parent().context("missing screenshot directory")?;
        let destination = dir.join(path.file_name().context("missing screenshot filename")?);
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        let mut out = crate::screenshot_output::original::Writer::new(staged.as_file_mut());
        cap_gpui_kernels::png::write_capture(
            cap_gpui_kernels::image_meta::PngChunkWriter::new(
                std::io::BufWriter::new(&mut out),
                cap_gpui_kernels::image_meta::png_chunks(&meta),
            ),
            image.as_bytes(),
            image.width(),
            image.height(),
            color,
        )
        .context("encoding the screenshot PNG")?;
        let stamp = out.finish();
        if let Err(error) = staged.persist_noclobber(&destination) {
            #[cfg(unix)]
            if matches!(
                error.error.kind(),
                std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
            ) {
                use std::io::{Seek as _, Write as _};
                use std::os::unix::fs::OpenOptionsExt as _;

                let mut staged = error.file;
                staged.rewind()?;
                let mut output = std::fs::File::options()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&destination)?;
                std::io::copy(&mut staged, &mut output)?;
                output.flush()?;
                stamp.remember(&path);
                return Ok(());
            }
            return Err(error.error).with_context(|| format!("saving {}", path.display()));
        }
        stamp.remember(&path);
        Ok(())
    })
    .await
    .context("the PNG encode task died")?
}

#[cfg(test)]
mod capture_tests {
    #[gpui::test]
    fn screenshots_block_updates_until_the_last_one_finishes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert!(!super::in_flight(cx));
            let first = super::begin_screenshot(cx);
            let second = super::begin_screenshot(cx);
            assert!(crate::updates::work_in_flight(cx));
            drop(second);
            assert!(super::in_flight(cx));
            drop(first);
            assert!(!super::in_flight(cx));
        });
    }
}

#[cfg(test)]
mod write_tests {
    use super::*;

    #[tokio::test]
    async fn fresh_png_is_reused_only_with_its_own_unedited_pixels() {
        use crate::screenshot_output::{CaptureInfo, FileFormat, OutputSettings, original};
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        let path = bundle.join("original.png");
        let settings = OutputSettings::default();
        let info = CaptureInfo::default();
        let read = || original::reusable(bundle, &settings, &info);
        crate::screenshot_output::capture_config()
            .write(bundle)
            .unwrap();
        let rgba = image::RgbaImage::from_pixel(45, 61, image::Rgba([17, 22, 191, 255]));
        write_png(
            path.clone(),
            image::DynamicImage::ImageRgba8(rgba.clone()),
            Default::default(),
        )
        .await
        .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes[25], 2);
        assert_eq!(image::load_from_memory(&bytes).unwrap().into_rgba8(), rgba);
        assert_eq!(read().as_ref(), Some(&bytes));
        let backup = bundle.join("project-config.json.unreadable-1");
        std::fs::write(&backup, b"{").unwrap();
        assert!(read().is_none());
        std::fs::remove_file(&backup).unwrap();
        for other in [
            OutputSettings {
                file_format: FileFormat::Jpeg,
                ..Default::default()
            },
            OutputSettings {
                add_border: true,
                ..Default::default()
            },
            OutputSettings {
                convert_to_srgb: true,
                ..Default::default()
            },
        ] {
            assert!(original::reusable(bundle, &other, &info).is_none());
        }
        let mut changed = bytes.clone();
        changed[45] ^= 1;
        std::fs::write(&path, &changed).unwrap();
        assert!(read().is_none());
        assert!(
            write_png(
                path.clone(),
                image::DynamicImage::ImageRgba8(rgba),
                Default::default()
            )
            .await
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), changed);
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(read().as_ref(), Some(&bytes));
        let edited = crate::screenshot_canvas::output::edited_path(bundle);
        std::fs::write(&edited, b"redacted").unwrap();
        assert!(read().is_none());
        std::fs::remove_file(edited).unwrap();
        let canvas = crate::screenshot_canvas::model::CanvasEdit::path(bundle);
        std::fs::write(&canvas, b"broken").unwrap();
        assert!(read().is_none());
        crate::screenshot_canvas::model::CanvasEdit {
            quarter_turns: 1,
            ..Default::default()
        }
        .save(bundle)
        .unwrap();
        assert!(read().is_none());
    }

    #[tokio::test]
    async fn large_capture_and_export_match_including_profile_and_scale() {
        use cap_gpui_kernels::image_meta::{self, Colour, ImageMeta};
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("original.png");
        let pixels = image::RgbaImage::from_pixel(1001, 8000, image::Rgba([21, 33, 55, 255]));
        let meta = ImageMeta {
            dpi: Some(144.),
            colour: Colour::Profile(vec![23; 300].into()),
        };
        write_png(
            path.clone(),
            image::DynamicImage::ImageRgba8(pixels.clone()),
            meta.clone(),
        )
        .await
        .unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(bytes[25], 2);
        assert_eq!(image_meta::read_png(&bytes).colour, meta.colour);
        assert_eq!(
            image::load_from_memory(&bytes).unwrap().into_rgba8(),
            pixels
        );
        let saved =
            crate::screenshot_output::encode_file(&pixels, &Default::default(), &meta).unwrap();
        assert_eq!(saved, bytes);
    }

    #[test]
    fn hdr_export_preserves_both_originals_and_their_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("original.png");
        let heic = dir.path().join("original.heic");
        let alias = dir.path().join("alias.heic");
        let export = dir.path().join("export.heic");
        std::fs::write(&png, b"standard").unwrap();
        std::fs::write(&heic, b"hdr").unwrap();
        std::fs::hard_link(&png, &alias).unwrap();
        assert!(save_original_to_path(&heic, &png).is_err());
        assert!(save_original_to_path(&heic, &alias).is_err());
        save_original_to_path(&heic, &heic).unwrap();
        save_original_to_path(&heic, &export).unwrap();
        assert_eq!(std::fs::read(&png).unwrap(), b"standard");
        assert_eq!(std::fs::read(&alias).unwrap(), b"standard");
        assert_eq!(std::fs::read(&heic).unwrap(), b"hdr");
        assert_eq!(std::fs::read(&export).unwrap(), b"hdr");
    }

    #[tokio::test]
    async fn hdr_preview_preserves_scale_and_srgb_with_the_original_beside_it() {
        use cap_gpui_kernels::image_meta::{Colour, POINT_DPI, read_png};

        let dir = tempfile::tempdir().unwrap();
        let pixels = [11, 22, 33, 255, 44, 55, 66, 255];
        let image = Screenshot::Encoded(capture::Encoded {
            png: cap_gpui_kernels::codec::encode_png_rgba(&pixels, 2, 1).unwrap(),
            heic: Some(b"hdr".to_vec()),
        });
        let (size, info) = image
            .dimensions_and_info(crate::screenshot_output::CaptureInfo {
                scale: Some(2.0),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(size, (2, 1));
        assert!(info.srgb);
        let meta = crate::screenshot_output::pixel_meta(None, &info);
        let png = write_image_and_sidecar(dir.path(), image, None, meta)
            .await
            .unwrap();
        assert_eq!(image::open(&png).unwrap().into_rgba8().as_raw(), &pixels);
        let written = read_png(&std::fs::read(&png).unwrap());
        assert_eq!(written.colour, Colour::Srgb);
        assert!((written.dpi.unwrap() - POINT_DPI * 2.).abs() < 0.1);
        assert_eq!(
            std::fs::read(hdr_original_path(&png).unwrap()).unwrap(),
            b"hdr"
        );
    }

    /// A window capture's bundle is handed on only when the screenshot, the
    /// bare window and its placement are all whole on disk, with no part
    /// files left: the editor opening it next always finds the window.
    #[tokio::test]
    async fn a_window_capture_is_whole_before_anything_opens_it() {
        let dir = tempfile::tempdir().unwrap();
        let shot = image::DynamicImage::ImageRgba8(image::RgbaImage::new(640, 400));
        let window = image::RgbaImage::from_pixel(2400, 1600, image::Rgba([40, 90, 200, 255]));
        let placement = crate::window_shot::SidecarMeta {
            background: "wallpaper".into(),
            padding_px: 64,
            shadow: true,
            system_shadow: false,
            window_x: 64,
            window_y: 64,
            wallpaper_color: None,
            wallpaper_image: None,
        };
        let sidecar = crate::window_shot::Sidecar {
            window,
            meta: placement.clone(),
            wallpaper: None,
        };
        let png = write_image_and_sidecar(
            dir.path(),
            Screenshot::Standard(shot),
            Some(sidecar),
            Default::default(),
        )
        .await
        .unwrap();

        assert_eq!(image::image_dimensions(&png).unwrap(), (640, 400));
        let bare = dir.path().join(crate::window_shot::SIDECAR_IMAGE);
        let bare = image::open(&bare).unwrap();
        assert_eq!((bare.width(), bare.height()), (2400, 1600));
        let meta: crate::window_shot::SidecarMeta = serde_json::from_slice(
            &std::fs::read(dir.path().join(crate::window_shot::SIDECAR_META)).unwrap(),
        )
        .unwrap();
        assert_eq!(meta, placement);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".part") || name.ends_with(".pending")
            })
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use crate::i18n::{self, Locale};
    use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

    fn at(hour: u32, minute: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 8)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    fn area() -> ScreenCaptureTarget {
        ScreenCaptureTarget::Area {
            screen: "7".parse().unwrap(),
            bounds: LogicalBounds::new(LogicalPosition::new(0., 0.), LogicalSize::new(640., 400.)),
        }
    }

    /// The locale is process-wide, so the languages are switched in a child
    /// test process of their own.
    #[test]
    fn capture_names_follow_the_ui_language() {
        const CHILD: &str = "CAP_GPUI_TEST_CAPTURE_NAMES";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "screenshot::name_tests::capture_names_follow_the_ui_language",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove(i18n::LOCALE_ENV)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let monitor = "Generic PnP Monitor";
        for (locale, morning, afternoon) in [
            (
                Locale::En,
                "Generic PnP Monitor (Area) 2026-12-08 02.02 AM",
                "Generic PnP Monitor (Area) 2026-12-08 02.05 PM",
            ),
            (
                Locale::De,
                "Generic PnP Monitor (Bereich) 2026-12-08 02.02",
                "Generic PnP Monitor (Bereich) 2026-12-08 14.05",
            ),
        ] {
            i18n::init(Some(locale.code()));
            assert_eq!(capture_name(monitor, &area(), at(2, 2)), morning);
            assert_eq!(capture_name(monitor, &area(), at(14, 5)), afternoon);
        }

        i18n::init(Some(Locale::De.code()));
        let window = ScreenCaptureTarget::Window {
            id: "42".parse().unwrap(),
        };
        assert_eq!(
            capture_name("Notes", &window, at(9, 41)),
            "Notes (Fenster) 2026-12-08 09.41"
        );

        for locale in Locale::ALL {
            i18n::init(Some(locale.code()));
            let name = capture_name(monitor, &area(), at(23, 59));
            assert!(!name.contains(':'), "{}: {name}", locale.code());
            assert!(!name.contains("Area") || locale == Locale::En, "{name}");
            assert_eq!(
                crate::recording::project_bundle_filename(&name),
                format!("{name}.cap"),
                "{}: the name is already a safe folder name",
                locale.code()
            );
        }
        i18n::init(Some(Locale::En.code()));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod failure_message_tests {
    use super::portal_cancelled;
    use anyhow::Context as _;

    #[test]
    fn a_cancelled_portal_dialog_is_not_a_failure() {
        let cancelled: Result<(), ashpd::Error> = Err(ashpd::Error::Response(
            ashpd::desktop::ResponseError::Cancelled,
        ));
        let cancelled = cancelled
            .context("Wayland screen capture portal request was cancelled")
            .context("capturing the screenshot")
            .unwrap_err();
        assert!(portal_cancelled(&cancelled));

        let refused = anyhow::anyhow!(
            "The desktop screenshot does not match the display layout, so the selected display cannot be told apart"
        )
        .context("capturing the screenshot");
        assert!(!portal_cancelled(&refused));

        let denied: Result<(), ashpd::Error> =
            Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Other));
        assert!(!portal_cancelled(
            &denied.context("screenshot").unwrap_err()
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn picker_permission_covers_recording_and_screenshot_overlays_until_declined() {
        use super::should_request_picker_permission;
        use crate::main_window::{Mode, TargetType};

        for recording_mode in [Mode::Screenshot, Mode::Instant, Mode::Studio] {
            for target in [TargetType::Display, TargetType::Area, TargetType::Window] {
                assert!(should_request_picker_permission(
                    recording_mode,
                    target,
                    false,
                    false,
                    true,
                ));
                assert!(!should_request_picker_permission(
                    recording_mode,
                    target,
                    true,
                    false,
                    true,
                ));
                assert!(!should_request_picker_permission(
                    recording_mode,
                    target,
                    false,
                    false,
                    false,
                ));
            }
            for target in [TargetType::CameraOnly, TargetType::AudioOnly] {
                assert!(!should_request_picker_permission(
                    recording_mode,
                    target,
                    false,
                    false,
                    true,
                ));
            }
        }
        assert!(should_request_picker_permission(
            Mode::Screenshot,
            TargetType::Area,
            false,
            true,
            true,
        ));
        for recording_mode in [Mode::Instant, Mode::Studio] {
            assert!(!should_request_picker_permission(
                recording_mode,
                TargetType::Display,
                false,
                true,
                true,
            ));
        }
    }
}

#[cfg(all(test, target_os = "macos", target_arch = "aarch64"))]
#[tokio::test]
#[ignore = "requires screen capture permission and CAP_HDR_TEST_WINDOW_ID on macOS 26+"]
async fn hdr_window_capture_round_trips_through_the_library_and_editor() {
    assert!(hdr_capture_supported());
    let id = std::env::var("CAP_HDR_TEST_WINDOW_ID")
        .unwrap()
        .parse()
        .unwrap();
    let target = ScreenCaptureTarget::Window { id };
    let base = tempfile::tempdir().unwrap();
    for request_hdr in [false, true] {
        let image = if request_hdr {
            Screenshot::Encoded(capture::capture_hdr(&target).await.unwrap())
        } else {
            Screenshot::Standard(capture_screen(target.clone()).await.unwrap())
        };
        let png = write_bundle(
            base.path(),
            &target,
            image,
            crate::screenshot_output::capture_info(&target),
            None,
        )
        .await
        .unwrap();
        let item = crate::library::list_screenshots_in(base.path())
            .into_iter()
            .find(|item| item.path == png)
            .unwrap();
        assert_eq!(item.hdr_original.is_some(), request_hdr);
        let source = crate::screenshot_editor::load_source(&item.bundle).unwrap();
        assert_eq!(
            image::image_dimensions(&png).unwrap(),
            (source.width, source.height)
        );
        if let Some(original) = item.hdr_original {
            let export = base.path().join("export.heic");
            save_original_to_path(&original, &export).unwrap();
            assert_eq!(
                std::fs::read(original).unwrap(),
                std::fs::read(&export).unwrap()
            );
            let info = std::process::Command::new("/usr/bin/sips")
                .args([
                    "-g",
                    "bitsPerSample",
                    "-g",
                    "profile",
                    "-g",
                    "pixelWidth",
                    "-g",
                    "pixelHeight",
                ])
                .arg(export)
                .output()
                .unwrap();
            let properties = String::from_utf8(info.stdout).unwrap();
            assert!(info.status.success());
            for expected in [
                "bitsPerSample: 10".to_string(),
                "2100 PQ".to_string(),
                format!("pixelWidth: {}", source.width),
                format!("pixelHeight: {}", source.height),
            ] {
                assert!(properties.contains(&expected), "{properties}");
            }
        }
    }
}
