use std::{
    io::Write as _,
    process,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use tokio::{runtime::Handle, sync::Notify, time::timeout};
use zbus::{Connection, fdo::DBusProxy, message::Header, names::OwnedUniqueName};

const KWIN: &str = "org.kde.KWin";
const SCRIPTING: &str = "org.kde.kwin.Scripting";
const SETUP: Duration = Duration::from_secs(4);
const LEASE: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) enum Status {
    Waiting,
    Ready,
    Lost,
}

struct State {
    status: Status,
    last: Instant,
}

impl State {
    fn check(&mut self, now: Instant) -> Status {
        if now.saturating_duration_since(self.last) >= LEASE {
            self.status = Status::Lost;
        }
        self.status
    }

    fn report(&mut self, value: &str, now: Instant) {
        self.status = match (self.check(now), value) {
            (Status::Waiting, "waiting") => Status::Waiting,
            (Status::Waiting | Status::Ready, "ready") => Status::Ready,
            _ => Status::Lost,
        };
        self.last = now;
    }
}

struct Monitor {
    installed: Arc<Notify>,
    owner: OwnedUniqueName,
    state: Arc<Mutex<State>>,
}

#[zbus::interface(name = "so.cap.RecordingControls", spawn = false)]
impl Monitor {
    fn report(&self, value: &str, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if header.sender().map(|name| name.as_str()) != Some(self.owner.as_str()) {
            return Err(zbus::fdo::Error::AccessDenied("Unexpected sender".into()));
        }
        self.state
            .lock()
            .map_err(|_| zbus::fdo::Error::Failed("Monitor unavailable".into()))?
            .report(value, Instant::now());
        if value == "waiting" {
            self.installed.notify_one();
        }
        Ok(())
    }
}

pub(crate) struct Guard {
    app_id: String,
    state: Arc<Mutex<State>>,
    connection: Connection,
    owner: OwnedUniqueName,
    runtime: Handle,
}

impl Guard {
    pub(crate) fn app_id(&self) -> &str {
        &self.app_id
    }

    pub(crate) fn status(&self) -> Status {
        self.state
            .lock()
            .map(|mut state| state.check(Instant::now()))
            .unwrap_or(Status::Lost)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let connection = self.connection.clone();
        let owner = self.owner.clone();
        let plugin = self.app_id.clone();
        self.runtime.spawn(async move {
            let _ = timeout(
                SETUP,
                connection.call_method(
                    Some(&owner),
                    "/Scripting",
                    Some(SCRIPTING),
                    "unloadScript",
                    &(plugin,),
                ),
            )
            .await;
        });
    }
}

fn supported(info: &str) -> bool {
    info.lines().any(|line| line == "Operation Mode: Wayland")
        && info
            .lines()
            .find_map(|line| line.strip_prefix("KWin version: "))
            .and_then(|version| semver::Version::parse(version).ok())
            .is_some_and(|version| {
                version.major == 6 && version.minor >= 6 && version.pre.is_empty()
            })
}

async fn connect() -> Result<(Connection, OwnedUniqueName)> {
    let display = std::env::var_os("WAYLAND_DISPLAY").context("No Wayland display")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("No runtime directory")?;
    let socket =
        tokio::net::UnixStream::connect(std::path::Path::new(&runtime).join(display)).await?;
    let connection = Connection::session().await?;
    let bus = DBusProxy::new(&connection).await?;
    let owner = bus.get_name_owner(KWIN.try_into()?).await?;
    let pid = bus
        .get_connection_unix_process_id(owner.clone().into())
        .await?;
    ensure!(
        socket
            .peer_cred()?
            .pid()
            .and_then(|pid| u32::try_from(pid).ok())
            == Some(pid),
        "KWin does not own this display"
    );
    let reply = connection
        .call_method(Some(&owner), "/KWin", Some(KWIN), "supportInformation", &())
        .await?;
    ensure!(
        supported(reply.body().deserialize::<&str>()?),
        "Unsupported KWin version"
    );
    Ok((connection, owner))
}

