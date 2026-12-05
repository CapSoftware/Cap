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

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;

use crate::app_windows;
use crate::capture_overlay::{CaptureOptions, FrozenCrop};

pub fn take_screenshot(target: ScreenCaptureTarget, cx: &mut App) {
    take_screenshot_with(target, CaptureOptions::default(), cx);
}

/// [`take_screenshot`] with what this one capture adds: the keys held, a
/// frozen frame to cut it from, the cursor.
pub fn take_screenshot_with(target: ScreenCaptureTarget, options: CaptureOptions, cx: &mut App) {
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
        crate::text_capture::capture(target, line_breaks, cx);
        return;
    }
    tracing::info!(kind = target.kind_str(), "taking a screenshot");
    tracing::debug!(?target, "screenshot target");
    // ⇧ held as it was taken: the output settings leave the background
    // preset off this one capture.
    if options.skip_preset {
        crate::screenshot_output::skip_background_preset_for_next_capture();
    }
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
        let request = gpui_tokio::Tokio::spawn_result(
            cx,
            cap_recording::screenshot::request_wayland_screenshot_permission(),
        );
        cx.spawn(async move |cx| match request.await {
            Ok(()) => {
                WAYLAND_SCREENSHOTS_ALLOWED.store(true, std::sync::atomic::Ordering::Release);
                tracing::info!("the desktop allows Cap's screenshots");
                cx.update(|cx| capture(target, after, options, window_shot, cx));
            }
            // The picker is still up, so the user can try again.
            Err(error) => {
                crate::screenshot_entry::rearm(after, armed_for);
                tracing::error!("screenshot capture failed: {error:#}")
            }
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
        cx.spawn(async move |cx| {
            emptied.await;
            cx.update(|cx| capture_without_overlays(target, after, options, window_shot, cx));
        })
        .detach();
        return;
    }
    capture_without_overlays(target, after, options, window_shot, cx);
}

fn capture_without_overlays(
    target: ScreenCaptureTarget,
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: CaptureOptions,
    window_shot: Option<WindowShotPlan>,
    cx: &mut App,
) {
    let settle = app_windows::prepare_for_screenshot_capture(cx)
        | crate::pinned_screenshots::hide_chrome_for_capture(cx);
    // As the overlays leave, not after the capture: the shutter follows the
    // picker's exit by a frame or two, before the settle pause below.
    crate::screenshot_output::play_screenshot_sound(crate::screenshot_output::ScreenshotSound::Shutter);
    let automation_target = crate::automation::screenshot_target(&target);
    if options.remember_area {
        crate::capture_overlay::remember_previous_area(&target);
    }
    let settings = crate::capture_overlay::CaptureSettings::load();
    let cursor = options
        .draws_cursor(&target, &settings)
        .then(crate::capture_overlay::cursor::snapshot)
        .flatten()
        .zip(crate::capture_overlay::cursor::target_frame(&target));
    let frozen = options.frozen.clone();
    let finish = options.clone();
    let icons_hiding = crate::desktop_icons::begin_capture(cx);
    // The settle is for a live grab only: pixels cut from the frozen frame
    // were taken before anything here was on screen.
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
        capture_and_write(target, frozen, cursor, window_shot).await
    });
    deliver(
        task,
        automation_target,
        Finish {
            after,
            options: finish,
            ends_icon_capture: true,
        },
        cx,
    );
}

pub(crate) fn save_captured(image: image::DynamicImage, target: ScreenCaptureTarget, cx: &mut App) {
    let automation_target = crate::automation::screenshot_target(&target);
    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        crate::screenshot_output::play_screenshot_sound(
            crate::screenshot_output::ScreenshotSound::Shutter,
        );
        let capture_info = crate::screenshot_output::capture_info(&target);
        write_bundle(&target, image, capture_info, None).await
    });
    deliver(
        task,
        automation_target,
        Finish {
            after: None,
            options: CaptureOptions::default(),
            ends_icon_capture: false,
        },
        cx,
    );
}

/// How a finished capture is handed on.
struct Finish {
    after: Option<crate::screenshot_entry::AfterCapture>,
    options: CaptureOptions,
    /// Pairs the desktop-icons `begin_capture` this capture made.
    ends_icon_capture: bool,
}

fn deliver(
    task: gpui::Task<anyhow::Result<PathBuf>>,
    automation_target: Option<crate::automation::ScreenshotTarget>,
    finish: Finish,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let captured = match task.await {
            Ok(png) => {
                tracing::info!(path = %png.display(), "screenshot captured");
                Some(png)
            }
            Err(error) => {
                tracing::error!("screenshot capture failed: {error:#}");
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
            } = finish;
            if ends_icon_capture {
                crate::desktop_icons::end_capture(cx);
            }
            app_windows::screenshot_finished(
                captured,
                editor_choice,
                rule_deletes,
                after,
                options,
                cx,
            );
        });
    })
    .detach();
}

