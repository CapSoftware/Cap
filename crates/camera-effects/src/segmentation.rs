use anyhow::Context;
use ort::session::Session;
use ort::value::{DynValue, TensorRef};
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;

#[cfg(target_os = "macos")]
const ORT_LIBRARY_NAME: &str = "libonnxruntime.dylib";
#[cfg(target_os = "linux")]
const ORT_LIBRARY_NAME: &str = "libonnxruntime.so";
#[cfg(target_os = "windows")]
const ORT_LIBRARY_NAME: &str = "onnxruntime.dll";

const MODEL_BYTES: &[u8] = include_bytes!("../assets/selfie_segmentation.onnx");
const MODEL_INPUT_SIZE: usize = 256;
const MODEL_CHANNEL_SIZE: usize = MODEL_INPUT_SIZE * MODEL_INPUT_SIZE;

/// The ONNX session lives on its own thread with a known stack.
///
/// Inference is reached from whatever thread renders a frame: editor
/// playback, export, the export estimate on a tokio worker, the render farm.
/// MLAS's convolution kernels run partly on the calling thread and need a
/// deep stack of their own, which overflowed a tokio worker already deep in
/// render futures (2026-10-10). Running every session call here makes the
/// caller's stack irrelevant; callers still block for the result, so
/// ordering and timing are unchanged.
const INFERENCE_THREAD_STACK_SIZE: usize = 16 * 1024 * 1024;

pub struct SegmentationModel {
    requests: Option<mpsc::Sender<InferenceJob>>,
    results: mpsc::Receiver<InferenceJob>,
    job: Option<InferenceJob>,
    in_flight: bool,
    generation: u64,
    worker: Option<thread::JoinHandle<()>>,
}

struct InferenceJob {
    rgba: Vec<u8>,
    mask: Vec<f32>,
    generation: u64,
    result: anyhow::Result<()>,
}

impl InferenceJob {
    fn new() -> Self {
        Self {
            rgba: Vec::with_capacity(4 * MODEL_CHANNEL_SIZE),
            mask: Vec::with_capacity(MODEL_CHANNEL_SIZE),
            generation: 0,
            result: Ok(()),
        }
    }
}

impl SegmentationModel {
    pub fn new() -> anyhow::Result<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<anyhow::Result<()>>();
        let (requests, request_rx) = mpsc::channel::<InferenceJob>();
        let (result_tx, results) = mpsc::channel::<InferenceJob>();

        let worker = thread::Builder::new()
            .name("cap-segmentation".into())
            .stack_size(INFERENCE_THREAD_STACK_SIZE)
            .spawn(move || {
                let mut session = match create_session() {
                    Ok(session) => {
                        let _ = ready_tx.send(Ok(()));
                        session
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let mut input = vec![0.0; 3 * MODEL_CHANNEL_SIZE];
                while let Ok(mut job) = request_rx.recv() {
                    job.result = infer(&mut session, &mut input, &job.rgba, &mut job.mask);
                    if result_tx.send(job).is_err() {
                        break;
                    }
                }
            })
            .context("Failed to start the segmentation thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                requests: Some(requests),
                results,
                job: Some(InferenceJob::new()),
                in_flight: false,
                generation: 0,
                worker: Some(worker),
            }),
            Ok(Err(error)) => {
                let _ = worker.join();
                Err(error)
            }
            Err(_) => {
                let _ = worker.join();
                Err(anyhow::anyhow!(
                    "Segmentation thread exited while loading the model"
                ))
            }
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.in_flight
    }

    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.in_flight
            && let Ok(job) = self.results.try_recv()
        {
            self.job = Some(job);
            self.in_flight = false;
        }
    }

    pub(crate) fn submit(&mut self, rgba_256x256: &[u8]) -> anyhow::Result<()> {
        let stopped = || anyhow::anyhow!("Segmentation thread stopped");
        if self.in_flight {
            let stale = self.results.recv().map_err(|_| stopped())?;
            self.job = Some(stale);
            self.in_flight = false;
        }

        let mut job = self.job.take().unwrap_or_else(InferenceJob::new);
        job.rgba.clear();
        job.rgba.extend_from_slice(rgba_256x256);
        job.generation = self.generation;

        self.requests
            .as_ref()
            .ok_or_else(stopped)?
            .send(job)
            .map_err(|_| stopped())?;
        self.in_flight = true;
        Ok(())
    }

    pub(crate) fn collect(&mut self, wait: bool) -> Option<anyhow::Result<(&[f32], &mut Vec<u8>)>> {
        if !self.in_flight {
            return None;
        }
        let stopped = || anyhow::anyhow!("Segmentation thread stopped");
        let received = if wait {
            self.results.recv().map_err(|_| stopped())
        } else {
            match self.results.try_recv() {
                Ok(job) => Ok(job),
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => Err(stopped()),
            }
        };
        self.in_flight = false;
        let job = match received {
            Ok(job) => self.job.insert(job),
            Err(error) => return Some(Err(error)),
        };
        if job.generation != self.generation {
            return None;
        }
        let result = std::mem::replace(&mut job.result, Ok(()));
        Some(result.map(|()| (job.mask.as_slice(), &mut job.rgba)))
    }

    #[cfg(test)]
    pub fn run_inference(&mut self, rgba_256x256: &[u8]) -> anyhow::Result<&[f32]> {
        self.submit(rgba_256x256)?;
        match self.collect(true) {
            Some(Ok((mask, _))) => Ok(mask),
            Some(Err(error)) => Err(error),
            None => Err(anyhow::anyhow!("Segmentation thread stopped")),
        }
    }
}

