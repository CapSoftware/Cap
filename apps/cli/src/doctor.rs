use serde::Serialize;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::time::Duration;

use crate::{OutputFormat, write_json};

/// Version of the machine-readable JSON contracts the CLI emits. Bump on breaking changes so an
/// agent can detect drift via `cap version`/`cap doctor`. Version 3 adds the Linux desktop portal
/// checks (`screenCastPortal`, `screenshotPortal`, `globalShortcutsPortal`, `remoteDesktopPortal`)
/// and the Linux-only `portals` field to `cap doctor`.
pub const SCHEMA_VERSION: u32 = 3;

#[cfg(windows)]
const BINARY_SUFFIX: &str = ".exe";
#[cfg(not(windows))]
const BINARY_SUFFIX: &str = "";

const BUNDLED_BINARIES: [&str; 2] = ["cap-cli", "cap-muxer"];

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Distribution {
    Bundled,
    Development,
    Unknown,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    pub os: &'static str,
    pub arch: &'static str,
    pub family: &'static str,
}

impl PlatformInfo {
    fn current() -> Self {
        Self {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            family: std::env::consts::FAMILY,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BinaryRef {
    pub name: String,
    pub path: String,
    pub present: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleInfo {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionInfo {
    pub schema_version: u32,
    pub name: &'static str,
    pub version: &'static str,
    pub platform: PlatformInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executable_path: Option<String>,
    pub distribution: Distribution,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle: Option<BundleInfo>,
    pub bundled_binaries: Vec<BinaryRef>,
}

impl VersionInfo {
    pub fn collect() -> Self {
        // The CLI is normally invoked through the installed shim (a symlink), and on macOS
        // `current_exe()` returns that symlink path verbatim — so resolve it to the real binary before
        // deriving distribution/bundle/sidecar paths, which all live next to the real executable.
        let exe = std::env::current_exe()
            .ok()
            .map(|exe| std::fs::canonicalize(&exe).unwrap_or(exe));
        let distribution = exe
            .as_deref()
            .map(distribution)
            .unwrap_or(Distribution::Unknown);

        Self {
            schema_version: SCHEMA_VERSION,
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            platform: PlatformInfo::current(),
            executable_path: exe.as_deref().map(display_path),
            distribution,
            bundle: exe.as_deref().and_then(bundle_info),
            bundled_binaries: exe.as_deref().map(sibling_binaries).unwrap_or_default(),
        }
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn sibling_path(exe: &Path, name: &str) -> Option<PathBuf> {
    exe.parent()
        .map(|dir| dir.join(format!("{name}{BINARY_SUFFIX}")))
}

fn sibling_binaries(exe: &Path) -> Vec<BinaryRef> {
    BUNDLED_BINARIES
        .into_iter()
        .filter_map(|name| {
            let path = sibling_path(exe, name)?;
            Some(BinaryRef {
                name: name.to_string(),
                present: path.exists(),
                path: display_path(&path),
            })
        })
        .collect()
}

fn in_app_bundle(exe: &Path) -> bool {
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    macos_dir.file_name().is_some_and(|n| n == "MacOS")
        && macos_dir
            .parent()
            .and_then(|p| p.file_name())
            .is_some_and(|n| n == "Contents")
}

fn in_target_dir(exe: &Path) -> bool {
    let components: Vec<_> = exe
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    let has_target = components.contains(&"target");
    let has_profile = components.iter().any(|c| *c == "debug" || *c == "release");
    has_target && has_profile
}

fn distribution(exe: &Path) -> Distribution {
    // A real bundle never runs from a `target/{debug,release}` directory, so the
    // cargo-output location is the most reliable dev signal even when the bundled
    // sidecars happen to have been copied alongside the dev binary.
    if in_app_bundle(exe) {
        return Distribution::Bundled;
    }
    if in_target_dir(exe) {
        return Distribution::Development;
    }

    let bundled = sibling_path(exe, "cap-exporter").is_some_and(|p| p.exists())
        || sibling_path(exe, "cap-muxer").is_some_and(|p| p.exists());

    if bundled {
        Distribution::Bundled
    } else {
        Distribution::Unknown
    }
}

fn bundle_info(exe: &Path) -> Option<BundleInfo> {
    if !in_app_bundle(exe) {
        return None;
    }

    // exe = <App>.app/Contents/MacOS/<bin>
    let app_root = exe.parent()?.parent()?.parent()?;
    if !app_root
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return None;
    }

    let info_plist = app_root.join("Contents/Info.plist");
    let version = std::fs::read_to_string(&info_plist)
        .ok()
        .and_then(|plist| plist_string_value(&plist, "CFBundleShortVersionString"));

    Some(BundleInfo {
        path: display_path(app_root),
        version,
    })
}

fn plist_string_value(plist: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let after_key = &plist[plist.find(&key_tag)? + key_tag.len()..];
    let open = "<string>";
    let start = after_key.find(open)? + open.len();
    let end = after_key[start..].find("</string>")?;
    Some(after_key[start..start + end].trim().to_string())
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    Unknown,
}

/// Closed vocabulary of diagnostic check ids. Pinned by a test so agents can branch on a stable set;
/// adding/renaming a variant is a schema change (bump `SCHEMA_VERSION`).
#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CheckId {
    Ffmpeg,
    ScreenRecordingPermission,
    #[cfg(target_os = "macos")]
    ScreenCaptureKit,
    #[cfg(target_os = "linux")]
    ScreenCastPortal,
    #[cfg(target_os = "linux")]
    ScreenshotPortal,
    #[cfg(target_os = "linux")]
    GlobalShortcutsPortal,
    #[cfg(target_os = "linux")]
    RemoteDesktopPortal,
    CliInstall,
}

impl CheckId {
    fn label(self) -> &'static str {
        match self {
            Self::Ffmpeg => "ffmpeg",
            Self::ScreenRecordingPermission => "screenRecordingPermission",
            #[cfg(target_os = "macos")]
            Self::ScreenCaptureKit => "screenCaptureKit",
            #[cfg(target_os = "linux")]
            Self::ScreenCastPortal => "screenCastPortal",
            #[cfg(target_os = "linux")]
            Self::ScreenshotPortal => "screenshotPortal",
            #[cfg(target_os = "linux")]
            Self::GlobalShortcutsPortal => "globalShortcutsPortal",
            #[cfg(target_os = "linux")]
            Self::RemoteDesktopPortal => "remoteDesktopPortal",
            Self::CliInstall => "cliInstall",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub id: CheckId,
    pub status: CheckStatus,
    pub message: String,
}

#[derive(Serialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum PermissionStatus {
    #[cfg(target_os = "macos")]
    Granted,
    #[cfg(target_os = "macos")]
    Denied,
    #[cfg(target_os = "macos")]
    NotDetermined,
    Unknown,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    pub screen_recording: PermissionStatus,
    pub camera: PermissionStatus,
    pub microphone: PermissionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[cfg(target_os = "macos")]
fn permissions() -> Permissions {
    use cidre::av;

    macro_rules! media_status {
        ($media:expr) => {
            match av::CaptureDevice::authorization_status_for_media_type($media) {
                Ok(av::AuthorizationStatus::NotDetermined) => PermissionStatus::NotDetermined,
                Ok(av::AuthorizationStatus::Authorized) => PermissionStatus::Granted,
                Ok(_) => PermissionStatus::Denied,
                Err(_) => PermissionStatus::Unknown,
            }
        };
    }

    let screen_recording = if scap_screencapturekit::has_permission() {
        PermissionStatus::Granted
    } else {
        PermissionStatus::Denied
    };

    Permissions {
        screen_recording,
        camera: media_status!(av::MediaType::video()),
        microphone: media_status!(av::MediaType::audio()),
        reason: None,
    }
}

#[cfg(target_os = "linux")]
fn linux_permissions(
    session: cap_utils::linux_portals::SessionType,
    has_display: bool,
) -> (Permissions, Check) {
    use cap_utils::linux_portals::SessionType;

    let reason = match (session, has_display) {
        (SessionType::Unknown, _) => {
            "No desktop session detected. Run Cap in an X11 or Wayland session"
        }
        (SessionType::X11, false) => {
            "No X11 display is accessible. Check DISPLAY and X11 authorization"
        }
        (SessionType::Wayland, false) => {
            "No Wayland display is accessible. Check WAYLAND_DISPLAY and XDG_RUNTIME_DIR"
        }
        (SessionType::Wayland, true) => {
            "On Wayland the desktop asks for screen access in its own share dialog when a \
             recording starts, so Cap cannot read the answer ahead of time"
        }
        (SessionType::X11, true) => "X11 does not gate screen capture behind a permission",
    };
    let permissions = Permissions {
        screen_recording: PermissionStatus::Unknown,
        camera: PermissionStatus::Unknown,
        microphone: PermissionStatus::Unknown,
        reason: Some(reason.to_string()),
    };
    let mut check = permission_check(&permissions);
    if session == SessionType::Unknown || !has_display {
        check.status = CheckStatus::Fail;
    }
    (permissions, check)
}

#[cfg(target_os = "linux")]
async fn linux_display_available() -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    // A stale X11 server can accept the socket and never finish the handshake.
    std::thread::spawn(move || {
        let displays = scap_targets::DisplayImpl::list_for_session();
        let _ = tx.send(displays.is_some_and(|displays| !displays.is_empty()));
    });
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(3), rx).await,
        Ok(Ok(true))
    )
}

#[cfg(target_os = "linux")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortalInfo {
    pub name: &'static str,
    pub interface: &'static str,
    pub version: Option<u32>,
}

#[cfg(target_os = "linux")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinuxPortals {
    pub session: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub portals: Vec<PortalInfo>,
}

#[cfg(target_os = "linux")]
type PortalVersions = Result<Vec<(cap_utils::linux_portals::Portal, Option<u32>)>, String>;

#[cfg(target_os = "linux")]
async fn read_portal_versions() -> PortalVersions {
    match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        cap_utils::linux_portals::portal_versions(),
    )
    .await
    {
        Ok(versions) => versions,
        Err(_) => Err("The portal service did not answer within 5 seconds".to_string()),
    }
}

