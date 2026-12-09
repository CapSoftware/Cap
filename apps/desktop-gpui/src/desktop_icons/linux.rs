//! The desktop icons on Linux, where the desktop draws them in its own
//! program. Cap turns them off in that desktop's own setting for the capture
//! and puts the setting back after: GNOME's Desktop Icons extension (DING)
//! leaves the Shell's extension list, Plasma's folder view hides every file,
//! xfdesktop shows no icons, and Nemo's desktop layout shows them on no
//! screen. The icons
//! keep their places: each desktop stores those apart from the setting.
//!
//! What Cap changed is written to a note before the change is made, and the
//! setting is put back from it when the capture ends, when Cap quits, at the
//! next launch after a crash, or at the next login by an autostart entry if
//! Cap does not start then.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow, bail};
use ashpd::zbus;
use serde::{Deserialize, Serialize};

/// The extension Ubuntu's GNOME draws its desktop icons with.
const DING_UUID: &str = "ding@rastersoft.com";
/// DING's desktop program, which holds this name while its icons are up.
const DING_APP_ID: &str = "com.rastersoft.ding";
const ACTIVE_EXTENSION: f64 = 1.0;
const PLASMA_FOLDER: &str = "org.kde.plasma.folder";
/// Nemo's desktop layout with icons on no screen ("primary::others").
const NEMO_NO_ICONS: &str = "'false::false'";

/// Starts Cap only to put the icons back from the note it names, then exit.
pub const RESTORE_ARG: &str = "--restore-desktop-icons";
const NOTE_FILE: &str = "desktop-icons-hidden.json";
const AUTOSTART_FILE: &str = "cap-restore-desktop-icons.desktop";

/// How long the icons may take to go once the setting is changed.
const GONE_TIMEOUT: Duration = Duration::from_millis(1500);
/// How long one settings command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
/// How long quitting waits for the icons to come back.
pub const QUIT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Gnome,
    Plasma,
    Xfce,
    Cinnamon,
}

/// The desktop whose icons Cap can turn off, if this is one.
pub fn desktop() -> Option<Desktop> {
    static DESKTOP: OnceLock<Option<Desktop>> = OnceLock::new();
    *DESKTOP.get_or_init(|| {
        // A Flatpak sandbox cannot reach the desktop's settings.
        if std::env::var_os("FLATPAK_ID").is_some() {
            return None;
        }
        let names = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        desktop_from(&names, ding_installed, || on_path("gsettings"))
    })
}

fn desktop_from(
    names: &str,
    ding_installed: impl FnOnce() -> bool,
    gsettings: impl Fn() -> bool,
) -> Option<Desktop> {
    let named = |wanted: &str| {
        names
            .split(':')
            .any(|name| name.trim().eq_ignore_ascii_case(wanted))
    };
    if named("KDE") {
        Some(Desktop::Plasma)
    } else if named("XFCE") {
        Some(Desktop::Xfce)
    } else if named("X-Cinnamon") {
        gsettings().then_some(Desktop::Cinnamon)
    } else if named("GNOME") {
        (gsettings() && ding_installed()).then_some(Desktop::Gnome)
    } else {
        None
    }
}

fn ding_installed() -> bool {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| dirs::home_dir().map(|home| home.join(".local/share")));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(std::env::split_paths(&system))
        .any(|dir| {
            dir.join("gnome-shell/extensions")
                .join(DING_UUID)
                .join("metadata.json")
                .is_file()
        })
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
    })
}

