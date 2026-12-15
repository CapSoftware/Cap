//! Turbo export: the timeline is split into contiguous chunks that render and
//! encode at the same time, each with its own decoders, render loop and
//! libx264 encoder, so decode, GPU and every CPU core stay busy. Chunk 0
//! encodes straight into the output like a standard export; later chunks
//! spool their packets to temporary files that are appended in order.
//!
//! libx264 runs in constant quality capped at the export's bitrate. On Apple
//! silicon the single hardware encoder is the standard export's ceiling,
//! while libx264 across all cores is 2-3x faster at matching quality.

use super::chunk_plan;
use super::turbo_cache::{ChunkCacheHandle, ChunkKeyContext, commit_spool};
use super::*;
use crate::{
    cache::{CachedChunk, ExportCache},
    estimates::SampleTiming,
    export_key::ExportIdentity,
};
use cap_editor::{InputSounds, SegmentMedia};
use cap_enc_ffmpeg::{PacketSink, h264::SoftwareEncoderTuning};
use cap_project::{ProjectConfiguration, RecordingMeta, StudioRecordingMeta};
use cap_rendering::{ProjectRecordingsMeta, RenderVideoConstants};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Seek, Write},
    ops::Range,
    sync::mpsc,
};

const MAX_CHUNKS: usize = 4;
const CORES_PER_CHUNK: usize = 4;

/// Frames a later chunk renders and discards before its first frame, so
/// state carried from frame to frame (the camera blur's mask smoothing)
/// matches a standard export's at the seam.
pub(crate) fn preroll_frames(fps: u32, start: u32) -> u32 {
    (fps / 2).max(16).min(start)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TurboOptions {
    /// Overrides how many chunks run at once, however short they get.
    pub chunks: Option<usize>,
    /// Returns the turbo pipeline's error instead of exporting again with
    /// the standard pipeline.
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
    workers: usize,
    threads: usize,
}

fn plan(
    project: &ProjectConfiguration,
    total_frames: u32,
    fps: u32,
    cores: usize,
    requested: Option<usize>,
) -> TurboPlan {
    let workers = match requested {
        Some(count) => count.clamp(1, MAX_CHUNKS),
        None => (cores / CORES_PER_CHUNK).clamp(1, MAX_CHUNKS),
    }
    .min(total_frames.max(1) as usize);
    TurboPlan {
        chunks: chunk_plan::plan_chunks(project, fps, total_frames),
        workers,
        threads: (cores / workers.max(1)).max(1),
    }
}

/// libx264 constant quality per bits per pixel and frame rate. Each preset's
/// value matched or beat the hardware encoder's SSIM and PSNR at that preset
/// against a lossless render of real recordings, at a smaller file, at 15, 30
/// and 60 fps. At 60 fps the hardware encoder spends its higher bitrate on
/// repeated source frames that libx264 makes nearly free, so matching it
/// takes 3 steps more quality; at 15 fps 2 steps less still beats it.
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

struct Progress<F> {
    frames: Mutex<(u32, F)>,
    stop: Arc<AtomicBool>,
    user: Option<Arc<AtomicBool>>,
    cancelled: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl<F: FnMut(u32) -> bool> Progress<F> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
            || self
                .user
                .as_ref()
                .is_some_and(|user| user.load(Ordering::Relaxed))
    }

    fn frame_rendered(&self) -> bool {
        if self.stopped() {
            return false;
        }
        let mut frames = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let (rendered, on_progress) = &mut *frames;
        let keep_going = on_progress(*rendered);
        *rendered += 1;
        if !keep_going {
            self.cancelled.store(true, Ordering::Relaxed);
            self.stop.store(true, Ordering::Relaxed);
        }
        keep_going
    }

    /// Stops every part of the export, keeping the first failure: the parts
    /// it stops fail afterwards only because they were stopped.
    fn fail(&self, error: String) {
        let mut failure = self.failure.lock().unwrap_or_else(PoisonError::into_inner);
        if failure.is_none() && !self.stopped() {
            *failure = Some(error);
        }
        self.stop.store(true, Ordering::Relaxed);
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
    fn cache_tag(&self) -> String {
        format!(
            "turbo-v1:{}x{}:rate={}/{}:base={}/{}:bpp={:08x}:optimize={}:crf={}:threads={}:capped={:?}",
            self.video_info.width,
            self.video_info.height,
            self.video_info.frame_rate.0,
            self.video_info.frame_rate.1,
            self.video_info.time_base.0,
            self.video_info.time_base.1,
            self.bpp.to_bits(),
            self.optimize_filesize,
            self.crf,
            self.tuning.threads,
            self.tuning.capped_crf,
        )
    }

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

fn render_chunk<F: FnMut(u32) -> bool + Send + 'static>(
    shared: RenderShared,
    segments: Vec<RenderSegment>,
    frames: cap_rendering::FrameWindows,
    preroll: u32,
    sender: mpsc::SyncSender<ExportFrame>,
    progress: Arc<Progress<F>>,
    screenshot_project_path: Option<PathBuf>,
) -> std::io::Result<std::thread::JoinHandle<Result<(), String>>> {
    std::thread::Builder::new()
        .name("turbo-render".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|error| error.to_string())?;
            let result = runtime
                .block_on(export_render_to_channel(
                    &shared.constants,
                    &shared.project,
                    sender,
                    &shared.recording_meta,
                    &shared.studio_meta,
                    segments,
                    shared.fps,
                    shared.resolution_base,
                    &shared.recordings,
                    Some(frames),
                    None,
                    None,
                    {
                        let progress = progress.clone();
                        move |frame| {
                            if frame < preroll {
                                !progress.stopped()
                            } else {
                                progress.frame_rendered()
                            }
                        }
                    },
                    screenshot_project_path,
                ))
                .map_err(|error| match error {
                    cap_rendering::RenderingError::ImageLoadError(message)
                        if message == STOPPED =>
                    {
                        STOPPED.to_string()
                    }
                    error => error.to_string(),
                });
            if let Err(error) = &result
                && error != STOPPED
            {
                progress.fail(error.clone());
            }
            result
        })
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
        #[cfg(target_os = "macos")]
        ExportFramePayload::Surface(surface) => {
            fill_nv12_frame_from_surface(frame, surface, input.width, input.height, pts)
                .ok_or_else(|| "failed to lock NV12 surface for encoding".to_string())
        }
    }
}

