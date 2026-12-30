use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{Cursor, Read};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;

use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use ort::session::Session;
use ort::session::builder::PrepackedWeights;
use ort::value::Tensor;

use super::format::{Recognized, TextLine};
use super::model_files::ModelStamp;

const LATIN: &str = include_str!("ocr-latin-keys.txt");
const CJK: &str = include_str!("ocr-cjk-keys.txt");
const MAX_FILE_BYTES: u64 = 24 * 1024 * 1024;
const MAX_SIDE: u32 = 2560;
const MAX_PIXELS: u64 = 4 * 1024 * 1024;
const DETECTOR_SIDE: usize = 1280;
const MAX_LINES: usize = 64;
const MAX_LINE_WIDTH: usize = 2048;
const MAX_TOTAL_WIDTH: usize = 24_576;
const LINE_HEIGHT: usize = 48;
const MAX_REC_WORKERS: usize = 6;
const REC_WORKER_STACK_BYTES: usize = 16 * 1024 * 1024;

static ONNX_READY: OnceLock<()> = OnceLock::new();
static LATIN_KEYS: OnceLock<Vec<&'static str>> = OnceLock::new();
static CJK_KEYS: OnceLock<Vec<&'static str>> = OnceLock::new();

fn ensure_onnx_runtime() -> Result<(), String> {
    if ONNX_READY.get().is_some() {
        return Ok(());
    }
    cap_camera_effects::initialize_onnx_runtime()
        .map_err(|error| format!("Cannot start offline text recognition: {error}"))?;
    let _ = ONNX_READY.set(());
    Ok(())
}

fn latin_keys() -> &'static [&'static str] {
    LATIN_KEYS.get_or_init(|| LATIN.lines().collect())
}

fn cjk_keys() -> &'static [&'static str] {
    CJK_KEYS.get_or_init(|| CJK.lines().collect())
}

pub(super) struct OfflineEngine {
    loaded: Option<LoadedModels>,
}

// PP-OCRv5 recognition regresses with batch>1 on CPU because large multi-line
// activations and 18,385-class outputs spill L2 cache; parallel batch=1
// sessions sharing PrepackedWeights scale across cores with identical math.
struct RecPool {
    weights: PrepackedWeights,
    sessions: Vec<Session>,
}

struct LoadedModels {
    dir: PathBuf,
    stamps: [ModelStamp; 3],
    detector: Session,
    latin: RecPool,
    cjk: RecPool,
    /// For each worker target, the widest text for which growing the pools
    /// added no worker, because the existing ones could take every line left.
    no_growth_widths: HashMap<usize, usize>,
}

impl LoadedModels {
    fn wants_growth(&self, target: usize, text_width: usize) -> bool {
        let smallest = self.latin.sessions.len().min(self.cjk.sessions.len());
        should_grow(smallest, target, text_width, &self.no_growth_widths)
    }

    fn workers(&self) -> usize {
        self.latin.sessions.len() + self.cjk.sessions.len()
    }
}

fn should_grow(
    sessions: usize,
    target: usize,
    text_width: usize,
    no_growth_widths: &HashMap<usize, usize>,
) -> bool {
    let fruitless = no_growth_widths.get(&target).copied().unwrap_or(0);
    target > 1 && sessions < target && text_width > fruitless
}

impl OfflineEngine {
    pub(super) fn new() -> Self {
        Self { loaded: None }
    }

