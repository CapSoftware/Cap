use std::{path::PathBuf, sync::Arc};

use base64::{Engine, engine::general_purpose::STANDARD};
use cap_editor::{CursorTimelineMemo, EditorInstance, ZoomTimelineCache, ZoomTimelineRequest};
use cap_project::{CursorEvents, ProjectConfiguration, RecordingMeta, TimelineFrameMapping, XY};
use cap_rendering::{
    FrameRenderer, FrameWindows, PrecomputedCursorTimeline, ProjectUniforms,
    RecordingSegmentDecoders, RenderQuality, RenderSegment, RenderVideoConstants, RenderedFrame,
    RendererLayers, TransitionRenderInput, ZoomTransformTimeline,
};
use image::{
    ImageFormat, Rgba, RgbaImage,
    codecs::jpeg::JpegEncoder,
    flat::{FlatSamples, SampleLayout},
};
use serde::{Deserialize, Serialize};

use crate::{
    ExportError, ExporterBase, ExporterBuilder,
    gif::{DEFAULT_GIF_QUALITY, GifQuality},
    make_cursor_only_project, synthesize_default_timeline,
};

const GIF_PREVIEW_JPEG_QUALITY: u8 = 95;

impl ExporterBase {
    pub async fn for_timeline_frame(
        recording_meta: RecordingMeta,
        config: ProjectConfiguration,
        output_path: PathBuf,
        force_ffmpeg_decoder: bool,
    ) -> Result<Self, crate::ExporterBuildError> {
        Self::builder(recording_meta.project_path.clone())
            .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
            .with_output_path(output_path)
            .with_config(config)
            .keep_playback_audio()
            .build_inner(None, false, Some(recording_meta))
            .await
    }

    pub fn render_config(&self) -> &ProjectConfiguration {
        &self.project_config
    }

    pub async fn render_timeline_frame(
        &self,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
    ) -> Result<RenderedFrame, ExportError> {
        self.render_timeline_frames(&[frame_number], fps, resolution_base)
            .await?
            .pop()
            .ok_or_else(|| ExportError::Other(format!("Could not render frame {frame_number}")))
    }

    pub async fn render_timeline_frames(
        &self,
        frame_numbers: &[u32],
        fps: u32,
        resolution_base: XY<u32>,
    ) -> Result<Vec<RenderedFrame>, ExportError> {
        if fps == 0 || resolution_base.x == 0 || resolution_base.y == 0 {
            return Err(ExportError::Other(
                "FPS and resolution must be positive".into(),
            ));
        }
        let windows = timeline_frame_windows(frame_numbers, self.total_frames(fps))?;
        let (sender, mut frames) = tokio::sync::mpsc::channel(1);
        let render = Box::pin(cap_rendering::render_video_to_channel(
            &self.render_constants,
            &self.project_config,
            sender,
            &self.recording_meta,
            &self.studio_meta,
            self.segments
                .iter()
                .map(|segment| RenderSegment {
                    cursor: segment.cursor.clone(),
                    hover_changes: segment.hover_changes.clone(),
                    keyboard: segment.keyboard.clone(),
                    decoders: segment.decoders.clone(),
                    render_display: true,
                })
                .collect(),
            fps,
            resolution_base,
            &self.recordings,
            cap_rendering::FrameSelection::Exact(windows),
            true,
        ));
        let collect = async move {
            let mut rendered = Vec::with_capacity(frame_numbers.len());
            for &expected in frame_numbers {
                let (frame, _) = frames.recv().await.ok_or_else(|| {
                    ExportError::Other(format!("Could not render frame {expected}"))
                })?;
                if frame.frame_number != expected {
                    return Err(ExportError::Other(format!(
                        "Expected frame {expected}, received {}",
                        frame.frame_number
                    )));
                }
                rendered.push(frame);
            }
            if frames.recv().await.is_some() {
                return Err(ExportError::Other("Renderer returned extra frames".into()));
            }
            Ok(rendered)
        };
        let ((), rendered) =
            tokio::try_join!(async { render.await.map_err(ExportError::from) }, collect)?;
        Ok(rendered)
    }
}

fn timeline_frame_windows(
    frame_numbers: &[u32],
    total_frames: u32,
) -> Result<FrameWindows, ExportError> {
    if !(1..=16).contains(&frame_numbers.len()) {
        return Err(ExportError::Other("Select between 1 and 16 frames".into()));
    }
    if !frame_numbers.is_sorted_by(|a, b| a < b) {
        return Err(ExportError::Other(
            "Frame numbers must be unique and in ascending order".into(),
        ));
    }
    if frame_numbers.iter().any(|&frame| frame >= total_frames) {
        return Err(ExportError::Other("Frame is outside the timeline".into()));
    }
    Ok(FrameWindows::new(
        frame_numbers
            .iter()
            .map(|&frame| frame..frame + 1)
            .collect(),
    ))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ExportPreviewSettings {
    pub fps: u32,
    pub resolution_base: XY<u32>,
    pub compression_bpp: f32,
    #[serde(default)]
    pub cursor_only: bool,
    /// Set for a GIF export: the preview shows the frame reduced to a GIF
    /// palette at this quality instead of the MP4 compression estimate.
    #[serde(default)]
    pub gif_quality: Option<GifQuality>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExportPreviewResult {
    pub jpeg_base64: String,
    pub estimated_size_mb: f64,
    pub actual_width: u32,
    pub actual_height: u32,
    pub frame_render_time_ms: f64,
    pub total_frames: u32,
}

pub async fn render_preview(
    project_path: PathBuf,
    frame_time: f64,
    settings: ExportPreviewSettings,
    force_ffmpeg_decoder: bool,
) -> Result<ExportPreviewResult, ExportError> {
    let mut exporter_builder =
        ExporterBase::builder(project_path.clone()).with_force_ffmpeg_decoder(force_ffmpeg_decoder);

    if settings.cursor_only {
        let meta = RecordingMeta::load_for_project(&project_path)
            .map_err(|e| ExportError::Other(format!("Failed to load recording meta: {e}")))?;
        exporter_builder =
            exporter_builder.with_config(make_cursor_only_project(meta.project_config()));
    }

    let exporter_base = exporter_builder
        .build_video_only()
        .await
        .map_err(|e| ExportError::Other(format!("Exporter build error: {e}")))?;

    render_preview_with_base(exporter_base, frame_time, settings).await
}

fn preview_builder_with_config(
    project_path: PathBuf,
    project_config: ProjectConfiguration,
    settings: ExportPreviewSettings,
    force_ffmpeg_decoder: bool,
) -> ExporterBuilder {
    let project_config = if settings.cursor_only {
        make_cursor_only_project(project_config)
    } else {
        project_config
    };
    ExporterBase::builder(project_path)
        .with_config(project_config)
        .with_force_ffmpeg_decoder(force_ffmpeg_decoder)
}

pub async fn render_preview_with_config(
    project_path: PathBuf,
    project_config: ProjectConfiguration,
    frame_time: f64,
    settings: ExportPreviewSettings,
    force_ffmpeg_decoder: bool,
) -> Result<ExportPreviewResult, ExportError> {
    let exporter_base =
        preview_builder_with_config(project_path, project_config, settings, force_ffmpeg_decoder)
            .build_video_only()
            .await
            .map_err(|error| ExportError::Other(format!("Exporter build error: {error}")))?;
    render_preview_with_base(exporter_base, frame_time, settings).await
}

/// Everything a preview frame needs, borrowed from whichever owner already
/// holds the decoders and GPU pipelines.
struct PreviewSource<'a> {
    project_config: &'a ProjectConfiguration,
    render_constants: &'a RenderVideoConstants,
    segments: Vec<PreviewSegment<'a>>,
    total_duration: f64,
    layers_cache: Option<&'a std::sync::Mutex<Option<RendererLayers>>>,
    zoom_cache: Option<&'a ZoomTimelineCache>,
}

struct PreviewSegment<'a> {
    decoders: &'a RecordingSegmentDecoders,
    cursor: &'a Arc<CursorEvents>,
    hover_changes: &'a cap_rendering::HoverChanges,
    cursor_timelines: Option<&'a Arc<CursorTimelineMemo>>,
}