#[cfg(target_os = "linux")]
fn linux_portals(
    session: cap_utils::linux_portals::SessionType,
    versions: &PortalVersions,
) -> LinuxPortals {
    use cap_utils::linux_portals::Portal;

    LinuxPortals {
        session: session.label(),
        error: versions.as_ref().err().cloned(),
        portals: Portal::ALL
            .into_iter()
            .map(|portal| PortalInfo {
                name: portal.name(),
                interface: portal.interface(),
                version: portal_version(portal, versions),
            })
            .collect(),
    }
}

#[cfg(target_os = "linux")]
fn portal_version(
    portal: cap_utils::linux_portals::Portal,
    versions: &PortalVersions,
) -> Option<u32> {
    versions
        .as_ref()
        .ok()?
        .iter()
        .find(|(found, _)| *found == portal)
        .and_then(|(_, version)| *version)
}

#[cfg(target_os = "linux")]
fn portal_check(
    portal: cap_utils::linux_portals::Portal,
    session: cap_utils::linux_portals::SessionType,
    versions: &PortalVersions,
) -> Check {
    use cap_utils::linux_portals::{Portal, SessionType};

    let id = match portal {
        Portal::ScreenCast => CheckId::ScreenCastPortal,
        Portal::Screenshot => CheckId::ScreenshotPortal,
        Portal::GlobalShortcuts => CheckId::GlobalShortcutsPortal,
        Portal::RemoteDesktop => CheckId::RemoteDesktopPortal,
    };
    let name = portal.name();

    if let Some(version) = portal_version(portal, versions) {
        return Check {
            id,
            status: CheckStatus::Ok,
            message: format!("{name} portal version {version}"),
        };
    }

    let missing = match versions {
        Ok(_) => format!("This desktop has no {name} portal"),
        Err(error) => format!("{error}, so the {name} portal could not be read"),
    };

    let (status, cost) = match (session, portal) {
        (SessionType::X11, _) => (CheckStatus::Ok, "Cap does not need it on X11"),
        (SessionType::Unknown, _) => (
            CheckStatus::Unknown,
            "No desktop session was found, so whether Cap needs it is unknown",
        ),
        (SessionType::Wayland, Portal::ScreenCast) => (
            CheckStatus::Fail,
            "Screen recording cannot start. Install the xdg-desktop-portal backend for this desktop",
        ),
        (SessionType::Wayland, Portal::Screenshot) => {
            (CheckStatus::Warn, "Screenshots may fail on this desktop")
        }
        (SessionType::Wayland, Portal::GlobalShortcuts) => (
            CheckStatus::Warn,
            "Cap's shortcuts do not work while other apps have focus",
        ),
        (SessionType::Wayland, Portal::RemoteDesktop) => {
            (CheckStatus::Ok, "Cap does not need it today")
        }
    };

    Check {
        id,
        status,
        message: format!("{missing}. {cost}"),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn permissions() -> Permissions {
    Permissions {
        screen_recording: PermissionStatus::Unknown,
        camera: PermissionStatus::Unknown,
        microphone: PermissionStatus::Unknown,
        reason: Some(
            "Capture permission status is only queryable on macOS; this platform does not gate \
             screen capture behind a runtime check"
                .to_string(),
        ),
    }
}

fn ffmpeg_check() -> Check {
    match ffmpeg::init() {
        Ok(()) => Check {
            id: CheckId::Ffmpeg,
            status: CheckStatus::Ok,
            message: format!("libavformat {} initialised", avformat_version()),
        },
        Err(e) => Check {
            id: CheckId::Ffmpeg,
            status: CheckStatus::Fail,
            message: format!("FFmpeg failed to initialise: {e}"),
        },
    }
}

fn avformat_version() -> String {
    let raw = unsafe { ffmpeg::ffi::avformat_version() };
    format!("{}.{}.{}", raw >> 16, (raw >> 8) & 0xff, raw & 0xff)
}

fn permission_check(permissions: &Permissions) -> Check {
    match permissions.screen_recording {
        #[cfg(target_os = "macos")]
        PermissionStatus::Granted => Check {
            id: CheckId::ScreenRecordingPermission,
            status: CheckStatus::Ok,
            message: "Screen recording permission granted".to_string(),
        },
        PermissionStatus::Unknown => Check {
            id: CheckId::ScreenRecordingPermission,
            status: CheckStatus::Unknown,
            message: permissions
                .reason
                .clone()
                .unwrap_or_else(|| "Screen recording permission status unknown".to_string()),
        },
        #[cfg(target_os = "macos")]
        PermissionStatus::Denied | PermissionStatus::NotDetermined => Check {
            id: CheckId::ScreenRecordingPermission,
            status: CheckStatus::Warn,
            message: "Screen recording permission not granted; recording will fail until it is \
                      enabled in System Settings"
                .to_string(),
        },
    }
}

#[cfg(target_os = "macos")]
async fn screen_capture_kit_check(permissions: &Permissions) -> Check {
    if !matches!(permissions.screen_recording, PermissionStatus::Granted) {
        return Check {
            id: CheckId::ScreenCaptureKit,
            status: CheckStatus::Warn,
            message: "ScreenCaptureKit stream availability was not checked because screen recording permission is not granted".to_string(),
        };
    }

    let content = match tokio::time::timeout(
        Duration::from_secs(3),
        cidre::sc::ShareableContent::current(),
    )
    .await
    {
        Ok(Ok(content)) => content,
        Ok(Err(error)) => {
            return Check {
                id: CheckId::ScreenCaptureKit,
                status: CheckStatus::Fail,
                message: format!("ScreenCaptureKit failed to return shareable content: {error}"),
            };
        }
        Err(_) => {
            return Check {
                id: CheckId::ScreenCaptureKit,
                status: CheckStatus::Fail,
                message: "ScreenCaptureKit timed out while reading shareable content".to_string(),
            };
        }
    };

    let process_content = match tokio::time::timeout(
        Duration::from_secs(3),
        cidre::sc::ShareableContent::current_process(),
    )
    .await
    {
        Ok(Ok(content)) => Some(content),
        Ok(Err(_)) | Err(_) => None,
    };

    let display_count = content.displays().len();
    let window_count = content.windows().len();
    let process_display_count = process_content
        .as_ref()
        .map(|content| content.displays().len())
        .unwrap_or(0);
    let process_window_count = process_content
        .as_ref()
        .map(|content| content.windows().len())
        .unwrap_or(0);

    if display_count == 0 && process_display_count == 0 {
        return Check {
            id: CheckId::ScreenCaptureKit,
            status: CheckStatus::Fail,
            message: format!(
                "ScreenCaptureKit returned no displays; live screen recording will fail in this process. Windows visible: {window_count}, current-process windows visible: {process_window_count}"
            ),
        };
    }

    Check {
        id: CheckId::ScreenCaptureKit,
        status: CheckStatus::Ok,
        message: format!(
            "ScreenCaptureKit returned {display_count} display(s), {window_count} window(s), {process_display_count} current-process display(s), and {process_window_count} current-process window(s)"
        ),
    }
}

fn install_check(install: &Result<cap_cli_install::CliInstallStatus, String>) -> Check {
    match install {
        Ok(status) if status.installed && status.on_path => Check {
            id: CheckId::CliInstall,
            status: CheckStatus::Ok,
            message: format!("`cap` is installed at {} and on PATH", status.shim_path),
        },
        Ok(status) if status.installed => Check {
            id: CheckId::CliInstall,
            status: CheckStatus::Warn,
            message: format!(
                "`cap` is installed at {} but its directory is not on PATH. Run: {}",
                status.shim_path, status.shell_command
            ),
        },
        Ok(status) => Check {
            id: CheckId::CliInstall,
            status: CheckStatus::Warn,
            message: status
                .conflict
                .clone()
                .unwrap_or_else(|| "`cap` shim is not installed".to_string()),
        },
        Err(e) => Check {
            id: CheckId::CliInstall,
            status: CheckStatus::Unknown,
            message: format!("Could not determine install status: {e}"),
        },
    }
}

#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn capture_ready(permissions: &Permissions, checks: &[Check]) -> bool {
    let permission_ready = match permissions.screen_recording {
        #[cfg(target_os = "macos")]
        PermissionStatus::Granted => true,
        PermissionStatus::Unknown => true,
        #[cfg(target_os = "macos")]
        PermissionStatus::Denied | PermissionStatus::NotDetermined => false,
    };

    if !permission_ready {
        return false;
    }

    #[cfg(target_os = "macos")]
    if checks
        .iter()
        .any(|check| check.id == CheckId::ScreenCaptureKit && check.status != CheckStatus::Ok)
    {
        return false;
    }

    #[cfg(target_os = "linux")]
    if checks.iter().any(|check| {
        matches!(
            check.id,
            CheckId::ScreenRecordingPermission | CheckId::ScreenCastPortal
        ) && check.status == CheckStatus::Fail
    }) {
        return false;
    }

    true
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationsInfo {
    pub rule_count: usize,
    pub enabled_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Doctor {
    pub schema_version: u32,
    pub version: VersionInfo,
    pub permissions: Permissions,
    #[cfg(target_os = "linux")]
    pub portals: LinuxPortals,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<cap_cli_install::CliInstallStatus>,
    pub checks: Vec<Check>,
    /// Automation rules shared with Cap Desktop that the CLI honors after capture/upload.
    pub automations: AutomationsInfo,
    /// Overall health: false when a required check (e.g. ffmpeg) failed.
    pub ok: bool,
    /// Whether a screen recording can start right now (screen recording permission granted).
    pub capture_ready: bool,
}

pub fn run_version(format: OutputFormat) -> Result<(), String> {
    let info = VersionInfo::collect();

    match format {
        OutputFormat::Json => write_json(&info),
        OutputFormat::Text => {
            println!("{} {}", info.name, info.version);
            println!(
                "platform: {} {} ({})",
                info.platform.os, info.platform.arch, info.platform.family
            );
            if let Some(path) = &info.executable_path {
                println!("executable: {path}");
            }
            println!("distribution: {}", distribution_label(info.distribution));
            if let Some(bundle) = &info.bundle {
                match &bundle.version {
                    Some(version) => println!("desktop bundle: {} ({version})", bundle.path),
                    None => println!("desktop bundle: {}", bundle.path),
                }
            }
            Ok(())
        }
    }
}

fn distribution_label(distribution: Distribution) -> &'static str {
    match distribution {
        Distribution::Bundled => "bundled",
        Distribution::Development => "development",
        Distribution::Unknown => "unknown",
    }
}

pub async fn run_doctor(format: OutputFormat) -> Result<(), String> {
    let version = VersionInfo::collect();
    #[cfg(target_os = "linux")]
    let session = cap_utils::linux_portals::SessionType::current();
    #[cfg(target_os = "linux")]
    let (has_display, portal_versions) =
        tokio::join!(linux_display_available(), read_portal_versions());
    #[cfg(target_os = "linux")]
    let (permissions, screen_check) = linux_permissions(session, has_display);
    #[cfg(not(target_os = "linux"))]
    let permissions = permissions();
    #[cfg(not(target_os = "linux"))]
    let screen_check = permission_check(&permissions);
    let install = cap_cli_install::status();

    let mut checks = vec![ffmpeg_check(), screen_check];

    #[cfg(target_os = "macos")]
    checks.push(screen_capture_kit_check(&permissions).await);

    #[cfg(target_os = "linux")]
    checks.extend(
        cap_utils::linux_portals::Portal::ALL
            .into_iter()
            .map(|portal| portal_check(portal, session, &portal_versions)),
    );

    checks.push(install_check(&install));

    let ok = !checks
        .iter()
        .any(|check| matches!(check.status, CheckStatus::Fail));
    let capture_ready = capture_ready(&permissions, &checks);

    let (rule_count, enabled_count) = crate::automation::rule_counts();

    let doctor = Doctor {
        schema_version: SCHEMA_VERSION,
        version,
        permissions,
        #[cfg(target_os = "linux")]
        portals: linux_portals(session, &portal_versions),
        install: install.ok(),
        checks,
        automations: AutomationsInfo {
            rule_count,
            enabled_count,
        },
        ok,
        capture_ready,
    };

    match format {
        OutputFormat::Json => write_json(&doctor)?,
        OutputFormat::Text => {
            println!(
                "cap {} ({})",
                doctor.version.version,
                distribution_label(doctor.version.distribution)
            );
            if let Some(path) = &doctor.version.executable_path {
                println!("  executable: {path}");
            }
            #[cfg(target_os = "linux")]
            println!("  session: {}", doctor.portals.session);
            println!("  capture ready: {}", doctor.capture_ready);
            println!(
                "  automations: {} rule(s), {} enabled",
                doctor.automations.rule_count, doctor.automations.enabled_count
            );
            println!();
            for check in &doctor.checks {
                println!(
                    "[{}] {}: {}",
                    status_glyph(check.status),
                    check.id.label(),
                    check.message
                );
            }
            println!();
            println!(
                "{}",
                if doctor.ok {
                    "All required checks passed"
                } else {
                    "Some checks failed"
                }
            );
        }
    }

    // Exit 0 even when checks fail: `doctor` is a report, not a gate. Agents branch on the `ok` /
    // `captureReady` fields rather than the exit code, so a produced report is a success.
    Ok(())
}

fn status_glyph(status: CheckStatus) -> &'static str {
    match status {
        CheckStatus::Ok => "ok",
        CheckStatus::Warn => "warn",
        CheckStatus::Fail => "fail",
        CheckStatus::Unknown => "????",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_binaries_only_lists_shipped_sidecars() {
        assert_eq!(BUNDLED_BINARIES, ["cap-cli", "cap-muxer"]);
    }

    #[test]
    fn sibling_binaries_reports_complete_install_as_all_present() {
        let dir = std::env::temp_dir().join(format!("cap-doctor-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let cli_path = dir.join(format!("cap-cli{BINARY_SUFFIX}"));
        let muxer_path = dir.join(format!("cap-muxer{BINARY_SUFFIX}"));
        std::fs::File::create(&cli_path).expect("create cap-cli stub");
        std::fs::File::create(&muxer_path).expect("create cap-muxer stub");

        let binaries = sibling_binaries(&cli_path);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(binaries.len(), 2);
        assert_eq!(binaries[0].name, "cap-cli");
        assert!(binaries[0].present);
        assert_eq!(binaries[1].name, "cap-muxer");
        assert!(binaries[1].present);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;
    use cap_utils::linux_portals::{Portal, SessionType};

    fn all_but(missing: Portal) -> PortalVersions {
        Ok(Portal::ALL
            .into_iter()
            .map(|portal| (portal, (portal != missing).then_some(5)))
            .collect())
    }

    fn status(portal: Portal, session: SessionType, versions: &PortalVersions) -> CheckStatus {
        portal_check(portal, session, versions).status
    }

    #[test]
    fn an_inaccessible_display_blocks_capture_even_when_the_portal_is_present() {
        for session in [SessionType::Unknown, SessionType::X11, SessionType::Wayland] {
            let (permissions, check) = linux_permissions(session, false);
            let portal = portal_check(Portal::ScreenCast, session, &all_but(Portal::Screenshot));
            assert!(check.status == CheckStatus::Fail, "{session:?}");
            assert!(
                !capture_ready(&permissions, &[check, portal]),
                "{session:?}"
            );
        }
    }

    #[test]
    fn an_unknown_permission_or_portal_status_does_not_block_a_live_display() {
        for session in [SessionType::X11, SessionType::Wayland] {
            let (permissions, check) = linux_permissions(session, true);
            let portal = Check {
                id: CheckId::ScreenCastPortal,
                status: CheckStatus::Unknown,
                message: String::new(),
            };
            assert!(check.status == CheckStatus::Unknown, "{session:?}");
            assert!(capture_ready(&permissions, &[check, portal]), "{session:?}");
        }
    }

    #[test]
    fn a_present_portal_reports_its_version() {
        let check = portal_check(
            Portal::ScreenCast,
            SessionType::Wayland,
            &all_but(Portal::RemoteDesktop),
        );
        assert!(check.status == CheckStatus::Ok);
        assert_eq!(check.message, "ScreenCast portal version 5");
    }

    #[test]
    fn wayland_without_screencast_fails_and_is_not_capture_ready() {
        let session = SessionType::Wayland;
        let versions = all_but(Portal::ScreenCast);
        assert!(status(Portal::ScreenCast, session, &versions) == CheckStatus::Fail);

        let checks: Vec<Check> = Portal::ALL
            .into_iter()
            .map(|portal| portal_check(portal, session, &versions))
            .collect();
        assert!(!capture_ready(&linux_permissions(session, true).0, &checks));
    }

    #[test]
    fn wayland_without_optional_portals_warns_but_stays_capture_ready() {
        let session = SessionType::Wayland;
        for (portal, expected) in [
            (Portal::Screenshot, CheckStatus::Warn),
            (Portal::GlobalShortcuts, CheckStatus::Warn),
            (Portal::RemoteDesktop, CheckStatus::Ok),
        ] {
            let versions = all_but(portal);
            assert!(status(portal, session, &versions) == expected, "{portal:?}");
            let checks: Vec<Check> = Portal::ALL
                .into_iter()
                .map(|portal| portal_check(portal, session, &versions))
                .collect();
            assert!(
                capture_ready(&linux_permissions(session, true).0, &checks),
                "{portal:?}"
            );
        }
    }

    #[test]
    fn x11_needs_no_portal() {
        let versions: PortalVersions = Err("xdg-desktop-portal is not running".to_string());
        for portal in Portal::ALL {
            let check = portal_check(portal, SessionType::X11, &versions);
            assert!(check.status == CheckStatus::Ok, "{portal:?}");
            assert!(check.message.ends_with("Cap does not need it on X11"));
        }
    }

    #[test]
    fn an_unreachable_portal_service_fails_screencast_on_wayland() {
        let versions: PortalVersions = Err("xdg-desktop-portal is not running".to_string());
        let check = portal_check(Portal::ScreenCast, SessionType::Wayland, &versions);
        assert!(check.status == CheckStatus::Fail);
        assert!(
            check
                .message
                .starts_with("xdg-desktop-portal is not running")
        );
        let portals = linux_portals(SessionType::Wayland, &versions);
        assert!(
            portals
                .portals
                .iter()
                .all(|portal| portal.version.is_none())
        );
        assert_eq!(
            portals.error.as_deref(),
            Some("xdg-desktop-portal is not running")
        );
    }
}

