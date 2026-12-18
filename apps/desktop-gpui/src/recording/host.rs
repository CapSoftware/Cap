use super::*;
use cap_recording::studio_host::{self, Capture, Controller, Position, Take};
use std::{
    process::Command,
    time::{Duration, Instant},
};

const HOST: &str = "--studio-capture-host";
pub(crate) const REATTACH: &str = "--restore-studio-controls";

/// Protected recording runs a Studio take with no camera or microphone in
/// the recording host. With either, the take stays in the app.
pub(super) fn eligible(config: &StartConfig) -> bool {
    hostable(config)
        && super::capture_helper_macos::protected(config, &crate::store::GeneralSettings::load())
}

fn hostable(config: &StartConfig) -> bool {
    config.mode == RecordingMode::Studio
        && matches!(
            config.target,
            ScreenCaptureTarget::Display { .. }
                | ScreenCaptureTarget::Area { .. }
                | ScreenCaptureTarget::Window { .. }
        )
        && config.camera.is_none()
        && config.camera_picture.is_none()
        && config.microphone.is_none()
}

fn command(role: &str) -> anyhow::Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(role);
    Ok(command)
}

fn host_command() -> anyhow::Result<Command> {
    command(HOST)
}

/// What a new host must find again to continue the take: the same display for
/// Display and Area takes (the Area's crop is in the target itself), the same
/// window, still owned by the same process, for Window takes.
fn identity(target: &ScreenCaptureTarget) -> Option<[u32; 4]> {
    match target {
        ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. } => {
            display_identity(target)
        }
        ScreenCaptureTarget::Window { id } => {
            let window = scap_targets::Window::from_id_direct(id)?;
            let pid = window.raw_handle().owner_pid()?;
            Some([id.to_string().parse().ok()?, pid as u32, 0, 0])
        }
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly => None,
    }
}

fn display_identity(target: &ScreenCaptureTarget) -> Option<[u32; 4]> {
    let display = target.display()?.raw_handle().inner();
    if !display.is_active() {
        return None;
    }
    if display.is_builtin() || display.serial_number() != 0 {
        return Some([
            display.vendor_number(),
            display.model_number(),
            display.serial_number(),
            display.unit_number(),
        ]);
    }
    // Many TVs and monitors report serial 0. macOS still gives each display a
    // UUID that stays the same across processes and display sleep, which is
    // enough to know a restarted host records the same display.
    display_uuid(display.id)
}

fn display_uuid(display: u32) -> Option<[u32; 4]> {
    #[repr(C)]
    struct UuidBytes([u8; 16]);
    #[link(name = "ColorSync", kind = "framework")]
    unsafe extern "C" {
        fn CGDisplayCreateUUIDFromDisplayID(display: u32) -> *const std::ffi::c_void;
    }
    unsafe extern "C" {
        fn CFUUIDGetUUIDBytes(uuid: *const std::ffi::c_void) -> UuidBytes;
        fn CFRelease(object: *const std::ffi::c_void);
    }
    let uuid = unsafe { CGDisplayCreateUUIDFromDisplayID(display) };
    if uuid.is_null() {
        return None;
    }
    let UuidBytes(bytes) = unsafe { CFUUIDGetUUIDBytes(uuid) };
    unsafe { CFRelease(uuid) };
    if bytes == [0; 16] {
        return None;
    }
    let word = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    Some([word(0), word(4), word(8), word(12)])
}

fn config(take: &Take) -> StartConfig {
    StartConfig {
        mode: RecordingMode::Studio,
        instant_account: None,
        instant_resolution_choice: None,
        target: take.target.clone(),
        microphone: None,
        camera: None,
        camera_picture: None,
        device_settings: Default::default(),
        input_readiness: Default::default(),
        system_audio: take.system_audio,
        excluded_windows: take.excluded_windows.clone(),
        camera_feed: None,
        mic_feed: None,
        mic_meter: None,
        start_gate: None,
    }
}

pub(super) async fn start(
    config: StartConfig,
    project: PathBuf,
) -> anyhow::Result<ActiveRecording> {
    let in_progress = Arc::new(crate::library::RecordingInProgress::begin(&project));
    let settings = take_settings(&config);
    let take = Take {
        project: project.clone(),
        identity: identity(&config.target),
        target: config.target,
        system_audio: config.system_audio,
        excluded_windows: config.excluded_windows,
        settings: Some(settings),
    };
    let controller = tokio::task::spawn_blocking(move || Controller::start(host_command, take))
        .await
        .context("Studio host launch task")??;
    Ok(remote(controller, project, in_progress))
}

