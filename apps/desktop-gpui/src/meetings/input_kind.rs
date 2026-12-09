//! What kind of input a microphone is, from how it connects. The audio system
//! says it on macOS (the transport type) and on Linux (the sound server's
//! device properties); on Windows every input is [`InputKind::Other`].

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
    #[cfg(target_os = "linux")]
    {
        linux::of(name)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = name;
        Some(InputKind::Other)
    }
}

/// What Auto records when the Mac's lid is closed, which cuts the built-in
/// microphone in hardware (it opens and sends exact zeros): `current` (the
/// feed's input, else the system default) unless it is the built-in
/// microphone, then the first of [`lid_candidates`], else still the built-in
/// microphone.
pub fn choose_lid_closed(
    current: Option<(String, InputKind)>,
    inputs: &[(String, InputKind)],
    prefs: &LidPrefs,
) -> Option<String> {
    let (current, kind) = current?;
    if kind != InputKind::BuiltIn {
        return Some(current);
    }
    Some(
        lid_candidates(inputs, prefs)
            .into_iter()
            .next()
            .unwrap_or(current),
    )
}

#[derive(Clone, Debug, Default)]
pub struct LidPrefs {
    /// Inputs a note has heard a second of loud sound from
    /// ([`heard_long_enough`]).
    pub heard: Vec<String>,
    /// Inputs on the same device as the default output: a speaker's or a
    /// DAC's own input, often with nothing behind it.
    pub output_paired: Vec<String>,
}

/// Where a closed lid may move Auto, best first: the inputs a note has
/// heard, then the ones that aren't the default output's own, then the rest;
/// in each, wired inputs before Bluetooth ones, otherwise in the order
/// listed. Virtual inputs (loopback, noise-gated) and Continuity (an iPhone
/// that may be in a pocket) are never chosen for the person.
pub fn lid_candidates(inputs: &[(String, InputKind)], prefs: &LidPrefs) -> Vec<String> {
    let rank = |name: &String| {
        if prefs.heard.contains(name) {
            0
        } else if prefs.output_paired.contains(name) {
            2
        } else {
            1
        }
    };
    let mut out = Vec::new();
    for group in 0..3 {
        for wanted in [InputKind::Wired, InputKind::Bluetooth] {
            out.extend(
                inputs
                    .iter()
                    .filter(|(name, kind)| *kind == wanted && rank(name) == group)
                    .map(|(name, _)| name.clone()),
            );
        }
    }
    out
}

/// One 100 ms stretch of an input, in dBFS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalFrame {
    pub rms_db: f32,
    pub peak_db: f32,
}

/// How many [`SignalFrame`]s an input on trial gets: 3 s.
pub const SIGNAL_FRAMES: usize = 30;
// The quietest 3 s heard from real microphones: an input with nothing
// behind it peaked at -68.5 dBFS (loudest frame -77.7, frames 1.5 dB
// apart); the quietest live room peaked at -55.1 (loudest frame -67.7,
// frames 7.8 dB apart); every other live microphone was 10-40 dB louder.
const ALIVE_FRAME_RMS_DB: f32 = -65.0;
const ALIVE_PEAK_DB: f32 = -55.0;
const ALIVE_SPREAD_DB: f32 = 6.0;
const FLOOR_DB: f32 = -120.0;
/// A note has heard an input once it sent this many loud frames (1 s): a
/// click or a connect pop from an input with nothing behind it is not enough.
const HEARD_LOUD_FRAMES: u32 = 10;

pub fn heard_long_enough(loud_frames: u32) -> bool {
    loud_frames >= HEARD_LOUD_FRAMES
}

impl SignalFrame {
    pub fn new(rms: f32, peak: f32) -> Self {
        let db = |x: f32| (20.0 * x.max(1e-6).log10()).max(FLOOR_DB);
        Self {
            rms_db: db(rms),
            peak_db: db(peak),
        }
    }