/// What Cap changed, so exactly that can be put back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "desktop", rename_all = "snake_case")]
pub enum Undo {
    /// DING went into `disabled-extensions`, and out of `enabled-extensions`
    /// when it was listed there (Ubuntu turns it on from its session instead).
    /// A list that was never set holds its default, kept here, so it is reset
    /// rather than written when it holds that again.
    Gnome {
        uuid: String,
        was_listed: bool,
        enabled_default: Option<Vec<String>>,
        disabled_default: Option<Vec<String>>,
    },
    /// Each folder view's filter as it was.
    Plasma { folders: Vec<PlasmaFolder> },
    /// xfdesktop's icon style, or `None` when it was never set.
    Xfce { style: Option<i32> },
    /// Nemo's `desktop-layout` as `gsettings` printed it, and whether it was
    /// never set.
    Cinnamon { layout: String, was_default: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlasmaFolder {
    id: i64,
    mode: serde_json::Value,
    pattern: serde_json::Value,
    mimes: serde_json::Value,
}

/// Where the note lives, and the login entry that reads it.
#[derive(Clone)]
struct Places {
    note: PathBuf,
    autostart: Option<PathBuf>,
}

impl Places {
    fn of_this_user() -> Self {
        Self {
            note: crate::store::app_data_dir().join(NOTE_FILE),
            autostart: autostart_path(),
        }
    }
}

/// One wish for the icons. `done` hears once it is carried out.
struct Job {
    hidden: bool,
    done: Option<flume::Sender<()>>,
}

static WORKER: OnceLock<flume::Sender<Job>> = OnceLock::new();

/// Starts the one thread that changes the desktop's settings, which first
/// puts back what a run that ended without doing so left hidden.
pub fn start() {
    let places = Places::of_this_user();
    if desktop().is_none() && !places.note.is_file() {
        return;
    }
    let (sender, jobs) = flume::unbounded();
    if WORKER.set(sender).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("cap-desktop-icons".into())
        .spawn(move || work(jobs, places));
    if let Err(error) = spawned {
        tracing::error!("the desktop icons thread did not start: {error}");
    }
}

/// Asks for the icons hidden or shown; the receiver hears once they are.
pub fn request(hidden: bool) -> Option<flume::Receiver<()>> {
    let worker = WORKER.get()?;
    let (done, finished) = flume::bounded(1);
    worker
        .send(Job {
            hidden,
            done: Some(done),
        })
        .ok()?;
    Some(finished)
}

fn work(jobs: flume::Receiver<Job>, places: Places) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!("the desktop icons thread has no runtime: {error}");
            return;
        }
    };
    if let Some(left) = read_note(&places.note) {
        tracing::info!("showing the desktop icons a previous run left hidden");
        match runtime.block_on(restore(&left)) {
            Ok(()) => forget(&places, None),
            Err(error) => tracing::warn!("putting the desktop icons back failed: {error:#}"),
        }
    }
    let mut hidden: Option<Undo> = None;
    while let Ok(job) = jobs.recv() {
        // Only the latest wish counts; everyone waiting hears when it is met.
        let mut waiting: Vec<_> = job.done.into_iter().collect();
        let mut wish = job.hidden;
        while let Ok(next) = jobs.try_recv() {
            wish = next.hidden;
            waiting.extend(next.done);
        }
        if wish && hidden.is_none() {
            let started = Instant::now();
            match runtime.block_on(hide(&places)) {
                Ok(Some(undo)) => {
                    tracing::info!(elapsed_ms = started.elapsed().as_millis() as u64, "desktop icons hidden");
                    hidden = Some(undo);
                }
                Ok(None) => tracing::info!("no desktop icons to hide"),
                Err(error) => tracing::warn!("hiding the desktop icons failed: {error:#}"),
            }
        } else if !wish && let Some(undo) = hidden.take() {
            match runtime.block_on(restore(&undo)) {
                Ok(()) => {
                    tracing::info!("desktop icons shown");
                    forget(&places, Some(&undo));
                }
                // The note stays, so the next launch tries again.
                Err(error) => tracing::warn!("putting the desktop icons back failed: {error:#}"),
            }
        }
        for done in waiting {
            let _ = done.send(());
        }
    }
}

/// Turns the icons off, writing the note first. `None` when this desktop
/// shows none now.
async fn hide(places: &Places) -> anyhow::Result<Option<Undo>> {
    let Some(desktop) = desktop() else {
        return Ok(None);
    };
    let connection = zbus::Connection::session()
        .await
        .context("connecting to the session bus")?;
    let Some(undo) = read_state(desktop, &connection).await? else {
        return Ok(None);
    };
    remember(places, &undo)?;
    let changed = match &undo {
        Undo::Gnome { uuid, .. } => gnome_hide(uuid, &connection).await,
        Undo::Plasma { folders } => plasma(&connection, &plasma_hide_script(folders)).await.map(drop),
        Undo::Xfce { .. } => xfce_set_style(&connection, Some(0)).await,
        Undo::Cinnamon { .. } => gsettings_set("org.nemo.desktop", "desktop-layout", NEMO_NO_ICONS),
    };
    if let Err(error) = changed {
        // Whatever part of the change went through is undone now. The note
        // stays unless that worked, so the next launch tries again.
        if restore(&undo).await.is_ok() {
            forget(places, Some(&undo));
        }
        return Err(error);
    }
    Ok(Some(undo))
}

