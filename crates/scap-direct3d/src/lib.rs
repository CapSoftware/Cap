mod readback_schedule;

pub use readback_schedule::{
    EmissionClock, OverlapQueue, Push, accept_real_frame, codec_uses_overlapped_readback,
};

#[cfg(windows)]
#[path = "windows_lib.rs"]
mod windows_lib;
#[cfg(windows)]
pub use windows_lib::*;
