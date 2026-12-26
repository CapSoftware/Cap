//! App-scoped device feeds -- the gpui counterpart of the Tauri `App` state's
//! `camera_feed` / `mic_feed`.
//!
//! Selecting a camera spins the feed up and opens the preview window
//! immediately, before any recording exists; selecting a microphone keeps a
//! meter running so the pickers and the recording bar can show a live level.
//! A recording then locks the *already running* feeds (`feeds::camera::Lock` /
//! `feeds::microphone::Lock`), exactly like `src-tauri/src/recording.rs`.
//!
//! Threading: kameo actors live on the tokio runtime, so every actor message
//! goes through `gpui_tokio::Tokio::spawn`. Frame and sample pumps await their
//! flume channels on the foreground executor -- each frame has to land on the
//! main thread anyway to repaint, so draining there avoids a second hop.

use std::time::{Duration, Instant};

use std::sync::Arc;
#[cfg(not(target_os = "macos"))]
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::atomic::{AtomicU64, Ordering};

use cap_recording::feeds::{
    camera::{self, CameraFeed},
    microphone::{self, MicrophoneFeed, MicrophoneSamples},
};
use futures_util::{
    FutureExt as _,
    future::{BoxFuture, Shared},
};
use gpui::{App, AppContext as _, Context, Entity, Global};
use kameo::{Actor as _, actor::ActorRef};

pub use cap_recording::feeds::camera::DeviceOrModelID;

pub type InputReady =
    Shared<BoxFuture<'static, Result<crate::store::RecordingDeviceSettings, String>>>;

#[derive(Clone, Default)]
pub struct InputReadiness {
    pub camera: Option<InputReady>,
    pub microphone: Option<InputReady>,
}

fn owned_input_readiness(
    input: impl std::future::Future<Output = Result<crate::store::RecordingDeviceSettings, String>>
    + Send
    + 'static,
    current_epoch: Arc<AtomicU64>,
    epoch: u64,
) -> InputReady {
    async move {
        let result = input.await;
        if current_epoch.load(Ordering::Acquire) != epoch {
            return Err("Device selection changed before it was ready".to_string());
        }
        result
    }
    .boxed()
    .shared()
}

use crate::app_windows;

#[cfg(target_os = "macos")]
type PreviewCameraFrame = cap_recording::NativeCameraFrame;
#[cfg(not(target_os = "macos"))]
type PreviewCameraFrame = cap_recording::FFmpegVideoFrame;

async fn attach_camera_preview_sender(
    actor: &ActorRef<CameraFeed>,
    sender: &flume::Sender<PreviewCameraFrame>,
) -> Result<(), String> {
    if sender.is_disconnected() {
        return Err("Camera preview worker is unavailable".to_string());
    }
    #[cfg(target_os = "macos")]
    let result = actor.ask(camera::AddNativeSender(sender.clone())).await;
    #[cfg(not(target_os = "macos"))]
    let result = actor.ask(camera::AddSender(sender.clone())).await;
    result.map_err(|error| error.to_string())
}

#[cfg(any(target_os = "macos", test))]
async fn await_current_input_consent(
    permission: impl std::future::Future<Output = Result<(), String>>,
    current_epoch: &AtomicU64,
    epoch: u64,
) -> Result<(), String> {
    tokio::pin!(permission);
    let mut changed = tokio::time::interval(Duration::from_millis(50));
    loop {
        if current_epoch.load(Ordering::Acquire) != epoch {
            return Err("Device selection changed before permission was granted".into());
        }
        tokio::select! {
            _ = changed.tick() => {},
            result = &mut permission => {
                if current_epoch.load(Ordering::Acquire) != epoch {
                    return Err("Device selection changed before permission was granted".into());
                }
                return result;
            }
        }
    }
}

async fn camera_input_operation<T>(
    gate: &tokio::sync::Mutex<()>,
    current_epoch: &AtomicU64,
    epoch: u64,
    operation: impl std::future::Future<Output = Result<T, String>>,
) -> Result<Option<T>, String> {
    let _operation = gate.lock().await;
    if current_epoch.load(Ordering::Acquire) != epoch {
        return Ok(None);
    }
    operation.await.map(Some)
}

fn camera_preview_frame_is_fresh(
    timestamp: cap_timestamp::Timestamp,
    ready_at: Option<cap_timestamp::Timestamps>,
) -> bool {
    ready_at.is_some_and(|ready_at| timestamp.checked_duration_since(ready_at).is_some())
}

fn configuration_result(
    current_epoch: u64,
    epoch: u64,
    pending: bool,
    error: Option<&str>,
) -> Option<Result<(), String>> {
    if current_epoch != epoch {
        Some(Err(
            "Device selection changed before the format was applied".into(),
        ))
    } else if pending {
        None
    } else {
        Some(error.map_or(Ok(()), |error| Err(error.to_string())))
    }
}

/// How the pickers map dB to a 0..1 bar: `DeviceListPanel` in `index.tsx`
/// (`DB_SCALE = 40`, inverted, square-rooted). 1 = silence, 0 = full scale --
/// the overlay's `right` offset, kept in the same orientation as the web app.
pub fn picker_level(db: f64) -> f64 {
    (1.0 - ((db + 40.0).max(0.0) / 40.0)).max(0.0).sqrt()
}

/// How the recording bar maps dB to its little track: `createAudioInputLevel`
/// in `in-progress-recording.tsx` (-60..0 dB, linear, 0 = silence).
pub fn bar_level(db: f64) -> f64 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

#[cfg(not(target_os = "macos"))]
enum CameraWorkerCommand {
    Reset,
    #[cfg(target_os = "linux")]
    Record(RecordingCameraWorker),
}

#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct CameraProcessingFactory {
    commands: flume::Sender<CameraWorkerCommand>,
    actor: ActorRef<CameraFeed>,
    selected: DeviceOrModelID,
    epoch: u64,
    current_epoch: Arc<std::sync::atomic::AtomicU64>,
    recording_active: Arc<AtomicBool>,
    next_generation: Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(target_os = "linux")]
struct CameraRecordingReservation(Arc<AtomicBool>);

#[cfg(target_os = "linux")]
impl CameraRecordingReservation {
    fn try_acquire(active: &Arc<AtomicBool>) -> Option<Self> {
        active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(active.clone()))
    }
}