impl PreviewSegment<'_> {
    fn cursor_timeline(
        &self,
        project_config: &ProjectConfiguration,
    ) -> Arc<PrecomputedCursorTimeline> {
        match self.cursor_timelines {
            Some(memo) => memo.get(self.cursor, self.hover_changes, &project_config.cursor),
            None => Arc::new(PrecomputedCursorTimeline::from_project(
                self.cursor,
                &self.hover_changes.times_ms(),
                project_config,
            )),
        }
    }
}

async fn render_preview_with_base(
    exporter_base: ExporterBase,
    frame_time: f64,
    settings: ExportPreviewSettings,
) -> Result<ExportPreviewResult, ExportError> {
    let total_duration = cap_rendering::get_duration(
        &exporter_base.recordings,
        &exporter_base.recording_meta,
        &exporter_base.studio_meta,
        &exporter_base.project_config,
    );
    let source = PreviewSource {
        project_config: &exporter_base.project_config,
        render_constants: &exporter_base.render_constants,
        segments: exporter_base
            .segments
            .iter()
            .map(|segment| PreviewSegment {
                decoders: &segment.decoders,
                cursor: &segment.cursor,
                hover_changes: &segment.hover_changes,
                cursor_timelines: None,
            })
            .collect(),
        total_duration,
        layers_cache: None,
        zoom_cache: None,
    };
    render_preview_frame(source, frame_time, settings).await
}

/// Render the preview through an open editor's decoders and GPU pipelines
/// instead of building a fresh exporter (a new wgpu device, every shader, and
/// a cold decoder per recording segment) for each frame. This is what makes the
/// export page's preview respond in one frame's worth of work rather than
/// seconds.
pub async fn render_preview_with_editor(
    editor: &EditorInstance,
    project_config: ProjectConfiguration,
    frame_time: f64,
    settings: ExportPreviewSettings,
) -> Result<ExportPreviewResult, ExportError> {
    let recording_meta = editor.meta();
    let studio_meta = recording_meta
        .studio_meta()
        .ok_or_else(|| ExportError::Other("Cannot preview non-studio recordings".to_string()))?;
    let mut project_config = project_config;
    if settings.cursor_only {
        project_config = make_cursor_only_project(project_config);
    }
    synthesize_default_timeline(&mut project_config, &editor.recordings);
    cap_project::synchronize_legacy_keyboard(recording_meta, &mut project_config);
    cap_project::synchronize_captions(
        &mut project_config,
        &editor
            .recordings
            .segments
            .iter()
            .map(|segment| segment.display.duration)
            .collect::<Vec<_>>(),
    );
    let total_duration = cap_rendering::get_duration(
        &editor.recordings,
        recording_meta,
        studio_meta,
        &project_config,
    );

    let _pause_prefetch = EditorPreviewGuard::new(editor);
    let source = PreviewSource {
        project_config: &project_config,
        render_constants: &editor.render_constants,
        segments: editor
            .segment_medias
            .iter()
            .map(|segment| PreviewSegment {
                decoders: &segment.decoders,
                cursor: &segment.cursor,
                hover_changes: &segment.hover_changes,
                cursor_timelines: Some(&segment.cursor_timelines),
            })
            .collect(),
        total_duration,
        layers_cache: Some(&editor.preview_layers),
        zoom_cache: Some(&editor.preview_zoom_timelines),
    };
    render_preview_frame(source, frame_time, settings).await
}

/// Holds the editor's `export_preview_active` flag so its idle prefetch does
/// not compete with the preview for the decoders.
struct EditorPreviewGuard<'a>(&'a EditorInstance);

impl<'a> EditorPreviewGuard<'a> {
    fn new(editor: &'a EditorInstance) -> Self {
        editor
            .export_preview_active
            .store(true, std::sync::atomic::Ordering::Release);
        Self(editor)
    }
}