    pub(super) fn recognize(&mut self, path: &Path, dir: &Path) -> Result<Recognized, String> {
        let image =
            open_image(path).map_err(|error| format!("Cannot read the selection: {error}"))?;
        if is_uniform(&image) {
            return Ok(Recognized::default());
        }
        let current_stamp = match super::model_files::stamp(dir) {
            Ok(stamp) => stamp,
            Err(error) => {
                self.loaded = None;
                return Err(format!("Invalid model: {error}"));
            }
        };
        let is_fresh = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.dir == dir && loaded.stamps == current_stamp);
        if !is_fresh {
            self.loaded = None;
            let (models, stamps) = super::model_files::load_verified_with_stamp(dir)
                .map_err(|error| format!("Invalid model: {error}"))?;
            ensure_onnx_runtime()?;
            let [detector, latin_bytes, cjk_bytes] = models;
            let (loaded, regions) =
                load_models_with_detect(dir, stamps, detector, &latin_bytes, &cjk_bytes, &image)
                    .map_err(|error| format!("Offline text recognition failed: {error}"))?;
            let loaded = self.loaded.insert(loaded);
            let regions =
                regions.map_err(|error| format!("Offline text recognition failed: {error}"))?;
            let inputs = line_inputs(&image, &regions)
                .map_err(|error| format!("Offline text recognition failed: {error}"))?;
            return recognize_regions(
                &mut loaded.latin,
                &mut loaded.cjk,
                inputs,
                regions,
                Some(&latin_bytes),
                Some(&cjk_bytes),
            )
            .map_err(|error| format!("Offline text recognition failed: {error}"));
        }
        let loaded = self.loaded.as_mut().expect("loaded models checked above");
        let regions = detect(&mut loaded.detector, &image)
            .map_err(|error| format!("Offline text recognition failed: {error}"))?;
        // Rejects unsupported text before any model file is read again.
        let inputs = line_inputs(&image, &regions)
            .map_err(|error| format!("Offline text recognition failed: {error}"))?;
        let text_width = inputs.iter().map(|line| line.stride).sum();
        let target = max_rec_workers().min(regions.len());
        let expansion = if loaded.wants_growth(target, text_width) {
            match super::model_files::load_verified_with_stamp(dir) {
                Ok(([_, latin_bytes, cjk_bytes], stamps)) if stamps == loaded.stamps => {
                    Some((latin_bytes, cjk_bytes))
                }
                Ok(([detector, latin_bytes, cjk_bytes], stamps)) => {
                    self.loaded = None;
                    let (reloaded, regions) = load_models_with_detect(
                        dir,
                        stamps,
                        detector,
                        &latin_bytes,
                        &cjk_bytes,
                        &image,
                    )
                    .map_err(|error| format!("Offline text recognition failed: {error}"))?;
                    let reloaded = self.loaded.insert(reloaded);
                    let regions = regions
                        .map_err(|error| format!("Offline text recognition failed: {error}"))?;
                    let inputs = line_inputs(&image, &regions)
                        .map_err(|error| format!("Offline text recognition failed: {error}"))?;
                    return recognize_regions(
                        &mut reloaded.latin,
                        &mut reloaded.cjk,
                        inputs,
                        regions,
                        Some(&latin_bytes),
                        Some(&cjk_bytes),
                    )
                    .map_err(|error| format!("Offline text recognition failed: {error}"));
                }
                Err(error) => {
                    self.loaded = None;
                    return Err(format!("Invalid model: {error}"));
                }
            }
        } else {
            None
        };
        let (latin_bytes, cjk_bytes) = match &expansion {
            Some((latin, cjk)) => (Some(latin.as_slice()), Some(cjk.as_slice())),
            None => (None, None),
        };
        drop(image);
        let workers = loaded.workers();
        let recognized = recognize_regions(
            &mut loaded.latin,
            &mut loaded.cjk,
            inputs,
            regions,
            latin_bytes,
            cjk_bytes,
        )
        .map_err(|error| format!("Offline text recognition failed: {error}"))?;
        if expansion.is_some() && loaded.workers() == workers {
            loaded.no_growth_widths.insert(target, text_width);
        }
        Ok(recognized)
    }
}

pub(super) fn recognize(path: &Path, dir: &Path) -> Result<Recognized, String> {
    let mut engine = OfflineEngine::new();
    engine.recognize(path, dir)
}

fn open_image(path: &Path) -> Result<RgbImage> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_FILE_BYTES,
        "Unsupported image size"
    );
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    decode_image(&bytes)
}

fn decode_image(bytes: &[u8]) -> Result<RgbImage> {
    ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "Image is too large");
    let format = image::guess_format(bytes)?;
    ensure!(
        matches!(format, ImageFormat::Png | ImageFormat::Jpeg),
        "Unsupported image type"
    );
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let (w, h) = decoder.dimensions();
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
        "Unsupported image dimensions"
    );
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    if image.color().has_alpha() {
        let rgba = image.as_rgba8().context("Unsupported alpha channel")?;
        ensure!(
            rgba.as_raw().chunks_exact(4).all(|pixel| pixel[3] == 255),
            "Non-opaque selection"
        );
    }
    image.apply_orientation(orientation);
    Ok(image.into_rgb8())
}

fn is_uniform(image: &RgbImage) -> bool {
    let bytes = image.as_raw();
    bytes[3..] == bytes[..bytes.len() - 3]
}

fn detector_session(bytes: &[u8], intra_threads: usize) -> ort::Result<Session> {
    Session::builder()?
        .with_intra_threads(intra_threads)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?
        .with_inter_op_spinning(false)?
        .with_memory_pattern(false)?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])?
        .commit_from_memory(bytes)
}

fn recognizer_session(
    bytes: &[u8],
    intra_threads: usize,
    weights: &PrepackedWeights,
) -> ort::Result<Session> {
    Session::builder()?
        .with_intra_threads(intra_threads)?
        .with_inter_threads(1)?
        .with_intra_op_spinning(false)?
        .with_inter_op_spinning(false)?
        .with_memory_pattern(false)?
        .with_execution_providers([ort::ep::CPU::default().with_arena_allocator(false).build()])?
        .with_prepacked_weights(weights)?
        .commit_from_memory(bytes)
}

