//! Long random walks over the session with the app's side modelled the way
//! `meetings/mod.rs` drives it (StartCapture opens a capture, StopCapture
//! ends it at once and its drain comes back later as `on_capture_stopped`).
//! BH_SEEDS sets how many walks run; failures print their seed and step.

use super::*;
use crate::test_rng::Rng;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Capture {
    None,
    Starting,
    Running,
}

struct World {
    s: Session,
    now: u64,
    capture: Capture,
    drains: Vec<(u32, usize)>,
    doc: u32,
    session_doc: Option<u32>,
    chars: usize,
    last_stop: Option<StopReason>,
    notes: u32,
    meeting_chars: usize,
    log: Vec<String>,
}

impl World {
    fn apply(&mut self, what: &str, actions: Vec<SessionAction>) -> Result<(), String> {
        self.log.push(format!("t={} {what} -> {actions:?}", self.now));
        for action in actions {
            match action {
                SessionAction::StartCapture { resume } => {
                    if self.capture != Capture::None {
                        return Err(format!(
                            "StartCapture(resume={resume}) while a capture is {:?}",
                            self.capture
                        ));
                    }
                    if self.s.asleep {
                        return Err("StartCapture while asleep".into());
                    }
                    if !resume {
                        self.doc += 1;
                        self.notes = 0;
                        self.chars = 0;
                        self.last_stop = None;
                        self.meeting_chars = 0;
                    }
                    self.capture = Capture::Starting;
                    self.session_doc = Some(self.doc);
                }
                SessionAction::StopCapture { reason } => {
                    if self.capture != Capture::None {
                        self.drains.push((self.doc, self.chars));
                    }
                    self.capture = Capture::None;
                    self.last_stop = Some(reason);
                }
                SessionAction::GenerateNotes => self.notes += 1,
                _ => {}
            }
        }
        self.check()
    }

    fn check(&self) -> Result<(), String> {
        match (self.s.state, self.capture) {
            (SessionState::Recording, c) if c != Capture::Running => {
                return Err(format!("session Recording with capture {c:?}"));
            }
            (SessionState::Starting, c) if c != Capture::Starting => {
                return Err(format!("session Starting with capture {c:?}"));
            }
            (SessionState::Idle | SessionState::Stopping, c) if c != Capture::None => {
                return Err(format!("session {:?} with capture {c:?}", self.s.state));
            }
            _ => {}
        }
        if self.notes > 1 {
            return Err(format!("{} GenerateNotes for one meeting", self.notes));
        }
        Ok(())
    }
}

