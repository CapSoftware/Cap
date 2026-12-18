//! Repeats the last frame while a Windows video source is stalled, so the
//! encoder keeps a steady track, without taking the timestamp of a frame that
//! is only late.
//!
//! The Windows encoder loops used to repeat the last frame as soon as one
//! frame interval passed without a new one, stamped one interval after it:
//! the slot a slightly late real frame is stamped for. The real frame then
//! landed on the same timestamp and the muxer moved it by one tick, so a
//! camera with ordinary arrival jitter recorded duplicated frames followed by
//! frames shown for 11 µs (16 of 262 in real-capture run 39000141528).

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

/// Frame intervals of silence before the last frame is repeated. A repeat is
/// stamped one interval after the previous frame and sent once a frame for
/// that slot would be two intervals late.
const STALL_INTERVALS: u32 = 3;

pub(crate) enum Paced<F> {
    Frame(F, Duration),
    Repeat(Duration),
    End,
}

pub(crate) struct FramePacer {
    interval: Duration,
    first_repeat_hold: Duration,
    last: Option<LastFrame>,
    paused_since: Option<Instant>,
    /// The stream ended while a held frame still owed repeats.
    ending: bool,
    #[cfg(windows)]
    stop_cut: Option<super::core::StopCut>,
}

struct LastFrame {
    timestamp: Duration,
    arrived: Instant,
    repeats: u32,
}

