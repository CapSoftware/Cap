//! The app-wide recording session.
//!
//! Unit 1 kept the recording lifecycle on `MainWindow`; the controls bar makes
//! that untenable -- two windows now read and drive the same state. The session
//! is a plain gpui entity installed as a global, observed by both windows; all
//! engine work runs on tokio via `gpui_tokio` and lands back here with
//! `cx.notify()`.

use std::{
    sync::{Arc, Once},
    time::{Duration, Instant},
};

use cap_utils::disk_space::{
    DiskSpaceStatus, FinalizationKind, RecordingStorage, RecordingStorageMonitor,
};
use gpui::{App, AppContext as _, Context, Entity, Global, Task};

use crate::app_sounds::AppSound;
use crate::i18n::tr;
use crate::recording::{self, ActiveRecording, StartConfig};

mod input_switch;
mod input_watch;
#[cfg(target_os = "macos")]
mod instant_clipboard;
pub use input_switch::{InputKind, InputRequest};
pub use input_watch::DisconnectedInputs;

/// `Idle -> Starting -> Recording -> Stopping -> Idle`; pause is a flag on
/// `Recording`, matching the `recording`/`paused` variants of the Tauri bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Recording { paused: bool },
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StudioEditorPresentation<I = gpui::WindowId> {
    Pending,
    Attempted,
    Opened(I),
    Dismissed,
}

impl<I: PartialEq> StudioEditorPresentation<I> {
    pub(crate) fn suppresses_completion_open(&self) -> bool {
        matches!(self, Self::Opened(_) | Self::Dismissed)
    }

    pub(crate) fn closed(&mut self, window: I) {
        if matches!(self, Self::Opened(current) if *current == window) {
            *self = Self::Dismissed;
        }
    }
}

#[derive(Clone)]
pub(crate) struct PreparingStudioEditor {
    generation: u64,
    pub(crate) project_path: std::path::PathBuf,
    pub(crate) finalization: recording::StudioFinalization,
    pub(crate) capture_stopped: bool,
    pub(crate) presentation: StudioEditorPresentation,
}

