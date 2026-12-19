use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use gpui::App;
use semver::Version;

use super::{
    IDLE_RETRY_DELAY, RestartPrompt, StagedUpdate, UpdateDownloadPolicy, UpdateScheduler,
    UpdateStatus, installer, set_status, work_in_flight,
};

pub(crate) const BACKGROUND_ARG: &str = "--cap-background-update";

/// Staging folders from an install that never finished (a crash or a kill
/// mid-install) are removed at startup once they are this old.
#[cfg(unix)]
const STALE_STAGING_AGE: std::time::Duration = std::time::Duration::from_secs(10 * 60);

pub(crate) fn supports_auto_install() -> bool {
    #[cfg(target_os = "linux")]
    {
        static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SUPPORTED.get_or_init(|| {
            installer::update_platform()
                .and_then(|platform| installer::ArtifactKind::for_platform(&platform))
                == Ok(installer::ArtifactKind::AppImage)
        })
    }
    #[cfg(not(target_os = "linux"))]
    true
}

fn eligible(scheduler: &UpdateScheduler, version: &Version, epoch: u64) -> bool {
    scheduler.download_policy == UpdateDownloadPolicy::AutoInstall
        && scheduler.download_epoch == epoch
        && scheduler.restart_prompt.prompt == RestartPrompt::None
        && scheduler.pending.channel.is_none()
        && scheduler.staged.is_some()
        && matches!(&scheduler.status, UpdateStatus::Ready { version: ready } if ready == version)
}

/// Everything that holds the prompts (`work_in_flight`), plus work that only
/// an install nobody is watching needs to wait for: a capture being picked or
/// saved, uploads, queued links, Notes and sharing.
pub(crate) fn background_work_in_flight(cx: &mut App) -> bool {
    work_in_flight(cx)
        || crate::library::RecordingInProgress::any()
        || crate::app_windows::capture_in_flight(cx)
        || crate::screenshot::CaptureActivity::in_flight(cx)
        || crate::deeplink::action_queued()
        || crate::recording::studio_thumbnails_pending()
        || crate::upload::queue::uploads_active()
        || crate::automation::work_in_flight()
        || crate::meetings::Meetings::try_global(cx).is_some_and(|m| m.read(cx).work_in_flight())
        || crate::meetings::share::Sharing::try_global(cx)
            .is_some_and(|s| s.read(cx).work_in_flight())
}

fn idle(cx: &mut App) -> bool {
    #[cfg(target_os = "macos")]
    if crate::tray::menu_open() {
        return false;
    }
    #[cfg(target_os = "linux")]
    if crate::tray::host_shown(cx) != Some(true) {
        return false;
    }
    crate::menus::recording_start_allowed(cx)
        && crate::app_windows::only_hidden_main(cx)
        && !background_work_in_flight(cx)
        && !crate::permissions::media_request_pending()
        && !crate::sign_in::SignIn::try_global(cx)
            .is_some_and(|sign_in| sign_in.read(cx).is_pending())
}