impl Drop for EditorPreviewGuard<'_> {
    fn drop(&mut self) {
        self.0
            .export_preview_active
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

async fn render_preview_frame(
    source: PreviewSource<'_>,
    frame_time: f64,
    settings: ExportPreviewSettings,
) -> Result<ExportPreviewResult, ExportError> {
    let PreviewSource {
        project_config,
        render_constants,
        segments,
        total_duration,
        layers_cache,
        zoom_cache,
    } = source;
    if !frame_time.is_finite()
        || frame_time < 0.
        || frame_time >= total_duration
        || settings.fps == 0
    {
        return Err(ExportError::Other(
            "Frame time is outside project duration".to_string(),
        ));
    }
    let frame_number = (frame_time * f64::from(settings.fps)).floor() as u32;
    let frame_time = f64::from(frame_number) / f64::from(settings.fps);
    let project_config = &Arc::new(project_config.clone());
    let transition_mapping = project_config.timeline.as_ref().and_then(|timeline| {
        if timeline.transitions.is_empty() {
            return None;
        }
        match timeline.get_frame_mapping(frame_time) {
            Some(TimelineFrameMapping::Transition {
                outgoing,
                kind,
                progress,
                ..
            }) => Some((outgoing, kind, progress)),
            _ => None,
        }
    });
    let (segment_time, clip_index) =
        cap_rendering::timeline_frame_source(project_config, frame_time).ok_or_else(|| {
            ExportError::Other("Frame time is outside project duration".to_string())
        })?;
    let recording_clip = clip_index as u32;
    let segment_media = segments
        .get(clip_index)
        .ok_or_else(|| ExportError::Other("Recording clip is unavailable".to_string()))?;
    let render_start = std::time::Instant::now();
    let segment_frames = if let Some(segment_time) = segment_time {
        let offsets = project_config
            .clips
            .iter()
            .find(|v| v.index == recording_clip)
            .map(|v| v.offsets)
            .unwrap_or_default();
        segment_media
            .decoders
            .get_frames(
                segment_time as f32,
                project_config.requires_camera() && !settings.cursor_only,
                !settings.cursor_only,
                offsets,
            )
            .await
            .ok_or_else(|| ExportError::Other("Failed to decode frame".to_string()))?
    } else {
        cap_rendering::DecodedSegmentFrames::timeline_tail(render_constants.options.screen_size)
    };

    let timeline_secs = (frame_number as f32 + 1.0) / settings.fps as f32;
    let cursor_timeline = segment_media.cursor_timeline(project_config);
    let build_uniforms = |zoom_timeline: &ZoomTransformTimeline,
                          cursor_events: &CursorEvents,
                          frames: &cap_rendering::DecodedSegmentFrames,
                          cursor: &PrecomputedCursorTimeline| {
        ProjectUniforms::new_with_precomputed_cursor(
            render_constants,
            project_config,
            frame_number,
            settings.fps,
            settings.resolution_base,
            cursor_events,
            frames,
            total_duration,
            zoom_timeline,
            cursor,
        )
        .with_quality(RenderQuality::Export)
    };
    let uniforms = if let Some(zoom_cache) = zoom_cache {
        zoom_cache.with_timeline(
            ZoomTimelineRequest {
                project: project_config,
                cursor: segment_media.cursor,
                duration_secs: total_duration,
                screen_size: render_constants.options.screen_size,
                camera_size: render_constants
                    .options
                    .camera_size
                    .filter(|_| segment_media.decoders.has_camera()),
                recording_clip,
                outgoing: false,
                timeline_secs,
            },
            |zoom_timeline| {
                build_uniforms(
                    zoom_timeline,
                    segment_media.cursor,
                    &segment_frames,
                    &cursor_timeline,
                )
            },
        )
    } else {
        let mut zoom_timeline = ZoomTransformTimeline::from_project_for_clip(
            project_config,
            segment_media.cursor,
            total_duration,
            render_constants.options.screen_size,
            render_constants
                .options
                .camera_size
                .filter(|_| segment_media.decoders.has_camera()),
            recording_clip,
        );
        zoom_timeline.ensure_precomputed_until(timeline_secs);
        build_uniforms(
            &zoom_timeline,
            segment_media.cursor,
            &segment_frames,
            &cursor_timeline,
        )
    };

    let mut frame_renderer = FrameRenderer::new(render_constants);
    let mut layers = layers_cache
        .and_then(|cache| {
            let mut guard = cache.lock().ok()?;
            guard.take()
        })
        .map(|mut cached| {
            cached.reset_frame_state();
            cached
        })
        .unwrap_or_else(|| {
            RendererLayers::new_with_options(
                &render_constants.device,
                &render_constants.queue,
                render_constants.is_software_adapter,
            )
        });

    let frame = if let Some((outgoing, kind, progress)) = transition_mapping {
        let outgoing_media = segments
            .get(outgoing.segment.recording_clip as usize)
            .ok_or_else(|| {
                ExportError::Other("Outgoing recording clip is unavailable".to_string())
            })?;
        let outgoing_offsets = project_config
            .clips
            .iter()
            .find(|clip| clip.index == outgoing.segment.recording_clip)
            .map(|clip| clip.offsets)
            .unwrap_or_default();
        let outgoing_decoders = if outgoing.segment.recording_clip == recording_clip {
            outgoing_media.decoders.transition_side().await
        } else {
            outgoing_media.decoders
        };
        let outgoing_frames = outgoing_decoders
            .get_frames(
                outgoing.source_time as f32,
                project_config.requires_camera() && !settings.cursor_only,
                !settings.cursor_only,
                outgoing_offsets,
            )
            .await
            .ok_or_else(|| ExportError::Other("Failed to decode outgoing frame".to_string()))?;
        let outgoing_cursor_timeline = if outgoing.segment.recording_clip == recording_clip {
            None
        } else {
            Some(outgoing_media.cursor_timeline(project_config))
        };
        let outgoing_cursor = outgoing_cursor_timeline
            .as_ref()
            .unwrap_or(&cursor_timeline);
        let outgoing_uniforms = if let Some(zoom_cache) = zoom_cache {
            zoom_cache.with_timeline(
                ZoomTimelineRequest {
                    project: project_config,
                    cursor: outgoing_media.cursor,
                    duration_secs: total_duration,
                    screen_size: render_constants.options.screen_size,
                    camera_size: render_constants
                        .options
                        .camera_size
                        .filter(|_| outgoing_media.decoders.has_camera()),
                    recording_clip: outgoing.segment.recording_clip,
                    outgoing: true,
                    timeline_secs,
                },
                |outgoing_zoom| {
                    build_uniforms(
                        outgoing_zoom,
                        outgoing_media.cursor,
                        &outgoing_frames,
                        outgoing_cursor,
                    )
                },
            )
        } else {
            let mut outgoing_zoom = ZoomTransformTimeline::from_project_for_outgoing_clip(
                project_config,
                outgoing_media.cursor,
                total_duration,
                render_constants.options.screen_size,
                render_constants
                    .options
                    .camera_size
                    .filter(|_| outgoing_media.decoders.has_camera()),
                outgoing.segment.recording_clip,
            );
            outgoing_zoom.ensure_precomputed_until(timeline_secs);
            build_uniforms(
                &outgoing_zoom,
                outgoing_media.cursor,
                &outgoing_frames,
                outgoing_cursor,
            )
        };

        frame_renderer
            .render_transition_immediate(
                TransitionRenderInput {
                    segment_frames: outgoing_frames,
                    uniforms: outgoing_uniforms,
                    cursor: outgoing_media.cursor.as_ref(),
                    render_display: !settings.cursor_only,
                },
                TransitionRenderInput {
                    segment_frames,
                    uniforms,
                    cursor: segment_media.cursor.as_ref(),
                    render_display: !settings.cursor_only,
                },
                kind,
                progress as f32,
                &mut layers,
            )
            .await?
    } else {
        frame_renderer
            .render_immediate(
                segment_frames,
                uniforms,
                segment_media.cursor.as_ref(),
                !settings.cursor_only,
                &mut layers,
            )
            .await?
    };

    let frame_render_time_ms = render_start.elapsed().as_secs_f64() * 1000.0;
    let width = frame.width;
    let height = frame.height;

    let jpeg_buffer = match settings.gif_quality.filter(|_| !settings.cursor_only) {
        Some(quality) => match encode_gif_preview_jpeg(&frame, quality) {
            Ok(jpeg) => jpeg,
            Err(error) => {
                tracing::warn!(%error, "GIF preview fell back to the unquantized frame");
                encode_preview_jpeg(&frame, GIF_PREVIEW_JPEG_QUALITY)?
            }
        },
        None => encode_preview_jpeg(&frame, bpp_to_jpeg_quality(settings.compression_bpp))?,
    };
    drop(frame);

    let duration_seconds = total_duration;
    let fps_f64 = settings.fps as f64;
    let total_frames = (duration_seconds * fps_f64).ceil() as u32;
    let total_pixels = (settings.resolution_base.x * settings.resolution_base.y) as f64;
    let estimated_size_mb = if settings.cursor_only {
        let total_frames_f64 = (duration_seconds * fps_f64).ceil();
        estimate_cursor_only_size_mb(total_pixels, total_frames_f64)
    } else {
        let effective_fps = ((fps_f64 - 30.0).max(0.0) * 0.6) + fps_f64.min(30.0);
        let video_bitrate = total_pixels * settings.compression_bpp as f64 * effective_fps;
        let audio_bitrate = 192_000.0;
        let total_bitrate = video_bitrate + audio_bitrate;
        let encoder_efficiency = 0.5;
        (total_bitrate * encoder_efficiency * duration_seconds) / (8.0 * 1024.0 * 1024.0)
    };

    if let Some(cache) = layers_cache
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some(layers);
    }

    Ok(ExportPreviewResult {
        jpeg_base64: STANDARD.encode(&jpeg_buffer),
        estimated_size_mb,
        actual_width: width,
        actual_height: height,
        frame_render_time_ms,
        total_frames,
    })
}

fn estimate_cursor_only_size_mb(total_pixels: f64, total_frames: f64) -> f64 {
    let bytes_per_frame = total_pixels * 0.4;
    (bytes_per_frame * total_frames) / (1024.0 * 1024.0)
}

fn bpp_to_jpeg_quality(bpp: f32) -> u8 {
    ((bpp - 0.04) / (0.3 - 0.04) * (95.0 - 40.0) + 40.0).clamp(40.0, 95.0) as u8
}

fn encode_gif_preview_jpeg(
    frame: &RenderedFrame,
    quality: GifQuality,
) -> Result<Vec<u8>, ExportError> {
    let image = gif_quantized_frame(frame, quality)?;
    let mut jpeg_buffer = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg_buffer, GIF_PREVIEW_JPEG_QUALITY)
        .encode_image(&image)
        .map_err(|e| ExportError::Other(format!("Failed to encode JPEG: {e}")))?;
    Ok(jpeg_buffer)
}

fn gif_quantized_frame(
    frame: &RenderedFrame,
    quality: GifQuality,
) -> Result<RgbaImage, ExportError> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let stride = frame.padded_bytes_per_row as usize;
    let row_bytes = width.saturating_mul(4);
    let required_len = stride
        .checked_mul(height.saturating_sub(1))
        .and_then(|offset| offset.checked_add(row_bytes));
    if width == 0
        || height == 0
        || stride < row_bytes
        || required_len.is_none_or(|required| frame.data.len() < required)
    {
        return Err(ExportError::Other(
            "Preview frame buffer does not match its layout".to_string(),
        ));
    }

    let mut pixels = Vec::with_capacity(width * height);
    for row in frame.data.chunks(stride).take(height) {
        pixels.extend(
            row[..row_bytes]
                .chunks_exact(4)
                .map(|pixel| rgb::RGBA8::new(pixel[0], pixel[1], pixel[2], pixel[3])),
        );
    }

    let (collector, writer) = gifski::new(gifski::Settings {
        width: Some(frame.width),
        height: Some(frame.height),
        quality: quality.quality.unwrap_or(DEFAULT_GIF_QUALITY),
        fast: quality.fast.unwrap_or(false),
        repeat: gifski::Repeat::Infinite,
    })
    .map_err(|e| ExportError::Other(format!("Failed to create GIF preview encoder: {e}")))?;

    let mut gif = Vec::new();
    std::thread::scope(|scope| {
        let written = scope.spawn(|| writer.write(&mut gif, &mut gifski::progress::NoProgress {}));
        let added = collector.add_frame_rgba(0, imgref::Img::new(pixels, width, height), 0.0);
        drop(collector);
        let written = written
            .join()
            .map_err(|_| ExportError::Other("GIF preview encoder panicked".to_string()))?;
        added
            .and(written)
            .map_err(|e| ExportError::Other(format!("Failed to encode GIF preview: {e}")))
    })?;

    image::load_from_memory_with_format(&gif, ImageFormat::Gif)
        .map(|image| image.into_rgba8())
        .map_err(|e| ExportError::Other(format!("Failed to decode GIF preview: {e}")))
}

