use std::time::Duration;

use anyhow::{Context, bail};
use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use cidre::{cg, sc};
use core_foundation::base::TCFType;
use core_foundation::data::{CFData, CFDataRef};

use super::Encoded;

unsafe extern "C" {
    fn cap_capture_hdr_screenshot(
        filter: *const std::ffi::c_void,
        area: cg::Rect,
        png: *mut CFDataRef,
        heic: *mut CFDataRef,
    ) -> bool;
}

pub(super) async fn capture(target: &ScreenCaptureTarget) -> anyhow::Result<Encoded> {
    let content = tokio::time::timeout(Duration::from_secs(3), sc::ShareableContent::current())
        .await
        .context("shareable content timed out")?
        .map_err(|error| anyhow::anyhow!("reading shareable content: {error}"))?;
    let filter = match target {
        ScreenCaptureTarget::Display { id } | ScreenCaptureTarget::Area { screen: id, .. } => {
            scap_targets::Display::from_id(id)
                .and_then(|display| display.raw_handle().as_content_filter(content))
                .context("display no longer available")?
        }
        ScreenCaptureTarget::Window { id } => {
            let window = scap_targets::Window::from_id(id)
                .and_then(|window| window.raw_handle().as_sc(content))
                .context("window no longer available")?;
            sc::ContentFilter::with_desktop_independent_window(&window)
        }
        ScreenCaptureTarget::DesktopArea { .. }
        | ScreenCaptureTarget::CameraOnly
        | ScreenCaptureTarget::AudioOnly => {
            bail!("not a screenshot target")
        }
    };
    let area = match target {
        ScreenCaptureTarget::Area { bounds, .. } => cg::Rect::new(
            bounds.position().x(),
            bounds.position().y(),
            bounds.size().width(),
            bounds.size().height(),
        ),
        _ => cg::Rect::null(),
    };
    tokio::task::spawn_blocking(move || {
        let mut png = std::ptr::null();
        let mut heic = std::ptr::null();
        let filter_ptr = std::ptr::from_ref(filter.as_ref()).cast();
        if !unsafe { cap_capture_hdr_screenshot(filter_ptr, area, &mut png, &mut heic) } {
            bail!("ScreenCaptureKit did not return a usable screenshot");
        }
        let png = unsafe { CFData::wrap_under_create_rule(png) };
        let heic = (!heic.is_null()).then(|| unsafe { CFData::wrap_under_create_rule(heic) });
        Ok(Encoded {
            png: png.bytes().to_vec(),
            heic: heic.map(|data| data.bytes().to_vec()),
        })
    })
    .await?
}
