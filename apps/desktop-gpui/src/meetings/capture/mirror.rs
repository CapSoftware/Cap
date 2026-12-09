//! Linux (PipeWire): a meeting's computer audio without Cap's own sounds,
//! as macOS records it. A capture node (a `pw-record` process, so nothing of
//! Cap sits in the sound server's cycle) gets a copy of every link into the
//! output the meeting reads, except the links from Cap's own streams (and
//! from a screen reader's speech while one runs). It hears what the
//! output's monitor hears, without Cap. Cap makes the copies as the sound
//! server announces each link, so a stream that starts mid-meeting is heard
//! from its first cycles. A guard reads the output's monitor at a low rate:
//! if the copy delivers nothing but digital silence for a second while
//! something plays into it and the output plays, the monitor is read
//! instead, at once (a note never loses the other side). An output whose monitor is not the plain sum of what
//! plays to it (one that applies its volume to its monitor, or a layout
//! other than stereo or mono) is read through its monitor, as before.

use std::collections::{BTreeSet, HashMap};

use super::reader_free::is_reader_stream;

/// What the sound server said about one node.
#[derive(Clone, Debug, Default)]
pub struct NodeFacts {
    pub class: String,
    pub name: String,
    pub app: String,
    pub client: Option<u32>,
    /// The process that plays, from the node's own description.
    pub pid: Option<u32>,
    /// The node's description arrived.
    pub described: bool,
    /// The output applies its volume to its monitor.
    pub monitor_volumes: bool,
}

impl NodeFacts {
    /// Takes in a description of the node. The server sends the node's
    /// properties again only when they change; a later description (a
    /// state change) comes without them and changes nothing here.
    pub fn describe(&mut self, prop: impl Fn(&str) -> Option<String>) {
        if let Some(pid) = prop("application.process.id").and_then(|pid| pid.parse().ok()) {
            self.pid = Some(pid);
        }
        if let Some(volumes) = prop("monitor.channel-volumes") {
            self.monitor_volumes = volumes == "true";
        }
        if self.app.is_empty()
            && let Some(app) = prop("application.name")
        {
            self.app = app;
        }
        self.described = true;
    }
}

#[derive(Clone, Debug, Default)]
pub struct PortFacts {
    pub node: u32,
    pub input: bool,
    pub channel: String,
    pub monitor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkFacts {
    pub out_node: u32,
    pub out_port: u32,
    pub in_node: u32,
    pub in_port: u32,
}

/// The sound server's graph, as its registry announced it.
#[derive(Default)]
pub struct Graph {
    pub nodes: HashMap<u32, NodeFacts>,
    /// Client id to the process the server saw connect.
    pub clients: HashMap<u32, Option<u32>>,
    pub ports: HashMap<u32, PortFacts>,
    pub links: HashMap<u32, LinkFacts>,
}

/// What Cap's capture should be linked from.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// (output port, Cap's input port) pairs.
    Links(BTreeSet<(u32, u32)>),
    /// The output cannot be copied exactly; its monitor is read instead.
    Unsupported(&'static str),
}

impl Graph {
    pub fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.clients.remove(&id);
        self.ports.remove(&id);
        self.links.remove(&id);
    }

    pub fn sink(&self, name: &str) -> Option<u32> {
        self.nodes
            .iter()
            .find(|(_, node)| node.class == "Audio/Sink" && node.name == name)
            .map(|(id, _)| *id)
    }

    /// Enough is known to copy `output` into `ours`: Cap's two ports are
    /// there, and the output is described (or is not there at all).
    pub fn settled(&self, output: &str, ours: u32) -> bool {
        let ports = self
            .ports
            .values()
            .filter(|port| port.node == ours && port.input && !port.monitor)
            .count();
        ports >= 2
            && self
                .sink(output)
                .is_none_or(|sink| self.nodes.get(&sink).is_some_and(|node| node.described))
    }

    /// Cap's own streams, and a screen reader's speech when `skip_readers`.
    fn left_out(&self, node: &NodeFacts, own_pid: u32, skip_readers: bool) -> bool {
        let client_pid = node
            .client
            .and_then(|client| self.clients.get(&client).copied().flatten());
        node.pid == Some(own_pid)
            || client_pid == Some(own_pid)
            || (skip_readers && (is_reader_stream(&node.app) || is_reader_stream(&node.name)))
    }

