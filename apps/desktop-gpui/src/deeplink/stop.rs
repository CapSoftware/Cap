use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use gpui::App;

use crate::session::{RecordingConfirmationTicket, RecordingSession};

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

struct Pending {
    switch_revision: u64,
    received_at: Instant,
    target: Option<Arc<RecordingConfirmationTicket>>,
    _keep_open: flume::Sender<()>,
}

pub(super) fn observe(cx: &mut App) {
    let session = RecordingSession::global(cx);
    cx.observe(&session, |session, cx| {
        let mut pending = PENDING.lock().unwrap();
        if let Some(active) = pending.as_ref() {
            let session = session.read(cx);
            let current = match &active.target {
                Some(ticket) => session.confirmation_is_current(ticket),
                None => session.link_stop_ticket(active.received_at).is_some(),
            };
            if !current {
                *pending = None;
            }
        }
    })
    .detach();
}

pub(crate) fn invalidate() {
    let mut pending = PENDING.lock().unwrap();
    if pending
        .as_ref()
        .is_some_and(|active| active.switch_revision != crate::url_api::switch_revision())
    {
        *pending = None;
    }
}

#[derive(Debug)]
pub(super) struct Request {
    cancelled: flume::Receiver<()>,
    pub(super) switch_revision: u64,
}

impl PartialEq for Request {
    fn eq(&self, other: &Self) -> bool {
        self.cancelled.same_channel(&other.cancelled)
    }
}

impl Request {
    pub(super) fn new() -> Option<Self> {
        Self::register(crate::url_api::switch_revision(), Instant::now())
    }

    fn register(switch_revision: u64, received_at: Instant) -> Option<Self> {
        let mut pending = PENDING.lock().unwrap();
        if switch_revision != crate::url_api::switch_revision()
            || pending
                .as_ref()
                .is_some_and(|active| active.switch_revision == switch_revision)
        {
            return None;
        }
        let (keep_open, cancelled) = flume::bounded(1);
        *pending = Some(Pending {
            switch_revision,
            received_at,
            target: None,
            _keep_open: keep_open,
        });
        Some(Self {
            cancelled,
            switch_revision,
        })
    }

    pub(super) fn target(&self, cx: &App) -> Option<Arc<RecordingConfirmationTicket>> {
        let mut pending = PENDING.lock().unwrap();
        if self.cancelled.is_disconnected() {
            return None;
        }
        let active = pending.as_mut()?;
        let ticket = RecordingSession::global(cx)
            .read(cx)
            .link_stop_ticket(active.received_at)?;
        let ticket = Arc::new(ticket);
        active.target = Some(ticket.clone());
        Some(ticket)
    }
}

