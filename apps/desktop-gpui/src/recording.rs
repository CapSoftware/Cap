//! Recording, through the same engine the Tauri app drives.
//!
//! The construction here mirrors `apps/desktop/src-tauri/src/recording.rs`
//! (`start_recording`): spawn the feed actors, lock the selected devices,
//! acquire ScreenCaptureKit shareable content, then hand everything to the
//! studio/instant actor builder from `cap-recording`. Everything in this module
//! runs on the tokio runtime (`gpui_tokio`), never on gpui's main thread --
//! kameo actors and the capture pipeline both assume tokio.

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context as _, anyhow};
use cap_recording::{
    feeds::{camera, camera::CameraFeed, microphone, microphone::MicrophoneFeed},
    instant_recording,
    recovery::{PreparingStudioJob, PreparingStudioObserver, RecoveryManager},
    sources::screen_capture::ScreenCaptureTarget,
    studio_recording,
};
use futures_util::FutureExt as _;
use kameo::{Actor, actor::ActorRef};

pub use cap_recording::feeds::camera::DeviceOrModelID;

#[cfg(target_os = "macos")]
pub(crate) mod capture_helper_macos;
#[cfg(target_os = "macos")]
pub(crate) mod host;
#[cfg(windows)]
pub(crate) mod capture_helper_windows;
#[cfg(target_os = "linux")]
pub(crate) mod capture_helper_linux;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingMode {
    Studio,
    Instant,
}

impl RecordingMode {
    pub(crate) fn instant_account(self) -> Option<crate::auth::UploadRequestContext> {
        match self {
            Self::Instant => crate::auth::UploadRequestContext::for_recording(),
            Self::Studio => None,
        }
    }
}

/// Everything `start` needs, captured from UI state up front so the future is
/// `'static` and owns its inputs. `Clone` because the session keeps the last
/// config around for the bar's restart button.
#[derive(Clone)]
pub struct StartConfig {
    pub mode: RecordingMode,
    pub(crate) instant_account: Option<crate::auth::UploadRequestContext>,
    pub(crate) instant_resolution_choice: Option<crate::upload::bandwidth::ResolutionChoice>,
    pub target: ScreenCaptureTarget,
    /// Microphone by name -- the identity `MicrophoneFeed` keys on.
    pub microphone: Option<String>,
    pub camera: Option<DeviceOrModelID>,
    /// A still picture standing in for the camera (never set with `camera`).
    /// Studio copies it into the project for the editor to draw; Instant
    /// records the bubble showing it, as it does a camera, and on Linux draws
    /// it where the bubble was.
    pub camera_picture: Option<PathBuf>,
    pub device_settings: crate::store::RecordingDeviceSettings,
    pub input_readiness: crate::feeds::InputReadiness,
    pub system_audio: bool,
    /// Our own windows (the recording controls bar; the camera bubble in studio
    /// mode), excluded from capture the way the Tauri app excludes them.
    pub excluded_windows: Vec<scap_targets::WindowId>,
    /// The app-scoped feed actors (running previews/meters). When present a
    /// recording locks these instead of spawning its own -- the Tauri model.
    pub camera_feed: Option<ActorRef<CameraFeed>>,
    pub mic_feed: Option<ActorRef<MicrophoneFeed>>,
    /// The app's mic level meter. A recording that opens its own microphone
    /// feed (the app feed is released while the main window is hidden) feeds
    /// it too, or the recording bar's level would stay empty.
    pub mic_meter: Option<flume::Sender<microphone::MicrophoneSamples>>,
    #[cfg(target_os = "linux")]
    pub linux_instant_camera: Option<LinuxInstantCameraRequest>,
    #[cfg(target_os = "linux")]
    pub linux_instant_picture: Option<LinuxInstantPictureRequest>,
    /// When set, the pipeline is primed behind this gate and records nothing
    /// until the session arms it at the end of the start cue.
    pub start_gate: Option<cap_recording::RecordingStartGate>,
}

pub(crate) struct InstantResolutionCheck {
    pub(crate) maximum: u32,
    pub(crate) prompt: crate::upload::bandwidth::Suggestion,
    target: ScreenCaptureTarget,
    #[cfg(windows)]
    use_display_crop: bool,
}

impl InstantResolutionCheck {
    pub(crate) fn reduces_output(&self) -> bool {
        #[cfg(windows)]
        let size = if self.use_display_crop {
            cap_recording::target_to_display_and_crop(&self.target)
                .ok()
                .and_then(|(_, crop)| crop)
                .map(|crop| crop.size())
        } else {
            self.target.physical_size()
        };
        #[cfg(not(windows))]
        let size = self.target.physical_size();
        size.is_some_and(|size| {
            let input = (size.width() as u32, size.height() as u32);
            instant_recording::reduces_screen_output(input, self.maximum, self.prompt.resolution)
        })
    }
}

#[cfg(target_os = "linux")]
fn unresolved_portal_window(target: &ScreenCaptureTarget, uses_portal: bool) -> bool {
    uses_portal && matches!(target, ScreenCaptureTarget::Window { .. })
}

impl StartConfig {
    fn window_only(&self, settings: &crate::store::GeneralSettings) -> bool {
        matches!(self.target, ScreenCaptureTarget::Window { .. })
            && !(self.mode == RecordingMode::Instant && self.camera_picture.is_some())
            && settings.window_capture_style == crate::store::WindowCaptureStyle::FocusedWindow
    }

    pub(crate) fn instant_resolution_check(&self) -> Option<InstantResolutionCheck> {
        if self.mode != RecordingMode::Instant
            || matches!(
                self.target,
                ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly
            )
        {
            return None;
        }
        let account = self.instant_account.as_ref()?;
        let prompt = crate::upload::bandwidth::recent_suggestion(account)?;
        let settings = crate::store::GeneralSettings::load();
        if settings.instant_mode_auto_resolution {
            return None;
        }
        #[cfg(target_os = "linux")]
        if unresolved_portal_window(
            &self.target,
            cap_recording::screenshot::uses_wayland_portal(),
        ) {
            return None;
        }
        let maximum =
            settings.instant_resolution_limit(account.recording_auth().ok()?.is_upgraded());
        if prompt.resolution >= maximum {
            return None;
        }
        Some(InstantResolutionCheck {
            maximum,
            prompt,
            target: self.target.clone(),
            #[cfg(windows)]
            use_display_crop: matches!(self.target, ScreenCaptureTarget::Window { .. })
                && (!self.window_only(&settings) || self.camera.is_some()),
        })
    }

    fn instant_resolution(&self, settings: &crate::store::GeneralSettings) -> anyhow::Result<u32> {
        let account = self
            .instant_account
            .as_ref()
            .context("Please sign in to use instant recording")?;
        let auth = account.recording_auth()?;
        let maximum = settings.instant_resolution_limit(auth.is_upgraded());
        if matches!(self.target, ScreenCaptureTarget::CameraOnly) {
            return Ok(maximum);
        }
        let chosen = match &self.instant_resolution_choice {
            Some(choice) => choice.resolution(&auth)?,
            None if settings.instant_mode_auto_resolution => {
                crate::upload::bandwidth::recent_suggestion(account).map(|prompt| prompt.resolution)
            }
            None => None,
        };
        Ok(chosen.unwrap_or(maximum).min(maximum))
    }
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct LinuxInstantCameraRequest {
    pub presentation: instant_recording::LinuxCameraPresentation,
    pub reference_size: (u32, u32),
    pub effects: instant_recording::LinuxCameraProcessing,
    pub processing: crate::feeds::CameraProcessingFactory,
}

/// Changes the camera Linux Instant draws into the video. A new camera gets
/// the mirror and blur the recording started with.
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct LinuxInstantCameraSwitch {
    pub switch: instant_recording::LinuxCameraSwitch,
    pub effects: instant_recording::LinuxCameraProcessing,
}

/// Where Linux Instant draws the picture: the bubble's place in the capture.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy)]
pub struct LinuxInstantPictureRequest {
    pub presentation: instant_recording::LinuxCameraPresentation,
    pub reference_size: (u32, u32),
}

#[cfg_attr(target_os = "linux", derive(Clone))]
enum Handle {
    // Studio's handle is `Clone`; instant's is not, so it rides in an `Arc`.
    // Both give the owned handles pause/resume need for `'static` futures.
    Studio(studio_recording::ActorHandle),
    #[cfg(target_os = "macos")]
    Hosted(cap_recording::studio_host::Controller),
    Instant(Arc<instant_recording::ActorHandle>),
}

type SharedInstantUpload = Arc<tokio::sync::Mutex<Option<crate::upload::InstantUpload>>>;

struct RecordingOwnedFeed<A: Actor>(ActorRef<A>);

impl<A: Actor> Drop for RecordingOwnedFeed<A> {
    fn drop(&mut self) {
        self.0.kill();
    }
}

/// A live recording. Stopping consumes it.
#[cfg_attr(target_os = "linux", derive(Clone))]
pub struct ActiveRecording {
    handle: Handle,
    #[cfg(windows)]
    hidden_icons: Option<crate::desktop_icons::RecordingIcons>,
    pub project_dir: PathBuf,
    #[cfg(target_os = "linux")]
    countdown_project: Option<Arc<std::fs::File>>,
    start_gate: Option<cap_recording::RecordingStartGate>,
    instant_upload: Option<SharedInstantUpload>,
    instant_share_link: Option<String>,
    instant_video_id: Option<String>,
    #[cfg(target_os = "linux")]
    instant_completion: Option<crate::upload::CompletionControl>,
    #[cfg(target_os = "linux")]
    instant_operation: Arc<tokio::sync::Mutex<()>>,
    /// Recording-scoped mic mute (payload zeroing at the consumer seam; the
    /// stream cadence is unaffected). `None` when the recording has no mic.
    pub mic_mute: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    _mic_feed: Option<Arc<RecordingOwnedFeed<MicrophoneFeed>>>,
    _camera_feed: Option<Arc<RecordingOwnedFeed<CameraFeed>>>,
    // The mic error channel must outlive the stream or error sends panic the
    // sender side into logs; we keep it and drain nothing.
    _mic_errors: Option<flume::Receiver<cpal::StreamError>>,
    /// Keeps the library from deleting this folder until the recording, and
    /// any clone a stop future holds, is gone.
    _in_progress: Arc<crate::library::RecordingInProgress>,
    started_with_camera: bool,
    camera_only: bool,
    microphone_switch: Option<cap_recording::sources::MicrophoneSwitch>,
    #[cfg(target_os = "linux")]
    camera_switch: Option<LinuxInstantCameraSwitch>,
    /// The feed a mid-recording microphone switch opened. Replacing it drops
    /// (and stops) the one before.
    switched_microphone: Arc<Mutex<Option<SwitchedMicrophone>>>,
    recording_limit: Option<std::time::Duration>,
}

pub(crate) struct SwitchedMicrophone {
    _feed: Arc<RecordingOwnedFeed<MicrophoneFeed>>,
    _errors: flume::Receiver<cpal::StreamError>,
}

pub(crate) struct OpenedMicrophone {
    pub lock: Arc<cap_recording::feeds::microphone::MicrophoneFeedLock>,
    feed: Arc<RecordingOwnedFeed<MicrophoneFeed>>,
    errors: flume::Receiver<cpal::StreamError>,
}

/// Opens `label` on a feed of its own, outside any recording, so a switch
/// only touches the recording once the device is known to work.
pub(crate) async fn open_microphone(
    label: &str,
    settings: Option<microphone::MicrophoneDeviceSettings>,
    meter: Option<flume::Sender<microphone::MicrophoneSamples>>,
) -> anyhow::Result<OpenedMicrophone> {
    let (feed, lock, errors) = setup_microphone(label, settings, meter).await?;
    Ok(OpenedMicrophone { lock, feed, errors })
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub(crate) struct InstantAttempt(Arc<InstantAttemptInner>);

#[cfg(target_os = "linux")]
struct InstantAttemptInner {
    lifecycle: Mutex<Option<instant_recording::InstantLifecycle>>,
    /// The server video and folder of a start still being built. A cancelled
    /// start drops the build before it can clean up, so the attempt does it.
    video: Mutex<Option<ReservedInstantVideo>>,
    cancelled: tokio::sync::watch::Sender<bool>,
    startup: tokio::sync::watch::Sender<StartupState>,
}

#[cfg(target_os = "linux")]
struct ReservedInstantVideo {
    video_id: String,
    project_dir: PathBuf,
    account: crate::auth::UploadRequestContext,
}

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupState {
    Unstarted,
    Running,
    Finished,
    Unconfirmed,
}

#[cfg(target_os = "linux")]
impl InstantAttempt {
    pub fn new() -> Self {
        Self(Arc::new(InstantAttemptInner {
            lifecycle: Mutex::new(None),
            video: Mutex::new(None),
            cancelled: tokio::sync::watch::channel(false).0,
            startup: tokio::sync::watch::channel(StartupState::Unstarted).0,
        }))
    }

    pub fn cancel(&self) {
        self.0.cancelled.send_replace(true);
        self.0.startup.send_if_modified(|state| {
            if *state == StartupState::Unstarted {
                *state = StartupState::Finished;
                true
            } else {
                false
            }
        });
        if let Some(lifecycle) = self.0.lifecycle.lock().unwrap().as_ref() {
            lifecycle.cancel();
        }
    }

    fn attach(&self, lifecycle: instant_recording::InstantLifecycle) -> anyhow::Result<()> {
        let mut current = self.0.lifecycle.lock().unwrap();
        anyhow::ensure!(
            current.is_none(),
            "An Instant attempt cannot replace its capture lifecycle"
        );
        if *self.0.cancelled.borrow() {
            lifecycle.cancel();
        }
        *current = Some(lifecycle);
        Ok(())
    }

    pub fn quiescence(&self) -> instant_recording::InstantQuiescence {
        use instant_recording::InstantQuiescence;
        match *self.0.startup.borrow() {
            StartupState::Unconfirmed => InstantQuiescence::Unconfirmed,
            StartupState::Unstarted | StartupState::Running => InstantQuiescence::Pending,
            StartupState::Finished => self.0.lifecycle.lock().unwrap().as_ref().map_or(
                InstantQuiescence::Joined,
                instant_recording::InstantLifecycle::quiescence,
            ),
        }
    }

    pub async fn wait_for_quiescence(&self) -> instant_recording::InstantQuiescence {
        let mut startup = self.0.startup.subscribe();
        loop {
            let state = *startup.borrow_and_update();
            match state {
                StartupState::Unconfirmed => {
                    return instant_recording::InstantQuiescence::Unconfirmed;
                }
                StartupState::Finished => break,
                _ => {}
            }
            if startup.changed().await.is_err() {
                return instant_recording::InstantQuiescence::Unconfirmed;
            }
        }
        let lifecycle = self.0.lifecycle.lock().unwrap().clone();
        match lifecycle {
            Some(lifecycle) => lifecycle.wait_for_quiescence().await,
            None => instant_recording::InstantQuiescence::Joined,
        }
    }

    async fn cancelled(&self) {
        let mut cancelled = self.0.cancelled.subscribe();
        loop {
            let requested = *cancelled.borrow_and_update();
            if requested || cancelled.changed().await.is_err() {
                break;
            }
        }
    }
}

#[cfg(target_os = "linux")]
struct StartupWaiter {
    attempt: InstantAttempt,
    armed: bool,
}
#[cfg(target_os = "linux")]
impl Drop for StartupWaiter {
    fn drop(&mut self) {
        if self.armed {
            self.attempt.cancel();
        }
    }
}

#[cfg(target_os = "linux")]
struct StartupCompletion {
    attempt: InstantAttempt,
    armed: bool,
}
#[cfg(target_os = "linux")]
impl Drop for StartupCompletion {
    fn drop(&mut self) {
        if self.armed {
            self.attempt.cancel();
            self.attempt
                .0
                .startup
                .send_replace(StartupState::Unconfirmed);
        }
    }
}

#[cfg(target_os = "linux")]
fn owned_instant_start<T, F>(
    attempt: InstantAttempt,
    build: impl Future<Output = anyhow::Result<T>> + Send + 'static,
    cleanup: impl Fn(T) -> F + Send + 'static,
) -> impl Future<Output = anyhow::Result<T>> + Send
where
    T: Send + 'static,
    F: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let waiter = StartupWaiter {
        attempt: attempt.clone(),
        armed: true,
    };
    async move {
        let mut waiter = waiter;
        if *attempt.0.cancelled.borrow() {
            anyhow::bail!("Recording startup cancelled");
        }
        let mut started = false;
        attempt.0.startup.send_if_modified(|state| {
            if *state == StartupState::Unstarted {
                *state = StartupState::Running;
                started = true;
                true
            } else {
                false
            }
        });
        if !started {
            waiter.armed = false;
            drop(waiter);
            anyhow::bail!("Instant startup attempt was already used or cancelled");
        }
        let completion = StartupCompletion {
            attempt: attempt.clone(),
            armed: true,
        };
        let (sender, receiver) = tokio::sync::oneshot::channel();
        drop(tokio::spawn(async move {
            let mut completion = completion;
            let result = tokio::select! {
                biased;
                _ = attempt.cancelled() => Err(anyhow!("Recording startup cancelled")),
                result = std::panic::AssertUnwindSafe(build).catch_unwind() => {
                    match result {
                        Ok(result) => result,
                        Err(_) => {
                            attempt.0.startup.send_replace(StartupState::Unconfirmed);
                            Err(anyhow!("Recording startup panicked; cleanup is unconfirmed"))
                        }
                    }
                }
            };
            let cancelled = *attempt.0.cancelled.borrow();
            let result = match result {
                Ok(active) if cancelled => {
                    let _ = cleanup(active).await;
                    Err(anyhow!(
                        "Recording startup cancelled; local files preserved"
                    ))
                }
                result => result,
            };
            if result.is_err() {
                attempt.cancel();
                let lifecycle = attempt.0.lifecycle.lock().unwrap().clone();
                let joined = match lifecycle {
                    Some(lifecycle) => {
                        lifecycle.wait_for_quiescence().await
                            == instant_recording::InstantQuiescence::Joined
                    }
                    None => true,
                };
                discard_unstarted_video(&attempt, joined).await;
            }
            if let Err(Ok(active)) = sender.send(result) {
                let _ = cleanup(active).await;
            }
            attempt.0.startup.send_if_modified(|state| {
                if *state == StartupState::Unconfirmed {
                    false
                } else {
                    *state = StartupState::Finished;
                    true
                }
            });
            completion.armed = false;
            drop(completion);
        }));
        let result = receiver
            .await
            .context("Recording startup acknowledgement lost")?;
        waiter.armed = false;
        drop(waiter);
        result
    }
}

#[cfg(target_os = "linux")]
fn owned_instant_operation(
    operation: impl Future<Output = (bool, anyhow::Result<PathBuf>)> + Send + 'static,
    cancel: impl Fn() + Send + 'static,
) -> CaptureStopFuture {
    let waiter = InstantOperationWaiter {
        cancel: Box::new(cancel),
        armed: true,
    };
    Box::pin(async move {
        let mut waiter = waiter;
        let result = match tokio::spawn(operation).await {
            Ok(result) => result,
            Err(error) => (false, Err(anyhow!("Instant cleanup task failed: {error}"))),
        };
        if result.1.is_err() {
            (waiter.cancel)();
        }
        waiter.armed = false;
        drop(waiter);
        result
    })
}

#[cfg(target_os = "linux")]
struct InstantOperationWaiter {
    cancel: Box<dyn Fn() + Send>,
    armed: bool,
}
#[cfg(target_os = "linux")]
impl Drop for InstantOperationWaiter {
    fn drop(&mut self) {
        if self.armed {
            (self.cancel)();
        }
    }
}

#[cfg(target_os = "linux")]
async fn joined_instant_result<T>(
    lifecycle: instant_recording::InstantLifecycle,
    operation: impl Future<Output = anyhow::Result<T>>,
) -> (bool, anyhow::Result<T>) {
    run_instant_operation(
        operation,
        || lifecycle.cancel(),
        lifecycle.wait_for_quiescence(),
    )
    .await
}

#[cfg(target_os = "linux")]
async fn run_instant_operation<T>(
    operation: impl Future<Output = anyhow::Result<T>>,
    cancel: impl FnOnce(),
    quiescence: impl Future<Output = instant_recording::InstantQuiescence>,
) -> (bool, anyhow::Result<T>) {
    let result = std::panic::AssertUnwindSafe(operation)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(anyhow!("Instant operation panicked")));
    if result.is_err() {
        cancel();
    }
    let joined = quiescence.await == instant_recording::InstantQuiescence::Joined;
    if !joined {
        return (
            false,
            Err(anyhow!(
                "Instant capture cleanup is unconfirmed; local files preserved"
            )),
        );
    }
    (true, result)
}

/// Where the picture of the Studio recording stopped last stops changing,
/// when its screen capture lost its device. Stop takes it once, for its
/// notice.
static SCREEN_STOPPED_UPDATING: Mutex<Option<(PathBuf, std::time::Duration)>> = Mutex::new(None);

pub(crate) fn take_screen_stopped_updating(
    project: &std::path::Path,
) -> Option<std::time::Duration> {
    SCREEN_STOPPED_UPDATING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
        .and_then(|(recording, at)| (recording == project).then_some(at))
}

async fn finalize_studio(
    completed: studio_recording::CompletedRecording,
    capture_target: ScreenCaptureTarget,
    progress: Option<StudioFinalizationPublisher>,
    camera_snapshot: Option<StudioCameraSnapshot>,
) -> anyhow::Result<PathBuf> {
    let started = std::time::Instant::now();
    let project_path = completed.project_path.clone();
    *SCREEN_STOPPED_UPDATING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = completed
        .screen_stopped_updating_at
        .map(|at| (project_path.clone(), at));
    let needs_remux = matches!(
        completed.meta.status(),
        cap_project::StudioRecordingStatus::NeedsRemux
    );
    let claim_progress = progress.clone();
    let completed = tokio::task::spawn_blocking(move || {
        if needs_remux {
            ensure_finalization_storage(
                &project_path,
                cap_utils::disk_space::FinalizationKind::Studio,
            )?;
        }
        let preparing = claim_progress
            .as_ref()
            .and_then(|progress| progress.claim_preparing(&completed));
        let result = match preparing {
            Some(job) => RecoveryManager::remux_stopped_with_preparing(&completed, job),
            None => RecoveryManager::remux_if_needed(&project_path),
        };
        result.map_err(anyhow::Error::from)?;
        let camera_picture =
            studio_camera_picture(&project_path, completed.meta.camera_path().is_some());
        if let Some(picture) = &camera_picture
            && !set_project_camera_picture(&project_path, picture)
        {
            tracing::warn!("Could not record the camera picture in the project");
        }
        let camera_recorded = completed.meta.camera_path().is_some() || camera_picture.is_some();
        let placement = camera_snapshot
            .and_then(|snapshot| snapshot.placement)
            .filter(|_| camera_recorded);
        let shape = recorded_camera_shape(camera_recorded, camera_snapshot);
        let preset_applied = apply_default_preset_to_project_config(
            &project_path,
            &crate::presets::PresetsStore::load(),
        );
        apply_camera_preview_to_project_config(
            &project_path,
            if camera_picture.is_some() {
                crate::store::BlurMode::Off
            } else {
                camera_snapshot.map_or_else(current_camera_blur, |snapshot| snapshot.blur)
            },
            placement,
            shape,
        );
        if !preset_applied {
            let library = serde_json::from_value(serde_json::Value::Object(
                crate::store::store_section("animated_gradients"),
            ))
            .unwrap_or_default();
            apply_animated_gradient_to_project_config(&project_path, &capture_target, &library);
        }
        if crate::store::studio_sound_by_default()
            && let Err(error) = enable_studio_sound(&project_path)
        {
            tracing::warn!(%error, "Could not apply the Studio Sound default");
        }
        if crate::store::GeneralSettings::load().macbook_notch_overlay
            && completed.meta.display_notch().is_some()
            && matches!(
                capture_target,
                ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. }
            )
            && let Err(error) = enable_notch_overlay(&project_path)
        {
            tracing::warn!(%error, "Could not apply the notch overlay preference");
        }
        Ok::<_, anyhow::Error>(completed)
    })
    .await
    .context("studio finalize task")?
    .context("studio finalize")?;
    tracing::info!(
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0,
        "Studio stop remux complete"
    );

    if let Some(progress) = &progress {
        progress.complete(&Ok(completed.project_path.clone()));
    }

    let project_path = completed.project_path.clone();
    let pending = PendingStudioThumbnail::new();
    tokio::task::spawn_blocking(move || {
        let _pending = pending;
        let _writing = STUDIO_THUMBNAIL_WRITES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let thumbnail_started = std::time::Instant::now();
        if let Some(display_path) = studio_display_path(&project_path) {
            write_bundle_thumbnail(&project_path, &display_path);
        }
        tracing::info!(
            elapsed_ms = thumbnail_started.elapsed().as_secs_f64() * 1000.0,
            "Studio stop thumbnail complete"
        );
    });

    Ok(completed.project_path)
}

#[cfg(target_os = "linux")]
async fn finish_studio_after_join<T, F>(
    stop: impl Future<Output = studio_recording::StudioStopReport>,
    finish: impl FnOnce(studio_recording::CompletedRecording) -> F,
) -> (bool, anyhow::Result<T>)
where
    F: Future<Output = anyhow::Result<T>>,
{
    let report = stop.await;
    if !report.accepted_intent {
        return (
            false,
            Err(anyhow!("Another Studio terminal action owns cleanup")),
        );
    }
    if report.quiescence != studio_recording::StudioQuiescence::Joined {
        return (false, Err(anyhow!("Studio capture cleanup is unconfirmed")));
    }
    let result = match report.result {
        Ok(completed) => std::panic::AssertUnwindSafe(finish(completed))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(anyhow!(
                    "Studio finalization task panicked after capture stopped"
                ))
            }),
        Err(error) => Err(anyhow!(error)),
    };
    (true, result)
}

#[cfg(any(target_os = "macos", windows, test))]
async fn finish_after_capture_stop<T, F>(
    stop: impl Future<Output = (bool, anyhow::Result<T>)>,
    finalize: impl FnOnce(T) -> F,
) -> (bool, anyhow::Result<PathBuf>)
where
    F: Future<Output = anyhow::Result<PathBuf>>,
{
    let (capture_stopped, result) = stop.await;
    if !capture_stopped {
        return (
            false,
            Err(result.err().unwrap_or_else(|| {
                anyhow!("Studio capture cleanup is unconfirmed; local files preserved")
            })),
        );
    }
    match result {
        Ok(completed) => {
            let result = std::panic::AssertUnwindSafe(finalize(completed))
                .catch_unwind()
                .await
                .unwrap_or_else(|_| {
                    Err(anyhow!(
                        "Studio finalization task panicked after capture stopped"
                    ))
                });
            (true, result)
        }
        Err(error) => (true, Err(error)),
    }
}

/// How long Stop stays in its stopping state once a Studio stop went past the
/// stop limit, for the tracks to finish and the recording to be finalized.
/// Late finishes measured 12 to 47 s past the limit; after this the app is
/// handed back and the recording keeps saving.
#[cfg(windows)]
const STUDIO_FINISH_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Stop handed the app back while the recording was still saving.
#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct StudioStillSaving;

#[cfg(windows)]
impl std::fmt::Display for StudioStillSaving {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The recording is still saving")
    }
}

#[cfg(windows)]
impl std::error::Error for StudioStillSaving {}

/// Stop handed the app back because the recording stopped making progress
/// while saving, so it is not expected to finish.
#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct StudioSaveStalled;

#[cfg(windows)]
impl std::fmt::Display for StudioSaveStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The recording stopped making progress while saving")
    }
}

#[cfg(windows)]
impl std::error::Error for StudioSaveStalled {}

#[cfg(windows)]
async fn wait_for_studio_finish(
    outcome: studio_recording::StudioStopOutcome,
) -> Result<studio_recording::StudioStopOutcome, studio_recording::StudioFinishing> {
    let Some(finishing) = outcome.finishing.clone() else {
        return Ok(outcome);
    };
    let finished = tokio::select! {
        biased;
        finished = tokio::time::timeout(STUDIO_FINISH_WAIT, finishing.wait()) => finished.ok(),
        () = finishing.stalled() => None,
    };
    finished.ok_or(finishing)
}

/// Keeps waiting for a failed Studio stop the app stopped waiting for and
/// refreshes the library. `in_progress` keeps the library from deleting the
/// folder until then.
#[cfg(windows)]
fn finish_studio_in_background(
    finishing: studio_recording::StudioFinishing,
    in_progress: Arc<crate::library::RecordingInProgress>,
) {
    let path = finishing.project_path().to_path_buf();
    tracing::warn!(path = %path.display(), "Studio recording is still saving; finishing it in the background");
    drop(tokio::spawn(async move {
        let _in_progress = in_progress;
        match finishing.wait().await.result {
            Ok(_) => {
                tracing::info!(path = %path.display(), "Studio recording finished saving in the background");
            }
            Err(error) => {
                tracing::error!(path = %path.display(), "Studio recording failed after saving in the background: {error}");
            }
        }
        refresh_library_after_background_save().await;
    }));
}

