//! Logout, shutdown and `kill`. macOS asks Cap to quit when the session ends,
//! and Cap stops and saves a running recording before it does. On Linux the
//! same request arrives as SIGTERM, or as logind's `PrepareForShutdown`; both
//! take the same quit path, and a shutdown waits for it while a recording
//! runs. At logout the compositor usually goes first, which ends gpui's event
//! loop at once, so a recording still running then is stopped and its files
//! finished before the process ends.

use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use ashpd::zbus::{self, zvariant::OwnedFd};
use futures_util::StreamExt;
use gpui::{App, AppContext as _};

use crate::{
    menus,
    recording::CaptureStopFuture,
    session::{Phase, RecordingSession},
};

/// How long a SIGTERM waits for the app to take it. A hung app ends the way
/// it did before Cap handled the signal.
const UNANSWERED_TERMINATE: Duration = Duration::from_secs(3);
/// systemd gives a stopping scope 90 seconds before SIGKILL.
const EXIT_STOP_TIMEOUT: Duration = Duration::from_secs(60);

static CAPTURE_STOPS: AtomicUsize = AtomicUsize::new(0);
static FINISHING_FOR_EXIT: AtomicBool = AtomicBool::new(false);

enum Ending {
    Terminate(tokio::sync::oneshot::Sender<()>),
    Shutdown,
}

pub fn install(cx: &mut App) {
    let (endings, received) = flume::unbounded();
    let terminate = endings.clone();
    gpui_tokio::Tokio::spawn(cx, async move {
        if let Err(error) = forward_terminate(terminate).await {
            tracing::warn!(%error, "SIGTERM is not handled");
        }
    })
    .detach();

    let session = RecordingSession::global(cx);
    let (recording, recording_changes) = flume::unbounded();
    let mut held = session.read(cx).phase != Phase::Idle;
    let _ = recording.send(held);
    cx.observe(&session, move |session, cx| {
        let wanted = session.read(cx).phase != Phase::Idle;
        if wanted != held {
            held = wanted;
            let _ = recording.send(wanted);
        }
    })
    .detach();
    gpui_tokio::Tokio::spawn(cx, async move {
        if let Err(error) = watch_logind(endings, recording_changes).await {
            tracing::info!(%error, "no shutdown notifications from logind");
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        while let Ok(ending) = received.recv_async().await {
            cx.update(|cx| match ending {
                Ending::Terminate(taken) => {
                    let _ = taken.send(());
                    tracing::info!("SIGTERM received");
                    menus::quit(menus::QuitSource::SessionEnd, cx);
                }
                Ending::Shutdown => {
                    tracing::info!("system shutting down");
                    menus::quit(menus::QuitSource::SessionEnd, cx);
                }
            });
        }
    })
    .detach();

    cx.on_app_quit(|cx| {
        finish_recording_before_exit(cx);
        async {}
    })
    .detach();
}

/// Counts a capture stop until its files are finished, so the app does not
/// end under it.
pub(crate) fn track_capture_stop(stop: CaptureStopFuture) -> CaptureStopFuture {
    struct Tracked;
    impl Drop for Tracked {
        fn drop(&mut self) {
            CAPTURE_STOPS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    CAPTURE_STOPS.fetch_add(1, Ordering::AcqRel);
    let tracked = Tracked;
    Box::pin(async move {
        let stopped = stop.await;
        drop(tracked);
        stopped
    })
}

fn finish_recording_before_exit(cx: &mut App) {
    let session = RecordingSession::global(cx);
    let phase = session.read(cx).phase;
    if phase == Phase::Idle && CAPTURE_STOPS.load(Ordering::Acquire) == 0 {
        return;
    }
    FINISHING_FOR_EXIT.store(true, Ordering::Release);
    if matches!(phase, Phase::Recording { .. }) {
        tracing::warn!("the app is ending during a recording; stopping it first");
        session.update(cx, |session, cx| session.stop(cx));
    }
    let started = Instant::now();
    while CAPTURE_STOPS.load(Ordering::Acquire) > 0 && started.elapsed() < EXIT_STOP_TIMEOUT {
        std::thread::sleep(Duration::from_millis(20));
    }
    tracing::info!(
        finished = CAPTURE_STOPS.load(Ordering::Acquire) == 0,
        waited_ms = started.elapsed().as_millis() as u64,
        "recording files finished before exit"
    );
}

async fn forward_terminate(endings: flume::Sender<Ending>) -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    while terminate.recv().await.is_some() {
        if FINISHING_FOR_EXIT.load(Ordering::Acquire) {
            tracing::info!("SIGTERM while finishing a recording; finishing first");
            continue;
        }
        let (taken, answer) = tokio::sync::oneshot::channel();
        if endings.send(Ending::Terminate(taken)).is_err() {
            continue;
        }
        if tokio::time::timeout(UNANSWERED_TERMINATE, answer)
            .await
            .is_err()
            && !FINISHING_FOR_EXIT.load(Ordering::Acquire)
        {
            tracing::warn!("the app did not take SIGTERM; ending it");
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                libc::raise(libc::SIGTERM);
            }
        }
    }
    Ok(())
}

async fn watch_logind(
    endings: flume::Sender<Ending>,
    recording: flume::Receiver<bool>,
) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    let manager = zbus::Proxy::new(
        &connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let mut signals = manager.receive_signal("PrepareForShutdown").await?;
    tokio::spawn(async move {
        while let Some(signal) = signals.next().await {
            if matches!(signal.body().deserialize::<bool>(), Ok(true))
                && endings.send(Ending::Shutdown).is_err()
            {
                break;
            }
        }
    });

    let mut delay: Option<OwnedFd> = None;
    while let Ok(wanted) = recording.recv_async().await {
        if !wanted {
            if delay.take().is_some() {
                tracing::info!("released the shutdown delay");
            }
            continue;
        }
        if delay.is_none() {
            delay = match manager
                .call::<_, _, OwnedFd>(
                    "Inhibit",
                    &("shutdown", "Cap", "Cap is saving a recording", "delay"),
                )
                .await
            {
                Ok(fd) => {
                    tracing::info!("delaying shutdown while recording");
                    Some(fd)
                }
                Err(error) => {
                    tracing::warn!(%error, "could not delay shutdown while recording");
                    None
                }
            };
        }
    }
    Ok(())
}
