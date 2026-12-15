use super::stitch::ChunkMessage;
use super::*;
use crate::mp4::{ExportFrame, export_render_to_channel};
use cap_editor::SegmentMedia;
use cap_enc_ffmpeg::PacketSink;
use cap_rendering::{FrameWindows, RenderSegment};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(crate) struct ChunkWork {
    pub range: Range<u32>,
    pub preroll: u32,
}

pub(crate) struct WorkQueue {
    pub chunks: Vec<ChunkWork>,
    next: AtomicUsize,
    pub settings: EncoderSettings,
    pub feeds: Mutex<Vec<Option<mpsc::SyncSender<ChunkMessage>>>>,
    pub first_tx: Mutex<Option<mpsc::SyncSender<ExportFrame>>>,
    pub screenshot_project_path: Option<PathBuf>,
    pub sample_windows: Option<FrameWindows>,
    pub force_ffmpeg_decoder: bool,
    #[cfg(feature = "test-hooks")]
    pub fail_chunk: Option<usize>,
}

impl WorkQueue {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        chunks: Vec<ChunkWork>,
        settings: EncoderSettings,
        feeds: Vec<Option<mpsc::SyncSender<ChunkMessage>>>,
        first_tx: mpsc::SyncSender<ExportFrame>,
        screenshot_project_path: Option<PathBuf>,
        sample_windows: Option<FrameWindows>,
        force_ffmpeg_decoder: bool,
        #[cfg(feature = "test-hooks")] fail_chunk: Option<usize>,
    ) -> Self {
        Self {
            chunks,
            next: AtomicUsize::new(1),
            settings,
            feeds: Mutex::new(feeds),
            first_tx: Mutex::new(Some(first_tx)),
            screenshot_project_path,
            sample_windows,
            force_ffmpeg_decoder,
            #[cfg(feature = "test-hooks")]
            fail_chunk,
        }
    }

    fn fail_after(&self, chunk_index: usize) -> Option<u32> {
        #[cfg(feature = "test-hooks")]
        {
            (chunk_index > 0 && self.fail_chunk == Some(chunk_index)).then_some(2)
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            let _ = chunk_index;
            None
        }
    }
}

fn segment_render_list(segments: &[RenderSegment]) -> Vec<RenderSegment> {
    segments
        .iter()
        .map(|segment| RenderSegment {
            cursor: segment.cursor.clone(),
            hover_changes: segment.hover_changes.clone(),
            keyboard: segment.keyboard.clone(),
            decoders: segment.decoders.clone(),
            render_display: segment.render_display,
        })
        .collect()
}

pub(crate) fn render_segments(segments: &[SegmentMedia]) -> Vec<RenderSegment> {
    segments
        .iter()
        .map(|segment| RenderSegment {
            cursor: segment.cursor.clone(),
            hover_changes: segment.hover_changes.clone(),
            keyboard: segment.keyboard.clone(),
            decoders: segment.decoders.clone(),
            render_display: true,
        })
        .collect()
}

struct ChannelSink<'a> {
    feed: &'a mpsc::SyncSender<ChunkMessage>,
    time_base: ffmpeg::Rational,
}

impl PacketSink for ChannelSink<'_> {
    fn stream_time_base(&self, _stream_index: usize) -> ffmpeg::Rational {
        self.time_base
    }

    fn write_packet(&mut self, packet: ffmpeg::Packet) -> Result<(), ffmpeg::Error> {
        self.feed
            .send(ChunkMessage::Packet(packet))
            .map_err(|_| ffmpeg::Error::External)
    }
}

fn encode_chunk_stream<F: FnMut(u32) -> bool>(
    frames: mpsc::Receiver<ExportFrame>,
    settings: EncoderSettings,
    progress: &Progress<F>,
    preroll: u32,
    fail_after: Option<u32>,
    feed: mpsc::SyncSender<ChunkMessage>,
) -> Result<(), String> {
    let failed = |feed: &mpsc::SyncSender<ChunkMessage>, error: String| {
        let _ = feed.send(ChunkMessage::Failed(error.clone()));
        error
    };
    let mut encoder = match settings.builder().build_software_detached() {
        Ok(encoder) => encoder,
        Err(error) => return Err(failed(&feed, error.to_string())),
    };
    let mut sink = ChannelSink {
        feed: &feed,
        time_base: settings.video_info.time_base,
    };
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
            return Err(failed(&feed, "Injected turbo chunk failure".to_string()));
        }
        if let Err(error) = fill_input(&input, &mut frame, i64::from(frame_number)) {
            return Err(failed(&feed, error));
        }
        if let Err(error) =
            encoder.queue_frame_reusable(&mut frame, &mut converted, Duration::MAX, &mut sink)
        {
            return Err(failed(&feed, error.to_string()));
        }
    }
    if progress.stopped() {
        return Err(STOPPED.to_string());
    }
    if let Err(error) = encoder.flush_to(&mut sink) {
        return Err(failed(&feed, format!("Video encoding failed: {error}")));
    }
    let _ = feed.send(ChunkMessage::Finished);
    Ok(())
}

fn map_render_error(error: cap_rendering::RenderingError) -> String {
    match error {
        cap_rendering::RenderingError::ImageLoadError(message) if message == "Export cancelled" => {
            STOPPED.to_string()
        }
        error => error.to_string(),
    }
}

fn open_worker_segments(
    runtime: &tokio::runtime::Runtime,
    shared: &RenderShared,
    force_ffmpeg_decoder: bool,
) -> Result<Vec<RenderSegment>, String> {
    let segments = runtime
        .block_on(cap_editor::create_segments_without_audio(
            &shared.recording_meta,
            &shared.studio_meta,
            force_ffmpeg_decoder,
        ))
        .map_err(|error| error.to_string())?;
    if crate::reads_recordings_forward(&shared.project) {
        for segment in &segments {
            segment.decoders.prefer_sequential_access();
        }
    }
    Ok(render_segments(&segments))
}

