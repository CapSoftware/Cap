use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

use super::{AndroidError, adb};
use crate::{DeviceDescriptor, DevicePlatform, DeviceStatus};

const LIST_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_RETRY_AFTER: Duration = Duration::from_secs(5);
const WM_MARKER: &str = "__cap_wm__";
const DISPLAY_MARKER: &str = "__cap_display__";
const PROBE_COMMAND: &str = "getprop; echo __cap_wm__; wm size; echo __cap_display__; dumpsys display | grep -i roundedcorner | head -n 4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedDevice {
    pub serial: String,
    pub status: DeviceStatus,
    pub model: Option<String>,
    pub device: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DeviceInfo {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub marketing_name: Option<String>,
    pub product_device: Option<String>,
    pub sdk: Option<u32>,
    pub screen_size: Option<(u32, u32)>,
    pub corner_radius: Option<f32>,
    pub tablet: bool,
}

enum Probe {
    Pending,
    Done(Arc<DeviceInfo>),
    Failed(Instant),
}

static PROBES: LazyLock<Mutex<HashMap<String, Probe>>> = LazyLock::new(Default::default);

/// Whether an adb server answers, so a caller that just asked for one to be
/// started knows when listing is meaningful.
pub fn server_running() -> bool {
    adb::host_query("host:version", Duration::from_millis(300)).is_ok()
}

/// Whether every ready device has its details, so a one-shot listing can
/// wait for them instead of printing the bare serial.
pub fn probes_settled() -> bool {
    let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    !probes.values().any(|probe| matches!(probe, Probe::Pending))
}

pub fn list_devices() -> Vec<DeviceDescriptor> {
    let listing = match adb::host_query("host:devices-l", LIST_TIMEOUT) {
        Ok(listing) => listing,
        Err(err) => {
            tracing::debug!(%err, "android device listing unavailable");
            super::adb_server::ensure_started();
            return Vec::new();
        }
    };
    let devices = parse_devices_l(&listing);

    let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    probes.retain(|serial, _| {
        devices
            .iter()
            .any(|d| &d.serial == serial && d.status.is_ready())
    });

    devices
        .iter()
        .map(|listed| {
            let info = if listed.status.is_ready() {
                probed_info(&mut probes, &listed.serial)
            } else {
                None
            };
            descriptor(listed, info.as_deref())
        })
        .collect()
}

fn probed_info(probes: &mut HashMap<String, Probe>, serial: &str) -> Option<Arc<DeviceInfo>> {
    match probes.get(serial) {
        Some(Probe::Done(info)) => return Some(info.clone()),
        Some(Probe::Pending) => return None,
        Some(Probe::Failed(at)) if at.elapsed() < PROBE_RETRY_AFTER => return None,
        _ => {}
    }
    probes.insert(serial.to_string(), Probe::Pending);
    let owned = serial.to_string();
    let spawned = thread::Builder::new()
        .name("cap-android-probe".into())
        .spawn(move || {
            let result = probe(&owned);
            let mut probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(slot) = probes.get_mut(&owned) {
                *slot = match result {
                    Ok(info) => Probe::Done(Arc::new(info)),
                    Err(err) => {
                        tracing::debug!(%err, serial = %owned, "android device probe failed");
                        Probe::Failed(Instant::now())
                    }
                };
            }
        });
    if let Err(err) = spawned {
        tracing::debug!(%err, "could not start android device probe");
        probes.insert(serial.to_string(), Probe::Failed(Instant::now()));
    }
    None
}

pub(crate) fn cached_info(serial: &str) -> Option<Arc<DeviceInfo>> {
    let probes = PROBES.lock().unwrap_or_else(PoisonError::into_inner);
    match probes.get(serial) {
        Some(Probe::Done(info)) => Some(info.clone()),
        _ => None,
    }
}

pub(crate) fn probe(serial: &str) -> Result<DeviceInfo, AndroidError> {
    let output = adb::shell(serial, PROBE_COMMAND, PROBE_TIMEOUT)?;
    Ok(parse_probe_output(&output))
}

pub(crate) fn sdk_level(serial: &str) -> Result<Option<u32>, AndroidError> {
    if let Some(sdk) = cached_info(serial).and_then(|info| info.sdk) {
        return Ok(Some(sdk));
    }
    let output = adb::shell(serial, "getprop ro.build.version.sdk", LIST_TIMEOUT)?;
    Ok(output.trim().parse().ok())
}

