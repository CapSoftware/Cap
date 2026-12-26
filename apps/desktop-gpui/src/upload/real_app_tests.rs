//! The real app against `MockCap`: record, crash, cancel and recover Instant
//! recordings, then check what reached the mock server and what was left on
//! disk. Each case needs a built app and screen recording permission, so they
//! are ignored by default:
//!
//! ```sh
//! CAP_GPUI_REAL_APP_BIN=target/debug/cap-gpui \
//!   cargo test --bin cap-gpui real_app -- --ignored --test-threads=1
//! ```

use super::verify_tests::{API_KEY, Fault, MockCap, OWNER, Route, rule};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant, SystemTime},
};

const JOURNAL: &str = "gpui-instant-cleanup.json";
const STATE: &str = "instant-upload.json";

struct Sandbox {
    root: tempfile::TempDir,
}

impl Sandbox {
    /// Kept under `CAP_GPUI_REAL_APP_ARTIFACTS` when that is set, so a failed
    /// run leaves the app's logs and recordings behind.
    fn new(server: &str, countdown: u32) -> Self {
        let root = match std::env::var_os("CAP_GPUI_REAL_APP_ARTIFACTS") {
            Some(directory) => {
                std::fs::create_dir_all(&directory).unwrap();
                tempfile::Builder::new()
                    .prefix("sandbox-")
                    .disable_cleanup(true)
                    .tempdir_in(directory)
                    .unwrap()
            }
            None => tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(root.path().join("recordings")).unwrap();
        std::fs::create_dir_all(root.path().join("logs")).unwrap();
        std::fs::write(
            root.path().join("store"),
            serde_json::to_vec(&json!({
                "general_settings": {
                    "serverUrl": server,
                    "enableNotifications": false,
                    "hasCompletedOnboarding": true,
                    "recordingCountdown": countdown,
                    "enableTelemetry": false,
                },
                "recording_start_safety": {
                    "confirmBeforeRecordingWithoutMicrophone": false,
                },
                "auth": {
                    "secret": { "api_key": API_KEY },
                    "user_id": OWNER,
                    "plan": { "upgraded": true, "manual": true },
                    "organizations": [],
                },
            }))
            .unwrap(),
        )
        .unwrap();
        Self { root }
    }

    fn set_general(&self, key: &str, value: Value) {
        let path = self.root.path().join("store");
        let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        store["general_settings"][key] = value;
        std::fs::write(path, serde_json::to_vec(&store).unwrap()).unwrap();
    }

    fn set_store(&self, key: &str, value: Value) {
        let path = self.root.path().join("store");
        let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        store[key] = value;
        std::fs::write(path, serde_json::to_vec(&store).unwrap()).unwrap();
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn launch(&self, name: &str, env: &[(&str, &str)]) -> App {
        let binary = std::env::var("CAP_GPUI_REAL_APP_BIN")
            .expect("set CAP_GPUI_REAL_APP_BIN to the built cap-gpui binary");
        let log = std::fs::File::create(self.root.path().join(format!("{name}.log"))).unwrap();
        let mut command = Command::new(binary);
        command
            .env("CAP_GPUI_APP_DATA_DIR", self.root.path())
            .env("CAP_GPUI_RECORDINGS_DIR", self.recordings())
            .env("CAP_GPUI_LOG_DIR", self.root.path().join("logs"))
            .env("CAP_GPUI_NO_TRAY", "1")
            .env("CAP_GPUI_NO_MENUS", "1")
            .env("CAP_GPUI_AUTO_NO_MIC", "1")
            .env("RUST_LOG", "cap_gpui=info,cap_recording=info")
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        for (key, value) in env {
            command.env(key, value);
        }
        App(Some(command.spawn().unwrap()))
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.path().join(format!("{name}.log"))).unwrap_or_default()
    }

    /// Every line in this sandbox's launch logs, Cap logs and crash record
    /// that says the app panicked or crashed. Cap writes a panic to its crash
    /// record first and moves its stderr, where Rust prints "panicked at",
    /// into its log directory, so a launch's own log can miss it.
    fn panics(&self) -> Vec<String> {
        let mut text = String::new();
        for directory in [
            self.root.path().to_path_buf(),
            self.root.path().join("logs"),
        ] {
            let Ok(entries) = std::fs::read_dir(directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".log") || name.starts_with("cap-gpui.log") {
                    let bytes = std::fs::read(entry.path()).unwrap_or_default();
                    text.push_str(&String::from_utf8_lossy(&bytes));
                    text.push('\n');
                }
            }
        }
        panic_lines(&text)
    }

    fn recordings(&self) -> PathBuf {
        self.root.path().join("recordings")
    }

    fn journal(&self) -> Vec<Value> {
        std::fs::read(self.root.path().join(JOURNAL))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|journal| journal["entries"].as_array().cloned())
            .unwrap_or_default()
    }

    fn projects(&self) -> Vec<PathBuf> {
        let mut projects: Vec<_> = std::fs::read_dir(self.recordings())
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|extension| extension == "cap"))
                    .collect()
            })
            .unwrap_or_default();
        projects.sort();
        projects
    }

    fn project_for(&self, video_id: &str) -> Option<PathBuf> {
        self.projects()
            .into_iter()
            .find(|project| state(project).is_some_and(|state| state["video_id"] == video_id))
    }

    /// Moves every journal entry and upload state an hour into the past, as
    /// if the crashed session ended long before the relaunch.
    fn age(&self) {
        let path = self.root.path().join(JOURNAL);
        if let Ok(bytes) = std::fs::read(&path) {
            let mut journal: Value = serde_json::from_slice(&bytes).unwrap();
            let past = chrono::Utc::now().timestamp() - 3600;
            for entry in journal["entries"].as_array_mut().into_iter().flatten() {
                entry["created_at"] = json!(past);
                entry["next_attempt_at"] = json!(past);
            }
            std::fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
        }
        for project in self.projects() {
            let state = project.join(STATE);
            if state.exists() {
                std::fs::File::options()
                    .write(true)
                    .open(&state)
                    .unwrap()
                    .set_modified(SystemTime::now() - Duration::from_secs(3600))
                    .unwrap();
            }
        }
    }
}

fn state(project: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(project.join(STATE)).ok()?).ok()
}

fn meta(project: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(project.join("recording-meta.json")).ok()?).ok()
}

fn media_files(project: &Path) -> usize {
    fn walk(directory: &Path, depth: usize) -> usize {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return 0;
        };
        entries
            .flatten()
            .map(|entry| {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if path.is_dir() {
                    if depth > 0 { walk(&path, depth - 1) } else { 0 }
                } else {
                    let sized = entry.metadata().is_ok_and(|metadata| metadata.len() > 0);
                    let segment = name.ends_with(".m4s")
                        || name.ends_with(".m4s.tmp")
                        || name.ends_with(".m4s.unsealed");
                    usize::from(
                        sized && (segment || (name.ends_with(".mp4") && !name.starts_with("init"))),
                    )
                }
            })
            .sum()
    }
    walk(&project.join("content"), 3)
}

fn finished_segments(project: &Path) -> usize {
    std::fs::read(project.join("content/display/manifest.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|manifest| {
            manifest["segments"].as_array().map(|segments| {
                segments
                    .iter()
                    .filter(|segment| segment["is_complete"] == true)
                    .count()
            })
        })
        .unwrap_or(0)
}