fn available_cpus() -> usize {
    thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(2)
}

fn detector_threads() -> usize {
    (available_cpus() / 2).clamp(2, 6)
}

fn primary_rec_threads() -> usize {
    (available_cpus() / 4).clamp(2, 4)
}

fn max_rec_workers() -> usize {
    (available_cpus() / 2).clamp(1, MAX_REC_WORKERS)
}

struct FlagOnDrop<'a>(&'a AtomicBool);

impl Drop for FlagOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn load_models_with_detect(
    dir: &Path,
    stamps: [ModelStamp; 3],
    detector: Vec<u8>,
    latin_bytes: &[u8],
    cjk_bytes: &[u8],
    image: &RgbImage,
) -> Result<(LoadedModels, Result<Vec<Region>>)> {
    let det_t = detector_threads();
    let rec_t = primary_rec_threads();
    let max_workers = max_rec_workers();
    let detect_done = AtomicBool::new(false);
    thread::scope(|scope| -> Result<_> {
        let done_latin = &detect_done;
        let latin =
            thread::Builder::new().spawn_scoped(scope, move || -> ort::Result<RecPool> {
                let weights = PrepackedWeights::new();
                let mut sessions = Vec::with_capacity(max_workers);
                sessions.push(recognizer_session(latin_bytes, rec_t, &weights)?);
                while !done_latin.load(Ordering::Acquire) && sessions.len() < max_workers {
                    sessions.push(recognizer_session(latin_bytes, 1, &weights)?);
                }
                Ok(RecPool { weights, sessions })
            })?;
        let done_cjk = &detect_done;
        let cjk = thread::Builder::new().spawn_scoped(scope, move || -> ort::Result<RecPool> {
            let weights = PrepackedWeights::new();
            let mut sessions = Vec::with_capacity(max_workers);
            sessions.push(recognizer_session(cjk_bytes, rec_t, &weights)?);
            while !done_cjk.load(Ordering::Acquire) && sessions.len() < max_workers {
                sessions.push(recognizer_session(cjk_bytes, 1, &weights)?);
            }
            Ok(RecPool { weights, sessions })
        })?;
        let (detector, regions) = {
            let _finish = FlagOnDrop(&detect_done);
            let mut detector = detector_session(&detector, det_t)?;
            let regions = detect(&mut detector, image);
            (detector, regions)
        };
        let latin = latin
            .join()
            .map_err(|_| anyhow::anyhow!("Latin model failed to load"))??;
        let cjk = cjk
            .join()
            .map_err(|_| anyhow::anyhow!("CJK model failed to load"))??;
        Ok((
            LoadedModels {
                dir: dir.to_path_buf(),
                stamps,
                detector,
                latin,
                cjk,
                no_growth_widths: HashMap::new(),
            },
            regions,
        ))
    })
}

struct LineInput {
    stride: usize,
    tensor: Tensor<f32>,
}

struct BuiltWorkers {
    sessions: Vec<Session>,
    predictions: Vec<(usize, Prediction)>,
}

fn recognize_regions(
    latin: &mut RecPool,
    cjk: &mut RecPool,
    inputs: Vec<LineInput>,
    regions: Vec<Region>,
    latin_bytes: Option<&[u8]>,
    cjk_bytes: Option<&[u8]>,
) -> Result<Recognized> {
    let mut order: Vec<usize> = (0..inputs.len()).collect();
    order.sort_unstable_by(|&a, &b| inputs[b].stride.cmp(&inputs[a].stride));
    let (latin_preds, cjk_preds) = thread::scope(|scope| -> Result<_> {
        let western = thread::Builder::new()
            .stack_size(REC_WORKER_STACK_BYTES)
            .spawn_scoped(scope, || {
                read_lines(latin, &inputs, &order, latin_keys(), latin_bytes)
            })?;
        let east = read_lines(cjk, &inputs, &order, cjk_keys(), cjk_bytes);
        let western = western
            .join()
            .map_err(|_| anyhow::anyhow!("Latin recognition failed"))?;
        Ok((western?, east?))
    })?;
    assemble(regions, latin_preds, cjk_preds)
}

