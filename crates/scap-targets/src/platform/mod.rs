#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(windows)]
mod win;
#[cfg(windows)]
mod win_display_identity;
#[cfg(windows)]
pub use win::*;
#[cfg(windows)]
pub use win_display_identity::DisplayIdentity;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
