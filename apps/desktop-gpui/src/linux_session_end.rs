//! Logout, shutdown and `kill`. macOS asks Cap to quit when the session ends,
//! and Cap stops and saves a running recording before it does. On Linux the
//! same request arrives as SIGTERM, or as logind's `PrepareForShutdown`; both
//! take the same quit path, and a shutdown waits for it while a recording
//! runs. When gpui's event loop ends without a quit being asked for (the
//! compositor went away), a recording still running is stopped and the app
//! waits, within the same bound, for the stop to end before it exits.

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
/// A quit the person chose, "Quit anyway" included, already gave up on the
/// stop: the exit waits only this long for one still finishing.
const CHOSEN_QUIT_STOP_WAIT: Duration = Duration::from_secs(1);

static CAPTURE_STOPS: AtomicUsize = AtomicUsize::new(0);
static FINISHING_FOR_EXIT: AtomicBool = AtomicBool::new(false);
static SESSION_ENDING: OnceLock<Instant> = OnceLock::new();
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();
static STOPS_STARTED: AtomicUsize = AtomicUsize::new(0);
static STOPS_FAILED: AtomicUsize = AtomicUsize::new(0);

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
    STOPS_STARTED.fetch_add(1, Ordering::AcqRel);
    let tracked = Tracked;
    let task = runtime.spawn(async move {
        let result = stop.await;
        match &result.1 {
            Ok(dir) => {
                tracing::info!(stopped = result.0, dir = %dir.display(), "capture stop finished")
            }
            Err(error) => {
                STOPS_FAILED.fetch_add(1, Ordering::AcqRel);
                tracing::warn!(stopped = result.0, %error, "capture stop ended with an error")
            }
        }
        drop(tracked);
        result
    });
    // A panic in the stop reaches the session's waiter as a JoinError, as it
    // did when the stop ran on the waiter's own task.
    Box::pin(async move {
        match task.await {
            Ok(result) => result,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            Err(error) => panic!("the capture stop task was cancelled: {error}"),
        }
    })
}

fn exit_deadline(session_ending: Option<Instant>, unasked: bool, now: Instant) -> Instant {
    match session_ending {
        Some(signal) => signal + SESSION_END_STOP_TIMEOUT,
        None if unasked => now + SESSION_END_STOP_TIMEOUT,
        None => now + CHOSEN_QUIT_STOP_WAIT,
    }
}

fn finish_recording_before_exit(cx: &mut App) {
    let session = RecordingSession::global(cx);
    let phase = session.read(cx).phase;
    if phase == Phase::Idle && CAPTURE_STOPS.load(Ordering::Acquire) == 0 {
        return;
    }
    // With no quit under way the event loop ended by itself: the compositor
    // went away. A quit that was asked for already ran its own stop.
    let unasked = menus::recording_start_allowed(cx);
    let started = Instant::now();
    let deadline = exit_deadline(SESSION_ENDING.get().copied(), unasked, started);
    FINISHING_FOR_EXIT.store(true, Ordering::Release);
    let started_before = STOPS_STARTED.load(Ordering::Acquire);
    let failed_before = STOPS_FAILED.load(Ordering::Acquire);
    let mut stop_not_started = false;
    if unasked && matches!(phase, Phase::Recording { .. }) {
        tracing::warn!("the app is ending during a recording; stopping it first");
        session.update(cx, |session, cx| session.stop(cx));
        stop_not_started = STOPS_STARTED.load(Ordering::Acquire) == started_before;
    }
    while CAPTURE_STOPS.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let waited_ms = started.elapsed().as_millis() as u64;
    if CAPTURE_STOPS.load(Ordering::Acquire) > 0 {
        tracing::warn!(
            waited_ms,
            "the recording stop did not end in time; files kept for recovery"
        );
    } else if STOPS_FAILED.load(Ordering::Acquire) != failed_before {
        tracing::warn!(
            waited_ms,
            "the recording stop failed; files kept for recovery"
        );
    } else if stop_not_started {
        tracing::warn!("the recording stop could not start before exit; files kept for recovery");
    } else {
        tracing::info!(waited_ms, "no recording stop left running at exit");
    }
    FINISHING_FOR_EXIT.store(false, Ordering::Release);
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
        let unanswered = endings.send(Ending::Terminate(taken)).is_err()
            || tokio::time::timeout(UNANSWERED_TERMINATE, answer)
                .await
                .is_err();
        if unanswered && !FINISHING_FOR_EXIT.load(Ordering::Acquire) {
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

    #[test]
    fn only_a_session_end_or_a_lost_display_waits_for_the_stop() {
        let now = Instant::now();
        let signal = now
            .checked_sub(Duration::from_secs(10))
            .expect("the clock supports an instant ten seconds earlier");
        assert_eq!(
            exit_deadline(Some(signal), false, now),
            signal + SESSION_END_STOP_TIMEOUT,
            "a session end keeps its bound from the signal"
        );
        assert_eq!(
            exit_deadline(None, true, now),
            now + SESSION_END_STOP_TIMEOUT,
            "the display went away with no quit asked for"
        );
        assert_eq!(
            exit_deadline(None, false, now),
            now + CHOSEN_QUIT_STOP_WAIT,
            "Quit anyway exits almost at once, as before"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_capture_stop_runs_to_the_end_and_reports_its_panic() {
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

        let waiter = track_capture_stop(Box::pin(async {
            panic!("capture stop failed");
        }));
        let joined = tokio::spawn(waiter).await;
        assert!(
            joined.is_err_and(|error| error.is_panic()),
            "a panicking stop reaches its waiter as a panic"
        );
        assert_eq!(CAPTURE_STOPS.load(Ordering::Acquire), before);
    }
}
