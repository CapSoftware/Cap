use std::{
    collections::HashSet,
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use crate::{MicClient, MicSnapshot, WatchError};

const COALESCE: Duration = Duration::from_millis(60);

fn pactl(args: &[&str]) -> Option<String> {
    let output = Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn monitor_sources() -> HashSet<String> {
    pactl(&["list", "short", "sources"])
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let index = fields.next()?;
            let name = fields.next()?;
            name.ends_with(".monitor").then(|| index.to_owned())
        })
        .collect()
}

fn property(line: &str, key: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(key)?.trim_start();
    let value = rest.strip_prefix('=')?.trim();
    Some(value.trim_matches('"').to_owned())
}

pub(crate) fn parse_source_outputs(
    listing: &str,
    monitors: &HashSet<String>,
    own_pid: u32,
) -> Vec<MicClient> {
    #[derive(Default)]
    struct Entry {
        source: Option<String>,
        corked: bool,
        binary: Option<String>,
        name: Option<String>,
        pid: Option<u32>,
    }

    let mut entries = Vec::new();
    let mut current: Option<Entry> = None;
    for line in listing.lines() {
        if line.starts_with("Source Output #") {
            entries.extend(current.replace(Entry::default()));
            continue;
        }
        let Some(entry) = current.as_mut() else {
            continue;
        };
        let trimmed = line.trim();
        if let Some(source) = trimmed.strip_prefix("Source:") {
            entry.source = Some(source.trim().to_owned());
        } else if let Some(corked) = trimmed.strip_prefix("Corked:") {
            entry.corked = corked.trim() == "yes";
        } else if let Some(value) = property(line, "application.process.binary") {
            entry.binary = Some(value);
        } else if let Some(value) = property(line, "application.name") {
            entry.name = Some(value);
        } else if let Some(value) = property(line, "application.process.id") {
            entry.pid = value.parse().ok();
        }
    }
    entries.extend(current);

    let mut clients: Vec<_> = entries
        .into_iter()
        .filter(|entry| !entry.corked)
        .filter(|entry| {
            entry
                .source
                .as_ref()
                .is_none_or(|source| !monitors.contains(source))
        })
        .filter(|entry| entry.pid != Some(own_pid))
        .filter_map(|entry| {
            let id = entry.binary.clone().or_else(|| entry.name.clone())?;
            Some(MicClient {
                id: id.to_lowercase(),
                raw_id: entry.name.or(entry.binary).unwrap_or_default(),
                pid: entry.pid.unwrap_or(0),
                device_uids: entry.source.clone().into_iter().collect(),
                device_uid: entry.source,
            })
        })
        .collect();
    clients.sort();
    clients.dedup();
    clients
}

pub fn snapshot_now() -> MicSnapshot {
    let Some(listing) = pactl(&["list", "source-outputs"]) else {
        return MicSnapshot::default();
    };
    let clients = parse_source_outputs(&listing, &monitor_sources(), std::process::id());
    MicSnapshot {
        mic_in_use: !clients.is_empty(),
        attributed: true,
        clients,
        ..MicSnapshot::default()
    }
}

/// Makes `pactl subscribe` die with Cap. The kernel sends the child SIGKILL
/// when the thread that spawned it exits, so a killed or crashed Cap never
/// leaves it holding a sound server connection. Call it only from a thread
/// that lives as long as the child's owner.
fn die_with_parent(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    let parent = unsafe { libc::getpid() };
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Cap went before the line above took effect.
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
}

pub struct Watcher {
    child: Arc<Mutex<Option<Child>>>,
    stopped: Arc<AtomicBool>,
    failure: Arc<OnceLock<WatchError>>,
    thread: Option<JoinHandle<()>>,
}

