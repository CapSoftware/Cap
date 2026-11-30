//! Upload-speed-aware recording quality selection.
//!
//! Issue #73: the desktop app should pick a smaller capture resolution when the
//! measured upload throughput is low, instead of always capturing at the source
//! resolution (`Resolution::Captured`). This module maps a measured upload
//! throughput (in bits per second) to a recommended maximum capture dimension
//! and a coarse quality tier, so the recording pipeline can downscale *before*
//! encoding and avoid failed or endlessly-slow uploads.
//!
//! The logic is intentionally pure and dependency-free so it can be unit tested
//! in isolation and reused by both the desktop app and the `cap` CLI.

/// Coarse upload-quality tiers, ordered from lowest to highest throughput.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UploadQualityTier {
    /// Very constrained uplink (e.g. congested mobile / poor wifi).
    Low,
    /// Typical home broadband uplink.
    Medium,
    /// Fast broadband uplink.
    High,
    /// Datacenter / gigabit-class uplink.
    Ultra,
}

/// Minimum upload throughput (bits/sec) required for each tier.
const LOW_MAX_BPS: u64 = 2_000_000; // < 2 Mbps  -> Low
const MEDIUM_MAX_BPS: u64 = 5_000_000; // < 5 Mbps  -> Medium
const HIGH_MAX_BPS: u64 = 10_000_000; // < 10 Mbps -> High
// >= 10 Mbps -> Ultra

/// Recommended maximum capture dimension (px) for each tier.
const LOW_MAX_DIMENSION: u32 = 1280;
const MEDIUM_MAX_DIMENSION: u32 = 1920;
const HIGH_MAX_DIMENSION: u32 = 2560;
const ULTRA_MAX_DIMENSION: u32 = 3840;

/// Classify a measured upload throughput into a coarse quality tier.
///
/// `upload_bps` is the measured upload throughput in **bits per second**. A value
/// of `0` (no measurement yet / offline) is treated as the most constrained tier
/// so we fail safe toward a smaller, more uploadable recording.
pub fn quality_tier(upload_bps: u64) -> UploadQualityTier {
    if upload_bps < LOW_MAX_BPS {
        UploadQualityTier::Low
    } else if upload_bps < MEDIUM_MAX_BPS {
        UploadQualityTier::Medium
    } else if upload_bps < HIGH_MAX_BPS {
        UploadQualityTier::High
    } else {
        UploadQualityTier::Ultra
    }
}

/// Recommended maximum capture dimension (px) for a measured upload throughput.
///
/// This is the longest-edge cap the recording should be downscaled to so that the
/// resulting bitrate stays within what the current uplink can sustain.
pub fn recommended_max_dimension(upload_bps: u64) -> u32 {
    match quality_tier(upload_bps) {
        UploadQualityTier::Low => LOW_MAX_DIMENSION,
        UploadQualityTier::Medium => MEDIUM_MAX_DIMENSION,
        UploadQualityTier::High => HIGH_MAX_DIMENSION,
        UploadQualityTier::Ultra => ULTRA_MAX_DIMENSION,
    }
}

/// Round a dimension down to the nearest even value >= 2 (hardware encoders
/// require even dimensions).
fn ensure_even_min2(value: u32) -> u32 {
    let even = value & !1;
    if even < 2 {
        2
    } else {
        even
    }
}

