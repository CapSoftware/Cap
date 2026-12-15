#[cfg(feature = "onnx")]
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[cfg(feature = "onnx")]
use ort::session::{Session, builder::GraphOptimizationLevel};
#[cfg(feature = "onnx")]
use ort::value::TensorRef;

use crate::Error;
use crate::Track;
use crate::fbank::Window;
#[cfg(feature = "onnx")]
use crate::fbank::{FRAME_SHIFT, Fbank, NUM_BINS, StreamingFrames, mean_center};

/// Turns a stretch of 16 kHz mono speech into a speaker embedding. Returned
/// vectors are L2-normalised so a dot product is the cosine similarity.
pub trait Embed: Send {
    fn dim(&self) -> usize;
    /// Identifies the model, so voice profiles made with another model are
    /// never compared with this one.
    fn model_id(&self) -> &str;
    fn embed(&mut self, windows: &[&[f32]]) -> Result<Vec<Vec<f32>>, Error>;

    /// Embeds `windows` (sample ranges into one segment) without requiring
    /// their features to be computed again for every window. The default
    /// preserves the per-window behaviour for scripted and test embedders.
    fn submit_windows(
        &mut self,
        _track: Track,
        _key: u64,
        samples: &[f32],
        windows: &[(usize, usize)],
    ) -> Result<EmbedTask, Error> {
        let slices: Vec<&[f32]> = windows.iter().map(|&(a, b)| &samples[a..b]).collect();
        let started = Instant::now();
        let embeddings = self.embed(&slices)?;
        Ok(EmbedTask::ready(embeddings, started.elapsed()))
    }
}

/// A submitted embedding batch that may still be running on worker threads.
pub struct EmbedTask {
    inner: Task,
}

enum Task {
    Ready {
        result: Result<Vec<Vec<f32>>, Error>,
        elapsed: Duration,
    },
    Pending {
        rx: mpsc::Receiver<WindowResult>,
        count: usize,
        started: Instant,
    },
    Thread {
        handle: std::thread::JoinHandle<(Result<Vec<Vec<f32>>, Error>, Duration)>,
    },
}

struct WindowResult {
    index: usize,
    result: Result<Vec<f32>, Error>,
    finished: Instant,
}

impl EmbedTask {
    pub fn ready(embeddings: Vec<Vec<f32>>, elapsed: Duration) -> Self {
        Self {
            inner: Task::Ready {
                result: Ok(embeddings),
                elapsed,
            },
        }
    }

    pub fn failed(error: Error) -> Self {
        Self {
            inner: Task::Ready {
                result: Err(error),
                elapsed: Duration::ZERO,
            },
        }
    }

    pub fn spawn(work: impl FnOnce() -> Result<Vec<Vec<f32>>, Error> + Send + 'static) -> Self {
        let handle = std::thread::spawn(move || {
            let started = Instant::now();
            let result = work();
            let elapsed = started.elapsed();
            (result, elapsed)
        });
        Self {
            inner: Task::Thread { handle },
        }
    }

