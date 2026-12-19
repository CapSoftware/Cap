//! The pipeline's side: two capture helpers, one active and one standby,
//! with failover decided by `standby::Supervisor`.

use super::{
    frame::{FormatCache, ReleaseToken},
    process::{self, Process},
    transport::Listener,
};
use crate::standby::{
    Decision, Gate, HelperMessage, PipelineMessage, Supervisor, Watchdog, active_frozen,
    active_stalled, read_message, write_message,
};
use cidre::{arc, cm};
use std::{
    collections::HashMap,
    io::{BufReader, BufWriter},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tracing::{debug, info, warn};

pub const ROLE_ARG: &str = "--capture-helper";
/// A helper normally has its first frame about 90 ms after launch.
const READY_TIMEOUT: Duration = Duration::from_millis(1500);
const LAUNCH_ATTEMPTS: usize = 4;
const RETRY_PAUSE: Duration = Duration::from_millis(250);
const STOP_WAIT: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(10);
/// The first standby starts this long after the active is sending, clear of
/// the pipeline's own stream shrinking at the handover.
const FIRST_STANDBY_DELAY: Duration = Duration::from_millis(300);
/// While helpers keep failing (an interrupted capture service), a
/// replacement is launched at once, then every `FAST_RETRY_STEP` for
/// `FAST_RETRIES_FOR`, so a short interruption costs about one step more
/// than itself; then every `FREE_RETRY_STEP` while the retries are free, and
/// every `CHARGED_RETRY_STEP` once they count against the restart budget.
const FAST_RETRY_STEP: Duration = Duration::from_millis(100);
const FAST_RETRIES_FOR: Duration = Duration::from_secs(3);
const FREE_RETRY_STEP: Duration = Duration::from_millis(250);
const CHARGED_RETRY_STEP: Duration = Duration::from_millis(1750);
const FAILURE_WINDOW: Duration = Duration::from_secs(5);
/// Within one run of failures (each under `FAILURE_WINDOW` after the last),
/// only the first is charged to the restart budget for this long, so one
/// interruption costs what one loss does. A run that goes on longer is
/// charged in full and ends the take as before.
const FREE_RETRIES_FOR: Duration = Duration::from_secs(10);

/// Failures a replacement helper cannot fix. The pipeline's own stream sees
/// the same thing and ends the take the usual way.
pub const TERMINAL: [&str; 3] = ["user-stopped", "source-gone", "permission"];

pub type Deliver = Arc<dyn Fn(arc::R<cm::SampleBuf>, u64) + Send + Sync>;

/// The one way video reaches the pipeline in a protected take. A take starts
/// on this process's own stream, as an unprotected take does, and the helpers
/// take over when their first frame arrives. Frames pass one at a time and
/// only forward in time, so the two sources never overlap or go back, and
/// nothing passes once the take is closed.
///
/// Two locks: `delivery` is held while a frame goes to the pipeline, which
/// can wait while the encoder is busy, and keeps frames in order; `state` is
/// only held for the accept itself. The supervisor reads `last` without
/// either, so a slow encoder never delays it.
#[derive(Default)]
pub struct VideoGate {
    state: Mutex<GateState>,
    delivery: Mutex<()>,
    /// The last frame's time, 0 before the first.
    last: AtomicU64,
}

#[derive(Default)]
struct GateState {
    gate: Gate,
    helpers: bool,
    closed: bool,
}

impl VideoGate {
    /// Sends a frame from this process's own stream through `send`, unless
    /// the helpers have taken over, the take is closed or it is not newer
    /// than the last frame. `None` means the frame was left out.
    pub fn in_process<R>(&self, timestamp_ns: u64, send: impl FnOnce() -> R) -> Option<R> {
        let _delivery = self.delivery();
        {
            let mut state = self.state();
            if state.helpers || state.closed || !state.gate.accept(timestamp_ns) {
                return None;
            }
            self.last.store(timestamp_ns, Ordering::SeqCst);
        }
        Some(send())
    }

    /// Whether the helpers have taken the video over.
    pub fn helpers_live(&self) -> bool {
        self.state().helpers
    }

    /// The time of the last frame sent, from either source.
    pub fn last(&self) -> Option<u64> {
        Some(self.last.load(Ordering::SeqCst)).filter(|last| *last != 0)
    }

    /// Nothing passes after this. Waits for a frame being sent.
    pub fn close(&self) {
        let _delivery = self.delivery();
        self.state().closed = true;
    }

    fn state(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn delivery(&self) -> std::sync::MutexGuard<'_, ()> {
        self.delivery.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A helper's message, or its exit (`None`), stamped when it arrived, so the
/// supervisor judges silence by arrival even when it runs behind.
type Event = (usize, Option<HelperMessage>, Instant);

#[derive(Debug, Clone)]
pub enum PairEvent {
    /// The target went away or the user stopped sharing.
    TargetLost(String),
    /// Too many replacements: fail the segment like a capture failure.
    Failed(String),
}

#[derive(Debug, Clone, Default)]
pub struct SwitchRecord {
    pub cause: String,
    /// Gap between the last frame before the switch and the first after,
    /// on the capture clock.
    pub gap_ms: Option<f64>,
    /// From noticing the loss to the first forwarded frame.
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct PairStats {
    pub helpers_started: usize,
    pub promotions: usize,
    pub cold_restarts: usize,
    pub standby_replacements: usize,
    pub switches: Vec<SwitchRecord>,
    pub frames: u64,
}

const STANDBY: u8 = 0;
const ACTIVE: u8 = 1;
const DEAD: u8 = 2;

struct Link {
    id: usize,
    pid: u32,
    role: AtomicU8,
    ready: AtomicBool,
    process: Process,
    control: mpsc::Sender<PipelineMessage>,
    listener: Arc<Listener>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Link {
    fn send(&self, message: PipelineMessage) {
        let _ = self.control.send(message);
    }

    fn kill(&self) {
        self.role.store(DEAD, Ordering::SeqCst);
        self.process.kill();
        // Ends the stdin writer thread.
        self.send(PipelineMessage::Stop);
    }
}

struct PendingSwitch {
    cause: String,
    last_ns: Option<u64>,
    at: Instant,
}

struct Shared {
    launch: Launch,
    deliver: Deliver,
    gate: Arc<VideoGate>,
    closed: AtomicBool,
    started: AtomicBool,
    start_ns: AtomicU64,
    links: Mutex<Vec<Arc<Link>>>,
    next_id: Mutex<usize>,
    stats: Mutex<PairStats>,
    pending: Mutex<Option<PendingSwitch>>,
    events: mpsc::Sender<Event>,
}

#[derive(Clone)]
pub struct Launch {
    pub exe: PathBuf,
    pub spec: String,
}

pub struct HelperPair {
    shared: Arc<Shared>,
    supervisor: Option<JoinHandle<()>>,
    stop_supervisor: Arc<AtomicBool>,
    events: Option<tokio::sync::mpsc::UnboundedReceiver<PairEvent>>,
}

impl HelperPair {
    /// Starts the active helper during a take that is already recording
    /// through `gate`, and returns once it has a frame and is sending; its
    /// first frame takes the video over. The standby starts after it, one at
    /// a time, from the supervisor.
    pub fn start(
        launch: Launch,
        deliver: Deliver,
        gate: Arc<VideoGate>,
        start_ns: u64,
    ) -> anyhow::Result<Self> {
        let (events_tx, events_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            launch,
            deliver,
            gate,
            closed: AtomicBool::new(false),
            started: AtomicBool::new(false),
            start_ns: AtomicU64::new(start_ns),
            links: Mutex::new(Vec::new()),
            next_id: Mutex::new(0),
            stats: Mutex::new(PairStats::default()),
            pending: Mutex::new(None),
            events: events_tx,
        });
        let active = launch_ready(&shared, &events_rx, ACTIVE)?;
        shared.started.store(true, Ordering::SeqCst);
        // Only frames newer than what the take already has.
        let after = shared.gate.last().unwrap_or(start_ns);
        active.send(PipelineMessage::Activate {
            after_ns: Some(after),
        });

        let (pair_tx, pair_rx) = tokio::sync::mpsc::unbounded_channel();
        let stop_supervisor = Arc::new(AtomicBool::new(false));
        let supervisor = std::thread::Builder::new()
            .name("capture-helper-supervisor".into())
            .spawn({
                let shared = shared.clone();
                let stop = stop_supervisor.clone();
                move || supervise(shared, events_rx, pair_tx, stop)
            })
            .inspect_err(|_| active.kill())?;
        info!(
            active = active.pid,
            "Protected capture: active helper sending"
        );
        Ok(Self {
            shared,
            supervisor: Some(supervisor),
            stop_supervisor,
            events: Some(pair_rx),
        })
    }

    pub fn take_events(&mut self) -> Option<tokio::sync::mpsc::UnboundedReceiver<PairEvent>> {
        self.events.take()
    }

    pub fn stats(&self) -> PairStats {
        self.shared
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Closes the video input first, so nothing captured after Stop reaches
    /// the pipeline, then stops both helpers.
    pub fn stop(&mut self) {
        if self.shared.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // Waits for a frame being delivered; none passes the gate after this.
        self.shared.gate.close();
        self.stop_supervisor.store(true, Ordering::SeqCst);
        if let Some(supervisor) = self.supervisor.take() {
            let _ = supervisor.join();
        }
        let links: Vec<_> = self
            .shared
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
            .collect();
        for link in &links {
            link.send(PipelineMessage::Stop);
        }
        let deadline = Instant::now() + STOP_WAIT;
        for link in &links {
            loop {
                if link.process.exited() {
                    break;
                }
                if Instant::now() >= deadline {
                    warn!(pid = link.pid, "Capture helper did not stop; killing it");
                    link.kill();
                    break;
                }
                std::thread::sleep(TICK);
            }
            link.role.store(DEAD, Ordering::SeqCst);
            link.process.wait();
            for thread in link
                .threads
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain(..)
            {
                let _ = thread.join();
            }
        }
        let stats = self.stats();
        info!(
            helpers_started = stats.helpers_started,
            promotions = stats.promotions,
            cold_restarts = stats.cold_restarts,
            standby_replacements = stats.standby_replacements,
            frames = stats.frames,
            switches = ?stats.switches,
            "Protected capture: helpers stopped"
        );
    }
}

impl Drop for HelperPair {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts one helper and waits for its first frame, trying again when it
/// stalls. Helpers start one at a time: ScreenCaptureKit stalls a process
/// that starts capture within about 100 ms of another process of the app
/// starting capture (measured 12-16 on macOS 27: the later stream never
/// delivers a frame; started 0.3 s apart both run at 60 fps). A stalled
/// helper is killed and replaced, which works at once.
fn launch_ready(
    shared: &Arc<Shared>,
    events: &mpsc::Receiver<Event>,
    role: u8,
) -> anyhow::Result<Arc<Link>> {
    let mut last = anyhow::anyhow!("capture helper did not start");
    for attempt in 0..LAUNCH_ATTEMPTS {
        let link = match spawn(shared, role) {
            Ok(link) => link,
            Err(error) => {
                warn!(attempt, error = %error, "Could not launch a capture helper; trying again");
                last = error;
                std::thread::sleep(RETRY_PAUSE);
                continue;
            }
        };
        match await_ready(events, &link) {
            Ok(()) => return Ok(link),
            Err(error) => {
                warn!(attempt, error = %error, "Capture helper did not start; trying again");
                link.kill();
                reap(&link);
                last = error;
                std::thread::sleep(RETRY_PAUSE);
            }
        }
    }
    Err(last)
}

/// Waits for a new helper's hello and first frame.
fn await_ready(events: &mpsc::Receiver<Event>, link: &Link) -> anyhow::Result<()> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut hello = false;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            anyhow::bail!("capture helper did not start in time");
        }
        match events.recv_timeout(left) {
            Ok((id, _, _)) if id != link.id => {}
            Ok((_, Some(HelperMessage::Hello { .. }), _)) => hello = true,
            Ok((_, Some(HelperMessage::Ready), _)) if hello => {
                link.ready.store(true, Ordering::SeqCst);
                return Ok(());
            }
            Ok((_, Some(HelperMessage::Failed(why)), _)) => {
                anyhow::bail!("capture helper failed at start: {why}")
            }
            Ok((_, Some(HelperMessage::Ended), _)) => {
                anyhow::bail!("capture helper ended at start")
            }
            Ok((_, Some(_), _)) => {}
            Ok((_, None, _)) => anyhow::bail!("capture helper exited at start"),
            Err(_) => anyhow::bail!("capture helper did not start in time"),
        }
    }
}

fn spawn(shared: &Arc<Shared>, role: u8) -> anyhow::Result<Arc<Link>> {
    let id = {
        let mut next = shared.next_id.lock().unwrap_or_else(|e| e.into_inner());
        *next += 1;
        *next
    };
    let listener = Arc::new(Listener::new(&std::process::id().to_string())?);
    let (process, stdin, stdout) = process::spawn(
        &shared.launch.exe,
        &[ROLE_ARG, &listener.name, &shared.launch.spec],
    )?;
    let pid = process.pid;
    let (control, control_rx) = mpsc::channel::<PipelineMessage>();
    let link = Arc::new(Link {
        id,
        pid,
        role: AtomicU8::new(role),
        ready: AtomicBool::new(false),
        process,
        control,
        listener,
        threads: Mutex::new(Vec::new()),
    });
    let mut threads = Vec::new();
    threads.push(
        std::thread::Builder::new()
            .name("capture-helper-in".into())
            .spawn(move || {
                let mut writer = BufWriter::new(stdin);
                while let Ok(message) = control_rx.recv() {
                    let stop = message == PipelineMessage::Stop;
                    if write_message(&mut writer, &message).is_err() || stop {
                        break;
                    }
                }
            })?,
    );
    threads.push(
        std::thread::Builder::new()
            .name("capture-helper-out".into())
            .spawn({
                let events = shared.events.clone();
                move || {
                    let mut reader = BufReader::new(stdout);
                    loop {
                        match read_message::<_, HelperMessage>(&mut reader) {
                            Ok(Some(message)) => {
                                if events.send((id, Some(message), Instant::now())).is_err() {
                                    break;
                                }
                            }
                            Ok(None) | Err(_) => {
                                let _ = events.send((id, None, Instant::now()));
                                break;
                            }
                        }
                    }
                }
            })?,
    );
    threads.push(
        std::thread::Builder::new()
            .name("capture-helper-frames".into())
            .spawn({
                let shared = shared.clone();
                let link = link.clone();
                move || receive_frames(shared, link)
            })?,
    );
    *link.threads.lock().unwrap_or_else(|e| e.into_inner()) = threads;
    shared
        .links
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(link.clone());
    shared
        .stats
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .helpers_started += 1;
    debug!(pid, id, role, "Capture helper launched");
    Ok(link)
}

fn receive_frames(shared: Arc<Shared>, link: Arc<Link>) {
    let mut formats = FormatCache::default();
    let mut failures = 0u32;
    loop {
        if shared.closed.load(Ordering::SeqCst) || link.role.load(Ordering::SeqCst) == DEAD {
            break;
        }
        let (message, surface) = match link.listener.receive(link.pid, 100) {
            Ok(Some(frame)) => {
                failures = 0;
                frame
            }
            Ok(None) => continue,
            Err(error) => {
                failures += 1;
                if failures == 1 || failures.is_multiple_of(100) {
                    warn!(%error, pid = link.pid, "Capture helper frame receive failed");
                }
                std::thread::sleep(TICK);
                continue;
            }
        };
        let HelperMessage::Frame {
            timestamp_ns, slot, ..
        } = message
        else {
            continue;
        };
        let token = ReleaseToken::new(link.control.clone(), slot);
        // One frame at a time through the gate to the pipeline, so frames
        // from two helpers around a switch can never arrive out of order,
        // and `stop` can wait out a frame in flight. The state lock is only
        // held for the accept; the delivery lock may wait on the encoder.
        let delivery = shared.gate.delivery();
        let mut gate = shared.gate.state();
        if gate.closed
            || shared.closed.load(Ordering::SeqCst)
            || link.role.load(Ordering::SeqCst) != ACTIVE
        {
            continue;
        }
        // The first helper frame to arrive ends this process's video, even
        // one no newer than its last frame: the helper's frames come later
        // than its own stream's, so waiting for a newer one first could wait
        // forever. From here only helper frames newer than the last pass.
        if !gate.helpers {
            gate.helpers = true;
            info!(
                pid = link.pid,
                "Protected capture: helpers took over the video"
            );
        }
        if !gate.gate.accept(timestamp_ns) {
            continue;
        }
        shared.gate.last.store(timestamp_ns, Ordering::SeqCst);
        drop(gate);
        let Some(sample) = formats.wrap(&surface, timestamp_ns, token) else {
            warn!("Could not wrap a capture helper frame");
            continue;
        };
        if let Some(pending) = shared
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let record = SwitchRecord {
                cause: pending.cause,
                gap_ms: pending
                    .last_ns
                    .map(|last| timestamp_ns.saturating_sub(last) as f64 / 1e6),
                latency_ms: Some(pending.at.elapsed().as_secs_f64() * 1e3),
            };
            info!(?record, "Protected capture: first frame after switch");
            shared
                .stats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .switches
                .push(record);
        }
        shared
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames += 1;
        (shared.deliver)(sample, timestamp_ns);
        drop(delivery);
    }
}

fn supervise(
    shared: Arc<Shared>,
    events: mpsc::Receiver<Event>,
    pair_tx: tokio::sync::mpsc::UnboundedSender<PairEvent>,
    stop: Arc<AtomicBool>,
) {
    let mut supervisor = Supervisor::default();
    let mut dogs: HashMap<usize, Watchdog> = HashMap::new();
    let mut terminal = false;
    let mut gave_up = false;
    // Launches wait their turn: one helper starts capture at a time.
    // The standby starts once the active is sending.
    let mut queue = std::collections::VecDeque::from([STANDBY]);
    // The helper starting now and when it was launched: one that has no
    // frame within `READY_TIMEOUT` is lost, so it can't hold the queue.
    let mut starting: Option<(usize, Instant)> = None;
    // Launches wait until then: the first standby gives the pipeline's own
    // stream time to shrink (two of the app's streams starting within about
    // 100 ms stall), and replacements back off after repeated failures.
    let mut launch_after = Some(Instant::now() + FIRST_STANDBY_DELAY);
    let mut failures: std::collections::VecDeque<Instant> = Default::default();
    // When the current run of failures began.
    let mut failure_run: Option<Instant> = None;
    // The newest frame each standby reports holding.
    let mut standby_latest: HashMap<usize, u64> = HashMap::new();
    // When each helper last reported a frame, and since when the standby has
    // been ahead of the active (with the active's id).
    let mut reported: HashMap<usize, Instant> = HashMap::new();
    let mut ahead_since: Option<(usize, Instant)> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let now = Instant::now();
        let links: Vec<Arc<Link>> = shared
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for link in &links {
            dogs.entry(link.id).or_insert_with(|| Watchdog::new(now));
        }
        let mut lost: Vec<(usize, String)> = Vec::new();
        // Every message waiting, not one per pass: the supervisor must not
        // fall behind the helpers' heartbeats.
        let mut batch = Vec::new();
        match events.recv_timeout(TICK) {
            Ok(event) => batch.push(event),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        batch.extend(events.try_iter());
        for (id, message, at) in batch {
            {
                if let Some(dog) = dogs.get_mut(&id) {
                    dog.seen(at);
                }
                match message {
                    Some(HelperMessage::Ready) => {
                        if let Some(link) = links.iter().find(|l| l.id == id) {
                            link.ready.store(true, Ordering::SeqCst);
                            // A cold restart is waiting on a new active: a
                            // standby that comes up first takes over at once.
                            if link.role.load(Ordering::SeqCst) == STANDBY
                                && !terminal
                                && !gave_up
                                && shared.started.load(Ordering::SeqCst)
                                && !links
                                    .iter()
                                    .any(|l| l.role.load(Ordering::SeqCst) == ACTIVE)
                            {
                                link.role.store(ACTIVE, Ordering::SeqCst);
                                let after = shared
                                    .gate
                                    .last()
                                    .unwrap_or(shared.start_ns.load(Ordering::SeqCst));
                                link.send(PipelineMessage::Activate {
                                    after_ns: Some(after),
                                });
                                queue.retain(|role| *role != ACTIVE);
                                queue.push_back(STANDBY);
                                shared
                                    .stats
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .promotions += 1;
                                info!(
                                    pid = link.pid,
                                    "Standby capture helper ready during a cold restart; it takes over"
                                );
                            }
                        }
                        if starting.is_some_and(|(starting, _)| starting == id) {
                            starting = None;
                        }
                    }
                    Some(HelperMessage::Failed(why)) => {
                        if TERMINAL.iter().any(|t| why.starts_with(t)) && !terminal {
                            terminal = true;
                            warn!(%why, "Capture helper lost its target");
                            let _ = pair_tx.send(PairEvent::TargetLost(why.clone()));
                        }
                        lost.push((id, format!("failed: {why}")));
                    }
                    Some(HelperMessage::Latest { timestamp_ns }) => {
                        standby_latest.insert(id, timestamp_ns);
                        reported.insert(id, at);
                    }
                    Some(HelperMessage::Ended) => lost.push((id, "ended".into())),
                    None => lost.push((id, "exited".into())),
                    _ => {}
                }
            }
        }
        let now = Instant::now();
        if let Some((id, launched)) = starting
            && now.duration_since(launched) > READY_TIMEOUT
        {
            warn!(id, "Capture helper did not start in time");
            lost.push((id, "did not start in time".into()));
        }
        // Checked on every message and every tick, so a frozen active is
        // switched away from as soon as its silence passes `SILENT_AFTER`.
        if shared.started.load(Ordering::SeqCst)
            && let Some(active) = links
                .iter()
                .find(|l| l.role.load(Ordering::SeqCst) == ACTIVE)
            && let Some(beats) = dogs.get(&active.id).map(|dog| dog.silent_for(now))
        {
            let latest = links
                .iter()
                .filter(|l| l.role.load(Ordering::SeqCst) == STANDBY)
                .filter_map(|l| standby_latest.get(&l.id).copied())
                .max();
            let last = shared.gate.last();
            ahead_since = active_stalled(last, latest).then(|| match ahead_since {
                Some((id, since)) if id == active.id => (id, since),
                _ => (active.id, now),
            });
            let silent = stall_silence(
                now,
                beats,
                reported.get(&active.id).copied(),
                ahead_since.map(|(_, since)| since),
            );
            if active_frozen(last, latest, silent) {
                warn!(
                    pid = active.pid,
                    silent_ms = silent.as_millis() as u64,
                    "Active capture helper stalled; switching"
                );
                lost.push((active.id, "stalled".into()));
            }
        }
        for link in &links {
            if link.role.load(Ordering::SeqCst) == DEAD {
                continue;
            }
            if link.process.exited() {
                lost.push((link.id, "exited".into()));
            } else if dogs.get(&link.id).is_some_and(|dog| dog.expired(now)) {
                warn!(
                    pid = link.pid,
                    "Capture helper stopped responding; killing it"
                );
                lost.push((link.id, "frozen".into()));
            }
        }
        first_cause_per_helper(&mut lost);
        let lost_ids: Vec<usize> = lost.iter().map(|(id, _)| *id).collect();
        for (id, cause) in lost {
            let Some(link) = links.iter().find(|l| l.id == id) else {
                continue;
            };
            let role = link.role.swap(DEAD, Ordering::SeqCst);
            standby_latest.remove(&id);
            reported.remove(&id);
            if role == DEAD {
                continue;
            }
            link.kill();
            dogs.remove(&id);
            if starting.is_some_and(|(starting, _)| starting == id) {
                starting = None;
            }
            // Failures that are not a kill (an interrupted capture service,
            // a helper that could not start) are retried on a schedule; see
            // `failure_retry_delay`.
            let mut free = false;
            if cause.starts_with("failed") || cause.starts_with("did not start") {
                free = note_failure(&mut failures, &mut failure_run, &mut launch_after, now);
            }
            if terminal || gave_up || shared.closed.load(Ordering::SeqCst) {
                continue;
            }
            let lost_at = Instant::now();
            let standby = links.iter().find(|l| {
                !lost_ids.contains(&l.id)
                    && l.role.load(Ordering::SeqCst) == STANDBY
                    && l.ready.load(Ordering::SeqCst)
            });
            if role == ACTIVE {
                let decision = if !free {
                    supervisor.active_lost(standby.is_some(), lost_at)
                } else if standby.is_some() {
                    Decision::Promote
                } else {
                    Decision::ColdRestart
                };
                warn!(pid = link.pid, %cause, ?decision, "Active capture helper lost");
                match decision {
                    Decision::Promote => {
                        let standby = standby.expect("ready standby");
                        let last = shared.gate.last();
                        *shared.pending.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(PendingSwitch {
                                cause: format!("promote after {cause}"),
                                last_ns: last,
                                at: lost_at,
                            });
                        standby.role.store(ACTIVE, Ordering::SeqCst);
                        if shared.started.load(Ordering::SeqCst) {
                            let after = last.or(Some(shared.start_ns.load(Ordering::SeqCst)));
                            standby.send(PipelineMessage::Activate { after_ns: after });
                        }
                        shared
                            .stats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .promotions += 1;
                        queue.push_back(STANDBY);
                    }
                    Decision::ColdRestart => {
                        let last = shared.gate.last();
                        *shared.pending.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(PendingSwitch {
                                cause: format!("cold restart after {cause}"),
                                last_ns: last,
                                at: lost_at,
                            });
                        shared
                            .stats
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .cold_restarts += 1;
                        queue.push_front(ACTIVE);
                        // A standby that was not ready yet keeps warming up.
                    }
                    Decision::GiveUp => {
                        gave_up = true;
                        let _ = pair_tx.send(PairEvent::Failed(
                            "capture helpers kept failing".to_string(),
                        ));
                    }
                }
            } else if free || supervisor.standby_lost(lost_at) {
                warn!(pid = link.pid, %cause, "Standby capture helper lost; replacing it");
                shared
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .standby_replacements += 1;
                queue.push_back(STANDBY);
            } else {
                warn!(%cause, "Standby capture helper lost; too many replacements, continuing without one");
            }
        }
        if starting.is_none()
            && !terminal
            && !gave_up
            && !shared.closed.load(Ordering::SeqCst)
            && launch_after.is_none_or(|at| Instant::now() >= at)
            && let Some(role) = queue.pop_front()
        {
            match spawn(&shared, role) {
                Ok(link) => {
                    starting = Some((link.id, Instant::now()));
                    if role == ACTIVE && shared.started.load(Ordering::SeqCst) {
                        let last = shared.gate.last();
                        let after = last.or(Some(shared.start_ns.load(Ordering::SeqCst)));
                        link.send(PipelineMessage::Activate { after_ns: after });
                    }
                }
                // A launch that fails is retried like a helper that did not
                // start: on the failure schedule, within the same budget.
                Err(error) if role == ACTIVE => {
                    let now = Instant::now();
                    let free =
                        note_failure(&mut failures, &mut failure_run, &mut launch_after, now);
                    if !free && supervisor.active_lost(false, now) == Decision::GiveUp {
                        gave_up = true;
                        let _ = pair_tx.send(PairEvent::Failed(format!(
                            "capture helper restart failed: {error}"
                        )));
                    } else {
                        warn!(%error, "Could not launch the active capture helper; retrying");
                        queue.push_front(ACTIVE);
                    }
                }
                Err(error) => warn!(%error, "Could not start a new standby capture helper"),
            }
        }
        shared
            .links
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|link| link.role.load(Ordering::SeqCst) != DEAD || !link_reaped(link));
    }
}

/// Counts a failure (a helper that failed or did not start, or a launch that
/// failed) and holds the next launch back on the failure schedule. Returns
/// whether the failure is free: a quick retry that the restart budget does
/// not charge.
fn note_failure(
    failures: &mut std::collections::VecDeque<Instant>,
    failure_run: &mut Option<Instant>,
    launch_after: &mut Option<Instant>,
    now: Instant,
) -> bool {
    failures.retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
    if failures.is_empty() {
        *failure_run = Some(now);
    }
    failures.push_back(now);
    let age = failure_run.map_or(Duration::ZERO, |run| now.duration_since(run));
    let free = failures.len() > 1 && age < FREE_RETRIES_FOR;
    let at = now + failure_retry_delay(failures.len(), age);
    *launch_after = Some(launch_after.map_or(at, |after| after.max(at)));
    free
}

/// Waits for a killed helper and its threads, so none is left a zombie.
/// How long to wait before the next launch after the `run`th failure in a
/// row, `age` after the first one.
fn failure_retry_delay(run: usize, age: Duration) -> Duration {
    if run <= 1 {
        Duration::ZERO
    } else if age < FAST_RETRIES_FOR {
        FAST_RETRY_STEP
    } else if age < FREE_RETRIES_FOR {
        FREE_RETRY_STEP
    } else {
        CHARGED_RETRY_STEP
    }
}

/// How long the active helper has gone without capture progress. Once it
/// reports frames, its heartbeats no longer count: its loop can keep beating
/// while its capture stream has stopped. Counting from when the standby got
/// ahead keeps both helpers resuming after a still screen from looking stalled.
fn stall_silence(
    now: Instant,
    beats: Duration,
    reported: Option<Instant>,
    ahead_since: Option<Instant>,
) -> Duration {
    let Some(reported) = reported else {
        return beats;
    };
    let since = ahead_since.map_or(reported, |ahead| reported.max(ahead));
    now.saturating_duration_since(since)
}

/// One loss per helper, with the first cause recorded for it. Messages are
/// read before the polled checks, so a helper that reports a failure and then
/// exits is handled as the failure, with its backoff and retry rules.
fn first_cause_per_helper(lost: &mut Vec<(usize, String)>) {
    lost.sort_by_key(|(id, _)| *id);
    lost.dedup_by_key(|(id, _)| *id);
}

fn reap(link: &Link) {
    link.process.wait();
    for thread in link
        .threads
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain(..)
    {
        let _ = thread.join();
    }
}

/// Dead links stay listed until their threads finish, so `stop` can join them.
fn link_reaped(link: &Link) -> bool {
    let done = link
        .threads
        .lock()
        .map(|threads| threads.iter().all(|t| t.is_finished()))
        .unwrap_or(true);
    if done {
        link.process.wait();
        for thread in link
            .threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain(..)
        {
            let _ = thread.join();
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standby_stall_silence_counts_frames_not_heartbeats() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        let ago = |millis| now.checked_sub(ms(millis)).unwrap();
        // Capture stuck while the loop beats: frames stopped 100 ms ago, the
        // standby got ahead 90 ms ago.
        let stuck = stall_silence(now, ms(5), Some(ago(100)), Some(ago(90)));
        assert!(stuck >= crate::standby::SILENT_AFTER);
        // Still screen, then motion: the active's last frame is old, but the
        // standby got ahead only 5 ms ago.
        let resumed = stall_silence(now, ms(5), Some(ago(5_000)), Some(ago(5)));
        assert!(resumed < crate::standby::SILENT_AFTER);
        // The active reported after the standby got ahead.
        let caught_up = stall_silence(now, ms(5), Some(ago(10)), Some(ago(500)));
        assert!(caught_up < crate::standby::SILENT_AFTER);
        // No frame reports yet: heartbeats decide, as before.
        assert_eq!(stall_silence(now, ms(70), None, Some(ago(500))), ms(70));
    }

    #[test]
    fn standby_loss_keeps_the_first_cause() {
        let mut lost = vec![
            (2, "failed: stream: interrupted".to_string()),
            (1, "failed: stream: interrupted".to_string()),
            (2, "exited".to_string()),
            (1, "exited".to_string()),
            (3, "exited".to_string()),
        ];
        first_cause_per_helper(&mut lost);
        assert_eq!(
            lost,
            vec![
                (1, "failed: stream: interrupted".to_string()),
                (2, "failed: stream: interrupted".to_string()),
                (3, "exited".to_string()),
            ]
        );
    }

    #[test]
    fn failures_hold_the_next_launch_and_quick_retries_are_free() {
        let ms = Duration::from_millis;
        let s = Instant::now();
        let mut failures = Default::default();
        let mut run = None;
        let mut after = None;
        assert!(!note_failure(&mut failures, &mut run, &mut after, s));
        assert_eq!(after, Some(s));
        assert!(note_failure(
            &mut failures,
            &mut run,
            &mut after,
            s + ms(40)
        ));
        assert_eq!(after, Some(s + ms(40) + FAST_RETRY_STEP));
        assert!(note_failure(
            &mut failures,
            &mut run,
            &mut after,
            s + ms(4_000)
        ));
        assert!(note_failure(
            &mut failures,
            &mut run,
            &mut after,
            s + ms(8_000)
        ));
        // Still one run, now past the free retries: charged again.
        assert!(!note_failure(
            &mut failures,
            &mut run,
            &mut after,
            s + ms(10_000)
        ));
        assert_eq!(run, Some(s));
        // A failure a whole window after the last starts a new run.
        let fresh = s + ms(10_000) + FAILURE_WINDOW;
        assert!(!note_failure(&mut failures, &mut run, &mut after, fresh));
        assert_eq!(run, Some(fresh));
    }

    #[test]
    fn standby_failures_retry_fast_then_slower_then_at_the_charged_pace() {
        let ms = Duration::from_millis;
        assert_eq!(failure_retry_delay(1, Duration::ZERO), Duration::ZERO);
        assert_eq!(failure_retry_delay(2, ms(50)), FAST_RETRY_STEP);
        assert_eq!(failure_retry_delay(20, ms(2_900)), FAST_RETRY_STEP);
        assert_eq!(failure_retry_delay(21, ms(3_000)), FREE_RETRY_STEP);
        assert_eq!(failure_retry_delay(40, ms(9_900)), FREE_RETRY_STEP);
        assert_eq!(failure_retry_delay(41, ms(10_000)), CHARGED_RETRY_STEP);
        assert_eq!(failure_retry_delay(60, ms(30_000)), CHARGED_RETRY_STEP);
    }
}
