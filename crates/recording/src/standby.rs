//! Capture failover for protected Studio recordings.
//!
//! Two capture helper processes watch the same target. The active helper
//! feeds the pipeline. The standby keeps its newest frames, at least
//! `RING_SPAN` of capture (`ring_depth`), and sends them only when it is
//! promoted, so a helper that dies costs about one frame instead of a full
//! capture restart. The platform modules own process
//! launch and frame transport; this module owns the protocol and the rules.

use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

/// The capture a standby keeps while it waits, whatever the frame rate. A
/// frozen active helper is switched away from after `SILENT_AFTER` of
/// silence, checked at least every `HEARTBEAT_INTERVAL`; the ring has to
/// still hold the first frame after the freeze by then, with room for the
/// hand-over, or those frames are lost.
pub const RING_SPAN: Duration = Duration::from_millis(150);
/// Fewest frames a standby keeps, at any frame rate.
pub const RING_MIN: usize = 6;
/// Most frames a standby keeps: `RING_SPAN` up to 133 fps. Fixed-size slot
/// and texture pools are sized for this; pools sized at run time use
/// `ring_depth` for the take's frame rate.
pub const RING_MAX: usize = 20;
/// The active helper looks frozen once the standby holds a frame this much
/// newer than anything the active sent. It has to stay well under
/// `RING_SPAN`, or the frames between the freeze and the switch are already
/// gone from the standby's ring.
pub const STALL_AFTER: Duration = Duration::from_millis(50);
/// How often a helper reports in when it has nothing else to send. Sent from
/// the thread that handles capture, so a stuck capture loop also goes quiet.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(20);
/// The active also has to be this quiet before it counts as frozen. On an
/// idle screen a compositor can hand a frame to one stream and not the
/// other, and a standby report can land before the active's frame, so being
/// behind alone is not enough: a live helper keeps reporting in.
pub const SILENT_AFTER: Duration = Duration::from_millis(60);
/// A helper silent for this long is treated as frozen and killed.
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_millis(1500);
/// Replacements allowed inside `RESPAWN_WINDOW` before failover gives up.
pub const RESPAWN_LIMIT: usize = 6;
pub const RESPAWN_WINDOW: Duration = Duration::from_secs(60);
/// Largest control message accepted from a helper.
const MAX_MESSAGE: u32 = 64 * 1024;
/// Frames waiting for the encoder at which the standby is paced, and at or
/// below which it captures every frame again. The gap keeps it from flapping.
pub const PACE_HIGH_WATER: usize = 30;
pub const PACE_LOW_WATER: usize = 6;
/// A paced standby keeps every this many frames.
pub const PACE_EVERY: u32 = 3;

/// When to pace the standby, from the encoder's backlog.
#[derive(Debug)]
pub struct PaceControl {
    high: usize,
    low: usize,
    every: u32,
    paced: bool,
}

impl Default for PaceControl {
    fn default() -> Self {
        Self::new(PACE_HIGH_WATER, PACE_LOW_WATER, PACE_EVERY)
    }
}

impl PaceControl {
    pub fn new(high: usize, low: usize, every: u32) -> Self {
        Self {
            high,
            low: low.min(high),
            every: every.max(1),
            paced: false,
        }
    }

    /// Feeds the frames waiting for the encoder. Returns the new pace when it
    /// changes.
    pub fn update(&mut self, backlog: usize) -> Option<u32> {
        if !self.paced && backlog >= self.high {
            self.paced = true;
            return Some(self.every);
        }
        if self.paced && backlog <= self.low {
            self.paced = false;
            return Some(1);
        }
        None
    }

    /// The pace the standby should have now.
    pub fn current(&self) -> u32 {
        if self.paced { self.every } else { 1 }
    }
}

/// Frames a standby keeps at `fps`: at least `RING_SPAN` of capture,
/// between `RING_MIN` and `RING_MAX`.
pub fn ring_depth(fps: u32) -> usize {
    let frames = (u128::from(fps) * RING_SPAN.as_millis()).div_ceil(1000);
    usize::try_from(frames)
        .unwrap_or(RING_MAX)
        .clamp(RING_MIN, RING_MAX)
}

