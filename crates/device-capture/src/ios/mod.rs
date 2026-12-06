#[cfg(target_os = "macos")]
mod macos;
pub mod usbmux;

#[cfg(target_os = "macos")]
pub use macos::*;

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::{DeviceDescriptor, DevicePlatform, DeviceStatus};

const INFO_TTL: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct CachedInfo {
    info: usbmux::LockdownInfo,
    #[cfg(target_os = "macos")]
    paired: bool,
    at: Instant,
}

static INFO_CACHE: Mutex<Option<HashMap<String, CachedInfo>>> = Mutex::new(None);

fn cached_info(device: &usbmux::UsbmuxDevice) -> CachedInfo {
    let mut cache = INFO_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(&device.udid)
        && hit.at.elapsed() < INFO_TTL
        && hit.info.product_type.is_some()
    {
        return hit.clone();
    }
    let info = usbmux::lockdown_info(device).unwrap_or_else(|err| {
        tracing::debug!(udid = %device.udid, "lockdown query failed: {err}");
        usbmux::LockdownInfo::default()
    });
    let entry = CachedInfo {
        info,
        #[cfg(target_os = "macos")]
        paired: usbmux::is_paired(&device.udid).unwrap_or(false),
        at: Instant::now(),
    };
    cache.insert(device.udid.clone(), entry.clone());
    entry
}

fn friendly_name(info: &usbmux::LockdownInfo) -> String {
    info.device_name
        .clone()
        .or_else(|| info.device_class.clone())
        .unwrap_or_else(|| "iPhone".to_string())
}

/// Every iOS device attached over USB. On macOS a device is `Ready` once it
/// is trusted and its screen capture interface is up; on Windows and Linux
/// iPhone recording isn't available, so attached devices report `NeedsMac`.
pub fn list_devices() -> Vec<DeviceDescriptor> {
    let usb_devices = match usbmux::list_devices() {
        Ok(devices) => devices.into_iter().filter(|d| d.usb).collect::<Vec<_>>(),
        Err(err) => {
            tracing::debug!("usbmuxd unavailable: {err}");
            Vec::new()
        }
    };

    #[cfg(target_os = "macos")]
    let capture_devices = list_capture_devices();

    let mut out = Vec::new();
    for device in &usb_devices {
        let cached = cached_info(device);
        #[cfg(target_os = "macos")]
        let status = {
            let key = usbmux::normalize_udid(&device.udid);
            let capturable = capture_devices
                .iter()
                .any(|c| usbmux::normalize_udid(&c.unique_id) == key);
            if capturable {
                DeviceStatus::Ready
            } else if !cached.paired {
                DeviceStatus::NeedsTrust
            } else {
                DeviceStatus::Connecting
            }
        };
        #[cfg(not(target_os = "macos"))]
        let status = DeviceStatus::NeedsMac;

        out.push(DeviceDescriptor {
            id: DeviceDescriptor::id_for(DevicePlatform::Ios, &device.udid),
            platform: DevicePlatform::Ios,
            name: friendly_name(&cached.info),
            manufacturer: Some("Apple".to_string()),
            model: cached.info.device_class.clone(),
            product_type: cached.info.product_type.clone(),
            screen_size: None,
            screen_corner_radius_px: None,
            tablet: cached
                .info
                .product_type
                .as_deref()
                .is_some_and(|t| t.starts_with("iPad"))
                || cached.info.device_class.as_deref() == Some("iPad"),
            status,
        });
    }

    #[cfg(target_os = "macos")]
    for capture in &capture_devices {
        let key = usbmux::normalize_udid(&capture.unique_id);
        if usb_devices
            .iter()
            .any(|d| usbmux::normalize_udid(&d.udid) == key)
        {
            continue;
        }
        out.push(DeviceDescriptor {
            id: DeviceDescriptor::id_for(DevicePlatform::Ios, &capture.unique_id),
            platform: DevicePlatform::Ios,
            name: capture.name.clone(),
            manufacturer: Some("Apple".to_string()),
            model: None,
            product_type: None,
            screen_size: None,
            screen_corner_radius_px: None,
            tablet: capture.name.contains("iPad"),
            status: DeviceStatus::Ready,
        });
    }

    out
}

/// The AVFoundation unique id for an iOS device id from [`list_devices`].
#[cfg(target_os = "macos")]
pub fn capture_unique_id(native_id: &str) -> Option<String> {
    let key = usbmux::normalize_udid(native_id);
    list_capture_devices()
        .into_iter()
        .find(|c| usbmux::normalize_udid(&c.unique_id) == key || c.unique_id == native_id)
        .map(|c| c.unique_id)
}
