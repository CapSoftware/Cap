//! NVIDIA Nemotron 3 Diarization (OpenMDW-1.1) as a second opinion on who
//! spoke when (see `Schedule` for when it hears the meeting).
//!
//! Each track's speech segments are laid out on the meeting's timeline (the
//! pauses between them as silence) and fed to the model
//! in 30.4 s steps (340 encoder frames plus 40 frames of look-ahead), the
//! offline preset Cap measured. The model numbers voices by first arrival, up
//! to 8 per track; its Arrival-Order Speaker Cache keeps a voice on the same
//! number for the whole meeting. The final pass uses these voices to decide
//! who is who (see `hybrid`).

pub mod cache;
pub mod mel;

use std::io::{BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::{Error, Track};
use cache::{HIDDEN, SPEAKERS, SUB, SpeakerCache};
use mel::{N_MELS, StreamingMel};

pub const CHUNK: usize = 340;
pub const RIGHT: usize = 40;
/// Silence between joined segments: the real pause (at least 200 ms, at most an
/// hour). The model separates voices far better on the meeting's own timeline:
/// with pauses shortened to 3 s it heard two remote people as one.
pub const MIN_GAP: usize = 3_200;
/// A pause is fed as silence one model step's worth at a time, so an hour of
/// it never sits in memory as samples and features at once.
const GAP_PIECE: usize = CHUNK * SUB * mel::HOP;
pub const MAX_GAP_MS: u64 = 3_600_000;

fn max_gap_ms() -> u64 {
    if !cfg!(debug_assertions) {
        return MAX_GAP_MS;
    }
    std::env::var("CAP_DIARIZE_NEMO_MAX_GAP_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(MAX_GAP_MS)
}
/// A voice counts as speaking in a 10 ms frame above this probability.
pub const ACTIVE: f32 = 0.5;

/// One encoder step of the model.
pub trait NemoModel: Send {
    /// `feats`: log-mel frames of the chunk and its look-ahead (`N_MELS`
    /// each); `cached`: the speaker cache's frames (`HIDDEN` each); `mask`:
    /// valid encoder frames, cached ones first. Returns the speaker logits of
    /// every input frame at the spectrogram rate (cached then chunk, `SUB`
    /// per encoder frame, `SPEAKERS` each), the chunk's encoder input frames,
    /// and the learned silence frame.
    fn step(&mut self, feats: &[f32], cached: &[f32], mask: &[i64]) -> Result<StepOut, Error>;
}

pub struct StepOut {
    pub logits: Vec<f32>,
    pub chunk_embeds: Vec<f32>,
    pub silence: Vec<f32>,
}

#[cfg(feature = "onnx")]
pub struct OnnxNemotron {
    session: ort::session::Session,
}

#[cfg(feature = "onnx")]
impl OnnxNemotron {
    /// Loads the ONNX export (onnx-community/Nemotron-3-Diarization-ONNX,
    /// `model_quantized.onnx` with its `.onnx_data`). The runtime must be
    /// initialised by the caller.
    pub fn load(path: &std::path::Path, threads: usize) -> Result<Self, Error> {
        use ort::session::{Session, builder::GraphOptimizationLevel};
        let session = Session::builder()
            .map_err(Error::runtime)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(Error::runtime)?
            .with_intra_threads(threads.max(1))
            .map_err(Error::runtime)?
            .with_inter_threads(1)
            .map_err(Error::runtime)?
            .with_intra_op_spinning(false)
            .map_err(Error::runtime)?
            .with_inter_op_spinning(false)
            .map_err(Error::runtime)?
            .commit_from_file(path)
            .map_err(Error::runtime)?;
        Ok(Self { session })
    }
}

#[cfg(feature = "onnx")]
impl NemoModel for OnnxNemotron {
    fn step(&mut self, feats: &[f32], cached: &[f32], mask: &[i64]) -> Result<StepOut, Error> {
        use ort::value::TensorRef;
        let n_mel = feats.len() / N_MELS;
        // the runtime refuses a zero-length dimension: an empty cache is passed as one masked frame,
        // whose logits are dropped below (attention never sees it; positions are relative)
        let dummy = cached.is_empty();
        let zero = [0f32; HIDDEN];
        let cached: &[f32] = if dummy { &zero } else { cached };
        let mut dmask;
        let mask: &[i64] = if dummy {
            dmask = Vec::with_capacity(mask.len() + 1);
            dmask.push(0);
            dmask.extend_from_slice(mask);
            &dmask
        } else {
            mask
        };
        let n_cached = cached.len() / HIDDEN;
        let f = TensorRef::from_array_view(([1, n_mel, N_MELS], feats)).map_err(Error::runtime)?;
        let c =
            TensorRef::from_array_view(([1, n_cached, HIDDEN], cached)).map_err(Error::runtime)?;
        let m = TensorRef::from_array_view(([1, mask.len()], mask)).map_err(Error::runtime)?;
        let outputs = self
            .session
            .run(ort::inputs!["input_features" => f, "cached_embeds" => c, "attention_mask" => m])
            .map_err(Error::runtime)?;
        let get = |name: &str| -> Result<Vec<f32>, Error> {
            let (_, data) = outputs[name]
                .try_extract_tensor::<f32>()
                .map_err(Error::runtime)?;
            Ok(data.to_vec())
        };
        let mut logits = get("logits")?;
        if dummy {
            logits.drain(..SUB * SPEAKERS);
        }
        Ok(StepOut {
            logits,
            chunk_embeds: get("chunk_embeds")?,
            silence: get("silence_embeds")?,
        })
    }
}

/// Where a joined stretch of a track came from.
#[derive(Clone, Copy, Debug)]
struct Part {
    joined: usize,
    source_ms: u64,
    samples: usize,
}

/// Voice probabilities of one track, 10 ms frames on the joined timeline,
/// stored as bytes (p * 255).
fn part_end_ms(p: &Part) -> u64 {
    p.source_ms + (p.samples as u64 * 1000 / 16_000)
}

#[derive(Clone, Debug)]
pub struct TrackVoices {
    probs: Vec<u8>,
    parts: Vec<Part>,
    parts_sorted: bool,
}

impl Default for TrackVoices {
    fn default() -> Self {
        Self {
            probs: Vec::new(),
            parts: Vec::new(),
            parts_sorted: true,
        }
    }
}

impl TrackVoices {
    /// Test voices: one part from source time 0, each listed voice certain over its turn.
    #[cfg(test)]
    pub(crate) fn scripted(track_ms: u64, turns: &[(u64, u64, usize)]) -> Self {
        Self::from_turns(track_ms, turns)
    }

    /// Voices known only as turns on the source timeline (the farm's speaker
    /// letters on words): each voice certain over its turns, silent elsewhere.
    pub fn from_turns(track_ms: u64, turns: &[(u64, u64, usize)]) -> Self {
        let frames = (track_ms / 10) as usize;
        let mut probs = vec![0u8; frames * SPEAKERS];
        for &(a, b, v) in turns {
            for f in (a / 10) as usize..((b / 10) as usize).min(frames) {
                if v < SPEAKERS {
                    probs[f * SPEAKERS + v] = 250;
                }
            }
        }
        Self {
            probs,
            parts: vec![Part {
                joined: 0,
                source_ms: 0,
                samples: frames * 160,
            }],
            parts_sorted: true,
        }
    }

    pub fn frames(&self) -> usize {
        self.probs.len() / SPEAKERS
    }

    /// Rebuilds voices from `raw` and `parts` (a dump), to replay the final pass.
    pub fn from_raw(probs: Vec<u8>, parts: &[(usize, u64, usize)]) -> Self {
        let parts: Vec<Part> = parts
            .iter()
            .map(|&(joined, source_ms, samples)| Part {
                joined,
                source_ms,
                samples,
            })
            .collect();
        let parts_sorted = parts
            .windows(2)
            .all(|w| part_end_ms(&w[0]) <= w[1].source_ms);
        Self {
            probs,
            parts,
            parts_sorted,
        }
    }

    fn push_part(&mut self, part: Part) {
        if let Some(prev) = self.parts.last()
            && part_end_ms(prev) > part.source_ms
        {
            self.parts_sorted = false;
        }
        self.parts.push(part);
    }

    /// Where each joined stretch came from: (joined sample, source ms, samples).
    pub fn parts(&self) -> Vec<(usize, u64, usize)> {
        self.parts
            .iter()
            .map(|p| (p.joined, p.source_ms, p.samples))
            .collect()
    }

    /// The stored probabilities (p * 255, `SPEAKERS` per 10 ms frame of the joined timeline).
    pub fn raw(&self) -> &[u8] {
        &self.probs
    }

    fn prob(&self, frame: usize, voice: usize) -> f32 {
        self.probs
            .get(frame * SPEAKERS + voice)
            .map_or(0.0, |p| *p as f32 / 255.0)
    }

    fn for_each_part_range(
        &self,
        start_ms: u64,
        end_ms: u64,
        mut f: impl FnMut(&Part, usize, usize),
    ) {
        if end_ms <= start_ms {
            return;
        }
        let total_frames = self.frames();
        let slice = if self.parts_sorted {
            let first = self.parts.partition_point(|p| part_end_ms(p) <= start_ms);
            &self.parts[first..]
        } else {
            &self.parts[..]
        };
        for p in slice {
            if self.parts_sorted && p.source_ms >= end_ms {
                break;
            }
            let p_end = part_end_ms(p);
            let a = start_ms.max(p.source_ms);
            let b = end_ms.min(p_end);
            if b <= a {
                continue;
            }
            let base = p.joined / 160;
            let fa = base + ((a - p.source_ms) / 10) as usize;
            let fb = (base + ((b - p.source_ms) / 10) as usize).min(total_frames);
            if fa < fb {
                f(p, fa, fb);
            }
        }
    }

    /// Joined-timeline frames covering source time `[start_ms, end_ms)`.
    fn frames_of(&self, start_ms: u64, end_ms: u64) -> Vec<(usize, u64)> {
        let mut out = Vec::new();
        self.for_each_part_range(start_ms, end_ms, |p, fa, fb| {
            let base = p.joined / 160;
            out.reserve(fb - fa);
            for f in fa..fb {
                out.push((f, p.source_ms + ((f - base) as u64) * 10));
            }
        });
        out
    }

    pub(crate) fn clear_voice_ms(&self, start_ms: u64, end_ms: u64, voice: usize) -> Option<u64> {
        let mut frame_count = 0usize;
        self.for_each_part_range(start_ms, end_ms, |_, fa, fb| {
            frame_count += fb - fa;
        });
        if (frame_count as u64) < end_ms.saturating_sub(start_ms) / 10 {
            return None;
        }
        let mut clear = 0u64;
        let mut rejected = false;
        self.for_each_part_range(start_ms, end_ms, |_, fa, fb| {
            if rejected {
                return;
            }
            for f in fa..fb {
                let other = (0..SPEAKERS)
                    .filter(|&v| v != voice)
                    .map(|v| self.prob(f, v))
                    .fold(0.0, f32::max);
                if other >= 0.4 {
                    rejected = true;
                    return;
                }
                if self.prob(f, voice) >= 0.8 && other <= 0.2 {
                    clear += 10;
                }
            }
        });
        (!rejected).then_some(clear)
    }

    /// Active speech of each voice over source time `[start_ms, end_ms)`, in ms.
    pub fn cover(&self, start_ms: u64, end_ms: u64) -> [u64; SPEAKERS] {
        let mut out = [0u64; SPEAKERS];
        self.for_each_part_range(start_ms, end_ms, |_, fa, fb| {
            for f in fa..fb {
                for (v, o) in out.iter_mut().enumerate() {
                    if self.prob(f, v) > ACTIVE {
                        *o += 10;
                    }
                }
            }
        });
        out
    }

    /// The most active voice of each 10 ms frame in `[start_ms, end_ms)` (None where nobody is).
    pub fn turns(&self, start_ms: u64, end_ms: u64) -> Vec<(u64, Option<usize>)> {
        self.frames_of(start_ms, end_ms)
            .into_iter()
            .map(|(f, ms)| {
                let (v, p) = (0..SPEAKERS)
                    .map(|v| (v, self.prob(f, v)))
                    .fold((0, 0.0), |a, b| if b.1 > a.1 { b } else { a });
                (ms, (p > ACTIVE).then_some(v))
            })
            .collect()
    }

    /// Active speech of each voice over the whole track, in ms.
    pub fn sizes(&self) -> [u64; SPEAKERS] {
        let mut out = [0u64; SPEAKERS];
        for f in 0..self.frames() {
            for (v, o) in out.iter_mut().enumerate() {
                if self.prob(f, v) > ACTIVE {
                    *o += 10;
                }
            }
        }
        out
    }

    /// Active seconds of each voice (diagnostics).
    pub fn active_secs(&self) -> [f32; SPEAKERS] {
        let mut out = [0f32; SPEAKERS];
        for f in 0..self.frames() {
            for (v, o) in out.iter_mut().enumerate() {
                if self.prob(f, v) > ACTIVE {
                    *o += 0.01;
                }
            }
        }
        out
    }

    /// Voices with any speech on this track.
    pub fn voices(&self) -> usize {
        (0..SPEAKERS)
            .filter(|&v| (0..self.frames()).any(|f| self.prob(f, v) > ACTIVE))
            .count()
    }
}

/// One track's stream: joined audio -> features -> model steps.
struct TrackStream {
    mel: StreamingMel,
    /// Features from mel frame `feats_start` on.
    feats: Vec<f32>,
    feats_start: usize,
    /// Encoder frames already scored.
    done: usize,
    cache: SpeakerCache,
    voices: TrackVoices,
    joined: usize,
    /// Source end of the last segment.
    last_end_ms: Option<u64>,
    max_gap_ms: u64,
    gap_piece: usize,
    steps: u64,
}

impl TrackStream {
    fn new() -> Self {
        Self {
            mel: StreamingMel::new(),
            feats: Vec::new(),
            feats_start: 0,
            done: 0,
            cache: SpeakerCache::offline(),
            voices: TrackVoices::default(),
            joined: 0,
            last_end_ms: None,
            max_gap_ms: max_gap_ms(),
            gap_piece: GAP_PIECE,
            steps: 0,
        }
    }

    fn push(
        &mut self,
        model: &mut dyn NemoModel,
        start_ms: u64,
        samples: &[f32],
    ) -> Result<(), Error> {
        const ZERO_CHUNK: [f32; 4096] = [0.0; 4096];
        if let Some(last) = self.last_end_ms {
            let pause_ms = start_ms.saturating_sub(last).min(self.max_gap_ms);
            let gap = ((pause_ms * 16) as usize).max(MIN_GAP);
            let mut left = gap;
            while left > 0 {
                let mut piece = left.min(self.gap_piece);
                left -= piece;
                while piece > 0 {
                    let n = piece.min(ZERO_CHUNK.len());
                    self.mel.push(&ZERO_CHUNK[..n], &mut self.feats);
                    self.joined += n;
                    piece -= n;
                }
                self.step_ready(model)?;
            }
        }
        self.last_end_ms = Some(start_ms + samples.len() as u64 / 16);
        self.voices.push_part(Part {
            joined: self.joined,
            source_ms: start_ms,
            samples: samples.len(),
        });
        self.mel.push(samples, &mut self.feats);
        self.joined += samples.len();
        self.step_ready(model)
    }

    /// Every full step the features so far allow; a step only reads up to
    /// its look-ahead, so when it runs never changes what it hears.
    fn step_ready(&mut self, model: &mut dyn NemoModel) -> Result<(), Error> {
        while self.mel.frames() >= (self.done + CHUNK + RIGHT) * SUB {
            self.step(model, self.done + CHUNK, self.done + CHUNK + RIGHT, None)?;
        }
        Ok(())
    }

    fn finish(&mut self, model: &mut dyn NemoModel) -> Result<(), Error> {
        let valid = self.mel.finish(&mut self.feats);
        let total = self.mel.frames();
        let n_emb = total.div_ceil(SUB);
        while self.done < n_emb {
            let end = (self.done + CHUNK).min(n_emb);
            let hi = (end + RIGHT).min(n_emb);
            self.step(model, end, hi, Some(valid))?;
        }
        Ok(())
    }

    /// Scores encoder frames `[done, end)` with look-ahead up to `hi`.
    fn step(
        &mut self,
        model: &mut dyn NemoModel,
        end: usize,
        hi: usize,
        valid: Option<usize>,
    ) -> Result<(), Error> {
        let start = self.done;
        let first = start * SUB - self.feats_start;
        let total = self.feats_start + self.feats.len() / N_MELS;
        let last = (hi * SUB).min(total) - self.feats_start;
        let piece = &self.feats[first * N_MELS..last * N_MELS];
        let n_cached = self.cache.frames();
        let n_emb = (last - first).div_ceil(SUB);
        let mut mask = vec![1i64; n_cached + n_emb];
        if let Some(valid) = valid {
            for e in 0..n_emb {
                // a stacked frame is padding when its first spectrogram frame is
                if (start + e) * SUB >= valid {
                    mask[n_cached + e] = 0;
                }
            }
        }
        let out = {
            let cached = self.cache.embeds();
            model.step(piece, cached, &mask)?
        };
        self.steps += 1;
        let n_chunk = end - start;
        self.cache
            .update(&out.chunk_embeds, &out.logits, &out.silence, n_chunk, &mask);
        let from = n_cached * SUB * SPEAKERS;
        let frames_here = (n_chunk * SUB).min(total.saturating_sub(start * SUB));
        for &l in &out.logits[from..from + frames_here * SPEAKERS] {
            let p = 1.0 / (1.0 + (-l).exp());
            self.voices.probs.push((p * 255.0).round() as u8);
        }
        self.done = end;
        // features before the next chunk are no longer needed
        let keep = self.done * SUB;
        if keep > self.feats_start {
            let cut = (keep - self.feats_start).min(self.feats.len() / N_MELS);
            self.feats.drain(..cut * N_MELS);
            self.feats_start += cut;
        }
        Ok(())
    }
}

enum Msg {
    Push(Track, u64, Vec<f32>),
    Barrier(mpsc::Sender<()>),
    Finish {
        reply: mpsc::Sender<Result<[TrackVoices; 2], String>>,
        low_priority: bool,
    },
}

/// When Nemotron hears the meeting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schedule {
    /// As the meeting records, one 30 s step at a time, so its voices are
    /// ready the moment the meeting stops (the harness and tests).
    Live,
    /// As the meeting records when the machine has spare capacity, otherwise
    /// only the deferred speech waits for Stop: in-memory stream state is
    /// kept per track and only deferred segments touch the spool.
    CatchUp,
    /// Once, after Stop, at low priority. Recording costs what it did without
    /// Nemotron: speech is only written to a temporary file until then.
    AfterStop,
}

/// The machine facts that decide whether catch-up is safe by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Machine {
    pub logical_cores: usize,
    pub on_battery: bool,
    pub low_power: bool,
}