fn remote(
    controller: Controller,
    project_dir: PathBuf,
    in_progress: Arc<crate::library::RecordingInProgress>,
) -> ActiveRecording {
    ActiveRecording {
        handle: Handle::Hosted(controller),
        project_dir,
        start_gate: None,
        instant_upload: None,
        instant_share_link: None,
        instant_video_id: None,
        mic_mute: None,
        _mic_feed: None,
        _camera_feed: None,
        _mic_errors: None,
        _in_progress: in_progress,
        started_with_camera: false,
        camera_only: false,
        microphone_switch: None,
        switched_microphone: Arc::default(),
        recording_limit: None,
    }
}

pub(crate) struct Reconnected {
    pub(crate) config: StartConfig,
    pub(crate) active: ActiveRecording,
    pub(crate) position: Position,
}

pub(crate) fn reconnect() -> anyhow::Result<Option<Reconnected>> {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(REATTACH)) {
        return Ok(None);
    }
    let (controller, take, position) = Controller::reattach(host_command)?;
    let mut config = config(&take);
    config.excluded_windows.clear();
    let in_progress = Arc::new(crate::library::RecordingInProgress::begin(&take.project));
    Ok(Some(Reconnected {
        active: remote(controller, take.project, in_progress),
        config,
        position,
    }))
}

pub(crate) fn run_if_requested() {
    if std::env::args_os().nth(1).as_deref() != Some(std::ffi::OsStr::new(HOST)) {
        return;
    }
    // The host runs before the app's logging; its recording logs go to
    // stderr, which the app keeps with its own logs.
    {
        use tracing_subscriber::util::SubscriberInitExt as _;
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::io::stderr)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| {
                        format!(
                            "{},cap_recording::standby_macos=info,cap_recording::sources::screen_capture=info",
                            crate::DEFAULT_LOG_FILTER
                        )
                        .into()
                    }),
            )
            .finish()
            .try_init();
    }
    let runtime = crate::app_runtime();
    let result = studio_host::serve(
        |take, resume| {
            anyhow::ensure!(hostable(&config(take)), "Studio host unavailable");
            // A paused or stopping take waits in this state for resume or stop.
            let markers = resume.map_or(0, |position| {
                studio_host::held_marker_count(&take.project, position.markers)
            });
            let mut hosted = HostedTake {
                runtime: &runtime,
                take: take.clone(),
                state: State::Held {
                    markers: markers.into(),
                    gone: false,
                },
            };
            match resume {
                None => {
                    std::fs::create_dir(&take.project)?;
                    hosted.state = hosted.record(None)?;
                }
                Some(position) if !position.paused => {
                    hosted.state = hosted.continue_take(position.markers)?;
                }
                Some(_) => {}
            }
            Ok(hosted)
        },
        || command(REATTACH),
    );
    runtime.shutdown_timeout(Duration::from_secs(3));
    if let Err(error) = result {
        eprintln!("Studio host stopped: {error:#}");
        std::process::exit(1);
    }
    std::process::exit(0);
}

struct HostedTake<'a> {
    runtime: &'a tokio::runtime::Runtime,
    take: Take,
    state: State,
}

enum State {
    Recording {
        active: ActiveRecording,
        gate: cap_recording::RecordingStartGate,
        /// Markers a continued take started from.
        markers: Option<usize>,
    },
    /// A host that took over a paused or stopping take records nothing until
    /// resume. `gone` means the window or display it recorded is no longer
    /// there, so the take ends like a capture whose source went away.
    Held {
        markers: std::cell::Cell<usize>,
        gone: bool,
    },
}

impl HostedTake<'_> {
    fn record(
        &self,
        continuation: Option<studio_host::Continuation>,
    ) -> anyhow::Result<State> {
        let mut config = config(&self.take);
        let gate = cap_recording::RecordingStartGate::new();
        gate.hold_failsafe();
        config.start_gate = Some(gate.clone());
        let markers = continuation
            .as_ref()
            .map(studio_host::Continuation::marker_count);
        let active = self.runtime.block_on(start_attempt_with_upload(
            config,
            self.take.project.clone(),
            None,
            continuation,
            self.take.settings.clone(),
        ))?;
        Ok(State::Recording {
            active,
            gate,
            markers,
        })
    }

    /// Records the take on in a fresh segment, if its window or display is
    /// still the one it started with.
    fn continue_take(&self, markers: usize) -> anyhow::Result<State> {
        if self.take.identity.is_none() || self.take.identity != identity(&self.take.target) {
            tracing::warn!("The recorded window or display is gone. Saving the take");
            return Ok(State::Held {
                markers: markers.into(),
                gone: true,
            });
        }
        anyhow::ensure!(
            cap_recording::studio_host::can_resume_display(&self.take.project)?,
            "Studio capture permission or storage unavailable"
        );
        let continuation = studio_host::Continuation::reserve(&self.take.project, markers)?;
        self.record(Some(continuation))
    }
}

