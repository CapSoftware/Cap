//! Protected recording on Windows: the capture helper role and the Studio
//! settings it implies.

use cap_recording::{screen_capture::ScreenCaptureTarget, studio_recording};

/// Runs this process as a capture helper and exits when it was started as
/// one (`--capture-helper`). Called before logging and the single-instance
/// check, like the other helper roles.
pub(crate) fn run_if_requested() {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == cap_recording::standby_windows::HELPER_ARG)
    {
        // The same DPI awareness GPUI gives the app, so display sizes and
        // positions read the same in a helper as in the app.
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    }
    if let Some(code) = cap_recording::standby_windows::run_if_requested() {
        std::process::exit(code);
    }
}

fn protected(settings: &crate::store::GeneralSettings, target: &ScreenCaptureTarget) -> bool {
    settings.protected_recording
        && matches!(
            target,
            ScreenCaptureTarget::Display { .. }
                | ScreenCaptureTarget::Window { .. }
                | ScreenCaptureTarget::Area { .. }
        )
}

/// With protected recording on, a Studio recording of a display, window or
/// area writes through the separate writer process into fragmented files and
/// captures the screen in two helper processes. Off, nothing changes.
pub(crate) fn apply(
    builder: studio_recording::ActorBuilder,
    settings: &crate::store::GeneralSettings,
    target: &ScreenCaptureTarget,
) -> studio_recording::ActorBuilder {
    if !protected(settings, target) {
        return builder.with_capture_helpers(false);
    }
    builder
        .with_fragmented(true)
        .with_out_of_process_muxer(true)
        .with_capture_helpers(true)
}