    pub fn loud(&self) -> bool {
        self.rms_db > ALIVE_FRAME_RMS_DB || self.peak_db > ALIVE_PEAK_DB
    }
}

/// Whether an input carries a real signal rather than a flat floor or exact
/// zeros (an input with nothing behind it): a loud frame, a loud peak, or a
/// level that moves as a room does.
pub fn real_signal(frames: &[SignalFrame]) -> bool {
    if frames.iter().any(SignalFrame::loud) {
        return true;
    }
    if frames.len() < 2 {
        return false;
    }
    let n = frames.len() as f32;
    let mean = frames.iter().map(|f| f.rms_db).sum::<f32>() / n;
    let variance = frames
        .iter()
        .map(|f| (f.rms_db - mean).powi(2))
        .sum::<f32>()
        / n;
    variance.sqrt() > ALIVE_SPREAD_DB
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
    prefs: &LidPrefs,
) -> LidClosedMove {
    if current.1 != InputKind::BuiltIn {
        return LidClosedMove::Stay;
    }
    let built_in = current.0.clone();
    match choose_lid_closed(Some(current), inputs, prefs) {
        Some(name) if name != built_in => LidClosedMove::MoveTo(name),
        _ => LidClosedMove::OnlyBuiltIn,
    }
}

/// A note left on an input a closed lid chose, waiting to go back to the
/// built-in microphone once the lid is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LidStayStep {
    /// Still so, or the lid can't be read: it is read again at the next look.
    Keep,
    /// Picked, moved or heard since: nothing more to watch.
    Forget,
    /// The lid is open, so the built-in microphone hears again.
    BackToBuiltIn,
}

/// What that note does at a look. `on_it`: the feed is still on that input
/// and the setting is still Automatic. `waiting`: it still has a reason to
/// go back (where it stays with the lid line, that the line still shows: it
/// goes once the input carries a real signal). The lid is only read while
/// both hold.
pub fn lid_stay_step(
    on_it: bool,
    waiting: bool,
    lid: impl FnOnce() -> Option<bool>,
) -> LidStayStep {
    if !on_it || !waiting {
        LidStayStep::Forget
    } else if lid() == Some(false) {
        LidStayStep::BackToBuiltIn
    } else {
        LidStayStep::Keep
    }
}

/// Where a note goes when the input a closed lid moved it to shows no real
/// signal: the first of `candidates` not tried yet. Never the built-in
/// microphone, which the closed lid has cut off.
pub fn next_lid_candidate(
    candidates: Vec<String>,
    tried: &[String],
    built_in: &str,
) -> Option<String> {
    candidates
        .into_iter()
        .find(|name| !tried.contains(name) && name != built_in)
}

/// What a closed-lid answer does once it arrives, which can be seconds after
/// it was asked for: nothing unless the lid is still known to be closed. With
/// the lid open the built-in microphone hears, and the note stays on it.
pub fn late_lid_move(step: LidClosedMove, lid: Option<bool>) -> LidClosedMove {
    if lid == Some(true) {
        step
    } else {
        LidClosedMove::Stay
    }
}

/// What a note does about a closed-lid move that a screen recording blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LidRetry {
    /// The screen recording still holds the feed.
    Wait,
    /// A microphone was picked by name since: that choice stands.
    Forget,
    /// The feed is free: the closed lid's choice is made again.
    Retry,
}

pub fn lid_retry_step(screen_idle: bool, automatic: bool) -> LidRetry {
    if !automatic {
        LidRetry::Forget
    } else if screen_idle {
        LidRetry::Retry
    } else {
        LidRetry::Wait
    }
}

/// Whether the closed lid's choice is made again after a pick that did not
/// open put the note back where it was: when Automatic was picked while that
/// one was still opening, so nothing has chosen for the closed lid yet.
pub fn rechoose_after_failed_pick(automatic: bool, lid: Option<bool>) -> bool {
    automatic && lid == Some(true)
}

