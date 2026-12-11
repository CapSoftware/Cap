use std::{
    collections::HashMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, ensure};
use ashpd::zbus::{self, fdo::DBusProxy, names::BusName, zvariant::OwnedValue};
use tokio::{sync::watch, time::timeout};

const PENDING: &str = ".cap-enable-on-login";
const UUID: &str = "recording-controls@cap.so";
const SHELL: &str = "org.gnome.Shell";
const PATH: &str = "/org/gnome/Shell";
const EXTENSIONS: &str = "org.gnome.Shell.Extensions";
const CONTROLS: &str = "so.cap.RecordingControls";
const BUNDLE: [(&str, &[u8]); 2] = [
    (
        "extension.js",
        include_bytes!("linux_controls_gnome/extension.js"),
    ),
    (
        "metadata.json",
        include_bytes!("linux_controls_gnome/metadata.json"),
    ),
];

#[derive(Debug)]
pub(crate) struct LoginRequired;

impl std::fmt::Display for LoginRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sign out of GNOME and back in to finish setting up recording controls.")
    }
}

impl std::error::Error for LoginRequired {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Status {
    Waiting,
    Ready,
    Visible,
    Lost,
}

pub(crate) struct Guard {
    app_id: String,
    active: watch::Sender<bool>,
    status: watch::Receiver<Status>,
}

impl Guard {
    pub(crate) fn app_id(&self) -> &str {
        &self.app_id
    }

    pub(crate) fn status(&self) -> Status {
        if self.status.has_changed().is_err() {
            Status::Lost
        } else {
            *self.status.borrow()
        }
    }

    pub(crate) fn recording_started(&self) {
        self.active.send_if_modified(|active| {
            if *active {
                return false;
            }
            *active = true;
            true
        });
    }
}

fn supports(version: &str) -> bool {
    matches!(
        version.split('.').next(),
        Some("46" | "47" | "48" | "49" | "50")
    )
}

fn extension_matches(root: &Path) -> bool {
    root.symlink_metadata().is_ok_and(|meta| meta.is_dir())
        && BUNDLE.iter().all(|(name, bytes)| {
            let file = root.join(name);
            file.symlink_metadata()
                .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
                && fs::read(&file).is_ok_and(|contents| contents == *bytes)
        })
}

fn install(root: &Path) -> Result<()> {
    let parent = root.parent().context("invalid extension directory")?;
    fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    for (name, bytes) in BUNDLE {
        fs::write(staging.path().join(name), bytes)?;
    }
    fs::write(staging.path().join(PENDING), UUID)?;
    let from = std::ffi::CString::new(staging.path().as_os_str().as_encoded_bytes())?;
    let to = std::ffi::CString::new(root.as_os_str().as_encoded_bytes())?;
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn consume_pending(root: &Path) -> bool {
    let marker = root.join(PENDING);
    marker
        .symlink_metadata()
        .is_ok_and(|info| info.is_file() && info.len() == UUID.len() as u64)
        && fs::read_to_string(&marker).is_ok_and(|value| value == UUID)
        && fs::remove_file(marker).is_ok()
}

async fn manually_disabled() -> Result<bool> {
    let settings = tokio::process::Command::new("/usr/bin/gsettings")
        .args(["get", "org.gnome.shell", "disabled-extensions"])
        .kill_on_drop(true)
        .output()
        .await?;
    ensure!(
        settings.status.success(),
        "GNOME extension settings unavailable"
    );
    Ok(String::from_utf8(settings.stdout)?.contains(UUID))
}

struct Shell {
    bus: zbus::Connection,
    owner: String,
    root: PathBuf,
}

impl Shell {
    async fn connect() -> Result<Self> {
        ensure!(
            crate::app_windows::uses_wayland() && crate::linux_portal_id::is_gnome_session(),
            "GNOME Wayland required"
        );
        let bus = zbus::Connection::session().await?;
        let daemon = DBusProxy::new(&bus).await?;
        let owner = daemon
            .get_name_owner(BusName::try_from(SHELL)?)
            .await?
            .to_string();
        let pid = daemon
            .get_connection_unix_process_id(BusName::try_from(owner.as_str())?)
            .await?;
        let peer = fs::metadata(format!("/proc/{pid}/exe"))?;
        let shell = fs::metadata("/usr/bin/gnome-shell")?;
        ensure!(
            peer.dev() == shell.dev() && peer.ino() == shell.ino() && shell.uid() == 0,
            "GNOME Shell owner changed"
        );
        let proxy = zbus::Proxy::new(&bus, owner.as_str(), PATH, EXTENSIONS).await?;
        ensure!(
            supports(&proxy.get_property::<String>("ShellVersion").await?),
            "unsupported Shell version"
        );
        ensure!(
            proxy.get_property::<bool>("UserExtensionsEnabled").await?,
            "GNOME extensions are turned off"
        );
        let root = dirs::data_dir()
            .context("GNOME data directory unavailable")?
            .join("gnome-shell/extensions")
            .join(UUID);
        ensure!(root.is_absolute(), "invalid GNOME data directory");
        Ok(Self { bus, owner, root })
    }

    async fn check(&self) -> Result<Option<bool>> {
        let info: HashMap<String, OwnedValue> =
            zbus::Proxy::new(&self.bus, self.owner.as_str(), PATH, EXTENSIONS)
                .await?
                .call("GetExtensionInfo", &(UUID,))
                .await?;
        if info.is_empty() {
            ensure!(
                !self.root.try_exists()? || extension_matches(&self.root),
                "another extension is installed"
            );
            return Ok(None);
        }
        let path = info
            .get("path")
            .and_then(|value| <&str>::try_from(value).ok())
            .context("unknown extension path")?;
        ensure!(
            self.root == Path::new(path) && extension_matches(&self.root),
            "unexpected GNOME extension"
        );
        let active = info
            .get("state")
            .and_then(|value| f64::try_from(value).ok())
            == Some(1.);
        Ok(Some(active))
    }

    async fn activate(&self, allow_enable: bool) -> Result<()> {
        let Some(active) = self.check().await? else {
            if !self.root.try_exists()? {
                ensure!(allow_enable, "GNOME extension is missing");
                install(&self.root)?;
            }
            return Err(LoginRequired.into());
        };
        // Shell discovers a local extension at login. Consume its original opt-in
        // once and respect a disable in Extensions, including before the next start.
        let first_login = consume_pending(&self.root);
        if active {
            return Ok(());
        }
        ensure!(
            allow_enable || (first_login && !manually_disabled().await?),
            "GNOME extension is disabled"
        );
        let enabled: bool = zbus::Proxy::new(&self.bus, self.owner.as_str(), PATH, EXTENSIONS)
            .await?
            .call("EnableExtension", &(UUID,))
            .await?;
        ensure!(enabled, "GNOME declined to enable recording controls");
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if self.check().await? == Some(true) {
                return Ok(());
            }
        }
        anyhow::bail!("GNOME controls did not activate")
    }

    async fn controls(&self) -> Result<zbus::Proxy<'_>> {
        Ok(zbus::Proxy::new(
            &self.bus,
            self.owner.as_str(),
            "/so/cap/RecordingControls",
            CONTROLS,
        )
        .await?)
    }

