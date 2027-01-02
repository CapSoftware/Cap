use std::time::{Duration, Instant};

use gpui::{App, WindowId};

use super::{
    AppWindows, CleanCaptureUi, Phase, RecordingSession, ScreenCaptureTarget, StartConfig,
};
use crate::{
    i18n::tr, linux_controls_gnome as gnome, linux_controls_kwin as kwin,
    linux_controls_x11 as x11, store,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Backend {
    Kwin,
    Gnome,
    Xfwm,
}

impl Backend {
    fn key(self) -> &'static str {
        match self {
            Self::Kwin => "kwin",
            Self::Gnome => "gnome",
            Self::Xfwm => "xfwm",
        }
    }

    pub(crate) fn preference(self) -> Option<bool> {
        store::store_section("linuxRecordingControls")
            .get(self.key())
            .and_then(serde_json::Value::as_bool)
    }

    pub(crate) fn remember(self, choice: Option<bool>) {
        if !store::set_store_setting(
            "linuxRecordingControls",
            self.key(),
            serde_json::json!(choice),
        ) {
            tracing::warn!("Could not save the recording controls preference");
        }
    }

    async fn available(self) -> bool {
        match self {
            Self::Kwin => kwin::available().await,
            Self::Gnome => gnome::available().await,
            Self::Xfwm => x11::available().await,
        }
    }

    async fn prepare(self, explicit: bool, target: ScreenCaptureTarget) -> anyhow::Result<Guard> {
        match self {
            Self::Kwin => kwin::prepare().await.map(Guard::Kwin),
            Self::Gnome => Ok(Guard::Gnome(
                gnome::prepare(explicit).await?,
                cap_recording::screen_capture::SeparateMonitorPaint::acquire()?,
            )),
            Self::Xfwm => {
                let area = match target {
                    ScreenCaptureTarget::Display { .. } => None,
                    ScreenCaptureTarget::Area { .. } => Some(super::linux_capture_bounds(&target)?),
                    _ => anyhow::bail!("Unsupported X11 recording target"),
                };
                x11::prepare(area).await.map(Guard::Xfwm)
            }
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Kwin => tr::main::clean_capture::kde(),
            Self::Gnome => tr::main::clean_capture::gnome(),
            Self::Xfwm => tr::main::clean_capture::xfce(),
        }
    }
}

fn desktop(wayland: bool, name: &str) -> Option<Backend> {
    if !wayland {
        return Some(Backend::Xfwm);
    }
    name.split(':').find_map(|part| {
        if part.eq_ignore_ascii_case("KDE") {
            Some(Backend::Kwin)
        } else if part.eq_ignore_ascii_case("GNOME") {
            Some(Backend::Gnome)
        } else {
            None
        }
    })
}

pub(crate) fn configured() -> Option<Backend> {
    let backend = desktop(
        cap_recording::screenshot::uses_wayland_portal(),
        &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
    )?;
    store::store_section("linuxRecordingControls")
        .contains_key(backend.key())
        .then_some(backend)
}

pub(crate) async fn offer_control_strip() -> bool {
    let wayland = cap_recording::screenshot::uses_wayland_portal();
    if wayland && !crate::linux_controls_place::wayland_has_layer_shell() {
        return false;
    }
    let Some(backend) = desktop(
        wayland,
        &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
    ) else {
        return true;
    };
    backend.preference() == Some(false) || !backend.available().await
}

pub(super) fn candidate(config: &StartConfig, wayland: bool) -> Option<Backend> {
    if !matches!(
        config.target,
        ScreenCaptureTarget::Display { .. } | ScreenCaptureTarget::Area { .. }
    ) {
        return None;
    }
    let backend = desktop(
        wayland,
        &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
    )?;
    if backend == Backend::Xfwm && super::capture_screens().len() != 1 {
        return None;
    }
    (backend.preference() != Some(false)).then_some(backend)
}