fn descriptor(listed: &ListedDevice, info: Option<&DeviceInfo>) -> DeviceDescriptor {
    let manufacturer = info.and_then(|i| i.manufacturer.clone());
    let model = info
        .and_then(|i| i.model.clone())
        .or_else(|| listed.model.as_ref().map(|m| m.replace('_', " ")));
    let product_type = info
        .and_then(|i| i.product_device.clone())
        .or_else(|| listed.device.clone());
    DeviceDescriptor {
        id: DeviceDescriptor::id_for(DevicePlatform::Android, &listed.serial),
        platform: DevicePlatform::Android,
        name: display_name(
            manufacturer.as_deref(),
            info.and_then(|i| i.marketing_name.as_deref())
                .or(model.as_deref()),
        )
        .unwrap_or_else(|| listed.serial.clone()),
        manufacturer,
        model,
        product_type,
        screen_size: info.and_then(|i| i.screen_size),
        screen_corner_radius_px: info.and_then(|i| i.corner_radius),
        tablet: info.is_some_and(|i| i.tablet),
        status: listed.status,
    }
}

fn display_name(manufacturer: Option<&str>, model: Option<&str>) -> Option<String> {
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let manufacturer = manufacturer
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(capitalize);
    match (manufacturer, model) {
        (Some(maker), Some(model)) => {
            if model.to_lowercase().starts_with(&maker.to_lowercase()) {
                Some(model.to_string())
            } else {
                Some(format!("{maker} {model}"))
            }
        }
        (None, Some(model)) => Some(model.to_string()),
        (Some(maker), None) => Some(maker),
        (None, None) => None,
    }
}

fn capitalize(word: &str) -> String {
    if word.chars().any(char::is_uppercase) {
        return word.to_string();
    }
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub(crate) fn parse_devices_l(listing: &str) -> Vec<ListedDevice> {
    listing
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let split = line.find(char::is_whitespace)?;
            let serial = &line[..split];
            let rest = line[split..].trim_start();
            if serial.is_empty() || rest.is_empty() {
                return None;
            }
            let status = if rest.starts_with("no permissions") {
                DeviceStatus::NoPermission
            } else {
                match rest.split_whitespace().next().unwrap_or_default() {
                    "device" => DeviceStatus::Ready,
                    "unauthorized" | "authorizing" => DeviceStatus::Unauthorized,
                    _ => DeviceStatus::Offline,
                }
            };
            let field = |key: &str| {
                rest.split_whitespace()
                    .find_map(|token| token.strip_prefix(key))
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            };
            Some(ListedDevice {
                serial: serial.to_string(),
                status,
                model: field("model:"),
                device: field("device:"),
            })
        })
        .collect()
}

pub(crate) fn parse_probe_output(output: &str) -> DeviceInfo {
    let (props, rest) = output.split_once(WM_MARKER).unwrap_or((output, ""));
    let (wm, display) = rest.split_once(DISPLAY_MARKER).unwrap_or((rest, ""));
    let props = parse_getprop(props);
    let prop = |key: &str| {
        props
            .get(key)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    DeviceInfo {
        manufacturer: prop("ro.product.manufacturer"),
        model: prop("ro.product.model"),
        marketing_name: prop("ro.product.marketname")
            .or_else(|| prop("ro.product.vendor.marketname"))
            .or_else(|| prop("ro.config.marketing_name")),
        product_device: prop("ro.product.device"),
        sdk: prop("ro.build.version.sdk").and_then(|v| v.parse().ok()),
        screen_size: parse_wm_size(wm),
        corner_radius: parse_corner_radius(display),
        tablet: is_tablet(
            prop("ro.build.characteristics").as_deref(),
            parse_wm_size(wm),
            prop("ro.sf.lcd_density").and_then(|v| v.parse().ok()),
        ),
    }
}

/// Android's own line between phones and tablets: devices that say so, or a
/// shorter side of at least 600 density-independent pixels.
pub(crate) fn is_tablet(
    characteristics: Option<&str>,
    screen: Option<(u32, u32)>,
    density: Option<f64>,
) -> bool {
    if characteristics.is_some_and(|c| c.split(',').any(|part| part.trim() == "tablet")) {
        return true;
    }
    match (screen, density) {
        (Some((w, h)), Some(density)) if density > 0.0 => {
            f64::from(w.min(h)) * 160.0 / density >= 600.0
        }
        _ => false,
    }
}

pub(crate) fn parse_getprop(output: &str) -> HashMap<String, String> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (key, value) = line.split_once("]: [")?;
            let key = key.strip_prefix('[')?;
            let value = value.strip_suffix(']')?;
            Some((key.to_string(), value.to_string()))
        })
        .collect()
}

