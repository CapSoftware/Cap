#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
use cap_recording::sources::screen_capture::ScreenCaptureTarget;

use crate::screenshot_output::CaptureInfo;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod macos;

pub(super) enum Screenshot {
    Standard(image::DynamicImage),
    #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
    Encoded(Encoded),
}

impl Screenshot {
    pub(super) fn dimensions_and_info(
        &self,
        info: CaptureInfo,
    ) -> anyhow::Result<((u32, u32), CaptureInfo)> {
        match self {
            Self::Standard(image) => Ok(((image.width(), image.height()), info)),
            #[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
            Self::Encoded(pair) => {
                let dimensions = image::ImageReader::with_format(
                    std::io::Cursor::new(&pair.png),
                    image::ImageFormat::Png,
                )
                .into_dimensions()?;
                // Core Image already converted this preview to sRGB.
                Ok((dimensions, CaptureInfo { srgb: true, ..info }))
            }
        }
    }
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(super) struct Encoded {
    pub(super) png: Vec<u8>,
    pub(super) heic: Option<Vec<u8>>,
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(super) fn can_capture_hdr(target: &ScreenCaptureTarget, frozen: bool, controls: bool) -> bool {
    match target {
        ScreenCaptureTarget::Window { .. } => true,
        ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. } => {
            !frozen && !controls
        }
        _ => false,
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) async fn capture_hdr(target: &ScreenCaptureTarget) -> Option<Encoded> {
    match macos::capture(target).await {
        Ok(pair) => Some(pair),
        Err(error) => {
            tracing::warn!("HDR screenshot unavailable, using SDR: {error:#}");
            None
        }
    }
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
impl Encoded {
    pub(super) async fn prepare(
        self,
        target: &ScreenCaptureTarget,
        plan: Option<super::WindowShotPlan>,
        cursor: Option<super::CaptureCursor>,
        notch: Option<crate::notch_crop::Band>,
    ) -> anyhow::Result<(Screenshot, Option<crate::window_shot::Sidecar>)> {
        if cursor.is_none() && notch.is_none() && plan.as_ref().is_none_or(|p| p.settings.is_bare())
        {
            return Ok((Screenshot::Encoded(self), None));
        }

        // Use the SDR frame from the same shutter for all editable decorations.
        let Self { png, heic } = self;
        let image = tokio::task::spawn_blocking(move || {
            image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        })
        .await??;
        let (image, sidecar) = match (target, plan) {
            (ScreenCaptureTarget::Window { id }, Some(plan)) => {
                crate::window_shot::compose_captured(
                    id.clone(),
                    cap_recording::screenshot::WindowScreenshot {
                        image,
                        has_system_shadow: false,
                    },
                    plan.settings,
                    plan.wallpaper,
                )
                .await?
            }
            (ScreenCaptureTarget::Display { .. }, Some(plan)) => {
                (super::place_desktop(image, target, plan).await?, None)
            }
            _ => (image, None),
        };
        let pair = tokio::task::spawn_blocking(move || -> image::ImageResult<Self> {
            let height = image.height();
            let rgba = super::finish_capture(image, cursor, notch).into_rgba8();
            // An uncropped original would put back rows the notch setting removed.
            let heic = heic.filter(|_| rgba.height() == height);
            let png = cap_gpui_kernels::codec::encode_png_rgba(
                rgba.as_raw(),
                rgba.width(),
                rgba.height(),
            )?;
            Ok(Self { png, heic })
        })
        .await??;
        Ok((Screenshot::Encoded(pair), sidecar))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

    #[tokio::test]
    async fn cropped_rows_cannot_reappear_in_the_hdr_original() {
        let display = ScreenCaptureTarget::Display {
            id: "7".parse().unwrap(),
        };
        let notch = crate::notch_crop::Band {
            top: 1.,
            display_height: 2.,
        };
        for (top, expected_height) in [(0, 1), (255, 2)] {
            let pixels = [top, top, top, 255, 11, 22, 33, 255];
            let pair = Encoded {
                png: cap_gpui_kernels::codec::encode_png_rgba(&pixels, 1, 2).unwrap(),
                heic: Some(b"hdr".to_vec()),
            };
            let (image, _) = pair
                .prepare(&display, None, None, Some(notch))
                .await
                .unwrap();
            let Screenshot::Encoded(pair) = image else {
                panic!("lost the encoded preview")
            };
            let preview = image::load_from_memory(&pair.png).unwrap().into_rgba8();
            assert_eq!(preview.height(), expected_height);
            assert_eq!(
                preview.get_pixel(0, expected_height - 1).0,
                [11, 22, 33, 255]
            );
            assert_eq!(pair.heic.is_some(), expected_height == 2);
        }
    }

    #[test]
    fn hdr_never_replaces_frozen_pixels_or_bypasses_bar_exclusion() {
        let display = ScreenCaptureTarget::Display {
            id: "7".parse().unwrap(),
        };
        let area = ScreenCaptureTarget::Area {
            screen: "7".parse().unwrap(),
            bounds: LogicalBounds::new(LogicalPosition::new(0., 0.), LogicalSize::new(640., 400.)),
        };
        for target in [display, area] {
            assert!(can_capture_hdr(&target, false, false));
            assert!(!can_capture_hdr(&target, true, false));
            assert!(!can_capture_hdr(&target, false, true));
            assert!(!can_capture_hdr(&target, true, true));
        }
        let window = ScreenCaptureTarget::Window {
            id: "8".parse().unwrap(),
        };
        assert!(can_capture_hdr(&window, false, true));
        assert!(can_capture_hdr(&window, true, false));
        assert!(can_capture_hdr(&window, true, true));
    }
}
