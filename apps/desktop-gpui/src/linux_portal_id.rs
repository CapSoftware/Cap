//! Gives Cap an app id the desktop portals accept when nothing else does.
//!
//! xdg-desktop-portal names a host app after the systemd unit that launched
//! it (`app-gnome-Cap-1234.scope` from GNOME's app grid). A launch from a
//! terminal or an AppImage has no such unit, and the GlobalShortcuts portal
//! then refuses Cap ("An app id is required"), so the recording Stop control
//! falls back to the tray. `org.freedesktop.host.portal.Registry` lets the app
//! name itself instead, once, before its first portal call, and only with an
//! id a `.desktop` file carries.
//!
//! An AppImage that no tool integrated has no entry for `cap-desktop://`
//! links either, so for an AppImage the same entry also opens them, and it is
//! rewritten when the AppImage moves.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

pub const PORTAL_APP_ID: &str = "so.cap.Cap";

static REGISTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether Cap's windows take [`PORTAL_APP_ID`]: only after this launch
/// registered it, and only on GNOME, the one desktop that matches windows to
/// it. Elsewhere the windows keep their usual id, which window rules may name.
pub fn windows_use_portal_app_id() -> bool {
    REGISTERED.load(std::sync::atomic::Ordering::Acquire)
        && is_gnome(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

pub fn is_gnome_session() -> bool {
    is_gnome(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

fn is_gnome(current_desktop: &str) -> bool {
    current_desktop
        .split(':')
        .any(|desktop| desktop.eq_ignore_ascii_case("gnome"))
}
const PACKAGED_APP_ID: &str = "Cap";

/// The app id xdg-desktop-portal reads from a launcher's systemd unit:
/// `app-[<launcher>-]<id>-<random>.scope` or `app-[<launcher>-]<id>[@<random>].service`.
pub fn unit_app_id(cgroup: &str) -> Option<String> {
    let unit = cgroup.lines().find_map(|line| {
        let path = line.rsplit(':').next()?;
        path.rsplit('/')
            .find(|part| part.starts_with("app-"))
            .map(str::to_string)
    })?;
    let name = unit.strip_prefix("app-")?;
    let name = if let Some(name) = name.strip_suffix(".scope") {
        name.rsplit_once('-')?.0
    } else {
        let name = name.strip_suffix(".service")?;
        name.split_once('@').map_or(name, |(name, _)| name)
    };
    let id = name.rsplit('-').next()?;
    (!id.is_empty()).then(|| id.to_string())
}

fn application_dirs(
    data_home: Option<OsString>,
    data_dirs: Option<OsString>,
    home: Option<OsString>,
) -> Option<(PathBuf, Vec<PathBuf>)> {
    let user = data_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".local/share"))
        })
        .filter(|dir| dir.is_absolute())?
        .join("applications");
    let system = data_dirs
        .filter(|dirs| !dirs.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![user.clone()];
    dirs.extend(std::env::split_paths(&system).map(|dir| dir.join("applications")));
    Some((user, dirs))
}

/// A hidden entry for [`PORTAL_APP_ID`]: the portal needs one to accept the
/// id, and GNOME names the app from it in the shortcut dialog. GLib, which
/// the portal loads it with, looks the program up before expanding `%%`, so
/// `env` is the program and Cap's path its argument. With `opens_links` the
/// entry also takes `cap-desktop://` links, which Cap reads from its
/// arguments. That entry is also launched by `xdg-open`, whose fallback
/// splits `Exec` on spaces and keeps quotes, so a path that needs no quotes
/// is written without them.
pub fn desktop_entry(exec: &Path, opens_links: bool) -> String {
    let exec = exec.to_string_lossy();
    let (program, link_argument, link_type) = if opens_links {
        (
            plain_exec_argument(&exec).unwrap_or_else(|| exec_argument(&exec)),
            " %u",
            format!("MimeType={LINK_MIME_TYPE};\n"),
        )
    } else {
        (exec_argument(&exec), "", String::new())
    };
    format!(
        "[Desktop Entry]\nType=Application\nName=Cap\nIcon=Cap\nExec=env {program}{link_argument}\nNoDisplay=true\nStartupWMClass=Cap\n{link_type}"
    )
}

/// `value` as an unquoted `Exec` argument, when it holds no character the
/// spec reserves and no field code.
fn plain_exec_argument(value: &str) -> Option<String> {
    (!value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ',' | '@' | '=')
        }))
    .then(|| value.to_string())
}

