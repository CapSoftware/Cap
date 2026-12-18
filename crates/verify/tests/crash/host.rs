use super::*;
use anyhow::{Result, ensure};
use cap_recording::{
    screen_capture::ScreenCaptureTarget,
    studio_host::{self, Capture, Controller, Take},
};
use std::{
    os::unix::process::ExitStatusExt,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

const ROLE: &str = "CAP_VERIFY_HOST_ROLE";
const DIRECTORY: &str = "CAP_VERIFY_HOST_DIRECTORY";
const SCENARIO: &str = "CAP_VERIFY_HOST_SCENARIO";

fn host_command() -> Result<Command> {
    command("host")
}

fn command(role: &str) -> Result<Command> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(["--exact", "host::peer", "--test-threads=1", "--nocapture"])
        .env(ROLE, role)
        .stdout(Stdio::null());
    // Peers run from deps/, where cap-muxer is not, and the stand-in host
    // records with the protected writer: hand down the binary found here.
    if let Ok(muxer) = cap_recording::oop_muxer::resolve_muxer_binary() {
        command.env(cap_recording::oop_muxer::ENV_BIN_PATH, muxer);
    }
    Ok(command)
}

struct Synthetic {
    path: PathBuf,
    continuation: Option<studio_host::Continuation>,
    project: PathBuf,
    stop: Arc<AtomicBool>,
    markers: AtomicUsize,
    recording: Option<std::thread::JoinHandle<Result<Run>>>,
    paused: bool,
    armed_at: Option<Instant>,
    segment: u32,
    held: bool,
}

impl Capture for Synthetic {
    fn arm(&mut self) {
        // A host that takes over a paused take records on resume, not on Arm.
        if self.paused {
            return;
        }
        self.armed_at = Some(Instant::now());
        let stop = self.stop.clone();
        let path = self.path.clone();
        let scenario = std::env::var(SCENARIO).unwrap();
        let kill_host = scenario.starts_with("host-");
        if kill_host {
            std::fs::write(self.path.join("armed"), b"").unwrap();
        }
        let initial = self.continuation.is_none();
        let second = self.segment == 1;
        // host-rejoin: the first host dies only once the app has reattached.
        let reattached = self.project.join("attached-1");
        // host-early dies on its first frame, before the writer has a fragment.
        let kill_at = if scenario == "host-early" { 0 } else { 88 };
        let kill_workers = matches!(scenario.as_str(), "rejoin" | "unreaped-rejoin");
        let seconds = if scenario == "silent-controller" {
            15.0
        } else {
            SECONDS
        };
        self.recording = Some(std::thread::spawn(move || {
            let events = path.clone();
            let live = Live {
                stop: Some(stop),
                on_frame: Some(Box::new(move |index| {
                    let due = if scenario == "host-rejoin" {
                        index >= kill_at && reattached.is_file()
                    } else {
                        index == kill_at
                    };
                    if kill_host && ((initial && due) || (!initial && index == 0)) {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap();
                        std::fs::write(events.join("boundary"), now.as_micros().to_string())
                            .unwrap();
                        if initial {
                            if scenario == "host-clean" {
                                std::process::exit(0);
                            }
                            signal(std::process::id(), "KILL").unwrap();
                        }
                    }
                    if second && index == 88 && scenario == "host-twice" {
                        std::fs::write(events.join("second-kill"), b"").unwrap();
                        signal(std::process::id(), "KILL").unwrap();
                    }
                    if kill_workers && matches!(index, 38 | 98) {
                        let worker = if index == 38 {
                            Worker::Encoder
                        } else {
                            Worker::Writer
                        };
                        let pid =
                            signal_worker(std::process::id(), worker, "KILL").expect("live worker");
                        std::fs::write(events.join(format!("killed-{index}")), pid.to_string())
                            .unwrap();
                    }
                })),
            };
            common::runtime().block_on(record(
                &path.join("display"),
                // A hosted take is always a protected one: the encoder runs in
                // its worker process and the writer is guarded and replayed.
                Arm::Protected,
                seconds,
                1,
                Some(&path.join("truth.txt")),
                live,
            ))
        }));
    }