#[cfg(target_os = "linux")]
impl Drop for CameraRecordingReservation {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
struct RecordingCameraAttachment {
    feed: ActorRef<CameraFeed>,
    sender: flume::Sender<cap_recording::FFmpegVideoFrame>,
    runtime: tokio::runtime::Handle,
    _reservation: CameraRecordingReservation,
}

#[cfg(target_os = "linux")]
impl Drop for RecordingCameraAttachment {
    fn drop(&mut self) {
        let feed = self.feed.clone();
        let sender = self.sender.clone();
        drop(self.runtime.spawn(async move {
            let _ = feed.ask(camera::RemoveSender(sender)).await;
        }));
    }
}

#[cfg(target_os = "linux")]
struct RecordingCameraWorker {
    frames: flume::Receiver<cap_recording::FFmpegVideoFrame>,
    publisher: cap_recording::instant_recording::LinuxCameraPublisher,
    processing: cap_recording::instant_recording::LinuxCameraProcessing,
    epoch: u64,
    current_epoch: Arc<std::sync::atomic::AtomicU64>,
    generation: u64,
    not_before: Instant,
    _attachment: RecordingCameraAttachment,
}

#[cfg(target_os = "linux")]
impl CameraProcessingFactory {
    pub async fn subscribe(
        &self,
        feed: Arc<camera::CameraFeedLock>,
        processing: cap_recording::instant_recording::LinuxCameraProcessing,
    ) -> anyhow::Result<cap_recording::instant_recording::LinuxProcessedCameraSource> {
        let info = feed.camera_info();
        let matches = match &self.selected {
            DeviceOrModelID::DeviceID(id) => info.device_id() == id,
            DeviceOrModelID::ModelID(id) => info.model_id() == Some(id),
        };
        anyhow::ensure!(
            matches && feed.id() == self.actor.id(),
            "Processed camera factory does not match the locked camera"
        );
        anyhow::ensure!(
            self.current_epoch.load(Ordering::Acquire) == self.epoch,
            "Camera selection changed before recording"
        );
        let reservation = tokio::time::timeout(Duration::from_millis(1500), async {
            loop {
                if let Some(reservation) =
                    CameraRecordingReservation::try_acquire(&self.recording_active)
                {
                    break reservation;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("A processed camera recording is already active"))?;
        let (sender, frames) = flume::bounded(2);
        let attachment = RecordingCameraAttachment {
            feed: self.actor.clone(),
            sender: sender.clone(),
            runtime: tokio::runtime::Handle::current(),
            _reservation: reservation,
        };
        anyhow::ensure!(
            self.current_epoch.load(Ordering::Acquire) == self.epoch,
            "Camera selection changed while waiting for recording processing"
        );
        let not_before = Instant::now();
        let generation = self.next_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let (publisher, mut source) =
            cap_recording::instant_recording::LinuxProcessedCameraSource::channel(
                feed.clone(),
                processing,
                generation,
                not_before,
            );
        tokio::time::timeout(
            Duration::from_millis(1500),
            feed.ask(camera::AddSender(sender)),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Timed out attaching processed camera"))?
        .map_err(|error| anyhow::anyhow!("Attaching processed camera: {error}"))?;
        tokio::time::timeout(
            Duration::from_millis(1500),
            self.commands
                .send_async(CameraWorkerCommand::Record(RecordingCameraWorker {
                    frames,
                    publisher,
                    processing,
                    epoch: self.epoch,
                    current_epoch: self.current_epoch.clone(),
                    generation,
                    not_before,
                    _attachment: attachment,
                })),
        )
        .await
        .map_err(|_| anyhow::anyhow!("Camera processing worker command deadline exceeded"))?
        .map_err(|_| anyhow::anyhow!("Camera preview processing worker is unavailable"))?;
        source.wait_ready(Duration::from_secs(10)).await?;
        anyhow::ensure!(
            self.current_epoch.load(Ordering::Acquire) == self.epoch,
            "Camera selection changed while preparing recording effects"
        );
        Ok(source)
    }
}

#[cfg(target_os = "linux")]
impl RecordingCameraWorker {
    fn accept(&self, timestamp: cap_timestamp::Timestamp) -> bool {
        if self.publisher.is_cancelled() {
            return false;
        }
        match validate_recording_camera_frame(
            timestamp,
            self.not_before,
            self.epoch,
            self.current_epoch.load(Ordering::Acquire),
        ) {
            Ok(true) => true,
            Ok(false) => false,
            Err(error) => {
                self.publisher.fail(error);
                false
            }
        }
    }

    fn publish_sample(&self, frame: cap_recording::instant_recording::LinuxProcessedCameraFrame) {
        if self.accept(frame.timestamp) {
            self.publisher.publish(frame);
        }
    }

    fn publish(
        &self,
        image: &Arc<gpui::RenderImage>,
        dims: (usize, usize),
        timestamp: cap_timestamp::Timestamp,
        mask: Option<cap_recording::instant_recording::LinuxCameraMaskReceipt>,
    ) {
        if !self.accept(timestamp) {
            return;
        }
        if image.as_bytes(0).is_none() {
            self.publisher
                .fail("Processed camera pixels unavailable".to_string());
            return;
        }
        self.publisher.publish(
            cap_recording::instant_recording::LinuxProcessedCameraFrame {
                pixels: cap_recording::instant_recording::LinuxCameraPixels::new(
                    RenderImagePixels(image.clone()),
                ),
                format: cap_recording::instant_recording::LinuxCameraSampleFormat::Bgra,
                dimensions: (dims.0 as u32, dims.1 as u32),
                stride: dims.0 * 4,
                timestamp,
                generation: self.generation,
                processing: self.processing,
                mask,
            },
        );
    }
}

#[cfg(target_os = "linux")]
fn yuyv_overlay_frame(
    frame: &cap_recording::FFmpegVideoFrame,
    blur: u8,
    generation: u64,
    processing: cap_recording::instant_recording::LinuxCameraProcessing,
) -> Option<cap_recording::instant_recording::LinuxProcessedCameraFrame> {
    if blur != 0 {
        return None;
    }
    cap_recording::instant_recording::LinuxProcessedCameraFrame::from_yuyv422(
        &frame.inner,
        frame.timestamp,
        generation,
        processing,
    )
}

#[cfg(target_os = "linux")]
struct RenderImagePixels(Arc<gpui::RenderImage>);

#[cfg(target_os = "linux")]
impl AsRef<[u8]> for RenderImagePixels {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes(0).unwrap_or_default()
    }
}

#[cfg(target_os = "linux")]
fn validate_recording_camera_frame(
    timestamp: cap_timestamp::Timestamp,
    not_before: Instant,
    epoch: u64,
    current_epoch: u64,
) -> Result<bool, String> {
    if epoch != current_epoch {
        return Err("Camera selection changed during recording".to_string());
    }
    let cap_timestamp::Timestamp::Instant(captured_at) = timestamp else {
        return Err("Camera capture timestamp is not monotonic".to_string());
    };
    Ok(captured_at >= not_before)
}

#[cfg(target_os = "linux")]
fn checked_recording_blur(
    status: &cap_camera_effects::BlurOutputStatus,
    expected_mode: cap_camera_effects::BlurMode,
    dimensions: (u32, u32),
    now: Instant,
) -> Result<Option<cap_recording::instant_recording::LinuxCameraMaskReceipt>, String> {
    match status.applied_at(
        now,
        cap_recording::instant_recording::LINUX_CAMERA_MAX_MASK_AGE,
    ) {
        Ok(applied) if applied.mode == expected_mode && applied.output_dimensions == dimensions => {
            Ok(Some(
                cap_recording::instant_recording::LinuxCameraMaskReceipt {
                    generation: applied.mask.generation,
                    submitted_at: applied.mask.input_submitted_at,
                    completed_at: applied.mask.inference_completed_at,
                },
            ))
        }
        Err(cap_camera_effects::BlurOutputUnavailable::Pending) => Ok(None),
        other => Err(format!("Requested camera blur was not applied: {other:?}")),
    }
}

#[cfg(target_os = "linux")]
fn frozen_processing_state(
    processing: cap_recording::instant_recording::LinuxCameraProcessing,
) -> (u8, bool) {
    use cap_recording::instant_recording::LinuxCameraBlur;
    (
        match processing.blur {
            LinuxCameraBlur::Off => 0,
            LinuxCameraBlur::Light => 1,
            LinuxCameraBlur::Heavy => 2,
        },
        processing.mirrored,
    )
}

#[cfg(not(target_os = "macos"))]
struct CameraPreviewWorkerConfig {
    frames: flume::Receiver<cap_recording::FFmpegVideoFrame>,
    previews: flume::Sender<crate::camera_window::CameraPreviewFrame>,
    commands: flume::Receiver<CameraWorkerCommand>,
    mirrored: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    blur: Arc<AtomicU8>,
}

#[cfg(not(target_os = "macos"))]
fn run_camera_preview_worker(config: CameraPreviewWorkerConfig) {
    let CameraPreviewWorkerConfig {
        frames: frame_rx,
        previews: preview_tx,
        commands: reset_rx,
        mirrored,
        active,
        blur,
    } = config;
    let mut scaler = None;
    let mut processor = None;
    let mut previous_blur = 0;
    let mut blur_failed = false;
    #[cfg(target_os = "linux")]
    let mut recording: Option<RecordingCameraWorker> = None;
    loop {
        #[cfg(target_os = "linux")]
        if recording
            .as_ref()
            .is_some_and(|recording| recording.publisher.is_cancelled())
        {
            recording = None;
            scaler = None;
            processor = None;
            previous_blur = 0;
            blur_failed = false;
        }
        enum Event {
            Frame(Result<cap_recording::FFmpegVideoFrame, flume::RecvError>),
            Command(Result<CameraWorkerCommand, flume::RecvError>),
        }
        let input = &frame_rx;
        #[cfg(target_os = "linux")]
        let input = recording
            .as_ref()
            .map_or(input, |recording| &recording.frames);
        let selector = flume::Selector::new()
            .recv(input, Event::Frame)
            .recv(&reset_rx, Event::Command);
        #[cfg(target_os = "linux")]
        let poll_cancellation = recording.is_some();
        #[cfg(not(target_os = "linux"))]
        let poll_cancellation = false;
        let event = if poll_cancellation {
            selector.wait_timeout(Duration::from_millis(50)).ok()
        } else {
            Some(selector.wait())
        };
        let mut frame = match event {
            Some(Event::Frame(Ok(frame))) => frame,
            Some(Event::Command(Ok(command))) => {
                match command {
                    CameraWorkerCommand::Reset =>
                    {
                        #[cfg(target_os = "linux")]
                        if let Some(recording) = &recording {
                            recording
                                .publisher
                                .fail("Camera preview was reset during recording".to_string());
                        }
                    }
                    #[cfg(target_os = "linux")]
                    CameraWorkerCommand::Record(next) => {
                        if recording.is_some() {
                            next.publisher
                                .fail("Another processed camera lease is still active".to_string());
                            continue;
                        }
                        recording = Some(next);
                    }
                }
                scaler = None;
                processor = None;
                previous_blur = 0;
                blur_failed = false;
                continue;
            }
            Some(Event::Frame(Err(_)) | Event::Command(Err(_))) => break,
            None => continue,
        };
        let processing_active = active.load(Ordering::Acquire);
        #[cfg(target_os = "linux")]
        let processing_active = processing_active || recording.is_some();
        if !processing_active {
            continue;
        }
        while let Ok(newer) = input.try_recv() {
            frame = newer;
        }
        let requested_blur = blur.load(Ordering::Relaxed);
        let requested_mirror = mirrored.load(Ordering::Relaxed);
        #[cfg(target_os = "linux")]
        let (requested_blur, requested_mirror) = if let Some(recording) = &recording {
            match validate_recording_camera_frame(
                frame.timestamp,
                recording.not_before,
                recording.epoch,
                recording.current_epoch.load(Ordering::Acquire),
            ) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    recording.publisher.fail(error);
                    continue;
                }
            }
            frozen_processing_state(recording.processing)
        } else {
            (requested_blur, requested_mirror)
        };
        if requested_blur != previous_blur {
            processor = None;
            blur_failed = false;
            previous_blur = requested_blur;
        }
        let blur_mode = match requested_blur {
            1 => Some(cap_camera_effects::BlurMode::Light),
            2 => Some(cap_camera_effects::BlurMode::Heavy),
            _ => None,
        }
        .filter(|_| !blur_failed && crate::camera_blur_portable::blur_allowed());
        #[cfg(target_os = "linux")]
        if requested_blur != 0
            && blur_mode.is_none()
            && let Some(recording) = &recording
        {
            recording
                .publisher
                .fail("Requested camera blur is unavailable".to_string());
        }
        #[cfg(target_os = "linux")]
        let published_yuyv = recording.as_ref().is_some_and(|recording| {
            let Some(sample) = yuyv_overlay_frame(
                &frame,
                requested_blur,
                recording.generation,
                recording.processing,
            ) else {
                return false;
            };
            recording.publish_sample(sample);
            true
        });
        #[cfg(target_os = "linux")]
        if published_yuyv && !active.load(Ordering::Acquire) {
            continue;
        }
        let max_dims = blur_mode.map(|_| crate::camera_blur_portable::MAX_DIMS);
        let Some((mut image, dims)) =
            camera_preview_image(&frame.inner, &mut scaler, requested_mirror, max_dims)
        else {
            #[cfg(target_os = "linux")]
            if !published_yuyv && let Some(recording) = &recording {
                recording
                    .publisher
                    .fail("Camera frame conversion failed".to_string());
            }
            continue;
        };
        #[cfg(target_os = "linux")]
        let mut applied_mask = None;
        #[cfg(target_os = "linux")]
        let mut effects_ready = requested_blur == 0;
        if let Some(mode) = blur_mode
            && !blur_failed
        {
            if processor.is_none() {
                match crate::camera_blur_portable::PortableCameraBlur::new() {
                    Ok(worker) => {
                        tracing::info!("camera blur preview initialized");
                        processor = Some(worker);
                    }
                    Err(error) => {
                        tracing::warn!("camera blur preview unavailable: {error:#}");
                        blur_failed = true;
                        #[cfg(target_os = "linux")]
                        if let Some(recording) = &recording {
                            recording.publisher.fail(format!(
                                "Requested camera blur initialization failed: {error:#}"
                            ));
                        }
                    }
                }
            }
            if let Some(worker) = processor.as_mut() {
                #[cfg(target_os = "linux")]
                let require_verified_output = recording.is_some();
                #[cfg(not(target_os = "linux"))]
                let require_verified_output = false;
                let processed = if require_verified_output {
                    worker
                        .process_with_status(&image, dims, mode)
                        .map(|(image, status)| (image, Some(status)))
                } else {
                    worker
                        .process(&image, dims, mode)
                        .map(|image| (image, None))
                };
                match processed {
                    Ok((blurred, status)) => {
                        image = blurred;
                        #[cfg(not(target_os = "linux"))]
                        drop(status);
                        #[cfg(target_os = "linux")]
                        if let Some(recording) = &recording {
                            let applied = status
                                .as_ref()
                                .ok_or_else(|| {
                                    "Requested camera blur has no output receipt".to_string()
                                })
                                .and_then(|status| {
                                    checked_recording_blur(
                                        status,
                                        mode,
                                        (dims.0 as u32, dims.1 as u32),
                                        Instant::now(),
                                    )
                                });
                            match applied {
                                Ok(mask) => {
                                    effects_ready = mask.is_some();
                                    applied_mask = mask;
                                }
                                Err(error) => recording.publisher.fail(error),
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!("camera blur preview stopped: {error:#}");
                        processor = None;
                        blur_failed = true;
                        #[cfg(target_os = "linux")]
                        if let Some(recording) = &recording {
                            recording
                                .publisher
                                .fail(format!("Requested camera blur failed: {error:#}"));
                        }
                    }
                }
            }
        }
        #[cfg(target_os = "linux")]
        if !published_yuyv
            && effects_ready
            && let Some(recording) = &recording
        {
            recording.publish(&image, dims, frame.timestamp, applied_mask);
        }
        if active.load(Ordering::Acquire) {
            match preview_tx.try_send(crate::camera_window::CameraPreviewFrame {
                image,
                dims,
                timestamp: frame.timestamp,
            }) {
                Ok(()) | Err(flume::TrySendError::Full(_)) => {}
                Err(flume::TrySendError::Disconnected(_)) => {
                    #[cfg(target_os = "linux")]
                    if recording.is_some() {
                        continue;
                    }
                    break;
                }
            }
        }
    }
}

pub struct Feeds {
    camera_actor: Option<ActorRef<CameraFeed>>,
    camera_preview_sender: Option<flume::Sender<PreviewCameraFrame>>,
    camera_input_gate: Arc<tokio::sync::Mutex<()>>,
    mic_input_gate: Arc<tokio::sync::Mutex<()>>,
    mic_input_epoch: Arc<AtomicU64>,
    mic_actor: Option<ActorRef<MicrophoneFeed>>,
    camera_settings: Option<camera::CameraDeviceSettings>,
    microphone_settings: Option<microphone::MicrophoneDeviceSettings>,
    applied_settings: crate::store::RecordingDeviceSettings,
    camera_input_pending: bool,
    camera_preview_not_before: Option<cap_timestamp::Timestamps>,
    mic_input_pending: bool,
    mic_input_released: bool,
    /// The inputs were released while a Cap Notes note kept the microphone
    /// open; the note releases it when it ends.
    mic_release_deferred: bool,
    microphone_error: Option<String>,
    camera_ready: Option<InputReady>,
    microphone_ready: Option<InputReady>,
    /// Selected camera; `Some` while the preview window should exist.
    pub camera: Option<SelectedCamera>,
    /// A still picture standing in for the camera. Never set together with
    /// `camera`: choosing either one clears the other.
    pub camera_picture: Option<Arc<crate::camera_picture::CameraPicture>>,
    pub remembered_camera_picture: Option<std::path::PathBuf>,
    pub picking_camera_picture: bool,
    pub previous_camera: Option<SelectedCamera>,
    /// Selected microphone name.
    pub microphone: Option<String>,
    mic_level: Entity<MicLevel>,
    mic_level_shown: Arc<std::sync::atomic::AtomicU64>,
    pub camera_error: Option<String>,
    camera_preview_parked: bool,
    /// Bumped on every camera/mic selection change; async completions from a
    /// previous selection see a stale epoch and drop their result.
    camera_epoch: u64,
    mic_epoch: u64,
    #[cfg(not(target_os = "macos"))]
    camera_preview_mirrored: Arc<AtomicBool>,
    #[cfg(not(target_os = "macos"))]
    camera_preview_active: Arc<AtomicBool>,
    #[cfg(not(target_os = "macos"))]
    camera_preview_blur: Arc<AtomicU8>,
    #[cfg(not(target_os = "macos"))]
    camera_preview_reset: Option<flume::Sender<CameraWorkerCommand>>,
    camera_input_epoch: Arc<AtomicU64>,
    #[cfg(target_os = "linux")]
    camera_recording_active: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    camera_recording_generation: Arc<std::sync::atomic::AtomicU64>,
    // Channel-holding tasks; dropping them ends the pumps.
    _frame_pump: Option<gpui::Task<()>>,
    _meter_pump: Option<gpui::Task<()>>,
    mic_meter_tx: Option<flume::Sender<MicrophoneSamples>>,
    // The mic error channel must outlive the stream (see recording.rs).
    _mic_errors: Option<flume::Receiver<cpal::StreamError>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedCamera {
    pub id: DeviceOrModelID,
    pub label: String,
    pub device_id: String,
    pub model_id: Option<cap_camera::ModelID>,
}

struct FeedsGlobal(Entity<Feeds>);
impl Global for FeedsGlobal {}

/// The live mic level: rolling 200ms max in dB FS, `-96` when absent. Kept
/// out of `Feeds` because windows read device state from `Feeds` in render,
/// so each of its notifies redraws them, and the level changes up to 20
/// times a second.
pub struct MicLevel {
    db: f64,
}

impl MicLevel {
    pub fn db(&self) -> f64 {
        self.db
    }

    fn set(&mut self, db: f64, cx: &mut Context<Self>) {
        if self.db != db {
            self.db = db;
            cx.notify();
        }
    }
}

impl Feeds {
    pub fn camera_input_pending(&self) -> bool {
        self.camera_input_pending
    }

    pub fn init(cx: &mut App) -> Entity<Self> {
        let mic_level = cx.new(|_| MicLevel { db: -96.0 });
        let feeds = cx.new(|_| Self {
            camera_actor: None,
            camera_preview_sender: None,
            camera_input_gate: Arc::new(tokio::sync::Mutex::new(())),
            mic_input_gate: Arc::new(tokio::sync::Mutex::new(())),
            mic_input_epoch: Arc::new(AtomicU64::new(0)),
            mic_actor: None,
            camera_settings: None,
            microphone_settings: None,
            applied_settings: crate::store::RecordingDeviceSettings::default(),
            camera_input_pending: false,
            camera_preview_not_before: None,
            mic_input_pending: false,
            mic_input_released: false,
            mic_release_deferred: false,
            microphone_error: None,
            camera_ready: None,
            microphone_ready: None,
            camera: None,
            camera_picture: None,
            remembered_camera_picture: crate::store::load()
                .camera_picture
                .map(|choice| choice.path)
                .filter(|path| path.is_file()),
            picking_camera_picture: false,
            previous_camera: None,
            microphone: None,
            mic_level,
            mic_level_shown: Arc::new(std::sync::atomic::AtomicU64::new((-96.0f64).to_bits())),
            camera_error: None,
            camera_preview_parked: false,
            camera_epoch: 0,
            mic_epoch: 0,
            #[cfg(not(target_os = "macos"))]
            camera_preview_mirrored: Arc::new(AtomicBool::new(false)),
            #[cfg(not(target_os = "macos"))]
            camera_preview_active: Arc::new(AtomicBool::new(true)),
            #[cfg(not(target_os = "macos"))]
            camera_preview_blur: Arc::new(AtomicU8::new(0)),
            #[cfg(not(target_os = "macos"))]
            camera_preview_reset: None,
            camera_input_epoch: Arc::new(AtomicU64::new(0)),
            #[cfg(target_os = "linux")]
            camera_recording_active: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "linux")]
            camera_recording_generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            _frame_pump: None,
            _meter_pump: None,
            mic_meter_tx: None,
            _mic_errors: None,
        });
        cx.set_global(FeedsGlobal(feeds.clone()));
        feeds
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<FeedsGlobal>().0.clone()
    }

    pub fn try_global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<FeedsGlobal>().map(|g| g.0.clone())
    }

    /// The live actors, for a recording to lock. `None` when nothing is
    /// selected (or the actor died -- `recording::start` falls back to a
    /// per-recording feed in that case).
    pub fn camera_actor(&self) -> Option<ActorRef<CameraFeed>> {
        if self.camera_preview_parked {
            return None;
        }
        self.camera.as_ref()?;
        self.camera_actor.clone().filter(|actor| actor.is_alive())
    }

    #[cfg(target_os = "linux")]
    pub fn camera_processing_factory(&self) -> Option<CameraProcessingFactory> {
        Some(CameraProcessingFactory {
            commands: self.camera_preview_reset.clone()?,
            actor: self.camera_actor()?,
            selected: self.camera.as_ref()?.id.clone(),
            epoch: self.camera_epoch,
            current_epoch: self.camera_input_epoch.clone(),
            recording_active: self.camera_recording_active.clone(),
            next_generation: self.camera_recording_generation.clone(),
        })
    }

    pub fn mic_actor(&self) -> Option<ActorRef<MicrophoneFeed>> {
        self.microphone.as_ref()?;
        self.mic_actor.clone().filter(|actor| actor.is_alive())
    }

    /// The level meter's input, for a recording that has to open its own
    /// microphone feed.
    pub fn mic_meter(&self) -> Option<flume::Sender<MicrophoneSamples>> {
        self.mic_meter_tx.clone()
    }

    pub fn input_readiness(&self) -> InputReadiness {
        InputReadiness {
            camera: self
                .camera_ready
                .clone()
                .filter(|_| self.camera_actor().is_some()),
            microphone: self
                .microphone_ready
                .clone()
                .filter(|_| self.mic_actor().is_some()),
        }
    }

    pub fn applied_device_settings(&self) -> crate::store::RecordingDeviceSettings {
        self.applied_settings
    }

    pub fn requested_device_settings(&self) -> crate::store::RecordingDeviceSettings {
        crate::store::RecordingDeviceSettings {
            camera: self.camera_settings,
            microphone: self.microphone_settings,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn set_camera_preview_rendering(&self, enabled: bool) -> bool {
        self.camera_preview_active.swap(enabled, Ordering::AcqRel)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn set_camera_preview_state(&self, mirrored: bool, blur: crate::store::BlurMode) {
        self.camera_preview_mirrored
            .store(mirrored, Ordering::Relaxed);
        self.camera_preview_blur.store(
            match blur {
                crate::store::BlurMode::Off => 0,
                crate::store::BlurMode::Light => 1,
                crate::store::BlurMode::Heavy => 2,
                crate::store::BlurMode::Remove => 0,
            },
            Ordering::Relaxed,
        );
    }

    /// Select (or deselect) the camera. Opens/closes the preview window and
    /// points the app-scoped feed at the device.
    pub fn set_camera(&mut self, selection: Option<SelectedCamera>, cx: &mut Context<Self>) {
        let settings = selection.as_ref().and_then(|selection| {
            crate::store::RecordingDeviceSettings::for_camera(
                &selection.device_id,
                selection.model_id.as_ref(),
            )
        });
        self.set_camera_with_settings(selection, settings, cx);
    }

    pub fn set_camera_with_settings(
        &mut self,
        selection: Option<SelectedCamera>,
        settings: Option<camera::CameraDeviceSettings>,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.camera == selection
            && self.camera_settings == settings
            && self.camera_error.is_none()
        {
            return self.camera_epoch;
        }
        crate::camera_window::clear_parked_camera_preview(cx);
        self.camera_epoch += 1;
        self.camera_input_epoch
            .store(self.camera_epoch, Ordering::Release);
        if selection.is_some() {
            self.previous_camera = None;
            if self.camera_picture.take().is_some() {
                persist_camera_picture(None, cx);
            }
        }
        self.camera = selection.clone();
        self.camera_ready = None;
        self.camera_settings = settings;
        self.applied_settings.camera = None;
        self.camera_input_pending = false;
        self.camera_preview_not_before = None;
        self.camera_error = None;
        cx.notify();

        match selection {
            Some(selection) if !self.camera_preview_parked => {
                self.start_camera_preview(selection, cx);
            }
            Some(_) => self.remove_camera_input(cx),
            None => {
                self.remove_camera_input(cx);
                if self.camera_picture.is_none() {
                    cx.defer(app_windows::close_camera_window);
                }
            }
        }
        self.camera_epoch
    }

    pub fn set_camera_picture(
        &mut self,
        picture: Option<Arc<crate::camera_picture::CameraPicture>>,
        cx: &mut Context<Self>,
    ) {
        let same = match (&self.camera_picture, &picture) {
            (Some(current), Some(next)) => current.path == next.path,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        if picture.is_some()
            && let Some(camera) = self.camera.clone()
        {
            self.camera_picture = picture.clone();
            self.set_camera_with_settings(None, None, cx);
            self.previous_camera = Some(camera);
        }
        if let Some(picture) = &picture {
            self.remembered_camera_picture = Some(picture.path.clone());
            let kept = picture.path.clone();
            cx.background_executor()
                .spawn(async move { crate::camera_picture::retire_older(&kept) })
                .detach();
        }
        let had_picture = self.camera_picture.is_some();
        self.camera_picture = picture.clone();
        persist_camera_picture(picture.as_ref().map(|picture| picture.path.clone()), cx);
        cx.notify();
        match picture {
            Some(_) => {
                if !self.camera_preview_parked {
                    cx.defer(app_windows::open_camera_window);
                }
            }
            None if had_picture && self.camera.is_none() => {
                cx.defer(app_windows::close_camera_window);
            }
            None => {}
        }
    }

    pub fn forget_camera_picture(&mut self, cx: &mut Context<Self>) {
        if self.remembered_camera_picture.take().is_some() {
            cx.notify();
        }
    }

    pub fn use_previous_camera(&mut self, cx: &mut Context<Self>) {
        if let Some(camera) = self.previous_camera.clone() {
            self.set_camera(Some(camera), cx);
        }
    }

    pub(crate) fn camera_preview_epoch(&self) -> Option<u64> {
        (self.camera.is_some()
            && !self.camera_preview_parked
            && !self.camera_input_pending
            && self.camera_error.is_none()
            && self.camera_preview_not_before.is_some())
        .then_some(self.camera_epoch)
    }

    pub(crate) fn accepts_camera_preview(&self, timestamp: cap_timestamp::Timestamp) -> bool {
        self.camera_preview_epoch().is_some()
            && camera_preview_frame_is_fresh(timestamp, self.camera_preview_not_before)
    }

    pub fn camera_configuration_result(&self, epoch: u64) -> Option<Result<(), String>> {
        configuration_result(
            self.camera_epoch,
            epoch,
            self.camera_input_pending,
            self.camera_error.as_deref(),
        )
    }

    pub fn microphone_configuration_result(&self, epoch: u64) -> Option<Result<(), String>> {
        configuration_result(
            self.mic_epoch,
            epoch,
            self.mic_input_pending,
            self.microphone_error.as_deref(),
        )
    }

    pub fn park_camera_preview(&mut self, cx: &mut Context<Self>) {
        if self.camera_preview_parked {
            return;
        }

        self.camera_preview_parked = true;
        self.camera_preview_not_before = None;
        self.applied_settings.camera = None;
        self.camera_input_pending = false;
        self.camera_epoch += 1;
        self.camera_input_epoch
            .store(self.camera_epoch, Ordering::Release);

        #[cfg(not(target_os = "macos"))]
        {
            self.camera_preview_active.store(false, Ordering::Release);
            if let Some(reset) = &self.camera_preview_reset {
                let _ = reset.try_send(CameraWorkerCommand::Reset);
            }
        }

        self.remove_camera_input(cx);

        tracing::info!("camera preview parked");
    }

    pub fn resume_camera_preview(&mut self, cx: &mut Context<Self>) {
        if !self.camera_preview_parked {
            return;
        }

        self.camera_preview_parked = false;
        self.mic_release_deferred = false;
        #[cfg(not(target_os = "macos"))]
        self.camera_preview_active.store(true, Ordering::Release);
        if let Some(selection) = self.camera.clone() {
            self.camera_epoch += 1;
            self.camera_input_epoch
                .store(self.camera_epoch, Ordering::Release);
            self.start_camera_preview(selection, cx);
            tracing::info!("camera preview resumed");
        } else if self.camera_picture.is_some() {
            cx.defer(app_windows::open_camera_window);
        }
    }

    fn start_camera_preview(&mut self, selection: SelectedCamera, cx: &mut Context<Self>) {
        self.camera_error = None;
        self.camera_input_pending = true;
        self.camera_preview_not_before = None;
        self.applied_settings.camera = None;
        let epoch = self.camera_epoch;
        let settings = self.camera_settings;
        let actor = self.ensure_camera_actor(cx);
        let sender = self.camera_preview_sender.clone();
        let gate = self.camera_input_gate.clone();
        let current_epoch = self.camera_input_epoch.clone();
        let readiness_epoch = current_epoch.clone();
        let set = gpui_tokio::Tokio::spawn(cx, async move {
            #[cfg(target_os = "macos")]
            await_current_input_consent(
                crate::permissions::ensure_capture_media_permission(
                    crate::permissions::OSPermission::Camera,
                ),
                &current_epoch,
                epoch,
            )
            .await?;
            let ready = camera_input_operation(&gate, &current_epoch, epoch, async {
                let sender = sender
                    .as_ref()
                    .ok_or_else(|| "Camera preview subscription is unavailable".to_string())?;
                attach_camera_preview_sender(&actor, sender).await?;
                actor
                    .ask(camera::SetInput {
                        id: selection.id,
                        settings,
                    })
                    .await
                    .map_err(|error| error.to_string())
            })
            .await?;
            let camera = if let Some(ready) = ready {
                let (_, info) = ready.await.map_err(|error| error.to_string())?;
                Some(camera::CameraDeviceSettings {
                    width: Some(info.width),
                    height: Some(info.height),
                    frame_rate: Some(info.frame_rate.0 as f32 / info.frame_rate.1 as f32),
                })
            } else {
                None
            };
            Ok::<_, String>(crate::store::RecordingDeviceSettings {
                camera,
                microphone: None,
            })
        });
        let ready = owned_input_readiness(
            async move { set.await.unwrap_or_else(|error| Err(error.to_string())) },
            readiness_epoch,
            epoch,
        );
        self.camera_ready = Some(ready.clone());
        cx.spawn(async move |this, cx| {
            let result = ready.await;
            this.update(cx, |this, cx| {
                if this.camera_epoch != epoch {
                    return;
                }
                this.camera_input_pending = false;
                crate::media_access::MediaAccess::refresh_global(cx);
                match result {
                    Ok(settings) => {
                        this.applied_settings.camera = settings.camera;
                        this.camera_preview_not_before = Some(cap_timestamp::Timestamps::now());
                    }
                    Err(error) => {
                        tracing::error!("camera input failed: {error}");
                        this.camera_error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.defer(app_windows::open_camera_window);
    }

    fn remove_camera_input(&self, cx: &Context<Self>) {
        let Some(actor) = self.camera_actor.clone() else {
            return;
        };
        let gate = self.camera_input_gate.clone();
        let current_epoch = self.camera_input_epoch.clone();
        let epoch = self.camera_epoch;
        gpui_tokio::Tokio::spawn(cx, async move {
            if let Err(error) = camera_input_operation(&gate, &current_epoch, epoch, async {
                actor
                    .ask(camera::RemoveInput)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
            {
                tracing::warn!("releasing the camera preview input: {error}");
            }
        })
        .detach();
    }

    /// Select (or deselect) the microphone. The feed keeps running between
    /// recordings so the pickers and bar have a live level.
    pub fn set_microphone(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        let settings = label
            .as_deref()
            .and_then(crate::store::RecordingDeviceSettings::for_microphone);
        self.set_microphone_with_settings(label, settings, cx);
    }

    pub fn set_microphone_with_settings(
        &mut self,
        label: Option<String>,
        settings: Option<microphone::MicrophoneDeviceSettings>,
        cx: &mut Context<Self>,
    ) -> u64 {
        if self.microphone == label
            && self.microphone_settings == settings
            && !self.mic_input_released
            && self.microphone_error.is_none()
        {
            return self.mic_epoch;
        }
        self.mic_epoch += 1;
        self.mic_input_epoch
            .store(self.mic_epoch, Ordering::Release);
        self.microphone = label.clone();
        self.microphone_settings = settings;
        self.applied_settings.microphone = None;
        self.microphone_error = None;
        self.mic_input_pending = label.is_some();
        self.mic_input_released = false;
        self.set_mic_level(-96.0, cx);
        let epoch = self.mic_epoch;
        let actor = self.ensure_mic_actor(cx);
        let gate = self.mic_input_gate.clone();
        let current_epoch = self.mic_input_epoch.clone();
        let readiness_epoch = current_epoch.clone();
        let task = gpui_tokio::Tokio::spawn(cx, async move {
            #[cfg(target_os = "macos")]
            if label.is_some() {
                await_current_input_consent(
                    crate::permissions::ensure_capture_media_permission(
                        crate::permissions::OSPermission::Microphone,
                    ),
                    &current_epoch,
                    epoch,
                )
                .await?;
            }
            let ready = camera_input_operation(&gate, &current_epoch, epoch, async {
                if let Some(label) = label {
                    actor
                        .ask(microphone::SetInput { label, settings })
                        .await
                        .map(Some)
                        .map_err(|error| error.to_string())
                } else {
                    actor
                        .ask(microphone::RemoveInput)
                        .await
                        .map(|()| None)
                        .map_err(|error| error.to_string())
                }
            })
            .await?;
            let microphone = if let Some(Some(ready)) = ready {
                let config = ready.await.map_err(|error| error.to_string())?;
                Some(microphone::MicrophoneDeviceSettings {
                    sample_rate: Some(config.sample_rate().0),
                    channels: Some(config.channels()),
                })
            } else {
                None
            };
            Ok::<_, String>(crate::store::RecordingDeviceSettings {
                camera: None,
                microphone,
            })
        });
        let ready = owned_input_readiness(
            async move { task.await.unwrap_or_else(|error| Err(error.to_string())) },
            readiness_epoch,
            epoch,
        );
        self.microphone_ready = Some(ready.clone());
        cx.spawn(async move |this, cx| {
            let result = ready.await;
            this.update(cx, |this, cx| {
                if this.mic_epoch != epoch {
                    return;
                }
                this.mic_input_pending = false;
                crate::media_access::MediaAccess::refresh_global(cx);
                match result {
                    Ok(settings) => this.applied_settings.microphone = settings.microphone,
                    Err(error) => {
                        tracing::warn!("microphone input failed: {error}");
                        this.microphone_error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
        epoch
    }

    /// Drop the live camera and microphone inputs without forgetting what was
    /// selected.
    ///
    /// `CapWindowId::Main`'s `CloseRequested` arm (`lib.rs:5666-5697`): when
    /// nothing is recording, hiding the main window pauses the camera preview
    /// and `ask`s both feeds for `RemoveInput`. It does *not* clear the
    /// frontend's `rawOptions` -- the pickers still show the device that was
    /// chosen -- so neither does this: only the hardware is released.
    pub fn release_inputs(&mut self, cx: &mut Context<Self>) {
        self.park_camera_preview(cx);
        self.mic_epoch += 1;
        self.mic_input_epoch
            .store(self.mic_epoch, Ordering::Release);
        self.mic_input_pending = false;
        self.mic_input_released = true;
        self.applied_settings.microphone = None;
        self.microphone_ready = None;
        if let Some(actor) = self.mic_actor.clone() {
            let gate = self.mic_input_gate.clone();
            let current_epoch = self.mic_input_epoch.clone();
            let epoch = self.mic_epoch;
            gpui_tokio::Tokio::spawn(cx, async move {
                if let Err(error) = camera_input_operation(&gate, &current_epoch, epoch, async {
                    actor
                        .ask(microphone::RemoveInput)
                        .await
                        .map_err(|error| error.to_string())
                })
                .await
                {
                    tracing::warn!("releasing the microphone feed: {error}");
                }
            })
            .detach();
        }
        self.set_mic_level(-96.0, cx);
        cx.notify();
    }

    /// `release_inputs` while a note records: the camera is parked the same
    /// way and the microphone stays open for the note, which calls
    /// [`Self::finish_deferred_mic_release`] when it ends.
    pub fn release_inputs_except_note_mic(&mut self, cx: &mut Context<Self>) {
        self.park_camera_preview(cx);
        self.mic_release_deferred = true;
    }

    pub fn mic_input_released(&self) -> bool {
        self.mic_input_released
    }

    /// A note reopened a microphone the inputs had released.
    pub fn defer_mic_release(&mut self) {
        self.mic_release_deferred = true;
    }

    /// A note ended: releases the microphone it kept open, unless a screen
    /// recording now holds the feed.
    pub fn finish_deferred_mic_release(&mut self, screen_idle: bool, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.mic_release_deferred) && screen_idle {
            self.release_inputs(cx);
        }
    }

    /// Opens the selected camera again on the same feed, for a camera that was
    /// unplugged and is back. A feed a recording holds takes the same device
    /// back without a new lock. The camera epoch stays: it is the same
    /// selection, and a Linux Instant recording's camera worker checks the
    /// epoch on every frame, so a new one would end its video. The input
    /// watch never runs two reopens at once.
    pub fn restart_camera(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.camera.clone() else {
            return;
        };
        if self.camera_preview_parked {
            return;
        }
        self.camera_ready = None;
        self.start_camera_preview(selection, cx);
        cx.notify();
    }

    /// An Instant recording moved onto `label`, opened on a feed of its own.
    /// Selects it (the main window persists that) and lets the app feed close
    /// the microphone the recording left, so the level meter only hears the
    /// new one. The app feed reopens the selection after the recording.
    pub fn adopt_recording_microphone(&mut self, label: String, cx: &mut Context<Self>) {
        self.mic_epoch += 1;
        self.mic_input_epoch
            .store(self.mic_epoch, Ordering::Release);
        self.microphone_settings = crate::store::RecordingDeviceSettings::for_microphone(&label);
        self.microphone = Some(label);
        self.mic_input_pending = false;
        self.mic_input_released = true;
        self.microphone_error = None;
        self.applied_settings.microphone = None;
        self.microphone_ready = None;
        if let Some(actor) = self.mic_actor.clone() {
            let gate = self.mic_input_gate.clone();
            let current_epoch = self.mic_input_epoch.clone();
            let epoch = self.mic_epoch;
            gpui_tokio::Tokio::spawn(cx, async move {
                if let Err(error) = camera_input_operation(&gate, &current_epoch, epoch, async {
                    actor
                        .ask(microphone::RemoveInput)
                        .await
                        .map_err(|error| error.to_string())
                })
                .await
                {
                    tracing::warn!(
                        "releasing the microphone a recording switched away from: {error}"
                    );
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub fn mic_level(&self) -> &Entity<MicLevel> {
        &self.mic_level
    }

    fn set_mic_level(&mut self, db: f64, cx: &mut Context<Self>) {
        self.mic_level_shown.store(db.to_bits(), Ordering::Release);
        self.mic_level.update(cx, |level, cx| level.set(db, cx));
    }

    fn ensure_camera_actor(&mut self, cx: &mut Context<Self>) -> ActorRef<CameraFeed> {
        let actor = self.camera_actor.clone().filter(|actor| actor.is_alive());
        if let Some(actor) = actor.as_ref()
            && self
                .camera_preview_sender
                .as_ref()
                .is_some_and(|sender| !sender.is_disconnected())
        {
            return actor.clone();
        }

        // kameo spawns onto the ambient tokio runtime; this method runs on
        // gpui's main thread, so enter the gpui_tokio runtime first or the
        // spawn panics (unwind across the objc frame aborts the process).
        let actor = actor.unwrap_or_else(|| {
            let _runtime = gpui_tokio::Tokio::handle(cx).enter();
            CameraFeed::spawn(CameraFeed::default())
        });

        // The preview channel: bounded(4) so a stalled UI drops frames instead
        // of ballooning; the pump drains on the main thread and hands each
        // frame straight to the camera window.
        #[cfg(target_os = "macos")]
        let pump = {
            let (frame_tx, frame_rx) = flume::bounded::<cap_recording::NativeCameraFrame>(4);
            self.camera_preview_sender = Some(frame_tx);

            cx.spawn(async move |_this, cx| {
                while let Ok(frame) = frame_rx.recv_async().await {
                    cx.update(|cx| app_windows::deliver_camera_frame(frame, cx));
                }
            })
        };

        #[cfg(not(target_os = "macos"))]
        let pump = {
            let (frame_tx, frame_rx) = flume::bounded::<cap_recording::FFmpegVideoFrame>(4);
            self.camera_preview_sender = Some(frame_tx);
            let (preview_tx, preview_rx) = flume::bounded(2);
            let (reset_tx, reset_rx) = flume::bounded(4);
            self.camera_preview_reset = Some(reset_tx);
            let mirrored = self.camera_preview_mirrored.clone();
            let active = self.camera_preview_active.clone();
            let blur = self.camera_preview_blur.clone();
            if let Err(error) = std::thread::Builder::new()
                .name("camera-preview".into())
                .stack_size(crate::MEDIA_THREAD_STACK_SIZE)
                .spawn(move || {
                    run_camera_preview_worker(CameraPreviewWorkerConfig {
                        frames: frame_rx,
                        previews: preview_tx,
                        commands: reset_rx,
                        mirrored,
                        active,
                        blur,
                    });
                })
            {
                tracing::error!("starting camera preview worker: {error}");
            }

            cx.spawn(async move |_this, cx| {
                while let Ok(frame) = preview_rx.recv_async().await {
                    cx.update(|cx| app_windows::deliver_camera_frame(frame, cx));
                }
            })
        };

        self._frame_pump = Some(pump);
        self.camera_actor = Some(actor.clone());
        actor
    }

    fn ensure_mic_actor(&mut self, cx: &mut Context<Self>) -> ActorRef<MicrophoneFeed> {
        if let Some(actor) = self.mic_actor.clone()
            && actor.is_alive()
        {
            return actor;
        }

        let (error_tx, error_rx) = flume::unbounded();
        self._mic_errors = Some(error_rx);
        // Same runtime-entry requirement as the camera actor above.
        let actor = {
            let _runtime = gpui_tokio::Tokio::handle(cx).enter();
            MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx))
        };

        // Meter channel, attached once for the actor's lifetime -- the same
        // shape as the Tauri `mic_meter_sender`.
        let (meter_tx, meter_rx) = flume::bounded::<MicrophoneSamples>(16);
        self.mic_meter_tx = Some(meter_tx.clone());
        {
            let actor = actor.clone();
            gpui_tokio::Tokio::spawn(cx, async move {
                if let Err(error) = actor.ask(microphone::AddSender(meter_tx)).await {
                    tracing::error!("attaching mic meter sender: {error}");
                }
            })
            .detach();
        }

        // Port of `audio_meter.rs`. The windowing runs off the main thread so
        // an audio callback (50-100/s) only wakes the UI when the level it
        // would draw has changed.
        let (wake, wakes) = flume::bounded::<()>(1);
        let latest = Arc::new(std::sync::atomic::AtomicU64::new((-96.0f64).to_bits()));
        let mut sender = MeterSender {
            window: MeterWindow::default(),
            shown: self.mic_level_shown.clone(),
            latest: latest.clone(),
            wake,
        };
        let meter = cx.background_executor().spawn(async move {
            while let Ok(samples) = meter_rx.recv_async().await {
                sender.push(Instant::now(), db_fs(&samples));
            }
        });
        let pump = cx.spawn(async move |this, cx| {
            let _meter = meter;
            while wakes.recv_async().await.is_ok() {
                let level = f64::from_bits(latest.load(Ordering::Acquire));
                if this
                    .update(cx, |this: &mut Feeds, cx| this.set_mic_level(level, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        self._meter_pump = Some(pump);
        self.mic_actor = Some(actor.clone());
        actor
    }
}

#[cfg(any(not(target_os = "macos"), test))]
pub(crate) fn camera_preview_image(
    frame: &ffmpeg::frame::Video,
    scaler: &mut Option<ffmpeg::software::scaling::Context>,
    mirrored: bool,
    max_dims: Option<(u32, u32)>,
) -> Option<(Arc<gpui::RenderImage>, (usize, usize))> {
    let source_width = frame.width();
    let source_height = frame.height();
    let (width, height) = match max_dims {
        Some(max) => {
            crate::camera_blur_portable::fitted_dimensions(source_width, source_height, max)?
        }
        None if source_width > 0 && source_height > 0 => (source_width, source_height),
        None => return None,
    };

    // Even-width 1:1 YUYV, UYVY, and NV12. Odd widths stay here: swscale
    // resamples that chroma, and the kernel does not.
    if width == source_width
        && height == source_height
        && let Some(pixels) = bt601_preview_bgra(frame, mirrored)
    {
        return bgra_preview_image(pixels, width, height);
    }

    let mut converted = ffmpeg::frame::Video::empty();
    let source = if frame.format() == ffmpeg::format::Pixel::BGRA
        && width == source_width
        && height == source_height
    {
        frame
    } else {
        let definition = scaler.as_ref().map(|context| context.input());
        let output = scaler.as_ref().map(|context| context.output());
        if definition.is_none_or(|input| {
            input.format != frame.format()
                || input.width != source_width
                || input.height != source_height
        }) || output.is_none_or(|output| output.width != width || output.height != height)
        {
            *scaler = Some(
                ffmpeg::software::scaling::Context::get(
                    frame.format(),
                    source_width,
                    source_height,
                    ffmpeg::format::Pixel::BGRA,
                    width,
                    height,
                    ffmpeg::software::scaling::Flags::BILINEAR,
                )
                .ok()?,
            );
        }
        scaler.as_mut()?.run(frame, &mut converted).ok()?;
        &converted
    };

    let width = width as usize;
    let height = height as usize;
    let pixels = cap_gpui_kernels::frame::copy_rows(
        source.data(0),
        width.checked_mul(4)?,
        source.stride(0),
        height,
        mirrored,
    )?;
    bgra_preview_image(pixels, width as u32, height as u32)
}

#[cfg(any(not(target_os = "macos"), test))]
fn bt601_preview_bgra(frame: &ffmpeg::frame::Video, mirrored: bool) -> Option<Vec<u8>> {
    use cap_gpui_kernels::camera_bgra::{self, Packed422};

    let width = frame.width() as usize;
    let height = frame.height() as usize;
    match frame.format() {
        ffmpeg::format::Pixel::YUYV422 => camera_bgra::packed422_to_bgra(
            frame.data(0),
            width,
            height,
            frame.stride(0),
            Packed422::Yuyv,
            mirrored,
        ),
        ffmpeg::format::Pixel::UYVY422 => camera_bgra::packed422_to_bgra(
            frame.data(0),
            width,
            height,
            frame.stride(0),
            Packed422::Uyvy,
            mirrored,
        ),
        ffmpeg::format::Pixel::NV12 => camera_bgra::nv12_to_bgra(
            frame.data(0),
            frame.data(1),
            width,
            height,
            frame.stride(0),
            frame.stride(1),
            mirrored,
        ),
        _ => None,
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn bgra_preview_image(
    pixels: Vec<u8>,
    width: u32,
    height: u32,
) -> Option<(Arc<gpui::RenderImage>, (usize, usize))> {
    let image = image::RgbaImage::from_raw(width, height, pixels)?;
    let image = Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(image)
    ]));
    Some((image, (width as usize, height as usize)))
}

/// The quietest level any meter draws: `bar_level` bottoms out at -60 dB and
/// `picker_level` at -40 dB, so anything below looks identical everywhere.
const METER_FLOOR_DB: f64 = -60.0;

/// A 200ms max-hold window, coalesced to ~20 updates/s and quantized to
/// 0.5dB (under a pixel on both level mappings).
#[derive(Default)]
struct MeterWindow {
    entries: Vec<(Instant, f64)>,
    last_push: Option<Instant>,
}

impl MeterWindow {
    fn push(&mut self, now: Instant, db: f64) -> Option<f64> {
        self.entries.push((now, db));
        self.entries
            .retain(|(at, _)| now.saturating_duration_since(*at) <= Duration::from_millis(200));
        if self
            .last_push
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_millis(50))
        {
            return None;
        }
        self.last_push = Some(now);
        let max = self
            .entries
            .iter()
            .map(|(_, db)| *db)
            .fold(f64::MIN, f64::max);
        Some((max * 2.0).round() / 2.0)
    }
}

/// Only the newest level is kept, so a UI thread that falls behind draws the
/// current level rather than a queued one.
struct MeterSender {
    window: MeterWindow,
    shown: Arc<std::sync::atomic::AtomicU64>,
    latest: Arc<std::sync::atomic::AtomicU64>,
    wake: flume::Sender<()>,
}

impl MeterSender {
    fn push(&mut self, now: Instant, db: f64) {
        let Some(level) = self.window.push(now, db) else {
            return;
        };
        let level = level.max(METER_FLOOR_DB);
        self.latest.store(level.to_bits(), Ordering::Release);
        if level.to_bits() != self.shown.load(Ordering::Acquire) {
            let _ = self.wake.try_send(());
        }
    }
}

/// `db_fs` from `src-tauri/src/audio_meter.rs`: peak of the batch as dB FS,
/// clamped to [-96, 0].
fn db_fs(samples: &MicrophoneSamples) -> f64 {
    sample_bytes_db_fs(&samples.data, samples.format)
}

fn sample_bytes_db_fs(data: &[u8], format: cpal::SampleFormat) -> f64 {
    use cpal::{Sample, SampleFormat};

    let sample_size = format.sample_size();
    if sample_size == 0 || data.len() < sample_size {
        return -96.0;
    }
    let peak = data
        .chunks_exact(sample_size)
        .map(|data| {
            let value: f64 = match format {
                SampleFormat::I8 => i8::from_ne_bytes([data[0]]) as f64 / i8::MAX as f64,
                SampleFormat::U8 => u8::from_ne_bytes([data[0]]).to_sample::<f64>(),
                SampleFormat::I16 => {
                    i16::from_ne_bytes([data[0], data[1]]) as f64 / i16::MAX as f64
                }
                SampleFormat::U16 => u16::from_ne_bytes([data[0], data[1]]).to_sample::<f64>(),
                SampleFormat::I32 => {
                    i32::from_ne_bytes([data[0], data[1], data[2], data[3]]) as f64
                        / i32::MAX as f64
                }
                SampleFormat::U32 => {
                    u32::from_ne_bytes([data[0], data[1], data[2], data[3]]).to_sample::<f64>()
                }
                SampleFormat::I64 => {
                    i64::from_ne_bytes([
                        data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                    ]) as f64
                        / i64::MAX as f64
                }
                SampleFormat::F32 => {
                    f32::from_ne_bytes([data[0], data[1], data[2], data[3]]) as f64
                }
                SampleFormat::F64 => f64::from_ne_bytes([
                    data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
                ]),
                _ => 0.0,
            };
            value.abs()
        })
        .fold(0.0f64, f64::max);

    (20.0 * peak.log10()).clamp(-96.0, 0.0)
}

#[cfg(test)]
mod meter_tests {
    use super::sample_bytes_db_fs;
    use cpal::SampleFormat;

    #[test]
    fn unsigned_equilibrium_has_minimum_level() {
        let cases = [
            (SampleFormat::U8, 128u8.to_ne_bytes().to_vec()),
            (SampleFormat::U16, 32768u16.to_ne_bytes().to_vec()),
            (SampleFormat::U32, (1u32 << 31).to_ne_bytes().to_vec()),
        ];
        for (format, bytes) in cases {
            assert_eq!(sample_bytes_db_fs(&bytes, format), -96.0, "{format:?}");
        }
    }

    #[test]
    fn unsigned_negative_peaks_have_full_scale_level() {
        for format in [SampleFormat::U8, SampleFormat::U16, SampleFormat::U32] {
            assert_eq!(sample_bytes_db_fs(&[0; 8], format), 0.0, "{format:?}");
        }
    }

    #[test]
    fn unsigned_half_scale_has_same_level_on_both_sides() {
        let expected = 20.0 * 0.5f64.log10();
        assert_eq!(sample_bytes_db_fs(&[64], SampleFormat::U8), expected);
        assert_eq!(sample_bytes_db_fs(&[192], SampleFormat::U8), expected);
    }

    #[test]
    fn i64_microphone_silence_has_minimum_level() {
        assert_eq!(
            sample_bytes_db_fs(&0i64.to_ne_bytes(), SampleFormat::I64),
            -96.0
        );
    }

    #[test]
    fn i64_microphone_peaks_have_correct_level() {
        let cases = [
            (i64::MIN, 0.0),
            (i64::MAX, 0.0),
            (1i64 << 62, 20.0 * 0.5f64.log10()),
        ];
        for (sample, expected) in cases {
            assert_eq!(
                sample_bytes_db_fs(&sample.to_ne_bytes(), SampleFormat::I64),
                expected
            );
        }
    }

    #[test]
    fn signed_and_float_formats_keep_existing_levels() {
        let cases = [
            (
                SampleFormat::I8,
                63i8.to_ne_bytes().to_vec(),
                63.0 / i8::MAX as f64,
            ),
            (
                SampleFormat::I16,
                16383i16.to_ne_bytes().to_vec(),
                16383.0 / i16::MAX as f64,
            ),
            (
                SampleFormat::I32,
                123456i32.to_ne_bytes().to_vec(),
                123456.0 / i32::MAX as f64,
            ),
            (SampleFormat::F32, 0.5f32.to_ne_bytes().to_vec(), 0.5),
            (SampleFormat::F64, 0.5f64.to_ne_bytes().to_vec(), 0.5),
        ];
        for (format, bytes, amplitude) in cases {
            assert_eq!(
                sample_bytes_db_fs(&bytes, format),
                20.0 * amplitude.log10(),
                "{format:?}"
            );
        }
    }

    #[test]
    fn empty_and_partial_samples_remain_silent() {
        assert_eq!(sample_bytes_db_fs(&[], SampleFormat::U8), -96.0);
        assert_eq!(sample_bytes_db_fs(&[128], SampleFormat::U16), -96.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_window_coalesces_to_one_update_per_50ms_with_a_200ms_max_hold() {
        let start = Instant::now();
        let mut window = MeterWindow::default();
        let at = |ms: u64| start + Duration::from_millis(ms);
        assert_eq!(window.push(at(0), -20.2), Some(-20.0));
        assert_eq!(window.push(at(10), -10.0), None);
        assert_eq!(window.push(at(49), -30.0), None);
        assert_eq!(window.push(at(50), -40.0), Some(-10.0));
        assert_eq!(window.push(at(205), -50.0), Some(-10.0));
        assert_eq!(window.push(at(260), -50.0), Some(-50.0));
    }

    #[test]
    fn the_meter_wakes_the_ui_for_new_levels_only_and_keeps_the_newest() {
        use std::sync::atomic::AtomicU64;

        let shown = Arc::new(AtomicU64::new((-96.0f64).to_bits()));
        let latest = Arc::new(AtomicU64::new((-96.0f64).to_bits()));
        let (wake, wakes) = flume::bounded(1);
        let mut sender = MeterSender {
            window: MeterWindow::default(),
            shown: shown.clone(),
            latest: latest.clone(),
            wake,
        };
        let start = Instant::now();
        let at = |callback: u64| start + Duration::from_micros(callback * 10_667);

        for callback in 0..10 {
            sender.push(at(callback), -20.0);
        }
        for callback in 40..50 {
            sender.push(at(callback), -30.0);
        }
        assert_eq!(wakes.try_recv(), Ok(()));
        assert!(wakes.try_recv().is_err());
        assert_eq!(f64::from_bits(latest.load(Ordering::Acquire)), -30.0);

        shown.store((-30.0f64).to_bits(), Ordering::Release);
        for callback in 50..150 {
            sender.push(at(callback), -30.0);
        }
        assert!(wakes.try_recv().is_err());
    }

    #[test]
    fn input_below_every_meter_floor_never_wakes_the_ui() {
        use std::sync::atomic::AtomicU64;

        let shown = Arc::new(AtomicU64::new((-96.0f64).to_bits()));
        let latest = Arc::new(AtomicU64::new((-96.0f64).to_bits()));
        let (wake, wakes) = flume::bounded(1);
        let mut sender = MeterSender {
            window: MeterWindow::default(),
            shown: shown.clone(),
            latest: latest.clone(),
            wake,
        };
        let start = Instant::now();
        let at = |callback: u64| start + Duration::from_micros(callback * 10_667);

        sender.push(at(0), -72.0);
        assert_eq!(wakes.try_recv(), Ok(()));
        assert_eq!(
            f64::from_bits(latest.load(Ordering::Acquire)),
            METER_FLOOR_DB
        );

        shown.store(METER_FLOOR_DB.to_bits(), Ordering::Release);
        for callback in 1..400 {
            let db = -96.0 + (callback % 7) as f64 * 5.0;
            sender.push(at(callback), db);
        }
        assert!(wakes.try_recv().is_err());

        sender.push(at(400), -42.0);
        sender.push(at(410), -42.0);
        assert_eq!(wakes.try_recv(), Ok(()));
        assert_eq!(f64::from_bits(latest.load(Ordering::Acquire)), -42.0);
        assert_eq!(picker_level(METER_FLOOR_DB), picker_level(-96.0));
        assert_eq!(bar_level(METER_FLOOR_DB), bar_level(-96.0));
    }

    #[test]
    fn preview_rejects_frames_queued_before_input_readiness() {
        let ready = cap_timestamp::Timestamps::now();
        let queued = ready
            .instant()
            .checked_sub(Duration::from_millis(1))
            .unwrap();
        assert!(!camera_preview_frame_is_fresh(
            cap_timestamp::Timestamp::Instant(queued),
            Some(ready)
        ));
        assert!(!camera_preview_frame_is_fresh(
            cap_timestamp::Timestamp::Instant(ready.instant()),
            None
        ));
        assert!(camera_preview_frame_is_fresh(
            cap_timestamp::Timestamp::Instant(ready.instant()),
            Some(ready)
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn preview_checks_native_camera_capture_clock() {
        let ready = cap_timestamp::Timestamps::now();
        assert!(!camera_preview_frame_is_fresh(
            cap_timestamp::Timestamp::MachAbsoluteTime(cap_timestamp::MachAbsoluteTimestamp::new(
                0
            )),
            Some(ready)
        ));
        assert!(camera_preview_frame_is_fresh(
            cap_timestamp::Timestamp::MachAbsoluteTime(cap_timestamp::MachAbsoluteTimestamp::now()),
            Some(ready)
        ));
    }

    #[tokio::test]
    async fn same_device_format_change_discards_queued_previous_configuration() {
        let gate = tokio::sync::Mutex::new(());
        let current = AtomicU64::new(1);
        let guard = gate.lock().await;
        let first = camera_input_operation(&gate, &current, 1, async {
            Ok((
                "same-device",
                camera::CameraDeviceSettings {
                    width: Some(1280),
                    height: Some(720),
                    frame_rate: Some(30.),
                },
            ))
        });
        tokio::pin!(first);
        assert!(futures_util::poll!(&mut first).is_pending());
        current.store(2, Ordering::Release);
        let second = camera_input_operation(&gate, &current, 2, async {
            Ok((
                "same-device",
                camera::CameraDeviceSettings {
                    width: Some(1920),
                    height: Some(1080),
                    frame_rate: Some(60.),
                },
            ))
        });
        tokio::pin!(second);
        assert!(futures_util::poll!(&mut second).is_pending());
        drop(guard);
        assert_eq!(first.await.unwrap(), None);
        let (device, settings) = second.await.unwrap().unwrap();
        assert_eq!(device, "same-device");
        assert_eq!(settings.width, Some(1920));
        assert_eq!(settings.frame_rate, Some(60.));
        assert!(configuration_result(2, 1, false, None).unwrap().is_err());
    }

    #[tokio::test]
    async fn input_readiness_rejects_late_ack_for_preview_and_recording_waiters() {
        let current = Arc::new(AtomicU64::new(7));
        let (send, receive) = tokio::sync::oneshot::channel();
        let ready = owned_input_readiness(
            async move { receive.await.map_err(|error| error.to_string()) },
            current.clone(),
            7,
        );
        let mut recording_waiter = ready.clone();
        assert!(futures_util::poll!(&mut recording_waiter).is_pending());
        current.store(8, Ordering::Release);
        send.send(crate::store::RecordingDeviceSettings::default())
            .unwrap();
        assert!(ready.await.unwrap_err().contains("selection changed"));
        assert!(recording_waiter.await.is_err());
        let applied = crate::store::RecordingDeviceSettings {
            camera: Some(camera::CameraDeviceSettings {
                width: Some(1280),
                height: Some(720),
                frame_rate: Some(29.97),
            }),
            microphone: None,
        };
        let ready = owned_input_readiness(async move { Ok(applied) }, current, 8);
        assert_eq!(ready.clone().await.unwrap(), applied);
        assert_eq!(ready.await.unwrap(), applied);
    }

    #[test]
    fn input_configuration_status_never_reports_pending_or_failed_as_ready() {
        assert_eq!(configuration_result(3, 3, true, None), None);
        assert_eq!(
            configuration_result(3, 3, false, Some("unavailable")),
            Some(Err("unavailable".into()))
        );
        assert_eq!(configuration_result(3, 3, false, None), Some(Ok(())));
        assert!(configuration_result(4, 3, false, None).unwrap().is_err());
    }

    #[tokio::test]
    async fn camera_preview_subscription_survives_removal_and_reattaches_once() {
        let actor = CameraFeed::spawn(CameraFeed::default());
        let (sender, receiver) = flume::bounded(1);
        attach_camera_preview_sender(&actor, &sender).await.unwrap();
        assert_eq!(receiver.sender_count(), 2);

        actor.ask(camera::RemoveInput).await.unwrap();
        assert_eq!(receiver.sender_count(), 1);
        assert!(!receiver.is_disconnected());

        attach_camera_preview_sender(&actor, &sender).await.unwrap();
        attach_camera_preview_sender(&actor, &sender).await.unwrap();
        assert_eq!(receiver.sender_count(), 2);
        drop(sender);
        assert!(!receiver.is_disconnected());
        actor.ask(camera::RemoveInput).await.unwrap();
        assert!(receiver.is_disconnected());
        actor.stop_gracefully().await.unwrap();
        actor.wait_for_shutdown().await;
    }

    #[tokio::test]
    async fn camera_preview_reconnect_waits_for_started_removal() {
        let actor = CameraFeed::spawn(CameraFeed::default());
        let (sender, receiver) = flume::bounded(1);
        attach_camera_preview_sender(&actor, &sender).await.unwrap();
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let epoch = Arc::new(AtomicU64::new(1));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let removal = tokio::spawn({
            let actor = actor.clone();
            let gate = gate.clone();
            let epoch = epoch.clone();
            async move {
                camera_input_operation(&gate, &epoch, 1, async {
                    started_tx.send(()).unwrap();
                    release_rx.await.unwrap();
                    actor
                        .ask(camera::RemoveInput)
                        .await
                        .map_err(|error| error.to_string())
                })
                .await
            }
        });
        started_rx.await.unwrap();
        epoch.store(2, Ordering::Release);
        let reconnect = camera_input_operation(
            &gate,
            &epoch,
            2,
            attach_camera_preview_sender(&actor, &sender),
        );
        tokio::pin!(reconnect);
        assert!(futures_util::poll!(&mut reconnect).is_pending());
        release_tx.send(()).unwrap();
        assert_eq!(removal.await.unwrap().unwrap(), Some(()));
        assert_eq!(reconnect.await.unwrap(), Some(()));
        assert_eq!(receiver.sender_count(), 2);
        actor.stop_gracefully().await.unwrap();
        actor.wait_for_shutdown().await;
    }

    #[tokio::test]
    async fn camera_preview_stale_removal_cannot_erase_new_subscription() {
        let actor = CameraFeed::spawn(CameraFeed::default());
        let (sender, receiver) = flume::bounded(1);
        let gate = tokio::sync::Mutex::new(());
        let epoch = AtomicU64::new(2);
        let stale_removal = camera_input_operation(&gate, &epoch, 1, async {
            actor
                .ask(camera::RemoveInput)
                .await
                .map_err(|error| error.to_string())
        });
        assert_eq!(
            camera_input_operation(
                &gate,
                &epoch,
                2,
                attach_camera_preview_sender(&actor, &sender),
            )
            .await
            .unwrap(),
            Some(())
        );
        assert_eq!(stale_removal.await.unwrap(), None);
        drop(sender);
        assert!(!receiver.is_disconnected());
        actor.stop_gracefully().await.unwrap();
        actor.wait_for_shutdown().await;
    }

    #[tokio::test]
    async fn camera_preview_failed_attachment_releases_input_gate() {
        let actor = CameraFeed::spawn(CameraFeed::default());
        let (sender, receiver) = flume::bounded(1);
        drop(receiver);
        let gate = tokio::sync::Mutex::new(());
        let epoch = AtomicU64::new(1);
        let error = camera_input_operation(
            &gate,
            &epoch,
            1,
            attach_camera_preview_sender(&actor, &sender),
        )
        .await
        .unwrap_err();
        assert_eq!(error, "Camera preview worker is unavailable");
        let (sender, receiver) = flume::bounded(1);
        assert_eq!(
            camera_input_operation(
                &gate,
                &epoch,
                1,
                attach_camera_preview_sender(&actor, &sender),
            )
            .await
            .unwrap(),
            Some(())
        );
        assert_eq!(receiver.sender_count(), 2);
        actor.stop_gracefully().await.unwrap();
        actor.wait_for_shutdown().await;
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recording_blur_pending_failure_stale_and_wrong_effect_cannot_certify_pixels() {
        use cap_camera_effects::{
            BlurFailure, BlurMaskReceipt, BlurMaskStatus, BlurMode, BlurOutputStatus,
        };
        let now = Instant::now();
        let mut status = BlurOutputStatus {
            mode: BlurMode::Light,
            output_sequence: 1,
            output_dimensions: (4, 2),
            mask: BlurMaskStatus::Pending,
        };
        assert!(
            checked_recording_blur(&status, BlurMode::Light, (4, 2), now)
                .unwrap()
                .is_none()
        );
        for failure in [
            BlurFailure::Inference("failed".into()),
            BlurFailure::Readback("failed".into()),
        ] {
            status.mask = BlurMaskStatus::Failed(failure);
            assert!(checked_recording_blur(&status, BlurMode::Light, (4, 2), now).is_err());
        }
        status.mask = BlurMaskStatus::Ready(BlurMaskReceipt {
            generation: 7,
            input_submitted_at: now,
            inference_completed_at: now,
            input_dimensions: (4, 2),
        });
        let applied = checked_recording_blur(&status, BlurMode::Light, (4, 2), now)
            .unwrap()
            .unwrap();
        assert_eq!(applied.generation, 7);
        assert_eq!(applied.submitted_at, now);
        assert!(checked_recording_blur(&status, BlurMode::Heavy, (4, 2), now).is_err());
        assert!(checked_recording_blur(&status, BlurMode::Light, (2, 4), now).is_err());
        assert!(
            checked_recording_blur(
                &status,
                BlurMode::Light,
                (4, 2),
                now + cap_recording::instant_recording::LINUX_CAMERA_MAX_MASK_AGE
                    + Duration::from_millis(1)
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recording_camera_reservation_releases_only_its_owned_attempt() {
        let active = Arc::new(AtomicBool::new(false));
        let first = CameraRecordingReservation::try_acquire(&active).unwrap();
        assert!(active.load(Ordering::Acquire));
        assert!(CameraRecordingReservation::try_acquire(&active).is_none());
        assert!(active.load(Ordering::Acquire));
        drop(first);
        assert!(!active.load(Ordering::Acquire));
        let restarted = CameraRecordingReservation::try_acquire(&active).unwrap();
        assert!(CameraRecordingReservation::try_acquire(&active).is_none());
        drop(restarted);
        assert!(!active.load(Ordering::Acquire));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recording_camera_rejects_queued_frames_and_changed_selection() {
        let old = Instant::now();
        let subscribed = old + Duration::from_millis(1);
        assert_eq!(
            validate_recording_camera_frame(
                cap_timestamp::Timestamp::Instant(old),
                subscribed,
                7,
                7
            ),
            Ok(false)
        );
        assert_eq!(
            validate_recording_camera_frame(
                cap_timestamp::Timestamp::Instant(subscribed),
                subscribed,
                7,
                7
            ),
            Ok(true)
        );
        assert!(
            validate_recording_camera_frame(
                cap_timestamp::Timestamp::Instant(subscribed),
                subscribed,
                7,
                8
            )
            .is_err()
        );
        assert!(
            validate_recording_camera_frame(
                cap_timestamp::Timestamp::Instant(old),
                subscribed,
                7,
                8
            )
            .is_err()
        );
        assert!(
            validate_recording_camera_frame(
                cap_timestamp::Timestamp::SystemTime(std::time::SystemTime::now()),
                subscribed,
                7,
                7,
            )
            .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recording_processing_keeps_exact_mirror_and_light_heavy_identity() {
        use cap_recording::instant_recording::{LinuxCameraBlur, LinuxCameraProcessing};
        for (blur, encoded) in [
            (LinuxCameraBlur::Off, 0),
            (LinuxCameraBlur::Light, 1),
            (LinuxCameraBlur::Heavy, 2),
        ] {
            for mirrored in [false, true] {
                assert_eq!(
                    frozen_processing_state(LinuxCameraProcessing { mirrored, blur }),
                    (encoded, mirrored)
                );
            }
        }
    }

    /// Both level mappings keep the web app's orientation: `picker_level` is 1
    /// at silence (it is the overlay's *right* offset), `bar_level` is 0 at
    /// silence (it is the track's fill fraction).
    #[test]
    fn level_mappings_match_the_web_formulas() {
        assert_eq!(picker_level(-96.0), 1.0);
        assert_eq!(picker_level(0.0), 0.0);
        assert!((picker_level(-20.0) - 0.5f64.sqrt()).abs() < 1e-9);

        assert_eq!(bar_level(-96.0), 0.0);
        assert_eq!(bar_level(-60.0), 0.0);
        assert_eq!(bar_level(0.0), 1.0);
        assert!((bar_level(-30.0) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn camera_preview_preserves_bgra_pixels_and_mirrors_each_row() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 2, 2);
        let stride = frame.stride(0);
        let pixels = frame.data_mut(0);
        pixels[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        pixels[stride..stride + 8].copy_from_slice(&[9, 10, 11, 12, 13, 14, 15, 16]);

        let mut scaler = None;
        let (image, dims) = camera_preview_image(&frame, &mut scaler, false, None).unwrap();
        assert_eq!(dims, (2, 2));
        assert_eq!(
            image.as_bytes(0).unwrap(),
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]
        );
        assert!(scaler.is_none());

        let (mirrored, dims) = camera_preview_image(&frame, &mut scaler, true, None).unwrap();
        assert_eq!(dims, (2, 2));
        assert_eq!(
            mirrored.as_bytes(0).unwrap(),
            &[5, 6, 7, 8, 1, 2, 3, 4, 13, 14, 15, 16, 9, 10, 11, 12]
        );
    }

    #[test]
    fn camera_preview_converts_rgba_to_bgra() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::RGBA, 2, 1);
        frame.data_mut(0)[..8].copy_from_slice(&[10, 20, 30, 255, 40, 50, 60, 128]);

        let mut scaler = None;
        let (image, dims) = camera_preview_image(&frame, &mut scaler, false, None).unwrap();
        assert_eq!(dims, (2, 1));
        assert_eq!(
            image.as_bytes(0).unwrap(),
            &[30, 20, 10, 255, 60, 50, 40, 128]
        );
        assert!(scaler.is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn blur_off_yuyv_recording_keeps_the_packed_plane() {
        use cap_recording::instant_recording::{
            LinuxCameraBlur, LinuxCameraProcessing, LinuxCameraSampleFormat,
        };
        use cap_timestamp::Timestamp;

        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUYV422, 4, 2);
        let stride = frame.stride(0);
        let row = 8;
        frame.data_mut(0).fill(0xAB);
        for y in 0..2 {
            frame.data_mut(0)[y * stride..y * stride + row]
                .copy_from_slice(&[10, 20, 30, 40, 50, 60, 70, 80]);
        }
        let timestamp = Timestamp::Instant(std::time::Instant::now());
        let processing = LinuxCameraProcessing {
            mirrored: true,
            blur: LinuxCameraBlur::Off,
        };
        let packed = cap_recording::FFmpegVideoFrame {
            inner: frame,
            timestamp,
        };
        let sample = yuyv_overlay_frame(&packed, 0, 4, processing).expect("yuyv sample");
        assert_eq!(sample.format, LinuxCameraSampleFormat::Yuyv422);
        assert_eq!(sample.dimensions, (4, 2));
        assert_eq!(sample.stride, row);
        assert_eq!(sample.generation, 4);
        assert_eq!(sample.processing, processing);
        assert!(sample.mask.is_none());
        assert_eq!(
            &*sample.pixels,
            &[
                10, 20, 30, 40, 50, 60, 70, 80, 10, 20, 30, 40, 50, 60, 70, 80
            ]
        );

        let mut blurred = packed;
        assert!(yuyv_overlay_frame(&blurred, 1, 4, processing).is_none());
        blurred.inner = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 4, 2);
        assert!(yuyv_overlay_frame(&blurred, 0, 4, processing).is_none());
        let heavy = LinuxCameraProcessing {
            blur: LinuxCameraBlur::Heavy,
            ..processing
        };
        let mut yuyv = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUYV422, 4, 2);
        yuyv.data_mut(0).fill(1);
        let source = cap_recording::FFmpegVideoFrame {
            inner: yuyv,
            timestamp,
        };
        assert!(yuyv_overlay_frame(&source, 0, 4, heavy).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn recording_camera_pixels_share_the_preview_image() {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 2, 1);
        frame.data_mut(0)[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let (image, dims) = camera_preview_image(&frame, &mut None, false, None).unwrap();

        let shared = RenderImagePixels(image.clone());
        let pixels = cap_recording::instant_recording::LinuxCameraPixels::new(shared);

        let preview = image.as_bytes(0).unwrap();
        assert_eq!(pixels.as_ptr(), preview.as_ptr());
        assert_eq!(&*pixels, preview);
        assert_eq!(pixels.len(), dims.0 * dims.1 * 4);
    }

    #[test]
    fn camera_preview_downscales_only_when_blur_requires_it() {
        let frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::BGRA, 64, 32);
        let mut scaler = None;

        let (_, full_size) = camera_preview_image(&frame, &mut scaler, false, None).unwrap();
        assert_eq!(full_size, (64, 32));
        assert!(scaler.is_none());

        let (_, capped) = camera_preview_image(&frame, &mut scaler, false, Some((32, 32))).unwrap();
        assert_eq!(capped, (32, 16));
        assert!(scaler.is_some());

        let (_, recapped) =
            camera_preview_image(&frame, &mut scaler, false, Some((16, 16))).unwrap();
        assert_eq!(recapped, (16, 8));
    }

    fn preview_uses_kernel() -> bool {
        cap_gpui_kernels::camera_bgra::simd_path() != "swscale"
    }

    fn assert_preview_scaler(scaler: &Option<ffmpeg::software::scaling::Context>) {
        if preview_uses_kernel() {
            assert!(scaler.is_none());
        } else {
            assert!(scaler.is_some());
        }
    }

    fn assert_preview_bytes(bytes: &[u8], expected: &[u8]) {
        if preview_uses_kernel() {
            assert_eq!(bytes, expected);
            return;
        }
        assert_eq!(bytes.len(), expected.len());
        let gap = bytes
            .iter()
            .zip(expected)
            .map(|(got, expected)| got.abs_diff(*expected))
            .max()
            .unwrap_or(0);
        assert!(gap <= 3, "{bytes:?}");
    }

    #[test]
    fn camera_preview_converts_packed_422_and_nv12_without_swscale() {
        let mut yuyv = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUYV422, 2, 1);
        yuyv.data_mut(0)[..4].copy_from_slice(&[16, 128, 235, 128]);
        let mut scaler = None;
        let (image, dims) = camera_preview_image(&yuyv, &mut scaler, false, None).unwrap();
        assert_eq!(dims, (2, 1));
        assert_preview_scaler(&scaler);
        assert_preview_bytes(
            image.as_bytes(0).unwrap(),
            &[0, 0, 0, 255, 255, 255, 255, 255],
        );

        let (mirrored, _) = camera_preview_image(&yuyv, &mut scaler, true, None).unwrap();
        assert_preview_scaler(&scaler);
        assert_preview_bytes(
            mirrored.as_bytes(0).unwrap(),
            &[255, 255, 255, 255, 0, 0, 0, 255],
        );

        let mut uyvy = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::UYVY422, 2, 1);
        uyvy.data_mut(0)[..4].copy_from_slice(&[128, 16, 128, 235]);
        let (image, _) = camera_preview_image(&uyvy, &mut scaler, false, None).unwrap();
        assert_preview_scaler(&scaler);
        assert_preview_bytes(
            image.as_bytes(0).unwrap(),
            &[0, 0, 0, 255, 255, 255, 255, 255],
        );

        let mut nv12 = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, 2, 2);
        let y_stride = nv12.stride(0);
        nv12.data_mut(0)[..2].copy_from_slice(&[128, 128]);
        nv12.data_mut(0)[y_stride..y_stride + 2].copy_from_slice(&[128, 128]);
        nv12.data_mut(1)[..2].copy_from_slice(&[128, 128]);
        let (image, dims) = camera_preview_image(&nv12, &mut scaler, false, None).unwrap();
        assert_eq!(dims, (2, 2));
        assert_preview_scaler(&scaler);
        assert_preview_bytes(image.as_bytes(0).unwrap(), &[130, 130, 130, 255].repeat(4));
    }

    #[test]
    fn preview_stays_within_three_codes_of_swscale_bilinear() {
        if !preview_uses_kernel() {
            for pixel in [
                ffmpeg::format::Pixel::YUYV422,
                ffmpeg::format::Pixel::UYVY422,
                ffmpeg::format::Pixel::NV12,
            ] {
                let frame = ffmpeg::frame::Video::new(pixel, 16, 8);
                let mut scaler = None;
                let (_, dims) = camera_preview_image(&frame, &mut scaler, false, None).unwrap();
                assert_eq!(dims, (16, 8));
                assert!(scaler.is_some(), "{pixel:?}");
                let (_, mirrored) = camera_preview_image(&frame, &mut scaler, true, None).unwrap();
                assert_eq!(mirrored, (16, 8));
                assert!(scaler.is_some(), "{pixel:?} mirrored");
            }
            assert!(nv12_gap_vs_swscale(16, 8, false, Nv12Pattern::VerticalStep).is_none());
            assert!(packed_gap_vs_swscale(ffmpeg::format::Pixel::YUYV422, 16, 8, false).is_none());
            return;
        }
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(128, 16, false, Nv12Pattern::HighFrequency),
            "nv12 128x16 high frequency",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(16, 8, false, Nv12Pattern::VerticalStep),
            "nv12 16x8 vertical step",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(64, 32, false, Nv12Pattern::Smooth),
            "nv12 64x32 smooth",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(1920, 8, false, Nv12Pattern::HighFrequency),
            "nv12 1920x8 high frequency",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(128, 15, false, Nv12Pattern::HighFrequency),
            "nv12 128x15 high frequency",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(64, 32, true, Nv12Pattern::HighFrequency),
            "nv12 64x32 high frequency mirrored",
        );
        expect_gap_at_most_3(
            nv12_gap_vs_swscale(16, 9, true, Nv12Pattern::VerticalStep),
            "nv12 16x9 vertical step mirrored",
        );
        expect_gap_at_most_3(
            packed_gap_vs_swscale(ffmpeg::format::Pixel::YUYV422, 128, 16, false),
            "yuyv 128x16",
        );
        expect_gap_at_most_3(
            packed_gap_vs_swscale(ffmpeg::format::Pixel::YUYV422, 128, 15, true),
            "yuyv 128x15 mirrored",
        );
        expect_gap_at_most_3(
            packed_gap_vs_swscale(ffmpeg::format::Pixel::UYVY422, 64, 32, true),
            "uyvy 64x32 mirrored",
        );
    }

    fn expect_gap_at_most_3(gap: Option<u8>, what: &str) {
        expect_gap_at_most(gap, 3, what);
    }

    fn expect_gap_at_most(gap: Option<u8>, limit: u8, what: &str) {
        let gap = gap.unwrap_or_else(|| panic!("{what}: kernel unavailable"));
        assert!(gap <= limit, "{what} gap {gap}");
    }

    /// `ff_nv12_to_bgra_neon` repeats each chroma row for two luma rows. With
    /// the kernel's coefficients that is 41 codes on the Smooth pattern and 42
    /// against `SWS_POINT` at 1920x8; a vertical gradient stays at 3. Packed
    /// 4:2:2 is not that converter, and its bilinear gap is already 3.
    #[cfg(target_arch = "aarch64")]
    const NEON_SMOOTH_GAP: u8 = 42;

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn preview_stays_near_the_neon_swscale_path() {
        expect_gap_at_most(
            nv12_gap_vs_native_swscale(64, 32, false, Nv12Pattern::Smooth),
            NEON_SMOOTH_GAP,
            "nv12 64x32 smooth neon",
        );
        expect_gap_at_most(
            nv12_gap_vs_native_swscale(1920, 8, false, Nv12Pattern::Smooth),
            NEON_SMOOTH_GAP,
            "nv12 1920x8 smooth neon",
        );
        expect_gap_at_most_3(
            gradient_nv12_gap_vs_native_swscale(64, 32),
            "nv12 64x32 gradient neon",
        );
        expect_gap_at_most_3(
            packed_ramp_gap_vs_native_swscale(ffmpeg::format::Pixel::YUYV422, 128, 32),
            "yuyv 128x32 ramp neon",
        );
        expect_gap_at_most_3(
            packed_ramp_gap_vs_native_swscale(ffmpeg::format::Pixel::UYVY422, 64, 32),
            "uyvy 64x32 ramp neon",
        );
    }

    #[test]
    fn odd_width_preview_stays_on_swscale() {
        for pixel in [
            ffmpeg::format::Pixel::YUYV422,
            ffmpeg::format::Pixel::UYVY422,
            ffmpeg::format::Pixel::NV12,
        ] {
            let frame = ffmpeg::frame::Video::new(pixel, 3, 2);
            let mut scaler = None;
            let (_, dims) = camera_preview_image(&frame, &mut scaler, false, None).unwrap();
            assert_eq!(dims, (3, 2));
            assert!(scaler.is_some(), "{pixel:?}");
        }
    }

    enum Nv12Pattern {
        HighFrequency,
        VerticalStep,
        Smooth,
    }

    fn nv12_gap_vs_swscale(
        width: u32,
        height: u32,
        mirrored: bool,
        pattern: Nv12Pattern,
    ) -> Option<u8> {
        nv12_gap(width, height, mirrored, pattern, false)
    }

    #[cfg(target_arch = "aarch64")]
    fn nv12_gap_vs_native_swscale(
        width: u32,
        height: u32,
        mirrored: bool,
        pattern: Nv12Pattern,
    ) -> Option<u8> {
        nv12_gap(width, height, mirrored, pattern, true)
    }

    fn nv12_gap(
        width: u32,
        height: u32,
        mirrored: bool,
        pattern: Nv12Pattern,
        native_swscale: bool,
    ) -> Option<u8> {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
        let y_stride = frame.stride(0);
        let uv_stride = frame.stride(1);
        let uv_rows = height.div_ceil(2) as usize;
        match pattern {
            Nv12Pattern::HighFrequency => {
                for plane in 0..2 {
                    for (index, byte) in frame.data_mut(plane).iter_mut().enumerate() {
                        *byte = index.wrapping_mul(17).wrapping_add(plane * 41) as u8;
                    }
                }
            }
            Nv12Pattern::VerticalStep => {
                frame.data_mut(0)[..height as usize * y_stride].fill(128);
                let uv = frame.data_mut(1);
                for row in 0..uv_rows {
                    let (cb, cr) = if row.is_multiple_of(2) {
                        (16, 240)
                    } else {
                        (240, 16)
                    };
                    for col in (0..width as usize).step_by(2) {
                        uv[row * uv_stride + col] = cb;
                        uv[row * uv_stride + col + 1] = cr;
                    }
                }
            }
            Nv12Pattern::Smooth => {
                let y = frame.data_mut(0);
                for row in 0..height as usize {
                    for col in 0..width as usize {
                        y[row * y_stride + col] = 16 + ((col + row) % 200) as u8;
                    }
                }
                let uv = frame.data_mut(1);
                for row in 0..uv_rows {
                    for col in (0..width as usize).step_by(2) {
                        let value = 108 + ((col / 2 + row) % 40) as u8;
                        uv[row * uv_stride + col] = value;
                        uv[row * uv_stride + col + 1] = value.wrapping_add(8);
                    }
                }
            }
        }
        let kernel = cap_gpui_kernels::camera_bgra::nv12_to_bgra(
            frame.data(0),
            frame.data(1),
            width as usize,
            height as usize,
            y_stride,
            uv_stride,
            mirrored,
        )?;
        Some(if native_swscale {
            gap_vs_native_swscale(&frame, &kernel, mirrored)
        } else {
            gap_vs_swscale(&frame, &kernel, mirrored)
        })
    }

    #[cfg(target_arch = "aarch64")]
    fn gradient_nv12_gap_vs_native_swscale(width: u32, height: u32) -> Option<u8> {
        let mut frame = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::NV12, width, height);
        let y_stride = frame.stride(0);
        let uv_stride = frame.stride(1);
        let height = height as usize;
        let width = width as usize;
        for row in 0..height {
            for col in 0..width {
                frame.data_mut(0)[row * y_stride + col] =
                    (16 + (row * 180 / height.max(1)) + (col % 8)) as u8;
            }
        }
        for row in 0..height.div_ceil(2) {
            for col in (0..width).step_by(2) {
                frame.data_mut(1)[row * uv_stride + col] = (48 + row * 3).min(224) as u8;
                frame.data_mut(1)[row * uv_stride + col + 1] =
                    u8::try_from(208u16.saturating_sub((row * 2) as u16)).unwrap_or(0);
            }
        }
        let kernel = cap_gpui_kernels::camera_bgra::nv12_to_bgra(
            frame.data(0),
            frame.data(1),
            width,
            height,
            y_stride,
            uv_stride,
            false,
        )?;
        Some(gap_vs_native_swscale(&frame, &kernel, false))
    }

    #[cfg(target_arch = "aarch64")]
    fn packed_ramp_gap_vs_native_swscale(
        pixel: ffmpeg::format::Pixel,
        width: u32,
        height: u32,
    ) -> Option<u8> {
        use cap_gpui_kernels::camera_bgra::{self, Packed422};

        let mut frame = ffmpeg::frame::Video::new(pixel, width, height);
        for (index, byte) in frame.data_mut(0).iter_mut().enumerate() {
            *byte = 16 + ((index / 4) % 200) as u8;
        }
        let format = if pixel == ffmpeg::format::Pixel::UYVY422 {
            Packed422::Uyvy
        } else {
            Packed422::Yuyv
        };
        let kernel = camera_bgra::packed422_to_bgra(
            frame.data(0),
            width as usize,
            height as usize,
            frame.stride(0),
            format,
            false,
        )?;
        Some(gap_vs_native_swscale(&frame, &kernel, false))
    }

    fn packed_gap_vs_swscale(
        pixel: ffmpeg::format::Pixel,
        width: u32,
        height: u32,
        mirrored: bool,
    ) -> Option<u8> {
        use cap_gpui_kernels::camera_bgra::{self, Packed422};

        let mut frame = ffmpeg::frame::Video::new(pixel, width, height);
        for (index, byte) in frame.data_mut(0).iter_mut().enumerate() {
            *byte = index.wrapping_mul(17).wrapping_add(41) as u8;
        }
        let format = if pixel == ffmpeg::format::Pixel::UYVY422 {
            Packed422::Uyvy
        } else {
            Packed422::Yuyv
        };
        let kernel = camera_bgra::packed422_to_bgra(
            frame.data(0),
            width as usize,
            height as usize,
            frame.stride(0),
            format,
            mirrored,
        )?;
        Some(gap_vs_swscale(&frame, &kernel, mirrored))
    }

    // FFmpeg 7.1's aarch64 bilinear scaler keeps NEON `hscale` / `yuv2planeX`
    // after `SWS_ACCURATE_RND` has skipped `ff_nv12_to_bgra_neon`. The strict
    // check wants the C filters instead. `av_force_cpu_flags` is process-global,
    // so the mutex keeps parallel tests from observing flags mid-flip, and `-1`
    // turns auto-detection back on before the guard drops.
    #[cfg(target_arch = "aarch64")]
    unsafe extern "C" {
        fn av_force_cpu_flags(flags: i32);
    }

    #[cfg(target_arch = "aarch64")]
    fn swscale_cpu_guard() -> std::sync::MutexGuard<'static, ()> {
        static CPU: std::sync::Mutex<()> = std::sync::Mutex::new(());
        CPU.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(target_arch = "aarch64")]
    struct RestoreSwscaleCpu;

    #[cfg(target_arch = "aarch64")]
    impl Drop for RestoreSwscaleCpu {
        fn drop(&mut self) {
            unsafe { av_force_cpu_flags(-1) }
        }
    }

    fn gap_vs_swscale(frame: &ffmpeg::frame::Video, kernel: &[u8], mirrored: bool) -> u8 {
        gap_vs_bilinear(frame, kernel, mirrored, true)
    }

    fn gap_vs_native_swscale(frame: &ffmpeg::frame::Video, kernel: &[u8], mirrored: bool) -> u8 {
        gap_vs_bilinear(frame, kernel, mirrored, false)
    }

    fn gap_vs_bilinear(
        frame: &ffmpeg::frame::Video,
        kernel: &[u8],
        mirrored: bool,
        c_reference: bool,
    ) -> u8 {
        #[cfg(target_arch = "aarch64")]
        let _guard = swscale_cpu_guard();
        #[cfg(target_arch = "aarch64")]
        let _restore = c_reference.then(|| {
            unsafe { av_force_cpu_flags(0) }
            RestoreSwscaleCpu
        });
        #[cfg(not(target_arch = "aarch64"))]
        let _ = c_reference;
        let mut scaler = ffmpeg::software::scaling::Context::get(
            frame.format(),
            frame.width(),
            frame.height(),
            ffmpeg::format::Pixel::BGRA,
            frame.width(),
            frame.height(),
            ffmpeg::software::scaling::Flags::BILINEAR,
        )
        .unwrap();
        let mut converted = ffmpeg::frame::Video::empty();
        scaler.run(frame, &mut converted).unwrap();
        let swscale = cap_gpui_kernels::frame::copy_rows(
            converted.data(0),
            frame.width() as usize * 4,
            converted.stride(0),
            frame.height() as usize,
            mirrored,
        )
        .unwrap();
        kernel
            .iter()
            .zip(&swscale)
            .map(|(kernel, swscale)| kernel.abs_diff(*swscale))
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn camera_preview_keeps_swscale_for_downscale_and_yuv420p() {
        let yuyv = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUYV422, 64, 32);
        let mut scaler = None;
        let (_, capped) = camera_preview_image(&yuyv, &mut scaler, false, Some((32, 32))).unwrap();
        assert_eq!(capped, (32, 16));
        assert!(scaler.is_some());

        let yuv420 = ffmpeg::frame::Video::new(ffmpeg::format::Pixel::YUV420P, 4, 4);
        let mut scaler = None;
        let (image, dims) = camera_preview_image(&yuv420, &mut scaler, false, None).unwrap();
        assert_eq!(dims, (4, 4));
        assert!(scaler.is_some());
        assert_eq!(image.as_bytes(0).unwrap().len(), 4 * 4 * 4);
    }
}

#[cfg(test)]
mod capture_consent_tests {
    use super::*;

    #[tokio::test]
    async fn stale_selection_never_starts_a_permission_request() {
        let epoch = AtomicU64::new(2);
        let result = await_current_input_consent(
            async {
                panic!("An obsolete selection must not request permission");
            },
            &epoch,
            1,
        )
        .await;
        assert!(result.unwrap_err().contains("selection changed"));
    }

    #[tokio::test]
    async fn disabled_selection_cancels_while_consent_is_unanswered() {
        let epoch = AtomicU64::new(1);
        let (send, receive) = tokio::sync::oneshot::channel::<()>();
        let wait = await_current_input_consent(
            async { receive.await.map_err(|error| error.to_string()) },
            &epoch,
            1,
        );
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());
        epoch.store(2, Ordering::Release);
        let result = tokio::time::timeout(Duration::from_millis(250), &mut wait)
            .await
            .unwrap();
        assert!(result.unwrap_err().contains("selection changed"));
        assert!(send.send(()).is_err());
    }

    #[tokio::test]
    async fn grant_arriving_with_reselection_cannot_revive_old_device() {
        let epoch = AtomicU64::new(1);
        let result = await_current_input_consent(
            async {
                epoch.store(2, Ordering::Release);
                Ok(())
            },
            &epoch,
            1,
        )
        .await;
        assert!(result.unwrap_err().contains("selection changed"));
        assert!(
            await_current_input_consent(async { Ok(()) }, &epoch, 2)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn consent_wait_leaves_device_operations_unlocked() {
        let epoch = AtomicU64::new(1);
        let gate = tokio::sync::Mutex::new(());
        let (send, receive) = tokio::sync::oneshot::channel::<()>();
        let configure = async {
            await_current_input_consent(
                async { receive.await.map_err(|error| error.to_string()) },
                &epoch,
                1,
            )
            .await?;
            camera_input_operation(&gate, &epoch, 1, async { Ok(()) }).await
        };
        tokio::pin!(configure);
        assert!(futures_util::poll!(&mut configure).is_pending());
        let remove = tokio::time::timeout(
            Duration::from_millis(50),
            camera_input_operation(&gate, &epoch, 1, async { Ok(()) }),
        )
        .await
        .unwrap();
        assert_eq!(remove.unwrap(), Some(()));
        send.send(()).unwrap();
        assert_eq!(configure.await.unwrap(), Some(()));
    }
}

/// Remembers the picture in the app state so the next launch picks it again;
/// clearing keeps the file listed so the menu can offer it back.
fn persist_camera_picture(path: Option<std::path::PathBuf>, cx: &mut Context<Feeds>) {
    cx.background_executor()
        .spawn(async move {
            crate::store::update(|state| {
                state.camera_picture = match (path, state.camera_picture.take()) {
                    (Some(path), _) => Some(crate::store::CameraPictureChoice {
                        path,
                        selected: true,
                    }),
                    (None, Some(previous)) => Some(crate::store::CameraPictureChoice {
                        selected: false,
                        ..previous
                    }),
                    (None, None) => None,
                };
            });
        })
        .detach();
}
