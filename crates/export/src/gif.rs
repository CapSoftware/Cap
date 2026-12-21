use cap_editor::SegmentMedia;
use cap_project::{ProjectConfiguration, RecordingMeta, StudioRecordingMeta, XY};
use cap_rendering::{
    FrameWindows, ProjectRecordingsMeta, ProjectUniforms, RenderSegment, RenderVideoConstants,
    RenderedFrame,
};
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use tracing::{info, trace, warn};

use crate::{ExporterBase, mp4::TemporaryExportOutput};

pub const DEFAULT_GIF_QUALITY: u8 = 90;

const MIN_PARALLEL_GIF_FRAMES: u32 = 60;
const MIN_FRAMES_PER_GIF_CHUNK: u32 = 30;
const MAX_AUTO_GIF_CHUNKS: usize = 4;
const MAX_REQUESTED_GIF_CHUNKS: usize = 8;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Type)]
pub struct GifQuality {
    pub quality: Option<u8>,
    pub fast: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Type)]
pub struct GifExportSettings {
    pub fps: u32,
    pub resolution_base: XY<u32>,
    pub quality: Option<GifQuality>,
}

impl Default for GifExportSettings {
    fn default() -> Self {
        Self {
            fps: 30,
            resolution_base: XY { x: 1920, y: 1080 },
            quality: None,
        }
    }
}

impl GifExportSettings {
    pub async fn export(
        self,
        base: ExporterBase,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        self.export_with_chunks(base, None, on_progress).await
    }

    pub async fn export_with_chunks(
        self,
        base: ExporterBase,
        chunks: Option<usize>,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let _export_activity = cap_rendering::ExportActivity::begin();
        use cap_utils::operation_diagnostics::{Field, observe};
        observe(
            "export_gif",
            &[
                Field::number("requested_fps", self.fps as u64),
                Field::number("requested_width", self.resolution_base.x as u64),
                Field::number("requested_height", self.resolution_base.y as u64),
                Field::identifier(
                    "resource",
                    cap_utils::operation_diagnostics::resource_id(&base.project_path),
                ),
                Field::number(
                    "source_width",
                    base.render_constants.options.screen_size.x as u64,
                ),
                Field::number(
                    "source_height",
                    base.render_constants.options.screen_size.y as u64,
                ),
                Field::number("source_segments", base.segments.len() as u64),
                Field::number("clips", base.project_config.clips.len() as u64),
                Field::flag("captions", base.project_config.captions.is_some()),
                Field::flag("streaming_audio", base.streaming_audio.is_some()),
            ],
            Box::pin(self.export_inner(base, chunks, on_progress)),
        )
        .await
    }