    fn set_paused(&mut self, paused: bool) -> Result<()> {
        if std::env::var(SCENARIO).as_deref() == Ok("paused-rejoin") {
            ensure!(paused, "resumed without consent");
            self.stop.store(true, Ordering::Release);
            until(|| {
                self.recording
                    .as_ref()
                    .is_some_and(std::thread::JoinHandle::is_finished)
            })?;
        }
        self.paused = paused;
        Ok(())
    }

    fn is_paused(&self) -> Result<bool> {
        Ok(self.paused)
    }

    fn marker(&self, _: Instant) -> Result<usize> {
        let count = self.markers.fetch_add(1, Ordering::Relaxed) + 1;
        if matches!(
            std::env::var(SCENARIO).as_deref(),
            Ok("host-kill" | "host-rejoin")
        ) {
            let mut list = cap_recording::markers::read_recorded_markers(&self.project);
            list.push(cap_recording::markers::RecordedMarker {
                segment: u32::from(self.continuation.is_some()),
                offset: Some(0.5),
            });
            std::fs::write(
                self.project
                    .join(cap_recording::markers::RECORDING_MARKERS_FILE),
                serde_json::to_vec(&serde_json::json!({"markers": list}))?,
            )?;
        }
        Ok(count)
    }

    fn ended(&self) -> Option<Result<(), String>> {
        (!self.paused && self.recording.as_ref()?.is_finished()).then_some(Ok(()))
    }

    fn finish(self, discard: bool) -> Result<Option<Duration>> {
        ensure!(!discard, "unexpected discard");
        let elapsed = self.armed_at.map_or(0, |at| at.elapsed().as_millis());
        std::fs::write(self.path.join("stopping"), elapsed.to_string())?;
        // Like the app's held host: it recorded nothing and saves the take
        // from the segments earlier hosts left.
        if self.held {
            studio_host::recover_held(&self.project)?;
            std::fs::write(self.project.join("saved"), "held true")?;
            return Ok(None);
        }
        // Like the app, which keeps at least a second of a segment that a
        // Stop reaches right after it started.
        if self.recording.is_some() && self.continuation.is_some() {
            until(|| frames(&self.path) >= 16)?;
        }
        self.stop.store(true, Ordering::Release);
        if self.recording.is_none() && self.continuation.is_some() {
            std::fs::write(self.path.join("never-armed"), b"")?;
            return Ok(None);
        }
        let run = self
            .recording
            .context("not armed")?
            .join()
            .map_err(|_| anyhow!("capture died"))??;
        if self.continuation.is_some() {
            studio_host::recover_continued(&self.project, self.segment + 1)?;
        }
        std::fs::write(self.project.join("saved"), run.handed.len().to_string())?;
        Ok(None)
    }
}

fn frames(path: &Path) -> usize {
    read_truth(&path.join("truth.txt")).map_or(0, |(frames, _, _)| frames.len())
}

