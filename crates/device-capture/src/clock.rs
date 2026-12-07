use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(10);
const MAX_SLEW_PER_SEC: f64 = 0.0005;
// One stream's backlog never puts the device clock this far behind the other.
const RESTART_JUMP_S: f64 = 10.0;

/// Maps timestamps from a device's own monotonic clock onto this host's
/// `Instant` timeline.
///
/// A packet can never arrive before it was captured, so `arrival - device_ts`
/// is the clock offset plus that packet's transport delay. The smallest value
/// in a sliding window is the offset plus the delay floor; the floor is a
/// property of the link and gets removed with `latency_floor`. A falling
/// minimum is taken at once (an earlier estimate carried queueing delay),
/// while a rising one (the device clock running slow against the host) is
/// followed at a bounded slew so the mapped timeline never jumps.
#[derive(Debug)]
pub struct DeviceClock {
    base: Instant,
    latency_floor: Duration,
    window: VecDeque<(f64, f64)>,
    offset: Option<f64>,
    last_arrival: f64,
    last_device: Option<f64>,
}

impl DeviceClock {
    pub fn new(base: Instant, latency_floor: Duration) -> Self {
        Self {
            base,
            latency_floor,
            window: VecDeque::new(),
            offset: None,
            last_arrival: 0.0,
            last_device: None,
        }
    }

    fn secs_since_base(&self, at: Instant) -> f64 {
        match at.checked_duration_since(self.base) {
            Some(after) => after.as_secs_f64(),
            None => -(self.base.duration_since(at).as_secs_f64()),
        }
    }

    pub fn observe(&mut self, device_us: u64, arrival: Instant) {
        let arrival_s = self.secs_since_base(arrival);
        let device_s = device_us as f64 / 1_000_000.0;
        let sample = arrival_s - device_s;

        // A device that rebooted while unplugged starts its clock again, so
        // nothing learned about the old clock applies.
        if self
            .last_device
            .is_some_and(|last| device_s + RESTART_JUMP_S < last)
        {
            tracing::debug!(device_s, "device clock restarted");
            self.window.clear();
            self.offset = None;
            self.last_device = None;
        }
        self.last_device = Some(self.last_device.map_or(device_s, |last| last.max(device_s)));

        while self
            .window
            .back()
            .is_some_and(|&(_, existing)| existing >= sample)
        {
            self.window.pop_back();
        }
        self.window.push_back((arrival_s, sample));
        while self
            .window
            .front()
            .is_some_and(|&(at, _)| arrival_s - at > WINDOW.as_secs_f64())
        {
            self.window.pop_front();
        }

        let window_min = self.window.front().map_or(sample, |&(_, min)| min);
        let elapsed = (arrival_s - self.last_arrival).max(0.0);
        self.last_arrival = arrival_s;

        let next = match self.offset {
            None => window_min,
            Some(current) if window_min <= current => window_min,
            Some(current) => current + (window_min - current).min(elapsed * MAX_SLEW_PER_SEC),
        };
        if let Some(current) = self.offset
            && (next - current).abs() > 0.004
        {
            tracing::debug!(
                step_ms = (next - current) * 1000.0,
                offset_s = next,
                "device clock offset moved"
            );
        }
        self.offset = Some(next);
    }

    pub fn offset(&self) -> Option<Duration> {
        self.offset
            .map(|offset| Duration::from_secs_f64(offset.max(0.0)))
    }

    /// The host instant at which the device captured `device_us`. Each
    /// stream keeps its own order with a [`StreamOrder`]: a clamp shared by
    /// audio and video would move one stream's packets whenever the other's
    /// happened to be read first.
    pub fn map(&self, device_us: u64) -> Option<Instant> {
        let offset = self.offset?;
        let device_s = device_us as f64 / 1_000_000.0;
        let mapped = device_s + offset - self.latency_floor.as_secs_f64();
        Some(if mapped >= 0.0 {
            self.base + Duration::from_secs_f64(mapped)
        } else {
            self.base
                .checked_sub(Duration::from_secs_f64(-mapped))
                .unwrap_or(self.base)
        })
    }