    /// The links `ours` (Cap's capture node, stereo) needs so it hears what
    /// `output`'s monitor hears, without Cap's own streams.
    pub fn plan(&self, output: &str, ours: u32, own_pid: u32, skip_readers: bool) -> Plan {
        let mut want = BTreeSet::new();
        let Some(sink) = self.sink(output) else {
            return Plan::Links(want);
        };
        let Some(facts) = self.nodes.get(&sink).filter(|facts| facts.described) else {
            return Plan::Links(want);
        };
        if facts.monitor_volumes {
            return Plan::Unsupported("the output applies its volume to its monitor");
        }
        let inputs = |node: u32| {
            self.ports
                .values()
                .filter(move |port| port.node == node && port.input && !port.monitor)
        };
        if inputs(sink).any(|port| !matches!(port.channel.as_str(), "FL" | "FR" | "MONO")) {
            return Plan::Unsupported("the output is neither stereo nor mono");
        }
        let ours_on = |channel: &str| {
            self.ports
                .iter()
                .find(|(_, port)| {
                    port.node == ours && port.input && !port.monitor && port.channel == channel
                })
                .map(|(id, _)| *id)
        };
        let (Some(left), Some(right)) = (ours_on("FL"), ours_on("FR")) else {
            return Plan::Links(want);
        };
        for link in self.links.values().filter(|link| link.in_node == sink) {
            let Some(from) = self.nodes.get(&link.out_node) else {
                continue;
            };
            // Undescribed: who plays is not known yet. Its description
            // follows its announcement at once.
            if !from.described || self.left_out(from, own_pid, skip_readers) {
                continue;
            }
            let Some(into) = self.ports.get(&link.in_port) else {
                continue;
            };
            match into.channel.as_str() {
                "FL" => {
                    want.insert((link.out_port, left));
                }
                "FR" => {
                    want.insert((link.out_port, right));
                }
                // A mono output's monitor is the one channel; Cap's two
                // channels each get it, and their mean is that channel.
                _ => {
                    want.insert((link.out_port, left));
                    want.insert((link.out_port, right));
                }
            }
        }
        Plan::Links(want)
    }
}

/// Cap's stereo capture to the meeting's mono, as the sound server mixes a
/// stereo monitor for a mono reader: the mean of the two channels.
pub fn to_mono(interleaved: &[f32], out: &mut Vec<f32>) {
    out.extend(
        interleaved
            .chunks_exact(2)
            .map(|frame| frame[0] * 0.5 + frame[1] * 0.5),
    );
}