/// Sent by a capture helper to the pipeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelperMessage {
    Hello {
        pid: u32,
        width: u32,
        height: u32,
        /// Windows: the shared textures the helper made.
        #[cfg(windows)]
        #[serde(default)]
        slots: u32,
    },
    /// The first frame arrived, so a promotion would deliver pictures.
    Ready,
    /// A frame in transport slot `slot`, stamped on the shared capture clock.
    Frame {
        seq: u64,
        timestamp_ns: u64,
        slot: u32,
    },
    Heartbeat,
    /// Standby only: the timestamp of the newest frame it holds, sent for
    /// every frame it keeps so the pipeline can spot a frozen active helper.
    Latest {
        timestamp_ns: u64,
    },
    Failed(String),
    Ended,
}

/// Sent by the pipeline to a capture helper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PipelineMessage {
    /// Start sending frames: first the kept frames newer than `after_ns`,
    /// then every new frame.
    Activate {
        after_ns: Option<u64>,
    },
    /// The pipeline no longer reads this slot.
    Release {
        slot: u32,
    },
    /// Standby only: capture and keep only every `every`th frame (1 is every
    /// frame). The pipeline paces the standby while its encoder is behind, so
    /// the standby's capture stops competing with the encoder. The stall rule
    /// keeps working, since `Latest` still advances, only less often. The
    /// cost: a freeze during overload can lose up to `every - 1` frames per
    /// kept frame. The active helper ignores it.
    Pace {
        every: u32,
    },
    Stop,
}

pub fn write_message<W: Write, M: Serialize>(writer: &mut W, message: &M) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    let len = u32::try_from(body.len())
        .ok()
        .filter(|len| *len <= MAX_MESSAGE)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "message too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&body)?;
    writer.flush()
}