/// Fewer cores than this leave too little headroom for model steps during a
/// call, so Nemotron waits for Stop unless the user overrides the schedule.
pub const CATCH_UP_MIN_CORES: usize = 6;
const CATCH_UP_LOAD_SHARE: f64 = 0.85;

#[cfg(target_os = "macos")]
fn power_state() -> (bool, bool) {
    let Ok(output) = std::process::Command::new("pmset").arg("-g").output() else {
        return (false, false);
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let on_battery = text.contains("Battery Power");
    let low_power = text.lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next() == Some("lowpowermode") && fields.next() == Some("1")
    });
    (on_battery, low_power)
}

#[cfg(target_os = "linux")]
fn power_state() -> (bool, bool) {
    let on_battery = std::fs::read_dir("/sys/class/power_supply")
        .map(|entries| {
            entries.flatten().any(|entry| {
                let path = entry.path();
                let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
                let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
                kind.trim() == "Battery" && status.trim() == "Discharging"
            })
        })
        .unwrap_or(false);
    (on_battery, false)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn power_state() -> (bool, bool) {
    // Unknown platform power state keeps the safe after-Stop default.
    (true, false)
}

impl Machine {
    pub fn this() -> Self {
        let logical_cores =
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let (on_battery, low_power) = power_state();
        Self {
            logical_cores,
            on_battery,
            low_power,
        }
    }
}

#[cfg(unix)]
fn load_average() -> Option<f64> {
    let mut load = 0f64;
    // SAFETY: `getloadavg` writes at most one f64 into the provided pointer.
    let count = unsafe { libc::getloadavg(&mut load, 1) };
    (count == 1).then_some(load)
}

#[cfg(not(unix))]
fn load_average() -> Option<f64> {
    None
}

fn pace_disabled() -> bool {
    std::env::var("CAP_DIARIZE_NEMO_PACE").is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "off" | "none" | "live"
        )
    })
}