fn render_chunk_zero<F: FnMut(u32) -> bool + Send + 'static>(
    runtime: &tokio::runtime::Runtime,
    shared: &RenderShared,
    queue: &WorkQueue,
    progress: &Arc<Progress<F>>,
    segments: Vec<RenderSegment>,
) -> Result<(), String> {
    let sender = queue
        .first_tx
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| "Turbo chunk 0 was claimed twice".to_string())?;
    let frames = queue
        .sample_windows
        .clone()
        .unwrap_or_else(|| FrameWindows::new(vec![queue.chunks[0].range.clone()]));
    let callback_progress = progress.clone();
    runtime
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
            move |_frame| callback_progress.frame_rendered(),
            queue.screenshot_project_path.clone(),
        ))
        .map_err(map_render_error)
}

fn render_later_chunk<F: FnMut(u32) -> bool + Send + 'static>(
    runtime: &tokio::runtime::Runtime,
    shared: &RenderShared,
    queue: &WorkQueue,
    progress: &Arc<Progress<F>>,
    segments: Vec<RenderSegment>,
    index: usize,
) -> Result<(), String> {
    let chunk = &queue.chunks[index];
    let feed = queue
        .feeds
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(index)
        .and_then(Option::take)
        .ok_or_else(|| format!("Turbo chunk {index} was claimed twice"))?;
    let preroll = chunk.preroll;
    let settings = queue.settings;
    let (frame_tx, frame_rx) = mpsc::sync_channel::<ExportFrame>(4);
    let encoder_progress = progress.clone();
    let fail_after = queue.fail_after(index);
    let encoder = std::thread::Builder::new()
        .name("turbo-encode".to_string())
        .spawn(move || {
            let result = encode_chunk_stream(
                frame_rx,
                settings,
                &encoder_progress,
                preroll,
                fail_after,
                feed,
            );
            if let Err(error) = &result
                && error != STOPPED
            {
                encoder_progress.fail(error.clone());
            }
        })
        .map_err(|error| format!("Could not start a turbo encoder thread: {error}"))?;
    let window = FrameWindows::new(
        std::iter::once(chunk.range.start.saturating_sub(preroll)..chunk.range.end).collect(),
    );
    let callback_progress = progress.clone();
    let render = runtime
        .block_on(export_render_to_channel(
            &shared.constants,
            &shared.project,
            frame_tx,
            &shared.recording_meta,
            &shared.studio_meta,
            segments,
            shared.fps,
            shared.resolution_base,
            &shared.recordings,
            Some(window),
            None,
            None,
            move |frame| {
                if frame < preroll {
                    !callback_progress.stopped()
                } else {
                    callback_progress.frame_rendered()
                }
            },
            None,
        ))
        .map_err(map_render_error);
    if let Err(error) = &render
        && error != STOPPED
    {
        progress.fail(error.clone());
    }
    if encoder.join().is_err() && !progress.stopped() {
        let error = "Turbo encoder thread panicked".to_string();
        progress.fail(error.clone());
        return Err(error);
    }
    if progress.stopped() && render.is_ok() {
        return Err(STOPPED.to_string());
    }
    render
}

struct WorkerGuard<F: FnMut(u32) -> bool> {
    progress: Arc<Progress<F>>,
    armed: bool,
}

impl<F: FnMut(u32) -> bool> Drop for WorkerGuard<F> {
    fn drop(&mut self) {
        if self.armed && !self.progress.stopped() {
            self.progress
                .fail("Turbo render worker stopped unexpectedly".to_string());
        }
    }
}

pub(crate) fn spawn_worker<F: FnMut(u32) -> bool + Send + 'static>(
    worker_id: usize,
    shared: RenderShared,
    queue: Arc<WorkQueue>,
    progress: Arc<Progress<F>>,
    initial_segments: Option<Vec<RenderSegment>>,
) -> std::io::Result<std::thread::JoinHandle<Result<(), String>>> {
    std::thread::Builder::new()
        .name("turbo-render".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let error = error.to_string();
                    progress.fail(error.clone());
                    return Err(error);
                }
            };
            let mut guard = WorkerGuard {
                progress: progress.clone(),
                armed: true,
            };
            let mut segments = initial_segments;
            let mut first = worker_id == 0;
            let mut result = Ok(());
            loop {
                if progress.stopped() {
                    if first {
                        result = Err(STOPPED.to_string());
                    }
                    break;
                }
                let index = if first {
                    first = false;
                    0
                } else {
                    queue.next.fetch_add(1, Ordering::SeqCst)
                };
                if index >= queue.chunks.len() {
                    break;
                }
                if segments.is_none() {
                    match open_worker_segments(&runtime, &shared, queue.force_ffmpeg_decoder) {
                        Ok(opened) => segments = Some(opened),
                        Err(error) => {
                            progress.fail(error.clone());
                            result = Err(error);
                            break;
                        }
                    }
                }
                let Some(worker_segments) = segments.as_ref() else {
                    break;
                };
                let chunk_segments = segment_render_list(worker_segments);
                let chunk_result = if index == 0 {
                    render_chunk_zero(&runtime, &shared, &queue, &progress, chunk_segments)
                } else {
                    render_later_chunk(&runtime, &shared, &queue, &progress, chunk_segments, index)
                };
                if let Err(error) = chunk_result {
                    if error != STOPPED {
                        progress.fail(error.clone());
                    }
                    result = Err(error);
                    break;
                }
                if progress.stopped() {
                    break;
                }
            }
            if result.is_ok() {
                guard.armed = false;
            }
            result
        })
}
