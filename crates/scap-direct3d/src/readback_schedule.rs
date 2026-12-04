//! One-deep staging readback.
//!
//! `CopyResource` for frame N is issued before frame N-1 is mapped, so the
//! blocking `Map` of N-1 is already finished when the previous encode outlasts
//! the copy. That encode is whatever the Windows ffmpeg screen path opened
//! (h264_amf on AMD). The frame is delivered one frame later, on the next
//! push or on flush, and its timestamp is unchanged.

use std::time::Duration;

#[cfg(any(windows, test))]
pub(crate) const STAGING_POOL_SIZE: usize = 3;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotPhase {
    Free,
    InFlight,
    Mapped,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotAcquire {
    Create(usize),
    Reuse(usize),
    Busy,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug)]
pub(crate) struct SlotTable {
    phases: [SlotPhase; STAGING_POOL_SIZE],
    cursor: usize,
    created: usize,
}

#[cfg(any(windows, test))]
impl SlotTable {
    pub(crate) fn new() -> Self {
        Self {
            phases: [SlotPhase::Free; STAGING_POOL_SIZE],
            cursor: 0,
            created: 0,
        }
    }

    pub(crate) fn acquire(&mut self) -> SlotAcquire {
        if self.created > 0 {
            for offset in 0..self.created {
                let index = (self.cursor + offset) % self.created;
                if self.phases[index] == SlotPhase::Free {
                    self.phases[index] = SlotPhase::InFlight;
                    self.cursor = (index + 1) % STAGING_POOL_SIZE;
                    return SlotAcquire::Reuse(index);
                }
            }
        }
        if self.created < STAGING_POOL_SIZE {
            let index = self.created;
            self.phases[index] = SlotPhase::InFlight;
            self.created += 1;
            self.cursor = (index + 1) % STAGING_POOL_SIZE;
            return SlotAcquire::Create(index);
        }
        SlotAcquire::Busy
    }

    pub(crate) fn mark_mapped(&mut self, index: usize) {
        debug_assert_eq!(self.phases[index], SlotPhase::InFlight);
        self.phases[index] = SlotPhase::Mapped;
    }

    pub(crate) fn release(&mut self, index: usize) {
        self.phases[index] = SlotPhase::Free;
    }

    #[cfg(windows)]
    pub(crate) fn abandon_create(&mut self, index: usize) {
        self.phases[index] = SlotPhase::Free;
        if self.created == index + 1 {
            self.created -= 1;
        }
    }

    #[cfg(test)]
    pub(crate) fn phase(&self, index: usize) -> SlotPhase {
        self.phases[index]
    }
}

#[derive(Debug)]
pub enum Push<T> {
    Primed,
    Ready(T),
}

#[derive(Debug)]
pub struct OverlapQueue<T> {
    pending: Option<T>,
}

impl<T> Default for OverlapQueue<T> {
    fn default() -> Self {
        Self { pending: None }
    }
}

impl<T> OverlapQueue<T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, next: T) -> Push<T> {
        match self.pending.replace(next) {
            Some(previous) => Push::Ready(previous),
            None => Push::Primed,
        }
    }

    pub fn flush(&mut self) -> Option<T> {
        self.pending.take()
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Overlap only the CPU readback codecs this change targets. NVENC, QSV, and
/// Media Foundation stay on the synchronous path.
pub fn codec_uses_overlapped_readback(codec: &str) -> bool {
    matches!(codec, "h264_amf" | "libx264")
}

/// Timestamps already handed to the encoder. A failed map may duplicate the
/// last good frame only when that timestamp is still strictly later.
#[derive(Debug, Default)]
pub struct EmissionClock {
    last: Option<Duration>,
}

impl EmissionClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_after(&self, timestamp: Duration) -> bool {
        self.last.is_none_or(|previous| timestamp > previous)
    }

    pub fn observe(&mut self, timestamp: Duration) -> bool {
        if !self.is_after(timestamp) {
            return false;
        }
        self.last = Some(timestamp);
        true
    }
}

