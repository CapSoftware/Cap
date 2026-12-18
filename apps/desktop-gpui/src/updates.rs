use std::{path::PathBuf, time::Duration};

use futures_util::future::{Either, select};
use gpui::{App, Global};
use semver::Version;

use crate::{
    i18n::tr,
    installer::{self, ArtifactKind, Release},
    session::RecordingSession,
    store::{GeneralSettings, UpdateChannel, UpdateDownloadPolicy},
};

mod automatic;
#[cfg(test)]
pub(crate) use automatic::background_work_in_flight;
pub(crate) use automatic::{BACKGROUND_ARG, supports_auto_install};

const AUTO_CHECK_INTERVAL: Duration = Duration::from_secs(15 * 60);
const IDLE_RETRY_DELAY: Duration = Duration::from_secs(3);
const STABLE_FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
const NIGHTLY_FIRST_CHECK_DELAY: Duration = Duration::from_secs(60);
const NIGHTLY_CHECK_INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);
const BUSY_RETRY_DELAY: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    /// Only the debug update simulation waits here. A real check asks in a
    /// dialog first, so a real update goes straight to `Downloading`.
    #[cfg_attr(not(debug_assertions), allow(dead_code))]
    Available {
        version: Version,
    },
    Downloading {
        version: Version,
        fraction: Option<f32>,
    },
    Ready {
        version: Version,
    },
    Installing {
        version: Version,
    },
    /// On disk and waiting only for the restart, which work started while the
    /// installer waited on an administrator prompt holds back.
    Installed {
        version: Version,
        executable: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PendingUpdateRequests {
    manual: bool,
    channel: Option<UpdateChannel>,
}

impl PendingUpdateRequests {
    fn request_manual(&mut self, manual_in_flight: bool) -> bool {
        if self.manual || manual_in_flight {
            return false;
        }

        self.manual = true;
        true
    }

    fn request_channel(&mut self, channel: UpdateChannel) {
        self.channel = Some(channel);
    }
}

#[derive(Clone)]
struct StagedUpdate {
    kind: ArtifactKind,
    package: PathBuf,
    signature: String,
}

struct UpdateScheduler {
    wake: flume::Sender<()>,
    pending: PendingUpdateRequests,
    manual_in_flight: bool,
    status: UpdateStatus,
    download_policy: UpdateDownloadPolicy,
    staged: Option<StagedUpdate>,
    download: Option<gpui::Task<()>>,
    download_epoch: u64,
    restart_prompt: RestartPromptState,
    automatic_install: Option<gpui::Task<()>>,
    upload_pause: Option<tokio::sync::OwnedRwLockWriteGuard<()>>,
}

impl Global for UpdateScheduler {}

/// The ready update's restart prompt: one wait for busy work or one dialog at
/// a time, however many times a restart is asked for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RestartPrompt {
    #[default]
    None,
    Waiting {
        epoch: u64,
        manual: bool,
    },
    Showing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestartStep {
    Ignore,
    Wait(u64),
    Show,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RestartPromptState {
    prompt: RestartPrompt,
    wait_epoch: u64,
}

impl RestartPromptState {
    /// A request while a wait is pending joins it; once Cap is idle it shows
    /// the dialog straight away and the pending wait is dropped.
    fn request(&mut self, busy: bool, manual: bool) -> RestartStep {
        match (&mut self.prompt, busy) {
            (RestartPrompt::Showing, _) => RestartStep::Ignore,
            (
                RestartPrompt::Waiting {
                    manual: pending, ..
                },
                true,
            ) => {
                *pending |= manual;
                RestartStep::Ignore
            }
            (RestartPrompt::None, true) => {
                self.wait_epoch += 1;
                self.prompt = RestartPrompt::Waiting {
                    epoch: self.wait_epoch,
                    manual,
                };
                RestartStep::Wait(self.wait_epoch)
            }
            (RestartPrompt::None | RestartPrompt::Waiting { .. }, false) => {
                self.prompt = RestartPrompt::Showing;
                RestartStep::Show
            }
        }
    }

    fn take_wait(&mut self, epoch: u64) -> Option<bool> {
        if let RestartPrompt::Waiting {
            epoch: pending,
            manual,
        } = self.prompt
            && pending == epoch
        {
            self.prompt = RestartPrompt::None;
            return Some(manual);
        }
        None
    }

    fn dialog_closed(&mut self) {
        self.prompt = RestartPrompt::None;
    }
}

fn qualifies(
    current: &Version,
    remote: &Version,
    configured_channel: UpdateChannel,
    remote_channel: UpdateChannel,
) -> bool {
    remote > current
        || (configured_channel == UpdateChannel::Stable
            && remote_channel == UpdateChannel::Stable
            && !current.pre.is_empty()
            && remote.pre.is_empty()
            && remote != current)
}

/// A check the user asked for answers now; a scheduled one waits for the
/// work in flight to finish before showing its modal prompt.
fn holds_scheduled_prompt(manual: bool, busy: bool) -> bool {
    !manual && busy
}

/// A manual check or a channel change queued while an automatic prompt waits
/// replaces it, so neither has to wait for the work in flight to finish.
fn supersedes_held_prompt(pending: &PendingUpdateRequests) -> bool {
    pending.manual || pending.channel.is_some()
}

fn current_version() -> Result<Version, String> {
    Version::parse(env!("CARGO_PKG_VERSION")).map_err(|error| error.to_string())
}

async fn available_release(channel: UpdateChannel) -> Result<Option<Release>, String> {
    let current = current_version()?;
    let stable = installer::fetch_release(UpdateChannel::Stable, &current)
        .await
        .map(|candidate| {
            candidate.filter(|remote| {
                qualifies(&current, &remote.version, channel, UpdateChannel::Stable)
            })
        });

    if channel == UpdateChannel::Stable {
        return stable;
    }

    let nightly = installer::fetch_release(UpdateChannel::Nightly, &current)
        .await
        .map(|candidate| {
            candidate.filter(|remote| {
                qualifies(&current, &remote.version, channel, UpdateChannel::Nightly)
            })
        });

    select_available_release(stable, nightly)
}

fn select_available_release(
    stable: Result<Option<Release>, String>,
    nightly: Result<Option<Release>, String>,
) -> Result<Option<Release>, String> {
    match (stable, nightly) {
        (Ok(Some(stable)), Ok(Some(nightly))) => Ok(Some(if nightly.version > stable.version {
            nightly
        } else {
            stable
        })),
        (Ok(stable), Ok(nightly)) => Ok(stable.or(nightly)),
        (Ok(candidate), Err(error)) | (Err(error), Ok(candidate)) => {
            tracing::warn!("update check failed for one channel: {error}");
            Ok(candidate)
        }
        (Err(error), Err(_)) => Err(error),
    }
}

pub(crate) fn work_in_flight(cx: &mut App) -> bool {
    RecordingSession::recording_in_flight(cx)
        || crate::app_windows::export_in_flight(cx)
        || crate::import::imports_in_flight(cx)
        || crate::transcription::work_in_flight()
        || crate::recordings_overlay::work_in_flight(cx)
        || crate::screenshot_card::work_in_flight(cx)
        || crate::meetings::Meetings::try_global(cx).is_some_and(|m| m.read(cx).is_recording())
}

pub(crate) fn status(cx: &App) -> UpdateStatus {
    if cx.has_global::<UpdateScheduler>() {
        cx.global::<UpdateScheduler>().status.clone()
    } else {
        UpdateStatus::Idle
    }
}

fn set_status(status: UpdateStatus, cx: &mut App) {
    let scheduler = cx.global_mut::<UpdateScheduler>();
    if scheduler.status == status {
        return;
    }
    scheduler.status = status;
    crate::app_windows::refresh_settings(cx);
    crate::menus::refresh_update_menu(cx);
}

pub(crate) fn check_manually(cx: &mut App) {
    if !cx.has_global::<UpdateScheduler>() {
        return;
    }

    match status(cx) {
        UpdateStatus::Ready { .. } | UpdateStatus::Installed { .. } => {
            prompt_restart(true, cx);
            return;
        }
        UpdateStatus::Available { version } => {
            simulate_download(version, cx);
            return;
        }
        UpdateStatus::Downloading { version, .. } | UpdateStatus::Installing { version } => {
            cx.spawn(async move |_| {
                crate::platform::activate_app();
                crate::platform::alert_dialog_async(
                    tr::dialog::update::title(),
                    &tr::dialog::update::already_getting(version),
                )
                .await;
            })
            .detach();
            return;
        }
        UpdateStatus::Idle | UpdateStatus::Checking => {}
    }

    let scheduler = cx.global_mut::<UpdateScheduler>();
    if !scheduler.pending.request_manual(scheduler.manual_in_flight) {
        return;
    }

    let _ = scheduler.wake.try_send(());
}

pub(crate) fn update_channel_changed(channel: UpdateChannel, cx: &mut App) {
    if !cx.has_global::<UpdateScheduler>() {
        return;
    }

    cx.global_mut::<UpdateScheduler>().automatic_install = None;
    drop_pending_update_from_previous_channel(cx);
    let scheduler = cx.global_mut::<UpdateScheduler>();
    scheduler.pending.request_channel(channel);
    let _ = scheduler.wake.try_send(());
}

fn channel_switch_drops_pending_package(status: &UpdateStatus) -> bool {
    matches!(
        status,
        UpdateStatus::Checking
            | UpdateStatus::Available { .. }
            | UpdateStatus::Downloading { .. }
            | UpdateStatus::Ready { .. }
    )
}

fn drop_pending_update_from_previous_channel(cx: &mut App) {
    if !channel_switch_drops_pending_package(&status(cx)) {
        return;
    }
    let scheduler = cx.global_mut::<UpdateScheduler>();
    scheduler.download_epoch = scheduler.download_epoch.wrapping_add(1);
    scheduler.download = None;
    scheduler.staged = None;
    if matches!(
        scheduler.restart_prompt.prompt,
        RestartPrompt::Waiting { .. }
    ) {
        scheduler.restart_prompt.dialog_closed();
    }
    set_status(UpdateStatus::Idle, cx);
}

fn first_check_delay(channel: UpdateChannel) -> Duration {
    match channel {
        UpdateChannel::Stable => STABLE_FIRST_CHECK_DELAY,
        UpdateChannel::Nightly => NIGHTLY_FIRST_CHECK_DELAY,
    }
}

fn next_check_delay(channel: UpdateChannel, policy: UpdateDownloadPolicy) -> Option<Duration> {
    match policy {
        UpdateDownloadPolicy::Never => None,
        UpdateDownloadPolicy::AutoInstall => Some(AUTO_CHECK_INTERVAL),
        _ => (channel == UpdateChannel::Nightly).then_some(NIGHTLY_CHECK_INTERVAL),
    }
}

fn finish_manual_check(cx: &mut App, manual: bool) {
    if manual {
        cx.global_mut::<UpdateScheduler>().manual_in_flight = false;
    }
}

fn busy_alert(cx: &mut App) {
    cx.spawn(async move |_| {
        crate::platform::activate_app();
        crate::platform::alert_dialog_async(
            tr::dialog::update::busy_title(),
            tr::dialog::update::busy(),
        )
        .await;
    })
    .detach();
}

/// `CAP_GPUI_UPDATE_SIMULATION_VERSION=<version>` (debug builds only): skip
/// the network check, announce a newer version, play a fake download, then
/// stop at Ready without installing anything.
#[cfg(debug_assertions)]
fn harness_update_version() -> Option<Version> {
    let value = std::env::var("CAP_GPUI_UPDATE_SIMULATION_VERSION").ok()?;
    let version = Version::parse(&value).ok()?;
    if current_version().is_ok_and(|current| version > current) {
        Some(version)
    } else {
        tracing::warn!(
            version = %version,
            "CAP_GPUI_UPDATE_SIMULATION_VERSION must be newer than the running version"
        );
        None
    }
}

#[cfg(debug_assertions)]
fn simulate_update(version: Version, cx: &mut App) {
    tracing::info!(%version, "CAP_GPUI_UPDATE_SIMULATION_VERSION: available");
    set_status(
        UpdateStatus::Available {
            version: version.clone(),
        },
        cx,
    );
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(400))
            .await;
        cx.update(crate::menus::reapply_update_row);
    })
    .detach();

    if !GeneralSettings::load()
        .update_download_policy
        .downloads_automatically()
    {
        tracing::info!("CAP_GPUI_UPDATE_SIMULATION_VERSION: manual policy, waiting");
        return;
    }
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(3)).await;
        cx.update(|cx| simulate_download(version, cx));
    })
    .detach();
}