/// `Ok(None)` means the peer closed the stream between messages.
pub fn read_message<R: Read, M: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> io::Result<Option<M>> {
    let mut len = [0u8; 4];
    loop {
        match reader.read(&mut len[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    reader.read_exact(&mut len[1..])?;
    let len = u32::from_le_bytes(len);
    if len > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut body = vec![0; len as usize];
    reader.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Lets through only frames newer than the last one forwarded, so frames a
/// promoted standby kept from before the switch never go backwards in time.
#[derive(Debug, Default)]
pub struct Gate {
    last: Option<u64>,
}

impl Gate {
    pub fn accept(&mut self, timestamp_ns: u64) -> bool {
        if self.last.is_some_and(|last| timestamp_ns <= last) {
            return false;
        }
        self.last = Some(timestamp_ns);
        true
    }

    pub fn last(&self) -> Option<u64> {
        self.last
    }
}

/// The standby's side: keeps the newest frames until promotion.
#[derive(Debug)]
pub struct Ring<F> {
    frames: VecDeque<(u64, F)>,
    depth: usize,
}

impl<F> Ring<F> {
    /// A ring for a take at `fps` (see `ring_depth`).
    pub fn for_fps(fps: u32) -> Self {
        Self::with_depth(ring_depth(fps))
    }

    pub fn with_depth(depth: usize) -> Self {
        let depth = depth.clamp(1, RING_MAX);
        Self {
            frames: VecDeque::with_capacity(depth),
            depth,
        }
    }

    /// Frames this ring keeps.
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// Keeps `frame` and returns the frame it pushed out, so the caller can
    /// give its buffer back to the capture API.
    pub fn push(&mut self, timestamp_ns: u64, frame: F) -> Option<F> {
        let dropped = (self.frames.len() >= self.depth)
            .then(|| self.frames.pop_front().map(|(_, frame)| frame))
            .flatten();
        self.frames.push_back((timestamp_ns, frame));
        dropped
    }

    /// Kept frames, oldest first.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut (u64, F)> {
        self.frames.iter_mut()
    }

    /// Kept frames newer than `after_ns`, oldest first. Older ones are
    /// returned separately so their buffers can be released.
    pub fn drain_after(&mut self, after_ns: Option<u64>) -> (Vec<(u64, F)>, Vec<F>) {
        let mut send = Vec::new();
        let mut drop = Vec::new();
        for (timestamp, frame) in self.frames.drain(..) {
            if after_ns.is_none_or(|after| timestamp > after) {
                send.push((timestamp, frame));
            } else {
                drop.push(frame);
            }
        }
        (send, drop)
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
}

/// Whether the active helper looks frozen: the standby has a frame more
/// than `STALL_AFTER` newer than the last frame the active delivered.
pub fn active_stalled(active_last_ns: Option<u64>, standby_latest_ns: Option<u64>) -> bool {
    match (active_last_ns, standby_latest_ns) {
        (Some(active), Some(standby)) => {
            standby.saturating_sub(active) > STALL_AFTER.as_nanos() as u64
        }
        _ => false,
    }
}

/// Whether to switch away from the active helper: it is behind the standby
/// by more than `STALL_AFTER` and has said nothing for `SILENT_AFTER`.
pub fn active_frozen(
    active_last_ns: Option<u64>,
    standby_latest_ns: Option<u64>,
    active_silent_for: Duration,
) -> bool {
    active_silent_for >= SILENT_AFTER && active_stalled(active_last_ns, standby_latest_ns)
}

/// Notices a helper that stopped talking without exiting.
#[derive(Debug, Clone, Copy)]
pub struct Watchdog {
    last_seen: Instant,
}

impl Watchdog {
    pub fn new(now: Instant) -> Self {
        Self { last_seen: now }
    }

    pub fn seen(&mut self, now: Instant) {
        self.last_seen = now;
    }

    pub fn silent_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_seen)
    }

    pub fn expired(&self, now: Instant) -> bool {
        self.silent_for(now) >= HEARTBEAT_TIMEOUT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Promote the ready standby and start a new standby.
    Promote,
    /// No ready standby: start a new active helper (a longer gap).
    ColdRestart,
    /// Too many replacements: fail the recording the usual way.
    GiveUp,
}

/// Decides what to do when a helper is lost and limits replacements.
#[derive(Debug, Default)]
pub struct Supervisor {
    replacements: VecDeque<Instant>,
    promotions: usize,
    cold_restarts: usize,
}

impl Supervisor {
    fn spend(&mut self, now: Instant) -> bool {
        while self
            .replacements
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= RESPAWN_WINDOW)
        {
            self.replacements.pop_front();
        }
        if self.replacements.len() >= RESPAWN_LIMIT {
            return false;
        }
        self.replacements.push_back(now);
        true
    }

    pub fn active_lost(&mut self, standby_ready: bool, now: Instant) -> Decision {
        if !self.spend(now) {
            return Decision::GiveUp;
        }
        if standby_ready {
            self.promotions += 1;
            Decision::Promote
        } else {
            self.cold_restarts += 1;
            Decision::ColdRestart
        }
    }

    /// Whether a lost standby may be replaced. Recording continues either way.
    pub fn standby_lost(&mut self, now: Instant) -> bool {
        self.spend(now)
    }

    pub fn promotions(&self) -> usize {
        self.promotions
    }

    pub fn cold_restarts(&self) -> usize {
        self.cold_restarts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pace_round_trips_and_has_hysteresis() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &PipelineMessage::Pace { every: 3 }).unwrap();
        let mut reader = bytes.as_slice();
        assert_eq!(
            read_message::<_, PipelineMessage>(&mut reader).unwrap(),
            Some(PipelineMessage::Pace { every: 3 })
        );

        let mut pace = PaceControl::new(30, 6, 3);
        assert_eq!(pace.current(), 1);
        assert_eq!(pace.update(29), None);
        assert_eq!(pace.update(30), Some(3));
        assert_eq!(pace.current(), 3);
        // Between the marks nothing changes, either way.
        assert_eq!(pace.update(31), None);
        assert_eq!(pace.update(7), None);
        assert_eq!(pace.update(29), None);
        assert_eq!(pace.update(6), Some(1));
        assert_eq!(pace.current(), 1);
        assert_eq!(pace.update(7), None);
        assert_eq!(pace.update(29), None);
        assert_eq!(pace.update(40), Some(3));
    }

    #[test]
    fn messages_round_trip_and_eof_between_messages_is_clean() {
        let mut bytes = Vec::new();
        let sent = [
            HelperMessage::Hello {
                pid: 7,
                width: 1920,
                height: 1080,
                #[cfg(windows)]
                slots: 11,
            },
            HelperMessage::Frame {
                seq: 3,
                timestamp_ns: 99,
                slot: 1,
            },
            HelperMessage::Ended,
        ];
        for message in &sent {
            write_message(&mut bytes, message).unwrap();
        }
        let mut reader = bytes.as_slice();
        for message in &sent {
            assert_eq!(
                read_message::<_, HelperMessage>(&mut reader)
                    .unwrap()
                    .as_ref(),
                Some(message)
            );
        }
        assert_eq!(read_message::<_, HelperMessage>(&mut reader).unwrap(), None);
    }

    #[test]
    fn a_cut_message_is_an_error_not_a_clean_end() {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &PipelineMessage::Activate { after_ns: Some(5) }).unwrap();
        for cut in 1..bytes.len() {
            assert!(
                read_message::<_, PipelineMessage>(&mut &bytes[..cut]).is_err(),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn oversized_length_is_rejected() {
        let bytes = (MAX_MESSAGE + 1).to_le_bytes();
        assert!(read_message::<_, HelperMessage>(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn gate_only_moves_forward() {
        let mut gate = Gate::default();
        assert!(gate.accept(10));
        assert!(!gate.accept(10));
        assert!(!gate.accept(9));
        assert!(gate.accept(11));
        assert_eq!(gate.last(), Some(11));
    }

    #[test]
    fn ring_keeps_newest_and_drains_only_newer_frames() {
        let mut ring = Ring::with_depth(RING_MIN);
        for t in 0..RING_MIN as u64 {
            assert_eq!(ring.push(t, t), None);
        }
        assert_eq!(ring.push(RING_MIN as u64, RING_MIN as u64), Some(0));
        let cut = RING_MIN as u64 - 2;
        let (send, drop) = ring.drain_after(Some(cut));
        assert_eq!(send, vec![(cut + 1, cut + 1), (cut + 2, cut + 2)]);
        assert_eq!(drop, (1..=cut).collect::<Vec<_>>());
        assert!(ring.is_empty());
        ring.push(50, 50);
        assert_eq!(ring.drain_after(None).0, vec![(50, 50)]);
    }

    #[test]
    fn stall_needs_a_standby_frame_well_past_the_active() {
        let step = STALL_AFTER.as_nanos() as u64;
        assert!(!active_stalled(None, Some(10 * step)));
        assert!(!active_stalled(Some(step), None));
        assert!(!active_stalled(Some(step), Some(2 * step)));
        assert!(active_stalled(Some(step), Some(2 * step + 1)));
        assert!(!active_stalled(Some(5 * step), Some(step)));
    }

    #[test]
    fn frozen_needs_both_a_lead_and_silence() {
        let step = STALL_AFTER.as_nanos() as u64;
        let behind = (Some(step), Some(2 * step + 1));
        assert!(active_frozen(behind.0, behind.1, SILENT_AFTER));
        assert!(!active_frozen(
            behind.0,
            behind.1,
            SILENT_AFTER.saturating_sub(Duration::from_millis(1))
        ));
        assert!(!active_frozen(
            Some(step),
            Some(2 * step),
            Duration::from_secs(10)
        ));
        assert!(!active_frozen(
            None,
            Some(10 * step),
            Duration::from_secs(10)
        ));
    }

    #[test]
    fn silence_window_spans_several_heartbeats_and_fits_the_ring() {
        assert!(SILENT_AFTER >= HEARTBEAT_INTERVAL * 3);
        // A switch needs `SILENT_AFTER` of silence, noticed within a
        // heartbeat; the ring must still reach back to the freeze then, at
        // every frame rate up to what `RING_MAX` covers.
        let switch = STALL_AFTER.max(SILENT_AFTER) + HEARTBEAT_INTERVAL;
        assert!(switch * 3 / 2 <= RING_SPAN);
        for fps in [1, 10, 24, 30, 50, 60, 90, 100, 120, 133] {
            let depth = u64::try_from(ring_depth(fps)).unwrap();
            let span = Duration::from_nanos(depth * 1_000_000_000 / u64::from(fps));
            assert!(span >= RING_SPAN, "{fps} fps keeps only {span:?}");
            assert!(span > switch, "{fps} fps");
        }
    }

    #[test]
    fn ring_depth_follows_the_frame_rate_within_bounds() {
        assert_eq!(ring_depth(0), RING_MIN);
        assert_eq!(ring_depth(30), RING_MIN);
        assert_eq!(ring_depth(40), RING_MIN);
        assert_eq!(ring_depth(60), 9);
        assert_eq!(ring_depth(120), 18);
        assert_eq!(ring_depth(144), RING_MAX);
        assert_eq!(ring_depth(u32::MAX), RING_MAX);
        let mut ring = Ring::for_fps(120);
        assert_eq!(ring.depth(), 18);
        for t in 0..18 {
            assert_eq!(ring.push(t, t), None);
        }
        assert_eq!(ring.push(18, 18), Some(0));
        assert_eq!(ring.len(), 18);
        assert_eq!(Ring::<u64>::with_depth(0).depth(), 1);
        assert_eq!(Ring::<u64>::with_depth(RING_MAX + 5).depth(), RING_MAX);
    }

    /// A freeze at 120 fps: the active's last frame is at 0, the switch
    /// happens as soon as the rules allow plus a heartbeat, and the ring
    /// must still hold every frame after 0.
    #[test]
    fn a_freeze_at_120_fps_loses_no_frame() {
        let step = 1_000_000_000 / 120;
        let switch_at = (SILENT_AFTER + HEARTBEAT_INTERVAL).as_nanos() as u64;
        let mut ring = Ring::for_fps(120);
        let mut t = 0;
        while t <= switch_at {
            ring.push(t, t);
            t += step;
        }
        let (send, _) = ring.drain_after(Some(0));
        assert_eq!(send.first().map(|(t, _)| *t), Some(step));
    }

    #[test]
    fn watchdog_expires_after_silence() {
        let start = Instant::now();
        let mut dog = Watchdog::new(start);
        assert!(!dog.expired(start + HEARTBEAT_TIMEOUT.saturating_sub(Duration::from_millis(1))));
        assert!(dog.expired(start + HEARTBEAT_TIMEOUT));
        assert_eq!(dog.silent_for(start + SILENT_AFTER), SILENT_AFTER);
        dog.seen(start + HEARTBEAT_TIMEOUT);
        assert!(!dog.expired(start + HEARTBEAT_TIMEOUT));
    }

    #[test]
    fn supervisor_promotes_restarts_and_gives_up_inside_the_window() {
        let start = Instant::now();
        let mut supervisor = Supervisor::default();
        assert_eq!(supervisor.active_lost(true, start), Decision::Promote);
        assert_eq!(supervisor.active_lost(false, start), Decision::ColdRestart);
        for _ in 2..RESPAWN_LIMIT {
            assert!(supervisor.standby_lost(start));
        }
        assert_eq!(supervisor.active_lost(true, start), Decision::GiveUp);
        assert!(!supervisor.standby_lost(start));
        assert_eq!(
            supervisor.active_lost(true, start + RESPAWN_WINDOW),
            Decision::Promote
        );
        assert_eq!(supervisor.promotions(), 2);
        assert_eq!(supervisor.cold_restarts(), 1);
    }
}