fn load_gate() -> Box<dyn FnMut() -> bool + Send> {
    if pace_disabled() {
        return Box::new(|| true);
    }
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get) as f64;
    let limit = (cores * CATCH_UP_LOAD_SHARE).max(1.0);
    let mut allowed = true;
    let mut checked: Option<Instant> = None;
    Box::new(move || {
        if let Some(at) = checked
            && at.elapsed() < Duration::from_secs(1)
        {
            return allowed;
        }
        allowed = load_average().is_none_or(|load| load <= limit);
        checked = Some(Instant::now());
        allowed
    })
}

impl Schedule {
    pub fn for_machine(machine: Machine) -> Self {
        if machine.logical_cores >= CATCH_UP_MIN_CORES && !machine.on_battery && !machine.low_power
        {
            Self::CatchUp
        } else {
            Self::AfterStop
        }
    }

    /// Catch-up on mains-powered machines with spare cores; after Stop on
    /// low-core, battery or low-power machines. `CAP_DIARIZE_NEMO_SCHEDULE`
    /// forces `live`, `catch-up` or `after-stop`.
    pub fn for_this_machine() -> Self {
        if let Ok(value) = std::env::var("CAP_DIARIZE_NEMO_SCHEDULE") {
            match value.trim().to_ascii_lowercase().as_str() {
                "live" => return Self::Live,
                "catch-up" | "catchup" | "adaptive" => return Self::CatchUp,
                "after-stop" | "afterstop" => return Self::AfterStop,
                _ => {}
            }
        }
        Self::for_machine(Machine::this())
    }
}

