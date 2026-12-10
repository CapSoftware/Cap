use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use gpui::App;

use crate::session::{RecordingConfirmationTicket, RecordingSession};

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

struct Pending {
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

#[derive(Debug)]
pub(super) struct Request {
    cancelled: flume::Receiver<()>,
}

impl PartialEq for Request {
    fn eq(&self, other: &Self) -> bool {
        self.cancelled.same_channel(&other.cancelled)
    }
}

impl Request {
    pub(super) fn new() -> Option<Self> {
        let received_at = Instant::now();
        let mut pending = PENDING.lock().unwrap();
        if pending.is_some() {
            return None;
        }
        let (keep_open, cancelled) = flume::bounded(1);
        *pending = Some(Pending {
            received_at,
            target: None,
            _keep_open: keep_open,
        });
        Some(Self { cancelled })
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

    pub(super) fn confirm(self, cx: &mut App) {
        let Some(ticket) = self.target(cx) else {
            return;
        };
        let session = RecordingSession::global(cx);
        cx.spawn(async move |cx| {
            let request = self;
            if !cx.update(|cx| session.read(cx).confirmation_is_current(&ticket)) {
                return;
            }
            #[cfg(target_os = "macos")]
            let approved = super::consent::confirm_stop(&ticket, cx).await;
            #[cfg(not(target_os = "macos"))]
            let approved = request.confirm_stop(cx).await;
            if approved && !request.cancelled.is_disconnected() {
                cx.update(|cx| {
                    session.update(cx, |session, cx| {
                        if session.confirmation_is_current(&ticket) {
                            session.stop(cx);
                        }
                    });
                });
            }
        })
        .detach();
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
                anyhow::ensure!(
                    crate::app_windows::link_stop_prompt_safe(cx),
                    "The Stop confirmation could appear in the recording"
                );
                let bounds = Bounds::centered(None, size(px(460.), px(240.)), cx);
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
                    crate::editor_modal::confirm_action(title, message, accept, cancel, window, cx)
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

#[cfg(any(test, not(target_os = "macos")))]
impl Request {
    async fn until_cancelled(
        &self,
        answer: impl std::future::Future<Output = bool>,
    ) -> Option<bool> {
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
        drop(second);
        assert!(Request::new().is_some());
    }
}