/// Packets of one chunk, written as they are encoded and read back once the
/// output reaches the chunk. Timestamps are frames from the chunk's start.
struct Spool {
    path: tempfile::TempPath,
    writer: BufWriter<std::fs::File>,
    time_base: ffmpeg::Rational,
    first_packet: Option<Vec<u8>>,
    packet_count: u32,
    error: Option<std::io::Error>,
}

struct SpooledChunk {
    path: tempfile::TempPath,
    first_packet: Option<Vec<u8>>,
    packet_count: u32,
}

impl SpooledChunk {
    fn into_packets(self) -> ChunkPackets {
        ChunkPackets::Temp {
            path: self.path,
            first_packet: self.first_packet,
            packet_count: self.packet_count,
        }
    }
}

enum ChunkPackets {
    Temp {
        path: tempfile::TempPath,
        first_packet: Option<Vec<u8>>,
        packet_count: u32,
    },
    Cached(CachedChunk),
}

impl ChunkPackets {
    fn open(&self) -> std::io::Result<File> {
        match self {
            Self::Temp { path, .. } => File::open(path),
            Self::Cached(chunk) => {
                let mut file = chunk.try_clone_file()?;
                file.seek(std::io::SeekFrom::Start(0))?;
                Ok(file)
            }
        }
    }

    fn first_packet(&self) -> Option<&[u8]> {
        match self {
            Self::Temp { first_packet, .. } => first_packet.as_deref(),
            Self::Cached(chunk) => chunk.first_packet(),
        }
    }

    fn packet_count(&self) -> u32 {
        match self {
            Self::Temp { packet_count, .. } => *packet_count,
            Self::Cached(chunk) => chunk.packet_count,
        }
    }

    fn path(&self) -> &std::path::Path {
        match self {
            Self::Temp { path, .. } => path,
            Self::Cached(chunk) => chunk.path(),
        }
    }
}

impl Spool {
    fn new(time_base: ffmpeg::Rational) -> std::io::Result<Self> {
        let (file, path) = tempfile::Builder::new()
            .prefix("cap-turbo-")
            .suffix(".packets")
            .tempfile()?
            .into_parts();
        Ok(Self {
            path,
            writer: BufWriter::with_capacity(1 << 20, file),
            time_base,
            first_packet: None,
            packet_count: 0,
            error: None,
        })
    }

    fn write_rescaled(
        &mut self,
        packet: &ffmpeg::Packet,
        source_time_base: ffmpeg::Rational,
    ) -> std::io::Result<()> {
        if source_time_base == self.time_base {
            return self.write(packet);
        }
        let mut spooled = ffmpeg::Packet::copy(packet.data().unwrap_or_default());
        spooled.set_pts(packet.pts());
        spooled.set_dts(packet.dts());
        spooled.set_duration(packet.duration());
        if packet.is_key() {
            spooled.set_flags(ffmpeg::packet::Flags::KEY);
        }
        spooled.rescale_ts(source_time_base, self.time_base);
        self.write(&spooled)
    }

