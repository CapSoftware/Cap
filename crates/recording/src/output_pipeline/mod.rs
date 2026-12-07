mod async_camera;
mod core;
mod device_passthrough;
pub mod ffmpeg;
#[cfg(any(windows, test))]
mod frame_pacing;
#[cfg(target_os = "macos")]
mod macos_fragmented_m4s;
#[cfg(target_os = "macos")]
mod macos_frame_convert;
#[cfg(any(windows, test))]
mod mjpeg;
#[cfg(target_os = "macos")]
mod oop_fragmented_m4s;
pub mod oop_muxer;
mod start_gate;

pub use async_camera::*;
pub use core::*;
pub use device_passthrough::*;
pub use ffmpeg::*;
pub use start_gate::*;

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct NativeCameraFrame {
    pub timestamp: cap_timestamp::Timestamp,
}

#[cfg(target_os = "linux")]
impl VideoFrame for NativeCameraFrame {
    fn timestamp(&self) -> cap_timestamp::Timestamp {
        self.timestamp
    }
}

#[cfg(target_os = "macos")]
pub use macos_fragmented_m4s::*;
#[cfg(target_os = "macos")]
pub use oop_fragmented_m4s::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "macos")]
mod device_native;
#[cfg(target_os = "macos")]
pub use device_native::*;

#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win_segmented;
#[cfg(windows)]
pub use win_segmented::*;

#[cfg(windows)]
mod win_segmented_camera;
#[cfg(windows)]
pub use win_segmented_camera::*;

#[cfg(windows)]
mod win_fragmented_m4s;
#[cfg(windows)]
pub use win_fragmented_m4s::*;

#[cfg(windows)]
mod oop_fragmented_m4s_win;
#[cfg(windows)]
pub use oop_fragmented_m4s_win::*;
