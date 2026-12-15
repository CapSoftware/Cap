use super::*;
use crate::estimates::SampleTiming;
use cap_editor::{InputSounds, SegmentMedia};
use cap_enc_ffmpeg::{PacketSink, h264::SoftwareEncoderTuning};
use cap_project::{ProjectConfiguration, RecordingMeta, StudioRecordingMeta};
use cap_rendering::{ProjectRecordingsMeta, RenderVideoConstants};
use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{Condvar, mpsc},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const MIN_CHUNK_SECS: u32 = 4;
const MAX_CHUNKS: usize = 8;
const CORES_PER_CHUNK: usize = 4;
const MAX_IN_FLIGHT_BYTES: usize = 512 * 1024 * 1024;
const MIN_IN_FLIGHT_FRAMES_PER_STREAM: usize = 4;
const MAX_IN_FLIGHT_FRAMES: usize = 128;
const MAX_MEM_SPOOL_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn preroll_frames(fps: u32, start: u32) -> u32 {
    (fps / 2).max(16).min(start)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TurboOptions {
    pub chunks: Option<usize>,
    pub strict: bool,
}

pub(crate) enum TurboError {
    Cancelled,
    Failed(String),
}

impl From<String> for TurboError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TurboPlan {
    chunks: Vec<Range<u32>>,
    threads: usize,
}

fn plan(total_frames: u32, fps: u32, cores: usize, requested: Option<usize>) -> TurboPlan {
    let fps = fps.max(1);
    let max_by_duration = if total_frames < fps * (MIN_CHUNK_SECS * 2) {
        1
    } else if total_frames < fps * 12 {
        (total_frames / (fps * MIN_CHUNK_SECS)).max(1) as usize
    } else {
        (total_frames / (fps * 2)).max(2) as usize
    };
    let count = match requested {
        Some(count) => count.clamp(1, MAX_CHUNKS).min(total_frames.max(1) as usize),
        None => (cores / CORES_PER_CHUNK)
            .clamp(1, MAX_CHUNKS)
            .min(max_by_duration),
    };
    let length = total_frames / count as u32;
    let remainder = total_frames % count as u32;
    let mut start = 0;
    let chunks = (0..count as u32)
        .map(|index| {
            let end = start + length + u32::from(index < remainder);
            let chunk = start..end;
            start = end;
            chunk
        })
        .collect();
    TurboPlan {
        chunks,
        threads: (cores / count).max(1),
    }
}

fn schedule_chunks(
    plan: &TurboPlan,
    fps: u32,
    optimize_filesize: bool,
    target_workers: usize,
) -> Vec<Range<u32>> {
    if plan.chunks.len() <= 1 {
        return plan.chunks.clone();
    }
    let total_frames = plan.chunks.last().map_or(0, |r| r.end);
    if total_frames == 0 {
        return plan.chunks.clone();
    }
    let fps = fps.max(1);
    let head0 = if optimize_filesize {
        (fps / 2).clamp(24, 36)
    } else {
        (fps * 3 / 4).clamp(30, 50)
    };
    let tail = if optimize_filesize {
        (fps / 2).clamp(24, 40)
    } else {
        (fps * 3 / 4).clamp(32, 60)
    };

    if plan.chunks.len() >= 2 && total_frames >= head0 + tail + fps * 2 {
        let mid_start = head0;
        let mid_end = total_frames - tail;
        let mid_frames = mid_end - mid_start;
        let max_mid_chunk = if optimize_filesize {
            (fps * 2).max(90)
        } else {
            (fps * 3).max(150)
        };
        let min_mid_chunks = target_workers
            .saturating_sub(1)
            .max(plan.chunks.len().saturating_sub(2))
            .max(1);
        let mid_count = (mid_frames.div_ceil(max_mid_chunk) as usize)
            .max(min_mid_chunks)
            .min(mid_frames as usize);
        let length = mid_frames / mid_count as u32;
        let remainder = mid_frames % mid_count as u32;
        let mut chunks = Vec::with_capacity(mid_count + 2);
        chunks.push(0..head0);
        let mut cursor = mid_start;
        for index in 0..mid_count as u32 {
            let end = cursor + length + u32::from(index < remainder);
            chunks.push(cursor..end);
            cursor = end;
        }
        chunks.push(mid_end..total_frames);
        return chunks;
    }

    plan.chunks.clone()
}

fn partition_chunk_groups(chunks: &[Range<u32>], streams: usize) -> Vec<Range<usize>> {
    let streams = streams.clamp(1, chunks.len().max(1));
    if streams <= 1 {
        return std::iter::once(0..chunks.len()).collect();
    }
    let total_frames: u32 = chunks.iter().map(|r| r.len() as u32).sum();
    let mut groups = Vec::with_capacity(streams);
    let mut chunk_start = 0usize;
    let mut frame_accum = 0u32;
    for s in 0..streams {
        let remaining_groups = streams - s;
        if remaining_groups == 1 {
            groups.push(chunk_start..chunks.len());
            break;
        }
        let target_frame = (u64::from(total_frames) * (s as u64 + 1) / streams as u64) as u32;
        let max_end = chunks.len() - (remaining_groups - 1);
        let mut end = chunk_start + 1;
        frame_accum += chunks[chunk_start].len() as u32;
        while end < max_end {
            let next_len = chunks[end].len() as u32;
            let dist_before = target_frame.abs_diff(frame_accum);
            let dist_after = target_frame.abs_diff(frame_accum + next_len);
            if dist_after <= dist_before {
                frame_accum += next_len;
                end += 1;
            } else {
                break;
            }
        }
        groups.push(chunk_start..end);
        chunk_start = end;
    }
    groups
}

fn constant_quality(bpp: f32, fps: u32) -> u8 {
    const POINTS: [(f32, f32); 4] = [(0.04, 22.0), (0.08, 20.0), (0.15, 18.0), (0.3, 15.0)];
    let position = bpp.max(f32::MIN_POSITIVE).log2();
    let crf = POINTS
        .windows(2)
        .find_map(|pair| {
            let (low, high) = (pair[0], pair[1]);
            let (from, to) = (low.0.log2(), high.0.log2());
            (position <= to).then(|| {
                let t = ((position - from) / (to - from)).clamp(0.0, 1.0);
                low.1 + (high.1 - low.1) * t
            })
        })
        .unwrap_or(POINTS[POINTS.len() - 1].1);
    let fps = fps as f32;
    let offset = if fps >= 30.0 {
        -3.0 * ((fps - 30.0) / 30.0).min(1.0)
    } else {
        2.0 * ((30.0 - fps) / 15.0).min(1.0)
    };
    (crf + offset).round() as u8
}

struct PriorityWorkQueue {
    state: Mutex<(BTreeMap<usize, ChunkJob>, usize, bool)>,
    ready: Condvar,
}

impl PriorityWorkQueue {
    fn new(producers: usize) -> Self {
        Self {
            state: Mutex::new((BTreeMap::new(), producers, false)),
            ready: Condvar::new(),
        }
    }

    fn push(&self, chunk_idx: usize, job: ChunkJob) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if guard.2 {
            return false;
        }
        guard.0.insert(chunk_idx, job);
        self.ready.notify_one();
        true
    }

    fn finish_producer(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.1 = guard.1.saturating_sub(1);
        if guard.1 == 0 {
            self.ready.notify_all();
        }
    }

    fn close(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.2 = true;
        guard.0.clear();
        self.ready.notify_all();
    }

    fn pop(&self) -> Option<ChunkJob> {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some((_, job)) = guard.0.pop_first() {
                return Some(job);
            }
            if guard.2 || guard.1 == 0 {
                return None;
            }
            guard = self
                .ready
                .wait(guard)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Progress<F> {
    frames: Mutex<(u32, F)>,
    stop: Arc<AtomicBool>,
    user: Option<Arc<AtomicBool>>,
    cancelled: AtomicBool,
    failure: Mutex<Option<String>>,
    frame_permits: Vec<Arc<Semaphore>>,
    chunk_permits: Vec<Arc<Semaphore>>,
    work_queue: Arc<PriorityWorkQueue>,
}

impl<F: FnMut(u32) -> bool> Progress<F> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.load(Ordering::Relaxed))
    }

    fn close_permits(&self) {
        for sem in &self.frame_permits {
            sem.close();
        }
        for sem in &self.chunk_permits {
            sem.close();
        }
        self.work_queue.close();
    }

    fn frame_rendered(&self) -> bool {
        if self.stopped() {
            self.close_permits();
            return false;
        }
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let (rendered, on_progress) = &mut *frames;
        let keep_going = on_progress(*rendered);
        *rendered += 1;
        if !keep_going {
            self.cancelled.store(true, Ordering::Relaxed);
            self.stop.store(true, Ordering::Relaxed);
            self.close_permits();
        }
        keep_going
    }

    fn fail(&self, error: String) {
        let mut failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        if failure.is_none() && !self.stopped() {
            *failure = Some(error);
        }
        self.stop.store(true, Ordering::Relaxed);
        self.close_permits();
    }

    fn was_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.load(Ordering::Relaxed))
    }
}