pub(crate) fn parse_wm_size(output: &str) -> Option<(u32, u32)> {
    let size_after = |label: &str| {
        output.lines().find_map(|line| {
            let (_, size) = line.trim().split_once(label)?;
            let (w, h) = size.trim().split_once('x')?;
            Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?))
        })
    };
    let (w, h) = size_after("Physical size:").or_else(|| size_after("size:"))?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((w.min(h), w.max(h)))
}

pub(crate) fn parse_corner_radius(output: &str) -> Option<f32> {
    let line = output
        .lines()
        .find(|line| line.contains("RoundedCorner{"))?;
    line.split("RoundedCorner{")
        .skip(1)
        .filter_map(|corner| {
            let value = corner.split("radius=").nth(1)?;
            let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .max()
        .filter(|&radius| radius > 0)
        .map(|radius| radius as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tablets_are_told_apart_from_phones() {
        assert!(is_tablet(Some("tablet"), None, None));
        assert!(is_tablet(Some("nosdcard,tablet"), None, None));
        assert!(is_tablet(None, Some((1600, 2560)), Some(320.0)));
        assert!(!is_tablet(Some("default"), Some((1080, 2400)), Some(420.0)));
        assert!(!is_tablet(None, None, None));
    }

    const DEVICES_L: &str = "emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1
37281FDJH00ABC         device usb:1-1 product:komodo model:Pixel_9_Pro device:komodo transport_id:4
R5CT1234XYZ            unauthorized usb:1-2 transport_id:5
0123456789ABCDEF       no permissions (missing udev rules? user is in the plugdev group); see [http://developer.android.com/tools/device.html] usb:3-1 transport_id:6
192.168.1.20:5555      offline transport_id:7
ZY22ABCDEF             authorizing usb:1-3 transport_id:8
";

    #[test]
    fn parses_adb_device_states() {
        let devices = parse_devices_l(DEVICES_L);
        let states: Vec<_> = devices
            .iter()
            .map(|d| (d.serial.as_str(), d.status))
            .collect();
        assert_eq!(
            states,
            vec![
                ("emulator-5554", DeviceStatus::Ready),
                ("37281FDJH00ABC", DeviceStatus::Ready),
                ("R5CT1234XYZ", DeviceStatus::Unauthorized),
                ("0123456789ABCDEF", DeviceStatus::NoPermission),
                ("192.168.1.20:5555", DeviceStatus::Offline),
                ("ZY22ABCDEF", DeviceStatus::Unauthorized),
            ]
        );
        assert_eq!(devices[1].model.as_deref(), Some("Pixel_9_Pro"));
        assert_eq!(devices[1].device.as_deref(), Some("komodo"));
        assert_eq!(devices[2].model, None);
        assert!(parse_devices_l("").is_empty());
        assert!(parse_devices_l("\n\n").is_empty());
    }

    #[test]
    fn unprobed_devices_use_the_adb_model() {
        let devices = parse_devices_l(DEVICES_L);
        let pixel = descriptor(&devices[1], None);
        assert_eq!(pixel.id, "android:37281FDJH00ABC");
        assert_eq!(pixel.name, "Pixel 9 Pro");
        assert_eq!(pixel.product_type.as_deref(), Some("komodo"));
        assert_eq!(pixel.status, DeviceStatus::Ready);
        let locked = descriptor(&devices[2], None);
        assert_eq!(locked.name, "R5CT1234XYZ");
        assert_eq!(locked.status, DeviceStatus::Unauthorized);
    }

    const PROBE: &str = "[dalvik.vm.heapsize]: [512m]
[ro.build.version.sdk]: [35]
[ro.product.device]: [komodo]
[ro.product.manufacturer]: [Google]
[ro.product.model]: [Pixel 9 Pro]
[ro.product.marketname]: []
__cap_wm__
Physical size: 1280x2856
Override size: 960x2142
__cap_display__
  mDisplayInfos=... roundedCorners RoundedCorners{[RoundedCorner{position=TopLeft, radius=137, center=Point(137, 137)}, RoundedCorner{position=TopRight, radius=137, center=Point(1143, 137)}, RoundedCorner{position=BottomRight, radius=140, center=Point(1140, 2716)}, RoundedCorner{position=BottomLeft, radius=140, center=Point(140, 2716)}]}
";

    #[test]
    fn parses_a_full_probe() {
        let info = parse_probe_output(PROBE);
        assert_eq!(
            info,
            DeviceInfo {
                manufacturer: Some("Google".into()),
                model: Some("Pixel 9 Pro".into()),
                marketing_name: None,
                product_device: Some("komodo".into()),
                sdk: Some(35),
                screen_size: Some((1280, 2856)),
                corner_radius: Some(140.0),
                tablet: false,
            }
        );
        let listed = parse_devices_l(DEVICES_L).remove(1);
        let d = descriptor(&listed, Some(&info));
        assert_eq!(d.name, "Google Pixel 9 Pro");
        assert_eq!(d.manufacturer.as_deref(), Some("Google"));
        assert_eq!(d.model.as_deref(), Some("Pixel 9 Pro"));
        assert_eq!(d.screen_size, Some((1280, 2856)));
        assert_eq!(d.screen_corner_radius_px, Some(140.0));
    }

    #[test]
    fn getprop_handles_crlf_and_junk() {
        let props = parse_getprop(
            "[ro.product.model]: [SM-S918B]\r\nnot a prop\r\n[ro.product.manufacturer]: [samsung]\r\n[empty]: []\r\n",
        );
        assert_eq!(props.get("ro.product.model").unwrap(), "SM-S918B");
        assert_eq!(props.get("ro.product.manufacturer").unwrap(), "samsung");
        assert_eq!(props.get("empty").unwrap(), "");
        assert_eq!(props.len(), 3);
    }

    #[test]
    fn wm_size_prefers_physical_and_is_portrait() {
        assert_eq!(
            parse_wm_size("Physical size: 1080x2400\nOverride size: 720x1600\n"),
            Some((1080, 2400))
        );
        assert_eq!(
            parse_wm_size("Physical size: 2560x1600\r\n"),
            Some((1600, 2560))
        );
        assert_eq!(parse_wm_size("Override size: 720x1600"), Some((720, 1600)));
        assert_eq!(parse_wm_size("cmd: Can't find service: window"), None);
        assert_eq!(parse_wm_size("Physical size: 0x0"), None);
    }

    #[test]
    fn corner_radius_formats() {
        assert_eq!(
            parse_corner_radius(
                "mRoundedCorners=RoundedCorners{[RoundedCorner{position=TopLeft, radius=86, center=Point(86, 86)}, RoundedCorner{position=TopRight, radius=86, center=Point(994, 86)}]}"
            ),
            Some(86.0)
        );
        assert_eq!(
            parse_corner_radius(
                "roundedCorners RoundedCorners{[RoundedCorner{position=TopLeft, radius=0, center=Point(0, 0)}, RoundedCorner{position=TopRight, radius=0, center=Point(0, 0)}]}"
            ),
            None
        );
        assert_eq!(parse_corner_radius("roundedCorners=null"), None);
        assert_eq!(parse_corner_radius(""), None);
    }

    #[test]
    fn names_avoid_repeating_the_maker() {
        assert_eq!(
            display_name(Some("samsung"), Some("SM-S918B")).as_deref(),
            Some("Samsung SM-S918B")
        );
        assert_eq!(
            display_name(Some("OnePlus"), Some("OnePlus 12")).as_deref(),
            Some("OnePlus 12")
        );
        assert_eq!(
            display_name(Some("Google"), Some("Pixel 9 Pro")).as_deref(),
            Some("Google Pixel 9 Pro")
        );
        assert_eq!(
            display_name(None, Some("Pixel 9")).as_deref(),
            Some("Pixel 9")
        );
        assert_eq!(display_name(Some(" "), Some("")), None);
    }

    #[test]
    fn marketing_name_wins_over_model() {
        let info = parse_probe_output(
            "[ro.product.manufacturer]: [Xiaomi]\n[ro.product.model]: [23078PND5G]\n[ro.product.marketname]: [Xiaomi 13T]\n",
        );
        let listed = ListedDevice {
            serial: "abc".into(),
            status: DeviceStatus::Ready,
            model: None,
            device: None,
        };
        assert_eq!(descriptor(&listed, Some(&info)).name, "Xiaomi 13T");
        assert_eq!(info.screen_size, None);
        assert_eq!(info.corner_radius, None);
    }
}
