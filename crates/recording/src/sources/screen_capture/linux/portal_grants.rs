//! The desktop's screen-share approval, kept per display.
//!
//! Asked with persist mode 2, the ScreenCast portal returns a restore token
//! with its streams. Handing that token back shares the same display again
//! without the dialog. Each start returns a token, which replaces the one kept.
//!
//! Tokens are kept for displays only, under the display's output name, and
//! only for a stream that is known to be that display. Window sources keep the
//! dialog: on Wayland it is where the person picks the window. Each program
//! keeps its own tokens (the desktop app and the CLI reach the portal under
//! different app ids, and a token only works for the app it was given to).

use super::{
    CursorMode, Display, DisplayId, LinuxCaptureSource, LogicalBounds, PersistMode, Screencast,
    WaylandPortalCapture, request_wayland_portal, wayland_area_matches_display,
};
// Each portal request is boxed: a restore attempt and its fallback in one
// future nest deep enough to overflow the compiler's query depth in the CLI.
use futures::FutureExt as _;
use std::{
    collections::BTreeMap,
    io::Write as _,
    os::{
        fd::AsRawFd as _,
        unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    },
    path::{Path, PathBuf},
};

const FILE_NAME: &str = "screencast-grants.json";
const LOCK_NAME: &str = ".screencast-grants.lock";

