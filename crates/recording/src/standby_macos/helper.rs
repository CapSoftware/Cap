//! The capture helper process: one ScreenCaptureKit video stream of the
//! recording's target. As a standby it keeps its newest frames in a
//! `standby::Ring` and sends nothing; once activated it sends every frame's
//! IOSurface to the pipeline and holds the capture buffer until `Release`.

use super::{
    keep::{Copies, Kept},
    pair::ROLE_ARG,
    transport::Sender,
};
use crate::{
    sources::screen_capture::{HelperSpec, HelperStream},
    standby::{
        HEARTBEAT_INTERVAL, HelperMessage, PipelineMessage, Ring, read_message, write_message,
    },
};
use cidre::cm;
use std::{
    collections::BTreeMap,
    io::{BufReader, BufWriter, Stdout, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Slots the helper keeps for frames the pipeline has not released. Far more
/// than the pipeline holds in practice; past it the oldest are let go so a
/// lost release can never starve ScreenCaptureKit.
const MAX_HELD: usize = 48;

type Out = Arc<Mutex<BufWriter<Stdout>>>;

fn say(out: &Out, message: &HelperMessage) -> bool {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    write_message(&mut *out, message).is_ok() && out.flush().is_ok()
}

/// A frame's time on the host clock, in nanoseconds.
pub(crate) fn timestamp_ns(sample: &cm::SampleBuf) -> Option<u64> {
    let pts = sample.pts();
    if pts.scale <= 0 || pts.value < 0 {
        return None;
    }
    u64::try_from(i128::from(pts.value) * 1_000_000_000 / i128::from(pts.scale)).ok()
}

/// Runs the helper role and exits when the process was started with it.
pub fn run_if_requested() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) != Some(ROLE_ARG) {
        return;
    }
    let code = match (args.get(2), args.get(3)) {
        (Some(name), Some(spec)) => run(name, spec),
        _ => {
            eprintln!("capture helper: missing arguments");
            2
        }
    };
    std::process::exit(code);
}

fn run(name: &str, spec: &str) -> i32 {
    let out: Out = Arc::new(Mutex::new(BufWriter::new(std::io::stdout())));
    let spec: HelperSpec = match serde_json::from_str(spec) {
        Ok(spec) => spec,
        Err(error) => {
            say(&out, &HelperMessage::Failed(format!("spec: {error}")));
            return 2;
        }
    };
    let sender = match Sender::connect(name) {
        Ok(sender) => sender,
        Err(error) => {
            say(&out, &HelperMessage::Failed(format!("connect: {error}")));
            return 2;
        }
    };
    let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let mut input = BufReader::new(std::io::stdin());
        loop {
            match read_message::<_, PipelineMessage>(&mut input) {
                Ok(Some(message)) => {
                    if control_tx.send(Some(message)).is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = control_tx.send(None);
                    break;
                }
            }
        }
    });
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            say(&out, &HelperMessage::Failed(format!("runtime: {error}")));
            return 2;
        }
    };
    runtime.block_on(serve(out, sender, spec, control_rx))
}

struct State {
    sender: Sender,
    active: bool,
    ring: Ring<Kept>,
    copies: Copies,
    held: BTreeMap<u32, Kept>,
    next_slot: u32,
    seq: u64,
    send_failures: u64,
}

impl State {
    fn send(&mut self, timestamp_ns: u64, frame: Kept) {
        let Some(surface) = frame.surface() else {
            return;
        };
        let slot = self.next_slot;
        self.next_slot = self.next_slot.wrapping_add(1);
        self.seq += 1;
        let message = HelperMessage::Frame {
            seq: self.seq,
            timestamp_ns,
            slot,
        };
        match self.sender.send(&message, surface, 100) {
            Ok(()) => {
                self.held.insert(slot, frame);
                while self.held.len() > MAX_HELD {
                    self.held.pop_first();
                }
            }
            Err(error) => {
                self.send_failures += 1;
                if self.send_failures == 1 || self.send_failures.is_multiple_of(100) {
                    eprintln!("capture helper: frame send failed: {error}");
                }
            }
        }
    }
}

