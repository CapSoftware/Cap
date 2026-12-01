//! The backup microphone (Settings > Notes > Backup microphone): its own
//! feed, opened after the note's own microphone and closed with the note.

use std::{path::PathBuf, sync::Arc, time::Duration};

use cap_meetings::settings::{Microphone, RecordingSettings};
use cap_recording::feeds::microphone::{
    AddSender, MicrophoneFeed, MicrophoneSamples, RemoveInput, SetInput,
};
use gpui::{App, Context};
use kameo::{Actor as _, actor::ActorRef};
use serde_json::json;

use super::{
    Meetings, capture,
    capture::{BackupInput, MicZeros},
    input_kind, lock_meta, persist, timeline,
};

/// Not a source the transcript or the player reads: kept so its words can
/// be found again.
pub const PART_SOURCE: &str = "mic-backup";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackupStatus {
    pub set: bool,
    /// The note's microphone track is taken from it now.
    pub in_use: bool,
    pub health: capture::SourceHealth,
    /// The built-in microphone with the lid closed: not opened.
    pub lid_closed: bool,
}

/// The backup microphone a note starting now records beside `primary`
/// (the input the note's own microphone is on, when known): none when the
/// setting is off or names that same input.
pub fn wanted(settings: &RecordingSettings, primary: Option<&str>) -> Option<String> {
    let name = settings
        .backup_microphone
        .clone()
        .filter(|name| !name.trim().is_empty())?;
    let same = match &settings.microphone {
        Microphone::Named(own) => *own == name,
        Microphone::Auto => primary == Some(name.as_str()),
    };
    if same {
        tracing::info!("the backup microphone is the note's own one: not opened for this note");
        return None;
    }
    Some(name)
}

pub struct Planned {
    pub name: String,
    spans: capture::BackupSpans,
    pub sender: flume::Sender<MicrophoneSamples>,
    pub zeros: Arc<MicZeros>,
}

pub fn plan(
    name: String,
    spans: capture::BackupSpans,
    fill_pending: Arc<std::sync::atomic::AtomicUsize>,
) -> (Planned, BackupInput) {
    let (sender, input) = flume::bounded::<MicrophoneSamples>(256);
    let zeros = Arc::<MicZeros>::default();
    (
        Planned {
            name,
            spans: spans.clone(),
            sender,
            zeros: zeros.clone(),
        },
        BackupInput {
            input,
            zeros,
            spans,
            fill_pending,
        },
    )
}

/// Dropping it lets the microphone go.
pub struct BackupMic {
    name: String,
    /// The note's microphone was asked onto this input: waiting for it to
    /// open before stepping aside.
    aside_pending: bool,
    actor: ActorRef<MicrophoneFeed>,
    runtime: tokio::runtime::Handle,
    _errors: flume::Receiver<cpal::StreamError>,
}

