//! Auto-Scroll's scrolling on Wayland, through the RemoteDesktop portal.
//! GNOME and KDE offer it; wlroots desktops do not. Each Auto-Scroll press
//! opens one session, which the person approves in the desktop's own dialog
//! and which is never kept (`PersistMode::DoNot`). It ends as soon as
//! Auto-Scroll stops, so nothing is posted after that.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Duration;

use ashpd::desktop::PersistMode;
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop};

const UNKNOWN: u8 = 0;
const ASKING: u8 = 1;
const OFFERED: u8 = 2;
const ABSENT: u8 = 3;

/// Whether the desktop's portal offers a pointer to send wheel clicks with.
static POINTER: AtomicU8 = AtomicU8::new(UNKNOWN);
/// Bumped by every `begin` and `end`: a session that finishes opening after
/// its Auto-Scroll has stopped closes at once.
static GENERATION: AtomicU64 = AtomicU64::new(0);
static ACTIVE: Mutex<Option<flume::Sender<Command>>> = Mutex::new(None);
/// Set while a session waits for the person's answer; dropping it closes the
/// session and so the desktop's dialog.
static PENDING: Mutex<Option<flume::Sender<()>>> = Mutex::new(None);

const SCROLL_ANSWER: Duration = Duration::from_millis(500);

enum Command {
    Scroll(f64, flume::Sender<bool>),
}

/// False until `probe` has heard from the portal.
pub(crate) fn pointer_offered() -> bool {
    POINTER.load(Ordering::Acquire) == OFFERED
}

/// Asks the portal once per run which devices it offers.
pub(crate) fn probe(runtime: &tokio::runtime::Handle) {
    if POINTER
        .compare_exchange(UNKNOWN, ASKING, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    runtime.spawn(async {
        let offered = async {
            let proxy = RemoteDesktop::new().await?;
            proxy.available_device_types().await
        }
        .await;
        let offered = match offered {
            Ok(types) => types.contains(DeviceType::Pointer),
            Err(error) => {
                tracing::info!(%error, "no RemoteDesktop portal for Auto-Scroll");
                false
            }
        };
        tracing::info!(offered, "RemoteDesktop pointer for Auto-Scroll");
        POINTER.store(if offered { OFFERED } else { ABSENT }, Ordering::Release);
    });
}

/// Opens a session and asks the person, with `parent` as the dialog's
/// parent. The receiver answers whether wheel clicks may now be sent.
pub(crate) fn begin(
    runtime: &tokio::runtime::Handle,
    parent: Option<wayland_client::protocol::wl_surface::WlSurface>,
) -> flume::Receiver<bool> {
    end();
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
    let (answer, answered) = flume::bounded(1);
    let (cancel, cancelled) = flume::bounded::<()>(1);
    if let Ok(mut pending) = PENDING.lock() {
        *pending = Some(cancel);
    }
    runtime.spawn(async move {
        let opened = async {
            let proxy = RemoteDesktop::new().await?;
            let session = proxy.create_session().await?;
            proxy
                .select_devices(&session, DeviceType::Pointer.into(), None, PersistMode::DoNot)
                .await?;
            let identifier = match parent {
                Some(surface) => {
                    use wayland_client::Proxy as _;
                    if surface.is_alive() {
                        ashpd::WindowIdentifier::from_wayland(&surface).await
                    } else {
                        None
                    }
                }
                None => None,
            };
            // Auto-Scroll stopping while the dialog is up closes the session,
            // and with it the dialog.
            let started = match futures_util::future::select(
                std::pin::pin!(proxy.start(&session, identifier.as_ref())),
                std::pin::pin!(cancelled.recv_async()),
            )
            .await
            {
                futures_util::future::Either::Left((started, _)) => Some(started),
                futures_util::future::Either::Right(_) => None,
            };
            let allowed = match started {
                Some(started) => started?
                    .response()
                    .map(|devices| devices.devices().contains(DeviceType::Pointer))
                    .unwrap_or(false),
                None => false,
            };
            ashpd::Result::Ok((proxy, session, allowed))
        }
        .await;
        let (proxy, session) = match opened {
            Ok((proxy, session, true)) if GENERATION.load(Ordering::Acquire) == generation => {
                (proxy, session)
            }
            Ok((_, session, _)) => {
                tracing::info!("Auto-Scroll was not allowed");
                let _ = session.close().await;
                let _ = answer.send(false);
                return;
            }
            Err(error) => {
                tracing::info!(%error, "Auto-Scroll could not open a RemoteDesktop session");
                let _ = answer.send(false);
                return;
            }
        };
        let (commands, received) = flume::unbounded();
        let installed = ACTIVE
            .lock()
            .map(|mut active| {
                let current = GENERATION.load(Ordering::Acquire) == generation;
                if current {
                    *active = Some(commands);
                }
                current
            })
            .unwrap_or(false);
        if !installed {
            let _ = session.close().await;
            let _ = answer.send(false);
            return;
        }
        if let Ok(mut pending) = PENDING.lock() {
            pending.take();
        }
        tracing::info!("Auto-Scroll RemoteDesktop session started");
        let _ = answer.send(true);
        while let Ok(command) = received.recv_async().await {
            match command {
                Command::Scroll(points, done) => {
                    // The motion, then its end: one call carrying both is the
                    // end alone to GTK.
                    let sent = async {
                        proxy
                            .notify_pointer_axis(&session, 0., points, false)
                            .await?;
                        proxy.notify_pointer_axis(&session, 0., 0., true).await
                    }
                    .await
                        .inspect_err(|error| {
                            tracing::info!(%error, "Auto-Scroll wheel click not sent")
                        })
                        .is_ok();
                    let _ = done.send(sent);
                }
            }
        }
        let _ = session.close().await;
        tracing::info!("Auto-Scroll RemoteDesktop session closed");
    });
    answered
}

/// Scrolls `points` down (positive) or up where the pointer is, as one smooth
/// scroll: desktops size a discrete wheel step very differently (KWin moves a
/// page a few pixels for one). False when no session is open or the desktop
/// did not take it.
pub(crate) fn scroll(points: f64) -> bool {
    let Some(commands) = ACTIVE
        .lock()
        .ok()
        .and_then(|active| active.as_ref().cloned())
    else {
        return false;
    };
    let (done, sent) = flume::bounded(1);
    commands.send(Command::Scroll(points, done)).is_ok()
        && sent.recv_timeout(SCROLL_ANSWER).unwrap_or(false)
}

/// Closes the session, or the dialog still waiting for an answer.
pub(crate) fn end() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    if let Ok(mut pending) = PENDING.lock() {
        pending.take();
    }
    if let Ok(mut active) = ACTIVE.lock() {
        active.take();
    }
}

pub(crate) fn active() -> bool {
    ACTIVE.lock().is_ok_and(|active| active.is_some())
}