fn may_be_on_path(name: &str, path: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_none_or(|paths| {
        std::env::split_paths(paths).any(|dir| {
            std::fs::metadata(dir.join(name))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

impl crate::MicWatcher {
    pub fn failure(&self) -> Option<&WatchError> {
        self._inner.failure.get()
    }
}

impl Watcher {
    pub fn spawn(updates: flume::Sender<MicSnapshot>) -> Result<Self, WatchError> {
        // The child is started on the watcher's own thread: its fork copies the page tables,
        // which the caller (the app's main thread) should not wait for.
        if !may_be_on_path("pactl", std::env::var_os("PATH").as_deref()) {
            return Err(WatchError::Unsupported(format!(
                "pactl is not available: {}",
                std::io::Error::from(std::io::ErrorKind::NotFound)
            )));
        }
        let child = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(OnceLock::new());

        let thread = std::thread::Builder::new()
            .name("cap-mic-activity".into())
            .spawn({
                let (child, stopped) = (child.clone(), stopped.clone());
                let failure = failure.clone();
                move || {
                    let mut command = Command::new("pactl");
                    command
                        .arg("subscribe")
                        .env("LC_ALL", "C")
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    // This thread lives as long as the child: it reads the child's output until it ends.
                    die_with_parent(&mut command);
                    let mut subscription = match crate::spawn_pactl_subscribe(&mut command) {
                        Ok(subscription) => subscription,
                        Err(error) => {
                            let _ = failure.set(WatchError::Unsupported(format!(
                                "pactl is not available: {error}"
                            )));
                            return;
                        }
                    };
                    let Some(stdout) = subscription.stdout.take() else {
                        let _ = failure
                            .set(WatchError::Start("pactl produced no output stream".into()));
                        let _ = subscription.kill();
                        let _ = subscription.wait();
                        return;
                    };
                    {
                        let Ok(mut slot) = child.lock() else {
                            let _ = subscription.kill();
                            let _ = subscription.wait();
                            return;
                        };
                        // Checked under the lock Drop takes, so a watcher dropped meanwhile leaves nothing behind.
                        if stopped.load(Ordering::Acquire) {
                            let _ = subscription.kill();
                            let _ = subscription.wait();
                            return;
                        }
                        *slot = Some(subscription);
                    }
                    let mut last = None;
                    let mut observed = false;
                    let mut publish = |last: &mut Option<MicSnapshot>| {
                        let snapshot = snapshot_now();
                        observed |= snapshot.attributed;
                        if last.as_ref() != Some(&snapshot) {
                            *last = Some(snapshot.clone());
                            return updates.send(snapshot).is_ok();
                        }
                        true
                    };
                    if !publish(&mut last) {
                        return;
                    }
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if !line.contains("source-output") && !line.contains("on source #") {
                            continue;
                        }
                        std::thread::sleep(COALESCE);
                        if !publish(&mut last) {
                            return;
                        }
                    }
                    if let Ok(mut slot) = child.lock()
                        && let Some(mut subscription) = slot.take()
                    {
                        let _ = subscription.kill();
                        let _ = subscription.wait();
                    }
                    if !observed && !stopped.load(Ordering::Acquire) {
                        let _ = failure.set(WatchError::Unsupported(
                            "pactl subscribe ended unexpectedly".into(),
                        ));
                    }
                }
            })
            .map_err(|error| WatchError::Start(error.to_string()))?;

        Ok(Self {
            child,
            stopped,
            failure,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut child) = self.child.lock()
            && let Some(mut child) = child.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = r#"Source Output #41
	Driver: PipeWire
	Owner Module: n/a
	Client: 88
	Source: 54
	Sample Specification: float32le 1ch 48000Hz
	Corked: no
	Properties:
		application.name = "ZOOM VoiceEngine"
		application.process.id = "4242"
		application.process.binary = "zoom"

Source Output #42
	Client: 90
	Source: 55
	Corked: no
	Properties:
		application.name = "Screen recorder"
		application.process.id = "777"
		application.process.binary = "recorder"

Source Output #43
	Client: 91
	Source: 54
	Corked: yes
	Properties:
		application.name = "Firefox"
		application.process.id = "900"
		application.process.binary = "firefox"

Source Output #44
	Client: 92
	Source: 54
	Corked: no
	Properties:
		application.name = "Own"
		application.process.id = "1"
		application.process.binary = "cap-gpui"
"#;

    #[test]
    fn an_unset_path_leaves_executable_lookup_to_the_system() {
        assert!(may_be_on_path("pactl", None));
        assert!(!may_be_on_path(
            "pactl",
            Some(std::ffi::OsStr::new("/dev/null"))
        ));
    }

    #[test]
    fn keeps_live_microphone_streams_only() {
        let monitors = HashSet::from(["55".to_owned()]);
        let clients = parse_source_outputs(LISTING, &monitors, 1);
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].id, "zoom");
        assert_eq!(clients[0].pid, 4242);
        assert_eq!(clients[0].raw_id, "ZOOM VoiceEngine");
    }

    #[test]
    fn tolerates_empty_and_malformed_listings() {
        assert!(parse_source_outputs("", &HashSet::new(), 0).is_empty());
        assert!(parse_source_outputs("Source Output #1\n\tgarbage", &HashSet::new(), 0).is_empty());
    }
}

#[cfg(test)]
mod die_with_parent_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const ROLE: &str = "CAP_DIE_WITH_PARENT_ROLE";

    fn gone(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z')),
            Err(_) => true,
        }
    }

    #[test]
    fn the_child_dies_with_its_parent() {
        if std::env::var(ROLE).is_ok() {
            let mut sleeper = Command::new("sleep");
            sleeper.arg("30").stdin(Stdio::null());
            die_with_parent(&mut sleeper);
            let sleeper = sleeper.spawn().unwrap();
            println!("SLEEPER {}", sleeper.id());
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        let name = module_path!().split_once("::").unwrap().1.to_owned()
            + "::the_child_dies_with_its_parent";
        let mut parent = Command::new(std::env::current_exe().unwrap())
            .args([name.as_str(), "--exact", "--nocapture", "--test-threads=1"])
            .env(ROLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let sleeper: u32 = BufReader::new(parent.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find_map(|line| {
                line.rsplit_once("SLEEPER ")
                    .and_then(|(_, pid)| pid.trim().parse().ok())
            })
            .expect("the parent started the child");
        assert!(!gone(sleeper));
        parent.kill().unwrap();
        parent.wait().unwrap();
        let waited = Instant::now();
        while !gone(sleeper) && waited.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let died = gone(sleeper);
        if !died {
            unsafe { libc::kill(sleeper as i32, libc::SIGKILL) };
        }
        assert!(died, "the child outlived its parent");
    }
}