/// What there is to change, read before anything is.
async fn read_state(
    desktop: Desktop,
    connection: &zbus::Connection,
) -> anyhow::Result<Option<Undo>> {
    Ok(match desktop {
        Desktop::Gnome => {
            if !gnome_extension_active(connection, DING_UUID).await {
                return Ok(None);
            }
            let enabled = gsettings_list("enabled-extensions")?;
            let disabled = gsettings_list("disabled-extensions")?;
            Some(Undo::Gnome {
                uuid: DING_UUID.into(),
                was_listed: enabled.iter().any(|uuid| uuid == DING_UUID),
                enabled_default: never_set("/org/gnome/shell/enabled-extensions").then_some(enabled),
                disabled_default: never_set("/org/gnome/shell/disabled-extensions").then_some(disabled),
            })
        }
        Desktop::Plasma => {
            let folders: Vec<PlasmaFolder> =
                serde_json::from_str(&plasma(connection, &plasma_read_script()).await?)
                    .context("reading Plasma's folder views")?;
            (!folders.is_empty()).then_some(Undo::Plasma { folders })
        }
        Desktop::Xfce => {
            let style = xfce_style(connection).await?;
            (style != Some(0)).then_some(Undo::Xfce { style })
        }
        Desktop::Cinnamon => {
            let layout = gsettings_get("org.nemo.desktop", "desktop-layout")?;
            (layout != NEMO_NO_ICONS).then(|| Undo::Cinnamon {
                layout,
                was_default: never_set("/org/nemo/desktop/desktop-layout"),
            })
        }
    })
}

async fn restore(undo: &Undo) -> anyhow::Result<()> {
    match undo {
        Undo::Gnome {
            uuid,
            was_listed,
            enabled_default,
            disabled_default,
        } => {
            let disabled = gsettings_list("disabled-extensions")?;
            let (disabled, changed) = without(&disabled, uuid);
            if changed {
                gnome_write_list("disabled-extensions", &disabled, disabled_default.as_deref())?;
            }
            if *was_listed {
                let enabled = gsettings_list("enabled-extensions")?;
                if !enabled.iter().any(|listed| listed == uuid) {
                    let mut enabled = enabled;
                    enabled.push(uuid.clone());
                    gnome_write_list("enabled-extensions", &enabled, enabled_default.as_deref())?;
                }
            }
            Ok(())
        }
        Undo::Plasma { folders } => {
            let connection = zbus::Connection::session().await?;
            plasma(&connection, &plasma_restore_script(folders)).await.map(drop)
        }
        Undo::Xfce { style } => {
            let connection = zbus::Connection::session().await?;
            xfce_set_style(&connection, *style).await
        }
        Undo::Cinnamon {
            was_default: true, ..
        } => run("gsettings", &["reset", "org.nemo.desktop", "desktop-layout"]).map(drop),
        Undo::Cinnamon { layout, .. } => gsettings_set("org.nemo.desktop", "desktop-layout", layout),
    }
}

// GNOME: DING leaves the Shell's extension lists the way the Extensions app
// takes it out, and goes back in exactly as it was listed.

async fn gnome_extension_active(connection: &zbus::Connection, uuid: &str) -> bool {
    let info = async {
        let reply = connection
            .call_method(
                Some("org.gnome.Shell.Extensions"),
                "/org/gnome/Shell/Extensions",
                Some("org.gnome.Shell.Extensions"),
                "GetExtensionInfo",
                &(uuid,),
            )
            .await?;
        let info: std::collections::HashMap<String, zbus::zvariant::OwnedValue> =
            reply.body().deserialize()?;
        Ok::<_, zbus::Error>(
            info.get("state")
                .and_then(|state| f64::try_from(&**state).ok()),
        )
    };
    matches!(info.await, Ok(Some(state)) if state == ACTIVE_EXTENSION)
}

