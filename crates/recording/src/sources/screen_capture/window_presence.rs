//! A window recorded as a region of its display: what the picture shows
//! while that window is closed or put away, and when the recording gives up
//! waiting for it.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};
use tracing::info;

/// How long a recording carries on, picture black, after its window has
/// gone for good before it stops and saves.
pub const WINDOW_CLOSED_STOP_AFTER: Duration = Duration::from_secs(60);

/// How often the window is checked. Each check is a round trip to the window
/// server, so it runs on a timer and never with a captured frame.
pub const WATCH_INTERVAL: Duration = Duration::from_millis(50);

/// A window that fades is either closing or only dimming, and one check cannot
/// tell. The picture is held until the next one can.
const FADE_SETTLE: Duration = Duration::from_millis(40);

/// A window going into or out of full screen is not shown on its Space for a
/// moment (30 ms measured). A window that is not shown where it could be
/// only counts as away once that has lasted this long.
const UNSHOWN_SETTLE: Duration = Duration::from_millis(100);

static WINDOW_CLOSED_END: AtomicBool = AtomicBool::new(false);

/// Screen capture is ending the recording because its window closed. The app
/// reads this once, with [`take_window_closed_end`], to say why it stopped.
pub fn note_window_closed_end() {
    WINDOW_CLOSED_END.store(true, Ordering::Release);
}