impl Drop for SegmentationModel {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn infer(
    session: &mut Session,
    input: &mut [f32],
    rgba: &[u8],
    mask: &mut Vec<f32>,
) -> anyhow::Result<()> {
    mask.clear();
    populate_rgb_planes(input, rgba);
    let input_value =
        TensorRef::from_array_view(([1usize, 3, MODEL_INPUT_SIZE, MODEL_INPUT_SIZE], &*input))
            .context("Failed to create input tensor")?;

    let mut outputs = session
        .run(ort::inputs!["pixel_values" => input_value])
        .context("ONNX inference failed")?;

    let output_value: DynValue = outputs
        .remove("alphas")
        .context("Missing segmentation output tensor")?;
    let (_shape, raw_data) = output_value
        .try_extract_tensor::<f32>()
        .context("Failed to extract output tensor")?;
    mask.extend_from_slice(raw_data);
    Ok(())
}

fn populate_rgb_planes(input: &mut [f32], rgba: &[u8]) {
    let (red, rest) = input.split_at_mut(MODEL_CHANNEL_SIZE);
    let (green, blue) = rest.split_at_mut(MODEL_CHANNEL_SIZE);

    for (index, pixel) in rgba.chunks_exact(4).take(MODEL_CHANNEL_SIZE).enumerate() {
        red[index] = f32::from(pixel[0]) / 255.0;
        green[index] = f32::from(pixel[1]) / 255.0;
        blue[index] = f32::from(pixel[2]) / 255.0;
    }
}

fn create_session() -> anyhow::Result<Session> {
    init_runtime()?;

    let mut builder = Session::builder()
        .context("Failed to create ONNX session builder")?
        .with_intra_op_spinning(false)
        .map_err(|error| anyhow::anyhow!("Failed to disable ONNX intra-op spinning: {error}"))?
        .with_inter_op_spinning(false)
        .map_err(|error| anyhow::anyhow!("Failed to disable ONNX inter-op spinning: {error}"))?;

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        // This small graph is cheaper on two CPU threads than CoreML's partition transfers and compilation.
        builder = builder
            .with_intra_threads(2)
            .map_err(|error| anyhow::anyhow!("Failed to limit segmentation threads: {error}"))?;
        tracing::info!("Camera background segmentation: CPU inference with two threads");
    }

    #[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
    {
        builder = try_register_coreml(builder);
    }

    #[cfg(target_os = "windows")]
    {
        builder = try_register_directml(builder);
    }

    let session = builder
        .commit_from_memory(MODEL_BYTES)
        .context("Failed to load selfie segmentation model")?;

    tracing::info!(
        "Selfie segmentation model loaded, inputs: {:?}, outputs: {:?}",
        session
            .inputs()
            .iter()
            .map(|i| i.name())
            .collect::<Vec<_>>(),
        session
            .outputs()
            .iter()
            .map(|o| o.name())
            .collect::<Vec<_>>()
    );

