use cap_recording::sources::screen_capture::ScreenCaptureTarget;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod macos;

pub enum Screenshot {
    Standard(image::DynamicImage),
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    Encoded {
        png: Vec<u8>,
        heic: Option<Vec<u8>>,
    },
}

pub async fn capture(target: ScreenCaptureTarget, request_hdr: bool) -> anyhow::Result<Screenshot> {
    if request_hdr && super::hdr::hdr_capture_supported() {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        match macos::capture(&target).await {
            Ok(pair) => return Ok(pair),
            Err(error) => tracing::warn!("HDR screenshot unavailable, using SDR: {error:#}"),
        }
    }
    cap_recording::screenshot::capture_screenshot(target)
        .await
        .map(Screenshot::Standard)
}