/// Waits for `done` while the app runs. If the app does not get there in
/// time, its threads are sampled into the sandbox before the test fails, so a
/// hang can be diagnosed from the artifacts.
async fn wait_for_app(
    sandbox: &Sandbox,
    app: &App,
    what: &str,
    timeout: Duration,
    mut done: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + timeout;
    while !done() {
        if Instant::now() >= deadline {
            let report = sandbox.root.path().join("hang-sample.txt");
            #[cfg(target_os = "macos")]
            let _ = Command::new("sample")
                .args([&app.id().to_string(), "5", "-file"])
                .arg(&report)
                .status();
            panic!(
                "timed out waiting for {what}; app {} sampled to {}",
                app.id(),
                report.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A launched app, killed when dropped, so a failing test never leaves it
/// running into the next one.
struct App(Option<Child>);

impl App {
    fn id(&self) -> u32 {
        self.0.as_ref().map_or(0, Child::id)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn kill(app: App) {
    drop(app);
}

/// The lines that say Cap panicked or crashed, in any form it writes: its
/// crash record and log ("panic thread="), Rust's stderr ("panicked at") and
/// the fault handler ("native crash:").
fn panic_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(without_ansi)
        .filter(|line| {
            ["panicked at", "panic thread=", "native crash:"]
                .iter()
                .any(|form| line.contains(form))
        })
        .collect()
}

#[test]
fn panic_lines_sees_every_form_cap_writes() {
    let unclean =
        "2026-12-08T17:18:51.000Z previous session ended without a clean quit: pid=7 version=0.7.0";
    assert!(panic_lines(&format!("INFO cap_gpui: main window opened\n{unclean}\n")).is_empty());
    for text in [
        "ERROR cap_gpui::crash_capture: panic thread=main location=x.rs:1:1 message=boom",
        "\u{1b}[31mERROR\u{1b}[0m \u{1b}[2mcap_gpui::crash_capture\u{1b}[0m\u{1b}[2m:\u{1b}[0m panic \u{1b}[3mthread\u{1b}[0m\u{1b}[2m=\u{1b}[0mmain",
        "2026-12-08T17:18:51.000Z panic thread=main at x.rs:1:1: boom\n   0: backtrace",
        "thread 'main' panicked at x.rs:1:1:\nboom",
        "native crash: signal 11 (SIGSEGV) fault address 0x0000000000000000 pid 7",
        "native crash: unhandled exception 0xc0000005 at 0x0000000000000010\r",
    ] {
        assert_eq!(panic_lines(text).len(), 1, "{text:?}");
    }
}

/// A panic only in the crash record, as when stderr went to the log
/// directory and the log queue never drained, still fails the run.
#[test]
fn a_panic_in_the_crash_record_is_seen() {
    let sandbox = Sandbox::new("http://127.0.0.1:9", 0);
    std::fs::write(
        sandbox.path("record.log"),
        "INFO cap_gpui: main window opened\n",
    )
    .unwrap();
    assert!(sandbox.panics().is_empty());
    std::fs::write(
        sandbox.path("logs").join(crate::crash_capture::CRASH_FILE),
        "2026-12-08T17:18:51.000Z panic thread=main at x.rs:1:1: boom\n",
    )
    .unwrap();
    let panics = sandbox.panics();
    assert_eq!(panics.len(), 1, "{panics:?}");
}

fn without_ansi(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

/// A normal Instant recording uploads, verifies, and leaves nothing for the
/// cleanup journal.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_instant_recording_uploads_and_verifies() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch("record", &[("CAP_GPUI_AUTO_RECORD", "instant:6")]);
    wait_for_app(
        &sandbox,
        &app,
        "a verified upload",
        Duration::from_secs(180),
        || {
            sandbox
                .projects()
                .first()
                .and_then(|project| state(project))
                .is_some_and(|state| state["phase"] == "Verified")
        },
    )
    .await;
    kill(app);
    let video = mock.created();
    assert_eq!(video.len(), 1, "{video:?}");
    assert!(
        mock.confirmations()
            .iter()
            .any(|confirmation| confirmation["videoId"] == video[0].as_str())
    );
    assert!(mock.deleted().is_empty(), "{:?}", mock.deleted());
    assert!(sandbox.journal().is_empty(), "{:?}", sandbox.journal());
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// An Instant recording with the camera on uploads and verifies. On Linux the
/// camera is drawn into the screen video, so a camera that stalls or sends a
/// bad frame stops the recording. Runs only with `CAP_GPUI_REAL_APP_CAMERA=1`,
/// since it needs a camera attached; the CI job feeds a virtual one and checks
/// its picture reached the video.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_instant_recording_with_camera_uploads_and_verifies() {
    if std::env::var("CAP_GPUI_REAL_APP_CAMERA").is_err() {
        eprintln!("skipped: set CAP_GPUI_REAL_APP_CAMERA=1 where a camera is attached");
        return;
    }
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch(
        "camera",
        &[
            ("CAP_GPUI_AUTO_CAMERA", "1"),
            ("CAP_GPUI_AUTO_RECORD", "instant:60"),
        ],
    );
    // On X11 a window recorded with the camera hides Cap's controls, and the
    // recording waits for the Stop shortcut to start; the same shortcut stops
    // it, well before the automatic stop.
    #[cfg(target_os = "linux")]
    {
        let press = || {
            let status = Command::new("xdotool")
                .args(["key", "ctrl+shift+F9"])
                .status()
                .expect("install xdotool");
            assert!(status.success());
        };
        let sandbox = &sandbox;
        let logged = |line: &'static str| move || sandbox.log("camera").contains(line);
        let start = Duration::from_secs(60);
        wait_for_app(
            sandbox,
            &app,
            "the start press",
            start,
            logged("overlay start pressed"),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        press();
        wait_for_app(
            sandbox,
            &app,
            "the recording to start",
            start,
            logged("recording started"),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(8)).await;
        press();
    }
    wait_for_app(
        &sandbox,
        &app,
        "a verified upload",
        Duration::from_secs(180),
        || {
            sandbox
                .projects()
                .first()
                .and_then(|project| state(project))
                .is_some_and(|state| state["phase"] == "Verified")
        },
    )
    .await;
    kill(app);
    let log = sandbox.log("camera");
    assert!(log.contains("auto-selecting camera"), "no camera selected");
    let video = mock.created();
    assert_eq!(video.len(), 1, "{video:?}");
    assert!(
        mock.confirmations()
            .iter()
            .any(|confirmation| confirmation["videoId"] == video[0].as_str())
    );
    let project = sandbox.projects().remove(0);
    assert!(finished_segments(&project) >= 3, "{}", project.display());
    assert!(mock.deleted().is_empty(), "{:?}", mock.deleted());
    assert!(sandbox.journal().is_empty(), "{:?}", sandbox.journal());
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// A Camera Only Instant recording uploads its MP4 once and verifies. The
/// upload is the recording itself, so it must not reach the server as a
/// replacement of the shared video, which the server answers by retiring the
/// recording's processing job. Runs only with `CAP_GPUI_REAL_APP_CAMERA=1`.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_camera_only_instant_recording_uploads_once_and_verifies() {
    if std::env::var("CAP_GPUI_REAL_APP_CAMERA").is_err() {
        eprintln!("skipped: set CAP_GPUI_REAL_APP_CAMERA=1 where a camera is attached");
        return;
    }
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch(
        "camera-only",
        &[
            ("CAP_GPUI_AUTO_CAMERA", "1"),
            ("CAP_GPUI_AUTO_OVERLAY", "camera"),
            ("CAP_GPUI_AUTO_RECORD", "instant:8"),
        ],
    );
    wait_for_app(
        &sandbox,
        &app,
        "a verified upload or a second upload",
        Duration::from_secs(240),
        || {
            mock.count("POST", "/api/upload/multipart/initiate") > 1
                || sandbox
                    .projects()
                    .first()
                    .and_then(|project| state(project))
                    .is_some_and(|state| state["phase"] == "Verified")
        },
    )
    .await;
    kill(app);
    let log = sandbox.log("camera-only");
    assert!(log.contains("auto-selecting camera"), "no camera selected");
    let mut video = mock.created();
    video.dedup();
    assert_eq!(video.len(), 1, "{video:?}");
    assert_eq!(
        mock.count("POST", "/api/upload/multipart/initiate"),
        1,
        "{}",
        mock.timeline()
    );
    assert!(mock.replaced().is_empty(), "{}", mock.timeline());
    let state = state(&sandbox.projects().remove(0)).unwrap();
    assert_eq!(state["kind"], "Mp4");
    assert_eq!(state["phase"], "Verified", "{state}");
    assert_eq!(mock.confirmations().len(), 1, "{}", mock.timeline());
    assert!(mock.deleted().is_empty(), "{:?}", mock.deleted());
    assert!(sandbox.journal().is_empty(), "{:?}", sandbox.journal());
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// The owner deletes a camera-only Instant cap on the web while its upload
/// waits to retry. The retry must not bring the cap back under the same link:
/// it stops as deleted on the web and keeps the local recording. Runs only
/// with `CAP_GPUI_REAL_APP_CAMERA=1`.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_camera_only_upload_deleted_during_retry_is_not_recreated() {
    if std::env::var("CAP_GPUI_REAL_APP_CAMERA").is_err() {
        eprintln!("skipped: set CAP_GPUI_REAL_APP_CAMERA=1 where a camera is attached");
        return;
    }
    let mock = MockCap::start(vec![
        rule(Route::Api("multipart/initiate"), Fault::Status(500)).times(1000),
    ])
    .await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch(
        "camera-only",
        &[
            ("CAP_GPUI_AUTO_CAMERA", "1"),
            ("CAP_GPUI_AUTO_OVERLAY", "camera"),
            ("CAP_GPUI_AUTO_RECORD", "instant:8"),
        ],
    );
    wait_for_app(
        &sandbox,
        &app,
        "the first upload try to fail",
        Duration::from_secs(240),
        || {
            sandbox
                .projects()
                .first()
                .and_then(|project| state(project))
                .is_some_and(|state| state["phase"] == "Retrying")
        },
    )
    .await;
    let project = sandbox.projects().remove(0);
    let video = state(&project).unwrap()["video_id"]
        .as_str()
        .unwrap()
        .to_string();
    mock.delete_on_web(&video);
    wait_for_app(
        &sandbox,
        &app,
        "the retry to stop or bring the cap back",
        Duration::from_secs(300),
        || {
            !mock.recreated().is_empty()
                || state(&project)
                    .is_some_and(|state| state["phase"] == "Failed" || state["phase"] == "Verified")
        },
    )
    .await;
    kill(app);
    let state = state(&project).unwrap();
    assert!(mock.recreated().is_empty(), "{}", mock.timeline());
    assert_eq!(state["kind"], "Mp4", "{state}");
    assert_eq!(state["phase"], "Failed", "{state}");
    assert_eq!(
        state["last_error"],
        super::queue::RECORDING_DELETED_ON_WEB,
        "{state}"
    );
    assert!(mock.confirmations().is_empty(), "{}", mock.timeline());
    let output = std::fs::metadata(project.join("content/output.mp4")).unwrap();
    assert!(output.len() > 0);
    assert!(mock.deleted().is_empty(), "{:?}", mock.deleted());
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// The owner replaces the cap's video on the web, for example with a web
/// edit, before the Instant upload finishes. The server answers completion
/// with 409 "output-replaced": the queue stops there without uploading the
/// recording again, and keeps the local recording.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_instant_upload_replaced_on_the_web_stops_quietly() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch("record", &[("CAP_GPUI_AUTO_RECORD", "instant:6")]);
    wait_for_app(
        &sandbox,
        &app,
        "the recording's video id",
        Duration::from_secs(120),
        || {
            sandbox
                .projects()
                .first()
                .and_then(|project| state(project))
                .is_some_and(|state| state["video_id"].is_string())
        },
    )
    .await;
    let project = sandbox.projects().remove(0);
    let video = state(&project).unwrap()["video_id"]
        .as_str()
        .unwrap()
        .to_string();
    mock.replace_on_web(&video);
    wait_for_app(
        &sandbox,
        &app,
        "the upload to stop",
        Duration::from_secs(240),
        || {
            state(&project).is_some_and(|state| {
                state["phase"] == "Failed"
                    || state["phase"] == "Verified"
                    || state["attempt_count"].as_u64().unwrap_or(0) > 1
            })
        },
    )
    .await;
    kill(app);
    let state = state(&project).unwrap();
    assert_eq!(state["phase"], "Failed", "{state}");
    assert_eq!(
        state["last_error"],
        super::queue::RECORDING_REPLACED_ON_WEB,
        "{state}"
    );
    assert_eq!(state["attempt_count"], 1, "{state}");
    assert!(state["next_retry_at"].is_null(), "{state}");
    assert_eq!(
        mock.count("POST", "/api/upload/recording-complete"),
        1,
        "{}",
        mock.timeline()
    );
    assert!(media_files(&project) > 0);
    assert!(mock.deleted().is_empty(), "{:?}", mock.deleted());
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// Main window when recording starts: Close hides the main window and
/// Minimise sends it to the Dock, and the reshow at the end of the recording
/// brings either back on screen. Read from the window state the auto-record
/// harness logs.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_recording_start_behaviour_minimises_or_hides_main_window() {
    for (behaviour, minimized) in [("minimise", true), ("close", false)] {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        sandbox.set_general("mainWindowRecordingStartBehaviour", json!(behaviour));
        // The Instant "Show Cap" outcome, so the end of the recording reshows
        // the main window, and no startup screen to take its place.
        sandbox.set_general("disableAutoOpenLinks", json!(true));
        sandbox.set_general("showMainWindowAfterInstantRecording", json!(true));
        sandbox.set_general("hasCompletedStartup", json!(true));
        let app = sandbox.launch(behaviour, &[("CAP_GPUI_AUTO_RECORD", "instant:3")]);
        wait_for_app(
            &sandbox,
            &app,
            "the main window after the recording",
            Duration::from_secs(120),
            || {
                sandbox
                    .log(behaviour)
                    .contains("auto-record main window after the recording")
            },
        )
        .await;
        kill(app);
        let log = without_ansi(&sandbox.log(behaviour));
        let state = |when: &str| {
            log.lines()
                .find(|line| line.contains(&format!("auto-record main window {when}")))
                .map(|line| {
                    (
                        line.contains("visible=true"),
                        line.contains("minimized=true"),
                    )
                })
                .unwrap_or_else(|| panic!("{behaviour}: no state {when}: {log}"))
        };
        assert_eq!(
            state("while recording"),
            (false, minimized),
            "{behaviour}: {log}"
        );
        assert_eq!(
            state("after the recording"),
            (true, false),
            "{behaviour}: {log}"
        );
    }
}

/// After an Instant recording or a deletion, the main window stays away only
/// when the person picked that outcome in Settings; the defaults keep
/// showing it, since Linux has no Dock to bring it back. Read from the X
/// server: the main window is the one titled "Cap", and it is back when it
/// is mapped. Runs on Xvfb with `CAP_GPUI_AUTO_OVERLAY=window`, like the
/// Instant cases.
#[cfg(target_os = "linux")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_linux_main_window_follows_the_after_recording_settings() {
    type Case<'a> = (&'a str, &'a str, &'a [(&'a str, Value)], bool, bool);
    let cases: &[Case] = &[
        ("instant-default", "instant:3", &[], false, true),
        (
            "instant-open-link-chosen",
            "instant:3",
            &[
                ("disableAutoOpenLinks", json!(false)),
                ("showMainWindowAfterInstantRecording", json!(false)),
            ],
            false,
            false,
        ),
        (
            "instant-show-cap",
            "instant:3",
            &[
                ("disableAutoOpenLinks", json!(true)),
                ("showMainWindowAfterInstantRecording", json!(true)),
            ],
            false,
            true,
        ),
        ("delete-default", "studio:3", &[], true, true),
        (
            "delete-do-nothing-chosen",
            "studio:3",
            &[("postDeletionBehaviour", json!("doNothing"))],
            true,
            false,
        ),
        (
            "delete-reopen",
            "studio:3",
            &[("postDeletionBehaviour", json!("reopenRecordingWindow"))],
            true,
            true,
        ),
    ];
    let mut wrong = Vec::new();
    for &(name, record, settings, delete, shown) in cases {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        sandbox.set_general("hasCompletedStartup", json!(true));
        for (key, value) in settings {
            sandbox.set_general(key, value.clone());
        }
        let mut env = vec![("CAP_GPUI_AUTO_RECORD", record), ("BROWSER", "true")];
        if delete {
            env.push(("CAP_GPUI_AUTO_DELETE", "1"));
        }
        let app = sandbox.launch(name, &env);
        wait_for_app(
            &sandbox,
            &app,
            "the main window after the recording",
            Duration::from_secs(120),
            || {
                sandbox
                    .log(name)
                    .contains("auto-record main window after the recording")
            },
        )
        .await;
        let mapped = x11_window_mapped("Cap");
        kill(app);
        eprintln!("{name}: main window mapped {mapped:?}, expected {shown}");
        if mapped != Some(shown) {
            wrong.push((name, mapped, sandbox.log(name)));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Whether a window with this exact title is mapped, searching the whole
/// tree so a window manager's frames are looked through. `None` when no
/// window has the title.
#[cfg(target_os = "linux")]
fn x11_window_mapped(title: &str) -> Option<bool> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, MapState, Window};
    let (connection, screen) = x11rb::connect(None).ok()?;
    let root = connection.setup().roots[screen].root;
    let utf8 = connection
        .intern_atom(false, b"UTF8_STRING")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let net_name = connection
        .intern_atom(false, b"_NET_WM_NAME")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let mut found = None;
    let mut pending: Vec<Window> = vec![root];
    while let Some(window) = pending.pop() {
        if let Some(tree) = connection
            .query_tree(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
        {
            pending.extend(tree.children);
        }
        let name = [
            (net_name, utf8),
            (AtomEnum::WM_NAME.into(), AtomEnum::STRING.into()),
        ]
        .into_iter()
        .find_map(|(property, kind)| {
            let reply = connection
                .get_property(false, window, property, kind, 0, 256)
                .ok()?
                .reply()
                .ok()?;
            (!reply.value.is_empty()).then_some(reply.value)
        });
        if name.as_deref() != Some(title.as_bytes()) {
            continue;
        }
        let viewable = connection
            .get_window_attributes(window)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some_and(|attributes| attributes.map_state == MapState::VIEWABLE);
        found = Some(found.unwrap_or(false) || viewable);
    }
    found
}

/// "Show in overlay" (`showOverlay`, as 0.6.0 stored it) puts the finished
/// Studio recording in the floating overlay and leaves the main window,
/// hidden at start, out of the way.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_studio_overlay_keeps_the_main_window_hidden() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    sandbox.set_general("mainWindowRecordingStartBehaviour", json!("close"));
    sandbox.set_general("postStudioRecordingBehaviour", json!("showOverlay"));
    sandbox.set_general("hasCompletedStartup", json!(true));
    let app = sandbox.launch("overlay", &[("CAP_GPUI_AUTO_RECORD", "studio:3")]);
    wait_for_app(
        &sandbox,
        &app,
        "the recordings overlay",
        Duration::from_secs(120),
        || {
            let log = sandbox.log("overlay");
            log.contains("recordings overlay shown")
                && log.contains("auto-record main window after the recording")
        },
    )
    .await;
    kill(app);
    let log = without_ansi(&sandbox.log("overlay"));
    let after = log
        .lines()
        .find(|line| line.contains("auto-record main window after the recording"))
        .unwrap_or_else(|| panic!("no state after the recording: {log}"));
    assert!(after.contains("visible=false"), "{log}");
    assert!(log.contains("recordings overlay shown cards=1"), "{log}");
    assert_eq!(sandbox.projects().len(), 1, "{log}");
}

/// Every overlay action on a real Studio recording, driven in order by
/// `CAP_GPUI_AUTO_RECORDINGS_OVERLAY`: Copy renders and puts the file on the
/// clipboard; Share fails once on a server error, then Retry uploads to the
/// organization picked in the export dialog and copies the link; Export
/// renders to the chosen file; Edit opens the editor.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_overlay_actions_copy_share_retry_export_and_edit() {
    let mock = MockCap::start(vec![rule(Route::Api("video/create"), Fault::Status(500))]).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    sandbox.set_general("postStudioRecordingBehaviour", json!("showOverlay"));
    sandbox.set_general("hasCompletedStartup", json!(true));
    let store_path = sandbox.root.path().join("store");
    let mut store: Value = serde_json::from_slice(&std::fs::read(&store_path).unwrap()).unwrap();
    store["auth"]["organizations"] = json!([
        { "id": "org-first", "name": "First" },
        { "id": "org-picked", "name": "Picked" },
    ]);
    std::fs::write(&store_path, serde_json::to_vec(&store).unwrap()).unwrap();
    std::fs::write(
        sandbox.root.path().join("gpui-state.json"),
        serde_json::to_vec(&json!({ "export": {
            "format": "Mp4", "fps": 30, "export_to": "link", "resolution": "1080p",
            "compression": "Web", "optimize_filesize": false, "cursor_only": false,
            "custom_bpp": null, "force_ffmpeg_decoder": false, "advanced_open": false,
            "organization_id": "org-picked", "turbo": false, "gif_quality": null,
        }}))
        .unwrap(),
    )
    .unwrap();
    let exported = sandbox.root.path().join("exported.mp4");
    let exported_text = exported.to_string_lossy().to_string();
    let app = sandbox.launch(
        "actions",
        &[
            ("CAP_GPUI_AUTO_RECORD", "studio:3"),
            (
                "CAP_GPUI_AUTO_RECORDINGS_OVERLAY",
                "copy,share,share,export,edit",
            ),
            ("CAP_GPUI_AUTO_EXPORT", exported_text.as_str()),
        ],
    );
    wait_for_app(
        &sandbox,
        &app,
        "every overlay action",
        Duration::from_secs(300),
        || {
            let log = without_ansi(&sandbox.log("actions"));
            log.contains("kind=Save ok=true") && log.contains("editor window opened")
        },
    )
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let clipboard = Command::new("pbpaste").output().unwrap();
    kill(app);
    let log = without_ansi(&sandbox.log("actions"));
    let finished: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("recordings overlay action finished"))
        .collect();
    assert_eq!(finished.len(), 4, "{log}");
    assert!(finished[0].contains("kind=Copy ok=true"), "{log}");
    assert!(finished[1].contains("kind=Share ok=false"), "{log}");
    assert!(finished[2].contains("kind=Share ok=true"), "{log}");
    assert!(finished[3].contains("kind=Save ok=true"), "{log}");

    let project = sandbox.projects().pop().expect("the recording");
    let copied = project.join("output").join("result.mp4");
    assert!(
        log.contains(&format!(
            "recordings overlay copies the render path={}",
            copied.display()
        )),
        "{log}"
    );
    assert_eq!(&std::fs::read(&copied).unwrap()[4..8], b"ftyp");
    assert_eq!(&std::fs::read(&exported).unwrap()[4..8], b"ftyp");

    assert_eq!(mock.count("GET", "video/create"), 2);
    assert_eq!(mock.created_orgs(), vec![Some("org-picked".to_string())]);
    let link = meta(&project).unwrap()["sharing"]["link"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        link.ends_with(&format!("/s/{}", mock.created()[0])),
        "{link}"
    );
    assert_eq!(String::from_utf8_lossy(&clipboard.stdout).trim(), link);

    let edit = log
        .find("recordings overlay auto action step=edit")
        .expect("the edit step ran");
    assert!(log[edit..].contains("editor window opened"), "{log}");
}

/// The After an Instant recording outcome decides whether the main window,
/// hidden at start, comes back once the recording finishes: only Show Cap
/// takes the reshow, so opening the link never leaves it on screen behind the
/// browser. The reshow itself lands on onboarding here (the runner grants no
/// Accessibility), so the check reads the decisions the app logs. Linux
/// restores the window through its clean-capture lease instead, so the check
/// is macOS only.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_instant_outcome_decides_whether_main_window_returns() {
    for (name, disable_open, show_main, returns) in [
        ("open-link", false, false, false),
        ("show-cap", true, true, true),
        ("copy-link", true, false, false),
    ] {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        sandbox.set_general("disableAutoOpenLinks", json!(disable_open));
        sandbox.set_general("showMainWindowAfterInstantRecording", json!(show_main));
        let app = sandbox.launch(name, &[("CAP_GPUI_AUTO_RECORD", "instant:3")]);
        wait_for_app(
            &sandbox,
            &app,
            "a verified upload",
            Duration::from_secs(180),
            || {
                sandbox
                    .projects()
                    .first()
                    .and_then(|project| state(project))
                    .is_some_and(|state| state["phase"] == "Verified")
            },
        )
        .await;
        // Opening the link can hold the main thread while the browser starts,
        // so wait for the decision itself before the settle time.
        wait_for_app(
            &sandbox,
            &app,
            "the main window decision",
            Duration::from_secs(60),
            || {
                let log = without_ansi(&sandbox.log(name));
                log.split_once("recording finished")
                    .is_some_and(|(_, after)| {
                        after.contains("main window kept hidden after the Instant recording")
                            || after.contains("showing the main window")
                    })
            },
        )
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        kill(app);
        let log = without_ansi(&sandbox.log(name));
        let (_, after) = log
            .split_once("recording finished")
            .expect("the recording finished");
        let kept_hidden = after.contains("main window kept hidden after the Instant recording");
        let reshown = after.contains("showing the main window");
        assert_eq!(kept_hidden, !returns, "{name}: {after}");
        assert_eq!(reshown, returns, "{name}: {after}");
        assert_eq!(mock.created().len(), 1, "{name}");
    }
}

/// After deleting a recording decides whether the main window, hidden at
/// start, comes back once the bar's Delete has thrown the recording away:
/// only Reopen recording window brings it back. Read from the decisions the
/// app logs, as above, and macOS only for the same reason.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_post_deletion_behaviour_decides_whether_main_window_returns() {
    for (mode, behaviour, returns) in [
        ("studio", "doNothing", false),
        ("studio", "reopenRecordingWindow", true),
        ("instant", "doNothing", false),
    ] {
        let name = format!("{mode}-{behaviour}");
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        sandbox.set_general("postDeletionBehaviour", json!(behaviour));
        let app = sandbox.launch(
            &name,
            &[
                ("CAP_GPUI_AUTO_RECORD", &format!("{mode}:2")),
                ("CAP_GPUI_AUTO_DELETE", "1"),
            ],
        );
        let decided = || {
            without_ansi(&sandbox.log(&name))
                .split_once("auto-record delete requested")
                .is_some_and(|(_, after)| {
                    after.contains("main window kept hidden")
                        || after.contains("showing the main window")
                })
        };
        wait_for_app(
            &sandbox,
            &app,
            "the end of the deleted recording",
            Duration::from_secs(120),
            decided,
        )
        .await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        kill(app);
        let log = without_ansi(&sandbox.log(&name));
        let (_, after) = log.split_once("auto-record delete requested").unwrap();
        let kept_hidden = after.contains("main window kept hidden after the deleted recording");
        let reshown = after.contains("showing the main window");
        assert_eq!(kept_hidden, !returns, "{name}: {after}");
        assert_eq!(reshown, returns, "{name}: {after}");
        assert!(
            sandbox.projects().is_empty(),
            "{name}: {:?}",
            sandbox.projects()
        );
    }
}

/// Kills the app at points from the server video's creation through the
/// first seconds of capture, then relaunches long after. Each recording's state
/// is noted right after its kill, before anything else runs: a recording that
/// held media keeps its folder, its media and its server video, and every
/// crashed recording that held none in a folder still in progress has its
/// server video deleted.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_crashes_never_delete_a_recording_with_media() {
    struct Crashed {
        video: String,
        project: Option<PathBuf>,
        media: usize,
        in_progress: bool,
    }
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 2);
    let mut crashed = Vec::new();
    for (attempt, offset_ms) in [0u64, 150, 400, 800, 1500, 2500, 4000, 7000]
        .into_iter()
        .enumerate()
    {
        let created = mock.created().len();
        let app = sandbox.launch(
            &format!("crash-{attempt}"),
            &[("CAP_GPUI_AUTO_RECORD", "instant:60")],
        );
        wait_for_app(
            &sandbox,
            &app,
            "the server video",
            Duration::from_secs(60),
            || mock.created().len() > created,
        )
        .await;
        tokio::time::sleep(Duration::from_millis(offset_ms)).await;
        kill(app);
        let video = mock.created()[created].clone();
        let project = sandbox.project_for(&video);
        crashed.push(Crashed {
            media: project.as_deref().map(media_files).unwrap_or(0),
            in_progress: project
                .as_deref()
                .and_then(meta)
                .is_some_and(|meta| meta.get("recording").is_some()),
            video,
            project,
        });
    }
    sandbox.age();
    let app = sandbox.launch("sweep", &[]);
    tokio::time::sleep(Duration::from_secs(20)).await;
    kill(app);

    let deleted = mock.deleted();
    for recording in &crashed {
        let video = &recording.video;
        if recording.media > 0 {
            assert!(
                !deleted.contains(video),
                "{video} was deleted although its recording held media"
            );
            let project = recording.project.as_deref().unwrap();
            assert!(project.is_dir(), "{video}'s recording was removed");
            assert!(
                media_files(project) >= recording.media,
                "{video}'s recording lost media"
            );
        } else if recording.project.is_some() && recording.in_progress {
            assert!(
                deleted.contains(video),
                "{video} crashed before capturing anything but was kept"
            );
        }
    }
}

/// Kills the app mid-recording with media saved, then relaunches and presses
/// Recover: the recovered recording uploads under the same video id.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_recovered_recording_uploads() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch("record", &[("CAP_GPUI_AUTO_RECORD", "instant:120")]);
    wait_for_app(
        &sandbox,
        &app,
        "four finished segments",
        Duration::from_secs(120),
        || {
            sandbox
                .projects()
                .first()
                .is_some_and(|project| finished_segments(project) >= 4)
        },
    )
    .await;
    kill(app);
    let project = sandbox.projects().remove(0);
    let video = state(&project).unwrap()["video_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(mock.confirmations().is_empty());

    let app = sandbox.launch("recover", &[("CAP_GPUI_AUTO_RECOVER", "1")]);
    wait_for_app(
        &sandbox,
        &app,
        "the recovered upload to verify",
        Duration::from_secs(240),
        || state(&project).is_some_and(|state| state["phase"] == "Verified"),
    )
    .await;
    kill(app);
    assert!(project.join("content/output.mp4").is_file());
    assert!(
        mock.confirmations()
            .iter()
            .any(|confirmation| confirmation["videoId"] == video.as_str())
    );
    for index in 1..=4 {
        assert!(
            mock.object(&format!("{video}/segments/video/segment_{index:03}.m4s"))
                .is_some(),
            "segment {index} missing"
        );
    }
    assert!(!mock.deleted().contains(&video));
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// Stops the recording while its start is still in flight: the server video
/// it created is deleted and nothing is left behind. A stop that lands after
/// capture began exercises nothing, so the case retries until one lands
/// during the start, and fails if none does.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_cancelled_start_deletes_its_video() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 2);
    for attempt in 0..5 {
        let name = format!("cancel-{attempt}");
        let before = mock.created().len();
        let app = sandbox.launch(&name, &[("CAP_GPUI_AUTO_RECORD", "instant:2")]);
        wait_for_app(
            &sandbox,
            &app,
            "the server video",
            Duration::from_secs(60),
            || mock.created().len() > before,
        )
        .await;
        tokio::time::sleep(Duration::from_secs(15)).await;
        kill(app);
        let video = mock.created()[before].clone();
        if sandbox.log(&name).contains("recording started") {
            eprintln!("attempt {attempt}: the stop landed after capture began, retrying");
            continue;
        }
        assert!(mock.deleted().contains(&video), "{video} was not deleted");
        assert!(sandbox.project_for(&video).is_none());
        assert!(
            sandbox
                .journal()
                .iter()
                .all(|entry| entry["video_id"] != video.as_str()),
            "{:?}",
            sandbox.journal()
        );
        let panics = sandbox.panics();
        assert!(panics.is_empty(), "the app panicked: {panics:?}");
        return;
    }
    panic!("no stop landed while the start was in flight");
}

/// The start cue tells the user they are recording. An Instant start first
/// waits for the server to create its video, which takes seconds when earlier
/// takes are still uploading. The cue must wait for capture too: it used to
/// play and arm the start gate long before the pipeline existed, so the
/// opening words of the take were never recorded.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_start_cue_waits_for_a_slow_server_video() {
    let mock = MockCap::start(vec![rule(
        Route::Api("video/create"),
        Fault::Delay(Duration::from_secs(4)),
    )])
    .await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let app = sandbox.launch("slow-create", &[("CAP_GPUI_AUTO_RECORD", "instant:6")]);
    wait_for_app(
        &sandbox,
        &app,
        "a verified upload",
        Duration::from_secs(180),
        || {
            sandbox
                .projects()
                .first()
                .and_then(|project| state(project))
                .is_some_and(|state| state["phase"] == "Verified")
        },
    )
    .await;
    kill(app);
    let log = sandbox.log("slow-create");
    let line = |needle: &str| {
        log.lines()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("no {needle:?} in the app log:\n{log}"))
    };
    let building = line("starting recording");
    assert!(
        line("Recording start cue playing") > building,
        "the start cue played before capture was being built"
    );
    // Capture that is already running when the cue ends holds its first frame
    // behind the start gate. A cue that played first opened the gate before
    // any capture existed, so nothing was ever held.
    let first_frame = log
        .lines()
        .map(without_ansi)
        .find(|line| {
            line.contains("Start gate")
                && (line.contains("video frame") || line.contains("frame on screen"))
        })
        .unwrap_or_else(|| panic!("no first video frame in the app log:\n{log}"));
    let held = first_frame
        .split("held_frames=")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|count| count.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("no held_frames in {first_frame:?}"));
    assert!(
        held >= 1,
        "capture was not running when the start cue ended: {first_frame}"
    );
    assert_eq!(mock.created().len(), 1);
    let panics = sandbox.panics();
    assert!(panics.is_empty(), "the app panicked: {panics:?}");
}