async fn serve(
    out: Out,
    sender: Sender,
    spec: HelperSpec,
    mut control: tokio::sync::mpsc::UnboundedReceiver<Option<PipelineMessage>>,
) -> i32 {
    let opened = std::time::Instant::now();
    let pid = std::process::id();
    let (width, height) = spec.size();
    let fps = spec.fps();
    if !say(&out, &HelperMessage::Hello { pid, width, height }) {
        return 1;
    }
    let mut stream = match HelperStream::open(spec).await {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("capture helper {pid}: could not open the stream: {error}");
            say(&out, &HelperMessage::Failed(error));
            return 1;
        }
    };
    eprintln!(
        "capture helper {pid}: stream open in {} ms",
        opened.elapsed().as_millis()
    );
    let mut errors = stream.take_errors();
    if let Err(error) = stream.start().await {
        eprintln!("capture helper {pid}: could not start the stream: {error}");
        say(&out, &HelperMessage::Failed(error));
        return 1;
    }
    eprintln!(
        "capture helper {pid}: stream started {} ms after launch",
        opened.elapsed().as_millis()
    );
    let mut state = State {
        sender,
        active: false,
        ring: Ring::with_depth(super::keep::ring_depth(fps)),
        copies: Copies::default(),
        held: BTreeMap::new(),
        next_slot: 0,
        seq: 0,
        send_failures: 0,
    };
    let mut ready = false;
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            message = control.recv() => match message.flatten() {
                None => {
                    // The pipeline is gone. Nothing will read another frame.
                    return 0;
                }
                Some(PipelineMessage::Activate { after_ns }) => {
                    if !state.active {
                        eprintln!("capture helper {pid}: active");
                    }
                    state.active = true;
                    let (send, _older) = state.ring.drain_after(after_ns);
                    if state.copies.made > 0 || state.copies.failed > 0 {
                        eprintln!(
                            "capture helper {pid}: ring of {} kept {} copies, {} failed",
                            state.ring.depth(),
                            state.copies.made,
                            state.copies.failed
                        );
                    }
                    for (timestamp_ns, frame) in send {
                        state.send(timestamp_ns, frame);
                    }
                }
                Some(PipelineMessage::Release { slot }) => {
                    state.held.remove(&slot);
                }
                // Pacing is Linux only for now.
                Some(PipelineMessage::Pace { .. }) => {}
                Some(PipelineMessage::Stop) => {
                    let _ = tokio::time::timeout(Duration::from_secs(2), stream.stop()).await;
                    state.held.clear();
                    say(&out, &HelperMessage::Ended);
                    return 0;
                }
            },
            frame = stream.next_frame() => {
                let Some(sample) = frame else {
                    say(&out, &HelperMessage::Failed("stream closed".into()));
                    return 1;
                };
                let Some(timestamp_ns) = timestamp_ns(&sample) else {
                    continue;
                };
                if !ready {
                    eprintln!(
                        "capture helper {pid}: first frame {} ms after launch",
                        opened.elapsed().as_millis()
                    );
                    ready = true;
                    say(&out, &HelperMessage::Ready);
                }
                if state.active {
                    // The supervisor judges the active helper by its frames,
                    // not its loop: report each one before handing it over.
                    if !say(&out, &HelperMessage::Latest { timestamp_ns }) {
                        return 1;
                    }
                    heartbeat.reset();
                    state.send(timestamp_ns, Kept::Capture(sample));
                } else {
                    drop(state.ring.push(timestamp_ns, Kept::Capture(sample)));
                    state.copies.limit(&mut state.ring);
                    if !say(&out, &HelperMessage::Latest { timestamp_ns }) {
                        return 1;
                    }
                    // A report counts as a heartbeat.
                    heartbeat.reset();
                }
            }
            error = errors.next() => {
                eprintln!("capture helper {pid}: stream stopped: {error}");
                say(&out, &HelperMessage::Failed(error));
                return 1;
            }
            _ = heartbeat.tick() => {
                if !say(&out, &HelperMessage::Heartbeat) {
                    return 1;
                }
            }
        }
    }
}