pub(super) enum Setup {
    Checking(Backend),
    Offer(Backend),
    Enabling(Backend),
    Failed,
    Login,
    Unprotected,
    Armed(Box<Guard>),
}

pub(super) enum Guard {
    Kwin(kwin::Guard),
    Gnome(
        gnome::Guard,
        cap_recording::screen_capture::SeparateMonitorPaint,
    ),
    Xfwm(x11::Guard),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Panel {
    Busy,
    Offer(Backend),
    Failed,
    Login,
    Unprotected,
}

fn lease(cx: &App) -> Option<&CleanCaptureUi> {
    cx.try_global::<AppWindows>()?
        .clean_capture
        .as_ref()
        .filter(|lease| !lease.restoring)
}

fn current(generation: u64, cx: &mut App) -> Option<&mut CleanCaptureUi> {
    cx.global_mut::<AppWindows>()
        .clean_capture
        .as_mut()
        .filter(|lease| !lease.restoring && lease.generation == generation)
}

pub(crate) fn panel(cx: &App) -> Option<Panel> {
    let lease = lease(cx)?;
    if lease.gate.started {
        return None;
    }
    Some(match lease.floating.as_ref()? {
        Setup::Offer(backend) => Panel::Offer(*backend),
        Setup::Failed => Panel::Failed,
        Setup::Login => Panel::Login,
        Setup::Unprotected => Panel::Unprotected,
        _ => Panel::Busy,
    })
}

pub(super) fn app_id(cx: &App) -> Option<String> {
    let Setup::Armed(guard) = lease(cx)?.floating.as_ref()? else {
        return None;
    };
    match **guard {
        Guard::Kwin(ref guard) => Some(guard.app_id().to_owned()),
        Guard::Gnome(ref guard, _) => Some(guard.app_id().to_owned()),
        Guard::Xfwm(_) => None,
    }
}

pub(crate) fn protected_x11(cx: &App) -> bool {
    matches!(lease(cx).and_then(|lease| lease.floating.as_ref()), Some(Setup::Armed(guard)) if matches!(**guard, Guard::Xfwm(_)))
}

pub(crate) fn begin_x11_drag(cx: &App) -> bool {
    if let Some(Setup::Armed(guard)) = lease(cx).and_then(|lease| lease.floating.as_ref())
        && let Guard::Xfwm(guard) = &**guard
    {
        guard.begin_drag();
        return true;
    }
    false
}

pub(super) fn active(cx: &App) -> bool {
    lease(cx).is_some_and(|lease| matches!(lease.floating, Some(Setup::Armed(_))))
}

pub(super) fn excluded_window(cx: &App) -> Option<WindowId> {
    active(cx).then_some(())?;
    cx.global::<AppWindows>()
        .controls
        .map(|handle| handle.window_id())
}

pub(crate) fn countdown_ready(cx: &App) -> bool {
    let Some(Setup::Armed(guard)) = lease(cx).and_then(|lease| lease.floating.as_ref()) else {
        return true;
    };
    if let Guard::Gnome(gnome, _) = &**guard {
        gnome.recording_started();
    }
    guard.state() == PanelState::Visible
}

fn blank_for_phase(
    started: bool,
    state: PanelState,
    phase: Phase,
    waiting_for_share: bool,
) -> bool {
    !started || state != PanelState::Visible || phase == Phase::Idle || waiting_for_share
}

fn waiting_for_portal(phase: Phase, choosing: bool, pause_pending: bool) -> bool {
    match phase {
        Phase::Idle => true,
        Phase::Starting => choosing,
        Phase::Recording { paused } => paused && pause_pending,
        Phase::Stopping => false,
    }
}

pub(crate) fn leave_share_dialog_clear(cx: &App) -> bool {
    let Some(visible) = cx
        .try_global::<AppWindows>()
        .and_then(|windows| windows.visible_capture.as_ref())
    else {
        return false;
    };
    // A layer-shell overlay can cover the desktop's Share and Cancel buttons.
    if visible.desktop != crate::linux_controls_place::Desktop::LayerShell
        || visible.place.screen() != &visible.display.id()
    {
        return false;
    }
    let recording = RecordingSession::global(cx);
    let session = recording.read(cx);
    waiting_for_portal(
        session.phase,
        session.awaiting_share_choice(),
        session.pause_pending(),
    )
}

pub(crate) fn blank_window(cx: &App) -> bool {
    if leave_share_dialog_clear(cx) {
        return true;
    }
    let Some(lease) = lease(cx) else { return false };
    let Some(Setup::Armed(guard)) = lease.floating.as_ref() else {
        return false;
    };
    let recording = RecordingSession::global(cx);
    let session = recording.read(cx);
    blank_for_phase(
        lease.gate.started,
        guard.state(),
        session.phase,
        lease.wayland && session.awaiting_share_choice(),
    )
}

pub(super) fn finish(cx: &mut App) {
    if excluded_window(cx).is_some()
        && let Some(window) = cx.global_mut::<AppWindows>().controls.take()
    {
        let _ = window.update(cx, |_, window, _| window.remove_window());
        crate::overlay_backdrop::exclude_controls_from_grabs(None);
    }
    if let Some(lease) = cx.global_mut::<AppWindows>().clean_capture.as_mut() {
        lease.floating = None;
    }
}

pub(super) fn check(backend: Backend, generation: u64, cx: &mut App) {
    let checking = gpui_tokio::Tokio::spawn(cx, async move {
        tokio::time::timeout(Duration::from_secs(2), backend.available())
            .await
            .unwrap_or(false)
    });
    cx.spawn(async move |cx| {
        let available = checking.await.unwrap_or(false);
        cx.update(|cx| {
            let Some(lease) = current(generation, cx) else {
                return;
            };
            if !matches!(lease.floating, Some(Setup::Checking(id)) if id == backend) {
                return;
            }
            if !available {
                use_fallback(cx);
            } else if backend.preference() == Some(true) {
                enable_for(backend, generation, false, cx);
            } else {
                lease.floating = Some(Setup::Offer(backend));
                super::notify_clean_capture_preflight(cx);
            }
        });
    })
    .detach();
}

pub(crate) fn use_fallback(cx: &mut App) {
    let Some(lease) = lease(cx) else { return };
    let (generation, wayland) = (lease.generation, lease.wayland);
    match lease.floating {
        Some(Setup::Offer(backend)) => backend.remember(Some(false)),
        Some(Setup::Checking(_) | Setup::Failed | Setup::Login) => {}
        _ => return,
    }
    finish(cx);
    if let Err(error) = crate::hotkeys::reserve_clean_capture_stop(generation, wayland, cx) {
        super::cancel_clean_capture(cx);
        super::report_clean_capture_error(error, cx);
    } else {
        super::notify_clean_capture_preflight(cx);
    }
}

pub(crate) fn enable(cx: &mut App) {
    let Some(lease) = lease(cx) else { return };
    if let Some(Setup::Offer(backend)) = lease.floating {
        enable_for(backend, lease.generation, true, cx);
    }
}

fn enable_for(backend: Backend, generation: u64, explicit: bool, cx: &mut App) {
    let Some(lease) = current(generation, cx) else {
        return;
    };
    let Some(target) = lease.config.as_ref().map(|config| config.target.clone()) else {
        preflight_failed(generation, cx);
        return;
    };
    lease.floating = Some(Setup::Enabling(backend));
    super::notify_clean_capture_preflight(cx);
    let prepare = gpui_tokio::Tokio::spawn(cx, async move {
        tokio::time::timeout(Duration::from_secs(8), backend.prepare(explicit, target)).await?
    });
    cx.spawn(async move |cx| {
        let result = prepare
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result);
        cx.update(|cx| {
            let Some(lease) = current(generation, cx) else {
                return;
            };
            if !matches!(lease.floating, Some(Setup::Enabling(id)) if id == backend) {
                return;
            }
            match result {
                Ok(guard) => {
                    let config = lease.config.clone();
                    lease.floating = Some(Setup::Armed(Box::new(guard)));
                    if let Some(config) = config {
                        super::open_controls(&config, RecordingSession::global(cx), cx);
                    }
                    if backend == Backend::Xfwm
                        && let Err(error) = attach_x11(cx)
                    {
                        tracing::warn!(%error, "Could not attach X11 recording controls");
                        preflight_failed(generation, cx);
                        return;
                    }
                    watch(backend, generation, cx);
                }
                Err(error) => {
                    tracing::warn!(%error, "Could not enable floating recording controls");
                    if error.is::<gnome::LoginRequired>() {
                        backend.remember(Some(true));
                        lease.floating = Some(Setup::Login);
                    } else {
                        backend.remember(None);
                        lease.floating = Some(Setup::Failed);
                    }
                    super::notify_clean_capture_preflight(cx);
                }
            }
        });
    })
    .detach();
}

