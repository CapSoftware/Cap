//! On-disk bookkeeping for detached recordings started with `cap record start --detach`.
//!
//! A detached recording runs in a re-exec'd worker process. The worker writes a `<id>.json` session
//! file describing the live recording; `cap record stop` requests a stop by creating a `<id>.stop`
//! file (which the worker polls for, so it works on Windows where there is no SIGTERM) and waits for
//! the worker to flip the session status. `cap record status` lists these files.

use std::{
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Recording,
    Stopped,
    Error,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub recording_id: String,
    pub pid: u32,
    pub path: PathBuf,
    pub status: SessionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording_meta_exists: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub storage_low: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    LowStorage,
    CaptureFailed,
}

pub fn now_unix() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

pub fn sessions_dir() -> Result<PathBuf, String> {
    if let Some(profile) = cap_cli_install::app_data_override() {
        return Ok(profile.join("sessions"));
    }
    dirs::home_dir()
        .ok_or_else(|| "Could not determine home directory".to_string())
        .map(|home| home.join(".cap").join("sessions"))
}

fn session_path(id: &str, extension: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("Invalid recording id".to_string());
    }
    Ok(sessions_dir()?.join(format!("{id}.{extension}")))
}

pub fn session_file(id: &str) -> Result<PathBuf, String> {
    session_path(id, "json")
}

pub fn stop_file(id: &str) -> Result<PathBuf, String> {
    session_path(id, "stop")
}

pub fn log_file(id: &str) -> Result<PathBuf, String> {
    session_path(id, "log")
}

pub fn write_session(session: &Session) -> Result<(), String> {
    let dir = sessions_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create sessions dir: {e}"))?;
    let path = session_file(&session.recording_id)?;
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(session).map_err(|e| e.to_string())?;
    // Write to a temp file then rename so a concurrent `stop`/`status` never reads a half-written file.
    std::fs::write(&tmp, body).map_err(|e| format!("Could not write session file: {e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("Could not finalize session file: {e}"))
}

pub fn read_session(id: &str) -> Result<Session, String> {
    let path = session_file(id)?;
    let body = std::fs::read(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("No recording session found with id '{id}'"),
        _ => format!("Could not read session file: {e}"),
    })?;
    let session: Session = serde_json::from_slice(&body)
        .map_err(|e| format!("Corrupt session file for '{id}': {e}"))?;
    if session.recording_id != id {
        return Err(format!("Session file does not match recording id '{id}'"));
    }
    Ok(session)
}

pub fn list_sessions() -> Result<Vec<Session>, String> {
    let dir = sessions_dir()?;
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut sessions: Vec<Session> = std::fs::read_dir(&dir)
        .map_err(|e| format!("Could not read sessions dir: {e}"))?
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            if path.extension()?.to_str()? != "json" {
                return None;
            }
            read_session(path.file_stem()?.to_str()?).ok()
        })
        .collect();
    sessions.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    Ok(sessions)
}

pub fn request_stop(id: &str) -> Result<(), String> {
    let dir = sessions_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Could not create sessions dir: {e}"))?;
    std::fs::write(stop_file(id)?, b"").map_err(|e| format!("Could not request stop: {e}"))
}

pub fn stop_requested(path: &Path) -> bool {
    path.exists()
}

pub fn cleanup(id: &str) {
    for path in [session_file(id), stop_file(id), log_file(id)]
        .into_iter()
        .flatten()
    {
        let _ = std::fs::remove_file(path);
    }
}

pub fn archive_log(id: &str, project_path: &Path) -> Result<Option<PathBuf>, String> {
    let source = log_file(id)?;
    if !source.exists() {
        return Ok(None);
    }
    if project_path.as_os_str().is_empty() || !project_path.is_dir() {
        return Ok(None);
    }

    let destination = project_path.join("detached-session.log");
    std::fs::copy(&source, &destination).map_err(|e| {
        format!(
            "Could not archive session log {} to {}: {e}",
            source.display(),
            destination.display()
        )
    })?;

    Ok(Some(destination))
}

/// Whether `pid` is still running. On unix `kill(pid, 0)` probes existence without signalling; on
/// Windows a zero-timeout wait on the process handle does the equivalent.
#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // A running process handle is non-signaled, so a zero-timeout wait returns WAIT_TIMEOUT; once it
    // exits the handle is signaled (WAIT_OBJECT_0). OpenProcess failing means the pid is already gone.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        let _ = CloseHandle(handle);
        alive
    }
}

#[cfg(not(any(unix, windows)))]
pub fn process_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_files_stay_inside_sessions_directory() {
        for id in [
            "",
            "..",
            "../sibling",
            "/absolute",
            r"..\sibling",
            "C:foo",
            "one/two",
        ] {
            assert!(session_file(id).is_err());
            assert!(stop_file(id).is_err());
            assert!(log_file(id).is_err());
        }
        assert_eq!(
            session_file("ab12_cd-34").unwrap(),
            sessions_dir().unwrap().join("ab12_cd-34.json")
        );
    }
}
