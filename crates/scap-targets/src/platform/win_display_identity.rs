use super::DisplayImpl;
use std::mem;
use windows::{
    Win32::{
        Graphics::Gdi::{
            DISPLAY_DEVICE_STATE_FLAGS, DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW,
            MONITORINFOEXW,
        },
        UI::WindowsAndMessaging::EDD_GET_DEVICE_INTERFACE_NAME,
    },
    core::PCWSTR,
};

/// What stays the same about a monitor when Windows gives it a new handle, as
/// it does when the graphics driver restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayIdentity {
    interface_path: Option<String>,
    device_name: String,
    origin: (i32, i32),
    only_display: bool,
}

fn utf16_until_nul(text: &[u16]) -> String {
    let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..len])
}

impl DisplayIdentity {
    fn read(display: DisplayImpl, only_display: bool) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { GetMonitorInfoW(display.inner(), &mut info as *mut _ as *mut _) }.as_bool() {
            return None;
        }

        let mut monitor = DISPLAY_DEVICEW {
            cb: mem::size_of::<DISPLAY_DEVICEW>() as u32,
            DeviceName: [0; 32],
            DeviceString: [0; 128],
            StateFlags: DISPLAY_DEVICE_STATE_FLAGS(0),
            DeviceID: [0; 128],
            DeviceKey: [0; 128],
        };
        let interface_path = unsafe {
            EnumDisplayDevicesW(
                PCWSTR(info.szDevice.as_ptr()),
                0,
                &mut monitor,
                EDD_GET_DEVICE_INTERFACE_NAME,
            )
        }
        .as_bool()
        .then(|| utf16_until_nul(&monitor.DeviceID))
        .filter(|path| !path.is_empty());

        Some(Self {
            interface_path,
            device_name: utf16_until_nul(&info.szDevice),
            origin: (
                info.monitorInfo.rcMonitor.left,
                info.monitorInfo.rcMonitor.top,
            ),
            only_display,
        })
    }

    /// The monitor among `present` that is this one, or `None` when that
    /// cannot be told for certain: recording another screen is worse than
    /// waiting for the right one. A monitor whose interface is known to
    /// differ is never taken for it by name and place, because Windows gives
    /// a vanished monitor's name and place to one that is still connected.
    fn position_in(&self, present: &[DisplayIdentity]) -> Option<usize> {
        if self.interface_path.is_some() {
            let mut same_interface = present
                .iter()
                .enumerate()
                .filter(|(_, candidate)| candidate.interface_path == self.interface_path);
            if let Some((index, _)) = same_interface.next() {
                return same_interface.next().is_none().then_some(index);
            }
        }

        let mut same_place = present.iter().enumerate().filter(|(_, candidate)| {
            (self.interface_path.is_none() || candidate.interface_path.is_none())
                && candidate.device_name == self.device_name
                && candidate.origin == self.origin
        });
        if let Some((index, _)) = same_place.next() {
            return same_place.next().is_none().then_some(index);
        }

        (self.only_display && present.len() == 1).then_some(0)
    }
}

impl DisplayImpl {
    pub fn identity(&self) -> Option<DisplayIdentity> {
        let started = std::time::Instant::now();
        let displays = Self::list().len();
        let identity = DisplayIdentity::read(*self, displays == 1);
        tracing::debug!(
            micros = started.elapsed().as_micros() as u64,
            displays,
            read = identity.is_some(),
            "Read a display's identity"
        );
        identity
    }