fn assemble(
    regions: Vec<Region>,
    latin: Vec<Prediction>,
    cjk: Vec<Prediction>,
) -> Result<Recognized> {
    ensure!(
        !regions.is_empty() && regions.len() == latin.len() && regions.len() == cjk.len(),
        "Incomplete recognition"
    );
    let mut found = Recognized::default();
    for ((region, latin), cjk) in regions.into_iter().zip(latin).zip(cjk) {
        let text = select(latin, cjk)?;
        found.lines.push(TextLine::new(
            text,
            region.x as f32,
            region.y as f32,
            region.w as f32,
            region.h as f32,
        ));
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Region {
    fn twice_center_y(self) -> usize {
        self.y * 2 + self.h
    }

    fn line_width(self) -> Result<usize> {
        ensure!(
            self.w > 0 && self.h > 0 && self.h <= self.w * 2,
            "Unsupported text orientation"
        );
        let width = (LINE_HEIGHT * self.w).div_ceil(self.h);
        ensure!(width <= MAX_LINE_WIDTH, "Text line is too long");
        Ok(width)
    }
}

fn line_inputs(image: &RgbImage, regions: &[Region]) -> Result<Vec<LineInput>> {
    let mut total = 0;
    let mut specs = Vec::with_capacity(regions.len());
    for &region in regions {
        let width = region.line_width()?;
        let stride = width.max(320);
        total += stride;
        ensure!(
            total <= MAX_TOTAL_WIDTH,
            "Too much text for offline recognition"
        );
        specs.push((region, width, stride));
    }
    if specs.len() <= 2 {
        return specs
            .into_iter()
            .map(|(region, width, stride)| {
                Ok(LineInput {
                    stride,
                    tensor: input(
                        image,
                        region,
                        width,
                        LINE_HEIGHT,
                        stride,
                        [0.5; 3],
                        [0.5; 3],
                    )?,
                })
            })
            .collect();
    }
    let next = AtomicUsize::new(0);
    let workers = available_cpus().min(specs.len());
    let mut outputs: Vec<Option<LineInput>> = (0..specs.len()).map(|_| None).collect();
    let chunks: Vec<Result<Vec<(usize, LineInput)>>> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| -> Result<Vec<(usize, LineInput)>> {
                    let mut local = Vec::new();
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(region, width, stride)) = specs.get(idx) else {
                            break;
                        };
                        let tensor = input(
                            image,
                            region,
                            width,
                            LINE_HEIGHT,
                            stride,
                            [0.5; 3],
                            [0.5; 3],
                        )?;
                        local.push((idx, LineInput { stride, tensor }));
                    }
                    Ok(local)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("Line preprocessing failed"))?
            })
            .collect()
    });
    for chunk in chunks {
        for (idx, item) in chunk? {
            outputs[idx] = Some(item);
        }
    }
    outputs
        .into_iter()
        .map(|item| item.context("Incomplete line preprocessing"))
        .collect()
}

fn axis(i: usize, size: usize, extent: usize) -> (usize, usize, f32) {
    let pos = ((i as f32 + 0.5) * size as f32 / extent as f32 - 0.5).clamp(0., (size - 1) as f32);
    let lo = pos as usize;
    (lo, (lo + 1).min(size - 1), pos - lo as f32)
}

fn input(
    image: &RgbImage,
    area: Region,
    width: usize,
    height: usize,
    stride: usize,
    mean: [f32; 3],
    deviation: [f32; 3],
) -> ort::Result<Tensor<f32>> {
    let mut planes = vec![0.; 3 * height * stride];
    let columns: Vec<_> = (0..width).map(|x| axis(x, area.w, width)).collect();
    let row_bytes = image.width() as usize * 3;
    let pixels = image.as_raw();
    for (channel, (&offset, &scale)) in mean.iter().zip(&deviation).enumerate() {
        for y in 0..height {
            let (a, b, dy) = axis(y, area.h, height);
            let top = &pixels[(a + area.y) * row_bytes + area.x * 3..];
            let bottom = &pixels[(b + area.y) * row_bytes + area.x * 3..];
            let start = (channel * height + y) * stride;
            let row = &mut planes[start..start + width];
            for (dst, &(l, r, dx)) in row.iter_mut().zip(&columns) {
                let left = 3 * l + 2 - channel;
                let right = 3 * r + 2 - channel;
                let p = top[left] as f32;
                let q = bottom[left] as f32;
                let upper = p + (top[right] as f32 - p) * dx;
                let lower = q + (bottom[right] as f32 - q) * dx;
                let sample = (upper + (lower - upper) * dy) / 255.;
                *dst = (sample - offset) / scale;
            }
        }
    }
    Tensor::from_array(([1, 3, height, stride], planes))
}

fn detect(model: &mut Session, image: &RgbImage) -> Result<Vec<Region>> {
    let (w, h) = (image.width() as usize, image.height() as usize);
    let scale = (96. / h as f32)
        .clamp(1., 2.)
        .min(DETECTOR_SIDE as f32 / w.max(h) as f32);
    let align = |n: usize| (n as f32 * scale / 32.).round() as usize * 32;
    let (width, height) = (align(w), align(h));
    ensure!(width > 0 && height > 0, "Selection is too narrow");
    let area = Region { x: 0, y: 0, w, h };
    let tensor = input(
        image,
        area,
        width,
        height,
        width,
        [0.485, 0.456, 0.406],
        [0.229, 0.224, 0.225],
    )?;
    let outputs = model.run(ort::inputs![tensor])?;
    ensure!(outputs.len() == 1, "Missing detector output");
    let (shape, data) = outputs[0].try_extract_tensor::<f32>()?;
    ensure!(
        shape[..] == [1, 1, height as i64, width as i64],
        "Unexpected detector shape"
    );
    regions(data, width, height, w, h)
}