    fn write(&mut self, packet: &ffmpeg::Packet) -> std::io::Result<()> {
        let data = packet.data().unwrap_or_default();
        if self.first_packet.is_none() {
            self.first_packet = Some(data.to_vec());
        }
        let mut header = [0u8; 29];
        header[0..8].copy_from_slice(&packet.pts().unwrap_or(0).to_le_bytes());
        header[8..16].copy_from_slice(&packet.dts().unwrap_or(0).to_le_bytes());
        header[16..24].copy_from_slice(&packet.duration().to_le_bytes());
        header[24] = u8::from(packet.is_key());
        header[25..29].copy_from_slice(&(data.len() as u32).to_le_bytes());
        self.writer.write_all(&header)?;
        self.writer.write_all(data)?;
        self.packet_count += 1;
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<SpooledChunk> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        self.writer.flush()?;
        Ok(SpooledChunk {
            path: self.path,
            first_packet: self.first_packet,
            packet_count: self.packet_count,
        })
    }
}

impl PacketSink for Spool {
    fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
        self.time_base
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.error.is_some() {
            return Err(ffmpeg::Error::External);
        }
        self.write(&packet).map_err(|error| {
            self.error = Some(error);
            ffmpeg::Error::External
        })
    }
}

fn read_spooled_packets(
    chunk: &ChunkPackets,
    mut packet: impl FnMut(ffmpeg::Packet) -> Result<(), TurboError>,
) -> Result<(), TurboError> {
    let file = chunk.open().map_err(|error| error.to_string())?;
    let mut reader = BufReader::with_capacity(1 << 20, file);
    let mut header = [0u8; 29];
    let mut packets_read = 0u32;
    loop {
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.to_string().into()),
        }
        let field = |range: Range<usize>| i64::from_le_bytes(header[range].try_into().unwrap());
        let length = u32::from_le_bytes(header[25..29].try_into().unwrap()) as usize;
        let mut data = vec![0u8; length];
        reader
            .read_exact(&mut data)
            .map_err(|error| error.to_string())?;
        let mut spooled = ffmpeg::Packet::copy(&data);
        spooled.set_pts(Some(field(0..8)));
        spooled.set_dts(Some(field(8..16)));
        spooled.set_duration(field(16..24));
        if header[24] != 0 {
            spooled.set_flags(ffmpeg::packet::Flags::KEY);
        }
        packets_read += 1;
        packet(spooled)?;
    }
    if packets_read != chunk.packet_count() {
        return Err(TurboError::Failed(format!(
            "Turbo chunk spool at {} contains {packets_read} packets, expected {}",
            chunk.path().display(),
            chunk.packet_count()
        )));
    }
    Ok(())
}

fn encode_chunk<F: FnMut(u32) -> bool>(
    frames: mpsc::Receiver<ExportFrame>,
    settings: EncoderSettings,
    progress: &Progress<F>,
    preroll: u32,
    fail_after: Option<u32>,
) -> Result<SpooledChunk, String> {
    let mut encoder = settings
        .builder()
        .build_software_detached()
        .map_err(|error| error.to_string())?;
    let mut spool = Spool::new(settings.video_info.time_base).map_err(|error| error.to_string())?;
    let mut frame = ffmpeg::frame::Video::new(
        ffmpeg::format::Pixel::NV12,
        settings.video_info.width,
        settings.video_info.height,
    );
    let mut converted = None;
    for input in frames.iter() {
        if progress.stopped() {
            return Err(STOPPED.to_string());
        }
        let Some(frame_number) = input.frame_number.checked_sub(preroll) else {
            continue;
        };
        if fail_after == Some(frame_number) {
            return Err("Injected turbo chunk failure".to_string());
        }
        fill_input(&input, &mut frame, i64::from(frame_number))?;
        encoder
            .queue_frame_reusable(&mut frame, &mut converted, Duration::MAX, &mut spool)
            .map_err(|error| error.to_string())?;
    }
    if progress.stopped() {
        return Err(STOPPED.to_string());
    }
    encoder
        .flush_to(&mut spool)
        .map_err(|error| format!("Video encoding failed: {error}"))?;
    spool.finish().map_err(|error| error.to_string())
}

struct ChunkJob {
    frames: Range<u32>,
    preroll: u32,
    fail_after: Option<u32>,
    cache_commit: Option<ChunkCacheHandle>,
    result: mpsc::SyncSender<Result<SpooledChunk, String>>,
}

