//! What kind of input a microphone is, from how it connects. macOS only: the
//! audio system says it there (the transport type); elsewhere every input is
//! [`InputKind::Other`].

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    /// The computer's own microphone.
    BuiltIn,
    /// Hardware on a cable: USB, Thunderbolt, PCI, FireWire.
    Wired,
    /// A Bluetooth headset or microphone.
    Bluetooth,
    /// Anything else: virtual (a noise-gated or loopback microphone),
    /// aggregate, Continuity, AirPlay, unknown.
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

/// What Auto records when the Mac's lid is closed, which cuts the built-in
/// microphone in hardware (it opens and sends exact zeros): `current` (the
/// feed's input, else the system default) unless it is the built-in
/// microphone, then the first wired input, else the first Bluetooth one,
/// else still the built-in microphone. Virtual inputs (loopback,
/// noise-gated) and Continuity (an iPhone that may be in a pocket) are never
/// chosen for the person.
pub fn choose_lid_closed(
    current: Option<(String, InputKind)>,
    inputs: &[(String, InputKind)],
) -> Option<String> {
    let (current, kind) = current?;
    if kind != InputKind::BuiltIn {
        return Some(current);
    }
    [InputKind::Wired, InputKind::Bluetooth]
        .into_iter()
        .find_map(|wanted| inputs.iter().find(|(_, kind)| *kind == wanted))
        .map_or(Some(current), |(name, _)| Some(name.clone()))
}

/// What Auto does with the lid closed when it already records `current`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LidClosedMove {
    Stay,
    MoveTo(String),
    /// The built-in microphone, and nothing else can hear the room.
    OnlyBuiltIn,
}

pub fn lid_closed_move(
    current: (String, InputKind),
    inputs: &[(String, InputKind)],
) -> LidClosedMove {
    if current.1 != InputKind::BuiltIn {
        return LidClosedMove::Stay;
    }
    let built_in = current.0.clone();
    match choose_lid_closed(Some(current), inputs) {
        Some(name) if name != built_in => LidClosedMove::MoveTo(name),
        _ => LidClosedMove::OnlyBuiltIn,
    }
}

/// Automatic picked while a note records with the lid closed: what Start
/// would record from `current` (the feed's input, else the system default),
/// and whether that is the built-in microphone with nothing else to hear.
pub fn lid_closed_pick(
    current: (String, InputKind),
    inputs: &[(String, InputKind)],
) -> (String, bool) {
    match lid_closed_move(current.clone(), inputs) {
        LidClosedMove::Stay => (current.0, false),
        LidClosedMove::MoveTo(name) => (name, false),
        LidClosedMove::OnlyBuiltIn => (current.0, true),
    }
}