#[cfg(debug_assertions)]
fn simulate_download(version: Version, cx: &mut App) {
    if !matches!(status(cx), UpdateStatus::Available { .. }) {
        return;
    }
    tracing::info!(%version, "CAP_GPUI_UPDATE_SIMULATION_VERSION: downloading");
    set_status(
        UpdateStatus::Downloading {
            version: version.clone(),
            fraction: Some(0.0),
        },
        cx,
    );
    cx.spawn(async move |cx| {
        for step in 1..=10u8 {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            cx.update(|cx| {
                set_status(
                    UpdateStatus::Downloading {
                        version: version.clone(),
                        fraction: Some(step as f32 / 10.0),
                    },
                    cx,
                );
            });
        }
        cx.update(|cx| {
            tracing::info!(%version, "CAP_GPUI_UPDATE_SIMULATION_VERSION: ready");
            set_status(UpdateStatus::Ready { version }, cx);
        });
    })
    .detach();
}

#[cfg(not(debug_assertions))]
fn simulate_download(_version: Version, _cx: &mut App) {}

pub(crate) fn schedule_startup_check(cx: &mut App) {
    let (wake, requests) = flume::bounded(1);
    cx.set_global(UpdateScheduler {
        wake,
        pending: PendingUpdateRequests::default(),
        manual_in_flight: false,
        status: UpdateStatus::Idle,
        download_policy: match GeneralSettings::load().update_download_policy {
            UpdateDownloadPolicy::AutoInstall if !supports_auto_install() => {
                UpdateDownloadPolicy::Auto
            }
            policy => policy,
        },
        staged: None,
        download: None,
        download_epoch: 0,
        restart_prompt: RestartPromptState::default(),
        automatic_install: None,
        upload_pause: None,
    });
    if let Ok(current) = current_version() {
        automatic::clear_finished_attempt(&current);
    }
    #[cfg(unix)]
    cx.background_executor()
        .spawn(async { automatic::remove_stale_staging() })
        .detach();

    #[cfg(debug_assertions)]
    if let Some(version) = harness_update_version() {
        simulate_update(version, cx);
        return;
    }
    #[cfg(not(debug_assertions))]
    if std::env::var_os("CAP_GPUI_UPDATE_SIMULATION_VERSION").is_some() {
        tracing::warn!("CAP_GPUI_UPDATE_SIMULATION_VERSION is ignored in release builds");
    }

    cx.spawn(async move |cx| {
        let mut channel = cx
            .background_executor()
            .spawn(async { GeneralSettings::load().update_channel })
            .await;
        let mut policy = cx.update(|cx| cx.global::<UpdateScheduler>().download_policy);
        let mut delay = if policy == UpdateDownloadPolicy::Never {
            None
        } else {
            (!cfg!(debug_assertions)).then(|| first_check_delay(channel))
        };
        let mut ignored_version: Option<Version> = None;

        loop {
            let signaled = match delay {
                Some(delay) => {
                    let timer = cx.background_executor().timer(delay);
                    let request = requests.recv_async();
                    futures_util::pin_mut!(timer, request);
                    match select(timer, request).await {
                        Either::Left(_) => false,
                        Either::Right((Ok(()), _)) => true,
                        Either::Right((Err(_), _)) => return,
                    }
                }
                None => {
                    if requests.recv_async().await.is_err() {
                        return;
                    }
                    true
                }
            };

            let request = cx.update(|cx| {
                let scheduler = cx.global_mut::<UpdateScheduler>();
                std::mem::take(&mut scheduler.pending)
            });

            let policy_now = cx.update(|cx| cx.global::<UpdateScheduler>().download_policy);
            if policy_now != policy {
                delay = match (policy, policy_now) {
                    (_, UpdateDownloadPolicy::Never) => None,
                    (_, UpdateDownloadPolicy::AutoInstall) => {
                        ignored_version = None;
                        Some(Duration::ZERO)
                    }
                    (UpdateDownloadPolicy::AutoInstall, _) => next_check_delay(channel, policy_now),
                    (UpdateDownloadPolicy::Never, _) => Some(first_check_delay(channel)),
                    _ => delay,
                };
                policy = policy_now;
            }

            if signaled && request == PendingUpdateRequests::default() {
                continue;
            }

            if let Some(next_channel) = request.channel {
                channel = next_channel;
                ignored_version = None;
                cx.update(drop_pending_update_from_previous_channel);
            }

            let manual = request.manual;
            if policy == UpdateDownloadPolicy::Never && !manual {
                delay = None;
                continue;
            }
            if cfg!(debug_assertions) && !manual {
                delay = None;
                continue;
            }

            if manual {
                cx.update(|cx| cx.global_mut::<UpdateScheduler>().manual_in_flight = true);
            }

            delay = next_check_delay(channel, policy);

            if cx.update(|cx| status(cx) != UpdateStatus::Idle) {
                cx.update(|cx| finish_manual_check(cx, manual));
                continue;
            }

            cx.update(|cx| set_status(UpdateStatus::Checking, cx));

            let result = match cx
                .update(|cx| gpui_tokio::Tokio::spawn(cx, available_release(channel)))
                .await
            {
                Ok(result) => result,
                Err(error) => Err(error.to_string()),
            };

            let superseded = cx.update(|cx| {
                let scheduler = cx.global_mut::<UpdateScheduler>();
                let channel_changed = scheduler.pending.channel.is_some();
                if channel_changed && manual {
                    scheduler.pending.manual = true;
                    scheduler.manual_in_flight = false;
                }
                channel_changed || (!manual && scheduler.pending.manual)
            });
            if superseded {
                cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                continue;
            }

            let release = match result {
                Ok(Some(release)) => release,
                Ok(None) => {
                    cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                    if manual {
                        crate::platform::activate_app();
                        crate::platform::alert_dialog_async(
                            tr::dialog::update::no_update_title(),
                            tr::dialog::update::no_update(),
                        )
                        .await;
                        cx.update(|cx| finish_manual_check(cx, true));
                    }
                    continue;
                }
                Err(error) => {
                    cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                    tracing::warn!("update check failed: {error}");
                    if manual {
                        crate::platform::activate_app();
                        crate::platform::alert_dialog_async(
                            tr::dialog::update::title(),
                            &tr::dialog::update::check_failed(shown_reason(error)),
                        )
                        .await;
                        cx.update(|cx| finish_manual_check(cx, true));
                    }
                    continue;
                }
            };

            if !manual && ignored_version.as_ref() == Some(&release.version) {
                cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                continue;
            }

            // The prompt is modal and brings Cap forward, so an automatic
            // check holds it until a recording, export, import or
            // transcription has finished rather than interrupting it.
            let mut superseded = false;
            if holds_scheduled_prompt(manual, cx.update(work_in_flight)) {
                // Leave the menu's Check for Update row usable for the length
                // of a recording; a manual check replaces the held prompt.
                cx.update(|cx| set_status(UpdateStatus::Idle, cx));
            }
            while holds_scheduled_prompt(manual, cx.update(work_in_flight)) {
                let policy = cx.update(|cx| cx.global::<UpdateScheduler>().download_policy);
                if policy == UpdateDownloadPolicy::Never {
                    break;
                }
                let retry = if policy == UpdateDownloadPolicy::AutoInstall {
                    IDLE_RETRY_DELAY
                } else {
                    BUSY_RETRY_DELAY
                };
                let timer = cx.background_executor().timer(retry);
                let request = requests.recv_async();
                futures_util::pin_mut!(timer, request);
                if let Either::Right((Err(_), _)) = select(timer, request).await {
                    return;
                }
                superseded =
                    cx.update(|cx| supersedes_held_prompt(&cx.global::<UpdateScheduler>().pending));
                if superseded {
                    break;
                }
            }
            if superseded {
                // Run the queued manual check or channel change straight away.
                cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                delay = Some(Duration::ZERO);
                continue;
            }

            policy = cx.update(|cx| cx.global::<UpdateScheduler>().download_policy);
            delay = next_check_delay(channel, policy);
            if policy == UpdateDownloadPolicy::Never && !manual {
                cx.update(|cx| set_status(UpdateStatus::Idle, cx));
                continue;
            }
            if policy.downloads_automatically() {
                cx.update(|cx| finish_manual_check(cx, manual));
                cx.update(|cx| start_download(release, manual, cx));
                continue;
            }

            cx.update(|cx| set_status(UpdateStatus::Idle, cx));

            crate::platform::activate_app();
            let accepted = crate::platform::confirm_dialog_async(
                tr::dialog::update::title(),
                &tr::dialog::update::available(&release.version),
                tr::dialog::update::download(),
                tr::dialog::update::not_now(),
                false,
            )
            .await;
            cx.update(|cx| finish_manual_check(cx, manual));
            if cx.update(|cx| answered_release_is_stale(&cx.global::<UpdateScheduler>().pending)) {
                continue;
            }
            if accepted {
                cx.update(|cx| start_download(release, manual, cx));
            } else {
                ignored_version = Some(release.version);
            }
        }
    })
    .detach();
}