#[derive(Clone)]
struct RenderShared {
    constants: Arc<RenderVideoConstants>,
    project: Arc<ProjectConfiguration>,
    recording_meta: Arc<RecordingMeta>,
    studio_meta: Arc<StudioRecordingMeta>,
    recordings: Arc<ProjectRecordingsMeta>,
    fps: u32,
    resolution_base: XY<u32>,
}

#[derive(Clone, Copy)]
struct EncoderSettings {
    video_info: VideoInfo,
    bpp: f32,
    optimize_filesize: bool,
    crf: u8,
    tuning: SoftwareEncoderTuning,
}

impl EncoderSettings {
    fn builder(&self) -> cap_enc_ffmpeg::h264::H264EncoderBuilder {
        let builder = H264Encoder::builder(self.video_info)
            .with_bpp(self.bpp)
            .with_export_settings()
            .with_external_conversion()
            .with_encoder_priority_override(&["libx264"])
            .with_software_tuning(self.tuning);
        if self.optimize_filesize {
            builder.with_crf(self.crf)
        } else {
            builder
        }
    }
}

const STOPPED: &str = "Export cancelled";

struct ChunkFrame {
    frame: ExportFrame,
    _permit: Option<Arc<OwnedSemaphorePermit>>,
}

struct ChunkJob {
    frames: tokio::sync::mpsc::UnboundedReceiver<ChunkFrame>,
    result_tx: mpsc::SyncSender<Result<SpooledChunk, String>>,
    fail_after: Option<u32>,
}

struct SpooledPacket {
    data: Vec<u8>,
    pts: Option<i64>,
    dts: Option<i64>,
    duration: i64,
    is_key: bool,
}

enum SpoolStorage {
    Memory(Vec<SpooledPacket>),
    File(std::io::BufWriter<std::fs::File>, usize),
}

struct Spool {
    storage: SpoolStorage,
    mem_bytes: usize,
    time_base: ffmpeg::Rational,
    first_packet: Option<Vec<u8>>,
}

enum SpooledPackets {
    Memory(Vec<SpooledPacket>),
    File(std::fs::File, usize),
}

struct SpooledChunk {
    packets: SpooledPackets,
    first_packet: Option<Vec<u8>>,
}

fn write_spooled_packet_to_writer(
    writer: &mut impl std::io::Write,
    pkt: &SpooledPacket,
) -> std::io::Result<()> {
    let flags = u8::from(pkt.is_key)
        | (u8::from(pkt.pts.is_some()) << 1)
        | (u8::from(pkt.dts.is_some()) << 2);
    writer.write_all(&[flags])?;
    writer.write_all(&pkt.pts.unwrap_or(0).to_le_bytes())?;
    writer.write_all(&pkt.dts.unwrap_or(0).to_le_bytes())?;
    writer.write_all(&pkt.duration.to_le_bytes())?;
    writer.write_all(&(pkt.data.len() as u32).to_le_bytes())?;
    writer.write_all(&pkt.data)
}

fn read_spooled_packet_from_reader(
    reader: &mut impl std::io::Read,
) -> std::io::Result<SpooledPacket> {
    let mut header = [0u8; 29];
    reader.read_exact(&mut header)?;
    let flags = header[0];
    let is_key = (flags & 1) != 0;
    let has_pts = (flags & 2) != 0;
    let has_dts = (flags & 4) != 0;
    let pts_raw = i64::from_le_bytes(header[1..9].try_into().unwrap());
    let dts_raw = i64::from_le_bytes(header[9..17].try_into().unwrap());
    let duration = i64::from_le_bytes(header[17..25].try_into().unwrap());
    let len = u32::from_le_bytes(header[25..29].try_into().unwrap()) as usize;
    let mut data = vec![0u8; len];
    reader.read_exact(&mut data)?;
    Ok(SpooledPacket {
        data,
        pts: has_pts.then_some(pts_raw),
        dts: has_dts.then_some(dts_raw),
        duration,
        is_key,
    })
}

impl Spool {
    fn new(time_base: ffmpeg::Rational) -> Self {
        Self {
            storage: SpoolStorage::Memory(Vec::with_capacity(128)),
            mem_bytes: 0,
            time_base,
            first_packet: None,
        }
    }

    fn finish(self) -> Result<SpooledChunk, String> {
        let packets = match self.storage {
            SpoolStorage::Memory(packets) => SpooledPackets::Memory(packets),
            SpoolStorage::File(mut writer, count) => {
                use std::io::{Seek, Write};
                writer
                    .flush()
                    .map_err(|error| format!("Failed to flush spooled chunk: {error}"))?;
                let mut file = writer
                    .into_inner()
                    .map_err(|error| format!("Failed to finalize spooled chunk: {error}"))?;
                file.seek(std::io::SeekFrom::Start(0))
                    .map_err(|error| format!("Failed to rewind spooled chunk: {error}"))?;
                SpooledPackets::File(file, count)
            }
        };
        Ok(SpooledChunk {
            packets,
            first_packet: self.first_packet,
        })
    }
}