/// Records in both modes, takes the capture source away with `lose`, and
/// checks that ScreenCaptureKit's "nothing to capture" ends the screen track
/// with its media on disk instead of failing it and leaving Stop and Quit
/// waiting on a capture that can never confirm cleanup. The app then stops
/// and saves the recording itself, well before the auto-record driver would
/// press Stop. `stops_after` is how long the recording waits for its source
/// to come back first, and `logs` what it has to log on the way.
#[cfg(target_os = "macos")]
async fn losing_the_capture_source_stops_and_saves(
    case: &str,
    settings: &[(&str, Value)],
    stops_after: Duration,
    logs: &[&str],
    env: impl Fn(&str) -> Vec<(String, String)>,
    lose: impl Fn(&str),
) {
    for mode in ["instant", "studio"] {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        for (key, value) in settings {
            sandbox.set_general(key, value.clone());
        }
        let name = format!("{case}-{mode}");
        let take = stops_after.as_secs() + if mode == "studio" { 30 } else { 90 };
        let mut vars = env(mode);
        vars.push(("CAP_GPUI_AUTO_RECORD".into(), format!("{mode}:{take}")));
        let vars = vars
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        let app = sandbox.launch(&name, &vars);
        wait_for_app(
            &sandbox,
            &app,
            "the recording to start",
            Duration::from_secs(120),
            || sandbox.log(&name).contains("recording started"),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(6)).await;
        lose(mode);
        let lost = Instant::now();
        let ended = |log: &str| {
            log.contains("Capture cleanup is unconfirmed")
                || log.contains("recording failed to stop cleanly")
                || log.contains("failed recording files preserved")
                || log.contains("recording finished")
        };
        wait_for_app(
            &sandbox,
            &app,
            "the recording to end",
            Duration::from_secs(60) + stops_after,
            || ended(&sandbox.log(&name)),
        )
        .await;
        let took = lost.elapsed();
        tokio::time::sleep(Duration::from_secs(2)).await;
        kill(app);
        let log = without_ansi(&sandbox.log(&name));
        assert!(
            took >= stops_after,
            "{case} {mode}: stopped {took:?} after losing its source, before {stops_after:?}:\n{log}"
        );
        for line in logs {
            assert!(
                log.contains(line),
                "{case} {mode}: never logged {line:?}:\n{log}"
            );
        }
        assert!(
            log.contains("Screen capture source disappeared"),
            "{case} {mode}: losing the source never reached the capture source:\n{log}"
        );
        assert!(
            !log.contains("Capture cleanup is unconfirmed"),
            "{case} {mode}: Stop was left waiting on a dead capture:\n{log}"
        );
        assert!(
            log.contains("capture source went away; stopping and saving the recording")
                && log.contains("recording finished")
                && !log.contains("recording pipeline failed"),
            "{case} {mode}: the recording was not stopped and saved when its source went away:\n{log}"
        );
        let projects = sandbox.projects();
        assert_eq!(projects.len(), 1, "{case} {mode}: {projects:?}");
        let project = &projects[0];
        // Raw fragments alone are what the failure left behind, so only
        // sealed output counts: finished Instant segments, and Studio segments
        // saved in the project so the editor can open it.
        if mode == "instant" {
            assert!(
                finished_segments(project) > 0,
                "{case} instant: no finished display segments in {}",
                project.display()
            );
        } else {
            let saved = meta(project)
                .and_then(|meta| meta["segments"].as_array().map(Vec::len))
                .unwrap_or(0);
            assert!(
                saved > 0,
                "{case} studio: no saved segments in {}: {:?}",
                project.display(),
                meta(project)
            );
        }
    }
}

