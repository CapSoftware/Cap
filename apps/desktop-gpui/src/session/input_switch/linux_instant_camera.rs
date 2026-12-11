//! Linux Instant draws the camera into the screen video, so changing the
//! camera changes what the recording draws, not only the preview. The
//! recording lets go of its camera and keeps its last frame in the video
//! while the app's feed opens the new one; once that camera delivers, it is
//! drawn in the same place with the same mirror and blur. If it fails, the
//! previous camera comes back, and if that fails too the screen records on
//! without a camera. The screen and the audio never stop.

use std::{sync::Arc, time::Duration};

use anyhow::Context as _;
use cap_recording::feeds::camera;
use gpui::{AsyncApp, Context, WeakEntity};

use super::{InputKind, InputRequest, show_camera};
use crate::{
    feeds::{Feeds, SelectedCamera},
    i18n::tr,
    recording::LinuxInstantCameraSwitch,
    session::RecordingSession,
};

/// The new camera has this long to open before the switch gives up on it.
const CAMERA_OPEN_DEADLINE: Duration = Duration::from_secs(10);

struct Outcome {
    error: Option<String>,
    attached: bool,
    holds_selection: bool,
}

impl RecordingSession {
    pub(super) fn run_linux_instant_camera_switch(
        &mut self,
        selection: Option<SelectedCamera>,
        camera: LinuxInstantCameraSwitch,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let previous = Feeds::global(cx).read(cx).camera.clone();
        if previous == selection && self.input_switch.already_selected(InputKind::Camera) {
            self.input_switch.error = None;
            self.finish_input_switch(generation, cx);
            return;
        }
        let requested = InputRequest::Camera(selection.clone());
        cx.spawn(async move |this, cx| {
            let outcome = switch_camera(&this, cx, &camera, selection, previous, generation).await;
            this.update(cx, |this, cx| {
                if generation != this.recording_generation {
                    return;
                }
                this.input_switch
                    .settle(InputKind::Camera, outcome.holds_selection);
                if outcome.attached {
                    this.remember_input(&requested);
                }
                this.input_switch.error = outcome.error;
                this.finish_input_switch(generation, cx);
            })
            .ok();
        })
        .detach();
    }
}

async fn switch_camera(
    this: &WeakEntity<RecordingSession>,
    cx: &mut AsyncApp,
    camera: &LinuxInstantCameraSwitch,
    selection: Option<SelectedCamera>,
    previous: Option<SelectedCamera>,
    generation: u64,
) -> Outcome {
    let label = InputRequest::Camera(selection.clone()).device_label();
    let release = camera.switch.clone();
    if let Err(error) =
        gpui_tokio::Tokio::spawn_result(cx, async move { release.release().await }).await
    {
        tracing::warn!("releasing the instant camera failed: {error:#}");
        return Outcome {
            error: Some(tr::controls::settings::switch_failed(&label)),
            attached: false,
            holds_selection: true,
        };
    }
    // The recording no longer reads the feed it may have opened for itself.
    this.update(cx, |this, _| {
        if let Some(active) = this.active.as_mut() {
            active.release_owned_camera();
        }
    })
    .ok();

    let Some(selected) = selection else {
        hide(this, cx, camera, generation).await;
        tracing::info!("instant recording turned its camera off");
        return Outcome {
            error: None,
            attached: true,
            holds_selection: true,
        };
    };
    let error = match attach(this, cx, camera, &selected).await {
        Ok(()) => {
            tracing::info!(camera = %selected.label, "instant recording switched camera");
            return Outcome {
                error: None,
                attached: true,
                holds_selection: true,
            };
        }
        Err(error) => error,
    };
    tracing::warn!(
        camera = %selected.label,
        "instant camera switch failed, restoring the previous camera: {error:#}"
    );
    // Stop fails a pending open: the recording is over, so neither restore
    // nor hide, and the app's camera selection stays as the person left it.
    if !still_switching(this, cx, generation) {
        return Outcome {
            error: None,
            attached: false,
            holds_selection: true,
        };
    }
    let restored = match &previous {
        Some(previous) => match attach(this, cx, camera, previous).await {
            Ok(()) => true,
            Err(restore_error) => {
                tracing::error!("restoring the previous instant camera failed: {restore_error:#}");
                false
            }
        },
        None => false,
    };
    if !restored {
        hide(this, cx, camera, generation).await;
    }
    Outcome {
        error: Some(tr::controls::settings::switch_failed(&label)),
        attached: false,
        holds_selection: restored || previous.is_none(),
    }
}

/// Draws no camera, and points the app's feed at none, as macOS closes the
/// bubble.
async fn hide(
    this: &WeakEntity<RecordingSession>,
    cx: &mut AsyncApp,
    camera: &LinuxInstantCameraSwitch,
    generation: u64,
) {
    let switch = camera.switch.clone();
    if let Err(error) =
        gpui_tokio::Tokio::spawn_result(cx, async move { switch.hide().await }).await
    {
        tracing::warn!("hiding the instant camera failed: {error:#}");
    }
    this.update(cx, |this, cx| {
        if this.still_switching(generation) {
            Feeds::global(cx).update(cx, |feeds, cx| show_camera(feeds, None, cx));
        }
    })
    .ok();
}

fn still_switching(
    this: &WeakEntity<RecordingSession>,
    cx: &mut AsyncApp,
    generation: u64,
) -> bool {
    this.read_with(cx, |session, _| session.still_switching(generation))
        .unwrap_or(false)
}

/// Points the app's feed at `selected`, waits for it to open, and hands its
/// lock to the recording, through the same processing (mirror, blur) the
/// recording started with.
async fn attach(
    this: &WeakEntity<RecordingSession>,
    cx: &mut AsyncApp,
    camera: &LinuxInstantCameraSwitch,
    selected: &SelectedCamera,
) -> anyhow::Result<()> {
    let (ready, actor) = this.update(cx, |_, cx| {
        Feeds::global(cx).update(cx, |feeds, cx| {
            show_camera(feeds, Some(selected.clone()), cx);
            (feeds.input_readiness().camera, feeds.camera_actor())
        })
    })?;
    let ready = ready.context("Camera is not opening")?;
    let actor = actor.context("Camera feed is not running")?;
    let device_id = selected.device_id.clone();
    let lock = gpui_tokio::Tokio::spawn_result(cx, async move {
        tokio::time::timeout(CAMERA_OPEN_DEADLINE, ready)
            .await
            .context("The camera did not open in time")?
            .map_err(anyhow::Error::msg)?;
        let lock = actor
            .ask(camera::Lock)
            .await
            .map_err(|error| anyhow::anyhow!("camera lock: {error}"))?;
        anyhow::ensure!(
            lock.camera_info().device_id() == device_id,
            "The camera feed opened a different camera"
        );
        Ok(Arc::new(lock))
    })
    .await?;
    let processed = if camera.switch.processed() {
        let factory = this
            .update(cx, |_, cx| {
                Feeds::global(cx).read(cx).camera_processing_factory()
            })?
            .context("The camera preview is not processing frames")?;
        let effects = camera.effects;
        let feed = lock.clone();
        Some(
            gpui_tokio::Tokio::spawn_result(
                cx,
                async move { factory.subscribe(feed, effects).await },
            )
            .await
            .context("Preparing camera effects")?,
        )
    } else {
        None
    };
    let switch = camera.switch.clone();
    gpui_tokio::Tokio::spawn_result(cx, async move { switch.attach(lock, processed).await }).await
}
