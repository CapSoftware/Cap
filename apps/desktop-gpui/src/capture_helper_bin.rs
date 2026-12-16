//! The capture helper process for protected recording, kept apart from the
//! app binary so the helper bundle stays small. See `standby_macos`.

fn main() {
    #[cfg(target_os = "macos")]
    cap_recording::standby_macos::run_if_requested();
    std::process::exit(2);
}