/// Store a real frame's pixels even when its timestamp cannot be emitted.
/// Returns whether the frame itself should be submitted.
pub fn accept_real_frame<T>(
    clock: &mut EmissionClock,
    remembered: &mut Option<T>,
    timestamp: Duration,
    pixels: T,
    batch_failed: bool,
) -> bool {
    *remembered = Some(pixels);
    if batch_failed {
        return false;
    }
    clock.observe(timestamp)
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadbackEvent {
    Frame(u64),
    Repeat,
    Pause,
    Timeout,
    End,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Planned {
    Encode(u64),
    Repeat,
}

#[cfg(test)]
pub(crate) fn plan(events: &[ReadbackEvent]) -> Vec<Planned> {
    let mut queue = OverlapQueue::new();
    let mut planned = Vec::new();
    for event in events {
        match *event {
            ReadbackEvent::Frame(frame) => match queue.push(frame) {
                Push::Primed => {}
                Push::Ready(previous) => planned.push(Planned::Encode(previous)),
            },
            ReadbackEvent::Repeat => {
                if let Some(previous) = queue.flush() {
                    planned.push(Planned::Encode(previous));
                }
                planned.push(Planned::Repeat);
            }
            ReadbackEvent::Pause | ReadbackEvent::Timeout | ReadbackEvent::End => {
                if let Some(previous) = queue.flush() {
                    planned.push(Planned::Encode(previous));
                }
            }
        }
    }
    planned
}

#[cfg(test)]
fn released(events: &[ReadbackEvent]) -> bool {
    let mut queue = OverlapQueue::new();
    for event in events {
        match *event {
            ReadbackEvent::Frame(frame) => match queue.push(frame) {
                Push::Primed | Push::Ready(_) => {}
            },
            ReadbackEvent::Repeat
            | ReadbackEvent::Pause
            | ReadbackEvent::Timeout
            | ReadbackEvent::End => {
                let _ = queue.flush();
            }
        }
    }
    !queue.is_pending()
}

#[cfg(test)]
pub(crate) fn pipe_ticks(frames: u64, copy: u64, encode: u64) -> (u64, u64) {
    let mut queue = OverlapQueue::new();
    let mut now = 0u64;
    let mut map_wait = 0u64;
    for _ in 0..frames {
        let ready = now + copy;
        if let Push::Ready(previous_ready) = queue.push(ready) {
            let wait = previous_ready.saturating_sub(now);
            map_wait += wait;
            now += wait + encode;
        }
    }
    if let Some(previous_ready) = queue.flush() {
        let wait = previous_ready.saturating_sub(now);
        map_wait += wait;
        now += wait + encode;
    }
    (now, map_wait)
}

#[cfg(test)]
pub(crate) fn sync_ticks(frames: u64, copy: u64, encode: u64) -> (u64, u64) {
    (frames * (copy + encode), frames * copy)
}

#[cfg(test)]
fn median_nanos(samples: &mut [u128]) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2]
}

