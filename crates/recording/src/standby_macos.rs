//! Protected recording on macOS: screen capture runs in two helper processes
//! (the app binary started with `--capture-helper`), one active and one live
//! standby, and frames reach the pipeline as IOSurfaces over Mach. A take
//! starts on the pipeline's own stream, as an unprotected take does, so it
//! starts as quickly; the helpers start once it records and take the video
//! over with the first helper frame (`VideoGate`). System audio stays in the
//! pipeline process on its own stream, so a helper switch never touches it.
//! `standby` owns the protocol and failover rules.

mod frame;
mod helper;
mod keep;
mod pair;
mod process;
mod transport;

pub use helper::run_if_requested;
pub(crate) use helper::timestamp_ns;
pub use pair::{
    Deliver, HelperPair, Launch, PairEvent, PairStats, ROLE_ARG, SwitchRecord, VideoGate,
};

use std::sync::atomic::{AtomicBool, Ordering};

static PROTECTED: AtomicBool = AtomicBool::new(false);

/// Whether Studio recordings started from now on use capture helpers. The
/// app sets this from the Protected recording setting before each take.
pub fn set_protected(on: bool) {
    PROTECTED.store(on, Ordering::SeqCst);
}

pub fn protected() -> bool {
    PROTECTED.load(Ordering::SeqCst)
}

/// How helpers are started. `None` falls back to in-process capture.
pub fn launch(spec: String) -> Option<Launch> {
    helper_exe().map(|exe| Launch { exe, spec })
}

/// The helper runs from its own bundle next to the app,
/// `<exe dir>/../Helpers/Cap Capture Helper.app/Contents/MacOS/`, as the
/// small `cap-capture-helper` binary (or a copy of the app binary).
/// ScreenCaptureKit groups the processes of one bundle: a helper launched
/// from the app's own bundle while another Cap process is connecting to the
/// capture service never gets a frame (measured 12-16 on macOS 27: its link
/// to the service reconnects in a loop), while the same binary in another
/// bundle ran at 60 fps with the same timing. Without the helper bundle the
/// app binary itself is used; a helper that stalls is replaced, and capture
/// falls back to this process if none starts.
fn helper_exe() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("CAP_CAPTURE_HELPER_EXE") {
        return Some(path.into());
    }
    let exe = std::env::current_exe().ok()?;
    let bundle = exe
        .parent()?
        .join("../Helpers/Cap Capture Helper.app/Contents/MacOS");
    for name in [std::ffi::OsStr::new(HELPER_BINARY), exe.file_name()?] {
        let candidate = bundle.join(name);
        if candidate.exists() {
            return Some(candidate);
        }
    }
    tracing::warn!(
        path = %bundle.display(),
        "Capture helper bundle missing; helpers run from the app bundle"
    );
    Some(exe)
}

/// The helper binary's name inside the helper bundle.
pub const HELPER_BINARY: &str = "cap-capture-helper";

/// Now on the host clock, in nanoseconds: the clock capture frames carry.
pub fn host_now_ns() -> u64 {
    let ticks = unsafe { libc::mach_absolute_time() };
    let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
    unsafe { libc::mach_timebase_info(&mut info) };
    if info.denom == 0 {
        return ticks;
    }
    (u128::from(ticks) * u128::from(info.numer) / u128::from(info.denom)) as u64
}
