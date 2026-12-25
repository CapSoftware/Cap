use cpal::StreamInstant;
use std::{
    ops::{Add, Sub},
    sync::OnceLock,
    time::Duration,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

#[derive(Clone, Copy, Debug)]
pub struct PerformanceCounterTimestamp(i128);

static PERF_FREQ: OnceLock<i64> = OnceLock::new();

#[inline]
fn perf_freq() -> i64 {
    *PERF_FREQ.get_or_init(|| {
        let mut freq: i64 = 0;
        // SAFETY: According to the Windows API docs, QueryPerformanceFrequency
        // will succeed on all Windows XP and later systems.
        unsafe { QueryPerformanceFrequency(&mut freq) }.unwrap();
        freq
    })
}

// Scale Duration into QPC ticks in integer arithmetic so multi-hour recordings
// never suffer 53-bit f64 mantissa truncation or sub-tick truncation drift.
// Splitting whole seconds from subsecond nanoseconds keeps intermediate u128
// products bounded below i128::MAX across all Duration and positive i64 inputs.
#[inline]
fn duration_to_counter_ticks(duration: Duration, frequency: i64) -> i128 {
    debug_assert!(frequency > 0);
    let Ok(freq) = u128::try_from(frequency) else {
        return 0;
    };

    let whole_ticks = u128::from(duration.as_secs()) * freq;
    let subsec_ticks = (u128::from(duration.subsec_nanos()) * freq + 500_000_000) / 1_000_000_000;
    (whole_ticks + subsec_ticks) as i128
}

impl PerformanceCounterTimestamp {
    pub fn new(value: i64) -> Self {
        Self(i128::from(value))
    }

    pub fn from_100ns(value: i64) -> Self {
        Self(performance_counter_from_100ns(value, perf_freq()))
    }

    pub fn duration_since(&self, other: Self) -> Duration {
        self.checked_duration_since(other).unwrap_or(Duration::ZERO)
    }

    pub fn checked_duration_since(&self, other: Self) -> Option<Duration> {
        let freq = perf_freq() as i128;
        debug_assert!(freq > 0);

        let diff = self.0 - other.0;

        if diff < 0 {
            None
        } else {
            let diff = diff as u128;
            let freq = freq as u128;

            let secs = diff / freq;
            let nanos = ((diff % freq) * 1_000_000_000u128) / freq;

            Some(Duration::new(secs as u64, nanos as u32))
        }
    }

    pub fn signed_duration_since_secs(&self, other: Self) -> f64 {
        let freq = perf_freq() as f64;
        (self.0 - other.0) as f64 / freq
    }

    pub fn now() -> Self {
        let mut value = 0;
        unsafe { QueryPerformanceCounter(&mut value).unwrap() };
        Self::new(value)
    }

    pub fn from_cpal(instant: StreamInstant) -> Self {
        use cpal::host::wasapi::StreamInstantExt;

        Self::from_100ns(instant.as_performance_counter())
    }
}

fn performance_counter_from_100ns(timestamp: i64, frequency: i64) -> i128 {
    (i128::from(timestamp) * i128::from(frequency)) / 10_000_000
}

impl Add<Duration> for PerformanceCounterTimestamp {
    type Output = Self;

    fn add(self, rhs: Duration) -> Self::Output {
        let ticks = duration_to_counter_ticks(rhs, perf_freq());
        Self(self.0.saturating_add(ticks))
    }
}

impl Sub<Duration> for PerformanceCounterTimestamp {
    type Output = Self;

    fn sub(self, rhs: Duration) -> Self::Output {
        let ticks = duration_to_counter_ticks(rhs, perf_freq());
        Self(self.0.saturating_sub(ticks))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_since_returns_zero_when_earlier() {
        let freq = perf_freq();
        let base = PerformanceCounterTimestamp::new(10 * freq);
        let earlier = PerformanceCounterTimestamp::new(9 * freq);

        assert_eq!(earlier.duration_since(base), Duration::ZERO);
    }

    #[test]
    fn duration_since_handles_positive_diff() {
        let freq = perf_freq();
        let base = PerformanceCounterTimestamp::new(10 * freq);
        let later = PerformanceCounterTimestamp::new(11 * freq);

        assert_eq!(later.duration_since(base), Duration::from_secs(1));
    }

    #[test]
    fn wasapi_timestamps_use_the_machine_counter_frequency() {
        for frequency in [3_000_000, 10_000_000, 24_000_000, 1_000_000_000] {
            assert_eq!(
                performance_counter_from_100ns(123_450_000, frequency),
                i128::from(frequency * 12 + frequency * 345 / 1_000)
            );
        }
    }

    #[test]
    fn invalid_device_epochs_preserve_packet_spacing_at_all_counter_frequencies() {
        assert_eq!(performance_counter_from_100ns(0, 24_000_000), 0);
        for frequency in [3_000_000, 10_000_000, 24_000_000, 5_000_000_000] {
            for epoch in [i64::MIN, -22_236_875_390_000_000, i64::MAX - 100_000] {
                let first = performance_counter_from_100ns(epoch, frequency);
                let next = performance_counter_from_100ns(epoch + 100_000, frequency);
                assert_eq!(next - first, i128::from(frequency / 100));
            }
        }
    }

    #[test]
    fn screen_audio_and_native_counter_timestamps_share_one_timebase() {
        let raw_counter = 12 * perf_freq();
        let native = PerformanceCounterTimestamp::new(raw_counter);
        let screen_or_audio = PerformanceCounterTimestamp::from_100ns(120_000_000);

        assert_eq!(screen_or_audio.signed_duration_since_secs(native), 0.0);
        assert_eq!(
            (screen_or_audio + Duration::from_millis(10)).duration_since(native),
            Duration::from_millis(10)
        );
    }

    #[test]
    fn duration_to_counter_ticks_preserves_fractional_and_high_tick_precision() {
        // At 24 MHz, 1h + 123_456ns = 86_400_002_962.944 ticks; nearest-tick integer
        // rounding yields 86_400_002_963 whereas f64 multiplication truncates to ...962.
        let fractional = Duration::from_nanos(3_600_000_123_456);
        assert_eq!(
            duration_to_counter_ticks(fractional, 24_000_000),
            86_400_002_963
        );

        // Above 2^53 ticks, as_secs_f64() loses 100ns single-tick resolution at 10 MHz.
        let above_f64_mantissa = Duration::new(1_000_000_000, 100);
        assert_eq!(
            duration_to_counter_ticks(above_f64_mantissa, 10_000_000),
            10_000_000_000_000_001
        );

        // Extreme durations stay overflow-free and saturate at i128 bounds on Add/Sub.
        assert!(duration_to_counter_ticks(Duration::MAX, i64::MAX) > 0);
        assert_eq!(
            (PerformanceCounterTimestamp(i128::MAX - 4) + Duration::from_secs(1)).0,
            i128::MAX
        );
        assert_eq!(
            (PerformanceCounterTimestamp(i128::MIN + 4) - Duration::from_secs(1)).0,
            i128::MIN
        );
    }

    #[test]
    fn fractional_duration_add_and_sub_roundtrip_without_drift() {
        let high_base = PerformanceCounterTimestamp::new((1i64 << 53) + 1);
        let fractional = Duration::from_nanos(3_600_000_123_456);
        let tick_period_ns = (1_000_000_000u128 / u128::try_from(perf_freq()).unwrap()).max(1);

        assert_eq!((high_base + Duration::ZERO).0, high_base.0);
        assert_eq!((high_base - Duration::ZERO).0, high_base.0);
        assert_eq!(((high_base + fractional) - fractional).0, high_base.0);

        let add_roundtrip = (high_base + fractional).duration_since(high_base);
        assert!(
            add_roundtrip.as_nanos().abs_diff(fractional.as_nanos()) <= tick_period_ns,
            "unexpected Add<Duration> roundtrip error: {add_roundtrip:?}"
        );

        let sub_roundtrip = high_base.duration_since(high_base - fractional);
        assert!(
            sub_roundtrip.as_nanos().abs_diff(fractional.as_nanos()) <= tick_period_ns,
            "unexpected Sub<Duration> roundtrip error: {sub_roundtrip:?}"
        );
    }
}