#[derive(Default)]
struct Meters {
    live_steps: AtomicU64,
    stop_steps: AtomicU64,
    live_segments: AtomicU64,
    deferred_segments: AtomicU64,
    deferred_samples: AtomicU64,
    spooled_segments: AtomicU64,
    spool_files: AtomicU64,
    pending_deferred_samples: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunnerStats {
    pub live_steps: u64,
    pub stop_steps: u64,
    pub live_segments: u64,
    pub deferred_segments: u64,
    pub deferred_samples: u64,
    pub spooled_segments: u64,
    pub spool_files: u64,
    pub pending_deferred_samples: u64,
}

/// The speech of an `AfterStop` meeting, kept on disk until Stop: raw f32
/// samples (exactly what a live run would have heard) and where each segment
/// starts. The file goes when the spool does.
struct Spool {
    path: PathBuf,
    file: Option<BufWriter<std::fs::File>>,
    index: Vec<(Track, u64, usize)>,
    scratch: Vec<u8>,
}

/// A spool this old goes even if its process seems to run (a reused pid):
/// no meeting is silent this long.
const ABANDONED_SPOOL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Removes other processes' spools from `dir` (the file is only removed when
/// the spool drops, so a crash or quit leaves it): those whose process is
/// gone, and any older than `ABANDONED_SPOOL`. `alive` says whether a pid
/// runs, true when it can't tell. Returns how many went.
fn remove_stale_spools(dir: &std::path::Path, own_pid: u32, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(pid) = name
            .strip_prefix("cap-nemotron-")
            .filter(|_| name.ends_with(".f32"))
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let abandoned = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age >= ABANDONED_SPOOL);
        if (abandoned || !alive(pid)) && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Removes the speech files a crash or quit left in the temp folder before
/// their pass ran. The app calls it once at launch with a check of whether
/// a pid runs; returns how many went.
pub fn clear_stale_spools(alive: impl Fn(u32) -> bool) -> usize {
    remove_stale_spools(&std::env::temp_dir(), std::process::id(), alive)
}

/// The meeting's speech sits in the shared temp folder until Stop, so the
/// name can't be guessed from the process id alone.
fn spool_name(pid: u32, n: u64) -> String {
    use std::hash::BuildHasher;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let token = std::collections::hash_map::RandomState::new().hash_one((pid, n, nanos));
    format!("cap-nemotron-{pid}-{n}-{token:016x}.f32")
}

/// Opens a new spool only its owner can read, and only when nothing is at
/// the path yet: a file or link someone else left there is never written.
fn open_private(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl Spool {
    fn create() -> Result<Self, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir();
        if n == 0 {
            remove_stale_spools(&dir, std::process::id(), |_| true);
        }
        let mut attempt = 0;
        let (path, file) = loop {
            let path = dir.join(spool_name(std::process::id(), n));
            match open_private(&path) {
                Ok(file) => break (path, file),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < 8 => {
                    attempt += 1
                }
                Err(e) => {
                    return Err(format!(
                        "could not keep the meeting's speech for Nemotron: {e}"
                    ));
                }
            }
        };
        Ok(Self {
            path,
            file: Some(BufWriter::with_capacity(1 << 20, file)),
            index: Vec::new(),
            scratch: Vec::new(),
        })
    }

    fn write(&mut self, track: Track, start_ms: u64, samples: &[f32]) -> Result<(), String> {
        self.scratch.clear();
        self.scratch.reserve(samples.len() * 4);
        for &sample in samples {
            self.scratch.extend_from_slice(&sample.to_le_bytes());
        }
        let file = self.file.as_mut().ok_or("the speech file is closed")?;
        file.write_all(&self.scratch)
            .map_err(|e| format!("could not keep the meeting's speech for Nemotron: {e}"))?;
        self.index.push((track, start_ms, samples.len()));
        Ok(())
    }

    /// Every segment, in the order it was pushed.
    fn replay(
        &mut self,
        mut each: impl FnMut(Track, u64, &[f32]) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(mut file) = self.file.take() {
            file.flush()
                .map_err(|e| format!("could not keep the meeting's speech for Nemotron: {e}"))?;
        }
        let mut file = std::io::BufReader::with_capacity(
            1 << 20,
            std::fs::File::open(&self.path)
                .map_err(|e| format!("could not read the meeting's speech back: {e}"))?,
        );
        let mut bytes = Vec::new();
        let mut samples = Vec::new();
        for &(track, start_ms, n) in &self.index {
            bytes.resize(n * 4, 0);
            file.read_exact(&mut bytes)
                .map_err(|e| format!("could not read the meeting's speech back: {e}"))?;
            samples.clear();
            samples.extend(
                bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .copied()
                    .map(f32::from_le_bytes),
            );
            each(track, start_ms, &samples)?;
        }
        Ok(())
    }
}

impl Drop for Spool {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
}

fn run_push(
    streams: &mut [TrackStream; 2],
    model: &mut dyn NemoModel,
    track: Track,
    start_ms: u64,
    samples: &[f32],
) -> Result<u64, String> {
    let slot = track_slot(track);
    let before = streams[slot].steps;
    streams[slot]
        .push(model, start_ms, samples)
        .map_err(|e| e.to_string())?;
    Ok(streams[slot].steps - before)
}

/// Runs the model on its own thread so recording never waits for a step.
pub struct NemoRunner {
    tx: Option<mpsc::Sender<Msg>>,
    worker: Option<JoinHandle<()>>,
    schedule: Schedule,
    spool_path: Option<PathBuf>,
    meters: Arc<Meters>,
}

impl NemoRunner {
    pub fn start(model: Box<dyn NemoModel>) -> Self {
        Self::start_with(model, Schedule::Live, || {})
    }