fn spawn_chunk_workers<F: FnMut(u32) -> bool + Send + 'static>(
    count: usize,
    job_rx: mpsc::Receiver<ChunkJob>,
    shared: &RenderShared,
    settings: EncoderSettings,
    progress: &Arc<Progress<F>>,
    force_ffmpeg_decoder: bool,
    sequential: bool,
) -> std::io::Result<Vec<std::thread::JoinHandle<Result<(), String>>>> {
    let jobs = Arc::new(Mutex::new(job_rx));
    let mut handles = Vec::with_capacity(count);
    for index in 0..count {
        let jobs = Arc::clone(&jobs);
        let shared = shared.clone();
        let progress = Arc::clone(progress);
        handles.push(
            std::thread::Builder::new()
                .name(format!("turbo-chunk-{index}"))
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?;
                    loop {
                        let job = jobs.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        let Ok(job) = job else {
                            break;
                        };
                        let result = run_chunk_job(
                            &runtime,
                            &shared,
                            settings,
                            &progress,
                            force_ffmpeg_decoder,
                            sequential,
                            &job,
                        );
                        if let Err(error) = &result
                            && error != STOPPED
                        {
                            progress.fail(error.clone());
                        }
                        let _ = job.result.send(result);
                    }
                    Ok(())
                })?,
        );
    }
    Ok(handles)
}

fn run_chunk_job<F: FnMut(u32) -> bool + Send + 'static>(
    runtime: &tokio::runtime::Runtime,
    shared: &RenderShared,
    settings: EncoderSettings,
    progress: &Arc<Progress<F>>,
    force_ffmpeg_decoder: bool,
    sequential: bool,
    job: &ChunkJob,
) -> Result<SpooledChunk, String> {
    if progress.stopped() {
        return Err(STOPPED.to_string());
    }
    let segments = runtime.block_on(cap_editor::create_segments_without_audio(
        &shared.recording_meta,
        &shared.studio_meta,
        force_ffmpeg_decoder,
    ))?;
    if sequential {
        for segment in &segments {
            segment.decoders.prefer_sequential_access();
        }
    }
    let render_segments = segments
        .iter()
        .map(|segment| RenderSegment {
            cursor: segment.cursor.clone(),
            hover_changes: segment.hover_changes.clone(),
            keyboard: segment.keyboard.clone(),
            decoders: segment.decoders.clone(),
            render_display: true,
        })
        .collect::<Vec<_>>();

    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
    let encoder_progress = Arc::clone(progress);
    let preroll = job.preroll;
    let fail_after = job.fail_after;
    let encoder = std::thread::Builder::new()
        .name("turbo-encode".to_string())
        .spawn(move || encode_chunk(frame_rx, settings, &encoder_progress, preroll, fail_after))
        .map_err(|error| error.to_string())?;

    let rendered = job.frames.start.saturating_sub(preroll)..job.frames.end;
    let rendered_result = runtime.block_on(super::export_render_to_channel(
        &shared.constants,
        &shared.project,
        frame_tx,
        &shared.recording_meta,
        &shared.studio_meta,
        render_segments,
        shared.fps,
        shared.resolution_base,
        &shared.recordings,
        Some(cap_rendering::FrameWindows::new(vec![rendered])),
        None,
        None,
        {
            let progress = Arc::clone(progress);
            move |frame| {
                if frame < preroll {
                    !progress.stopped()
                } else {
                    progress.frame_rendered()
                }
            }
        },
        None,
    ));
    let encoded = encoder
        .join()
        .map_err(|_| "Turbo encoder thread panicked".to_string())?;
    rendered_result.map_err(|error| match error {
        cap_rendering::RenderingError::ImageLoadError(message) if message == STOPPED => {
            STOPPED.to_string()
        }
        error => error.to_string(),
    })?;
    let chunk = encoded?;
    if chunk.packet_count as usize == job.frames.len()
        && let Some(commit) = &job.cache_commit
    {
        commit_spool(commit, &chunk.path, chunk.packet_count);
    }
    Ok(chunk)
}

/// Writes chunk 0's packets to the output and keeps the first one, whose
/// parameter sets every later chunk has to repeat exactly.
struct FirstPacketSink<'a> {
    output: &'a mut ffmpeg::format::context::Output,
    first: Option<Vec<u8>>,
    spool: Option<Spool>,
}

impl PacketSink for FirstPacketSink<'_> {
    fn stream_time_base(&self, stream_index: usize) -> ffmpeg::Rational {
        self.output.stream_time_base(stream_index)
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        if self.first.is_none() {
            self.first = Some(packet.data().unwrap_or_default().to_vec());
        }
        if let Some(spool) = &mut self.spool {
            let source_time_base = self.output.stream_time_base(0);
            spool
                .write_rescaled(&packet, source_time_base)
                .map_err(|_| ffmpeg::Error::External)?;
        }
        packet.write_interleaved(self.output)
    }
}

