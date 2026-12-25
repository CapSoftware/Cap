use std::time::Duration;

#[cfg(target_os = "macos")]
use gpui::App;
use tokio::signal::unix::{SignalKind, signal};

#[cfg(target_os = "macos")]
use crate::menus;

pub(crate) const UNANSWERED_SIGNAL: Duration = Duration::from_secs(3);

pub(crate) fn is_ignored(raw: libc::c_int) -> bool {
    let mut action = std::mem::MaybeUninit::<libc::sigaction>::zeroed();
    if unsafe { libc::sigaction(raw, std::ptr::null(), action.as_mut_ptr()) } != 0 {
        return false;
    }
    let action = unsafe { action.assume_init() };
    (action.sa_flags & libc::SA_SIGINFO) == 0 && action.sa_sigaction == libc::SIG_IGN
}

pub(crate) async fn deliver<T>(
    sender: &flume::Sender<T>,
    make_request: impl FnOnce(tokio::sync::oneshot::Sender<()>) -> T,
    timeout: Duration,
    is_finishing: impl Fn() -> bool,
) -> bool {
    let (taken, answer) = tokio::sync::oneshot::channel();
    if sender.send(make_request(taken)).is_err() {
        return is_finishing();
    }
    matches!(tokio::time::timeout(timeout, answer).await, Ok(Ok(()))) || is_finishing()
}

pub(crate) async fn forward<T>(
    raw: libc::c_int,
    name: &'static str,
    sender: flume::Sender<T>,
    make_request: impl Fn(tokio::sync::oneshot::Sender<()>) -> T,
    is_finishing: impl Fn() -> bool,
) {
    let mut signals = match signal(SignalKind::from_raw(raw)) {
        Ok(signals) => signals,
        Err(error) => {
            tracing::warn!(%error, "{name} is not handled");
            return;
        }
    };
    while signals.recv().await.is_some() {
        if is_finishing() {
            tracing::info!("{name} while finishing a recording; finishing first");
            continue;
        }
        if !deliver(&sender, &make_request, UNANSWERED_SIGNAL, &is_finishing).await {
            tracing::warn!("the app did not take {name}; ending it");
            unsafe {
                libc::signal(raw, libc::SIG_DFL);
                libc::raise(raw);
            }
            return;
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn install_macos(cx: &mut App) {
    let (sender, requests) = flume::unbounded();

    let terminate = sender.clone();
    gpui_tokio::Tokio::spawn(cx, async move {
        forward(
            libc::SIGTERM,
            "SIGTERM",
            terminate,
            |taken| (menus::QuitSource::SigTerm, taken),
            || false,
        )
        .await;
    })
    .detach();

    if is_ignored(libc::SIGHUP) {
        tracing::info!("SIGHUP is ignored at launch; leaving it ignored");
    } else {
        gpui_tokio::Tokio::spawn(cx, async move {
            forward(
                libc::SIGHUP,
                "SIGHUP",
                sender,
                |taken| (menus::QuitSource::SigHup, taken),
                || false,
            )
            .await;
        })
        .detach();
    }

    cx.spawn(async move |cx| {
        while let Ok((source, taken)) = requests.recv_async().await {
            cx.update(|cx| {
                let _ = taken.send(());
                menus::quit(source, cx);
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn deliver_returns_true_when_acknowledged() {
        let (sender, receiver) = flume::unbounded();
        let responder = tokio::spawn(async move {
            let taken: tokio::sync::oneshot::Sender<()> = receiver.recv_async().await.unwrap();
            taken.send(()).unwrap();
        });
        assert!(deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || false).await);
        responder.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_returns_false_when_acknowledgement_is_dropped() {
        let (sender, receiver) = flume::unbounded();
        let dropper = tokio::spawn(async move {
            let taken: tokio::sync::oneshot::Sender<()> = receiver.recv_async().await.unwrap();
            drop(taken);
        });
        assert!(!deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || false).await);
        dropper.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_returns_false_after_timeout() {
        let (sender, _receiver) = flume::unbounded();
        assert!(!deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || false).await);
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_returns_false_when_receiver_is_closed() {
        let (sender, receiver) = flume::unbounded();
        drop(receiver);
        assert!(!deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || false).await);
    }

    #[tokio::test(start_paused = true)]
    async fn deliver_returns_true_while_finishing_for_exit() {
        let (sender, receiver) = flume::unbounded();
        drop(receiver);
        assert!(deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || true).await);

        let (sender, _receiver) = flume::unbounded();
        assert!(deliver(&sender, |taken| taken, UNANSWERED_SIGNAL, || true).await);
    }
}
