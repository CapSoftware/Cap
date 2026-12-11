use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use cap_timestamp::{Timestamp, Timestamps};
use tracing::warn;

/// Longest a primed pipeline will hold frames back without an explicit arm.
/// The apps arm the gate the moment the start cue finishes, so hitting this is
/// a caller bug; admitting everything is safer than recording nothing.
pub const START_GATE_FAILSAFE: Duration = Duration::from_secs(20);

/// Holds captured media back until the recording is allowed to begin.
///
/// Sources, encoders and muxers spin up ahead of the start cue so their warm-up
/// latency overlaps the countdown. Every frame captured before the gate is
/// armed is discarded, so the first admitted frame becomes the recording's
/// timeline zero exactly as if the pipeline had been built at the arm instant.
#[derive(Clone)]
pub struct RecordingStartGate(Arc<Inner>);

struct Inner {
    armed_at: OnceLock<Timestamps>,
    created: Instant,
    /// Where the failsafe counts from, when a caller restarted it.
    failsafe_from: OnceLock<Instant>,
    /// Set while the caller waits on the person before its countdown; the
    /// failsafe cannot open the gate until it is restarted.
    failsafe_held: AtomicBool,
    failsafe_logged: AtomicBool,
    video_origin_at_arm: AtomicBool,
    #[cfg(target_os = "linux")]
    native_share_dialog: AtomicBool,
    #[cfg(target_os = "linux")]
    share_granted: AtomicBool,
    #[cfg(target_os = "linux")]
    portal_cancelled: tokio_util::sync::CancellationToken,
}

impl Default for RecordingStartGate {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingStartGate {
    pub fn new() -> Self {
        Self(Arc::new(Inner {
            armed_at: OnceLock::new(),
            created: Instant::now(),
            failsafe_from: OnceLock::new(),
            failsafe_held: AtomicBool::new(false),
            failsafe_logged: AtomicBool::new(false),
            video_origin_at_arm: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            native_share_dialog: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            share_granted: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            portal_cancelled: tokio_util::sync::CancellationToken::new(),
        }))
    }

    /// Stamps the first admitted video frame at the arm point, so the video
    /// timeline starts where audio anchored at the recording epoch does.
    /// Instant merges its tracks by timestamp; Studio aligns them with each
    /// track's recorded start time instead and leaves this off.
    pub fn set_video_origin_at_arm(&self) {
        self.0.video_origin_at_arm.store(true, Ordering::Release);
    }

    /// How far the first admitted video frame was captured after `origin`,
    /// when [`Self::set_video_origin_at_arm`] is on and the gate is open.
    /// `origin` is where the recording's audio starts: the arm point, or the
    /// pipeline epoch if the gate was armed before it. The video track then
    /// starts there too: the first frame is shown from the origin and every
    /// later frame is muxed this much later than its offset from the first,
    /// so each keeps its capture time relative to the origin.
    pub(crate) fn video_origin_lead(
        &self,
        admitted: Timestamp,
        origin: Timestamps,
    ) -> Option<Duration> {
        if !self.0.video_origin_at_arm.load(Ordering::Acquire) {
            return None;
        }
        self.armed_at_or_failsafe()?;
        let offset = admitted.signed_duration_since_secs(origin);
        Some(Duration::from_secs_f64(offset.max(0.0)))
    }

    #[cfg(target_os = "linux")]
    pub fn use_native_share_cancel(&self) {
        self.0.native_share_dialog.store(true, Ordering::Release);
    }