pub(super) fn default_path() -> Option<PathBuf> {
    store_path(
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn store_path(state_home: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = state_home.filter(|path| path.is_absolute()).or_else(|| {
        home.filter(|path| path.is_absolute())
            .map(|home| home.join(".local/state"))
    })?;
    Some(base.join("cap").join(FILE_NAME))
}

/// The key a display's token is kept under in this program. A session
/// restored from a token keeps the cursor mode it was granted with, so each
/// cursor mode keeps its own grant.
pub(super) fn display_key(output: &str, cursor_mode: CursorMode) -> String {
    let program = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "cap".to_string());
    let cursor = match cursor_mode {
        CursorMode::Hidden => "hidden",
        CursorMode::Embedded => "embedded",
        CursorMode::Metadata => "metadata",
    };
    format!("{program}:display:{output}:cursor:{cursor}")
}

fn read(path: &Path) -> BTreeMap<String, String> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn load(path: &Path, key: &str) -> Option<String> {
    read(path).remove(key)
}

pub(super) fn store(path: &Path, key: &str, token: Option<&str>) -> std::io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("grants file has no folder"))?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    // The desktop app and the CLI write this file: the lock spans the read
    // and the rename so neither drops the other's token.
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(LOCK_NAME))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut grants = read(path);
    let changed = match token {
        Some(token) => grants.insert(key.to_string(), token.to_string()).as_deref() != Some(token),
        None => grants.remove(key).is_some(),
    };
    if !changed {
        return Ok(());
    }
    let temp = dir.join(format!(".{FILE_NAME}.{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&serde_json::to_vec(&grants)?)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

fn outputs(
    displays: &[Display],
    display: Option<&DisplayId>,
) -> (Vec<(Option<String>, LogicalBounds)>, Option<String>) {
    let outputs = displays
        .iter()
        .filter_map(|display| {
            let handle = display.raw_handle();
            Some((
                handle.wayland_uuid().map(|uuid| uuid.to_string()),
                handle.logical_bounds()?,
            ))
        })
        .collect::<Vec<_>>();
    let selected = display
        .and_then(|id| displays.iter().find(|display| display.id() == *id))
        .and_then(|display| display.raw_handle().wayland_uuid())
        .map(|uuid| uuid.to_string());
    (outputs, selected)
}

pub(super) async fn open(
    proxy: &Screencast<'static>,
    source: &LinuxCaptureSource,
    cursor_mode: CursorMode,
    display: Option<&DisplayId>,
    gate: Option<&crate::RecordingStartGate>,
) -> anyhow::Result<WaylandPortalCapture> {
    let grants = match source {
        LinuxCaptureSource::Window { .. } => None,
        LinuxCaptureSource::Display | LinuxCaptureSource::Area => default_path(),
    };
    let displays = if grants.is_some() {
        Display::list()
    } else {
        Vec::new()
    };
    let (outputs, selected) = outputs(&displays, display);
    open_wayland_portal_with(
        proxy,
        source,
        cursor_mode,
        selected.as_deref(),
        &outputs,
        grants.as_deref(),
        gate,
    )
    .await
}

/// GNOME takes the share dialog down only after its session closes; a
/// screenshot taken at once still shows the dialog's dock icon.
pub(super) const DIALOG_GONE: std::time::Duration = std::time::Duration::from_millis(500);

pub(super) enum Restored {
    Capture(WaylandPortalCapture),
    NoGrant,
    Dropped,
}

/// A desktop that no longer honours a token shows its share dialog instead of
/// restoring. Giving the request up after `wait` closes its session, which
/// closes the dialog, and the approval is dropped.
pub(super) async fn restore_only(
    proxy: &Screencast<'static>,
    display: &DisplayId,
    cursor_mode: CursorMode,
    wait: std::time::Duration,
) -> anyhow::Result<Restored> {
    let Some(grants) = default_path() else {
        return Ok(Restored::NoGrant);
    };
    let displays = Display::list();
    let (outputs, selected) = outputs(&displays, Some(display));
    let Some(selected) = selected else {
        return Ok(Restored::NoGrant);
    };
    restore_only_with(proxy, cursor_mode, &selected, &outputs, &grants, wait).await
}

pub(super) async fn restore_only_with(
    proxy: &Screencast<'static>,
    cursor_mode: CursorMode,
    selected: &str,
    outputs: &[(Option<String>, LogicalBounds)],
    grants: &Path,
    wait: std::time::Duration,
) -> anyhow::Result<Restored> {
    // Each start hands back a new token: two restores at once would each
    // replace or drop the token the other one is using.
    static RESTORES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = RESTORES.lock().await;
    let key = display_key(selected, cursor_mode);
    let Some(token) = load(grants, &key) else {
        return Ok(Restored::NoGrant);
    };
    let request = request_wayland_portal(
        proxy,
        &LinuxCaptureSource::Display,
        cursor_mode,
        Some(&token),
        PersistMode::ExplicitlyRevoked,
        None,
    )
    .boxed();
    match tokio::time::timeout(wait, request).await {
        Ok(Ok((capture, next))) => {
            let shown = wayland_stream_output(
                capture.stream.mapping_id(),
                capture.stream.position(),
                capture.stream.size(),
                outputs,
            );
            if shown == Some(selected) {
                keep_wayland_grant(grants, &key, next.as_deref());
                return Ok(Restored::Capture(capture));
            }
            tracing::info!("the restored screen share is not the selected display; dropping it");
        }
        Ok(Err(error)) => {
            tracing::info!(
                error = format!("{error:#}"),
                "the kept screen share approval was refused; dropping it"
            );
        }
        Err(_) => {
            tracing::info!("the desktop asked again instead of restoring; closed it");
            tokio::time::sleep(DIALOG_GONE).await;
        }
    }
    keep_wayland_grant(grants, &key, None);
    Ok(Restored::Dropped)
}

/// Cap names a Wayland output by uuid v5 of its `wl_output` name
/// (scap-targets `output_uuid`); a stream's mapping id is that same name.
pub(super) fn wayland_output_id(name: &str) -> String {
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_DNS, name.as_bytes()).to_string()
}

pub(super) fn wayland_stream_output<'a>(
    mapping_id: Option<&str>,
    stream_position: Option<(i32, i32)>,
    stream_size: Option<(i32, i32)>,
    outputs: &'a [(Option<String>, LogicalBounds)],
) -> Option<&'a str> {
    // xdg-desktop-portal-hyprland reports position (0, 0) for every monitor
    // (and 1.3.x sends no mapping id), so a position only identifies the
    // output when there is one; with more, only the stream's own name does.
    if let Some(name) = mapping_id {
        let id = wayland_output_id(name);
        return outputs
            .iter()
            .find_map(|(output, _)| output.as_deref().filter(|output| *output == id));
    }
    let [(output, bounds)] = outputs else {
        return None;
    };
    wayland_area_matches_display(false, stream_position, stream_size, *bounds, true)
        .then_some(output.as_deref())
        .flatten()
}

pub(super) fn kept(capture: &WaylandPortalCapture, cursor_mode: CursorMode) -> bool {
    let Some(grants) = default_path() else {
        return false;
    };
    let (outputs, _) = outputs(&Display::list(), None);
    kept_with(capture, cursor_mode, &outputs, &grants)
}

pub(super) fn kept_with(
    capture: &WaylandPortalCapture,
    cursor_mode: CursorMode,
    outputs: &[(Option<String>, LogicalBounds)],
    grants: &Path,
) -> bool {
    wayland_stream_output(
        capture.stream.mapping_id(),
        capture.stream.position(),
        capture.stream.size(),
        outputs,
    )
    .is_some_and(|output| load(grants, &display_key(output, cursor_mode)).is_some())
}

pub(super) fn cancelled(error: &anyhow::Error) -> bool {
    wayland_portal_cancelled(error)
}

fn wayland_portal_cancelled(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<ashpd::Error>(),
            Some(ashpd::Error::Response(
                ashpd::desktop::ResponseError::Cancelled
            ))
        )
    })
}

fn keep_wayland_grant(grants: &Path, key: &str, token: Option<&str>) {
    if let Err(error) = store(grants, key, token) {
        tracing::warn!(%error, "Could not keep the screen share approval");
    }
}