/// The display sleeping mid-recording. Sleeping the display disturbs whoever
/// is at the machine, so this runs only with `CAP_GPUI_REAL_APP_DISPLAY_SLEEP=1`.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_display_sleep_ends_the_recording_with_its_media() {
    if std::env::var_os("CAP_GPUI_REAL_APP_DISPLAY_SLEEP").is_none() {
        eprintln!("set CAP_GPUI_REAL_APP_DISPLAY_SLEEP=1 to sleep the display");
        return;
    }
    losing_the_capture_source_stops_and_saves(
        "display-sleep",
        &[],
        Duration::ZERO,
        &[],
        |_| Vec::new(),
        |_| {
            assert!(
                Command::new("pmset")
                    .arg("displaysleepnow")
                    .status()
                    .unwrap()
                    .success()
            );
            std::thread::sleep(Duration::from_secs(8));
            let _ = Command::new("caffeinate").args(["-u", "-t", "2"]).status();
        },
    )
    .await;
}

/// The recorded window goes away. The document opens in a TextEdit instance
/// of its own, and only that instance is ended: scripting a close would need
/// Automation consent, which a fresh Mac asks for with a prompt nobody
/// answers, and quitting TextEdit would close every other document too.
#[cfg(target_os = "macos")]
async fn closing_the_recorded_window_stops_and_saves(
    case: &str,
    settings: &[(&str, Value)],
    stops_after: Duration,
    logs: &[&str],
) {
    fn text_edit_pids() -> Vec<String> {
        let out = Command::new("pgrep")
            .args(["-x", "TextEdit"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .map(str::to_owned)
            .collect()
    }
    let documents = tempfile::tempdir().unwrap();
    let opened = std::sync::Mutex::new(Vec::<String>::new());
    losing_the_capture_source_stops_and_saves(
        case,
        settings,
        stops_after,
        logs,
        |mode| {
            let title = format!("cap-capture-target-{mode}-{}", std::process::id());
            let document = documents.path().join(&title);
            std::fs::write(&document, "The window Cap records").unwrap();
            let before = text_edit_pids();
            assert!(
                Command::new("open")
                    .args(["-n", "-a", "TextEdit"])
                    .arg(&document)
                    .status()
                    .unwrap()
                    .success()
            );
            std::thread::sleep(Duration::from_secs(3));
            let ours: Vec<String> = text_edit_pids()
                .into_iter()
                .filter(|pid| !before.contains(pid))
                .collect();
            assert_eq!(ours.len(), 1, "{mode}: no TextEdit instance of our own");
            *opened.lock().unwrap() = ours;
            vec![
                ("CAP_GPUI_AUTO_OVERLAY".into(), "window".into()),
                ("CAP_GPUI_AUTO_WINDOW".into(), title),
            ]
        },
        |_| {
            for pid in opened.lock().unwrap().drain(..) {
                let _ = Command::new("kill").arg(&pid).status();
            }
        },
    )
    .await;
}

/// A focused-window capture loses its source when its window closes.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_recorded_window_closing_ends_the_recording_with_its_media() {
    closing_the_recorded_window_stops_and_saves(
        "window-closed",
        &[("windowCaptureStyle", json!("focusedWindow"))],
        Duration::ZERO,
        &["window_closed=true", "showing the recording ended notice"],
    )
    .await;
}

/// A screen-region capture of a window keeps its source, so its region goes
/// black, and the recording ends once the window has been gone for the wait.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_region_window_closing_goes_black_then_ends_the_recording() {
    closing_the_recorded_window_stops_and_saves(
        "region-window-closed",
        &[],
        cap_recording::screen_capture::window_presence::WINDOW_CLOSED_STOP_AFTER,
        &[
            "its region is black",
            "window_closed=true",
            "showing the recording ended notice",
        ],
    )
    .await;
}

