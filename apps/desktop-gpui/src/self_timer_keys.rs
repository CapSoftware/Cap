//! The self-timer's Escape (cancel) and Space (capture now) on GNOME and KDE
//! Wayland, while another app has the keyboard.
//!
//! The countdown's overlays let clicks through, so a click on another app
//! gives it the keyboard, and a Wayland client sees no keys outside its own
//! surfaces. The desktop's GlobalShortcuts portal can deliver them, but GNOME
//! and KDE keep one stored set of shortcuts per app id, ask about any id not
//! in it, and drop the ids a bind leaves out. Binding Escape and Space with
//! Cap's own shortcuts would either ask again at every countdown or take both
//! keys from every app for as long as Cap runs. So the two keys live under an
//! app id of their own, [`APP_ID`], on a session-bus connection of their own:
//! the desktop asks once, at the first countdown, and the keys are bound only
//! while a countdown runs. While they are, the focused app does not get them.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use ashpd::zbus::{
    self,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};
use futures_util::StreamExt;
use gpui::App;

use crate::i18n::tr;

pub const APP_ID: &str = "so.cap.Cap.SelfTimer";
const CANCEL_ID: &str = "cap-self-timer-cancel";
const NOW_ID: &str = "cap-self-timer-now";
/// Set once the user turned the desktop's question down: never asked again.
const DECLINED_KEY: &str = "linuxSelfTimerKeysDeclined";

const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const DESKTOP_PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";

/// How long the desktop's question may stay open before Cap gives up on it.
const BIND_TIMEOUT: Duration = Duration::from_secs(60);
/// Connecting and opening a session; a desktop slower than this has no keys.
const SETUP_TIMEOUT: Duration = Duration::from_secs(5);
/// A bind answered this slowly had a dialog on screen.
const DIALOG_SHOWN_AFTER: Duration = Duration::from_millis(400);
/// Time for a closed dialog to leave the screen before the shot.
const DIALOG_SETTLE: Duration = Duration::from_millis(500);
/// The keys are let go this long after the countdown should have ended, even
/// if nothing else lets them go.
const HOLD_MARGIN: Duration = Duration::from_secs(5);

static CANCEL: AtomicBool = AtomicBool::new(false);
static NOW: AtomicBool = AtomicBool::new(false);

pub fn take_cancel() -> bool {
    CANCEL.swap(false, Ordering::AcqRel)
}

pub fn take_now() -> bool {
    NOW.swap(false, Ordering::AcqRel)
}

pub(crate) fn deliver(shortcut_id: &str) {
    match shortcut_id {
        CANCEL_ID => CANCEL.store(true, Ordering::Release),
        NOW_ID => NOW.store(true, Ordering::Release),
        _ => {}
    }
}

#[cfg(test)]
pub(crate) const SHORTCUT_IDS: [&str; 2] = [CANCEL_ID, NOW_ID];

#[derive(Clone, Copy, Debug)]
enum Bind {
    /// Connecting and opening a session: no dialog can be up yet.
    Starting,
    /// The keys were asked for: the desktop may be showing its dialog.
    Waiting(Instant),
    Answered { at: Instant, took: Duration },
    Off,
}

/// The keys for one countdown. Dropping it lets them go.
pub struct Hold {
    cancel: flume::Sender<()>,
    bind: Arc<Mutex<Bind>>,
}

impl Hold {
    /// Whether the desktop's approval dialog may be on screen, so the shot
    /// waits for it to go.
    pub fn dialog_open(&self) -> bool {
        let bind = *self.bind.lock().unwrap_or_else(|poison| poison.into_inner());
        dialog_open(bind, Instant::now())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = self.cancel.try_send(());
    }
}

/// An answered dialog keeps its settle time after the worker ends, so a
/// refused dialog still leaves the screen before the shot.
fn finished(bind: Bind) -> Bind {
    match bind {
        Bind::Starting | Bind::Waiting(_) => Bind::Off,
        answered => answered,
    }
}

fn dialog_open(bind: Bind, now: Instant) -> bool {
    match bind {
        Bind::Waiting(since) => now.saturating_duration_since(since) < BIND_TIMEOUT,
        Bind::Answered { at, took } => {
            took >= DIALOG_SHOWN_AFTER && now.saturating_duration_since(at) < DIALOG_SETTLE
        }
        Bind::Starting | Bind::Off => false,
    }
}

