//! The `--capture-helper` role on Linux. A protected Studio recording starts
//! two copies of the app in this role; each captures the screen and hands
//! its frames back (see `cap_recording::standby_linux`).

/// Runs the capture helper and exits when the app was started as one.
pub(crate) fn run_if_requested() {
    cap_recording::standby_linux::run_helper_if_requested();
}