/// A recording whose pipeline fails mid-capture (in the field an encoder or
/// capture task error; here the debug build's injected task failure) is
/// stopped by the app. Every capture task has already exited, so Stop must
/// confirm, keep the media and show the failure, instead of retaining a Stop
/// control that can never confirm and cancelling Quit.
#[cfg(target_os = "macos")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_pipeline_failure_stops_and_keeps_its_media() {
    for mode in ["instant", "studio"] {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        let name = format!("pipeline-failure-{mode}");
        let auto = format!("{mode}:90");
        let app = sandbox.launch(
            &name,
            &[
                ("CAP_GPUI_AUTO_RECORD", auto.as_str()),
                ("CAP_RECORDING_FAIL_PIPELINE_AFTER_MS", "6000"),
            ],
        );
        let ended = |log: &str| {
            log.contains("Capture cleanup is unconfirmed")
                || log.contains("recording failed to stop cleanly")
                || log.contains("recording finished")
        };
        wait_for_app(
            &sandbox,
            &app,
            "the failed recording to stop",
            Duration::from_secs(150),
            || ended(&sandbox.log(&name)),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        kill(app);
        let log = without_ansi(&sandbox.log(&name));
        assert!(
            log.contains("Injected pipeline failure") && log.contains("recording pipeline failed"),
            "{mode}: the injected failure never reached the session:\n{log}"
        );
        assert!(
            !log.contains("Capture cleanup is unconfirmed"),
            "{mode}: Stop was left waiting on a capture that had already ended:\n{log}"
        );
        assert!(
            log.contains("recording failed to stop cleanly"),
            "{mode}: the failure was not reported:\n{log}"
        );
        let projects = sandbox.projects();
        assert_eq!(projects.len(), 1, "{mode}: {projects:?}");
        let project = &projects[0];
        assert!(
            media_files(project) > 0,
            "{mode}: no media kept in {}",
            project.display()
        );
        if mode == "studio" {
            let status = meta(project).map(|meta| meta["status"].clone());
            assert!(
                status
                    .as_ref()
                    .is_some_and(|status| status["status"] == "Failed"),
                "studio: project not marked Failed for the editor's salvage: {status:?}"
            );
        }
    }
}