    Ok(session)
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn init_runtime() -> anyhow::Result<()> {
    let path = onnx_runtime_library_path().context("Failed to find ONNX Runtime library")?;
    let (library, path) = preflight_runtime(&path)?;

    let _ = ort::init_from(&path)
        .with_context(|| format!("Failed to load ONNX Runtime from {}", path.display()))?
        .commit();
    drop(library);

    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn preflight_runtime(path: &std::path::Path) -> anyhow::Result<(libloading::Library, PathBuf)> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let executable = std::env::current_exe().context("Failed to locate current executable")?;
        let executable_relative = executable
            .parent()
            .context("Current executable has no parent directory")?
            .join(path);
        if executable_relative.exists() {
            executable_relative
        } else {
            path.to_path_buf()
        }
    };

    // ort rc.12 constructs loader errors through its not-yet-loaded API, which
    // recursively enters its initialization lock. Validate before entering ort,
    // retaining this handle until ort has acquired its own reference.
    let library = unsafe { libloading::Library::new(&path) }
        .with_context(|| format!("Failed to load ONNX Runtime from {}", path.display()))?;
    unsafe {
        let get_api_base = library
            .get::<unsafe extern "C" fn() -> *const ort::sys::OrtApiBase>(b"OrtGetApiBase\0")
            .context("ONNX Runtime is missing OrtGetApiBase")?;
        let base = get_api_base()
            .as_ref()
            .context("ONNX Runtime returned a null API base")?;
        let version = (base.GetVersionString)();
        anyhow::ensure!(!version.is_null(), "ONNX Runtime returned a null version");
        let version = std::ffi::CStr::from_ptr(version)
            .to_str()
            .context("ONNX Runtime returned an invalid version string")?;
        validate_runtime_version(version)?;
        anyhow::ensure!(
            !(base.GetApi)(ort::sys::ORT_API_VERSION).is_null(),
            "ONNX Runtime {version} does not provide API version {}",
            ort::sys::ORT_API_VERSION
        );
    }
    Ok((library, path))
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn validate_runtime_version(version: &str) -> anyhow::Result<()> {
    let mut parts = version.split('.');
    let major = parts.next().and_then(|part| part.parse::<u32>().ok());
    let minor = parts.next().and_then(|part| part.parse::<u32>().ok());
    anyhow::ensure!(
        major == Some(1) && minor.is_some_and(|minor| minor >= ort::MINOR_VERSION),
        "Unsupported ONNX Runtime version {version:?}; expected 1.{}.x or newer compatible 1.x runtime",
        ort::MINOR_VERSION
    );
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
pub(crate) fn onnx_runtime_library_path() -> Option<PathBuf> {
    std::env::var_os("ORT_DYLIB_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            onnx_runtime_candidates(std::env::current_exe().ok().as_deref())
                .into_iter()
                .find(|path| path.exists())
        })
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(crate) fn init_runtime() -> anyhow::Result<()> {
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn onnx_runtime_candidates(executable: Option<&Path>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(exe_dir) = executable.and_then(Path::parent) {
        candidates.push(exe_dir.join(ORT_LIBRARY_NAME));

        if let Some(contents_dir) = exe_dir.parent() {
            #[cfg(target_os = "linux")]
            candidates.push(contents_dir.join("lib/cap").join(ORT_LIBRARY_NAME));

            candidates.push(
                contents_dir
                    .join("Resources")
                    .join("onnxruntime")
                    .join("lib")
                    .join(ORT_LIBRARY_NAME),
            );
        }
    }

    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/native-deps/onnxruntime/lib")
            .join(ORT_LIBRARY_NAME),
    );

    candidates
}

// `error_on_failure` is load-bearing in both registrars: without it ort swallows
// registration failures and returns Ok (it only logs through its own internal
// logger), so a CPU-only runtime DLL would make the "registered" log a false
// positive while inference silently runs on CPU.

#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
fn try_register_coreml(
    builder: ort::session::builder::SessionBuilder,
) -> ort::session::builder::SessionBuilder {
    match builder.with_execution_providers([
        ort::execution_providers::CoreMLExecutionProvider::default()
            .build()
            .error_on_failure(),
    ]) {
        Ok(b) => {
            tracing::info!("Camera background blur: CoreML execution provider registered");
            b
        }
        Err(e) => {
            tracing::warn!("Camera background blur: CoreML EP registration failed, using CPU: {e}");
            e.recover()
        }
    }
}

#[cfg(target_os = "windows")]
fn try_register_directml(
    builder: ort::session::builder::SessionBuilder,
) -> ort::session::builder::SessionBuilder {
    // ort 2.0.0-rc.12 caches the DirectML API in a `OnceLock` that, when the
    // lookup fails, is still marked initialized with nothing stored. Every
    // later registration in the process then calls through a null pointer, so
    // the second blur session (the next export, or the editor reopening) ended
    // the process wherever ONNX Runtime has no DirectML. Ask the runtime once,
    // ourselves, and only hand registration to ort when DirectML is there.
    static DIRECTML: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    if let Err(reason) = DIRECTML.get_or_init(directml_available) {
        tracing::warn!(
            "Camera background blur: DirectML EP registration failed, using CPU: {reason}"
        );
        return builder;
    }
    match builder.with_execution_providers([
        ort::execution_providers::DirectMLExecutionProvider::default()
            .build()
            .error_on_failure(),
    ]) {
        Ok(b) => {
            tracing::info!("Camera background blur: DirectML execution provider registered");
            b
        }
        Err(e) => {
            tracing::warn!(
                "Camera background blur: DirectML EP registration failed, using CPU: {e}"
            );
            e.recover()
        }
    }
}

/// Whether the loaded ONNX Runtime provides the DirectML execution provider,
/// asked without going through ort's cache of the answer.
#[cfg(target_os = "windows")]
fn directml_available() -> Result<(), String> {
    let api = ort::api();
    let mut provider = std::ptr::null();
    let status = unsafe { (api.GetExecutionProviderApi)(c"DML".as_ptr(), 0, &mut provider) };
    if status.0.is_null() {
        return if provider.is_null() {
            Err("ONNX Runtime returned no DirectML API".into())
        } else {
            Ok(())
        };
    }
    let message = unsafe {
        let message = (api.GetErrorMessage)(status.0);
        let message = if message.is_null() {
            "unknown error".to_string()
        } else {
            std::ffi::CStr::from_ptr(message)
                .to_string_lossy()
                .into_owned()
        };
        (api.ReleaseStatus)(status.0);
        message
    };
    Err(message)
}

#[cfg(test)]
mod tests {
    use super::{MODEL_CHANNEL_SIZE, populate_rgb_planes};

    #[cfg(target_os = "linux")]
    #[test]
    fn runtime_candidates_include_installed_and_relocated_linux_packages() {
        for (executable, library) in [
            ("/usr/bin/cap", "/usr/lib/cap/libonnxruntime.so"),
            (
                "/tmp/.mount_Cap/usr/bin/cap",
                "/tmp/.mount_Cap/usr/lib/cap/libonnxruntime.so",
            ),
        ] {
            let candidates = super::onnx_runtime_candidates(Some(std::path::Path::new(executable)));
            assert!(candidates.contains(&std::path::PathBuf::from(library)));
            assert!(
                candidates
                    .iter()
                    .position(|path| path.as_path() == std::path::Path::new(library))
                    .unwrap()
                    < candidates.len() - 1
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn runtime_version_requires_compatible_major_and_api() {
        for minor in [ort::MINOR_VERSION, ort::MINOR_VERSION + 1] {
            super::validate_runtime_version(&format!("1.{minor}.0")).unwrap();
        }
        let older = format!("1.{}.0", ort::MINOR_VERSION.saturating_sub(1));
        for version in ["", "1", &older, "2.24.2", "x.24.2", "1.invalid.0"] {
            assert!(
                super::validate_runtime_version(version).is_err(),
                "{version}"
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn runtime_load_failures_remain_retryable() {
        const CHILD_ENV: &str = "CAP_CAMERA_EFFECTS_LOADER_TEST_CHILD";
        if let Some(path) = std::env::var_os(CHILD_ENV) {
            assert!(crate::initialize_onnx_runtime().is_err());
            std::fs::write(&path, b"invalid ONNX Runtime library").unwrap();
            assert!(crate::initialize_onnx_runtime().is_err());
            return;
        }

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("cap-onnx-loader-{}-{unique}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join(super::ORT_LIBRARY_NAME);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "segmentation::tests::runtime_load_failures_remain_retryable",
                "--test-threads=1",
            ])
            .env(CHILD_ENV, &path)
            .env("ORT_DYLIB_PATH", &path)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let started = std::time::Instant::now();
        let timed_out = loop {
            if child.try_wait().unwrap().is_some() {
                break false;
            }
            if started.elapsed() >= std::time::Duration::from_secs(10) {
                child.kill().unwrap();
                break true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let output = child.wait_with_output().unwrap();
        std::fs::remove_dir_all(directory).unwrap();
        assert!(!timed_out, "ONNX Runtime loader did not return after 10s");
        assert!(
            output.status.success(),
            "ONNX Runtime loader child failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    #[ignore = "requires ONNX Runtime"]
    fn inference_runs_from_a_caller_with_a_tiny_stack() {
        // Running the session directly on a 64 KiB stack overflows; through the
        // segmentation thread it must not.
        let caller = std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(|| {
                let mut model = super::SegmentationModel::new().unwrap();
                let rgba = vec![128; 4 * MODEL_CHANNEL_SIZE];
                for _ in 0..3 {
                    let mask = model.run_inference(&rgba).unwrap();
                    assert_eq!(mask.len(), MODEL_CHANNEL_SIZE);
                    assert!(mask.iter().all(|value| value.is_finite()));
                }
            })
            .unwrap();
        caller.join().unwrap();
    }

    #[test]
    #[ignore = "requires ONNX Runtime"]
    fn async_submit_collect_and_reset_discard_stale_jobs() {
        let mut model = super::SegmentationModel::new().unwrap();
        let rgba_a = vec![128; 4 * MODEL_CHANNEL_SIZE];
        let rgba_b = vec![64; 4 * MODEL_CHANNEL_SIZE];

        let sync_mask = model.run_inference(&rgba_a).unwrap().to_vec();

        model.submit(&rgba_a).unwrap();
        assert!(model.is_busy());
        let (async_mask, returned_rgba) = model.collect(true).unwrap().unwrap();
        assert_eq!(async_mask, sync_mask.as_slice());
        assert_eq!(returned_rgba.as_slice(), rgba_a.as_slice());
        assert!(!model.is_busy());

        model.submit(&rgba_a).unwrap();
        model.reset();
        assert!(model.collect(true).is_none());
        assert!(!model.is_busy());

        model.submit(&rgba_b).unwrap();
        let (fresh_mask, fresh_rgba) = model.collect(true).unwrap().unwrap();
        assert_eq!(fresh_mask.len(), MODEL_CHANNEL_SIZE);
        assert_eq!(fresh_rgba.as_slice(), rgba_b.as_slice());
    }

    #[test]
    fn rgba_pixels_are_written_to_normalized_rgb_planes() {
        let mut input = vec![f32::NAN; 3 * MODEL_CHANNEL_SIZE];
        let mut rgba = vec![0; 4 * MODEL_CHANNEL_SIZE];
        rgba[..8].copy_from_slice(&[255, 128, 64, 17, 32, 16, 8, 222]);
        let last_pixel = rgba.len() - 4;
        rgba[last_pixel..].copy_from_slice(&[10, 20, 30, 40]);

        populate_rgb_planes(&mut input, &rgba);

        assert_eq!(input[0], 1.0);
        assert_eq!(input[1], 32.0 / 255.0);
        assert_eq!(input[MODEL_CHANNEL_SIZE], 128.0 / 255.0);
        assert_eq!(input[MODEL_CHANNEL_SIZE + 1], 16.0 / 255.0);
        assert_eq!(input[2 * MODEL_CHANNEL_SIZE], 64.0 / 255.0);
        assert_eq!(input[2 * MODEL_CHANNEL_SIZE + 1], 8.0 / 255.0);
        assert_eq!(input[MODEL_CHANNEL_SIZE - 1], 10.0 / 255.0);
        assert_eq!(input[2 * MODEL_CHANNEL_SIZE - 1], 20.0 / 255.0);
        assert_eq!(input[3 * MODEL_CHANNEL_SIZE - 1], 30.0 / 255.0);
    }

    #[test]
    fn rgba_planes_are_overwritten_without_reallocating() {
        let mut input = vec![0.0; 3 * MODEL_CHANNEL_SIZE];
        let mut rgba = vec![0; 4 * MODEL_CHANNEL_SIZE];
        let pointer = input.as_ptr();
        rgba[..4].copy_from_slice(&[255, 0, 0, 255]);

        populate_rgb_planes(&mut input, &rgba);
        rgba[..4].copy_from_slice(&[0, 255, 128, 0]);
        populate_rgb_planes(&mut input, &rgba);

        assert_eq!(input.as_ptr(), pointer);
        assert_eq!(input[0], 0.0);
        assert_eq!(input[MODEL_CHANNEL_SIZE], 1.0);
        assert_eq!(input[2 * MODEL_CHANNEL_SIZE], 128.0 / 255.0);
    }
}