fn until(ready: impl Fn() -> bool) -> Result<()> {
    let begin = Instant::now();
    while !ready() {
        ensure!(
            begin.elapsed() < Duration::from_secs(18),
            "host test timed out"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

fn drive(role: &str, path: &Path, scenario: &str) -> Result<()> {
    common::init();
    if role == "host" {
        let mut attempt = 0;
        return studio_host::serve(
            |take, resume| {
                ensure!(take.project == path, "wrong host project");
                let (output, continuation, index) = if let Some(position) = resume {
                    // host-twice continues twice; every other scenario at most once.
                    let marker = if scenario == "host-twice" && path.join("replacing").exists() {
                        "replacing-2"
                    } else {
                        "replacing"
                    };
                    std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(path.join(marker))?;
                    ensure!(
                        matches!(
                            scenario,
                            "host-kill"
                                | "host-rejoin"
                                | "host-stop"
                                | "host-pause"
                                | "host-twice"
                                | "host-paused"
                                | "host-early"
                        ),
                        "unexpected replacement host"
                    );
                    ensure!(position.paused == (scenario == "host-paused"));
                    if position.paused {
                        (segment(path, 0), None, 0)
                    } else {
                        let restart = studio_host::Continuation::reserve(path, position.markers)?;
                        let index = restart.next_segment(path)?;
                        ensure!(
                            index == 1
                                || (scenario == "host-twice" && index == 2)
                                || (scenario == "host-early" && index == 0)
                        );
                        if matches!(scenario, "host-stop" | "host-pause") {
                            until(|| path.join("abort").is_file())?;
                        }
                        (segment(path, index), Some(restart), index)
                    }
                } else {
                    std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(path.join("one-host"))?;
                    if scenario.starts_with("host-") {
                        prepare_project(path)?;
                        (segment(path, 0), None, 0)
                    } else {
                        (take.project.clone(), None, 0)
                    }
                };
                Ok(Synthetic {
                    project: take.project.clone(),
                    path: output,
                    continuation,
                    stop: Arc::default(),
                    markers: AtomicUsize::new(resume.map_or(0, |p| p.markers)),
                    paused: resume.is_some_and(|p| p.paused),
                    armed_at: None,
                    recording: None,
                    segment: index,
                    held: resume.is_some_and(|p| p.paused),
                })
            },
            || {
                attempt += 1;
                std::fs::write(
                    path.join(format!("launch-{attempt}")),
                    frames(path).to_string(),
                )?;
                command(&attempt.to_string())
            },
        );
    }
    let rt = common::runtime();
    let attempt: usize = role.parse()?;
    // A hosted (host-*) take writes its frames into segment folders.
    let log = if scenario == "host-rejoin" {
        segment(path, 0)
    } else {
        path.to_owned()
    };
    let controls = if attempt == 0 {
        let controller = Controller::start(
            host_command,
            Take {
                project: path.to_owned(),
                target: ScreenCaptureTarget::Display {
                    id: "1".parse().map_err(|_| anyhow!("display id"))?,
                },
                system_audio: false,
                identity: (scenario.starts_with("host-") || scenario == "silent-controller")
                    .then_some([0, 1, 2, 3]),
                excluded_windows: Vec::new(),
                settings: None,
            },
        )?;
        controller.arm()?;
        controller
    } else {
        let before = frames(&log);
        std::thread::sleep(Duration::from_millis(600));
        if scenario == "no-ack" {
            return Ok(());
        }
        let (controller, take, position) = Controller::reattach(host_command)?;
        ensure!(
            take.project == path && position.markers == attempt,
            "session mismatch"
        );
        let after = frames(&log);
        let state = rt.block_on(controller.position())?;
        if scenario == "paused-rejoin" {
            ensure!(position.paused && state.paused && state.elapsed == position.elapsed);
            ensure!(
                before == after && after == frames(&log),
                "paused take admitted frames"
            );
        } else {
            ensure!(after >= before + 10, "capture stalled between controllers");
            ensure!(state.elapsed > position.elapsed, "clock did not advance");
        }
        std::fs::write(
            path.join(format!("attached-{attempt}")),
            format!("{before} {after}"),
        )?;
        controller
    };
    if scenario == "silent-controller" {
        // The app says nothing past the old 8 s silence cutoff. Its controls
        // keep the host's connection alive, so the take goes on until Stop.
        std::thread::sleep(Duration::from_secs(10));
        let before = frames(path);
        std::thread::sleep(Duration::from_millis(500));
        ensure!(
            frames(path) > before,
            "a quiet app's take stopped recording"
        );
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        return Ok(());
    }
    if scenario == "paused-rejoin" && attempt == 1 {
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        std::fs::write(path.join("stop-confirmed"), b"")?;
        return Ok(());
    }
    if matches!(scenario, "host-stop" | "host-pause") {
        until(|| path.join("replacing").is_file())?;
        // A Stop or Pause pressed while the new host starts waits for it.
        if scenario == "host-pause" {
            let pause = controls.set_paused(true);
            std::fs::write(path.join("abort"), b"")?;
            rt.block_on(pause)?;
            ensure!(rt.block_on(controls.position())?.paused);
        }
        let finish = controls.finish(false);
        std::fs::write(path.join("abort"), b"")?;
        let (stopped, result) = rt.block_on(finish);
        result?;
        ensure!(stopped);
        return Ok(());
    }
    if matches!(scenario, "host-paused" | "host-twice") {
        if scenario == "host-paused" {
            until(|| frames(&segment(path, 0)) >= 15)?;
            rt.block_on(controls.set_paused(true))?;
            ensure!(rt.block_on(controls.position())?.paused);
            until(|| segment(path, 0).join("boundary").is_file())?;
        } else {
            until(|| segment(path, 1).join("second-kill").is_file())?;
        }
        let started = Instant::now();
        let continued = || -> Result<bool> {
            // A held take opens no segment until it resumes.
            Ok((scenario != "host-twice" || segment(path, 2).is_dir())
                && rt.block_on(controls.position())?.continued)
        };
        while !continued()? {
            ensure!(
                started.elapsed() < Duration::from_secs(15),
                "no replacement host"
            );
            std::thread::sleep(studio_host::HEARTBEAT);
        }
        if scenario == "host-twice" {
            until(|| frames(&segment(path, 2)) >= 16)?;
        } else {
            ensure!(
                rt.block_on(controls.position())?.paused,
                "paused take resumed by itself"
            );
        }
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        return Ok(());
    }
    if scenario == "host-clean" {
        until(|| segment(path, 0).join("boundary").is_file())?;
        std::thread::sleep(studio_host::HEARTBEAT);
        ensure!(
            rt.block_on(controls.position()).is_err(),
            "capture unexpectedly continued"
        );
        ensure!(rt.block_on(controls.done_fut()).is_err());
        return Ok(());
    }
    if scenario == "host-early" {
        let started = Instant::now();
        while !rt.block_on(controls.position())?.continued {
            ensure!(
                started.elapsed() < Duration::from_secs(15),
                "no replacement host"
            );
            std::thread::sleep(studio_host::HEARTBEAT);
        }
        // The first host had no fragment, so its segment is set aside and
        // the take continues at segment 0; with a fragment it continues at 1.
        let resumed = u32::from(segment(path, 1).is_dir());
        until(|| frames(&segment(path, resumed)) >= 30)?;
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        std::fs::write(path.join("resumed-at"), resumed.to_string())?;
        return Ok(());
    }
    if scenario == "host-rejoin" && attempt == 1 {
        // The host this controller reattached to dies next: it must be
        // replaced, not reported lost.
        let started = Instant::now();
        while !rt.block_on(controls.position())?.continued {
            ensure!(
                started.elapsed() < Duration::from_secs(15),
                "no replacement host"
            );
            std::thread::sleep(studio_host::HEARTBEAT);
        }
        until(|| frames(&segment(path, 1)) >= 16)?;
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        std::fs::write(path.join("stop-confirmed"), b"")?;
        return Ok(());
    }
    if scenario == "host-kill" {
        until(|| frames(&segment(path, 0)) >= 16)?;
        ensure!(rt.block_on(controls.add_marker(Instant::now()))? == 1);
        let started = Instant::now();
        loop {
            if rt.block_on(controls.position())?.continued {
                break;
            }
            ensure!(
                started.elapsed() < Duration::from_secs(15),
                "no replacement host"
            );
            std::thread::sleep(studio_host::HEARTBEAT);
        }
        ensure!(controls.marker_count() == 1);
        until(|| frames(&segment(path, 1)) >= 16)?;
        ensure!(rt.block_on(controls.add_marker(Instant::now()))? == 2);
        until(|| frames(&segment(path, 1)) >= 95)?;
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        return Ok(());
    }
    let threshold = [30, 90, 165][attempt];
    until(|| frames(&log) >= threshold)?;
    ensure!(rt.block_on(controls.add_marker(Instant::now()))? == attempt + 1);
    let position = rt.block_on(controls.position())?;
    ensure!(position.markers == attempt + 1);
    if scenario == "paused-rejoin" {
        rt.block_on(controls.set_paused(true))?;
        ensure!(rt.block_on(controls.position())?.paused);
    } else if scenario == "stop-race" {
        let stop = rt.spawn(async move { controls.finish(false).await });
        until(|| path.join("stopping").exists())?;
        drop(stop);
    } else if attempt == 2 && matches!(scenario, "rejoin" | "unreaped-rejoin") {
        rt.block_on(controls.set_paused(true))?;
        ensure!(rt.block_on(controls.position())?.paused);
        rt.block_on(controls.set_paused(false))?;
        let (stopped, result) = rt.block_on(controls.finish(false));
        result?;
        ensure!(stopped);
        std::fs::write(path.join("stop-confirmed"), b"")?;
        return Ok(());
    }
    signal(std::process::id(), "KILL")?;
    bail!("controller survived SIGKILL")
}

#[test]
fn peer() {
    if let Ok(role) = std::env::var(ROLE) {
        drive(
            &role,
            Path::new(&std::env::var(DIRECTORY).unwrap()),
            &std::env::var(SCENARIO).unwrap(),
        )
        .unwrap();
    }
}

pub(super) fn run(case: &mut Case, scenario: &str) -> Result<()> {
    let path = scratch_root().join(format!("controls-{scenario}"));
    fresh(&path)?;
    let mut controller = command("0")?
        .env(DIRECTORY, &path)
        .env(SCENARIO, scenario)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        let can_reap = scenario != "unreaped-rejoin"
            || path.join("attached-1").is_file()
            || path.join("saved").is_file();
        if can_reap && let Some(status) = controller.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(35) {
            let _ = controller.kill();
            let _ = controller.wait();
            bail!("controller timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if scenario == "host-rejoin" {
        ensure!(
            status.signal() == Some(9),
            "first controller failed: {status}"
        );
        until(|| path.join("stop-confirmed").exists())?;
        ensure!(path.join("launch-1").is_file(), "controls not relaunched");
        ensure!(path.join("attached-1").is_file(), "controls not reattached");
        ensure!(!path.join("launch-2").exists(), "extra relaunch");
        ensure!(
            segment(&path, 0).join("boundary").is_file(),
            "first host did not die"
        );
        ensure!(path.join("replacing").is_file(), "no replacement host");
        ensure!(frames(&segment(&path, 1)) >= 16, "take did not continue");
        ensure!(!segment(&path, 2).exists(), "second replacement launched");
        ensure!(path.join("saved").is_file(), "continued take not saved");
        case.note("host died after the app reattached; the take continued in segment 1 and saved");
        if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
            std::fs::remove_dir_all(path)?;
        }
        return Ok(());
    }
    if scenario.starts_with("host-") {
        ensure!(status.success(), "controller lost the take: {status}");
        if scenario == "host-kill" {
            return check_continuation(case, &path);
        }
        if scenario == "host-early" {
            ensure!(path.join("saved").is_file(), "continued take not saved");
            let resumed: u32 = std::fs::read_to_string(path.join("resumed-at"))?.parse()?;
            // The first host died on frame 0, before its writer had a
            // fragment: the take must continue at segment 0.
            ensure!(resumed == 0, "continued at segment {resumed}, not 0");
            ensure!(
                path.join("content/empty-segments/segment-0-unfinished-0")
                    .is_dir(),
                "unrecoverable first segment not set aside"
            );
            let meta = cap_project::RecordingMeta::load_for_project(&path)
                .map_err(|error| anyhow!("{error:?}"))?;
            let Some(cap_project::StudioRecordingMeta::MultipleSegments { inner }) =
                meta.studio_meta()
            else {
                bail!("no continued Studio project")
            };
            ensure!(inner.segments.len() == resumed as usize + 1);
            case.note(format!(
                "first host killed on frame 0; continued at segment {resumed} and saved"
            ));
            if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
                std::fs::remove_dir_all(path)?;
            }
            return Ok(());
        }
        ensure!(segment(&path, 0).join("boundary").is_file());
        ensure!(
            frames(&segment(&path, 0)) == 89,
            "original frame log changed"
        );
        if scenario == "host-twice" {
            ensure!(segment(&path, 1).join("second-kill").is_file());
            ensure!(frames(&segment(&path, 1)) == 89);
            ensure!(frames(&segment(&path, 2)) >= 16);
            ensure!(!segment(&path, 3).exists(), "third replacement launched");
            ensure!(path.join("saved").is_file(), "continued take not saved");
            case.note("second host failure continued in a third segment and saved");
            if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
                std::fs::remove_dir_all(path)?;
            }
            return Ok(());
        }
        ensure!(!segment(&path, 2).exists(), "second replacement launched");
        if scenario == "host-paused" {
            ensure!(!segment(&path, 1).exists(), "held take opened a segment");
            ensure!(
                std::fs::read_to_string(path.join("saved"))? == "held true",
                "held take not saved"
            );
            let meta = cap_project::RecordingMeta::load_for_project(&path)
                .map_err(|error| anyhow!("{error:?}"))?;
            let Some(cap_project::StudioRecordingMeta::MultipleSegments { inner }) =
                meta.studio_meta()
            else {
                bail!("no saved Studio project")
            };
            ensure!(inner.segments.len() == 1);
            case.note("paused take held by the new host and saved on Stop");
            if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
                std::fs::remove_dir_all(path)?;
            }
            return Ok(());
        }
        if matches!(scenario, "host-stop" | "host-pause") {
            ensure!(segment(&path, 1).join("armed").is_file());
            ensure!(path.join("saved").is_file(), "continued take not saved");
            case.note("request during the new host's launch went to it and the take saved");
            if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
                std::fs::remove_dir_all(path)?;
            }
            return Ok(());
        }
        ensure!(!path.join("saved").exists(), "reported a clean save");
        ensure!(!path.join("replacing").exists());
        ensure!(!segment(&path, 1).exists());
        case.note("no replacement launched");
        if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
            std::fs::remove_dir_all(path)?;
        }
        return Ok(());
    }
    if scenario == "silent-controller" {
        ensure!(status.success() && !path.join("replacing").exists());
    } else {
        ensure!(
            status.signal() == Some(9),
            "first controller failed: {status}"
        );
    }
    until(|| path.join("saved").exists())?;
    let expected = match scenario {
        "stop-race" | "silent-controller" => 0,
        "no-ack" | "paused-rejoin" => 1,
        _ => 2,
    };
    for i in 1..=expected {
        ensure!(
            path.join(format!("launch-{i}")).is_file(),
            "missing relaunch {i}"
        );
        if scenario != "no-ack" {
            let interval = std::fs::read_to_string(path.join(format!("attached-{i}")))?;
            case.note(format!(
                "controls {i} reattached, frames before and after startup: {interval}"
            ));
        }
    }
    ensure!(
        !path.join(format!("launch-{}", expected + 1)).exists(),
        "extra relaunch"
    );
    if matches!(scenario, "rejoin" | "unreaped-rejoin" | "paused-rejoin") {
        until(|| path.join("stop-confirmed").exists())?;
    }
    if matches!(scenario, "rejoin" | "unreaped-rejoin") {
        for at in [38, 98] {
            ensure!(
                path.join(format!("killed-{at}")).exists(),
                "missed worker kill"
            );
        }
    }
    let (handed, stopped, _) = read_truth(&path.join("truth.txt"))?;
    ensure!(stopped && !handed.is_empty(), "missing Stop or empty take");
    if scenario == "silent-controller" {
        // Stop came from the app after its 10.5 s of quiet, not from the host.
        let elapsed: u64 = std::fs::read_to_string(path.join("stopping"))?.parse()?;
        case.note(format!(
            "quiet controller's take ran until its Stop at {elapsed} ms"
        ));
        ensure!(
            (10_000..15_000).contains(&elapsed),
            "unexpected Stop at {elapsed} ms"
        );
    } else {
        ensure!((30..230).contains(&handed.len()), "early or late Stop");
    }
    let decoded = finalize(&path.join("display"), &path.join("recovered.mp4"))?;
    check_timeline(case, "rejoined", &decoded, &handed);
    ensure!(
        decoded.len() == handed.len(),
        "lost frames across controller death"
    );
    case.note(format!(
        "saved {} of {} frames",
        decoded.len(),
        handed.len()
    ));
    if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn segment(project: &Path, index: u32) -> PathBuf {
    project.join(format!("content/segments/segment-{index}"))
}