fn automation_rule(id: &str, trigger: &str, actions: Value) -> Value {
    json!({ "id": id, "name": id, "enabled": true, "trigger": trigger, "actions": actions })
}

fn shell(script: String) -> Value {
    json!({ "type": "runCommand", "program": "/bin/sh", "args": ["-c", script] })
}

fn export_action(destination: Value) -> Value {
    json!({ "type": "export", "profile": {
        "format": "mp4", "fps": 30, "resolutionBase": { "x": 1280, "y": 720 },
        "compression": "potato", "presetName": null
    }, "destination": destination })
}

fn exported_mp4(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|extension| extension == "mp4"))
}

fn video_seconds(path: &Path) -> f64 {
    let input = ffmpeg::format::input(path).unwrap();
    assert!(
        input.streams().best(ffmpeg::media::Type::Video).is_some(),
        "{} has no video",
        path.display()
    );
    input.duration() as f64 / f64::from(ffmpeg::ffi::AV_TIME_BASE)
}

/// The flow a user reported broken after the update, saved as they had it
/// (Export, then Delete local files, with the editor left to its default): a
/// Studio recording is compressed into another folder and the original
/// removed. A second rule on the same trigger runs too, and a disabled one
/// does not.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_compresses_then_deletes_a_studio_recording() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let compressed = sandbox.path("compressed");
    let second = sandbox.path("second-rule-ran");
    let disabled = sandbox.path("disabled-rule-ran");
    let mut off = automation_rule(
        "off",
        "studioRecordingFinished",
        json!([shell(format!("touch '{}'", disabled.display()))]),
    );
    off["enabled"] = json!(false);
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("compress", "studioRecordingFinished", json!([
                export_action(json!({ "customPath": { "dir": compressed } })),
                { "type": "deleteLocalFiles" }
            ])),
            off,
            automation_rule("second", "studioRecordingFinished", json!([
                shell(format!("touch '{}'", second.display()))
            ])),
        ]}),
    );
    let app = sandbox.launch("compress", &[("CAP_GPUI_AUTO_RECORD", "studio:5")]);
    wait_for_app(
        &sandbox,
        &app,
        "the compressed copy and the second rule",
        Duration::from_secs(240),
        || second.exists() && exported_mp4(&compressed).is_some() && sandbox.projects().is_empty(),
    )
    .await;
    kill(app);
    let log = without_ansi(&sandbox.log("compress"));
    let export = exported_mp4(&compressed).unwrap();
    let seconds = video_seconds(&export);
    assert!(seconds > 3.0, "the compressed copy is only {seconds}s");
    assert!(!disabled.exists(), "a disabled rule ran:\n{log}");
    assert!(
        log.contains("automation: deleting local recording"),
        "the recording was not removed by the rule:\n{log}"
    );
}