/// The built-in microphone to move on from when a pick did not open: only a
/// pick the closed lid made for Automatic (`lid_built_in`: the built-in it
/// moved off) and only while the setting is still Automatic. Any other pick
/// that does not open leaves the note on its own microphone and says so.
pub fn failed_lid_pick(lid_built_in: Option<String>, automatic: bool) -> Option<String> {
    lid_built_in.filter(|_| automatic)
}

/// What follows when the input a closed lid chose has not opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailedLidMove {
    /// The note is still where the lid's move left it: it moves on.
    MoveOn,
    /// That very input was picked by name since: a pick that did not open,
    /// so the note goes back to the built-in microphone and says so.
    PickFailed,
    /// Picked or moved elsewhere since: that stands.
    Leave,
}

/// `on_it`: the note still records and the feed is still on that input.
/// `picked_it`: the setting now names that input.
pub fn failed_lid_move(on_it: bool, automatic: bool, picked_it: bool) -> FailedLidMove {
    match (on_it, automatic, picked_it) {
        (false, _, _) => FailedLidMove::Leave,
        (true, true, _) => FailedLidMove::MoveOn,
        (true, false, true) => FailedLidMove::PickFailed,
        (true, false, false) => FailedLidMove::Leave,
    }
}

/// Automatic picked while a note records with the lid closed: what Start
/// would record from `current` (the feed's input, else the system default),
/// and whether that is the built-in microphone with nothing else to hear.
pub fn lid_closed_pick(
    current: (String, InputKind),
    inputs: &[(String, InputKind)],
    prefs: &LidPrefs,
) -> (String, bool) {
    match lid_closed_move(current.clone(), inputs, prefs) {
        LidClosedMove::Stay => (current.0, false),
        LidClosedMove::MoveTo(name) => (name, false),
        LidClosedMove::OnlyBuiltIn => (current.0, true),
    }
}

/// What macOS names the aggregate it makes for an app's own audio engine:
/// it comes and goes with that engine and is no microphone of the person's.
const SYSTEM_AGGREGATE: &str = "CADefaultDeviceAggregate-";

/// Whether an input the computer lists is one a person can pick as their
/// microphone. Not the device Cap reads a note's computer audio through
/// (picked, it records the call as the person's voice), nor the audio
/// system's own aggregates.
pub fn pickable_input(name: &str) -> bool {
    name != cap_meeting_platform::CAPTURE_DEVICE_NAME && !name.starts_with(SYSTEM_AGGREGATE)
}

pub fn pickable_inputs(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter(|name| pickable_input(name))
        .collect()
}

/// Each of `names` with its kind, and the ones on the same device as the
/// default output (matched by the audio system's device, else by an
/// identical name), from one look at the audio system's devices. Asks the
/// audio system, so off the main thread.
pub fn survey(names: Vec<String>) -> (Vec<(String, InputKind)>, Vec<String>) {
    #[cfg(target_os = "macos")]
    {
        macos::survey(names)
    }
    #[cfg(target_os = "linux")]
    {
        linux::survey(names)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let inputs = names
            .into_iter()
            .map(|name| {
                let kind = forced(&name).unwrap_or(InputKind::Other);
                (name, kind)
            })
            .collect();
        (inputs, Vec::new())
    }
}