    pub fn wait(self) -> Result<(Vec<Vec<f32>>, Duration), Error> {
        match self.inner {
            Task::Ready { result, elapsed } => Ok((result?, elapsed)),
            Task::Pending { rx, count, started } => {
                let mut slots: Vec<Option<Result<Vec<f32>, Error>>> =
                    (0..count).map(|_| None).collect();
                let mut finished = started;
                for _ in 0..count {
                    let msg = rx
                        .recv()
                        .map_err(|_| Error::Model("speaker embedding worker stopped".into()))?;
                    if msg.finished > finished {
                        finished = msg.finished;
                    }
                    if let Some(slot) = slots.get_mut(msg.index) {
                        *slot = Some(msg.result);
                    }
                }
                let mut embeddings = Vec::with_capacity(count);
                for slot in slots {
                    let result = slot.ok_or_else(|| {
                        Error::Model("speaker embedding worker returned too few windows".into())
                    })?;
                    embeddings.push(result?);
                }
                Ok((embeddings, finished.saturating_duration_since(started)))
            }
            Task::Thread { handle } => {
                let (result, elapsed) = handle
                    .join()
                    .map_err(|_| Error::Model("speaker embedding task panicked".into()))?;
                Ok((result?, elapsed))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub input: String,
    pub output: String,
    pub dim: usize,
    pub sample_scale: f32,
    pub mean_normalize: bool,
    pub window: Window,
}

#[cfg(feature = "onnx")]
struct WorkerJob {
    index: usize,
    frames: usize,
    feats: Vec<f32>,
    reply: mpsc::Sender<WindowResult>,
}

#[cfg(feature = "onnx")]
struct Worker {
    tx: Option<mpsc::Sender<WorkerJob>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "onnx")]
impl Drop for Worker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(feature = "onnx")]
#[derive(Default)]
struct FrameCache {
    id: Option<(Track, u64)>,
    frames: Option<StreamingFrames>,
}

#[cfg(feature = "onnx")]
pub struct OnnxEmbedder {
    info: ModelInfo,
    scratch: Fbank,
    caches: [FrameCache; 2],
    workers: Vec<Worker>,
}

#[cfg(feature = "onnx")]
impl OnnxEmbedder {
    /// Loads a filterbank-input speaker model. The ONNX Runtime library must
    /// already be initialised by the caller.
    ///
    /// `optimize` must stay off for the CAM++ family: ONNX Runtime 1.24 folds
    /// its graph for the export's example length, after which every shorter
    /// input embeds to noise (cosine ~0 against the unoptimised graph).
    pub fn load(path: &Path, threads: usize, optimize: bool) -> Result<Self, Error> {
        Self::load_with_workers(path, threads, 1, optimize)
    }

    /// Loads `workers` independent sessions (one per embedding worker), each
    /// using `threads` intra-op threads. Keep `workers * threads` within the
    /// machine's cores; windows of one batch are spread across workers.
    pub fn load_with_workers(
        path: &Path,
        threads: usize,
        workers: usize,
        optimize: bool,
    ) -> Result<Self, Error> {
        let workers = workers.max(1);
        let level = if optimize {
            GraphOptimizationLevel::Level3
        } else {
            GraphOptimizationLevel::Disable
        };
        let open = || -> Result<Session, Error> {
            Session::builder()
                .map_err(Error::runtime)?
                .with_optimization_level(level)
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
                .map_err(Error::runtime)
        };
        let loaded: Vec<Result<(Session, Option<ModelInfo>), Error>> =
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..workers)
                    .map(|i| {
                        let open = &open;
                        scope.spawn(move || -> Result<(Session, Option<ModelInfo>), Error> {
                            let session = open()?;
                            let info = if i == 0 {
                                Some(model_info(&session, path)?)
                            } else {
                                None
                            };
                            Ok((session, info))
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|handle| {
                        handle.join().unwrap_or_else(|_| {
                            Err(Error::Model("speaker model load panicked".into()))
                        })
                    })
                    .collect()
            });
        let mut sessions = Vec::with_capacity(workers);
        let mut info = None;
        for result in loaded {
            let (session, session_info) = result?;
            if session_info.is_some() {
                info = session_info;
            }
            sessions.push(session);
        }
        let info = info.ok_or_else(|| Error::Model("no speaker session".into()))?;
        let mut handles = Vec::with_capacity(workers);
        for session in sessions {
            let (tx, rx) = mpsc::channel::<WorkerJob>();
            let worker_info = info.clone();
            let handle = std::thread::Builder::new()
                .name("cap-speaker-embed".into())
                .spawn(move || worker_loop(session, worker_info, rx))
                .map_err(|error| Error::Runtime(error.to_string()))?;
            handles.push(Worker {
                tx: Some(tx),
                handle: Some(handle),
            });
        }
        Ok(Self {
            scratch: Fbank::new(info.window),
            info,
            caches: [FrameCache::default(), FrameCache::default()],
            workers: handles,
        })
    }

    pub fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn dispatch(
        &mut self,
        features: Vec<(usize, Vec<f32>)>,
        started: Instant,
    ) -> Result<EmbedTask, Error> {
        let count = features.len();
        if count == 0 {
            return Ok(EmbedTask::ready(Vec::new(), started.elapsed()));
        }
        let (tx, rx) = mpsc::channel::<WindowResult>();
        let workers = self.workers.len();
        for (index, (frames, feats)) in features.into_iter().enumerate() {
            let worker = &self.workers[index % workers];
            let sender = worker
                .tx
                .as_ref()
                .ok_or_else(|| Error::Model("speaker embedding worker stopped".into()))?;
            sender
                .send(WorkerJob {
                    index,
                    frames,
                    feats,
                    reply: tx.clone(),
                })
                .map_err(|_| Error::Model("speaker embedding worker stopped".into()))?;
        }
        drop(tx);
        Ok(EmbedTask::pending(rx, count, started))
    }