    pub fn observe_and_map(&mut self, device_us: u64, arrival: Instant) -> Instant {
        self.observe(device_us, arrival);
        self.map(device_us).unwrap_or(arrival)
    }
}

#[derive(Debug, Default)]
pub struct StreamOrder {
    last: Option<Instant>,
}

impl StreamOrder {
    pub fn next(&mut self, mapped: Instant) -> Instant {
        let mapped = self.last.map_or(mapped, |last| last.max(mapped));
        self.last = Some(mapped);
        mapped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn maps_with_the_minimum_delay() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, Duration::ZERO);
        let device_epoch_us = 5_000_000_000u64;
        let delays = [40u64, 25, 60, 22, 30, 80, 22, 35];
        for (i, delay) in delays.iter().enumerate() {
            let capture = ms(i as u64 * 16);
            let arrival = base + ms(1000) + capture + ms(*delay);
            clock.observe(device_epoch_us + capture.as_micros() as u64, arrival);
        }
        let mapped = clock.map(device_epoch_us).unwrap();
        let expected = base + ms(1000) + ms(22);
        let error = mapped
            .max(expected)
            .saturating_duration_since(mapped.min(expected));
        assert!(error < Duration::from_micros(10), "error {error:?}");
    }

    #[test]
    fn latency_floor_moves_capture_earlier() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, ms(20));
        clock.observe(1_000_000, base + ms(500));
        let mapped = clock.map(1_000_000).unwrap();
        assert_eq!(mapped, base + ms(480));
    }

    #[test]
    fn slow_device_clock_is_followed_without_jumps() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, Duration::ZERO);
        let mut last = None;
        for i in 0..36_000u64 {
            let host = ms(i * 100);
            let device_us = (host.as_secs_f64() * (1.0 - 50e-6) * 1e6) as u64;
            let arrival = base + host + ms(30);
            let mapped = clock.observe_and_map(device_us, arrival);
            if let Some(prev) = last {
                assert!(mapped >= prev);
                let step = mapped.saturating_duration_since(prev);
                assert!(step < ms(101), "step {step:?} at {i}");
            }
            last = Some(mapped);
        }
        let final_error = (base + ms(3_599_900) + ms(30))
            .saturating_duration_since(last.unwrap())
            .as_secs_f64();
        assert!(final_error < 0.06, "final error {final_error}");
    }

    #[test]
    fn a_stream_never_goes_backwards() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, Duration::ZERO);
        let mut order = StreamOrder::default();
        let a = order.next(clock.observe_and_map(1_000_000, base + ms(200)));
        let b = order.next(clock.observe_and_map(1_010_000, base + ms(120)));
        assert!(b >= a);
    }

    #[test]
    fn a_restarted_device_clock_is_learned_again() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, Duration::ZERO);
        for i in 0..50u64 {
            clock.observe(900_000_000 + i * 20_000, base + ms(i * 20 + 30));
        }
        let back = base + ms(40_000);
        let close =
            |a: Instant, b: Instant| a.max(b).duration_since(a.min(b)) < Duration::from_micros(10);
        let mapped = clock.observe_and_map(4_000_000, back + ms(25));
        assert!(
            close(mapped, back + ms(25)),
            "{:?}",
            mapped.duration_since(back)
        );
        let next = clock.observe_and_map(4_020_000, back + ms(45));
        assert!(
            close(next, back + ms(45)),
            "{:?}",
            next.duration_since(back)
        );
    }

    #[test]
    fn one_stream_arriving_first_does_not_move_the_other() {
        let base = Instant::now();
        let mut clock = DeviceClock::new(base, Duration::ZERO);
        let mut video = StreamOrder::default();
        let mut audio = StreamOrder::default();
        clock.observe(1_000_000, base + ms(30));
        let late_video = video.next(clock.observe_and_map(1_200_000, base + ms(232)));
        let older_audio = audio.next(clock.observe_and_map(1_100_000, base + ms(240)));
        assert!(older_audio < late_video);
        assert_eq!(
            older_audio.saturating_duration_since(base),
            Duration::from_millis(130)
        );
    }
}