#[cfg(test)]
fn machine_label() -> String {
    let cpu = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| {
            text.lines()
                .find(|line| line.starts_with("model name"))
                .and_then(|line| line.split(':').nth(1))
                .map(|value| value.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let cores = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(0);
    format!("{cpu}, logical_cpus={cores}")
}

#[cfg(test)]
fn wait_until(ready: std::time::Instant) {
    let wait = ready.saturating_duration_since(std::time::Instant::now());
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

#[cfg(test)]
fn map_then_encode(ready: std::time::Instant, encode: Duration) {
    wait_until(ready);
    std::thread::sleep(encode);
}

/// Steady-state cost of one frame after the pipeline is full.
/// The sync path maps the copy it just issued. The overlapped path maps the
/// copy issued before the previous encode.
#[cfg(test)]
fn steady_frame_nanos(copy: Duration, encode: Duration, pipelined: bool) -> u128 {
    if !pipelined {
        let started = std::time::Instant::now();
        std::thread::sleep(copy);
        std::thread::sleep(encode);
        return started.elapsed().as_nanos();
    }
    let mut queue = OverlapQueue::new();
    let _ = queue.push(std::time::Instant::now() + copy);
    if let Push::Ready(previous) = queue.push(std::time::Instant::now() + copy) {
        map_then_encode(previous, encode);
    }
    let started = std::time::Instant::now();
    if let Push::Ready(previous) = queue.push(std::time::Instant::now() + copy) {
        map_then_encode(previous, encode);
    }
    let elapsed = started.elapsed().as_nanos();
    if let Some(previous) = queue.flush() {
        wait_until(previous);
    }
    elapsed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_of(acquire: SlotAcquire) -> usize {
        match acquire {
            SlotAcquire::Create(index) | SlotAcquire::Reuse(index) => index,
            SlotAcquire::Busy => panic!("staging pool had no free slot"),
        }
    }

    #[test]
    fn acquire_skips_mapped_and_inflight_slots() {
        let mut slots = SlotTable::new();
        let first = index_of(slots.acquire());
        let second = index_of(slots.acquire());
        assert_ne!(first, second);
        slots.mark_mapped(first);
        assert_eq!(slots.phase(first), SlotPhase::Mapped);
        let third = index_of(slots.acquire());
        assert_ne!(third, first);
        assert_ne!(third, second);
        assert_eq!(slots.acquire(), SlotAcquire::Busy);
        slots.release(first);
        assert_eq!(slots.phase(first), SlotPhase::Free);
        assert_eq!(index_of(slots.acquire()), first);
    }

    #[test]
    fn pipeline_never_copies_into_the_slot_still_in_flight() {
        let mut slots = SlotTable::new();
        let mut in_flight = None;
        for _ in 0..9 {
            let slot = index_of(slots.acquire());
            assert_eq!(slots.phase(slot), SlotPhase::InFlight);
            if let Some(previous) = in_flight.replace(slot) {
                assert_ne!(previous, slot);
                slots.mark_mapped(previous);
                assert_eq!(slots.phase(previous), SlotPhase::Mapped);
                slots.release(previous);
            }
        }
        let last = in_flight.expect("last copy");
        slots.mark_mapped(last);
        slots.release(last);
        assert!(matches!(slots.acquire(), SlotAcquire::Reuse(_)));
    }

    #[test]
    fn pause_repeat_and_end_flush_the_pending_frame_in_order() {
        let events = [
            ReadbackEvent::Frame(0),
            ReadbackEvent::Frame(1),
            ReadbackEvent::Frame(2),
            ReadbackEvent::Pause,
            ReadbackEvent::Frame(3),
            ReadbackEvent::Repeat,
            ReadbackEvent::Frame(4),
            ReadbackEvent::End,
        ];
        assert_eq!(
            plan(&events),
            vec![
                Planned::Encode(0),
                Planned::Encode(1),
                Planned::Encode(2),
                Planned::Encode(3),
                Planned::Repeat,
                Planned::Encode(4),
            ]
        );
    }

    #[test]
    fn a_single_frame_is_flushed_at_the_end() {
        assert_eq!(
            plan(&[ReadbackEvent::Frame(7), ReadbackEvent::End]),
            vec![Planned::Encode(7)]
        );
        assert_eq!(plan(&[ReadbackEvent::End]), Vec::<Planned>::new());
    }

    #[test]
    fn repeat_before_a_second_frame_encodes_the_pending_frame_first() {
        assert_eq!(
            plan(&[
                ReadbackEvent::Frame(4),
                ReadbackEvent::Repeat,
                ReadbackEvent::Frame(5),
                ReadbackEvent::End,
            ]),
            vec![Planned::Encode(4), Planned::Repeat, Planned::Encode(5),]
        );
    }

    #[test]
    fn overlap_is_only_the_amd_and_software_readback_codecs() {
        assert!(codec_uses_overlapped_readback("h264_amf"));
        assert!(codec_uses_overlapped_readback("libx264"));
        for codec in ["h264_nvenc", "h264_qsv", "h264_mf", "h264_videotoolbox"] {
            assert!(!codec_uses_overlapped_readback(codec), "{codec}");
        }
    }

    #[test]
    fn a_dropped_real_frame_still_updates_the_pixels_a_repeat_would_copy() {
        let mut clock = EmissionClock::new();
        let mut remembered = None;
        assert!(accept_real_frame(
            &mut clock,
            &mut remembered,
            Duration::from_millis(10),
            1u8,
            false,
        ));
        assert!(!accept_real_frame(
            &mut clock,
            &mut remembered,
            Duration::from_millis(10),
            2,
            false,
        ));
        assert_eq!(remembered, Some(2));
        assert!(clock.observe(Duration::from_millis(20)));
        assert_eq!(remembered, Some(2));
        assert!(!accept_real_frame(
            &mut clock,
            &mut remembered,
            Duration::from_millis(15),
            9,
            true,
        ));
        assert_eq!(remembered, Some(9));
        assert!(clock.is_after(Duration::from_millis(21)));
        assert!(accept_real_frame(
            &mut clock,
            &mut remembered,
            Duration::from_millis(21),
            3,
            false,
        ));
        assert_eq!(remembered, Some(3));
    }

    #[test]
    fn a_failed_map_cannot_be_emitted_after_a_later_frame() {
        let mut clock = EmissionClock::new();
        assert!(clock.observe(Duration::from_millis(10)));
        assert!(clock.is_after(Duration::from_millis(20)));
        assert!(clock.observe(Duration::from_millis(20)));
        assert!(clock.observe(Duration::from_millis(30)));
        assert!(!clock.is_after(Duration::from_millis(20)));
        assert!(!clock.observe(Duration::from_millis(20)));
        assert!(!clock.observe(Duration::from_millis(30)));
    }

    #[test]
    fn a_frame_during_pause_is_flushed_before_the_next_wait() {
        assert_eq!(
            plan(&[
                ReadbackEvent::Frame(0),
                ReadbackEvent::Pause,
                ReadbackEvent::Frame(1),
                ReadbackEvent::Pause,
            ]),
            vec![Planned::Encode(0), Planned::Encode(1)]
        );
        let events = [
            ReadbackEvent::Frame(0),
            ReadbackEvent::Pause,
            ReadbackEvent::Frame(1),
            ReadbackEvent::Pause,
        ];
        assert!(released(&events));
    }

    #[test]
    fn idle_timeout_flushes_the_pending_frame() {
        assert_eq!(
            plan(&[ReadbackEvent::Frame(4), ReadbackEvent::Timeout]),
            vec![Planned::Encode(4)]
        );
        assert_eq!(
            plan(&[
                ReadbackEvent::Frame(4),
                ReadbackEvent::Frame(5),
                ReadbackEvent::Timeout,
            ]),
            vec![Planned::Encode(4), Planned::Encode(5)]
        );
        assert!(released(&[ReadbackEvent::Frame(4), ReadbackEvent::Timeout]));
        assert!(released(&[
            ReadbackEvent::Frame(4),
            ReadbackEvent::Frame(5),
            ReadbackEvent::Timeout,
        ]));
    }

    #[test]
    fn map_wait_hides_under_encode_when_encode_outlasts_the_copy() {
        let copy = 3u64;
        let encode = 6u64;
        let frames = 8u64;
        let (sync_total, sync_wait) = sync_ticks(frames, copy, encode);
        let (pipe_total, pipe_wait) = pipe_ticks(frames, copy, encode);
        assert_eq!(sync_wait, frames * copy);
        assert_eq!(pipe_wait, copy);
        assert!(pipe_total < sync_total);
        assert_eq!(pipe_total, copy + frames * encode);
        assert_eq!(sync_total, frames * (copy + encode));
    }

    #[test]
    #[ignore = "release timing bench, run with --ignored --nocapture"]
    fn bench_overlapped_readback_map_wait() {
        let copy = Duration::from_millis(3);
        let encode = Duration::from_millis(6);
        let warmup = 5usize;
        let runs = 31usize;
        println!("machine: {}", machine_label());
        println!(
            "injected stand-in, not a D3D11 measurement: copy {} ms, encode {} ms",
            copy.as_millis(),
            encode.as_millis()
        );
        println!("warmup excluded from n; median is the middle sorted sample");
        for _ in 0..warmup {
            std::hint::black_box(steady_frame_nanos(copy, encode, false));
            std::hint::black_box(steady_frame_nanos(copy, encode, true));
        }
        let mut sync = Vec::with_capacity(runs);
        let mut pipe = Vec::with_capacity(runs);
        for _ in 0..runs {
            sync.push(steady_frame_nanos(copy, encode, false));
            pipe.push(steady_frame_nanos(copy, encode, true));
        }
        let sync_median = median_nanos(&mut sync);
        let pipe_median = median_nanos(&mut pipe);
        let ms = |nanos: u128| nanos as f64 / 1_000_000.0;
        println!(
            "steady frame sync_copy_then_map median {:.3} ms n={runs}",
            ms(sync_median)
        );
        println!(
            "steady frame overlapped_map median {:.3} ms n={runs} speedup {:.2}x",
            ms(pipe_median),
            sync_median as f64 / pipe_median as f64
        );
    }
}