/// A clean Studio stop that went past the stop limit: the tracks finishing and
/// the same finalize as an on-time stop run as one task. Stop waits for it up to
/// `STUDIO_FINISH_WAIT`; past that the app is handed back and the task keeps
/// saving in the background, holding `in_progress` until it ends.
#[cfg(windows)]
async fn finish_late_studio_stop(
    finishing: studio_recording::StudioFinishing,
    capture_target: ScreenCaptureTarget,
    camera_snapshot: Option<StudioCameraSnapshot>,
    in_progress: Arc<crate::library::RecordingInProgress>,
) -> (bool, anyhow::Result<PathBuf>) {
    let path = finishing.project_path().to_path_buf();
    let tracks = finishing.clone();
    let mut save = tokio::spawn(async move {
        let _in_progress = in_progress;
        let _finishing = finishing.clone();
        finish_after_capture_stop(
            async move {
                let outcome = finishing.wait().await;
                (
                    outcome.capture_stopped,
                    outcome.result.map_err(anyhow::Error::msg),
                )
            },
            |completed| finalize_studio(completed, capture_target, None, camera_snapshot),
        )
        .await
    });
    let saved = tokio::select! {
        biased;
        saved = tokio::time::timeout(STUDIO_FINISH_WAIT, &mut save) => {
            saved.map_err(|_| anyhow::Error::new(StudioStillSaving))
        }
        () = tracks.stalled() => Err(anyhow::Error::new(StudioSaveStalled)),
    };
    match saved {
        Ok(joined) => joined.unwrap_or_else(|error| {
            (
                true,
                Err(anyhow!(
                    "Studio finalization task failed after capture stopped: {error}"
                )),
            )
        }),
        Err(handed_back) => {
            tracing::warn!(path = %path.display(), "Studio recording is still saving; finishing it in the background");
            drop(tokio::spawn(async move {
                match save.await {
                    Ok((_, Ok(project_dir))) => {
                        tracing::info!(path = %project_dir.display(), "Studio recording finished saving in the background");
                        crate::automation::studio_recording_finished(project_dir);
                    }
                    Ok((_, Err(error))) => {
                        tracing::error!(path = %path.display(), "Studio recording could not be saved in the background: {error:#}");
                    }
                    Err(error) => {
                        tracing::error!(path = %path.display(), "Studio background save task failed: {error}");
                    }
                }
                refresh_library_after_background_save().await;
            }));
            (true, Err(handed_back))
        }
    }
}

#[cfg(windows)]
async fn refresh_library_after_background_save() {
    if let Err(error) = crate::automation::refresh_library().await {
        tracing::warn!("Could not refresh the library after a background save: {error}");
    }
}

pub(crate) type CaptureStopFuture =
    std::pin::Pin<Box<dyn Future<Output = (bool, anyhow::Result<PathBuf>)> + Send>>;

#[derive(Clone, Copy, Debug)]
pub(crate) struct StudioCameraSnapshot {
    pub blur: crate::store::BlurMode,
    pub shape: crate::store::CameraShape,
    pub placement: Option<cap_recording::camera_placement::RecordingCameraPlacement>,
}

#[derive(Clone, Default)]
struct StudioFinalizationState {
    camera_snapshot: Option<StudioCameraSnapshot>,
    capture_stopped: bool,
    preparing_decided: bool,
    preparing: Option<PreparingStudioObserver>,
    result: Option<Result<(), String>>,
}

#[derive(Clone)]
pub(crate) struct StudioFinalization {
    state: tokio::sync::watch::Receiver<StudioFinalizationState>,
}

#[derive(Clone)]
pub(crate) struct StudioFinalizationPublisher {
    state: tokio::sync::watch::Sender<StudioFinalizationState>,
    target: Arc<StudioFinalizationTarget>,
}

struct StudioFinalizationTarget {
    project_path: PathBuf,
    generation: u64,
}

impl StudioFinalization {
    pub(crate) fn camera_snapshot(&self) -> Option<StudioCameraSnapshot> {
        self.state.borrow().camera_snapshot
    }

    pub(crate) fn channel(
        project_path: PathBuf,
        generation: u64,
    ) -> (StudioFinalizationPublisher, Self) {
        let (state, receiver) = tokio::sync::watch::channel(StudioFinalizationState::default());
        (
            StudioFinalizationPublisher {
                state,
                target: Arc::new(StudioFinalizationTarget {
                    project_path,
                    generation,
                }),
            },
            Self { state: receiver },
        )
    }

    pub(crate) fn same_job(&self, other: &Self) -> bool {
        self.state.same_channel(&other.state)
    }

    pub(crate) fn matches_preparing_identity(
        &self,
        identity: &cap_recording::recovery::PreparingStudioIdentity,
    ) -> bool {
        let observer = self.state.borrow().preparing.clone();
        observer.is_some_and(|observer| {
            observer.identity().same_job(identity)
                && matches!(
                    observer.latest(),
                    cap_recording::recovery::PreparingStudioState::Available(_)
                )
        })
    }

    pub(crate) fn is_finalizing(&self) -> bool {
        let state = self.state.borrow();
        state.capture_stopped && state.result.is_none()
    }

    pub(crate) fn allows_preparing_continuation(
        &self,
        identity: &cap_recording::recovery::PreparingStudioIdentity,
    ) -> bool {
        let state = self.state.borrow();
        state.capture_stopped
            && state.result.as_ref().is_none_or(Result::is_ok)
            && identity.publication_succeeded()
            && state
                .preparing
                .as_ref()
                .is_some_and(|observer| observer.identity().same_job(identity))
    }

    pub(crate) async fn wait_for_capture(&self) -> bool {
        let mut state = self.state.clone();
        loop {
            {
                let current = state.borrow_and_update();
                if current.capture_stopped {
                    return true;
                }
                if current.result.is_some() {
                    return false;
                }
            }
            if state.changed().await.is_err() {
                return false;
            }
        }
    }

    pub(crate) async fn wait_for_preparing(&self) -> Option<PreparingStudioObserver> {
        let mut state = self.state.clone();
        loop {
            {
                let current = state.borrow_and_update();
                if current.preparing_decided || current.result.is_some() {
                    return current.preparing.clone();
                }
            }
            if state.changed().await.is_err() {
                return None;
            }
        }
    }

    pub(crate) async fn wait(&self) -> Result<(), String> {
        let mut state = self.state.clone();
        loop {
            if let Some(result) = state.borrow_and_update().result.clone() {
                return result;
            }
            state.changed().await.map_err(|_| {
                "Recording finalization ended without a result. Your files were retained."
                    .to_string()
            })?;
        }
    }
}

impl StudioFinalizationPublisher {
    pub(crate) fn set_camera_snapshot(&self, snapshot: Option<StudioCameraSnapshot>) {
        self.state
            .send_modify(|state| state.camera_snapshot = snapshot);
    }

    fn claim_preparing(
        &self,
        completed: &studio_recording::CompletedRecording,
    ) -> Option<PreparingStudioJob> {
        self.claim_preparing_with(completed, PreparingStudioJob::claim)
    }

    fn claim_preparing_with(
        &self,
        completed: &studio_recording::CompletedRecording,
        claim: impl FnOnce(
            &studio_recording::CompletedRecording,
            u64,
        ) -> Option<(PreparingStudioJob, PreparingStudioObserver)>,
    ) -> Option<PreparingStudioJob> {
        let mut job = None;
        self.state.send_if_modified(|state| {
            if !state.capture_stopped || state.preparing_decided || state.result.is_some() {
                return false;
            }
            state.preparing_decided = true;
            if completed.project_path == self.target.project_path
                && let Some((claimed, observer)) = claim(completed, self.target.generation)
            {
                state.preparing = Some(observer);
                job = Some(claimed);
            }
            true
        });
        job
    }

    fn capture_stopped(&self) {
        tracing::info!("Studio capture shutdown acknowledged; finalization starting");
        self.state.send_modify(|state| state.capture_stopped = true);
    }

    fn complete(&self, result: &anyhow::Result<PathBuf>) {
        self.state.send_if_modified(|state| {
            if state.result.is_some() && result.is_ok() {
                return false;
            }
            state.result = Some(
                result
                    .as_ref()
                    .map(|_| ())
                    .map_err(|error| format!("{error:#}")),
            );
            true
        });
    }
}

#[cfg(any(windows, test))]
async fn finish_windows_startup_setup<T>(
    setup: anyhow::Result<T>,
    cancel: impl std::future::Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<T> {
    match setup {
        Ok(output) => Ok(output),
        Err(error) => match cancel.await {
            Ok(()) => Err(error),
            Err(cleanup) => Err(error.context(format!(
                "Windows startup cleanup failed: {cleanup:#}; partial recording preserved"
            ))),
        },
    }
}

#[cfg(any(target_os = "macos", windows, test))]
async fn finish_failed_capture(
    stop: impl Future<Output = anyhow::Result<()>>,
    persist_stopped: impl FnOnce() -> anyhow::Result<()>,
) -> (bool, anyhow::Result<PathBuf>) {
    if let Err(error) = stop.await
        && !cap_recording::instant_recording::capture_stopped_after_failure(&error)
    {
        return (
            false,
            Err(error.context("Failed capture shutdown is unconfirmed; local files preserved")),
        );
    }
    if let Err(error) = persist_stopped() {
        return (
            true,
            Err(error.context(
                "Capture stopped, but stopped metadata could not be saved; local files preserved",
            )),
        );
    }
    (
        true,
        Err(anyhow!("Recording pipeline failed; local files preserved")),
    )
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) async fn finish_failed_instant(
    stop: impl Future<Output = anyhow::Result<()>>,
    project: PathBuf,
    metadata_lock: Option<Arc<Mutex<()>>>,
) -> (bool, anyhow::Result<PathBuf>) {
    let result = finish_failed_capture(stop, || {
        if let Some(lock) = &metadata_lock {
            mark_instant_recording_stopped(&project, lock)?;
        }
        Ok(())
    })
    .await;
    if !result.0 {
        preserve_unconfirmed_loss(project, metadata_lock).await;
    }
    result
}

async fn preserve_unconfirmed_loss(project: PathBuf, metadata_lock: Option<Arc<Mutex<()>>>) {
    let save = tokio::task::spawn_blocking(move || {
        use crate::instant_integrity::Loss;
        let Some(loss) = Loss::markers(&project).unwrap_or(Some(Loss::Unverified)) else {
            return Ok(());
        };
        match crate::upload::queue::record_capture_loss(&project, loss) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "Could not save recording warning in upload state")
            }
        }
        let lock = metadata_lock.unwrap_or_default();
        save_unconfirmed_upload_loss(&project, &lock, loss)
    });
    match tokio::time::timeout(std::time::Duration::from_millis(250), save).await {
        Ok(Ok(Ok(()))) => {}
        Ok(Ok(Err(error))) => tracing::warn!(%error, "Could not preserve the recording warning"),
        Ok(Err(error)) => tracing::warn!(%error, "Recording warning task failed"),
        Err(_) => tracing::warn!("Recording warning check is still running"),
    }
}

fn save_unconfirmed_upload_loss(
    project: &std::path::Path,
    lock: &Mutex<()>,
    loss: crate::instant_integrity::Loss,
) -> anyhow::Result<()> {
    use crate::instant_integrity::Loss;
    use cap_project::{InstantRecordingMeta, RecordingMeta, RecordingMetaInner, UploadMeta};

    with_instant_metadata_lock(lock, || {
        let mut meta = RecordingMeta::load_for_project(project)
            .map_err(|error| anyhow!("loading recording metadata: {error}"))?;
        anyhow::ensure!(
            matches!(
                meta.inner,
                RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { .. })
            ),
            "Recording state changed while preserving the warning"
        );
        let warning = Loss::merge(Loss::from_meta(&meta), Some(loss)).unwrap_or(loss);
        meta.sharing = None;
        meta.upload = Some(UploadMeta::Failed {
            error: warning.message().into(),
        });
        save_instant_metadata(&meta)?;
        #[cfg(unix)]
        std::fs::File::open(project)?.sync_all()?;
        Ok(())
    })
}

