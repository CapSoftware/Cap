use std::{
    fmt,
    time::{Duration, Instant},
};

pub(crate) const IDLE_DELAY: Duration = Duration::from_secs(3);
pub(crate) const MIN_FREE_DISK_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub(crate) const MIN_BATTERY_PERCENT: u8 = 50;
pub(crate) const FIRST_RETRY_DELAY: Duration = Duration::from_secs(60);
const MAX_RETRY_DOUBLINGS: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThermalState {
    Nominal,
    Fair,
    Serious,
    Critical,
    Unknown,
}

impl ThermalState {
    pub(crate) fn allows_background_work(self) -> bool {
        matches!(self, Self::Nominal | Self::Fair | Self::Unknown)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PowerSource {
    Ac,
    Battery { percent: Option<u8> },
    Unknown,
}

impl PowerSource {
    pub(crate) fn allows_background_work(self) -> bool {
        match self {
            Self::Ac => true,
            Self::Battery {
                percent: Some(percent),
            } => percent > MIN_BATTERY_PERCENT,
            Self::Battery { percent: None } | Self::Unknown => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SystemConditions {
    pub(crate) low_power_mode: bool,
    pub(crate) power_source: PowerSource,
    pub(crate) thermal_state: ThermalState,
    pub(crate) cache_free_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EditorConditions {
    pub(crate) setting_enabled: bool,
    pub(crate) media_ready: bool,
    pub(crate) playing: bool,
    pub(crate) dragging: bool,
    pub(crate) recording_active: bool,
    pub(crate) export_running: bool,
    pub(crate) upload_running: bool,
    pub(crate) import_running: bool,
    pub(crate) eligible_spec: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PolicyInputs {
    pub(crate) editor: EditorConditions,
    pub(crate) system: SystemConditions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InteractionKind {
    Edit,
    Seek,
    Scrub,
    Drag,
    Playback,
    KeyPress,
    Pointer,
    SettingsChanged,
}

impl InteractionKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Seek => "seek",
            Self::Scrub => "scrub",
            Self::Drag => "drag",
            Self::Playback => "playback",
            Self::KeyPress => "key-press",
            Self::Pointer => "pointer",
            Self::SettingsChanged => "settings-changed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum YieldReason {
    Disabled,
    MediaNotReady,
    Playing,
    Dragging,
    Interaction(InteractionKind),
    RecordingActive,
    ExportRunning,
    UploadRunning,
    ImportRunning,
    LowPowerMode,
    BatteryPower,
    ThermalState,
    LowDiskSpace,
    IneligibleSpec,
    SpecChanged,
    RecordingDeleted,
    EditorClosed,
    AppQuit,
}

impl fmt::Display for YieldReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interaction(kind) => write!(f, "interaction:{}", kind.as_str()),
            Self::Disabled => f.write_str("setting-disabled"),
            Self::MediaNotReady => f.write_str("media-not-ready"),
            Self::Playing => f.write_str("playing"),
            Self::Dragging => f.write_str("dragging"),
            Self::RecordingActive => f.write_str("recording-active"),
            Self::ExportRunning => f.write_str("export-running"),
            Self::UploadRunning => f.write_str("upload-running"),
            Self::ImportRunning => f.write_str("import-running"),
            Self::LowPowerMode => f.write_str("low-power-mode"),
            Self::BatteryPower => f.write_str("battery-power"),
            Self::ThermalState => f.write_str("thermal-state"),
            Self::LowDiskSpace => f.write_str("low-disk-space"),
            Self::IneligibleSpec => f.write_str("ineligible-spec"),
            Self::SpecChanged => f.write_str("spec-changed"),
            Self::RecordingDeleted => f.write_str("recording-deleted"),
            Self::EditorClosed => f.write_str("editor-closed"),
            Self::AppQuit => f.write_str("app-quit"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartReason {
    Idle,
    SettingsOrProjectChanged,
    ResumedAfterYield,
}

impl StartReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::SettingsOrProjectChanged => "settings-or-project-changed",
            Self::ResumedAfterYield => "resumed-after-yield",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunCompletion {
    Ready,
    Stopped,
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettledState {
    Ready,
    Unsupported,
    Failed { attempts: u32, retry_at: Instant },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PolicyAction {
    None,
    Start {
        fingerprint: u64,
        reason: StartReason,
    },
    Yield(YieldReason),
    WaitUntil(Instant),
}

#[derive(Debug)]
pub(crate) struct PolicyMachine {
    last_interaction: Instant,
    active: Option<u64>,
    stopping: bool,
    settled: Option<(u64, SettledState)>,
    last_started_fingerprint: Option<u64>,
    had_previous_yield: bool,
}

impl PolicyMachine {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            last_interaction: now,
            active: None,
            stopping: false,
            settled: None,
            last_started_fingerprint: None,
            had_previous_yield: false,
        }
    }

    pub(crate) fn note_interaction(
        &mut self,
        kind: InteractionKind,
        now: Instant,
    ) -> Option<YieldReason> {
        self.advance_interaction(now);
        if self.active.is_some() && !self.stopping {
            self.stopping = true;
            self.had_previous_yield = true;
            return Some(YieldReason::Interaction(kind));
        }
        None
    }

    pub(crate) fn advance_interaction(&mut self, now: Instant) {
        if now > self.last_interaction {
            self.last_interaction = now;
        }
    }

    pub(crate) fn invalidate_cache(&mut self) {
        self.settled = None;
        self.had_previous_yield = false;
    }

    pub(crate) fn is_running(&self) -> bool {
        self.active.is_some()
    }

    pub(crate) fn is_ready_for(&self, fingerprint: u64) -> bool {
        self.settled == Some((fingerprint, SettledState::Ready))
    }

    pub(crate) fn is_unsupported_for(&self, fingerprint: u64) -> bool {
        self.settled == Some((fingerprint, SettledState::Unsupported))
    }

    pub(crate) fn forget_ready(&mut self) {
        if matches!(self.settled, Some((_, SettledState::Ready))) {
            self.settled = None;
        }
    }

    pub(crate) fn is_settled_for(&self, fingerprint: u64, now: Instant) -> bool {
        match self.settled {
            Some((settled, state)) if settled == fingerprint => match state {
                SettledState::Ready | SettledState::Unsupported => true,
                SettledState::Failed { retry_at, .. } => now < retry_at,
            },
            _ => false,
        }
    }

    pub(crate) fn retry_at(&self) -> Option<Instant> {
        match self.settled {
            Some((_, SettledState::Failed { retry_at, .. })) => Some(retry_at),
            _ => None,
        }
    }

    pub(crate) fn idle_deadline(&self) -> Instant {
        self.last_interaction + IDLE_DELAY
    }

    pub(crate) fn mark_stopping(&mut self) {
        if self.active.is_some() {
            self.stopping = true;
            self.had_previous_yield = true;
        }
    }

    pub(crate) fn on_run_finished(
        &mut self,
        fingerprint: u64,
        outcome: RunCompletion,
        now: Instant,
    ) {
        self.active = None;
        self.stopping = false;
        match outcome {
            RunCompletion::Ready => {
                self.settled = Some((fingerprint, SettledState::Ready));
                self.had_previous_yield = false;
            }
            RunCompletion::Unsupported => {
                self.settled = Some((fingerprint, SettledState::Unsupported));
                self.had_previous_yield = false;
            }
            RunCompletion::Failed => {
                let attempts = match self.settled {
                    Some((settled, SettledState::Failed { attempts, .. }))
                        if settled == fingerprint =>
                    {
                        attempts + 1
                    }
                    _ => 0,
                };
                let retry_at = now + FIRST_RETRY_DELAY * (1 << attempts.min(MAX_RETRY_DOUBLINGS));
                self.settled = Some((fingerprint, SettledState::Failed { attempts, retry_at }));
            }
            RunCompletion::Stopped => {
                self.had_previous_yield = true;
            }
        }
    }

    pub(crate) fn evaluate(&mut self, inputs: PolicyInputs, now: Instant) -> PolicyAction {
        if inputs.editor.playing || inputs.editor.dragging {
            self.advance_interaction(now);
        }

        let blocked = blocking_reason(&inputs);

        if let Some(running_fp) = self.active {
            if self.stopping {
                return PolicyAction::None;
            }
            if let Some(reason) = blocked {
                self.stopping = true;
                self.had_previous_yield = true;
                return PolicyAction::Yield(reason);
            }
            if inputs.editor.eligible_spec != Some(running_fp) {
                self.stopping = true;
                return PolicyAction::Yield(YieldReason::SpecChanged);
            }
            return PolicyAction::None;
        }

        if blocked.is_some() {
            return PolicyAction::None;
        }

        let Some(fingerprint) = inputs.editor.eligible_spec else {
            return PolicyAction::None;
        };

        if self.is_settled_for(fingerprint, now) {
            return PolicyAction::None;
        }

        if now.saturating_duration_since(self.last_interaction) < IDLE_DELAY {
            return PolicyAction::WaitUntil(self.last_interaction + IDLE_DELAY);
        }

        let reason = if self
            .last_started_fingerprint
            .is_some_and(|previous| previous != fingerprint)
        {
            StartReason::SettingsOrProjectChanged
        } else if self.had_previous_yield {
            StartReason::ResumedAfterYield
        } else {
            StartReason::Idle
        };
        self.active = Some(fingerprint);
        self.stopping = false;
        self.last_started_fingerprint = Some(fingerprint);
        PolicyAction::Start {
            fingerprint,
            reason,
        }
    }
}

pub(crate) fn editor_blocking_reason(editor: &EditorConditions) -> Option<YieldReason> {
    if !editor.setting_enabled {
        Some(YieldReason::Disabled)
    } else if !editor.media_ready {
        Some(YieldReason::MediaNotReady)
    } else if editor.export_running {
        Some(YieldReason::ExportRunning)
    } else if editor.recording_active {
        Some(YieldReason::RecordingActive)
    } else if editor.playing {
        Some(YieldReason::Playing)
    } else if editor.dragging {
        Some(YieldReason::Dragging)
    } else if editor.upload_running {
        Some(YieldReason::UploadRunning)
    } else if editor.import_running {
        Some(YieldReason::ImportRunning)
    } else {
        None
    }
}

pub(crate) fn system_blocking_reason(system: &SystemConditions) -> Option<YieldReason> {
    if system.low_power_mode {
        Some(YieldReason::LowPowerMode)
    } else if !system.power_source.allows_background_work() {
        Some(YieldReason::BatteryPower)
    } else if !system.thermal_state.allows_background_work() {
        Some(YieldReason::ThermalState)
    } else if system
        .cache_free_bytes
        .is_none_or(|free| free < MIN_FREE_DISK_BYTES)
    {
        Some(YieldReason::LowDiskSpace)
    } else {
        None
    }
}

fn blocking_reason(inputs: &PolicyInputs) -> Option<YieldReason> {
    editor_blocking_reason(&inputs.editor)
        .or_else(|| system_blocking_reason(&inputs.system))
        .or_else(|| {
            inputs
                .editor
                .eligible_spec
                .is_none()
                .then_some(YieldReason::IneligibleSpec)
        })
}