/// SPS and PPS NAL units of an Annex B access unit.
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
    /// Writes the audio of every frame up to `frame`, waiting for the audio
    /// thread only when it falls more than its lag limit behind.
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

enum FirstChunkSource {
    Live {
        frames: mpsc::Receiver<ExportFrame>,
        cache_commit: Option<ChunkCacheHandle>,
    },
    Cached(CachedChunk),
}

enum LaterChunkSource {
    Live(mpsc::Receiver<Result<SpooledChunk, String>>),
    Cached(CachedChunk),
}

struct LaterChunk {
    start: u32,
    end: u32,
    source: LaterChunkSource,
}

struct StitchInput {
    path: PathBuf,
    settings: EncoderSettings,
    total_frames: u32,
    first_chunk: FirstChunkSource,
    later_chunks: Vec<LaterChunk>,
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
        settings,
        total_frames,
        first_chunk,
        later_chunks,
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

    let mut path = path;
    path.set_extension("mp4");
    let mut output = ffmpeg::format::output(&path).map_err(|error| failure(error.to_string()))?;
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
    options.set("movflags", "+faststart");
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
            // Audio runs ahead of the video on purpose: later chunks' spools
            // append far faster than they encode, so audio rendered while
            // chunk 0 encodes keeps them from waiting on it. The queued AAC
            // packets cost at most 40 KB per second of timeline.
            if !sampled {
                for frame in 0..total_frames {
                    worker.request(frame, frame);
                }
            }
            Some(AudioOutput { worker })
        }
        _ => None,
    };

    let video_time_base = settings.video_info.time_base;
    let stream_time_base = output.stream_time_base(0);
    let mut written = 0u32;
    let first_packet: Option<Vec<u8>>;
    match first_chunk {
        FirstChunkSource::Live {
            frames,
            cache_commit,
        } => {
            let mut frame = ffmpeg::frame::Video::new(
                ffmpeg::format::Pixel::NV12,
                settings.video_info.width,
                settings.video_info.height,
            );
            let mut converted = None;
            let spool = match &cache_commit {
                Some(_) => {
                    Some(Spool::new(video_time_base).map_err(|error| failure(error.to_string()))?)
                }
                None => None,
            };
            let mut sink = FirstPacketSink {
                output: &mut output,
                first: None,
                spool,
            };
            let first_frame = frames.recv().ok();
            stopped()?;
            for input in first_frame
                .into_iter()
                .chain(std::iter::from_fn(|| frames.recv().ok()))
            {
                stopped()?;
                if sample_timing
                    .as_ref()
                    .is_some_and(|timing| timing.is_cancelled())
                {
                    return Err(Mp4PipelineError::Interrupted);
                }
                if sampled && let Some(audio) = &mut audio_output {
                    audio.worker.request(written, input.timeline_frame);
                }
                fill_input(&input, &mut frame, input.frame_number as i64).map_err(failure)?;
                encoder
                    .queue_frame_reusable(&mut frame, &mut converted, Duration::MAX, &mut sink)
                    .map_err(|error| failure(error.to_string()))?;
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
            first_packet = sink.first.take();
            let spool = sink.spool.take();
            drop(sink);
            if let (Some(commit), Some(spool)) = (cache_commit, spool) {
                match spool.finish() {
                    Ok(chunk) if chunk.packet_count == written => {
                        commit_spool(&commit, &chunk.path, chunk.packet_count);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(%error, "turbo chunk spool could not be finished");
                    }
                }
            }
        }
        FirstChunkSource::Cached(chunk) => {
            let packets = ChunkPackets::Cached(chunk);
            first_packet = packets.first_packet().map(ToOwned::to_owned);
            if packets.packet_count() == 0 {
                return Err(failure(
                    "Turbo cached first chunk contained no packets".to_string(),
                ));
            }
            read_spooled_packets(&packets, |mut packet| {
                packet.set_stream(0);
                packet.rescale_ts(video_time_base, stream_time_base);
                packet
                    .write_interleaved(&mut output)
                    .map_err(|error| TurboError::Failed(error.to_string()))?;
                if let Some(audio) = &mut audio_output {
                    audio
                        .write_through(written, &mut output)
                        .map_err(|error| TurboError::Failed(error.message()))?;
                }
                written += 1;
                Ok(())
            })
            .map_err(|error| match error {
                TurboError::Cancelled => Mp4PipelineError::Interrupted,
                TurboError::Failed(error) => failure(error),
            })?;
        }
    }

    for later in later_chunks {
        let start = later.start;
        let end = later.end;
        if written != start {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} follows {written} written frames"
            )));
        }
        let packets = match later.source {
            LaterChunkSource::Live(chunk) => chunk
                .recv()
                .map_err(|_| failure("Turbo chunk ended without a result".to_string()))?
                .map_err(failure)?
                .into_packets(),
            LaterChunkSource::Cached(chunk) => ChunkPackets::Cached(chunk),
        };
        stopped()?;
        let expected_packets = end.saturating_sub(start);
        if packets.packet_count() != expected_packets {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} has {} packets, expected {expected_packets}",
                packets.packet_count()
            )));
        }
        if !same_parameter_sets(first_packet.as_deref(), packets.first_packet()) {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} has different H.264 parameter sets"
            )));
        }
        read_spooled_packets(&packets, |mut packet| {
            let offset = i64::from(start);
            packet.set_pts(packet.pts().map(|pts| pts + offset));
            packet.set_dts(packet.dts().map(|dts| dts + offset));
            packet.set_stream(0);
            packet.rescale_ts(video_time_base, stream_time_base);
            packet
                .write_interleaved(&mut output)
                .map_err(|error| TurboError::Failed(error.to_string()))?;
            if let Some(audio) = &mut audio_output {
                audio
                    .write_through(written, &mut output)
                    .map_err(|error| TurboError::Failed(error.message()))?;
            }
            written += 1;
            Ok(())
        })
        .map_err(|error| match error {
            TurboError::Cancelled => Mp4PipelineError::Interrupted,
            TurboError::Failed(error) => failure(error),
        })?;
        if written != end {
            return Err(failure(format!(
                "Turbo chunk starting at frame {start} ended at frame {written}, expected {end}"
            )));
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

/// An export of the base's sample windows through the turbo encoder, for
/// size and time estimates.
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

fn turbo_pipeline_tag(plan: &TurboPlan, total_frames: u32) -> String {
    let ranges = plan
        .chunks
        .iter()
        .map(|chunk| format!("{}..{}", chunk.start, chunk.end))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "turbo-v2:workers={}:threads={}:total={total_frames}:chunks=[{ranges}]",
        plan.workers, plan.threads
    )
}