impl ActiveRecording {
    pub fn done_fut(&self) -> cap_recording::DoneFut {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => controller.done_fut(),
            Handle::Studio(handle) => handle.done_fut(),
            Handle::Instant(handle) => handle.done_fut(),
        }
    }

    /// The feeds this recording opened for itself at start, when the app's
    /// feed could not be locked.
    pub(crate) fn owned_microphone_actor(&self) -> Option<ActorRef<MicrophoneFeed>> {
        self._mic_feed.as_ref().map(|feed| feed.0.clone())
    }

    pub(crate) fn owned_camera_actor(&self) -> Option<ActorRef<CameraFeed>> {
        self._camera_feed.as_ref().map(|feed| feed.0.clone())
    }

    /// A switch moved the recording off its own start-up feed; it is no
    /// longer the one to reopen.
    pub(crate) fn release_owned_microphone(&mut self) {
        self._mic_feed = None;
        self._mic_errors = None;
    }

    pub(crate) fn release_owned_camera(&mut self) {
        self._camera_feed = None;
    }

    pub(crate) fn switched_microphone_actor(&self) -> Option<ActorRef<MicrophoneFeed>> {
        self.switched_microphone
            .lock()
            .unwrap()
            .as_ref()
            .map(|switched| switched._feed.0.clone())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn linux_camera_switch(&self) -> Option<LinuxInstantCameraSwitch> {
        self.camera_switch.clone()
    }

    pub(crate) fn studio_handle(&self) -> Option<studio_recording::ActorHandle> {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(_) => None,
            Handle::Studio(handle) => Some(handle.clone()),
            Handle::Instant(_) => None,
        }
    }

    pub(crate) fn microphone_switch(&self) -> Option<cap_recording::sources::MicrophoneSwitch> {
        self.microphone_switch.clone()
    }

    pub(crate) fn started_with_camera(&self) -> bool {
        self.started_with_camera
    }

    pub(crate) fn camera_only(&self) -> bool {
        self.camera_only
    }

    /// Keeps the feed a microphone switch moved the recording onto alive for
    /// as long as the recording, releasing the one it replaced.
    pub(crate) fn adopt_switched_microphone(&self, opened: OpenedMicrophone) {
        let previous = self
            .switched_microphone
            .lock()
            .unwrap()
            .replace(SwitchedMicrophone {
                _feed: opened.feed,
                _errors: opened.errors,
            });
        drop(previous);
    }

    /// Marks `at` in a Studio recording and returns the new marker count.
    /// Instant recordings have no editor timeline to put a marker on, so
    /// they take none.
    pub fn add_marker(&self, at: std::time::Instant) -> Option<usize> {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(_) => None,
            Handle::Studio(handle) => handle.add_marker(at),
            Handle::Instant(_) => None,
        }
    }

    pub fn marker_count(&self) -> usize {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => controller.marker_count(),
            Handle::Studio(handle) => handle.marker_count(),
            Handle::Instant(_) => 0,
        }
    }

    pub fn instant_share_url(&self) -> Option<&str> {
        self.instant_share_link.as_deref()
    }

    pub(crate) fn instant_video_id(&self) -> Option<&str> {
        self.instant_video_id.as_deref()
    }

    pub(crate) fn recording_limit(&self) -> Option<std::time::Duration> {
        self.recording_limit
    }

    /// Stop and finalize. Returns the project directory.
    ///
    /// Finalization mirrors the CLI's `finalize_completed`: studio projects get
    /// `RecoveryManager::remux_if_needed` (fragmented segments -> playable
    /// mp4s), instant projects get their DASH segments muxed into
    /// `content/output.mp4` plus a `recording-meta.json`/`project-config.json`
    /// pair so the library and share flows recognize the project.
    /// An owned future pausing the recording; `'static` so the session can
    /// spawn it on tokio without borrowing itself.
    pub fn pause_handle(
        &self,
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => Box::pin(controller.set_paused(true)),
            Handle::Studio(handle) => {
                let handle = handle.clone();
                Box::pin(async move { handle.pause().await })
            }
            Handle::Instant(handle) => {
                let handle = handle.clone();
                Box::pin(async move { handle.pause().await })
            }
        }
    }

    /// Owned resume future; see [`Self::pause_handle`].
    pub fn resume_handle(
        &self,
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>> {
        #[cfg(windows)]
        let icons = self.hidden_icons.clone();
        let resume = match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => return Box::pin(controller.set_paused(false)),
            Handle::Studio(handle) => {
                let handle = handle.clone();
                futures_util::future::Either::Left(async move { handle.resume().await })
            }
            Handle::Instant(handle) => {
                let handle = handle.clone();
                futures_util::future::Either::Right(async move { handle.resume().await })
            }
        };
        Box::pin(async move {
            #[cfg(windows)]
            if let Some(icons) = icons {
                icons.check_before_resume(&crate::desktop_icons::marker_path())?;
            }
            resume.await
        })
    }

    pub fn is_paused_handle(
        &self,
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<bool>> + Send>> {
        match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => {
                let controller = controller.clone();
                Box::pin(async move { Ok(controller.position().await?.paused) })
            }
            Handle::Studio(handle) => {
                let handle = handle.clone();
                Box::pin(async move { handle.is_paused().await })
            }
            Handle::Instant(handle) => {
                let handle = handle.clone();
                Box::pin(async move { handle.is_paused().await })
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn clean_studio_stop_handle(
        &self,
        progress: Option<StudioFinalizationPublisher>,
        camera_snapshot: Option<StudioCameraSnapshot>,
    ) -> Option<CaptureStopFuture> {
        let Handle::Studio(handle) = &self.handle else {
            return None;
        };
        let handle = handle.clone();
        Some(Box::pin(async move {
            let capture_target = handle.capture_target.clone();
            let result = finish_studio_after_join(handle.stop_with_report(), |completed| {
                if let Some(progress) = &progress {
                    progress.capture_stopped();
                }
                finalize_studio(completed, capture_target, progress.clone(), camera_snapshot)
            })
            .await;
            if let Some(progress) = progress {
                progress.complete(&result.1);
            }
            result
        }))
    }

    /// Marks a Windows Studio stop request at the moment it is made, so nothing
    /// captured after it is saved however late the stop reaches the capture.
    #[cfg(windows)]
    pub(crate) fn mark_stop_requested(&self) {
        if let Handle::Studio(handle) = &self.handle {
            handle.mark_stop_requested();
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn clean_studio_stop_handle(
        &self,
        progress: Option<StudioFinalizationPublisher>,
        camera_snapshot: Option<StudioCameraSnapshot>,
    ) -> Option<CaptureStopFuture> {
        #[cfg(target_os = "macos")]
        if let Some(controller) = self.controller() {
            return Some(host::stop(controller, &self.project_dir, false, progress));
        }
        let Handle::Studio(handle) = &self.handle else {
            return None;
        };
        let handle = handle.clone();
        #[cfg(windows)]
        let in_progress = self._in_progress.clone();
        #[cfg(windows)]
        let icons = self.hidden_icons.clone();
        Some(Box::pin(async move {
            let capture_target = handle.capture_target.clone();
            let outcome = handle.stop_with_outcome().await;
            #[cfg(windows)]
            if outcome.capture_stopped
                && let Some(icons) = icons
            {
                icons.release();
            }
            #[cfg(windows)]
            if let Some(finishing) = outcome.finishing.clone() {
                let result = finish_late_studio_stop(
                    finishing,
                    capture_target,
                    camera_snapshot,
                    in_progress,
                )
                .await;
                if let Some(progress) = progress {
                    progress.complete(&result.1);
                }
                return result;
            }
            let result = finish_after_capture_stop(
                async move {
                    (
                        outcome.capture_stopped,
                        outcome.result.map_err(anyhow::Error::msg),
                    )
                },
                |completed| {
                    if let Some(progress) = &progress {
                        progress.capture_stopped();
                    }
                    finalize_studio(completed, capture_target, progress.clone(), camera_snapshot)
                },
            )
            .await;
            if let Some(progress) = progress {
                progress.complete(&result.1);
            }
            result
        }))
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn discard_handle(&self) -> Option<CaptureStopFuture> {
        let Handle::Instant(handle) = &self.handle else {
            return self.studio_delete_handle();
        };
        let handle = handle.clone();
        let upload = self.instant_upload.clone();
        let directory = self.project_dir.clone();
        let in_progress = self._in_progress.clone();
        #[cfg(windows)]
        let icons = self.hidden_icons.clone();
        Some(Box::pin(async move {
            let _in_progress = in_progress;
            Self::finish_instant_discard(handle.cancel(), directory, upload.as_ref(), move || {
                #[cfg(windows)]
                if let Some(icons) = icons {
                    icons.release();
                }
            })
            .await
        }))
    }

    #[cfg(any(target_os = "macos", windows, test))]
    async fn finish_instant_discard(
        cancel: impl Future<Output = anyhow::Result<()>>,
        directory: PathBuf,
        upload: Option<&SharedInstantUpload>,
        on_capture_stopped: impl FnOnce(),
    ) -> (bool, anyhow::Result<PathBuf>) {
        let cancellation = cancel.await;
        let stopped = match &cancellation {
            Ok(()) => true,
            Err(error) => instant_recording::capture_stopped_after_failure(error),
        };
        if stopped {
            on_capture_stopped();
        }
        let result = Self::finish_discard(cancellation, &directory, upload, None, false).await;
        (stopped, result.map(|()| directory))
    }

    #[cfg(any(target_os = "macos", windows))]
    fn studio_delete_handle(&self) -> Option<CaptureStopFuture> {
        #[cfg(target_os = "macos")]
        if let Some(controller) = self.controller() {
            return Some(host::stop(controller, &self.project_dir, true, None));
        }
        let Handle::Studio(handle) = &self.handle else {
            return None;
        };
        let handle = handle.clone();
        let directory = self.project_dir.clone();
        Some(Box::pin(async move {
            let report = handle
                .stop_with_intent(studio_recording::StudioStopIntent::Discard)
                .await;
            if !report.accepted_intent || !report.stop_acknowledged {
                return (
                    false,
                    Err(anyhow!(
                        "Studio discard stop is unconfirmed; local files preserved"
                    )),
                );
            }
            if let Err(error) = report.result {
                return (true, Err(anyhow!(error)));
            }
            let output = directory.clone();
            let result = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(&directory))
                .await
                .context("Studio discard task failed")
                .and_then(|result| result.map_err(anyhow::Error::from));
            (true, result.map(|_| output))
        }))
    }

    #[cfg(target_os = "linux")]
    pub fn instant_lifecycle(&self) -> Option<instant_recording::InstantLifecycle> {
        match &self.handle {
            Handle::Instant(handle) => Some(handle.lifecycle()),
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn instant_stop_handle(
        &self,
        preserve_local: bool,
        failed: bool,
    ) -> Option<CaptureStopFuture> {
        let lifecycle = self.instant_lifecycle()?;
        let active = self.clone();
        let cancel = active.instant_cancellation();
        Some(owned_instant_operation(
            async move {
                if failed {
                    joined_instant_result(lifecycle, async move {
                        active.cancel_preserving().await?;
                        Err(anyhow!("Recording pipeline failed; local files preserved"))
                    })
                    .await
                } else {
                    joined_instant_result(lifecycle, active.stop(preserve_local, None)).await
                }
            },
            cancel,
        ))
    }

    #[cfg(target_os = "linux")]
    fn instant_cancellation(&self) -> impl Fn() + Send + 'static {
        let lifecycle = self.instant_lifecycle();
        let completion = self.instant_completion.clone();
        move || {
            if let Some(completion) = &completion {
                completion.deny();
            }
            if let Some(lifecycle) = &lifecycle {
                lifecycle.cancel();
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn instant_delete_handle(&self) -> Option<CaptureStopFuture> {
        let lifecycle = self.instant_lifecycle()?;
        let active = self.clone();
        let directory = self.project_dir.clone();
        let cancel = active.instant_cancellation();
        Some(owned_instant_operation(
            async move {
                joined_instant_result(lifecycle, async move {
                    active.cancel_and_delete().await?;
                    Ok(directory)
                })
                .await
            },
            cancel,
        ))
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn failed_stop_handle(&self) -> CaptureStopFuture {
        let stop: futures_util::future::BoxFuture<'static, anyhow::Result<()>> = match &self.handle
        {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => {
                return host::stop(controller, &self.project_dir, false, None);
            }
            Handle::Studio(handle) => {
                let handle = handle.clone();
                #[cfg(windows)]
                let in_progress = self._in_progress.clone();
                return Box::pin(async move {
                    let outcome = handle.stop_with_outcome().await;
                    #[cfg(windows)]
                    let outcome = match wait_for_studio_finish(outcome).await {
                        Ok(outcome) => outcome,
                        Err(finishing) => {
                            finish_studio_in_background(finishing, in_progress);
                            return (
                                true,
                                Err(anyhow!("Recording pipeline failed; local files preserved")),
                            );
                        }
                    };
                    (
                        outcome.capture_stopped,
                        outcome.result.map_err(anyhow::Error::msg).and_then(|_| {
                            Err(anyhow!("Recording pipeline failed; local files preserved"))
                        }),
                    )
                });
            }
            Handle::Instant(handle) => {
                let handle = handle.clone();
                #[cfg(windows)]
                {
                    Box::pin(async move { handle.cancel().await })
                }
                #[cfg(target_os = "macos")]
                {
                    Box::pin(async move { handle.stop().await.map(|_| ()) })
                }
            }
        };
        let upload = self.instant_upload.clone();
        let directory = self.project_dir.clone();
        Box::pin(async move {
            let mut upload_guard = match &upload {
                Some(upload) => Some(upload.lock().await),
                None => None,
            };
            let mut upload = upload_guard.as_deref_mut().and_then(Option::as_mut);
            if let Some(upload) = upload.as_mut() {
                upload.abort_segments().await;
            }
            let lock = upload.as_ref().map(|upload| upload.shared_metadata_lock());
            finish_failed_instant(stop, directory, lock).await
        })
    }

    #[cfg(target_os = "linux")]
    pub(crate) async fn cancel_preserving(self) -> anyhow::Result<()> {
        if let Some(gate) = &self.start_gate {
            gate.arm();
        }
        if let Some(completion) = &self.instant_completion {
            completion.deny();
        }
        let _operation = self.instant_operation.lock().await;
        if let Handle::Studio(handle) = &self.handle {
            return handle.cancel().await;
        }
        let lifecycle = self
            .instant_lifecycle()
            .context("Instant lifecycle missing")?;
        let Handle::Instant(handle) = &self.handle else {
            unreachable!()
        };
        let (joined, result) = joined_instant_result(lifecycle, handle.cancel()).await;
        if let Some(upload) = &self.instant_upload
            && let Some(upload) = upload.lock().await.as_mut()
        {
            upload.abort_segments().await;
            return persist_preserved_instant_stop(
                &self.project_dir,
                Some(upload.metadata_lock()),
                joined,
                result,
            );
        }
        persist_preserved_instant_stop(&self.project_dir, None, joined, result)
    }

    /// Cancel without finalizing and delete the project directory -- the
    /// delete and restart flows. Deleting a directory this app just created is
    /// app behavior, same as the Tauri delete button.
    #[cfg(not(any(target_os = "macos", windows)))]
    pub async fn cancel_and_delete(self) -> anyhow::Result<()> {
        self.cancel_and_delete_with_query(None, false).await
    }

    /// `cancel_and_delete` for a start that was superseded before it began,
    /// telling the server why its Instant video is deleted. On Linux a start
    /// that wrote media by the time capture stopped keeps it, as after a crash.
    pub(crate) async fn discard_cancelled_start(self) -> anyhow::Result<()> {
        #[cfg(target_os = "linux")]
        if let Handle::Studio(handle) = &self.handle {
            let (Some(gate), Some(original)) = (&self.start_gate, &self.countdown_project) else {
                return self.cancel_preserving().await;
            };
            gate.hold_failsafe();
            let report = handle
                .stop_with_intent(studio_recording::StudioStopIntent::Discard)
                .await;
            anyhow::ensure!(
                report.accepted_intent
                    && report.quiescence == studio_recording::StudioQuiescence::Joined,
                "Studio countdown cancellation is unconfirmed"
            );
            if gate.is_armed() {
                return report.result.map(|_| ()).map_err(anyhow::Error::msg);
            }
            let project = self.project_dir.clone();
            let original = original.clone();
            drop(self);
            return tokio::task::spawn_blocking(move || {
                crate::library::delete_cancelled_countdown(&project, &original)
                    .map_err(anyhow::Error::msg)
            })
            .await?;
        }
        let query = crate::upload::instant_cleanup::delete_query(
            crate::upload::instant_cleanup::CleanupReason::StartCancelled,
            None,
        );
        self.cancel_and_delete_with_query(query, true).await
    }

    async fn cancel_and_delete_with_query(
        self,
        query: Option<String>,
        superseded: bool,
    ) -> anyhow::Result<()> {
        if let Some(gate) = &self.start_gate {
            gate.arm();
        }
        #[cfg(target_os = "linux")]
        if let Some(completion) = &self.instant_completion {
            completion.deny();
        }
        #[cfg(target_os = "linux")]
        let _operation = self.instant_operation.lock().await;
        let result = match &self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => return controller.finish(true).await.1.map(|_| ()),
            Handle::Studio(handle) => {
                #[cfg(any(target_os = "macos", windows))]
                {
                    let report = handle
                        .stop_with_intent(studio_recording::StudioStopIntent::Discard)
                        .await;
                    if !report.accepted_intent || !report.stop_acknowledged {
                        return Err(anyhow!(
                            "Studio discard is unconfirmed; local files preserved"
                        ));
                    }
                    report.result.map(|_| ()).map_err(anyhow::Error::msg)
                }
                #[cfg(not(any(target_os = "macos", windows)))]
                handle.cancel().await
            }
            Handle::Instant(handle) => {
                #[cfg(target_os = "linux")]
                {
                    let (joined, result) =
                        joined_instant_result(handle.lifecycle(), handle.cancel()).await;
                    if joined {
                        result
                    } else {
                        Err(anyhow!(
                            "Instant capture cleanup is unconfirmed; local files preserved"
                        ))
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    handle.cancel().await
                }
            }
        };
        #[cfg(windows)]
        drop(self.hidden_icons);
        let guarded = superseded && matches!(self.handle, Handle::Instant(_));
        Self::finish_discard(
            result,
            &self.project_dir,
            self.instant_upload.as_ref(),
            query,
            guarded,
        )
        .await
    }

    async fn finish_discard(
        result: anyhow::Result<()>,
        project: &std::path::Path,
        upload_slot: Option<&SharedInstantUpload>,
        query: Option<String>,
        guarded: bool,
    ) -> anyhow::Result<()> {
        if let Err(error) = result {
            if let Some(upload) = upload_slot
                && let Some(upload) = upload.lock().await.as_mut()
            {
                upload.abort_segments().await;
            }
            return Err(error);
        }
        #[cfg(target_os = "linux")]
        if guarded && crate::upload::instant_cleanup::project_holds_media(project) {
            let mut upload = match upload_slot {
                Some(upload) => Some(upload.lock().await),
                None => None,
            };
            let upload = upload.as_deref_mut().and_then(Option::as_mut);
            if let Some(upload) = upload {
                upload.abort_segments().await;
                return persist_preserved_instant_stop(
                    project,
                    Some(upload.metadata_lock()),
                    true,
                    Ok(()),
                );
            }
            return persist_preserved_instant_stop(project, None, true, Ok(()));
        }
        let mut upload = match upload_slot {
            Some(upload) => upload.lock().await.take(),
            None => None,
        };
        let remote_result = if let Some(upload) = upload.as_mut() {
            upload
                .cancel(query.as_deref(), guarded.then_some(project))
                .await
        } else {
            Ok(())
        };
        remote_result.map_err(anyhow::Error::msg)?;
        tokio::task::spawn_blocking({
            let dir = project.to_path_buf();
            move || {
                if guarded {
                    crate::upload::require_project_uploadable(&dir)
                        .map_err(std::io::Error::other)?;
                    #[cfg(target_os = "linux")]
                    if crate::upload::instant_cleanup::project_holds_media(&dir) {
                        return Err(std::io::Error::other(
                            "Recorded media retained after cancellation",
                        ));
                    }
                }
                std::fs::remove_dir_all(&dir)
            }
        })
        .await
        .context("delete task")?
        .with_context(|| format!("deleting {}", project.display()))?;
        Ok(())
    }

    pub(crate) async fn stop(
        self,
        preserve_local: bool,
        camera_snapshot: Option<StudioCameraSnapshot>,
    ) -> anyhow::Result<PathBuf> {
        #[cfg(target_os = "linux")]
        let _operation = self.instant_operation.lock().await;
        let mut upload_guard = match self.instant_upload.as_ref() {
            Some(upload) => Some(upload.lock().await),
            None => None,
        };
        let mut instant_upload = upload_guard.as_deref_mut().and_then(Option::as_mut);
        match self.handle {
            #[cfg(target_os = "macos")]
            Handle::Hosted(controller) => {
                host::stop(&controller, &self.project_dir, false, None)
                    .await
                    .1
            }
            Handle::Studio(handle) => {
                let capture_target = handle.capture_target.clone();
                let completed = handle.stop().await?;
                finalize_studio(completed, capture_target, None, camera_snapshot).await
            }
            Handle::Instant(handle) => {
                let mut stopped_or_joined = false;
                let result = async {
                    let upload_speed = instant_upload
                        .as_ref()
                        .and_then(|upload| upload.upload_speed_at_stop());
                    #[cfg(target_os = "linux")]
                    let stopped = {
                        let (joined, result) = joined_instant_result(handle.lifecycle(), handle.stop()).await;
                        anyhow::ensure!(joined, "Instant capture cleanup is unconfirmed; local files preserved");
                        result
                    };
                    #[cfg(not(target_os = "linux"))]
                    let stopped = handle.stop().await;
                    #[cfg(windows)]
                    drop(self.hidden_icons);
                    #[cfg(not(target_os = "linux"))]
                    let stopped = match stopped {
                        Err(error) if !instant_recording::capture_stopped_after_failure(&error) => return Err(error),
                        result => result,
                    };
                    stopped_or_joined = true;
                    let metadata_result = match instant_upload.as_ref() {
                        Some(upload) => {
                            let project = self.project_dir.clone();
                            let lock = upload.shared_metadata_lock();
                            let record = tokio::task::spawn_blocking(move || mark_instant_recording_stopped(&project, &lock));
                            if stopped.is_err() {
                                match tokio::time::timeout(std::time::Duration::from_millis(250), record).await {
                                    Ok(result) => result.context("stopped metadata task").and_then(|result| result),
                                    Err(_) => Err(anyhow!("Stopped metadata is still being saved")),
                                }
                            } else {
                                record.await.context("stopped metadata task")?
                            }
                        }
                        None => Err(anyhow!("instant recording has no upload session")),
                    };
                    if let Err(error) = &metadata_result {
                        tracing::warn!(%error, "Could not mark the instant recording as stopped");
                    }
                    let mut completed = stopped?;
                    metadata_result?;
                    let project_path = completed.project_path.clone();
                    cap_recording::instant_video::ensure_finished(&project_path.join("content"))
                        .map_err(anyhow::Error::msg)?;
                    let upload = instant_upload
                        .as_mut()
                        .ok_or_else(|| anyhow!("instant recording has no upload session"))?;

                    let display_dir = project_path.join("content/display");
                    let audio_dir = project_path.join("content/audio");
                    let output_path = project_path.join("content/output.mp4");
                    let completion = completed.clean_completion.take();
                    if display_dir.is_dir() {
                        let muxed = output_path.clone();
                        let project_path = project_path.clone();
                        tokio::task::spawn_blocking(move || {
                            ensure_finalization_storage(
                                &project_path,
                                cap_utils::disk_space::FinalizationKind::Instant,
                            )?;
                            match completion {
                                Some(completion) => cap_recording::recovery::RecoveryManager::finalize_completed_instant_output(
                                    &display_dir,
                                    &audio_dir,
                                    &muxed,
                                    completion,
                                ),
                                None => cap_recording::recovery::RecoveryManager::finalize_instant_output(
                                    &display_dir,
                                    &audio_dir,
                                    &muxed,
                                ),
                            }
                            .map_err(anyhow::Error::from)
                        })
                        .await
                        .context("instant finalize task")?
                        .context("instant finalize")?;
                    } else if !output_path.is_file() {
                        return Err(anyhow!("instant recording has no finalized output"));
                    }

                    persist_instant_meta(&completed, upload.video(), upload.metadata_lock())?;

                    // The Tauri app builds the instant thumbnail by concatenating
                    // `content/display`'s init segment with the first media
                    // segment (`create_screenshot_source_from_segments`); by this
                    // point `finalize_instant_output` has already muxed the whole
                    // thing into `content/output.mp4`, which is the same first
                    // frame without the temporary file. The blur bridge is *not*
                    // applied here: `project_config_from_recording` is the studio
                    // arm of `handle_recording_finish` only.
                    let project_path = completed.project_path.clone();
                    tokio::task::spawn_blocking(move || {
                        write_bundle_thumbnail(&project_path, &output_path);
                    })
                    .await
                    .context("instant thumbnail task")?;

                    crate::instant_integrity::require_finished(&completed.project_path.join("content"))
                        .map_err(anyhow::Error::msg)?;
                    if !preserve_local
                        && let Some(size) = completed.screen_output_size
                        && let Some(reading) = upload_speed
                    {
                        upload.remember_upload_speed(size, reading);
                    }
                    Ok(completed.project_path)
                }
                .await;
                if result.is_err() && !stopped_or_joined {
                    let lock = instant_upload
                        .as_ref()
                        .map(|upload| upload.shared_metadata_lock());
                    if let Some(upload) = instant_upload.as_mut() {
                        upload.abort_segments().await;
                    }
                    preserve_unconfirmed_loss(self.project_dir.clone(), lock).await;
                } else if let Err(error) = &result
                    && let Some(upload) = instant_upload.as_mut()
                {
                    let project = self.project_dir.clone();
                    let lock = upload.shared_metadata_lock();
                    let reported = error.chain().find_map(|cause| {
                        crate::instant_integrity::Loss::from_message(&cause.to_string())
                    });
                    let save = tokio::task::spawn_blocking(move || {
                        if let Err(error) = preserve_instant_loss(&project, &lock, reported) {
                            tracing::warn!(%error, "Could not persist local recording warning");
                        }
                    });
                    upload.abort_segments().await;
                    if tokio::time::timeout(std::time::Duration::from_millis(250), save)
                        .await
                        .is_err()
                    {
                        tracing::warn!("Local recording warning check is still running");
                    }
                }
                if let Ok(project) = &result
                    && let Some(upload) = upload_guard.as_deref_mut().and_then(Option::take)
                    && let Err(error) =
                        crate::upload::queue::enqueue(project.clone(), upload, preserve_local).await
                {
                    tracing::warn!(path = %project.display(), %error, "Local recording saved; upload needs attention");
                }
                let project = result?;
                crate::instant_integrity::require_finished(&project.join("content"))
                    .map_err(anyhow::Error::msg)?;
                Ok(project)
            }
        }
    }
}

fn with_instant_metadata_lock<T>(
    metadata_lock: &Mutex<()>,
    update: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _guard = metadata_lock
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    update()
}

pub(crate) fn save_instant_metadata(meta: &cap_project::RecordingMeta) -> anyhow::Result<()> {
    let contents = serde_json::to_vec_pretty(meta)?;
    let complete = matches!(
        meta.inner,
        cap_project::RecordingMetaInner::Instant(
            cap_project::InstantRecordingMeta::Complete { .. }
        )
    );
    write_instant_metadata(
        &meta.project_path,
        |file| file.write_all(&contents),
        || {
            if complete {
                let prior = cap_project::RecordingMeta::load_for_project(&meta.project_path)
                    .map_err(|error| std::io::Error::other(error.to_string()))?;
                if let Some(loss) = crate::instant_integrity::Loss::from_meta(&prior) {
                    return Err(std::io::Error::other(loss.message()));
                }
                crate::upload::require_recording_uploadable(&meta.project_path, meta)
                    .map_err(std::io::Error::other)?;
            }
            Ok(())
        },
    )
}

fn write_instant_metadata(
    project_path: &std::path::Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
    before_rename: impl FnOnce() -> std::io::Result<()>,
) -> anyhow::Result<()> {
    let temporary = project_path.join(format!(
        ".recording-meta-{}.tmp",
        crate::store::new_uuid_v4()
    ));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| {
        write(&mut file)?;
        file.sync_all()?;
        drop(file);
        before_rename()?;
        std::fs::rename(&temporary, project_path.join("recording-meta.json"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.context("saving instant recording metadata")
}

#[cfg(target_os = "linux")]
fn persist_preserved_instant_stop(
    project_path: &std::path::Path,
    metadata_lock: Option<&Mutex<()>>,
    joined: bool,
    capture_result: anyhow::Result<()>,
) -> anyhow::Result<()> {
    if !joined {
        return capture_result;
    }
    let metadata_result = metadata_lock
        .context("instant recording has no upload session")
        .and_then(|lock| mark_instant_recording_stopped(project_path, lock));
    if let Err(error) = &metadata_result {
        tracing::warn!(%error, "Could not mark the preserved instant recording as stopped");
    }
    capture_result.and(metadata_result)
}

fn save_instant_loss(
    meta: &mut cap_project::RecordingMeta,
    loss: crate::instant_integrity::Loss,
) -> anyhow::Result<()> {
    let error = loss.message();
    meta.inner =
        cap_project::RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Failed {
            error: error.into(),
        });
    meta.sharing = None;
    let metadata = save_instant_metadata(meta);
    if let Err(error) = crate::upload::queue::record_failure(&meta.project_path, error) {
        tracing::warn!(%error, "Could not save recording warning in upload state");
    }
    metadata
}

fn preserve_instant_loss(
    project: &std::path::Path,
    lock: &Mutex<()>,
    reported: Option<crate::instant_integrity::Loss>,
) -> anyhow::Result<()> {
    use crate::instant_integrity::Loss;
    with_instant_metadata_lock(lock, || {
        let mut meta = match cap_project::RecordingMeta::load_for_project(project) {
            Ok(meta) => meta,
            Err(error) => {
                if let Some(loss) = Loss::merge(
                    reported,
                    Loss::markers(project).unwrap_or(Some(Loss::Unverified)),
                ) {
                    crate::upload::queue::record_failure(project, loss.message())
                        .map_err(anyhow::Error::msg)?;
                }
                return Err(anyhow!("loading recording metadata: {error}"));
            }
        };
        if let Some(loss) = Loss::merge(reported, Loss::for_recovery(project, &meta)) {
            save_instant_loss(&mut meta, loss)?;
        }
        Ok(())
    })
}

fn mark_instant_recording_stopped(
    project_path: &std::path::Path,
    metadata_lock: &Mutex<()>,
) -> anyhow::Result<()> {
    with_instant_metadata_lock(metadata_lock, || {
        let mut meta = cap_project::RecordingMeta::load_for_project(project_path)
            .map_err(|error| anyhow!("loading recording metadata: {error}"))?;
        if let Some(loss) = crate::instant_integrity::Loss::for_recovery(project_path, &meta) {
            return save_instant_loss(&mut meta, loss);
        }
        if matches!(
            meta.inner,
            cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { .. }
            )
        ) {
            meta.inner = cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { recording: false },
            );
            save_instant_metadata(&meta)?;
        }
        Ok(())
    })
}

pub fn available_recording_storage() -> std::io::Result<cap_utils::disk_space::RecordingStorage> {
    Ok(cap_utils::disk_space::RecordingStorage {
        available_bytes: cap_utils::disk_space::free_bytes_for_path(&recordings_dir())?,
        recording_bytes: 0,
        finalization_copies: 3,
    })
}

pub(crate) fn ensure_finalization_storage(
    project_path: &std::path::Path,
    kind: cap_utils::disk_space::FinalizationKind,
) -> anyhow::Result<()> {
    finalization_storage_verdict(
        project_path,
        cap_utils::disk_space::recording_storage(project_path, kind),
    )
}

fn finalization_storage_verdict(
    project_path: &std::path::Path,
    storage: std::io::Result<cap_utils::disk_space::RecordingStorage>,
) -> anyhow::Result<()> {
    let storage = match storage {
        Ok(storage) => storage,
        // A check that could not run says nothing about the drive. Refusing
        // here left a captured recording unsaved and blocked its recovery the
        // same way, while the save stages its output beside the capture and
        // reports a full drive itself, so only a measured shortage refuses.
        Err(error) => {
            tracing::warn!(
                path = %project_path.display(),
                %error,
                "Could not check storage before saving the recording; saving without the check"
            );
            return Ok(());
        }
    };
    if !storage.can_finalize() {
        tracing::warn!(
            available_bytes = storage.available_bytes,
            recording_bytes = storage.recording_bytes,
            finalization_bytes = storage.finalization_bytes(),
            "Not enough storage to save the recording; keeping its files"
        );
        return Err(anyhow!(
            "Low storage. Your recording files are preserved at {}. Free up space, then recover the recording in Cap.",
            project_path.display()
        ));
    }
    Ok(())
}

pub fn recover_instant_recording(project_path: &std::path::Path) -> anyhow::Result<PathBuf> {
    use cap_project::{InstantRecordingMeta, RecordingMeta, RecordingMetaInner, UploadMeta};

    let mut meta = RecordingMeta::load_for_project(project_path)
        .map_err(|error| anyhow!("loading recording metadata: {error}"))?;
    let failure = crate::instant_integrity::Loss::salvage_reason(&meta);
    if failure.is_none()
        && !matches!(
            meta.inner,
            RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { .. })
        )
    {
        return Err(anyhow!(
            "This instant recording is not waiting to be saved."
        ));
    }
    ensure_finalization_storage(
        project_path,
        cap_utils::disk_space::FinalizationKind::Instant,
    )?;
    let output = project_path.join("content/output.mp4");
    cap_recording::instant_video::ensure_finished(&project_path.join("content"))
        .map_err(anyhow::Error::msg)?;
    if let Some(reason) = failure {
        RecoveryManager::salvage_instant_output(
            &project_path.join("content/display"),
            &project_path.join("content/audio"),
            &output,
            reason,
        )?;
        return Ok(project_path.to_path_buf());
    }
    cap_recording::recovery::RecoveryManager::finalize_instant_output(
        &project_path.join("content/display"),
        &project_path.join("content/audio"),
        &output,
    )?;
    let input = ffmpeg::format::input(&output)?;
    let video = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| anyhow!("The recovered recording has no video track."))?;
    let fps = f64::from(video.avg_frame_rate());
    if !fps.is_finite() || fps <= 0.0 {
        return Err(anyhow!(
            "The recovered recording has an invalid frame rate."
        ));
    }
    let sample_rate = input
        .streams()
        .best(ffmpeg::media::Type::Audio)
        .map(|audio| {
            ffmpeg::codec::context::Context::from_parameters(audio.parameters())
                .and_then(|context| context.decoder().audio())
                .map(|decoder| decoder.rate())
        })
        .transpose()?;
    cap_recording::instant_video::ensure_finished(&project_path.join("content"))
        .map_err(anyhow::Error::msg)?;
    let loss = crate::instant_integrity::Loss::for_recovery(project_path, &meta);
    if loss.is_none() && matches!(meta.upload, Some(UploadMeta::SegmentUpload { .. })) {
        seal_recovered_instant_tracks(project_path);
    }
    let recovered = match crate::instant_integrity::Loss::merge(
        crate::instant_integrity::Loss::for_recovery(project_path, &meta),
        loss,
    ) {
        Some(loss) => InstantRecordingMeta::Failed {
            error: loss.message().into(),
        },
        None => InstantRecordingMeta::Complete {
            fps: fps.round() as u32,
            sample_rate,
        },
    };
    meta.inner = RecordingMetaInner::Instant(recovered);
    save_instant_metadata(&meta)?;
    write_bundle_thumbnail(project_path, &output);
    Ok(project_path.to_path_buf())
}

/// Seals the tracks of a recovered Instant recording so the upload queue can
/// send what the crash left: the crash leaves each manifest unfinished, and the
/// upload resume only accepts finished ones. Recovery stands if sealing fails;
/// the recording is saved locally either way, and its upload then fails as it
/// did before sealing existed.
///
/// Sealing adopts the finished segments the manifest never listed, as
/// recovery does, but stops at the first damaged or missing one, so after
/// damage the recovered `output.mp4` may hold more than the sealed tracks. Whenever
/// sealing sets any media aside, or fails, the local recording is kept after
/// its upload verifies, so it is never the only complete copy that gets
/// deleted.
pub(crate) fn seal_recovered_instant_tracks(project_path: &std::path::Path) {
    use cap_enc_ffmpeg::segmented_stream::SegmentMediaType;
    let mut omitted = false;
    for (track, media_type) in [
        ("display", SegmentMediaType::Video),
        ("audio", SegmentMediaType::Audio),
    ] {
        let directory = project_path.join("content").join(track);
        if !directory.join("manifest.json").exists() {
            continue;
        }
        match cap_recording::upload_resume::seal_interrupted_track(&directory, media_type) {
            Ok(segments) => tracing::info!(track, segments, "Sealed a recovered Instant track"),
            Err(error) => {
                omitted = true;
                tracing::warn!(track, %error, "Could not seal a recovered Instant track")
            }
        }
        omitted |= std::fs::read_dir(&directory).map_or(true, |entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().ends_with(".unsealed"))
        });
    }
    if omitted && let Err(error) = crate::upload::queue::record_preserve_local(project_path) {
        tracing::warn!(%error, "Could not keep a recovered recording after its upload");
    }
}

/// The first segment's display track, which is what
/// `handle_recording_finish` hands `create_screenshot`
/// (`apps/desktop/src-tauri/src/recording.rs:3415-3429`).
///
/// Read back off disk rather than from the handle's `CompletedRecording`,
/// because the remux is what decides where that track lives: until
/// `remux_if_needed` runs, the meta points at the fragmented
/// `.../segment-0/display` *directory*, and afterwards at the muxed
/// `display.mp4` beside it. The Tauri app has the same ordering, and uses its
/// `updated_studio_meta` for the same reason.
fn studio_display_path(project_path: &std::path::Path) -> Option<PathBuf> {
    use cap_project::{RecordingMeta, StudioRecordingMeta};

    let meta = RecordingMeta::load_for_project(project_path).ok()?;
    let path = match meta.studio_meta()? {
        StudioRecordingMeta::SingleSegment { segment } => {
            segment.display.path.to_path(project_path)
        }
        StudioRecordingMeta::MultipleSegments { inner } => inner
            .segments
            .first()
            .map(|segment| segment.display.path.to_path(project_path))?,
    };
    path.is_file().then_some(path)
}

static STUDIO_THUMBNAIL_WRITES: Mutex<()> = Mutex::new(());

/// Deleting a recording waits for a Studio stop thumbnail being written, which
/// checks its bundle still exists under the same lock, so the two can neither
/// race nor leave a deleted bundle half recreated.
pub(crate) fn hold_studio_thumbnail_writes() -> Option<std::sync::MutexGuard<'static, ()>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match STUDIO_THUMBNAIL_WRITES.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(std::sync::TryLockError::WouldBlock) => return None,
        }
    }
}

static PENDING_STUDIO_THUMBNAILS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// A Studio stop returns before its thumbnail is written: quit waits while one
/// is pending, and the library views that scanned on the way to idle rescan
/// once it lands.
struct PendingStudioThumbnail;

impl PendingStudioThumbnail {
    fn new() -> Self {
        PENDING_STUDIO_THUMBNAILS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }
}

impl Drop for PendingStudioThumbnail {
    fn drop(&mut self) {
        PENDING_STUDIO_THUMBNAILS.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        let _ = studio_thumbnail_channel().0.send(());
    }
}

fn studio_thumbnail_channel() -> &'static (flume::Sender<()>, flume::Receiver<()>) {
    static CHANNEL: std::sync::OnceLock<(flume::Sender<()>, flume::Receiver<()>)> =
        std::sync::OnceLock::new();
    CHANNEL.get_or_init(flume::unbounded)
}

pub(crate) fn studio_thumbnail_events() -> flume::Receiver<()> {
    studio_thumbnail_channel().1.clone()
}

pub(crate) fn studio_thumbnails_pending() -> bool {
    PENDING_STUDIO_THUMBNAILS.load(std::sync::atomic::Ordering::Acquire) > 0
}

/// Write `<bundle>/screenshots/display.jpg` -- the file both apps' Recents
/// cards draw. `cap-recording` does not produce it, so without this a project
/// recorded here would show the icon fallback forever, including in the
/// shipping app.
fn write_bundle_thumbnail(project_dir: &std::path::Path, source_video: &std::path::Path) {
    let audio_only = cap_project::RecordingMeta::load_for_project(project_dir)
        .ok()
        .and_then(|meta| {
            meta.studio_meta()
                .map(cap_project::StudioRecordingMeta::is_audio_only)
        })
        .unwrap_or(false);
    if audio_only {
        return;
    }
    let output = crate::library::bundle_thumbnail_path(project_dir);
    match crate::library::create_screenshot(source_video, &output, None) {
        Ok(()) => tracing::info!(path = %output.display(), "wrote recording thumbnail"),
        Err(error) => tracing::warn!(
            source = %source_video.display(),
            "could not write the recording thumbnail: {error}"
        ),
    }
}

pub(crate) fn preparing_presentation(
    project: &cap_project::ProjectConfiguration,
    camera_snapshot: Option<StudioCameraSnapshot>,
    camera_recorded: bool,
    camera_picture: Option<String>,
) -> Result<cap_project::ProjectConfiguration, String> {
    let camera_recorded = camera_recorded || camera_picture.is_some();
    let library = serde_json::from_value(serde_json::Value::Object(crate::store::store_section(
        "animated_gradients",
    )))
    .map_err(|error| format!("Preparing appearance preferences did not parse: {error}"))?;
    let mut config = preparing_presentation_for(
        project,
        if camera_picture.is_some() {
            crate::store::BlurMode::Off
        } else {
            camera_snapshot.map_or_else(current_camera_blur, |snapshot| snapshot.blur)
        },
        &library,
        &crate::presets::PresetsStore::load(),
    )?;
    if crate::store::studio_sound_by_default() {
        config.audio.improve = true;
        config.audio.isolation = crate::store::studio_sound_isolation();
    }
    if let Some(shape) = recorded_camera_shape(camera_recorded, camera_snapshot) {
        apply_preview_shape(&mut config.camera, shape);
    }
    if let Some(placement) = camera_snapshot.and_then(|snapshot| snapshot.placement) {
        placement.apply(&mut config.camera);
    }
    if camera_picture.is_some() {
        config.camera_picture = camera_picture;
    }
    Ok(config)
}

/// Where a Studio recording keeps the picture it was made with, relative to
/// the project. Copied in as the recording starts, so the preparing editor
/// and finalize both find it.
pub(crate) const STUDIO_CAMERA_PICTURE: &str = "content/images/camera-picture.jpg";

#[cfg(target_os = "linux")]
fn linux_camera_picture(
    path: &std::path::Path,
) -> anyhow::Result<instant_recording::LinuxCameraPicture> {
    let image = image::open(path)
        .with_context(|| format!("Could not open the camera picture {}", path.display()))?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Ok(instant_recording::LinuxCameraPicture {
        width,
        height,
        rgba: image.into_raw().into(),
    })
}

pub(crate) fn studio_camera_picture(
    project: &std::path::Path,
    camera_recorded: bool,
) -> Option<String> {
    (!camera_recorded && project.join(STUDIO_CAMERA_PICTURE).is_file())
        .then(|| STUDIO_CAMERA_PICTURE.to_string())
}

fn set_project_camera_picture(project_dir: &std::path::Path, picture: &str) -> bool {
    let path = project_dir.join("project-config.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    let Ok(serde_json::Value::Object(mut config)) = serde_json::from_slice(&bytes) else {
        return false;
    };
    config.insert(
        "cameraPicture".into(),
        serde_json::Value::String(picture.to_string()),
    );
    let Ok(serialized) = serde_json::to_vec_pretty(&serde_json::Value::Object(config)) else {
        return false;
    };
    let temp = path.with_extension("gpui-tmp");
    if std::fs::write(&temp, serialized).is_err() {
        return false;
    }
    if std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    true
}

fn preparing_presentation_for(
    project: &cap_project::ProjectConfiguration,
    blur: crate::store::BlurMode,
    library: &cap_project::AnimatedGradientLibrary,
    presets: &crate::presets::PresetsStore,
) -> Result<cap_project::ProjectConfiguration, String> {
    if blur != crate::store::BlurMode::Off {
        return Err("Camera blur requires ordinary editor loading".into());
    }
    let preset = presets.apply_default(project);
    if preset.is_none() && library.selected && library.last_used.is_some() {
        return Err("Animated-gradient preferences require ordinary editor loading".into());
    }
    let mut project = preset.unwrap_or_else(|| project.clone());
    // Finalization replaces any saved blur with the live toggle, which is off here.
    project.camera.background_blur = cap_project::BackgroundBlurConfig::default();
    Ok(project)
}

/// Style a new recording with the default preset, as the Tauri app's
/// `project_config_from_recording` did. The file was just written by
/// `cap-recording` with this build's types, so a typed round trip drops nothing.
fn apply_default_preset_to_project_config(
    project_dir: &std::path::Path,
    presets: &crate::presets::PresetsStore,
) -> bool {
    if presets.default.is_none() {
        return false;
    }
    let project = match cap_project::ProjectConfiguration::load(project_dir) {
        Ok(project) => project,
        Err(error) => {
            tracing::warn!(path = %project_dir.display(), "could not read new project config: {error}");
            return false;
        }
    };
    let Some(project) = presets.apply_default(&project) else {
        return false;
    };
    if let Err(error) = project.write(project_dir) {
        tracing::warn!(path = %project_dir.display(), "could not apply the default preset: {error}");
        return false;
    }
    true
}

/// The camera preview bubble's current blur mode.
///
/// `handle_recording_finish` reads the *live* preview state
/// (`camera_preview_manager.get_state()`), not a value captured at start, so a
/// toggle made mid-recording is the one that lands in the project. The bubble
/// here persists every cycle to `gpui-state.json`, so reading it back is the
/// same "whatever the toggle says now" semantics.
fn current_camera_blur() -> crate::store::BlurMode {
    crate::store::load()
        .camera_window
        .map(|state| state.background_blur)
        .unwrap_or_default()
}

fn current_camera_shape() -> crate::store::CameraShape {
    crate::store::load()
        .camera_window
        .map(|state| state.shape)
        .unwrap_or_default()
}

/// The bubble's shape for a recording with a camera track. Without a snapshot
/// (the bubble was closed while the camera kept recording) the saved shape is
/// used, the same fallback blur takes.
fn recorded_camera_shape(
    camera_recorded: bool,
    camera_snapshot: Option<StudioCameraSnapshot>,
) -> Option<crate::store::CameraShape> {
    recorded_camera_shape_with(camera_recorded, camera_snapshot, current_camera_shape)
}

fn recorded_camera_shape_with(
    camera_recorded: bool,
    camera_snapshot: Option<StudioCameraSnapshot>,
    saved: impl FnOnce() -> crate::store::CameraShape,
) -> Option<crate::store::CameraShape> {
    camera_recorded.then(|| camera_snapshot.map_or_else(saved, |snapshot| snapshot.shape))
}

/// The Tauri app's `apply_recording_camera_preview_state`: the bubble's shape
/// becomes the recorded camera's shape, so a round preview records round.
fn preview_shape_settings(
    shape: crate::store::CameraShape,
) -> (
    cap_project::CameraShape,
    f32,
    Option<cap_project::CornerStyle>,
) {
    match shape {
        crate::store::CameraShape::Round => (
            cap_project::CameraShape::Square,
            100.0,
            Some(cap_project::CornerStyle::Rounded),
        ),
        crate::store::CameraShape::Square => (cap_project::CameraShape::Square, 25.0, None),
        crate::store::CameraShape::Full => (cap_project::CameraShape::Source, 25.0, None),
    }
}

fn apply_preview_shape(camera: &mut cap_project::Camera, shape: crate::store::CameraShape) {
    let (shape, rounding, rounding_type) = preview_shape_settings(shape);
    camera.shape = shape;
    camera.rounding = rounding;
    if let Some(rounding_type) = rounding_type {
        camera.rounding_type = rounding_type;
    }
}

/// `BackgroundBlurMode`'s JSON spelling
/// (`crates/project/src/configuration.rs:423-430`, `rename_all = "camelCase"`
/// over `Off | Light | Heavy`).
fn blur_mode_json(blur: crate::store::BlurMode) -> &'static str {
    match blur {
        crate::store::BlurMode::Off => "off",
        crate::store::BlurMode::Light => "light",
        crate::store::BlurMode::Heavy => "heavy",
        crate::store::BlurMode::Remove => "remove",
    }
}

