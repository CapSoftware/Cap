use std::path::Path;
#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
use std::path::PathBuf;

use super::policy::{PowerSource, SystemConditions, ThermalState};

pub(super) fn lower_background_thread_priority() {
    #[cfg(target_os = "macos")]
    unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, 15);
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN,
        };
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
        }
    }
}

pub(super) fn probe_system_conditions(cache_dir: &Path) -> SystemConditions {
    let cache_free_bytes = cap_utils::disk_space::free_bytes_for_path(cache_dir).ok();
    #[cfg(target_os = "macos")]
    {
        let (low_power_mode, thermal_state) = macos_process_info_conditions();
        SystemConditions {
            low_power_mode,
            power_source: macos_power_source(),
            thermal_state,
            cache_free_bytes,
        }
    }
    #[cfg(windows)]
    {
        let (low_power_mode, power_source) = windows_power_conditions();
        SystemConditions {
            low_power_mode,
            power_source,
            thermal_state: ThermalState::Unknown,
            cache_free_bytes,
        }
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        let (low_power_mode, power_source) = linux_power_conditions();
        SystemConditions {
            low_power_mode,
            power_source,
            thermal_state: thermal_zone_state(Path::new("/sys/class/thermal")),
            cache_free_bytes,
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_process_info_conditions() -> (bool, ThermalState) {
    use objc2::{class, msg_send, runtime::AnyObject};

    unsafe {
        let info: *mut AnyObject = msg_send![class!(NSProcessInfo), processInfo];
        if info.is_null() {
            return (false, ThermalState::Unknown);
        }
        let low_power: bool = msg_send![info, isLowPowerModeEnabled];
        let thermal_raw: isize = msg_send![info, thermalState];
        let thermal = match thermal_raw {
            0 => ThermalState::Nominal,
            1 => ThermalState::Fair,
            2 => ThermalState::Serious,
            3 => ThermalState::Critical,
            _ => ThermalState::Unknown,
        };
        (low_power, thermal)
    }
}

#[cfg(target_os = "macos")]
fn macos_power_source() -> PowerSource {
    use core_foundation::{
        array::{CFArray, CFArrayRef},
        base::{CFType, CFTypeRef, TCFType},
        dictionary::{CFDictionary, CFDictionaryRef},
        number::CFNumber,
        string::{CFString, CFStringRef},
    };

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPSCopyPowerSourcesInfo() -> CFTypeRef;
        fn IOPSCopyPowerSourcesList(blob: CFTypeRef) -> CFArrayRef;
        fn IOPSGetPowerSourceDescription(blob: CFTypeRef, ps: CFTypeRef) -> CFDictionaryRef;
        fn IOPSGetProvidingPowerSourceType(snapshot: CFTypeRef) -> CFStringRef;
    }

    unsafe {
        let blob_ref = IOPSCopyPowerSourcesInfo();
        if blob_ref.is_null() {
            return PowerSource::Unknown;
        }
        let _blob = CFType::wrap_under_create_rule(blob_ref);

        let providing_ref = IOPSGetProvidingPowerSourceType(blob_ref);
        if !providing_ref.is_null() && CFString::wrap_under_get_rule(providing_ref) == "AC Power" {
            return PowerSource::Ac;
        }

        let list_ref = IOPSCopyPowerSourcesList(blob_ref);
        if list_ref.is_null() {
            return PowerSource::Unknown;
        }
        let list: CFArray<CFType> = CFArray::wrap_under_create_rule(list_ref);
        if list.is_empty() {
            return PowerSource::Ac;
        }

        let type_key = CFString::new("Type");
        let state_key = CFString::new("Power Source State");
        let current_key = CFString::new("Current Capacity");
        let max_key = CFString::new("Max Capacity");

        let mut battery_pct: Option<u8> = None;
        for item in list.iter() {
            let desc_ref = IOPSGetPowerSourceDescription(blob_ref, item.as_CFTypeRef());
            if desc_ref.is_null() {
                continue;
            }
            let desc: CFDictionary<CFString, CFType> = CFDictionary::wrap_under_get_rule(desc_ref);

            if desc
                .find(&state_key)
                .and_then(|value| value.downcast::<CFString>())
                .is_some_and(|state| state == "AC Power")
            {
                return PowerSource::Ac;
            }
            if !desc
                .find(&type_key)
                .and_then(|value| value.downcast::<CFString>())
                .is_some_and(|kind| kind == "InternalBattery")
            {
                continue;
            }
            let current = desc
                .find(&current_key)
                .and_then(|value| value.downcast::<CFNumber>())
                .and_then(|n| n.to_i64());
            let max = desc
                .find(&max_key)
                .and_then(|value| value.downcast::<CFNumber>())
                .and_then(|n| n.to_i64());
            if let (Some(current), Some(max)) = (current, max)
                && max > 0
                && current >= 0
            {
                let pct = (current.saturating_mul(100) / max).clamp(0, 100) as u8;
                battery_pct = Some(battery_pct.map_or(pct, |prev| prev.min(pct)));
            }
        }

        match battery_pct {
            Some(percent) => PowerSource::Battery {
                percent: Some(percent),
            },
            None => PowerSource::Unknown,
        }
    }
}

#[cfg(windows)]
fn windows_power_conditions() -> (bool, PowerSource) {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = unsafe { std::mem::zeroed::<SYSTEM_POWER_STATUS>() };
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return (false, PowerSource::Unknown);
    }
    let low_power = (status.SystemStatusFlag & 1) != 0;
    let power = match status.ACLineStatus {
        1 => PowerSource::Ac,
        0 => PowerSource::Battery {
            percent: (status.BatteryLifePercent <= 100).then_some(status.BatteryLifePercent),
        },
        _ => PowerSource::Unknown,
    };
    (low_power, power)
}

#[cfg(all(not(target_os = "macos"), not(windows)))]
fn linux_power_conditions() -> (bool, PowerSource) {
    (
        power_saver_active(Path::new("/sys")),
        power_supply_source(Path::new("/sys/class/power_supply")),
    )
}

#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
pub(super) fn power_saver_active(root: &Path) -> bool {
    read_sysfs(root, "firmware/acpi/platform_profile") == "low-power"
        || read_sysfs(
            root,
            "devices/system/cpu/cpufreq/policy0/energy_performance_preference",
        ) == "power"
}

#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
pub(super) fn power_supply_source(root: &Path) -> PowerSource {
    let Ok(entries) = std::fs::read_dir(root) else {
        return PowerSource::Unknown;
    };
    let mut batteries = Vec::new();
    let mut discharging_ups = Vec::new();
    let mut plugged_in = false;
    let mut unclear_ups = false;
    for entry in entries.flatten() {
        let read = |name: &str| read_sysfs(&entry.path(), name);
        if read("scope") == "Device" || read("present") == "0" {
            continue;
        }
        match read("type").as_str() {
            "" => {}
            "UPS" => match read("status").as_str() {
                "Discharging" => discharging_ups.push(entry.path()),
                "" | "Unknown" => unclear_ups = true,
                _ => {}
            },
            "Battery" => {
                plugged_in |= read("status") == "Charging";
                batteries.push(entry.path());
            }
            _ => plugged_in |= read("online").parse::<u8>().is_ok_and(|online| online > 0),
        }
    }
    if !discharging_ups.is_empty() {
        let ups = combined_battery_percent(&discharging_ups);
        PowerSource::Battery {
            percent: if plugged_in || batteries.is_empty() {
                ups
            } else {
                ups.zip(combined_battery_percent(&batteries))
                    .map(|(ups, battery)| ups.min(battery))
            },
        }
    } else if plugged_in {
        PowerSource::Ac
    } else if !batteries.is_empty() {
        PowerSource::Battery {
            percent: combined_battery_percent(&batteries),
        }
    } else if unclear_ups {
        PowerSource::Unknown
    } else {
        PowerSource::Ac
    }
}

#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
fn combined_battery_percent(batteries: &[PathBuf]) -> Option<u8> {
    let read = |battery: &Path, name: &str| {
        let value = read_sysfs(battery, name).parse::<u32>().ok()?;
        Some(u128::from(value))
    };
    let percent = |battery: &PathBuf| Some(read(battery, "capacity")?.min(100));
    let weighted = |unit: &str| {
        let (mut stored, mut size) = (0, 0);
        for battery in batteries {
            let full = read(battery, &format!("{unit}_full")).filter(|full| *full > 0)?;
            let voltage = if unit == "energy" || batteries.len() == 1 {
                1
            } else {
                read(battery, "voltage_min_design").filter(|voltage| *voltage > 0)?
            };
            stored += voltage
                * match read(battery, &format!("{unit}_now")) {
                    Some(now) => now.min(full) * 100,
                    None => percent(battery)? * full,
                };
            size += voltage * full;
        }
        stored.checked_div(size)
    };
    let lowest = || {
        let percents: Option<Vec<_>> = batteries.iter().map(percent).collect();
        percents?.into_iter().min()
    };
    weighted("energy")
        .or_else(|| weighted("charge"))
        .or_else(lowest)
        .map(|percent| percent as u8)
}

#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
pub(super) fn thermal_zone_state(root: &Path) -> ThermalState {
    const MARGIN_MILLIDEGREES: i64 = 5_000;
    let Ok(entries) = std::fs::read_dir(root) else {
        return ThermalState::Unknown;
    };
    let mut state = ThermalState::Unknown;
    for entry in entries.flatten() {
        let read = |name: &str| read_sysfs(&entry.path(), name);
        let Ok(temperature) = read("temp").parse::<i64>() else {
            continue;
        };
        let limit = (0..)
            .map(|index| (index, read(&format!("trip_point_{index}_type"))))
            .take_while(|(_, kind)| !kind.is_empty())
            .filter(|(_, kind)| matches!(kind.as_str(), "hot" | "critical"))
            .filter_map(|(index, _)| read(&format!("trip_point_{index}_temp")).parse().ok())
            .filter(|limit: &i64| *limit > MARGIN_MILLIDEGREES)
            .min();
        match limit {
            Some(limit) if temperature >= limit - MARGIN_MILLIDEGREES => {
                return ThermalState::Serious;
            }
            Some(_) => state = ThermalState::Nominal,
            None => {}
        }
    }
    state
}

#[cfg(any(test, all(not(target_os = "macos"), not(windows))))]
fn read_sysfs(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join(name))
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}