fn walk(seed: u64) -> Result<(), (usize, String, Vec<String>)> {
    let mut rng = Rng::new(seed);
    let config = SessionConfig {
        stop_when_call_ends: rng.chance(80),
        inactivity_warn_ms: if rng.chance(70) {
            Some(1_000 + rng.below(900_000))
        } else {
            None
        },
        inactivity_stop_after_ms: 1_000 + rng.below(200_000),
        resume_offer_ms: 1_000 + rng.below(60_000),
        sleep_offer_ms: 1_000 + rng.below(600_000),
        join_window_ms: rng.below(600_000),
        joined_call_min_speech_ms: rng.below(120_000),
        ..SessionConfig::default()
    };
    let mut w = World {
        s: Session::new(config),
        now: 0,
        capture: Capture::None,
        drains: Vec::new(),
        doc: 0,
        session_doc: None,
        chars: 0,
        last_stop: None,
        notes: 0,
        meeting_chars: 0,
        log: Vec::new(),
    };
    let apps = ["zoom", "teams", "chrome", "slack"];
    let steps = 200 + rng.below(800) as usize;
    let fail = |w: &World, step: usize, e: String| {
        let tail = w.log.iter().rev().take(14).rev().cloned().collect();
        (step, e, tail)
    };
    for step in 0..steps {
        // Time: mostly small steps, sometimes long gaps, sometimes backwards.
        match rng.below(20) {
            0 => w.now += 600_000 + rng.below(7_200_000),
            1 => w.now = w.now.saturating_sub(rng.below(120_000)),
            _ => w.now += rng.below(15_000),
        }
        let mut fired = 0;
        while let Some(due) = w.s.next_deadline()
            && due.0 <= w.now
            && due.0 > w.s.now.0
            && fired < 8
        {
            fired += 1;
            let a = w.s.tick(due);
            if let Err(e) = w.apply("timer", a) {
                return Err(fail(&w, step, e));
            }
        }
        let now = Millis(w.now);
        let r = match rng.below(17) {
            0 | 1 if !w.s.asleep => {
                // start_internal
                let mut r = Ok(());
                if w.capture != Capture::None {
                    let a = w.s.stop(now, StopReason::Replaced);
                    r = r.and(w.apply("stop(Replaced)", a));
                }
                if w.s.state == SessionState::Stopping {
                    w.session_doc = None;
                    let chars = w.chars;
                    w.meeting_chars = chars;
                    let a = w.s.on_capture_stopped(now, chars);
                    r = r.and(w.apply("forced on_capture_stopped", a));
                }
                if w.s.state == SessionState::Idle {
                    if w.s.resume_offer_until.is_some() {
                        let a = w.s.decline_resume(now);
                        r = r.and(w.apply("decline before start", a));
                    }
                    let app = rng.chance(50).then(|| rng.pick(&apps).to_string());
                    let a = w.s.start(now, app);
                    r = r.and(w.apply("start", a));
                }
                r
            }
            2 if !w.s.asleep => {
                let reason = *rng.pick(&[
                    StopReason::User,
                    StopReason::UserFromIndicator,
                    StopReason::Quit,
                    StopReason::Deleted,
                ]);
                let a = w.s.stop(now, reason);
                w.apply(&format!("stop({reason:?})"), a)
            }
            3 if !w.s.asleep && w.s.resume_offer_until.is_some() => {
                let a = w.s.resume(now);
                w.apply("resume", a)
            }
            4 if !w.s.asleep => {
                let a = w.s.decline_resume(now);
                w.apply("decline_resume", a)
            }
            5 if !w.s.asleep => {
                let a = w.s.keep_recording(now);
                w.apply("keep_recording", a)
            }
            6 | 7 if w.capture == Capture::Starting => {
                w.capture = Capture::Running;
                let a = w.s.on_capture_started(now);
                w.apply("on_capture_started", a)
            }
            8 if w.capture != Capture::None && rng.chance(30) => {
                let a = w.s.on_capture_error(now);
                w.apply("on_capture_error", a)
            }
            9 if !w.drains.is_empty() => {
                // on_drained: drains can land in any order; only the session's
                // own doc, while it is Stopping, reaches the session.
                let i = rng.below(w.drains.len() as u64) as usize;
                let (doc, chars) = w.drains.remove(i);
                if w.s.state == SessionState::Stopping && w.session_doc == Some(doc) {
                    w.session_doc = None;
                    w.meeting_chars = chars;
                    let a = w.s.on_capture_stopped(now, chars);
                    w.apply(&format!("drained(doc {doc}, {chars})"), a)
                } else {
                    w.log.push(format!("t={} drain of doc {doc} ignored", w.now));
                    Ok(())
                }
            }
            10 if !w.s.asleep => {
                let source = if rng.chance(50) {
                    Source::Mic
                } else {
                    Source::System
                };
                let ms = rng.below(20_000);
                if w.capture == Capture::Running {
                    w.chars += (ms / 60) as usize;
                }
                let a = w.s.on_speech(now, source, ms);
                w.apply("speech", a)
            }
            11 if !w.s.asleep => {
                let app = *rng.pick(&apps);
                let a = w.s.on_call_started(now, app);
                w.apply(&format!("call_started({app})"), a)
            }
            12 if !w.s.asleep => {
                let app = *rng.pick(&apps);
                let a = w.s.on_call_ended(now, app);
                w.apply(&format!("call_ended({app})"), a)
            }
            13 => {
                let a = w.s.on_sleep(now);
                w.apply("sleep", a)
            }
            14 => {
                let a = w.s.on_wake(now);
                w.apply("wake", a)
            }
            15 => {
                let a = w.s.call_still_on_after_wake(now);
                w.apply("call_still_on_after_wake", a)
            }
            _ => {
                if rng.chance(20) {
                    let end = rng.chance(70).then(|| Millis(w.now + rng.below(3_600_000)));
                    w.s.set_linked_event_end(end);
                }
                let a = w.s.tick(now);
                w.apply("tick", a)
            }
        };
        if let Err(e) = r {
            return Err(fail(&w, step, e));
        }
    }
    // Wind down the way a person would: wake, let the drain land, stop,
    // let it drain, and let every offer run out.
    w.now += 1_000;
    let a = w.s.on_wake(Millis(w.now));
    if let Err(e) = w.apply("final wake", a) {
        return Err(fail(&w, steps, e));
    }
    if w.capture == Capture::Starting {
        w.now += 1_000;
        w.capture = Capture::Running;
        let a = w.s.on_capture_started(Millis(w.now));
        if let Err(e) = w.apply("final capture started", a) {
            return Err(fail(&w, steps, e));
        }
    }
    w.now += 1_000;
    let a = w.s.stop(Millis(w.now), StopReason::User);
    if let Err(e) = w.apply("final stop", a) {
        return Err(fail(&w, steps, e));
    }
    for (doc, chars) in std::mem::take(&mut w.drains) {
        if w.s.state == SessionState::Stopping && w.session_doc == Some(doc) {
            w.session_doc = None;
            w.meeting_chars = chars;
            w.now += 1_000;
            let a = w.s.on_capture_stopped(Millis(w.now), chars);
            if let Err(e) = w.apply(&format!("final drained(doc {doc}, {chars})"), a) {
                return Err(fail(&w, steps, e));
            }
        }
    }
    w.now += 10_000_000;
    let a = w.s.tick(Millis(w.now));
    if let Err(e) = w.apply("final tick", a) {
        return Err(fail(&w, steps, e));
    }
    if w.s.state != SessionState::Idle {
        return Err(fail(
            &w,
            steps,
            format!("still {:?} after stop and drain", w.s.state),
        ));
    }
    let expected = w.s.has_meeting
        && w.last_stop.is_some_and(StopReason::allows_notes)
        && w.meeting_chars >= w.s.config.min_transcript_chars;
    if expected && w.notes == 0 {
        return Err(fail(
            &w,
            steps,
            format!(
                "meeting stopped ({:?}, {} chars) and settled, but no notes were asked for (pending {:?})",
                w.last_stop, w.meeting_chars, w.s.pending_notes
            ),
        ));
    }
    Ok(())
}

#[test]
fn bughunt_session_random_walks() {
    let seeds: u64 = std::env::var("BH_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(500);
    let start: u64 = std::env::var("BH_SEED_START")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut failed = Vec::new();
    for seed in start..start + seeds {
        if let Err((step, error, tail)) = walk(seed) {
            if failed.len() < 6 {
                eprintln!("SEED {seed} step {step}: {error}");
                for line in &tail {
                    eprintln!("    {line}");
                }
            }
            failed.push((seed, error));
        }
    }
    let mut kinds: Vec<String> = failed
        .iter()
        .map(|(_, e)| e.split(['(', '{']).next().unwrap_or("").trim().to_string())
        .collect();
    kinds.sort();
    kinds.dedup();
    eprintln!(
        "{} of {seeds} walks failed; kinds: {kinds:?}; seeds: {:?}",
        failed.len(),
        failed.iter().take(30).map(|(s, _)| *s).collect::<Vec<_>>()
    );
    assert!(failed.is_empty());
}