async fn gnome_hide(uuid: &str, connection: &zbus::Connection) -> anyhow::Result<()> {
    let ding_up = name_has_owner(connection, DING_APP_ID).await;
    let disabled = gsettings_list("disabled-extensions")?;
    if !disabled.iter().any(|listed| listed == uuid) {
        let mut disabled = disabled;
        disabled.push(uuid.into());
        gsettings_set("org.gnome.shell", "disabled-extensions", &format_strv(&disabled))?;
    }
    let enabled = gsettings_list("enabled-extensions")?;
    let (enabled, changed) = without(&enabled, uuid);
    if changed {
        gsettings_set("org.gnome.shell", "enabled-extensions", &format_strv(&enabled))?;
    }
    // The icons are gone with DING's program, which the Shell stops.
    if ding_up {
        let deadline = Instant::now() + GONE_TIMEOUT;
        while name_has_owner(connection, DING_APP_ID).await {
            if Instant::now() > deadline {
                tracing::warn!("DING's desktop is still up after disabling it");
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    Ok(())
}

async fn name_has_owner(connection: &zbus::Connection, name: &str) -> bool {
    let Ok(proxy) = zbus::fdo::DBusProxy::new(connection).await else {
        return false;
    };
    let Ok(name) = zbus::names::BusName::try_from(name) else {
        return false;
    };
    proxy.name_has_owner(name).await.unwrap_or(false)
}

/// Puts a Shell list back: reset when it holds the default it had while never
/// set, so it is left as unset as it was.
fn gnome_write_list(key: &str, names: &[String], default: Option<&[String]>) -> anyhow::Result<()> {
    if default == Some(names) {
        run("gsettings", &["reset", "org.gnome.shell", key]).map(drop)
    } else {
        gsettings_set("org.gnome.shell", key, &format_strv(names))
    }
}

/// Whether a dconf key was never set, so it reads as its default. Without the
/// `dconf` tool this cannot be told, and the key is treated as set.
fn never_set(path: &str) -> bool {
    on_path("dconf") && run("dconf", &["read", path]).is_ok_and(|value| value.trim().is_empty())
}

fn gsettings_list(key: &str) -> anyhow::Result<Vec<String>> {
    parse_strv(&gsettings_get("org.gnome.shell", key)?)
        .ok_or_else(|| anyhow!("org.gnome.shell {key} holds a name Cap will not rewrite"))
}

fn gsettings_get(schema: &str, key: &str) -> anyhow::Result<String> {
    run("gsettings", &["get", schema, key]).map(|out| out.trim().to_owned())
}

fn gsettings_set(schema: &str, key: &str, value: &str) -> anyhow::Result<()> {
    run("gsettings", &["set", schema, key, value]).map(drop)
}

/// A `gsettings get` string list. `None` for anything but plain quoted names,
/// so a list Cap cannot read exactly is never written back changed.
fn parse_strv(text: &str) -> Option<Vec<String>> {
    let text = text.trim();
    let inner = text
        .strip_prefix("@as ")
        .unwrap_or(text)
        .strip_prefix('[')?
        .strip_suffix(']')?
        .trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    inner
        .split(',')
        .map(|item| {
            let name = item.trim().strip_prefix('\'')?.strip_suffix('\'')?;
            (!name.contains(['\'', '\\'])).then(|| name.to_owned())
        })
        .collect()
}

fn format_strv(names: &[String]) -> String {
    if names.is_empty() {
        return "@as []".into();
    }
    let quoted: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
    format!("[{}]", quoted.join(", "))
}

/// The list without `name`, and whether it was there.
fn without(names: &[String], name: &str) -> (Vec<String>, bool) {
    let kept: Vec<String> = names.iter().filter(|listed| *listed != name).cloned().collect();
    let changed = kept.len() != names.len();
    (kept, changed)
}

// Plasma: every desktop folder view hides all its files; the icons' places
// are kept in the folder view's own `positions`, which this leaves alone.

/// Mode 2 hides the files matching both the pattern and the MIME types. With
/// the defaults ("*", "all/all") that is every file, so only `filterMode`
/// changes; a person's own pattern or types are widened for the capture and
/// put back after.
const PLASMA_ALL: &str = r#"function matchesAll(f) {
  var mimes = Array.isArray(f.mimes) ? f.mimes : String(f.mimes).split(",");
  return mimes.indexOf("all/all") >= 0 || mimes.indexOf("all/allfiles") >= 0;
}
"#;

const PLASMA_READ: &str = r#"var folders = [];
desktops().forEach(function (d) {
  if (d.type !== "org.kde.plasma.folder") return;
  d.currentConfigGroup = ["General"];
  var f = {id: d.id, mode: d.readConfig("filterMode", 0), pattern: d.readConfig("filterPattern", "*"), mimes: d.readConfig("filterMimeTypes", ["all/all"])};
  if (Number(f.mode) === 2 && f.pattern === "*" && matchesAll(f)) return;
  folders.push(f);
});
print(JSON.stringify(folders));"#;

fn plasma_read_script() -> String {
    format!("{PLASMA_ALL}{PLASMA_READ}")
}

fn plasma_hide_script(folders: &[PlasmaFolder]) -> String {
    format!(
        r#"{PLASMA_ALL}{folders}.forEach(function (f) {{
  var d = desktopById(f.id);
  if (!d || d.type !== "{PLASMA_FOLDER}") return;
  d.currentConfigGroup = ["General"];
  if (!matchesAll(f)) d.writeConfig("filterMimeTypes", ["all/all"]);
  if (f.pattern !== "*") d.writeConfig("filterPattern", "*");
  d.writeConfig("filterMode", 2);
}});
print("hidden");"#,
        folders = serde_json::to_string(folders).unwrap_or_else(|_| "[]".into()),
    )
}