    async fn export_inner(
        self,
        mut base: ExporterBase,
        requested_chunks: Option<usize>,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<PathBuf, String> {
        let fps = self.fps;
        let output_size = ProjectUniforms::get_output_size(
            &base.render_constants.options,
            &base.project_config,
            self.resolution_base,
        );

        let mut gif_output_path = base.output_path.clone();
        let temporary_output = if let Some(path) = &base.reserved_encoder_path {
            crate::check_reserved_path(path).map_err(|error| error.to_string())?;
            None
        } else {
            gif_output_path.set_extension("gif");
            if let Some(parent) = gif_output_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            Some(TemporaryExportOutput::stage(&gif_output_path)?)
        };

        let quality = self
            .quality
            .map(|q| cap_enc_gif::GifQuality {
                quality: q.quality.unwrap_or(DEFAULT_GIF_QUALITY),
                fast: q.fast.unwrap_or(false),
            })
            .unwrap_or_default();

        let encoder_path = base
            .reserved_encoder_path
            .as_deref()
            .or_else(|| temporary_output.as_deref().map(AsRef::as_ref))
            .unwrap_or(&gif_output_path)
            .to_path_buf();

        let total_frames = base.total_frames(fps);
        let cores = std::thread::available_parallelism()
            .map(|c| c.get())
            .unwrap_or(1);
        let camera_blur = has_camera_background_blur(&base.project_config);
        let plan = if base.sample_windows.is_some() || base.sample_timing.is_some() {
            std::iter::once(0..total_frames).collect()
        } else {
            plan_gif_chunks(total_frames, fps, cores, requested_chunks, camera_blur)
        };

        if plan.len() > 1 {
            if base
                .user_cancellation
                .as_ref()
                .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
            {
                return Err("Export cancelled".to_string());
            }

            let extra_segments = futures::future::try_join_all((1..plan.len()).map(|_| {
                cap_editor::create_segments_without_audio(
                    &base.recording_meta,
                    &base.studio_meta,
                    base.force_ffmpeg_decoder,
                )
            }))
            .await;

            match extra_segments {
                Ok(extra_segments) => {
                    if crate::reads_recordings_forward(&base.project_config) {
                        for segment in extra_segments.iter().flatten() {
                            segment.decoders.prefer_sequential_access();
                        }
                    }
                    info!(
                        chunks = plan.len(),
                        total_frames, fps, camera_blur, "Exporting GIF with parallel chunks"
                    );
                    match Box::pin(self.export_parallel_chunks(
                        &mut base,
                        ParallelGifPlan {
                            encoder_path: &encoder_path,
                            output_size,
                            quality,
                            chunks: &plan,
                            extra_segments,
                            camera_blur,
                            temporary_output: temporary_output.clone(),
                        },
                        on_progress,
                    ))
                    .await
                    {
                        Ok(()) => {
                            return base.finish_video_output(gif_output_path, temporary_output);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => {
                    warn!(
                        error = %error,
                        "Failed to open extra decoders for parallel GIF export, falling back to single chunk"
                    );
                }
            }
        }

        Box::pin(self.export_single_chunk(
            &mut base,
            &encoder_path,
            output_size,
            quality,
            temporary_output.clone(),
            on_progress,
        ))
        .await?;
        base.finish_video_output(gif_output_path, temporary_output)
    }

    async fn export_single_chunk(
        self,
        base: &mut ExporterBase,
        encoder_path: &Path,
        output_size: (u32, u32),
        quality: cap_enc_gif::GifQuality,
        temporary_output: Option<Arc<TemporaryExportOutput>>,
        mut on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<(), String> {
        let meta = &base.studio_meta;
        let (tx_image_data, mut video_rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(4);
        let fps = self.fps;

        trace!("Creating GIF encoder at path '{}'", encoder_path.display());

        let gif_encoder = cap_enc_gif::GifEncoderWrapper::new_with_quality(
            encoder_path,
            output_size.0,
            output_size.1,
            fps,
            quality,
        )
        .map_err(|e| format!("Failed to create GIF encoder: {e}"))?;

        let sample_timing = base.sample_timing.clone();
        let user_cancellation = base.user_cancellation.clone();
        let reserved_encoder_path = base.reserved_encoder_path.clone();
        let encoder_output = temporary_output;
        let encoder_thread = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let _output_guard = encoder_output;
            let _reserved_encoder_guard = reserved_encoder_path;
            let mut gif_encoder = gif_encoder;
            let mut frame_count = 0;

            while let Some((frame, _frame_number)) = video_rx.blocking_recv() {
                if !(on_progress)(frame_count) {
                    return Err("Export cancelled".to_string());
                }

                let add_result = match Arc::try_unwrap(frame.data) {
                    Ok(data) => {
                        gif_encoder.add_frame_owned(data, frame.padded_bytes_per_row as usize)
                    }
                    Err(shared) => {
                        gif_encoder.add_frame(&shared, frame.padded_bytes_per_row as usize)
                    }
                };
                if let Err(e) = add_result {
                    return Err(format!("Failed to add frame to GIF: {e}"));
                }

                if sample_timing
                    .as_ref()
                    .is_some_and(|timing| timing.is_cancelled())
                    || user_cancellation
                        .as_ref()
                        .is_some_and(|cancel| cancel.load(Ordering::Relaxed))
                {
                    return Err("Export cancelled".to_string());
                }
                frame_count += 1;
                if let Some(timing) = &sample_timing {
                    timing.record_frame(frame.frame_number);
                }
            }

            if let Err(e) = gif_encoder.finish() {
                return Err(format!("Failed to finish GIF: {e}"));
            }

            Ok(())
        })
        .then(|f| async { f.map_err(|e| e.to_string()).and_then(|v| v) });

        let render_video_task = Box::pin(cap_rendering::render_video_to_channel(
            &base.render_constants,
            &base.project_config,
            tx_image_data,
            &base.recording_meta,
            meta,
            to_render_segments(&base.segments),
            fps,
            self.resolution_base,
            &base.recordings,
            base.sample_windows.clone(),
            true,
        ))
        .then(|f| async { f.map_err(|v| v.to_string()) });

        let (encoder, render) = tokio::join!(encoder_thread, render_video_task);
        encoder?;
        render?;
        Ok(())
    }

    async fn export_parallel_chunks(
        self,
        base: &mut ExporterBase,
        run: ParallelGifPlan<'_>,
        on_progress: impl FnMut(u32) -> bool + Send + 'static,
    ) -> Result<(), String> {
        let ParallelGifPlan {
            encoder_path,
            output_size,
            quality,
            chunks: plan,
            extra_segments,
            camera_blur,
            temporary_output,
        } = run;
        let fps = self.fps;
        let progress = Arc::new(GifProgress::new(
            on_progress,
            base.user_cancellation.clone(),
        ));
        let shared = GifRenderShared {
            constants: base.render_constants.clone(),
            project: Arc::new(base.project_config.clone()),
            recording_meta: Arc::new(base.recording_meta.clone()),
            studio_meta: Arc::new(base.studio_meta.clone()),
            recordings: base.recordings.clone(),
            fps,
            resolution_base: self.resolution_base,
        };

        let mut chunk_temps = Vec::with_capacity(plan.len());
        for _ in 0..plan.len() {
            let chunk_temp = tempfile::Builder::new()
                .prefix("cap-gif-chunk-")
                .suffix(".gif")
                .tempfile()
                .map_err(|e| format!("Failed to create temporary GIF chunk file: {e}"))?
                .into_temp_path();
            chunk_temps.push(chunk_temp);
        }

        let mut render_handles: Vec<std::thread::JoinHandle<Result<(), String>>> =
            Vec::with_capacity(plan.len());
        let mut encode_handles: Vec<
            std::thread::JoinHandle<Result<Option<EncodedGifChunk>, String>>,
        > = Vec::with_capacity(plan.len());

        for ((index, range), chunk_temp) in plan.iter().enumerate().zip(chunk_temps) {
            let segments = if index == 0 {
                to_render_segments(&base.segments)
            } else {
                to_render_segments(&extra_segments[index - 1])
            };
            let preroll = if index > 0 && camera_blur {
                crate::mp4::turbo::preroll_frames(fps, range.start)
            } else {
                0
            };
            let render_range = (range.start - preroll)..range.end;
            let chunk_range = range.clone();

            let (tx, mut rx) = tokio::sync::mpsc::channel::<(RenderedFrame, u32)>(2);

            let render_shared = shared.clone();
            let render_progress = Arc::clone(&progress);
            let render_handle = match std::thread::Builder::new()
                .name(format!("gif-render-{index}"))
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())?;
                    let result = runtime
                        .block_on(cap_rendering::render_video_to_channel(
                            &render_shared.constants,
                            &render_shared.project,
                            tx,
                            &render_shared.recording_meta,
                            &render_shared.studio_meta,
                            segments,
                            render_shared.fps,
                            render_shared.resolution_base,
                            &render_shared.recordings,
                            Some(FrameWindows::new(vec![render_range])),
                            true,
                        ))
                        .map_err(|e| e.to_string());
                    if let Err(error) = &result
                        && !render_progress.stopped()
                    {
                        render_progress.fail(error.clone());
                    }
                    result
                }) {
                Ok(handle) => handle,
                Err(e) => {
                    progress.stop();
                    for h in encode_handles {
                        let _ = h.join();
                    }
                    for h in render_handles {
                        let _ = h.join();
                    }
                    return Err(format!("Failed to start GIF render thread: {e}"));
                }
            };
            render_handles.push(render_handle);

            let encode_progress = Arc::clone(&progress);
            let chunk_quality = quality.clone();
            let encode_handle = match std::thread::Builder::new()
                .name(format!("gif-encode-{index}"))
                .spawn(move || -> Result<Option<EncodedGifChunk>, String> {
                    let mut encoder: Option<cap_enc_gif::GifEncoderWrapper> = None;
                    let mut expected_frame = chunk_range.start;

                    while let Some((frame, _)) = rx.blocking_recv() {
                        if encode_progress.stopped() {
                            return Ok(None);
                        }
                        if frame.frame_number < chunk_range.start
                            || frame.frame_number >= chunk_range.end
                        {
                            continue;
                        }
                        if frame.frame_number != expected_frame {
                            let message = format!(
                                "GIF chunk {index} received frame {} out of order (expected {expected_frame})",
                                frame.frame_number
                            );
                            encode_progress.fail(message.clone());
                            return Err(message);
                        }
                        expected_frame += 1;
                        if !encode_progress.frame_rendered() {
                            return Ok(None);
                        }

                        let gif_encoder = match encoder.as_mut() {
                            Some(enc) => enc,
                            None => {
                                let created =
                                    cap_enc_gif::GifEncoderWrapper::new_chunk_with_quality(
                                        &chunk_temp,
                                        output_size.0,
                                        output_size.1,
                                        fps,
                                        chunk_quality.clone(),
                                        chunk_range.start,
                                    )
                                    .map_err(|e| format!("Failed to create GIF encoder: {e}"))?;
                                encoder.insert(created)
                            }
                        };

                        let add_result = match Arc::try_unwrap(frame.data) {
                            Ok(data) => gif_encoder
                                .add_frame_owned(data, frame.padded_bytes_per_row as usize),
                            Err(shared) => {
                                gif_encoder.add_frame(&shared, frame.padded_bytes_per_row as usize)
                            }
                        };
                        if let Err(e) = add_result {
                            let message = format!("Failed to add frame to GIF: {e}");
                            encode_progress.fail(message.clone());
                            return Err(message);
                        }

                        if encode_progress.stopped() {
                            return Ok(None);
                        }
                    }

                    if encode_progress.stopped() {
                        return Ok(None);
                    }

                    let expected_count = chunk_range.end - chunk_range.start;
                    if expected_frame != chunk_range.end {
                        let received = expected_frame - chunk_range.start;
                        let message = format!(
                            "GIF chunk {index} rendered {received} of {expected_count} expected frames"
                        );
                        encode_progress.fail(message.clone());
                        return Err(message);
                    }

                    let Some(gif_encoder) = encoder else {
                        return Ok(None);
                    };
                    let frames_encoded = gif_encoder.frame_count();
                    if frames_encoded != expected_count {
                        let message = format!(
                            "GIF chunk {index} encoded {frames_encoded} of {expected_count} expected frames"
                        );
                        encode_progress.fail(message.clone());
                        return Err(message);
                    }
                    if let Err(e) = gif_encoder.finish() {
                        let message = format!("Failed to finish GIF chunk: {e}");
                        encode_progress.fail(message.clone());
                        return Err(message);
                    }

                    Ok(Some(EncodedGifChunk {
                        path: chunk_temp,
                        start_frame: chunk_range.start,
                        frames_encoded,
                    }))
                }) {
                Ok(handle) => handle,
                Err(e) => {
                    progress.stop();
                    for h in encode_handles {
                        let _ = h.join();
                    }
                    for h in render_handles {
                        let _ = h.join();
                    }
                    return Err(format!("Failed to start GIF encoder thread: {e}"));
                }
            };
            encode_handles.push(encode_handle);
        }

        let stitch_path = encoder_path.to_path_buf();
        let reserved_encoder_path = base.reserved_encoder_path.clone();
        let stitch_output_guard = temporary_output;
        let stitch_progress = Arc::clone(&progress);
        let expected_chunks = plan.len();

        let result = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let _output_guard = stitch_output_guard;
            let _reserved_guard = reserved_encoder_path;

            let mut chunks = Vec::with_capacity(encode_handles.len());
            let mut first_error: Option<String> = None;

            for handle in encode_handles {
                match handle.join() {
                    Ok(Ok(Some(chunk))) => chunks.push(chunk),
                    Ok(Ok(None)) => {}
                    Ok(Err(err)) => {
                        if first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                    Err(_) => {
                        let msg = "GIF encoder thread panicked".to_string();
                        stitch_progress.fail(msg.clone());
                        if first_error.is_none() {
                            first_error = Some(msg);
                        }
                    }
                }
            }

            for handle in render_handles {
                match handle.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        if !stitch_progress.stopped() && first_error.is_none() {
                            first_error = Some(err);
                        }
                    }
                    Err(_) => {
                        let msg = "GIF render thread panicked".to_string();
                        stitch_progress.fail(msg.clone());
                        if first_error.is_none() {
                            first_error = Some(msg);
                        }
                    }
                }
            }

            if stitch_progress.was_cancelled() {
                return Err("Export cancelled".to_string());
            }
            if let Some(err) = stitch_progress.take_failure().or(first_error) {
                return Err(err);
            }
            if chunks.len() != expected_chunks {
                return Err(format!(
                    "GIF export produced {} of {expected_chunks} expected chunks",
                    chunks.len()
                ));
            }
            if chunks.is_empty() {
                return Err("No frames were rendered during GIF export".to_string());
            }

            let stitch_inputs: Vec<(&Path, Option<u64>)> = chunks
                .iter()
                .map(|chunk| {
                    let start_cs = cap_enc_gif::frame_to_centiseconds(chunk.start_frame, fps);
                    let end_cs = cap_enc_gif::frame_to_centiseconds(
                        chunk.start_frame + chunk.frames_encoded,
                        fps,
                    );
                    let target_cs = end_cs.saturating_sub(start_cs).max(2);
                    (chunk.path.as_ref(), Some(target_cs))
                })
                .collect();

            cap_enc_gif::stitch_gif_chunk_files(&stitch_inputs, &stitch_path)
                .map_err(|e| format!("Failed to stitch GIF chunks: {e}"))
        })
        .await
        .map_err(|e| e.to_string())?;

        drop(extra_segments);
        result
    }
}