fn regions(
    data: &[f32],
    width: usize,
    height: usize,
    source_width: usize,
    source_height: usize,
) -> Result<Vec<Region>> {
    ensure!(
        source_width > 0
            && source_height > 0
            && width > 0
            && height > 0
            && width <= DETECTOR_SIDE
            && height <= DETECTOR_SIDE
            && data.len() == width * height,
        "Invalid text map"
    );
    let mut marks = Vec::with_capacity(data.len());
    for &value in data {
        ensure!((0.0..=1.0).contains(&value), "Invalid text score");
        marks.push(value >= 0.3);
    }
    let mut boxes = Vec::new();
    let mut stack = Vec::new();
    let mut candidates = 0;
    for i in 0..marks.len() {
        if !marks[i] {
            continue;
        }
        candidates += 1;
        ensure!(candidates <= 1000, "Too many possible text regions");
        marks[i] = false;
        stack.push(i);
        let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
        let (mut sum, mut count) = (0., 0usize);
        while let Some(p) = stack.pop() {
            let (x, y) = (p % width, p / width);
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
            sum += data[p];
            count += 1;
            for row in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                    let next = row * width + col;
                    if marks[next] {
                        marks[next] = false;
                        stack.push(next);
                    }
                }
            }
        }
        let (w, h) = (right - left, bottom - top);
        if count < 12 || w < 3 || h < 3 {
            continue;
        }
        ensure!(sum / count as f32 >= 0.6, "Uncertain text region");
        ensure!(boxes.len() < MAX_LINES, "Too many text regions");
        let margin = (w * h) as f32 / ((h + w) as f32 * 2.) * 1.55;
        let sx = source_width as f32 / width as f32;
        let sy = source_height as f32 / height as f32;
        let x = ((left as f32 - margin) * sx).floor() as usize;
        let y = ((top as f32 - margin) * sy).floor() as usize;
        let x2 = (((right as f32 + margin) * sx).ceil() as usize).min(source_width);
        let y2 = (((bottom as f32 + margin) * sy).ceil() as usize).min(source_height);
        boxes.push(Region {
            x,
            y,
            w: x2 - x,
            h: y2 - y,
        });
    }
    ensure!(!boxes.is_empty(), "No definite text regions");
    boxes.sort_unstable_by_key(|area| area.twice_center_y());
    let mut rest = &mut boxes[..];
    while let Some(&first) = rest.first() {
        let count = rest
            .iter()
            .take_while(|area| area.twice_center_y() - first.twice_center_y() < first.h.min(area.h))
            .count();
        let (row, tail) = rest.split_at_mut(count);
        row.sort_unstable_by_key(|area| area.x);
        rest = tail;
    }
    Ok(boxes)
}

struct Prediction {
    text: String,
    mean: f32,
    minimum: f32,
}

fn recognize_one(model: &mut Session, input: &Tensor<f32>, keys: &[&str]) -> Result<Prediction> {
    let outputs = model.run(ort::inputs![input])?;
    ensure!(outputs.len() == 1, "Missing recognition output");
    let (shape, scores) = outputs[0].try_extract_tensor::<f32>()?;
    decode(keys, shape, scores)
}

fn recognition_work_loop(
    model: &mut Session,
    next: &AtomicUsize,
    failed: &AtomicBool,
    inputs: &[LineInput],
    order: &[usize],
    keys: &[&str],
) -> Result<Vec<(usize, Prediction)>> {
    let mut local = Vec::new();
    loop {
        if failed.load(Ordering::Relaxed) {
            break;
        }
        let slot = next.fetch_add(1, Ordering::Relaxed);
        let Some(&idx) = order.get(slot) else {
            break;
        };
        match recognize_one(model, &inputs[idx].tensor, keys) {
            Ok(prediction) => local.push((idx, prediction)),
            Err(error) => {
                failed.store(true, Ordering::Relaxed);
                return Err(error);
            }
        }
    }
    Ok(local)
}