fn plasma_restore_script(folders: &[PlasmaFolder]) -> String {
    format!(
        r#"{PLASMA_ALL}{folders}.forEach(function (f) {{
  var d = desktopById(f.id);
  if (!d || d.type !== "{PLASMA_FOLDER}") return;
  d.currentConfigGroup = ["General"];
  if (!matchesAll(f)) d.writeConfig("filterMimeTypes", f.mimes);
  if (f.pattern !== "*") d.writeConfig("filterPattern", f.pattern);
  d.writeConfig("filterMode", f.mode);
}});
print("shown");"#,
        folders = serde_json::to_string(folders).unwrap_or_else(|_| "[]".into()),
    )
}

async fn plasma(connection: &zbus::Connection, script: &str) -> anyhow::Result<String> {
    let reply = connection
        .call_method(
            Some("org.kde.plasmashell"),
            "/PlasmaShell",
            Some("org.kde.PlasmaShell"),
            "evaluateScript",
            &(script,),
        )
        .await
        .context("Plasma's shell refused the script")?;
    let printed: String = reply.body().deserialize()?;
    Ok(printed.trim().to_owned())
}

// Xfce: xfdesktop's icon style, through xfconf.

const XFCE_CHANNEL: &str = "xfce4-desktop";
const XFCE_STYLE: &str = "/desktop-icons/style";

async fn xfce_style(connection: &zbus::Connection) -> anyhow::Result<Option<i32>> {
    let reply = connection
        .call_method(
            Some("org.xfce.Xfconf"),
            "/org/xfce/Xfconf",
            Some("org.xfce.Xfconf"),
            "PropertyExists",
            &(XFCE_CHANNEL, XFCE_STYLE),
        )
        .await
        .context("xfconf is not answering")?;
    if !reply.body().deserialize::<bool>()? {
        return Ok(None);
    }
    let reply = connection
        .call_method(
            Some("org.xfce.Xfconf"),
            "/org/xfce/Xfconf",
            Some("org.xfce.Xfconf"),
            "GetProperty",
            &(XFCE_CHANNEL, XFCE_STYLE),
        )
        .await?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
    Ok(Some(
        i32::try_from(&*value)
            .or_else(|_| u32::try_from(&*value).map(|style| style as i32))
            .map_err(|error| anyhow!("xfdesktop's icon style: {error}"))?,
    ))
}

async fn xfce_set_style(connection: &zbus::Connection, style: Option<i32>) -> anyhow::Result<()> {
    match style {
        Some(style) => {
            connection
                .call_method(
                    Some("org.xfce.Xfconf"),
                    "/org/xfce/Xfconf",
                    Some("org.xfce.Xfconf"),
                    "SetProperty",
                    &(XFCE_CHANNEL, XFCE_STYLE, zbus::zvariant::Value::from(style)),
                )
                .await?;
        }
        None => {
            connection
                .call_method(
                    Some("org.xfce.Xfconf"),
                    "/org/xfce/Xfconf",
                    Some("org.xfce.Xfconf"),
                    "ResetProperty",
                    &(XFCE_CHANNEL, XFCE_STYLE, false),
                )
                .await?;
        }
    }
    Ok(())
}