struct ParallelGifPlan<'a> {
    encoder_path: &'a Path,
    output_size: (u32, u32),
    quality: cap_enc_gif::GifQuality,
    chunks: &'a [Range<u32>],
    extra_segments: Vec<Vec<SegmentMedia>>,
    camera_blur: bool,
    temporary_output: Option<Arc<TemporaryExportOutput>>,
}

struct EncodedGifChunk {
    path: tempfile::TempPath,
    start_frame: u32,
    frames_encoded: u32,
}

#[derive(Clone)]
struct GifRenderShared {
    constants: Arc<RenderVideoConstants>,
    project: Arc<ProjectConfiguration>,
    recording_meta: Arc<RecordingMeta>,
    studio_meta: Arc<StudioRecordingMeta>,
    recordings: Arc<ProjectRecordingsMeta>,
    fps: u32,
    resolution_base: XY<u32>,
}

struct GifProgress<F> {
    frames: Mutex<(u32, F)>,
    stop: AtomicBool,
    user: Option<Arc<AtomicBool>>,
    cancelled: AtomicBool,
    failure: Mutex<Option<String>>,
}

impl<F: FnMut(u32) -> bool> GifProgress<F> {
    fn new(on_progress: F, user: Option<Arc<AtomicBool>>) -> Self {
        Self {
            frames: Mutex::new((0, on_progress)),
            stop: AtomicBool::new(false),
            user,
            cancelled: AtomicBool::new(false),
            failure: Mutex::new(None),
        }
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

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
        let mut guard = self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopped() {
            return false;
        }
        let (rendered, on_progress) = &mut *guard;
        let keep_going = on_progress(*rendered);
        *rendered += 1;
        if !keep_going {
            self.cancelled.store(true, Ordering::Relaxed);
            self.stop.store(true, Ordering::Relaxed);
            return false;
        }
        if self
            .user
            .as_ref()
            .is_some_and(|user| user.load(Ordering::Relaxed))
        {
            self.stop.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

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

    fn take_failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

fn to_render_segments(segments: &[SegmentMedia]) -> Vec<RenderSegment> {
    segments
        .iter()
        .map(|s| RenderSegment {
            cursor: s.cursor.clone(),
            hover_changes: s.hover_changes.clone(),
            keyboard: s.keyboard.clone(),
            decoders: s.decoders.clone(),
            render_display: true,
        })
        .collect()
}

fn has_camera_background_blur(project: &ProjectConfiguration) -> bool {
    if !project.requires_camera() {
        return false;
    }
    if project.camera.background_blur.is_active() {
        return true;
    }
    project.timeline.as_ref().is_some_and(|timeline| {
        timeline.style_segments.iter().any(|segment| {
            segment.enabled
                && segment
                    .overrides
                    .camera
                    .as_ref()
                    .is_some_and(|camera| camera.background_blur.is_active())
        })
    })
}

fn plan_gif_chunks(
    total_frames: u32,
    fps: u32,
    cores: usize,
    requested: Option<usize>,
    camera_blur: bool,
) -> Vec<Range<u32>> {
    if total_frames <= 1 {
        return std::iter::once(0..total_frames).collect();
    }

    let count = match requested {
        Some(count) => count
            .clamp(1, MAX_REQUESTED_GIF_CHUNKS)
            .min(total_frames as usize),
        None => {
            if cores < 2 || total_frames < MIN_PARALLEL_GIF_FRAMES {
                1
            } else {
                let max_by_cores = (cores / 3).clamp(2, MAX_AUTO_GIF_CHUNKS);
                let max_by_frames = (total_frames / MIN_FRAMES_PER_GIF_CHUNK).max(1) as usize;
                let mut count = max_by_cores.min(max_by_frames);
                if camera_blur {
                    while count > 1 {
                        let min_chunk = total_frames / count as u32;
                        let preroll = crate::mp4::turbo::preroll_frames(fps, min_chunk);
                        if preroll * 2 < min_chunk {
                            break;
                        }
                        count -= 1;
                    }
                }
                count
            }
        }
    };

    let length = total_frames / count as u32;
    let remainder = total_frames % count as u32;
    let mut start = 0;
    (0..count as u32)
        .map(|index| {
            let end = start + length + u32::from(index < remainder);
            let range = start..end;
            start = end;
            range
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_chunk_plan_covers_timeline_contiguously() {
        for (total, fps, cores, requested, blur) in [
            (300, 30, 18, None, false),
            (300, 30, 2, None, false),
            (95, 30, 18, None, false),
            (60, 30, 18, None, false),
            (59, 30, 18, None, false),
            (300, 30, 1, None, false),
            (100, 60, 18, Some(4), false),
            (120, 30, 18, None, true),
            (60, 30, 18, None, true),
            (1, 30, 18, None, false),
            (0, 30, 18, None, false),
        ] {
            let chunks = plan_gif_chunks(total, fps, cores, requested, blur);
            assert!(!chunks.is_empty());
            assert_eq!(chunks[0].start, 0);
            assert_eq!(chunks.last().unwrap().end, total);
            for pair in chunks.windows(2) {
                assert_eq!(pair[0].end, pair[1].start);
                assert!(pair[0].len().abs_diff(pair[1].len()) <= 1);
            }
        }
    }

    #[test]
    fn gif_chunk_plan_respects_thresholds_and_core_counts() {
        assert_eq!(plan_gif_chunks(59, 30, 18, None, false).len(), 1);
        assert_eq!(plan_gif_chunks(60, 30, 18, None, false).len(), 2);
        assert_eq!(plan_gif_chunks(90, 30, 18, None, false).len(), 3);
        assert_eq!(plan_gif_chunks(120, 30, 18, None, false).len(), 4);
        assert_eq!(plan_gif_chunks(300, 30, 1, None, false).len(), 1);
        assert_eq!(plan_gif_chunks(300, 30, 2, None, false).len(), 2);
        assert_eq!(plan_gif_chunks(300, 30, 8, None, false).len(), 2);
        assert_eq!(plan_gif_chunks(300, 30, 9, None, false).len(), 3);
        assert_eq!(plan_gif_chunks(300, 30, 12, None, false).len(), 4);
        assert_eq!(plan_gif_chunks(300, 30, 18, Some(1), false).len(), 1);
        assert_eq!(plan_gif_chunks(60, 30, 18, None, true).len(), 1);
        assert_eq!(plan_gif_chunks(120, 30, 18, None, true).len(), 3);
    }
}