    /// `lower_priority` runs on the model's thread before an `AfterStop`
    /// pass, which then never competes with the app.
    pub fn start_with(model: Box<dyn NemoModel>, schedule: Schedule, lower_priority: fn()) -> Self {
        let gate = match schedule {
            Schedule::CatchUp if cfg!(test) => None,
            Schedule::CatchUp => Some(load_gate()),
            Schedule::Live | Schedule::AfterStop => None,
        };
        Self::start_with_gate(model, schedule, lower_priority, gate)
    }

    pub fn start_with_gate(
        mut model: Box<dyn NemoModel>,
        schedule: Schedule,
        lower_priority: fn(),
        mut gate: Option<Box<dyn FnMut() -> bool + Send>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Msg>();
        let (mut spool, mut failed) = match schedule {
            Schedule::AfterStop => match Spool::create() {
                Ok(s) => (Some(s), None),
                Err(e) => (None, Some(e)),
            },
            Schedule::Live | Schedule::CatchUp => (None, None),
        };
        let spool_path = spool.as_ref().map(|s: &Spool| s.path.clone());
        let meters = Arc::new(Meters::default());
        let worker_meters = Arc::clone(&meters);
        let worker = std::thread::Builder::new()
            .name("cap-diarize-nemotron".into())
            .spawn(move || {
                let mut streams = [TrackStream::new(), TrackStream::new()];
                if spool.is_some() {
                    worker_meters.spool_files.fetch_add(1, Ordering::Relaxed);
                }
                for msg in rx {
                    match msg {
                        Msg::Push(track, start_ms, samples) => {
                            if failed.is_some() {
                                continue;
                            }
                            match schedule {
                                Schedule::AfterStop => {
                                    if let Some(spool) = spool.as_mut() {
                                        match spool.write(track, start_ms, &samples) {
                                            Ok(()) => {
                                                worker_meters
                                                    .deferred_segments
                                                    .fetch_add(1, Ordering::Relaxed);
                                                worker_meters.deferred_samples.fetch_add(
                                                    samples.len() as u64,
                                                    Ordering::Relaxed,
                                                );
                                                worker_meters
                                                    .spooled_segments
                                                    .fetch_add(1, Ordering::Relaxed);
                                                worker_meters.pending_deferred_samples.fetch_add(
                                                    samples.len() as u64,
                                                    Ordering::Relaxed,
                                                );
                                            }
                                            Err(e) => failed = Some(e),
                                        }
                                    } else {
                                        failed = Some("the speech file is closed".into());
                                    }
                                }
                                Schedule::Live => {
                                    match run_push(
                                        &mut streams,
                                        model.as_mut(),
                                        track,
                                        start_ms,
                                        &samples,
                                    ) {
                                        Ok(steps) => {
                                            worker_meters
                                                .live_steps
                                                .fetch_add(steps, Ordering::Relaxed);
                                            worker_meters
                                                .live_segments
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                        Err(e) => failed = Some(e),
                                    }
                                }
                                Schedule::CatchUp => {
                                    let allow = match gate.as_mut() {
                                        Some(gate) => gate(),
                                        None => true,
                                    };
                                    if allow {
                                        if spool.as_ref().is_some_and(|s| !s.index.is_empty())
                                            && let Some(mut pending) = spool.take()
                                        {
                                            let mut steps = 0u64;
                                            let result = pending.replay(|t, at, samples| {
                                                worker_meters.pending_deferred_samples.fetch_sub(
                                                    samples.len() as u64,
                                                    Ordering::Relaxed,
                                                );
                                                steps += run_push(
                                                    &mut streams,
                                                    model.as_mut(),
                                                    t,
                                                    at,
                                                    samples,
                                                )?;
                                                Ok(())
                                            });
                                            drop(pending);
                                            worker_meters
                                                .pending_deferred_samples
                                                .store(0, Ordering::Relaxed);
                                            match result {
                                                Ok(()) => {
                                                    worker_meters
                                                        .live_steps
                                                        .fetch_add(steps, Ordering::Relaxed);
                                                }
                                                Err(e) => {
                                                    failed = Some(e);
                                                    continue;
                                                }
                                            }
                                        }
                                        match run_push(
                                            &mut streams,
                                            model.as_mut(),
                                            track,
                                            start_ms,
                                            &samples,
                                        ) {
                                            Ok(steps) => {
                                                worker_meters
                                                    .live_steps
                                                    .fetch_add(steps, Ordering::Relaxed);
                                                worker_meters
                                                    .live_segments
                                                    .fetch_add(1, Ordering::Relaxed);
                                            }
                                            Err(e) => failed = Some(e),
                                        }
                                    } else {
                                        if spool.is_none() {
                                            match Spool::create() {
                                                Ok(created) => {
                                                    worker_meters
                                                        .spool_files
                                                        .fetch_add(1, Ordering::Relaxed);
                                                    spool = Some(created);
                                                }
                                                Err(e) => {
                                                    failed = Some(e);
                                                    continue;
                                                }
                                            }
                                        }
                                        let result = match spool.as_mut() {
                                            Some(spool) => spool.write(track, start_ms, &samples),
                                            None => Err("the speech file is closed".into()),
                                        };
                                        match result {
                                            Ok(()) => {
                                                worker_meters
                                                    .deferred_segments
                                                    .fetch_add(1, Ordering::Relaxed);
                                                worker_meters.deferred_samples.fetch_add(
                                                    samples.len() as u64,
                                                    Ordering::Relaxed,
                                                );
                                                worker_meters
                                                    .spooled_segments
                                                    .fetch_add(1, Ordering::Relaxed);
                                                worker_meters.pending_deferred_samples.fetch_add(
                                                    samples.len() as u64,
                                                    Ordering::Relaxed,
                                                );
                                            }
                                            Err(e) => failed = Some(e),
                                        }
                                    }
                                }
                            }
                        }
                        Msg::Barrier(reply) => {
                            let _ = reply.send(());
                        }
                        Msg::Finish {
                            reply,
                            low_priority,
                        } => {
                            let before = streams.iter().map(|s| s.steps).sum::<u64>();
                            if failed.is_none() {
                                if (schedule == Schedule::AfterStop || low_priority)
                                    && spool.is_some()
                                {
                                    lower_priority();
                                }
                                if spool.as_ref().is_some_and(|s| !s.index.is_empty())
                                    && let Some(mut pending) = spool.take()
                                {
                                    let result = pending.replay(|track, start_ms, samples| {
                                        worker_meters
                                            .pending_deferred_samples
                                            .fetch_sub(samples.len() as u64, Ordering::Relaxed);
                                        run_push(
                                            &mut streams,
                                            model.as_mut(),
                                            track,
                                            start_ms,
                                            samples,
                                        )?;
                                        Ok(())
                                    });
                                    drop(pending);
                                    worker_meters
                                        .pending_deferred_samples
                                        .store(0, Ordering::Relaxed);
                                    if let Err(e) = result {
                                        failed = Some(e);
                                    }
                                }
                                drop(spool.take());
                                if failed.is_none() {
                                    for s in streams.iter_mut().filter(|s| s.joined > 0) {
                                        if let Err(e) = s.finish(model.as_mut()) {
                                            failed = Some(e.to_string());
                                            break;
                                        }
                                    }
                                }
                            } else {
                                drop(spool.take());
                            }
                            let after = streams.iter().map(|s| s.steps).sum::<u64>();
                            worker_meters
                                .stop_steps
                                .fetch_add(after.saturating_sub(before), Ordering::Relaxed);
                            let out = match failed.take() {
                                Some(e) => Err(e),
                                None => {
                                    let [a, b] = std::mem::replace(
                                        &mut streams,
                                        [TrackStream::new(), TrackStream::new()],
                                    );
                                    Ok([a.voices, b.voices])
                                }
                            };
                            // the model goes before the answer, so what it held
                            // is free once the caller hears back
                            drop(model);
                            let _ = reply.send(out);
                            return;
                        }
                    }
                }
            })
            .ok();
        Self {
            tx: worker.as_ref().map(|_| tx),
            worker,
            schedule,
            spool_path,
            meters,
        }
    }

    pub fn schedule(&self) -> Schedule {
        self.schedule
    }

    pub fn stats(&self) -> RunnerStats {
        RunnerStats {
            live_steps: self.meters.live_steps.load(Ordering::Relaxed),
            stop_steps: self.meters.stop_steps.load(Ordering::Relaxed),
            live_segments: self.meters.live_segments.load(Ordering::Relaxed),
            deferred_segments: self.meters.deferred_segments.load(Ordering::Relaxed),
            deferred_samples: self.meters.deferred_samples.load(Ordering::Relaxed),
            spooled_segments: self.meters.spooled_segments.load(Ordering::Relaxed),
            spool_files: self.meters.spool_files.load(Ordering::Relaxed),
            pending_deferred_samples: self.meters.pending_deferred_samples.load(Ordering::Relaxed),
        }
    }

    pub fn pending_deferred_samples(&self) -> u64 {
        self.meters.pending_deferred_samples.load(Ordering::Relaxed)
    }

    /// Where an `AfterStop` runner keeps the speech until Stop.
    pub fn spool_path(&self) -> Option<&std::path::Path> {
        self.spool_path.as_deref()
    }

    pub fn push(&self, track: Track, start_ms: u64, samples: &[f32]) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(Msg::Push(track, start_ms, samples.to_vec()));
        }
    }