fn prepare_project(project: &Path) -> Result<()> {
    use cap_project::{
        MultipleSegments, RecordingMeta, RecordingMetaInner, StudioRecordingMeta,
        StudioRecordingStatus,
    };
    std::fs::create_dir_all(segment(project, 0))?;
    std::fs::create_dir(project.join("content/cursors"))?;
    RecordingMeta {
        platform: None,
        project_path: project.to_owned(),
        pretty_name: "Host recovery".into(),
        sharing: None,
        inner: RecordingMetaInner::Studio(Box::new(StudioRecordingMeta::MultipleSegments {
            inner: MultipleSegments {
                segments: Vec::new(),
                cursors: Default::default(),
                status: Some(StudioRecordingStatus::InProgress),
                cursor_shape_version: cap_project::CURSOR_SHAPE_VERSION,
                audio_only: false,
                blank: false,
            },
        })),
        upload: None,
    }
    .save_for_project()
    .map_err(|error| anyhow!("{error:?}"))
}

fn check_continuation(case: &mut Case, project: &Path) -> Result<()> {
    let meta = cap_project::RecordingMeta::load_for_project(project)
        .map_err(|error| anyhow!("{error:?}"))?;
    let Some(cap_project::StudioRecordingMeta::MultipleSegments { inner }) = meta.studio_meta()
    else {
        bail!("no continued Studio project")
    };
    ensure!(inner.segments.len() == 2);
    let config = meta.project_config_read_only();
    ensure!(
        config
            .markers
            .iter()
            .map(|marker| marker.recording_clip)
            .eq([0, 1]),
        "missing marker across host failure"
    );
    case.note("one marker on each recovered clip");
    let timeline = config.timeline.context("missing recovered timeline")?;
    ensure!(
        timeline
            .segments
            .iter()
            .map(|s| s.recording_clip)
            .eq([0, 1])
    );
    let mut boundaries = Vec::new();
    for (index, clip) in inner.segments.iter().enumerate() {
        let directory = segment(project, index as u32);
        let (handed, _, _) = read_truth(&directory.join("truth.txt"))?;
        ensure!(handed.len() >= 89, "missing media around host crash");
        let decoded = decode_markers(&clip.display.path.to_path(project))?;
        check_timeline(case, &format!("host {index}"), &decoded, &handed);
        ensure!(handed.len() == decoded.len(), "host {index} lost frames");
        boundaries.push(std::fs::read_to_string(directory.join("boundary"))?.parse::<u64>()?);
    }
    case.note(format!(
        "first replacement frame arrived {} ms after host kill",
        boundaries[1].saturating_sub(boundaries[0]) / 1000
    ));
    if std::env::var_os("CAP_VERIFY_KEEP").is_none() {
        std::fs::remove_dir_all(project)?;
    }
    Ok(())
}