impl PacketSink for Spool {
    fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
        self.time_base
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        let data = packet.data().unwrap_or_default().to_vec();
        if self.first_packet.is_none() {
            self.first_packet = Some(data.clone());
        }
        let spooled = SpooledPacket {
            data,
            pts: packet.pts(),
            dts: packet.dts(),
            duration: packet.duration(),
            is_key: packet.is_key(),
        };
        let pkt_bytes = spooled.data.len();
        if let SpoolStorage::Memory(packets) = &mut self.storage
            && self.mem_bytes.saturating_add(pkt_bytes) > MAX_MEM_SPOOL_BYTES
        {
            let file = tempfile::tempfile().map_err(|error| {
                warn!(%error, "Turbo chunk spool failed to create temp file");
                ffmpeg::Error::External
            })?;
            let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
            let mut count = 0usize;
            for existing in packets.drain(..) {
                write_spooled_packet_to_writer(&mut writer, &existing).map_err(|error| {
                    warn!(%error, "Turbo chunk spool failed to spill buffered packets");
                    ffmpeg::Error::External
                })?;
                count += 1;
            }
            self.storage = SpoolStorage::File(writer, count);
            self.mem_bytes = 0;
        }
        match &mut self.storage {
            SpoolStorage::Memory(packets) => {
                self.mem_bytes = self.mem_bytes.saturating_add(pkt_bytes);
                packets.push(spooled);
            }
            SpoolStorage::File(writer, count) => {
                write_spooled_packet_to_writer(writer, &spooled).map_err(|error| {
                    warn!(%error, "Turbo chunk spool failed to write packet");
                    ffmpeg::Error::External
                })?;
                *count += 1;
            }
        }
        Ok(())
    }
}

fn fill_input(
    input: &ExportFrame,
    frame: &mut ffmpeg::frame::Video,
    pts: i64,
) -> Result<(), String> {
    match &input.payload {
        ExportFramePayload::Cpu(nv12_data) => {
            fill_nv12_frame_direct(
                frame,
                nv12_data,
                input.width,
                input.height,
                input.y_stride,
                pts,
            );
            Ok(())
        }
        #[cfg(target_os = "linux")]
        ExportFramePayload::Gpu(gpu) => {
            let nv12 = gpu.copy_to_host_nv12(input.width, input.height)?;
            fill_nv12_frame_direct(frame, &nv12, input.width, input.height, input.width, pts);
            Ok(())
        }
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(surface) => {
            fill_nv12_frame_from_surface(frame, surface, input.width, input.height, pts)
                .ok_or_else(|| "failed to lock NV12 surface for encoding".to_string())
        }
    }
}

fn queue_export_frame<S: PacketSink + ?Sized>(
    encoder: &mut H264Encoder,
    input: &ExportFrame,
    reusable_frame: &mut ffmpeg::frame::Video,
    converted: &mut Option<ffmpeg::frame::Video>,
    pts: i64,
    sink: &mut S,
) -> Result<(), String> {
    let wrapped = match &input.payload {
        ExportFramePayload::Cpu(nv12_data) => {
            wrap_nv12_buffer_as_frame(nv12_data, input.width, input.height, input.y_stride, pts)
        }
        #[cfg(target_os = "linux")]
        ExportFramePayload::Gpu(_) => None,
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(_) => None,
    };
    if let Some(mut wrapped) = wrapped {
        return encoder
            .queue_frame_reusable(&mut wrapped, converted, Duration::MAX, sink)
            .map_err(|error| error.to_string());
    }
    fill_input(input, reusable_frame, pts)?;
    encoder
        .queue_frame_reusable(reusable_frame, converted, Duration::MAX, sink)
        .map_err(|error| error.to_string())
}

fn encode_chunk<F: FnMut(u32) -> bool>(
    mut frames: tokio::sync::mpsc::UnboundedReceiver<ChunkFrame>,
    settings: EncoderSettings,
    progress: &Progress<F>,
    fail_after: Option<u32>,
) -> Result<SpooledChunk, String> {
    let mut encoder = settings
        .builder()
        .build_software_detached()
        .map_err(|error| error.to_string())?;
    let mut spool = Spool::new(settings.video_info.time_base);
    let mut frame = ffmpeg::frame::Video::new(
        ffmpeg::format::Pixel::NV12,
        settings.video_info.width,
        settings.video_info.height,
    );
    let mut converted = None;
    while let Some(chunk_frame) = frames.blocking_recv() {
        if progress.stopped() {
            return Err(STOPPED.to_string());
        }
        let input = &chunk_frame.frame;
        if fail_after == Some(input.frame_number) {
            return Err("Injected turbo chunk failure".to_string());
        }
        queue_export_frame(
            &mut encoder,
            input,
            &mut frame,
            &mut converted,
            i64::from(input.frame_number),
            &mut spool,
        )?;
    }
    if progress.stopped() {
        return Err(STOPPED.to_string());
    }
    encoder
        .flush_to(&mut spool)
        .map_err(|error| format!("Video encoding failed: {error}"))?;
    spool.finish()
}

async fn acquire_frame_permit(
    frame: &ExportFrame,
    stream_permits: &Arc<Semaphore>,
    last_cpu_frame: &mut Option<(usize, Arc<OwnedSemaphorePermit>)>,
) -> Option<Arc<OwnedSemaphorePermit>> {
    let cpu_ptr = match &frame.payload {
        ExportFramePayload::Cpu(buf) => Some(buf.ptr_identity()),
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(_) => None,
        #[cfg(target_os = "linux")]
        ExportFramePayload::Gpu(_) => None,
    };
    if frame.is_held_duplicate
        && let Some(ptr) = cpu_ptr
        && let Some((prev_ptr, prev_permit)) = last_cpu_frame.as_ref()
        && *prev_ptr == ptr
    {
        return Some(prev_permit.clone());
    }
    let permit = Arc::new(stream_permits.clone().acquire_owned().await.ok()?);
    *last_cpu_frame = cpu_ptr.map(|ptr| (ptr, permit.clone()));
    Some(permit)
}

type LaterChunkSender = (mpsc::SyncSender<Result<SpooledChunk, String>>, Option<u32>);

struct RenderStreamSpec {
    stream_index: usize,
    shared: RenderShared,
    segments: Vec<RenderSegment>,
    frame_windows: Option<cap_rendering::FrameWindows>,
    preroll: u32,
    sampling: bool,
    chunks: Vec<(usize, Range<u32>)>,
    first_tx: Option<tokio::sync::mpsc::UnboundedSender<ChunkFrame>>,
    later_result_txs: Vec<LaterChunkSender>,
    enforce_chunk_permits: bool,
    screenshot_project_path: Option<PathBuf>,
}