// Dropping the sole sender wakes the prompt. A disconnected receiver belongs to an older request.
impl Drop for Request {
    fn drop(&mut self) {
        let mut pending = PENDING.lock().unwrap();
        if !self.cancelled.is_disconnected() {
            *pending = None;
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl Request {
    pub(super) async fn ask(&self, command: &str, cx: &mut gpui::AsyncApp) -> Option<bool> {
        use crate::i18n::tr;
        self.question(
            tr::url_api::prompt::title(),
            &tr::url_api::prompt::message(command),
            tr::url_api::prompt::allow(),
            tr::url_api::prompt::deny(),
            cx,
        )
        .await
    }

    pub(super) async fn confirm_stop(&self, cx: &mut gpui::AsyncApp) -> bool {
        use crate::i18n::tr;
        self.question(
            tr::main::link_stop::title(),
            tr::main::link_stop::message(),
            tr::main::link_stop::stop(),
            tr::common::cancel(),
            cx,
        )
        .await
        .unwrap_or(false)
    }

    async fn question(
        &self,
        title: &str,
        message: &str,
        accept: &str,
        cancel: &str,
        cx: &mut gpui::AsyncApp,
    ) -> Option<bool> {
        use gpui::{AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};

        if self.cancelled.is_disconnected() {
            return None;
        }
        let handle = cx
            .update(|cx| {
                #[cfg(target_os = "linux")]
                if !crate::app_windows::link_stop_prompt_safe(cx) {
                    anyhow::bail!("The Stop confirmation could appear in the recording");
                }
                let bounds = Bounds::centered(None, size(px(460.), px(320.)), cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        titlebar: Some(gpui::TitlebarOptions {
                            title: Some(title.to_owned().into()),
                            ..Default::default()
                        }),
                        #[cfg(target_os = "linux")]
                        app_id: Some(crate::app_windows::app_id().into()),
                        // GPUI's Dialog disables the active Windows window, which may own local Stop.
                        kind: gpui::WindowKind::Normal,
                        is_resizable: false,
                        is_minimizable: false,
                        focus: true,
                        show: true,
                        ..Default::default()
                    },
                    |window, cx| {
                        cx.new(|cx| {
                            crate::theme::bind_window(window, cx);
                            Prompt
                        })
                    },
                )
            })
            .ok()?;
        let answer = cx
            .update(|cx| {
                handle.update(cx, |_, window, cx| {
                    #[cfg(windows)]
                    if let Some(native) = crate::platform::native_window(window) {
                        crate::platform::set_window_capture_hidden(&native, true);
                        crate::platform::raise_panel_native(
                            &native,
                            crate::platform::recording_controls_level(),
                        );
                    }
                    crate::editor_modal::confirm_action_cancel_filled(
                        title, message, accept, cancel, window, cx,
                    )
                })
            })
            .ok()?;
        let result = self.until_cancelled(answer).await;
        cx.update(|cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
        result
    }
}

#[cfg(target_os = "linux")]
impl Request {
    pub(super) async fn review_without_window(
        &self,
        target: &RecordingConfirmationTicket,
        cx: &mut gpui::AsyncApp,
    ) {
        use crate::url_api::{self, Gate};
        use futures_util::future::{Either, select};
        use std::time::Duration;

        if url_api::current_gate() != Gate::Run || self.cancelled.is_disconnected() {
            return;
        }
        let Some(deadline) = PENDING
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|active| active.received_at.checked_add(Duration::from_secs(60)))
        else {
            return;
        };
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return;
        };
        let Some(code) = cx.update(|cx| {
            RecordingSession::global(cx).update(cx, |session, _| {
                session.take_link_stop_code(self.switch_revision)
            })
        }) else {
            tracing::info!("No Stop code was prepared for this recording");
            return;
        };
        cx.update(|cx| crate::tray::set_link_review(true, cx));
        let executor = cx.background_executor().clone();
        let review = crate::single_instance::stop_review::review(&code, &executor);
        let timeout = executor.timer(remaining);
        let result = self
            .until_cancelled(async {
                match select(timeout, std::pin::pin!(review)).await {
                    Either::Left(_) => None,
                    Either::Right((reply, _)) => reply,
                }
            })
            .await;
        cx.update(|cx| {
            crate::tray::set_link_review(false, cx);
            let Some(reply) = result.flatten() else {
                return;
            };
            if self.cancelled.is_disconnected()
                || Instant::now() >= deadline
                || !super::link_stop_is_current(target, self.switch_revision, cx)
            {
                return;
            }
            if reply.confirmed {
                let session = RecordingSession::global(cx);
                session.update(cx, |session, cx| session.stop(cx));
                if session.read(cx).phase != crate::session::Phase::Stopping {
                    return;
                }
            }
            let _ = reply.acknowledge();
        });
    }
}

#[cfg(any(test, not(target_os = "macos")))]
impl Request {
    async fn until_cancelled<T>(&self, answer: impl std::future::Future<Output = T>) -> Option<T> {
        use futures_util::future::{Either, select};
        let cancelled = self.cancelled.recv_async();
        match select(std::pin::pin!(cancelled), std::pin::pin!(answer)).await {
            Either::Left(_) => None,
            Either::Right((answer, _)) => Some(answer),
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct Prompt;

#[cfg(not(target_os = "macos"))]
impl gpui::Render for Prompt {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::Styled as _;
        gpui::div()
            .size_full()
            .bg(crate::theme::Theme::for_window(window, cx, false).gray_1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    async fn stale_prompt_releases_the_queue_and_cannot_release_its_successor(
        cx: &mut gpui::TestAppContext,
    ) {
        let session = cx.update(|cx| {
            let session = RecordingSession::init(cx);
            observe(cx);
            session
        });
        let first = Request::new().unwrap();
        assert_eq!(
            super::super::QueuedAction::Stop(first)
                .gated_command()
                .as_deref(),
            Some("cap-desktop://action?value=\"stop_recording\"")
        );
        let first = Request::new().unwrap();
        assert!(Request::new().is_none());
        let second = {
            let (answer, answered) = flume::bounded(1);
            let waiting =
                first.until_cancelled(async move { answered.recv_async().await.unwrap() });
            let mut waiting = std::pin::pin!(waiting);
            assert!(futures_util::poll!(&mut waiting).is_pending());
            cx.update(|cx| {
                session.update(cx, |session, cx| {
                    session.phase = crate::session::Phase::Stopping;
                    cx.notify();
                })
            });
            let second = Request::new().unwrap();
            assert!(cx.update(|cx| first.target(cx)).is_none());
            assert_eq!(
                futures_util::poll!(&mut waiting),
                std::task::Poll::Ready(None)
            );
            assert!(answer.send(true).is_err());
            assert_eq!(first.until_cancelled(async { true }).await, None);
            second
        };
        drop(first);
        assert!(Request::new().is_none());
        assert_eq!(second.until_cancelled(async { true }).await, Some(true));
        let old_revision = second.switch_revision.wrapping_sub(1);
        PENDING.lock().unwrap().as_mut().unwrap().switch_revision = old_revision;
        let current = Request::new().unwrap();
        assert!(second.cancelled.is_disconnected());
        invalidate();
        drop(second);
        assert!(!current.cancelled.is_disconnected());
        assert!(Request::register(old_revision, Instant::now()).is_none());
        assert!(Request::new().is_none());
        drop(current);
        assert!(Request::register(old_revision, Instant::now()).is_none());
        let stale = Request::new().unwrap();
        PENDING.lock().unwrap().as_mut().unwrap().switch_revision = old_revision;
        invalidate();
        assert!(stale.cancelled.is_disconnected());
        assert!(Request::new().is_some());
    }
}