impl Capture for HostedTake<'_> {
    fn arm(&mut self) {
        if let State::Recording { gate, .. } = &self.state {
            gate.arm();
        }
    }

    fn set_paused(&mut self, paused: bool) -> anyhow::Result<()> {
        if let State::Held { markers, gone } = &self.state {
            let (markers, gone) = (markers.get(), *gone);
            if !paused && !gone {
                self.state = self.continue_take(markers)?;
                self.arm();
            }
            return Ok(());
        }
        let State::Recording { active, .. } = &self.state else {
            unreachable!()
        };
        let operation = if paused {
            active.pause_handle()
        } else {
            active.resume_handle()
        };
        self.runtime.block_on(operation)
    }

    fn is_paused(&self) -> anyhow::Result<bool> {
        match &self.state {
            State::Recording { active, .. } => self.runtime.block_on(active.is_paused_handle()),
            State::Held { gone, .. } => Ok(!gone),
        }
    }

    fn marker(&self, at: Instant) -> anyhow::Result<usize> {
        let active = match &self.state {
            State::Recording { active, .. } => active,
            State::Held { markers, .. } => {
                let count = studio_host::add_held_marker(&self.take.project)?;
                markers.set(count);
                return Ok(count);
            }
        };
        active
            .studio_handle()
            .context("Missing Studio marker control")?
            .add_persisted_marker(at)
    }

    fn marker_count(&self) -> Option<usize> {
        match &self.state {
            State::Recording { markers, .. } => *markers,
            State::Held { markers, .. } => Some(markers.get()),
        }
    }

    fn ended(&self) -> Option<Result<(), String>> {
        match &self.state {
            State::Recording { active, .. } => active
                .done_fut()
                .now_or_never()
                .map(|result| result.map_err(|error| error.to_string())),
            State::Held { gone, .. } => gone.then_some(Ok(())),
        }
    }

    fn finish(self, discard: bool) -> anyhow::Result<Option<Duration>> {
        let active = match self.state {
            State::Recording { active, .. } => active,
            State::Held { .. } if discard => {
                std::fs::remove_dir_all(&self.take.project)?;
                return Ok(None);
            }
            State::Held { .. } => {
                // Also for a take an earlier host saved before it died: its
                // project defaults may not have been applied yet, and
                // applying them again changes nothing.
                let completed = studio_host::recover_held(&self.take.project)?;
                self.runtime.block_on(finalize_studio(
                    completed,
                    self.take.target.clone(),
                    None,
                    None,
                ))?;
                return Ok(None);
            }
        };
        let stop = if discard {
            active.discard_handle()
        } else {
            active.clean_studio_stop_handle(None, None)
        }
        .context("Missing Studio host stop control")?;
        let (stopped, result) = self.runtime.block_on(stop);
        anyhow::ensure!(
            stopped,
            "Studio shutdown unconfirmed. Local files preserved."
        );
        let project = result?;
        Ok(take_screen_stopped_updating(&project))
    }
}

pub(super) fn stop(
    controller: &Controller,
    project: &std::path::Path,
    discard: bool,
    progress: Option<StudioFinalizationPublisher>,
) -> CaptureStopFuture {
    let project = project.to_owned();
    let stop = controller.finish(discard);
    Box::pin(async move {
        let (stopped, result) = stop.await;
        let result = result.map(|at| {
            *SCREEN_STOPPED_UPDATING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                at.map(|at| (project.clone(), at));
            project
        });
        if let Some(progress) = progress {
            if stopped {
                progress.capture_stopped();
            }
            progress.complete(&result);
        }
        (stopped, result)
    })
}

impl ActiveRecording {
    pub(crate) fn controller(&self) -> Option<&Controller> {
        match &self.handle {
            Handle::Hosted(controller) => Some(controller),
            _ => None,
        }
    }
}