/// Runs one settings command and returns what it printed.
fn run(program: &str, args: &[&str]) -> anyhow::Result<String> {
    let mut child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {program}"))?;
    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{program} {} took too long", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

// The note, and the autostart entry that reads it at the next login.

fn read_note(note: &Path) -> Option<Undo> {
    let text = std::fs::read_to_string(note).ok()?;
    match serde_json::from_str(&text) {
        Ok(undo) => Some(undo),
        Err(error) => {
            tracing::warn!("the desktop icons note {} is unreadable: {error}", note.display());
            None
        }
    }
}

fn remember(places: &Places, undo: &Undo) -> anyhow::Result<()> {
    let note = &places.note;
    if let Some(folder) = note.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = note.with_extension("json.partial");
    std::fs::write(&partial, serde_json::to_vec(undo)?)?;
    std::fs::rename(&partial, note).context("writing the desktop icons note")?;
    if let Some((path, entry)) = places.autostart.as_ref().zip(autostart_entry(note))
        && let Err(error) = write_autostart(path, &entry)
    {
        tracing::warn!("no autostart entry to show the desktop icons at login: {error}");
    }
    Ok(())
}

/// Removes the note once its change is undone: only the note for `undo` when
/// given, so a newer one from another Cap is kept.
fn forget(places: &Places, undo: Option<&Undo>) {
    if let Some(undo) = undo
        && read_note(&places.note).is_some_and(|noted| noted != *undo)
    {
        return;
    }
    for path in std::iter::once(&places.note).chain(places.autostart.as_ref()) {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => tracing::warn!("removing {} failed: {error}", path.display()),
        }
    }
}

fn autostart_path() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| dirs::home_dir().map(|home| home.join(".config")))?;
    Some(config.join("autostart").join(AUTOSTART_FILE))
}

fn write_autostart(path: &Path, entry: &str) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, entry)
}

/// The AppImage file when Cap runs from one, else the binary.
fn program() -> Option<String> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .map(|path| path.to_string_lossy().into_owned())
}

fn autostart_entry(note: &Path) -> Option<String> {
    let program = program()?;
    Some(format!(
        "[Desktop Entry]\nType=Application\nName=Cap\nExec={} {RESTORE_ARG} {}\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
        crate::login_item::desktop_exec_quote(&program),
        crate::login_item::desktop_exec_quote(&note.to_string_lossy()),
    ))
}