/// Binds the countdown's keys where the desktop can deliver them, until the
/// returned hold is dropped or `seconds` (plus a margin) have passed.
pub fn start(seconds: u32, cx: &mut App) -> Option<Hold> {
    if !cap_recording::screenshot::uses_wayland_portal()
        || !desktop_delivers_keys(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
        || declined()
    {
        return None;
    }
    CANCEL.store(false, Ordering::Release);
    NOW.store(false, Ordering::Release);
    let (cancel, cancelled) = flume::bounded(1);
    let bind = Arc::new(Mutex::new(Bind::Starting));
    let hold = Duration::from_secs(seconds as u64) + HOLD_MARGIN;
    let status = bind.clone();
    gpui_tokio::Tokio::handle(cx).spawn(async move {
        if let Err(error) = run(cancelled, status.clone(), hold).await {
            tracing::info!(%error, "self-timer keys unavailable");
        }
        let mut bind = status.lock().unwrap_or_else(|poison| poison.into_inner());
        *bind = finished(*bind);
    });
    Some(Hold { cancel, bind })
}

/// GNOME and Plasma bind a key to a portal shortcut themselves. Hyprland's
/// portal leaves that to the user's config, and Sway and niri have no
/// GlobalShortcuts portal.
fn desktop_delivers_keys(current_desktop: &str) -> bool {
    current_desktop
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("gnome") || desktop.eq_ignore_ascii_case("kde"))
}

fn declined() -> bool {
    crate::store::store_section(crate::capture_overlay::STORE)
        .get(DECLINED_KEY)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn remember_declined() {
    if !crate::store::update_store_section(crate::capture_overlay::STORE, |section| {
        section.insert(DECLINED_KEY.to_string(), true.into());
        true
    }) {
        tracing::warn!("could not save that the self-timer keys were declined");
    }
}

/// The sender part of a portal request path: `:1.42` becomes `1_42`.
fn request_sender(unique_name: &str) -> String {
    unique_name.trim_start_matches(':').replace('.', "_")
}

async fn run(
    cancelled: flume::Receiver<()>,
    bind: Arc<Mutex<Bind>>,
    hold: Duration,
) -> anyhow::Result<()> {
    let set = |value| *bind.lock().unwrap_or_else(|poison| poison.into_inner()) = value;
    // A connection of its own: the portal names a connection's app once.
    let connection = tokio::time::timeout(SETUP_TIMEOUT, zbus::Connection::session()).await??;
    if !register(&connection).await? {
        set(Bind::Off);
        return Ok(());
    }
    // Signals are taken only from the bus name that owns the portal.
    let portal = zbus::fdo::DBusProxy::new(&connection)
        .await?
        .get_name_owner(zbus::names::BusName::try_from(DESKTOP)?)
        .await?
        .to_string();
    let sender = request_sender(
        connection
            .unique_name()
            .ok_or_else(|| anyhow::anyhow!("no unique bus name"))?
            .as_str(),
    );
    let session =
        tokio::time::timeout(SETUP_TIMEOUT, create_session(&connection, &portal, &sender)).await??;
    let outcome = async {
        let mut activated = signals(&connection, &portal, SHORTCUTS, "Activated", DESKTOP_PATH).await?;
        let started = Instant::now();
        set(Bind::Waiting(started));
        let answer = tokio::select! {
            _ = cancelled.recv_async() => return Ok(()),
            answer = tokio::time::timeout(BIND_TIMEOUT, bind_keys(&connection, &portal, &sender, &session)) => answer,
        };
        let took = started.elapsed();
        set(Bind::Answered { at: Instant::now(), took });
        let (code, granted) = match answer {
            Ok(answer) => answer?,
            Err(_) => anyhow::bail!("the desktop did not answer the self-timer keys"),
        };
        if code != 0 {
            // A refusal after a dialog was up is the user's no; anything
            // quicker is the desktop failing, which may pass.
            if took >= DIALOG_SHOWN_AFTER {
                tracing::info!(code, "self-timer keys declined");
                remember_declined();
            }
            return Ok(());
        }
        tracing::info!(granted, "self-timer keys ready");
        let deadline = tokio::time::sleep(hold);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                _ = cancelled.recv_async() => return Ok(()),
                () = &mut deadline => {
                    tracing::info!("self-timer keys let go at their time limit");
                    return Ok(());
                }
                message = activated.next() => {
                    let message = message.ok_or_else(|| anyhow::anyhow!("shortcut activations ended"))??;
                    let (handle, id, _, _): (OwnedObjectPath, String, u64, HashMap<String, OwnedValue>) =
                        message.body().deserialize()?;
                    if handle == session {
                        deliver(&id);
                    }
                }
            }
        }
    }
    .await;
    let closed = tokio::time::timeout(
        Duration::from_secs(3),
        connection.call_method(
            Some(DESKTOP),
            session.as_str(),
            Some("org.freedesktop.portal.Session"),
            "Close",
            &(),
        ),
    )
    .await;
    if !matches!(closed, Ok(Ok(_))) {
        tracing::warn!("the self-timer keys' session did not confirm its close");
    }
    outcome
}