/// A channel change while the "update available" dialog was open makes the
/// release it offered stale, so Cap checks the new channel instead of
/// downloading it.
fn answered_release_is_stale(pending: &PendingUpdateRequests) -> bool {
    pending.channel.is_some()
}

pub(crate) fn update_download_policy_changed(policy: UpdateDownloadPolicy, cx: &mut App) {
    if !cx.has_global::<UpdateScheduler>() {
        return;
    }
    let scheduler = cx.global_mut::<UpdateScheduler>();
    if scheduler.download_policy == policy {
        return;
    }
    scheduler.download_policy = policy;
    scheduler.automatic_install = None;
    if matches!(
        policy,
        UpdateDownloadPolicy::AutoInstall | UpdateDownloadPolicy::Never
    ) && matches!(
        scheduler.restart_prompt.prompt,
        RestartPrompt::Waiting { manual: false, .. }
    ) {
        scheduler.restart_prompt.dialog_closed();
    }
    let _ = scheduler.wake.try_send(());
    if policy == UpdateDownloadPolicy::AutoInstall {
        automatic::schedule(cx);
    }
}

/// Linux explains why a package cannot update itself in English where the
/// reason is made (it is logged); the dialog shows it in the app's language.
fn shown_reason(reason: String) -> String {
    if cfg!(target_os = "linux") {
        crate::i18n::messages::localize(&reason)
    } else {
        reason
    }
}