/// Delete local files keeps the recording when its export landed inside the
/// recording, and when the export before it failed. A later rule still runs.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_keeps_the_recording_when_the_copy_is_not_safe() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let last = sandbox.path("last-rule-ran");
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("inside", "studioRecordingFinished", json!([
                { "type": "skipEditor" },
                export_action(json!("projectFolder")),
                { "type": "deleteLocalFiles" }
            ])),
            automation_rule("failed", "studioRecordingFinished", json!([
                export_action(json!({ "customPath": { "dir": "/dev/null/cannot-exist" } })),
                { "type": "deleteLocalFiles" }
            ])),
            automation_rule("last", "studioRecordingFinished", json!([
                shell(format!("touch '{}'", last.display()))
            ])),
        ]}),
    );
    let app = sandbox.launch("unsafe", &[("CAP_GPUI_AUTO_RECORD", "studio:5")]);
    wait_for_app(
        &sandbox,
        &app,
        "the last rule",
        Duration::from_secs(240),
        || last.exists(),
    )
    .await;
    // Each rule's outcome is logged only after every rule has run, so the
    // last rule's file can appear before the refusals reach the log.
    wait_for_app(
        &sandbox,
        &app,
        "both refusals in the log",
        Duration::from_secs(30),
        || {
            let log = without_ansi(&sandbox.log("unsafe"));
            log.contains("inside the folder that would be deleted")
                && log.contains("export did not succeed")
        },
    )
    .await;
    kill(app);
    let log = without_ansi(&sandbox.log("unsafe"));
    let projects = sandbox.projects();
    assert_eq!(projects.len(), 1, "{projects:?}\n{log}");
    assert!(media_files(&projects[0]) > 0, "media lost:\n{log}");
    assert!(
        log.contains("inside the folder that would be deleted"),
        "the in-folder export was not refused:\n{log}"
    );
    assert!(
        log.contains("export did not succeed"),
        "the failed export was not refused:\n{log}"
    );
    assert!(
        !log.contains("automation: deleting local recording"),
        "{log}"
    );
}

/// Quitting while a rule runs never deletes, and the next launch does not
/// pick the rule up again.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_quit_mid_rule_keeps_the_recording() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let started = sandbox.path("rule-started");
    let compressed = sandbox.path("compressed");
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("slow", "studioRecordingFinished", json!([
                { "type": "skipEditor" },
                shell(format!("touch '{}'; sleep 60", started.display())),
                export_action(json!({ "customPath": { "dir": compressed } })),
                { "type": "deleteLocalFiles" }
            ])),
        ]}),
    );
    let app = sandbox.launch("quit", &[("CAP_GPUI_AUTO_RECORD", "studio:5")]);
    wait_for_app(
        &sandbox,
        &app,
        "the slow rule to start",
        Duration::from_secs(180),
        || started.exists(),
    )
    .await;
    kill(app);
    let relaunch = sandbox.launch("relaunch", &[]);
    tokio::time::sleep(Duration::from_secs(8)).await;
    kill(relaunch);
    let projects = sandbox.projects();
    assert_eq!(projects.len(), 1, "{projects:?}");
    assert!(media_files(&projects[0]) > 0);
    assert!(exported_mp4(&compressed).is_none());
    assert!(!without_ansi(&sandbox.log("relaunch")).contains("Running automation rule"));
}