    fn direct_features(&mut self, window: &[f32]) -> Result<(usize, Vec<f32>), Error> {
        let frames = Fbank::frames(window.len());
        if frames == 0 {
            return Err(Error::TooShort);
        }
        let mut feats = Vec::with_capacity(frames * NUM_BINS);
        self.scratch.compute(
            window,
            self.info.sample_scale,
            self.info.mean_normalize,
            &mut feats,
        );
        Ok((frames, feats))
    }
}

#[cfg(feature = "onnx")]
impl EmbedTask {
    fn pending(rx: mpsc::Receiver<WindowResult>, count: usize, started: Instant) -> Self {
        Self {
            inner: Task::Pending { rx, count, started },
        }
    }
}

#[cfg(feature = "onnx")]
fn worker_loop(mut session: Session, info: ModelInfo, rx: mpsc::Receiver<WorkerJob>) {
    while let Ok(job) = rx.recv() {
        let result = run_session(&mut session, &info, &job.feats, job.frames);
        let _ = job.reply.send(WindowResult {
            index: job.index,
            result,
            finished: Instant::now(),
        });
    }
}

#[cfg(feature = "onnx")]
fn run_session(
    session: &mut Session,
    info: &ModelInfo,
    feats: &[f32],
    frames: usize,
) -> Result<Vec<f32>, Error> {
    let input =
        TensorRef::from_array_view(([1, frames, NUM_BINS], feats)).map_err(Error::runtime)?;
    let outputs = session
        .run(ort::inputs![info.input.as_str() => input])
        .map_err(Error::runtime)?;
    let (_, data) = outputs[info.output.as_str()]
        .try_extract_tensor::<f32>()
        .map_err(Error::runtime)?;
    if data.len() != info.dim {
        return Err(Error::Model(format!(
            "expected {} values, got {}",
            info.dim,
            data.len()
        )));
    }
    Ok(normalized(data))
}

#[cfg(feature = "onnx")]
impl Embed for OnnxEmbedder {
    fn dim(&self) -> usize {
        self.info.dim
    }

    fn model_id(&self) -> &str {
        &self.info.id
    }

    fn embed(&mut self, windows: &[&[f32]]) -> Result<Vec<Vec<f32>>, Error> {
        let started = Instant::now();
        let mut features = Vec::with_capacity(windows.len());
        for &window in windows {
            features.push(self.direct_features(window)?);
        }
        self.dispatch(features, started)?
            .wait()
            .map(|(embeddings, _)| embeddings)
    }