fn download_ready(version: Version, manual: bool, cx: &mut App) {
    set_status(UpdateStatus::Ready { version }, cx);
    match cx.global::<UpdateScheduler>().download_policy {
        UpdateDownloadPolicy::AutoInstall if !manual => automatic::schedule(cx),
        UpdateDownloadPolicy::Never if !manual => {}
        _ => prompt_restart(manual, cx),
    }
}

fn quiet_failure(manual: bool, cx: &App) -> bool {
    !manual
        && matches!(
            cx.global::<UpdateScheduler>().download_policy,
            UpdateDownloadPolicy::AutoInstall | UpdateDownloadPolicy::Never
        )
}

fn start_download(release: Release, manual: bool, cx: &mut App) {
    let kind = match installer::update_platform()
        .and_then(|platform| ArtifactKind::for_platform(&platform))
    {
        Ok(kind) => kind,
        Err(error) => {
            update_failed(&shown_reason(error), quiet_failure(manual, cx), cx);
            return;
        }
    };

    let version = release.version.clone();
    set_status(
        UpdateStatus::Downloading {
            version: version.clone(),
            fraction: None,
        },
        cx,
    );
    let download_epoch = cx.global::<UpdateScheduler>().download_epoch;

    let signature = release.signature.clone();
    let (progress_sender, progress) = flume::bounded::<Option<f32>>(1);
    let download = gpui_tokio::Tokio::spawn(cx, async move {
        let mut reported = None::<u16>;
        installer::download(kind, &release, move |done, total| {
            let fraction = total
                .filter(|total| *total > 0)
                .map(|total| (done as f64 / total as f64).clamp(0., 1.) as f32);
            let step = fraction.map(|fraction| (fraction * 100.) as u16);
            if step != reported {
                reported = step;
                let _ = progress_sender.try_send(fraction);
            }
        })
        .await
    });

    let task = cx.spawn(async move |cx| {
        let progress_version = version.clone();
        let progress_epoch = download_epoch;
        let progress_updates = cx.spawn(async move |cx| {
            while let Ok(fraction) = progress.recv_async().await {
                cx.update(|cx| {
                    if cx.global::<UpdateScheduler>().download_epoch != progress_epoch {
                        return;
                    }
                    set_status(
                        UpdateStatus::Downloading {
                            version: progress_version.clone(),
                            fraction,
                        },
                        cx,
                    )
                });
            }
        });

        let result = match download.await {
            Ok(result) => result,
            Err(error) => Err(error.to_string()),
        };
        drop(progress_updates);

        cx.update(|cx| {
            if cx.global::<UpdateScheduler>().download_epoch != download_epoch {
                return;
            }
            cx.global_mut::<UpdateScheduler>().download = None;
            match result {
                Ok(package) => {
                    tracing::info!(%version, path = %package.display(), "update downloaded and verified");
                    cx.global_mut::<UpdateScheduler>().staged =
                        Some(StagedUpdate { kind, package, signature });
                    download_ready(version, manual, cx);
                }
                Err(error) => {
                    tracing::warn!(%version, "update download failed: {error}");
                    update_failed(&tr::dialog::update::download_failed(&version, error), quiet_failure(manual, cx), cx);
                }
            }
        });
    });
    cx.global_mut::<UpdateScheduler>().download = Some(task);
}

