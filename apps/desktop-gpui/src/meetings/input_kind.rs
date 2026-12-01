//! What kind of input a microphone is, from how it connects. macOS only: the
//! audio system says it there (the transport type); elsewhere every input is
//! [`InputKind::Other`].

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// The computer's own microphone.
    BuiltIn,
    /// Hardware on a cable: USB, Thunderbolt, PCI, FireWire.
    Wired,
    /// Anything else: virtual (a noise-gated or loopback microphone),
    /// aggregate, Bluetooth, Continuity, AirPlay, unknown.
    Other,
}

impl InputKind {
    /// Exact zeros from it can only mean it is cut off (a closed lid): the
    /// built-in microphone never sends them on its own, while a virtual or
    /// wired microphone with a noise gate may between words, and Bluetooth
    /// may while it connects.
    pub fn zeros_mean_cut(self) -> bool {
        matches!(self, InputKind::BuiltIn)
    }
}

/// The input named `name`, as the microphone feed names it, or `None` when
/// the audio system can't say now (it is listing devices again, the input
/// just went away). Asks the audio system, so off the main thread.
pub fn of(name: &str) -> Option<InputKind> {
    if let Some(kind) = forced(name) {
        return Some(kind);
    }
    #[cfg(target_os = "macos")]
    {
        macos::of(name)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = name;
        Some(InputKind::Other)
    }
}

/// Debug builds: `CAP_GPUI_MEETING_INPUT_KIND=<name>=builtin|wired|other;...`
/// says what kind the named inputs are (a virtual device standing in for a
/// built-in microphone on a computer without one).
fn forced(name: &str) -> Option<InputKind> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let value = std::env::var("CAP_GPUI_MEETING_INPUT_KIND").ok()?;
    value.split(';').find_map(|entry| {
        let (input, kind) = entry.rsplit_once('=')?;
        (input.trim() == name).then_some(())?;
        match kind.trim() {
            "builtin" => Some(InputKind::BuiltIn),
            "wired" => Some(InputKind::Wired),
            "other" => Some(InputKind::Other),
            _ => None,
        }
    })
}

#[cfg(target_os = "macos")]
mod macos {
    use cidre::core_audio::{DeviceTransportType, System};

    use super::InputKind;

    pub fn of(name: &str) -> Option<InputKind> {
        System::devices()
            .ok()?
            .into_iter()
            .find(|device| {
                device.name().is_ok_and(|n| n.to_string() == name)
                    && device.streams().is_ok_and(|streams| {
                        streams
                            .iter()
                            .any(|stream| stream.direction().is_ok_and(|dir| dir == 1))
                    })
            })
            .and_then(|device| device.transport_type().ok())
            .map(kind_for)
    }

    pub fn kind_for(transport: DeviceTransportType) -> InputKind {
        match transport {
            DeviceTransportType::BUILT_IN => InputKind::BuiltIn,
            DeviceTransportType::USB
            | DeviceTransportType::THUNDERBOLT
            | DeviceTransportType::PCI
            | DeviceTransportType::FIRE_WIRE => InputKind::Wired,
            _ => InputKind::Other,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_the_built_in_microphone_counts_its_zeros_as_cut_off() {
            for (transport, cut) in [
                (DeviceTransportType::BUILT_IN, true),
                (DeviceTransportType::USB, false),
                (DeviceTransportType::THUNDERBOLT, false),
                (DeviceTransportType::PCI, false),
                (DeviceTransportType::FIRE_WIRE, false),
                (DeviceTransportType::VIRTUAL, false),
                (DeviceTransportType::AGGREGATE, false),
                (DeviceTransportType::BLUETOOTH, false),
                (DeviceTransportType::BLUETOOTH_LE, false),
                (DeviceTransportType::CONTINUITY_CAPTURE_WIRED, false),
                (DeviceTransportType::CONTINUITY_CAPTURE_WIRELESS, false),
                (DeviceTransportType::AIR_PLAY, false),
                (DeviceTransportType::UNKNOWN, false),
            ] {
                assert_eq!(kind_for(transport).zeros_mean_cut(), cut, "{transport:?}");
            }
        }
    }
}