fn encode_preview_jpeg(frame: &RenderedFrame, quality: u8) -> Result<Vec<u8>, ExportError> {
    let width = usize::try_from(frame.width)
        .map_err(|_| ExportError::Other("Preview frame width is too large".to_string()))?;
    let height = usize::try_from(frame.height)
        .map_err(|_| ExportError::Other("Preview frame height is too large".to_string()))?;
    if width == 0 || height == 0 {
        return Err(ExportError::Other(
            "Preview frame dimensions must be non-zero".to_string(),
        ));
    }

    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| ExportError::Other("Preview frame row is too large".to_string()))?;
    let height_stride = usize::try_from(frame.padded_bytes_per_row)
        .map_err(|_| ExportError::Other("Preview frame row stride is too large".to_string()))?;
    if height_stride < row_bytes {
        return Err(ExportError::Other("Preview frame rows overlap".to_string()));
    }
    let required_len = height_stride
        .checked_mul(height - 1)
        .and_then(|offset| offset.checked_add(row_bytes))
        .ok_or_else(|| ExportError::Other("Preview frame buffer is too large".to_string()))?;
    if frame.data.len() < required_len {
        return Err(ExportError::Other(
            "Preview frame buffer is shorter than its layout".to_string(),
        ));
    }

    let samples = FlatSamples {
        samples: frame.data.as_ref().as_slice(),
        layout: SampleLayout {
            channels: 4,
            channel_stride: 1,
            width: frame.width,
            width_stride: 4,
            height: frame.height,
            height_stride,
        },
        color_hint: None,
    };
    let view = samples
        .as_view::<Rgba<u8>>()
        .map_err(|e| ExportError::Other(format!("Invalid preview frame layout: {e}")))?;

    let mut jpeg_buffer = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_buffer, quality);
    encoder
        .encode_image(&view)
        .map_err(|e| ExportError::Other(format!("Failed to encode JPEG: {e}")))?;
    Ok(jpeg_buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_frame_windows_preserve_exactly_the_requested_indices() {
        let windows = timeline_frame_windows(&[0, 1, 14, 15, 16, 29], 30).unwrap();
        assert_eq!(windows.windows(), &[0..2, 14..17, 29..30]);
        assert_eq!(windows.len(), 6);
        let numbers: Vec<_> = (0..17).collect();
        assert!(timeline_frame_windows(&numbers[..16], 30).is_ok());
        assert!(timeline_frame_windows(&numbers, 30).is_err());
        for invalid in [&[][..], &[1, 1], &[2, 0], &[0, 30], &[u32::MAX]] {
            assert!(timeline_frame_windows(invalid, 30).is_err());
        }
    }

    fn frame(width: u32, height: u32, stride: usize, mut state: u64) -> RenderedFrame {
        let mut data = vec![0xa5; stride * height as usize];
        for y in 0..height as usize {
            for x in 0..width as usize {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let offset = y * stride + x * 4;
                data[offset] = (state >> 56) as u8;
                data[offset + 1] = (state >> 48) as u8;
                data[offset + 2] = (state >> 40) as u8;
                data[offset + 3] = (state >> 32) as u8;
            }
        }
        RenderedFrame {
            data: Arc::new(data),
            width,
            height,
            padded_bytes_per_row: stride as u32,
            frame_number: 0,
            target_time_ns: 0,
        }
    }

    fn legacy_jpeg(frame: &RenderedFrame, quality: u8) -> Vec<u8> {
        let rgb_data: Vec<u8> = frame
            .data
            .chunks(frame.padded_bytes_per_row as usize)
            .flat_map(|row| {
                row[..(frame.width * 4) as usize]
                    .chunks(4)
                    .flat_map(|chunk| [chunk[0], chunk[1], chunk[2]])
            })
            .collect();
        let mut jpeg_buffer = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_buffer, quality);
        encoder
            .encode(
                &rgb_data,
                frame.width,
                frame.height,
                image::ExtendedColorType::Rgb8,
            )
            .unwrap();
        jpeg_buffer
    }

    #[test]
    fn flat_samples_jpeg_matches_legacy_bytes() {
        for (width, height, stride) in [(1, 1, 4), (13, 9, 64)] {
            let frame = frame(width, height, stride, 0x1234_5678_9abc_def0);
            for quality in [40, 70, 95] {
                assert_eq!(
                    encode_preview_jpeg(&frame, quality).unwrap(),
                    legacy_jpeg(&frame, quality),
                    "{width}x{height} stride={stride} quality={quality}"
                );
            }
        }

        let padded = frame(13, 9, 64, 0x1234_5678_9abc_def0);
        let required_len = 64 * (9 - 1) + 13 * 4;
        let mut without_trailing_padding = padded.clone();
        without_trailing_padding.data = Arc::new(padded.data[..required_len].to_vec());
        for quality in [40, 70, 95] {
            assert_eq!(
                encode_preview_jpeg(&without_trailing_padding, quality).unwrap(),
                legacy_jpeg(&without_trailing_padding, quality),
                "13x9 stride=64 without trailing padding quality={quality}"
            );
        }
    }

    #[test]
    fn gif_preview_keeps_the_frame_size_and_uses_a_gif_palette() {
        for (width, height, stride) in [(48, 32, 48 * 4), (33, 17, 256)] {
            let frame = frame(width, height, stride, 7);
            for quality in [None, Some(70), Some(50)] {
                let image = gif_quantized_frame(
                    &frame,
                    GifQuality {
                        quality,
                        fast: None,
                    },
                )
                .unwrap();
                assert_eq!((image.width(), image.height()), (width, height));
                let colors: std::collections::HashSet<[u8; 4]> =
                    image.pixels().map(|pixel| pixel.0).collect();
                assert!(colors.len() <= 256, "{} colors", colors.len());
                assert!(
                    !encode_gif_preview_jpeg(
                        &frame,
                        GifQuality {
                            quality,
                            fast: None
                        }
                    )
                    .unwrap()
                    .is_empty()
                );
            }
        }
    }

    #[test]
    fn gif_preview_rejects_a_frame_that_does_not_match_its_layout() {
        let mut short = frame(8, 8, 32, 3);
        short.data = Arc::new(vec![0; 16]);
        let quality = GifQuality {
            quality: None,
            fast: None,
        };
        assert!(gif_quantized_frame(&short, quality).is_err());
        let mut overlapping = frame(8, 8, 32, 3);
        overlapping.padded_bytes_per_row = 16;
        assert!(gif_quantized_frame(&overlapping, quality).is_err());
    }

    #[test]
    fn rejects_overlapping_rows_and_short_buffers() {
        let mut overlapping = frame(13, 9, 64, 1);
        overlapping.padded_bytes_per_row = 51;
        assert!(encode_preview_jpeg(&overlapping, 70).is_err());

        let valid = frame(13, 9, 64, 2);
        let mut short = valid.clone();
        let required_len = 64 * (9 - 1) + 13 * 4;
        short.data = Arc::new(vec![0; required_len - 1]);
        assert!(encode_preview_jpeg(&short, 70).is_err());

        let mut empty = valid;
        empty.width = 0;
        assert!(encode_preview_jpeg(&empty, 70).is_err());
    }
}

#[cfg(test)]
mod subtitle_preview_tests {
    use super::*;

