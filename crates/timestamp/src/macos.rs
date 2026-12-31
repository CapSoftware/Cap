use cidre::mach::TimeBaseInfo;
use std::{
    ops::{Add, Sub},
    sync::OnceLock,
    time::Duration,
};

static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();

#[inline]
fn timebase_info() -> (u32, u32) {
    *TIMEBASE.get_or_init(|| {
        let info = TimeBaseInfo::new();
        (info.numer, info.denom)
    })
}

#[inline]
fn ticks_to_duration(ticks: u64, (numer, denom): (u32, u32)) -> Duration {
    let denom = u128::from(denom.max(1));
    let nanos = (u128::from(ticks) * u128::from(numer)) / denom;
    let secs = (nanos / 1_000_000_000).min(u128::from(u64::MAX)) as u64;
    let subsec_nanos = (nanos % 1_000_000_000) as u32;
    Duration::new(secs, subsec_nanos)
}

#[inline]
fn duration_to_ticks(duration: Duration, (numer, denom): (u32, u32)) -> u64 {
    let numer = u128::from(numer.max(1));
    let denom = u128::from(denom);
    let ticks = (duration.as_nanos() * denom + numer / 2) / numer;
    ticks.min(u128::from(u64::MAX)) as u64
}

#[derive(Clone, Copy, Debug)]
pub struct MachAbsoluteTimestamp(u64);

impl MachAbsoluteTimestamp {
    pub fn new(ticks: u64) -> Self {
        Self(ticks)
    }

    pub fn now() -> Self {
        Self(cidre::mach::abs_time())
    }

    pub fn duration_since(&self, other: Self) -> Duration {
        let Some(diff) = self.0.checked_sub(other.0) else {
            return Duration::ZERO;
        };

        ticks_to_duration(diff, timebase_info())
    }

    pub fn checked_duration_since(&self, other: Self) -> Option<Duration> {
        let diff = self.0.checked_sub(other.0)?;

        Some(ticks_to_duration(diff, timebase_info()))
    }

    pub fn signed_duration_since_secs(&self, other: Self) -> f64 {
        let info = timebase_info();
        if self.0 >= other.0 {
            ticks_to_duration(self.0 - other.0, info).as_secs_f64()
        } else {
            -ticks_to_duration(other.0 - self.0, info).as_secs_f64()
        }
    }

    pub fn from_cpal(instant: cpal::StreamInstant) -> Self {
        use cpal::host::coreaudio::StreamInstantExt;

        Self(instant.as_host_time())
    }
}

impl Add<Duration> for MachAbsoluteTimestamp {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        let ticks = duration_to_ticks(rhs, timebase_info());
        Self(self.0.saturating_add(ticks))
    }
}

impl Sub<Duration> for MachAbsoluteTimestamp {
    type Output = Self;

    fn sub(self, rhs: Duration) -> Self::Output {
        let ticks = duration_to_ticks(rhs, timebase_info());
        Self(self.0.saturating_sub(ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_duration_roundtrips_through_duration_since() {
        let base = MachAbsoluteTimestamp::now();
        let added = base + Duration::from_millis(35);

        let roundtrip = added.duration_since(base);
        let error_us = (roundtrip.as_micros() as i128 - 35_000).abs();
        assert!(
            error_us < 10,
            "35ms add must survive the tick conversion roundtrip, got {roundtrip:?}"
        );
    }

    #[test]
    fn sub_duration_roundtrips_through_duration_since() {
        let base = MachAbsoluteTimestamp::now();
        let subtracted = base - Duration::from_millis(120);

        let roundtrip = base.duration_since(subtracted);
        let error_us = (roundtrip.as_micros() as i128 - 120_000).abs();
        assert!(
            error_us < 10,
            "120ms sub must survive the tick conversion roundtrip, got {roundtrip:?}"
        );
    }

    #[test]
    fn add_then_sub_is_identity() {
        let base = MachAbsoluteTimestamp::now();
        let d = Duration::from_millis(500);
        let roundtrip = (base + d) - d;

        let drift = roundtrip
            .duration_since(base)
            .max(base.duration_since(roundtrip));
        assert!(
            drift < Duration::from_micros(10),
            "add/sub of the same duration must cancel out, drifted {drift:?}"
        );
    }

    #[test]
    fn high_uptime_ticks_preserve_single_microsecond_precision() {
        let base = MachAbsoluteTimestamp::new((1u64 << 55) + 123);
        let added = base + Duration::from_micros(1);
        let roundtrip = added.duration_since(base);
        assert!(
            roundtrip.as_nanos().abs_diff(1_000) < 100,
            "high uptime tick addition lost precision: {roundtrip:?}"
        );
    }
}