/// Names this connection [`APP_ID`]. False where the portal cannot.
async fn register(connection: &zbus::Connection) -> anyhow::Result<bool> {
    let entry = crate::linux_portal_id::ensure_self_timer_entry();
    if entry == crate::linux_portal_id::DesktopEntry::Unavailable {
        return Ok(false);
    }
    let mut retries = match entry {
        crate::linux_portal_id::DesktopEntry::Written => {
            crate::linux_portal_id::NEW_ENTRY_RETRY_DELAYS.as_slice()
        }
        _ => &[],
    }
    .iter();
    loop {
        let options: HashMap<&str, Value> = HashMap::new();
        let body = (APP_ID, options);
        let call = connection.call_method(
            Some(DESKTOP),
            DESKTOP_PATH,
            Some("org.freedesktop.host.portal.Registry"),
            "Register",
            &body,
        );
        match tokio::time::timeout(Duration::from_secs(3), call).await {
            Ok(Ok(_)) => return Ok(true),
            Ok(Err(error)) => {
                let error = error.to_string();
                if crate::linux_portal_id::app_info_not_found(&error)
                    && let Some(delay) = retries.next()
                {
                    tokio::time::sleep(*delay).await;
                    continue;
                }
                tracing::info!(%error, "the portals did not take the self-timer's app id");
                return Ok(false);
            }
            Err(_) => return Ok(false),
        }
    }
}

async fn signals(
    connection: &zbus::Connection,
    portal: &str,
    interface: &'static str,
    member: &'static str,
    path: &str,
) -> anyhow::Result<zbus::MessageStream> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(portal.to_owned())?
        .interface(interface)?
        .member(member)?
        .path(path.to_owned())?
        .build();
    Ok(zbus::MessageStream::for_match_rule(rule, connection, None).await?)
}

/// Calls a portal method that answers through a Request's Response signal.
async fn request<B>(
    connection: &zbus::Connection,
    portal: &str,
    sender: &str,
    token: &str,
    method: &str,
    body: &B,
) -> anyhow::Result<(u32, HashMap<String, OwnedValue>)>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let path = format!("{DESKTOP_PATH}/request/{sender}/{token}");
    let mut responses = signals(connection, portal, "org.freedesktop.portal.Request", "Response", &path).await?;
    connection
        .call_method(Some(DESKTOP), DESKTOP_PATH, Some(SHORTCUTS), method, body)
        .await?;
    let message = responses
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("no answer to {method}"))??;
    Ok(message.body().deserialize()?)
}

fn token(kind: &str) -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    format!(
        "cap_self_timer_{kind}_{}_{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    )
}

async fn create_session(
    connection: &zbus::Connection,
    portal: &str,
    sender: &str,
) -> anyhow::Result<OwnedObjectPath> {
    let request_token = token("request");
    let session_token = token("session");
    let options: HashMap<&str, Value> = HashMap::from([
        ("handle_token", Value::from(request_token.as_str())),
        ("session_handle_token", Value::from(session_token.as_str())),
    ]);
    let (code, results) =
        request(connection, portal, sender, &request_token, "CreateSession", &(options,)).await?;
    anyhow::ensure!(code == 0, "the desktop refused a shortcut session ({code})");
    let handle = results
        .get("session_handle")
        .ok_or_else(|| anyhow::anyhow!("no shortcut session"))?;
    let path: String = handle.try_clone()?.try_into()?;
    Ok(OwnedObjectPath::try_from(path)?)
}