pub(super) fn schedule(cx: &mut App) {
    let scheduler = cx.global::<UpdateScheduler>();
    let UpdateStatus::Ready { version } = &scheduler.status else {
        return;
    };
    let epoch = scheduler.download_epoch;
    if !supports_auto_install() || !eligible(scheduler, version, epoch) {
        return;
    }
    let version = version.clone();
    if attempted(&version) {
        ask_instead(
            &version,
            epoch,
            "an earlier automatic install did not finish",
            cx,
        );
        return;
    }
    let task = cx.spawn(async move |cx| {
        // Verified and unpacked once, then kept while Cap waits to be idle.
        let mut prepared = None;
        loop {
            if !cx.update(|cx| eligible(cx.global::<UpdateScheduler>(), &version, epoch)) {
                return;
            }
            if !cx.update(idle)
                || cx
                    .background_executor()
                    .spawn(async { command_line_tools_running() })
                    .await
            {
                cx.background_executor().timer(IDLE_RETRY_DELAY).await;
                continue;
            }
            if prepared.is_none() {
                let Some(staged) = cx.update(|cx| cx.global::<UpdateScheduler>().staged.clone())
                else {
                    return;
                };
                match cx
                    .background_executor()
                    .spawn(async move { prepare(staged) })
                    .await
                {
                    Ok(update) => prepared = Some(update),
                    Err(error) => {
                        cx.update(|cx| ask_instead(&version, epoch, &error, cx));
                        return;
                    }
                }
            }
            // The installer runs from the download cache, possibly long after
            // it was checked, so it is checked again right before it starts.
            #[cfg(windows)]
            {
                let Some(staged) = cx.update(|cx| cx.global::<UpdateScheduler>().staged.clone())
                else {
                    return;
                };
                if let Err(error) = cx
                    .background_executor()
                    .spawn(async move {
                        installer::verify_package(&staged.package, &staged.signature, staged.kind)
                    })
                    .await
                {
                    cx.update(|cx| ask_instead(&version, epoch, &error, cx));
                    return;
                }
            }
            let finished = cx.update(|cx| {
                if !eligible(cx.global::<UpdateScheduler>(), &version, epoch) {
                    return true;
                }
                // A command line tool can start between the check above and
                // now; checking again here keeps the installer from stopping
                // on it after Cap has quit.
                if !idle(cx) || command_line_tools_running() {
                    return false;
                }
                let Some(pause) = crate::upload::queue::pause_if_idle() else {
                    return false;
                };
                if let Err(error) = crate::app_windows::flush_pending_editor_saves(cx) {
                    tracing::warn!(%version, %error, "automatic update deferred; unsaved edits");
                    drop(pause);
                    ask_instead(&version, epoch, &error, cx);
                    return true;
                }
                let Some(update) = prepared.take() else {
                    return true;
                };
                install(update, version.clone(), epoch, pause, cx);
                true
            });
            if finished {
                return;
            }
            cx.background_executor().timer(IDLE_RETRY_DELAY).await;
        }
    });
    cx.global_mut::<UpdateScheduler>().automatic_install = Some(task);
}

/// Store section with the version Cap last tried to install by itself and
/// the version it was running then.
const ATTEMPT_SECTION: &str = "auto_update_attempt";

/// One automatic install per version. If Cap still runs the version it was
/// leaving, that install failed (an installer that stopped, a declined
/// administrator prompt, a full disk), and trying again would quit and reopen
/// Cap in a loop, so it asks instead.
fn attempted(version: &Version) -> bool {
    crate::store::store_section(ATTEMPT_SECTION)
        .get("version")
        .and_then(serde_json::Value::as_str)
        == Some(version.to_string().as_str())
}

fn record_attempt(version: &Version) -> bool {
    let Ok(from) = super::current_version() else {
        return false;
    };
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    crate::store::set_store_value(
        ATTEMPT_SECTION,
        serde_json::json!({
            "version": version.to_string(),
            "from": from.to_string(),
            "at": at,
        }),
    )
}

/// Drops the record once Cap no longer runs the version it was leaving: the
/// install worked, or another version was installed since. Comparing with the
/// version it left keeps a failed downgrade (a switch to an older stable
/// release) recorded too.
pub(super) fn clear_finished_attempt(current: &Version) {
    let section = crate::store::store_section(ATTEMPT_SECTION);
    if section.is_empty() {
        return;
    }
    let from = section
        .get("from")
        .and_then(serde_json::Value::as_str)
        .and_then(|from| Version::parse(from).ok());
    if from.as_ref() != Some(current) {
        crate::store::set_store_value(ATTEMPT_SECTION, serde_json::Value::Null);
    }
}

/// When Cap can't install by itself (an app folder it can't write to, a
/// signing mismatch, an installer that won't start), it falls back to the
/// restart prompt the other policies use. Accepting it takes the regular
/// install path, which asks for an administrator when it needs one.
fn ask_instead(version: &Version, epoch: u64, error: &str, cx: &mut App) {
    tracing::warn!(%version, %error, "automatic install unavailable; asking to restart instead");
    let scheduler = cx.global_mut::<UpdateScheduler>();
    // Called from inside the install task: let it run to its end.
    if let Some(task) = scheduler.automatic_install.take() {
        task.detach();
    }
    if eligible(scheduler, version, epoch) {
        super::prompt_restart(false, cx);
    }
}