const LINK_MIME_TYPE: &str = "x-scheme-handler/cap-desktop";

/// The entry a package installs, which declares the link scheme itself.
const PACKAGED_ENTRY: &str = "Cap.desktop";

fn declares_links(entry: &str) -> bool {
    entry.lines().any(|line| {
        line.strip_prefix("MimeType=")
            .is_some_and(|types| types.split(';').any(|kind| kind.trim() == LINK_MIME_TYPE))
    })
}

/// The ids a `mimeinfo.cache` or `mimeapps.list` line lists for the links.
fn link_ids(file: &str) -> impl Iterator<Item = &str> {
    file.lines()
        .filter_map(|line| line.strip_prefix(LINK_MIME_TYPE)?.strip_prefix('='))
        .flat_map(|ids| ids.split(';'))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

/// The entry other than Cap's own that opens `cap-desktop://` links, if any:
/// a package's `Cap.desktop`, or an entry an AppImage integration tool wrote
/// and indexed in `mimeinfo.cache`. Cap then leaves the links to it, so the
/// desktop never has two handlers.
fn links_open_elsewhere(dirs: &[PathBuf]) -> Option<String> {
    let own = format!("{PORTAL_APP_ID}.desktop");
    dirs.iter().find_map(|dir| {
        if std::fs::read_to_string(dir.join(PACKAGED_ENTRY)).is_ok_and(|entry| declares_links(&entry)) {
            return Some(PACKAGED_ENTRY.to_string());
        }
        let cache = std::fs::read_to_string(dir.join("mimeinfo.cache")).ok()?;
        link_ids(&cache)
            .find(|id| *id != own && dir.join(id).is_file())
            .map(str::to_string)
    })
}

#[derive(Debug, PartialEq, Eq)]
enum LinkRefresh {
    /// Index Cap's entry and make it the default.
    Claim,
    /// Index again and make another entry the default.
    HandOver(String),
}

/// What the desktop's link lookups need after this launch, from whether
/// Cap's entry opens links now and whether the user's `mimeinfo.cache` and
/// `mimeapps.list` name it. Checked on every AppImage launch, so a refresh
/// that could not run (a tool was missing) is tried again.
fn link_refresh(
    opens_links: bool,
    cache: Option<&str>,
    defaults: Option<&str>,
    elsewhere: Option<String>,
) -> Option<LinkRefresh> {
    let own = format!("{PORTAL_APP_ID}.desktop");
    let cached = cache.is_some_and(|cache| link_ids(cache).any(|id| id == own));
    let default = defaults.is_some_and(|defaults| link_ids(defaults).next() == Some(own.as_str()));
    if opens_links {
        (!cached || !default).then_some(LinkRefresh::Claim)
    } else if cached || default {
        elsewhere.map(LinkRefresh::HandOver)
    } else {
        None
    }
}

/// Whether this process runs from a mounted AppImage: the runtime sets
/// `APPIMAGE` to the image and `APPDIR` to its mount, which holds the binary.
/// A program Cap starts inherits both but does not run from `APPDIR`.
fn appimage_path(
    appimage: Option<OsString>,
    appdir: Option<OsString>,
    executable: Option<PathBuf>,
) -> Option<PathBuf> {
    let appimage = PathBuf::from(appimage?);
    let appdir = PathBuf::from(appdir?);
    (appimage.is_absolute()
        && appdir.is_absolute()
        && executable.is_some_and(|executable| executable.starts_with(&appdir)))
    .then_some(appimage)
}

/// The data directories outside the AppImage: its launcher puts the image's
/// own `usr/share`, whose `Cap.desktop` declares the links, on the data path.
fn outside_appdir(dirs: Vec<PathBuf>, appdir: Option<&Path>) -> Vec<PathBuf> {
    match appdir {
        Some(appdir) => dirs.into_iter().filter(|dir| !dir.starts_with(appdir)).collect(),
        None => dirs,
    }
}

/// Runs `refresh` off the startup path: `update-desktop-database` for the
/// user's entries, then `xdg-mime default` for the entry that should open the
/// links. GLib and KDE read the entries themselves; a plain `xdg-open` reads
/// the cache and the default. Either tool may be missing.
fn refresh_link_handler(user_dir: PathBuf, refresh: LinkRefresh) {
    let spawned = std::thread::Builder::new()
        .name("cap-link-handler".into())
        .spawn(move || {
            let data_dirs = std::env::var_os("XDG_DATA_DIRS").map(|dirs| {
                let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
                std::env::join_paths(outside_appdir(
                    std::env::split_paths(&dirs).collect(),
                    appdir.as_deref(),
                ))
                .unwrap_or(dirs)
            });
            let handler = match refresh {
                LinkRefresh::Claim => format!("{PORTAL_APP_ID}.desktop"),
                LinkRefresh::HandOver(id) => id,
            };
            for (program, args) in [
                ("update-desktop-database", vec![user_dir.into_os_string()]),
                (
                    "xdg-mime",
                    vec!["default".into(), handler.into(), LINK_MIME_TYPE.into()],
                ),
            ] {
                let mut command = std::process::Command::new(program);
                command
                    .args(args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                if let Some(dirs) = &data_dirs {
                    command.env("XDG_DATA_DIRS", dirs);
                }
                match command.status() {
                    Ok(status) => tracing::info!(program, %status, "refreshed the link handler"),
                    Err(error) => tracing::info!(program, %error, "could not refresh the link handler"),
                }
            }
        });
    if let Err(error) = spawned {
        tracing::info!(%error, "could not start the link handler refresh");
    }
}

/// The user's `mimeapps.list`, where `xdg-mime default` writes.
fn user_mimeapps(config_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    config_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("mimeapps.list"))
}

/// One quoted `Exec` argument. Inside quotes `"`, `` ` ``, `$` and `\` take a
/// backslash; the string escape then doubles every backslash, and `%` (a
/// field code anywhere in the line) becomes `%%`.
fn exec_argument(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    for c in value.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    format!("\"{}\"", quoted.replace('\\', "\\\\").replace('%', "%%"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum DesktopEntry {
    Found,
    Written { opens_links: bool },
    Unavailable,
}

/// Finds or writes the `.desktop` file for [`PORTAL_APP_ID`]. For an AppImage
/// the user's entry is kept equal to the one this launch would write, so it
/// opens links unless another entry does, and follows the AppImage when it
/// moves; any other launch writes the entry only when none exists.
pub fn ensure_desktop_entry(
    user_dir: &Path,
    dirs: &[PathBuf],
    exec: &Path,
    appimage: bool,
) -> DesktopEntry {
    let file = format!("{PORTAL_APP_ID}.desktop");
    let path = user_dir.join(&file);
    let entry = if appimage {
        if dirs
            .iter()
            .any(|dir| dir != user_dir && dir.join(&file).is_file())
        {
            return DesktopEntry::Found;
        }
        let entry = desktop_entry(exec, links_open_elsewhere(dirs).is_none());
        if std::fs::read_to_string(&path).is_ok_and(|current| current == entry) {
            return DesktopEntry::Found;
        }
        entry
    } else {
        if dirs.iter().any(|dir| dir.join(&file).is_file()) {
            return DesktopEntry::Found;
        }
        desktop_entry(exec, false)
    };
    // Written beside the entry and renamed over it, so the desktop never
    // reads half of a rewrite.
    let staged = user_dir.join(format!(".{file}.{}", std::process::id()));
    let written = std::fs::create_dir_all(user_dir)
        .and_then(|()| std::fs::write(&staged, &entry))
        .and_then(|()| std::fs::rename(&staged, &path));
    match written {
        Ok(()) => DesktopEntry::Written {
            opens_links: declares_links(&entry),
        },
        Err(error) => {
            let _ = std::fs::remove_file(&staged);
            tracing::info!(path = %path.display(), %error, "could not write the portal app id's desktop entry");
            DesktopEntry::Unavailable
        }
    }
}

/// The portal can look an entry up before its index has seen the new file and
/// answer "App info not found". Delays before each retry of a new entry.
const NEW_ENTRY_RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(50),
    Duration::from_millis(150),
    Duration::from_millis(400),
    Duration::from_millis(1000),
];

fn app_info_not_found(error: &str) -> bool {
    error.contains("App info not found")
}

/// Registers [`PORTAL_APP_ID`] when the portal has no app id for Cap. Must
/// run before any portal call on the process's portal connection, gpui's
/// appearance read included, and on the runtime that keeps that connection.
pub async fn register() {
    // The desktop harness turns this off to keep covering the tray Stop
    // control, which a terminal launch otherwise no longer needs.
    if std::env::var_os("CAP_GPUI_PORTAL_APP_ID").is_some_and(|value| value == "0") {
        return;
    }
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if let Some(id) = unit_app_id(&cgroup)
        && (id == PACKAGED_APP_ID || id == PORTAL_APP_ID)
    {
        tracing::info!(%id, "portals know Cap from its launcher's unit");
        return;
    }
    let exec = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    let Some(exec) = exec else {
        return;
    };
    let Some((user_dir, dirs)) = application_dirs(
        std::env::var_os("XDG_DATA_HOME"),
        std::env::var_os("XDG_DATA_DIRS"),
        std::env::var_os("HOME"),
    ) else {
        return;
    };
    let appdir = std::env::var_os("APPDIR");
    let appimage = appimage_path(
        std::env::var_os("APPIMAGE"),
        appdir.clone(),
        std::env::current_exe().ok(),
    )
    .is_some();
    let dirs = if appimage {
        outside_appdir(dirs, appdir.as_deref().map(Path::new))
    } else {
        dirs
    };
    let entry = ensure_desktop_entry(&user_dir, &dirs, &exec, appimage);
    match entry {
        DesktopEntry::Unavailable => return,
        DesktopEntry::Written { opens_links } => {
            tracing::info!(opens_links, "wrote Cap's desktop entry");
        }
        DesktopEntry::Found => {}
    }
    if appimage {
        let opens_links = std::fs::read_to_string(user_dir.join(format!("{PORTAL_APP_ID}.desktop")))
            .is_ok_and(|entry| declares_links(&entry));
        let cache = std::fs::read_to_string(user_dir.join("mimeinfo.cache")).ok();
        let defaults = user_mimeapps(std::env::var_os("XDG_CONFIG_HOME"), std::env::var_os("HOME"))
            .and_then(|path| std::fs::read_to_string(path).ok());
        let elsewhere = (!opens_links).then(|| links_open_elsewhere(&dirs)).flatten();
        if let Some(refresh) =
            link_refresh(opens_links, cache.as_deref(), defaults.as_deref(), elsewhere)
        {
            tracing::info!(?refresh, "pointing cap-desktop links at their entry");
            refresh_link_handler(user_dir.clone(), refresh);
        }
    }
    let Ok(app_id) = ashpd::AppID::try_from(PORTAL_APP_ID) else {
        return;
    };
    let mut retries = match entry {
        DesktopEntry::Written { .. } => NEW_ENTRY_RETRY_DELAYS.as_slice(),
        _ => &[],
    }
    .iter();
    let mut attempt = 1;
    loop {
        match tokio::time::timeout(
            Duration::from_secs(3),
            ashpd::register_host_app(app_id.clone()),
        )
        .await
        {
            Ok(Ok(())) => {
                REGISTERED.store(true, std::sync::atomic::Ordering::Release);
                tracing::info!(
                    app_id = PORTAL_APP_ID,
                    attempt,
                    "registered Cap's app id with the portals"
                );
                return;
            }
            Ok(Err(error)) => {
                let error = error.to_string();
                if app_info_not_found(&error)
                    && let Some(delay) = retries.next()
                {
                    tokio::time::sleep(*delay).await;
                    attempt += 1;
                    continue;
                }
                tracing::info!(%error, attempt, "the portals did not take Cap's app id");
                return;
            }
            Err(_) => {
                tracing::info!("the portal registry did not answer");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_units_name_the_app_the_way_the_portal_reads_them() {
        assert_eq!(
            unit_app_id("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-gnome-Cap-4721.scope").as_deref(),
            Some("Cap")
        );
        assert_eq!(
            unit_app_id("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-so.cap.Cap-21974.scope").as_deref(),
            Some("so.cap.Cap")
        );
        assert_eq!(
            unit_app_id("0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.gnome.Ptyxis@1234.service").as_deref(),
            Some("org.gnome.Ptyxis")
        );
        // A terminal's tab, a login shell, an AppImage started from either.
        assert_eq!(
            unit_app_id(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-8d1c.scope"
            ),
            None
        );
        assert_eq!(
            unit_app_id("0::/user.slice/user-1000.slice/session-2.scope"),
            None
        );
        assert_eq!(unit_app_id(""), None);
    }

    #[test]
    fn the_desktop_entry_is_written_once_and_found_anywhere_on_the_data_path() {
        let root = tempfile::tempdir().unwrap();
        let (user, dirs) = application_dirs(
            None,
            Some(root.path().join("system").into_os_string()),
            Some(root.path().join("home").into_os_string()),
        )
        .unwrap();
        assert_eq!(user, root.path().join("home/.local/share/applications"));
        let exec = Path::new(r#"/opt/100% Cap/"beta" $HOME `x`\.AppImage"#);
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, exec, false),
            DesktopEntry::Written { opens_links: false }
        );
        assert_eq!(ensure_desktop_entry(&user, &dirs, exec, false), DesktopEntry::Found);
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(entry.contains("NoDisplay=true"));
        assert!(!entry.contains("MimeType="));
        assert!(entry.contains(
            r#"Exec=env "/opt/100%% Cap/\\"beta\\" \\$HOME \\`x\\`\\\\.AppImage""#
        ));

        // An entry a package installed wins: nothing is written for the user.
        let packaged = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(packaged.path().join("applications")).unwrap();
        std::fs::write(packaged.path().join("applications/so.cap.Cap.desktop"), "x").unwrap();
        let home = tempfile::tempdir().unwrap();
        let (user, dirs) = application_dirs(
            Some(home.path().join("data").into_os_string()),
            Some(packaged.path().as_os_str().to_owned()),
            None,
        )
        .unwrap();
        assert_eq!(ensure_desktop_entry(&user, &dirs, exec, false), DesktopEntry::Found);
        assert_eq!(ensure_desktop_entry(&user, &dirs, exec, true), DesktopEntry::Found);
        assert!(!user.join("so.cap.Cap.desktop").exists());

        // Without a home there is nowhere safe to write.
        assert!(application_dirs(None, None, None).is_none());
        assert!(application_dirs(Some("relative".into()), None, None).is_none());
    }

    #[test]
    fn an_appimage_entry_opens_cap_links_and_follows_a_move() {
        let root = tempfile::tempdir().unwrap();
        let (user, dirs) = application_dirs(
            None,
            Some(root.path().join("system").into_os_string()),
            Some(root.path().join("home").into_os_string()),
        )
        .unwrap();
        let first = Path::new("/home/me/Downloads/Cap.AppImage");
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, first, true),
            DesktopEntry::Written { opens_links: true }
        );
        assert_eq!(ensure_desktop_entry(&user, &dirs, first, true), DesktopEntry::Found);
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(entry.contains("Exec=env /home/me/Downloads/Cap.AppImage %u\n"));
        assert!(entry.contains("MimeType=x-scheme-handler/cap-desktop;\n"));

        // The same AppImage, moved: the entry follows it.
        let moved = Path::new("/home/me/Apps/Cap.AppImage");
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, moved, true),
            DesktopEntry::Written { opens_links: true }
        );
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(entry.contains("Exec=env /home/me/Apps/Cap.AppImage %u\n"));
        assert!(!entry.contains("Downloads"));
        assert_eq!(std::fs::read_dir(&user).unwrap().count(), 1);

        // A path the spec reserves characters in stays quoted.
        let spaced = Path::new("/home/me/My Apps/Cap $1.AppImage");
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, spaced, true),
            DesktopEntry::Written { opens_links: true }
        );
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(entry.contains(r#"Exec=env "/home/me/My Apps/Cap \\$1.AppImage" %u"#));
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, moved, true),
            DesktopEntry::Written { opens_links: true }
        );

        // An entry an earlier version wrote without links is brought up to date.
        std::fs::write(user.join("so.cap.Cap.desktop"), desktop_entry(moved, false)).unwrap();
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, moved, true),
            DesktopEntry::Written { opens_links: true }
        );

        // Any other launch leaves an existing entry as it is.
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, Path::new("/usr/bin/Cap"), false),
            DesktopEntry::Found
        );
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(entry.contains("/home/me/Apps/Cap.AppImage"));
    }

    #[test]
    fn links_stay_with_an_entry_that_already_opens_them() {
        let appimage = Path::new("/home/me/Cap.AppImage");

        // A package's Cap.desktop declares the scheme.
        let root = tempfile::tempdir().unwrap();
        let system = root.path().join("system/applications");
        std::fs::create_dir_all(&system).unwrap();
        std::fs::write(
            system.join("Cap.desktop"),
            "[Desktop Entry]\nExec=Cap %U\nMimeType=application/x-cap-project;x-scheme-handler/cap-desktop\n",
        )
        .unwrap();
        let (user, dirs) = application_dirs(
            None,
            Some(root.path().join("system").into_os_string()),
            Some(root.path().join("home").into_os_string()),
        )
        .unwrap();
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, appimage, true),
            DesktopEntry::Written { opens_links: false }
        );
        let entry = std::fs::read_to_string(user.join("so.cap.Cap.desktop")).unwrap();
        assert!(!entry.contains("MimeType="));
        assert!(!entry.contains("%u"));

        // An integration tool's entry, indexed for the scheme.
        let root = tempfile::tempdir().unwrap();
        let (user, dirs) = application_dirs(
            None,
            Some(root.path().join("system").into_os_string()),
            Some(root.path().join("home").into_os_string()),
        )
        .unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("appimagekit_1f-Cap.desktop"), "x").unwrap();
        std::fs::write(
            user.join("mimeinfo.cache"),
            "[MIME Cache]\nx-scheme-handler/cap-desktop=so.cap.Cap.desktop;appimagekit_1f-Cap.desktop;\n",
        )
        .unwrap();
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, appimage, true),
            DesktopEntry::Written { opens_links: false }
        );

        // A cache that names only Cap's own entry, or an entry that is gone,
        // or the AppImage's own data directory, does not count.
        let root = tempfile::tempdir().unwrap();
        let appdir = root.path().join("mount");
        std::fs::create_dir_all(appdir.join("usr/share/applications")).unwrap();
        std::fs::write(
            appdir.join("usr/share/applications/Cap.desktop"),
            "[Desktop Entry]\nMimeType=x-scheme-handler/cap-desktop\n",
        )
        .unwrap();
        let (user, dirs) = application_dirs(
            None,
            Some(std::env::join_paths([appdir.join("usr/share"), root.path().join("system")]).unwrap()),
            Some(root.path().join("home").into_os_string()),
        )
        .unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("mimeinfo.cache"),
            "[MIME Cache]\nx-scheme-handler/cap-desktop=so.cap.Cap.desktop;removed.desktop;\n",
        )
        .unwrap();
        assert_eq!(links_open_elsewhere(&dirs).as_deref(), Some("Cap.desktop"));
        let dirs = outside_appdir(dirs, Some(&appdir));
        assert_eq!(links_open_elsewhere(&dirs), None);
        assert_eq!(
            ensure_desktop_entry(&user, &dirs, appimage, true),
            DesktopEntry::Written { opens_links: true }
        );
    }

    #[test]
    fn only_a_process_running_from_the_mount_is_the_appimage() {
        let image = Some(OsString::from("/home/me/Cap.AppImage"));
        let mount = Some(OsString::from("/tmp/.mount_Cap1a2b"));
        assert_eq!(
            appimage_path(
                image.clone(),
                mount.clone(),
                Some("/tmp/.mount_Cap1a2b/usr/bin/Cap".into())
            ),
            Some(PathBuf::from("/home/me/Cap.AppImage"))
        );
        // A program Cap started inherits the variables.
        assert_eq!(
            appimage_path(image.clone(), mount.clone(), Some("/usr/bin/Cap".into())),
            None
        );
        assert_eq!(appimage_path(None, mount.clone(), Some("/tmp/.mount_Cap1a2b/usr/bin/Cap".into())), None);
        assert_eq!(appimage_path(image.clone(), None, Some("/usr/bin/Cap".into())), None);
        assert_eq!(
            appimage_path(Some("Cap.AppImage".into()), mount, Some("/tmp/.mount_Cap1a2b/usr/bin/Cap".into())),
            None
        );
    }

    #[test]
    fn link_lookups_follow_the_entry_that_opens_links() {
        let cached = "[MIME Cache]\nx-scheme-handler/cap-desktop=so.cap.Cap.desktop;\n";
        let default = "[Default Applications]\nx-scheme-handler/cap-desktop=so.cap.Cap.desktop\n";
        // Registered: nothing to do on later launches.
        assert_eq!(link_refresh(true, Some(cached), Some(default), None), None);
        // First run, or a refresh that could not run: claim (again).
        assert_eq!(link_refresh(true, None, None, None), Some(LinkRefresh::Claim));
        assert_eq!(link_refresh(true, Some(cached), None, None), Some(LinkRefresh::Claim));
        assert_eq!(link_refresh(true, None, Some(default), None), Some(LinkRefresh::Claim));
        assert_eq!(
            link_refresh(
                true,
                Some(cached),
                Some("x-scheme-handler/cap-desktop=other.desktop;so.cap.Cap.desktop;\n"),
                None
            ),
            Some(LinkRefresh::Claim)
        );
        // A package now opens the links: hand them over while anything still
        // names Cap's entry, then leave them alone.
        let package = Some("Cap.desktop".to_string());
        assert_eq!(
            link_refresh(false, Some(cached), Some(default), package.clone()),
            Some(LinkRefresh::HandOver("Cap.desktop".into()))
        );
        assert_eq!(
            link_refresh(false, None, Some(default), package.clone()),
            Some(LinkRefresh::HandOver("Cap.desktop".into()))
        );
        assert_eq!(
            link_refresh(
                false,
                Some("x-scheme-handler/cap-desktop=Cap.desktop;\n"),
                Some("x-scheme-handler/cap-desktop=Cap.desktop\n"),
                package
            ),
            None
        );
        // Never claimed: nothing to hand over.
        assert_eq!(link_refresh(false, None, None, None), None);
    }

    #[test]
    fn the_defaults_file_is_the_users_config_one() {
        assert_eq!(
            user_mimeapps(Some("/cfg".into()), Some("/home/me".into())),
            Some(PathBuf::from("/cfg/mimeapps.list"))
        );
        assert_eq!(
            user_mimeapps(None, Some("/home/me".into())),
            Some(PathBuf::from("/home/me/.config/mimeapps.list"))
        );
        assert_eq!(user_mimeapps(Some("rel".into()), None), None);
        assert_eq!(user_mimeapps(None, None), None);
    }

    #[test]
    fn windows_follow_the_portal_id_only_on_gnome() {
        assert!(is_gnome("ubuntu:GNOME"));
        assert!(is_gnome("GNOME"));
        assert!(is_gnome("GNOME-Classic:GNOME"));
        assert!(!is_gnome("KDE"));
        assert!(!is_gnome("Hyprland"));
        assert!(!is_gnome("niri"));
        assert!(!is_gnome(""));
    }

    #[test]
    fn only_a_missing_entry_is_retried() {
        assert!(app_info_not_found(
            "ZBus Error: org.freedesktop.portal.Error.Failed: Could not register app ID: App info not found for 'so.cap.Cap'"
        ));
        assert!(!app_info_not_found(
            "ZBus Error: org.freedesktop.portal.Error.Failed: Could not register app ID: Connection already associated with an application ID"
        ));
        assert!(!app_info_not_found(
            "ZBus Error: org.freedesktop.DBus.Error.UnknownMethod: No such interface"
        ));
    }
}