/// Capture, then write the `.cap` bundle. Returns the PNG path, which is what
/// the Tauri command returns (`NewScreenshotAdded.path` is the PNG, not the
/// bundle).
async fn capture_and_write(
    target: ScreenCaptureTarget,
    frozen: Option<FrozenCrop>,
    cursor: Option<(crate::capture_overlay::cursor::CursorShot, ((f64, f64), f64))>,
    window_shot: Option<WindowShotPlan>,
) -> anyhow::Result<PathBuf> {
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
                None => cap_recording::screenshot::capture_screenshot(target.clone())
                    .await
                    .context("capturing the desktop")?,
            };
            let display = target.display().map(|display| display.id());
            let composed = tokio::task::spawn_blocking(move || {
                crate::window_shot::compose_desktop(
                    desktop,
                    display.as_ref(),
                    plan.settings,
                    &plan.wallpaper,
                )
            })
            .await
            .context("the desktop placement task died")?;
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
        (None, None) => (
            cap_recording::screenshot::capture_screenshot(target.clone())
                .await
                .context("capturing the screenshot")?,
            None,
        ),
    };
    let image = match cursor {
        Some((shot, (origin, points_wide))) if points_wide > 0. => {
            let scale = image.width() as f64 / points_wide;
            crate::capture_overlay::cursor::composite(image, &shot, origin, scale)
        }
        _ => image,
    };

    let capture_info = crate::screenshot_output::capture_info(&target);
    write_bundle(&target, image, capture_info, bare_window).await
}

async fn write_bundle(
    target: &ScreenCaptureTarget,
    image: image::DynamicImage,
    capture_info: crate::screenshot_output::CaptureInfo,
    bare_window: Option<crate::window_shot::Sidecar>,
) -> anyhow::Result<PathBuf> {
    let base = crate::library::screenshots_dir();
    std::fs::create_dir_all(&base)
        .with_context(|| format!("creating screenshots dir {}", base.display()))?;

    // The same naming chain `create_project_dir` uses for recordings: default
    // template only (the custom-template deviation recordings already have),
    // then sanitized and uniqued against the directory.
    let target_name = target.title().unwrap_or_else(|| "Unknown".into());
    let now = chrono::Local::now();
    let pretty_name = format!(
        "{} ({}) {} {}",
        target_name,
        target.kind_str(),
        now.format("%Y-%m-%d"),
        now.format("%I.%M %p"),
    );
    let filename = crate::recording::project_bundle_filename(&pretty_name);
    let bundle = crate::screenshot_output::claim_new_dir(&base, &filename)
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
    if crate::screenshot_output::prepare_capture(
        &bundle,
        &capture_info,
        &mut config,
        (image.width(), image.height()),
    ) {
        crate::screenshot_canvas::background::apply_default_preset(&mut config, (image.width(), image.height()));
    }
    config
        .write(&bundle)
        .map_err(|e| anyhow!("saving screenshot project config: {e}"))?;

    write_image_and_sidecar(&bundle, image, bare_window).await
}

/// Writes the screenshot and, for a window capture, the bare window beside
/// it, side by side, and returns only once both are on disk: whatever opens
/// the bundle next (the editor, the card) finds them whole. Side by side,
/// the wait is the slower of the two writes, not both.
async fn write_image_and_sidecar(
    bundle: &std::path::Path,
    image: image::DynamicImage,
    bare_window: Option<crate::window_shot::Sidecar>,
) -> anyhow::Result<PathBuf> {
    let sidecar = bare_window.map(|sidecar| {
        let bundle = bundle.to_path_buf();
        tokio::task::spawn_blocking(move || crate::window_shot::write_sidecar(&bundle, sidecar))
    });
    let png = bundle.join("original.png");
    write_png(png.clone(), image).await?;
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

/// The Tauri encode settings (`recording.rs:2987-3016`): RGB stays RGB, a
/// capture past 8MP trades compression for speed, adaptive filtering either
/// way. Blocking work, so off the runtime workers.
async fn write_png(path: PathBuf, image: image::DynamicImage) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || {
        let width = image.width();
        let height = image.height();
        let color_type = match &image {
            image::DynamicImage::ImageRgba8(_) => image::ColorType::Rgba8,
            _ => image::ColorType::Rgb8,
        };
        let compression = if (width as u64).saturating_mul(height as u64) > 8_000_000 {
            image::codecs::png::CompressionType::Fast
        } else {
            image::codecs::png::CompressionType::Default
        };
        let data = image.into_bytes();

        let file =
            std::fs::File::create(&path).with_context(|| format!("creating {}", path.display()))?;
        cap_gpui_kernels::codec::write_png_file(
            file,
            &data,
            width,
            height,
            color_type.into(),
            compression,
            image::codecs::png::FilterType::Adaptive,
        )
        .context("encoding the screenshot PNG")
    })
    .await
    .context("the PNG encode task died")?
}

#[cfg(test)]
mod write_tests {
    use super::*;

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
        let png = write_image_and_sidecar(dir.path(), shot, Some(sidecar))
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