fn enable_studio_sound(project_path: &std::path::Path) -> std::io::Result<()> {
    let path = project_path.join("project-config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let object = config.as_object_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Project configuration is not an object",
        )
    })?;
    let audio = object
        .entry("audio")
        .or_insert_with(|| serde_json::json!({}));
    let audio = audio.as_object_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Audio configuration is not an object",
        )
    })?;
    audio.insert("improve".into(), serde_json::Value::Bool(true));
    audio.insert(
        "isolation".into(),
        serde_json::to_value(crate::store::studio_sound_isolation())?,
    );
    let temp = path.with_extension(format!("studio-sound-{}.tmp", crate::store::new_uuid_v4()));
    let result = std::fs::write(&temp, serde_json::to_vec_pretty(&config)?)
        .and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

fn enable_notch_overlay(project_path: &std::path::Path) -> std::io::Result<()> {
    let path = project_path.join("project-config.json");
    let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let object = config.as_object_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Project configuration is not an object",
        )
    })?;
    let background = object
        .entry("background")
        .or_insert_with(|| serde_json::json!({}));
    let background = background.as_object_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Background configuration is not an object",
        )
    })?;
    background.insert("notch".into(), serde_json::json!({ "enabled": true }));
    let temp = path.with_extension(format!("notch-{}.tmp", crate::store::new_uuid_v4()));
    let result = std::fs::write(&temp, serde_json::to_vec_pretty(&config)?)
        .and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    result
}

fn apply_animated_gradient_to_project_config(
    project_dir: &std::path::Path,
    capture_target: &ScreenCaptureTarget,
    library: &cap_project::AnimatedGradientLibrary,
) -> bool {
    if matches!(capture_target, ScreenCaptureTarget::CameraOnly) || !library.selected {
        return false;
    }
    let Some(gradient) = library.last_used.as_ref() else {
        return false;
    };
    let path = project_dir.join("project-config.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(path = %path.display(), "could not read new project background: {error}");
            return false;
        }
    };
    let Ok(mut config) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        tracing::warn!(path = %path.display(), "project config did not parse; keeping its background");
        return false;
    };
    if !apply_initial_animated_gradient(&mut config, gradient) {
        return false;
    }
    let Ok(serialized) = serde_json::to_vec_pretty(&config) else {
        return false;
    };
    let temp = path.with_extension(format!(
        "animated-gradient-{}.tmp",
        crate::store::new_uuid_v4()
    ));
    if let Err(error) =
        std::fs::write(&temp, serialized).and_then(|()| std::fs::rename(&temp, &path))
    {
        tracing::warn!(path = %path.display(), "could not remember new project background: {error}");
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    true
}

fn apply_initial_animated_gradient(
    project: &mut serde_json::Value,
    config: &cap_project::AnimatedGradientConfig,
) -> bool {
    let Some(background) = project
        .get_mut("background")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    let padding = match background.get("padding") {
        Some(value) => match value.as_f64() {
            Some(value) if value >= 0. => value,
            _ => return false,
        },
        None => 0.,
    };
    let Some(source) = background
        .get_mut("source")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    if source.get("type").and_then(serde_json::Value::as_str) != Some("color")
        || source.get("value") != Some(&serde_json::json!([255, 255, 255]))
        || source.get("alpha").and_then(serde_json::Value::as_u64) != Some(255)
    {
        return false;
    }
    let Ok(config) = serde_json::to_value(config.normalized()) else {
        return false;
    };
    let _ = source.insert(
        "type".into(),
        serde_json::Value::String("animatedGradient".into()),
    );
    let _ = source.insert("config".into(), config);
    let _ = source.remove("value");
    let _ = source.remove("alpha");
    if padding == 0. {
        let _ = background.insert(
            "padding".into(),
            serde_json::json!(crate::editor_sidebar::DEFAULT_BACKGROUND_PADDING),
        );
        // New projects pad evenly; they also get the corner that goes with
        // their framing when the gradient reveals the background.
        let even = background
            .get("paddingMode")
            .and_then(serde_json::Value::as_str)
            == Some("even");
        let square = background
            .get("rounding")
            .and_then(serde_json::Value::as_f64)
            .is_none_or(|rounding| rounding == 0.);
        if even && square {
            let _ = background.insert(
                "rounding".into(),
                serde_json::json!(cap_project::NEW_PROJECT_ROUNDING),
            );
        }
    }
    true
}

/// Copy the camera preview's blur toggle into the finished project's
/// configuration -- the bridge at
/// `apps/desktop/src-tauri/src/recording.rs:3889-3891`:
///
/// ```text
/// config.camera.background_blur = cap_project::BackgroundBlurConfig {
///     mode: camera_preview_state.background_blur,
/// };
/// ```
///
/// Blur is never baked into the recorded camera track by either app; the
/// editor re-runs the same segmentation pipeline over the raw file, driven by
/// this field. Copying it is what makes a project recorded with the bubble
/// blurred *open* blurred.
///
/// `cap-recording` writes `project-config.json` itself at the end of a studio
/// recording (`studio_recording.rs:1189-1207`) and its builder takes no config,
/// so the value is merged in afterwards -- a read-modify-write on the raw JSON
/// that replaces exactly `camera.backgroundBlur.mode` and leaves every other
/// key of a file this app models none of (`timeline`, `clips`, `background`,
/// the four `*Version` counters) untouched. This is `store::set_store_setting`'s
/// discipline applied to the other shared file, including its refusal: a config
/// that does not parse, or whose `camera` is not an object, is left alone
/// rather than replaced.
#[cfg(test)]
fn apply_camera_blur_to_project_config(
    project_dir: &std::path::Path,
    blur: crate::store::BlurMode,
) -> bool {
    apply_camera_preview_to_project_config(project_dir, blur, None, None)
}

fn apply_camera_preview_to_project_config(
    project_dir: &std::path::Path,
    blur: crate::store::BlurMode,
    placement: Option<cap_recording::camera_placement::RecordingCameraPlacement>,
    shape: Option<crate::store::CameraShape>,
) -> bool {
    use serde_json::{Map, Value};

    let path = project_dir.join("project-config.json");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(path = %path.display(), "no project config to bridge blur into: {error}");
            return false;
        }
    };
    let Ok(Value::Object(mut config)) = serde_json::from_slice::<Value>(&bytes) else {
        tracing::error!(
            path = %path.display(),
            "the project config did not parse as an object; refusing to write to it"
        );
        return false;
    };

    let camera = config
        .entry("camera")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(camera) = camera.as_object_mut() else {
        tracing::error!(path = %path.display(), "project config `camera` is not an object");
        return false;
    };
    let background_blur = camera
        .entry("backgroundBlur")
        .or_insert_with(|| Value::Object(Map::new()));
    let Some(background_blur) = background_blur.as_object_mut() else {
        tracing::error!(
            path = %path.display(),
            "project config `camera.backgroundBlur` is not an object"
        );
        return false;
    };
    background_blur.insert(
        "mode".to_string(),
        Value::String(blur_mode_json(blur).to_string()),
    );

    if let Some(shape) = shape {
        let (shape, rounding, rounding_type) = preview_shape_settings(shape);
        let (Ok(shape), Ok(rounding), Ok(rounding_type)) = (
            serde_json::to_value(shape),
            serde_json::to_value(rounding),
            rounding_type.map(serde_json::to_value).transpose(),
        ) else {
            return false;
        };
        camera.insert("shape".into(), shape);
        camera.insert("rounding".into(), rounding);
        if let Some(rounding_type) = rounding_type {
            camera.insert("roundingType".into(), rounding_type);
        }
    }

    if let Some(placement) = placement {
        let mut positioned = cap_project::Camera::default();
        placement.apply(&mut positioned);
        let Ok(Value::Object(position)) = serde_json::to_value(positioned.position) else {
            return false;
        };
        let Some(saved_position) = camera
            .entry("position")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
        else {
            return false;
        };
        saved_position.extend(position);
        camera.insert("manualPosition".into(), Value::Null);
    }

    // Same shape `ProjectConfiguration::write` produces (serde_json pretty),
    // via a temp file so a crash mid-write cannot leave a project whose config
    // neither app can parse.
    let Ok(serialized) = serde_json::to_vec_pretty(&Value::Object(config)) else {
        return false;
    };
    let temp = path.with_extension("gpui-tmp");
    if let Err(error) = std::fs::write(&temp, serialized) {
        tracing::warn!("writing the project config: {error}");
        return false;
    }
    if let Err(error) = std::fs::rename(&temp, &path) {
        tracing::warn!("replacing the project config: {error}");
        let _ = std::fs::remove_file(&temp);
        return false;
    }
    tracing::info!(
        mode = blur_mode_json(blur),
        "bridged camera blur into the project config"
    );
    true
}

/// `persist_instant_recording_meta` from the CLI, verbatim in behavior: without
/// this pair of files the recording plays but no Cap surface lists it.
fn persist_instant_meta(
    completed: &instant_recording::CompletedRecording,
    upload: &cap_project::VideoUploadInfo,
    metadata_lock: &Mutex<()>,
) -> anyhow::Result<()> {
    with_instant_metadata_lock(metadata_lock, || {
        use cap_project::{
            InstantRecordingMeta, Platform, ProjectConfiguration, RecordingMeta, RecordingMetaInner,
        };

        let pretty_name = project_pretty_name(&completed.project_path);
        let meta = match &completed.meta {
            InstantRecordingMeta::InProgress { .. } => InstantRecordingMeta::Failed {
                error: "instant recording stopped before completion".to_string(),
            },
            other => other.clone(),
        };

        let previous = RecordingMeta::load_for_project(&completed.project_path)
            .map_err(|error| anyhow!("loading stopped recording metadata: {error}"))?;
        crate::upload::require_recording_uploadable(&completed.project_path, &previous)
            .map_err(anyhow::Error::msg)?;
        let previous_upload = previous.upload;

        let meta = RecordingMeta {
            platform: Some(Platform::default()),
            project_path: completed.project_path.clone(),
            pretty_name,
            sharing: Some(cap_project::SharingMeta {
                id: upload.id.clone(),
                link: upload.link.clone(),
                content_hash: None,
            }),
            inner: RecordingMetaInner::Instant(meta),
            upload: previous_upload,
        };
        crate::upload::require_recording_uploadable(&completed.project_path, &meta)
            .map_err(anyhow::Error::msg)?;
        save_instant_metadata(&meta)?;

        ProjectConfiguration::default()
            .write(&completed.project_path)
            .map_err(|e| anyhow!("saving instant project config: {e}"))?;
        Ok(())
    })
}

pub(crate) fn persist_instant_upload_failure(
    project_path: &std::path::Path,
    error: &str,
    metadata_lock: &Mutex<()>,
) -> anyhow::Result<()> {
    with_instant_metadata_lock(metadata_lock, || {
        let mut meta =
            cap_project::RecordingMeta::load_for_project(project_path).map_err(|load_error| {
                anyhow!("loading failed instant recording metadata: {load_error}")
            })?;
        if let Some(loss) = crate::instant_integrity::Loss::merge(
            crate::instant_integrity::Loss::from_message(error),
            crate::instant_integrity::Loss::for_recovery(project_path, &meta),
        ) {
            return save_instant_loss(&mut meta, loss);
        }
        if matches!(
            meta.upload,
            Some(
                cap_project::UploadMeta::SegmentUpload { .. }
                    | cap_project::UploadMeta::MultipartUpload { .. }
                    | cap_project::UploadMeta::SinglePartUpload { .. }
            )
        ) {
            crate::upload::queue::record_failure(project_path, error)
                .map_err(anyhow::Error::msg)?;
        } else {
            meta.upload = Some(cap_project::UploadMeta::Failed {
                error: error.to_string(),
            });
            save_instant_metadata(&meta)?;
        }
        Ok(())
    })
}

fn check_instant_publication_cancelled(
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !cancel.is_some_and(|cancel| cancel.load(std::sync::atomic::Ordering::Acquire)),
        "Instant recording upload cancelled; local success withheld"
    );
    Ok(())
}

#[cfg(test)]
fn remove_uploaded_instant_recording(
    directory: &std::path::Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    check_instant_publication_cancelled(cancel)?;
    std::fs::remove_dir_all(directory).context("deleting uploaded instant recording")
}

#[cfg(test)]
pub(crate) async fn finish_instant_upload_locally(
    cancel: Option<&std::sync::atomic::AtomicBool>,
    upload: impl std::future::Future<Output = Result<(), String>>,
    persist: impl FnOnce() -> anyhow::Result<()>,
    cleanup: impl std::future::Future<Output = anyhow::Result<()>>,
) -> anyhow::Result<()> {
    upload.await.map_err(anyhow::Error::msg)?;
    check_instant_publication_cancelled(cancel)?;
    persist()?;
    check_instant_publication_cancelled(cancel)?;
    cleanup.await?;
    check_instant_publication_cancelled(cancel)
}

pub(crate) fn persist_instant_upload_complete(
    project_path: &std::path::Path,
    metadata_lock: &Mutex<()>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    with_instant_metadata_lock(metadata_lock, || {
        check_instant_publication_cancelled(cancel)?;
        let mut meta = cap_project::RecordingMeta::load_for_project(project_path)
            .map_err(|error| anyhow!("loading instant recording metadata: {error}"))?;
        crate::upload::require_recording_uploadable(project_path, &meta)
            .map_err(anyhow::Error::msg)?;
        meta.upload = Some(cap_project::UploadMeta::Complete);
        check_instant_publication_cancelled(cancel)?;
        save_instant_metadata(&meta)?;
        Ok(())
    })
}

fn persist_in_progress_instant_meta(
    project_path: &std::path::Path,
    video: &cap_project::VideoUploadInfo,
    segmented: bool,
    metadata_lock: &Mutex<()>,
) -> anyhow::Result<()> {
    with_instant_metadata_lock(metadata_lock, || {
        let upload = if segmented {
            cap_project::UploadMeta::SegmentUpload {
                video_id: video.id.clone(),
                pre_created_video: video.clone(),
                recording_dir: project_path.to_path_buf(),
            }
        } else {
            cap_project::UploadMeta::MultipartUpload {
                video_id: video.id.clone(),
                file_path: project_path.join("content/output.mp4"),
                pre_created_video: video.clone(),
                recording_dir: project_path.to_path_buf(),
            }
        };
        let pretty_name = project_pretty_name(project_path);

        let meta = cap_project::RecordingMeta {
            platform: Some(cap_project::Platform::default()),
            project_path: project_path.to_path_buf(),
            pretty_name,
            sharing: None,
            inner: cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { recording: true },
            ),
            upload: Some(upload),
        };
        save_instant_metadata(&meta)?;
        Ok(())
    })
}

#[cfg(target_os = "linux")]
fn validate_linux_camera_request(
    mode: RecordingMode,
    target: &ScreenCaptureTarget,
    camera_requested: bool,
    prepared: bool,
) -> anyhow::Result<()> {
    let required = mode == RecordingMode::Instant
        && !matches!(target, ScreenCaptureTarget::CameraOnly)
        && camera_requested;
    anyhow::ensure!(
        !required || prepared,
        "Requested Instant camera has not been prepared. Please select the camera again."
    );
    anyhow::ensure!(
        !prepared || required,
        "Processed camera requires an Instant screen capture with a selected camera"
    );
    Ok(())
}

pub async fn start(config: StartConfig) -> anyhow::Result<ActiveRecording> {
    #[cfg(target_os = "linux")]
    if config.mode == RecordingMode::Instant {
        return start_tracked(config, InstantAttempt::new()).await;
    }
    start_internal(
        config,
        #[cfg(target_os = "linux")]
        None,
    )
    .await
}

/// The server video of a start whose build was dropped: deleted with its
/// folder when capture stopped without writing media, as a cancelled start is
/// on macOS and Windows. Otherwise the cleanup journal keeps it for the sweep,
/// which never deletes a recording that holds media.
#[cfg(target_os = "linux")]
async fn discard_unstarted_video(attempt: &InstantAttempt, joined: bool) {
    let Some(reserved) = attempt.0.video.lock().unwrap().take() else {
        return;
    };
    reserved
        .account
        .run(discard_reserved_video(
            reserved.video_id,
            reserved.project_dir,
            joined,
        ))
        .await;
}