/// Compute the capture dimensions to use for a source frame of `width` x `height`
/// given the measured `upload_bps`.
///
/// The source is downscaled (preserving aspect ratio) so its longest edge does
/// not exceed the recommended maximum dimension for the current uplink. When the
/// source already fits, it is returned unchanged apart from even-dimension
/// normalization. The returned dimensions are always even and >= 2.
pub fn capture_dimensions_for_upload(width: u32, height: u32, upload_bps: u64) -> (u32, u32) {
    let max_dimension = recommended_max_dimension(upload_bps);

    let longest = width.max(height);
    if longest <= max_dimension {
        return (ensure_even_min2(width), ensure_even_min2(height));
    }

    // Preserve aspect ratio while fitting the longest edge to `max_dimension`.
    let scale = max_dimension as f64 / longest as f64;
    let scaled_width = ((width as f64 * scale).round() as u32).max(2);
    let scaled_height = ((height as f64 * scale).round() as u32).max(2);

    // Guard against rounding pushing a dimension back over the cap.
    let (mut out_w, mut out_h) = (scaled_width, scaled_height);
    if out_w > max_dimension {
        out_w = max_dimension;
    }
    if out_h > max_dimension {
        out_h = max_dimension;
    }

    (ensure_even_min2(out_w), ensure_even_min2(out_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_boundaries() {
        assert_eq!(quality_tier(0), UploadQualityTier::Low);
        assert_eq!(quality_tier(1_999_999), UploadQualityTier::Low);
        assert_eq!(quality_tier(2_000_000), UploadQualityTier::Medium);
        assert_eq!(quality_tier(4_999_999), UploadQualityTier::Medium);
        assert_eq!(quality_tier(5_000_000), UploadQualityTier::High);
        assert_eq!(quality_tier(9_999_999), UploadQualityTier::High);
        assert_eq!(quality_tier(10_000_000), UploadQualityTier::Ultra);
        assert_eq!(quality_tier(u64::MAX), UploadQualityTier::Ultra);
    }

    #[test]
    fn recommended_dimension_matches_tier() {
        assert_eq!(recommended_max_dimension(0), 1280);
        assert_eq!(recommended_max_dimension(3_000_000), 1920);
        assert_eq!(recommended_max_dimension(7_000_000), 2560);
        assert_eq!(recommended_max_dimension(50_000_000), 3840);
    }

    #[test]
    fn small_source_is_unchanged_on_fast_uplink() {
        // 1080p fits under the 3840 Ultra cap -> unchanged (even already).
        assert_eq!(
            capture_dimensions_for_upload(1920, 1080, 50_000_000),
            (1920, 1080)
        );
    }

    #[test]
    fn slow_uplink_downscales_1080p() {
        // 1080p on a <2 Mbps uplink must be capped to 1280 on the long edge.
        let (w, h) = capture_dimensions_for_upload(1920, 1080, 1_000_000);
        assert_eq!(w, 1280);
        assert_eq!(h, 720);
        assert!(w <= 1280 && h <= 1280);
        assert_eq!(w % 2, 0);
        assert_eq!(h % 2, 0);
    }

    #[test]
    fn portrait_4k_on_medium_uplink_preserves_aspect() {
        // 2160x3840 portrait, 3 Mbps -> Medium cap 1920 on long edge.
        let (w, h) = capture_dimensions_for_upload(2160, 3840, 3_000_000);
        assert_eq!(h, 1920);
        assert_eq!(w, 1080);
        // aspect ratio preserved (~9:16)
        let ratio = w as f64 / h as f64;
        assert!((ratio - 0.5625).abs() < 0.01, "ratio was {ratio}");
    }

    #[test]
    fn output_dimensions_are_always_even_and_bounded() {
        for &(w, h) in &[(1919u32, 1079u32), (3840, 2160), (1, 1), (7680, 4320)] {
            for &bps in &[0u64, 1_000_000, 3_000_000, 7_000_000, 100_000_000] {
                let (ow, oh) = capture_dimensions_for_upload(w, h, bps);
                assert!(ow >= 2 && oh >= 2, "too small: {ow}x{oh}");
                assert_eq!(ow % 2, 0, "odd width {ow}");
                assert_eq!(oh % 2, 0, "odd height {oh}");
                assert!(
                    ow <= recommended_max_dimension(bps).max(w),
                    "width {ow} exceeds cap for {bps}bps"
                );
                assert!(
                    oh <= recommended_max_dimension(bps).max(h),
                    "height {oh} exceeds cap for {bps}bps"
                );
            }
        }
    }
}