fn install(
    update: PreparedUpdate,
    version: Version,
    epoch: u64,
    pause: tokio::sync::OwnedRwLockWriteGuard<()>,
    cx: &mut App,
) {
    if !record_attempt(&version) {
        drop(pause);
        ask_instead(&version, epoch, "could not record the install attempt", cx);
        return;
    }
    let executable = match update.install() {
        Ok(executable) => executable,
        Err(error) => {
            drop(pause);
            ask_instead(&version, epoch, &error, cx);
            return;
        }
    };
    tracing::info!(%version, "applying idle update");
    cx.global_mut::<UpdateScheduler>().upload_pause = Some(pause);
    set_status(
        UpdateStatus::Installing {
            version: version.clone(),
        },
        cx,
    );
    let Some(executable) = executable else {
        crate::menus::quit(crate::menus::QuitSource::UpdateInstaller, cx);
        return;
    };
    // The new version is on disk now. Like the manual path, Cap never keeps
    // running the old version with the new one's helpers beside it: if it
    // can't start the new version, it quits and opens as the new version next
    // time.
    let relaunched =
        crate::permissions::relaunch_executable(&executable, true, cx).or_else(|error| {
            tracing::warn!(%version, %error, "background relaunch failed; trying again");
            crate::permissions::relaunch_executable(&executable, true, cx)
        });
    if let Err(error) = relaunched {
        tracing::error!(%version, %error, "could not relaunch Cap after updating");
        crate::menus::quit(crate::menus::QuitSource::UpdateRelaunchFailed, cx);
    }
}

/// Whether one of this install's command line tools is running (a recording
/// started with `cap record`, an export or the muxer). Replacing the app under
/// it would fail on Windows and mix versions elsewhere. Tools from another
/// install don't count, and neither does `cap mcp serve`: it keeps no state,
/// and the Windows installer ends it itself.
fn command_line_tools_running() -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let Some(folder) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    system
        .processes()
        .values()
        .any(|process| blocks_install(process.name(), process.exe(), process.cmd(), &folder))
}

fn blocks_install(name: &OsStr, exe: Option<&Path>, cmd: &[OsString], folder: &Path) -> bool {
    let name = name.to_string_lossy().to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let cli = name == "cap-cli";
    if !cli && name != "cap-muxer" {
        return false;
    }
    let Some(parent) = exe.and_then(Path::parent) else {
        return false;
    };
    let same_folder = if cfg!(windows) {
        parent.as_os_str().eq_ignore_ascii_case(folder.as_os_str())
    } else {
        parent == folder
    };
    let mcp_server = cli
        && cmd
            .windows(2)
            .any(|pair| pair[0] == "mcp" && pair[1] == "serve");
    same_folder && !mcp_server
}

/// Removes `.cap-update-*` folders that an install which never finished left
/// beside the app bundle or AppImage.
#[cfg(unix)]
pub(super) fn remove_stale_staging() {
    #[cfg(target_os = "macos")]
    let installed = std::env::current_exe().ok().and_then(|executable| {
        executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .map(Path::to_path_buf)
    });
    #[cfg(target_os = "linux")]
    let installed = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    if let Some(parent) = installed.as_deref().and_then(Path::parent) {
        remove_stale_staging_in(parent, STALE_STAGING_AGE);
    }
}

#[cfg(unix)]
fn remove_stale_staging_in(parent: &Path, age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .starts_with(".cap-update-")
        {
            continue;
        }
        let Ok(metadata) = entry.path().symlink_metadata() else {
            continue;
        };
        let old = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed >= age);
        if !metadata.is_dir() || !old {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => {
                tracing::info!(path = %entry.path().display(), "removed a stale update folder")
            }
            Err(error) => {
                tracing::warn!(path = %entry.path().display(), %error, "could not remove a stale update folder")
            }
        }
    }
}

fn prepare(staged: StagedUpdate) -> Result<PreparedUpdate, String> {
    installer::verify_package(&staged.package, &staged.signature, staged.kind)?;
    PreparedUpdate::prepare(staged.package)
}

#[cfg(target_os = "macos")]
fn verify_app_identity(
    current: &std::path::Path,
    replacement: &std::path::Path,
) -> Result<(), String> {
    let identity = std::process::Command::new("/usr/bin/codesign")
        .args(["--display", "-r-"])
        .arg(current)
        .output()
        .map_err(|error| error.to_string())?;
    let requirements = String::from_utf8(identity.stdout).map_err(|error| error.to_string())?;
    let requirement = requirements
        .lines()
        .find_map(|line| line.strip_prefix("designated => "))
        .filter(|value| identity.status.success() && !value.is_empty())
        .ok_or("Could not read Cap's designated requirement")?;
    let verification = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(format!("-R={requirement}"))
        .arg(replacement)
        .output()
        .map_err(|error| error.to_string())?;
    if !verification.status.success() {
        return Err("The update does not match the installed app's signing identity".into());
    }
    Ok(())
}