    #[test]
    fn immediate_export_preview_keeps_enabled_captions_regardless_of_legacy_export_toggle() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("project-config.json");
        for export in [false, true] {
            let current = ProjectConfiguration {
                captions: Some(cap_project::CaptionsData {
                    settings: cap_project::CaptionSettings {
                        enabled: true,
                        export_with_subtitles: export,
                        ..Default::default()
                    },
                    ..Default::default()
                }),
                ..Default::default()
            };
            let original = serde_json::to_value(&current).unwrap();
            let mut stale = current.clone();
            stale
                .captions
                .as_mut()
                .unwrap()
                .settings
                .export_with_subtitles = !export;
            let stale_bytes = serde_json::to_vec(&stale).unwrap();
            std::fs::write(&path, &stale_bytes).unwrap();
            let mut builder = preview_builder_with_config(
                temp.path().to_path_buf(),
                current.clone(),
                ExportPreviewSettings {
                    fps: 30,
                    resolution_base: XY::new(1280, 720),
                    compression_bpp: 0.15,
                    cursor_only: false,
                    gif_quality: None,
                },
                true,
            );
            let preview = builder.load_project_config().unwrap();
            assert!(preview.captions.as_ref().unwrap().settings.enabled);
            assert_eq!(
                preview.captions.unwrap().settings.export_with_subtitles,
                export
            );
            assert_eq!(std::fs::read(&path).unwrap(), stale_bytes);
            assert_eq!(serde_json::to_value(current).unwrap(), original);
            assert!(builder.force_ffmpeg_decoder);
        }
    }

    #[test]
    fn current_config_export_preview_preserves_cursor_only_override() {
        let current = ProjectConfiguration {
            captions: Some(cap_project::CaptionsData {
                settings: cap_project::CaptionSettings {
                    enabled: true,
                    export_with_subtitles: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut builder = preview_builder_with_config(
            PathBuf::from("unused-current-config-project"),
            current,
            ExportPreviewSettings {
                fps: 30,
                resolution_base: XY::new(1280, 720),
                compression_bpp: 0.15,
                cursor_only: true,
                gif_quality: None,
            },
            false,
        );
        assert!(builder.load_project_config().unwrap().captions.is_none());
    }
}

#[cfg(test)]
mod video_only_preview_tests {
    use super::*;

    fn studio_project() -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=15:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
                "-map",
                "0:v",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-g",
                "15",
                "-bf",
                "0",
                "-sc_threshold",
                "0",
                "-threads",
                "1",
            ])
            .arg(project.path().join("display.mp4"))
            .args(["-map", "1:a", "-c:a", "aac", "-ac", "2"])
            .arg(project.path().join("mic.m4a"))
            .output()
            .unwrap();
        assert!(generated.status.success(), "{generated:?}");
        std::fs::write(
            project.path().join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "Video-only preview test",
                "segments": [{
                    "display": {"path": "display.mp4", "fps": 15},
                    "mic": {"path": "mic.m4a"}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        ProjectConfiguration::default()
            .write(project.path())
            .unwrap();
        project
    }

    fn settings(cursor_only: bool) -> ExportPreviewSettings {
        ExportPreviewSettings {
            fps: 15,
            resolution_base: XY::new(64, 64),
            compression_bpp: 0.2,
            cursor_only,
            gif_quality: None,
        }
    }

    fn assert_same_preview(actual: ExportPreviewResult, expected: &ExportPreviewResult) {
        assert_eq!(actual.jpeg_base64, expected.jpeg_base64);
        assert_eq!(actual.actual_width, expected.actual_width);
        assert_eq!(actual.actual_height, expected.actual_height);
        assert_eq!(actual.total_frames, expected.total_frames);
        assert_eq!(
            actual.estimated_size_mb.to_bits(),
            expected.estimated_size_mb.to_bits()
        );
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn exact_previews_never_cross_a_cut_to_recover_a_broken_keyframe() {
        let project = studio_project();
        let movie = project.path().join("display.mp4");
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{"recordingSegment":0,"start":0.0,"end":0.75,"timescale":1.0}],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let render = async |force_ffmpeg| {
            ExporterBase::builder(project.path().to_path_buf())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(force_ffmpeg)
                .build_video_only()
                .await
                .unwrap()
                .render_timeline_frames(&[0, 7, 10], 15, XY::new(64, 64))
                .await
        };
        assert_eq!(render(true).await.unwrap().len(), 3);
        let mut data = std::fs::read(&movie).unwrap();
        let packets: Vec<_> = ffmpeg::format::input(&movie)
            .unwrap()
            .packets()
            .map(|(_, packet)| {
                let start = usize::try_from(packet.position()).unwrap();
                (start..start + packet.size(), packet.is_key())
            })
            .collect();
        assert!(packets[0].1 && packets[15].1);
        let read = async |index| {
            ExporterBase::builder(project.path().to_path_buf())
                .with_config(ProjectConfiguration::default())
                .with_force_ffmpeg_decoder(true)
                .build_video_only()
                .await
                .unwrap()
                .render_timeline_frames(&[index], 15, XY::new(64, 64))
                .await
        };
        let clean = read(15).await.unwrap();
        let mut damaged = data.clone();
        for (range, _) in &packets[7..15] {
            damaged[range.clone()].fill(0);
        }
        std::fs::write(&movie, &damaged).unwrap();
        assert!(read(14).await.is_err());
        let recovered = read(15).await.unwrap();
        assert_eq!(&*recovered[0].data, &*clean[0].data);
        data[packets[0].0.clone()].fill(0);
        std::fs::write(&movie, &data).unwrap();
        for force_ffmpeg in [true, false] {
            assert!(render(force_ffmpeg).await.is_err());
        }
        for (range, _) in packets {
            data[range].fill(0);
        }
        std::fs::write(&movie, &data).unwrap();
        assert!(render(true).await.is_err());
        let path = project.path().join("recording-meta.json");
        let mut meta: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        meta["blank"] = true.into();
        std::fs::write(path, serde_json::to_vec(&meta).unwrap()).unwrap();
        assert_eq!(render(true).await.unwrap().len(), 3);
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn exact_previews_stop_before_a_damaged_keyframe_outside_the_cut() {
        for b_frames in ["0", "2"] {
            let project = tempfile::tempdir().unwrap();
            let movie = project.path().join("display.mp4");
            let generated = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=red:s=320x180:r=30:d=2,drawbox=c=blue:t=fill:enable='gte(n,30)'",
                    "-c:v",
                    "libx264",
                    "-crf",
                    "10",
                    "-g",
                    "30",
                    "-bf",
                    b_frames,
                    "-sc_threshold",
                    "0",
                    "-pix_fmt",
                    "yuv420p",
                    "-threads",
                    "1",
                ])
                .arg(&movie)
                .output()
                .unwrap();
            assert!(generated.status.success(), "{generated:?}");
            let mut data = std::fs::read(&movie).unwrap();
            let mut input = ffmpeg::format::input(&movie).unwrap();
            let (stream, packet) = input.packets().nth(30).unwrap();
            assert!(packet.is_key());
            assert_eq!(
                packet.pts().unwrap() as f64 * f64::from(stream.time_base()),
                1.0
            );
            let start = usize::try_from(packet.position()).unwrap();
            data[start..start + packet.size()].fill(0);
            drop(input);
            std::fs::write(&movie, data).unwrap();
            std::fs::write(
                project.path().join("recording-meta.json"),
                serde_json::to_vec(&serde_json::json!({
                    "pretty_name":"Exclusive end",
                    "segments":[{"display":{"path":"display.mp4","fps":30,"start_time":0.0}}]
                }))
                .unwrap(),
            )
            .unwrap();
            for force_ffmpeg in [false, true] {
                let render = async |end: f64, indices: &[u32]| {
                    let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
                        "timeline": {"segments": [{"recordingSegment":0,"start":0,"end":end,"timescale":1}],"zoomSegments":[]}
                    })).unwrap();
                    ExporterBase::builder(project.path().to_path_buf())
                        .with_config(config)
                        .with_force_ffmpeg_decoder(force_ffmpeg)
                        .build_video_only()
                        .await
                        .unwrap()
                        .render_timeline_frames(indices, 60, XY::new(320, 180))
                        .await
                };
                for (end, indices) in [
                    (1.0, &[59][..]),
                    (1.0, &[56, 57, 58, 59]),
                    (0.95, &[53, 54, 55, 56]),
                ] {
                    let frames = render(end, indices).await.unwrap();
                    assert_eq!(frames.len(), indices.len());
                    for frame in &frames {
                        let center = (frame.height / 2 * frame.padded_bytes_per_row
                            + frame.width / 2 * 4) as usize;
                        let rgb = &frame.data[center..center + 3];
                        assert!(
                            rgb[0] > 230 && rgb[1] < 25 && rgb[2] < 25,
                            "b_frames={b_frames}, force_ffmpeg={force_ffmpeg}: {rgb:?}"
                        );
                    }
                }
                assert!(render(1.01, &[60]).await.is_err());
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn exact_previews_hide_a_delayed_camera_across_cuts() {
        let project = tempfile::tempdir().unwrap();
        for (name, color) in [("display", "purple"), ("camera", "cyan")] {
            let generated = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    &format!("color={color}:s=320x180:r=30:d=2"),
                    "-c:v",
                    "libx264",
                    "-g",
                    "30",
                    "-bf",
                    "0",
                    "-threads",
                    "1",
                ])
                .arg(project.path().join(format!("{name}.mp4")))
                .output()
                .unwrap();
            assert!(generated.status.success(), "{generated:?}");
        }
        std::fs::write(
            project.path().join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name":"Camera delay",
                "segments":[{
                    "display":{"path":"display.mp4","fps":30,"start_time":0.0},
                    "camera":{"path":"camera.mp4","fps":30,"start_time":0.0}
                }]
            }))
            .unwrap(),
        )
        .unwrap();
        let before =
            serde_json::json!({"recordingSegment":0, "start":0, "end":0.25, "timescale":1});
        let after = serde_json::json!({"recordingSegment":0, "start":0.75, "end":2, "timescale":1});
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "clips": [{"index":0,"offsets":{"camera":-0.5},"offsetsAutoCalculated":false}],
            "timeline": {"segments": [before, after, before], "zoomSegments":[]}
        }))
        .unwrap();
        for force_ffmpeg in [false, true] {
            let frames = ExporterBase::builder(project.path().to_path_buf())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(force_ffmpeg)
                .build_video_only()
                .await
                .unwrap()
                .render_timeline_frames(&[0, 7, 8, 44, 45, 50], 30, XY::new(320, 180))
                .await
                .unwrap();
            let visible = frames
                .iter()
                .map(|frame| {
                    frame
                        .data
                        .chunks_exact(4)
                        .filter(|pixel| pixel[0] < 70 && pixel[1] > 135 && pixel[2] > 135)
                        .count()
                        > 20
                })
                .collect::<Vec<_>>();
            assert_eq!(
                visible,
                [false, false, true, true, false, false],
                "force_ffmpeg={force_ffmpeg}"
            );
        }
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn exact_previews_distinguish_samples_that_round_to_the_same_frame() {
        let project = tempfile::tempdir().unwrap();
        let generated = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                concat!(
                    "color=red:s=64x64:r=30:d=1,",
                    "drawbox=c=blue:t=fill:enable='eq(n,14)',",
                    "drawbox=c=lime:t=fill:enable='eq(n,15)',",
                    "drawbox=c=yellow:t=fill:enable='gte(n,16)',",
                    "settb=1/30000,setpts='if(eq(N,14),14760,if(eq(N,15),15180,N*1000))'"
                ),
                "-enc_time_base",
                "1/30000",
                "-fps_mode",
                "passthrough",
                "-video_track_timescale",
                "30000",
                "-c:v",
                "libx264",
                "-g",
                "30",
                "-bf",
                "0",
                "-threads",
                "1",
            ])
            .arg(project.path().join("display.mp4"))
            .output()
            .unwrap();
        assert!(generated.status.success(), "{generated:?}");
        std::fs::write(
            project.path().join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name":"Repeated clips",
                "segments":[{"display":{"path":"display.mp4","fps":30,"start_time":0.0}}]
            }))
            .unwrap(),
        )
        .unwrap();
        let clip =
            serde_json::json!({"recordingSegment":0, "start":0.492, "end":0.592, "timescale":1});
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {"segments": [clip, clip, clip], "zoomSegments":[]}
        }))
        .unwrap();
        for force_ffmpeg in [false, true] {
            let base = ExporterBase::builder(project.path().to_path_buf())
                .with_config(config.clone())
                .with_force_ffmpeg_decoder(force_ffmpeg)
                .build_video_only()
                .await
                .unwrap();
            for requested in [&[6][..], &[0, 1, 2, 5, 6, 7, 8, 11, 12, 13, 14, 17]] {
                let frames = base
                    .render_timeline_frames(requested, 60, XY::new(64, 64))
                    .await
                    .unwrap();
                assert_eq!(frames.len(), requested.len());
                for (frame, &index) in frames.iter().zip(requested) {
                    let center = (frame.height / 2 * frame.padded_bytes_per_row
                        + frame.width / 2 * 4) as usize;
                    let pixel = &frame.data[center..center + 3];
                    let expected: [u8; 3] = match index % 6 {
                        0 => [0, 0, 255],
                        1 | 2 => [0, 255, 0],
                        _ => [255, 255, 0],
                    };
                    assert!(
                        pixel.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) < 12),
                        "frame {index}, force_ffmpeg={force_ffmpeg}: {pixel:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn isolated_export_frame_uses_the_edited_timeline() {
        let project = studio_project();
        let config: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [
                    {"recordingSegment": 0, "start": 0.0, "end": 0.5, "timescale": 1.0},
                    {"recordingSegment": 0, "start": 1.0, "end": 2.0, "timescale": 2.0}
                ],
                "zoomSegments": []
            }
        }))
        .unwrap();
        let base = ExporterBase::builder(project.path().to_path_buf())
            .with_config(config)
            .with_force_ffmpeg_decoder(true)
            .build_video_only()
            .await
            .unwrap();
        assert_eq!(base.total_frames(30), 30);
        let frame = base
            .render_timeline_frame(18, 30, XY::new(64, 64))
            .await
            .unwrap();
        assert_eq!(frame.frame_number, 18);
        assert_eq!((frame.width, frame.height), (64, 64));
        let requested = [0, 14, 15, 18, 29];
        let frames = base
            .render_timeline_frames(&requested, 30, XY::new(64, 64))
            .await
            .unwrap();
        assert!(frames.iter().map(|frame| frame.frame_number).eq(requested));
        assert!(frames[3].data == frame.data);
        assert!(frames[0].data != frames[4].data);
        let (source_time, segment) = base.render_config().get_segment_time(0.6).unwrap();
        assert_eq!(segment.timescale, 2.0);
        assert!((source_time - 1.2).abs() < 0.00001);
        assert!(
            base.render_timeline_frame(30, 30, XY::new(64, 64))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn video_only_previews_match_eager_jpeg_and_metadata() {
        let project = studio_project();
        for cursor_only in [false, true] {
            let config = ProjectConfiguration::load(project.path()).unwrap();
            let base = preview_builder_with_config(
                project.path().to_path_buf(),
                config.clone(),
                settings(cursor_only),
                true,
            )
            .build()
            .await
            .unwrap();
            let expected = render_preview_with_base(base, 0.5, settings(cursor_only))
                .await
                .unwrap();
            let actual = render_preview(
                project.path().to_path_buf(),
                0.5,
                settings(cursor_only),
                true,
            )
            .await
            .unwrap();
            assert_same_preview(actual, &expected);
            let actual = render_preview_with_config(
                project.path().to_path_buf(),
                config,
                0.5,
                settings(cursor_only),
                true,
            )
            .await
            .unwrap();
            assert_same_preview(actual, &expected);
        }
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg, ffprobe and a wgpu adapter"]
    async fn preview_does_not_decode_unused_corrupt_audio() {
        let project = studio_project();
        let audio = project.path().join("mic.m4a");
        let expected = render_preview(project.path().to_path_buf(), 0.5, settings(false), true)
            .await
            .unwrap();
        let packets = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_packets",
                "-show_entries",
                "packet=pts_time,pos,size",
                "-of",
                "json",
            ])
            .arg(&audio)
            .output()
            .unwrap();
        assert!(packets.status.success());
        let packets: serde_json::Value = serde_json::from_slice(&packets.stdout).unwrap();
        let packet = packets["packets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|packet| packet["pts_time"].as_str().unwrap().parse::<f64>().unwrap() > 1.5)
            .unwrap();
        let position: usize = packet["pos"].as_str().unwrap().parse().unwrap();
        let size: usize = packet["size"].as_str().unwrap().parse().unwrap();
        let mut bytes = std::fs::read(&audio).unwrap();
        bytes[position..position + size].fill(0xff);
        std::fs::write(audio, bytes).unwrap();
        let eager = ExporterBase::builder(project.path().to_path_buf())
            .with_force_ffmpeg_decoder(true)
            .build()
            .await;
        assert!(matches!(
            eager,
            Err(crate::ExporterBuildError::MediaLoad(_))
        ));
        let actual = render_preview(project.path().to_path_buf(), 0.5, settings(false), true)
            .await
            .unwrap();
        assert_same_preview(actual, &expected);
        let config = ProjectConfiguration::load(project.path()).unwrap();
        let actual = render_preview_with_config(
            project.path().to_path_buf(),
            config,
            0.5,
            settings(false),
            true,
        )
        .await
        .unwrap();
        assert_same_preview(actual, &expected);
    }
}