fn read_lines(
    pool: &mut RecPool,
    inputs: &[LineInput],
    order: &[usize],
    keys: &[&str],
    model_bytes: Option<&[u8]>,
) -> Result<Vec<Prediction>> {
    let total = inputs.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    if total == 1 {
        return Ok(vec![recognize_one(
            &mut pool.sessions[0],
            &inputs[0].tensor,
            keys,
        )?]);
    }
    let target = max_rec_workers().min(total);
    let existing = pool.sessions.len().min(total);
    let grow_by = if model_bytes.is_some() {
        target.saturating_sub(pool.sessions.len())
    } else {
        0
    };
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let weights = &pool.weights;
    let sessions = &mut pool.sessions[..existing];
    let (chunks, extra) = thread::scope(|scope| -> Result<_> {
        let builder = if grow_by > 0
            && let Some(bytes) = model_bytes
        {
            let next_ref = &next;
            let failed_ref = &failed;
            Some(
                thread::Builder::new()
                    .stack_size(REC_WORKER_STACK_BYTES)
                    .spawn_scoped(scope, move || -> Result<BuiltWorkers> {
                        let mut spawned = Vec::with_capacity(grow_by);
                        for _ in 0..grow_by {
                            if failed_ref.load(Ordering::Relaxed) {
                                break;
                            }
                            // Setting a session up would only delay lines the
                            // running workers are about to take.
                            let remaining = total.saturating_sub(next_ref.load(Ordering::Relaxed));
                            if remaining <= existing + spawned.len() {
                                break;
                            }
                            let mut session = match recognizer_session(bytes, 1, weights) {
                                Ok(session) => session,
                                // The running workers can finish without it.
                                Err(error) => {
                                    eprintln!("Could not add a recognizer: {error}");
                                    break;
                                }
                            };
                            let worker = thread::Builder::new()
                                .stack_size(REC_WORKER_STACK_BYTES)
                                .spawn_scoped(scope, move || {
                                    let result = recognition_work_loop(
                                        &mut session,
                                        next_ref,
                                        failed_ref,
                                        inputs,
                                        order,
                                        keys,
                                    );
                                    (session, result)
                                });
                            match worker {
                                Ok(handle) => spawned.push(handle),
                                Err(error) => {
                                    eprintln!("Could not start a recognizer: {error}");
                                    break;
                                }
                            }
                        }
                        let mut new_sessions = Vec::with_capacity(spawned.len());
                        let mut new_preds = Vec::new();
                        let mut first_error = None;
                        for handle in spawned {
                            let (session, result) = handle
                                .join()
                                .map_err(|_| anyhow::anyhow!("Recognition worker failed"))?;
                            new_sessions.push(session);
                            match result {
                                Ok(preds) => new_preds.extend(preds),
                                Err(error) => {
                                    if first_error.is_none() {
                                        first_error = Some(error);
                                    }
                                }
                            }
                        }
                        if let Some(error) = first_error {
                            return Err(error);
                        }
                        Ok(BuiltWorkers {
                            sessions: new_sessions,
                            predictions: new_preds,
                        })
                    })?,
            )
        } else {
            None
        };
        let mut handles = Vec::with_capacity(existing.saturating_sub(1));
        let (first, rest) = sessions.split_first_mut().context("Missing recognizer")?;
        for session in rest {
            let next_ref = &next;
            let failed_ref = &failed;
            handles.push(
                thread::Builder::new()
                    .stack_size(REC_WORKER_STACK_BYTES)
                    .spawn_scoped(scope, move || {
                        recognition_work_loop(session, next_ref, failed_ref, inputs, order, keys)
                    })?,
            );
        }
        let mut results = Vec::with_capacity(existing);
        results.push(recognition_work_loop(
            first, &next, &failed, inputs, order, keys,
        ));
        for handle in handles {
            results.push(
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("Recognition worker failed"))?,
            );
        }
        let extra = match builder {
            Some(handle) => Some(
                handle
                    .join()
                    .map_err(|_| anyhow::anyhow!("Recognition worker setup failed"))??,
            ),
            None => None,
        };
        Ok((results, extra))
    })?;
    let mut predictions: Vec<Option<Prediction>> = (0..total).map(|_| None).collect();
    if let Some(built) = extra {
        pool.sessions.extend(built.sessions);
        for (idx, prediction) in built.predictions {
            predictions[idx] = Some(prediction);
        }
    }
    for chunk in chunks {
        for (idx, prediction) in chunk? {
            predictions[idx] = Some(prediction);
        }
    }
    predictions
        .into_iter()
        .map(|prediction| prediction.context("Incomplete recognition"))
        .collect()
}

#[link(name = "Accelerate", kind = "framework")]
unsafe extern "C" {
    fn vDSP_maxvi(
        values: *const f32,
        stride: isize,
        max: *mut f32,
        index: *mut usize,
        count: usize,
    );
    fn vDSP_sve(values: *const f32, stride: isize, sum: *mut f32, count: usize);
}