fn spawn_render_and_route<F: FnMut(u32) -> bool + Send + 'static>(
    spec: RenderStreamSpec,
    progress: Arc<Progress<F>>,
) -> std::io::Result<std::thread::JoinHandle<Result<(), String>>> {
    std::thread::Builder::new()
        .name(format!("turbo-render-{}", spec.stream_index))
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let RenderStreamSpec {
                stream_index,
                shared,
                segments,
                frame_windows,
                preroll,
                sampling,
                chunks,
                first_tx,
                later_result_txs,
                enforce_chunk_permits,
                screenshot_project_path,
            } = spec;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            let block_progress = progress.clone();
            let result = runtime.block_on(async move {
                let (render_tx, render_rx) = tokio::sync::mpsc::channel::<ExportFrame>(16);
                let render_progress = block_progress.clone();
                let route_progress = block_progress.clone();
                let stream_permits = route_progress.frame_permits[stream_index].clone();
                let stream_chunk_permits = route_progress.chunk_permits[stream_index].clone();

                let render_future = async {
                    let res = export_render_to_channel(
                        &shared.constants,
                        &shared.project,
                        render_tx,
                        &shared.recording_meta,
                        &shared.studio_meta,
                        segments,
                        shared.fps,
                        shared.resolution_base,
                        &shared.recordings,
                        frame_windows,
                        None,
                        None,
                        move |frame| {
                            if frame < preroll {
                                !render_progress.stopped()
                            } else {
                                render_progress.frame_rendered()
                            }
                        },
                        screenshot_project_path,
                    )
                    .await
                    .map_err(|error| match error {
                        cap_rendering::RenderingError::ImageLoadError(message)
                            if message == STOPPED =>
                        {
                            STOPPED.to_string()
                        }
                        error => error.to_string(),
                    });
                    if let Err(error) = &res
                        && error != STOPPED
                    {
                        block_progress.fail(error.clone());
                    }
                    res
                };

                let route_future = async move {
                    let mut render_rx = render_rx;
                    let mut first_tx = first_tx;
                    let mut later_iter = later_result_txs.into_iter();
                    let mut local_idx = 0usize;
                    let mut active_tx: Option<tokio::sync::mpsc::UnboundedSender<ChunkFrame>> =
                        None;
                    let mut last_cpu_frame: Option<(usize, Arc<OwnedSemaphorePermit>)> = None;
                    let mut received = 0u32;
                    let base_frame = chunks.first().map_or(0, |(_, r)| r.start);

                    while let Some(mut frame) = render_rx.recv().await {
                        if route_progress.stopped() {
                            drop(render_rx);
                            route_progress.work_queue.finish_producer();
                            return Err(STOPPED.to_string());
                        }
                        if received < preroll {
                            received += 1;
                            continue;
                        }
                        let frame_index = base_frame + (received - preroll);
                        received += 1;

                        if sampling || (chunks.len() == 1 && first_tx.is_some()) {
                            let Some(permit) =
                                acquire_frame_permit(&frame, &stream_permits, &mut last_cpu_frame)
                                    .await
                            else {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            };
                            if let Some(tx) = first_tx.as_ref()
                                && tx
                                    .send(ChunkFrame {
                                        frame,
                                        _permit: Some(permit),
                                    })
                                    .is_err()
                            {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            }
                            continue;
                        }

                        while local_idx < chunks.len() && frame_index >= chunks[local_idx].1.end {
                            active_tx.take();
                            if chunks[local_idx].0 == 0 {
                                first_tx.take();
                            }
                            local_idx += 1;
                        }
                        if local_idx >= chunks.len() {
                            break;
                        }

                        let (global_chunk_idx, ref chunk_range) = chunks[local_idx];
                        frame.frame_number = frame_index - chunk_range.start;

                        if global_chunk_idx == 0 {
                            let Some(permit) =
                                acquire_frame_permit(&frame, &stream_permits, &mut last_cpu_frame)
                                    .await
                            else {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            };
                            let Some(tx) = first_tx.as_ref() else {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            };
                            if tx
                                .send(ChunkFrame {
                                    frame,
                                    _permit: Some(permit),
                                })
                                .is_err()
                            {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            }
                        } else {
                            if active_tx.is_none() {
                                if enforce_chunk_permits {
                                    let Ok(chunk_permit) =
                                        stream_chunk_permits.clone().acquire_owned().await
                                    else {
                                        drop(render_rx);
                                        route_progress.work_queue.finish_producer();
                                        return Err(STOPPED.to_string());
                                    };
                                    chunk_permit.forget();
                                }
                                let Some((result_tx, fail_after)) = later_iter.next() else {
                                    drop(render_rx);
                                    route_progress.work_queue.finish_producer();
                                    return Err("Turbo chunk schedule mismatch".to_string());
                                };
                                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                                if !route_progress.work_queue.push(
                                    global_chunk_idx,
                                    ChunkJob {
                                        frames: rx,
                                        result_tx,
                                        fail_after,
                                    },
                                ) {
                                    drop(render_rx);
                                    route_progress.work_queue.finish_producer();
                                    return Err(STOPPED.to_string());
                                }
                                active_tx = Some(tx);
                            }
                            let Some(permit) =
                                acquire_frame_permit(&frame, &stream_permits, &mut last_cpu_frame)
                                    .await
                            else {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            };
                            if let Some(tx) = active_tx.as_ref()
                                && tx
                                    .send(ChunkFrame {
                                        frame,
                                        _permit: Some(permit),
                                    })
                                    .is_err()
                            {
                                drop(render_rx);
                                route_progress.work_queue.finish_producer();
                                return Err(STOPPED.to_string());
                            }
                        }

                        if frame_index + 1 == chunk_range.end {
                            active_tx.take();
                            if global_chunk_idx == 0 {
                                first_tx.take();
                            }
                            local_idx += 1;
                        }
                    }

                    drop(render_rx);
                    drop(active_tx);
                    drop(first_tx);
                    route_progress.work_queue.finish_producer();
                    Ok(())
                };

                let (render_res, route_res) = tokio::join!(render_future, route_future);
                match (render_res, route_res) {
                    (Ok(()), Ok(())) => Ok(()),
                    (Err(error), _) if error != STOPPED => Err(error),
                    (_, Err(error)) if error != STOPPED => Err(error),
                    (Err(error), _) => Err(error),
                    (_, Err(error)) => Err(error),
                }
            });
            if let Err(error) = &result
                && error != STOPPED
            {
                progress.fail(error.clone());
            }
            result
        })
}

struct FirstPacketSink<'a> {
    output: &'a mut ffmpeg::format::context::Output,
    first: Option<Vec<u8>>,
}

impl PacketSink for FirstPacketSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.first.is_none() {
            self.first = Some(packet.data().unwrap_or_default().to_vec());
        }
        packet.write_interleaved(self.output)
    }
}