pub(super) async fn open_wayland_portal_with(
    proxy: &Screencast<'static>,
    source: &LinuxCaptureSource,
    cursor_mode: CursorMode,
    selected: Option<&str>,
    outputs: &[(Option<String>, LogicalBounds)],
    grants: Option<&Path>,
    gate: Option<&crate::RecordingStartGate>,
) -> anyhow::Result<WaylandPortalCapture> {
    let persist_mode = if grants.is_some() {
        PersistMode::ExplicitlyRevoked
    } else {
        PersistMode::DoNot
    };
    if let (Some(grants), Some(selected)) = (grants, selected)
        && let key = display_key(selected, cursor_mode)
        && let Some(token) = load(grants, &key)
    {
        match request_wayland_portal(proxy, source, cursor_mode, Some(&token), persist_mode, gate)
            .boxed()
            .await
        {
            Ok((capture, next)) => {
                let shown = wayland_stream_output(
                    capture.stream.mapping_id(),
                    capture.stream.position(),
                    capture.stream.size(),
                    outputs,
                );
                if shown == Some(selected) {
                    keep_wayland_grant(grants, &key, next.as_deref());
                    tracing::info!("screen share restored from its restore token");
                    return Ok(capture);
                }
                tracing::info!(
                    "the restored screen share is not the selected display; asking again"
                );
                keep_wayland_grant(grants, &key, None);
                drop(capture);
            }
            Err(error) if wayland_portal_cancelled(&error) => {
                keep_wayland_grant(grants, &key, None);
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(
                    error = format!("{error:#}"),
                    "screen share restore token refused; asking again"
                );
                keep_wayland_grant(grants, &key, None);
            }
        }
    }
    let (capture, next) =
        request_wayland_portal(proxy, source, cursor_mode, None, persist_mode, gate)
            .boxed()
            .await?;
    if let Some(grants) = grants
        && let Some(output) = wayland_stream_output(
            capture.stream.mapping_id(),
            capture.stream.position(),
            capture.stream.size(),
            outputs,
        )
    {
        keep_wayland_grant(grants, &display_key(output, cursor_mode), next.as_deref());
        if next.is_some() {
            tracing::info!("screen share approval kept with a restore token");
        }
    }
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn grants_live_in_the_state_folder() {
        assert_eq!(
            store_path(Some("/state".into()), Some("/home/me".into())),
            Some(PathBuf::from("/state/cap/screencast-grants.json"))
        );
        assert_eq!(
            store_path(Some("relative".into()), Some("/home/me".into())),
            Some(PathBuf::from(
                "/home/me/.local/state/cap/screencast-grants.json"
            ))
        );
        assert_eq!(
            store_path(None, Some("/home/me".into())),
            Some(PathBuf::from(
                "/home/me/.local/state/cap/screencast-grants.json"
            ))
        );
        assert_eq!(store_path(None, None), None);
    }

    #[test]
    fn tokens_are_kept_per_key_replaced_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cap").join(FILE_NAME);
        assert_eq!(load(&path, "a"), None);
        store(&path, "a", Some("one")).unwrap();
        store(&path, "b", Some("two")).unwrap();
        assert_eq!(load(&path, "a").as_deref(), Some("one"));
        store(&path, "a", Some("three")).unwrap();
        assert_eq!(load(&path, "a").as_deref(), Some("three"));
        assert_eq!(load(&path, "b").as_deref(), Some("two"));
        store(&path, "a", None).unwrap();
        assert_eq!(load(&path, "a"), None);
        assert_eq!(load(&path, "b").as_deref(), Some("two"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dir_mode = std::fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700);
    }

    #[test]
    fn writers_at_the_same_time_keep_every_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cap").join(FILE_NAME);
        std::thread::scope(|scope| {
            for writer in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    for n in 0..25 {
                        store(path, &format!("{writer}:{n}"), Some("token")).unwrap();
                    }
                });
            }
        });
        let grants = read(&path);
        assert_eq!(grants.len(), 200);
    }

    #[test]
    fn a_damaged_file_reads_as_no_grants() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE_NAME);
        std::fs::write(&path, b"{not json").unwrap();
        assert_eq!(load(&path, "a"), None);
        store(&path, "a", Some("one")).unwrap();
        assert_eq!(load(&path, "a").as_deref(), Some("one"));
    }

    #[test]
    fn display_keys_name_the_program_output_and_cursor_mode() {
        let output = "6f1c2d6a-0000-5000-8000-000000000000";
        let hidden = display_key(output, CursorMode::Hidden);
        assert!(hidden.ends_with(&format!(":display:{output}:cursor:hidden")));
        assert!(!hidden.starts_with(':'));
        assert_ne!(hidden, display_key(output, CursorMode::Embedded));
        assert_ne!(hidden, display_key(output, CursorMode::Metadata));
    }
}
