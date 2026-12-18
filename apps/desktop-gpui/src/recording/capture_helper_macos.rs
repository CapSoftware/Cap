//! Protected recording on macOS: the capture helper role and the setting
//! that turns helpers on for a take.

use super::*;

/// A copy of Cap started as a capture helper records one target for the
/// recording that started it, then exits. Runs before logging and the
/// single-instance check.
pub(crate) fn run_if_requested() {
    cap_recording::standby_macos::run_if_requested();
}

/// Studio recordings of a display, window or area use capture helpers when
/// Protected recording is on. Instant mode never does.
pub(super) fn protected(config: &StartConfig, settings: &crate::store::GeneralSettings) -> bool {
    settings.protected_recording
        && config.mode == RecordingMode::Studio
        && matches!(
            config.target,
            ScreenCaptureTarget::Display { .. }
                | ScreenCaptureTarget::Area { .. }
                | ScreenCaptureTarget::Window { .. }
        )
}
