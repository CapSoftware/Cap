//! Noticing a microphone or camera unplugged mid-recording.
//!
//! The Tauri app polled the device lists once a second while a recording was
//! live (`spawn_microphone_watcher` / `spawn_camera_watcher`); so does this.
//! A missing device raises the bar's warning and the bubble's overlay while
//! the recording carries on: the microphone source fills silence and the
//! camera track simply has no new frames. When the same device is listed
//! again it is reopened on the feed the recording reads from, and the warning
//! clears once it is running.
//!
//! On Linux "default" is present only while the sound server's default source
//! is a microphone, so it can read as missing from the start while its stream
//! records (a monitor as the default source). For "default" the warning is
//! for a microphone this recording has seen present; the reopen is unchanged.

use std::time::Duration;

use cap_recording::feeds::{camera, microphone};
use gpui::{Context, Task};
use kameo::actor::ActorRef;

use super::{InputKind, Phase, RecordingSession};
use crate::feeds::Feeds;

const POLL: Duration = Duration::from_secs(1);

/// Linux checks right away, so a microphone that goes missing in the first
/// second was seen present first and still warns.
const FIRST_POLL: Duration = if cfg!(target_os = "linux") {
    Duration::ZERO
} else {
    POLL
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisconnectedInputs {
    pub microphone: bool,
    pub camera: bool,
}

#[derive(Default)]
pub(crate) struct InputWatchState {
    pub(super) disconnected: DisconnectedInputs,
    reconnecting: DisconnectedInputs,
    task: Option<Task<()>>,
    /// The watched microphone last found present in this recording.
    microphone_seen: Option<String>,
    /// Whether a missing microphone is shown and logged as disconnected.
    microphone_warns: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WatchedInputs {
    microphone: Option<String>,
    camera: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Presence {
    microphone: Option<bool>,
    camera: Option<bool>,
}

/// Whether a missing `watched` microphone is a disconnect. On Linux "default"
/// is one only once this recording has seen it present.
fn microphone_warns(seen: Option<&str>, watched: Option<&str>, linux: bool) -> bool {
    !linux || watched != Some("default") || seen == watched
}

fn should_check_microphone_activity(label: &str, disconnected: bool, linux: bool) -> bool {
    !(disconnected || linux && label == "default")
}

fn unconfirmed_inputs(watched: &WatchedInputs, mic_live: bool, cam_live: bool) -> WatchedInputs {
    WatchedInputs {
        microphone: watched.microphone.clone().filter(|_| !mic_live),
        camera: watched.camera.clone().filter(|_| !cam_live),
    }
}

fn merge_presence(
    watched: &WatchedInputs,
    mic_live: bool,
    cam_live: bool,
    listed: Presence,
) -> Presence {
    Presence {
        microphone: watched.microphone.as_ref().and(if mic_live {
            Some(true)
        } else {
            listed.microphone
        }),
        camera: watched
            .camera
            .as_ref()
            .and(if cam_live { Some(true) } else { listed.camera }),
    }
}

/// What a poll means: which inputs are now gone, and which came back and
/// should be reopened. An input the recording no longer uses is never
/// reported missing.
fn presence_update(
    current: DisconnectedInputs,
    presence: Presence,
) -> (DisconnectedInputs, DisconnectedInputs) {
    let mut next = current;
    let mut reopen = DisconnectedInputs::default();
    match presence.microphone {
        Some(false) => next.microphone = true,
        Some(true) => reopen.microphone = current.microphone,
        None => next.microphone = false,
    }
    match presence.camera {
        Some(false) => next.camera = true,
        Some(true) => reopen.camera = current.camera,
        None => next.camera = false,
    }
    (next, reopen)
}

impl RecordingSession {
    /// What the bar and bubble warn about. Nothing outside a live recording,
    /// and not a microphone Instant has turned off ("No microphone" or
    /// mute): it is still watched, so it is reopened if it comes back.
    pub fn disconnected_inputs(&self) -> DisconnectedInputs {
        if !matches!(self.phase, Phase::Recording { .. }) {
            return DisconnectedInputs::default();
        }
        let mut disconnected = self.input_watch.disconnected;
        if cfg!(target_os = "linux") && !self.input_watch.microphone_warns {
            disconnected.microphone = false;
        }
        if self.mode() == Some(crate::recording::RecordingMode::Instant) && self.mic_muted {
            disconnected.microphone = false;
        }
        disconnected
    }

    pub(super) fn start_input_watch(&mut self, cx: &mut Context<Self>) {
        self.input_watch = InputWatchState::default();
        let generation = self.recording_generation;
        self.input_watch.task = Some(cx.spawn(async move |this, cx| {
            let mut wait = FIRST_POLL;
            loop {
                cx.background_executor().timer(wait).await;
                wait = POLL;
                let Ok(Some((watched, checks))) = this.update(cx, |this, cx| {
                    if this.recording_generation != generation
                        || !matches!(this.phase, Phase::Recording { .. })
                    {
                        return None;
                    }
                    let watched = this.watched_inputs(cx);
                    let checks = this.spawn_activity_checks(&watched, cx);
                    Some((watched, checks))
                }) else {
                    return;
                };
                let (mic_live, cam_live) = match checks {
                    Some(task) => task.await.unwrap_or((false, false)),
                    None => (false, false),
                };
                let unconfirmed = unconfirmed_inputs(&watched, mic_live, cam_live);
                let listed = if unconfirmed.microphone.is_some() || unconfirmed.camera.is_some() {
                    cx.background_executor()
                        .spawn(async move { list_presence(&unconfirmed) })
                        .await
                } else {
                    Presence::default()
                };
                let presence = merge_presence(&watched, mic_live, cam_live, listed);
                if this
                    .update(cx, |this, cx| {
                        let current = this.watched_inputs(cx);
                        let presence = presence_for_current(&watched, &current, presence);
                        this.apply_presence(generation, current.microphone, presence, cx)
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
    }

    fn microphone_actor(&self, cx: &gpui::App) -> Option<ActorRef<microphone::MicrophoneFeed>> {
        self.active
            .as_ref()
            .and_then(|active| {
                active
                    .switched_microphone_actor()
                    .or_else(|| active.owned_microphone_actor())
            })
            .or_else(|| Feeds::global(cx).read(cx).mic_actor())
    }

    fn camera_actor(&self, cx: &gpui::App) -> Option<ActorRef<camera::CameraFeed>> {
        self.active
            .as_ref()
            .and_then(|active| active.owned_camera_actor())
            .or_else(|| Feeds::global(cx).read(cx).camera_actor())
    }

    fn spawn_activity_checks(
        &self,
        watched: &WatchedInputs,
        cx: &mut Context<Self>,
    ) -> Option<Task<anyhow::Result<(bool, bool)>>> {
        let microphone = watched
            .microphone
            .as_ref()
            .filter(|label| {
                should_check_microphone_activity(
                    label,
                    self.input_watch.disconnected.microphone,
                    cfg!(target_os = "linux"),
                )
            })
            .and_then(|label| Some((label.clone(), self.microphone_actor(cx)?)));
        let camera = watched
            .camera
            .as_ref()
            .filter(|_| !self.input_watch.disconnected.camera)
            .and_then(|_| {
                let actor = self.camera_actor(cx)?;
                let cam = Feeds::global(cx).read(cx).camera.clone()?;
                let settings = crate::store::RecordingDeviceSettings::for_camera(
                    &cam.device_id,
                    cam.model_id.as_ref(),
                );
                Some((actor, cam.id, settings))
            });
        if microphone.is_none() && camera.is_none() {
            return None;
        }
        Some(gpui_tokio::Tokio::spawn_result(cx, async move {
            let mic_live = match microphone {
                Some((label, actor)) => actor
                    .ask(microphone::InputActive(label))
                    .await
                    .unwrap_or(false),
                None => false,
            };
            let cam_live = match camera {
                Some((actor, id, settings)) => actor
                    .ask(camera::InputActive { id, settings })
                    .await
                    .unwrap_or(false),
                None => false,
            };
            Ok((mic_live, cam_live))
        }))
    }

    fn watched_inputs(&self, cx: &gpui::App) -> WatchedInputs {
        let Some(active) = self.active.as_ref() else {
            return WatchedInputs::default();
        };
        let feeds = Feeds::global(cx).read(cx);
        let switching = self.input_switch_pending();
        WatchedInputs {
            microphone: feeds
                .microphone
                .clone()
                .filter(|_| active.mic_mute.is_some() && switching != Some(InputKind::Microphone)),
            camera: feeds
                .camera
                .as_ref()
                .map(|camera| camera.device_id.clone())
                .filter(|_| active.started_with_camera() && switching != Some(InputKind::Camera)),
        }
    }

    fn apply_presence(
        &mut self,
        generation: u64,
        microphone: Option<String>,
        presence: Presence,
        cx: &mut Context<Self>,
    ) {
        if generation != self.recording_generation || !matches!(self.phase, Phase::Recording { .. })
        {
            return;
        }
        let linux = cfg!(target_os = "linux");
        // Seen once it is running: one found missing at the start is
        // reopened first, and is not shown as disconnected meanwhile.
        if linux && presence.microphone == Some(true) && !self.input_watch.disconnected.microphone {
            self.input_watch.microphone_seen = microphone.clone();
        }
        let warns = microphone_warns(
            self.input_watch.microphone_seen.as_deref(),
            microphone.as_deref(),
            linux,
        );
        if linux && warns != self.input_watch.microphone_warns {
            self.input_watch.microphone_warns = warns;
            cx.notify();
        }
        let current = self.input_watch.disconnected;
        let (next, reopen) = presence_update(current, presence);
        if next != current {
            if next.microphone && !current.microphone {
                if warns {
                    tracing::warn!(
                        "recording microphone disconnected; recording continues with silence"
                    );
                } else {
                    tracing::info!(
                        "recording microphone missing since the recording started; not shown as disconnected"
                    );
                }
            }
            if next.camera && !current.camera {
                tracing::warn!("recording camera disconnected; recording continues without it");
            }
            self.input_watch.disconnected = next;
            cx.notify();
        }
        if reopen.microphone && !self.input_watch.reconnecting.microphone {
            self.reopen_microphone(generation, cx);
        }
        if reopen.camera && !self.input_watch.reconnecting.camera {
            self.reopen_camera(generation, cx);
        }
    }

    /// Reopens the unplugged microphone on the feed the recording reads
    /// from, which takes it back without a new lock.
    fn reopen_microphone(&mut self, generation: u64, cx: &mut Context<Self>) {
        let Some(label) = Feeds::global(cx).read(cx).microphone.clone() else {
            return;
        };
        let reopened = label.clone();
        let Some(actor) = self.microphone_actor(cx) else {
            return;
        };
        self.input_watch.reconnecting.microphone = true;
        let settings = crate::store::RecordingDeviceSettings::for_microphone(&label);
        let task = gpui_tokio::Tokio::spawn_result(cx, async move {
            let ready = actor
                .ask(microphone::SetInput { label, settings })
                .await
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            ready.await.map_err(|error| anyhow::anyhow!("{error}"))?;
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if generation != this.recording_generation {
                    return;
                }
                this.input_watch.reconnecting.microphone = false;
                match result {
                    Ok(()) => {
                        tracing::info!("recording microphone reconnected");
                        this.input_watch.disconnected.microphone = false;
                        if cfg!(target_os = "linux")
                            && Feeds::global(cx).read(cx).microphone.as_ref() == Some(&reopened)
                        {
                            this.input_watch.microphone_seen = Some(reopened);
                            this.input_watch.microphone_warns = true;
                        }
                        cx.notify();
                    }
                    Err(error) => {
                        tracing::warn!("reopening the recording microphone failed: {error:#}");
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn reopen_camera(&mut self, generation: u64, cx: &mut Context<Self>) {
        if let Some(actor) = self
            .active
            .as_ref()
            .and_then(|active| active.owned_camera_actor())
        {
            let Some(camera) = Feeds::global(cx).read(cx).camera.clone() else {
                return;
            };
            self.input_watch.reconnecting.camera = true;
            let settings = crate::store::RecordingDeviceSettings::for_camera(
                &camera.device_id,
                camera.model_id.as_ref(),
            );
            let task = gpui_tokio::Tokio::spawn_result(cx, async move {
                let ready = actor
                    .ask(cap_recording::feeds::camera::SetInput {
                        id: camera.id,
                        settings,
                    })
                    .await
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
                ready.await.map_err(|error| anyhow::anyhow!("{error}"))?;
                Ok(())
            });
            self.finish_camera_reopen(
                generation,
                async move { task.await.map_err(|e| format!("{e:#}")) },
                cx,
            );
            return;
        }
        let ready = Feeds::global(cx).update(cx, |feeds, cx| {
            feeds.restart_camera(cx);
            feeds.input_readiness().camera
        });
        let Some(ready) = ready else {
            return;
        };
        self.input_watch.reconnecting.camera = true;
        self.finish_camera_reopen(generation, async move { ready.await.map(drop) }, cx);
    }

    fn finish_camera_reopen(
        &mut self,
        generation: u64,
        reopened: impl std::future::Future<Output = Result<(), String>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = reopened.await;
            this.update(cx, |this, cx| {
                if generation != this.recording_generation {
                    return;
                }
                this.input_watch.reconnecting.camera = false;
                match result {
                    Ok(()) => {
                        tracing::info!("recording camera reconnected");
                        this.input_watch.disconnected.camera = false;
                        cx.notify();
                    }
                    Err(error) => tracing::warn!("reopening the recording camera failed: {error}"),
                }
            })
            .ok();
        })
        .detach();
    }
}

/// A poll describes the devices watched when it started. An input switched
/// or turned off while it ran reads as unused, which clears its warning; the
/// next poll checks the new device.
fn presence_for_current(
    polled: &WatchedInputs,
    current: &WatchedInputs,
    presence: Presence,
) -> Presence {
    Presence {
        microphone: presence
            .microphone
            .filter(|_| polled.microphone == current.microphone),
        camera: presence.camera.filter(|_| polled.camera == current.camera),
    }
}

fn list_presence(watched: &WatchedInputs) -> Presence {
    Presence {
        microphone: watched
            .microphone
            .as_ref()
            .map(|label| microphone::MicrophoneFeed::is_connected(label)),
        camera: watched.camera.as_ref().map(|device_id| {
            cap_camera::list_cameras().any(|camera| camera.device_id() == device_id)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence(microphone: Option<bool>, camera: Option<bool>) -> Presence {
        Presence { microphone, camera }
    }

    #[test]
    fn a_missing_device_warns_and_its_return_asks_for_a_reopen() {
        let none = DisconnectedInputs::default();
        let (gone, reopen) = presence_update(none, presence(Some(false), Some(true)));
        assert_eq!(
            gone,
            DisconnectedInputs {
                microphone: true,
                camera: false
            }
        );
        assert_eq!(reopen, none);

        let (still_gone, reopen) = presence_update(gone, presence(Some(true), Some(true)));
        assert_eq!(
            still_gone, gone,
            "the warning stays until the reopen succeeds"
        );
        assert!(reopen.microphone && !reopen.camera);
    }

    #[test]
    fn a_poll_of_a_device_switched_away_from_is_discarded() {
        let polled = WatchedInputs {
            microphone: Some("USB Mic".into()),
            camera: Some("camera-a".into()),
        };
        let current = WatchedInputs {
            microphone: Some("USB Mic".into()),
            camera: Some("camera-b".into()),
        };
        assert_eq!(
            presence_for_current(&polled, &current, presence(Some(false), Some(false))),
            presence(Some(false), None)
        );
    }

    #[test]
    fn on_linux_default_warns_only_once_seen_present() {
        assert!(microphone_warns(None, Some("default"), false));
        assert!(!microphone_warns(None, Some("default"), true));
        assert!(microphone_warns(Some("default"), Some("default"), true));
        assert!(!microphone_warns(Some("pulse"), Some("default"), true));
        assert!(microphone_warns(None, Some("pulse"), true));
        assert!(microphone_warns(None, Some("USB Microphone"), true));
    }

    #[test]
    fn an_input_the_recording_stopped_using_never_warns() {
        let both = DisconnectedInputs {
            microphone: true,
            camera: true,
        };
        let (next, reopen) = presence_update(both, presence(None, None));
        assert_eq!(next, DisconnectedInputs::default());
        assert_eq!(reopen, DisconnectedInputs::default());
    }

    #[test]
    fn linux_default_mic_and_disconnected_inputs_skip_activity_check() {
        assert!(should_check_microphone_activity("USB Mic", false, false));
        assert!(should_check_microphone_activity("default", false, false));
        assert!(should_check_microphone_activity("pulse", false, true));
        assert!(!should_check_microphone_activity("default", false, true));
        assert!(!should_check_microphone_activity("USB Mic", true, false));
    }

    #[test]
    fn live_inputs_skip_device_listing_and_merge_with_listed_presence() {
        let watched = WatchedInputs {
            microphone: Some("USB Mic".into()),
            camera: Some("camera-a".into()),
        };
        assert_eq!(
            unconfirmed_inputs(&watched, true, true),
            WatchedInputs::default()
        );
        assert_eq!(
            merge_presence(&watched, true, true, Presence::default()),
            presence(Some(true), Some(true))
        );
        assert_eq!(
            unconfirmed_inputs(&watched, true, false),
            WatchedInputs {
                microphone: None,
                camera: Some("camera-a".into()),
            }
        );
        assert_eq!(
            merge_presence(&watched, true, false, presence(None, Some(false))),
            presence(Some(true), Some(false))
        );
    }
}