/// Whether the Mac's lid is closed (IOPMrootDomain's AppleClamshellState),
/// or on Linux logind's LidClosed. `None` on a Mac without a lid, when it
/// can't be read, and on Windows.
/// Debug builds: `CAP_GPUI_MEETING_LID=closed|open` says so instead, or
/// `@<path>` for a file holding one of them, so a note can see it change.
pub fn lid() -> Option<bool> {
    if cfg!(debug_assertions)
        && let Ok(lid) = std::env::var("CAP_GPUI_MEETING_LID")
    {
        let lid = match lid.strip_prefix('@') {
            Some(path) => std::fs::read_to_string(path).unwrap_or_default(),
            None => lid,
        };
        return Some(lid.trim() == "closed");
    }
    #[cfg(target_os = "macos")]
    {
        macos::lid()
    }
    #[cfg(target_os = "linux")]
    {
        linux::lid()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

pub fn lid_closed() -> bool {
    lid() == Some(true)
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

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{c_char, c_void};

    use cidre::core_audio::{Device, DeviceTransportType, System};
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

    pub fn lid() -> Option<bool> {
        // SAFETY: IOServiceGetMatchingService takes the matching dictionary
        // (a null one finds nothing); the service and the property are
        // released here.
        unsafe {
            let service =
                IOServiceGetMatchingService(0, IOServiceMatching(c"IOPMrootDomain".as_ptr()));
            if service == 0 {
                return None;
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
                return None;
            }
            CFType::wrap_under_create_rule(value)
                .downcast::<CFBoolean>()
                .map(bool::from)
        }
    }

    pub fn of(name: &str) -> Option<InputKind> {
        input_device(&System::devices().ok()?, name)
            .and_then(|device| device.transport_type().ok())
            .map(kind_for)
    }

    fn input_device<'a>(devices: &'a [Device], name: &str) -> Option<&'a Device> {
        devices.iter().find(|device| {
            device.name().is_ok_and(|n| n.to_string() == name)
                && device.streams().is_ok_and(|streams| {
                    streams
                        .iter()
                        .any(|stream| stream.direction().is_ok_and(|dir| dir == 1))
                })
        })
    }

    pub fn survey(names: Vec<String>) -> (Vec<(String, InputKind)>, Vec<String>) {
        let devices = System::devices().unwrap_or_default();
        let output = System::default_output_device().ok();
        let output_uid = output
            .as_ref()
            .and_then(|output| output.uid().ok())
            .map(|uid| uid.to_string());
        let output_name = output
            .as_ref()
            .and_then(|output| output.name().ok())
            .map(|name| name.to_string());
        let mut paired = Vec::new();
        let inputs = names
            .into_iter()
            .map(|name| {
                let device = input_device(&devices, &name);
                let kind = super::forced(&name)
                    .or_else(|| device.and_then(|d| d.transport_type().ok()).map(kind_for))
                    .unwrap_or(InputKind::Other);
                let on_output = match (device, output.as_ref()) {
                    (Some(input), Some(output)) => {
                        input.0.0 == output.0.0
                            || (output_uid.is_some()
                                && input.uid().ok().map(|uid| uid.to_string()) == output_uid)
                    }
                    _ => output_name.as_deref() == Some(name.as_str()),
                };
                if on_output {
                    paired.push(name.clone());
                }
                (name, kind)
            })
            .collect();
        (inputs, paired)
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
            let _ = lid();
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
    fn the_apps_own_capture_device_and_the_systems_aggregates_are_not_offered() {
        let listed = [
            "MacBook Pro Microphone",
            cap_meeting_platform::CAPTURE_DEVICE_NAME,
            "AirPods Pro",
            "CADefaultDeviceAggregate-3862-0",
            "BlackHole 2ch",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            pickable_inputs(listed),
            ["MacBook Pro Microphone", "AirPods Pro", "BlackHole 2ch"]
        );
        assert!(pickable_input("Cap meeting audio interface"));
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
            choose_lid_closed(Some(built_in.clone()), &all, &LidPrefs::default()),
            Some(usb.0.clone()),
            "wired first"
        );
        assert_eq!(
            choose_lid_closed(
                Some(built_in.clone()),
                &[built_in.clone(), airpods.clone()],
                &LidPrefs::default()
            ),
            Some(airpods.0.clone())
        );
        assert_eq!(
            choose_lid_closed(
                Some(built_in.clone()),
                &[built_in.clone(), virtual_mic.clone(), iphone.clone()],
                &LidPrefs::default()
            ),
            Some(built_in.0.clone()),
            "virtual and Continuity inputs don't count"
        );
        assert_eq!(
            choose_lid_closed(Some(built_in.clone()), &[], &LidPrefs::default()),
            Some(built_in.0.clone())
        );
        assert_eq!(
            choose_lid_closed(Some(virtual_mic.clone()), &all, &LidPrefs::default()),
            Some(virtual_mic.0.clone()),
            "already off the built-in microphone"
        );
        assert_eq!(
            choose_lid_closed(Some(airpods.clone()), &all, &LidPrefs::default()),
            Some(airpods.0.clone())
        );
        assert_eq!(choose_lid_closed(None, &all, &LidPrefs::default()), None);
    }

    #[test]
    fn a_note_already_on_a_microphone_moves_only_off_the_built_in_one() {
        let built_in = input("MacBook Pro Microphone", InputKind::BuiltIn);
        let usb = input("HD Pro Webcam C920", InputKind::Wired);
        let airpods = input("AirPods", InputKind::Bluetooth);
        let all = [built_in.clone(), usb.clone(), airpods.clone()];
        assert_eq!(
            lid_closed_move(usb.clone(), &all, &LidPrefs::default()),
            LidClosedMove::Stay
        );
        assert_eq!(
            lid_closed_move(airpods.clone(), &all, &LidPrefs::default()),
            LidClosedMove::Stay
        );
        assert_eq!(
            lid_closed_move(built_in.clone(), &all, &LidPrefs::default()),
            LidClosedMove::MoveTo(usb.0.clone())
        );
        assert_eq!(
            lid_closed_move(built_in.clone(), &[built_in.clone()], &LidPrefs::default()),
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
            lid_closed_pick(usb.clone(), &all, &LidPrefs::default()),
            (usb.0.clone(), false),
            "the note on the wired microphone stays on it"
        );
        assert_eq!(
            lid_closed_pick(built_in.clone(), &all, &LidPrefs::default()),
            (usb.0.clone(), false),
            "off the built-in microphone, wired first"
        );
        assert_eq!(
            lid_closed_pick(
                built_in.clone(),
                &[built_in.clone(), airpods.clone()],
                &LidPrefs::default()
            ),
            (airpods.0.clone(), false)
        );
        assert_eq!(
            lid_closed_pick(
                built_in.clone(),
                &[built_in.clone(), virtual_mic.clone(), iphone.clone()],
                &LidPrefs::default()
            ),
            (built_in.0.clone(), true),
            "only the built-in microphone: the lid line"
        );
        assert_eq!(
            lid_closed_pick(virtual_mic.clone(), &all, &LidPrefs::default()),
            (virtual_mic.0.clone(), false)
        );
    }

    /// #4680's choice, before the heard list.
    fn choose_before_heard(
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

    fn orders(items: &[(String, InputKind)]) -> Vec<Vec<(String, InputKind)>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        let mut out = Vec::new();
        for i in 0..items.len() {
            let mut rest = items.to_vec();
            let first = rest.remove(i);
            for mut order in orders(&rest) {
                order.insert(0, first.clone());
                out.push(order);
            }
        }
        out
    }

    #[test]
    fn with_nothing_heard_yet_the_lid_choice_is_the_one_before_the_heard_list() {
        let devices = [
            input("MacBook Pro Microphone", InputKind::BuiltIn),
            input("KT USB Audio", InputKind::Wired),
            input("HD Pro Webcam C920", InputKind::Wired),
            input("AirPods", InputKind::Bluetooth),
            input("Headset", InputKind::Bluetooth),
            input("BlackHole 2ch", InputKind::Other),
        ];
        for order in orders(&devices) {
            for current in devices.iter().cloned().map(Some).chain([None]) {
                assert_eq!(
                    choose_lid_closed(current.clone(), &order, &LidPrefs::default()),
                    choose_before_heard(current.clone(), &order),
                    "{current:?} {order:?}"
                );
            }
        }
    }

    fn names(inputs: &[&(String, InputKind)]) -> Vec<String> {
        inputs.iter().map(|(name, _)| name.clone()).collect()
    }

    #[test]
    fn a_closed_lid_prefers_heard_inputs_then_ones_apart_from_the_output() {
        let built_in = input("MacBook Pro Microphone", InputKind::BuiltIn);
        let kt = input("KT USB Audio", InputKind::Wired);
        let usb = input("HD Pro Webcam C920", InputKind::Wired);
        let interface = input("USB Interface", InputKind::Wired);
        let airpods = input("AirPods", InputKind::Bluetooth);
        let headset = input("Headset", InputKind::Bluetooth);
        let virtual_mic = input("BlackHole 2ch", InputKind::Other);
        let all = [
            built_in.clone(),
            airpods.clone(),
            kt.clone(),
            headset.clone(),
            usb.clone(),
            virtual_mic.clone(),
            interface.clone(),
        ];
        let prefs = |heard: &[&(String, InputKind)], paired: &[&(String, InputKind)]| LidPrefs {
            heard: names(heard),
            output_paired: names(paired),
        };
        assert_eq!(
            lid_candidates(&all, &prefs(&[&usb], &[])),
            names(&[&usb, &kt, &interface, &airpods, &headset]),
            "the heard input first, the rest as listed"
        );
        assert_eq!(
            lid_candidates(&all, &prefs(&[&interface, &usb], &[])),
            names(&[&usb, &interface, &kt, &airpods, &headset]),
            "heard ones in the order listed"
        );
        assert_eq!(
            lid_candidates(&all, &prefs(&[&headset, &interface], &[])),
            names(&[&interface, &headset, &kt, &usb, &airpods]),
            "heard ones first, wired before Bluetooth among them"
        );
        assert_eq!(
            lid_candidates(&all, &prefs(&[], &[&kt])),
            names(&[&usb, &interface, &airpods, &headset, &kt]),
            "the output's own input last, never left out"
        );
        assert_eq!(
            lid_candidates(&all, &prefs(&[&kt], &[&kt])),
            names(&[&kt, &usb, &interface, &airpods, &headset]),
            "heard beats being the output's own"
        );
        assert_eq!(
            lid_candidates(&all, &prefs(&[&virtual_mic], &[&virtual_mic])),
            lid_candidates(&all, &LidPrefs::default()),
            "a virtual input is never chosen"
        );
        assert_eq!(
            choose_lid_closed(Some(built_in.clone()), &all, &prefs(&[], &[&kt])),
            Some(usb.0.clone())
        );
        assert_eq!(
            lid_closed_move(built_in.clone(), &all, &prefs(&[&usb], &[])),
            LidClosedMove::MoveTo(usb.0.clone())
        );
        assert_eq!(
            lid_closed_move(kt.clone(), &all, &prefs(&[&usb], &[&kt])),
            LidClosedMove::Stay,
            "a note already off the built-in microphone stays"
        );
    }

    fn frames(levels: &[(f32, f32)]) -> Vec<SignalFrame> {
        levels
            .iter()
            .map(|&(rms_db, peak_db)| SignalFrame { rms_db, peak_db })
            .collect()
    }

    #[test]
    fn a_real_signal_is_a_loud_frame_a_loud_peak_or_a_moving_level() {
        let flat = |rms_db: f32, peak_db: f32| frames(&[(rms_db, peak_db); SIGNAL_FRAMES]);
        assert!(!real_signal(&flat(-120.0, -120.0)), "exact zeros");
        assert!(!real_signal(&flat(-80.0, -67.0)), "a flat -80 dBFS floor");
        assert!(!real_signal(&flat(-70.0, -57.0)), "a flat -70 dBFS floor");
        // A speaker's input with nothing behind it: loudest frame -77.7,
        // peak -68.5, the frames 1.5 dB apart.
        let floor: Vec<_> = (0..SIGNAL_FRAMES)
            .map(|i| (if i % 2 == 0 { -79.2 } else { -77.7 }, -68.5))
            .collect();
        assert!(!real_signal(&frames(&floor)));
        // The quietest room heard: loudest frame -67.7, peak -55.1, the
        // frames 7.8 dB apart.
        let room: Vec<_> = (0..SIGNAL_FRAMES)
            .map(|i| (if i % 2 == 0 { -83.3 } else { -67.7 }, -55.1))
            .collect();
        assert!(real_signal(&frames(&room)));
        // A gated microphone in silence: the accepted miss.
        let gated: Vec<_> = (0..SIGNAL_FRAMES)
            .map(|i| (if i % 2 == 0 { -92.6 } else { -88.0 }, -70.0))
            .collect();
        assert!(!real_signal(&frames(&gated)));
        let spread = |half: f32| -> Vec<SignalFrame> {
            frames(
                &(0..SIGNAL_FRAMES)
                    .map(|i| {
                        (
                            if i % 2 == 0 {
                                -80.0 - half
                            } else {
                                -80.0 + half
                            },
                            -60.0,
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };
        assert!(!real_signal(&spread(5.0)), "frames 5 dB apart");
        assert!(real_signal(&spread(6.5)), "frames 6.5 dB apart");
        let mut one_word = flat(-80.0, -67.0);
        one_word[17] = SignalFrame {
            rms_db: -60.0,
            peak_db: -48.0,
        };
        assert!(real_signal(&one_word), "a loud frame");
        let mut click = flat(-80.0, -67.0);
        click[3].peak_db = -50.0;
        assert!(real_signal(&click), "a loud peak");
        assert!(!real_signal(&[]));
    }

    #[test]
    fn a_note_left_on_a_silent_input_goes_back_only_once_the_lid_opens() {
        assert_eq!(lid_stay_step(true, true, || Some(true)), LidStayStep::Keep);
        assert_eq!(
            lid_stay_step(true, true, || Some(false)),
            LidStayStep::BackToBuiltIn
        );
        assert_eq!(
            lid_stay_step(true, true, || None),
            LidStayStep::Keep,
            "a lid that can't be read is not an open one"
        );
        // Picked or moved since, or the input has been heard: the lid is not
        // read at all.
        let unread = || -> Option<bool> { panic!("the lid was read") };
        assert_eq!(lid_stay_step(false, true, unread), LidStayStep::Forget);
        assert_eq!(lid_stay_step(true, false, unread), LidStayStep::Forget);
        assert_eq!(lid_stay_step(false, false, unread), LidStayStep::Forget);
    }

    #[test]
    fn a_silent_input_is_left_only_for_one_not_tried_and_never_for_the_built_in() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let all = names(&["Headset", "MacBook Pro Microphone", "Webcam"]);
        let built_in = "MacBook Pro Microphone";
        assert_eq!(
            next_lid_candidate(all.clone(), &names(&["Headset"]), built_in).as_deref(),
            Some("Webcam")
        );
        assert_eq!(
            next_lid_candidate(all.clone(), &names(&["Headset", "Webcam"]), built_in),
            None,
            "nothing left: the note stays where it is"
        );
        assert_eq!(next_lid_candidate(names(&[built_in]), &[], built_in), None);
    }

    #[test]
    fn an_input_that_did_not_open_is_passed_over_for_the_next_one() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let built_in = "MacBook Pro Microphone";
        let all = names(&["USB Audio", "AirPods"]);
        assert_eq!(
            next_lid_candidate(all.clone(), &names(&["USB Audio"]), built_in).as_deref(),
            Some("AirPods"),
            "the wired input did not open: the Bluetooth one is next"
        );
        // With none left, a silent input that opened keeps the note, and one
        // that did not open sends it back to the built-in microphone with the
        // lid line: also when an earlier input had opened silent.
        assert_eq!(
            next_lid_candidate(all, &names(&["USB Audio", "AirPods"]), built_in),
            None
        );
    }

    #[test]
    fn a_blocked_closed_lid_move_is_made_again_once_the_feed_is_free() {
        assert_eq!(lid_retry_step(false, true), LidRetry::Wait);
        assert_eq!(lid_retry_step(true, true), LidRetry::Retry);
        assert_eq!(
            lid_retry_step(true, false),
            LidRetry::Forget,
            "picked by name since"
        );
        assert_eq!(lid_retry_step(false, false), LidRetry::Forget);
    }

    #[test]
    fn a_failed_pick_under_automatic_with_the_lid_closed_gets_the_lid_choice() {
        assert!(rechoose_after_failed_pick(true, Some(true)));
        assert!(!rechoose_after_failed_pick(true, Some(false)), "lid open");
        assert!(
            !rechoose_after_failed_pick(true, None),
            "a lid that can't be read is not a closed one"
        );
        assert!(
            !rechoose_after_failed_pick(false, Some(true)),
            "a named microphone is set"
        );
    }

    #[test]
    fn a_failed_pick_moves_on_only_when_the_closed_lid_made_it_for_automatic() {
        let built_in = || Some("MacBook Pro Microphone".to_string());
        assert_eq!(failed_lid_pick(built_in(), true), built_in());
        assert_eq!(
            failed_lid_pick(built_in(), false),
            None,
            "a microphone was picked by name since"
        );
        assert_eq!(failed_lid_pick(None, true), None, "not a closed-lid move");
        assert_eq!(failed_lid_pick(None, false), None);
    }

    #[test]
    fn the_lids_input_picked_by_name_and_not_opening_is_a_failed_pick() {
        assert_eq!(failed_lid_move(true, true, false), FailedLidMove::MoveOn);
        assert_eq!(failed_lid_move(true, true, true), FailedLidMove::MoveOn);
        assert_eq!(
            failed_lid_move(true, false, true),
            FailedLidMove::PickFailed,
            "picked by name while it was opening, or after it failed"
        );
        assert_eq!(
            failed_lid_move(true, false, false),
            FailedLidMove::Leave,
            "another microphone was picked"
        );
        for (automatic, picked_it) in [(true, false), (true, true), (false, true), (false, false)] {
            assert_eq!(
                failed_lid_move(false, automatic, picked_it),
                FailedLidMove::Leave,
                "the note ended or the feed is elsewhere"
            );
        }
    }

    #[test]
    fn a_late_closed_lid_answer_moves_nothing_once_the_lid_is_open() {
        let to = || LidClosedMove::MoveTo("Webcam".into());
        assert_eq!(late_lid_move(to(), Some(true)), to());
        assert_eq!(late_lid_move(to(), Some(false)), LidClosedMove::Stay);
        assert_eq!(
            late_lid_move(to(), None),
            LidClosedMove::Stay,
            "a lid that can't be read is not a closed one"
        );
        assert_eq!(
            late_lid_move(LidClosedMove::OnlyBuiltIn, Some(false)),
            LidClosedMove::Stay,
            "no lid line with the lid open"
        );
        assert_eq!(
            late_lid_move(LidClosedMove::OnlyBuiltIn, Some(true)),
            LidClosedMove::OnlyBuiltIn
        );
    }

    #[test]
    fn a_frame_reads_its_level_in_dbfs() {
        let frame = SignalFrame::new(0.1, 1.0);
        assert!((frame.rms_db + 20.0).abs() < 0.01);
        assert!(frame.peak_db.abs() < 0.01);
        assert_eq!(SignalFrame::new(0.0, 0.0).rms_db, FLOOR_DB);
    }
}