/// Instant rules get the share link, and with "delete after upload" on the
/// folder stays until the rules that read it are done: the upload-completed
/// ones and the Instant recording's own, which run on their own.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_upload_rules_finish_before_cleanup() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    sandbox.set_general("deleteInstantRecordingsAfterUpload", json!(true));
    let link = sandbox.path("instant-link");
    let copied = sandbox.path("copied");
    let copied_by_instant = sandbox.path("copied-by-instant");
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("link", "instantRecordingFinished", json!([
                shell(format!("printf %s \"$CAP_SHARE_LINK\" > '{}'", link.display()))
            ])),
            automation_rule("instant-copy", "instantRecordingFinished", json!([
                shell(format!(
                    "sleep 8; cp -R \"$CAP_PROJECT_PATH\" '{}'",
                    copied_by_instant.display()
                ))
            ])),
            automation_rule("copy", "uploadCompleted", json!([
                shell(format!("sleep 3; cp -R \"$CAP_PROJECT_PATH\" '{}'", copied.display()))
            ])),
        ]}),
    );
    let app = sandbox.launch("instant", &[("CAP_GPUI_AUTO_RECORD", "instant:5")]);
    wait_for_app(
        &sandbox,
        &app,
        "the copy rule and the cleanup",
        Duration::from_secs(240),
        || {
            copied.join("recording-meta.json").exists()
                && copied_by_instant.join("recording-meta.json").exists()
                && sandbox.projects().is_empty()
        },
    )
    .await;
    kill(app);
    let video = mock.created();
    assert_eq!(video.len(), 1, "{video:?}");
    let shared = std::fs::read_to_string(&link).unwrap();
    assert!(shared.ends_with(&format!("/s/{}", video[0])), "{shared}");
    assert!(
        media_files(&copied) > 0,
        "the folder was removed under the rule"
    );
    assert!(
        media_files(&copied_by_instant) > 0,
        "the folder was removed under the Instant recording's rule"
    );
}

/// Screenshot rules run for every capture, including one that reuses the
/// path of a capture a rule already deleted, and a copy saved elsewhere is
/// what lets the capture go. With no filename template every capture is
/// `original.png`, and each save still keeps its own file.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_runs_for_every_screenshot() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let saved = sandbox.path("saved");
    let runs = sandbox.path("runs");
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("save", "screenshotTaken", json!([
                { "type": "skipEditor" },
                { "type": "saveToLocation", "dir": saved },
                { "type": "deleteLocalFiles" }
            ])),
            automation_rule("count", "screenshotTaken", json!([
                shell(format!("echo \"$CAP_IMAGE_PATH\" >> '{}'", runs.display()))
            ])),
        ]}),
    );
    let lines = || {
        std::fs::read_to_string(&runs)
            .unwrap_or_default()
            .lines()
            .map(PathBuf::from)
            .collect::<Vec<_>>()
    };
    for capture in 1..=2 {
        let name = format!("shot-{capture}");
        let app = sandbox.launch(&name, &[("CAP_GPUI_AUTO_RECORD", "screenshot")]);
        wait_for_app(
            &sandbox,
            &app,
            "the screenshot rules",
            Duration::from_secs(120),
            || lines().len() == capture,
        )
        .await;
        kill(app);
    }
    for image in lines() {
        assert!(!image.exists(), "{} was kept", image.display());
    }
    let mut copies = std::fs::read_dir(&saved)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    copies.sort();
    assert_eq!(copies, ["original (1).png", "original.png"]);
}

/// Apply preset through the open editor is on disk before the rule's next
/// action runs, so an Export (here a copy of the project config) right after
/// it sees the preset, not the look from before it.
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_automation_preset_is_saved_before_the_next_action() {
    let mock = MockCap::start(Vec::new()).await;
    let sandbox = Sandbox::new(&mock.url, 0);
    let copied = sandbox.path("config-after-preset.json");
    let mut preset = serde_json::to_value(cap_project::ProjectConfiguration::default()).unwrap();
    preset["background"]["padding"] = json!(37.0);
    sandbox.set_store(
        "presets",
        json!({ "default": null, "presets": [{ "name": "Padded", "config": preset }] }),
    );
    sandbox.set_store(
        "automations",
        json!({ "version": 1, "rules": [
            automation_rule("preset", "studioRecordingFinished", json!([
                { "type": "openEditor" },
                { "type": "applyPreset", "name": "Padded" },
                shell(format!(
                    "cp \"$CAP_PROJECT_PATH/project-config.json\" '{}'",
                    copied.display()
                ))
            ])),
        ]}),
    );
    let app = sandbox.launch("preset", &[("CAP_GPUI_AUTO_RECORD", "studio:5")]);
    wait_for_app(
        &sandbox,
        &app,
        "the config copied after the preset",
        Duration::from_secs(240),
        || copied.exists(),
    )
    .await;
    kill(app);
    let log = without_ansi(&sandbox.log("preset"));
    let config: Value = serde_json::from_slice(&std::fs::read(&copied).unwrap()).unwrap();
    assert_eq!(
        config["background"]["padding"].as_f64(),
        Some(37.0),
        "the next action saw the config from before the preset:\n{log}"
    );
    assert!(
        log.contains("automation: applying preset"),
        "the preset never ran:\n{log}"
    );
}

/// A finished MP4 has its `moov`; a capture cut off mid-write has none.
#[cfg(target_os = "linux")]
fn finished_mp4s(project: &Path) -> Vec<PathBuf> {
    fn has_moov(path: &Path) -> bool {
        let Ok(data) = std::fs::read(path) else {
            return false;
        };
        let mut at = 0;
        while at + 8 <= data.len() {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            if &data[at + 4..at + 8] == b"moov" {
                return true;
            }
            if size == 1 && at + 16 <= data.len() {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
            }
            if size < 8 {
                return false;
            }
            at += size;
        }
        false
    }
    fn walk(directory: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|extension| extension == "mp4")
                && !entry.file_name().to_string_lossy().starts_with("init")
                && has_moov(&path)
            {
                found.push(path);
            }
        }
    }
    let mut found = Vec::new();
    walk(&project.join("content"), &mut found);
    found
}

/// SIGTERM, as logout and shutdown send it, stops and saves a running
/// recording before the app ends, in both modes.
#[cfg(target_os = "linux")]
#[ignore]
#[tokio::test(flavor = "multi_thread")]
async fn real_app_sigterm_saves_the_recording() {
    for mode in ["studio", "instant"] {
        let mock = MockCap::start(Vec::new()).await;
        let sandbox = Sandbox::new(&mock.url, 0);
        let name = format!("sigterm-{mode}");
        let auto = format!("{mode}:120");
        let mut app = sandbox.launch(&name, &[("CAP_GPUI_AUTO_RECORD", auto.as_str())]);
        wait_for_app(
            &sandbox,
            &app,
            "the recording to start",
            Duration::from_secs(120),
            || sandbox.log(&name).contains("recording started"),
        )
        .await;
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(unsafe { libc::kill(app.id() as i32, libc::SIGTERM) }, 0);
        let child = app.0.as_mut().unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "{mode}: the app did not end after SIGTERM"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let log = without_ansi(&sandbox.log(&name));
        assert!(
            log.contains("recording finished"),
            "{mode}: SIGTERM did not finish the recording:\n{log}"
        );
        let projects = sandbox.projects();
        assert_eq!(projects.len(), 1, "{mode}: {projects:?}");
        assert!(
            !finished_mp4s(&projects[0]).is_empty(),
            "{mode}: no finished MP4 in {}",
            projects[0].display()
        );
    }
}