fn parameter_sets(access_unit: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 <= access_unit.len() {
        if access_unit[index] == 0 && access_unit[index + 1] == 0 && access_unit[index + 2] == 1 {
            starts.push(index + 3);
            index += 3;
        } else {
            index += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(position, &start)| {
            let mut end = starts
                .get(position + 1)
                .map_or(access_unit.len(), |next| next - 3);
            while end > start && access_unit[end - 1] == 0 {
                end -= 1;
            }
            let unit = &access_unit[start..end];
            unit.first()
                .is_some_and(|header| matches!(header & 0x1f, 7 | 8))
                .then_some(unit)
        })
        .collect()
}

fn same_parameter_sets(first: Option<&[u8]>, other: Option<&[u8]>) -> bool {
    match (first, other) {
        (Some(first), Some(other)) => {
            let sets = parameter_sets(first);
            !sets.is_empty() && sets == parameter_sets(other)
        }
        _ => false,
    }
}

struct AudioOutput {
    worker: ExportAudioWorker,
}

impl AudioOutput {
    fn write_through(
        &mut self,
        frame: u32,
        output: &mut ffmpeg::format::context::Output,
    ) -> Result<(), Mp4PipelineError> {
        let worker = &mut self.worker;
        while worker.completed <= frame {
            let packets = if frame - worker.completed >= worker.lag_limit {
                worker.packets.recv().ok()
            } else {
                match worker.packets.try_recv() {
                    Ok(packets) => Some(packets),
                    Err(mpsc::TryRecvError::Empty) => return Ok(()),
                    Err(mpsc::TryRecvError::Disconnected) => None,
                }
            };
            let Some(packets) = packets else {
                return Err(worker
                    .thread
                    .take()
                    .and_then(|thread| join_audio_thread(thread).err())
                    .unwrap_or_else(|| {
                        Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
                    }));
            };
            worker.completed += 1;
            for packet in packets {
                packet
                    .write_interleaved(output)
                    .map_err(|error| Mp4PipelineError::Failure(error.to_string()))?;
            }
        }
        Ok(())
    }

    fn finish(self, output: &mut ffmpeg::format::context::Output) -> Result<(), Mp4PipelineError> {
        let ExportAudioWorker {
            jobs,
            packets,
            thread,
            ..
        } = self.worker;
        drop(jobs);
        for batch in packets.iter() {
            for packet in batch {
                packet
                    .write_interleaved(output)
                    .map_err(|error| Mp4PipelineError::Failure(error.to_string()))?;
            }
        }
        let thread = thread.ok_or_else(|| {
            Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
        })?;
        join_audio_thread(thread)?
            .flush(output)
            .map_err(|error| Mp4PipelineError::Failure(format!("Audio encoding failed: {error}")))
    }
}

type LaterChunkEntry = (u32, usize, mpsc::Receiver<Result<SpooledChunk, String>>);

struct StitchInput {
    path: PathBuf,
    reserved_encoder_path: Option<crate::ReservedEncoderPath>,
    settings: EncoderSettings,
    total_frames: u32,
    first_chunk: tokio::sync::mpsc::UnboundedReceiver<ChunkFrame>,
    first_fail_after: Option<u32>,
    later_chunks: Vec<LaterChunkEntry>,
    enforce_chunk_permits: bool,
    audio: Option<(ExportAudioSource, ProjectConfiguration)>,
    streaming_audio: Option<ExportAudioRenderer>,
    sample_timing: Option<Arc<SampleTiming>>,
}

fn stitch<F: FnMut(u32) -> bool>(
    input: StitchInput,
    progress: &Progress<F>,
) -> Result<(), Mp4PipelineError> {
    let StitchInput {
        path,
        reserved_encoder_path,
        settings,
        total_frames,
        mut first_chunk,
        first_fail_after,
        later_chunks,
        enforce_chunk_permits,
        audio,
        mut streaming_audio,
        sample_timing,
    } = input;
    let sampled = sample_timing.is_some();
    let stopped = || {
        if progress.stopped() {
            Err(Mp4PipelineError::Interrupted)
        } else {
            Ok(())
        }
    };
    let failure = |error: String| Mp4PipelineError::Failure(error);

    let first_frame = first_chunk.blocking_recv();
    stopped()?;
    if let Some(reserved) = &reserved_encoder_path {
        crate::check_reserved_path(reserved).map_err(|error| failure(error.to_string()))?;
    }
    let mut output = if let Some(reserved) = &reserved_encoder_path {
        ffmpeg::format::output_as::<std::path::Path>(reserved, "mp4")
    } else {
        let mut path = path;
        path.set_extension("mp4");
        ffmpeg::format::output(&path)
    }
    .map_err(|error| failure(error.to_string()))?;
    let mut encoder = settings
        .builder()
        .build(&mut output)
        .map_err(|error| failure(error.to_string()))?;
    if let Some(timing) = &sample_timing {
        encoder.set_packet_stats(timing.packet_stats());
    }
    let audio_encoder = match &audio {
        Some(_) => Some(
            cap_enc_ffmpeg::aac::AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|error| failure(error.to_string()))?,
        ),
        None => None,
    };
    let mut options = ffmpeg::Dictionary::new();
    if !sampled && !settings.optimize_filesize && total_frames > 0 {
        let fps = settings.video_info.frame_rate.0.max(1) as u64;
        let duration_secs = (u64::from(total_frames) / fps).saturating_add(1);
        let moov_size = (u64::from(total_frames)
            .saturating_mul(64)
            .saturating_add(duration_secs.saturating_mul(1024))
            .saturating_add(65_536))
        .min(64 * 1024 * 1024);
        options.set("moov_size", &moov_size.to_string());
    } else {
        options.set("movflags", "+faststart");
    }
    output
        .write_header_with(options)
        .map(|_| ())
        .map_err(|error| failure(error.to_string()))?;

    let mut audio_output = match (audio, audio_encoder) {
        (Some((source, project)), Some(audio_encoder)) => {
            let stream_time_base = output.stream_time_base(audio_encoder.stream_index());
            let stop = progress.stop.clone();
            let user = progress.user.clone();
            let mut worker = ExportAudioWorker::spawn(
                stream_time_base,
                audio_encoder,
                source,
                ExportAudioTimeline {
                    project,
                    fps: settings.video_info.frame_rate.0 as u32,
                    sampled,
                },
                move || {
                    stop.load(Ordering::Relaxed)
                        || user
                            .as_ref()
                            .is_some_and(|user| user.load(Ordering::Relaxed))
                },
            )?;
            if !sampled {
                for frame in 0..total_frames {
                    worker.request(frame, frame);
                }
            }
            Some(AudioOutput { worker })
        }
        _ => None,
    };

    let mut frame = ffmpeg::frame::Video::new(
        ffmpeg::format::Pixel::NV12,
        settings.video_info.width,
        settings.video_info.height,
    );
    let mut converted = None;
    let mut sink = FirstPacketSink {
        output: &mut output,
        first: None,
    };
    let mut written = 0u32;
    for chunk_frame in first_frame
        .into_iter()
        .chain(std::iter::from_fn(|| first_chunk.blocking_recv()))
    {
        stopped()?;
        let input = &chunk_frame.frame;
        if first_fail_after == Some(input.frame_number) {
            return Err(failure("Injected turbo chunk failure".to_string()));
        }
        if sample_timing
            .as_ref()
            .is_some_and(|timing| timing.is_cancelled())
        {
            return Err(Mp4PipelineError::Interrupted);
        }
        if sampled && let Some(audio) = &mut audio_output {
            audio.worker.request(written, input.timeline_frame);
        }
        queue_export_frame(
            &mut encoder,
            input,
            &mut frame,
            &mut converted,
            i64::from(input.frame_number),
            &mut sink,
        )
        .map_err(failure)?;
        if let Some(audio) = &mut audio_output {
            audio.write_through(written, &mut *sink.output)?;
        }
        if let Some(timing) = &sample_timing {
            timing.record_frame(input.timeline_frame);
        }
        written += 1;
    }
    stopped()?;
    encoder
        .flush_to(&mut sink)
        .map_err(|error| failure(format!("Video encoding failed: {error}")))?;
    let first_packet = sink.first.take();

    let video_time_base = settings.video_info.time_base;
    let stream_time_base = output.stream_time_base(0);
    for (start, stream_index, chunk_rx) in later_chunks {
        if written != start {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} follows {written} written frames"
            )));
        }
        let chunk = chunk_rx
            .recv()
            .map_err(|_| failure("Turbo chunk ended without a result".to_string()))?
            .map_err(failure)?;
        stopped()?;
        if !same_parameter_sets(first_packet.as_deref(), chunk.first_packet.as_deref()) {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} has different H.264 parameter sets"
            )));
        }
        let offset = i64::from(start);
        let mut write_spooled = |spooled: SpooledPacket| -> Result<(), Mp4PipelineError> {
            let mut packet = ffmpeg::Packet::copy(&spooled.data);
            packet.set_pts(spooled.pts.map(|pts| pts + offset));
            packet.set_dts(spooled.dts.map(|dts| dts + offset));
            packet.set_duration(spooled.duration);
            if spooled.is_key {
                packet.set_flags(ffmpeg::packet::Flags::KEY);
            }
            packet.set_stream(0);
            packet.rescale_ts(video_time_base, stream_time_base);
            packet
                .write_interleaved(&mut output)
                .map_err(|error| failure(error.to_string()))?;
            if let Some(audio) = &mut audio_output {
                audio.write_through(written, &mut output)?;
            }
            written += 1;
            Ok(())
        };
        match chunk.packets {
            SpooledPackets::Memory(packets) => {
                for spooled in packets {
                    write_spooled(spooled)?;
                }
            }
            SpooledPackets::File(file, count) => {
                let mut reader = std::io::BufReader::with_capacity(256 * 1024, file);
                for _ in 0..count {
                    let spooled =
                        read_spooled_packet_from_reader(&mut reader).map_err(|error| {
                            failure(format!("Failed to read spooled chunk: {error}"))
                        })?;
                    write_spooled(spooled)?;
                }
            }
        }
        if enforce_chunk_permits {
            progress.chunk_permits[stream_index].add_permits(1);
        }
    }
    if !sampled && written != total_frames {
        return Err(failure(format!(
            "Turbo export wrote {written} of {total_frames} frames"
        )));
    }

    match audio_output {
        Some(audio) => audio.finish(&mut output)?,
        None => {
            if let Some(audio) = &mut streaming_audio {
                audio.validate_to_end().map_err(Mp4PipelineError::from)?;
            }
        }
    }
    stopped()?;
    output
        .write_trailer()
        .map_err(|error| failure(error.to_string()))
}

