//! Logout, shutdown and `kill`. macOS asks Cap to quit when the session ends,
//! and Cap stops and saves a running recording before it does. On Linux the
//! same request arrives as SIGTERM, or as logind's `PrepareForShutdown`; both
//! take the same quit path, and a shutdown waits for it while a recording
//! runs. At logout the compositor usually goes first, which ends gpui's event
//! loop at once, so a recording still running then is stopped and its files
//! finished before the process ends.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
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
/// How long a session end waits for the recording to stop and its files to
/// finish, counted from the signal. Past it Cap quits and keeps the files for
/// recovery. systemd sends SIGKILL 90 seconds after SIGTERM by default.
pub(crate) const SESSION_END_STOP_TIMEOUT: Duration = Duration::from_secs(45);

static CAPTURE_STOPS: AtomicUsize = AtomicUsize::new(0);
static FINISHING_FOR_EXIT: AtomicBool = AtomicBool::new(false);
static SESSION_ENDING: OnceLock<Instant> = OnceLock::new();
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

enum Ending {
    Terminate(tokio::sync::oneshot::Sender<()>),
    Shutdown,
}

pub fn install(cx: &mut App) {
    gpui_tokio::Tokio::spawn(cx, async {
        let _ = RUNTIME.set(tokio::runtime::Handle::current());
    })
    .detach();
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
                    SESSION_ENDING.get_or_init(Instant::now);
                    tracing::info!("SIGTERM received");
                    menus::quit(menus::QuitSource::SessionEnd, cx);
                }
                Ending::Shutdown => {
                    SESSION_ENDING.get_or_init(Instant::now);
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

/// Runs a capture stop on a tokio task of its own and counts it until its
/// files are finished, so the app does not end under it. gpui cancels a
/// `Tokio::spawn` task when the gpui task awaiting it is dropped, and the
/// display connection ending at logout drops those, which would cut the stop
/// off before the files are finished.
pub(crate) fn track_capture_stop(stop: CaptureStopFuture) -> CaptureStopFuture {
    struct Tracked;
    impl Drop for Tracked {
        fn drop(&mut self) {
            CAPTURE_STOPS.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let Some(runtime) = RUNTIME.get() else {
        return stop;
    };
    CAPTURE_STOPS.fetch_add(1, Ordering::AcqRel);
    let tracked = Tracked;
    let (done, stopped) = tokio::sync::oneshot::channel();
    drop(runtime.spawn(async move {
        let result = stop.await;
        match &result.1 {
            Ok(dir) => {
                tracing::info!(stopped = result.0, dir = %dir.display(), "capture stop finished")
            }
            Err(error) => {
                tracing::warn!(stopped = result.0, %error, "capture stop ended with an error")
            }
        }
        drop(tracked);
        let _ = done.send(result);
    }));
    Box::pin(async move {
        stopped.await.unwrap_or_else(|_| {
            (
                false,
                Err(anyhow::anyhow!(
                    "the capture stop task ended without a result"
                )),
            )
        })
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
    let deadline = *SESSION_ENDING.get_or_init(|| started) + SESSION_END_STOP_TIMEOUT;
    while CAPTURE_STOPS.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let finished = CAPTURE_STOPS.load(Ordering::Acquire) == 0;
    let waited_ms = started.elapsed().as_millis() as u64;
    if finished {
        tracing::info!(waited_ms, "recording files finished before exit");
    } else {
        tracing::warn!(
            waited_ms,
            "recording files not finished in time; kept for recovery"
        );
    }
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_capture_stop_runs_to_the_end_even_when_its_waiter_is_dropped() {
        let _ = RUNTIME.set(tokio::runtime::Handle::current());
        let before = CAPTURE_STOPS.load(Ordering::Acquire);

        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let waiter = track_capture_stop(Box::pin(async move {
            let _ = finished.await;
            (true, Ok(PathBuf::from("done")))
        }));
        assert_eq!(CAPTURE_STOPS.load(Ordering::Acquire), before + 1);
        finish.send(()).unwrap();
        let (stopped, result) = waiter.await;
        assert!(stopped);
        assert_eq!(result.unwrap(), PathBuf::from("done"));
        assert_eq!(CAPTURE_STOPS.load(Ordering::Acquire), before);

        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let (wrote, written) = tokio::sync::oneshot::channel::<()>();
        let waiter = track_capture_stop(Box::pin(async move {
            let _ = finished.await;
            let _ = wrote.send(());
            (true, Ok(PathBuf::from("done")))
        }));
        drop(waiter);
        assert_eq!(
            CAPTURE_STOPS.load(Ordering::Acquire),
            before + 1,
            "a dropped waiter leaves the stop running"
        );
        finish.send(()).unwrap();
        written
            .await
            .expect("the stop finished after its waiter was dropped");
        let deadline = Instant::now() + Duration::from_secs(5);
        while CAPTURE_STOPS.load(Ordering::Acquire) != before && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(CAPTURE_STOPS.load(Ordering::Acquire), before);
    }
}