    fn submit_windows(
        &mut self,
        track: Track,
        key: u64,
        samples: &[f32],
        windows: &[(usize, usize)],
    ) -> Result<EmbedTask, Error> {
        let started = Instant::now();
        if windows.is_empty() {
            return Ok(EmbedTask::ready(Vec::new(), started.elapsed()));
        }
        let slot = match track {
            Track::Mic => 0,
            Track::System => 1,
        };
        let cache = &mut self.caches[slot];
        if cache.id != Some((track, key)) {
            cache.id = Some((track, key));
            cache.frames = Some(StreamingFrames::new(
                self.info.window,
                self.info.sample_scale,
            ));
        }
        let max_end = windows.iter().map(|&(_, b)| b).max().unwrap_or(0);
        if let Some(frames) = cache.frames.as_mut() {
            frames.extend(&samples[..max_end.min(samples.len())]);
        }
        let mut features = Vec::with_capacity(windows.len());
        for &(a, b) in windows {
            if a > b || b > samples.len() {
                return Err(Error::Model("speaker window outside segment".into()));
            }
            let frames = Fbank::frames(b - a);
            if frames == 0 {
                return Err(Error::TooShort);
            }
            let raw = if a % FRAME_SHIFT == 0 {
                self.caches[slot]
                    .frames
                    .as_ref()
                    .and_then(|frames| frames.raw_window(a, b - a))
            } else {
                None
            };
            let mut feats = Vec::with_capacity(frames * NUM_BINS);
            if let Some(raw) = raw {
                feats.extend_from_slice(raw);
                if self.info.mean_normalize {
                    mean_center(&mut feats);
                }
            } else {
                self.scratch.compute(
                    &samples[a..b],
                    self.info.sample_scale,
                    self.info.mean_normalize,
                    &mut feats,
                );
            }
            features.push((frames, feats));
        }
        self.dispatch(features, started)
    }
}

#[cfg(feature = "onnx")]
fn model_info(session: &Session, path: &Path) -> Result<ModelInfo, Error> {
    let input = session
        .inputs()
        .first()
        .map(|i| i.name().to_string())
        .ok_or_else(|| Error::Model("model has no inputs".into()))?;
    let output = session
        .outputs()
        .first()
        .map(|o| o.name().to_string())
        .ok_or_else(|| Error::Model("model has no outputs".into()))?;
    let meta = session.metadata().map_err(Error::runtime)?;
    let custom = |key: &str| meta.custom(key);
    let dim = custom("output_dim")
        .and_then(|d| d.parse::<usize>().ok())
        .ok_or_else(|| Error::Model("model metadata lacks output_dim".into()))?;
    if custom("sample_rate").is_some_and(|r| r != "16000") {
        return Err(Error::Model("model is not 16 kHz".into()));
    }
    let normalized_samples = custom("normalize_samples").is_none_or(|v| v != "0");
    // Each family's training recipe: one family trains on Hamming windows
    // over samples in 16-bit range, the other on Povey windows over [-1, 1].
    let window = if normalized_samples {
        Window::Povey
    } else {
        Window::Hamming
    };
    let id = custom("url")
        .or_else(|| custom("comment"))
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    Ok(ModelInfo {
        id: format!("{id}#{dim}"),
        input,
        output,
        dim,
        sample_scale: if normalized_samples { 1.0 } else { 32_768.0 },
        mean_normalize: true,
        window,
    })
}

pub fn normalized(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        v.iter().map(|x| x / norm).collect()
    } else {
        v.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_task_returns_windows_in_order() {
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        let task = EmbedTask {
            inner: Task::Pending {
                rx,
                count: 3,
                started,
            },
        };
        std::thread::spawn(move || {
            for index in [2usize, 0, 1] {
                let result = Ok(vec![index as f32; 4]);
                let _ = tx.send(WindowResult {
                    index,
                    result,
                    finished: Instant::now(),
                });
            }
        });
        let (embeddings, _) = task.wait().unwrap();
        assert_eq!(embeddings.len(), 3);
        for (index, embedding) in embeddings.iter().enumerate() {
            assert_eq!(embedding, &vec![index as f32; 4]);
        }
    }

    #[cfg(feature = "onnx")]
    #[test]
    fn parallel_stitched_embeddings_match_per_window_reference() {
        let Some(path) = std::env::var_os("CAP_DIARIZE_TEST_MODEL").map(std::path::PathBuf::from)
        else {
            return;
        };
        let audio: Vec<f32> = (0..16_000 * 4)
            .map(|i| {
                let t = i as f32 / 16_000.0;
                0.3 * (2.0 * std::f32::consts::PI * 180.0 * t).sin()
                    + 0.2 * (2.0 * std::f32::consts::PI * 730.0 * t).sin()
            })
            .collect();
        let mut single = OnnxEmbedder::load(&path, 1, false).expect("single session");
        let mut parallel =
            OnnxEmbedder::load_with_workers(&path, 1, 4, false).expect("parallel sessions");
        let windows = [
            (0usize, 24_000usize),
            (12_000, 36_000),
            (24_000, 48_000),
            (5_000, 29_000),
        ];
        let mut expected = Vec::new();
        for &(a, b) in &windows {
            let slice = &audio[a..b];
            expected.push(single.embed(&[slice]).unwrap().remove(0));
        }
        let (actual, _) = parallel
            .submit_windows(Track::System, 7, &audio, &windows)
            .unwrap()
            .wait()
            .unwrap();
        assert_eq!(actual.len(), expected.len());
        for (index, (got, want)) in actual.iter().zip(&expected).enumerate() {
            let similarity: f32 = got.iter().zip(want).map(|(a, b)| a * b).sum();
            assert!(
                similarity > 0.99999,
                "window {index}: cosine {similarity} (got {got:?}, want {want:?})"
            );
        }
    }
}