#[cfg(unix)]
struct PreparedUpdate {
    _staging: tempfile::TempDir,
    original: same_file::Handle,
    replacement: PathBuf,
    destination: PathBuf,
    executable: PathBuf,
}

#[cfg(unix)]
impl PreparedUpdate {
    fn staging(destination: &std::path::Path) -> Result<tempfile::TempDir, String> {
        let parent = destination.parent().ok_or("The app has no parent folder")?;
        tempfile::Builder::new()
            .prefix(".cap-update-")
            .tempdir_in(parent)
            .map_err(|error| error.to_string())
    }

    #[cfg(target_os = "macos")]
    fn prepare(package: PathBuf) -> Result<Self, String> {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let bundle = executable
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .ok_or("This copy of Cap isn't running from an app bundle")?;
        let original = same_file::Handle::from_path(bundle).map_err(|error| error.to_string())?;
        let staging = Self::staging(bundle)?;
        let replacement = installer::extract_app_archive(&package, staging.path())?;
        verify_app_identity(bundle, &replacement)?;
        let relative = executable
            .strip_prefix(bundle)
            .map_err(|error| error.to_string())?;
        if !replacement.join(relative).is_file() {
            return Err("The update is missing the Cap executable".into());
        }
        Ok(Self {
            _staging: staging,
            replacement,
            original,
            destination: bundle.to_path_buf(),
            executable,
        })
    }

    #[cfg(target_os = "linux")]
    fn prepare(package: PathBuf) -> Result<Self, String> {
        let destination = std::env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Cap is not running from an AppImage")?;
        let original =
            same_file::Handle::from_path(&destination).map_err(|error| error.to_string())?;
        let staging = Self::staging(&destination)?;
        let replacement = staging.path().join("Cap.AppImage");
        installer::install_appimage(&package, &replacement)?;
        Ok(Self {
            _staging: staging,
            replacement,
            original,
            executable: destination.clone(),
            destination,
        })
    }

    fn install(self) -> Result<Option<PathBuf>, String> {
        let current =
            same_file::Handle::from_path(&self.destination).map_err(|error| error.to_string())?;
        if current != self.original {
            return Err("Cap was replaced while the update was being prepared".into());
        }
        #[cfg(target_os = "macos")]
        {
            use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
            let from = CString::new(self.replacement.as_os_str().as_bytes())
                .map_err(|error| error.to_string())?;
            let to = CString::new(self.destination.as_os_str().as_bytes())
                .map_err(|error| error.to_string())?;
            if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            // The old bundle is in the staging folder now, and this process
            // still runs from it until it quits.
            remove_after_exit(self._staging.keep());
        }
        #[cfg(target_os = "linux")]
        std::fs::rename(&self.replacement, &self.destination).map_err(|error| error.to_string())?;
        Ok(Some(self.executable))
    }
}

/// Removes `folder` once this process has exited. If the helper can't start,
/// the stale staging cleanup removes it on a later start.
#[cfg(target_os = "macos")]
fn remove_after_exit(folder: PathBuf) {
    let spawned = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /bin/rm -rf -- "$2""#,
            "cap-update-cleanup",
        ])
        .arg(std::process::id().to_string())
        .arg(&folder)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    if let Err(error) = spawned {
        tracing::warn!(path = %folder.display(), %error, "could not schedule removing the previous version");
    }
}

#[cfg(windows)]
struct PreparedUpdate(PathBuf);

/// Runs the silent installer and waits for it. If Cap isn't running from its
/// install folder a few seconds after the installer ends, it opens Cap again
/// in the background: the installer stops without reopening Cap when a
/// command line tool from the install starts at the last moment, or when the
/// user declines an administrator prompt. Paths arrive through the
/// environment so no quoting can break the command.
#[cfg(windows)]
const INSTALL_WATCHER: &str = r#"$installer = $null
try { $installer = Start-Process -FilePath $env:CAP_UPDATE_INSTALLER -ArgumentList $env:CAP_UPDATE_ARGUMENTS -PassThru } catch { }
if ($installer) { while (Get-Process -Id $installer.Id -ErrorAction SilentlyContinue) { Start-Sleep -Milliseconds 500 } }
Start-Sleep -Seconds 5
$app = [IO.Path]::GetFullPath($env:CAP_UPDATE_APP)
$name = [IO.Path]::GetFileName($app)
$running = @(Get-CimInstance Win32_Process -Filter "Name = '$name'" -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -and ([IO.Path]::GetFullPath($_.ExecutablePath) -eq $app) })
if ($running.Count -eq 0 -and (Test-Path -LiteralPath $app)) { Start-Process -FilePath $app -ArgumentList $env:CAP_UPDATE_RELAUNCH }"#;