/// `cap --restore-desktop-icons <note>`, run by the autostart entry at login:
/// puts the icons back and exits. The desktop's shell may still be starting,
/// so it tries for a while.
pub fn run_restore_from_args() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != RESTORE_ARG {
        return None;
    }
    let places = Places {
        note: PathBuf::from(args.next()?),
        autostart: autostart_path(),
    };
    let Some(undo) = read_note(&places.note) else {
        forget(&places, None);
        return Some(0);
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return Some(1);
    };
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match runtime.block_on(restore(&undo)) {
            Ok(()) => {
                forget(&places, Some(&undo));
                return Some(0);
            }
            Err(error) if Instant::now() > deadline => {
                eprintln!("Cap could not show the desktop icons: {error:#}");
                return Some(1);
            }
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops_with_icons_cap_can_turn_off() {
        let all = |names: &str| desktop_from(names, || true, || true);
        assert_eq!(all("ubuntu:GNOME"), Some(Desktop::Gnome));
        assert_eq!(all("KDE"), Some(Desktop::Plasma));
        assert_eq!(all("XFCE"), Some(Desktop::Xfce));
        assert_eq!(all("X-Cinnamon"), Some(Desktop::Cinnamon));
        assert_eq!(all("Hyprland"), None);
        assert_eq!(all("sway"), None);
        assert_eq!(all(""), None);
        // GNOME draws no icons without DING (Fedora), and needs gsettings.
        assert_eq!(desktop_from("GNOME", || false, || true), None);
        assert_eq!(desktop_from("GNOME", || true, || false), None);
    }

    #[test]
    fn extension_lists_round_trip_and_refuse_odd_names() {
        assert_eq!(parse_strv("@as []"), Some(vec![]));
        assert_eq!(parse_strv("[]"), Some(vec![]));
        let list = parse_strv("['ubuntu-appindicators@ubuntu.com', 'ding@rastersoft.com']\n").unwrap();
        assert_eq!(list, ["ubuntu-appindicators@ubuntu.com", "ding@rastersoft.com"]);
        assert_eq!(
            format_strv(&list),
            "['ubuntu-appindicators@ubuntu.com', 'ding@rastersoft.com']"
        );
        assert_eq!(format_strv(&[]), "@as []");
        assert_eq!(parse_strv(r#"["it's@x"]"#), None);
        assert_eq!(parse_strv(r"['a\'b']"), None);
        assert_eq!(parse_strv("['a', 'b,c']"), None);
    }

    #[test]
    fn taking_ding_out_keeps_every_other_extension() {
        let listed = vec!["a@x".to_owned(), DING_UUID.to_owned(), "b@x".to_owned()];
        let (kept, changed) = without(&listed, DING_UUID);
        assert!(changed);
        assert_eq!(kept, ["a@x", "b@x"]);
        let (same, changed) = without(&kept, DING_UUID);
        assert!(!changed);
        assert_eq!(same, kept);
    }

    #[test]
    fn plasma_scripts_carry_each_folder_back_as_it_was() {
        let folders = vec![PlasmaFolder {
            id: 7,
            mode: 1.into(),
            pattern: "*.pdf".into(),
            mimes: serde_json::json!(["application/pdf"]),
        }];
        let hide = plasma_hide_script(&folders);
        assert!(hide.contains(r#"[{"id":7,"mode":1,"pattern":"*.pdf","mimes":["application/pdf"]}].forEach"#));
        assert!(hide.contains(r#"d.writeConfig("filterMode", 2);"#));
        // A person's own filter is widened only where it would keep icons up.
        assert!(hide.contains(r#"if (f.pattern !== "*") d.writeConfig("filterPattern", "*");"#));
        let restore = plasma_restore_script(&folders);
        assert!(restore.contains(
            r#"[{"id":7,"mode":1,"pattern":"*.pdf","mimes":["application/pdf"]}].forEach"#
        ));
        assert!(restore.contains(r#"if (f.pattern !== "*") d.writeConfig("filterPattern", f.pattern);"#));
        // The filter mode goes back last, so the icons come back already
        // filtered as before.
        assert!(restore.find("filterMode").unwrap() > restore.find("filterPattern").unwrap());
    }

    #[test]
    fn the_note_names_exactly_what_to_put_back() {
        let dir = std::env::temp_dir().join(format!("cap-icons-note-{}", std::process::id()));
        let places = Places {
            note: dir.join(NOTE_FILE),
            autostart: Some(dir.join("autostart").join(AUTOSTART_FILE)),
        };
        let undo = Undo::Gnome {
            uuid: DING_UUID.into(),
            was_listed: false,
            enabled_default: None,
            disabled_default: Some(vec![]),
        };
        remember(&places, &undo).unwrap();
        assert_eq!(read_note(&places.note), Some(undo.clone()));
        let entry = std::fs::read_to_string(places.autostart.as_ref().unwrap()).unwrap();
        assert!(entry.contains(RESTORE_ARG));
        // A newer note from another hide is not removed for an older undo.
        forget(
            &places,
            Some(&Undo::Cinnamon {
                layout: "'true::false'".into(),
                was_default: true,
            }),
        );
        assert!(places.note.is_file());
        forget(&places, Some(&undo));
        assert!(!places.note.exists());
        assert!(!places.autostart.as_ref().unwrap().exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_login_entry_starts_cap_only_to_put_the_icons_back() {
        let entry = autostart_entry(Path::new("/home/a b/.local/share/so.cap.desktop/n.json")).unwrap();
        let exec = entry.lines().find(|line| line.starts_with("Exec=")).unwrap();
        assert!(exec.contains(&format!(
            " {RESTORE_ARG} \"/home/a b/.local/share/so.cap.desktop/n.json\""
        )));
        assert!(entry.contains("NoDisplay=true"));
    }
}