#[cfg(test)]
mod preview_cache_benchmark {
    use super::*;
    use cap_editor::{CursorTimelineMemo, ZoomTimelineCache, ZoomTimelineRequest};
    use cap_project::{CursorClickEvent, CursorEvents, CursorMoveEvent};
    use cap_rendering::{HoverChanges, ProjectRecordingsMeta, SegmentRecordings, Video};
    use std::{hint::black_box, sync::Arc, time::Instant};

    pub(super) struct PreviewBenchmarkFixture {
        pub(super) project: ProjectConfiguration,
        pub(super) recording_meta: RecordingMeta,
        pub(super) recordings: ProjectRecordingsMeta,
        pub(super) cursor: Arc<CursorEvents>,
        pub(super) hover_changes: HoverChanges,
        pub(super) durations: Vec<f64>,
        pub(super) frame_number: u32,
        pub(super) fps: u32,
    }

    impl PreviewBenchmarkFixture {
        pub(super) fn new() -> Self {
            let duration = 3600.0;
            let text_segments: Vec<_> = (0..100)
                .map(|index| {
                    let start = 10.0 + index as f64 * 35.0;
                    serde_json::json!({"start": start, "end": start + 1.0, "layout": "fullscreen"})
                })
                .collect();
            let zoom_segments: Vec<_> = (0..60)
                .map(|index| {
                    let start = 20.0 + index as f64 * 50.0;
                    serde_json::json!({"start": start, "end": start + 8.0, "amount": 2.0, "mode": "auto"})
                })
                .collect();
            let timeline: cap_project::TimelineConfiguration =
                serde_json::from_value(serde_json::json!({
                    "segments": [{"recordingSegment": 0, "start": 0.0, "end": duration, "timescale": 1.0}],
                    "zoomSegments": zoom_segments,
                    "textSegments": text_segments
                }))
                .unwrap();
            let captions: Vec<cap_project::CaptionSegment> = (0..1000)
                .map(|index| {
                    let start = index as f32 * 3.5;
                    let words: Vec<_> = (0..10)
                        .map(|word| {
                            let word_start = start + word as f32 * 0.33;
                            cap_project::CaptionWord {
                                text: "word".to_string(),
                                start: word_start,
                                end: word_start + 0.3,
                            }
                        })
                        .collect();
                    cap_project::CaptionSegment {
                        id: format!("caption-{index}"),
                        start,
                        end: words.last().map_or(start + 3.3, |word| word.end),
                        text: "spoken words here".to_string(),
                        words,
                        recording_clip: None,
                    }
                })
                .collect();
            let mut project = ProjectConfiguration {
                timeline: Some(timeline),
                captions: Some(cap_project::CaptionsData {
                    segments: captions,
                    source_timed: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let durations = vec![duration];
            cap_project::synchronize_captions(&mut project, &durations);
            let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
                "pretty_name": "preview benchmark",
                "segments": [{"display": {"path": "display.mp4", "fps": 30}}]
            }))
            .unwrap();
            let recordings = ProjectRecordingsMeta {
                segments: vec![SegmentRecordings {
                    display: Video {
                        duration,
                        width: 1920,
                        height: 1080,
                        fps: 30,
                        start_time: 0.0,
                    },
                    camera: None,
                    mic: None,
                    system_audio: None,
                }],
            };
            let moves: Vec<_> = (0..180_000)
                .map(|index| {
                    let time_ms = index as f64 * 20.0;
                    let phase = time_ms / 1000.0;
                    CursorMoveEvent {
                        active_modifiers: Vec::new(),
                        cursor_id: "default".to_string(),
                        time_ms,
                        x: 0.5 + 0.4 * (phase * 0.7).sin(),
                        y: 0.5 + 0.3 * (phase * 1.1).cos(),
                    }
                })
                .collect();
            let clicks: Vec<_> = (0..360)
                .flat_map(|index| {
                    let time_ms = index as f64 * 10_000.0 + 2_000.0;
                    [
                        CursorClickEvent {
                            active_modifiers: Vec::new(),
                            cursor_num: 0,
                            cursor_id: "default".to_string(),
                            time_ms,
                            down: true,
                        },
                        CursorClickEvent {
                            active_modifiers: Vec::new(),
                            cursor_num: 0,
                            cursor_id: "default".to_string(),
                            time_ms: time_ms + 80.0,
                            down: false,
                        },
                    ]
                })
                .collect();
            let fps = 30;
            let frame_number = (3599.0 * f64::from(fps)).floor() as u32;
            Self {
                project,
                recording_meta,
                recordings,
                cursor: Arc::new(CursorEvents { moves, clicks }),
                hover_changes: HoverChanges::new(Vec::new()),
                durations,
                frame_number,
                fps,
            }
        }
    }