impl FramePacer {
    pub(crate) fn new(frame_rate: u32) -> Self {
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(frame_rate.max(1))),
            first_repeat_hold: Duration::ZERO,
            last: None,
            paused_since: None,
            ending: false,
            #[cfg(windows)]
            stop_cut: None,
        }
    }

    /// Stops repeating once the recording has been asked to stop: a repeat
    /// then would carry the last frame past the stop request.
    #[cfg(windows)]
    pub(crate) fn stopping_at(mut self, stop_cut: Option<super::core::StopCut>) -> Self {
        self.stop_cut = stop_cut;
        self
    }

    /// Holds the first repeat after a frame until at least `hold` has passed
    /// since it arrived. A source that can take a moment to switch to a
    /// replacement capture, and then delivers the frames it missed, needs
    /// them to land before any repeat stamped over their slots. Repeats that
    /// fall due during the hold are sent when it ends, on the same grid.
    pub(crate) fn holding_first_repeat(mut self, hold: Option<Duration>) -> Self {
        self.first_repeat_hold = hold.unwrap_or(Duration::ZERO);
        self
    }

    /// Blocks until a frame arrives, the source has been silent long enough
    /// to repeat the last one, or the stream ends. Nothing repeats while
    /// `paused`. Frame timestamps exclude paused time, so on resume the last
    /// frame counts as having arrived that much later, and repeats continue
    /// on its grid two intervals behind real time: a source that sends
    /// nothing until the screen changes still gets the resumed span. Waits
    /// are cut to half an interval so a pause is timed to within that.
    pub(crate) fn next<F>(
        &mut self,
        rx: &Receiver<Option<(F, Duration)>>,
        paused: &AtomicBool,
    ) -> Paced<F> {
        if self.ending {
            return self.owed_repeat_or_end();
        }
        let slice = self.interval / 2;
        loop {
            let is_paused = paused.load(Ordering::Acquire);
            match (is_paused, self.paused_since) {
                (true, None) => self.paused_since = Some(Instant::now()),
                (false, Some(since)) => {
                    if let Some(last) = self.last.as_mut() {
                        last.arrived += since.elapsed();
                    }
                    self.paused_since = None;
                }
                _ => {}
            }
            let due = self.last.as_ref().map(|last| {
                let due = last.arrived + self.interval * (STALL_INTERVALS + last.repeats);
                if last.repeats == 0 {
                    due.max(last.arrived + self.first_repeat_hold)
                } else {
                    due
                }
            });
            // A repeat fires about two intervals after the slot it fills, so
            // past this point it would fill a slot after the stop request.
            // A held first repeat fires later than that, so with a hold the
            // slot itself decides: repeats owed for slots up to the stop
            // request still go out.
            #[cfg(windows)]
            let stopped = match (self.stop_cut.as_ref(), self.last.as_ref()) {
                (Some(cut), Some(last)) if !self.first_repeat_hold.is_zero() => {
                    cut.instant().is_some_and(|cut| {
                        last.arrived + self.interval * (last.repeats + 1) > cut + self.interval
                    })
                }
                (Some(cut), _) => cut.excludes(Instant::now(), self.interval * STALL_INTERVALS),
                (None, _) => false,
            };
            #[cfg(not(windows))]
            let stopped = false;
            let received = match due {
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(_) if is_paused || stopped => rx.recv_timeout(slice),
                Some(due) => {
                    rx.recv_timeout(due.saturating_duration_since(Instant::now()).min(slice))
                }
            };
            match received {
                Ok(Some((frame, timestamp))) => {
                    // The pause so far happened before this frame; if it
                    // continues, the next call times it from now.
                    self.paused_since = None;
                    self.last = Some(LastFrame {
                        timestamp,
                        arrived: Instant::now(),
                        repeats: 0,
                    });
                    return Paced::Frame(frame, timestamp);
                }
                Ok(None) | Err(RecvTimeoutError::Disconnected) => {
                    // A held first repeat may not have fired yet: the slots it
                    // owes up to the stop still go out before the end.
                    if self.first_repeat_hold.is_zero() {
                        return Paced::End;
                    }
                    self.ending = true;
                    return self.owed_repeat_or_end();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if is_paused || stopped || due.is_some_and(|due| Instant::now() < due) {
                        continue;
                    }
                    let Some(last) = self.last.as_mut() else {
                        continue;
                    };
                    last.repeats += 1;
                    return Paced::Repeat(last.timestamp + self.interval * last.repeats);
                }
            }
        }
    }

    /// After the stream ended: the next repeat a held frame owes for a slot up
    /// to one interval past the stop request, as while running, then the end.
    fn owed_repeat_or_end<F>(&mut self) -> Paced<F> {
        #[cfg(windows)]
        let cut = self
            .stop_cut
            .as_ref()
            .and_then(|cut| cut.instant())
            .unwrap_or_else(Instant::now);
        #[cfg(not(windows))]
        let cut = Instant::now();
        if self.paused_since.is_none()
            && let Some(last) = self.last.as_mut()
            && last.arrived + self.interval * (last.repeats + 1) <= cut + self.interval
        {
            last.repeats += 1;
            return Paced::Repeat(last.timestamp + self.interval * last.repeats);
        }
        Paced::End
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc::sync_channel};

    // Long intervals so a loaded runner's oversleep (tens of ms) never
    // reaches the three-interval stall in the jitter test.
    const FPS: u32 = 5;
    const INTERVAL: Duration = Duration::from_millis(200);

    fn at(n: u32) -> Duration {
        INTERVAL * n
    }

    #[test]
    fn jittered_frames_pass_through_without_repeats() {
        let (tx, rx) = sync_channel(64);
        let sender = std::thread::spawn(move || {
            for n in 0..10u32 {
                // Frames arrive up to three quarters of an interval late.
                std::thread::sleep(if n % 2 == 0 {
                    INTERVAL + INTERVAL * 3 / 4
                } else {
                    INTERVAL / 4
                });
                tx.send(Some((n, at(n)))).unwrap();
            }
            tx.send(None).unwrap();
        });
        let mut pacer = FramePacer::new(FPS);
        let paused = AtomicBool::new(false);
        let mut seen = Vec::new();
        loop {
            match pacer.next(&rx, &paused) {
                Paced::Frame(n, ts) => seen.push((n, ts)),
                Paced::Repeat(ts) => panic!("repeat at {ts:?} for a frame that was only late"),
                Paced::End => break,
            }
        }
        sender.join().unwrap();
        assert_eq!(seen, (0..10).map(|n| (n, at(n))).collect::<Vec<_>>());
    }

    #[test]
    fn a_stall_repeats_the_last_frame_on_its_grid_behind_real_time() {
        let (tx, rx) = sync_channel(4);
        let mut pacer = FramePacer::new(FPS);
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        let start = Instant::now();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        let Paced::Repeat(first) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(first, at(11));
        assert!(start.elapsed() >= INTERVAL * STALL_INTERVALS);
        let Paced::Repeat(second) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(second, at(12));
        assert!(start.elapsed() >= INTERVAL * (STALL_INTERVALS + 1));
        // The source resumes with a frame captured after the stall.
        tx.send(Some((8, at(16)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(8, ts) if ts == at(16)));
    }

    /// A held pacer sends no repeat until the hold has passed, then catches
    /// up on the same grid.
    #[test]
    fn a_held_first_repeat_waits_for_the_hold_then_keeps_the_grid() {
        let (tx, rx) = sync_channel(4);
        let hold = INTERVAL * (STALL_INTERVALS + 2);
        let mut pacer = FramePacer::new(FPS).holding_first_repeat(Some(hold));
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        let start = Instant::now();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        let Paced::Repeat(first) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(first, at(11));
        assert!(start.elapsed() >= hold);
        let Paced::Repeat(second) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(second, at(12));
    }

    /// Frames that arrive during the hold, even ones captured during the
    /// silence, go out without a repeat ahead of them.
    #[test]
    fn frames_during_the_hold_go_out_before_any_repeat() {
        let (tx, rx) = sync_channel(4);
        let hold = INTERVAL * (STALL_INTERVALS + 2);
        let mut pacer = FramePacer::new(FPS).holding_first_repeat(Some(hold));
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        let sender = std::thread::spawn(move || {
            std::thread::sleep(INTERVAL * (STALL_INTERVALS + 1));
            tx.send(Some((8, at(11)))).unwrap();
            tx.send(Some((9, at(12)))).unwrap();
        });
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(8, ts) if ts == at(11)));
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(9, ts) if ts == at(12)));
        sender.join().unwrap();
    }

    /// Once the recording was asked to stop, a stalled source is not carried
    /// past the request with repeats while Stop has yet to reach the encoder.
    #[cfg(windows)]
    #[test]
    fn late_stop_cut_stops_repeating_the_last_frame_after_the_stop_request() {
        let (tx, rx) = sync_channel(4);
        let cut = super::super::core::StopCut::default();
        let mut pacer = FramePacer::new(FPS).stopping_at(Some(cut.clone()));
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        assert!(cut.mark());
        let ender = std::thread::spawn(move || {
            std::thread::sleep(INTERVAL * (STALL_INTERVALS + 6));
            tx.send(None).unwrap();
        });
        let mut repeats = Vec::new();
        loop {
            match pacer.next(&rx, &paused) {
                Paced::Repeat(ts) => repeats.push(ts),
                Paced::End => break,
                Paced::Frame(..) => panic!("no frame was sent"),
            }
        }
        ender.join().unwrap();
        // Without the cut this stall repeats the frame about six times.
        assert!(
            repeats.len() <= 1,
            "repeats after the stop request: {repeats:?}"
        );
    }

    /// A held pacer still sends the repeats owed for slots before the stop
    /// request when the hold ends after it, and none after it.
    #[cfg(windows)]
    #[test]
    fn a_held_stall_keeps_the_repeats_owed_before_the_stop_request() {
        let (tx, rx) = sync_channel(4);
        let cut = super::super::core::StopCut::default();
        let hold = INTERVAL * (STALL_INTERVALS + 2);
        let mut pacer = FramePacer::new(FPS)
            .stopping_at(Some(cut.clone()))
            .holding_first_repeat(Some(hold));
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        std::thread::sleep(INTERVAL / 2);
        assert!(cut.mark());
        let ender = std::thread::spawn(move || {
            std::thread::sleep(hold + INTERVAL * 3);
            tx.send(None).unwrap();
        });
        let mut repeats = Vec::new();
        loop {
            match pacer.next(&rx, &paused) {
                Paced::Repeat(ts) => repeats.push(ts),
                Paced::End => break,
                Paced::Frame(..) => panic!("no frame was sent"),
            }
        }
        ender.join().unwrap();
        assert_eq!(repeats, vec![at(11)]);
    }

    /// Stop inside the hold: the stream ends before the held first repeat is
    /// due, and the repeats owed before the stop request still go out.
    #[cfg(windows)]
    #[test]
    fn a_held_stall_ending_inside_the_hold_still_sends_the_owed_repeats() {
        let (tx, rx) = sync_channel(4);
        let cut = super::super::core::StopCut::default();
        let hold = INTERVAL * (STALL_INTERVALS + 2);
        let mut pacer = FramePacer::new(FPS)
            .stopping_at(Some(cut.clone()))
            .holding_first_repeat(Some(hold));
        let paused = AtomicBool::new(false);
        tx.send(Some((7u32, at(10)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(7, ts) if ts == at(10)));
        std::thread::sleep(INTERVAL / 2);
        assert!(cut.mark());
        std::thread::sleep(INTERVAL);
        tx.send(None).unwrap();
        let mut repeats = Vec::new();
        loop {
            match pacer.next(&rx, &paused) {
                Paced::Repeat(ts) => repeats.push(ts),
                Paced::End => break,
                Paced::Frame(..) => panic!("no frame was sent"),
            }
        }
        assert_eq!(repeats, vec![at(11)]);
        assert!(matches!(pacer.next(&rx, &paused), Paced::End));
    }

    #[test]
    fn nothing_repeats_while_paused() {
        let (tx, rx) = sync_channel(4);
        let mut pacer = FramePacer::new(FPS);
        let paused = AtomicBool::new(false);
        tx.send(Some((1u32, at(0)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(1, _)));
        paused.store(true, Ordering::Release);
        let sender = std::thread::spawn(move || {
            std::thread::sleep(INTERVAL * 8);
            tx.send(Some((2, at(40)))).unwrap();
            tx.send(None).unwrap();
        });
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(2, ts) if ts == at(40)));
        assert!(matches!(pacer.next(&rx, &paused), Paced::End));
        sender.join().unwrap();
    }

    #[test]
    fn repeats_resume_after_a_pause_on_the_last_frames_grid() {
        let (tx, rx) = sync_channel(4);
        let mut pacer = FramePacer::new(FPS);
        let paused = Arc::new(AtomicBool::new(false));
        tx.send(Some((1u32, at(5)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(1, _)));
        let start = Instant::now();
        paused.store(true, Ordering::Release);
        let resumer = {
            let paused = paused.clone();
            std::thread::spawn(move || {
                std::thread::sleep(INTERVAL * 6);
                paused.store(false, Ordering::Release);
            })
        };
        // A static screen: nothing arrives after the resume either.
        let Paced::Repeat(first) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat after the resume");
        };
        assert_eq!(first, at(6));
        assert!(start.elapsed() >= INTERVAL * (6 + STALL_INTERVALS));
        let Paced::Repeat(second) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(second, at(7));
        resumer.join().unwrap();
        drop(tx);
    }

    #[test]
    fn a_frame_that_arrives_while_paused_ends_the_pause_adjustment() {
        let (tx, rx) = sync_channel(4);
        let mut pacer = FramePacer::new(FPS);
        let paused = AtomicBool::new(false);
        tx.send(Some((1u32, at(0)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(1, _)));
        paused.store(true, Ordering::Release);
        tx.send(Some((2, at(1)))).unwrap();
        assert!(matches!(pacer.next(&rx, &paused), Paced::Frame(2, _)));
        let arrived = Instant::now();
        paused.store(false, Ordering::Release);
        std::thread::sleep(INTERVAL * 6);
        // Frame 2 has been up for six intervals: its first repeat is overdue.
        let Paced::Repeat(first) = pacer.next(&rx, &paused) else {
            panic!("expected a repeat");
        };
        assert_eq!(first, at(2));
        assert!(arrived.elapsed() < INTERVAL * 8);
        drop(tx);
    }

    #[test]
    fn the_stream_ends_on_none_or_disconnect() {
        let paused = AtomicBool::new(false);
        let (tx, rx) = sync_channel::<Option<(u32, Duration)>>(1);
        tx.send(None).unwrap();
        assert!(matches!(
            FramePacer::new(FPS).next(&rx, &paused),
            Paced::End
        ));
        drop(tx);
        assert!(matches!(
            FramePacer::new(FPS).next(&rx, &paused),
            Paced::End
        ));
    }
}