    async fn run(self, mut states: watch::Receiver<bool>, status: watch::Sender<Status>) {
        let Ok(proxy) = self.controls().await else {
            return;
        };
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                changed = states.changed() => if changed.is_err() {break;},
                _ = interval.tick() => {}
            }
            let active = *states.borrow_and_update();
            let Ok(Ok(reply)) = timeout(
                Duration::from_secs(2),
                proxy.call_method("Update", &(active,)),
            )
            .await
            else {
                break;
            };
            if reply.header().sender().map(|name| name.as_str()) != Some(self.owner.as_str()) {
                break;
            }
            let Ok(answer) = reply.body().deserialize::<String>() else {
                break;
            };
            let current = *status.borrow();
            let next = match answer.as_str() {
                "waiting" if current == Status::Waiting && !active => Status::Waiting,
                "ready" if current != Status::Visible => Status::Ready,
                "visible" if active => Status::Visible,
                _ => break,
            };
            status.send_replace(next);
        }
        status.send_replace(Status::Lost);
        let _ = timeout(Duration::from_secs(1), proxy.call_method("End", &())).await;
    }
}

pub(crate) async fn fit_camera(width: u32, height: u32) {
    let _ = timeout(Duration::from_millis(800), async {
        let shell = Shell::connect().await?;
        if shell.check().await? == Some(true) {
            shell
                .controls()
                .await?
                .call_method("FitCamera", &(width, height))
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await;
}

pub(crate) async fn available() -> bool {
    timeout(Duration::from_millis(800), async {
        Shell::connect().await?.check().await
    })
    .await
    .is_ok_and(|result| result.is_ok())
}

pub(crate) async fn prepare(allow_enable: bool) -> Result<Guard> {
    timeout(Duration::from_secs(4), async {
        let shell = Shell::connect().await?;
        shell.activate(allow_enable).await?;
        let mut nonce = [0u8; 16];
        getrandom::getrandom(&mut nonce)
            .map_err(|e| anyhow::anyhow!("could not reserve controls identity: {e}"))?;
        let app_id = format!(
            "so.cap.Cap.RecordingControls.u{:032x}",
            u128::from_ne_bytes(nonce)
        );
        let accepted: bool = shell
            .controls()
            .await?
            .call("Begin", &(app_id.as_str(),))
            .await?;
        ensure!(accepted, "another recording owns the controls");
        let (active, states) = watch::channel(false);
        let (statuses, status) = watch::channel(Status::Waiting);
        tokio::spawn(shell.run(states, statuses));
        Ok(Guard {
            app_id,
            active,
            status,
        })
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_a_separate_monitor_repaint() {
        for version in ["46.0", "47.2", "48.1", "49.0", "50.1"] {
            assert!(supports(version));
        }
        for version in ["", "45.9", "51.0", "500.0", "50-test", "gnome"] {
            assert!(!supports(version));
        }
    }

    #[test]
    fn installs_only_once_and_consumes_the_first_login_once() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("extensions").join(UUID);
        install(&root).unwrap();
        assert!(extension_matches(&root));
        assert!(consume_pending(&root));
        assert!(!consume_pending(&root));
        assert!(install(&root).is_err());
        assert!(!consume_pending(&root));
        fs::write(root.join("extension.js"), "unrelated").unwrap();
        assert!(!extension_matches(&root));
        assert!(install(&root).is_err());
        assert_eq!(
            fs::read_to_string(root.join("extension.js")).unwrap(),
            "unrelated"
        );
    }

    #[test]
    fn linked_bundles_and_replaced_markers_are_left_alone() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("extensions").join(UUID);
        install(&root).unwrap();
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(!extension_matches(&link));
        assert!(install(&link).is_err());
        let marker = root.join(PENDING);
        let other = temp.path().join("other");
        fs::rename(&marker, &other).unwrap();
        std::os::unix::fs::symlink(&other, &marker).unwrap();
        assert!(!consume_pending(&root));
        assert_eq!(fs::read_to_string(&other).unwrap(), UUID);
        assert!(marker.is_symlink());
    }
}