fn update_failed(message: &str, quiet: bool, cx: &mut App) {
    set_status(UpdateStatus::Idle, cx);
    if quiet {
        tracing::warn!("automatic update failed: {message}");
        return;
    }
    // The alert is modal and brings Cap forward, so it never interrupts a
    // recording or a meeting; the next scheduled check tries again.
    if work_in_flight(cx) {
        tracing::warn!("update failed while Cap was busy; not interrupting: {message}");
        return;
    }
    let message = tr::dialog::update::failed(message);
    cx.spawn(async move |_| {
        crate::platform::activate_app();
        crate::platform::alert_dialog_async(tr::dialog::update::title(), &message).await;
    })
    .detach();
}

fn prompt_restart(manual: bool, cx: &mut App) {
    let (UpdateStatus::Ready { version } | UpdateStatus::Installed { version, .. }) = status(cx)
    else {
        return;
    };
    let busy = work_in_flight(cx);
    match cx
        .global_mut::<UpdateScheduler>()
        .restart_prompt
        .request(busy, manual)
    {
        RestartStep::Ignore => {}
        RestartStep::Wait(epoch) => {
            tracing::info!(%version, "update ready; waiting for in-flight work before prompting");
            cx.spawn(async move |cx| {
                cx.background_executor().timer(BUSY_RETRY_DELAY).await;
                cx.update(|cx| {
                    if let Some(manual) = cx
                        .global_mut::<UpdateScheduler>()
                        .restart_prompt
                        .take_wait(epoch)
                    {
                        prompt_restart(manual, cx);
                    }
                });
            })
            .detach();
        }
        RestartStep::Show => {
            cx.global_mut::<UpdateScheduler>().automatic_install = None;
            cx.spawn(async move |cx| {
                crate::platform::activate_app();
                let accepted = crate::platform::confirm_dialog_async(
                    tr::dialog::update::title(),
                    &tr::dialog::update::ready(&version),
                    tr::dialog::update::restart_now(),
                    tr::dialog::update::later(),
                    false,
                )
                .await;
                cx.update(|cx| {
                    cx.global_mut::<UpdateScheduler>()
                        .restart_prompt
                        .dialog_closed();
                    if !accepted {
                        return;
                    }
                    // Linux keeps Cap usable while this dialog is open, so another version can be ready
                    // by the time it is answered. Install only the version the dialog named.
                    if restart_installs(&version, &status(cx)) {
                        install_and_relaunch(cx);
                    } else {
                        prompt_restart(true, cx);
                    }
                });
            })
            .detach();
        }
    }
}

fn restart_installs(named: &Version, status: &UpdateStatus) -> bool {
    matches!(
        status,
        UpdateStatus::Ready { version } | UpdateStatus::Installed { version, .. } if version == named
    )
}