impl BackupMic {
    fn open(name: String, sender: flume::Sender<MicrophoneSamples>, cx: &mut App) -> Self {
        let (error_tx, errors) = flume::unbounded();
        let runtime = gpui_tokio::Tokio::handle(cx);
        let actor = {
            let _runtime = runtime.enter();
            MicrophoneFeed::spawn(MicrophoneFeed::new(error_tx))
        };
        let settings = crate::store::RecordingDeviceSettings::for_microphone(&name);
        let opening = actor.clone();
        let label = name.clone();
        runtime.spawn(async move {
            if let Err(error) = opening.ask(AddSender(sender)).await {
                tracing::warn!(%error, "could not attach the backup microphone");
                return;
            }
            let opened = match opening.ask(SetInput { label, settings }).await {
                Ok(ready) => ready.await.map(|_| ()).map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            match opened {
                Ok(()) => tracing::info!("the backup microphone is open"),
                Err(error) => tracing::warn!(%error, "the backup microphone did not open"),
            }
        });
        Self {
            name,
            aside_pending: false,
            actor,
            runtime,
            _errors: errors,
        }
    }
}

impl Drop for BackupMic {
    fn drop(&mut self) {
        let actor = self.actor.clone();
        self.runtime.spawn(async move {
            let _ = actor.ask(RemoveInput).await;
            let _ = actor.stop_gracefully().await;
            tracing::info!("the backup microphone is closed");
        });
    }
}

/// How long the backup waits for the note's own microphone's first sample
/// before it opens, so it never holds that open up.
const OWN_FIRST: Duration = Duration::from_millis(50);
const OWN_FIRST_CHECKS: u32 = 40;
/// How long a step-aside waits for the microphone's move onto the backup's
/// input to open.
const ASIDE_WAIT: Duration = Duration::from_secs(10);

impl Meetings {
    /// Opens the backup once the note's own microphone has delivered, failed
    /// to open, or had its chance to, unless it is the built-in microphone
    /// with the lid closed, which can't hear.
    pub(super) fn open_backup(&mut self, doc_id: String, planned: Planned, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..OWN_FIRST_CHECKS {
                let heard = this
                    .update(cx, |this, _| {
                        let failed = this.active.as_ref().is_some_and(|active| {
                            matches!(active.mic.health, capture::SourceHealth::Error(_))
                        });
                        failed
                            || this
                                .recording
                                .as_ref()
                                .filter(|r| r.doc_id == doc_id)
                                .and_then(|r| r.capture.as_ref())
                                .and_then(|capture| capture.stats().mic)
                                .is_none_or(|mic| mic.real_at_ms > 0)
                    })
                    .unwrap_or(true);
                if heard {
                    break;
                }
                cx.background_executor().timer(OWN_FIRST).await;
            }
            let asked = planned.name.clone();
            let (kind, lid_closed) = cx
                .background_executor()
                .spawn(async move {
                    let kind = input_kind::of(&asked);
                    let built_in = kind == Some(input_kind::InputKind::BuiltIn);
                    (kind, built_in && input_kind::lid_closed())
                })
                .await;
            this.update(cx, |this, cx| {
                // Its own recording, not a later one of the same note.
                let Some(recording) = this.recording.as_mut().filter(|r| {
                    r.doc_id == doc_id
                        && std::sync::Arc::ptr_eq(&r.engine.backup_spans, &planned.spans)
                }) else {
                    return;
                };
                // Automatic may only now have landed on its input.
                let primary = crate::feeds::Feeds::global(cx).read(cx).microphone.clone();
                if primary.as_deref() == Some(planned.name.as_str()) {
                    tracing::info!(
                        "the note's microphone is on the backup's input: no backup for this note"
                    );
                    if let Some(active) = this.active.as_mut() {
                        active.backup = BackupStatus::default();
                    }
                    this.mark_active(cx);
                    return;
                }
                tracing::info!(?kind, lid_closed, "the backup microphone's kind");
                planned
                    .zeros
                    .set(kind.is_some_and(input_kind::InputKind::zeros_mean_cut));
                if lid_closed {
                    tracing::info!(
                        "the lid is closed: the built-in backup microphone is not opened"
                    );
                    if let Some(active) = this.active.as_mut() {
                        active.backup.lid_closed = true;
                    }
                    this.mark_active(cx);
                    return;
                }
                recording.backup = Some(BackupMic::open(planned.name, planned.sender, cx));
            })
            .ok();
        })
        .detach();
    }

    /// Once a second: when the note's microphone has been moved onto the
    /// backup's input (the lid move, the watch, a pick), the backup steps
    /// aside for the rest of the note, so the two are never one device.
    pub(super) fn backup_steps_aside(&mut self, cx: &mut Context<Self>) {
        let feeds = crate::feeds::Feeds::global(cx).read(cx);
        let primary = feeds.microphone.clone();
        let ready = feeds.input_readiness().microphone;
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        let Some(backup) = recording.backup.as_mut() else {
            return;
        };
        if primary.as_deref() != Some(backup.name.as_str()) {
            backup.aside_pending = false;
            return;
        }
        if backup.aside_pending {
            return;
        }
        // Only once that input has opened for it: a move that fails goes
        // back to the old microphone, and the backup is still needed.
        backup.aside_pending = true;
        let spans = recording.engine.backup_spans.clone();
        cx.spawn(async move |this, cx| {
            // A move that never finishes opening keeps the backup (the safe
            // side); the next tick asks again.
            let opened = match ready {
                Some(ready) => {
                    let timer = cx.background_executor().timer(ASIDE_WAIT);
                    futures_util::pin_mut!(ready, timer);
                    match futures_util::future::select(ready, timer).await {
                        futures_util::future::Either::Left((result, _)) => result.is_ok(),
                        futures_util::future::Either::Right(_) => false,
                    }
                }
                None => true,
            };
            this.update(cx, |this, cx| this.step_aside(&spans, opened, cx))
                .ok();
        })
        .detach();
    }

    fn step_aside(&mut self, spans: &capture::BackupSpans, opened: bool, cx: &mut Context<Self>) {
        let primary = crate::feeds::Feeds::global(cx).read(cx).microphone.clone();
        let Some(recording) = self
            .recording
            .as_mut()
            .filter(|r| Arc::ptr_eq(&r.engine.backup_spans, spans))
        else {
            return;
        };
        let Some(backup) = recording.backup.as_mut() else {
            return;
        };
        backup.aside_pending = false;
        if !opened || primary.as_deref() != Some(backup.name.as_str()) {
            return;
        }
        tracing::info!(
            "the note's microphone moved onto the backup's input: the backup steps aside"
        );
        recording.backup = None;
        if let Some(active) = self.active.as_mut() {
            active.backup = BackupStatus::default();
        }
        self.mark_active(cx);
    }

    pub(super) fn on_backup(
        &mut self,
        in_use: bool,
        health: capture::SourceHealth,
        at_sample: u64,
    ) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let switched = active.backup.in_use != in_use;
        active.backup.in_use = in_use;
        active.backup.health = health;
        if !switched {
            return;
        }
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        // Another microphone hears the room its own way.
        recording
            .echo
            .devices_changed(timeline::samples_to_ms(at_sample));
        let _ = recording.engine.send(super::EngineCommand::EchoStretches(
            recording.echo.stretches().to_vec(),
        ));
    }

    /// The backup's file goes on in a new part: listed with the note's
    /// other parts, so Keep audio and the launch tidy-up treat it the same.
    pub(super) fn add_backup_part(&mut self, path: PathBuf, offset_samples: u64) {
        let Some(recording) = self.recording.as_ref() else {
            return;
        };
        let doc_id = recording.doc_id.clone();
        let _ = recording
            .engine
            .send(super::EngineCommand::BackupAudio(super::AudioPart {
                source: super::Source::Mic,
                path: path.clone(),
                offset_samples,
            }));
        let Some(library) = self.library().cloned() else {
            return;
        };
        let _lock = lock_meta();
        let Ok(mut meta) = library.load(&doc_id) else {
            return;
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        let scratch = path.starts_with(persist::scratch_root());
        if let Some(meeting) = meta.meeting.as_mut() {
            let key = if scratch {
                persist::SCRATCH_PARTS_KEY
            } else {
                persist::AUDIO_PARTS_KEY
            };
            let mut parts = meeting
                .extra
                .get(key)
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            parts.push(part(name, scratch, timeline::samples_to_ms(offset_samples)));
            meeting
                .extra
                .insert(key.into(), serde_json::Value::Array(parts));
        }
        if let Err(error) = library.save(&meta) {
            tracing::warn!(%error, "could not record the backup microphone's new file");
        }
    }
}

pub fn part(name: &str, scratch: bool, offset_ms: u64) -> serde_json::Value {
    json!({
        "file": if scratch { name.to_string() } else { format!("{}/{name}", cap_meetings::library::AUDIO_DIR) },
        "source": PART_SOURCE,
        "offsetMs": offset_ms,
    })
}