#[cfg(target_os = "linux")]
async fn discard_reserved_video(video_id: String, project_dir: PathBuf, joined: bool) {
    use crate::upload::instant_cleanup::{self, CleanupReason};
    if !joined || instant_cleanup::project_holds_media(&project_dir) {
        instant_cleanup::abandon(&video_id, CleanupReason::StartCancelled, None);
        return;
    }
    let query = instant_cleanup::delete_query(CleanupReason::StartCancelled, None);
    match crate::upload::delete_instant_video_with_query(&video_id, query.as_deref()).await {
        Ok(()) => {
            instant_cleanup::resolved(&video_id);
            if instant_cleanup::project_holds_media(&project_dir) {
                return;
            }
            if let Err(error) = tokio::fs::remove_dir_all(&project_dir).await {
                tracing::warn!(%error, path = %project_dir.display(), "Could not remove a cancelled start's folder");
            }
        }
        Err(error) => {
            tracing::warn!(%error, video_id, "Could not delete a cancelled start's video");
            instant_cleanup::abandon(&video_id, CleanupReason::StartCancelled, None);
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn start_tracked(
    config: StartConfig,
    attempt: InstantAttempt,
) -> impl Future<Output = anyhow::Result<ActiveRecording>> + Send {
    owned_instant_start(
        attempt.clone(),
        start_internal(config, Some(attempt)),
        ActiveRecording::discard_cancelled_start,
    )
}

async fn start_internal(
    config: StartConfig,
    #[cfg(target_os = "linux")] attempt: Option<InstantAttempt>,
) -> anyhow::Result<ActiveRecording> {
    let context = config.instant_account.clone();
    let start = start_with_inputs(
        config,
        #[cfg(target_os = "linux")]
        attempt,
    );
    match context {
        Some(context) => context.run(start).await,
        None => start.await,
    }
}

async fn start_with_inputs(
    config: StartConfig,
    #[cfg(target_os = "linux")] attempt: Option<InstantAttempt>,
) -> anyhow::Result<ActiveRecording> {
    #[cfg(target_os = "linux")]
    validate_linux_camera_request(
        config.mode,
        &config.target,
        config.camera.is_some(),
        config.linux_instant_camera.is_some(),
    )?;
    if matches!(config.target, ScreenCaptureTarget::CameraOnly) && config.camera.is_none() {
        return Err(anyhow!("Camera-only recording requires a selected camera."));
    }
    #[cfg(target_os = "linux")]
    if config.mode == RecordingMode::Instant
        && config.camera.is_none()
        && config.camera_picture.is_some()
        && !config.target.is_audio_only()
        && config.linux_instant_picture.is_none()
    {
        return Err(anyhow!(
            "Requested Instant picture has not been prepared. Please choose the picture again."
        ));
    }
    if config.target.is_audio_only() && config.microphone.is_none() && !config.system_audio {
        return Err(anyhow!(
            cap_recording::studio_recording::AUDIO_ONLY_NEEDS_A_SOURCE
        ));
    }
    if config.mode == RecordingMode::Instant {
        config
            .instant_account
            .as_ref()
            .context("Please sign in to use instant recording")?
            .recording_auth()?;
    }

    let project_dir = create_project_dir(&config.target, config.mode)?;
    #[cfg(target_os = "macos")]
    if host::eligible(&config) {
        return host::start(config, project_dir).await;
    }
    let project_name = project_dir
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Cap Recording")
        .to_string();
    let organization_id = crate::store::store_section(crate::store::RECORDING_SETTINGS)
        .get("organizationId")
        .and_then(serde_json::Value::as_str)
        .filter(|organization| !organization.is_empty())
        .map(str::to_string);

    let mut recording_limit = None;
    let pre_created_video = if config.mode == RecordingMode::Instant {
        let prepared = crate::upload::prepare_instant_upload(
            matches!(config.target, ScreenCaptureTarget::CameraOnly),
            project_name,
            organization_id,
        )
        .await
        .map_err(anyhow::Error::msg)?;
        recording_limit = prepared.recording_limit;
        let video = prepared.video;
        crate::upload::instant_cleanup::begin(&video.id, &project_dir);
        #[cfg(target_os = "linux")]
        if let Some(attempt) = &attempt {
            *attempt.0.video.lock().unwrap() = Some(ReservedInstantVideo {
                video_id: video.id.clone(),
                project_dir: project_dir.clone(),
                account: config
                    .instant_account
                    .clone()
                    .context("Missing Instant upload account")?,
            });
        }
        Some(video)
    } else {
        None
    };

    let result = start_attempt_with_upload(
        config,
        project_dir,
        pre_created_video.clone(),
        #[cfg(target_os = "macos")]
        None,
        #[cfg(target_os = "macos")]
        None,
        #[cfg(target_os = "linux")]
        attempt.clone(),
    )
    .await
    .map(|mut active| {
        active.recording_limit = recording_limit;
        active
    });
    #[cfg(target_os = "linux")]
    if result.is_err()
        && let Some(attempt) = &attempt
    {
        let lifecycle = attempt.0.lifecycle.lock().unwrap().clone();
        if let Some(lifecycle) = lifecycle {
            lifecycle.cancel();
            anyhow::ensure!(
                lifecycle.wait_for_quiescence().await
                    == instant_recording::InstantQuiescence::Joined,
                "Recording startup failed; capture cleanup is unconfirmed and files are preserved"
            );
        }
    }
    if let Err(start_error) = &result
        && let Some(video) = pre_created_video
    {
        use crate::upload::instant_cleanup::{self, CleanupReason};
        let cause = instant_cleanup::classify_start_failure(&format!("{start_error:#}"));
        let query = instant_cleanup::delete_query(CleanupReason::StartFailed, Some(cause));
        match crate::upload::delete_instant_video_with_query(&video.id, query.as_deref()).await {
            Ok(()) => instant_cleanup::resolved(&video.id),
            Err(error) => {
                instant_cleanup::abandon(&video.id, CleanupReason::StartFailed, Some(cause));
                tracing::error!(video_id = %video.id, "Failed to clean up instant recording: {error}");
                #[cfg(target_os = "linux")]
                if let Some(attempt) = &attempt {
                    attempt.0.video.lock().unwrap().take();
                }
                return Err(anyhow!("Failed to clean up instant recording: {error}"));
            }
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(attempt) = &attempt {
        attempt.0.video.lock().unwrap().take();
    }
    result
}

#[cfg(any(windows, test))]
fn records_desktop(
    target: &ScreenCaptureTarget,
    window_only: bool,
    mode: RecordingMode,
    camera_attached: bool,
) -> bool {
    match target {
        ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. } => true,
        ScreenCaptureTarget::Window { .. } => {
            !window_only || (mode == RecordingMode::Instant && camera_attached)
        }
        ScreenCaptureTarget::CameraOnly | ScreenCaptureTarget::AudioOnly => false,
    }
}

pub(crate) const RECORDING_FOLDER_UNAVAILABLE: &str =
    "Cap can't safely save recordings here. Choose a local folder in Settings → General → Storage.";
pub(crate) const MICROPHONE_UNAVAILABLE: &str = "Cap couldn't open the selected microphone. Check your sound settings or choose another microphone.";

pub(crate) fn is_missing_microphone(error: &str) -> bool {
    error == "DeviceNotFound"
        || error
            .strip_prefix("BuildStream: ")
            .is_some_and(microphone::build_stream_lost_device)
}

fn microphone_start_error(error: anyhow::Error) -> anyhow::Error {
    if !is_missing_microphone(&error.root_cause().to_string()) {
        return error;
    }
    tracing::warn!("Selected microphone unavailable: {error:#}");
    anyhow!(MICROPHONE_UNAVAILABLE)
}

/// The user's persisted settings as recording defaults. Protected recording
/// turns on crash recovery and the separate writer for the take, whatever
/// those settings say.
fn recording_defaults(
    settings: &crate::store::GeneralSettings,
    protected: bool,
) -> cap_recording::RecordingDefaults {
    cap_recording::RecordingDefaults {
        custom_cursor_capture: settings.custom_cursor_capture,
        capture_keyboard_events: settings.capture_keyboard_events,
        crash_recovery_recording: settings.crash_recovery_recording || protected,
        max_fps: settings.max_fps,
        studio_recording_quality: settings.studio_recording_quality.into(),
        studio_video_bitrate: settings.studio_video_bitrate(),
        out_of_process_muxer: settings.out_of_process_muxer || protected,
        instant_mode_max_resolution: cap_recording::DEFAULT_INSTANT_MODE_MAX_RESOLUTION,
    }
}

/// The take's own windows plus the windows the user's exclusion rules match now.
#[cfg(target_os = "macos")]
fn excluded_window_ids(
    config: &StartConfig,
    settings: &crate::store::GeneralSettings,
) -> Vec<scap_targets::WindowId> {
    let mut excluded = config.excluded_windows.clone();
    let mut rules = settings.excluded_windows.clone();
    if config.mode == RecordingMode::Instant {
        // `filter_for_instant_mode`: instant has no compositing step,
        // so the camera bubble stays in the picture there.
        rules.retain(|rule| rule.window_title.as_deref() != Some("Cap Camera"));
    }
    for id in resolve_excluded_window_ids(&rules) {
        if !excluded.contains(&id) {
            excluded.push(id);
        }
    }
    excluded
}

/// The settings a hosted take starts with, read once in the app.
#[cfg(target_os = "macos")]
fn take_settings(config: &StartConfig) -> cap_recording::studio_host::TakeSettings {
    let settings = crate::store::GeneralSettings::load();
    let protected = capture_helper_macos::protected(config, &settings);
    cap_recording::studio_host::TakeSettings {
        defaults: recording_defaults(&settings, protected),
        window_only: config.window_only(&settings),
        excluded_windows: excluded_window_ids(config, &settings),
    }
}

async fn start_attempt_with_upload(
    mut config: StartConfig,
    project_dir: PathBuf,
    pre_created_video: Option<cap_project::VideoUploadInfo>,
    #[cfg(target_os = "macos")] continuation: Option<cap_recording::studio_host::Continuation>,
    #[cfg(target_os = "macos")] pinned: Option<cap_recording::studio_host::TakeSettings>,
    #[cfg(target_os = "linux")] attempt: Option<InstantAttempt>,
) -> anyhow::Result<ActiveRecording> {
    // The selected camera stays selected for the next video recording, but an
    // audio-only start never waits on it, locks it or fails because of it.
    if config.target.is_audio_only() {
        config.camera = None;
        config.camera_picture = None;
    }
    if config.camera.is_some() {
        config.camera_picture = None;
    }
    #[cfg(target_os = "linux")]
    validate_linux_camera_request(
        config.mode,
        &config.target,
        config.camera.is_some(),
        config.linux_instant_camera.is_some(),
    )?;

    tracing::info!(dir = %project_dir.display(), "starting recording");
    let in_progress = Arc::new(crate::library::RecordingInProgress::begin(&project_dir));

    if config.camera.is_some()
        && let Some(ready) = &config.input_readiness.camera
    {
        ready.clone().await.map_err(anyhow::Error::msg)?;
    }
    if config.microphone.is_some()
        && let Some(ready) = &config.input_readiness.microphone
    {
        ready
            .clone()
            .await
            .map_err(|error| microphone_start_error(anyhow::Error::msg(error)))?;
    }

    let (mic_feed, mic_lock, mic_errors) = match (&config.mic_feed, &config.microphone) {
        (Some(actor), Some(label)) => match actor.ask(microphone::Lock).await {
            Ok(lock) => {
                anyhow::ensure!(
                    lock.device_name() == label,
                    "Selected microphone '{label}' is not the connected microphone '{}'. Please select it again.",
                    lock.device_name()
                );
                (None, Some(Arc::new(lock)), None)
            }
            Err(error) => {
                tracing::warn!("app mic feed lock failed ({error}), spawning one for '{label}'");
                let (feed, lock, error_rx) = setup_microphone(
                    label,
                    config.device_settings.microphone,
                    config.mic_meter.clone(),
                )
                .await
                .with_context(|| format!("Selected microphone '{label}' is unavailable"))
                .map_err(microphone_start_error)?;
                (Some(feed), Some(lock), Some(error_rx))
            }
        },
        (None, Some(label)) => {
            let (feed, lock, error_rx) = setup_microphone(
                label,
                config.device_settings.microphone,
                config.mic_meter.clone(),
            )
            .await
            .with_context(|| format!("Selected microphone '{label}' is unavailable"))
            .map_err(microphone_start_error)?;
            (Some(feed), Some(lock), Some(error_rx))
        }
        _ => (None, None, None),
    };

    let (camera_feed, camera_lock) = match &config.camera {
        Some(id) => {
            if let Some(actor) = &config.camera_feed {
                match actor.ask(camera::Lock).await {
                    Ok(lock) => {
                        let info = lock.camera_info();
                        let matches_selection = match id {
                            DeviceOrModelID::DeviceID(device_id) => info.device_id() == device_id,
                            DeviceOrModelID::ModelID(model_id) => info.model_id() == Some(model_id),
                        };
                        anyhow::ensure!(
                            matches_selection,
                            "The selected camera is not the connected camera. Please select it again."
                        );
                        (None, Some(Arc::new(lock)))
                    }
                    Err(error) => {
                        tracing::warn!("app camera feed lock failed ({error}), spawning one");
                        let (feed, lock) = setup_camera(id, config.device_settings.camera).await?;
                        (Some(feed), Some(Arc::new(lock)))
                    }
                }
            } else {
                let (feed, lock) = setup_camera(id, config.device_settings.camera).await?;
                (Some(feed), Some(Arc::new(lock)))
            }
        }
        None => {
            if matches!(config.target, ScreenCaptureTarget::CameraOnly) {
                return Err(anyhow!("Camera-only recording requires a selected camera."));
            }
            (None, None)
        }
    };

    #[cfg(target_os = "linux")]
    let processed_camera = if let Some(request) = &config.linux_instant_camera {
        anyhow::ensure!(
            config.mode == RecordingMode::Instant
                && !matches!(config.target, ScreenCaptureTarget::CameraOnly),
            "Processed camera requires an Instant screen capture"
        );
        anyhow::ensure!(
            request.presentation.mirrored == request.effects.mirrored,
            "Camera presentation mirror differs from requested processing"
        );
        anyhow::ensure!(
            (request.presentation.effect == instant_recording::LinuxCameraEffect::None)
                == (request.effects.blur == instant_recording::LinuxCameraBlur::Off),
            "Camera presentation blur differs from requested processing"
        );
        let lock = camera_lock
            .clone()
            .context("Processed camera requires a selected camera")?;
        Some(
            request
                .processing
                .subscribe(lock, request.effects)
                .await
                .context("Preparing requested camera effects")?,
        )
    } else {
        None
    };

    let mic_mute = mic_lock.as_ref().map(|lock| lock.recording_muted_handle());

    // ScreenCaptureKit content, exactly as `read_recording_shareable_content`
    // does it: the current-process fallback covers the sandboxed case where the
    // full query returns no displays.
    #[cfg(target_os = "macos")]
    let shareable_content = match config.target {
        ScreenCaptureTarget::CameraOnly => None,
        ScreenCaptureTarget::AudioOnly if !config.system_audio => None,
        _ => Some(read_shareable_content().await?),
    };

    // `desktop_recording_defaults` (`src-tauri/src/recording.rs:1102-1116`):
    // the user's persisted settings, applied through the same shared
    // `RecordingDefaults` seam so both apps build recordings identically.
    let settings = crate::store::GeneralSettings::load();
    // Protected recording turns on crash recovery and the separate writer
    // for the take, whatever those settings say.
    // A continued take is protected whatever the setting says now: it was
    // decided once, when the take started.
    #[cfg(target_os = "macos")]
    let protected = continuation.is_some() || capture_helper_macos::protected(&config, &settings);
    #[cfg(not(target_os = "macos"))]
    let protected = false;
    #[cfg(target_os = "macos")]
    cap_recording::standby_macos::set_protected(protected);
    let defaults = recording_defaults(&settings, protected);

    #[cfg(target_os = "macos")]
    let excluded_windows = excluded_window_ids(&config, &settings);
    let mut instant_upload = None;
    // Focus in the picker and the window capture style setting are the same
    // stored choice; recording reads it here, as it starts.
    // Instant draws a picture the way it draws a camera, by recording the
    // bubble on screen, so like a camera it keeps the screen region.
    let window_only = config.window_only(&settings);
    // A hosted take records every segment with the settings it started with,
    // whichever host records it and whatever the settings say by then.
    #[cfg(target_os = "macos")]
    let (defaults, excluded_windows, window_only) = match pinned {
        Some(take) => (take.defaults, take.excluded_windows, take.window_only),
        None => (defaults, excluded_windows, window_only),
    };
    #[cfg(windows)]
    let hidden_icons = (settings.hide_desktop_icons
        && records_desktop(
            &config.target,
            window_only,
            config.mode,
            camera_lock.is_some(),
        ))
    .then(crate::desktop_icons::hide_for_recording)
    .transpose()
    .context(
        "Could not hide desktop icons. Turn off Hide desktop icons in recordings to continue",
    )?;
    let handle = match config.mode {
        RecordingMode::Studio => {
            let mut builder = defaults.apply_to_studio_builder(
                studio_recording::Actor::builder(project_dir.clone(), config.target.clone())
                    .with_system_audio(config.system_audio)
                    .with_window_only(window_only)
                    .with_pretty_name(project_pretty_name(&project_dir)),
                camera_lock.is_some(),
                None,
            );
            #[cfg(target_os = "macos")]
            if let Some(continuation) = continuation {
                builder = builder.with_continuation(continuation);
            }
            // Protected recording: the writer out of process, fragmented
            // files and capture helpers with a live standby.
            #[cfg(target_os = "linux")]
            if settings.protected_recording
                && matches!(
                    config.target,
                    ScreenCaptureTarget::Display { .. }
                        | ScreenCaptureTarget::Window { .. }
                        | ScreenCaptureTarget::Area { .. }
                )
            {
                builder = builder
                    .with_fragmented(true)
                    .with_out_of_process_muxer(true)
                    .with_capture_helpers(true);
            }
            if let Some(gate) = config.start_gate.clone() {
                builder = builder.with_start_gate(gate);
            }
            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .with_excluded_windows(excluded_windows.clone())
                    .with_hide_desktop_icons(settings.hide_desktop_icons);
            }
            #[cfg(windows)]
            {
                builder = capture_helper_windows::apply(builder, &settings, &config.target);
            }
            if let Some(lock) = camera_lock.clone() {
                builder = builder.with_camera_feed(lock);
            }
            if let Some(lock) = mic_lock.clone() {
                builder = builder
                    .with_mic_feed(lock)
                    .with_stereo_mic(cfg!(target_os = "macos") && settings.stereo_microphone);
            }
            Handle::Studio(
                builder
                    .build(
                        #[cfg(target_os = "macos")]
                        shareable_content,
                    )
                    .await
                    .context("studio recording actor")?,
            )
        }
        RecordingMode::Instant => {
            let instant_max_resolution = config.instant_resolution(&settings)?;
            let mut builder =
                instant_recording::Actor::builder(project_dir.clone(), config.target.clone())
                    .with_system_audio(config.system_audio)
                    .with_window_only(window_only)
                    .with_max_output_size(instant_max_resolution);
            if let Some(gate) = config.start_gate.clone() {
                builder = builder.with_start_gate(gate);
            }
            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .with_excluded_windows(excluded_windows.clone())
                    .with_hide_desktop_icons(settings.hide_desktop_icons);
            }
            if let Some(lock) = camera_lock.clone() {
                builder = builder.with_camera_feed(lock);
            }
            if let Some(lock) = mic_lock.clone() {
                builder = builder.with_mic_feed(lock);
            }
            #[cfg(target_os = "linux")]
            if let (Some(source), Some(request)) = (processed_camera, &config.linux_instant_camera)
            {
                builder = builder.with_linux_processed_camera(
                    source,
                    request.presentation,
                    request.reference_size,
                );
            }
            #[cfg(target_os = "linux")]
            if config.camera.is_none()
                && let (Some(request), Some(path)) =
                    (config.linux_instant_picture, config.camera_picture.clone())
            {
                let picture = tokio::task::spawn_blocking(move || linux_camera_picture(&path))
                    .await
                    .context("camera picture decode")??;
                builder = builder.with_linux_camera_picture(
                    picture,
                    request.presentation,
                    request.reference_size,
                );
            }
            #[cfg(target_os = "linux")]
            if let Some(attempt) = &attempt {
                attempt.attach(builder.lifecycle())?;
            }
            let handle = Arc::new(
                builder
                    .build(
                        #[cfg(target_os = "macos")]
                        shareable_content,
                    )
                    .await
                    .context("instant recording actor")?,
            );
            let setup = (|| {
                let video = pre_created_video
                    .ok_or_else(|| anyhow!("instant recording has no reserved upload"))?;
                let segment_rx = handle.take_segment_rx();
                let metadata_lock = Arc::new(Mutex::new(()));
                persist_in_progress_instant_meta(
                    &project_dir,
                    &video,
                    segment_rx.is_some(),
                    &metadata_lock,
                )?;
                crate::upload::queue::record_capture(
                    &project_dir,
                    &video,
                    segment_rx.is_some(),
                    config.microphone.is_some() || config.system_audio,
                )
                .map_err(anyhow::Error::msg)?;
                crate::upload::start_instant_upload(
                    video,
                    project_dir.clone(),
                    segment_rx,
                    metadata_lock,
                    Some(crate::upload::CompletionAuthorization::new()),
                )
                .map_err(anyhow::Error::msg)
            })();
            #[cfg(windows)]
            let setup = finish_windows_startup_setup(setup, handle.cancel()).await;
            instant_upload = Some(setup?);
            Handle::Instant(handle)
        }
    };

    // Only once the recording is running, so a start that fails never leaves
    // a folder behind holding just the picture.
    if config.mode == RecordingMode::Studio
        && let Some(picture) = &config.camera_picture
    {
        let destination = project_dir.join(STUDIO_CAMERA_PICTURE);
        if let Err(error) = destination
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::copy(picture, &destination).map(|_| ()))
        {
            tracing::warn!(%error, "Could not keep the camera picture with the recording");
        }
    }

    let microphone_switch = match &handle {
        #[cfg(target_os = "macos")]
        Handle::Hosted(_) => None,
        Handle::Instant(handle) => handle.microphone_switch(),
        Handle::Studio(_) => None,
    };
    #[cfg(target_os = "linux")]
    let camera_switch = match &handle {
        Handle::Instant(handle) => handle.linux_camera_switch().and_then(|switch| {
            let effects = match &config.linux_instant_camera {
                Some(request) => request.effects,
                None if !switch.processed() => instant_recording::LinuxCameraProcessing {
                    mirrored: false,
                    blur: instant_recording::LinuxCameraBlur::Off,
                },
                None => return None,
            };
            Some(LinuxInstantCameraSwitch { switch, effects })
        }),
        Handle::Studio(_) => None,
    };
    #[cfg(target_os = "linux")]
    let instant_completion = instant_upload
        .as_ref()
        .and_then(crate::upload::InstantUpload::completion_control);
    let instant_share_link = instant_upload
        .as_ref()
        .map(|upload| upload.video().link.clone());
    let instant_video_id = instant_upload
        .as_ref()
        .map(|upload| upload.video().id.clone());
    let instant_upload =
        instant_upload.map(|upload| Arc::new(tokio::sync::Mutex::new(Some(upload))));
    Ok(ActiveRecording {
        #[cfg(target_os = "linux")]
        countdown_project: if matches!(&handle, Handle::Studio(_)) && config.start_gate.is_some() {
            std::fs::File::open(&project_dir).ok().map(Arc::new)
        } else {
            None
        },
        handle,
        #[cfg(windows)]
        hidden_icons,
        project_dir,
        start_gate: config.start_gate.clone(),
        instant_upload,
        instant_share_link,
        instant_video_id,
        #[cfg(target_os = "linux")]
        instant_completion,
        #[cfg(target_os = "linux")]
        instant_operation: Arc::new(tokio::sync::Mutex::new(())),
        mic_mute,
        _mic_feed: mic_feed,
        _camera_feed: camera_feed,
        _mic_errors: mic_errors,
        _in_progress: in_progress,
        started_with_camera: config.camera.is_some(),
        camera_only: matches!(config.target, ScreenCaptureTarget::CameraOnly),
        microphone_switch,
        #[cfg(target_os = "linux")]
        camera_switch,
        switched_microphone: Arc::new(Mutex::new(None)),
        recording_limit: None,
    })
}

/// `window_exclusion::resolve_window_ids`: every on-screen window matching a
/// configured exclusion rule, by id. Our own windows are excluded by window
/// number in `begin_recording` before this runs; this resolves the
/// user-configured (or default) rules -- other apps, other Cap installs.
#[cfg(target_os = "macos")]
fn resolve_excluded_window_ids(
    exclusions: &[crate::store::WindowExclusion],
) -> Vec<scap_targets::WindowId> {
    if exclusions.is_empty() {
        return Vec::new();
    }

    scap_targets::Window::list()
        .into_iter()
        .filter_map(|window| {
            let owner_name = window.owner_name();
            let window_title = window.name();
            let bundle_identifier = window.raw_handle().bundle_identifier();
            let matches = exclusions.iter().any(|entry| {
                entry.matches(
                    bundle_identifier.as_deref(),
                    owner_name.as_deref(),
                    window_title.as_deref(),
                )
            });
            if !matches {
                return None;
            }
            let window_id = window.id();
            tracing::info!(
                %window_id,
                ?owner_name,
                ?window_title,
                ?bundle_identifier,
                "excluding window from capture"
            );
            Some(window_id)
        })
        .collect()
}

async fn setup_camera(
    id: &DeviceOrModelID,
    settings: Option<camera::CameraDeviceSettings>,
) -> anyhow::Result<(
    Arc<RecordingOwnedFeed<CameraFeed>>,
    cap_recording::feeds::camera::CameraFeedLock,
)> {
    let feed = CameraFeed::spawn(CameraFeed::default());
    let owner = Arc::new(RecordingOwnedFeed(feed.clone()));
    let ready = feed
        .ask(camera::SetInput {
            id: id.clone(),
            settings,
        })
        .await
        .map_err(|e| anyhow!("camera setup: {e}"))?;
    ready.await.map_err(|e| anyhow!("camera init: {e}"))?;
    let lock = feed
        .ask(camera::Lock)
        .await
        .map_err(|e| anyhow!("camera lock: {e}"))?;
    Ok((owner, lock))
}

async fn setup_microphone(
    label: &str,
    settings: Option<microphone::MicrophoneDeviceSettings>,
    meter: Option<flume::Sender<microphone::MicrophoneSamples>>,
) -> anyhow::Result<(
    Arc<RecordingOwnedFeed<MicrophoneFeed>>,
    Arc<cap_recording::feeds::microphone::MicrophoneFeedLock>,
    flume::Receiver<cpal::StreamError>,
)> {
    let (error_tx, error_rx) = flume::unbounded();
    let feed = MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx));
    let owner = Arc::new(RecordingOwnedFeed(feed.clone()));
    if let Some(meter) = meter {
        feed.ask(microphone::AddSender(meter))
            .await
            .map_err(|e| anyhow!("meter: {e}"))?;
    }
    let ready = feed
        .ask(microphone::SetInput {
            label: label.to_string(),
            settings,
        })
        .await
        .map_err(|e| anyhow!("setup: {e}"))?;
    ready.await.context("init")?;
    let lock = feed
        .ask(microphone::Lock)
        .await
        .map_err(|e| anyhow!("lock: {e}"))?;
    Ok((owner, Arc::new(lock), error_rx))
}

#[cfg(target_os = "macos")]
async fn read_shareable_content() -> anyhow::Result<cap_recording::SendableShareableContent> {
    let content = cidre::sc::ShareableContent::current()
        .await
        .map_err(|e| anyhow!("ReadShareableContent: {e}"))?;
    if !content.displays().is_empty() {
        return Ok(content.into());
    }
    let process_content = cidre::sc::ShareableContent::current_process()
        .await
        .map_err(|e| anyhow!("ReadCurrentProcessShareableContent: {e}"))?;
    if !process_content.displays().is_empty() {
        return Ok(process_content.into());
    }
    Ok(content.into())
}

/// The recordings library root, resolved the way `GeneralSettingsStore::
/// recordings_dir` resolves it so both apps share one library: the custom
/// `recordingsPath` from the Tauri store if it is absolute and creatable,
/// otherwise `<app data>/recordings`. `CAP_GPUI_RECORDINGS_DIR` overrides both
/// (used by the automated end-to-end check so test recordings stay out of the
/// user's library).
pub fn recordings_dir() -> PathBuf {
    if let Some(dir) = cap_cli_install::recordings_override() {
        return dir;
    }

    let custom = crate::store::GeneralSettings::load()
        .recordings_path
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());

    if let Some(path) = custom
        && std::fs::create_dir_all(&path).is_ok()
    {
        return path;
    }

    crate::store::app_data_dir().join("recordings")
}

/// Deletes the clip the editor-append flow just copied from, using the same
/// guarded recursive delete as the library with the active recordings folder
/// as its only allowed root.
pub fn delete_recording_directory(path: &std::path::Path) -> Result<(), String> {
    crate::transcription::cancel_refinement(path);
    crate::library::delete_recording_directory_in(&[recordings_dir()], path)
}

/// `format_project_name` with the default template
/// (`{target_name} ({target_kind}) {date} {time}`), then the same `:` -> `.`
/// replacement and uniquing the Tauri app applies.
fn create_project_dir(
    target: &ScreenCaptureTarget,
    recording_mode: RecordingMode,
) -> anyhow::Result<PathBuf> {
    let base = recordings_dir();
    std::fs::create_dir_all(&base)
        .with_context(|| format!("creating recordings dir {}", base.display()))?;

    match cap_utils::disk_space::free_bytes_for_path(&base) {
        Ok(bytes) if bytes <= cap_utils::disk_space::RECORDING_DISK_RESERVE_BYTES => {
            return Err(anyhow!(
                "Low storage: only {:.2} GB is available. Free up at least {} MB before recording.",
                bytes as f64 / 1_073_741_824.0,
                cap_utils::disk_space::RECORDING_DISK_RESERVE_BYTES / (1024 * 1024)
            ));
        }
        Ok(bytes) if bytes <= cap_utils::disk_space::RECORDING_DISK_WARN_BYTES => {
            tracing::warn!(
                bytes_remaining = bytes,
                "Starting recording with low disk space"
            );
        }
        Ok(_) => {}
        Err(error) => return Err(anyhow!("Could not check recording storage: {error}")),
    }

    #[cfg(windows)]
    cap_recording::recovery::check_recording_folder(&base).map_err(|error| {
        tracing::warn!(%error, "Recording folder failed the recovery check");
        anyhow!(RECORDING_FOLDER_UNAVAILABLE)
    })?;

    let target_name = target.title().unwrap_or_else(|| "Unknown".into());
    let now = chrono::Local::now();
    let settings = crate::store::GeneralSettings::load();
    let name = format_recording_project_name(
        settings.default_project_name_template.as_deref(),
        &target_name,
        target.kind_str(),
        recording_mode,
        now,
    );
    let filename = project_bundle_filename(&name);
    let filename = cap_utils::ensure_unique_filename(&filename, &base)
        .map_err(|e| anyhow!("unique filename: {e}"))?;

    Ok(base.join(filename))
}

fn project_pretty_name(project_path: &std::path::Path) -> String {
    project_path
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("Cap Recording")
        .to_string()
}

/// Preserve GPUI's colon and slash replacement, then strip invalid characters
/// as the Tauri recording and screenshot paths do.
pub(crate) fn project_bundle_filename(name: &str) -> String {
    let name = name.replace([':', '/'], ".");
    format!("{}.cap", sanitize_filename::sanitize(&name))
}

fn format_recording_project_name(
    template: Option<&str>,
    target_name: &str,
    target_kind: &str,
    mode: RecordingMode,
    datetime: chrono::DateTime<chrono::Local>,
) -> String {
    let target_name = if target_name.chars().count() > 180 {
        format!("{}...", target_name.chars().take(180).collect::<String>())
    } else {
        target_name.to_string()
    };
    let (recording_mode, mode) = match mode {
        RecordingMode::Studio => ("Studio", "studio"),
        RecordingMode::Instant => ("Instant", "instant"),
    };
    let template = replace_random_template_tokens(
        template.unwrap_or(crate::store::DEFAULT_PROJECT_NAME_TEMPLATE),
    );
    let formatted = template
        .replace("{recording_mode}", recording_mode)
        .replace("{mode}", mode)
        .replace("{target_kind}", target_kind);
    let formatted = replace_datetime_template_token(&formatted, "date", "%Y-%m-%d", datetime);
    let formatted = replace_datetime_template_token(&formatted, "time", "%I:%M %p", datetime);
    let formatted =
        replace_datetime_template_token(&formatted, "moment", "%Y-%m-%d %H:%M", datetime);
    // Last, so a window title keeps any placeholder it contains, as it does
    // `{random}`.
    formatted.replace("{target_name}", &target_name)
}

fn replace_random_template_tokens(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;

    while let Some(start) = remaining.find("{random") {
        output.push_str(&remaining[..start]);
        let candidate = &remaining[start..];
        let Some(end) = candidate.find('}') else {
            output.push_str(candidate);
            return output;
        };
        let token = &candidate[..=end];
        let length = if token == "{random}" {
            Some(10)
        } else {
            token
                .strip_prefix("{random:")
                .and_then(|value| value.strip_suffix('}'))
                .and_then(|value| value.parse::<usize>().ok())
        };
        if let Some(length @ 1..=32) = length {
            let random = crate::store::new_uuid_v4().replace('-', "");
            output.push_str(&random[..length]);
        } else {
            output.push_str(token);
        }
        remaining = &candidate[end + 1..];
    }
    output.push_str(remaining);
    output
}