fn attach_x11(cx: &mut App) -> anyhow::Result<()> {
    let panel = cx
        .global::<AppWindows>()
        .controls
        .and_then(|handle| {
            handle
                .update(cx, |_, window, _| crate::platform::x11_window_id(window))
                .ok()
                .flatten()
        })
        .ok_or_else(|| anyhow::anyhow!("Missing X11 controls window"))?;
    if let Some(Setup::Armed(guard)) = lease(cx).and_then(|lease| lease.floating.as_ref())
        && let Guard::Xfwm(guard) = &**guard
    {
        return guard.attach(panel);
    }
    anyhow::bail!("X11 recording controls expired")
}

fn preflight_failed(generation: u64, cx: &mut App) {
    finish(cx);
    if let Some(lease) = current(generation, cx) {
        lease.floating = Some(Setup::Failed);
    }
    super::notify_clean_capture_preflight(cx);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelState {
    Waiting,
    FilterAttached,
    Visible,
    Lost,
}

impl PanelState {
    fn ready(self, recording: bool) -> bool {
        self == Self::Visible || (self == Self::FilterAttached && !recording)
    }
}

impl Guard {
    fn state(&self) -> PanelState {
        match self {
            Self::Kwin(guard) => match guard.status() {
                kwin::Status::Waiting => PanelState::Waiting,
                kwin::Status::Ready => PanelState::Visible,
                kwin::Status::Lost => PanelState::Lost,
            },
            Self::Gnome(guard, _paint) => match guard.status() {
                gnome::Status::Waiting => PanelState::Waiting,
                gnome::Status::Ready => PanelState::FilterAttached,
                gnome::Status::Visible => PanelState::Visible,
                gnome::Status::Lost => PanelState::Lost,
            },
            Self::Xfwm(guard) => match guard.status() {
                x11::Status::Waiting => PanelState::Waiting,
                x11::Status::Ready => PanelState::FilterAttached,
                x11::Status::Visible => PanelState::Visible,
                x11::Status::Lost => PanelState::Lost,
            },
        }
    }
}

fn watch(backend: Backend, generation: u64, cx: &mut App) {
    let mut waiting = Instant::now();
    let mut revealed = false;
    cx.spawn(async move |cx| {
        loop {
            let keep = cx.update(|cx| {
                let Some(lease) = lease(cx).filter(|lease| lease.generation == generation) else {
                    return false;
                };
                let Some(Setup::Armed(guard)) = &lease.floating else {
                    return false;
                };
                let controls = cx.global::<AppWindows>().controls;
                let state = if controls.is_some_and(|handle| handle.read(cx).is_ok()) {
                    guard.state()
                } else {
                    PanelState::Lost
                };
                let recording = matches!(
                    RecordingSession::global(cx).read(cx).phase,
                    Phase::Recording { .. }
                );
                if recording && let Guard::Gnome(gnome, _) = &**guard {
                    gnome.recording_started();
                }
                if state.ready(recording) {
                    waiting = Instant::now();
                } else if state != PanelState::Lost && waiting.elapsed() < Duration::from_secs(4) {
                    return true;
                } else {
                    let started = lease.gate.started;
                    let session = RecordingSession::global(cx);
                    tracing::warn!("Recording controls lost contact with the desktop");
                    if !started {
                        preflight_failed(generation, cx);
                    } else if session.read(cx).phase == Phase::Idle {
                        super::cancel_clean_capture(cx);
                    } else if session.read(cx).phase != Phase::Stopping {
                        session.update(cx, |session, cx| {
                            session.stop(cx);
                            session.error = Some(tr::main::clean_capture::lost().into());
                        });
                    }
                    return false;
                }
                if !lease.gate.started {
                    if backend.preference() != Some(true) {
                        backend.remember(Some(true));
                    }
                    let Some(lease) = current(generation, cx) else {
                        return false;
                    };
                    lease.gate.started = true;
                    if let Some(handle) = cx.global::<AppWindows>().controls {
                        let _ = handle.update(cx, |_, _, cx| cx.notify());
                    }
                    super::start_clean_capture(cx);
                    return true;
                }
                if !revealed
                    && recording
                    && state == PanelState::Visible
                    && let Some(handle) = controls
                {
                    revealed = true;
                    let _ = handle.update(cx, |_, _, cx| cx.notify());
                }
                true
            });
            if !keep {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_uses_the_session_desktop_not_a_fallback_x11_server() {
        assert_eq!(desktop(true, "ubuntu:GNOME"), Some(Backend::Gnome));
        assert_eq!(desktop(true, "KDE"), Some(Backend::Kwin));
        assert_eq!(desktop(true, "GNOME-Classic"), None);
        assert_eq!(desktop(true, "sway"), None);
        assert_eq!(desktop(false, "KDE"), Some(Backend::Xfwm));
    }

    #[test]
    fn the_portal_has_the_screen_until_a_share_or_resume_finishes() {
        assert!(waiting_for_portal(Phase::Idle, false, false));
        assert!(waiting_for_portal(Phase::Starting, true, false));
        assert!(!waiting_for_portal(Phase::Starting, false, false));
        let paused = Phase::Recording { paused: true };
        let recording = Phase::Recording { paused: false };
        assert!(!waiting_for_portal(recording, false, true));
        assert!(!waiting_for_portal(paused, false, false));
        assert!(waiting_for_portal(paused, false, true));
        assert!(!waiting_for_portal(recording, false, false));
    }

    #[test]
    fn the_countdown_uses_the_same_protected_bar_as_recording() {
        for phase in [Phase::Starting, Phase::Recording { paused: false }] {
            assert!(!blank_for_phase(true, PanelState::Visible, phase, false));
            assert!(blank_for_phase(false, PanelState::Visible, phase, false));
            for state in [
                PanelState::FilterAttached,
                PanelState::Waiting,
                PanelState::Lost,
            ] {
                assert!(blank_for_phase(true, state, phase, false));
            }
        }
        assert!(blank_for_phase(
            true,
            PanelState::Visible,
            Phase::Idle,
            false
        ));
        assert!(blank_for_phase(
            true,
            PanelState::Visible,
            Phase::Starting,
            true
        ));
    }

    #[test]
    fn a_filter_can_start_blank_but_must_prove_separate_paints_before_revealing_controls() {
        assert!(PanelState::FilterAttached.ready(false));
        assert!(!PanelState::FilterAttached.ready(true));
        for recording in [false, true] {
            assert!(!PanelState::Waiting.ready(recording));
            assert!(!PanelState::Lost.ready(recording));
            assert!(PanelState::Visible.ready(recording));
        }
    }
}