pub(crate) fn install_and_relaunch(cx: &mut App) {
    if !cx.has_global::<UpdateScheduler>() {
        return;
    }
    let status = status(cx);
    if !matches!(
        status,
        UpdateStatus::Ready { .. } | UpdateStatus::Installed { .. }
    ) {
        return;
    }
    if work_in_flight(cx) {
        busy_alert(cx);
        return;
    }
    if let Err(error) = crate::app_windows::flush_pending_editor_saves(cx) {
        cx.spawn(async move |_| {
            crate::platform::alert_dialog_async(tr::dialog::quit::still_open(), &error).await;
        })
        .detach();
        return;
    }
    cx.global_mut::<UpdateScheduler>().automatic_install = None;
    let version = match status {
        UpdateStatus::Installed {
            version,
            executable,
        } => {
            relaunch_into(&version, &executable, cx);
            return;
        }
        UpdateStatus::Ready { version } => version,
        _ => return,
    };
    let Some(staged) = cx.global::<UpdateScheduler>().staged.clone() else {
        return;
    };

    set_status(
        UpdateStatus::Installing {
            version: version.clone(),
        },
        cx,
    );
    cx.spawn(async move |cx| {
        let applied = cx
            .background_executor()
            .spawn(async move { apply(staged) })
            .await;
        cx.update(|cx| match applied {
            Ok(Some(executable)) => restart_after_install(version, executable, cx),
            Ok(None) => {
                tracing::info!(%version, "update installer started; quitting");
                crate::menus::quit(crate::menus::QuitSource::UpdateInstaller, cx);
            }
            Err(error) => {
                tracing::error!(%version, "update install failed: {error}");
                cx.global_mut::<UpdateScheduler>().staged = None;
                update_failed(
                    &tr::dialog::update::install_failed(&version, shown_reason(error)),
                    false,
                    cx,
                );
            }
        });
    })
    .detach();
}

/// The install can sit behind an administrator prompt for as long as the user
/// leaves it, so anything started meanwhile defers the restart to a prompt
/// that waits for Cap to be idle.
fn restart_after_install(version: Version, executable: PathBuf, cx: &mut App) {
    let deferred = if work_in_flight(cx) {
        tracing::info!(%version, "update installed; waiting for in-flight work before restarting");
        true
    } else if let Err(error) = crate::app_windows::flush_pending_editor_saves(cx) {
        tracing::warn!(%version, "update installed; editor changes are still unsaved: {error}");
        true
    } else {
        false
    };
    if deferred {
        set_status(
            UpdateStatus::Installed {
                version,
                executable,
            },
            cx,
        );
        prompt_restart(true, cx);
        return;
    }
    relaunch_into(&version, &executable, cx);
}

fn relaunch_into(version: &Version, executable: &std::path::Path, cx: &mut App) {
    tracing::info!(%version, "update installed; relaunching");
    if let Err(error) = crate::permissions::relaunch_executable(executable, false, cx) {
        tracing::error!(%error, "could not relaunch after updating");
        crate::menus::quit(crate::menus::QuitSource::UpdateRelaunchFailed, cx);
    }
}

fn apply(staged: StagedUpdate) -> Result<Option<PathBuf>, String> {
    installer::verify_package(&staged.package, &staged.signature, staged.kind)?;
    apply_package(&staged.package, staged.kind)
}

#[cfg(target_os = "macos")]
fn apply_package(
    package: &std::path::Path,
    _kind: ArtifactKind,
) -> Result<Option<PathBuf>, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let bundle = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .ok_or_else(|| "This copy of Cap isn't running from an app bundle".to_string())?;
    installer::install_app_bundle(package, bundle)?;
    Ok(Some(executable))
}

#[cfg(windows)]
fn apply_package(
    package: &std::path::Path,
    _kind: ArtifactKind,
) -> Result<Option<PathBuf>, String> {
    installer::launch_installer(package, &["/P", "/R", "/UPDATE"])?;
    Ok(None)
}