/// Whether the Mac's lid is closed (IOPMrootDomain's AppleClamshellState).
/// False on a Mac without a lid, when it can't be read, and off macOS.
/// Debug builds: `CAP_GPUI_MEETING_LID=closed|open` says so instead.
pub fn lid_closed() -> bool {
    if cfg!(debug_assertions)
        && let Ok(lid) = std::env::var("CAP_GPUI_MEETING_LID")
    {
        return lid.trim() == "closed";
    }
    #[cfg(target_os = "macos")]
    {
        macos::lid_closed()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// Debug builds: `CAP_GPUI_MEETING_INPUT_KIND=<name>=builtin|wired|bluetooth|other;...`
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
            "bluetooth" => Some(InputKind::Bluetooth),
            "other" => Some(InputKind::Other),
            _ => None,
        }
    })
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};

    use cidre::core_audio::{DeviceTransportType, System};
    use core_foundation::{
        base::{CFType, TCFType, kCFAllocatorDefault},
        boolean::CFBoolean,
        string::CFString,
    };

    use super::InputKind;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingService(main_port: u32, matching: *mut c_void) -> u32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: core_foundation::string::CFStringRef,
            allocator: core_foundation::base::CFAllocatorRef,
            options: u32,
        ) -> core_foundation::base::CFTypeRef;
        fn IOObjectRelease(object: u32) -> i32;
    }

    pub fn lid_closed() -> bool {
        // SAFETY: IOServiceGetMatchingService takes the matching dictionary
        // (a null one finds nothing); the service and the property are
        // released here.
        unsafe {
            let service =
                IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
            if service == 0 {
                return false;
            }
            let key = CFString::from_static_string("AppleClamshellState");
            let value = IORegistryEntryCreateCFProperty(
                service,
                key.as_concrete_TypeRef(),
                kCFAllocatorDefault,
                0,
            );
            IOObjectRelease(service);
            if value.is_null() {
                return false;
            }
            CFType::wrap_under_create_rule(value)
                .downcast::<CFBoolean>()
                .is_some_and(bool::from)
        }
    }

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
            DeviceTransportType::BLUETOOTH | DeviceTransportType::BLUETOOTH_LE => {
                InputKind::Bluetooth
            }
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

        #[test]
        fn the_lid_reads_without_failing() {
            // A Mac without a lid (the CI runners) has no clamshell state.
            let _ = lid_closed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(name: &str, kind: InputKind) -> (String, InputKind) {
        (name.to_string(), kind)
    }

    #[test]
    fn a_closed_lid_moves_auto_off_the_built_in_microphone_only() {
        let built_in = input("MacBook Pro Microphone", InputKind::BuiltIn);
        let usb = input("HD Pro Webcam C920", InputKind::Wired);
        let airpods = input("AirPods", InputKind::Bluetooth);
        let virtual_mic = input("BlackHole 2ch", InputKind::Other);
        let iphone = input("iPhone Microphone", InputKind::Other);
        let all = [
            built_in.clone(),
            virtual_mic.clone(),
            airpods.clone(),
            usb.clone(),
        ];
        assert_eq!(
            choose_lid_closed(Some(built_in.clone()), &all),
            Some(usb.0.clone()),
            "wired first"
        );
        assert_eq!(
            choose_lid_closed(Some(built_in.clone()), &[built_in.clone(), airpods.clone()]),
            Some(airpods.0.clone())
        );
        assert_eq!(
            choose_lid_closed(
                Some(built_in.clone()),
                &[built_in.clone(), virtual_mic.clone(), iphone.clone()]
            ),
            Some(built_in.0.clone()),
            "virtual and Continuity inputs don't count"
        );
        assert_eq!(
            choose_lid_closed(Some(built_in.clone()), &[]),
            Some(built_in.0.clone())
        );
        assert_eq!(
            choose_lid_closed(Some(virtual_mic.clone()), &all),
            Some(virtual_mic.0.clone()),
            "already off the built-in microphone"
        );
        assert_eq!(
            choose_lid_closed(Some(airpods.clone()), &all),
            Some(airpods.0.clone())
        );
        assert_eq!(choose_lid_closed(None, &all), None);
    }

    #[test]
    fn a_note_already_on_a_microphone_moves_only_off_the_built_in_one() {
        let built_in = input("MacBook Pro Microphone", InputKind::BuiltIn);
        let usb = input("HD Pro Webcam C920", InputKind::Wired);
        let airpods = input("AirPods", InputKind::Bluetooth);
        let all = [built_in.clone(), usb.clone(), airpods.clone()];
        assert_eq!(lid_closed_move(usb.clone(), &all), LidClosedMove::Stay);
        assert_eq!(lid_closed_move(airpods.clone(), &all), LidClosedMove::Stay);
        assert_eq!(
            lid_closed_move(built_in.clone(), &all),
            LidClosedMove::MoveTo(usb.0.clone())
        );
        assert_eq!(
            lid_closed_move(built_in.clone(), &[built_in.clone()]),
            LidClosedMove::OnlyBuiltIn
        );
    }

    #[test]
    fn automatic_picked_during_a_note_with_the_lid_closed_never_goes_to_the_cut_off_microphone() {
        let built_in = input("MacBook Pro Microphone", InputKind::BuiltIn);
        let usb = input("HD Pro Webcam C920", InputKind::Wired);
        let airpods = input("AirPods", InputKind::Bluetooth);
        let virtual_mic = input("BlackHole 2ch", InputKind::Other);
        let iphone = input("iPhone Microphone", InputKind::Other);
        let all = [
            built_in.clone(),
            virtual_mic.clone(),
            airpods.clone(),
            usb.clone(),
        ];
        assert_eq!(
            lid_closed_pick(usb.clone(), &all),
            (usb.0.clone(), false),
            "the note on the wired microphone stays on it"
        );
        assert_eq!(
            lid_closed_pick(built_in.clone(), &all),
            (usb.0.clone(), false),
            "off the built-in microphone, wired first"
        );
        assert_eq!(
            lid_closed_pick(built_in.clone(), &[built_in.clone(), airpods.clone()]),
            (airpods.0.clone(), false)
        );
        assert_eq!(
            lid_closed_pick(
                built_in.clone(),
                &[built_in.clone(), virtual_mic.clone(), iphone.clone()]
            ),
            (built_in.0.clone(), true),
            "only the built-in microphone: the lid line"
        );
        assert_eq!(
            lid_closed_pick(virtual_mic.clone(), &all),
            (virtual_mic.0.clone(), false)
        );
    }
}