#[cfg(target_os = "linux")]
pub use platform::Mirror;

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        cell::RefCell,
        collections::{BTreeSet, HashMap},
        io::Read,
        os::unix::process::CommandExt,
        process::{Child, Command as Process, Stdio},
        rc::Rc,
        sync::{
            Arc, OnceLock,
            atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        },
        thread::JoinHandle,
        time::{Duration, Instant},
    };

    use pipewire as pw;
    use pw::{properties::properties, spa, types::ObjectType};

    use super::{Graph, LinkFacts, NodeFacts, Plan, PortFacts, to_mono};

    /// 20 ms at the monitor's rate, as the monitor reader reads.
    const CHUNK: usize = super::super::MONITOR_RATE as usize / 50;

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// Test builds only: `CAP_GPUI_TEST_MIRROR_FAIL=<s>` makes the capture
    /// fail that many seconds in (0: at the start), to prove the fallback.
    fn fail_after_for_test() -> Option<Duration> {
        if !cfg!(debug_assertions) {
            return None;
        }
        std::env::var("CAP_GPUI_TEST_MIRROR_FAIL")
            .ok()?
            .parse::<u64>()
            .ok()
            .map(Duration::from_secs)
    }

    /// Whether `pw-record` runs here, and whether it takes `--raw` (PipeWire
    /// 1.2 on; before it, `-` is written raw). `None`: not installed.
    fn recorder() -> Option<bool> {
        static FOUND: OnceLock<Option<bool>> = OnceLock::new();
        *FOUND.get_or_init(|| {
            let out = Process::new("pw-record")
                .arg("--help")
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output()
                .ok()?;
            let help = [out.stdout, out.stderr].concat();
            let help = String::from_utf8_lossy(&help);
            help.contains("--target").then(|| help.contains("--raw"))
        })
    }

    /// How long the copy may deliver nothing but digital silence while the
    /// output plays before it gives way to the output's monitor.
    const SILENT_FOR: Duration = Duration::from_secs(1);

    /// Test builds only: `CAP_GPUI_TEST_MIRROR_ZEROS` makes the copy deliver
    /// silence, as a copy that hears nothing would, to prove the guard.
    fn zeros_for_test() -> bool {
        cfg!(debug_assertions) && std::env::var_os("CAP_GPUI_TEST_MIRROR_ZEROS").is_some()
    }

    /// Makes `command`'s process die with the thread that starts it, and with
    /// Cap: it never keeps capturing on its own.
    fn dies_with_cap(command: &mut Process) {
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

    /// The output's monitor, read at 8 kHz only to know whether the output
    /// plays anything: the guard against a copy that hears nothing. When it
    /// last heard sound goes to `heard` (ms since `epoch`, plus one).
    struct Probe {
        child: Child,
        thread: Option<JoinHandle<()>>,
    }

    impl Probe {
        fn start(output: &str, heard: Arc<AtomicU64>, epoch: Instant) -> Result<Self, String> {
            let device = format!("--device={output}.monitor");
            let mut command = Process::new("parec");
            command
                .args([
                    device.as_str(),
                    "--raw",
                    "--format=s16le",
                    "--rate=8000",
                    "--channels=1",
                    "--latency-msec=100",
                    "--client-name=Cap",
                    "--stream-name=Cap meeting audio check",
                ])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            dies_with_cap(&mut command);
            let mut child = command.spawn().map_err(|e| e.to_string())?;
            let Some(mut stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the output check has no output".into());
            };
            let thread = std::thread::Builder::new()
                .name("cap-meeting-audio-check".into())
                .spawn(move || {
                    // 100 ms at 8 kHz.
                    let mut bytes = [0u8; 1600];
                    while stdout.read_exact(&mut bytes).is_ok() {
                        // About -60 dBFS.
                        if bytes
                            .chunks_exact(2)
                            .any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() > 32)
                        {
                            heard.store(epoch.elapsed().as_millis() as u64 + 1, Ordering::Release);
                        }
                    }
                });
            match thread {
                Ok(thread) => Ok(Self {
                    child,
                    thread: Some(thread),
                }),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(error.to_string())
                }
            }
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// The capture node, in a process of its own so nothing of Cap sits in
    /// the sound server's cycle: a busy Cap can never hold up what plays.
    /// It dies with the thread that starts it, and with Cap: it never keeps
    /// capturing on its own.
    fn spawn_recorder(name: &str) -> Result<Child, String> {
        let raw = recorder().ok_or("pw-record is not installed")?;
        let props = format!(
            "{{ node.name={name} node.description=\"Cap meeting audio\" media.category=Capture node.autoconnect=false node.always-process=true node.want-driver=true }}"
        );
        let mut command = Process::new("pw-record");
        command.args([
            "--target", "0", "-P", &props, "--rate", "48000", "--channels", "2", "--format", "f32",
        ]);
        if raw {
            command.arg("--raw");
        }
        command
            .arg("-")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        dies_with_cap(&mut command);
        command.spawn().map_err(|e| e.to_string())
    }

    enum Command {
        Follow(String),
        SkipReaders(bool),
        Fail,
        /// The capture process ended on its own.
        RecorderEnded,
        /// The copy delivered only silence while the output played.
        Silent,
        Quit,
    }

    /// Cap's capture of an output without Cap's own sounds. Delivers 20 ms
    /// mono chunks at 48 kHz from the start; links follow the graph.
    pub struct Mirror {
        commands: pw::channel::Sender<Command>,
        thread: Option<JoinHandle<()>>,
        failed: Arc<AtomicBool>,
        #[cfg_attr(not(test), allow(dead_code))]
        recorder_pid: Arc<AtomicU32>,
    }

    struct Hooks {
        failed: Arc<AtomicBool>,
        /// The meeting is ending it: its capture going away is no failure.
        ending: AtomicBool,
        on_fail: Box<dyn Fn() + Send>,
        on_lost: Box<dyn Fn() + Send>,
    }

    impl Hooks {
        fn fail(&self, why: &str) {
            if self.ending.load(Ordering::Acquire) {
                return;
            }
            if !self.failed.swap(true, Ordering::AcqRel) {
                tracing::warn!(
                    why,
                    "meeting computer audio without Cap's sounds stopped; reading the output as before"
                );
                (self.on_fail)();
            }
        }
    }

    struct State {
        graph: Graph,
        output: String,
        skip_readers: bool,
        name: String,
        own_pid: u32,
        ours: Option<u32>,
        /// Links Cap asked for, and whether the server has shown each yet.
        made: HashMap<(u32, u32), (pw::link::Link, bool)>,
        nodes: HashMap<u32, (pw::node::Node, pw::node::NodeListener)>,
        synced: bool,
        ready: Option<flume::Sender<Result<(), String>>>,
        /// Something plays into the copy (a link the server has shown).
        linked: Arc<AtomicBool>,
    }

    impl Mirror {
        /// Starts Cap's capture of `output` and links what plays there into
        /// it. `on_fail` runs once if it stops delivering (sound server or
        /// capture process gone, output no longer copyable); `on_lost` when
        /// `output` goes away. An output that cannot be copied, or no
        /// `pw-record`, is refused here, so the caller reads the output's
        /// monitor from the start.
        pub fn start(
            output: &str,
            skip_readers: bool,
            sink: impl FnMut(&[f32]) + Send + 'static,
            on_fail: impl Fn() + Send + 'static,
            on_lost: impl Fn() + Send + 'static,
        ) -> Result<Self, String> {
            recorder().ok_or("pw-record is not installed")?;
            let failed = Arc::new(AtomicBool::new(false));
            let recorder_pid = Arc::new(AtomicU32::new(0));
            let (ready_tx, ready_rx) = flume::bounded::<Result<(), String>>(1);
            let (commands, receiver) = pw::channel::channel::<Command>();
            let name = format!(
                "cap-meeting-audio-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let hooks = Hooks {
                failed: failed.clone(),
                ending: AtomicBool::new(false),
                on_fail: Box::new(on_fail),
                on_lost: Box::new(on_lost),
            };
            let output = output.to_string();
            let thread = std::thread::Builder::new()
                .name("cap-meeting-audio".into())
                .spawn({
                    let (commands, recorder_pid) = (commands.clone(), recorder_pid.clone());
                    move || {
                        let ready = ready_tx.clone();
                        if let Err(error) = run(
                            name,
                            output,
                            skip_readers,
                            sink,
                            hooks,
                            (commands, receiver),
                            ready_tx,
                            recorder_pid,
                        ) {
                            let _ = ready.try_send(Err(error));
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            let mirror = Self {
                commands,
                thread: Some(thread),
                failed,
                recorder_pid,
            };
            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(())) => {
                    if let Some(after) = fail_after_for_test() {
                        let commands = mirror.commands.clone();
                        let _ = std::thread::Builder::new()
                            .name("cap-meeting-audio-test-fail".into())
                            .spawn(move || {
                                std::thread::sleep(after);
                                let _ = commands.send(Command::Fail);
                            });
                    }
                    Ok(mirror)
                }
                Ok(Err(error)) => Err(error),
                Err(_) => Err("the capture did not start in time".into()),
            }
        }

        /// The output the meeting reads changed (a call followed to a
        /// headset, a new default output).
        pub fn follow(&self, output: &str) {
            let _ = self.commands.send(Command::Follow(output.to_string()));
        }

        /// Leaves a screen reader's speech out too, or puts it back.
        pub fn skip_readers(&self, skip: bool) {
            let _ = self.commands.send(Command::SkipReaders(skip));
        }

        /// It stopped delivering; the output's monitor is read instead.
        pub fn failed(&self) -> bool {
            self.failed.load(Ordering::Acquire)
        }

        /// Stops it delivering, as if it had failed.
        pub fn give_up(&self) {
            let _ = self.commands.send(Command::Fail);
        }

        /// The capture process (tests).
        #[cfg(test)]
        pub fn recorder_pid(&self) -> u32 {
            self.recorder_pid.load(Ordering::Acquire)
        }
    }

    impl Drop for Mirror {
        fn drop(&mut self) {
            let _ = self.commands.send(Command::Quit);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn props_of(dict: &spa::utils::dict::DictRef, key: &str) -> String {
        dict.get(key).unwrap_or_default().to_string()
    }

    fn number(dict: &spa::utils::dict::DictRef, key: &str) -> Option<u32> {
        dict.get(key).and_then(|value| value.parse().ok())
    }

    /// Makes and removes Cap's links so they match the plan for the output.
    fn reconcile(core: &pw::core::CoreRc, state: &Rc<RefCell<State>>, hooks: &Hooks) {
        let mut guard = state.borrow_mut();
        let state = &mut *guard;
        let Some(ours) = state.ours else { return };
        let want = match state
            .graph
            .plan(&state.output, ours, state.own_pid, state.skip_readers)
        {
            Plan::Links(want) => want,
            Plan::Unsupported(why) => {
                if let Some(ready) = state.ready.take() {
                    let _ = ready.try_send(Err(why.to_string()));
                } else {
                    hooks.fail(why);
                }
                return;
            }
        };
        let present: BTreeSet<(u32, u32)> = state
            .graph
            .links
            .values()
            .filter(|link| link.in_node == ours)
            .map(|link| (link.out_port, link.in_port))
            .collect();
        state.linked.store(!present.is_empty(), Ordering::Release);
        // Seen once and gone since: the server removed it (a failed link);
        // asked for again below if still wanted.
        state.made.retain(|pair, (_, seen)| {
            if present.contains(pair) {
                *seen = true;
            }
            !*seen || present.contains(pair)
        });
        let unwanted: Vec<(u32, u32)> = state
            .made
            .keys()
            .filter(|pair| !want.contains(pair))
            .copied()
            .collect();
        for pair in unwanted {
            if let Some((link, _)) = state.made.remove(&pair) {
                let _ = core.destroy_object(link);
            }
        }
        for (from, into) in want {
            if state.made.contains_key(&(from, into)) || present.contains(&(from, into)) {
                continue;
            }
            let Some(from_node) = state.graph.ports.get(&from).map(|port| port.node) else {
                continue;
            };
            match core.create_object::<pw::link::Link>(
                "link-factory",
                &properties! {
                    "link.output.node" => from_node.to_string(),
                    "link.output.port" => from.to_string(),
                    "link.input.node" => ours.to_string(),
                    "link.input.port" => into.to_string(),
                    "object.linger" => "false",
                },
            ) {
                Ok(link) => {
                    state.made.insert((from, into), (link, false));
                }
                Err(error) => tracing::debug!(%error, "could not link into the meeting's capture"),
            }
        }
        if state.synced && state.ready.is_some() && state.graph.settled(&state.output, ours) {
            let ready = state.ready.take();
            if let Some(ready) = ready {
                let _ = ready.try_send(Ok(()));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(
        name: String,
        output: String,
        skip_readers: bool,
        mut sink: impl FnMut(&[f32]) + Send + 'static,
        hooks: Hooks,
        (sender, commands): (pw::channel::Sender<Command>, pw::channel::Receiver<Command>),
        ready: flume::Sender<Result<(), String>>,
        recorder_pid: Arc<AtomicU32>,
    ) -> Result<(), String> {
        let text = |e: pw::Error| e.to_string();
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(text)?;
        let context = pw::context::ContextRc::new(&mainloop, None).map_err(text)?;
        let core = context.connect_rc(None).map_err(text)?;
        let registry = core.get_registry_rc().map_err(text)?;
        let hooks = Rc::new(hooks);
        let linked = Arc::new(AtomicBool::new(false));
        let epoch = Instant::now();
        let heard = Arc::new(AtomicU64::new(0));
        // The guard needs the output's monitor; without it the copy is not used.
        let probe = Rc::new(RefCell::new(Some(Probe::start(&output, heard.clone(), epoch)?)));
        let state = Rc::new(RefCell::new(State {
            graph: Graph::default(),
            output,
            skip_readers,
            name: name.clone(),
            own_pid: std::process::id(),
            ours: None,
            made: HashMap::new(),
            nodes: HashMap::new(),
            synced: false,
            ready: Some(ready),
            linked: linked.clone(),
        }));

        let _commands = commands.attach(mainloop.loop_(), {
            let (mainloop, core, state, hooks, probe, heard) = (
                mainloop.clone(),
                core.clone(),
                state.clone(),
                hooks.clone(),
                probe.clone(),
                heard.clone(),
            );
            move |command| match command {
                Command::Follow(output) => {
                    // The guard checks the output now read.
                    if state.borrow().output != output {
                        drop(probe.borrow_mut().take());
                        match Probe::start(&output, heard.clone(), epoch) {
                            Ok(next) => *probe.borrow_mut() = Some(next),
                            Err(_) => {
                                hooks.fail("could not check the output");
                                mainloop.quit();
                                return;
                            }
                        }
                    }
                    state.borrow_mut().output = output;
                    reconcile(&core, &state, &hooks);
                }
                Command::SkipReaders(skip) => {
                    state.borrow_mut().skip_readers = skip;
                    reconcile(&core, &state, &hooks);
                }
                Command::Fail => {
                    hooks.fail("asked to stop");
                    mainloop.quit();
                }
                Command::RecorderEnded => {
                    hooks.fail("the capture process ended");
                    mainloop.quit();
                }
                Command::Silent => {
                    hooks.fail("the copy heard nothing for a second while the output played");
                    mainloop.quit();
                }
                Command::Quit => {
                    hooks.ending.store(true, Ordering::Release);
                    mainloop.quit();
                }
            }
        });

        let _core_events = core
            .add_listener_local()
            .error({
                let (mainloop, hooks) = (mainloop.clone(), hooks.clone());
                move |id, _seq, res, message| {
                    // The connection is gone. Anything else is one request
                    // refused (an object that went away as it was asked
                    // about), and the graph moves on.
                    if id == pw::core::PW_ID_CORE && res == -libc::EPIPE {
                        hooks.fail(message);
                        mainloop.quit();
                    } else {
                        tracing::debug!(id, res, message, "the sound server refused a request");
                    }
                }
            })
            .done({
                let (core, state, hooks) = (core.clone(), state.clone(), hooks.clone());
                move |id, _seq| {
                    if id == pw::core::PW_ID_CORE {
                        state.borrow_mut().synced = true;
                        reconcile(&core, &state, &hooks);
                    }
                }
            })
            .register();

        let _registry_events = registry
            .add_listener_local()
            .global({
                let (core, registry, state, hooks) =
                    (core.clone(), registry.clone(), state.clone(), hooks.clone());
                move |global| {
                    let Some(props) = global.props else { return };
                    {
                        let mut s = state.borrow_mut();
                        match global.type_ {
                            ObjectType::Node => {
                                let facts = NodeFacts {
                                    class: props_of(props, "media.class"),
                                    name: props_of(props, "node.name"),
                                    app: props_of(props, "application.name"),
                                    client: number(props, "client.id"),
                                    ..NodeFacts::default()
                                };
                                if facts.name == s.name {
                                    s.ours = Some(global.id);
                                }
                                s.graph.nodes.insert(global.id, facts);
                                // Who plays, and how the output treats its
                                // monitor, are in the node's description.
                                if let Ok(node) = registry.bind::<pw::node::Node, _>(global) {
                                    let id = global.id;
                                    let listener = node
                                        .add_listener_local()
                                        .info({
                                            let (core, state, hooks) =
                                                (core.clone(), state.clone(), hooks.clone());
                                            move |info| {
                                                {
                                                    let mut s = state.borrow_mut();
                                                    let Some(facts) = s.graph.nodes.get_mut(&id)
                                                    else {
                                                        return;
                                                    };
                                                    let props = info.props();
                                                    facts.describe(|key| {
                                                        props
                                                            .and_then(|props| props.get(key))
                                                            .map(str::to_string)
                                                    });
                                                }
                                                reconcile(&core, &state, &hooks);
                                            }
                                        })
                                        .register();
                                    s.nodes.insert(id, (node, listener));
                                }
                            }
                            ObjectType::Port => {
                                s.graph.ports.insert(
                                    global.id,
                                    PortFacts {
                                        node: number(props, "node.id").unwrap_or(u32::MAX),
                                        input: props.get("port.direction") == Some("in"),
                                        channel: props_of(props, "audio.channel"),
                                        monitor: props.get("port.monitor") == Some("true"),
                                    },
                                );
                            }
                            ObjectType::Link => {
                                if let (
                                    Some(out_node),
                                    Some(out_port),
                                    Some(in_node),
                                    Some(in_port),
                                ) = (
                                    number(props, "link.output.node"),
                                    number(props, "link.output.port"),
                                    number(props, "link.input.node"),
                                    number(props, "link.input.port"),
                                ) {
                                    s.graph.links.insert(
                                        global.id,
                                        LinkFacts {
                                            out_node,
                                            out_port,
                                            in_node,
                                            in_port,
                                        },
                                    );
                                }
                            }
                            ObjectType::Client => {
                                s.graph
                                    .clients
                                    .insert(global.id, number(props, "pipewire.sec.pid"));
                            }
                            _ => return,
                        }
                    }
                    reconcile(&core, &state, &hooks);
                }
            })
            .global_remove({
                let (core, state, hooks) = (core.clone(), state.clone(), hooks.clone());
                move |id| {
                    let lost = {
                        let mut s = state.borrow_mut();
                        let lost = s.graph.sink(&s.output) == Some(id);
                        s.graph.remove(id);
                        s.nodes.remove(&id);
                        // Links into or out of a port that went are gone with it.
                        s.made.retain(|(from, into), _| *from != id && *into != id);
                        lost
                    };
                    if lost {
                        (hooks.on_lost)();
                    }
                    reconcile(&core, &state, &hooks);
                }
            })
            .register();

        // The capture node: a process of its own (see `spawn_recorder`),
        // started by this thread so it dies with it.
        let mut recorder = spawn_recorder(&name)?;
        recorder_pid.store(recorder.id(), Ordering::Release);
        let stdout = recorder.stdout.take().ok_or("the capture process has no output")?;
        let reader = std::thread::Builder::new()
            .name("cap-meeting-audio-read".into())
            .spawn(move || {
                let mut stdout = stdout;
                let mut bytes = vec![0u8; CHUNK * 2 * 4];
                let mut frames = Vec::with_capacity(CHUNK * 2);
                let mut mono = Vec::with_capacity(CHUNK);
                let zeros = zeros_for_test();
                // Since when the copy has delivered nothing but digital
                // silence (`None`: it delivers sound).
                let mut silent_since: Option<Instant> = None;
                while stdout.read_exact(&mut bytes).is_ok() {
                    frames.clear();
                    frames.extend(
                        bytes
                            .chunks_exact(4)
                            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                    );
                    mono.clear();
                    to_mono(&frames, &mut mono);
                    if zeros {
                        mono.fill(0.0);
                    }
                    sink(&mono);
                    if mono.iter().any(|v| *v != 0.0) {
                        silent_since = None;
                        continue;
                    }
                    let since = *silent_since.get_or_insert_with(Instant::now);
                    // Something plays into the copy and the output has
                    // played since the silence began, yet the copy hears
                    // nothing: the monitor is read instead, at once.
                    let since_ms = since.saturating_duration_since(epoch).as_millis() as u64;
                    if since.elapsed() >= SILENT_FOR
                        && linked.load(Ordering::Acquire)
                        && heard.load(Ordering::Acquire) > since_ms
                    {
                        let _ = sender.send(Command::Silent);
                        break;
                    }
                }
                let _ = sender.send(Command::RecorderEnded);
            })
            .map_err(|e| e.to_string());
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                let _ = recorder.kill();
                let _ = recorder.wait();
                return Err(error);
            }
        };
        // Once the server answers this, every global it had is announced.
        // The capture's node and ports appear a moment after it starts;
        // `ready` is told on the first reconcile after both.
        if let Err(error) = core.sync(0) {
            hooks.ending.store(true, Ordering::Release);
            let _ = recorder.kill();
            let _ = recorder.wait();
            let _ = reader.join();
            drop(probe.borrow_mut().take());
            return Err(error.to_string());
        }
        mainloop.run();
        // Nothing of Cap's stays: the capture process goes, and with it its
        // node; Cap's links go with Cap's connection. The node listeners
        // hold the state that holds them; they go first, so the connection
        // closes with the last reference.
        hooks.ending.store(true, Ordering::Release);
        let _ = recorder.kill();
        let _ = recorder.wait();
        let _ = reader.join();
        drop(probe.borrow_mut().take());
        {
            let mut s = state.borrow_mut();
            let made: Vec<pw::link::Link> = s.made.drain().map(|(_, (link, _))| link).collect();
            for link in made {
                let _ = core.destroy_object(link);
            }
            s.nodes.clear();
            s.ready = None;
        }
        drop(_registry_events);
        drop(_core_events);
        drop(_commands);
        drop(state);
        drop(registry);
        drop(core);
        drop(context);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAP: u32 = 900;

    fn node(class: &str, name: &str, app: &str, pid: Option<u32>) -> NodeFacts {
        NodeFacts {
            class: class.into(),
            name: name.into(),
            app: app.into(),
            pid,
            described: true,
            ..NodeFacts::default()
        }
    }

    fn port(node: u32, input: bool, channel: &str) -> PortFacts {
        PortFacts {
            node,
            input,
            channel: channel.into(),
            monitor: false,
        }
    }

    fn link(graph: &mut Graph, id: u32, out_node: u32, out_port: u32, in_node: u32, in_port: u32) {
        graph.links.insert(
            id,
            LinkFacts {
                out_node,
                out_port,
                in_node,
                in_port,
            },
        );
    }

    /// A stereo output "room" (10), Cap's capture (60), a call (20), music
    /// (30), Cap's own chime (40) and a screen reader's speech (50), each
    /// playing to the room.
    fn graph() -> Graph {
        let mut g = Graph::default();
        g.nodes.insert(10, node("Audio/Sink", "room", "", None));
        g.ports.insert(11, port(10, true, "FL"));
        g.ports.insert(12, port(10, true, "FR"));
        g.ports.insert(
            13,
            PortFacts {
                monitor: true,
                ..port(10, false, "FL")
            },
        );
        g.nodes.insert(
            60,
            node(
                "Stream/Input/Audio",
                "cap-meeting-audio-900-0",
                "Cap",
                Some(CAP),
            ),
        );
        g.ports.insert(61, port(60, true, "FL"));
        g.ports.insert(62, port(60, true, "FR"));
        for (id, app, pid) in [
            (20, "Chromium", Some(4100)),
            (30, "Spotify", Some(5200)),
            (40, "cap-gpui", Some(CAP)),
            (50, "speech-dispatcher-espeak-ng", Some(77)),
        ] {
            g.nodes
                .insert(id, node("Stream/Output/Audio", app, app, pid));
            g.ports.insert(id + 1, port(id, false, "FL"));
            g.ports.insert(id + 2, port(id, false, "FR"));
            link(&mut g, 100 + id, id, id + 1, 10, 11);
            link(&mut g, 200 + id, id, id + 2, 10, 12);
        }
        g
    }

    fn links(plan: Plan) -> Vec<(u32, u32)> {
        match plan {
            Plan::Links(set) => set.into_iter().collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn everything_on_the_output_but_caps_own_sounds_is_copied() {
        assert_eq!(
            links(graph().plan("room", 60, CAP, false)),
            vec![(21, 61), (22, 62), (31, 61), (32, 62), (51, 61), (52, 62)]
        );
    }

    #[test]
    fn a_screen_readers_speech_is_left_out_only_while_asked() {
        assert_eq!(
            links(graph().plan("room", 60, CAP, true)),
            vec![(21, 61), (22, 62), (31, 61), (32, 62)]
        );
    }

    #[test]
    fn caps_stream_is_known_by_the_connecting_process_too() {
        // Through the Pulse server a stream's node may not say its process;
        // a native client's connection does.
        let mut g = graph();
        g.nodes.get_mut(&40).unwrap().pid = None;
        g.nodes.get_mut(&40).unwrap().client = Some(7);
        g.clients.insert(7, Some(CAP));
        assert!(!links(g.plan("room", 60, CAP, false)).contains(&(41, 61)));
        // Another client's stream with no process stays in.
        g.clients.insert(7, Some(1234));
        assert!(links(g.plan("room", 60, CAP, false)).contains(&(41, 61)));
    }

    #[test]
    fn a_stream_not_yet_described_waits_for_its_description() {
        let mut g = graph();
        g.nodes.get_mut(&20).unwrap().described = false;
        assert!(!links(g.plan("room", 60, CAP, false)).contains(&(21, 61)));
    }

    #[test]
    fn only_what_plays_to_the_read_output_is_copied() {
        let mut g = graph();
        g.nodes.insert(70, node("Audio/Sink", "headset", "", None));
        g.ports.insert(71, port(70, true, "FL"));
        g.ports.insert(72, port(70, true, "FR"));
        // The call moves to the headset.
        g.links.remove(&120);
        g.links.remove(&220);
        link(&mut g, 320, 20, 21, 70, 71);
        link(&mut g, 420, 20, 22, 70, 72);
        assert_eq!(
            links(g.plan("headset", 60, CAP, false)),
            vec![(21, 61), (22, 62)]
        );
        assert!(!links(g.plan("room", 60, CAP, false)).contains(&(21, 61)));
    }

    #[test]
    fn a_mono_output_reaches_both_of_caps_channels() {
        let mut g = Graph::default();
        g.nodes.insert(10, node("Audio/Sink", "mono", "", None));
        g.ports.insert(11, port(10, true, "MONO"));
        g.nodes
            .insert(60, node("Stream/Input/Audio", "cap", "Cap", Some(CAP)));
        g.ports.insert(61, port(60, true, "FL"));
        g.ports.insert(62, port(60, true, "FR"));
        g.nodes
            .insert(20, node("Stream/Output/Audio", "call", "call", Some(1)));
        g.ports.insert(21, port(20, false, "MONO"));
        link(&mut g, 100, 20, 21, 10, 11);
        assert_eq!(
            links(g.plan("mono", 60, CAP, false)),
            vec![(21, 61), (21, 62)]
        );
        let mut mono = Vec::new();
        to_mono(&[0.25, 0.25], &mut mono);
        assert_eq!(mono, vec![0.25]);
    }

    #[test]
    fn outputs_whose_monitor_is_not_a_plain_sum_are_refused() {
        let mut g = graph();
        g.nodes.get_mut(&10).unwrap().monitor_volumes = true;
        assert!(matches!(
            g.plan("room", 60, CAP, false),
            Plan::Unsupported(_)
        ));
        let mut g = graph();
        g.ports.insert(14, port(10, true, "FC"));
        assert!(matches!(
            g.plan("room", 60, CAP, false),
            Plan::Unsupported(_)
        ));
        // Not described yet: nothing is decided.
        let mut g = graph();
        g.nodes.get_mut(&10).unwrap().described = false;
        assert_eq!(g.plan("room", 60, CAP, false), Plan::Links(BTreeSet::new()));
    }

    #[test]
    fn nothing_without_the_output_or_caps_ports() {
        assert_eq!(
            graph().plan("missing", 60, CAP, false),
            Plan::Links(BTreeSet::new())
        );
        let mut g = graph();
        g.ports.remove(&62);
        assert_eq!(g.plan("room", 60, CAP, false), Plan::Links(BTreeSet::new()));
    }

    #[test]
    fn a_later_description_without_properties_keeps_who_plays() {
        // The server sends a node's properties once; a state change later
        // comes with none. Cap's stream must stay Cap's.
        let mut facts = NodeFacts::default();
        let first = |key: &str| match key {
            "application.process.id" => Some(CAP.to_string()),
            "monitor.channel-volumes" => Some("true".to_string()),
            "application.name" => Some("cap-gpui".to_string()),
            _ => None,
        };
        facts.describe(first);
        facts.describe(|_| None);
        assert_eq!(facts.pid, Some(CAP));
        assert!(facts.monitor_volumes);
        assert_eq!(facts.app, "cap-gpui");
        assert!(facts.described);
        let mut g = graph();
        let mut chime = NodeFacts {
            class: "Stream/Output/Audio".into(),
            ..NodeFacts::default()
        };
        chime.describe(|key| (key == "application.process.id").then(|| CAP.to_string()));
        chime.describe(|_| None);
        g.nodes.insert(40, chime);
        assert!(!links(g.plan("room", 60, CAP, false)).contains(&(41, 61)));
    }

    #[test]
    fn the_mix_is_the_mean_of_the_two_channels() {
        // As the sound server mixes a stereo monitor for a mono reader:
        // measured, a left-only tone reads at half its level.
        let mut mono = Vec::new();
        to_mono(&[0.5, 0.0, 0.0, 0.5, 0.5, 0.5, -1.0, 1.0], &mut mono);
        assert_eq!(mono, vec![0.25, 0.25, 0.5, 0.0]);
    }
}