fn decode(keys: &[&str], shape: &[i64], scores: &[f32]) -> Result<Prediction> {
    let classes = keys.len() + 2;
    let &[1, steps, n] = shape else {
        anyhow::bail!("Unexpected recognition shape");
    };
    ensure!(
        (1..=MAX_LINE_WIDTH as i64).contains(&steps)
            && n == classes as i64
            && steps as usize * classes == scores.len(),
        "Unexpected character scores"
    );
    let mut text = String::new();
    let mut previous = 0;
    let mut total = 0.;
    let mut minimum = 1f32;
    let mut count = 0usize;
    for step in scores.chunks_exact(classes) {
        let (mut index, mut probability, mut sum) = (0, 0., 0.);
        // The CJK model emits 18,385 probabilities per step. Both routines read
        // one nonempty contiguous slice and write only to the local scalars.
        unsafe {
            vDSP_maxvi(step.as_ptr(), 1, &mut probability, &mut index, step.len());
            vDSP_sve(step.as_ptr(), 1, &mut sum, step.len());
        }
        ensure!(
            index < classes && (0.0..=1.0).contains(&probability) && (sum - 1.).abs() < 0.01,
            "Invalid character probabilities"
        );
        if index != 0 && index != previous {
            text.push_str(keys.get(index - 1).copied().unwrap_or(" "));
            total += probability;
            minimum = minimum.min(probability);
            count += 1;
        }
        previous = index;
    }
    Ok(Prediction {
        text,
        mean: total / count.max(1) as f32,
        minimum,
    })
}

fn east_asian(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af)
}

