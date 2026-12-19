pub fn resolution_cap(upload_mbps: Option<f64>) -> Option<u32> {
    let speed = upload_mbps.filter(|speed| speed.is_finite() && *speed > 0.0)?;
    if speed < 3.0 {
        Some(854)
    } else if speed < 6.0 {
        Some(1280)
    } else if speed < 12.0 {
        Some(1920)
    } else {
        None
    }
}

/// Some(None) means the user explicitly declined a lower resolution.
pub fn select_resolution(
    maximum: u32,
    choice: Option<Option<u32>>,
    auto: bool,
    recent: impl FnOnce() -> Option<u32>,
    probe: Option<u32>,
) -> u32 {
    let cap = match choice {
        Some(manual) => manual,
        None if auto => recent().or(probe),
        None => None,
    };
    apply_cap(maximum, cap)
}

pub fn apply_cap(configured: u32, measured: Option<u32>) -> u32 {
    measured.map_or(configured, |cap| configured.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_choice_or_disabled_auto_skips_bandwidth_lookup() {
        let unused = || panic!("unexpected bandwidth lookup");
        for (choice, auto, expected) in [
            (Some(None), true, 1920),
            (Some(Some(1280)), true, 1280),
            (Some(Some(3840)), false, 1920),
            (None, false, 1920),
        ] {
            assert_eq!(
                select_resolution(1920, choice, auto, unused, Some(854)),
                expected
            );
        }
    }

    #[test]
    fn auto_prefers_recording_throughput_then_probe_within_plan() {
        for (recent, probe, expected) in [
            (Some(1280), Some(854), 1280),
            (None, Some(854), 854),
            (None, Some(3840), 1920),
            (None, None, 1920),
        ] {
            assert_eq!(
                select_resolution(1920, None, true, || recent, probe),
                expected
            );
        }
    }

    #[test]
    fn invalid_or_unknown_measurements_preserve_existing_behavior() {
        for speed in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert_eq!(resolution_cap(speed), None);
        }
    }

    #[test]
    fn bandwidth_boundaries_select_long_edge_caps() {
        for (speed, cap) in [
            (2.99, Some(854)),
            (3.0, Some(1280)),
            (5.99, Some(1280)),
            (6.0, Some(1920)),
            (11.99, Some(1920)),
            (12.0, None),
        ] {
            assert_eq!(resolution_cap(Some(speed)), cap);
        }
    }

    #[test]
    fn network_cap_never_raises_user_or_plan_limit() {
        for configured in [854, 1280, 1920, 3840] {
            for measured in [None, Some(854), Some(1280), Some(1920)] {
                assert!(apply_cap(configured, measured) <= configured);
            }
        }
        assert_eq!(apply_cap(1280, Some(1920)), 1280);
        assert_eq!(apply_cap(3840, Some(854)), 854);
    }
}