    /// Waits until the worker has handled every push sent before this call.
    pub fn wait_idle(&self) {
        if let Some(tx) = &self.tx {
            let (reply, rx) = mpsc::channel();
            if tx.send(Msg::Barrier(reply)).is_ok() {
                let _ = rx.recv();
            }
        }
    }

    /// Finishes both tracks without waiting: the voices arrive on the
    /// returned channel (an `AfterStop` runner hears the whole meeting first).
    pub fn finish_later(mut self) -> mpsc::Receiver<Result<[TrackVoices; 2], String>> {
        let (reply, rx) = mpsc::channel();
        match self.tx.take() {
            Some(tx) => {
                let message = Msg::Finish {
                    reply,
                    low_priority: true,
                };
                if let Err(mpsc::SendError(Msg::Finish { reply, .. })) = tx.send(message) {
                    let _ = reply.send(Err("the model thread stopped".into()));
                }
            }
            None => {
                let _ = reply.send(Err("the model thread did not start".into()));
            }
        }
        // the thread ends by itself once it has answered
        drop(self.worker.take());
        rx
    }

    /// Finishes both tracks; an error when the model failed at any point.
    pub fn finish(self) -> Result<[TrackVoices; 2], String> {
        self.finish_with_stats().0
    }

    pub fn finish_with_stats(mut self) -> (Result<[TrackVoices; 2], String>, RunnerStats) {
        let Some(tx) = self.tx.take() else {
            return (
                Err("the model thread did not start".into()),
                RunnerStats::default(),
            );
        };
        let (reply, rx) = mpsc::channel();
        if tx
            .send(Msg::Finish {
                reply,
                low_priority: false,
            })
            .is_err()
        {
            return (
                Err("the model thread stopped".into()),
                RunnerStats::default(),
            );
        }
        let out = rx
            .recv()
            .unwrap_or_else(|_| Err("the model thread stopped".into()));
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
        (out, self.stats())
    }
}

pub fn track_slot(track: Track) -> usize {
    match track {
        Track::Mic => 0,
        Track::System => 1,
    }
}

#[cfg(test)]
mod tests;