/// What the desktop answered, and how many of the two keys it granted.
async fn bind_keys(
    connection: &zbus::Connection,
    portal: &str,
    sender: &str,
    session: &OwnedObjectPath,
) -> anyhow::Result<(u32, usize)> {
    let cancel_description = tr::capture_overlay::timer::cancel_key_description();
    let now_description = tr::capture_overlay::timer::now_key_description();
    let shortcuts: Vec<(&str, HashMap<&str, Value>)> = vec![
        (
            CANCEL_ID,
            HashMap::from([
                ("description", Value::from(cancel_description)),
                ("preferred_trigger", Value::from("Escape")),
            ]),
        ),
        (
            NOW_ID,
            HashMap::from([
                ("description", Value::from(now_description)),
                ("preferred_trigger", Value::from("space")),
            ]),
        ),
    ];
    let bind_token = token("bind");
    let options: HashMap<&str, Value> =
        HashMap::from([("handle_token", Value::from(bind_token.as_str()))]);
    let (code, results) = request(
        connection,
        portal,
        sender,
        &bind_token,
        "BindShortcuts",
        &(session, shortcuts, "", options),
    )
    .await?;
    let granted = results
        .get("shortcuts")
        .and_then(|value| {
            let shortcuts: Vec<(String, HashMap<String, OwnedValue>)> =
                value.try_clone().ok()?.try_into().ok()?;
            Some(
                shortcuts
                    .iter()
                    .filter(|(id, _)| id == CANCEL_ID || id == NOW_ID)
                    .count(),
            )
        })
        .unwrap_or(0);
    Ok((code, granted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gnome_and_plasma_bind_the_keys() {
        assert!(desktop_delivers_keys("ubuntu:GNOME"));
        assert!(desktop_delivers_keys("GNOME"));
        assert!(desktop_delivers_keys("KDE"));
        assert!(!desktop_delivers_keys("Hyprland"));
        assert!(!desktop_delivers_keys("sway"));
        assert!(!desktop_delivers_keys("niri"));
        assert!(!desktop_delivers_keys(""));
    }

    #[test]
    fn request_paths_name_the_sender_the_portal_way() {
        assert_eq!(request_sender(":1.42"), "1_42");
        assert_eq!(request_sender(":1.1053"), "1_1053");
    }

    #[test]
    fn the_shot_waits_only_while_a_dialog_may_be_up() {
        let start = Instant::now();
        let later = |ms| start + Duration::from_millis(ms);
        // Still connecting: no dialog yet, the countdown keeps its time.
        assert!(!dialog_open(Bind::Starting, later(9_000)));
        // Still waiting for the desktop's answer: a dialog may be up.
        assert!(dialog_open(Bind::Waiting(start), later(2_000)));
        // Gave up on it.
        assert!(!dialog_open(Bind::Waiting(start), later(61_000)));
        // Answered at once: no dialog was shown.
        let quick = Bind::Answered { at: start, took: Duration::from_millis(80) };
        assert!(!dialog_open(quick, later(10)));
        // Answered after a dialog: wait for it to leave the screen.
        let slow = Bind::Answered { at: start, took: Duration::from_secs(3) };
        assert!(dialog_open(slow, later(100)));
        assert!(!dialog_open(slow, later(600)));
        assert!(!dialog_open(Bind::Off, later(0)));
    }

    #[test]
    fn an_answered_dialog_keeps_its_settle_time_when_the_worker_ends() {
        let now = Instant::now();
        let refused = Bind::Answered { at: now, took: Duration::from_secs(3) };
        assert!(dialog_open(finished(refused), now + Duration::from_millis(100)));
        assert!(!dialog_open(finished(Bind::Starting), now));
        assert!(!dialog_open(finished(Bind::Waiting(now)), now));
    }
}