fn replace_datetime_template_token(
    input: &str,
    name: &str,
    default_format: &str,
    datetime: chrono::DateTime<chrono::Local>,
) -> String {
    let mut output = String::with_capacity(input.len());
    let mut remaining = input;
    let prefix = format!("{{{name}");

    while let Some(start) = remaining.find(&prefix) {
        output.push_str(&remaining[..start]);
        let candidate = &remaining[start..];
        let Some(end) = candidate.find('}') else {
            output.push_str(candidate);
            return output;
        };
        let token = &candidate[1..end];
        if token == name {
            output.push_str(&datetime.format(default_format).to_string());
        } else if let Some(custom_format) = token.strip_prefix(&format!("{name}:")) {
            use std::fmt::Write as _;
            let format = cap_utils::moment_format_to_chrono(custom_format);
            // A format chrono cannot render (a stray `%`) stays as typed, like
            // an unknown placeholder: `to_string` would panic the start.
            let mut rendered = String::new();
            if write!(rendered, "{}", datetime.format(&format)).is_ok() {
                output.push_str(&rendered);
            } else {
                output.push_str(&candidate[..=end]);
            }
        } else {
            output.push_str(&candidate[..=end]);
        }
        remaining = &candidate[end + 1..];
    }
    output.push_str(remaining);
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::BlurMode;
    use chrono::TimeZone as _;
    #[cfg(target_os = "linux")]
    use instant_recording::InstantQuiescence;
    use serde_json::Value;
    use std::sync::{Arc, Barrier};
    #[cfg(target_os = "linux")]
    use std::time::Duration;

    fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// A real Instant recording copied mid-capture, which is what a crash
    /// leaves, then recovered: Recover saves it locally and seals its track,
    /// so the upload resume accepts every segment the crash saved. The copy
    /// lists only its first segment, as when the crash lands before the
    /// encoder's next manifest scan, and the upload must still match the
    /// local recording.
    #[test]
    fn recovering_a_crashed_instant_recording_seals_it_for_upload() {
        for recording in [true, false] {
            recover_crash_fixture(recording, None);
        }
    }

    #[test]
    fn recovering_a_failed_mix_keeps_local_video_without_sealing_or_publishing() {
        for recording in [true, false] {
            recover_crash_fixture(
                recording,
                Some(("audio", cap_recording::instant_audio::INCOMPLETE_MESSAGE)),
            );
        }
    }

    #[test]
    fn recovering_a_failed_writer_keeps_local_video_without_sealing_or_publishing() {
        for recording in [true, false] {
            recover_crash_fixture(
                recording,
                Some(("video", cap_recording::instant_video::INCOMPLETE_MESSAGE)),
            );
        }
    }

    #[test]
    fn stopped_loss_without_a_marker_allows_only_local_remux() {
        recover_crash_fixture(
            false,
            Some(("reported", cap_recording::instant_video::INCOMPLETE_MESSAGE)),
        );
    }

    #[test]
    fn unreadable_upload_state_keeps_crash_recovery_local() {
        recover_crash_fixture(
            false,
            Some((
                "journal",
                crate::instant_integrity::Loss::Unverified.message(),
            )),
        );
    }

    fn recover_crash_fixture(recording: bool, loss: Option<(&str, &str)>) {
        use cap_enc_ffmpeg::segmented_stream::{
            SegmentMediaType, SegmentedVideoEncoder, SegmentedVideoEncoderConfig,
        };
        use cap_project::{
            InstantRecordingMeta, RecordingMeta, RecordingMetaInner, S3UploadMeta, UploadMeta,
            VideoUploadInfo,
        };
        ffmpeg::init().unwrap();
        let live = tempfile::tempdir().unwrap();
        let display = live.path().join("display");
        let info = cap_media_info::VideoInfo {
            pixel_format: cap_media_info::Pixel::NV12,
            width: 64,
            height: 64,
            time_base: ffmpeg::Rational(1, 1_000_000),
            frame_rate: ffmpeg::Rational(30, 1),
        };
        let mut encoder = SegmentedVideoEncoder::init(
            display.clone(),
            info,
            SegmentedVideoEncoderConfig {
                segment_duration: std::time::Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();
        for index in 0..300u64 {
            let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 64, 64);
            for plane in 0..frame.planes() {
                frame.data_mut(plane).fill((index % 200) as u8);
            }
            encoder
                .queue_frame(
                    frame,
                    std::time::Duration::from_nanos(index * 1_000_000_000 / 30),
                )
                .unwrap();
        }
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("crashed.cap");
        copy_tree(&display, &project.join("content/display"));
        encoder.finish().unwrap();

        let manifest_path = project.join("content/display/manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["is_complete"], Value::Bool(false));
        let finished = std::fs::read_dir(project.join("content/display"))
            .unwrap()
            .filter(|entry| {
                let name = entry.as_ref().unwrap().file_name();
                let name = name.to_string_lossy();
                name.starts_with("segment_") && name.ends_with(".m4s")
            })
            .count();
        assert!(
            finished >= 3,
            "the crash saved {finished} finished segments"
        );
        let segments = manifest["segments"].as_array_mut().unwrap();
        segments.truncate(1);
        segments.push(serde_json::json!({
            "path": "segment_002.m4s",
            "index": 2,
            "duration": 0.0,
            "is_complete": false,
            "file_size": null,
        }));
        std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(
            cap_recording::upload_resume::collect_segment_events(&project, false).is_err(),
            "a crashed recording must not be resumable before Recover"
        );
        let video = VideoUploadInfo {
            id: "crashedvideo01".into(),
            link: "https://cap.test/s/crashedvideo01".into(),
            config: S3UploadMeta {
                id: "crashedvideo01".into(),
            },
        };
        RecordingMeta {
            platform: None,
            project_path: project.clone(),
            pretty_name: "Crashed".into(),
            sharing: None,
            inner: RecordingMetaInner::Instant(InstantRecordingMeta::InProgress { recording }),
            upload: Some(UploadMeta::SegmentUpload {
                video_id: video.id.clone(),
                pre_created_video: video,
                recording_dir: project.clone(),
            }),
        }
        .save_for_project()
        .unwrap();

        let before = std::fs::read(&manifest_path).unwrap();
        let warning_path = |track: &str| match track {
            "journal" => project.join("instant-upload.json"),
            _ => project.join(format!("content/.instant-{track}-incomplete")),
        };
        if let Some(("reported", _)) = loss {
            preserve_instant_loss(
                &project,
                &Mutex::new(()),
                Some(crate::instant_integrity::Loss::Video),
            )
            .unwrap();
        }
        let original = loss
            .filter(|(track, _)| *track != "reported")
            .map(|(track, _)| {
                let path = warning_path(track);
                std::fs::write(&path, b"retained").unwrap();
                same_file::Handle::from_path(path).unwrap()
            });
        let saved_before = std::fs::read(project.join("recording-meta.json")).unwrap();
        recover_instant_recording(&project).unwrap();
        if matches!(loss, Some(("reported", _))) {
            assert_eq!(
                std::fs::read(project.join("recording-meta.json")).unwrap(),
                saved_before
            );
            assert!(recover_instant_recording(&project).is_err());
        }
        let output = ffmpeg::format::input(&project.join("content/output.mp4")).unwrap();
        let stream = output.streams().best(ffmpeg::media::Type::Video).unwrap();
        let local_duration = stream.duration() as f64 * f64::from(stream.time_base());
        if let Some((track, message)) = loss {
            let path = warning_path(track);
            if track == "reported" {
                assert!(!project.join("content/.instant-video-incomplete").exists());
            } else {
                assert_eq!(
                    original.unwrap(),
                    same_file::Handle::from_path(&path).unwrap()
                );
                assert_eq!(std::fs::read(path).unwrap(), b"retained");
            }
            assert!(local_duration > 0.0);
            assert_eq!(std::fs::read(&manifest_path).unwrap(), before);
            let saved = RecordingMeta::load_for_project(&project).unwrap();
            assert!(matches!(
                saved.inner,
                RecordingMetaInner::Instant(InstantRecordingMeta::Failed { error })
                    if error == message
            ));
            assert!(matches!(
                saved.upload,
                Some(UploadMeta::SegmentUpload { .. })
            ));
            assert!(cap_recording::upload_resume::collect_segment_events(&project, false).is_err());
            return;
        }
        let saved = RecordingMeta::load_for_project(&project).unwrap();
        assert!(matches!(
            saved.inner,
            RecordingMetaInner::Instant(InstantRecordingMeta::Complete { .. })
        ));
        let events = cap_recording::upload_resume::collect_segment_events(&project, false).unwrap();
        let video: Vec<_> = events
            .iter()
            .filter(|event| !event.is_init && event.media_type == SegmentMediaType::Video)
            .collect();
        assert_eq!(video.len(), finished);
        let uploaded_duration: f64 = video.iter().map(|event| event.duration).sum();
        assert!(
            (uploaded_duration - local_duration).abs() < 0.1,
            "uploaded {uploaded_duration} s, local {local_duration} s"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn instant_screen_requested_camera_cannot_bypass_processing_preparation() {
        let screen = ScreenCaptureTarget::Window {
            id: "1".parse().unwrap(),
        };
        for mode in [RecordingMode::Instant, RecordingMode::Studio] {
            for target in [&screen, &ScreenCaptureTarget::CameraOnly] {
                for camera_requested in [false, true] {
                    let required = mode == RecordingMode::Instant
                        && !matches!(target, ScreenCaptureTarget::CameraOnly)
                        && camera_requested;
                    for prepared in [false, true] {
                        assert_eq!(
                            validate_linux_camera_request(mode, target, camera_requested, prepared)
                                .is_ok(),
                            required == prepared,
                            "{mode:?}, {target:?}, camera={camera_requested}, prepared={prepared}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn recording_project_names_honor_mode_target_and_custom_datetime_formats() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 14, 7, 9)
            .single()
            .unwrap();

        assert_eq!(
            format_recording_project_name(
                Some(
                    "{recording_mode}-{mode}-{target_kind}-{target_name}-{date:DD/MM/YYYY}-{time:HH.mm}-{moment:YYYYMMDD_HHmmss}"
                ),
                "Example Window",
                "Window",
                RecordingMode::Instant,
                timestamp,
            ),
            "Instant-instant-Window-Example Window-25/08/2026-14.07-20260825_140709"
        );
    }

    #[test]
    fn recording_project_names_preserve_unknown_tokens_and_limit_target_length() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 9, 15, 0)
            .single()
            .unwrap();
        let target = "x".repeat(200);

        assert_eq!(
            format_recording_project_name(
                Some("{mode}-{target_name}-{unknown}"),
                &target,
                "Display",
                RecordingMode::Studio,
                timestamp,
            ),
            format!("studio-{}...-{{unknown}}", "x".repeat(180))
        );
    }

    #[test]
    fn recording_project_names_expand_filename_safe_random_tokens() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 9, 15, 0)
            .single()
            .unwrap();
        let name = format_recording_project_name(
            Some("{random}-{random:16}-{random:0}"),
            "Example Window",
            "Window",
            RecordingMode::Studio,
            timestamp,
        );
        let parts = name.split('-').collect::<Vec<_>>();

        assert_eq!(parts[0].len(), 10);
        assert_eq!(parts[1].len(), 16);
        assert!(
            parts[..2]
                .iter()
                .all(|part| part.chars().all(|character| character.is_ascii_hexdigit()))
        );
        assert_eq!(parts[2], "{random:0}");
    }

    #[test]
    fn recording_project_names_preserve_random_placeholder_in_window_title() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 9, 15, 0)
            .single()
            .unwrap();

        let name = format_recording_project_name(
            None,
            "Implement {random} placeholder",
            "Window",
            RecordingMode::Studio,
            timestamp,
        );

        assert!(name.contains("Implement {random} placeholder"));
    }

    #[test]
    fn recording_project_names_keep_a_custom_format_chrono_cannot_render() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 9, 15, 0)
            .single()
            .unwrap();

        assert_eq!(
            format_recording_project_name(
                Some("{date:YYYY 100%}-{moment:YYYY %Q}-{time:HH.mm}"),
                "Example Window",
                "Window",
                RecordingMode::Studio,
                timestamp,
            ),
            "{date:YYYY 100%}-{moment:YYYY %Q}-09.15"
        );
    }

    #[test]
    fn recording_project_names_keep_date_placeholders_in_window_title() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 8, 25, 9, 15, 0)
            .single()
            .unwrap();

        assert_eq!(
            format_recording_project_name(
                Some("{target_name} {date}"),
                "Notes {date} {time:100%}",
                "Window",
                RecordingMode::Studio,
                timestamp,
            ),
            "Notes {date} {time:100%} 2026-08-25"
        );
    }

    #[test]
    fn studio_and_instant_projects_are_named_by_the_project_name_template() {
        let timestamp = chrono::Local
            .with_ymd_and_hms(2026, 11, 6, 15, 29, 14)
            .single()
            .unwrap();
        let name = format_recording_project_name(
            None,
            "Untitled",
            "Window",
            RecordingMode::Studio,
            timestamp,
        );
        let project_path = std::path::Path::new("/recordings").join(project_bundle_filename(&name));

        assert_eq!(
            project_pretty_name(&project_path),
            "Untitled (Window) 2026-11-06 03.29 PM"
        );
    }

    #[test]
    fn window_title_with_windows_reserved_characters_creates_a_project_directory() {
        let filename = project_bundle_filename(
            "NATO fighter jets | News World | Metro News : / * ? < > (Window)",
        );
        assert!(filename.ends_with(".cap"));
        assert!(!filename.chars().any(|c| "\\/:*?\"<>|".contains(c)));

        #[cfg(windows)]
        {
            let base = temp_project("window-title");
            std::fs::create_dir(base.join(filename)).unwrap();
            std::fs::remove_dir_all(base).unwrap();
        }
    }

    fn temp_project(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "cap-gpui-config-{tag}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn desktop_icons_only_hide_when_the_recording_can_see_the_desktop() {
        let window = ScreenCaptureTarget::Window {
            id: "1".parse().unwrap(),
        };
        for mode in [RecordingMode::Studio, RecordingMode::Instant] {
            assert!(records_desktop(&test_display_target(), false, mode, false));
            assert!(records_desktop(&window, false, mode, false));
            assert!(!records_desktop(&window, true, mode, false));
            assert_eq!(
                records_desktop(&window, true, mode, true),
                mode == RecordingMode::Instant
            );
            for target in [
                ScreenCaptureTarget::AudioOnly,
                ScreenCaptureTarget::CameraOnly,
            ] {
                assert!(!records_desktop(&target, false, mode, true));
            }
        }
    }

    fn test_display_target() -> ScreenCaptureTarget {
        ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        }
    }

    #[tokio::test]
    async fn revoked_upload_response_preserves_actual_local_metadata_and_files() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = temp_project("revoked-upload");
        let metadata_lock = Mutex::new(());
        let video = cap_project::VideoUploadInfo {
            id: "revoked".into(),
            link: "https://example.invalid/s/revoked".into(),
            config: cap_project::S3UploadMeta {
                id: "revoked".into(),
            },
        };
        persist_in_progress_instant_meta(&dir, &video, true, &metadata_lock).unwrap();
        let original = std::fs::read(dir.join("recording-meta.json")).unwrap();
        let cancel = AtomicBool::new(false);
        let (response, received) = tokio::sync::oneshot::channel();
        let future = finish_instant_upload_locally(
            Some(&cancel),
            async { received.await.unwrap() },
            || persist_instant_upload_complete(&dir, &metadata_lock, Some(&cancel)),
            async { remove_uploaded_instant_recording(&dir, Some(&cancel)) },
        );
        tokio::pin!(future);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(1), &mut future)
                .await
                .is_err()
        );
        cancel.store(true, Ordering::Release);
        response.send(Ok(())).unwrap();
        assert!(future.await.is_err());
        assert_eq!(
            std::fs::read(dir.join("recording-meta.json")).unwrap(),
            original
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn revoked_local_upload_persist_cannot_begin_cleanup() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = temp_project("revoked-before-cleanup");
        let cancel = AtomicBool::new(false);
        let result = finish_instant_upload_locally(
            Some(&cancel),
            async { Ok(()) },
            || {
                cancel.store(true, Ordering::Release);
                Ok(())
            },
            async { remove_uploaded_instant_recording(&dir, Some(&cancel)) },
        )
        .await;
        assert!(result.is_err());
        assert!(dir.is_dir());
        assert!(remove_uploaded_instant_recording(&dir, Some(&cancel)).is_err());
        assert!(dir.is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn failed_local_upload_persist_after_remote_success_preserves_recording() {
        let dir = temp_project("failed-upload-persist");
        let result = finish_instant_upload_locally(
            None,
            async { Ok(()) },
            || anyhow::bail!("local metadata could not be saved"),
            async { remove_uploaded_instant_recording(&dir, None) },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("local metadata"));
        assert!(dir.is_dir());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_preserves_camera_only_presentation() {
        let dir = temp_project("animated-camera-only");
        let path = dir.join("project-config.json");
        let original = serde_json::to_vec(&cap_project::ProjectConfiguration::default()).unwrap();
        std::fs::write(&path, &original).unwrap();
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(cap_project::AnimatedGradientConfig::default()),
            ..Default::default()
        };
        assert!(!apply_animated_gradient_to_project_config(
            &dir,
            &ScreenCaptureTarget::CameraOnly,
            &library,
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(apply_animated_gradient_to_project_config(
            &dir,
            &test_display_target(),
            &library,
        ));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["background"]["source"]["type"], "animatedGradient");
        assert_eq!(
            written["background"]["padding"],
            crate::editor_sidebar::DEFAULT_BACKGROUND_PADDING
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_is_inactive_without_selection_and_config() {
        let dir = temp_project("animated-inactive");
        let path = dir.join("project-config.json");
        let original = serde_json::to_vec(&cap_project::ProjectConfiguration::default()).unwrap();
        std::fs::write(&path, &original).unwrap();
        for library in [
            cap_project::AnimatedGradientLibrary {
                selected: false,
                last_used: Some(cap_project::AnimatedGradientConfig::default()),
                ..Default::default()
            },
            cap_project::AnimatedGradientLibrary {
                selected: true,
                ..Default::default()
            },
        ] {
            assert!(!apply_animated_gradient_to_project_config(
                &dir,
                &test_display_target(),
                &library
            ));
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_applies_normalized_config_and_visible_padding() {
        let dir = temp_project("animated-new-project");
        let path = dir.join("project-config.json");
        cap_project::ProjectConfiguration::default()
            .write(&dir)
            .unwrap();
        let mut gradient = cap_project::AnimatedGradientConfig::from_seed(73);
        gradient.motion_speed = 800.;
        gradient.flow_scale = 0.;
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(gradient.clone()),
            ..Default::default()
        };
        assert!(apply_animated_gradient_to_project_config(
            &dir,
            &test_display_target(),
            &library
        ));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["background"]["source"]["type"], "animatedGradient");
        assert_eq!(
            written["background"]["source"]["config"],
            serde_json::to_value(gradient.normalized()).unwrap()
        );
        assert_eq!(
            written["background"]["padding"],
            crate::editor_sidebar::DEFAULT_BACKGROUND_PADDING
        );
        assert!(!apply_animated_gradient_to_project_config(
            &dir,
            &test_display_target(),
            &library
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_preserves_unknown_fields_and_edits() {
        let dir = temp_project("animated-preserve");
        let path = dir.join("project-config.json");
        let original = serde_json::json!({
            "background": {
                "source": {"type": "color", "value": [255, 255, 255], "alpha": 255, "futureSourceField": 42},
                "padding": 18.0,
                "rounding": 27.0,
                "futureBackgroundField": {"preserved": true}
            },
            "timeline": {"segments": [{"recordingClip": 0, "start": 0.0, "end": 3.0}]},
            "clips": [{"aFutureClipField": [1, 2, 3]}],
            "camera": {"backgroundBlur": {"mode": "heavy"}},
            "aFieldFromANewerBuild": 42
        });
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        let gradient = cap_project::AnimatedGradientConfig::default();
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(gradient.clone()),
            ..Default::default()
        };
        assert!(apply_animated_gradient_to_project_config(
            &dir,
            &test_display_target(),
            &library
        ));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut expected = original;
        expected["background"]["source"] = serde_json::json!({
            "type": "animatedGradient",
            "config": gradient.normalized(),
            "futureSourceField": 42
        });
        assert_eq!(written, expected);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_leaves_malformed_projects_untouched() {
        let dir = temp_project("animated-malformed");
        let path = dir.join("project-config.json");
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(cap_project::AnimatedGradientConfig::default()),
            ..Default::default()
        };
        assert!(!apply_animated_gradient_to_project_config(
            &dir,
            &test_display_target(),
            &library
        ));
        assert!(!path.exists());
        for original in [
            "{ not valid JSON",
            "[]",
            "{}",
            "{\"background\":[]}",
            "{\"background\":{\"source\":null}}",
            "{\"background\":{\"source\":{\"type\":\"color\",\"value\":[255,255,255],\"alpha\":255},\"padding\":\"invalid\"}}",
        ] {
            std::fs::write(&path, original).unwrap();
            assert!(!apply_animated_gradient_to_project_config(
                &dir,
                &test_display_target(),
                &library
            ));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn animated_gradient_preference_does_not_replace_custom_sources() {
        let dir = temp_project("animated-custom");
        let path = dir.join("project-config.json");
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(cap_project::AnimatedGradientConfig::default()),
            ..Default::default()
        };
        for source in [
            serde_json::json!({"type": "wallpaper", "path": "macOS/tahoe-dark"}),
            serde_json::json!({"type": "image", "path": "custom.png"}),
            serde_json::json!({"type": "color", "value": [254, 255, 255], "alpha": 255}),
            serde_json::json!({"type": "color", "value": [255, 255, 255], "alpha": 0}),
            serde_json::json!({"type": "gradient", "from": [255, 0, 0], "to": [0, 0, 255]}),
            serde_json::json!({"type": "animatedGradient", "config": cap_project::AnimatedGradientConfig::from_seed(99)}),
        ] {
            let original = serde_json::to_vec(
                &serde_json::json!({"background": {"source": source, "padding": 0}}),
            )
            .unwrap();
            std::fs::write(&path, &original).unwrap();
            assert!(!apply_animated_gradient_to_project_config(
                &dir,
                &test_display_target(),
                &library
            ));
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn preserved_instant_project(tag: &str) -> PathBuf {
        let dir = temp_project(tag);
        std::fs::write(
            dir.join("recording-meta.json"),
            r#"{"pretty_name":"Preserved capture","sharing":null,"recording":true,"upload":{"state":"Failed","error":"offline"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("partial-media"), b"preserved media").unwrap();
        dir
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn preserved_instant_joined_results_stop_actual_metadata_without_publication() {
        for capture_failed in [false, true] {
            let dir = preserved_instant_project("preserved-joined");
            let builder =
                instant_recording::Actor::builder(PathBuf::new(), ScreenCaptureTarget::CameraOnly);
            let lifecycle = builder.lifecycle();
            drop(builder);
            let (joined, result) = joined_instant_result(lifecycle, async move {
                if capture_failed {
                    Err(anyhow!("required audio failed"))
                } else {
                    Ok(())
                }
            })
            .await;
            assert!(joined);
            let result =
                persist_preserved_instant_stop(&dir, Some(&Mutex::new(())), joined, result);
            if capture_failed {
                assert_eq!(result.unwrap_err().to_string(), "required audio failed");
            } else {
                result.unwrap();
            }
            let meta = cap_project::RecordingMeta::load_for_project(&dir).unwrap();
            assert!(matches!(
                meta.inner,
                cap_project::RecordingMetaInner::Instant(
                    cap_project::InstantRecordingMeta::InProgress { recording: false }
                )
            ));
            assert!(matches!(
                meta.upload,
                Some(cap_project::UploadMeta::Failed { error }) if error == "offline"
            ));
            assert!(meta.sharing.is_none());
            assert_eq!(
                std::fs::read(dir.join("partial-media")).unwrap(),
                b"preserved media"
            );
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn preserved_instant_pending_join_does_not_write_stopped_metadata_early() {
        let dir = preserved_instant_project("preserved-pending");
        let original = std::fs::read(dir.join("recording-meta.json")).unwrap();
        let (joined_tx, joined_rx) = tokio::sync::oneshot::channel();
        let future = async {
            let (joined, result) = run_instant_operation(
                async { Err::<(), _>(anyhow!("capture failed before join")) },
                || {},
                async { joined_rx.await.unwrap() },
            )
            .await;
            persist_preserved_instant_stop(&dir, Some(&Mutex::new(())), joined, result)
        };
        tokio::pin!(future);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut future)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(dir.join("recording-meta.json")).unwrap(),
            original
        );
        joined_tx.send(InstantQuiescence::Joined).unwrap();
        assert_eq!(
            future.await.unwrap_err().to_string(),
            "capture failed before join"
        );
        let meta = cap_project::RecordingMeta::load_for_project(&dir).unwrap();
        assert!(matches!(
            meta.inner,
            cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { recording: false }
            )
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn preserved_instant_unconfirmed_results_leave_actual_metadata_untouched() {
        for state in [InstantQuiescence::Pending, InstantQuiescence::Unconfirmed] {
            for capture_failed in [false, true] {
                let dir = preserved_instant_project("preserved-unconfirmed");
                let original = std::fs::read(dir.join("recording-meta.json")).unwrap();
                let (joined, result) = run_instant_operation(
                    async move {
                        if capture_failed {
                            Err(anyhow!("capture failed"))
                        } else {
                            Ok(())
                        }
                    },
                    || {},
                    async move { state },
                )
                .await;
                assert!(!joined);
                assert!(
                    persist_preserved_instant_stop(&dir, Some(&Mutex::new(())), joined, result)
                        .is_err()
                );
                assert_eq!(
                    std::fs::read(dir.join("recording-meta.json")).unwrap(),
                    original
                );
                assert!(dir.join("partial-media").is_file());
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preserved_instant_metadata_io_error_retains_first_capture_failure_and_files() {
        for capture_failed in [false, true] {
            let dir = preserved_instant_project("preserved-metadata-io");
            std::fs::remove_file(dir.join("recording-meta.json")).unwrap();
            let result = persist_preserved_instant_stop(
                &dir,
                Some(&Mutex::new(())),
                true,
                if capture_failed {
                    Err(anyhow!("original capture error"))
                } else {
                    Ok(())
                },
            );
            let error = result.unwrap_err().to_string();
            if capture_failed {
                assert_eq!(error, "original capture error");
            } else {
                assert!(error.contains("loading recording metadata"));
            }
            assert_eq!(
                std::fs::read(dir.join("partial-media")).unwrap(),
                b"preserved media"
            );
            assert!(!dir.join("recording-meta.json").exists());
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preserved_instant_missing_upload_lock_never_rewrites_metadata() {
        let dir = preserved_instant_project("preserved-missing-lock");
        let original = std::fs::read(dir.join("recording-meta.json")).unwrap();
        assert!(persist_preserved_instant_stop(&dir, None, true, Ok(())).is_err());
        assert_eq!(
            persist_preserved_instant_stop(&dir, None, true, Err(anyhow!("capture failed")))
                .unwrap_err()
                .to_string(),
            "capture failed"
        );
        assert_eq!(
            std::fs::read(dir.join("recording-meta.json")).unwrap(),
            original
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stopped_instant_metadata_preserves_recovery_and_upload_state() {
        let dir = temp_project("instant-stopped");
        std::fs::write(
            dir.join("recording-meta.json"),
            r#"{"pretty_name":"Storage test","sharing":null,"recording":true,"upload":{"state":"Failed","error":"offline"}}"#,
        )
        .unwrap();
        mark_instant_recording_stopped(&dir, &std::sync::Mutex::new(())).unwrap();
        let meta = cap_project::RecordingMeta::load_for_project(&dir).unwrap();
        assert!(matches!(
            meta.inner,
            cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { recording: false }
            )
        ));
        assert!(matches!(
            meta.upload,
            Some(cap_project::UploadMeta::Failed { error }) if error == "offline"
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn warning_survives_stopped_recording_restart_without_a_marker() {
        use crate::instant_integrity::Loss;
        use cap_project::{InstantRecordingMeta, RecordingMeta, RecordingMetaInner};
        for loss in [Loss::Video, Loss::Audio, Loss::Both, Loss::Unverified] {
            let project = tempfile::tempdir().unwrap();
            let path = project.path();
            let video = cap_project::VideoUploadInfo {
                id: "id".into(),
                link: "https://example.invalid/s/id".into(),
                config: cap_project::S3UploadMeta { id: "id".into() },
            };
            let lock = Mutex::new(());
            let content = path.join("content");
            std::fs::create_dir(&content).unwrap();
            let output = content.join("output.mp4");
            std::fs::write(&output, b"local camera movie").unwrap();
            let original = same_file::Handle::from_path(&output).unwrap();
            persist_in_progress_instant_meta(path, &video, false, &lock).unwrap();
            crate::upload::queue::record_capture(path, &video, false, true).unwrap();
            preserve_instant_loss(path, &lock, Some(loss)).unwrap();
            mark_instant_recording_stopped(path, &lock).unwrap();
            let meta = RecordingMeta::load_for_project(path).unwrap();
            assert!(
                matches!(&meta.inner,RecordingMetaInner::Instant(InstantRecordingMeta::Failed{error}) if error == loss.message())
            );
            assert!(meta.sharing.is_none());
            let state = crate::upload::queue::read_state(path).unwrap().unwrap();
            assert_eq!(state.last_error.as_deref(), Some(loss.message()));
            assert!(!state.can_retry());
            assert!(persist_instant_upload_complete(path, &lock, None).is_err());
            let mut stale = meta.clone();
            stale.inner = RecordingMetaInner::Instant(InstantRecordingMeta::Complete {
                fps: 30,
                sample_rate: None,
            });
            assert!(save_instant_metadata(&stale).is_err());
            assert_eq!(
                crate::upload::require_project_uploadable(path).unwrap_err(),
                loss.message()
            );
            assert_eq!(std::fs::read(&output).unwrap(), b"local camera movie");
            assert_eq!(original, same_file::Handle::from_path(&output).unwrap());
            assert_eq!(std::fs::read_dir(content).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn unconfirmed_shutdown_retains_the_active_flag_without_a_journal() {
        use crate::instant_integrity::Loss;
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let lock = Arc::new(Mutex::new(()));
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        let video = cap_project::VideoUploadInfo {
            id: "id".into(),
            link: "https://example.invalid/s/id".into(),
            config: cap_project::S3UploadMeta { id: "id".into() },
        };
        persist_in_progress_instant_meta(project, &video, true, &lock).unwrap();
        let path = project.join("recording-meta.json");
        let before = std::fs::read(&path).unwrap();
        preserve_unconfirmed_loss(project.to_path_buf(), Some(lock.clone())).await;
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let audio = content.join(".instant-audio-incomplete");
        std::fs::write(&audio, []).unwrap();
        preserve_unconfirmed_loss(project.to_path_buf(), Some(lock.clone())).await;
        std::fs::remove_file(audio).unwrap();
        let video = content.join(".instant-video-incomplete");
        std::fs::write(&video, []).unwrap();
        preserve_unconfirmed_loss(project.to_path_buf(), Some(lock)).await;
        std::fs::remove_file(video).unwrap();
        let meta = cap_project::RecordingMeta::load_for_project(project).unwrap();
        assert!(matches!(
            meta.inner,
            cap_project::RecordingMetaInner::Instant(
                cap_project::InstantRecordingMeta::InProgress { recording: true }
            )
        ));
        assert_eq!(Loss::from_meta(&meta), Some(Loss::Both));
        assert!(meta.sharing.is_none());
        assert!(crate::upload::require_project_uploadable(project).is_err());
    }

    #[test]
    fn video_loss_after_metadata_write_preserves_the_in_progress_original() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let content = project.join("content");
        std::fs::create_dir(&content).unwrap();
        let path = project.join("recording-meta.json");
        let original = br#"{"pretty_name":"Late warning","recording":false}"#;
        std::fs::write(&path, original).unwrap();
        let mut complete = cap_project::RecordingMeta::load_for_project(project).unwrap();
        complete.inner =
            cap_project::RecordingMetaInner::Instant(cap_project::InstantRecordingMeta::Complete {
                fps: 30,
                sample_rate: None,
            });
        let next = serde_json::to_vec(&complete).unwrap();
        let marker = content.join(".instant-video-incomplete");
        let mut identity = None;
        let result = write_instant_metadata(
            project,
            |file| {
                std::io::Write::write_all(file, &next)?;
                std::fs::write(&marker, b"late")?;
                identity = Some(same_file::Handle::from_path(&marker)?);
                Ok(())
            },
            || {
                crate::upload::require_recording_uploadable(project, &complete)
                    .map_err(std::io::Error::other)
            },
        );
        assert!(result.is_err());
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(
            identity.unwrap(),
            same_file::Handle::from_path(&marker).unwrap()
        );
        assert_eq!(std::fs::read(marker).unwrap(), b"late");
        assert_eq!(std::fs::read_dir(project).unwrap().count(), 2);
    }

    #[test]
    fn failed_instant_metadata_write_preserves_the_previous_recording_state() {
        let dir = temp_project("instant-metadata-write-failure");
        let original = br#"{"pretty_name":"Storage test","sharing":null,"recording":true}"#;
        let path = dir.join("recording-meta.json");
        std::fs::write(&path, original).unwrap();

        let result = write_instant_metadata(
            &dir,
            |file| {
                std::io::Write::write_all(file, b"{partial")?;
                Err(std::io::Error::other("simulated disk full"))
            },
            || Ok(()),
        );

        assert!(result.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_instant_upload_preserves_resumable_identity_and_audio_intent() {
        let dir = temp_project("upload-identity");
        let video = cap_project::VideoUploadInfo {
            id: "saved-video".into(),
            link: "https://example.invalid/s/saved-video".into(),
            config: cap_project::S3UploadMeta {
                id: "saved-video".into(),
            },
        };
        let metadata_lock = Mutex::new(());
        persist_in_progress_instant_meta(&dir, &video, true, &metadata_lock).unwrap();
        crate::upload::queue::record_capture(&dir, &video, true, true).unwrap();
        persist_instant_upload_failure(&dir, "offline", &metadata_lock).unwrap();
        let meta = cap_project::RecordingMeta::load_for_project(&dir).unwrap();
        assert!(
            matches!(meta.upload, Some(cap_project::UploadMeta::SegmentUpload { video_id, .. }) if video_id == "saved-video")
        );
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("instant-upload.json")).unwrap())
                .unwrap();
        assert_eq!(state["requested_audio"], true);
        assert_eq!(state["last_error"], "offline");
        assert_eq!(state["phase"], "Retrying");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn concurrent_instant_metadata_updates_stay_valid_and_recoverable() {
        for finalized in [false, true] {
            let dir = temp_project("instant-metadata-race");
            let initial = serde_json::json!({
                "pretty_name": "Race test",
                "sharing": null,
                "recording": true,
                "upload": { "state": "Failed", "error": "old" },
            });
            std::fs::write(
                dir.join("recording-meta.json"),
                serde_json::to_vec(&initial).unwrap(),
            )
            .unwrap();

            let metadata_lock = Arc::new(std::sync::Mutex::new(()));
            let barrier = Arc::new(Barrier::new(2));
            let stopped_dir = dir.clone();
            let stopped_lock = metadata_lock.clone();
            let stopped_barrier = barrier.clone();
            let failed_dir = dir.clone();
            let failed_lock = metadata_lock.clone();
            let failed_barrier = barrier.clone();
            std::thread::scope(|scope| {
                let stopped = scope.spawn(move || {
                    stopped_barrier.wait();
                    if finalized {
                        let completed = instant_recording::CompletedRecording {
                            project_path: stopped_dir,
                            screen_output_size: None,
                            display_source: ScreenCaptureTarget::CameraOnly,
                            meta: cap_project::InstantRecordingMeta::Complete {
                                fps: 30,
                                sample_rate: Some(48_000),
                            },
                            health: cap_recording::RecordingHealth::Healthy,
                            clean_completion: None,
                        };
                        let video = cap_project::VideoUploadInfo {
                            id: "test".into(),
                            link: "https://example.invalid/s/test".into(),
                            config: cap_project::S3UploadMeta { id: "test".into() },
                        };
                        persist_instant_meta(&completed, &video, &stopped_lock)
                    } else {
                        mark_instant_recording_stopped(&stopped_dir, &stopped_lock)
                    }
                });
                let failed = scope.spawn(move || {
                    failed_barrier.wait();
                    persist_instant_upload_failure(&failed_dir, "offline", &failed_lock)
                });
                stopped.join().unwrap().unwrap();
                failed.join().unwrap().unwrap();
            });

            let meta = cap_project::RecordingMeta::load_for_project(&dir).unwrap();
            assert!(matches!(
                (finalized, meta.inner),
                (
                    false,
                    cap_project::RecordingMetaInner::Instant(
                        cap_project::InstantRecordingMeta::InProgress { recording: false },
                    )
                ) | (
                    true,
                    cap_project::RecordingMetaInner::Instant(
                        cap_project::InstantRecordingMeta::Complete {
                            fps: 30,
                            sample_rate: Some(48_000)
                        },
                    )
                )
            ));
            assert!(matches!(
                meta.upload,
                Some(cap_project::UploadMeta::Failed { error }) if error == "offline"
            ));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    fn default_preset_store(config: serde_json::Value) -> crate::presets::PresetsStore {
        crate::presets::PresetsStore {
            presets: vec![
                crate::presets::PresetEntry {
                    name: "Other".into(),
                    config: serde_json::json!({ "background": { "padding": 5.0 } }),
                },
                crate::presets::PresetEntry {
                    name: "Mine".into(),
                    config,
                },
            ],
            default: Some(1),
        }
    }

    #[test]
    fn a_new_recording_opens_with_the_default_preset_and_keeps_its_timeline() {
        let dir = temp_project("default-preset");
        let recorded: cap_project::ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 1, "start": 0.5, "end": 3.0, "timescale": 1.0 }],
                "zoomSegments": []
            },
            "clips": [{ "index": 0, "offsets": { "mic": -0.125 } }]
        }))
        .unwrap();
        recorded.write(&dir).unwrap();
        let mut styled = cap_project::ProjectConfiguration::default();
        styled.background.padding = 24.0;
        styled.camera.size = 45.0;
        let presets = default_preset_store(crate::presets::preset_config(&styled));

        assert!(apply_default_preset_to_project_config(&dir, &presets));

        let opened = cap_project::ProjectConfiguration::load(&dir).unwrap();
        assert_eq!(opened.background.padding, 24.0);
        assert_eq!(opened.camera.size, 45.0);
        assert_eq!(
            serde_json::to_value(&opened.timeline).unwrap(),
            serde_json::to_value(&recorded.timeline).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&opened.clips).unwrap(),
            serde_json::to_value(&recorded.clips).unwrap()
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_usable_default_preset_leaves_a_new_recording_untouched() {
        let dir = temp_project("no-default-preset");
        cap_project::ProjectConfiguration::default()
            .write(&dir)
            .unwrap();
        let original = std::fs::read(dir.join("project-config.json")).unwrap();
        let mut presets = default_preset_store(serde_json::json!({ "background": 42 }));
        assert!(!apply_default_preset_to_project_config(&dir, &presets));
        presets.default = None;
        assert!(!apply_default_preset_to_project_config(&dir, &presets));
        assert_eq!(
            std::fs::read(dir.join("project-config.json")).unwrap(),
            original
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The bridge writes exactly `camera.backgroundBlur.mode` and nothing else
    /// -- the whole reason it is a raw-JSON merge and not a typed round trip.
    /// `ProjectConfiguration` here models a dozen sections this app has no
    /// types for, and serializing our idea of the file back over it would drop
    /// the user's timeline.
    #[test]
    fn bridging_blur_preserves_every_other_key() {
        let dir = temp_project("preserve");
        let original = serde_json::json!({
            "aspectRatio": null,
            "background": { "source": { "type": "wallpaper", "path": "sequoia/1" } },
            "camera": {
                "hide": false,
                "size": 30.0,
                "shape": "square",
                "backgroundBlur": { "mode": "off" }
            },
            "timeline": { "segments": [{ "recordingClip": 0, "start": 0.0, "end": 3.0 }] },
            "aFieldFromANewerBuild": 42
        });
        std::fs::write(
            dir.join("project-config.json"),
            serde_json::to_vec_pretty(&original).unwrap(),
        )
        .unwrap();

        assert!(apply_camera_blur_to_project_config(&dir, BlurMode::Light));

        let written: Value =
            serde_json::from_slice(&std::fs::read(dir.join("project-config.json")).unwrap())
                .unwrap();
        assert_eq!(written["camera"]["backgroundBlur"]["mode"], "light");
        assert_eq!(written["camera"]["size"], 30.0);
        assert_eq!(written["camera"]["shape"], "square");
        assert_eq!(written["background"], original["background"]);
        assert_eq!(written["timeline"], original["timeline"]);
        assert_eq!(written["aFieldFromANewerBuild"], 42);
        assert_eq!(
            written.as_object().unwrap().len(),
            original.as_object().unwrap().len(),
            "no keys added or dropped"
        );

        // Heavy overwrites Light in place, and Off is written just as
        // explicitly -- `project_config_from_recording` always assigns the
        // field, it does not skip the default.
        assert!(apply_camera_blur_to_project_config(&dir, BlurMode::Heavy));
        let written: Value =
            serde_json::from_slice(&std::fs::read(dir.join("project-config.json")).unwrap())
                .unwrap();
        assert_eq!(written["camera"]["backgroundBlur"]["mode"], "heavy");

        assert!(apply_camera_blur_to_project_config(&dir, BlurMode::Off));
        let written: Value =
            serde_json::from_slice(&std::fs::read(dir.join("project-config.json")).unwrap())
                .unwrap();
        assert_eq!(written["camera"]["backgroundBlur"]["mode"], "off");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn bridging_camera_placement_preserves_unknown_fields_and_saved_edits() {
        let dir = temp_project("camera-placement");
        let path = dir.join("project-config.json");
        let original = serde_json::json!({
            "camera": {
                "size": 41.0,
                "mirror": true,
                "manualPosition": { "x": 0.1, "y": 0.9 },
                "position": { "x": "right", "y": "bottom", "futureAxis": 1 },
                "backgroundBlur": { "mode": "light", "futureSetting": 123 },
                "futureCameraSetting": "retained"
            },
            "timeline": { "segments": [{ "start": 1.0, "end": 7200.0 }] },
            "futureProjectSetting": [1, 2, 3]
        });
        let placement = cap_recording::camera_placement::RecordingCameraPlacement::from_bounds(
            [860.0, 20.0, 200.0, 200.0],
            [0.0, 0.0, 1920.0, 1080.0],
        )
        .unwrap();
        for blur in [BlurMode::Off, BlurMode::Remove] {
            std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
            assert!(apply_camera_preview_to_project_config(
                &dir,
                blur,
                Some(placement),
                None
            ));
            let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let mut expected = original.clone();
            expected["camera"]["backgroundBlur"]["mode"] = blur_mode_json(blur).into();
            expected["camera"]["manualPosition"] = Value::Null;
            expected["camera"]["position"]["x"] = "center".into();
            expected["camera"]["position"]["y"] = "top".into();
            assert_eq!(written, expected);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bridging_preview_shape_sets_only_the_shape_keys() {
        use crate::store::CameraShape;
        let dir = temp_project("camera-shape");
        let path = dir.join("project-config.json");
        let original = serde_json::json!({
            "camera": {
                "size": 41.0,
                "mirror": true,
                "hide": false,
                "shadow": 12.0,
                "manualPosition": { "x": 0.1, "y": 0.9 },
                "position": { "x": "right", "y": "bottom" },
                "rounding": 40.0,
                "roundingType": "squircle",
                "shape": "square",
                "backgroundBlur": { "mode": "off" },
                "futureCameraSetting": "retained"
            },
            "futureProjectSetting": [1, 2, 3]
        });
        for (shape, json_shape, rounding, rounding_type) in [
            (CameraShape::Round, "square", 100.0, "rounded"),
            (CameraShape::Square, "square", 25.0, "squircle"),
            (CameraShape::Full, "source", 25.0, "squircle"),
        ] {
            std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
            assert!(apply_camera_preview_to_project_config(
                &dir,
                BlurMode::Off,
                None,
                Some(shape)
            ));
            let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            let mut expected = original.clone();
            expected["camera"]["shape"] = json_shape.into();
            expected["camera"]["rounding"] = rounding.into();
            expected["camera"]["roundingType"] = rounding_type.into();
            assert_eq!(written, expected, "{shape:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bridged_preview_shape_matches_the_preparing_presentation() {
        use crate::store::CameraShape;
        let dir = temp_project("camera-shape-parity");
        let path = dir.join("project-config.json");
        let placement = cap_recording::camera_placement::RecordingCameraPlacement::from_bounds(
            [860.0, 20.0, 200.0, 200.0],
            [0.0, 0.0, 1920.0, 1080.0],
        )
        .unwrap();
        let mut preset = cap_project::ProjectConfiguration::default();
        preset.camera.rounding = 10.0;
        preset.camera.size = 44.0;
        preset.camera.mirror = true;
        for shape in [CameraShape::Round, CameraShape::Square, CameraShape::Full] {
            std::fs::write(&path, serde_json::to_vec(&preset).unwrap()).unwrap();
            assert!(apply_camera_preview_to_project_config(
                &dir,
                BlurMode::Off,
                Some(placement),
                Some(shape)
            ));
            let finalized = cap_project::ProjectConfiguration::load(&dir).unwrap();
            let mut shown = preset.clone();
            apply_preview_shape(&mut shown.camera, shape);
            placement.apply(&mut shown.camera);
            assert_eq!(
                serde_json::to_value(&finalized.camera).unwrap(),
                serde_json::to_value(&shown.camera).unwrap(),
                "{shape:?}"
            );
            assert_eq!(finalized.camera.size, 44.0);
            assert!(finalized.camera.mirror);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_studio_picture_counts_only_without_a_recorded_camera() {
        let dir = temp_project("camera-picture");
        assert_eq!(studio_camera_picture(&dir, false), None);
        std::fs::create_dir_all(dir.join("content/images")).unwrap();
        std::fs::write(dir.join(STUDIO_CAMERA_PICTURE), b"jpeg").unwrap();
        assert_eq!(
            studio_camera_picture(&dir, false).as_deref(),
            Some(STUDIO_CAMERA_PICTURE)
        );
        assert_eq!(studio_camera_picture(&dir, true), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_studio_picture_is_written_without_touching_other_keys() {
        let dir = temp_project("camera-picture-config");
        let path = dir.join("project-config.json");
        let original = serde_json::json!({
            "camera": { "hide": false, "futureCameraSetting": "retained" },
            "futureProjectSetting": [1, 2, 3]
        });
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
        assert!(set_project_camera_picture(&dir, STUDIO_CAMERA_PICTURE));
        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut expected = original.clone();
        expected["cameraPicture"] = STUDIO_CAMERA_PICTURE.into();
        assert_eq!(written, expected);
        assert_eq!(
            cap_project::ProjectConfiguration::load(&dir)
                .unwrap()
                .camera_picture
                .as_deref(),
            Some(STUDIO_CAMERA_PICTURE)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn preparing_and_final_shape_use_the_saved_shape_without_a_snapshot() {
        use crate::store::CameraShape;
        let snapshot = StudioCameraSnapshot {
            blur: BlurMode::Off,
            shape: CameraShape::Full,
            placement: None,
        };
        let saved = || CameraShape::Round;
        assert_eq!(
            recorded_camera_shape_with(true, Some(snapshot), saved),
            Some(CameraShape::Full)
        );
        assert_eq!(
            recorded_camera_shape_with(true, None, saved),
            Some(CameraShape::Round)
        );
        assert_eq!(
            recorded_camera_shape_with(false, Some(snapshot), saved),
            None
        );
        assert_eq!(recorded_camera_shape_with(false, None, saved), None);
    }

    #[test]
    fn a_round_preview_records_a_circle_not_the_default_squircle() {
        let mut camera = cap_project::Camera::default();
        assert_eq!(camera.rounding_type, cap_project::CornerStyle::Squircle);
        apply_preview_shape(&mut camera, crate::store::CameraShape::Round);
        assert!(matches!(camera.shape, cap_project::CameraShape::Square));
        assert_eq!(camera.rounding, 100.0);
        assert_eq!(camera.rounding_type, cap_project::CornerStyle::Rounded);
    }

    #[test]
    fn notch_overlay_is_enabled_without_touching_other_settings() {
        let dir = temp_project("notch-overlay");
        let path = dir.join("project-config.json");
        let mut original =
            serde_json::to_value(cap_project::ProjectConfiguration::default()).unwrap();
        original["background"]["future"] = 7.into();
        original["futureProjectSetting"] = true.into();
        std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();

        enable_notch_overlay(&dir).unwrap();

        let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["background"]["future"], 7);
        assert_eq!(written["futureProjectSetting"], true);
        let parsed: cap_project::ProjectConfiguration = serde_json::from_value(written).unwrap();
        assert!(parsed.background.notch.is_some_and(|notch| notch.enabled));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A config written by a build that predates `backgroundBlur` (or one that
    /// never had a camera section at all) gets the key created rather than
    /// being skipped.
    #[test]
    fn bridging_blur_creates_the_missing_section() {
        let dir = temp_project("create");
        std::fs::write(dir.join("project-config.json"), br#"{"aspectRatio":null}"#).unwrap();

        assert!(apply_camera_blur_to_project_config(&dir, BlurMode::Heavy));

        let written: Value =
            serde_json::from_slice(&std::fs::read(dir.join("project-config.json")).unwrap())
                .unwrap();
        assert_eq!(written["camera"]["backgroundBlur"]["mode"], "heavy");
        assert!(written.get("aspectRatio").is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The store rule, on the other shared file: a config that does not parse
    /// is never replaced. Overwriting it would delete the user's edit.
    #[test]
    fn a_corrupt_project_config_is_never_overwritten() {
        let dir = temp_project("corrupt");
        let path = dir.join("project-config.json");
        std::fs::write(&path, b"{ this is not json").unwrap();

        assert!(!apply_camera_blur_to_project_config(&dir, BlurMode::Light));
        assert_eq!(std::fs::read(&path).unwrap(), b"{ this is not json");

        // And a project with no config at all is a no-op, not a fresh file:
        // the config is cap-recording's to write.
        let empty = temp_project("empty");
        assert!(!apply_camera_blur_to_project_config(
            &empty,
            BlurMode::Light
        ));
        assert!(!empty.join("project-config.json").exists());

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&empty).ok();
    }

    /// The delete guard refuses anything that could reach outside the
    /// recordings library -- `..` components before any IO at all, and a path
    /// that is not under the library root. (The happy path is exercised by
    /// the editor-append flow; it depends on the user's configured library
    /// location, which a unit test must not touch.)
    #[test]
    fn recording_delete_guards_the_library_root() {
        assert!(delete_recording_directory(std::path::Path::new("/tmp/../etc")).is_err());
        assert!(
            delete_recording_directory(std::path::Path::new(
                "/System/definitely-not-the-cap-library.cap"
            ))
            .is_err()
        );
    }

    /// The spelling has to match `BackgroundBlurMode`'s serde exactly or the
    /// editor's `#[serde(default)]` would quietly swallow the value.
    #[test]
    fn blur_modes_use_the_project_crates_spelling() {
        for (mode, json) in [
            (BlurMode::Off, "off"),
            (BlurMode::Light, "light"),
            (BlurMode::Heavy, "heavy"),
            (BlurMode::Remove, "remove"),
        ] {
            assert_eq!(blur_mode_json(mode), json);
            let parsed: cap_project::BackgroundBlurMode =
                serde_json::from_value(Value::String(json.to_string()))
                    .expect("the project crate parses what we write");
            assert_eq!(
                serde_json::to_value(parsed).unwrap(),
                Value::String(json.to_string())
            );
        }
    }
}

#[cfg(test)]
mod capture_stop_contract_tests {
    use super::*;

    #[tokio::test]
    async fn failed_capture_stop_retains_retry_and_never_runs_finalization() {
        let (stopped, result) = finish_after_capture_stop(
            async { (false, Err(anyhow!("cleanup unconfirmed"))) },
            |(): ()| async { panic!("Failed capture must not finalize") },
        )
        .await;
        assert!(!stopped);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("cleanup unconfirmed")
        );
    }

    #[tokio::test]
    async fn failed_finalization_after_confirmed_capture_stop_is_safe_to_release() {
        let (stopped, result) = finish_after_capture_stop(async { (true, Ok(())) }, |()| async {
            anyhow::bail!("remux failed")
        })
        .await;
        assert!(stopped);
        assert!(result.unwrap_err().to_string().contains("remux failed"));
    }

    #[tokio::test]
    async fn pending_capture_stop_cannot_finalize_or_acknowledge_success() {
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let future = finish_after_capture_stop(async { stop_rx.await.unwrap() }, |()| async {
            Ok(PathBuf::from("saved-project"))
        });
        tokio::pin!(future);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut future)
                .await
                .is_err()
        );
        stop_tx.send((true, Ok(()))).unwrap();
        let (stopped, result) = future.await;
        assert!(stopped);
        assert_eq!(result.unwrap(), PathBuf::from("saved-project"));
    }
    #[tokio::test]
    async fn finalization_panic_preserves_the_successful_capture_stop_acknowledgement() {
        let (stopped, result) = finish_after_capture_stop(async { (true, Ok(())) }, |()| async {
            panic!("post-stop failure")
        })
        .await;
        assert!(stopped);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("after capture stopped")
        );
    }

    #[tokio::test]
    async fn confirmed_media_failure_releases_capture_without_finalizing() {
        let (stopped, result) = finish_after_capture_stop(
            async { (true, Err(anyhow!("encoder exited after truncated media"))) },
            |(): ()| async { panic!("Failed media must not finalize") },
        )
        .await;
        assert!(stopped);
        assert!(result.unwrap_err().to_string().contains("truncated media"));
    }

    #[tokio::test]
    async fn successful_media_without_capture_acknowledgement_cannot_finalize() {
        let (stopped, result) = finish_after_capture_stop(async { (false, Ok(())) }, |()| async {
            panic!("Unconfirmed capture must not finalize")
        })
        .await;
        assert!(!stopped);
        assert!(result.unwrap_err().to_string().contains("unconfirmed"));
    }
}

#[cfg(test)]
mod studio_finalization_tests {
    use super::*;

    fn channel() -> (StudioFinalizationPublisher, StudioFinalization) {
        StudioFinalization::channel(PathBuf::from("project.cap"), 42)
    }

    fn completed_without_receipt(path: &str) -> studio_recording::CompletedRecording {
        studio_recording::CompletedRecording {
            project_path: PathBuf::from(path),
            meta: serde_json::from_value(serde_json::json!({
                "segments": [{
                    "display": { "path": "content/segments/segment-0/display", "fps": 30, "start_time": 0.0 }
                }],
                "status": { "status": "NeedsRemux" }
            }))
            .unwrap(),
            cursor_data: Default::default(),
            clean_stopped: None,
            screen_frames: None,
            screen_stopped_updating_at: None,
        }
    }

    #[tokio::test]
    async fn editor_waits_for_complete_finalization_after_capture_acknowledgement() {
        let (publisher, finalization) = channel();
        assert!(!finalization.is_finalizing());
        assert!(finalization.wait_for_capture().now_or_never().is_none());
        assert!(finalization.wait().now_or_never().is_none());
        publisher.capture_stopped();
        assert!(finalization.wait_for_capture().await);
        assert!(finalization.is_finalizing());
        assert!(finalization.wait().now_or_never().is_none());
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        finalization.wait().await.unwrap();
        assert!(!finalization.is_finalizing());
    }

    #[tokio::test]
    async fn completion_before_subscription_is_retained_for_close_and_reopen() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        drop(publisher);
        assert!(finalization.wait_for_capture().await);
        finalization.wait().await.unwrap();
        finalization.clone().wait().await.unwrap();
    }

    #[tokio::test]
    async fn stop_failure_never_opens_a_preparing_editor() {
        let (publisher, finalization) = channel();
        publisher.complete(&Err(anyhow!("capture stop unconfirmed")));
        assert!(!finalization.wait_for_capture().await);
        assert!(!finalization.is_finalizing());
        assert!(
            finalization
                .wait()
                .await
                .unwrap_err()
                .contains("unconfirmed")
        );
    }

    #[tokio::test]
    async fn finalization_failure_remains_an_error_after_capture_stops() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        publisher.complete(&Err(anyhow!("media validation failed")));
        assert!(finalization.wait_for_capture().await);
        assert!(!finalization.is_finalizing());
        assert_eq!(
            finalization.wait().await.unwrap_err(),
            "media validation failed"
        );
    }

    #[tokio::test]
    async fn lost_finalizer_cannot_leave_the_loading_shell_waiting_forever() {
        for capture_stopped in [false, true] {
            let (publisher, finalization) = channel();
            if capture_stopped {
                publisher.capture_stopped();
            }
            drop(publisher);
            assert_eq!(finalization.wait_for_capture().await, capture_stopped);
            assert!(
                finalization
                    .wait()
                    .await
                    .unwrap_err()
                    .contains("files were retained")
            );
        }
    }

    #[tokio::test]
    async fn closing_every_editor_waiter_does_not_cancel_retained_finalization() {
        let (publisher, finalization) = channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let result = finish_after_capture_stop(async { (true, Ok(())) }, |()| async {
                publisher.capture_stopped();
                released.await.unwrap();
                Ok(PathBuf::from("project.cap"))
            })
            .await;
            publisher.complete(&result.1);
            result
        });
        assert!(finalization.wait_for_capture().await);
        drop(finalization);
        release.send(()).unwrap();
        let (stopped, result) = task.await.unwrap();
        assert!(stopped);
        assert_eq!(result.unwrap(), PathBuf::from("project.cap"));
    }

    #[tokio::test]
    async fn finalizer_panic_publishes_failure_without_losing_capture_acknowledgement() {
        let (publisher, finalization) = channel();
        let result = finish_after_capture_stop(async { (true, Ok(())) }, |()| async {
            publisher.capture_stopped();
            panic!("finalizer failed");
        })
        .await;
        publisher.complete(&result.1);
        assert!(result.0);
        assert!(finalization.wait_for_capture().await);
        assert!(
            finalization
                .wait()
                .await
                .unwrap_err()
                .contains("after capture stopped")
        );
    }

    #[tokio::test]
    async fn capture_acknowledgement_does_not_imply_preparing_sources() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        assert!(finalization.wait_for_capture().await);
        assert!(finalization.wait_for_preparing().now_or_never().is_none());
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        assert!(finalization.wait_for_preparing().await.is_none());
        finalization.wait().await.unwrap();
    }

    #[tokio::test]
    async fn declined_receipt_does_not_finish_post_finalize_work() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        assert!(
            publisher
                .claim_preparing(&completed_without_receipt("project.cap"))
                .is_none()
        );
        assert!(finalization.wait_for_preparing().await.is_none());
        assert!(finalization.is_finalizing());
        assert!(finalization.wait().now_or_never().is_none());
        publisher.complete(&Err(anyhow!("post-finalize task failed")));
        assert_eq!(
            finalization.wait().await.unwrap_err(),
            "post-finalize task failed"
        );
    }

    #[tokio::test]
    async fn preparing_admission_requires_capture_acknowledgement() {
        let (publisher, finalization) = channel();
        assert!(
            publisher
                .claim_preparing_with(&completed_without_receipt("project.cap"), |_, _| panic!(
                    "Capture must be acknowledged before the receipt is claimed"
                ),)
                .is_none()
        );
        assert!(!publisher.state.borrow().preparing_decided);
        assert!(finalization.wait_for_preparing().now_or_never().is_none());
        publisher.complete(&Err(anyhow!("capture stop failed")));
        assert!(finalization.wait_for_preparing().await.is_none());
        assert!(!finalization.wait_for_capture().await);
    }

    #[tokio::test]
    async fn wrong_project_declines_preview_without_changing_finalization_result() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        assert!(
            publisher
                .claim_preparing_with(&completed_without_receipt("other.cap"), |_, _| panic!(
                    "A different project cannot claim this publisher's receipt"
                ),)
                .is_none()
        );
        assert!(publisher.state.borrow().preparing_decided);
        assert!(finalization.wait_for_preparing().await.is_none());
        assert!(finalization.is_finalizing());
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        finalization.wait().await.unwrap();
    }

    #[test]
    fn completed_and_duplicate_attempts_cannot_reopen_preparing_admission() {
        let (publisher, _) = channel();
        publisher.capture_stopped();
        let observed_generation = std::cell::Cell::new(None);
        assert!(
            publisher
                .claim_preparing_with(
                    &completed_without_receipt("project.cap"),
                    |_, generation| {
                        observed_generation.set(Some(generation));
                        None
                    },
                )
                .is_none()
        );
        assert_eq!(observed_generation.get(), Some(42));
        assert!(publisher.state.borrow().preparing_decided);
        let cloned = publisher.clone();
        assert!(
            cloned
                .claim_preparing_with(&completed_without_receipt("project.cap"), |_, _| panic!(
                    "A duplicate finalizer cannot claim a second receipt"
                ),)
                .is_none()
        );
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        assert!(
            cloned
                .claim_preparing_with(&completed_without_receipt("project.cap"), |_, _| panic!(
                    "A completed finalizer cannot reopen preview admission"
                ),)
                .is_none()
        );
        assert_eq!(publisher.target.generation, 42);
        assert_eq!(publisher.target.project_path, PathBuf::from("project.cap"));
        assert!(Arc::ptr_eq(&publisher.target, &cloned.target));
    }

    #[test]
    fn completed_finalization_cannot_mint_a_late_preparing_job() {
        let (publisher, _) = channel();
        publisher.capture_stopped();
        publisher.complete(&Ok(PathBuf::from("project.cap")));
        assert!(!publisher.state.borrow().preparing_decided);
        assert!(
            publisher
                .claim_preparing_with(&completed_without_receipt("project.cap"), |_, _| panic!(
                    "Completed finalization cannot claim a first late receipt"
                ),)
                .is_none()
        );
        assert!(!publisher.state.borrow().preparing_decided);
    }

    #[tokio::test]
    async fn lost_publisher_releases_preparing_waiters_without_success() {
        let (publisher, finalization) = channel();
        publisher.capture_stopped();
        drop(publisher);
        assert!(finalization.wait_for_preparing().await.is_none());
        assert!(finalization.wait().await.is_err());
    }

    static THUMBNAIL_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn stopped_studio_project(tag: &str) -> studio_recording::CompletedRecording {
        use cap_project::{RecordingMeta, RecordingMetaInner, StudioRecordingMeta};

        let _ = ffmpeg::init();
        let root = std::env::temp_dir().join(format!(
            "cap-gpui-stop-thumbnail-{tag}-{}.cap",
            crate::store::new_uuid_v4()
        ));
        std::fs::create_dir_all(root.join("content")).unwrap();
        std::fs::write(
            root.join("content/display.mp4"),
            include_bytes!("../../media-server/src/__tests__/fixtures/test-with-audio.mp4"),
        )
        .unwrap();
        let meta: StudioRecordingMeta = serde_json::from_value(serde_json::json!({
            "display": { "path": "content/display.mp4", "fps": 30 }
        }))
        .unwrap();
        RecordingMeta {
            platform: None,
            project_path: root.clone(),
            pretty_name: "Stop".into(),
            sharing: None,
            inner: RecordingMetaInner::Studio(Box::new(meta.clone())),
            upload: None,
        }
        .save_for_project()
        .unwrap();
        studio_recording::CompletedRecording {
            project_path: root,
            meta,
            cursor_data: Default::default(),
            clean_stopped: None,
            screen_frames: None,
            screen_stopped_updating_at: None,
        }
    }

    async fn next_thumbnail_event(written: &flume::Receiver<()>) {
        tokio::time::timeout(std::time::Duration::from_secs(30), written.recv_async())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn studio_stop_writes_its_thumbnail_after_returning() {
        let _serial = THUMBNAIL_TESTS.lock().await;
        let completed = stopped_studio_project("written");
        let root = completed.project_path.clone();
        let written = studio_thumbnail_events();
        while written.try_recv().is_ok() {}

        let writing = hold_studio_thumbnail_writes().unwrap();
        let project = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            finalize_studio(completed, ScreenCaptureTarget::CameraOnly, None, None),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(project, root);
        assert!(studio_thumbnails_pending());
        assert!(!crate::library::bundle_thumbnail_path(&root).exists());
        drop(writing);

        next_thumbnail_event(&written).await;
        assert!(!studio_thumbnails_pending());
        let thumbnail = image::open(crate::library::bundle_thumbnail_path(&root))
            .unwrap()
            .into_rgb8();
        assert_eq!(thumbnail.dimensions(), (320, 240));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn thumbnail_written_after_a_delete_does_not_recreate_the_bundle() {
        let _serial = THUMBNAIL_TESTS.lock().await;
        let completed = stopped_studio_project("deleted");
        let root = completed.project_path.clone();
        let written = studio_thumbnail_events();
        while written.try_recv().is_ok() {}

        let deleting = hold_studio_thumbnail_writes().unwrap();
        finalize_studio(completed, ScreenCaptureTarget::CameraOnly, None, None)
            .await
            .unwrap();
        assert!(studio_thumbnails_pending());
        std::fs::remove_dir_all(&root).unwrap();
        drop(deleting);

        next_thumbnail_event(&written).await;
        assert!(!root.exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deleting_a_recording_waits_for_its_thumbnail_write() {
        let _serial = THUMBNAIL_TESTS.lock().await;
        let library = std::env::temp_dir().join(format!(
            "cap-gpui-stop-thumbnail-library-{}",
            crate::store::new_uuid_v4()
        ));
        let bundle = library.join("Recording.cap");
        std::fs::create_dir_all(bundle.join("screenshots")).unwrap();

        let writing = hold_studio_thumbnail_writes().unwrap();
        let delete = std::thread::spawn({
            let library = library.clone();
            let bundle = bundle.clone();
            move || crate::library::delete_recording_directory_in(&[library], &bundle)
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!delete.is_finished());
        assert!(bundle.exists());
        drop(writing);

        assert_eq!(delete.join().unwrap(), Ok(()));
        assert!(!bundle.exists());
        std::fs::remove_dir_all(library).unwrap();
    }

    #[test]
    fn readiness_identity_does_not_confuse_retries_or_later_recordings() {
        let (_, first) = channel();
        let (_, second) = channel();
        assert!(first.same_job(&first.clone()));
        assert!(!first.same_job(&second));
    }
}

#[cfg(test)]
mod finalization_storage_tests {
    use super::*;

    #[test]
    fn finalization_storage_check_that_cannot_run_does_not_block_the_save() {
        let directory = tempfile::tempdir().unwrap();
        for kind in [
            cap_utils::disk_space::FinalizationKind::Studio,
            cap_utils::disk_space::FinalizationKind::Instant,
        ] {
            ensure_finalization_storage(&directory.path().join("missing.cap"), kind).unwrap();
        }
        finalization_storage_verdict(
            directory.path(),
            Err(std::io::Error::other(
                "The system cannot find the path specified. (0x80070003)",
            )),
        )
        .unwrap();
    }

    #[test]
    fn finalization_storage_check_still_refuses_a_measured_shortage() {
        use cap_utils::disk_space::{RECORDING_DISK_RESERVE_BYTES, RecordingStorage};
        let directory = tempfile::tempdir().unwrap();
        let recording_bytes = 1024 * 1024 * 1024;
        for finalization_copies in [2, 3] {
            let needed = recording_bytes * finalization_copies + RECORDING_DISK_RESERVE_BYTES / 2;
            let error = finalization_storage_verdict(
                directory.path(),
                Ok(RecordingStorage {
                    available_bytes: needed,
                    recording_bytes,
                    finalization_copies,
                }),
            )
            .unwrap_err();
            assert!(error.to_string().starts_with("Low storage."), "{error}");
            finalization_storage_verdict(
                directory.path(),
                Ok(RecordingStorage {
                    available_bytes: needed + 1,
                    recording_bytes,
                    finalization_copies,
                }),
            )
            .unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn finalization_storage_check_accepts_a_project_past_max_path() {
        let directory = tempfile::tempdir().unwrap();
        let mut project = directory.path().to_path_buf();
        while project.as_os_str().len() < 286 {
            project.push("p".repeat(40));
        }
        project.push("content");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("segment_000.m4s"), [0; 128]).unwrap();
        ensure_finalization_storage(
            project.parent().unwrap(),
            cap_utils::disk_space::FinalizationKind::Studio,
        )
        .unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod instant_lifecycle_tests {
    use super::*;
    use instant_recording::InstantQuiescence;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    #[test]
    fn an_unselected_portal_window_has_no_size_for_quality_advice() {
        let window = ScreenCaptureTarget::Window {
            id: "0".parse().unwrap(),
        };
        let display = ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        };
        assert!(unresolved_portal_window(&window, true));
        assert!(!unresolved_portal_window(&display, true));
        assert!(!unresolved_portal_window(&window, false));
    }

    #[tokio::test]
    async fn dropping_unpolled_start_or_cancelling_before_build_never_runs_setup() {
        let attempt = InstantAttempt::new();
        let future = owned_instant_start::<(), _>(
            attempt.clone(),
            async { panic!("Unpolled setup must not run") },
            |()| async { Ok(()) },
        );
        drop(future);
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Joined
        );
        let attempt = InstantAttempt::new();
        attempt.cancel();
        let result = owned_instant_start(attempt.clone(), async { Ok(()) }, |()| async {
            panic!("No active recording exists")
        })
        .await;
        assert!(result.is_err());
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Joined
        );
    }

    #[tokio::test]
    async fn dropped_start_waiter_keeps_lifecycle_until_owned_setup_is_dropped() {
        let attempt = InstantAttempt::new();
        let builder =
            instant_recording::Actor::builder(PathBuf::new(), ScreenCaptureTarget::CameraOnly);
        attempt.attach(builder.lifecycle()).unwrap();
        let (started, started_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(owned_instant_start(
            attempt.clone(),
            async move {
                let _builder = builder;
                started.send(()).unwrap();
                std::future::pending::<anyhow::Result<()>>().await
            },
            |()| async { Ok(()) },
        ));
        started_rx.await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), attempt.wait_for_quiescence())
                .await
                .unwrap(),
            InstantQuiescence::Joined
        );
    }

    #[tokio::test]
    async fn cancelled_successful_setup_waits_for_owned_cleanup_before_reveal() {
        let attempt = InstantAttempt::new();
        let build_attempt = attempt.clone();
        let (entered, entered_rx) = tokio::sync::oneshot::channel();
        let (release, released) = tokio::sync::oneshot::channel();
        let cleanup = Arc::new(Mutex::new(Some((entered, released))));
        let task = tokio::spawn(owned_instant_start(
            attempt.clone(),
            async move {
                build_attempt.cancel();
                Ok(())
            },
            move |()| {
                let (entered, released) = cleanup.lock().unwrap().take().unwrap();
                async move {
                    entered.send(()).unwrap();
                    released.await.unwrap();
                    Ok(())
                }
            },
        ));
        entered_rx.await.unwrap();
        assert_eq!(attempt.quiescence(), InstantQuiescence::Pending);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), attempt.wait_for_quiescence())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        assert!(task.await.unwrap().is_err());
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Joined
        );
    }

    #[tokio::test]
    async fn startup_panic_is_unconfirmed_even_without_a_live_core_handle() {
        let attempt = InstantAttempt::new();
        let result = owned_instant_start(
            attempt.clone(),
            async { Err::<(), _>(anyhow!("setup failed")) },
            |()| async { Ok(()) },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("setup failed"));
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Joined
        );
        let attempt = InstantAttempt::new();
        let result = owned_instant_start::<(), _>(
            attempt.clone(),
            async { panic!("setup panic") },
            |()| async { Ok(()) },
        )
        .await;
        assert!(result.is_err());
        attempt.cancel();
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Unconfirmed
        );
    }

    #[tokio::test]
    async fn actor_error_waits_for_joined_acknowledgement_and_retains_error() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        let (joined, joined_rx) = tokio::sync::oneshot::channel();
        let future = run_instant_operation(
            async { Err::<(), _>(anyhow!("required audio failed")) },
            move || {
                cancel.store(true, Ordering::Release);
            },
            async { joined_rx.await.unwrap() },
        );
        tokio::pin!(future);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut future)
                .await
                .is_err()
        );
        assert!(cancelled.load(Ordering::Acquire));
        joined.send(InstantQuiescence::Joined).unwrap();
        let (safe, result) = future.await;
        assert!(safe);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("required audio failed")
        );
    }

    #[tokio::test]
    async fn actor_transport_error_or_success_cannot_override_unconfirmed_cleanup() {
        for succeeds in [false, true] {
            let (safe, result) = run_instant_operation(
                async move {
                    if succeeds {
                        Ok(())
                    } else {
                        Err(anyhow!("actor no longer exists"))
                    }
                },
                || {},
                async { InstantQuiescence::Unconfirmed },
            )
            .await;
            assert!(!safe);
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn successful_joined_operation_retains_success_without_requesting_cancellation() {
        let builder =
            instant_recording::Actor::builder(PathBuf::new(), ScreenCaptureTarget::CameraOnly);
        let lifecycle = builder.lifecycle();
        drop(builder);
        let (safe, result) =
            joined_instant_result(lifecycle, async { Ok(PathBuf::from("completed")) }).await;
        assert!(safe);
        assert_eq!(result.unwrap(), PathBuf::from("completed"));
    }
    #[tokio::test]
    async fn reused_start_attempt_cannot_replace_or_cancel_the_original_owner() {
        let attempt = InstantAttempt::new();
        let (started, started_rx) = tokio::sync::oneshot::channel();
        let first = tokio::spawn(owned_instant_start(
            attempt.clone(),
            async move {
                started.send(()).unwrap();
                std::future::pending::<anyhow::Result<()>>().await
            },
            |()| async { Ok(()) },
        ));
        started_rx.await.unwrap();
        let second =
            owned_instant_start(attempt.clone(), async { Ok(()) }, |()| async { Ok(()) }).await;
        assert!(second.is_err());
        assert!(!*attempt.0.cancelled.borrow());
        attempt.cancel();
        assert!(first.await.unwrap().is_err());
        assert_eq!(
            attempt.wait_for_quiescence().await,
            InstantQuiescence::Joined
        );
    }
    #[tokio::test]
    async fn dropped_operation_waiter_does_not_release_serialization_before_owned_work_finishes() {
        let serialized = Arc::new(tokio::sync::Mutex::new(()));
        let first_lock = serialized.clone();
        let revoked = Arc::new(AtomicBool::new(false));
        let revoke = revoked.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let first_finished = finished.clone();
        let (entered, entered_rx) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let caller = tokio::spawn(owned_instant_operation(
            async move {
                let _held = first_lock.lock().await;
                entered.send(()).unwrap();
                wait.await.unwrap();
                first_finished.store(true, Ordering::Release);
                (true, Ok(PathBuf::from("preserved")))
            },
            move || {
                revoke.store(true, Ordering::Release);
            },
        ));
        entered_rx.await.unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert!(revoked.load(Ordering::Acquire));
        let retry = serialized.lock();
        tokio::pin!(retry);
        assert!(
            tokio::time::timeout(Duration::from_millis(10), &mut retry)
                .await
                .is_err()
        );
        assert!(!finished.load(Ordering::Acquire));
        release.send(()).unwrap();
        let _joined = retry.await;
        assert!(finished.load(Ordering::Acquire));
    }
}

#[cfg(test)]
mod failed_capture_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn startup_metadata_error_waits_for_actual_cleanup_future() {
        let (release, wait) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(finish_windows_startup_setup(
            Err::<(), _>(anyhow!("metadata denied")),
            async { wait.await.map_err(anyhow::Error::from) },
        ));
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        release.send(()).unwrap();
        assert_eq!(
            task.await.unwrap().unwrap_err().to_string(),
            "metadata denied"
        );
    }

    #[tokio::test]
    async fn startup_cleanup_error_retains_original_failure() {
        let error =
            finish_windows_startup_setup(Err::<(), _>(anyhow!("upload setup failed")), async {
                Err(anyhow!("stop failed"))
            })
            .await
            .unwrap_err();
        let chain = format!("{error:#}");
        assert!(chain.contains("upload setup failed"));
        assert!(chain.contains("stop failed"));
    }

    #[tokio::test]
    async fn successful_startup_setup_does_not_cancel_capture() {
        let output = finish_windows_startup_setup(Ok(7), async {
            panic!("successful capture must not be cancelled")
        })
        .await
        .unwrap();
        assert_eq!(output, 7);
    }

    #[tokio::test]
    async fn instant_discard_releases_icons_after_shutdown_before_upload_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("synthetic.cap");
        std::fs::create_dir(&project).unwrap();
        let upload = Arc::new(tokio::sync::Mutex::new(None));
        let blocked = upload.lock().await;
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let released = AtomicBool::new(false);
        let discard = ActiveRecording::finish_instant_discard(
            async { stopped.await.unwrap() },
            project.clone(),
            Some(&upload),
            || released.store(true, Ordering::SeqCst),
        );
        tokio::pin!(discard);
        assert!(futures_util::poll!(&mut discard).is_pending());
        assert!(!released.load(Ordering::SeqCst));
        stop.send(Ok(())).unwrap();
        assert!(futures_util::poll!(&mut discard).is_pending());
        assert!(released.load(Ordering::SeqCst));
        assert!(project.exists());
        drop(blocked);
        let (stopped, result) = discard.await;
        assert!(stopped);
        assert_eq!(result.unwrap(), project);
    }

    #[tokio::test]
    async fn failed_instant_discard_preserves_media_and_reports_capture_state() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("segment.m4s");
        std::fs::write(&file, b"original").unwrap();
        for joined in [false, true] {
            let error = anyhow!("stop failed");
            let error = if joined {
                anyhow::Error::new(instant_recording::CaptureStoppedAfterFailure::from(error))
            } else {
                error
            };
            let released = AtomicBool::new(false);
            let (stopped, result) = ActiveRecording::finish_instant_discard(
                async { Err(error) },
                dir.path().to_path_buf(),
                None,
                || released.store(true, Ordering::SeqCst),
            )
            .await;
            assert_eq!(stopped, joined);
            assert_eq!(released.load(Ordering::SeqCst), joined);
            assert!(result.is_err());
            assert_eq!(std::fs::read(&file).unwrap(), b"original");
        }
    }

    #[tokio::test]
    async fn instant_restart_requires_both_shutdown_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("synthetic.cap");
        std::fs::create_dir(&project).unwrap();
        let (stopped, result) =
            ActiveRecording::finish_instant_discard(async { Ok(()) }, project.clone(), None, || {})
                .await;
        assert!(stopped);
        assert_eq!(result.unwrap(), project);
        assert!(!project.exists());
        let (stopped, result) =
            ActiveRecording::finish_instant_discard(async { Ok(()) }, project, None, || {}).await;
        assert!(stopped);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn cancellation_error_never_persists_stopped_or_reports_success() {
        let written = AtomicBool::new(false);
        let (stopped, result) =
            finish_failed_capture(async { Err(anyhow!("cancel failed")) }, || {
                written.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await;
        assert!(!stopped);
        assert!(!written.load(Ordering::SeqCst));
        assert!(format!("{:#}", result.unwrap_err()).contains("cancel failed"));
    }

    #[tokio::test]
    async fn stop_after_a_joined_pipeline_failure_confirms_capture_stopped() {
        let written = AtomicBool::new(false);
        let (stopped, result) = finish_failed_capture(
            async {
                Err(anyhow::Error::new(
                    cap_recording::instant_recording::CaptureStoppedAfterFailure::from(anyhow!(
                        "Task mux-video failed: encoder rejected a frame"
                    )),
                ))
            },
            || {
                written.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        assert!(stopped);
        assert!(written.load(Ordering::SeqCst));
        assert!(format!("{:#}", result.unwrap_err()).contains("local files preserved"));
    }

    #[tokio::test]
    async fn acknowledged_cancel_only_persists_stopped_and_keeps_failure() {
        let written = AtomicBool::new(false);
        let (stopped, result) = finish_failed_capture(async { Ok(()) }, || {
            written.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert!(stopped);
        assert!(written.load(Ordering::SeqCst));
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn metadata_failure_preserves_error_after_acknowledged_cancel() {
        let (stopped, result) =
            finish_failed_capture(async { Ok(()) }, || Err(anyhow!("metadata denied"))).await;
        assert!(stopped);
        assert!(format!("{:#}", result.unwrap_err()).contains("metadata denied"));
    }

    #[tokio::test]
    async fn held_cancel_cannot_persist_metadata_early() {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let written = Arc::new(AtomicBool::new(false));
        let observed = written.clone();
        let task = tokio::spawn(async move {
            finish_failed_capture(
                async { receiver.await.map_err(anyhow::Error::from) },
                || {
                    observed.store(true, Ordering::SeqCst);
                    Ok(())
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        assert!(!written.load(Ordering::SeqCst));
        sender.send(()).unwrap();
        let (stopped, result) = task.await.unwrap();
        assert!(stopped);
        assert!(result.is_err());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod studio_report_completion_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn conflicting_studio_action_cannot_authorize_local_completion() {
        let effects = AtomicUsize::new(0);
        let (joined, result) = finish_studio_after_join(
            async {
                studio_recording::StudioStopReport {
                    accepted_intent: false,
                    quiescence: studio_recording::StudioQuiescence::Joined,
                    result: Err("Discard owns terminal action".into()),
                }
            },
            |_| async {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        assert!(!joined);
        assert!(result.is_err());
        assert_eq!(effects.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn joined_required_track_failure_never_finalizes_as_success() {
        let effects = AtomicUsize::new(0);
        let (joined, result) = finish_studio_after_join(
            async {
                studio_recording::StudioStopReport {
                    accepted_intent: true,
                    quiescence: studio_recording::StudioQuiescence::Joined,
                    result: Err("DeviceNotFound".into()),
                }
            },
            |_| async {
                effects.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .await;
        assert!(joined);
        assert!(result.is_err());
        assert_eq!(effects.load(Ordering::SeqCst), 0);
    }
}

#[cfg(all(test, windows))]
mod windows_studio_stop_tests {
    use super::*;

    #[tokio::test]
    async fn studio_stop_error_never_finalizes_or_acknowledges_cleanup() {
        let called = std::sync::atomic::AtomicBool::new(false);
        let (acknowledged, result) = finish_after_capture_stop(
            async { (false, Err::<(), _>(anyhow!("encoder join timed out"))) },
            |_| async {
                called.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(PathBuf::new())
            },
        )
        .await;
        assert!(!acknowledged);
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("encoder join timed out")
        );
        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn healthy_studio_stop_retains_existing_finalization() {
        let (acknowledged, result) =
            finish_after_capture_stop(async { (true, Ok(())) }, |_| async {
                Ok(PathBuf::from("preserved.cap"))
            })
            .await;
        assert!(acknowledged);
        assert_eq!(result.unwrap(), PathBuf::from("preserved.cap"));
    }
}

#[cfg(test)]
mod microphone_start_error_tests {
    use super::*;

    #[test]
    fn unavailable_microphone_has_the_same_message_for_preview_and_fresh_feeds() {
        use microphone::SetInputError::{BuildStream, DeviceNotFound};

        for cause in [
            DeviceNotFound,
            BuildStream(cpal::BuildStreamError::DeviceNotAvailable.to_string()),
            BuildStream("ALSA: No such device (19)".into()),
            BuildStream("ALSA: No such file or directory (2)".into()),
        ] {
            let ready = anyhow::Error::msg(cause.to_string());
            let fresh = anyhow::Error::new(cause)
                .context("init")
                .context("Selected microphone 'default' is unavailable");
            for error in [ready, fresh] {
                assert_eq!(
                    format!("{:#}", microphone_start_error(error)),
                    MICROPHONE_UNAVAILABLE
                );
            }
        }
    }

    #[test]
    fn other_microphone_errors_keep_their_details() {
        for reason in [
            "Microphone permission denied",
            "Device selection changed before it was ready",
            "BuildStream: DeviceNotFound",
            "BuildStream: Device or resource busy",
            "BuildStream: Permission denied",
            "BuildStream: The requested stream configuration is not supported by the device.",
            "PlayStream: No such device",
            "No such file or directory",
        ] {
            let error = anyhow::Error::msg(reason).context("init");
            assert_eq!(
                format!("{:#}", microphone_start_error(error)),
                format!("init: {reason}")
            );
        }
    }
}

#[cfg(test)]
mod recording_owned_feed_tests {
    use super::*;
    use kameo::{
        actor::{Recipient, WeakActorRef},
        message::{Context, Message},
    };
    use std::{sync::mpsc, time::Duration};

    #[derive(Actor)]
    struct TestFeed {
        _native_stop: mpsc::Sender<()>,
    }

    struct NativeFrame;

    impl Message<NativeFrame> for TestFeed {
        type Reply = ();

        async fn handle(&mut self, _: NativeFrame, _: &mut Context<Self, Self::Reply>) {}
    }

    struct NativeFeedFixture {
        actor: WeakActorRef<TestFeed>,
        stopped: flume::Receiver<()>,
        worker: std::thread::JoinHandle<()>,
    }

    fn spawn_native_feed() -> (ActorRef<TestFeed>, NativeFeedFixture) {
        let (stop_tx, stop_rx) = mpsc::channel();
        let actor = TestFeed::spawn(TestFeed {
            _native_stop: stop_tx,
        });
        let native_callback: Recipient<NativeFrame> = actor.clone().recipient();
        let weak = actor.downgrade();
        let (stopped_tx, stopped_rx) = flume::bounded(1);
        let worker = std::thread::spawn(move || {
            let _ = stop_rx.recv();
            drop(native_callback);
            stopped_tx.send(()).unwrap();
        });
        (
            actor,
            NativeFeedFixture {
                actor: weak,
                stopped: stopped_rx,
                worker,
            },
        )
    }

    fn native_feed_fixture() -> (Arc<RecordingOwnedFeed<TestFeed>>, NativeFeedFixture) {
        let (actor, native) = spawn_native_feed();
        (Arc::new(RecordingOwnedFeed(actor)), native)
    }

    impl NativeFeedFixture {
        async fn cleaned_up(self) -> bool {
            let stopped =
                tokio::time::timeout(Duration::from_millis(250), self.stopped.recv_async())
                    .await
                    .is_ok();
            if !stopped && let Some(actor) = self.actor.upgrade() {
                actor.kill();
            }
            if !stopped {
                tokio::time::timeout(Duration::from_secs(1), self.stopped.recv_async())
                    .await
                    .unwrap()
                    .unwrap();
            }
            self.worker.join().unwrap();
            stopped
        }
    }

    #[tokio::test]
    async fn fallback_feed_stops_after_startup_failure() {
        let (owner, native) = native_feed_fixture();
        let result: Result<(), ()> = async move {
            let _owner = owner;
            Err(())
        }
        .await;
        assert!(result.is_err());
        assert!(native.cleaned_up().await);
    }

    #[tokio::test]
    async fn cancelling_recording_startup_stops_fallback_feed() {
        let (owner, native) = native_feed_fixture();
        let startup = tokio::spawn(async move {
            let _owner = owner;
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        startup.abort();
        assert!(startup.await.unwrap_err().is_cancelled());
        assert!(native.cleaned_up().await);
    }

    #[tokio::test]
    async fn fallback_feed_stops_after_final_recording_clone() {
        let (owner, native) = native_feed_fixture();
        let recording_clone = owner.clone();
        drop(owner);
        assert!(
            tokio::time::timeout(Duration::from_millis(25), native.stopped.recv_async())
                .await
                .is_err()
        );
        drop(recording_clone);
        assert!(native.cleaned_up().await);
    }

    #[tokio::test]
    async fn releasing_fallback_preserves_app_scoped_feed() {
        let (app_feed, app_native) = spawn_native_feed();
        let (fallback, fallback_native) = native_feed_fixture();
        drop(fallback);
        let fallback_stopped = fallback_native.cleaned_up().await;
        let app_still_running =
            tokio::time::timeout(Duration::from_millis(25), app_native.stopped.recv_async())
                .await
                .is_err();
        app_feed.kill();
        drop(app_feed);
        let app_stopped = app_native.cleaned_up().await;
        assert!(fallback_stopped);
        assert!(app_still_running);
        assert!(app_stopped);
    }
}

#[cfg(test)]
mod preparing_presentation_tests {
    use super::*;

    #[test]
    fn supported_preparing_presentation_preserves_every_config_value() {
        let project = cap_project::ProjectConfiguration::default();
        let shown = preparing_presentation_for(
            &project,
            crate::store::BlurMode::Off,
            &cap_project::AnimatedGradientLibrary::default(),
            &crate::presets::PresetsStore::default(),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(shown).unwrap(),
            serde_json::to_value(project).unwrap()
        );
    }

    #[test]
    fn live_blur_and_selected_gradient_decline_without_mutating_stopped_config() {
        let project = cap_project::ProjectConfiguration::default();
        let original = serde_json::to_value(&project).unwrap();
        for blur in [crate::store::BlurMode::Light, crate::store::BlurMode::Heavy] {
            assert!(
                preparing_presentation_for(
                    &project,
                    blur,
                    &cap_project::AnimatedGradientLibrary::default(),
                    &crate::presets::PresetsStore::default(),
                )
                .is_err()
            );
        }
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(cap_project::AnimatedGradientConfig::default()),
            ..Default::default()
        };
        assert!(
            preparing_presentation_for(
                &project,
                crate::store::BlurMode::Off,
                &library,
                &crate::presets::PresetsStore::default(),
            )
            .is_err()
        );
        assert_eq!(serde_json::to_value(project).unwrap(), original);
    }

    #[test]
    fn a_default_preset_saved_with_blur_follows_the_live_blur_toggle() {
        let mut blurred = cap_project::ProjectConfiguration::default();
        blurred.camera.background_blur.mode = cap_project::BackgroundBlurMode::Heavy;
        let presets = crate::presets::PresetsStore {
            presets: vec![crate::presets::PresetEntry {
                name: "Blurred".into(),
                config: crate::presets::preset_config(&blurred),
            }],
            default: Some(0),
        };
        let shown = preparing_presentation_for(
            &cap_project::ProjectConfiguration::default(),
            crate::store::BlurMode::Off,
            &cap_project::AnimatedGradientLibrary::default(),
            &presets,
        )
        .unwrap();
        assert!(!shown.camera.background_blur.is_active());
    }

    #[test]
    fn the_preparing_preview_shows_the_default_preset_instead_of_the_gradient() {
        let project: cap_project::ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{ "recordingSegment": 1, "start": 0.5, "end": 3.0, "timescale": 1.0 }],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let mut styled = cap_project::ProjectConfiguration::default();
        styled.background.padding = 24.0;
        let presets = crate::presets::PresetsStore {
            presets: vec![crate::presets::PresetEntry {
                name: "Mine".into(),
                config: crate::presets::preset_config(&styled),
            }],
            default: Some(0),
        };
        let library = cap_project::AnimatedGradientLibrary {
            selected: true,
            last_used: Some(cap_project::AnimatedGradientConfig::default()),
            ..Default::default()
        };
        let shown =
            preparing_presentation_for(&project, crate::store::BlurMode::Off, &library, &presets)
                .unwrap();
        assert_eq!(shown.background.padding, 24.0);
        assert_eq!(
            serde_json::to_value(&shown.timeline).unwrap(),
            serde_json::to_value(&project.timeline).unwrap()
        );
    }
}