#[cfg(target_os = "linux")]
fn apply_package(package: &std::path::Path, kind: ArtifactKind) -> Result<Option<PathBuf>, String> {
    match kind {
        ArtifactKind::Deb => {
            let executable = std::env::current_exe().map_err(|error| error.to_string())?;
            let executable = without_deleted_suffix(&executable);
            installer::install_deb(package)?;
            Ok(Some(executable))
        }
        ArtifactKind::AppImage => {
            let image = std::env::var_os("APPIMAGE")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or_else(|| "This copy of Cap isn't running from an AppImage".to_string())?;
            installer::install_appimage(package, &image)?;
            Ok(Some(image))
        }
        ArtifactKind::AppArchive | ArtifactKind::NsisInstaller => {
            Err("This package can't be installed on Linux".to_string())
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn without_deleted_suffix(executable: &std::path::Path) -> PathBuf {
    let path = executable.to_string_lossy();
    PathBuf::from(path.strip_suffix(" (deleted)").unwrap_or(&path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(value: &str) -> Version {
        Version::parse(value).unwrap()
    }

    fn release(value: &str) -> Release {
        Release {
            version: version(value),
            url: format!("https://cdn.crabnebula.app/asset/{value}"),
            signature: "c2ln".to_string(),
            notes: None,
        }
    }

    #[test]
    fn a_restart_answer_installs_only_the_version_it_named() {
        let named = version("0.7.1");
        assert!(restart_installs(
            &named,
            &UpdateStatus::Ready {
                version: version("0.7.1")
            }
        ));
        assert!(!restart_installs(
            &named,
            &UpdateStatus::Ready {
                version: version("0.7.2")
            }
        ));
        assert!(!restart_installs(&named, &UpdateStatus::Idle));
        assert!(!restart_installs(
            &named,
            &UpdateStatus::Downloading {
                version: version("0.7.2"),
                fraction: None
            }
        ));
    }

    #[test]
    fn restart_requests_share_one_wait_and_one_dialog() {
        let mut state = RestartPromptState::default();
        assert_eq!(state.request(true, false), RestartStep::Wait(1));
        assert_eq!(state.request(true, false), RestartStep::Ignore);
        assert_eq!(state.request(true, false), RestartStep::Ignore);

        assert_eq!(state.request(false, false), RestartStep::Show);
        assert_eq!(state.request(false, false), RestartStep::Ignore);
        assert_eq!(state.request(true, false), RestartStep::Ignore);
        state.dialog_closed();

        // The first wait's timer fires after its prompt was already shown.
        assert_eq!(state.take_wait(1), None);
        assert_eq!(state.prompt, RestartPrompt::None);

        assert_eq!(state.request(true, false), RestartStep::Wait(2));
        assert_eq!(state.take_wait(1), None);
        assert_eq!(
            state.prompt,
            RestartPrompt::Waiting {
                epoch: 2,
                manual: false
            }
        );
        assert_eq!(state.take_wait(2), Some(false));
        assert_eq!(state.prompt, RestartPrompt::None);
        assert_eq!(state.take_wait(2), None);
    }

    #[test]
    fn only_scheduled_checks_wait_for_work_in_flight() {
        assert!(holds_scheduled_prompt(false, true));
        assert!(!holds_scheduled_prompt(false, false));
        assert!(!holds_scheduled_prompt(true, true));
        assert!(!holds_scheduled_prompt(true, false));
    }

    #[test]
    fn queued_manual_checks_and_channel_changes_replace_a_held_prompt() {
        assert!(!supersedes_held_prompt(&PendingUpdateRequests::default()));
        assert!(supersedes_held_prompt(&PendingUpdateRequests {
            manual: true,
            ..PendingUpdateRequests::default()
        }));
        assert!(supersedes_held_prompt(&PendingUpdateRequests {
            channel: Some(UpdateChannel::Nightly),
            ..PendingUpdateRequests::default()
        }));
    }

    #[gpui::test]
    fn a_channel_change_during_the_update_dialog_skips_the_offered_release(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            schedule_startup_check(cx);
            assert!(!answered_release_is_stale(
                &cx.global::<UpdateScheduler>().pending
            ));
            check_manually(cx);
            assert!(!answered_release_is_stale(
                &cx.global::<UpdateScheduler>().pending
            ));
            update_channel_changed(UpdateChannel::Nightly, cx);
            assert!(answered_release_is_stale(
                &cx.global::<UpdateScheduler>().pending
            ));
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn stable_channel_accepts_newer_versions_and_explicit_prerelease_downgrades() {
        assert!(qualifies(
            &version("0.6.0"),
            &version("0.6.1"),
            UpdateChannel::Stable,
            UpdateChannel::Stable,
        ));
        assert!(qualifies(
            &version("0.6.1-nightly.4"),
            &version("0.6.0"),
            UpdateChannel::Stable,
            UpdateChannel::Stable,
        ));
        assert!(!qualifies(
            &version("0.6.1"),
            &version("0.6.0"),
            UpdateChannel::Stable,
            UpdateChannel::Stable,
        ));
    }

    #[test]
    fn nightly_channel_never_uses_the_stable_downgrade_rule() {
        assert!(!qualifies(
            &version("0.6.1-nightly.4"),
            &version("0.6.0"),
            UpdateChannel::Nightly,
            UpdateChannel::Stable,
        ));
        assert!(qualifies(
            &version("0.6.1-nightly.4"),
            &version("0.6.1-nightly.5"),
            UpdateChannel::Nightly,
            UpdateChannel::Nightly,
        ));
    }

    #[test]
    fn nightly_channel_survives_individual_endpoint_failures() {
        assert_eq!(
            select_available_release(Err("stable unavailable".into()), Ok(Some(release("0.6.1"))))
                .unwrap(),
            Some(release("0.6.1")),
        );
        assert_eq!(
            select_available_release(
                Ok(Some(release("0.6.2"))),
                Err("nightly unavailable".into())
            )
            .unwrap(),
            Some(release("0.6.2")),
        );
        assert_eq!(
            select_available_release(
                Err("stable unavailable".into()),
                Err("nightly unavailable".into()),
            ),
            Err("stable unavailable".into()),
        );
    }

    #[test]
    fn nightly_channel_prefers_the_newest_successful_version() {
        assert_eq!(
            select_available_release(
                Ok(Some(release("0.6.1"))),
                Ok(Some(release("0.6.2-nightly.4"))),
            )
            .unwrap(),
            Some(release("0.6.2-nightly.4")),
        );
        assert_eq!(
            select_available_release(
                Ok(Some(release("0.6.3"))),
                Ok(Some(release("0.6.3-nightly.9"))),
            )
            .unwrap(),
            Some(release("0.6.3")),
        );
    }

    #[test]
    fn check_cadence_preserves_each_update_channel_contract() {
        assert_eq!(
            first_check_delay(UpdateChannel::Stable),
            Duration::from_secs(10)
        );
        assert_eq!(
            first_check_delay(UpdateChannel::Nightly),
            Duration::from_secs(60)
        );
        assert_eq!(
            next_check_delay(UpdateChannel::Stable, UpdateDownloadPolicy::Manual),
            None
        );
        assert_eq!(
            next_check_delay(UpdateChannel::Nightly, UpdateDownloadPolicy::Auto),
            Some(Duration::from_secs(2 * 60 * 60))
        );
    }

    #[test]
    fn only_opted_in_stable_installs_check_again_without_reopening_cap() {
        for policy in [
            UpdateDownloadPolicy::Auto,
            UpdateDownloadPolicy::Manual,
            UpdateDownloadPolicy::Never,
        ] {
            assert_eq!(next_check_delay(UpdateChannel::Stable, policy), None);
        }
        for channel in [UpdateChannel::Stable, UpdateChannel::Nightly] {
            assert_eq!(
                next_check_delay(channel, UpdateDownloadPolicy::AutoInstall),
                Some(AUTO_CHECK_INTERVAL)
            );
            assert_eq!(next_check_delay(channel, UpdateDownloadPolicy::Never), None);
        }
    }

    #[gpui::test]
    fn changing_policy_during_download_uses_the_new_policy_when_ready(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            schedule_startup_check(cx);
            let session = RecordingSession::init(cx);
            session.update(cx, |session, _| {
                session.phase = crate::session::Phase::Recording { paused: false }
            });
            for policy in [UpdateDownloadPolicy::Never, UpdateDownloadPolicy::Auto] {
                update_download_policy_changed(UpdateDownloadPolicy::AutoInstall, cx);
                let version = Version::new(8, 1, 2);
                set_status(
                    UpdateStatus::Downloading {
                        version: version.clone(),
                        fraction: Some(0.5),
                    },
                    cx,
                );
                update_download_policy_changed(policy, cx);
                download_ready(version, false, cx);
                let scheduler = cx.global::<UpdateScheduler>();
                assert!(scheduler.automatic_install.is_none());
                assert_eq!(
                    matches!(
                        scheduler.restart_prompt.prompt,
                        RestartPrompt::Waiting { .. }
                    ),
                    policy == UpdateDownloadPolicy::Auto
                );
                assert_eq!(
                    quiet_failure(false, cx),
                    policy == UpdateDownloadPolicy::Never
                );
                assert!(!quiet_failure(true, cx));
            }
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn paused_recordings_and_overlapping_screenshots_block_updates(cx: &mut gpui::TestAppContext) {
        use crate::{screenshot::CaptureActivity, session::Phase};
        cx.update(|cx| {
            let session = RecordingSession::init(cx);
            for phase in [
                Phase::Starting,
                Phase::Recording { paused: false },
                Phase::Recording { paused: true },
                Phase::Stopping,
            ] {
                session.update(cx, |session, _| session.phase = phase);
                assert!(background_work_in_flight(cx));
            }
            session.update(cx, |session, _| session.phase = Phase::Idle);
            let first = CaptureActivity::begin(cx);
            let second = CaptureActivity::begin(cx);
            assert!(background_work_in_flight(cx));
            drop(second);
            assert!(background_work_in_flight(cx));
            drop(first);
            assert!(!CaptureActivity::in_flight(cx));
        });
    }

    #[gpui::test]
    fn a_recording_still_saving_after_stop_blocks_updates(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            RecordingSession::init(cx);
            let recording =
                crate::library::RecordingInProgress::begin(&directory.path().join("saving.cap"));
            assert!(!RecordingSession::recording_in_flight(cx));
            assert!(background_work_in_flight(cx));
            drop(recording);
        });
    }

    #[gpui::test]
    fn selecting_a_display_blocks_updates_before_the_overlay_opens(cx: &mut gpui::TestAppContext) {
        use crate::{main_window::TargetType, target_overlay::TargetSelect};
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            let picker = TargetSelect::init(cx);
            assert!(!crate::app_windows::capture_in_flight(cx));
            picker.update(cx, |picker, _| picker.mode = Some(TargetType::Display));
            assert!(background_work_in_flight(cx));
            picker.update(cx, |picker, _| picker.mode = None);
            assert!(!crate::app_windows::capture_in_flight(cx));
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[test]
    fn manual_checks_coalesce_while_pending_or_running() {
        let mut requests = PendingUpdateRequests::default();

        assert!(requests.request_manual(false));
        assert!(!requests.request_manual(false));

        requests.manual = false;
        assert!(!requests.request_manual(true));
        assert!(requests.request_manual(false));
    }

    #[test]
    fn channel_switch_drops_a_download_or_staged_package_and_keeps_an_install() {
        let nightly = version("0.6.1-nightly.4");
        assert!(channel_switch_drops_pending_package(
            &UpdateStatus::Downloading {
                version: nightly.clone(),
                fraction: Some(0.4),
            }
        ));
        assert!(channel_switch_drops_pending_package(&UpdateStatus::Ready {
            version: nightly.clone(),
        }));
        assert!(!channel_switch_drops_pending_package(
            &UpdateStatus::Installing { version: nightly }
        ));
        assert!(!channel_switch_drops_pending_package(
            &UpdateStatus::Installed {
                version: version("0.6.1"),
                executable: PathBuf::from("/Applications/Cap.app"),
            }
        ));
        assert!(!channel_switch_drops_pending_package(&UpdateStatus::Idle));
    }

    #[test]
    fn channel_changes_coalesce_without_losing_manual_checks() {
        let mut requests = PendingUpdateRequests::default();

        assert!(requests.request_manual(false));
        requests.request_channel(UpdateChannel::Nightly);
        requests.request_channel(UpdateChannel::Stable);

        assert_eq!(
            requests,
            PendingUpdateRequests {
                manual: true,
                channel: Some(UpdateChannel::Stable),
            }
        );
    }

    #[test]
    fn recording_exports_and_uploads_remain_update_blockers_until_finished() {
        use crate::editor_export::ExportPhase;

        for phase in [
            ExportPhase::Starting,
            ExportPhase::Rendering,
            ExportPhase::Copying,
            ExportPhase::Uploading,
        ] {
            assert!(phase.is_busy());
        }

        for phase in [ExportPhase::Idle, ExportPhase::Done, ExportPhase::Failed] {
            assert!(!phase.is_busy());
        }
    }

    #[test]
    fn deb_relaunch_targets_the_installed_path_even_after_replacement() {
        assert_eq!(
            without_deleted_suffix(std::path::Path::new("/usr/bin/Cap (deleted)")),
            PathBuf::from("/usr/bin/Cap")
        );
        assert_eq!(
            without_deleted_suffix(std::path::Path::new("/usr/bin/Cap")),
            PathBuf::from("/usr/bin/Cap")
        );
    }
}
