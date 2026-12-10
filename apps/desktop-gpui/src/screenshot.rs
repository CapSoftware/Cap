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
use gpui::{App, Context, Window};

use crate::app_windows;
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
            .spawn(async move { crate::library::copy_file_to_path(&src, &dest) })
            .await;
        if let Err(error) = saved {
            tracing::error!("saving screenshot failed: {error}");
            crate::platform::alert_dialog(crate::i18n::tr::common::save(), &error.to_string());
        }
    })
    .detach();
}

pub fn take_screenshot(target: ScreenCaptureTarget, cx: &mut App) {
    if matches!(
        target,
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
    ) {
        // `capture_screenshot` rejects it too; failing here keeps the pickers
        // up instead of tearing them down for nothing.
        tracing::error!(kind = target.kind_str(), "not a screenshot target");
        return;
    }
    tracing::info!(kind = target.kind_str(), "taking a screenshot");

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
                cx.update(|cx| capture(target, cx));
            }
            // The picker is still up, so the user can try again.
            Err(error) => tracing::error!("screenshot capture failed: {error:#}"),
        })
        .detach();
        return;
    }
    capture(target, cx);
}

/// Set once the screenshot portal has answered a request: the permission it
/// may have asked for is granted for the rest of the session.
#[cfg(target_os = "linux")]
static WAYLAND_SCREENSHOTS_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn capture(target: ScreenCaptureTarget, cx: &mut App) {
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
            cx.update(|cx| capture_without_overlays(target, cx));
        })
        .detach();
        return;
    }
    capture_without_overlays(target, cx);
}

fn capture_without_overlays(target: ScreenCaptureTarget, cx: &mut App) {
    let settle = app_windows::prepare_for_screenshot_capture(cx);
    let automation_target = crate::automation::screenshot_target(&target);

    let task = gpui_tokio::Tokio::spawn_result(cx, async move {
        if settle {
            // The 150ms the Tauri command sleeps after hiding overlays
            // (`recording.rs:2893-2895`): the windows close synchronously but
            // the compositor needs a beat to actually drop them from screen.
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        capture_and_write(target).await
    });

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
        let (editor_choice, rule_deletes) = match (&captured, automation_target) {
            (Some(png), Some(target)) => {
                let choice = crate::automation::screenshot_editor_choice(Some(&target), png);
                let deletes = crate::automation::screenshot_rule_deletes(Some(&target), png);
                crate::automation::screenshot_taken(png.clone(), target);
                (choice, deletes)
            }
            _ => (None, false),
        };
        cx.update(|cx| app_windows::screenshot_finished(captured, editor_choice, rule_deletes, cx));
    })
    .detach();
}

/// Capture, then write the `.cap` bundle. Returns the PNG path, which is what
/// the Tauri command returns (`NewScreenshotAdded.path` is the PNG, not the
/// bundle).
async fn capture_and_write(target: ScreenCaptureTarget) -> anyhow::Result<PathBuf> {
    let request_hdr =
        hdr_capture_supported() && crate::store::GeneralSettings::load().capture_hdr_screenshots;
    let image = capture::capture(target.clone(), request_hdr)
        .await
        .context("capturing the screenshot")?;

    crate::app_sounds::AppSound::Notification.play();

    write_bundle(&crate::library::screenshots_dir(), target, image).await
}

async fn write_bundle(
    base: &std::path::Path,
    target: ScreenCaptureTarget,
    image: Screenshot,
) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(base)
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
    let bundle = loop {
        let candidate = cap_utils::ensure_unique_filename(&filename, base)
            .map_err(|e| anyhow!("unique filename: {e}"))?;
        let bundle = base.join(candidate);
        match std::fs::create_dir(&bundle) {
            Ok(()) => break bundle,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && bundle.exists() => {
                continue;
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("creating screenshot bundle {}", bundle.display()));
            }
        }
    };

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
    config
        .write(&bundle)
        .map_err(|e| anyhow!("saving screenshot project config: {e}"))?;

    let png = bundle.join("original.png");
    match image {
        Screenshot::Standard(image) => write_png(png.clone(), image).await?,
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        Screenshot::Encoded {
            png: standard,
            heic,
        } => {
            let path = png.clone();
            tokio::task::spawn_blocking(move || {
                hdr::write_encoded(&path, &standard, heic.as_deref())
            })
            .await
            .context("the HDR screenshot write task died")?
            .context("saving the screenshot")?;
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
        let image = capture::capture(target.clone(), request_hdr).await.unwrap();
        let png = write_bundle(base.path(), target.clone(), image)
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
            crate::library::copy_file_to_path(&original, &export).unwrap();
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