fn select(latin: Prediction, cjk: Prediction) -> Result<String> {
    let selected = if cjk.text.chars().any(east_asian) {
        cjk
    } else {
        let same = latin
            .text
            .chars()
            .filter(|c| !c.is_whitespace())
            .eq(cjk.text.chars().filter(|c| !c.is_whitespace()));
        let address =
            latin.text.contains(['@', '/']) || super::format::single_link(&latin.text).is_some();
        let required = if address { 0.99 } else { 0.97 };
        ensure!(
            (same || (!address && latin.mean >= 0.98 && !cjk.text.trim().is_empty()))
                && latin.mean.max(cjk.mean) >= required,
            "Ambiguous text"
        );
        latin
    };
    let text = selected.text.trim();
    ensure!(
        !text.is_empty()
            && !text.contains("  ")
            && selected.mean >= 0.95
            && selected.minimum >= 0.5,
        "Uncertain text"
    );
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(image: DynamicImage) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn only_a_uniform_opaque_image_is_definitely_blank() {
        let mut image = RgbImage::from_pixel(16, 10, image::Rgb([3, 4, 5]));
        assert!(is_uniform(&image));
        image.put_pixel(15, 9, image::Rgb([4, 4, 5]));
        assert!(!is_uniform(&image));
        assert!(regions(&[0.; 16], 4, 4, 16, 10).is_err());
        assert!(decode_image(&png(DynamicImage::new_rgba8(1, 1))).is_err());
        let image = decode_image(include_bytes!("warmup.png")).unwrap();
        assert!(!is_uniform(&image));
    }

    #[test]
    fn decoding_rejects_broken_and_oversized_images() {
        assert!(decode_image(b"not an image").is_err());
        assert!(decode_image(&png(DynamicImage::new_rgb8(MAX_SIDE + 1, 1))).is_err());
        assert!(decode_image(&include_bytes!("warmup.png")[..64]).is_err());
    }

    #[test]
    fn regions_are_clipped_to_the_source_and_ordered_by_row_then_column() {
        let mut map = [0.; 32 * 24];
        for (x, y) in [(23, 1), (0, 2), (24, 20)] {
            for row in y..y + 4 {
                map[row * 32 + x..row * 32 + x + 8].fill(0.99);
            }
        }
        let boxes = regions(&map, 32, 24, 64, 72).unwrap();
        assert_eq!(boxes.len(), 3);
        assert_eq!(boxes[0].x, 0);
        assert_eq!(boxes[1].y, 0);
        assert_eq!(boxes[2].x + boxes[2].w, 64);
        assert_eq!(boxes[2].y + boxes[2].h, 72);
    }

    #[test]
    fn a_bad_or_overloaded_text_map_cannot_yield_a_partial_result() {
        assert!(regions(&[0.99; 12], 4, 4, 4, 4).is_err());
        assert!(regions(&[f32::NAN; 16], 4, 4, 4, 4).is_err());
        let mut map = vec![0.; 4 * 6 * (MAX_LINES + 1)];
        for group in map.chunks_exact_mut(24) {
            group[..16].fill(0.99);
        }
        assert!(regions(&map, 4, map.len() / 4, 4, map.len() / 4).is_err());
        map[24..40].fill(0.45);
        assert!(regions(&map[..48], 4, 12, 4, 12).is_err());
        let wide = Region {
            x: 0,
            y: 0,
            w: 2000,
            h: 12,
        };
        assert!(wide.line_width().is_err());
    }

    #[test]
    fn ctc_collapses_repeats_except_across_blanks_and_keeps_spaces() {
        let mut scores = [0.; 7 * 4];
        for (row, index) in scores.chunks_exact_mut(4).zip([1, 1, 0, 1, 3, 2, 2]) {
            row[index] = 1.;
        }
        let line = decode(&["o", "图"], &[1, 7, 4], &scores).unwrap();
        assert_eq!(line.text, "oo 图");
        assert_eq!(line.mean, 1.);
        assert_eq!(line.minimum, 1.);
        assert_eq!(LATIN.lines().count(), 836);
        assert_eq!(CJK.lines().count(), 18_383);
    }

    #[test]
    fn ctc_rejects_wrong_dictionaries_bad_scores_and_incomplete_output() {
        let keys = ["a"];
        assert!(decode(&keys, &[1, 1, 4], &[0., 1., 0., 0.]).is_err());
        assert!(decode(&keys, &[1, 2, 3], &[0., 1., 0.]).is_err());
        assert!(decode(&keys, &[1, 1, 3], &[0., 1., f32::NAN]).is_err());
        assert!(decode(&keys, &[1, 1, 3], &[0., 0., 0.]).is_err());
    }

    fn prediction(text: &str) -> Prediction {
        Prediction {
            text: text.to_owned(),
            mean: 0.99,
            minimum: 0.90,
        }
    }

    #[test]
    fn the_two_readers_preserve_mixed_scripts_and_prefer_latin_spacing() {
        assert_eq!(
            select(prediction("Cap videos"), prediction("Cap 图像 videos")).unwrap(),
            "Cap 图像 videos"
        );
        assert_eq!(
            select(prediction("me@example.org"), prediction("me@ example.org")).unwrap(),
            "me@example.org"
        );
        assert!(
            select(
                prediction("https://cap.so/1"),
                prediction("https://cap.so/l")
            )
            .is_err()
        );
        assert!(select(prediction("A  B"), prediction("A B")).is_err());
        let weak = |text| Prediction {
            mean: 0.98,
            ..prediction(text)
        };
        assert!(select(weak("cap.so/01"), weak("cap.so/01")).is_err());
        assert!(select(prediction("partial"), prediction("")).is_err());
    }

    #[test]
    fn a_missing_or_uncertain_line_rejects_the_whole_read() {
        let rect = Region {
            x: 10,
            y: 8,
            w: 200,
            h: 24,
        };
        let rows = || vec![prediction("One"), prediction("Two")];
        assert!(assemble(vec![rect, rect], rows(), vec![prediction("One")]).is_err());
        let mut uncertain = rows();
        uncertain[1].minimum = 0.2;
        assert!(assemble(vec![rect, rect], uncertain, rows()).is_err());
        let mut uncertain = rows();
        uncertain[1].mean = 0.9;
        assert!(assemble(vec![rect, rect], uncertain, rows()).is_err());
        let result = assemble(vec![rect, rect], rows(), rows()).unwrap();
        assert!(!result.transcript);
        assert!(result.codes.is_empty());
        assert_eq!(result.lines[0], TextLine::new("One", 10., 8., 200., 24.));
    }

    #[test]
    fn pools_grow_again_only_for_wider_text_or_another_target_than_a_fruitless_try() {
        let untried = HashMap::new();
        assert!(!should_grow(1, 1, 320, &untried));
        assert!(!should_grow(6, 6, 9_000, &untried));
        assert!(should_grow(1, 2, 640, &untried));

        let two_wide_lines = HashMap::from([(2, 2_048)]);
        assert!(!should_grow(1, 2, 2_048, &two_wide_lines));
        assert!(should_grow(1, 2, 4_000, &two_wide_lines));
        assert!(should_grow(1, 6, 1_920, &two_wide_lines));
    }

    #[test]
    fn too_much_text_is_rejected_before_recognition() {
        let image = RgbImage::from_pixel(2048, 48, image::Rgb([255; 3]));
        let line = Region {
            x: 0,
            y: 0,
            w: 2048,
            h: 48,
        };
        assert!(line_inputs(&image, &vec![line; 12]).is_ok());
        assert!(line_inputs(&image, &vec![line; 13]).is_err());
    }

    #[test]
    fn engine_invalidates_when_model_directory_becomes_invalid() {
        let root = tempfile::tempdir().unwrap();
        let image_path = root.path().join("warmup.png");
        std::fs::write(&image_path, include_bytes!("warmup.png")).unwrap();
        let blank_path = root.path().join("blank.png");
        std::fs::write(&blank_path, png(DynamicImage::new_rgb8(8, 8))).unwrap();
        let missing_dir = root.path().join("missing-models");

        let mut engine = OfflineEngine::new();
        assert_eq!(
            engine.recognize(&blank_path, &missing_dir).unwrap(),
            Recognized::default()
        );
        let err = engine.recognize(&image_path, &missing_dir).unwrap_err();
        assert!(err.starts_with("Invalid model: "), "{err}");
    }
}
