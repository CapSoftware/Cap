use std::path::Path;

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
            thermal_state: ThermalState::Nominal,
            cache_free_bytes,
        }
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        let (low_power_mode, power_source) = linux_power_conditions();
        SystemConditions {
            low_power_mode,
            power_source,
            thermal_state: ThermalState::Nominal,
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

        let mut best_battery_pct: Option<u8> = None;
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
                best_battery_pct = Some(best_battery_pct.map_or(pct, |prev| prev.max(pct)));
            }
        }

        match best_battery_pct {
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
    let low_power = std::fs::read_to_string("/sys/firmware/acpi/platform_profile")
        .ok()
        .is_some_and(|profile| profile.trim() == "low-power");

    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return (low_power, PowerSource::Unknown);
    };

    let mut saw_battery = false;
    let mut best_battery_pct: Option<u8> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = std::fs::read_to_string(path.join("type")) else {
            continue;
        };
        match kind.trim() {
            "Mains" => {
                if std::fs::read_to_string(path.join("online"))
                    .ok()
                    .is_some_and(|online| online.trim() == "1")
                {
                    return (low_power, PowerSource::Ac);
                }
            }
            "Battery" => {
                saw_battery = true;
                let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
                if matches!(status.trim(), "Charging" | "Full") {
                    return (low_power, PowerSource::Ac);
                }
                if let Ok(cap) = std::fs::read_to_string(path.join("capacity"))
                    && let Ok(pct) = cap.trim().parse::<u8>()
                {
                    let pct = pct.min(100);
                    best_battery_pct = Some(best_battery_pct.map_or(pct, |prev| prev.max(pct)));
                }
            }
            _ => {}
        }
    }

    if !saw_battery {
        return (low_power, PowerSource::Ac);
    }
    match best_battery_pct {
        Some(percent) => (
            low_power,
            PowerSource::Battery {
                percent: Some(percent),
            },
        ),
        None => (low_power, PowerSource::Unknown),
    }
}