    #[cfg(target_os = "linux")]
    pub fn uses_native_share_cancel(&self) -> bool {
        self.0.native_share_dialog.load(Ordering::Acquire)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn set_share_granted(&self, granted: bool) {
        self.0.share_granted.store(granted, Ordering::Release);
    }

    #[cfg(target_os = "linux")]
    pub fn share_granted(&self) -> bool {
        self.0.share_granted.load(Ordering::Acquire)
    }

    #[cfg(target_os = "linux")]
    pub fn cancel_pending_portal(&self) {
        self.0.portal_cancelled.cancel();
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn await_portal<T>(
        &self,
        request: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        // GNOME 46 can crash on Request.Close while its chooser is open.
        // Let it finish, but do not admit a late grant after a local stop.
        if self.uses_native_share_cancel() {
            anyhow::ensure!(
                !self.0.portal_cancelled.is_cancelled(),
                "Screen sharing cancelled"
            );
            let result = request.await?;
            anyhow::ensure!(
                !self.0.portal_cancelled.is_cancelled(),
                "Screen sharing cancelled"
            );
            return Ok(result);
        }
        tokio::select! {
            biased;
            () = self.0.portal_cancelled.cancelled() => anyhow::bail!("Screen sharing cancelled"),
            result = request => result,
        }
    }

    pub fn arm(&self) -> bool {
        self.arm_at(Timestamps::now())
    }

    pub fn arm_at(&self, at: Timestamps) -> bool {
        let armed = self.0.armed_at.set(at).is_ok();
        if armed {
            tracing::info!(
                primed_for_ms = self.0.created.elapsed().as_millis() as u64,
                "Recording start gate armed"
            );
        }
        armed
    }

    /// Holds the failsafe while a start waits on the person (a screen-share
    /// dialog). Frames stay dropped until [`Self::arm`] or
    /// [`Self::restart_failsafe`]; nothing waits on the gate meanwhile.
    pub fn hold_failsafe(&self) {
        self.0.failsafe_held.store(true, Ordering::Release);
    }

    /// Releases a hold and restarts the failsafe from now, once. For a start
    /// whose countdown begins after the person answered.
    pub fn restart_failsafe(&self) -> bool {
        let restarted = self.0.failsafe_from.set(Instant::now()).is_ok();
        self.0.failsafe_held.store(false, Ordering::Release);
        restarted
    }

    pub fn armed_at(&self) -> Option<Timestamps> {
        self.0.armed_at.get().copied()
    }

    pub fn is_armed(&self) -> bool {
        self.0.armed_at.get().is_some()
    }

    pub fn created_at(&self) -> Instant {
        self.0.created
    }

    fn armed_at_or_failsafe(&self) -> Option<Timestamps> {
        if let Some(at) = self.0.armed_at.get() {
            return Some(*at);
        }
        if self.0.failsafe_held.load(Ordering::Acquire) {
            return None;
        }
        let from = self
            .0
            .failsafe_from
            .get()
            .copied()
            .unwrap_or(self.0.created);
        if from.elapsed() < START_GATE_FAILSAFE {
            return None;
        }
        let _ = self.0.armed_at.set(Timestamps::now());
        if !self.0.failsafe_logged.swap(true, Ordering::AcqRel) {
            warn!(
                failsafe_secs = START_GATE_FAILSAFE.as_secs(),
                "Recording start gate was never armed; admitting capture"
            );
        }
        self.0.armed_at.get().copied()
    }

    /// The arm instant, once the gate is armed or its failsafe has expired.
    pub(crate) fn armed_instant(&self) -> Option<Instant> {
        self.armed_at_or_failsafe().map(|armed| armed.instant())
    }

    /// Seconds from the arm point to `timestamp`, negative for media captured
    /// before it. `None` while the gate is still closed.
    pub(crate) fn offset_secs(&self, timestamp: Timestamp) -> Option<f64> {
        let armed_at = self.armed_at_or_failsafe()?;
        Some(timestamp.signed_duration_since_secs(armed_at))
    }

    pub(crate) fn admits_video(&self, timestamp: Timestamp) -> bool {
        self.offset_secs(timestamp)
            .is_some_and(|offset| offset >= 0.0)
    }

    pub(crate) fn admit_audio(
        &self,
        timestamp: Timestamp,
        samples: usize,
        sample_rate: u32,
    ) -> AudioAdmission {
        let Some(offset) = self.offset_secs(timestamp) else {
            return AudioAdmission::Drop;
        };
        if offset >= 0.0 {
            return AudioAdmission::Admit;
        }
        let leading = (-offset * f64::from(sample_rate)).round() as usize;
        if leading == 0 {
            AudioAdmission::Admit
        } else if leading >= samples {
            AudioAdmission::Drop
        } else {
            AudioAdmission::Trim { samples: leading }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AudioAdmission {
    Drop,
    Trim { samples: usize },
    Admit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn native_cancel_keeps_the_dialog_alive_and_rejects_late_approval() {
        let gate = RecordingStartGate::new();
        gate.use_native_share_cancel();
        let (approve, approved) = tokio::sync::oneshot::channel();
        let request = gate.await_portal(async { Ok(approved.await?) });
        tokio::pin!(request);
        assert!(futures::poll!(&mut request).is_pending());
        gate.cancel_pending_portal();
        assert!(futures::poll!(&mut request).is_pending());
        approve.send(()).unwrap();
        assert!(request.await.is_err());
        assert!(gate.await_portal(async { Ok(()) }).await.is_err());
        assert!(!gate.is_armed());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn portal_cancel_drops_pending_share_and_wins_over_late_approval() {
        let gate = RecordingStartGate::new();
        let (started, pending) = tokio::sync::oneshot::channel();
        let (approve, approved) = tokio::sync::oneshot::channel();
        let task = tokio::spawn({
            let gate = gate.clone();
            async move {
                gate.await_portal(async move {
                    started.send(()).unwrap();
                    Ok(approved.await?)
                })
                .await
            }
        });
        pending.await.unwrap();
        gate.cancel_pending_portal();
        assert!(task.await.unwrap().is_err());
        assert!(approve.send(()).is_err());
        assert!(gate.await_portal(async { Ok(()) }).await.is_err());
        assert!(
            RecordingStartGate::new()
                .await_portal(async { Ok(()) })
                .await
                .is_ok()
        );
    }

    fn at(base: Timestamps, offset_ms: i64) -> Timestamp {
        let instant = base.instant();
        if offset_ms >= 0 {
            Timestamp::Instant(instant + Duration::from_millis(offset_ms as u64))
        } else {
            Timestamp::Instant(
                instant
                    .checked_sub(Duration::from_millis((-offset_ms) as u64))
                    .unwrap(),
            )
        }
    }

    fn gate_created_ago(ago: Duration) -> RecordingStartGate {
        RecordingStartGate(Arc::new(Inner {
            armed_at: OnceLock::new(),
            created: Instant::now().checked_sub(ago).unwrap(),
            failsafe_from: OnceLock::new(),
            failsafe_held: AtomicBool::new(false),
            failsafe_logged: AtomicBool::new(false),
            video_origin_at_arm: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            native_share_dialog: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            share_granted: AtomicBool::new(false),
            #[cfg(target_os = "linux")]
            portal_cancelled: tokio_util::sync::CancellationToken::new(),
        }))
    }

    #[test]
    fn held_failsafe_keeps_a_late_gate_closed_until_restarted_and_armed() {
        let late = START_GATE_FAILSAFE + Duration::from_secs(1);
        let base = Timestamps::now();
        let held = gate_created_ago(late);
        held.hold_failsafe();
        assert!(held.armed_instant().is_none());
        assert!(!held.admits_video(at(base, 0)));
        assert_eq!(
            held.admit_audio(at(base, 0), 480, 48_000),
            AudioAdmission::Drop
        );
        assert!(held.restart_failsafe());
        assert!(held.armed_instant().is_none());
        assert!(held.arm());
        assert!(held.armed_instant().is_some());
    }

    #[test]
    fn restarted_failsafe_keeps_the_gate_closed_until_armed() {
        let late = START_GATE_FAILSAFE + Duration::from_secs(1);
        let unrestarted = gate_created_ago(late);
        assert!(unrestarted.armed_instant().is_some());

        let restarted = gate_created_ago(late);
        assert!(restarted.restart_failsafe());
        assert!(!restarted.restart_failsafe());
        assert!(restarted.armed_instant().is_none());
        assert!(!restarted.is_armed());
        assert!(restarted.arm());
        assert!(restarted.armed_instant().is_some());
    }

    #[test]
    fn video_origin_lead_only_when_asked() {
        let armed = Timestamps::now();
        let admitted = at(armed, 21);
        let near = |lead: Option<Duration>, ms: u64| {
            lead.is_some_and(|lead| {
                lead.abs_diff(Duration::from_millis(ms)) < Duration::from_micros(1)
            })
        };

        let gate = RecordingStartGate::new();
        assert!(gate.arm_at(armed));
        assert_eq!(gate.video_origin_lead(admitted, armed), None);

        let gate = RecordingStartGate::new();
        gate.set_video_origin_at_arm();
        assert_eq!(gate.video_origin_lead(admitted, armed), None, "closed gate");
        assert!(gate.arm_at(armed));
        assert!(near(gate.video_origin_lead(admitted, armed), 21));
        assert_eq!(
            gate.video_origin_lead(at(armed, 0), armed),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn video_origin_lead_counts_from_a_pipeline_epoch_after_the_arm_point() {
        let armed = Timestamps::now();
        std::thread::sleep(Duration::from_millis(5));
        let epoch = Timestamps::now();
        let gate = RecordingStartGate::new();
        gate.set_video_origin_at_arm();
        assert!(gate.arm_at(armed));
        let admitted = Timestamp::Instant(epoch.instant() + Duration::from_millis(12));
        let lead = gate.video_origin_lead(admitted, epoch).unwrap();
        assert!(lead.abs_diff(Duration::from_millis(12)) < Duration::from_micros(1));
    }

    #[test]
    fn closed_gate_admits_nothing() {
        let gate = RecordingStartGate::new();
        let now = Timestamps::now();
        assert!(!gate.admits_video(at(now, 0)));
        assert!(!gate.admits_video(at(now, 5_000)));
        assert_eq!(
            gate.admit_audio(at(now, 0), 480, 48_000),
            AudioAdmission::Drop
        );
        assert!(!gate.is_armed());
    }

    #[test]
    fn armed_gate_admits_only_media_from_the_arm_point() {
        let gate = RecordingStartGate::new();
        let armed = Timestamps::now();
        assert!(gate.arm_at(armed));
        assert!(!gate.arm_at(Timestamps::now()));
        assert!(!gate.admits_video(at(armed, -1)));
        assert!(gate.admits_video(at(armed, 0)));
        assert!(gate.admits_video(at(armed, 33)));
    }

    #[test]
    fn audio_straddling_the_arm_point_is_trimmed_to_it() {
        let gate = RecordingStartGate::new();
        let armed = Timestamps::now();
        gate.arm_at(armed);
        assert_eq!(
            gate.admit_audio(at(armed, -20), 480, 48_000),
            AudioAdmission::Drop
        );
        assert_eq!(
            gate.admit_audio(at(armed, -10), 480, 48_000),
            AudioAdmission::Drop
        );
        assert_eq!(
            gate.admit_audio(at(armed, -5), 480, 48_000),
            AudioAdmission::Trim { samples: 240 }
        );
        assert_eq!(
            gate.admit_audio(at(armed, 0), 480, 48_000),
            AudioAdmission::Admit
        );
        assert_eq!(
            gate.admit_audio(at(armed, 7), 480, 48_000),
            AudioAdmission::Admit
        );
    }
}