pub fn take_window_closed_end() -> bool {
    WINDOW_CLOSED_END.swap(false, Ordering::AcqRel)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowSighting {
    /// Shown, or kept on a Space that is not showing.
    Present,
    /// Minimized, hidden with its app, or faded out. It can come back.
    PutAway,
    /// Still shown, its alpha falling or rising. Away once that has lasted
    /// [`FADE_SETTLE`].
    Fading,
    /// Not shown where it could be, with nothing to say it was minimized or
    /// hidden: closed with its app keeping it, for one. Away once that has
    /// lasted [`UNSHOWN_SETTLE`]. It can come back, so it never ends the
    /// recording.
    Unshown,
    /// Gone: closed for good, or its app quit.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Picture {
    Screen,
    /// Neither the screen nor black until the window is known to be there or
    /// away: the last picture stays, and a captured frame waits.
    Held,
    Black,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watched {
    /// The picture just changed to this. Capture only delivers a frame when
    /// the screen changes, so when it turns black the watcher has to record
    /// a black frame itself.
    pub turned: Option<Picture>,
    pub stop: bool,
}

#[derive(Default)]
pub struct WindowGate {
    picture: AtomicU8,
}

impl WindowGate {
    /// A recording can start on a window that is already away, after a pause.
    pub fn starting(sighting: Option<WindowSighting>) -> Self {
        let away = sighting.is_some_and(|sighting| sighting != WindowSighting::Present);
        let picture = if away {
            Picture::Black
        } else {
            Picture::Screen
        };
        Self {
            picture: AtomicU8::new(picture as u8),
        }
    }

    pub fn frame(&self) -> Picture {
        match self.picture.load(Ordering::Acquire) {
            picture if picture == Picture::Screen as u8 => Picture::Screen,
            picture if picture == Picture::Held as u8 => Picture::Held,
            _ => Picture::Black,
        }
    }

    pub fn away(&self) -> bool {
        self.frame() == Picture::Black
    }
}

#[derive(Debug, Default)]
struct WindowPresence {
    unsure_since: Option<(WindowSighting, Duration)>,
    closed_since: Option<Duration>,
}

impl WindowPresence {
    /// `sighting` is `None` when the window server gave no answer, which
    /// changes nothing. `now` is a monotonic time. Only a window gone for
    /// good runs the clock, and only while the recording is `recording`: a
    /// pause clears it, and it starts again from the resume.
    fn sighted(
        &mut self,
        gate: &WindowGate,
        sighting: Option<WindowSighting>,
        now: Duration,
        recording: bool,
    ) -> Watched {
        let Some(sighting) = sighting else {
            return Watched {
                turned: None,
                stop: false,
            };
        };

        let settle = match sighting {
            WindowSighting::Fading => Some(FADE_SETTLE),
            WindowSighting::Unshown => Some(UNSHOWN_SETTLE),
            _ => None,
        };
        // A window that faded and is then not shown has gone, so it waits from
        // the fade.
        self.unsure_since = settle.map(|_| match self.unsure_since {
            Some((WindowSighting::Fading, since)) => (WindowSighting::Fading, since),
            Some((unsure, since)) if unsure == sighting => (unsure, since),
            _ => (sighting, now),
        });
        let settled = settle
            .zip(self.unsure_since)
            .is_none_or(|(settle, (_, since))| now.saturating_sub(since) >= settle);
        let was_away = gate.away();
        let picture = match sighting {
            WindowSighting::Present => Picture::Screen,
            _ if was_away || settled => Picture::Black,
            _ => Picture::Held,
        };
        gate.picture.store(picture as u8, Ordering::Release);
        let away = picture == Picture::Black;
        let turned = (was_away != away).then(|| {
            if away {
                info!(
                    ?sighting,
                    "The recorded window is away; its region is black"
                );
                Picture::Black
            } else {
                info!("The recorded window is back; its region shows the screen again");
                Picture::Screen
            }
        });

        let stop = if sighting == WindowSighting::Closed && recording {
            now.saturating_sub(*self.closed_since.get_or_insert(now)) >= WINDOW_CLOSED_STOP_AFTER
        } else {
            self.closed_since = None;
            false
        };

        Watched { turned, stop }
    }
}

pub struct WindowWatch {
    gate: Arc<WindowGate>,
    presence: WindowPresence,
    interval: tokio::time::Interval,
    started: Instant,
}

impl WindowWatch {
    pub fn new(gate: Arc<WindowGate>) -> Self {
        let mut interval = tokio::time::interval(WATCH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self {
            gate,
            presence: WindowPresence::default(),
            interval,
            started: Instant::now(),
        }
    }

    pub async fn wake(&mut self) {
        self.interval.tick().await;
    }

    pub fn sighted(&mut self, sighting: Option<WindowSighting>, recording: bool) -> Watched {
        self.presence
            .sighted(&self.gate, sighting, self.started.elapsed(), recording)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WindowSighting::{Closed, Fading, Present, PutAway, Unshown};

    fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn millis(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    const KEEP: Watched = Watched {
        turned: None,
        stop: false,
    };
    const BLACK: Watched = Watched {
        turned: Some(Picture::Black),
        stop: false,
    };
    const SCREEN: Watched = Watched {
        turned: Some(Picture::Screen),
        stop: false,
    };
    const STOP: Watched = Watched {
        turned: None,
        stop: true,
    };

    #[derive(Default)]
    struct Rig {
        gate: WindowGate,
        presence: WindowPresence,
    }

    impl Rig {
        fn sighted(&mut self, sighting: WindowSighting, now: Duration) -> Watched {
            self.presence.sighted(&self.gate, Some(sighting), now, true)
        }

        fn paused(&mut self, sighting: WindowSighting, now: Duration) -> Watched {
            self.presence
                .sighted(&self.gate, Some(sighting), now, false)
        }

        fn no_answer(&mut self, now: Duration) -> Watched {
            self.presence.sighted(&self.gate, None, now, true)
        }
    }

    #[test]
    fn a_window_that_stays_keeps_every_frame() {
        let mut rig = Rig::default();
        for check in 0..2400 {
            assert_eq!(rig.gate.frame(), Picture::Screen);
            assert_eq!(rig.sighted(Present, millis(check * 50)), KEEP);
        }
    }

    #[test]
    fn a_closed_window_turns_black_once_and_stops_when_the_wait_runs_out() {
        let mut rig = Rig::default();
        assert_eq!(rig.gate.frame(), Picture::Screen);
        assert_eq!(rig.sighted(Closed, seconds(5)), BLACK);
        assert_eq!(rig.gate.frame(), Picture::Black);
        assert_eq!(rig.sighted(Closed, seconds(64)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Black);
        assert_eq!(rig.sighted(Closed, seconds(65)), STOP);
    }

    #[test]
    fn the_same_window_shown_again_returns_the_picture() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Unshown, seconds(0)), KEEP);
        assert_eq!(rig.sighted(Unshown, seconds(1)), BLACK);
        assert_eq!(rig.sighted(Unshown, seconds(59)), KEEP);
        assert_eq!(rig.sighted(Present, seconds(59)), SCREEN);
        assert_eq!(rig.gate.frame(), Picture::Screen);
        assert_eq!(rig.sighted(Present, seconds(200)), KEEP);

        assert_eq!(rig.sighted(PutAway, seconds(300)), BLACK);
        assert_eq!(rig.sighted(Present, seconds(301)), SCREEN);
    }

    #[test]
    fn a_window_put_away_is_black_and_never_stops_the_recording() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(PutAway, seconds(0)), BLACK);
        for second in 1..600 {
            assert_eq!(rig.sighted(PutAway, seconds(second)), KEEP);
            assert_eq!(rig.gate.frame(), Picture::Black);
        }
        assert_eq!(rig.sighted(Present, seconds(600)), SCREEN);
        assert_eq!(rig.gate.frame(), Picture::Screen);
    }

    /// Closed with its app keeping it, a panel its app hides, a background
    /// tab: black once it has lasted, and never the end of the recording.
    #[test]
    fn a_window_not_shown_where_it_could_be_is_black_once_it_has_lasted_and_never_stops() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Unshown, millis(0)), KEEP);
        assert_eq!(rig.sighted(Unshown, millis(50)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Held);
        assert_eq!(rig.sighted(Present, millis(90)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Screen);

        assert_eq!(rig.sighted(Unshown, seconds(10)), KEEP);
        assert_eq!(rig.sighted(Unshown, millis(10_100)), BLACK);
        for second in 11..600 {
            assert_eq!(rig.sighted(Unshown, seconds(second)), KEEP);
            assert_eq!(rig.gate.frame(), Picture::Black);
        }
        assert_eq!(rig.sighted(Present, seconds(600)), SCREEN);
    }

    #[test]
    fn a_window_that_dims_holds_the_picture_and_never_turns_it_black() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Present, millis(0)), KEEP);
        assert_eq!(rig.sighted(Fading, millis(50)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Held);
        assert_eq!(rig.sighted(Present, millis(100)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Screen);
    }

    #[test]
    fn a_window_that_keeps_fading_is_black_at_the_second_check() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Fading, millis(50)), KEEP);
        assert_eq!(rig.sighted(Fading, millis(100)), BLACK);
        assert_eq!(rig.sighted(Fading, millis(150)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Black);
        assert_eq!(rig.sighted(Present, millis(200)), SCREEN);

        assert_eq!(rig.sighted(Fading, millis(250)), KEEP);
        assert_eq!(rig.sighted(PutAway, millis(300)), BLACK);
        assert_eq!(rig.sighted(Present, millis(350)), SCREEN);

        assert_eq!(rig.sighted(Fading, millis(400)), KEEP);
        assert_eq!(rig.sighted(Unshown, millis(450)), KEEP);
        assert_eq!(rig.sighted(Unshown, millis(500)), BLACK);
    }

    #[test]
    fn a_window_that_faded_out_and_then_went_for_good_waits_from_when_it_went() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(PutAway, seconds(0)), BLACK);
        assert_eq!(rig.sighted(Unshown, millis(100)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Black);
        assert_eq!(rig.sighted(Unshown, seconds(90)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(100)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(159)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(160)), STOP);
    }

    #[test]
    fn a_pause_stops_the_wait_and_a_resume_starts_it_again() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Closed, seconds(0)), BLACK);
        assert_eq!(rig.sighted(Closed, seconds(50)), KEEP);
        for second in 51..400 {
            assert_eq!(rig.paused(Closed, seconds(second)), KEEP);
            assert_eq!(rig.gate.frame(), Picture::Black);
        }
        assert_eq!(rig.sighted(Closed, seconds(400)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(459)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(460)), STOP);
    }

    #[test]
    fn a_window_that_closes_during_a_pause_is_black_and_waits_from_the_resume() {
        let mut rig = Rig::default();
        assert_eq!(rig.sighted(Present, seconds(0)), KEEP);
        assert_eq!(rig.paused(Closed, seconds(10)), BLACK);
        assert_eq!(rig.paused(Closed, seconds(300)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(301)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(360)), KEEP);
        assert_eq!(rig.sighted(Closed, seconds(361)), STOP);
    }

    #[test]
    fn a_recording_resumed_on_a_window_that_is_gone_starts_black() {
        let gate = WindowGate::starting(Some(Closed));
        assert_eq!(gate.frame(), Picture::Black);
        let mut presence = WindowPresence::default();
        assert_eq!(
            presence.sighted(&gate, Some(Closed), seconds(0), true),
            KEEP
        );
        assert_eq!(
            presence.sighted(&gate, Some(Closed), seconds(60), true),
            STOP
        );

        assert_eq!(WindowGate::starting(Some(Unshown)).frame(), Picture::Black);
        assert_eq!(WindowGate::starting(Some(Present)).frame(), Picture::Screen);
        assert_eq!(WindowGate::starting(None).frame(), Picture::Screen);
    }

    #[test]
    fn no_answer_from_the_window_server_changes_nothing() {
        let mut rig = Rig::default();
        assert_eq!(rig.no_answer(seconds(1)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Screen);

        assert_eq!(rig.sighted(Closed, seconds(2)), BLACK);
        assert_eq!(rig.no_answer(seconds(90)), KEEP);
        assert_eq!(rig.gate.frame(), Picture::Black);
        assert_eq!(rig.sighted(Closed, seconds(91)), STOP);
    }
}