#[cfg(windows)]
impl PreparedUpdate {
    fn prepare(package: PathBuf) -> Result<Self, String> {
        Ok(Self(package))
    }

    fn install(self) -> Result<Option<PathBuf>, String> {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let app = std::env::current_exe().map_err(|error| error.to_string())?;
        let powershell = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        std::process::Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", INSTALL_WATCHER])
            .env("CAP_UPDATE_INSTALLER", &self.0)
            .env(
                "CAP_UPDATE_ARGUMENTS",
                format!("/S /R /UPDATE /ARGS {BACKGROUND_ARG}"),
            )
            .env("CAP_UPDATE_APP", &app)
            .env("CAP_UPDATE_RELAUNCH", BACKGROUND_ARG)
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(|error| format!("Windows could not start the installer: {error}"))?;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::installer::ArtifactKind;
    use crate::store::UpdateChannel;

    #[gpui::test]
    fn opting_out_or_changing_channels_invalidates_a_ready_update(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            super::super::schedule_startup_check(cx);
            let version = Version::new(8, 0, 1);
            let scheduler = cx.global_mut::<UpdateScheduler>();
            scheduler.status = UpdateStatus::Ready {
                version: version.clone(),
            };
            let epoch = scheduler.download_epoch;
            scheduler.download_policy = UpdateDownloadPolicy::AutoInstall;
            assert!(!eligible(scheduler, &version, epoch));
            scheduler.staged = Some(StagedUpdate {
                kind: ArtifactKind::AppArchive,
                package: directory.path().join("no-package"),
                signature: String::new(),
            });
            assert!(eligible(scheduler, &version, epoch));
            assert!(!eligible(scheduler, &Version::new(8, 0, 2), epoch));
            scheduler.restart_prompt.request(false, true);
            assert!(!eligible(scheduler, &version, epoch));
            scheduler.restart_prompt.dialog_closed();
            for policy in [
                UpdateDownloadPolicy::Auto,
                UpdateDownloadPolicy::Manual,
                UpdateDownloadPolicy::Never,
            ] {
                super::super::update_download_policy_changed(policy, cx);
                assert!(!eligible(cx.global::<UpdateScheduler>(), &version, epoch));
            }
            super::super::update_download_policy_changed(UpdateDownloadPolicy::AutoInstall, cx);
            assert!(eligible(cx.global::<UpdateScheduler>(), &version, epoch));
            super::super::update_channel_changed(UpdateChannel::Nightly, cx);
            let scheduler = cx.global::<UpdateScheduler>();
            assert!(scheduler.automatic_install.is_none());
            assert!(scheduler.staged.is_none());
            assert!(!eligible(scheduler, &version, epoch));
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn a_version_cap_already_tried_to_install_asks_instead_of_trying_again(
        cx: &mut gpui::TestAppContext,
    ) {
        if !supports_auto_install() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            super::super::schedule_startup_check(cx);
            // Busy, so a restart prompt waits instead of opening a dialog.
            let session = crate::session::RecordingSession::init(cx);
            session.update(cx, |session, _| {
                session.phase = crate::session::Phase::Recording { paused: false }
            });
            let version = Version::new(8, 1, 2);
            for (recorded, already_tried) in
                [(Version::new(8, 1, 1), false), (version.clone(), true)]
            {
                assert!(record_attempt(&recorded));
                let scheduler = cx.global_mut::<UpdateScheduler>();
                scheduler.automatic_install = None;
                scheduler.restart_prompt = super::super::RestartPromptState::default();
                scheduler.download_policy = UpdateDownloadPolicy::AutoInstall;
                scheduler.staged = Some(StagedUpdate {
                    kind: ArtifactKind::AppArchive,
                    package: directory.path().join("no-package"),
                    signature: String::new(),
                });
                scheduler.status = UpdateStatus::Ready {
                    version: version.clone(),
                };
                schedule(cx);
                let scheduler = cx.global::<UpdateScheduler>();
                assert_eq!(scheduler.automatic_install.is_some(), !already_tried);
                assert_eq!(
                    matches!(
                        scheduler.restart_prompt.prompt,
                        RestartPrompt::Waiting { manual: false, .. }
                    ),
                    already_tried
                );
            }
            cx.global_mut::<UpdateScheduler>().automatic_install = None;
            // Still running the version it left: the record stays, also for
            // a target older than this build (a switch to stable).
            let running = super::super::current_version().unwrap();
            for target in [version.clone(), Version::new(0, 0, 1)] {
                assert!(record_attempt(&target));
                clear_finished_attempt(&running);
                assert!(attempted(&target));
                clear_finished_attempt(&target);
                assert!(!attempted(&target));
            }
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[gpui::test]
    fn policy_changes_cancel_only_scheduled_restart_waits(cx: &mut gpui::TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        cx.update(|cx| {
            super::super::schedule_startup_check(cx);
            // Busy, so the restart prompt waits instead of opening a dialog.
            let session = crate::session::RecordingSession::init(cx);
            session.update(cx, |session, _| {
                session.phase = crate::session::Phase::Recording { paused: false }
            });
            for policy in [
                UpdateDownloadPolicy::Never,
                UpdateDownloadPolicy::AutoInstall,
            ] {
                for manual in [false, true] {
                    super::super::update_download_policy_changed(UpdateDownloadPolicy::Auto, cx);
                    cx.global_mut::<UpdateScheduler>().staged = Some(StagedUpdate {
                        kind: ArtifactKind::AppArchive,
                        package: directory.path().join("no-package"),
                        signature: String::new(),
                    });
                    super::super::download_ready(Version::new(8, 1, 2), false, cx);
                    let epoch = cx.global::<UpdateScheduler>().restart_prompt.wait_epoch;
                    if manual {
                        super::super::check_manually(cx);
                    }
                    super::super::update_download_policy_changed(policy, cx);
                    let scheduler = cx.global_mut::<UpdateScheduler>();
                    assert_eq!(
                        scheduler.automatic_install.is_some(),
                        !manual
                            && policy == UpdateDownloadPolicy::AutoInstall
                            && supports_auto_install()
                    );
                    assert_eq!(
                        scheduler.restart_prompt.take_wait(epoch),
                        manual.then_some(true)
                    );
                }
            }
        });
        crate::store::set_test_tauri_store_path(None);
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn background_install_waits_for_every_other_window_to_close(cx: &mut gpui::TestAppContext) {
        use crate::{
            app_windows, feeds::Feeds, main_window::MainWindow, media_access::MediaAccess,
            session::RecordingSession, sign_in::SignIn,
        };
        use gpui::{px, size};

        let directory = tempfile::tempdir().unwrap();
        crate::store::set_test_tauri_store_path(Some(directory.path().join("store")));
        let session = cx.update(|cx| {
            SignIn::init(cx);
            Feeds::init(cx);
            MediaAccess::init(cx);
            RecordingSession::init(cx)
        });
        let main = cx.open_window(size(px(420.), px(500.)), |window, cx| {
            MainWindow::new(session, window, cx)
        });
        cx.update(|cx| {
            app_windows::register_windows(main, cx);
            assert!(app_windows::only_hidden_main(cx));
        });
        let other = cx.open_window(size(px(200.), px(200.)), |_, _| gpui::Empty);
        assert!(!cx.update(app_windows::only_hidden_main));
        other
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        assert!(cx.update(app_windows::only_hidden_main));
        crate::store::set_test_tauri_store_path(None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn automatic_mac_updates_must_satisfy_the_installed_designated_requirement() {
        let directory = tempfile::tempdir().unwrap();
        let signed = |name: &str, identifier: &str| {
            let target = directory.path().join(name);
            std::fs::copy("/usr/bin/true", &target).unwrap();
            let result = std::process::Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-", "--identifier", identifier, "-r"])
                .arg(format!("=designated => identifier \"{identifier}\""))
                .arg(&target)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            target
        };
        let original = signed("Installed app", "so.cap.fixture");
        let same = signed("Updated app", "so.cap.fixture");
        let different = signed("Other app", "so.cap.other");
        verify_app_identity(&original, &same).unwrap();
        assert!(verify_app_identity(&original, &different).is_err());
        std::fs::write(&same, "invalid").unwrap();
        assert!(verify_app_identity(&original, &same).is_err());
        assert!(verify_app_identity(&same, &original).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn prepared_bundle_is_discardable_until_the_atomic_swap() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("Cap.app");
        let executable = destination.join("Contents/MacOS/Cap");
        let stage = || {
            let staging = PreparedUpdate::staging(&destination).unwrap();
            let replacement = staging.path().join("Cap.app");
            std::fs::create_dir_all(replacement.join("Contents/MacOS")).unwrap();
            std::fs::write(replacement.join("Contents/MacOS/Cap"), "new").unwrap();
            PreparedUpdate {
                _staging: staging,
                replacement,
                original: same_file::Handle::from_path(&destination).unwrap(),
                destination: destination.clone(),
                executable: executable.clone(),
            }
        };
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "old").unwrap();
        let cancelled = stage();
        let replacement = cancelled.replacement.clone();
        drop(cancelled);
        assert!(!replacement.exists());
        let stale = stage();
        let ready = stage();
        assert_eq!(std::fs::read_to_string(&executable).unwrap(), "old");
        let previous = ready.replacement.join("Contents/MacOS/Cap");
        assert_eq!(ready.install().unwrap().as_ref(), Some(&executable));
        assert!(stale.install().is_err());
        assert_eq!(std::fs::read_to_string(executable).unwrap(), "new");
        // This process is still running, so the old bundle stays.
        assert_eq!(std::fs::read_to_string(previous).unwrap(), "old");
    }

    #[test]
    fn only_this_installs_command_line_tools_hold_an_automatic_install() {
        let folder = PathBuf::from(if cfg!(windows) {
            r"C:\Users\me\AppData\Local\Cap"
        } else {
            "/Applications/Cap.app/Contents/MacOS"
        });
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let cli = folder.join(format!("cap-cli{suffix}"));
        let muxer = folder.join(format!("cap-muxer{suffix}"));
        let record = [OsString::from("cap-cli"), OsString::from("record")];
        let mcp = [
            OsString::from("cap-cli"),
            OsString::from("mcp"),
            OsString::from("serve"),
        ];
        assert!(blocks_install(
            cli.file_name().unwrap(),
            Some(&cli),
            &record,
            &folder
        ));
        assert!(!blocks_install(
            cli.file_name().unwrap(),
            Some(&cli),
            &mcp,
            &folder
        ));
        assert!(blocks_install(
            muxer.file_name().unwrap(),
            Some(&muxer),
            &[],
            &folder
        ));
        let elsewhere = PathBuf::from(if cfg!(windows) {
            r"C:\Tools\Cap"
        } else {
            "/Users/me/Applications/Cap.app/Contents/MacOS"
        })
        .join(cli.file_name().unwrap());
        assert!(!blocks_install(
            cli.file_name().unwrap(),
            Some(&elsewhere),
            &record,
            &folder
        ));
        assert!(!blocks_install(
            cli.file_name().unwrap(),
            None,
            &record,
            &folder
        ));
        let app = folder.join(format!("Cap{suffix}"));
        assert!(!blocks_install(
            app.file_name().unwrap(),
            Some(&app),
            &[],
            &folder
        ));
        #[cfg(windows)]
        {
            let upper = PathBuf::from(r"C:\USERS\ME\APPDATA\LOCAL\CAP\CAP-CLI.EXE");
            assert!(blocks_install(
                upper.file_name().unwrap(),
                Some(&upper),
                &record,
                &folder
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn stale_update_folders_beside_the_app_are_removed() {
        let parent = tempfile::tempdir().unwrap();
        let automatic = parent.path().join(".cap-update-abc123");
        let manual = parent.path().join(".cap-update-4242-0");
        let app = parent.path().join("Cap.app");
        let note = parent.path().join(".cap-update-note");
        for directory in [&automatic, &manual, &app] {
            std::fs::create_dir_all(directory.join("Contents")).unwrap();
        }
        std::fs::write(&note, "kept").unwrap();
        remove_stale_staging_in(parent.path(), std::time::Duration::from_secs(3600));
        assert!(automatic.exists() && manual.exists());
        remove_stale_staging_in(parent.path(), std::time::Duration::ZERO);
        assert!(!automatic.exists() && !manual.exists());
        assert!(app.exists() && note.exists());
    }
}