fn prepares_studio_editor(
    mode: Option<recording::RecordingMode>,
    low_storage: bool,
    recording_failed: bool,
    editor_target: bool,
    open_editor: bool,
) -> bool {
    mode == Some(recording::RecordingMode::Studio)
        && !low_storage
        && !recording_failed
        && !editor_target
        && open_editor
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountdownAdvance {
    Ignore,
    Tick(u32),
    PlaySound,
    Start,
}

/// Waits for the pipeline to be primed, then plays the cue. A start that is
/// dropped before it primes plays nothing.
async fn play_cue_when_primed<F, Fut>(
    primed: Option<tokio::sync::watch::Receiver<bool>>,
    gate: cap_recording::RecordingStartGate,
    play: F,
) where
    F: FnOnce(cap_recording::RecordingStartGate) -> Fut,
    Fut: Future<Output = ()>,
{
    if let Some(mut primed) = primed
        && primed.wait_for(|primed| *primed).await.is_err()
    {
        return;
    }
    play(gate).await;
}

fn countdown_advance(
    phase: Phase,
    current_generation: u64,
    countdown_generation: u64,
    remaining: Option<u32>,
) -> CountdownAdvance {
    if phase != Phase::Starting || current_generation != countdown_generation {
        return CountdownAdvance::Ignore;
    }
    match remaining {
        Some(remaining) if remaining > 1 => CountdownAdvance::Tick(remaining - 1),
        Some(1) => CountdownAdvance::PlaySound,
        Some(0) => CountdownAdvance::Start,
        _ => CountdownAdvance::Ignore,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PauseControlTicket {
    generation: u64,
    sequence: u64,
    paused: bool,
}

struct PendingPauseControl {
    ticket: PauseControlTicket,
    abort: futures_util::future::AbortHandle,
}

#[derive(Default)]
struct PauseControlState {
    pending: Option<PendingPauseControl>,
    sequence: u64,
    uncertain: bool,
}

impl PauseControlState {
    fn begin(
        &mut self,
        generation: u64,
        paused: bool,
    ) -> Option<(PauseControlTicket, futures_util::future::AbortRegistration)> {
        if self.pending.is_some() || self.uncertain {
            return None;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let ticket = PauseControlTicket {
            generation,
            sequence: self.sequence,
            paused,
        };
        let (abort, registration) = futures_util::future::AbortHandle::new_pair();
        self.pending = Some(PendingPauseControl {
            ticket: ticket.clone(),
            abort,
        });
        Some((ticket, registration))
    }

    fn invalidate(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.abort.abort();
        }
    }

    fn cancel_for_stop(&mut self) {
        self.uncertain |= self.pending.is_some();
        self.invalidate();
    }

    fn complete(
        &mut self,
        ticket: &PauseControlTicket,
        generation: u64,
        phase: Phase,
        paused: Option<bool>,
    ) -> bool {
        if generation != ticket.generation
            || !matches!(phase, Phase::Recording { .. })
            || self
                .pending
                .as_ref()
                .is_none_or(|pending| pending.ticket != *ticket)
        {
            return false;
        }
        self.pending = None;
        self.uncertain = paused.is_none();
        true
    }
}

struct PauseControlOutcome {
    paused: Option<bool>,
    error: Option<String>,
}

#[cfg(target_os = "linux")]
fn cancelled_resume(resuming: bool, paused: Option<bool>, result: &anyhow::Result<()>) -> bool {
    resuming
        && paused == Some(true)
        && result
            .as_ref()
            .is_err_and(crate::screenshot::portal_cancelled)
}

async fn run_pause_control(
    expected_paused: bool,
    control: impl Future<Output = anyhow::Result<()>>,
    query_paused: impl Future<Output = anyhow::Result<bool>>,
) -> PauseControlOutcome {
    let result = control.await;
    let state = tokio::time::timeout(Duration::from_secs(2), query_paused).await;
    let (paused, state_error) = match state {
        Ok(Ok(true)) => (Some(true), None),
        Ok(Ok(false)) if result.is_ok() => (Some(false), None),
        Ok(Ok(false)) => (None, None),
        Ok(Err(error)) => (
            None,
            Some(format!("Could not confirm capture state: {error:#}")),
        ),
        Err(_) => (None, Some("Timed out confirming capture state".into())),
    };
    #[cfg(target_os = "linux")]
    if cancelled_resume(!expected_paused, paused, &result) {
        return PauseControlOutcome {
            paused,
            error: None,
        };
    }
    let error = result
        .err()
        .map(|error| format!("{error:#}"))
        .or(state_error)
        .or_else(|| {
            (paused != Some(expected_paused))
                .then(|| "Capture did not acknowledge the requested pause state".into())
        });
    PauseControlOutcome { paused, error }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RecordingOwner {
    generation: u64,
    project_dir: std::path::PathBuf,
}

#[derive(PartialEq, Eq)]
pub(crate) struct RecordingConfirmationTicket {
    owner: RecordingOwner,
    started_at: Instant,
    operation: u64,
    phase: Phase,
    pause_sequence: u64,
    #[cfg(target_os = "linux")]
    clean_sequence: u64,
}

impl RecordingConfirmationTicket {
    fn received_during_recording(
        &self,
        received_at: Instant,
        last_failed_stop: Option<Instant>,
    ) -> bool {
        received_at >= self.started_at && last_failed_stop.is_none_or(|at| received_at > at)
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
struct TerminalTicket {
    owner: RecordingOwner,
    operation: u64,
}

#[cfg(target_os = "linux")]
impl TerminalTicket {
    fn is_current(
        &self,
        phase: Phase,
        generation: u64,
        operation: u64,
        owner: Option<&RecordingOwner>,
        retains_active: bool,
    ) -> bool {
        phase == Phase::Stopping
            && generation == self.owner.generation
            && operation == self.operation
            && (!retains_active || owner == Some(&self.owner))
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CleanControlKind {
    Pause,
    Resume,
    VerifyPaused,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
struct CleanControlTicket {
    owner: RecordingOwner,
    sequence: u64,
    kind: CleanControlKind,
}

#[cfg(target_os = "linux")]
struct PendingCleanControl {
    ticket: CleanControlTicket,
    abort: futures_util::future::AbortHandle,
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct CleanControlState {
    pending: Option<PendingCleanControl>,
    sequence: u64,
    paused_owner: Option<RecordingOwner>,
    uncertain: bool,
}

#[cfg(target_os = "linux")]
impl CleanControlState {
    fn begin(
        &mut self,
        owner: RecordingOwner,
        kind: CleanControlKind,
    ) -> (CleanControlTicket, futures_util::future::AbortRegistration) {
        self.invalidate();
        self.sequence = self.sequence.wrapping_add(1);
        let ticket = CleanControlTicket {
            owner,
            sequence: self.sequence,
            kind,
        };
        let (abort, registration) = futures_util::future::AbortHandle::new_pair();
        self.pending = Some(PendingCleanControl {
            ticket: ticket.clone(),
            abort,
        });
        (ticket, registration)
    }

    fn invalidate(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.abort.abort();
        }
        self.paused_owner = None;
    }

    fn pending_kind(&self) -> Option<CleanControlKind> {
        self.pending.as_ref().map(|pending| pending.ticket.kind)
    }

    fn complete(
        &mut self,
        ticket: &CleanControlTicket,
        owner: Option<&RecordingOwner>,
        phase: Phase,
        outcome: &CleanControlOutcome,
    ) -> bool {
        if owner != Some(&ticket.owner)
            || !matches!(phase, Phase::Recording { .. })
            || self
                .pending
                .as_ref()
                .is_none_or(|pending| pending.ticket != *ticket)
        {
            return false;
        }
        self.pending = None;
        self.uncertain = outcome.paused.is_none();
        self.paused_owner = (outcome.paused == Some(true)).then(|| ticket.owner.clone());
        true
    }

    fn paused_for(&self, owner: Option<&RecordingOwner>) -> bool {
        !self.uncertain
            && self.pending.is_none()
            && owner.is_some()
            && self.paused_owner.as_ref() == owner
    }
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
struct CleanControlOutcome {
    paused: Option<bool>,
    error: Option<String>,
}

#[cfg(target_os = "linux")]
async fn after_clean_visibility(
    visibility: Option<crate::app_windows::CleanVisibility>,
    control: impl Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    if let Some(visibility) = visibility {
        visibility.await?;
    }
    control.await
}

#[cfg(target_os = "linux")]
async fn run_clean_control(
    kind: CleanControlKind,
    control: impl Future<Output = anyhow::Result<()>>,
    query_paused: impl Future<Output = anyhow::Result<bool>>,
    settle: impl Future<Output = ()>,
) -> CleanControlOutcome {
    if kind == CleanControlKind::Resume {
        settle.await;
    }
    let result = control.await;
    let control_succeeded = result.is_ok();
    let state = tokio::time::timeout(Duration::from_secs(2), query_paused).await;
    let (paused, state_error) = match state {
        Ok(Ok(paused)) => (Some(paused), None),
        Ok(Err(error)) => (
            None,
            Some(format!("Could not confirm capture state: {error:#}")),
        ),
        Err(_) => (None, Some("Timed out confirming capture state".into())),
    };
    let paused = match paused {
        Some(true) => Some(true),
        Some(false) if control_succeeded && kind == CleanControlKind::Resume => Some(false),
        _ => None,
    };
    if cancelled_resume(kind == CleanControlKind::Resume, paused, &result) {
        return CleanControlOutcome {
            paused,
            error: None,
        };
    }
    let error = result
        .err()
        .map(|error| format!("{error:#}"))
        .or(state_error)
        .or_else(|| {
            let expected = kind != CleanControlKind::Resume;
            (paused != Some(expected))
                .then(|| "Capture did not acknowledge the requested pause state".into())
        });
    CleanControlOutcome { paused, error }
}

fn log_storage(storage: RecordingStorage, event: &'static str) {
    tracing::warn!(
        available_bytes = storage.available_bytes,
        recording_bytes = storage.recording_bytes,
        finalization_bytes = storage.finalization_bytes(),
        "{event}"
    );
}

pub struct RecordingSession {
    pub phase: Phase,
    active: Option<ActiveRecording>,
    /// Why the last start attempt failed, for the main window to surface.
    pub error: Option<String>,
    pub storage_warning: bool,
    pub storage_notice: Option<String>,
    /// The last recording stopped because what it captured went away.
    pub capture_source_lost: bool,
    /// Where the picture of the last recording stops changing, when screen
    /// capture lost its device and the recording carried on without it.
    pub screen_stopped_updating: Option<Duration>,
    /// Stop handed the app back while the last recording was still saving.
    pub recording_still_saving: bool,
    pub saving_percent: Option<u8>,
    /// That recording stopped making progress, so it is not expected to
    /// finish saving in this session.
    #[cfg(windows)]
    pub recording_save_stalled: bool,
    stopped_for_low_storage: bool,
    stopped_elapsed: Option<Duration>,
    /// The config of the live (or last) recording, kept for restart.
    last_config: Option<StartConfig>,
    /// True while the controls bar window is open, so the main window knows to
    /// fall back to its in-window overlay when the bar failed to open.
    pub controls_open: bool,
    /// Mirror of the recording-scoped mic mute flag (the engine zeroes the
    /// payloads; the flag itself lives on the live recording's mic lock and
    /// resets with every new session).
    pub mic_muted: bool,
    /// The project dir of the studio recording that just stopped cleanly.
    /// Taken by the phase observer to honour `postStudioRecordingBehaviour`
    /// (`openEditor` by default) the way the Tauri app does.
    pub finished_studio: Option<std::path::PathBuf>,
    pub studio_behaviour: Option<crate::store::PostStudioBehaviour>,
    /// An instant recording stopped cleanly and its share link was handed
    /// out. Taken by the phase observer, which brings the main window back
    /// only for the "Show Cap" Instant outcome.
    pub finished_instant: bool,
    /// The bar's Delete threw the live recording away. Taken by the phase
    /// observer, which brings the main window back only for "Reopen recording
    /// window" (`postDeletionBehaviour`).
    pub deleted_recording: bool,
    preparing_studio_editor: Option<PreparingStudioEditor>,
    /// `EditorRecordingTarget` (`src-tauri/src/windows.rs:3679-3697`): the
    /// open editor project a "Record a new clip" capture must land back in.
    /// Set by the editor's record modal (`setEditorRecordingTarget`,
    /// `ClipsSidebar.tsx:444`), cleared when its picker is cancelled, and
    /// *taken* -- never merely read -- by the phase observer when the session
    /// comes back to rest, exactly the way `apply_post_studio_editor_behaviour`
    /// and the stop-cleanup fallback both `take()` it
    /// (`src-tauri/src/recording.rs:3231-3287`) so a stale target can never
    /// leak into the next recording.
    editor_recording_target: Option<std::path::PathBuf>,
    started_at: Option<Instant>,
    paused_accum: Duration,
    paused_since: Option<Instant>,
    storage_monitor: Option<Task<()>>,
    limit_monitor: Option<Task<()>>,
    limit_owner: LimitOwner,
    /// The server said, for the live recording, that its limit no longer
    /// applies (an upgrade of its owner or organization).
    limit_lifted: bool,
    failure_monitor: Option<Task<()>>,
    recording_generation: u64,
    #[cfg(any(test, target_os = "linux"))]
    stop_link_code: Option<(u64, u64, String)>,
    countdown_remaining: Option<u32>,
    countdown_cue_abort: Option<futures_util::future::AbortHandle>,
    start_gate: Option<cap_recording::RecordingStartGate>,
    start_cue: Option<crate::app_sounds::StartCue>,
    /// A capture pipeline that finished warming up while the countdown or the
    /// start cue was still running; activated the moment the cue ends.
    primed: Option<ActiveRecording>,
    /// Set once the pipeline is primed. The start cue waits for it, so the cue
    /// never promises a recording that has not begun capturing (an Instant
    /// start waits on the server's video before it builds the pipeline).
    primed_ready: Option<tokio::sync::watch::Sender<bool>>,
    /// Teardown of a cancelled primed start still releasing its devices; the
    /// next start waits for it before locking the mic and camera again.
    discarding: Option<Task<Result<(), tokio::task::JoinError>>>,
    pause_control: PauseControlState,
    pause_control_error: Option<String>,
    marker_count: usize,
    /// When the last marker went in, for the controls bar's acknowledgement.
    marker_added_at: Option<Instant>,
    pub paused_for_sleep: bool,
    input_switch: input_switch::InputSwitchState,
    input_watch: input_watch::InputWatchState,
    #[cfg(target_os = "linux")]
    instant_attempt: Option<recording::InstantAttempt>,
    #[cfg(target_os = "linux")]
    pending_studio_share: Option<u64>,
    terminal_operation: u64,
    last_failed_stop: Option<Instant>,
    pipeline_failed: bool,
    stop_requested: bool,
    #[cfg(target_os = "linux")]
    clean_control: CleanControlState,
    #[cfg(target_os = "linux")]
    show_controls_after_pause: bool,
}

struct SessionGlobal(Entity<RecordingSession>);
impl Global for SessionGlobal {}

pub(crate) fn saving_percent(progress: f32) -> u8 {
    (progress.clamp(0.0, 1.0) * 100.0).floor() as u8
}

impl RecordingSession {
    pub fn init(cx: &mut App) -> Entity<Self> {
        let session = cx.new(|_| Self {
            phase: Phase::Idle,
            active: None,
            error: None,
            storage_warning: false,
            storage_notice: None,
            capture_source_lost: false,
            screen_stopped_updating: None,
            recording_still_saving: false,
            saving_percent: None,
            #[cfg(windows)]
            recording_save_stalled: false,
            stopped_for_low_storage: false,
            stopped_elapsed: None,
            last_config: None,
            controls_open: false,
            mic_muted: false,
            finished_studio: None,
            studio_behaviour: None,
            finished_instant: false,
            deleted_recording: false,
            preparing_studio_editor: None,
            editor_recording_target: None,
            started_at: None,
            paused_accum: Duration::ZERO,
            paused_since: None,
            storage_monitor: None,
            limit_monitor: None,
            limit_owner: LimitOwner::default(),
            limit_lifted: false,
            failure_monitor: None,
            recording_generation: 0,
            #[cfg(any(test, target_os = "linux"))]
            stop_link_code: None,
            countdown_remaining: None,
            countdown_cue_abort: None,
            start_gate: None,
            start_cue: None,
            primed: None,
            primed_ready: None,
            discarding: None,
            pause_control: PauseControlState::default(),
            pause_control_error: None,
            marker_count: 0,
            marker_added_at: None,
            paused_for_sleep: false,
            input_switch: input_switch::InputSwitchState::default(),
            input_watch: input_watch::InputWatchState::default(),
            #[cfg(target_os = "linux")]
            instant_attempt: None,
            #[cfg(target_os = "linux")]
            pending_studio_share: None,
            terminal_operation: 0,
            last_failed_stop: None,
            pipeline_failed: false,
            stop_requested: false,
            #[cfg(target_os = "linux")]
            clean_control: CleanControlState::default(),
            #[cfg(target_os = "linux")]
            show_controls_after_pause: false,
        });
        cx.set_global(SessionGlobal(session.clone()));
        session
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<SessionGlobal>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<SessionGlobal>()
            .map(|session| session.0.clone())
    }

    /// True while a recording is in flight. Tolerates the global not being
    /// installed yet (reporting idle) so callers can gate on it from windows
    /// that may open before the session exists.
    pub fn recording_in_flight(cx: &App) -> bool {
        cx.has_global::<SessionGlobal>()
            && cx.global::<SessionGlobal>().0.read(cx).phase != Phase::Idle
    }

    fn watch_saving_progress(&mut self, project: std::path::PathBuf, cx: &mut Context<Self>) {
        let generation = self.recording_generation;
        self.saving_percent = None;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let progress = cap_recording::recovery::studio_finalization_progress(&project);
                let keep_watching = this
                    .update(cx, |this, cx| {
                        if this.recording_generation != generation || this.phase != Phase::Stopping
                        {
                            this.saving_percent = None;
                            return false;
                        }
                        let percent = progress.map(saving_percent);
                        if this.saving_percent != percent {
                            this.saving_percent = percent;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_watching {
                    break;
                }
            }
        })
        .detach();
    }

    /// Elapsed recording time, excluding paused stretches -- what the bar's
    /// timer shows.
    pub fn elapsed(&self) -> Duration {
        if let Some(elapsed) = self.stopped_elapsed {
            return elapsed;
        }
        let Some(started_at) = self.started_at else {
            return Duration::ZERO;
        };
        let paused = self.paused_accum
            + self
                .paused_since
                .map(|since| since.elapsed())
                .unwrap_or_default();
        started_at.elapsed().saturating_sub(paused)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self.phase, Phase::Recording { paused: true })
    }

    pub fn pause_pending(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.clean_control.pending.is_some() {
            return true;
        }
        self.pause_control.pending.is_some()
    }

    pub fn pause_uncertain(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.clean_control.uncertain {
            return true;
        }
        self.pause_control.uncertain
    }

    pub fn pause_unavailable(&self) -> bool {
        self.pause_pending()
            || self.pause_uncertain()
            || self.pipeline_failed
            || self.input_switch_pending().is_some()
    }

    /// The live (or last) recording's mode -- the bar exposes mic mute for
    /// instant recordings only (studio records the mic as an editable track,
    /// where muted spans would silently bake zeros in).
    pub fn mode(&self) -> Option<crate::recording::RecordingMode> {
        self.last_config.as_ref().map(|config| config.mode)
    }

    pub fn capture_target(
        &self,
    ) -> Option<&cap_recording::sources::screen_capture::ScreenCaptureTarget> {
        self.last_config.as_ref().map(|config| &config.target)
    }

    /// Studio recordings take markers while they capture or sit paused.
    /// Instant ones have no editor timeline to put a marker on.
    pub fn markers_available(&self) -> bool {
        matches!(self.phase, Phase::Recording { .. })
            && self.mode() == Some(recording::RecordingMode::Studio)
            && self.active.is_some()
            && !self.pipeline_failed
    }

    pub fn marker_count(&self) -> usize {
        self.marker_count
    }

    pub fn marker_added_at(&self) -> Option<Instant> {
        self.marker_added_at
    }

    /// Marks the recording at `at`, the moment the shortcut or button was
    /// pressed. A press while paused lands on the pause point.
    pub fn add_marker(&mut self, at: Instant, cx: &mut Context<Self>) {
        if !self.markers_available() {
            return;
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        #[cfg(target_os = "macos")]
        if let Some(controller) = active.controller() {
            let generation = self.recording_generation;
            let marker = controller.add_marker(at);
            cx.spawn(async move |this, cx| match marker.await {
                Ok(count) => {
                    this.update(cx, |session, cx| {
                        if generation == session.recording_generation && session.markers_available()
                        {
                            session.confirm_marker(count, at, cx);
                        }
                    })
                    .ok();
                }
                Err(error) => tracing::warn!(%error, "Recording marker was not saved"),
            })
            .detach();
            return;
        }
        if let Some(count) = active.add_marker(at) {
            self.confirm_marker(count, at, cx);
        }
    }

    fn confirm_marker(&mut self, count: usize, at: Instant, cx: &mut Context<Self>) {
        self.marker_count = self.marker_count.max(count);
        self.marker_added_at = Some(Instant::now());
        tracing::info!(
            count,
            paused = self.is_paused(),
            latency_ms = at.elapsed().as_secs_f64() * 1000.0,
            "recording marker added"
        );
        if crate::store::recording_marker_sound_enabled() {
            AppSound::RecordingMarker.play();
        }
        cx.notify();
    }

    pub fn active_project_dir(&self) -> Option<&std::path::Path> {
        self.active
            .as_ref()
            .map(|active| active.project_dir.as_path())
    }

    /// The recording being captured right now, if the session is installed.
    pub fn active_project_dir_in(cx: &App) -> Option<std::path::PathBuf> {
        cx.try_global::<SessionGlobal>().and_then(|session| {
            session
                .0
                .read(cx)
                .active_project_dir()
                .map(std::path::Path::to_path_buf)
        })
    }

    /// Whether the live recording actually has a microphone attached.
    pub fn has_microphone(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|active| active.mic_mute.is_some())
    }

    /// Whether the live recording started with a camera.
    pub fn started_with_camera(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(ActiveRecording::started_with_camera)
    }

    /// Flip the recording-scoped mic mute. No-op without a live mic.
    pub fn toggle_mic_mute(&mut self, cx: &mut Context<Self>) {
        let Some(mute) = self
            .active
            .as_ref()
            .and_then(|active| active.mic_mute.clone())
        else {
            return;
        };
        self.mic_muted = !self.mic_muted;
        mute.store(self.mic_muted, std::sync::atomic::Ordering::Relaxed);
        cx.notify();
    }

    /// `set_editor_recording_target` (`src-tauri/src/lib.rs:3166-3172`):
    /// arm (or disarm) the editor project the next studio recording appends
    /// into. No phase guard here -- the guard lives at the call sites, the way
    /// the Tauri command is a bare state write.
    pub fn set_editor_recording_target(&mut self, target: Option<std::path::PathBuf>) {
        self.editor_recording_target = target;
    }

    /// `EditorRecordingTarget::current`.
    pub fn editor_recording_target(&self) -> Option<std::path::PathBuf> {
        self.editor_recording_target.clone()
    }

    /// `EditorRecordingTarget::take` -- the consuming read both finish paths
    /// use, so the target clears no matter how the recording ended.
    pub fn take_editor_recording_target(&mut self) -> Option<std::path::PathBuf> {
        self.editor_recording_target.take()
    }

    pub fn set_controls_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.controls_open != open {
            self.controls_open = open;
            cx.notify();
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn prepare_link_stop_code(&mut self) -> Option<String> {
        if self.phase != Phase::Idle || crate::url_api::current_gate() != crate::url_api::Gate::Run
        {
            return None;
        }
        let mut bytes = [0u8; 4];
        getrandom::getrandom(&mut bytes).ok()?;
        let code = format!("{:08}", u32::from_le_bytes(bytes) % 100_000_000);
        self.stop_link_code = Some((
            self.recording_generation.wrapping_add(1),
            crate::url_api::switch_revision(),
            code.clone(),
        ));
        Some(code)
    }

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn take_link_stop_code(&mut self, revision: u64) -> Option<String> {
        self.stop_link_code
            .take()
            .filter(|(generation, switch, _)| {
                *generation == self.recording_generation && *switch == revision
            })
            .map(|(_, _, code)| code)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn waiting_for_capture_source(&self) -> bool {
        self.phase == Phase::Starting && self.primed.is_none()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn awaiting_share_choice(&self) -> bool {
        self.waiting_for_capture_source()
            && self
                .start_gate
                .as_ref()
                .is_some_and(|gate| !gate.share_granted())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn waiting_for_native_share(&self) -> bool {
        self.waiting_for_capture_source()
            && self
                .start_gate
                .as_ref()
                .is_some_and(cap_recording::RecordingStartGate::uses_native_share_cancel)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn cancelling_start(&self) -> bool {
        self.phase == Phase::Stopping
            && self.stop_requested
            && self.active.is_none()
            && self
                .start_gate
                .as_ref()
                .is_some_and(|gate| !gate.is_armed())
    }

    pub fn countdown_remaining(&self) -> Option<u32> {
        self.countdown_remaining
    }

    pub(crate) fn preparing_studio_editor(&self) -> Option<&PreparingStudioEditor> {
        self.preparing_studio_editor
            .as_ref()
            .filter(|pending| pending.generation == self.recording_generation)
    }

    pub(crate) fn preparing_studio_editor_mut(&mut self) -> Option<&mut PreparingStudioEditor> {
        self.preparing_studio_editor
            .as_mut()
            .filter(|pending| pending.generation == self.recording_generation)
    }

    pub(crate) fn take_preparing_studio_editor(&mut self) -> Option<PreparingStudioEditor> {
        self.preparing_studio_editor.take()
    }

    pub(crate) fn capture_stopped_for_editor(&self) -> bool {
        self.phase == Phase::Stopping
            && self
                .preparing_studio_editor()
                .is_some_and(|pending| pending.capture_stopped)
    }

    pub fn start(&mut self, config: StartConfig, cx: &mut Context<Self>) {
        if self.phase != Phase::Idle {
            return;
        }
        if !crate::menus::recording_start_allowed(cx) {
            cx.notify();
            return;
        }
        self.storage_monitor = None;
        self.limit_monitor = None;
        self.failure_monitor = None;
        self.recording_generation = self.recording_generation.wrapping_add(1);
        self.preparing_studio_editor = None;
        let generation = self.recording_generation;
        let countdown = crate::store::GeneralSettings::load()
            .recording_countdown
            .unwrap_or(0);
        // A clean capture counted down in the main window before Cap hid.
        #[cfg(target_os = "linux")]
        let countdown = if crate::app_windows::take_clean_capture_countdown_shown(cx) {
            0
        } else {
            countdown
        };
        let start_gate = cap_recording::RecordingStartGate::new();
        let config = StartConfig {
            start_gate: Some(start_gate.clone()),
            ..config
        };
        self.start_gate = Some(start_gate);
        self.start_cue = Some(crate::app_sounds::prime_recording_start_sound());
        self.discard_primed(cx);
        self.primed_ready = Some(tokio::sync::watch::channel(false).0);
        self.pause_control.invalidate();
        self.pause_control.uncertain = false;
        self.pause_control_error = None;
        self.paused_for_sleep = false;
        self.pipeline_failed = false;
        self.marker_count = 0;
        self.marker_added_at = None;
        #[cfg(target_os = "linux")]
        {
            self.instant_attempt = None;
            self.clean_control.invalidate();
            self.clean_control.uncertain = false;
        }
        self.phase = Phase::Starting;
        self.error = None;
        self.storage_warning = false;
        self.storage_notice = None;
        self.capture_source_lost = false;
        self.screen_stopped_updating = None;
        self.recording_still_saving = false;
        #[cfg(windows)]
        {
            self.recording_save_stalled = false;
        }
        self.stopped_for_low_storage = false;
        self.stopped_elapsed = None;
        self.last_config = Some(config.clone());
        // `Some(0)` keeps the controls in their pre-start state while the cue plays.
        self.countdown_remaining = Some(countdown);
        cx.notify();

        #[cfg(target_os = "linux")]
        if let Some(seconds) = crate::app_windows::take_count_after_grant(countdown, cx) {
            // A stalled countdown must not admit frames before the final visibility check.
            if let Some(gate) = &self.start_gate {
                gate.hold_failsafe();
            }
            self.countdown_remaining = Some(0);
            self.prime_engine(config, generation, cx);
            self.count_after_grant(seconds, generation, cx);
            return;
        }

        // The pipeline warms up during the final countdown second so capture is
        // live when the cue ends; without a countdown it warms up before the cue.
        // Either way the cue waits until the pipeline is primed.
        if countdown <= 1 {
            self.prime_engine(config.clone(), generation, cx);
        }
        let initial_cue = (countdown == 0).then(|| self.play_start_cue(cx));

        cx.spawn(async move |this, cx| {
            let mut pending_cue = initial_cue;
            loop {
                if let Some(cue) = pending_cue.take() {
                    cue.await;
                } else {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                }
                let keep_waiting = this
                    .update(cx, |this, cx| {
                        match countdown_advance(
                            this.phase,
                            this.recording_generation,
                            generation,
                            this.countdown_remaining,
                        ) {
                            CountdownAdvance::Ignore => false,
                            CountdownAdvance::Tick(remaining) => {
                                this.countdown_remaining = Some(remaining);
                                if remaining == 1 {
                                    this.prime_engine(config.clone(), generation, cx);
                                }
                                cx.notify();
                                true
                            }
                            CountdownAdvance::PlaySound => {
                                this.countdown_remaining = Some(0);
                                pending_cue = Some(this.play_start_cue(cx));
                                cx.notify();
                                true
                            }
                            CountdownAdvance::Start => {
                                this.countdown_remaining = None;
                                this.countdown_cue_abort = None;
                                this.activate_primed(cx);
                                cx.notify();
                                false
                            }
                        }
                    })
                    .unwrap_or(false);
                if !keep_waiting {
                    return;
                }
            }
        })
        .detach();
    }

    /// Wait for a protected frame before counting down in the controls.
    /// Without floating controls, the main window hosts the Wayland count.
    #[cfg(target_os = "linux")]
    fn count_after_grant(&mut self, seconds: u32, generation: u64, cx: &mut Context<Self>) {
        let primed = self.primed_ready.as_ref().map(|ready| ready.subscribe());
        fn live(this: &RecordingSession, generation: u64) -> bool {
            this.phase == Phase::Starting
                && this.recording_generation == generation
                && this.countdown_remaining.is_some()
        }
        cx.spawn(async move |this, cx| {
            if let Some(mut primed) = primed
                && primed.wait_for(|primed| *primed).await.is_err()
            {
                return;
            }
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let ready = this.update(cx, |this, cx| {
                    if !live(this, generation) {
                        return None;
                    }
                    if crate::app_windows::floating::countdown_ready(cx) {
                        return Some(true);
                    }
                    if Instant::now() >= deadline {
                        this.stop(cx);
                        this.error = Some(tr::main::clean_capture::lost().into());
                        return None;
                    }
                    Some(false)
                });
                match ready {
                    Ok(Some(true)) => break,
                    Ok(Some(false)) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(40))
                            .await
                    }
                    _ => return,
                }
            }
            for remaining in (1..=seconds).rev() {
                let counting = this
                    .update(cx, |this, cx| {
                        if !live(this, generation) {
                            return false;
                        }
                        this.countdown_remaining = Some(remaining);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !counting {
                    return;
                }
                cx.background_executor().timer(Duration::from_secs(1)).await;
            }
            let zero = this
                .update(cx, |this, cx| {
                    if !live(this, generation) {
                        return None;
                    }
                    this.countdown_remaining = Some(0);
                    cx.notify();
                    crate::app_windows::end_clean_capture_count(cx);
                    let hidden = match crate::app_windows::finish_count_after_grant(cx) {
                        Ok(visibility) => gpui_tokio::Tokio::spawn(cx, visibility),
                        Err(error) => gpui_tokio::Tokio::spawn(
                            cx,
                            Box::pin(async move { Err::<(), anyhow::Error>(error) })
                                as crate::app_windows::CleanVisibility,
                        ),
                    };
                    let gate = this.start_gate.clone().unwrap_or_default();
                    let cue = this.start_cue.take();
                    let (abort, registration) = futures_util::future::AbortHandle::new_pair();
                    this.countdown_cue_abort = Some(abort);
                    let sound = gpui_tokio::Tokio::spawn(
                        cx,
                        futures_util::future::Abortable::new(
                            async move {
                                if let Some(cue) = cue {
                                    crate::app_sounds::play_recording_start_sound(
                                        cue,
                                        cap_recording::RecordingStartGate::new(),
                                    )
                                    .await;
                                }
                            },
                            registration,
                        ),
                    );
                    Some((hidden, sound, gate))
                })
                .ok()
                .flatten();
            let Some((hidden, sound, gate)) = zero else {
                return;
            };
            let hidden = hidden
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            if let Err(error) = hidden {
                this.update(cx, |this, cx| {
                    if live(this, generation) {
                        this.error = Some(format!("{error:#}"));
                        this.stop(cx);
                    }
                })
                .ok();
                return;
            }
            // As the X11 start does: let the compositor drop Cap's windows
            // from the stream before the first frame.
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            // Aborted means the start was stopped. A cue task that failed
            // still arms, as play_start_cue does.
            let played = !matches!(sound.await, Ok(Err(_)));
            this.update(cx, |this, cx| {
                if !played || !live(this, generation) {
                    return;
                }
                if !crate::app_windows::countdown_controls_clear(cx) {
                    this.stop(cx);
                    this.error = Some(tr::main::clean_capture::lost().into());
                    return;
                }
                gate.arm();
                this.countdown_remaining = None;
                this.countdown_cue_abort = None;
                this.activate_primed(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Plays the start cue once the pipeline is primed; the returned future
    /// completes once the recording's start gate is armed, whether the cue
    /// played, failed or was aborted.
    fn play_start_cue(
        &mut self,
        cx: &mut Context<Self>,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()>>> {
        let gate = self.start_gate.clone().unwrap_or_default();
        let cue = self.start_cue.take();
        let primed = self.primed_ready.as_ref().map(|ready| ready.subscribe());
        let (abort, registration) = futures_util::future::AbortHandle::new_pair();
        self.countdown_cue_abort = Some(abort);
        let task = gpui_tokio::Tokio::spawn(
            cx,
            futures_util::future::Abortable::new(
                play_cue_when_primed(primed, gate, move |gate| async move {
                    match cue {
                        Some(cue) => crate::app_sounds::play_recording_start_sound(cue, gate).await,
                        None => {
                            gate.arm();
                        }
                    }
                }),
                registration,
            ),
        );
        Box::pin(async move {
            let _ = task.await;
        })
    }

    fn abort_start_cue(&mut self) {
        if let Some(abort) = self.countdown_cue_abort.take() {
            abort.abort();
        }
        self.start_cue = None;
    }

    #[cfg(target_os = "linux")]
    fn finish_cancelled_share(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if self.pending_studio_share != Some(generation) {
            return false;
        }
        self.pending_studio_share = None;
        if self.recording_generation != generation
            || self.phase != Phase::Stopping
            || !self.stop_requested
        {
            return false;
        }
        self.finish(cx);
        true
    }

    fn prime_engine(&mut self, config: StartConfig, generation: u64, cx: &mut Context<Self>) {
        if self.phase != Phase::Starting || self.recording_generation != generation {
            return;
        }
        if !crate::menus::recording_start_allowed(cx) {
            self.finish(cx);
            return;
        }

        #[cfg(target_os = "linux")]
        {
            use cap_recording::screen_capture::ScreenCaptureTarget;
            let shares_screen = !matches!(
                config.target,
                ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
            ) && crate::app_windows::uses_wayland();
            if shares_screen
                && crate::linux_portal_id::is_gnome_session()
                && let Some(gate) = &self.start_gate
            {
                gate.use_native_share_cancel();
            }
            self.pending_studio_share = (shares_screen
                && config.mode == recording::RecordingMode::Studio)
                .then_some(generation);
            self.instant_attempt = (config.mode == recording::RecordingMode::Instant)
                .then(recording::InstantAttempt::new);
        }
        #[cfg(target_os = "linux")]
        let attempt = self.instant_attempt.clone();
        #[cfg(target_os = "linux")]
        let start: std::pin::Pin<
            Box<dyn Future<Output = anyhow::Result<ActiveRecording>> + Send>,
        > = match attempt.clone() {
            Some(attempt) => Box::pin(recording::start_tracked(config, attempt)),
            None => Box::pin(recording::start(config)),
        };
        #[cfg(not(target_os = "linux"))]
        let start = recording::start(config);
        let discarding = self.discarding.take();
        let task = gpui_tokio::Tokio::spawn(cx, async move {
            if let Some(discarding) = discarding
                && tokio::time::timeout(Duration::from_secs(5), discarding)
                    .await
                    .is_err()
            {
                tracing::warn!("previous recording start is still tearing down; starting anyway");
            }
            start.await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            #[cfg(target_os = "linux")]
            let startup_failed = !matches!(&result, Ok(Ok(_)));
            #[cfg(target_os = "linux")]
            let startup_joined = if startup_failed {
                match &attempt {
                    Some(attempt) => {
                        attempt.cancel();
                        attempt.wait_for_quiescence().await
                            == cap_recording::instant_recording::InstantQuiescence::Joined
                    }
                    None => true,
                }
            } else {
                false
            };
            this.update(cx, |this, cx| {
                #[cfg(target_os = "linux")]
                if this.finish_cancelled_share(generation, cx) {
                    if let Ok(Ok(active)) = result {
                        this.discard_stale_start(active, cx);
                    }
                    return;
                }
                if this.recording_generation != generation || this.phase != Phase::Starting {
                    if let Ok(Ok(active)) = result {
                        this.discard_stale_start(active, cx);
                    }
                    return;
                }
                match result {
                    Ok(Ok(active)) => {
                        if this.countdown_remaining.is_some() {
                            this.primed = Some(active);
                            #[cfg(target_os = "linux")]
                            if this.arm_visible_capture(generation, cx)
                                && let Some(ready) = &this.primed_ready
                            {
                                ready.send_replace(true);
                            }
                            #[cfg(not(target_os = "linux"))]
                            if let Some(ready) = &this.primed_ready {
                                ready.send_replace(true);
                            }
                        } else {
                            this.activate(active, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        #[cfg(target_os = "linux")]
                        let cancelled = crate::screenshot::portal_cancelled(&error);
                        #[cfg(not(target_os = "linux"))]
                        let cancelled = false;
                        if !cancelled {
                            tracing::error!("recording failed to start: {error:#}");
                            this.error = Some(format!("{error:#}"));
                        }
                        this.abort_start_cue();
                        this.countdown_remaining = None;
                        #[cfg(target_os = "linux")]
                        {
                            this.phase = if startup_joined {
                                Phase::Idle
                            } else {
                                Phase::Starting
                            };
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            this.phase = Phase::Idle;
                        }
                    }
                    Err(join_error) => {
                        tracing::error!("recording start task died: {join_error}");
                        this.error = Some("Recording task failed.".into());
                        this.abort_start_cue();
                        this.countdown_remaining = None;
                        #[cfg(target_os = "linux")]
                        {
                            this.phase = if startup_joined {
                                Phase::Idle
                            } else {
                                Phase::Starting
                            };
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            this.phase = Phase::Idle;
                        }
                    }
                }
                #[cfg(target_os = "linux")]
                if startup_failed && !startup_joined {
                    this.stop_requested = false;
                    this.clean_control.uncertain = true;
                    this.error = Some(format!(
                        "{}. Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop.",
                        this.error.as_deref().unwrap_or("Recording startup failed")
                    ));
                }
                #[cfg(target_os = "linux")]
                if this.phase == Phase::Idle {
                    this.stop_requested = false;
                    this.clean_control = CleanControlState::default();
                    this.show_controls_after_pause = false;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A display recording that keeps its controls on screen checks the
    /// share the portal opened before anything is recorded: Cap's windows on
    /// that display go away first, and controls on it mean starting again
    /// with Cap hidden. False while the recording has to wait.
    #[cfg(target_os = "linux")]
    fn arm_visible_capture(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        use crate::app_windows::VisibleArm;
        match crate::app_windows::visible_capture_before_arm(cx) {
            VisibleArm::Ready => true,
            VisibleArm::HideCap(config) => {
                self.start_again_with_cap_hidden(config, cx);
                false
            }
            VisibleArm::After(hidden) => {
                let task = gpui_tokio::Tokio::spawn(cx, hidden);
                cx.spawn(async move |this, cx| {
                    let result = task.await.map_err(anyhow::Error::from).and_then(|result| result);
                    this.update(cx, |this, cx| {
                        if this.recording_generation != generation || this.phase != Phase::Starting {
                            return;
                        }
                        match result {
                            Ok(()) => {
                                if let Some(ready) = &this.primed_ready {
                                    ready.send_replace(true);
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "could not hide Cap's windows on the shared display");
                                if let Some(config) = crate::app_windows::visible_capture_config(cx) {
                                    this.start_again_with_cap_hidden(config, cx);
                                }
                            }
                        }
                    })
                    .ok();
                })
                .detach();
                false
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn start_again_with_cap_hidden(&mut self, config: StartConfig, cx: &mut Context<Self>) {
        self.finish(cx);
        if self.phase != Phase::Idle {
            return;
        }
        cx.defer(move |cx| crate::app_windows::start_with_cap_hidden(config, cx));
    }

    fn activate_primed(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.primed.take() {
            self.activate(active, cx);
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn hosted(&self) -> bool {
        self.active
            .as_ref()
            .and_then(ActiveRecording::controller)
            .is_some()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reconnect(
        &mut self,
        restored: recording::host::Reconnected,
        cx: &mut Context<Self>,
    ) {
        if self.phase != Phase::Idle {
            return;
        }
        self.recording_generation = self.recording_generation.wrapping_add(1);
        self.last_config = Some(restored.config);
        self.activate_recording(restored.active, Some(restored.position), cx);
    }

    fn activate(&mut self, active: ActiveRecording, cx: &mut Context<Self>) {
        self.activate_recording(
            active,
            #[cfg(target_os = "macos")]
            None,
            cx,
        );
    }

    fn activate_recording(
        &mut self,
        active: ActiveRecording,
        #[cfg(target_os = "macos")] restored: Option<cap_recording::studio_host::Position>,
        cx: &mut Context<Self>,
    ) {
        tracing::info!(dir = %active.project_dir.display(), "recording started");
        if let Some(video_id) = active.instant_video_id().map(str::to_owned) {
            cx.background_spawn(async move {
                crate::upload::instant_cleanup::started(&video_id);
            })
            .detach();
        }
        let project_dir = active.project_dir.clone();
        let done = active.done_fut();
        self.active = Some(active);
        self.input_switch = input_switch::InputSwitchState::default();
        #[cfg(target_os = "macos")]
        let (paused, elapsed, reconnected) = {
            if let Some(controller) = self.active.as_ref().and_then(ActiveRecording::controller) {
                if restored.is_none()
                    && let Err(error) = controller.arm()
                {
                    tracing::error!(%error, "Could not arm Studio capture");
                }
                let generation = self.recording_generation;
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(cap_recording::studio_host::HEARTBEAT)
                            .await;
                        if !this
                            .update(cx, |session, _| {
                                session.recording_generation == generation
                                    && matches!(session.phase, Phase::Recording { .. })
                                    && session
                                        .active
                                        .as_ref()
                                        .and_then(ActiveRecording::controller)
                                        .is_some_and(|controller| controller.heartbeat().is_ok())
                            })
                            .unwrap_or(false)
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            if let Some(position) = restored {
                self.marker_count = position.markers;
                (position.paused, position.elapsed, true)
            } else {
                (false, Duration::ZERO, false)
            }
        };
        #[cfg(not(target_os = "macos"))]
        let (paused, elapsed, reconnected) = (false, Duration::ZERO, false);
        self.phase = Phase::Recording { paused };
        if !reconnected {
            crate::automation::recording_started(&project_dir);
        }
        self.mic_muted = false;
        let now = Instant::now();
        self.started_at = Some(now.checked_sub(elapsed).unwrap_or(now));
        self.paused_accum = Duration::ZERO;
        self.paused_since = paused.then_some(now);
        self.start_cue = None;
        if self.mode() == Some(recording::RecordingMode::Studio) {
            crate::app_windows::prewarm_shared_wgpu_device(cx);
        }
        if self
            .active
            .as_ref()
            .and_then(ActiveRecording::recording_limit)
            .is_some()
        {
            let auth = crate::store::auth_snapshot();
            self.limit_lifted = false;
            self.limit_owner = LimitOwner {
                started_at: chrono::Utc::now().timestamp(),
                server_url: auth.server_url,
                user_id: auth.user_id,
            };
            self.monitor_recording_limit(project_dir.clone(), Duration::ZERO, cx);
        }
        self.monitor_storage(project_dir, cx);
        self.monitor_recording_failure(done, cx);
        self.start_input_watch(cx);
        #[cfg(target_os = "linux")]
        if self.stop_requested {
            self.stop(cx);
        } else if self.show_controls_after_pause {
            self.show_clean_capture_controls(cx);
        }
        cx.notify();
    }

    fn discard_primed(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.primed.take() {
            self.discard_stale_start(active, cx);
        }
    }

    fn discard_stale_start(&mut self, active: ActiveRecording, cx: &mut Context<Self>) {
        let previous = self.discarding.take();
        let video_id = active.instant_video_id().map(str::to_owned);
        let discard = gpui_tokio::Tokio::spawn(cx, async move {
            use crate::upload::instant_cleanup::{self, CleanupReason};
            if let Some(video_id) = &video_id {
                instant_cleanup::abandon(video_id, CleanupReason::StartCancelled, None);
            }
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let discarded = active.discard_cancelled_start().await;
            match discarded {
                Ok(()) => {
                    if let Some(video_id) = &video_id {
                        instant_cleanup::resolved(video_id);
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "discarding a cancelled recording start failed");
                }
            }
        });
        #[cfg(target_os = "linux")]
        let discard = cx.spawn(async move |_, cx| {
            let result = discard.await;
            if result.is_ok() {
                cx.update(crate::import::refresh_libraries);
            }
            result
        });
        self.discarding = Some(discard);
    }

    fn monitor_recording_failure(&mut self, done: cap_recording::DoneFut, cx: &mut Context<Self>) {
        let generation = self.recording_generation;
        let task = gpui_tokio::Tokio::spawn(cx, done);
        self.failure_monitor = Some(cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let source_lost = capture_ended_cleanly(&outcome);
            // The recording host died too often, but every segment was saved:
            // stop like a normal stop so the editor opens, and say why.
            #[cfg(target_os = "macos")]
            let restarts_exhausted = matches!(&outcome, Ok(Err(error))
                if error.is_caused_by::<cap_recording::studio_host::RestartsExhausted>());
            #[cfg(not(target_os = "macos"))]
            let restarts_exhausted = false;
            let error = match outcome {
                Ok(Ok(())) => "Recording ended unexpectedly.".to_string(),
                Ok(Err(error)) => error.to_string(),
                Err(error) => format!("Recording completion task failed: {error}"),
            };
            this.update(cx, |this, cx| {
                if !recording_failure_is_current(this.phase, this.recording_generation, generation)
                    || this.active.is_none()
                {
                    return;
                }
                if restarts_exhausted {
                    tracing::warn!(%error, "recording host stopped too often; stopping and saving the recording");
                    this.stop(cx);
                    this.error = Some(error);
                    cx.notify();
                    return;
                }
                if source_lost {
                    tracing::warn!("capture source went away; stopping and saving the recording");
                    this.capture_source_lost = true;
                    this.stop(cx);
                    cx.notify();
                    return;
                }
                tracing::error!(%error, "recording pipeline failed");
                this.pipeline_failed = true;
                this.error = Some(error);
                this.stop(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn recording_time_left(&self) -> Option<Duration> {
        let limit = self.active.as_ref()?.recording_limit()?;
        if self.limit_lifted
            || upgrade_lifts_limit(&crate::store::auth_snapshot(), &self.limit_owner)
        {
            return None;
        }
        Some(limit.saturating_sub(self.elapsed()))
    }

    /// Starts the limit monitor again for the live recording: after a resume,
    /// so an upgrade made while paused is fetched before the limit, and after
    /// a stop or discard that capture did not confirm, waiting a little first
    /// so a stop that keeps failing is not retried in a tight loop.
    fn rearm_recording_limit(&mut self, first_check_after: Duration, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Recording { .. }) {
            return;
        }
        let Some(project_dir) = self
            .active
            .as_ref()
            .filter(|active| active.recording_limit().is_some())
            .map(|active| active.project_dir.clone())
        else {
            return;
        };
        self.monitor_recording_limit(project_dir, first_check_after, cx);
    }

    fn monitor_recording_limit(
        &mut self,
        project_dir: std::path::PathBuf,
        first_check_after: Duration,
        cx: &mut Context<Self>,
    ) {
        self.limit_monitor = None;
        let Some(left) = self.recording_time_left() else {
            return;
        };
        let generation = self.recording_generation;
        let task = cx.spawn(async move |this, cx| {
            let mut plan_checked = false;
            let mut wait = left
                .saturating_sub(PLAN_CHECK_BEFORE_LIMIT)
                .max(first_check_after);
            loop {
                cx.background_executor()
                    .timer(wait.max(Duration::from_millis(50)))
                    .await;
                let Ok(next) = this.update(cx, |this, cx| {
                    let current = this.recording_generation == generation
                        && matches!(this.phase, Phase::Recording { .. })
                        && this
                            .active
                            .as_ref()
                            .is_some_and(|active| active.project_dir == project_dir);
                    if !current {
                        return None;
                    }
                    let left = this.recording_time_left()?;
                    if !left.is_zero() {
                        return Some(left);
                    }
                    tracing::info!("stopping at the plan's recording limit");
                    this.stop(cx);
                    None
                }) else {
                    return;
                };
                let Some(left) = next else {
                    return;
                };
                if !plan_checked && left <= PLAN_CHECK_BEFORE_LIMIT {
                    // An upgrade made elsewhere mid-recording only reaches the
                    // app through a plan fetch, so one runs shortly before the
                    // limit; the stop itself never waits on the network.
                    plan_checked = true;
                    let video_id = this
                        .update(cx, |this, _| {
                            this.active
                                .as_ref()
                                .and_then(|active| active.instant_video_id().map(str::to_string))
                        })
                        .ok()
                        .flatten();
                    let check =
                        gpui_tokio::Tokio::spawn(cx, crate::auth::update_plan_only(video_id));
                    let session = this.clone();
                    cx.spawn(async move |cx| {
                        if let Ok(Ok(Some(false))) = check.await {
                            session
                                .update(cx, |this, cx| {
                                    if this.recording_generation == generation {
                                        tracing::info!("the server lifted this recording's limit");
                                        this.limit_lifted = true;
                                        cx.notify();
                                    }
                                })
                                .ok();
                        }
                    })
                    .detach();
                }
                wait = if plan_checked {
                    left
                } else {
                    left.saturating_sub(PLAN_CHECK_BEFORE_LIMIT)
                };
            }
        });
        self.limit_monitor = Some(task);
    }

    fn monitor_storage(&mut self, project_dir: std::path::PathBuf, cx: &mut Context<Self>) {
        self.storage_monitor = None;
        let kind = if self.mode() == Some(recording::RecordingMode::Studio) {
            FinalizationKind::Studio
        } else {
            FinalizationKind::Instant
        };
        let task = cx.spawn(async move |this, cx| {
            let mut check_failed = false;
            let mut storage_monitor = RecordingStorageMonitor::new(kind);
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let is_current = |session: &Self| {
                    matches!(session.phase, Phase::Recording { .. })
                        && session
                            .active
                            .as_ref()
                            .is_some_and(|active| active.project_dir == project_dir)
                };
                if !this.update(cx, |this, _| is_current(this)).unwrap_or(false) {
                    return;
                }
                let path = project_dir.clone();
                let (next_monitor, result) = cx
                    .background_executor()
                    .spawn(async move {
                        let result = storage_monitor.sample(&path);
                        (storage_monitor, result)
                    })
                    .await;
                storage_monitor = next_monitor;
                let storage = match result {
                    Ok(storage) => {
                        check_failed = false;
                        storage
                    }
                    Err(error) => {
                        if !check_failed {
                            tracing::warn!(%error, "Could not check recording storage");
                            check_failed = true;
                        }
                        continue;
                    }
                };
                if !this
                    .update(cx, |this, cx| {
                        if !is_current(this) {
                            return false;
                        }
                        match storage.status() {
                            DiskSpaceStatus::Exhausted => {
                                log_storage(
                                    storage,
                                    "Recording storage is low; stopping to save the recording",
                                );
                                this.storage_warning = true;
                                this.stopped_for_low_storage = true;
                                this.storage_notice = Some(tr::dialog::storage::stopping().into());
                                this.stop(cx);
                                false
                            }
                            status => {
                                let warning = status == DiskSpaceStatus::Low;
                                if warning != this.storage_warning {
                                    log_storage(
                                        storage,
                                        if warning {
                                            "Recording storage is low; stopping soon to save the recording"
                                        } else {
                                            "Recording storage warning cleared"
                                        },
                                    );
                                    this.storage_warning = warning;
                                    cx.notify();
                                }
                                true
                            }
                        }
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
        });
        self.storage_monitor = Some(task);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        #[cfg(any(target_os = "macos", windows))]
        if self.phase == Phase::Stopping {
            self.stop_requested = true;
            return;
        }
        // The X11 countdown runs before the session starts: Stop cancels it.
        #[cfg(target_os = "linux")]
        if stop_cancels_pre_hide_count(self.phase, crate::app_windows::clean_capture_countdown(cx))
        {
            cx.defer(crate::app_windows::cancel_clean_capture);
            return;
        }
        #[cfg(target_os = "linux")]
        if self.phase == Phase::Starting
            && self.countdown_remaining.is_some()
            && let Some(gate) = &self.start_gate
        {
            gate.cancel_pending_portal();
            if self.pending_studio_share == Some(self.recording_generation) {
                self.abort_start_cue();
                self.primed_ready = None;
                self.countdown_remaining = None;
                self.stop_requested = true;
                self.phase = Phase::Stopping;
                cx.notify();
                return;
            }
        }
        #[cfg(target_os = "linux")]
        if matches!(self.phase, Phase::Starting | Phase::Stopping)
            && let Some(attempt) = self.instant_attempt.clone()
        {
            attempt.cancel();
            if self.phase == Phase::Stopping || self.stop_requested {
                self.stop_requested = true;
                cx.notify();
                return;
            }
            self.countdown_remaining = None;
            self.abort_start_cue();
            self.discard_primed(cx);
            self.phase = Phase::Stopping;
            self.stop_requested = true;
            let generation = self.recording_generation;
            let task =
                gpui_tokio::Tokio::spawn(cx, async move { attempt.wait_for_quiescence().await });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    if this.recording_generation != generation || this.phase != Phase::Stopping || this.active.is_some() { return; }
                    if matches!(result, Ok(cap_recording::instant_recording::InstantQuiescence::Joined)) {
                        this.finish(cx);
                    } else {
                        this.phase = Phase::Starting;
                        this.stop_requested = false;
                        this.clean_control.uncertain = true;
                        this.error = Some("Capture cleanup is unconfirmed. Local files are preserved; use Ctrl+Shift+F9 to retry Stop.".into());
                        cx.notify();
                    }
                }).ok();
            }).detach();
            cx.notify();
            return;
        }
        if self.phase == Phase::Starting && self.countdown_remaining.is_some() {
            self.countdown_remaining = None;
            self.finish(cx);
            return;
        }
        #[cfg(target_os = "linux")]
        if crate::app_windows::clean_capture_active(cx)
            && clean_capture_stop_must_wait(self.phase, self.clean_control.pending_kind())
        {
            self.stop_requested = true;
            cx.notify();
            return;
        }
        if !matches!(self.phase, Phase::Recording { .. }) {
            return;
        }
        self.storage_monitor = None;
        self.limit_monitor = None;
        #[cfg(not(windows))]
        {
            self.failure_monitor = None;
        }
        let Some(active) = self.active.as_ref() else {
            return;
        };
        #[cfg(windows)]
        active.mark_stop_requested();
        let instant_share_url = active.instant_share_url().map(ToString::to_string);
        let instant_video_id = active.instant_video_id().map(ToString::to_string);
        let instant_rules_hold = instant_share_url
            .as_ref()
            .map(|_| crate::automation::hold_instant_rules(&active.project_dir));
        let studio_behaviour = (self.mode() == Some(recording::RecordingMode::Studio)).then(|| {
            crate::automation::studio_editor_behaviour(
                &active.project_dir,
                self.elapsed(),
                crate::store::GeneralSettings::load().post_studio_recording_behaviour,
            )
        });
        self.studio_behaviour = studio_behaviour;
        #[cfg(target_os = "linux")]
        let stop_owner = RecordingOwner {
            generation: self.recording_generation,
            project_dir: active.project_dir.clone(),
        };
        self.terminal_operation = self.terminal_operation.wrapping_add(1);
        #[cfg(target_os = "linux")]
        let stop_ticket = TerminalTicket {
            owner: stop_owner.clone(),
            operation: self.terminal_operation,
        };
        #[cfg(not(target_os = "linux"))]
        let stop_generation = self.recording_generation;
        let phase_before_stop = self.phase;
        let low_storage = self.stopped_for_low_storage;
        let recording_failed = self.pipeline_failed;
        #[cfg(any(target_os = "macos", windows))]
        let original_failure = recording_failed.then(|| self.error.clone()).flatten();
        let studio_project_path = active.project_dir.clone();
        let camera_snapshot = self.last_config.as_ref().and_then(|config| {
            (config.mode == recording::RecordingMode::Studio
                && (config.camera.is_some() || config.camera_picture.is_some()))
            .then(|| crate::app_windows::studio_camera_snapshot(&config.target, cx))
            .flatten()
        });
        let (studio_progress, studio_finalization) = if prepares_studio_editor(
            self.mode(),
            low_storage,
            recording_failed,
            self.editor_recording_target.is_some(),
            self.studio_behaviour == Some(crate::store::PostStudioBehaviour::OpenEditor),
        ) {
            let (publisher, finalization) = recording::StudioFinalization::channel(
                studio_project_path.clone(),
                self.recording_generation,
            );
            publisher.set_camera_snapshot(camera_snapshot);
            (Some(publisher), Some(finalization))
        } else {
            (None, None)
        };
        #[cfg(target_os = "linux")]
        let retained_stop = active
            .instant_stop_handle(low_storage || recording_failed, recording_failed)
            .or_else(|| active.clean_studio_stop_handle(studio_progress, camera_snapshot));
        #[cfg(windows)]
        let retained_stop = recording_failed
            .then(|| active.failed_stop_handle())
            .or_else(|| active.clean_studio_stop_handle(studio_progress, camera_snapshot));
        #[cfg(target_os = "macos")]
        let retained_stop = recording_failed
            .then(|| active.failed_stop_handle())
            .or_else(|| active.clean_studio_stop_handle(studio_progress, camera_snapshot));
        #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
        let retained_stop: Option<recording::CaptureStopFuture> = None;
        let retains_active = retained_stop.is_some();
        let stop_future: recording::CaptureStopFuture = match retained_stop {
            Some(future) => future,
            None => {
                let active = self.active.take().unwrap();
                Box::pin(async move {
                    (
                        true,
                        active
                            .stop(low_storage || recording_failed, camera_snapshot)
                            .await,
                    )
                })
            }
        };
        #[cfg(target_os = "linux")]
        let stop_future = crate::linux_session_end::track_capture_stop(stop_future);
        #[cfg(target_os = "linux")]
        {
            self.clean_control.invalidate();
            self.stop_requested = false;
        }
        self.stopped_elapsed = Some(self.elapsed());
        self.paused_for_sleep = false;
        self.pause_control.cancel_for_stop();
        self.phase = Phase::Stopping;
        self.watch_saving_progress(studio_project_path.clone(), cx);
        self.preparing_studio_editor =
            studio_finalization.map(|finalization| PreparingStudioEditor {
                generation: self.recording_generation,
                project_path: studio_project_path,
                finalization,
                capture_stopped: false,
                presentation: StudioEditorPresentation::Pending,
            });
        cx.notify();

        let stop_sound = Arc::new(Once::new());
        let task = gpui_tokio::Tokio::spawn(cx, stop_future);
        if let Some(pending) = self.preparing_studio_editor.clone() {
            let stop_sound = stop_sound.clone();
            let finalization = pending.finalization.clone();
            let captured =
                gpui_tokio::Tokio::spawn(cx, async move { finalization.wait_for_capture().await });
            #[cfg(target_os = "linux")]
            let capture_ticket = stop_ticket.clone();
            cx.spawn(async move |this, cx| {
                if !matches!(captured.await, Ok(true)) {
                    return;
                }
                this.update(cx, |this, cx| {
                    #[cfg(target_os = "linux")]
                    if !capture_ticket.is_current(this.phase, this.recording_generation, this.terminal_operation, this.recording_owner().as_ref(), retains_active) { return; }
                    #[cfg(not(target_os = "linux"))]
                    if this.recording_generation != pending.generation || this.phase != Phase::Stopping { return; }
                    if let Some(current) = this.preparing_studio_editor_mut()
                        && current.finalization.same_job(&pending.finalization)
                    {
                        current.capture_stopped = true;
                        stop_sound.call_once(|| AppSound::StopRecording.play());
                        tracing::info!(path = %current.project_path.display(), "Studio capture stopped; editor preparation can begin");
                        cx.notify();
                    }
                }).ok();
            }).detach();
        }
        cx.spawn(async move |this, cx| {
            let mut result = task.await;
            if instant_share_url.is_some()
                && let Ok((true, Ok(project))) = &result
            {
                let project = project.clone();
                if let Err(error) = cx.background_executor().spawn(async move {
                    crate::upload::queue::require_instant_shareable(&project)
                }).await {
                    result = Ok((true, Err(anyhow::Error::msg(error))));
                }
            }
            this.update(cx, |this, cx| {
                #[cfg(target_os = "linux")]
                if !stop_ticket.is_current(this.phase, this.recording_generation, this.terminal_operation, this.recording_owner().as_ref(), retains_active) { return; }
                #[cfg(not(target_os = "linux"))]
                if this.recording_generation != stop_generation || this.phase != Phase::Stopping { return; }
                let capture_stopped = match &result {
                    Ok((stopped, _)) => *stopped,
                    Err(_) => !retains_active,
                };
                if !capture_stopped {
                    this.preparing_studio_editor = None;
                    let error = match result {
                        Ok((_, Err(error))) => format!("{error:#}"),
                        Err(error) => format!("Stop task failed: {error}"),
                        Ok((_, Ok(_))) => "Capture stop was not acknowledged".into(),
                    };
                    #[cfg(any(target_os = "macos", windows))]
                    let error = match &original_failure {
                        Some(first) => format!("{first}; cleanup: {error}"),
                        None => error,
                    };
                    tracing::error!(%error, "Capture cleanup is unconfirmed; retaining Stop control");
                    this.last_failed_stop = Some(Instant::now());
                    this.phase = phase_before_stop;
                    this.stopped_elapsed = None;
                    if matches!(this.phase, Phase::Recording { .. })
                        && let Some(active) = &this.active
                    {
                        this.monitor_storage(active.project_dir.clone(), cx);
                    }
                    this.rearm_recording_limit(LIMIT_CHECK_AFTER_FAILED_STOP, cx);
                    #[cfg(windows)]
                    let message = if this.mode() == Some(recording::RecordingMode::Studio) {
                        format!("{error}. Studio shutdown remains unconfirmed; recording and files retained.")
                    } else {
                        format!("{error}. Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop.")
                    };
                    #[cfg(target_os = "macos")]
                    let message = format!("{error}. Capture cleanup is unconfirmed. Use your recording Stop control to retry.");
                    #[cfg(not(any(target_os = "macos", windows)))]
                    let message = format!("{error}. Capture cleanup is unconfirmed. Use Ctrl+Shift+F9 to retry Stop.");
                    this.error = Some(message);
                    #[cfg(target_os = "linux")]
                    { this.clean_control.uncertain = true; }
                    cx.notify();
                    return;
                }
                let result = result.map(|(_, result)| result);
                #[cfg(any(target_os = "macos", windows))]
                let result = result.map(|result| result.map_err(|error| match &original_failure {
                    Some(first) => error.context(first.clone()),
                    None => error,
                }));
                if retains_active { this.active = None; }
                match result {
                    Ok(Ok(project_dir)) if recording_failed => {
                        tracing::warn!(dir = %project_dir.display(), "failed recording files preserved");
                    }
                    Ok(Ok(project_dir)) => {
                        // The completion affordance is Recents now: the main
                        // window comes back with this recording at the head of
                        // the carousel, thumbnail and all. Stop used to reveal
                        // the bundle in Finder as a stand-in; the Tauri app
                        // never does that, so it goes with the placeholder it
                        // was standing in for.
                        tracing::info!(dir = %project_dir.display(), "recording finished");
                        this.screen_stopped_updating =
                            crate::recording::take_screen_stopped_updating(&project_dir);
                        if let Some(at) = this.screen_stopped_updating {
                            tracing::warn!(
                                at_secs = at.as_secs_f64(),
                                "screen capture lost its device during the recording; telling the user where the picture stops changing"
                            );
                        }
                        stop_sound.call_once(|| AppSound::StopRecording.play());
                        if low_storage {
                            this.storage_notice = Some(tr::dialog::storage::stopped_saved().into());
                        }
                        if this.mode() == Some(crate::recording::RecordingMode::Studio) && !low_storage {
                            this.finished_studio = Some(project_dir.clone());
                            crate::automation::studio_recording_finished(project_dir);
                        } else if let Some(link) = instant_share_url {
                            #[cfg(not(target_os = "linux"))]
                            if !low_storage
                                && !crate::store::GeneralSettings::load().disable_auto_open_links
                            {
                                let separator = if link.contains('?') { '&' } else { '?' };
                                cx.open_url(&format!("{link}{separator}recordingStopped=1"));
                            }
                            #[cfg(target_os = "linux")]
                            let open = (!low_storage
                                && !crate::store::GeneralSettings::load().disable_auto_open_links)
                                .then(|| {
                                    let separator = if link.contains('?') { '&' } else { '?' };
                                    format!("{link}{separator}recordingStopped=1")
                                });
                            this.finished_instant = !low_storage;
                            if !low_storage {
                                crate::automation::instant_recording_finished(
                                    project_dir,
                                    Some(link.clone()),
                                    instant_video_id,
                                    instant_rules_hold,
                                );
                            }
                            #[cfg(target_os = "linux")]
                            crate::wayland_clipboard::copy_link(link, open, cx);
                            #[cfg(target_os = "macos")]
                            if !instant_clipboard::copy_link(&link) {
                                tracing::warn!("Could not copy the saved Instant recording link");
                                if crate::store::GeneralSettings::load().post_instant_behaviour()
                                    == crate::store::PostInstantBehaviour::CopyLink
                                {
                                    this.finished_instant = false;
                                }
                            }
                            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
                        }
                    }
                    #[cfg(windows)]
                    Ok(Err(error))
                        if error
                            .chain()
                            .any(|cause| cause.is::<crate::recording::StudioStillSaving>()) =>
                    {
                        tracing::warn!("Studio recording is still saving; the app is free for a new recording");
                        this.capture_source_lost = false;
                        this.recording_still_saving = true;
                        this.recording_save_stalled = false;
                    }
                    #[cfg(windows)]
                    Ok(Err(error))
                        if error
                            .chain()
                            .any(|cause| cause.is::<crate::recording::StudioSaveStalled>()) =>
                    {
                        tracing::warn!("Studio recording stopped making progress while saving; the app is free for a new recording");
                        this.capture_source_lost = false;
                        this.recording_still_saving = true;
                        this.recording_save_stalled = true;
                    }
                    Ok(Err(error)) => {
                        tracing::error!("recording failed to stop cleanly: {error:#}");
                        this.capture_source_lost = false;
                        this.storage_notice = low_storage.then(|| tr::dialog::storage::stopped_kept().into());
                        this.error = Some(format!("{error:#}"));
                    }
                    Err(join_error) => {
                        tracing::error!("recording stop task died: {join_error}");
                        this.capture_source_lost = false;
                        this.storage_notice = low_storage.then(|| tr::dialog::storage::stopped_kept().into());
                        this.error = Some("Stop task failed.".into());
                    }
                }
                this.finish(cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if crate::app_windows::clean_capture_active(cx) {
            self.toggle_clean_capture_pause(cx);
            return;
        }
        let Phase::Recording { paused } = self.phase else {
            return;
        };
        let Some(active) = self.active.as_ref() else {
            return;
        };
        if self.pipeline_failed || self.input_switch_pending().is_some() {
            return;
        }
        let Some((ticket, registration)) =
            self.pause_control.begin(self.recording_generation, !paused)
        else {
            return;
        };
        let control = if paused {
            active.resume_handle()
        } else {
            active.pause_handle()
        };
        let query_paused = active.is_paused_handle();
        cx.notify();
        let task = gpui_tokio::Tokio::spawn(
            cx,
            futures_util::future::Abortable::new(
                run_pause_control(ticket.paused, control, query_paused),
                registration,
            ),
        );
        cx.spawn(async move |this, cx| {
            let outcome = match task.await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(_)) => return,
                Err(error) => PauseControlOutcome {
                    paused: None,
                    error: Some(format!("Capture control task failed: {error}")),
                },
            };
            this.update(cx, |this, cx| {
                if !this.pause_control.complete(
                    &ticket,
                    this.recording_generation,
                    this.phase,
                    outcome.paused,
                ) {
                    return;
                }
                if let Some(paused) = outcome.paused {
                    let was_paused = this.is_paused();
                    this.phase = Phase::Recording { paused };
                    if !paused {
                        this.paused_for_sleep = false;
                    }
                    if was_paused && !paused {
                        if let Some(since) = this.paused_since.take() {
                            this.paused_accum += since.elapsed();
                        }
                        this.rearm_recording_limit(Duration::ZERO, cx);
                    } else if !was_paused && paused {
                        this.paused_since = Some(Instant::now());
                    }
                }
                if this.pause_control_error.is_some() && this.error == this.pause_control_error {
                    this.error = None;
                }
                this.pause_control_error = outcome
                    .error
                    .map(|error| format!("{error}. Use Stop if recording cannot continue safely."));
                if let Some(error) = &this.pause_control_error {
                    tracing::error!(%error, "pause/resume failed");
                    this.error = Some(error.clone());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Gets a running recording out of capture before the Mac sleeps: Studio
    /// pauses, which closes its segment, and Instant stops and saves, because
    /// an Instant pause keeps ScreenCaptureKit running. Returns whether
    /// anything was dispatched; the sleep is held while it settles.
    pub fn prepare_for_sleep(&mut self, cx: &mut Context<Self>) -> bool {
        match sleep_action(
            self.phase,
            self.mode(),
            self.pause_unavailable(),
            self.pipeline_failed,
        ) {
            SleepAction::None => false,
            SleepAction::StopInstant => {
                tracing::info!("stopping the Instant recording before sleep");
                self.stop(cx);
                self.phase == Phase::Stopping
            }
            SleepAction::PauseStudio => {
                self.toggle_pause(cx);
                let pausing = self.pause_pending();
                if pausing {
                    self.paused_for_sleep = true;
                    cx.notify();
                }
                pausing
            }
        }
    }

    /// Whether a control already started is still settling: a stop, or a
    /// Studio pause or resume in flight. An Instant recording is stopped
    /// straight away instead, because its pause keeps capture running.
    pub fn sleep_should_wait(&self) -> bool {
        self.phase == Phase::Stopping
            || ((self.pause_pending() || self.input_switch_pending().is_some())
                && self.mode() != Some(recording::RecordingMode::Instant))
    }

    pub fn woke_from_sleep(&mut self, cx: &mut Context<Self>) {
        if self.paused_for_sleep {
            cx.notify();
        }
    }

    fn recording_owner(&self) -> Option<RecordingOwner> {
        self.active.as_ref().map(|active| RecordingOwner {
            generation: self.recording_generation,
            project_dir: active.project_dir.clone(),
        })
    }

    pub(crate) fn link_stop_ticket(
        &self,
        received_at: Instant,
    ) -> Option<RecordingConfirmationTicket> {
        self.confirmation_ticket()
            .filter(|ticket| ticket.received_during_recording(received_at, self.last_failed_stop))
    }

    pub(crate) fn confirmation_ticket(&self) -> Option<RecordingConfirmationTicket> {
        if !matches!(self.phase, Phase::Recording { .. }) || self.pause_unavailable() {
            return None;
        }
        #[cfg(target_os = "linux")]
        if self.stop_requested {
            return None;
        }
        Some(RecordingConfirmationTicket {
            owner: self.recording_owner()?,
            started_at: self.started_at?,
            operation: self.terminal_operation,
            phase: self.phase,
            pause_sequence: self.pause_control.sequence,
            #[cfg(target_os = "linux")]
            clean_sequence: self.clean_control.sequence,
        })
    }

    pub(crate) fn confirmation_is_current(&self, ticket: &RecordingConfirmationTicket) -> bool {
        self.confirmation_ticket().as_ref() == Some(ticket)
    }

    #[cfg(target_os = "linux")]
    pub fn instant_cleanup_safe(&self) -> bool {
        self.instant_attempt.as_ref().is_none_or(|attempt| {
            attempt.quiescence() == cap_recording::instant_recording::InstantQuiescence::Joined
        })
    }

    #[cfg(target_os = "linux")]
    pub fn clean_capture_controls_safe(&self) -> bool {
        clean_capture_controls_can_reveal(
            self.mode(),
            self.phase,
            self.clean_control
                .paused_for(self.recording_owner().as_ref()),
        )
    }

    #[cfg(target_os = "linux")]
    pub fn show_clean_capture_controls(&mut self, cx: &mut Context<Self>) {
        if self.mode() == Some(crate::recording::RecordingMode::Instant) {
            self.stop(cx);
            return;
        }
        self.show_controls_after_pause = true;
        if self.clean_capture_controls_safe() {
            cx.defer(crate::app_windows::show_main_window_after_capture_pause);
        } else if self.clean_control.pending.is_none() && !self.clean_control.uncertain {
            match self.phase {
                Phase::Recording { paused: true } => {
                    self.begin_clean_control(CleanControlKind::VerifyPaused, cx)
                }
                Phase::Recording { paused: false } => {
                    self.begin_clean_control(CleanControlKind::Pause, cx)
                }
                _ => {}
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn toggle_clean_capture_pause(&mut self, cx: &mut Context<Self>) {
        if self.clean_control.pending.is_some() || self.clean_control.uncertain {
            return;
        }
        let Phase::Recording { paused } = self.phase else {
            return;
        };
        self.begin_clean_control(
            if paused {
                CleanControlKind::Resume
            } else {
                CleanControlKind::Pause
            },
            cx,
        );
    }

    #[cfg(target_os = "linux")]
    fn begin_clean_control(&mut self, kind: CleanControlKind, cx: &mut Context<Self>) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let owner = RecordingOwner {
            generation: self.recording_generation,
            project_dir: active.project_dir.clone(),
        };
        let control = match kind {
            CleanControlKind::Resume => active.resume_handle(),
            CleanControlKind::Pause => active.pause_handle(),
            CleanControlKind::VerifyPaused => Box::pin(async { Ok(()) }),
        };
        let query_paused = active.is_paused_handle();
        let visibility = if kind == CleanControlKind::Resume {
            match crate::app_windows::hide_clean_capture_main(cx) {
                Ok(visibility) => Some(visibility),
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        if kind == CleanControlKind::Resume {
            self.show_controls_after_pause = false;
        }
        let control = after_clean_visibility(visibility, control);
        let (ticket, registration) = self.clean_control.begin(owner, kind);
        cx.notify();
        let task = gpui_tokio::Tokio::spawn(
            cx,
            futures_util::future::Abortable::new(
                run_clean_control(kind, control, query_paused, async {
                    tokio::time::sleep(Duration::from_millis(150)).await
                }),
                registration,
            ),
        );
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let outcome = match result {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(_)) => return,
                Err(error) => CleanControlOutcome {
                    paused: None,
                    error: Some(format!("Capture control task failed: {error}")),
                },
            };
            this.update(cx, |this, cx| {
                let owner = this.recording_owner();
                if !this
                    .clean_control
                    .complete(&ticket, owner.as_ref(), this.phase, &outcome)
                {
                    return;
                }
                if let Some(paused) = outcome.paused {
                    let was_paused = this.is_paused();
                    this.phase = Phase::Recording { paused };
                    if was_paused && !paused {
                        if let Some(since) = this.paused_since.take() {
                            this.paused_accum += since.elapsed();
                        }
                        this.rearm_recording_limit(Duration::ZERO, cx);
                    } else if !was_paused && paused {
                        this.paused_since = Some(Instant::now());
                    }
                }
                if ticket.kind == CleanControlKind::Resume && outcome.paused == Some(true) {
                    this.show_controls_after_pause = true;
                }
                if let Some(error) = outcome.error {
                    tracing::error!(%error, "clean capture pause/resume failed");
                    this.error = Some(format!(
                        "{error}. Use your recording Stop control to stop recording."
                    ));
                    if outcome.paused == Some(true) {
                        this.show_controls_after_pause = true;
                    }
                }
                if this.stop_requested {
                    this.stop(cx);
                } else if this.show_controls_after_pause && this.clean_capture_controls_safe() {
                    cx.defer(crate::app_windows::show_main_window_after_capture_pause);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Cancel the live recording and delete its project directory (the bar's
    /// trash button).
    pub fn delete(&mut self, cx: &mut Context<Self>) {
        if self.pause_unavailable() {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.clean_control.pending.is_some() || self.clean_control.uncertain {
            return;
        }
        if !matches!(self.phase, Phase::Recording { .. }) {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.mode() == Some(recording::RecordingMode::Instant) {
            self.discard_instant(None, cx);
            return;
        }
        #[cfg(any(target_os = "macos", windows))]
        self.discard_after_stop(None, cx);
        #[cfg(not(any(target_os = "macos", windows)))]
        self.delete_without_retained_handle(cx);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn delete_without_retained_handle(&mut self, cx: &mut Context<Self>) {
        self.storage_monitor = None;
        self.limit_monitor = None;
        let Some(active) = self.active.take() else {
            return;
        };
        self.phase = Phase::Stopping;
        cx.notify();

        let task = gpui_tokio::Tokio::spawn(cx, active.cancel_and_delete());
        cx.spawn(async move |this, cx| {
            let deleted = match task.await {
                Ok(Ok(())) => true,
                Ok(Err(error)) => {
                    tracing::error!("delete recording: {error:#}");
                    false
                }
                Err(_) => false,
            };
            this.update(cx, |this, cx| {
                this.deleted_recording = deleted;
                this.finish(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The bar's restart button: throw away the live recording and immediately
    /// start a new one with the same config.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        if !crate::menus::recording_start_allowed(cx) || self.pause_unavailable() {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.clean_control.pending.is_some() || self.clean_control.uncertain {
            return;
        }
        if !matches!(self.phase, Phase::Recording { .. }) {
            return;
        }
        let Some(config) = self.last_config.clone() else {
            return;
        };
        #[cfg(target_os = "linux")]
        let config = {
            let mut config = config;
            if let Err(error) = crate::app_windows::refresh_linux_instant_camera(&mut config, cx) {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
            config
        };
        #[cfg(any(target_os = "macos", windows))]
        self.discard_after_stop(Some(config), cx);
        #[cfg(not(any(target_os = "macos", windows)))]
        self.restart_without_retained_handle(config, cx);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    fn restart_without_retained_handle(&mut self, config: StartConfig, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        let clean_capture = crate::app_windows::clean_capture_active(cx);
        #[cfg(target_os = "linux")]
        if clean_capture {
            self.show_controls_after_pause = false;
        }
        #[cfg(target_os = "linux")]
        if self.mode() == Some(recording::RecordingMode::Instant) {
            self.discard_instant(Some(config), cx);
            return;
        }
        let restart_generation = self.recording_generation;
        self.storage_monitor = None;
        self.limit_monitor = None;
        let Some(active) = self.active.take() else {
            return;
        };
        #[cfg(not(windows))]
        {
            self.failure_monitor = None;
        }
        self.phase = Phase::Starting;
        self.started_at = None;
        cx.notify();

        let task = gpui_tokio::Tokio::spawn(cx, active.cancel_and_delete());
        cx.spawn(async move |this, cx| {
            if let Err(error) = task
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result)
            {
                this.update(cx, |this, cx| {
                    if this.recording_generation == restart_generation
                        && this.phase == Phase::Starting
                    {
                        this.finish(cx);
                        this.error = Some(format!(
                            "Discard task failed: {error:#}; cleanup is unconfirmed"
                        ));
                        cx.notify();
                    }
                })
                .ok();
                return;
            }
            if !this
                .update(cx, |this, _| {
                    this.recording_generation == restart_generation && this.phase == Phase::Starting
                })
                .unwrap_or(false)
            {
                return;
            }
            #[cfg(target_os = "linux")]
            if clean_capture {
                let visibility = cx.update(|cx| {
                    crate::app_windows::hide_clean_capture_main(cx)
                        .map(|visibility| gpui_tokio::Tokio::spawn(cx, visibility))
                });
                let result = match visibility {
                    Ok(task) => task
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    this.update(cx, |this, cx| {
                        if this.recording_generation != restart_generation
                            || this.phase != Phase::Starting
                        {
                            return;
                        }
                        this.error = Some(format!("Restart could not hide Cap windows: {error}"));
                        this.finish(cx);
                    })
                    .ok();
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
            this.update(cx, |this, cx| {
                // Restart bypasses the Idle guard in `start` by construction:
                // we are in `Starting` and `start` would bail, so inline the
                // same transition.
                if this.recording_generation != restart_generation || this.phase != Phase::Starting
                {
                    return;
                }
                #[cfg(target_os = "linux")]
                if this.stop_requested {
                    this.finish(cx);
                    return;
                }
                this.phase = Phase::Idle;
                this.start(config, cx);
            })
            .ok();
        })
        .detach();
    }

    #[cfg(any(target_os = "macos", windows))]
    fn discard_after_stop(&mut self, restart: Option<StartConfig>, cx: &mut Context<Self>) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let Some(future) = active.discard_handle() else {
            return;
        };
        let instant = self.mode() == Some(recording::RecordingMode::Instant);
        self.stop_requested = false;
        self.terminal_operation = self.terminal_operation.wrapping_add(1);
        let directory = active.project_dir.clone();
        let generation = self.recording_generation;
        let phase = self.phase;
        self.storage_monitor = None;
        self.limit_monitor = None;
        self.phase = Phase::Stopping;
        cx.notify();
        let task = gpui_tokio::Tokio::spawn(cx, future);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.recording_generation != generation
                    || this.phase != Phase::Stopping
                    || this
                        .active
                        .as_ref()
                        .is_none_or(|active| active.project_dir != directory)
                {
                    return;
                }
                let stopped = std::mem::take(&mut this.stop_requested);
                match result {
                    Ok((true, Ok(_))) => {
                        this.active = None;
                        this.deleted_recording = restart.is_none() || stopped;
                        this.finish(cx);
                        if let Some(config) = restart
                            && !stopped
                        {
                            this.start(config, cx);
                        }
                    }
                    Ok((true, Err(error))) => {
                        this.active = None;
                        this.finish(cx);
                        this.error = Some(format!(
                            "{error:#}; discard/restart stopped, local recording retained"
                        ));
                        cx.notify();
                    }
                    result => {
                        this.last_failed_stop = Some(Instant::now());
                        this.pipeline_failed |= instant;
                        this.phase = phase;
                        if matches!(this.phase, Phase::Recording { .. }) {
                            this.monitor_storage(directory.clone(), cx);
                        }
                        this.rearm_recording_limit(LIMIT_CHECK_AFTER_FAILED_STOP, cx);
                        this.error = Some(match result {
                            Ok((_, Err(error))) => format!(
                                "{error:#}; discard/restart stopped, local recording retained"
                            ),
                            Err(error) => {
                                format!("Discard task failed: {error}; cleanup is unconfirmed")
                            }
                            _ => {
                                "Discard stop was not acknowledged; local recording retained".into()
                            }
                        });
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    #[cfg(target_os = "linux")]
    fn discard_instant(&mut self, restart: Option<StartConfig>, cx: &mut Context<Self>) {
        let Some(active) = self.active.as_ref() else {
            return;
        };
        let Some(future) = active.instant_delete_handle() else {
            return;
        };
        let owner = self.recording_owner().unwrap();
        self.terminal_operation = self.terminal_operation.wrapping_add(1);
        let operation = self.terminal_operation;
        let ticket = TerminalTicket {
            owner: owner.clone(),
            operation,
        };
        self.storage_monitor = None;
        self.limit_monitor = None;
        self.failure_monitor = None;
        self.clean_control.invalidate();
        self.phase = Phase::Stopping;
        self.stop_requested = false;
        let settle = restart.is_some() && crate::app_windows::clean_capture_active(cx);
        cx.notify();
        let task = gpui_tokio::Tokio::spawn(cx, future);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let continue_restart = this.update(cx, |this, cx| {
                if !ticket.is_current(this.phase, this.recording_generation, this.terminal_operation, this.recording_owner().as_ref(), true) { return false; }
                match result {
                    Ok((true, Ok(_))) => {
                        this.active = None;
                        if restart.is_some() && !this.stop_requested { true } else { this.finish(cx); false }
                    }
                    Ok((true, Err(error))) => {
                        this.active = None;
                        this.error = Some(format!("{error:#}. Failed recording files were preserved."));
                        this.finish(cx);
                        false
                    }
                    result => {
                        this.phase = Phase::Recording { paused: false };
                        this.clean_control.uncertain = true;
                        this.rearm_recording_limit(LIMIT_CHECK_AFTER_FAILED_STOP, cx);
                        this.error = Some(match result {
                            Ok((_, Err(error))) => format!("{error:#}. Cleanup is unconfirmed; retry Stop."),
                            Err(error) => format!("Cancel task failed: {error}. Cleanup is unconfirmed; retry Stop."),
                            _ => "Capture cleanup is unconfirmed; retry Stop.".into(),
                        });
                        cx.notify();
                        false
                    }
                }
            }).unwrap_or(false);
            if !continue_restart { return; }
            if settle {
                let visibility = cx.update(|cx| crate::app_windows::hide_clean_capture_main(cx)
                    .map(|visibility| gpui_tokio::Tokio::spawn(cx, visibility)));
                let result = match visibility {
                    Ok(task) => task.await.map_err(anyhow::Error::from).and_then(|result| result),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    this.update(cx, |this, cx| {
                        if ticket.is_current(this.phase, this.recording_generation, this.terminal_operation, None, false) && this.active.is_none() {
                            this.error = Some(format!("Restart could not hide Cap windows: {error}"));
                            this.finish(cx);
                        }
                    }).ok();
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(150)).await;
            }
            this.update(cx, |this, cx| {
                if !ticket.is_current(this.phase, this.recording_generation, this.terminal_operation, None, false) || this.active.is_some() { return; }
                if this.stop_requested { this.finish(cx); return; }
                if !this.instant_cleanup_safe() { this.finish(cx); return; }
                this.phase = Phase::Idle;
                this.start(restart.unwrap(), cx);
            }).ok();
        }).detach();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.abort_start_cue();
        self.discard_primed(cx);
        self.primed_ready = None;
        self.start_gate = None;
        #[cfg(target_os = "linux")]
        if !self.instant_cleanup_safe() {
            self.clean_control.uncertain = true;
            self.error = Some("Capture cleanup is unconfirmed. Local files are preserved; use Ctrl+Shift+F9 to retry Stop.".into());
            self.phase = if self.active.is_some() {
                Phase::Recording { paused: false }
            } else {
                Phase::Starting
            };
            cx.notify();
            return;
        }
        self.stop_requested = false;
        #[cfg(target_os = "linux")]
        {
            self.clean_control.invalidate();
            self.clean_control.uncertain = false;
            self.show_controls_after_pause = false;
        }
        self.failure_monitor = None;
        self.pause_control.invalidate();
        self.pause_control.uncertain = false;
        self.pause_control_error = None;
        self.paused_for_sleep = false;
        self.pipeline_failed = false;
        self.storage_monitor = None;
        self.limit_monitor = None;
        self.countdown_remaining = None;
        self.phase = Phase::Idle;
        self.mic_muted = false;
        self.storage_warning = false;
        self.stopped_elapsed = None;
        self.started_at = None;
        self.paused_accum = Duration::ZERO;
        self.paused_since = None;
        cx.notify();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SleepAction {
    None,
    PauseStudio,
    StopInstant,
}

fn sleep_action(
    phase: Phase,
    mode: Option<recording::RecordingMode>,
    pause_unavailable: bool,
    pipeline_failed: bool,
) -> SleepAction {
    match (phase, mode) {
        (Phase::Recording { .. }, Some(recording::RecordingMode::Instant)) if !pipeline_failed => {
            SleepAction::StopInstant
        }
        (Phase::Recording { paused: false }, Some(recording::RecordingMode::Studio))
            if !pause_unavailable =>
        {
            SleepAction::PauseStudio
        }
        _ => SleepAction::None,
    }
}

/// A pipeline that finishes with Ok before Stop lost its capture source:
/// macOS ScreenCaptureKit (display asleep, window closed, sharing stopped) or
/// a Linux Audio Only output monitor. Everything captured so far is intact,
/// so the recording is stopped and saved instead of failed.
fn capture_ended_cleanly<E>(
    outcome: &Result<Result<(), cap_recording::PipelineDoneError>, E>,
) -> bool {
    cfg!(any(target_os = "macos", target_os = "linux")) && matches!(outcome, Ok(Ok(())))
}

fn recording_failure_is_current(phase: Phase, current: u64, completed: u64) -> bool {
    current == completed && matches!(phase, Phase::Recording { .. })
}

#[cfg(test)]
mod countdown_tests {
    use super::*;

    /// The start cue promises that recording has begun, so it must not play
    /// before the pipeline is built (an Instant start first waits for the
    /// server to create the video).
    #[tokio::test]
    async fn start_cue_waits_for_the_primed_pipeline() {
        let (ready, primed) = tokio::sync::watch::channel(false);
        let played = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gate = cap_recording::RecordingStartGate::new();
        let cue = tokio::spawn({
            let played = played.clone();
            let gate = gate.clone();
            play_cue_when_primed(Some(primed), gate, move |gate| async move {
                played.store(true, std::sync::atomic::Ordering::SeqCst);
                gate.arm();
            })
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!played.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!gate.is_armed());
        ready.send_replace(true);
        cue.await.unwrap();
        assert!(played.load(std::sync::atomic::Ordering::SeqCst));
        assert!(gate.is_armed());
    }

    #[tokio::test]
    async fn start_cue_stays_silent_when_the_start_is_dropped_before_it_primes() {
        let (ready, primed) = tokio::sync::watch::channel(false);
        let gate = cap_recording::RecordingStartGate::new();
        let cue = tokio::spawn(play_cue_when_primed(
            Some(primed),
            gate.clone(),
            |_| async {
                panic!("the cue played for a start that never primed");
            },
        ));
        drop(ready);
        cue.await.unwrap();
        assert!(!gate.is_armed());
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn countdown_stop_cancels_studio_only_after_the_portal_finishes(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let session = RecordingSession::init(cx);
            session.update(cx, |session, cx| {
                session.phase = Phase::Starting;
                session.countdown_remaining = Some(0);
                session.start_gate = Some(cap_recording::RecordingStartGate::new());
                assert!(!session.waiting_for_native_share());
                session
                    .start_gate
                    .as_ref()
                    .unwrap()
                    .use_native_share_cancel();
                assert!(session.waiting_for_native_share());
                session.pending_studio_share = Some(session.recording_generation);
                assert!(!session.cancelling_start());
                session.stop(cx);
                assert!(session.cancelling_start());
                assert_eq!(session.phase, Phase::Stopping);
                assert!(!session.finish_cancelled_share(session.recording_generation + 1, cx));
                assert_eq!(session.phase, Phase::Stopping);
                assert!(session.finish_cancelled_share(session.recording_generation, cx));
                assert!(!session.cancelling_start());
                assert_eq!(session.phase, Phase::Idle);
                assert!(session.start_gate.is_none());
                assert!(!session.stop_requested);
            });
        });
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn countdown_stop_cancels_an_unpolled_instant_start() {
        for countdown in [1, 0] {
            let runtime = tokio::runtime::Handle::current();
            gpui_platform::headless().run(move |cx| {
                gpui_tokio::init_from_handle(cx, runtime);
                let session = RecordingSession::init(cx);
                let attempt = recording::InstantAttempt::new();
                let gate = cap_recording::RecordingStartGate::new();
                let (cue_abort, _) = futures_util::future::AbortHandle::new_pair();
                session.update(cx, |session, cx| {
                    session.phase = Phase::Starting;
                    session.countdown_remaining = Some(countdown);
                    session.countdown_cue_abort = Some(cue_abort.clone());
                    session.start_gate = Some(gate.clone());
                    session.instant_attempt = Some(attempt.clone());
                    session.stop(cx);
                    assert!(session.cancelling_start());
                    assert_eq!(session.countdown_remaining, None);
                });
                assert!(cue_abort.is_aborted());
                assert!(!gate.is_armed());
                assert_eq!(
                    attempt.quiescence(),
                    cap_recording::instant_recording::InstantQuiescence::Joined
                );
                session.update(cx, |session, cx| session.stop(cx));
                cx.spawn(async move |cx| {
                    for _ in 0..500 {
                        if session.read_with(cx, |session, _| session.phase) == Phase::Idle {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_millis(10))
                            .await;
                    }
                    cx.update(|cx| {
                        cx.quit();
                        let session = session.read(cx);
                        assert_eq!(session.phase, Phase::Idle);
                        assert!(session.error.is_none());
                        assert!(session.start_gate.is_none());
                    });
                })
                .detach();
            });
        }
    }

    #[test]
    fn countdown_ticks_until_the_final_step_before_start() {
        assert_eq!(
            countdown_advance(Phase::Starting, 7, 7, Some(3)),
            CountdownAdvance::Tick(2)
        );
        assert_eq!(
            countdown_advance(Phase::Starting, 7, 7, Some(2)),
            CountdownAdvance::Tick(1)
        );
        assert_eq!(
            countdown_advance(Phase::Starting, 7, 7, Some(1)),
            CountdownAdvance::PlaySound
        );
        assert_eq!(
            countdown_advance(Phase::Starting, 7, 7, None),
            CountdownAdvance::Ignore
        );
    }

    #[test]
    fn cancelled_or_superseded_countdown_cannot_start_capture() {
        assert_eq!(
            countdown_advance(Phase::Idle, 7, 7, Some(1)),
            CountdownAdvance::Ignore
        );
        assert_eq!(
            countdown_advance(Phase::Starting, 8, 7, Some(1)),
            CountdownAdvance::Ignore
        );
        assert_eq!(
            countdown_advance(Phase::Recording { paused: false }, 7, 7, Some(1)),
            CountdownAdvance::Ignore
        );
    }

    #[test]
    fn completed_cue_can_only_start_its_own_pending_recording() {
        assert_eq!(
            countdown_advance(Phase::Starting, 7, 7, Some(0)),
            CountdownAdvance::Start
        );
        for (phase, current) in [(Phase::Idle, 7), (Phase::Starting, 8)] {
            assert_eq!(
                countdown_advance(phase, current, 7, Some(0)),
                CountdownAdvance::Ignore
            );
        }
    }

    #[test]
    fn sound_follows_every_countdown_step_and_precedes_capture() {
        for (remaining, expected) in [
            (3, CountdownAdvance::Tick(2)),
            (2, CountdownAdvance::Tick(1)),
            (1, CountdownAdvance::PlaySound),
            (0, CountdownAdvance::Start),
        ] {
            assert_eq!(
                countdown_advance(Phase::Starting, 7, 7, Some(remaining)),
                expected
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn clean_capture_stop_must_wait(phase: Phase, transition: Option<CleanControlKind>) -> bool {
    phase == Phase::Starting || transition == Some(CleanControlKind::Pause)
}

/// Stop while the X11 countdown runs before the session starts: the session
/// is still Idle, so the clean capture has to be cancelled instead.
#[cfg(target_os = "linux")]
fn stop_cancels_pre_hide_count(phase: Phase, countdown: Option<u32>) -> bool {
    phase == Phase::Idle && countdown.is_some()
}

#[cfg(target_os = "linux")]
fn clean_capture_controls_can_reveal(
    mode: Option<crate::recording::RecordingMode>,
    phase: Phase,
    paused_acknowledged: bool,
) -> bool {
    mode == Some(crate::recording::RecordingMode::Studio)
        && phase == (Phase::Recording { paused: true })
        && paused_acknowledged
}

#[cfg(all(test, target_os = "linux"))]
mod clean_capture_tests {
    use super::*;

    #[tokio::test]
    async fn a_cancelled_share_only_dismisses_resume_when_still_paused() {
        let cancelled = || async {
            Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled).into())
        };
        for (resuming, paused) in [(true, true), (true, false), (false, true)] {
            let normal = run_pause_control(!resuming, cancelled(), async { Ok(paused) }).await;
            let clean = run_clean_control(
                if resuming {
                    CleanControlKind::Resume
                } else {
                    CleanControlKind::Pause
                },
                cancelled(),
                async { Ok(paused) },
                async {},
            )
            .await;
            for (state, error) in [(normal.paused, normal.error), (clean.paused, clean.error)] {
                assert_eq!(state, paused.then_some(true));
                assert_eq!(error.is_none(), resuming && paused);
            }
        }
        let failed =
            run_pause_control(false, async { anyhow::bail!("permission denied") }, async {
                Ok(true)
            })
            .await;
        assert!(failed.error.is_some());
    }

    #[test]
    fn stop_cancels_only_the_count_that_runs_before_the_session_starts() {
        assert!(stop_cancels_pre_hide_count(Phase::Idle, Some(2)));
        assert!(!stop_cancels_pre_hide_count(Phase::Idle, None));
        assert!(!stop_cancels_pre_hide_count(Phase::Starting, Some(2)));
        assert!(!stop_cancels_pre_hide_count(
            Phase::Recording { paused: false },
            Some(2)
        ));
    }

    #[tokio::test]
    async fn resume_waits_for_visibility_before_polling_capture_control() {
        let (send, receive) = flume::bounded::<()>(1);
        let polled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = polled.clone();
        let visibility = Box::pin(async move {
            receive.recv_async().await?;
            Ok(())
        });
        let control = async move {
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        };
        let mut pending = Box::pin(after_clean_visibility(Some(visibility), control));
        assert!(futures_util::poll!(&mut pending).is_pending());
        assert!(!polled.load(std::sync::atomic::Ordering::SeqCst));
        send.send(()).unwrap();
        pending.await.unwrap();
        assert!(polled.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn failed_visibility_never_resumes_capture() {
        let visibility = Box::pin(async { anyhow::bail!("unmap not acknowledged") });
        let control = async { Err(anyhow::anyhow!("capture control must not be polled")) };
        assert_eq!(
            after_clean_visibility(Some(visibility), control)
                .await
                .unwrap_err()
                .to_string(),
            "unmap not acknowledged"
        );
    }

    #[test]
    fn instant_pause_never_authorizes_mapping_recording_controls() {
        for paused_acknowledged in [false, true] {
            for phase in [
                Phase::Idle,
                Phase::Starting,
                Phase::Recording { paused: false },
                Phase::Recording { paused: true },
                Phase::Stopping,
            ] {
                assert!(!clean_capture_controls_can_reveal(
                    Some(crate::recording::RecordingMode::Instant),
                    phase,
                    paused_acknowledged,
                ));
                assert_eq!(
                    clean_capture_controls_can_reveal(
                        Some(crate::recording::RecordingMode::Studio),
                        phase,
                        paused_acknowledged,
                    ),
                    phase == (Phase::Recording { paused: true }) && paused_acknowledged,
                );
            }
        }
    }

    #[test]
    fn recording_failure_targets_only_the_current_recording() {
        for paused in [false, true] {
            assert!(recording_failure_is_current(
                Phase::Recording { paused },
                2,
                2
            ));
            assert!(!recording_failure_is_current(
                Phase::Recording { paused },
                2,
                1
            ));
        }
    }

    #[test]
    fn recording_failure_does_not_repeat_stop_or_interrupt_restart() {
        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping] {
            assert!(!recording_failure_is_current(phase, 2, 2));
        }
    }

    #[test]
    fn stop_waits_only_for_start_and_pause_acknowledgement() {
        assert!(clean_capture_stop_must_wait(Phase::Starting, None));
        for paused in [true, false] {
            let phase = Phase::Recording { paused };
            assert!(clean_capture_stop_must_wait(
                phase,
                Some(CleanControlKind::Pause)
            ));
            for kind in [
                None,
                Some(CleanControlKind::Resume),
                Some(CleanControlKind::VerifyPaused),
            ] {
                assert!(!clean_capture_stop_must_wait(phase, kind));
            }
        }
    }
    fn owner(generation: u64, project: &str) -> RecordingOwner {
        RecordingOwner {
            generation,
            project_dir: project.into(),
        }
    }

    #[tokio::test]
    async fn pause_only_reveals_after_the_same_actor_acknowledges_paused() {
        let owner = owner(1, "recording-a");
        let mut state = CleanControlState::default();
        let (ticket, registration) = state.begin(owner.clone(), CleanControlKind::Pause);
        let (queried_tx, queried_rx) = tokio::sync::oneshot::channel();
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        let mut task = tokio::spawn(futures_util::future::Abortable::new(
            run_clean_control(
                CleanControlKind::Pause,
                async { Ok(()) },
                async {
                    queried_tx.send(()).unwrap();
                    Ok(ack_rx.await.unwrap())
                },
                async {},
            ),
            registration,
        ));
        queried_rx.await.unwrap();
        assert!(!state.paused_for(Some(&owner)));
        assert!(clean_capture_stop_must_wait(
            Phase::Recording { paused: false },
            state.pending_kind()
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut task)
                .await
                .is_err()
        );
        ack_tx.send(true).unwrap();
        let outcome = task.await.unwrap().unwrap();
        assert!(outcome.error.is_none());
        assert!(state.complete(
            &ticket,
            Some(&owner),
            Phase::Recording { paused: false },
            &outcome
        ));
        assert!(state.paused_for(Some(&owner)));
    }

    #[tokio::test]
    async fn failed_resume_or_pause_requires_true_paused_acknowledgement() {
        for kind in [CleanControlKind::Resume, CleanControlKind::Pause] {
            for acknowledged in [true, false] {
                let outcome = run_clean_control(
                    kind,
                    async { anyhow::bail!("setup or teardown failed") },
                    async { Ok(acknowledged) },
                    async {},
                )
                .await;
                assert!(outcome.error.is_some());
                assert_eq!(outcome.paused, acknowledged.then_some(true));
                let owner = owner(1, "recording-a");
                let mut state = CleanControlState::default();
                let (ticket, _) = state.begin(owner.clone(), kind);
                assert!(state.complete(
                    &ticket,
                    Some(&owner),
                    Phase::Recording { paused: true },
                    &outcome
                ));
                assert_eq!(state.paused_for(Some(&owner)), acknowledged);
                assert_eq!(state.uncertain, !acknowledged);
            }
        }
    }

    #[tokio::test]
    async fn actor_transport_error_never_confirms_a_safe_pause() {
        let outcome = run_clean_control(
            CleanControlKind::Pause,
            async { Ok(()) },
            async { anyhow::bail!("actor stopped") },
            async {},
        )
        .await;
        assert_eq!(outcome.paused, None);
        assert!(outcome.error.unwrap().contains("actor stopped"));
    }

    #[tokio::test]
    async fn stop_interrupts_a_blocked_resume_without_waiting_for_control_completion() {
        struct Dropped(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        let owner = owner(2, "recording-b");
        let mut state = CleanControlState::default();
        let (ticket, registration) = state.begin(owner.clone(), CleanControlKind::Resume);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let control_dropped = dropped.clone();
        let task = tokio::spawn(futures_util::future::Abortable::new(
            run_clean_control(
                CleanControlKind::Resume,
                async move {
                    let _guard = Dropped(control_dropped);
                    started_tx.send(()).unwrap();
                    std::future::pending::<anyhow::Result<()>>().await
                },
                async { panic!("A cancelled resume must not query state") },
                async {},
            ),
            registration,
        ));
        started_rx.await.unwrap();
        assert!(!clean_capture_stop_must_wait(
            Phase::Recording { paused: true },
            state.pending_kind()
        ));
        state.invalidate();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let stopping = tokio::spawn(async move {
            stop_tx.send(()).unwrap();
        });
        tokio::time::timeout(Duration::from_secs(1), stop_rx)
            .await
            .unwrap()
            .unwrap();
        stopping.await.unwrap();
        assert!(task.await.unwrap().is_err());
        assert!(dropped.load(std::sync::atomic::Ordering::Acquire));
        assert!(!state.complete(
            &ticket,
            Some(&owner),
            Phase::Stopping,
            &CleanControlOutcome {
                paused: Some(true),
                error: None
            }
        ));
    }

    #[tokio::test]
    async fn stop_during_hidden_window_settle_never_dispatches_resume() {
        let owner = owner(1, "recording-a");
        let mut state = CleanControlState::default();
        let (_, registration) = state.begin(owner, CleanControlKind::Resume);
        let (settled_tx, settled_rx) = tokio::sync::oneshot::channel();
        let dispatched = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called = dispatched.clone();
        let task = tokio::spawn(futures_util::future::Abortable::new(
            run_clean_control(
                CleanControlKind::Resume,
                async move {
                    called.store(true, std::sync::atomic::Ordering::Release);
                    Ok(())
                },
                async { Ok(false) },
                async {
                    settled_tx.send(()).unwrap();
                    std::future::pending::<()>().await;
                },
            ),
            registration,
        ));
        settled_rx.await.unwrap();
        state.invalidate();
        assert!(task.await.unwrap().is_err());
        assert!(!dispatched.load(std::sync::atomic::Ordering::Acquire));
    }

    #[tokio::test]
    async fn queued_control_completion_cannot_clear_a_newer_recording_or_operation() {
        for next_owner in [
            owner(1, "recording-a"),
            owner(2, "recording-a"),
            owner(1, "recording-b"),
        ] {
            let prior = owner(1, "recording-a");
            let mut state = CleanControlState::default();
            let (ticket, _) = state.begin(prior, CleanControlKind::Pause);
            let outcome = run_clean_control(
                CleanControlKind::Pause,
                async { Ok(()) },
                async { Ok(true) },
                async {},
            )
            .await;
            let (next_ticket, _) = state.begin(next_owner.clone(), CleanControlKind::Resume);
            assert!(!state.complete(
                &ticket,
                Some(&next_owner),
                Phase::Recording { paused: true },
                &outcome
            ));
            assert_eq!(state.pending.as_ref().unwrap().ticket, next_ticket);
            assert!(!state.paused_for(Some(&next_owner)));
        }
    }

    #[tokio::test]
    async fn successful_resume_requires_nonpaused_ack_and_never_authorizes_main() {
        let outcome = run_clean_control(
            CleanControlKind::Resume,
            async { Ok(()) },
            async { Ok(false) },
            async {},
        )
        .await;
        assert_eq!(outcome.paused, Some(false));
        assert!(outcome.error.is_none());
        let owner = owner(1, "recording-a");
        let mut state = CleanControlState::default();
        let (ticket, _) = state.begin(owner.clone(), CleanControlKind::Resume);
        assert!(state.complete(
            &ticket,
            Some(&owner),
            Phase::Recording { paused: true },
            &outcome
        ));
        assert!(!state.paused_for(Some(&owner)));
        assert!(!state.uncertain);
    }
    #[tokio::test]
    async fn missing_paused_acknowledgement_times_out_without_authorizing_main() {
        let outcome = run_clean_control(
            CleanControlKind::Pause,
            async { Ok(()) },
            std::future::pending::<anyhow::Result<bool>>(),
            async {},
        )
        .await;
        assert_eq!(outcome.paused, None);
        assert!(outcome.error.unwrap().contains("Timed out"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod instant_terminal_tests {
    use super::*;

    fn owner(generation: u64, directory: &str) -> RecordingOwner {
        RecordingOwner {
            generation,
            project_dir: directory.into(),
        }
    }

    #[tokio::test]
    async fn late_stop_completion_cannot_release_a_retry_or_new_recording() {
        let original = owner(3, "original.cap");
        let ticket = TerminalTicket {
            owner: original.clone(),
            operation: 1,
        };
        let (complete, completed) = tokio::sync::oneshot::channel();
        let operation = async {
            completed.await.unwrap();
            ticket
        };
        tokio::pin!(operation);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut operation)
                .await
                .is_err()
        );
        complete.send(()).unwrap();
        let ticket = operation.await;
        assert!(!ticket.is_current(Phase::Stopping, 3, 2, Some(&original), true));
        assert!(!ticket.is_current(Phase::Stopping, 4, 1, Some(&owner(4, "next.cap")), true));
        assert!(!ticket.is_current(
            Phase::Stopping,
            3,
            1,
            Some(&owner(3, "different.cap")),
            true
        ));
        assert!(ticket.is_current(Phase::Stopping, 3, 1, Some(&original), true));
    }

    #[tokio::test]
    async fn restart_settle_completion_cannot_override_stop_or_later_generation() {
        let ticket = TerminalTicket {
            owner: owner(8, "prior.cap"),
            operation: 5,
        };
        let (release, wait) = tokio::sync::oneshot::channel();
        let settle = async {
            wait.await.unwrap();
            ticket
        };
        tokio::pin!(settle);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut settle)
                .await
                .is_err()
        );
        release.send(()).unwrap();
        let ticket = settle.await;
        assert!(!ticket.is_current(Phase::Idle, 8, 5, None, false));
        assert!(!ticket.is_current(Phase::Starting, 9, 5, None, false));
        assert!(ticket.is_current(Phase::Stopping, 8, 5, None, false));
    }
}

#[cfg(test)]
mod recording_failure_tests {
    use super::*;

    /// A capture that lost its source ends cleanly before Stop; it is stopped
    /// and saved rather than treated as a failure (#3578).
    #[test]
    fn a_capture_that_ends_cleanly_before_stop_is_saved_not_failed() {
        let ended: Result<Result<(), cap_recording::PipelineDoneError>, ()> = Ok(Ok(()));
        assert_eq!(
            capture_ended_cleanly(&ended),
            cfg!(any(target_os = "macos", target_os = "linux"))
        );
        let task_died: Result<Result<(), cap_recording::PipelineDoneError>, ()> = Err(());
        assert!(!capture_ended_cleanly(&task_died));
    }

    #[test]
    fn only_current_recording_failure_can_request_stop() {
        for paused in [false, true] {
            assert!(recording_failure_is_current(
                Phase::Recording { paused },
                4,
                4
            ));
            assert!(!recording_failure_is_current(
                Phase::Recording { paused },
                5,
                4
            ));
        }
    }

    #[test]
    fn late_failure_does_not_interrupt_start_stop_or_idle() {
        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping] {
            assert!(!recording_failure_is_current(phase, 4, 4));
        }
    }
}

#[cfg(test)]
mod pause_control_tests {
    use super::*;

    #[test]
    fn sleep_pauses_running_studio_and_stops_every_live_instant_recording() {
        use recording::RecordingMode::{Instant, Studio};
        let running = Phase::Recording { paused: false };
        let paused = Phase::Recording { paused: true };

        assert_eq!(
            sleep_action(running, Some(Studio), false, false),
            SleepAction::PauseStudio
        );
        assert_eq!(
            sleep_action(running, Some(Studio), true, false),
            SleepAction::None
        );
        assert_eq!(
            sleep_action(paused, Some(Studio), false, false),
            SleepAction::None
        );

        for (phase, pause_unavailable) in [
            (running, false),
            (paused, false),
            (running, true),
            (paused, true),
        ] {
            assert_eq!(
                sleep_action(phase, Some(Instant), pause_unavailable, false),
                SleepAction::StopInstant,
                "{phase:?} pause_unavailable={pause_unavailable}"
            );
        }
        assert_eq!(
            sleep_action(paused, Some(Instant), false, true),
            SleepAction::None,
            "a failed pipeline is already being stopped"
        );

        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping] {
            for mode in [Some(Studio), Some(Instant), None] {
                assert_eq!(
                    sleep_action(phase, mode, false, false),
                    SleepAction::None,
                    "{phase:?}"
                );
            }
        }
    }

    #[test]
    fn rapid_toggle_does_not_dispatch_a_second_control() {
        let mut state = PauseControlState::default();
        let (ticket, _) = state.begin(1, true).unwrap();
        assert!(state.begin(1, false).is_none());
        assert!(state.complete(&ticket, 1, Phase::Recording { paused: false }, Some(true)));
        assert!(state.begin(1, false).is_some());
    }

    #[test]
    fn late_pause_acknowledgments_cannot_change_a_stopped_or_new_recording() {
        for phase in [Phase::Idle, Phase::Starting, Phase::Stopping] {
            let mut state = PauseControlState::default();
            let (ticket, _) = state.begin(1, true).unwrap();
            assert!(!state.complete(&ticket, 1, phase, Some(true)));
        }
        let mut state = PauseControlState::default();
        let (old, _) = state.begin(1, true).unwrap();
        state.invalidate();
        let (new, _) = state.begin(2, true).unwrap();
        assert!(!state.complete(&old, 2, Phase::Recording { paused: false }, Some(true)));
        assert!(state.complete(&new, 2, Phase::Recording { paused: false }, Some(true)));
    }

    #[test]
    fn a_stop_retry_does_not_accept_a_late_pause_or_resume_unconfirmed_capture() {
        let mut state = PauseControlState::default();
        let (old, _) = state.begin(1, true).unwrap();
        state.cancel_for_stop();
        assert!(state.uncertain);
        assert!(state.begin(1, false).is_none());
        assert!(!state.complete(&old, 1, Phase::Recording { paused: false }, Some(true)));
    }

    #[tokio::test]
    async fn pause_is_not_confirmed_before_the_actor_acknowledges_and_reports_it() {
        let (send, receive) = tokio::sync::oneshot::channel();
        let queried = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = queried.clone();
        let mut control = Box::pin(run_pause_control(
            true,
            async {
                receive.await?;
                Ok(())
            },
            async move {
                observed.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(true)
            },
        ));
        assert!(futures_util::poll!(&mut control).is_pending());
        assert!(!queried.load(std::sync::atomic::Ordering::SeqCst));
        send.send(()).unwrap();
        let outcome = control.await;
        assert_eq!(outcome.paused, Some(true));
        assert!(outcome.error.is_none());
    }

    #[tokio::test]
    async fn failed_pause_does_not_claim_capture_is_paused_or_allow_an_unsafe_retry() {
        let outcome = run_pause_control(
            true,
            async { anyhow::bail!("pipeline shutdown failed") },
            async { Ok(false) },
        )
        .await;
        assert_eq!(outcome.paused, None);
        assert!(outcome.error.unwrap().contains("pipeline shutdown failed"));
        let mut state = PauseControlState::default();
        let (ticket, _) = state.begin(1, true).unwrap();
        assert!(state.complete(
            &ticket,
            1,
            Phase::Recording { paused: false },
            outcome.paused
        ));
        assert!(state.uncertain);
        assert!(state.begin(1, true).is_none());
    }

    #[tokio::test]
    async fn failed_resume_preserves_a_confirmed_pause_and_reports_the_failure() {
        let outcome =
            run_pause_control(false, async { anyhow::bail!("input unavailable") }, async {
                Ok(true)
            })
            .await;
        assert_eq!(outcome.paused, Some(true));
        assert!(outcome.error.unwrap().contains("input unavailable"));
    }

    #[tokio::test]
    async fn stop_cancels_an_unstarted_pause_request() {
        let mut state = PauseControlState::default();
        let (_, registration) = state.begin(1, true).unwrap();
        let polled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed = polled.clone();
        let control = futures_util::future::Abortable::new(
            async move { observed.store(true, std::sync::atomic::Ordering::SeqCst) },
            registration,
        );
        state.invalidate();
        assert!(control.await.is_err());
        assert!(!polled.load(std::sync::atomic::Ordering::SeqCst));
    }
}

#[cfg(test)]
mod studio_editor_presentation_tests {
    use super::*;

    #[test]
    fn early_editor_only_applies_to_normal_studio_stops_with_open_editor_preference() {
        for mode in [
            None,
            Some(recording::RecordingMode::Instant),
            Some(recording::RecordingMode::Studio),
        ] {
            for flags in 0..16 {
                let low_storage = flags & 1 != 0;
                let failed = flags & 2 != 0;
                let editor_target = flags & 4 != 0;
                let open_editor = flags & 8 != 0;
                let expected = mode == Some(recording::RecordingMode::Studio) && flags == 8;
                assert_eq!(
                    prepares_studio_editor(mode, low_storage, failed, editor_target, open_editor),
                    expected
                );
            }
        }
    }

    #[test]
    fn unsuccessful_or_raced_early_window_creation_keeps_normal_completion_open() {
        assert!(!StudioEditorPresentation::<u32>::Pending.suppresses_completion_open());
        assert!(!StudioEditorPresentation::<u32>::Attempted.suppresses_completion_open());
    }

    #[test]
    fn closing_a_preparing_editor_suppresses_completion_reopening() {
        let mut state = StudioEditorPresentation::Opened(1);
        assert!(state.suppresses_completion_open());
        state.closed(1);
        assert_eq!(state, StudioEditorPresentation::Dismissed);
        assert!(state.suppresses_completion_open());
    }

    #[test]
    fn explicit_reopening_retains_the_new_window_when_the_old_close_arrives() {
        let mut state = StudioEditorPresentation::Opened(1);
        state.closed(1);
        state = StudioEditorPresentation::Opened(2);
        state.closed(1);
        assert_eq!(state, StudioEditorPresentation::Opened(2));
        state.closed(2);
        assert_eq!(state, StudioEditorPresentation::Dismissed);
    }
}

const PLAN_CHECK_BEFORE_LIMIT: Duration = Duration::from_secs(15);
const LIMIT_CHECK_AFTER_FAILED_STOP: Duration = Duration::from_secs(10);

/// The account a limited recording started under, and when (Unix seconds).
#[derive(Default)]
struct LimitOwner {
    started_at: i64,
    server_url: String,
    user_id: Option<String>,
}

/// The server only sets a recording limit for a free account, so a Pro plan
/// saved before the recording started is out of date. Only a plan fetched
/// after it started, for the account it started under, can lift the limit.
fn upgrade_lifts_limit(auth: &crate::store::AuthSnapshot, owner: &LimitOwner) -> bool {
    auth.plan_upgraded
        && auth.signed_in()
        && auth.user_id.is_some()
        && auth.user_id == owner.user_id
        && auth.server_url == owner.server_url
        && auth
            .plan_checked_at
            .is_some_and(|checked_at| checked_at > owner.started_at)
}

#[cfg(test)]
mod recording_limit_tests {
    use super::{LimitOwner, upgrade_lifts_limit};
    use crate::store::AuthSnapshot;

    fn owner() -> LimitOwner {
        LimitOwner {
            started_at: 1_000,
            server_url: "https://cap.so".into(),
            user_id: Some("free-account".into()),
        }
    }

    fn plan(upgraded: bool, checked_at: Option<i64>) -> AuthSnapshot {
        AuthSnapshot {
            server_url: "https://cap.so".into(),
            user_id: Some("free-account".into()),
            token: Some("credential".into()),
            plan_upgraded: upgraded,
            plan_checked_at: checked_at,
            ..AuthSnapshot::default()
        }
    }

    #[test]
    fn only_a_pro_plan_fetched_after_the_start_lifts_the_limit() {
        let owner = owner();
        assert!(!upgrade_lifts_limit(&plan(true, Some(900)), &owner));
        assert!(!upgrade_lifts_limit(&plan(true, None), &owner));
        assert!(!upgrade_lifts_limit(&plan(false, Some(1_010)), &owner));
        assert!(upgrade_lifts_limit(&plan(true, Some(1_010)), &owner));
        let manual = AuthSnapshot {
            plan_manual: true,
            ..plan(false, None)
        };
        assert!(!upgrade_lifts_limit(&manual, &owner));
    }

    #[test]
    fn only_the_account_the_recording_started_under_lifts_the_limit() {
        let owner = owner();
        let other_account = AuthSnapshot {
            user_id: Some("pro-account".into()),
            ..plan(true, Some(1_010))
        };
        assert!(!upgrade_lifts_limit(&other_account, &owner));
        let signed_in_again = AuthSnapshot {
            token: Some("new-credential".into()),
            ..plan(true, Some(1_010))
        };
        assert!(upgrade_lifts_limit(&signed_in_again, &owner));
        let signed_out = AuthSnapshot {
            token: None,
            ..plan(true, Some(1_010))
        };
        assert!(!upgrade_lifts_limit(&signed_out, &owner));
        let other_server = AuthSnapshot {
            server_url: "https://cap.example.com".into(),
            ..plan(true, Some(1_010))
        };
        assert!(!upgrade_lifts_limit(&other_server, &owner));
    }
}

#[cfg(test)]
mod link_stop_tests {
    use super::*;

    #[test]
    fn approval_is_bound_to_a_live_recording_and_its_control_state() {
        let start = Instant::now();
        let ticket = |generation, paused, pause_sequence| RecordingConfirmationTicket {
            owner: RecordingOwner {
                generation,
                project_dir: "synthetic.cap".into(),
            },
            started_at: start,
            operation: 1,
            phase: Phase::Recording { paused },
            pause_sequence,
            #[cfg(target_os = "linux")]
            clean_sequence: 0,
        };
        let approved = ticket(1, false, 3);
        assert!(approved.received_during_recording(start, None));
        let restored = start + Duration::from_secs(1);
        assert!(!approved.received_during_recording(start, Some(restored)));
        assert!(!approved.received_during_recording(restored, Some(restored)));
        assert!(
            approved.received_during_recording(restored + Duration::from_millis(1), Some(restored))
        );
        assert!(approved == ticket(1, false, 3));
        assert!(approved != ticket(2, false, 3));
        assert!(approved != ticket(1, true, 4));
        assert!(approved != ticket(1, false, 5));
        let after_failed_stop = RecordingConfirmationTicket {
            operation: approved.operation.wrapping_add(1),
            ..ticket(1, false, 3)
        };
        assert!(approved != after_failed_stop);
        let mut restarted = ticket(2, false, 0);
        restarted.started_at = start + Duration::from_secs(1);
        assert!(!restarted.received_during_recording(start, None));
    }
}

#[cfg(test)]
mod stop_link_code_tests {
    use super::*;

    #[gpui::test]
    fn stop_code_is_single_use_and_bound_to_one_recording_and_permission(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            RecordingSession::init(cx).update(cx, |session, _| {
                session.recording_generation = 7;
                for (generation, revision, ok) in [(6, 8, false), (7, 9, false), (7, 8, true)] {
                    session.stop_link_code = Some((generation, revision, "00123456".into()));
                    assert_eq!(
                        session.take_link_stop_code(8).as_deref(),
                        ok.then_some("00123456")
                    );
                    assert_eq!(session.take_link_stop_code(8), None);
                }
            });
        });
    }
}