pub(crate) async fn export_sampled(
    settings: Mp4ExportSettings,
    mut base: ExporterBase,
    on_progress: impl FnMut(u32) -> bool + Send + 'static,
) -> Result<PathBuf, String> {
    match export(
        settings,
        &mut base,
        TurboOptions {
            chunks: Some(1),
            strict: true,
        },
        Arc::new(Mutex::new(on_progress)),
    )
    .await
    {
        Ok(path) => Ok(path),
        Err(TurboError::Cancelled) => Err(STOPPED.to_string()),
        Err(TurboError::Failed(error)) => Err(error),
    }
}

pub(crate) async fn export<F: FnMut(u32) -> bool + Send + 'static>(
    settings: Mp4ExportSettings,
    base: &mut ExporterBase,
    options: TurboOptions,
    on_progress: Arc<Mutex<F>>,
) -> Result<PathBuf, TurboError> {
    let fps = settings.fps;
    let output_size = ProjectUniforms::get_output_size(
        &base.render_constants.options,
        &base.project_config,
        settings.resolution_base,
    );
    let total_frames = base.total_frames(fps);
    let cores = std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4);
    let sample_windows = base.sample_windows.clone();
    let requested_chunks = if sample_windows.is_some() {
        Some(1)
    } else {
        options.chunks
    };
    let plan = plan(total_frames, fps, cores, requested_chunks);
    let frame_bytes = (output_size.0 as usize)
        .saturating_mul(output_size.1 as usize)
        .saturating_mul(3)
        / 2;
    let max_workers = if settings.optimize_filesize {
        (cores / 3).clamp(4, 10)
    } else {
        plan.chunks.len()
    };
    let chunks = schedule_chunks(&plan, fps, settings.optimize_filesize, max_workers);

    let desired_streams = if sample_windows.is_none()
        && !base.render_constants.is_software_adapter
        && cores >= 8
        && chunks.len() >= 4
        && total_frames >= 240
    {
        2usize.min(chunks.len())
    } else {
        1
    };

    let mut extra_segments: Vec<Vec<SegmentMedia>> = Vec::new();
    if desired_streams > 1 {
        let forward = crate::reads_recordings_forward(&base.project_config);
        let opens = (1..desired_streams).map(|_| {
            cap_editor::create_segments_without_audio(
                &base.recording_meta,
                &base.studio_meta,
                settings.force_ffmpeg_decoder,
            )
        });
        match futures::future::try_join_all(opens).await {
            Ok(opened) => {
                if forward {
                    for segs in &opened {
                        for seg in segs {
                            seg.decoders.prefer_sequential_access();
                        }
                    }
                }
                extra_segments = opened;
            }
            Err(error) => {
                warn!(%error, "Extra turbo render stream decoders unavailable, using single render stream");
            }
        }
    }
    let render_streams = 1 + extra_segments.len();
    let stream_constants = vec![base.render_constants.clone(); render_streams];
    let chunk_groups = partition_chunk_groups(&chunks, render_streams);
    let worker_count = max_workers.min(chunks.len().saturating_sub(1));
    let enc_cores = cores.saturating_sub(render_streams * 2).max(2);
    let encoder_threads = if worker_count > 0 {
        (enc_cores / worker_count).clamp(2, 4)
    } else {
        plan.threads.min(enc_cores)
    };
    info!(
        streams = render_streams,
        chunks = chunks.len(),
        workers = worker_count,
        threads = encoder_threads,
        total_frames,
        "Exporting mp4 with turbo"
    );

    let mut video_info =
        VideoInfo::from_raw(RawVideoFormat::Nv12, output_size.0, output_size.1, fps);
    video_info.time_base = ffmpeg::Rational::new(1, fps as i32);
    let bpp = settings.effective_bpp();
    let encoder_settings = EncoderSettings {
        video_info,
        bpp,
        optimize_filesize: settings.optimize_filesize,
        crf: settings.compression.crf_value(),
        tuning: SoftwareEncoderTuning {
            threads: encoder_threads,
            capped_crf: (!settings.optimize_filesize).then(|| constant_quality(bpp, fps)),
            preset: Some(if settings.optimize_filesize {
                "medium"
            } else {
                "veryfast"
            }),
        },
    };

    let output_path = base.output_path.clone();
    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = base
        .streaming_audio
        .take()
        .map(|audio| audio.with_input_sounds(input_sounds.clone()));
    let audio_control = base.audio_cancellation.take();
    let temporary_output = base.staged_output.clone();
    let user_cancellation = base.user_cancellation.clone();
    let stop = audio_control
        .as_ref()
        .map(|control| control.stop.clone())
        .unwrap_or_default();
    let min_total_in_flight = render_streams.max(1) * MIN_IN_FLIGHT_FRAMES_PER_STREAM;
    let total_in_flight =
        (MAX_IN_FLIGHT_BYTES / frame_bytes.max(1)).clamp(min_total_in_flight, MAX_IN_FLIGHT_FRAMES);
    let per_stream_in_flight =
        (total_in_flight / render_streams.max(1)).max(MIN_IN_FLIGHT_FRAMES_PER_STREAM);
    let enforce_chunk_permits = chunks.len() > worker_count + 2;
    let per_stream_chunk_slots = worker_count.max(2);
    let work_queue = Arc::new(PriorityWorkQueue::new(render_streams));
    let frame_permits = (0..render_streams)
        .map(|_| Arc::new(Semaphore::new(per_stream_in_flight)))
        .collect();
    let chunk_permits = (0..render_streams)
        .map(|_| Arc::new(Semaphore::new(per_stream_chunk_slots)))
        .collect();
    let progress = Arc::new(Progress {
        frames: Mutex::new((0, move |frame| {
            (on_progress.lock().unwrap_or_else(PoisonError::into_inner))(frame)
        })),
        stop: stop.clone(),
        user: user_cancellation,
        cancelled: AtomicBool::new(false),
        failure: Mutex::new(None),
        frame_permits,
        chunk_permits,
        work_queue: work_queue.clone(),
    });

    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let audio_validation = unused_audio.map(|validation| {
        let stop = stop.clone();
        let progress = progress.clone();
        tokio::task::spawn_blocking(move || {
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
                progress.close_permits();
            }
            result
        })
    });

    let audio_segments = get_audio_segments(&base.segments).await;
    let music = load_music_tracks_uncached(&base.project_config, &base.project_path);
    let has_recording_audio = audio_segments
        .first()
        .filter(|_| !base.project_config.audio.mute)
        .is_some();
    let audio = (has_recording_audio || !music.is_empty() || input_sounds.is_some()).then(|| {
        let source = match streaming_audio.take() {
            Some(audio) => ExportAudioSource::Streaming(audio),
            None => ExportAudioSource::Renderer(
                AudioRenderer::new(audio_segments)
                    .with_music(music)
                    .with_input_sounds(input_sounds),
            ),
        };
        (source, base.project_config.clone())
    });

    let project_arc = Arc::new(base.project_config.clone());
    let recording_meta_arc = Arc::new(base.recording_meta.clone());
    let studio_meta_arc = Arc::new(base.studio_meta.clone());
    let render_segments = |segments: &[SegmentMedia]| {
        segments
            .iter()
            .map(|segment| RenderSegment {
                cursor: segment.cursor.clone(),
                hover_changes: segment.hover_changes.clone(),
                keyboard: segment.keyboard.clone(),
                decoders: segment.decoders.clone(),
                render_display: true,
            })
            .collect::<Vec<_>>()
    };

    let (first_tx, first_chunk) = tokio::sync::mpsc::unbounded_channel::<ChunkFrame>();
    let mut later_chunks = Vec::with_capacity(chunks.len().saturating_sub(1));
    let mut all_later_txs = Vec::with_capacity(chunks.len().saturating_sub(1));
    for (index, frames) in chunks.iter().skip(1).enumerate() {
        let global_chunk_idx = index + 1;
        let stream_index = chunk_groups
            .iter()
            .position(|group| group.contains(&global_chunk_idx))
            .unwrap_or(0);
        #[cfg(feature = "test-hooks")]
        let fail_after = (base.turbo_chunk_failure == Some(global_chunk_idx)).then_some(2);
        #[cfg(not(feature = "test-hooks"))]
        let fail_after = {
            let _ = index;
            None
        };
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        later_chunks.push((frames.start, stream_index, result_rx));
        all_later_txs.push(Some((result_tx, fail_after)));
    }

    let spawn_failure = |error: std::io::Error| {
        stop.store(true, Ordering::Relaxed);
        progress.close_permits();
        TurboError::Failed(format!("Could not start a turbo export thread: {error}"))
    };

    let mut encoders = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let work_queue = work_queue.clone();
        let worker_progress = progress.clone();
        encoders.push(
            std::thread::Builder::new()
                .name("turbo-encode".to_string())
                .spawn(move || {
                    while let Some(job) = work_queue.pop() {
                        let result = encode_chunk(
                            job.frames,
                            encoder_settings,
                            &worker_progress,
                            job.fail_after,
                        );
                        if let Err(error) = &result
                            && error != STOPPED
                        {
                            worker_progress.fail(error.clone());
                        }
                        let _ = job.result_tx.send(result);
                    }
                })
                .map_err(spawn_failure)?,
        );
    }

    let needs_preroll = base.project_config.camera.background_blur.is_active();
    let mut renders = Vec::with_capacity(render_streams);
    let mut first_tx_opt = Some(first_tx);
    for (stream_idx, (constants, group)) in stream_constants
        .into_iter()
        .zip(chunk_groups.into_iter())
        .enumerate()
    {
        let group_chunks: Vec<(usize, Range<u32>)> = group
            .clone()
            .map(|global_idx| (global_idx, chunks[global_idx].clone()))
            .collect();
        let group_start = group_chunks.first().map_or(0, |(_, r)| r.start);
        let group_end = group_chunks.last().map_or(0, |(_, r)| r.end);
        let preroll = if stream_idx > 0 && needs_preroll {
            preroll_frames(fps, group_start)
        } else {
            0
        };
        let frame_windows = if let Some(windows) = sample_windows.clone() {
            Some(windows)
        } else if render_streams > 1 {
            Some(cap_rendering::FrameWindows::new(
                std::iter::once(group_start - preroll..group_end).collect(),
            ))
        } else {
            None
        };
        let segs = if stream_idx == 0 {
            render_segments(&base.segments)
        } else {
            render_segments(&extra_segments[stream_idx - 1])
        };
        let mut group_later_txs = Vec::new();
        for (global_idx, _) in &group_chunks {
            if *global_idx > 0
                && let Some(entry) = all_later_txs[*global_idx - 1].take()
            {
                group_later_txs.push(entry);
            }
        }
        let shared = RenderShared {
            constants,
            project: project_arc.clone(),
            recording_meta: recording_meta_arc.clone(),
            studio_meta: studio_meta_arc.clone(),
            recordings: base.recordings.clone(),
            fps,
            resolution_base: settings.resolution_base,
        };
        let spec = RenderStreamSpec {
            stream_index: stream_idx,
            shared,
            segments: segs,
            frame_windows,
            preroll,
            sampling: sample_windows.is_some(),
            chunks: group_chunks,
            first_tx: if stream_idx == 0 {
                first_tx_opt.take()
            } else {
                None
            },
            later_result_txs: group_later_txs,
            enforce_chunk_permits,
            screenshot_project_path: (stream_idx == 0
                && sample_windows.is_none()
                && base.reserved_encoder_path.is_none())
            .then(|| base.project_path.clone()),
        };
        renders.push(spawn_render_and_route(spec, progress.clone()).map_err(spawn_failure)?);
    }

    let encoder_output_path = temporary_output
        .as_ref()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| output_path.clone());
    #[cfg(feature = "test-hooks")]
    let first_fail_after = (base.turbo_chunk_failure == Some(0)).then_some(2);
    #[cfg(not(feature = "test-hooks"))]
    let first_fail_after = None;
    let reserved_encoder_path = base.reserved_encoder_path.clone();
    let stitch_input = StitchInput {
        path: encoder_output_path,
        reserved_encoder_path,
        settings: encoder_settings,
        total_frames,
        first_chunk,
        first_fail_after,
        later_chunks,
        enforce_chunk_permits,
        audio,
        streaming_audio,
        sample_timing: base.sample_timing.clone(),
    };
    let stitch_progress = progress.clone();
    let stitch_temporary_output = temporary_output.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _temporary_output_guard = stitch_temporary_output;
        let stitched = stitch(stitch_input, &stitch_progress);
        if let Err(
            Mp4PipelineError::Failure(error)
            | Mp4PipelineError::AudioSourceFailure { message: error, .. },
        ) = &stitched
        {
            stitch_progress.fail(error.clone());
        } else if stitched.is_err() {
            stitch_progress.stop.store(true, Ordering::Relaxed);
            stitch_progress.close_permits();
        }
        let mut errors = vec![stitched.err()];
        for render in renders {
            errors.push(match render.join() {
                Ok(Ok(())) => None,
                Ok(Err(error)) if error == STOPPED => Some(Mp4PipelineError::Interrupted),
                Ok(Err(error)) => Some(Mp4PipelineError::Failure(error)),
                Err(_) => Some(Mp4PipelineError::Failure(
                    "Turbo render thread panicked".to_string(),
                )),
            });
        }
        for encoder in encoders {
            if encoder.join().is_err() {
                errors.push(Some(Mp4PipelineError::Failure(
                    "Turbo encoder thread panicked".to_string(),
                )));
            }
        }
        errors
    })
    .await
    .map_err(|error| TurboError::Failed(error.to_string()))?;
    let validation = match audio_validation {
        Some(task) => task
            .await
            .map_err(|error| Mp4PipelineError::Failure(error.to_string()))
            .and_then(|result| result)
            .err(),
        None => None,
    };
    drop(extra_segments);

    let mut errors = result.into_iter().flatten().chain(validation);
    let error = errors.find(|error| !matches!(error, Mp4PipelineError::Interrupted));
    if progress.was_cancelled() {
        return Err(TurboError::Cancelled);
    }
    let first_failure = progress
        .failure
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    if let Some(error) = first_failure {
        return Err(TurboError::Failed(error));
    }
    if let Some(error) = error {
        return Err(TurboError::Failed(error.message()));
    }
    if progress.stopped() {
        return Err(TurboError::Failed(
            "Turbo export stopped before it finished".to_string(),
        ));
    }
    drop(audio_control);
    Ok(output_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_cover_every_frame_in_order() {
        for (total, fps, cores, requested) in [
            (2312, 60, 10, None),
            (2312, 60, 10, Some(3)),
            (100, 30, 16, None),
            (7, 30, 16, Some(4)),
            (100_000, 60, 64, None),
        ] {
            let plan = plan(total, fps, cores, requested);
            assert!(!plan.chunks.is_empty() && plan.chunks.len() <= MAX_CHUNKS);
            assert_eq!(plan.chunks[0].start, 0);
            assert_eq!(plan.chunks.last().unwrap().end, total);
            for pair in plan.chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
                assert!(pair[0].len().abs_diff(pair[1].len()) <= 1);
            }
            assert!(plan.threads >= 1);
        }
    }

    #[test]
    fn short_exports_stay_in_one_chunk_unless_asked() {
        assert_eq!(plan(60 * 7, 60, 16, None).chunks.len(), 1);
        assert_eq!(plan(60 * 8, 60, 16, None).chunks.len(), 2);
        assert_eq!(plan(60 * 7, 60, 16, Some(3)).chunks.len(), 3);
        assert_eq!(plan(2, 60, 16, Some(3)).chunks, vec![0..1, 1..2]);
        assert_eq!(plan(0, 60, 16, None).chunks, vec![0..0]);
    }

    #[test]
    fn scheduled_chunks_and_groups_cover_every_frame_in_order() {
        for (total, fps) in [(900, 60), (18_000, 60), (420, 60)] {
            let plan = plan(total, fps, 32, None);
            let chunks = schedule_chunks(&plan, fps, false, plan.chunks.len());
            assert!(!chunks.is_empty());
            assert_eq!(chunks[0].start, 0);
            assert_eq!(chunks.last().unwrap().end, total);
            for pair in chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
            let groups = partition_chunk_groups(&chunks, 3);
            assert_eq!(groups.first().unwrap().start, 0);
            assert_eq!(groups.last().unwrap().end, chunks.len());
            for pair in groups.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
        }
    }

    #[test]
    fn preroll_covers_mask_smoothing_without_reaching_before_the_timeline() {
        assert_eq!(preroll_frames(60, 1000), 30);
        assert_eq!(preroll_frames(15, 1000), 16);
        assert_eq!(preroll_frames(30, 10), 10);
        assert_eq!(preroll_frames(30, 0), 0);
    }

    #[test]
    fn constant_quality_follows_the_presets() {
        for (compression, crf) in [
            (ExportCompression::Maximum, 15),
            (ExportCompression::Social, 18),
            (ExportCompression::Web, 20),
            (ExportCompression::Potato, 22),
        ] {
            assert_eq!(constant_quality(compression.bits_per_pixel(), 30), crf);
            assert_eq!(constant_quality(compression.bits_per_pixel(), 60), crf - 3);
            assert_eq!(constant_quality(compression.bits_per_pixel(), 15), crf + 2);
        }
        assert_eq!(constant_quality(1.0, 30), 15);
        assert_eq!(constant_quality(0.01, 30), 22);
        assert_eq!(constant_quality(0.0, 30), 22);
        assert_eq!(constant_quality(0.3, 120), 12);
        assert!((15..=22).contains(&constant_quality(0.2, 30)));
    }

    #[test]
    fn parameter_sets_compare_sps_and_pps_only() {
        let unit = |nal: &[u8]| [&[0u8, 0, 0, 1][..], nal].concat();
        let sps = [0x67, 0x64, 0x00, 0x28];
        let pps = [0x68, 0xee, 0x3c, 0x80];
        let sei = [0x06, 0x05, 0x01];
        let first = [unit(&sps), unit(&pps), unit(&sei), unit(&[0x65, 1, 2])].concat();
        let other = [
            unit(&sps),
            unit(&pps),
            unit(&[0x06, 0x09]),
            unit(&[0x65, 3]),
        ]
        .concat();
        assert_eq!(parameter_sets(&first), vec![&sps[..], &pps[..]]);
        assert!(same_parameter_sets(Some(&first), Some(&other)));
        let changed = [unit(&[0x67, 0x4d, 0x00, 0x28]), unit(&pps)].concat();
        assert!(!same_parameter_sets(Some(&first), Some(&changed)));
        assert!(!same_parameter_sets(Some(&first), None));
        assert!(!same_parameter_sets(Some(&[0x65, 1]), Some(&[0x65, 1])));
    }
}