    /// The display `identity` was read from, under whatever handle it has now.
    pub fn matching(identity: &DisplayIdentity) -> Option<Self> {
        let displays = Self::list();
        let only_display = displays.len() == 1;
        let started = std::time::Instant::now();
        let present = displays
            .iter()
            .map(|display| DisplayIdentity::read(*display, only_display))
            .collect::<Option<Vec<_>>>()?;
        let found = identity.position_in(&present);
        tracing::debug!(
            micros = started.elapsed().as_micros() as u64,
            displays = displays.len(),
            found = found.is_some(),
            "Looked for a display by its identity"
        );
        found.map(|index| displays[index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT: (i32, i32) = (0, 0);
    const RIGHT: (i32, i32) = (1920, 0);

    fn monitor(interface: Option<&str>, name: &str, origin: (i32, i32)) -> DisplayIdentity {
        DisplayIdentity {
            interface_path: interface.map(str::to_string),
            device_name: name.to_string(),
            origin,
            only_display: false,
        }
    }

    fn only(mut identity: DisplayIdentity) -> DisplayIdentity {
        identity.only_display = true;
        identity
    }

    #[test]
    fn a_restarted_driver_hands_the_same_monitor_a_new_name() {
        let recorded = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(Some("B"), r"\\.\DISPLAY4", RIGHT),
            monitor(Some("A"), r"\\.\DISPLAY5", LEFT),
        ];
        assert_eq!(recorded.position_in(&present), Some(1));
    }

    #[test]
    fn a_monitor_that_came_back_somewhere_else_is_still_the_same_monitor() {
        let recorded = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(Some("A"), r"\\.\DISPLAY2", RIGHT),
            monitor(Some("B"), r"\\.\DISPLAY1", LEFT),
        ];
        assert_eq!(recorded.position_in(&present), Some(0));
    }

    #[test]
    fn two_identical_monitors_swapped_are_told_apart_by_their_interface() {
        let recorded = monitor(Some("MODEL#UID1"), r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(Some("MODEL#UID2"), r"\\.\DISPLAY1", LEFT),
            monitor(Some("MODEL#UID1"), r"\\.\DISPLAY2", RIGHT),
        ];
        assert_eq!(recorded.position_in(&present), Some(1));
    }

    #[test]
    fn two_identical_monitors_swapped_without_an_interface_keep_waiting() {
        let recorded = monitor(None, r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(None, r"\\.\DISPLAY2", LEFT),
            monitor(None, r"\\.\DISPLAY1", RIGHT),
        ];
        assert_eq!(recorded.position_in(&present), None);
    }

    #[test]
    fn another_monitor_moved_into_the_recorded_ones_place_is_refused() {
        let recorded = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        let present = [monitor(Some("B"), r"\\.\DISPLAY1", LEFT)];
        assert_eq!(recorded.position_in(&present), None);
    }

    #[test]
    fn name_and_place_identify_a_monitor_when_an_interface_is_unknown() {
        let unnamed = monitor(None, r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(None, r"\\.\DISPLAY2", RIGHT),
            monitor(None, r"\\.\DISPLAY1", LEFT),
        ];
        assert_eq!(unnamed.position_in(&present), Some(1));

        let recorded = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        assert_eq!(recorded.position_in(&present), Some(1));
        let present = [
            monitor(Some("B"), r"\\.\DISPLAY2", RIGHT),
            monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
        ];
        assert_eq!(unnamed.position_in(&present), Some(1));
    }

    #[test]
    fn the_same_name_in_another_place_is_not_enough() {
        let recorded = monitor(None, r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(None, r"\\.\DISPLAY1", RIGHT),
            monitor(None, r"\\.\DISPLAY3", (3840, 0)),
        ];
        assert_eq!(recorded.position_in(&present), None);
    }

    #[test]
    fn the_only_display_is_followed_whatever_it_is_called_now() {
        let recorded = only(monitor(Some("A"), r"\\.\DISPLAY1", LEFT));
        let back = [monitor(Some("B"), r"\\.\DISPLAY7", (0, 0))];
        assert_eq!(recorded.position_in(&back), Some(0));

        let two = [
            monitor(Some("B"), r"\\.\DISPLAY7", LEFT),
            monitor(Some("C"), r"\\.\DISPLAY8", RIGHT),
        ];
        assert_eq!(recorded.position_in(&two), None);

        let one_of_two = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        assert_eq!(one_of_two.position_in(&back), None);
    }

    #[test]
    fn nothing_connected_keeps_waiting() {
        let recorded = only(monitor(Some("A"), r"\\.\DISPLAY1", LEFT));
        assert_eq!(recorded.position_in(&[]), None);
    }

    #[test]
    fn an_interface_reported_twice_is_ambiguous() {
        let recorded = monitor(Some("A"), r"\\.\DISPLAY1", LEFT);
        let present = [
            monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
            monitor(Some("A"), r"\\.\DISPLAY2", RIGHT),
        ];
        assert_eq!(recorded.position_in(&present), None);
    }

    fn layouts() -> Vec<Vec<DisplayIdentity>> {
        const FAR_RIGHT: (i32, i32) = (3840, 0);
        const ABOVE: (i32, i32) = (0, -1080);
        vec![
            vec![only(monitor(Some("A"), r"\\.\DISPLAY1", LEFT))],
            vec![only(monitor(None, r"\\.\DISPLAY1", LEFT))],
            vec![
                monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
                monitor(Some("B"), r"\\.\DISPLAY2", RIGHT),
            ],
            vec![
                monitor(Some("MODEL#UID1"), r"\\.\DISPLAY1", LEFT),
                monitor(Some("MODEL#UID2"), r"\\.\DISPLAY2", RIGHT),
            ],
            vec![
                monitor(None, r"\\.\DISPLAY1", LEFT),
                monitor(None, r"\\.\DISPLAY2", RIGHT),
            ],
            vec![
                monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
                monitor(None, r"\\.\DISPLAY2", RIGHT),
            ],
            vec![
                monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
                monitor(Some("B"), r"\\.\DISPLAY2", RIGHT),
                monitor(Some("C"), r"\\.\DISPLAY3", FAR_RIGHT),
            ],
            vec![
                monitor(Some("MODEL#UID1"), r"\\.\DISPLAY1", LEFT),
                monitor(Some("MODEL#UID2"), r"\\.\DISPLAY2", RIGHT),
                monitor(None, r"\\.\DISPLAY3", ABOVE),
            ],
            vec![
                monitor(None, r"\\.\DISPLAY1", LEFT),
                monitor(None, r"\\.\DISPLAY2", RIGHT),
                monitor(None, r"\\.\DISPLAY3", FAR_RIGHT),
            ],
            vec![
                monitor(Some("A"), r"\\.\DISPLAY1", LEFT),
                monitor(Some("A"), r"\\.\DISPLAY2", RIGHT),
                monitor(Some("B"), r"\\.\DISPLAY3", FAR_RIGHT),
            ],
        ]
    }

    #[test]
    fn on_an_unchanged_layout_every_monitor_is_itself_or_left_alone() {
        for layout in layouts() {
            for (index, recorded) in layout.iter().enumerate() {
                let found = recorded.position_in(&layout);
                assert!(
                    found.is_none() || found == Some(index),
                    "monitor {index} of {layout:?} was taken for monitor {found:?}"
                );
                let ambiguous = recorded.interface_path.is_some()
                    && layout
                        .iter()
                        .filter(|other| other.interface_path == recorded.interface_path)
                        .count()
                        > 1;
                assert_eq!(found.is_some(), !ambiguous);
            }
        }
    }

    #[test]
    fn a_monitor_whose_old_place_now_holds_another_is_found_where_it_is() {
        for layout in layouts().into_iter().filter(|layout| layout.len() > 1) {
            let mut rotated = layout.clone();
            rotated.rotate_left(1);
            for recorded in &layout {
                let found = recorded.position_in(&rotated);
                let expected = rotated.iter().position(|now| now == recorded);
                assert!(
                    found.is_none() || found == expected,
                    "{recorded:?} was taken for monitor {found:?} of {rotated:?}"
                );
            }
        }
    }

    #[test]
    fn every_connected_display_is_found_again_by_its_own_identity() {
        for display in DisplayImpl::list() {
            let Some(identity) = display.identity() else {
                continue;
            };
            let found = DisplayImpl::matching(&identity).expect("display found by its identity");
            assert_eq!(found.raw_id(), display.raw_id());
        }
    }
}
