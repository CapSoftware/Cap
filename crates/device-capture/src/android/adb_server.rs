use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const RETRY_AFTER: Duration = Duration::from_secs(20);

static LAST_ATTEMPT: Mutex<Option<Instant>> = Mutex::new(None);

fn exe_name() -> &'static str {
    if cfg!(windows) { "adb.exe" } else { "adb" }
}

fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            out.push(dir.join(exe_name()));
        }
    }
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(root) = std::env::var_os(var) {
            out.push(Path::new(&root).join("platform-tools").join(exe_name()));
        }
    }
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    if cfg!(target_os = "macos") {
        if let Some(home) = home.as_ref() {
            out.push(home.join("Library/Android/sdk/platform-tools/adb"));
        }
        out.push(PathBuf::from("/opt/homebrew/bin/adb"));
        out.push(PathBuf::from("/usr/local/bin/adb"));
    } else if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(Path::new(&local).join("Android\\Sdk\\platform-tools\\adb.exe"));
        }
    } else {
        if let Some(home) = home.as_ref() {
            out.push(home.join("Android/Sdk/platform-tools/adb"));
        }
        out.push(PathBuf::from("/usr/bin/adb"));
    }
    out
}

/// The adb executable this machine has, if any.
pub fn find_adb() -> Option<PathBuf> {
    candidates().into_iter().find(|path| path.is_file())
}

/// Starts the adb server with an installed adb when none is answering, at
/// most once per [`RETRY_AFTER`]. Returns without waiting: the next device
/// poll sees the server once it is up.
pub fn ensure_started() {
    {
        let mut last = LAST_ATTEMPT.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < RETRY_AFTER) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Some(adb) = find_adb() else {
        tracing::debug!("no adb executable found; Android devices need one");
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("cap-adb-start".into())
        .spawn(move || {
            let mut command = std::process::Command::new(&adb);
            command
                .arg("start-server")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            match command.status() {
                Ok(status) => tracing::info!(?adb, %status, "started adb server"),
                Err(err) => tracing::warn!(?adb, %err, "could not start adb server"),
            }
        });
    if let Err(err) = spawned {
        tracing::debug!(%err, "could not spawn adb start thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_include_sdk_locations() {
        let paths = candidates();
        assert!(paths.iter().all(|p| p.ends_with(exe_name())));
        assert!(!paths.is_empty());
    }
}
