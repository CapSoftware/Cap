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

pub fn apply_cap(configured: u32, measured: Option<u32>) -> u32 {
    measured.map_or(configured, |cap| configured.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;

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