pub(crate) async fn available() -> bool {
    matches!(timeout(SETUP, connect()).await, Ok(Ok(_)))
}

pub(crate) async fn prepare() -> Result<Guard> {
    timeout(SETUP, install()).await?
}

async fn install() -> Result<Guard> {
    let (connection, owner) = connect().await?;
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(std::io::Error::other)?;
    let app_id = format!(
        "so.cap.recording-controls.{}.{:032x}",
        process::id(),
        u128::from_ne_bytes(nonce)
    );
    let state = Arc::new(Mutex::new(State {
        status: Status::Waiting,
        last: Instant::now(),
    }));
    let installed = Arc::new(Notify::new());
    let monitor = Monitor {
        installed: installed.clone(),
        owner: owner.clone(),
        state: state.clone(),
    };
    ensure!(
        connection
            .object_server()
            .at("/RecordingControls", monitor)
            .await?,
        "Could not register the KWin monitor"
    );
    let name = connection.unique_name().context("No session bus name")?;
    let mut file = tempfile::NamedTempFile::new_in(crate::linux_private_temp::root()?)?;
    writeln!(
        file,
        "const capAppId = {}; const capBus = {}; const capPid = {};",
        serde_json::to_string(&app_id)?,
        serde_json::to_string(name.as_str())?,
        process::id(),
    )?;
    file.write_all(include_bytes!("linux_controls_kwin.js"))?;
    let path = file.path().to_str().context("Invalid KWin script path")?;
    let guard = Guard {
        app_id,
        state,
        connection,
        owner,
        runtime: Handle::current(),
    };
    let previous: String = guard
        .connection
        .call_method(
            Some(&guard.owner),
            "/Scripting",
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .await?
        .body()
        .deserialize()?;
    let reply = guard
        .connection
        .call_method(
            Some(&guard.owner),
            "/Scripting",
            Some(SCRIPTING),
            "loadScript",
            &(path, guard.app_id()),
        )
        .await?;
    let id: i32 = reply.body().deserialize()?;
    ensure!(id >= 0, "KWin refused the controls script");
    // KWin 6.6 allocates the D-Bus path from the number of scripts, even when an
    // earlier script was removed and that path still belongs to a different one.
    ensure!(
        !previous.contains(&format!(r#"name="Script{id}""#)),
        "KWin reused an occupied script path"
    );
    guard
        .connection
        .call_method(
            Some(&guard.owner),
            format!("/Scripting/Script{id}").as_str(),
            Some("org.kde.kwin.Script"),
            "run",
            &(),
        )
        .await?;
    installed.notified().await;
    ensure!(
        guard.status() == Status::Waiting,
        "Unexpected initial KWin state"
    );
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_compatible_wayland_compositor() {
        for version in ["6.6.0", "6.6.7", "6.7.1"] {
            assert!(supported(&format!(
                "KWin version: {version}\nOperation Mode: Wayland\n"
            )));
        }
        for version in ["5.27.1", "6.5.9", "6.6.0-beta.1", "unknown", "7.0.0"] {
            assert!(!supported(&format!(
                "KWin version: {version}\nOperation Mode: Wayland\n"
            )));
        }
        assert!(!supported("KWin version: 6.6.7\nOperation Mode: X11\n"));
    }

    #[test]
    fn lost_controls_never_regain_trust() {
        let now = Instant::now();
        for cause in ["lost", "waiting", "bad-message", "timeout"] {
            let mut state = State {
                status: Status::Waiting,
                last: now,
            };
            state.report("waiting", now);
            assert_eq!(state.check(now), Status::Waiting);
            state.report("ready", now);
            assert_eq!(state.check(now), Status::Ready);
            if cause == "timeout" {
                state.report("ready", now + LEASE);
            } else {
                state.report(cause, now);
            }
            state.report("ready", now + LEASE);
            assert_eq!(state.check(now + LEASE), Status::Lost);
        }
    }
}
