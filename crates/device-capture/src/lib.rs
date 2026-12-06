pub mod android;
mod clock;
pub mod ios;
pub mod pcm;

pub use clock::DeviceClock;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DevicePlatform {
    Ios,
    Android,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeviceStatus {
    Ready,
    Unauthorized,
    Locked,
    NeedsTrust,
    Connecting,
    NoPermission,
    Offline,
    NeedsMac,
}

impl DeviceStatus {
    pub fn is_ready(self) -> bool {
        matches!(self, Self::Ready)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescriptor {
    pub id: String,
    pub platform: DevicePlatform,
    pub name: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub product_type: Option<String>,
    pub screen_size: Option<(u32, u32)>,
    pub screen_corner_radius_px: Option<f32>,
    pub status: DeviceStatus,
}

impl DeviceDescriptor {
    pub fn id_for(platform: DevicePlatform, native_id: &str) -> String {
        match platform {
            DevicePlatform::Ios => format!("ios:{native_id}"),
            DevicePlatform::Android => format!("android:{native_id}"),
        }
    }

    pub fn parse_id(id: &str) -> Option<(DevicePlatform, &str)> {
        if let Some(rest) = id.strip_prefix("ios:") {
            return Some((DevicePlatform::Ios, rest));
        }
        if let Some(rest) = id.strip_prefix("android:") {
            return Some((DevicePlatform::Android, rest));
        }
        None
    }
}

/// Every phone or tablet attached to this computer, iOS first.
pub fn list_devices() -> Vec<DeviceDescriptor> {
    let mut devices = ios::list_devices();
    devices.extend(android::list_devices());
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_ids_round_trip() {
        let id = DeviceDescriptor::id_for(DevicePlatform::Android, "emulator-5554");
        assert_eq!(id, "android:emulator-5554");
        assert_eq!(
            DeviceDescriptor::parse_id(&id),
            Some((DevicePlatform::Android, "emulator-5554"))
        );
        let id = DeviceDescriptor::id_for(DevicePlatform::Ios, "00008120-001A2B3C4D5E6F70");
        assert_eq!(
            DeviceDescriptor::parse_id(&id),
            Some((DevicePlatform::Ios, "00008120-001A2B3C4D5E6F70"))
        );
        assert_eq!(DeviceDescriptor::parse_id("camera:1"), None);
    }
}