pub(crate) fn exact_cache_key(
    base: &ExporterBase,
    settings: &Mp4ExportSettings,
    options: TurboOptions,
) -> Option<String> {
    if base.reserved_encoder_path.is_some()
        || base.sample_windows.is_some()
        || base.sample_timing.is_some()
    {
        return None;
    }
    #[cfg(feature = "test-hooks")]
    if base.video_encoder_failure_at.is_some() || base.turbo_chunk_failure.is_some() {
        return None;
    }
    let fps = settings.fps;
    let total_frames = base.total_frames(fps);
    if total_frames == 0 {
        return None;
    }
    let cores = std::thread::available_parallelism()
        .map(|cores| cores.get())
        .unwrap_or(4);
    let plan = plan(
        &base.project_config,
        total_frames,
        fps,
        cores,
        options.chunks,
    );
    let identity = ExportIdentity::runtime(
        base.render_constants.adapter_name(),
        base.render_constants.is_software_adapter,
    );
    let tag = format!(
        "{}:audio={}",
        turbo_pipeline_tag(&plan, total_frames),
        base.include_audio
    );
    crate::export_key::export_key(
        &identity,
        &base.project_path,
        &base.project_config,
        Some((&base.recording_meta, &base.studio_meta)),
        &base.output_path,
        settings,
        &tag,
    )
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
    let mut plan = plan(
        &base.project_config,
        total_frames,
        fps,
        cores,
        if sample_windows.is_some() {
            Some(1)
        } else {
            options.chunks
        },
    );
    if sample_windows.is_some() {
        plan.chunks = std::iter::once(0..total_frames).collect();
    }
    info!(
        chunks = plan.chunks.len(),
        workers = plan.workers,
        threads = plan.threads,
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
            threads: plan.threads,
            capped_crf: (!settings.optimize_filesize).then(|| constant_quality(bpp, fps)),
        },
    };

    let chunk_cache_enabled = sample_windows.is_none()
        && base.reserved_encoder_path.is_none()
        && base.sample_timing.is_none();
    let chunk_cache = if chunk_cache_enabled {
        ChunkKeyContext::new(
            &base.project_path,
            &base.project_config,
            &base.output_path,
            base.render_constants.adapter_name(),
            base.render_constants.is_software_adapter,
            format!(
                "{}:audio={}",
                encoder_settings.cache_tag(),
                base.include_audio
            ),
        )
        .map(|context| (ExportCache::for_project(&base.project_path), context))
    } else {
        None
    };

    let mut cached_chunks = (0..plan.chunks.len()).map(|_| None).collect::<Vec<_>>();
    let mut chunk_handles = (0..plan.chunks.len()).map(|_| None).collect::<Vec<_>>();
    if let Some((cache, context)) = &chunk_cache {
        let mut reference: Option<Vec<u8>> = None;
        for (index, frames) in plan.chunks.iter().enumerate() {
            let preroll = if index == 0 {
                0
            } else {
                preroll_frames(fps, frames.start)
            };
            let Some(key) =
                context.chunk_key(&base.project_config, fps, frames.start, frames.end, preroll)
            else {
                continue;
            };
            let expected_packets = frames.end.saturating_sub(frames.start);
            if let Some(chunk) = cache.lookup_chunk(&key, expected_packets) {
                let first_packet = chunk.first_packet().map(ToOwned::to_owned);
                if first_packet.is_some()
                    && reference.as_deref().is_none_or(|existing| {
                        same_parameter_sets(Some(existing), first_packet.as_deref())
                    })
                {
                    if reference.is_none() {
                        reference = first_packet;
                    }
                    cached_chunks[index] = Some(chunk);
                }
            }
            chunk_handles[index] = Some(ChunkCacheHandle {
                cache: cache.clone(),
                key,
            });
        }
    }
    let cached_chunk_count = cached_chunks.iter().filter(|chunk| chunk.is_some()).count();
    let cached_frames = plan
        .chunks
        .iter()
        .enumerate()
        .filter(|(index, _)| cached_chunks[*index].is_some())
        .map(|(_, frames)| frames.end - frames.start)
        .sum::<u32>();
    let live_frames = total_frames.saturating_sub(cached_frames);
    info!(
        cached_chunks = cached_chunk_count,
        total_chunks = plan.chunks.len(),
        cached_frames,
        live_chunks = plan.chunks.len().saturating_sub(cached_chunk_count),
        live_frames,
        workers = plan.workers,
        threads = plan.threads,
        "turbo chunk cache"
    );
    let live_chunk_count = cached_chunks.iter().filter(|chunk| chunk.is_none()).count();
    let boosted_threads = live_chunk_count > 0 && live_chunk_count < plan.chunks.len();
    let live_encoder_settings = if boosted_threads {
        EncoderSettings {
            tuning: SoftwareEncoderTuning {
                threads: (cores / live_chunk_count).max(plan.threads),
                capped_crf: encoder_settings.tuning.capped_crf,
            },
            ..encoder_settings
        }
    } else {
        encoder_settings
    };
    let commit_handles = if boosted_threads {
        chunk_handles.iter().map(|_| None).collect::<Vec<_>>()
    } else {
        chunk_handles.clone()
    };

    let live_later = cached_chunks
        .iter()
        .enumerate()
        .skip(1)
        .filter_map(|(index, chunk)| chunk.is_none().then_some(index))
        .collect::<Vec<_>>();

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
    let progress = Arc::new(Progress {
        frames: Mutex::new((0, move |frame| {
            (on_progress.lock().unwrap_or_else(PoisonError::into_inner))(frame)
        })),
        stop: stop.clone(),
        user: user_cancellation,
        cancelled: AtomicBool::new(false),
        failure: Mutex::new(None),
    });
    for (index, frames) in plan.chunks.iter().enumerate() {
        if cached_chunks[index].is_none() {
            continue;
        }
        for _ in frames.clone() {
            if !progress.frame_rendered() {
                break;
            }
        }
        if progress.was_cancelled() {
            return Err(TurboError::Cancelled);
        }
    }

    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let audio_validation = unused_audio.map(|validation| {
        let stop = stop.clone();
        tokio::task::spawn_blocking(move || {
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                stop.store(true, Ordering::Relaxed);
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

    let shared = RenderShared {
        constants: base.render_constants.clone(),
        project: Arc::new(base.project_config.clone()),
        recording_meta: Arc::new(base.recording_meta.clone()),
        studio_meta: Arc::new(base.studio_meta.clone()),
        recordings: base.recordings.clone(),
        fps,
        resolution_base: settings.resolution_base,
    };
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

    let spawn_failure = |error: std::io::Error| {
        stop.store(true, Ordering::Relaxed);
        TurboError::Failed(format!("Could not start a turbo export thread: {error}"))
    };
    let mut renders = Vec::new();
    let mut later_chunks = Vec::with_capacity(plan.chunks.len().saturating_sub(1));
    let first_source = if let Some(cached) = cached_chunks.first_mut().and_then(Option::take) {
        FirstChunkSource::Cached(cached)
    } else {
        let (first_tx, first_rx) = mpsc::sync_channel::<ExportFrame>(4);
        renders.push(
            render_chunk(
                shared.clone(),
                render_segments(&base.segments),
                sample_windows.clone().unwrap_or_else(|| {
                    cap_rendering::FrameWindows::new(vec![plan.chunks[0].clone()])
                }),
                0,
                first_tx,
                progress.clone(),
                sample_windows.is_none().then(|| base.project_path.clone()),
            )
            .map_err(spawn_failure)?,
        );
        FirstChunkSource::Live {
            frames: first_rx,
            cache_commit: commit_handles[0].clone(),
        }
    };

    let first_cached = cached_chunks.first().is_some_and(Option::is_some);
    let worker_count = if live_later.is_empty() {
        0
    } else {
        let nominal = if first_cached {
            plan.workers
        } else {
            plan.workers.saturating_sub(1).max(1)
        };
        nominal.min(live_later.len())
    };
    let (job_tx, job_rx) = mpsc::channel::<ChunkJob>();
    let workers = spawn_chunk_workers(
        worker_count,
        job_rx,
        &shared,
        live_encoder_settings,
        &progress,
        settings.force_ffmpeg_decoder,
        crate::reads_recordings_forward(&base.project_config),
    )
    .map_err(spawn_failure)?;
    for (index, frames) in plan.chunks.iter().enumerate().skip(1) {
        if let Some(cached) = cached_chunks.get_mut(index).and_then(Option::take) {
            later_chunks.push(LaterChunk {
                start: frames.start,
                end: frames.end,
                source: LaterChunkSource::Cached(cached),
            });
            continue;
        }
        #[cfg(feature = "test-hooks")]
        let fail_after = (base.turbo_chunk_failure == Some(index)).then_some(2);
        #[cfg(not(feature = "test-hooks"))]
        let fail_after = {
            let _ = index;
            None
        };
        let (result_tx, result_rx) = mpsc::sync_channel(1);
        job_tx
            .send(ChunkJob {
                frames: frames.clone(),
                preroll: preroll_frames(fps, frames.start),
                fail_after,
                cache_commit: commit_handles[index].clone(),
                result: result_tx,
            })
            .map_err(|_| TurboError::Failed("Turbo chunk workers stopped".to_string()))?;
        later_chunks.push(LaterChunk {
            start: frames.start,
            end: frames.end,
            source: LaterChunkSource::Live(result_rx),
        });
    }
    drop(job_tx);

    let encoder_output_path = temporary_output
        .as_ref()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| output_path.clone());
    let stitch_input = StitchInput {
        path: encoder_output_path,
        settings: live_encoder_settings,
        total_frames,
        first_chunk: first_source,
        later_chunks,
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
        for worker in workers {
            errors.push(match worker.join() {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(Mp4PipelineError::Failure(error)),
                Err(_) => Some(Mp4PipelineError::Failure(
                    "Turbo chunk worker panicked".to_string(),
                )),
            });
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

    fn timeline_project(seconds: f64) -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingSegment": 0,
                    "start": 0.0,
                    "end": seconds,
                    "timescale": 1.0
                }],
                "zoomSegments": []
            }
        }))
        .unwrap()
    }

    #[test]
    fn plans_cover_every_frame_in_order() {
        for (seconds, fps, cores, requested) in [
            (38u32, 60u32, 10usize, None),
            (38, 60, 10, Some(3)),
            (3, 30, 16, None),
            (0, 30, 16, Some(4)),
            (1_600, 60, 64, None),
        ] {
            let project = timeline_project(f64::from(seconds));
            let total = seconds * fps;
            let plan = plan(&project, total, fps, cores, requested);
            if total == 0 {
                assert!(plan.chunks.is_empty());
                continue;
            }
            assert_eq!(plan.chunks[0].start, 0);
            assert_eq!(plan.chunks.last().unwrap().end, total);
            for pair in plan.chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
            }
            assert!(plan.threads >= 1);
            assert!(plan.workers >= 1);
        }
    }

    #[test]
    fn workers_and_threads_are_independent_of_chunk_units() {
        let project = timeline_project(7.0);
        let planned = plan(&project, 60 * 7, 60, 16, Some(3));
        assert_eq!(planned.workers, 3);
        assert_eq!(planned.threads, 5);
        assert_eq!(planned.chunks.len(), 2);
        assert_eq!(plan(&project, 60 * 7, 60, 16, None).workers, 4);
        assert_eq!(plan(&project, 60 * 7, 60, 10, None).workers, 2);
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