    fn legacy_synchronize_captions(project: &mut ProjectConfiguration, durations: &[f64]) {
        let derived = {
            let (Some(captions), Some(timeline)) = (&project.captions, &project.timeline) else {
                return;
            };
            if durations.is_empty() || timeline.segments.is_empty() {
                return;
            }
            cap_project::derive_caption_track_segments(&captions.segments, timeline, durations)
        };
        if let Some(timeline) = project.timeline.as_mut() {
            timeline.caption_segments = derived;
        }
    }

    fn legacy_preview_tick(fixture: &mut PreviewBenchmarkFixture) -> (f64, f64, f64) {
        let project = &mut fixture.project;
        let sync_started = Instant::now();
        synthesize_default_timeline(project, &fixture.recordings);
        cap_project::synchronize_legacy_keyboard(&fixture.recording_meta, project);
        legacy_synchronize_captions(project, &fixture.durations);
        let total_duration = cap_rendering::get_duration(
            &fixture.recordings,
            &fixture.recording_meta,
            fixture.recording_meta.studio_meta().unwrap(),
            project,
        );
        let sync_seconds = sync_started.elapsed().as_secs_f64();

        let frame_time = f64::from(fixture.frame_number) / f64::from(fixture.fps);
        let zoom_started = Instant::now();
        let mut zoom_timeline = ZoomTransformTimeline::from_project_for_clip(
            project,
            &fixture.cursor,
            total_duration,
            XY::new(1920, 1080),
            None,
            0,
        );
        zoom_timeline
            .ensure_precomputed_until((fixture.frame_number as f32 + 1.0) / fixture.fps as f32);
        let zoom_seconds = zoom_started.elapsed().as_secs_f64();

        let cursor_started = Instant::now();
        let cursor_timeline = PrecomputedCursorTimeline::from_project(
            &fixture.cursor,
            &fixture.hover_changes.times_ms(),
            project,
        );
        let cursor_seconds = cursor_started.elapsed().as_secs_f64();

        black_box(zoom_timeline.sample(frame_time as f32));
        black_box(cursor_timeline.interpolate(frame_time as f32));
        (sync_seconds, zoom_seconds, cursor_seconds)
    }

    fn cached_preview_tick(
        fixture: &mut PreviewBenchmarkFixture,
        zoom_cache: &ZoomTimelineCache,
        cursor_cache: &CursorTimelineMemo,
    ) -> (f64, f64, f64) {
        let project = &mut fixture.project;
        let sync_started = Instant::now();
        synthesize_default_timeline(project, &fixture.recordings);
        cap_project::synchronize_legacy_keyboard(&fixture.recording_meta, project);
        cap_project::synchronize_captions(project, &fixture.durations);
        let total_duration = cap_rendering::get_duration(
            &fixture.recordings,
            &fixture.recording_meta,
            fixture.recording_meta.studio_meta().unwrap(),
            project,
        );
        let sync_seconds = sync_started.elapsed().as_secs_f64();

        let frame_time = f64::from(fixture.frame_number) / f64::from(fixture.fps);
        let zoom_started = Instant::now();
        let zoom_sample = zoom_cache.with_timeline(
            ZoomTimelineRequest {
                project,
                cursor: &fixture.cursor,
                duration_secs: total_duration,
                screen_size: XY::new(1920, 1080),
                camera_size: None,
                recording_clip: 0,
                outgoing: false,
                timeline_secs: (fixture.frame_number as f32 + 1.0) / fixture.fps as f32,
            },
            |zoom_timeline| zoom_timeline.sample(frame_time as f32),
        );
        let zoom_seconds = zoom_started.elapsed().as_secs_f64();

        let cursor_started = Instant::now();
        let cursor_timeline =
            cursor_cache.get(&fixture.cursor, &fixture.hover_changes, &project.cursor);
        let cursor_seconds = cursor_started.elapsed().as_secs_f64();

        black_box(zoom_sample);
        black_box(cursor_timeline.interpolate(frame_time as f32));
        (sync_seconds, zoom_seconds, cursor_seconds)
    }

