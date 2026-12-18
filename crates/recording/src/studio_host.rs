use std::{
    io::{Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::MetadataExt,
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, ensure};
use futures::FutureExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{DoneFut, PipelineDoneError, screen_capture::ScreenCaptureTarget};

mod continuation;
pub use continuation::{
    Continuation, add_held_marker, held_marker_count, recover_continued, recover_held,
};

pub const HEARTBEAT: Duration = Duration::from_secs(1);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE: usize = 128 * 1024;
/// A take continues after this many host deaths in [`CONTINUATION_WINDOW`];
/// after that it stops and keeps what was recorded.
const CONTINUATIONS: usize = 3;
const CONTINUATION_WINDOW: Duration = Duration::from_secs(60);

/// The take ended because its recording host died more often than the
/// restart budget allows. Everything recorded is saved, so the app stops the
/// take like a normal stop and shows this message.
#[derive(Debug, thiserror::Error)]
#[error(
    "Cap's recorder stopped too many times, so the recording was stopped. Everything recorded is kept."
)]
pub struct RestartsExhausted;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Take {
    pub project: PathBuf,
    pub target: ScreenCaptureTarget,
    pub system_audio: bool,
    /// What the target was when the take started: the display for Display and
    /// Area takes, the window and its owner for Window takes. A new host only
    /// continues the take while it still finds the same one.
    pub identity: Option<[u32; 4]>,
    pub excluded_windows: Vec<scap_targets::WindowId>,
    /// The recording settings the take started with. Every host that records
    /// the take uses these, whatever the settings say by then.
    #[serde(default)]
    pub settings: Option<TakeSettings>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TakeSettings {
    pub defaults: crate::RecordingDefaults,
    pub window_only: bool,
    pub excluded_windows: Vec<scap_targets::WindowId>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Position {
    pub elapsed: Duration,
    pub paused: bool,
    pub markers: usize,
    pub continued: bool,
}

pub trait Capture {
    fn arm(&mut self);
    fn set_paused(&mut self, paused: bool) -> Result<()>;
    fn is_paused(&self) -> Result<bool>;
    fn marker(&self, at: Instant) -> Result<usize>;
    fn ended(&self) -> Option<Result<(), String>>;
    fn finish(self, discard: bool) -> Result<Option<Duration>>;
    /// The markers a continued take has on disk, when that can differ from
    /// the count the controls sent (a marker saved by the host that died).
    fn marker_count(&self) -> Option<usize> {
        None
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Request {
    Arm,
    Check,
    Pause(bool),
    Marker(Duration),
    Finish { discard: bool },
}

#[derive(Serialize, Deserialize)]
struct Status {
    position: Position,
    ended: Option<Result<(), String>>,
    screen_stopped_at: Option<Duration>,
}

type Reply = Result<Status, String>;
type Ready = Result<(Take, Position), String>;

struct Peer {
    stream: UnixStream,
    pid: i32,
    exit: Option<flume::Receiver<bool>>,
    signaled: bool,
    /// A host this copy of Cap reattached to: its parent, whose exit status
    /// it cannot read.
    inherited: bool,
}

impl Peer {
    fn spawn(mut command: Command) -> Result<Self> {
        let (stream, child_stream) = UnixStream::pair()?;
        let mut child = command
            .process_group(0)
            .stdin(Stdio::from(OwnedFd::from(child_stream)))
            .spawn()?;
        let pid = child.id() as i32;
        let (tx, exit) = flume::bounded(1);
        std::thread::Builder::new()
            .name("studio-peer-wait".into())
            .spawn(move || {
                let signaled = child.wait().is_ok_and(|status| status.signal().is_some());
                let _ = tx.send(signaled);
            })?;
        let mut peer = Self::new(stream, pid)?;
        peer.exit = Some(exit);
        Ok(peer)
    }

    fn inherited() -> Result<Self> {
        let pid = unsafe { libc::getppid() };
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        ensure!(len > 0, "Recording parent is unavailable");
        let parent = std::fs::metadata(std::ffi::OsStr::from_bytes(
            path.split(|byte| *byte == 0).next().unwrap_or_default(),
        ))?;
        let current = std::fs::metadata(std::env::current_exe()?)?;
        ensure!(
            (parent.dev(), parent.ino()) == (current.dev(), current.ino()),
            "A recording connection must come from this copy of Cap"
        );
        let fd = std::io::stdin().as_fd().try_clone_to_owned()?;
        // Never pass the controller socket to the encoder or the next copy of Cap.
        let null = std::fs::File::open("/dev/null")?;
        if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let stream = UnixStream::from(fd);
        stream.peer_addr()?;
        let mut peer = Self::new(stream, pid)?;
        peer.inherited = true;
        Ok(peer)
    }

    fn new(stream: UnixStream, pid: i32) -> Result<Self> {
        stream.set_write_timeout(Some(CONTROL_TIMEOUT))?;
        stream.set_read_timeout(Some(CONTROL_TIMEOUT))?;
        Ok(Self {
            stream,
            pid,
            exit: None,
            signaled: false,
            inherited: false,
        })
    }

    fn controller_exited(&self) -> bool {
        if self.exit.is_some() {
            return exited(self.pid);
        }

        // A dead parent still answers kill(pid, 0) until it is reaped. macOS reparents
        // the recording host immediately, even if the launcher delays waitpid.
        wait_for_exit(|| unsafe { libc::getppid() } != self.pid)
    }

    fn send(&mut self, value: &impl Serialize) -> Result<()> {
        let data = serde_json::to_vec(value)?;
        ensure!(data.len() <= MAX_MESSAGE, "Recording message too long");
        // One write, so a reader that times out never stops inside a message.
        let mut message = Vec::with_capacity(4 + data.len());
        message.extend_from_slice(&(data.len() as u32).to_be_bytes());
        message.extend_from_slice(&data);
        self.stream.write_all(&message)?;
        Ok(())
    }

    fn read<T: DeserializeOwned>(&mut self) -> Result<T> {
        let mut size = [0; 4];
        self.stream.read_exact(&mut size)?;
        let len = u32::from_be_bytes(size) as usize;
        ensure!(len <= MAX_MESSAGE, "Recording message too long");
        let mut data = vec![0; len];
        self.stream.read_exact(&mut data)?;
        Ok(serde_json::from_slice(&data)?)
    }
}

/// A read that hit the socket timeout, not a closed connection.
fn timed_out(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        )
    })
}

/// A marker's age counts from its press at each send, so the time it waited
/// in the queue or for a new host does not move it later.
fn marker_age(request: Request, pressed: Option<Instant>) -> Request {
    match (request, pressed) {
        (Request::Marker(_), Some(at)) => Request::Marker(at.elapsed()),
        (request, _) => request,
    }
}

fn exited(pid: i32) -> bool {
    wait_for_exit(|| {
        (unsafe { libc::kill(pid, 0) }) < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    })
}

fn wait_for_exit(confirmed: impl Fn() -> bool) -> bool {
    for _ in 0..20 {
        if confirmed() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[derive(Default)]
struct Session {
    started: Option<Instant>,
    elapsed: Duration,
    markers: usize,
    paused: bool,
    replacements: u8,
    continued: bool,
    attached: Option<Instant>,
}

impl Session {
    fn position(&self) -> Position {
        Position {
            elapsed: self.elapsed + self.started.map_or(Duration::ZERO, |at| at.elapsed()),
            paused: self.paused,
            markers: self.markers,
            continued: self.continued,
        }
    }

    fn set_paused(&mut self, paused: bool) {
        if paused != self.paused {
            self.elapsed = self.position().elapsed;
            self.started = (!paused).then(Instant::now);
            self.paused = paused;
        }
    }

    fn replace(&mut self) -> bool {
        let Some(connected) = self.attached.take() else {
            return false;
        };
        if connected.elapsed() >= Duration::from_secs(30) {
            self.replacements = 0;
        }
        self.replacements += 1;
        self.replacements <= 2
    }

    fn apply(&mut self, capture: &mut impl Capture, request: Request) -> Result<Status> {
        match request {
            Request::Arm => {
                ensure!(self.started.is_none(), "Already started");
                capture.arm();
                // A take that continues while paused starts its clock on resume.
                if !self.paused {
                    self.started = Some(Instant::now());
                }
            }
            Request::Check => {}
            Request::Pause(paused) => {
                let change = capture.set_paused(paused);
                self.set_paused(capture.is_paused()?);
                change?;
                ensure!(paused == self.paused, "Recording pause state not confirmed");
            }
            Request::Marker(age) => {
                let at = Instant::now()
                    .checked_sub(age)
                    .context("Invalid marker time")?;
                self.markers = capture.marker(at)?;
            }
            Request::Finish { .. } => unreachable!(),
        }
        self.attached.get_or_insert_with(Instant::now);
        Ok(Status {
            position: self.position(),
            ended: capture.ended(),
            screen_stopped_at: None,
        })
    }
}

pub fn serve<C: Capture>(
    start: impl FnOnce(&Take, Option<Position>) -> Result<C>,
    mut relaunch: impl FnMut() -> Result<Command>,
) -> Result<()> {
    let mut peer = Peer::inherited()?;
    let (take, resume): (Take, Option<Position>) = peer.read()?;
    let mut capture = match start(&take, resume) {
        Ok(capture) => capture,
        Err(error) => {
            let _ = peer.send(&Ready::Err(format!("{error:#}")));
            return Err(error);
        }
    };
    let mut session = Session::default();
    if let Some(position) = resume {
        session.elapsed = position.elapsed;
        session.markers = position.markers;
        session.paused = position.paused;
        session.continued = true;
        if let Some(count) = capture.marker_count() {
            session.markers = count;
        }
    }
    peer.stream.set_read_timeout(Some(START_TIMEOUT))?;
    let mut armed = false;
    loop {
        if peer
            .send(&Ready::Ok((take.clone(), session.position())))
            .is_err()
        {
            break;
        }
        loop {
            let request = match peer.read::<Request>() {
                Ok(request) => request,
                // The app is alive but has not written for a while (a busy
                // or stopped main thread): keep recording. Only an app that
                // is gone, or a closed connection, ends the take.
                Err(error) if armed && timed_out(&error) && !peer.controller_exited() => {
                    tracing::warn!("Recording controls quiet; the app is alive, still recording");
                    continue;
                }
                Err(_) => break,
            };
            if let Request::Finish { discard } = request {
                let result = capture.finish(discard);
                let reply = result
                    .as_ref()
                    .map(|at| Status {
                        position: session.position(),
                        ended: None,
                        screen_stopped_at: *at,
                    })
                    .map_err(|error| format!("{error:#}"));
                let _ = peer.send(&reply);
                return result.map(|_| ());
            }
            if !armed && !matches!(request, Request::Arm) {
                break;
            }
            let result = session.apply(&mut capture, request);
            if matches!(request, Request::Arm) && result.is_ok() {
                armed = true;
                if peer.stream.set_read_timeout(Some(CONTROL_TIMEOUT)).is_err() {
                    break;
                }
            }
            let reply = result.map_err(|error| format!("{error:#}"));
            if peer.send(&reply).is_err() {
                break;
            }
        }
        if !armed || capture.ended().is_some() || !session.replace() || !peer.controller_exited() {
            break;
        }
        let Ok(next) = relaunch().and_then(Peer::spawn) else {
            break;
        };
        peer = next;
    }
    capture.finish(false).map(|_| ())
}

struct Connection {
    requests: flume::Receiver<Message>,
    project: std::fs::File,
    peer: Peer,
    take: Take,
    command: fn() -> Result<Command>,
    armed: bool,
    position: Position,
    last_status: Instant,
    /// The host has been armed: from then on it hears from the app at least
    /// every `HEARTBEAT`, paused or not.
    heartbeats: bool,
    host_pid: Arc<AtomicI32>,
    stopping: Arc<AtomicBool>,
    pause_requested: Arc<AtomicBool>,
    continuations: Vec<Instant>,
    closing: bool,
    /// The press time of the marker being sent, if it is one.
    pressed: Option<Instant>,
}

impl Connection {
    /// The next request for the host. With none for a heartbeat interval
    /// once the take is armed, a Check, so the host hears from the app even
    /// while its main thread is busy.
    fn next(&mut self) -> Option<Message> {
        let check = Message {
            request: Request::Check,
            reply: None,
            pressed: None,
        };
        let heartbeat = self.heartbeats && !self.stopping.load(Ordering::Acquire);
        let rx = &self.requests;
        let Some(exit) = self.peer.exit.as_ref().filter(|_| self.can_continue()) else {
            if !heartbeat {
                return rx.recv().ok();
            }
            return match rx.recv_timeout(HEARTBEAT) {
                Ok(message) => Some(message),
                Err(flume::RecvTimeoutError::Timeout) => Some(check),
                Err(flume::RecvTimeoutError::Disconnected) => None,
            };
        };
        let selector = flume::Selector::new()
            .recv(rx, |message| Ok(message.ok()))
            .recv(exit, |status| Err(status.unwrap_or(false)));
        let event = if heartbeat {
            match selector.wait_timeout(HEARTBEAT) {
                Ok(event) => event,
                Err(_) => return Some(check),
            }
        } else {
            selector.wait()
        };
        match event {
            Ok(message) => message,
            Err(signaled) => {
                self.peer.signaled = signaled;
                self.peer.exit = None;
                (!rx.is_disconnected()).then_some(Message {
                    request: Request::Check,
                    reply: None,
                    pressed: None,
                })
            }
        }
    }

    fn exchange(&mut self, request: Request) -> Result<Reply> {
        let reply = match self.send(request) {
            Ok(reply) => reply,
            Err(error) if !matches!(request, Request::Arm) && self.can_continue() => {
                let signaled = self.peer.signaled
                    || self.peer.exit.as_ref().is_some_and(|exit| {
                        exit.recv_timeout(Duration::from_millis(250))
                            .unwrap_or(false)
                    })
                    // A broken connection to a reattached host that is gone
                    // counts as a crash: its exit status cannot be read.
                    || (self.peer.inherited && self.peer.pid > 1 && exited(self.peer.pid));
                if !signaled {
                    return Err(error);
                }
                tracing::warn!(%error, "Studio host exited. Continuing in a fresh segment");
                let markers = self.position.markers;
                let reply = self.replace()?;
                // The new host answers what the old one could not. Stop always
                // goes to it, since only it can save the take.
                match (&reply, request) {
                    (_, Request::Check) | (Err(_), _) => reply,
                    (Ok(_), Request::Finish { .. }) => self.send(request)?,
                    (Ok(status), _) if status.ended.is_some() => reply,
                    // The host that died saved this marker before it could
                    // confirm it: the new host already has it.
                    (Ok(status), Request::Marker(_)) if status.position.markers > markers => reply,
                    _ => self.send(request)?,
                }
            }
            Err(error) => return Err(error),
        };
        if let Ok(status) = &reply {
            self.position = status.position;
            self.last_status = Instant::now();
            if matches!(request, Request::Arm) {
                self.armed = true;
                self.heartbeats = true;
            }
        } else if matches!(request, Request::Pause(_)) {
            self.armed = false;
        }
        Ok(reply)
    }

    fn send(&mut self, request: Request) -> Result<Reply> {
        let request = marker_age(request, self.pressed);
        self.peer
            .stream
            .set_read_timeout(Some(if matches!(request, Request::Finish { .. }) {
                Duration::from_secs(300)
            } else {
                Duration::from_secs(15)
            }))?;
        self.peer.send(&request)?;
        self.peer.read()
    }

    fn can_continue(&self) -> bool {
        self.armed
            && !self.closing
            && !self.requests.is_disconnected()
            && self.take.identity.is_some()
            && matches!(
                self.take.target,
                ScreenCaptureTarget::Display { .. }
                    | ScreenCaptureTarget::Area { .. }
                    | ScreenCaptureTarget::Window { .. }
            )
    }

    /// Whether this host death still fits the restart budget. A take over
    /// budget gets one last host that records nothing and only saves the take.
    fn within_budget(&mut self) -> bool {
        self.continuations
            .retain(|at| at.elapsed() < CONTINUATION_WINDOW);
        self.continuations.push(Instant::now());
        self.continuations.len() <= CONTINUATIONS
    }

    fn replace(&mut self) -> Result<Reply> {
        let pid = self.peer.pid;
        if !self.position.paused {
            self.position.elapsed += self.last_status.elapsed();
        }
        ensure!(pid > 1 && exited(pid), "Studio host shutdown unconfirmed");
        // The orphaned encoder and writer share the original host's process group.
        // Do not open a second segment until their emergency drain has finished.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !exited(-pid) {
            ensure!(Instant::now() < deadline, "Studio workers are still saving");
        }
        let original = self.project.metadata()?;
        let current = self.take.project.symlink_metadata()?;
        ensure!(
            current.is_dir() && (original.dev(), original.ino()) == (current.dev(), current.ino()),
            "Recording folder changed"
        );
        ensure!(self.can_continue(), "Recording can no longer continue");
        let over_budget = !self.within_budget();
        // A paused or stopping take, or one over budget, gets a host that only
        // holds the take: it records again on resume and saves it on stop.
        let parked = over_budget
            || self.position.paused
            || self.pause_requested.load(Ordering::Acquire)
            || self.stopping.load(Ordering::Acquire);
        self.closing = over_budget;
        let mut next = Peer::spawn((self.command)()?)?;
        next.stream.set_read_timeout(Some(START_TIMEOUT))?;
        self.host_pid.store(next.pid, Ordering::Release);
        let position = Position {
            paused: parked,
            ..self.position
        };
        next.send(&(&self.take, Some(position)))?;
        let (take, position) = next.read::<Ready>()?.map_err(anyhow::Error::msg)?;
        ensure!(
            take.project == self.take.project && position.continued,
            "Recording continuation rejected"
        );
        // Pause, Stop or a marker pressed while the new host started waits in
        // the request queue and goes to it right after Arm.
        self.peer = next;
        let reply = self.send(Request::Arm)?;
        if over_budget {
            tracing::warn!(
                "Studio host exited {CONTINUATIONS} times in {CONTINUATION_WINDOW:?}. Stopping the take"
            );
            return Ok(reply.map(|status| Status {
                ended: Some(Err(RestartsExhausted.to_string())),
                ..status
            }));
        }
        Ok(reply)
    }
}

struct Message {
    request: Request,
    reply: Option<flume::Sender<Reply>>,
    /// When a marker was pressed. Its age is taken when it is sent, so time
    /// in the queue or a host restart does not move it later.
    pressed: Option<Instant>,
}

#[derive(Clone)]
pub struct Controller {
    tx: flume::Sender<Message>,
    closed: flume::Receiver<()>,
    done: DoneFut,
    markers: Arc<AtomicUsize>,
    host_pid: Arc<AtomicI32>,
    stopping: Arc<AtomicBool>,
    pause_requested: Arc<AtomicBool>,
}

impl Controller {
    pub fn start(command: fn() -> Result<Command>, take: Take) -> Result<Self> {
        let mut peer = Peer::spawn(command()?)?;
        peer.stream.set_read_timeout(Some(START_TIMEOUT))?;
        peer.send(&(&take, None::<Position>))?;
        let (controller, active, _) = Self::connect(peer, command, false)?;
        ensure!(active.project == take.project, "Recording project changed");
        Ok(controller)
    }

    pub fn reattach(command: fn() -> Result<Command>) -> Result<(Self, Take, Position)> {
        Self::connect(Peer::inherited()?, command, true)
    }

    fn connect(
        mut peer: Peer,
        command: fn() -> Result<Command>,
        armed: bool,
    ) -> Result<(Self, Take, Position)> {
        let (take, position) = peer.read::<Ready>()?.map_err(anyhow::Error::msg)?;
        let host_pid = Arc::new(AtomicI32::new(peer.pid));
        let stopping = Arc::new(AtomicBool::new(false));
        let pause_requested = Arc::new(AtomicBool::new(position.paused));
        let markers = Arc::new(AtomicUsize::new(position.markers));
        let acknowledged = markers.clone();
        let (tx, requests) = flume::bounded(64);
        let (live, closed) = flume::bounded(0);
        let mut connection = Connection {
            requests,
            project: std::fs::File::open(&take.project)?,
            peer,
            take: take.clone(),
            command,
            armed,
            position,
            last_status: Instant::now(),
            heartbeats: armed,
            host_pid: host_pid.clone(),
            stopping: stopping.clone(),
            pause_requested: pause_requested.clone(),
            continuations: Vec::new(),
            closing: false,
            pressed: None,
        };
        let (report, ended) = flume::bounded(1);
        std::thread::Builder::new()
            .name("studio-controls".into())
            .spawn(move || {
                let _live = live;
                while let Some(message) = connection.next() {
                    let terminal = matches!(message.request, Request::Finish { .. });
                    connection.pressed = message.pressed;
                    let response = match connection.exchange(message.request) {
                        Ok(reply) => reply,
                        Err(error) => {
                            let _ =
                                report.try_send(Err(format!("Lost recording connection: {error}")));
                            break;
                        }
                    };
                    if let Ok(status) = &response {
                        acknowledged.store(status.position.markers, Ordering::Relaxed);
                        if let Some(result) = &status.ended {
                            connection.armed = false;
                            let _ = report.try_send(result.clone());
                        }
                    }
                    if let Some(reply) = message.reply {
                        let _ = reply.send(response);
                    } else if let Err(error) = response {
                        let _ = report.try_send(Err(error));
                    }
                    if terminal {
                        break;
                    }
                }
            })?;
        let done = async move {
            ended
                .recv_async()
                .await
                .unwrap_or_else(|_| Err("Recording connection closed".into()))
                .map_err(|message| {
                    if message == RestartsExhausted.to_string() {
                        PipelineDoneError::from_error(RestartsExhausted.into())
                    } else {
                        PipelineDoneError::from_message(message)
                    }
                })
        }
        .boxed()
        .shared();
        let controller = Self {
            tx,
            closed,
            done,
            markers,
            host_pid,
            stopping,
            pause_requested,
        };
        Ok((controller, take, position))
    }

    fn enqueue(&self, request: Request) -> Result<()> {
        self.tx
            .try_send(Message {
                request,
                reply: None,
                pressed: None,
            })
            .map_err(|_| anyhow!("Recording controls unavailable"))
    }

    async fn request(&self, request: Request) -> Result<Reply> {
        let (tx, rx) = flume::bounded(1);
        self.tx
            .send_async(Message {
                request,
                reply: Some(tx),
                pressed: None,
            })
            .await
            .map_err(|_| anyhow!("Recording host unavailable"))?;
        Self::reply(rx, self.closed.clone()).await
    }

    async fn reply(rx: flume::Receiver<Reply>, closed: flume::Receiver<()>) -> Result<Reply> {
        // Flume keeps queued reply senders alive after its only receiver exits.
        tokio::select! {
            biased;
            reply = rx.recv_async() => reply.context("Recording host disconnected"),
            _ = closed.recv_async() => rx.try_recv().context("Recording host disconnected"),
        }
    }

    pub fn arm(&self) -> Result<()> {
        self.enqueue(Request::Arm)
    }

    pub fn heartbeat(&self) -> Result<()> {
        self.enqueue(Request::Check)
    }

    pub fn done_fut(&self) -> DoneFut {
        self.done.clone()
    }

    pub fn marker_count(&self) -> usize {
        self.markers.load(Ordering::Relaxed)
    }

    pub fn add_marker(&self, at: Instant) -> impl Future<Output = Result<usize>> + use<> {
        let (tx, rx) = flume::bounded(1);
        let closed = self.closed.clone();
        let queued = self.tx.try_send(Message {
            request: Request::Marker(at.elapsed()),
            reply: Some(tx),
            pressed: Some(at),
        });
        async move {
            queued.map_err(|_| anyhow!("Recording controls unavailable"))?;
            let status = Self::reply(rx, closed).await?.map_err(anyhow::Error::msg)?;
            Ok(status.position.markers)
        }
    }

    pub fn set_paused(&self, paused: bool) -> impl Future<Output = Result<()>> + use<> {
        let controller = self.clone();
        if paused {
            self.pause_requested.store(true, Ordering::Release);
        }
        async move {
            controller
                .request(Request::Pause(paused))
                .await?
                .map_err(anyhow::Error::msg)?;
            if !paused {
                controller.pause_requested.store(false, Ordering::Release);
            }
            Ok(())
        }
    }

    pub async fn position(&self) -> Result<Position> {
        Ok(self
            .request(Request::Check)
            .await?
            .map_err(anyhow::Error::msg)?
            .position)
    }

    pub fn finish(
        &self,
        discard: bool,
    ) -> impl Future<Output = (bool, Result<Option<Duration>>)> + use<> {
        self.stopping.store(true, Ordering::Release);
        self.clone().finish_inner(discard)
    }

    async fn finish_inner(self, discard: bool) -> (bool, Result<Option<Duration>>) {
        match self.request(Request::Finish { discard }).await {
            Ok(Ok(status)) => (true, Ok(status.screen_stopped_at)),
            response => {
                let pid = self.host_pid.load(Ordering::Acquire);
                let stopped = tokio::task::spawn_blocking(move || {
                    let deadline = Instant::now() + Duration::from_secs(4);
                    while !exited(pid) {
                        if Instant::now() >= deadline {
                            // A host that hangs instead of exiting keeps its
                            // capture helpers recording; end it, so they see
                            // their pipe close and stop too.
                            if pid > 1 {
                                tracing::warn!(pid, "Recording host did not stop; ending it");
                                unsafe { libc::kill(pid, libc::SIGKILL) };
                                return exited(pid);
                            }
                            return false;
                        }
                    }
                    true
                })
                .await
                .unwrap_or(false);
                let error = match response {
                    Err(error) => error,
                    Ok(Err(message)) => anyhow!(message),
                    Ok(Ok(_)) => unreachable!(),
                };
                (
                    stopped,
                    Err(error.context("Recording stopped unexpectedly. Local files preserved")),
                )
            }
        }
    }
}

pub fn can_resume_display(project: &std::path::Path) -> Result<bool> {
    use cap_utils::disk_space::{self, DiskSpaceStatus, FinalizationKind};
    Ok(scap_screencapturekit::has_permission()
        && disk_space::recording_storage(project, FinalizationKind::Studio)?.status()
            != DiskSpaceStatus::Exhausted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_age_counts_from_the_press_when_sent() {
        let pressed = Instant::now()
            .checked_sub(Duration::from_millis(300))
            .unwrap();
        let Request::Marker(age) = marker_age(Request::Marker(Duration::ZERO), Some(pressed))
        else {
            panic!("not a marker");
        };
        assert!(age >= Duration::from_millis(300));
        assert!(matches!(
            marker_age(Request::Check, Some(pressed)),
            Request::Check
        ));
        let Request::Marker(age) = marker_age(Request::Marker(Duration::from_millis(5)), None)
        else {
            panic!("not a marker");
        };
        assert_eq!(age, Duration::from_millis(5));
    }

    #[test]
    fn no_relaunch_until_acknowledged_and_no_crash_loop() {
        let mut session = Session::default();
        assert!(!session.replace());
        for _ in 0..2 {
            session.attached = Some(Instant::now());
            assert!(session.replace());
            assert!(!session.replace());
        }
        session.attached = Some(Instant::now());
        assert!(!session.replace());
        session.attached = Instant::now().checked_sub(Duration::from_secs(31));
        assert!(session.replace());
    }

    #[test]
    fn paused_clock_does_not_run_while_the_controls_are_missing() {
        let mut session = Session {
            elapsed: Duration::from_secs(17),
            markers: 4,
            paused: true,
            attached: Some(Instant::now()),
            ..Default::default()
        };
        assert!(session.replace());
        assert_eq!(session.position().elapsed, Duration::from_secs(17));
        assert_eq!(session.position().markers, 4);
        assert!(session.position().paused);
        session.set_paused(false);
        assert!(!session.position().paused);
        assert!(session.started.is_some());
    }

    #[test]
    fn every_target_with_an_identity_continues_within_the_budget() {
        let directory = tempfile::tempdir().unwrap();
        let (stream, _other) = UnixStream::pair().unwrap();
        let (_tx, requests) = flume::bounded(1);
        let mut connection = Connection {
            requests,
            project: std::fs::File::open(directory.path()).unwrap(),
            peer: Peer::new(stream, 0).unwrap(),
            take: Take {
                project: directory.path().into(),
                target: ScreenCaptureTarget::Display {
                    id: "1".parse().unwrap(),
                },
                system_audio: true,
                identity: Some([1, 2, 3, 4]),
                excluded_windows: Vec::new(),
                settings: None,
            },
            command: || panic!("a refused replacement cannot launch capture"),
            armed: false,
            position: Position::default(),
            last_status: Instant::now(),
            heartbeats: false,
            host_pid: Arc::default(),
            stopping: Arc::default(),
            pause_requested: Arc::default(),
            continuations: Vec::new(),
            closing: false,
            pressed: None,
        };
        assert!(!connection.can_continue());
        connection.armed = true;
        assert!(connection.can_continue());
        // Paused, pausing, stopping and continued takes still continue: the
        // new host holds a paused or stopping take until resume or stop.
        connection.position.paused = true;
        connection.position.continued = true;
        connection.pause_requested.store(true, Ordering::Release);
        connection.stopping.store(true, Ordering::Release);
        assert!(connection.can_continue());
        for target in [
            ScreenCaptureTarget::Window {
                id: "1".parse().unwrap(),
            },
            ScreenCaptureTarget::Area {
                screen: "1".parse().unwrap(),
                bounds: scap_targets::bounds::LogicalBounds::new(
                    scap_targets::bounds::LogicalPosition::new(0.0, 0.0),
                    scap_targets::bounds::LogicalSize::new(100.0, 100.0),
                ),
            },
        ] {
            connection.take.target = target;
            assert!(connection.can_continue());
        }
        connection.take.identity = None;
        assert!(!connection.can_continue());
        connection.take.identity = Some([1, 2, 3, 4]);
        connection.take.target = ScreenCaptureTarget::AudioOnly;
        assert!(!connection.can_continue());
        connection.take.target = ScreenCaptureTarget::Display {
            id: "1".parse().unwrap(),
        };
        connection.closing = true;
        assert!(!connection.can_continue());
        connection.closing = false;
        assert!(connection.replace().is_err());

        connection.continuations.clear();
        for _ in 0..CONTINUATIONS {
            assert!(connection.within_budget());
        }
        assert!(!connection.within_budget());
        connection.continuations = vec![
            Instant::now()
                .checked_sub(CONTINUATION_WINDOW + Duration::from_secs(1))
                .unwrap();
            CONTINUATIONS
        ];
        assert!(connection.within_budget());
    }

    #[tokio::test]
    async fn queued_requests_end_on_disconnect_and_completed_replies_win() {
        let (sender, rx) = flume::bounded(1);
        let (live, closed) = flume::bounded(0);
        drop(live);
        let pending = Controller::reply(rx.clone(), closed.clone());
        assert!(
            tokio::time::timeout(Duration::from_secs(1), pending)
                .await
                .unwrap()
                .is_err()
        );
        sender.send(Err("explicit reply".into())).unwrap();
        assert!(
            matches!(Controller::reply(rx, closed).await, Ok(Err(error)) if error == "explicit reply")
        );
    }

    #[test]
    fn malformed_control_length_is_rejected_before_reading_a_body() {
        let (stream, mut other) = UnixStream::pair().unwrap();
        let mut peer = Peer::new(stream, 0).unwrap();
        other.write_all(&u32::MAX.to_be_bytes()).unwrap();
        assert!(peer.read::<Request>().is_err());
    }
}