    fn process_cpu_seconds() -> Option<f64> {
        #[cfg(unix)]
        {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
            // SAFETY: `getrusage` initializes the provided `rusage` on success.
            let status = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
            if status != 0 {
                return None;
            }
            // SAFETY: initialized by a successful `getrusage` call above.
            let usage = unsafe { usage.assume_init() };
            let seconds =
                |time: libc::timeval| time.tv_sec as f64 + time.tv_usec as f64 / 1_000_000.0;
            Some(seconds(usage.ru_utime) + seconds(usage.ru_stime))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn benchmark_rows(
        rows: Vec<(f64, f64, f64, Option<f64>)>,
    ) -> (Vec<f64>, f64, f64, f64, Option<f64>) {
        let mut totals: Vec<f64> = rows
            .iter()
            .map(|(s, z, c, _)| (s + z + c) * 1000.0)
            .collect();
        totals.sort_by(f64::total_cmp);
        let sync = median_of(rows.iter().map(|(s, _, _, _)| *s * 1000.0));
        let zoom = median_of(rows.iter().map(|(_, z, _, _)| *z * 1000.0));
        let cursor = median_of(rows.iter().map(|(_, _, c, _)| *c * 1000.0));
        let cpu = rows
            .iter()
            .filter_map(|(_, _, _, cpu)| *cpu)
            .collect::<Vec<_>>();
        let cpu = (!cpu.is_empty()).then(|| median_of(cpu.into_iter()) * 1000.0);
        (totals, sync, zoom, cursor, cpu)
    }

    fn timed_tick(
        fixture: &mut PreviewBenchmarkFixture,
        tick: impl FnOnce(&mut PreviewBenchmarkFixture) -> (f64, f64, f64),
    ) -> (f64, f64, f64, Option<f64>) {
        let cpu = process_cpu_seconds();
        let (sync, zoom, cursor) = tick(fixture);
        let cpu = cpu
            .zip(process_cpu_seconds())
            .map(|(before, after)| (after - before).max(0.0));
        (sync, zoom, cursor, cpu)
    }

    #[test]
    #[ignore]
    fn benchmark_preview_timeline_cache() {
        let mut fixture = PreviewBenchmarkFixture::new();
        let zoom_cache = ZoomTimelineCache::default();
        let cursor_cache = CursorTimelineMemo::default();
        for _ in 0..2 {
            legacy_preview_tick(&mut fixture);
            cached_preview_tick(&mut fixture, &zoom_cache, &cursor_cache);
        }
        let samples = 5;
        let mut legacy_rows = Vec::with_capacity(samples);
        let mut cached_rows = Vec::with_capacity(samples);
        for sample in 0..samples {
            if sample % 2 == 0 {
                legacy_rows.push(timed_tick(&mut fixture, legacy_preview_tick));
                cached_rows.push(timed_tick(&mut fixture, |fixture| {
                    cached_preview_tick(fixture, &zoom_cache, &cursor_cache)
                }));
            } else {
                cached_rows.push(timed_tick(&mut fixture, |fixture| {
                    cached_preview_tick(fixture, &zoom_cache, &cursor_cache)
                }));
                legacy_rows.push(timed_tick(&mut fixture, legacy_preview_tick));
            }
        }
        let (legacy_totals, legacy_sync, legacy_zoom, legacy_cursor, legacy_cpu) =
            benchmark_rows(legacy_rows);
        let (cached_totals, cached_sync, cached_zoom, cached_cursor, cached_cpu) =
            benchmark_rows(cached_rows);
        let legacy_median = legacy_totals[legacy_totals.len() / 2];
        let cached_median = cached_totals[cached_totals.len() / 2];
        println!(
            "PREVIEW_BENCH legacy_median_ms={legacy_median:.3} legacy_cpu_ms={legacy_cpu:?} legacy_sync_ms={legacy_sync:.3} legacy_zoom_ms={legacy_zoom:.3} legacy_cursor_ms={legacy_cursor:.3} legacy_samples_ms={legacy_totals:?}"
        );
        println!(
            "PREVIEW_BENCH cached_median_ms={cached_median:.3} cached_cpu_ms={cached_cpu:?} cached_sync_ms={cached_sync:.3} cached_zoom_ms={cached_zoom:.3} cached_cursor_ms={cached_cursor:.3} cached_samples_ms={cached_totals:?}"
        );
        println!(
            "PREVIEW_BENCH wall_speedup={:.2}",
            legacy_median / cached_median.max(f64::MIN_POSITIVE)
        );
        if let (Some(legacy_cpu), Some(cached_cpu)) = (legacy_cpu, cached_cpu) {
            println!(
                "PREVIEW_BENCH cpu_speedup={:.2}",
                legacy_cpu / cached_cpu.max(f64::MIN_POSITIVE)
            );
        }
    }

    #[test]
    fn cached_preview_timelines_match_fresh_bits() {
        let mut fixture = PreviewBenchmarkFixture::new();
        let project = &mut fixture.project;
        synthesize_default_timeline(project, &fixture.recordings);
        cap_project::synchronize_captions(project, &fixture.durations);
        let total_duration = cap_rendering::get_duration(
            &fixture.recordings,
            &fixture.recording_meta,
            fixture.recording_meta.studio_meta().unwrap(),
            project,
        );
        let frame_time = f64::from(fixture.frame_number) / f64::from(fixture.fps);
        let until = (fixture.frame_number as f32 + 1.0) / fixture.fps as f32;
        let mut fresh_zoom = ZoomTransformTimeline::from_project_for_clip(
            project,
            &fixture.cursor,
            total_duration,
            XY::new(1920, 1080),
            None,
            0,
        );
        fresh_zoom.ensure_precomputed_until(until);
        let zoom_cache = ZoomTimelineCache::default();
        let zoom_times = [0.0f32, 5.0, 20.0, 100.0, 1000.0, frame_time as f32];
        zoom_cache.with_timeline(
            ZoomTimelineRequest {
                project,
                cursor: &fixture.cursor,
                duration_secs: total_duration,
                screen_size: XY::new(1920, 1080),
                camera_size: None,
                recording_clip: 0,
                outgoing: false,
                timeline_secs: until,
            },
            |cached| {
                for time in zoom_times {
                    let actual = cached.sample(time);
                    let expected = fresh_zoom.sample(time);
                    assert_eq!(actual.t.to_bits(), expected.t.to_bits(), "{time}");
                    for (actual, expected) in [
                        (actual.bounds.top_left.x, expected.bounds.top_left.x),
                        (actual.bounds.top_left.y, expected.bounds.top_left.y),
                        (actual.bounds.bottom_right.x, expected.bounds.bottom_right.x),
                        (actual.bounds.bottom_right.y, expected.bounds.bottom_right.y),
                    ] {
                        assert_eq!(actual.to_bits(), expected.to_bits(), "{time}");
                    }
                }
            },
        );

        let fresh_cursor = PrecomputedCursorTimeline::from_project(
            &fixture.cursor,
            &fixture.hover_changes.times_ms(),
            project,
        );
        let cursor_cache = CursorTimelineMemo::default();
        let cached_cursor =
            cursor_cache.get(&fixture.cursor, &fixture.hover_changes, &project.cursor);
        for time in [0.0f32, 1.0, 60.0, 1800.0, 3599.0] {
            match (
                cached_cursor.interpolate(time),
                fresh_cursor.interpolate(time),
            ) {
                (Some(actual), Some(expected)) => {
                    assert_eq!(
                        actual.position.coord.x.to_bits(),
                        expected.position.coord.x.to_bits()
                    );
                    assert_eq!(
                        actual.position.coord.y.to_bits(),
                        expected.position.coord.y.to_bits()
                    );
                    assert_eq!(actual.velocity.x.to_bits(), expected.velocity.x.to_bits());
                    assert_eq!(actual.velocity.y.to_bits(), expected.velocity.y.to_bits());
                    assert_eq!(actual.cursor_id, expected.cursor_id);
                }
                (None, None) => {}
                _ => panic!("cursor presence differed at {time}"),
            }
        }
    }

    pub(super) fn median_of(values: impl Iterator<Item = f64>) -> f64 {
        let mut values: Vec<_> = values.collect();
        values.sort_by(f64::total_cmp);
        values[values.len() / 2]
    }
}
