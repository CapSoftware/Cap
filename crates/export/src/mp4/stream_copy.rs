use super::{
    ExportAudioSource, ExportAudioTimeline, ExportAudioWorker, ExportCompression,
    Mp4ExportSettings, Mp4PipelineError, join_audio_thread,
};
use crate::ExporterBase;
use cap_editor::{AudioRenderer, InputSounds, get_audio_segments, load_music_tracks_uncached};
use cap_enc_ffmpeg::aac::AACEncoder;
use cap_project::{
    BackgroundConfiguration, ColorCorrection, ColorCorrectionConfiguration, DisplayNotch,
    FrameConfiguration, FrameStyle, ProjectConfiguration, StudioRecordingMeta,
    TimelineConfiguration, TimelineSegment, XY,
};
use cap_rendering::ProjectUniforms;
use image::ImageBuffer;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};
use tracing::info;

const DURATION_TOLERANCE_SECS: f64 = 1e-3;
const OFFSET_TOLERANCE_SECS: f64 = 1e-3;
const LAYOUT_TOLERANCE_PX: f64 = 0.5;

fn within_tolerance(delta: f64, tolerance: f64) -> bool {
    delta.abs() <= tolerance
}

pub(super) struct StreamCopyPlan {
    display_path: PathBuf,
    output_size: (u32, u32),
    fps: u32,
    display_duration: f64,
}

#[derive(Debug)]
pub(super) enum StreamCopyError {
    Cancelled,
    Failed(String),
    Fallback(String),
}

pub(super) fn plan(
    settings: Mp4ExportSettings,
    base: &ExporterBase,
    output_size: (u32, u32),
) -> Option<StreamCopyPlan> {
    if !matches!(settings.compression, ExportCompression::Maximum)
        || settings.custom_bpp.is_some()
        || settings.optimize_filesize
        || settings.fps == 0
        || base.sample_windows.is_some()
        || base.sample_timing.is_some()
        || base.render_constants.options.preserve_screen_alpha
    {
        return None;
    }

    #[cfg(feature = "test-hooks")]
    if base.video_encoder_failure_at.is_some() || base.turbo_chunk_failure.is_some() {
        return None;
    }

    if base.recordings.segments.len() != 1 || base.segments.len() != 1 {
        return None;
    }

    let source = resolve_single_segment_source(base)?;
    if settings.fps != source.display_fps {
        return None;
    }

    let screen_size = base.render_constants.options.screen_size;
    if output_size != (screen_size.x, screen_size.y) {
        return None;
    }

    let display_duration = base.recordings.segments[0].display.duration;
    if !display_duration.is_finite() || display_duration <= 0.0 {
        return None;
    }

    let has_cursor_events =
        !base.segments[0].cursor.moves.is_empty() || !base.segments[0].cursor.clicks.is_empty();

    if !is_visually_unaltered(
        &base.project_config,
        screen_size,
        display_duration,
        source.has_camera,
        source.recorded_notch,
        has_cursor_events,
    ) {
        return None;
    }

    let display_offset = ProjectUniforms::display_offset(
        &base.render_constants.options,
        &base.project_config,
        settings.resolution_base,
    );
    let display_size = ProjectUniforms::display_size(
        &base.render_constants.options,
        &base.project_config,
        settings.resolution_base,
    );
    if !within_tolerance(display_offset.coord.x, LAYOUT_TOLERANCE_PX)
        || !within_tolerance(display_offset.coord.y, LAYOUT_TOLERANCE_PX)
        || !within_tolerance(
            display_size.coord.x - f64::from(output_size.0),
            LAYOUT_TOLERANCE_PX,
        )
        || !within_tolerance(
            display_size.coord.y - f64::from(output_size.1),
            LAYOUT_TOLERANCE_PX,
        )
    {
        return None;
    }

    Some(StreamCopyPlan {
        display_path: source.display_path,
        output_size,
        fps: settings.fps,
        display_duration,
    })
}

struct SingleSegmentSource {
    display_path: PathBuf,
    display_fps: u32,
    has_camera: bool,
    recorded_notch: Option<DisplayNotch>,
}

fn resolve_single_segment_source(base: &ExporterBase) -> Option<SingleSegmentSource> {
    match &base.studio_meta {
        StudioRecordingMeta::SingleSegment { segment } => Some(SingleSegmentSource {
            display_path: base.recording_meta.path(&segment.display.path),
            display_fps: segment.display.fps,
            has_camera: segment.camera.is_some(),
            recorded_notch: None,
        }),
        StudioRecordingMeta::MultipleSegments { inner } => {
            if inner.audio_only || inner.blank || inner.segments.len() != 1 {
                return None;
            }
            let segment = &inner.segments[0];
            if segment.audio_only {
                return None;
            }
            let screen_offset = segment
                .latest_start_time()
                .zip(segment.display.start_time)
                .map(|(latest, display)| latest - display)
                .unwrap_or(0.0);
            if !within_tolerance(screen_offset, OFFSET_TOLERANCE_SECS) {
                return None;
            }
            Some(SingleSegmentSource {
                display_path: base.recording_meta.path(&segment.display.path),
                display_fps: segment.display.fps,
                has_camera: segment.camera.is_some(),
                recorded_notch: segment.display_notch,
            })
        }
    }
}

fn is_visually_unaltered(
    project: &ProjectConfiguration,
    screen_size: XY<u32>,
    display_duration: f64,
    has_camera: bool,
    recorded_notch: Option<DisplayNotch>,
    has_cursor_events: bool,
) -> bool {
    let ProjectConfiguration {
        aspect_ratio: _,
        background,
        camera,
        audio: _,
        cursor,
        hotkeys: _,
        timeline,
        overlay_order: _,
        overlay_order_with_shapes: _,
        captions,
        keyboard,
        clips: _,
        annotations,
        hidden_text_segments: _,
        screen_motion_blur: _,
        screen_movement_spring: _,
        screen_enhancement,
        color_correction,
        clip_alignment_version: _,
        text_size_version: _,
        text_anim_version: _,
        auto_zoom_version: _,
        auto_zoom_pending: _,
        screen_motion_version: _,
        markers: _,
        audio_visuals,
        camera_picture,
    } = project;

    let has_camera_overlay = (has_camera || camera_picture.is_some()) && !camera.hide;

    if !annotations.is_empty()
        || screen_enhancement.effective_strength() != 0.0
        || !is_identity_color_correction(color_correction)
        || audio_visuals.as_ref().is_some_and(|v| v.enabled)
        || has_camera_overlay
        || !is_unaltered_background(background, screen_size, recorded_notch)
    {
        return false;
    }

    let Some(timeline) = timeline else {
        return false;
    };

    let TimelineConfiguration {
        segments,
        transitions,
        zoom_segments,
        scene_segments,
        mask_segments,
        text_segments,
        caption_segments,
        keyboard_segments,
        audio_segments: _,
        style_segments,
        image_segments,
        shape_segments,
        camera3d_segments,
    } = timeline;

    if segments.len() != 1
        || !transitions.is_empty()
        || !zoom_segments.is_empty()
        || !scene_segments.is_empty()
        || !mask_segments.is_empty()
        || !text_segments.is_empty()
        || !image_segments.is_empty()
        || !shape_segments.is_empty()
        || !camera3d_segments.is_empty()
        || style_segments.iter().any(|style| style.enabled)
    {
        return false;
    }

    if !caption_segments.is_empty() && captions.as_ref().is_some_and(|c| c.settings.enabled) {
        return false;
    }
    if !keyboard_segments.is_empty() && keyboard.as_ref().is_some_and(|k| k.settings.enabled) {
        return false;
    }

    let TimelineSegment {
        recording_clip,
        timescale,
        start,
        end,
        name: _,
        speed_audio_mode: _,
        volume: _,
        hide_cursor,
        voice_eq: _,
    } = &segments[0];

    let cursor_hidden = cursor.hide || hide_cursor.unwrap_or(false);
    if has_cursor_events && !cursor_hidden {
        return false;
    }

    *recording_clip == 0
        && (*timescale - 1.0).abs() <= 1e-6
        && start.abs() <= 1e-6
        && (*end - display_duration).abs() <= DURATION_TOLERANCE_SECS
        && (timeline.duration() - display_duration).abs() <= DURATION_TOLERANCE_SECS
}

fn is_unaltered_background(
    background: &BackgroundConfiguration,
    screen_size: XY<u32>,
    recorded_notch: Option<DisplayNotch>,
) -> bool {
    let BackgroundConfiguration {
        source: _,
        blur: _,
        padding,
        padding_mode: _,
        rounding,
        rounding_type: _,
        inset,
        crop,
        display_position,
        shadow: _,
        advanced_shadow: _,
        border,
        frame,
        notch,
    } = background;

    if *padding != 0.0 || *rounding != 0.0 || *inset != 0 {
        return false;
    }

    if let Some(crop) = crop
        && (crop.position.x != 0
            || crop.position.y != 0
            || crop.size.x != screen_size.x
            || crop.size.y != screen_size.y)
    {
        return false;
    }

    if let Some(position) = display_position
        && (!within_tolerance(position.x - 0.5, 1e-6) || !within_tolerance(position.y - 0.5, 1e-6))
    {
        return false;
    }

    if border
        .as_ref()
        .is_some_and(|b| b.enabled && b.width > 0.0 && b.opacity > 0.0)
    {
        return false;
    }

    if FrameConfiguration::active_style(frame.as_ref()) != FrameStyle::None {
        return false;
    }

    notch
        .as_ref()
        .and_then(|n| n.resolve(recorded_notch))
        .is_none()
}

fn is_identity_color_correction(config: &ColorCorrectionConfiguration) -> bool {
    let ColorCorrectionConfiguration {
        screen,
        camera: _,
        grade_cursor: _,
    } = config;
    let ColorCorrection {
        preset: _,
        intensity,
        exposure,
        contrast,
        saturation,
        temperature,
        tint,
        fade,
        split_tone,
        vignette,
        grain,
    } = screen;

    *grain <= 0.0
        && (*intensity <= 0.0
            || [
                *exposure,
                *contrast,
                *saturation,
                *temperature,
                *tint,
                *fade,
                *split_tone,
                *vignette,
            ]
            .into_iter()
            .all(|v| v == 0.0))
}

struct ProbedVideoStream {
    input: ffmpeg::format::context::Input,
    stream_index: usize,
    input_time_base: ffmpeg::Rational,
    avg_frame_rate: Option<ffmpeg::Rational>,
    first_packet: ffmpeg::Packet,
    base_ts: i64,
}

fn is_discard_packet(packet: &ffmpeg::Packet) -> bool {
    unsafe {
        ((*ffmpeg::packet::Ref::as_ptr(packet)).flags & ffmpeg::ffi::AV_PKT_FLAG_DISCARD) != 0
    }
}

fn read_next_stream_packet(
    input: &mut ffmpeg::format::context::Input,
    stream_index: usize,
    is_cancelled: &impl Fn() -> bool,
) -> Result<Option<ffmpeg::Packet>, StreamCopyError> {
    loop {
        if is_cancelled() {
            return Err(StreamCopyError::Cancelled);
        }
        let mut packet = ffmpeg::Packet::empty();
        match packet.read(input) {
            Ok(()) => {
                if packet.stream() == stream_index {
                    return Ok(Some(packet));
                }
            }
            Err(ffmpeg::Error::Eof) => return Ok(None),
            Err(error) => {
                return Err(StreamCopyError::Fallback(format!(
                    "read video packet: {error}"
                )));
            }
        }
    }
}

fn probe_copyable_h264(
    display_path: &Path,
    output_size: (u32, u32),
    fps: u32,
    display_duration: f64,
    is_cancelled: &impl Fn() -> bool,
) -> Result<ProbedVideoStream, StreamCopyError> {
    if is_cancelled() {
        return Err(StreamCopyError::Cancelled);
    }
    let mut input = cap_enc_ffmpeg::decode_limit::open_input(display_path)
        .map_err(|e| StreamCopyError::Fallback(format!("open input: {e}")))?;
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .ok_or_else(|| StreamCopyError::Fallback("no video stream in display source".into()))?;
    let stream_index = stream.index();
    let input_time_base = stream.time_base();
    if input_time_base.numerator() <= 0 || input_time_base.denominator() <= 0 {
        return Err(StreamCopyError::Fallback(
            "invalid video stream time base".into(),
        ));
    }

    let params = stream.parameters();
    if params.id() != ffmpeg::codec::Id::H264 {
        return Err(StreamCopyError::Fallback(format!(
            "video codec {:?} is not H.264",
            params.id()
        )));
    }

    let (width, height, pix_fmt, extradata_size, codec_sar, stream_sar, colours) = unsafe {
        let raw = &*params.as_ptr();
        let raw_stream = &*stream.as_ptr();
        (
            raw.width,
            raw.height,
            raw.format,
            raw.extradata_size,
            raw.sample_aspect_ratio,
            raw_stream.sample_aspect_ratio,
            (
                raw.color_range,
                raw.color_space,
                raw.color_primaries,
                raw.color_trc,
            ),
        )
    };
    if width != output_size.0 as i32 || height != output_size.1 as i32 {
        return Err(StreamCopyError::Fallback(format!(
            "source dimensions {width}x{height} differ from output {}x{}",
            output_size.0, output_size.1
        )));
    }
    if extradata_size <= 0 {
        return Err(StreamCopyError::Fallback(
            "H.264 stream has no MP4 extradata".into(),
        ));
    }
    if !is_standard_8bit_420(pix_fmt) {
        return Err(StreamCopyError::Fallback(format!(
            "unsupported H.264 pixel format {pix_fmt}"
        )));
    }
    if colours
        != (
            ffmpeg::ffi::AVColorRange::AVCOL_RANGE_MPEG,
            ffmpeg::ffi::AVColorSpace::AVCOL_SPC_BT709,
            ffmpeg::ffi::AVColorPrimaries::AVCOL_PRI_BT709,
            ffmpeg::ffi::AVColorTransferCharacteristic::AVCOL_TRC_BT709,
        )
    {
        return Err(StreamCopyError::Fallback(format!(
            "colours are tagged {colours:?}, not limited-range BT.709 like a re-encoded export"
        )));
    }
    for sar in [codec_sar, stream_sar] {
        if sar.num > 0 && sar.den > 0 && sar.num != sar.den {
            return Err(StreamCopyError::Fallback(format!(
                "non-square pixel aspect ratio {}:{}",
                sar.num, sar.den
            )));
        }
    }
    let has_coded_display_matrix = unsafe {
        let raw = &*params.as_ptr();
        !ffmpeg::ffi::av_packet_side_data_get(
            raw.coded_side_data,
            raw.nb_coded_side_data,
            ffmpeg::ffi::AVPacketSideDataType::AV_PKT_DATA_DISPLAYMATRIX,
        )
        .is_null()
    };
    if has_coded_display_matrix
        || stream
            .side_data()
            .any(|sd| sd.kind() == ffmpeg::packet::side_data::Type::DisplayMatrix)
    {
        return Err(StreamCopyError::Fallback(
            "video stream carries a display matrix".into(),
        ));
    }
    if stream
        .metadata()
        .get("rotate")
        .is_some_and(|rotate| rotate.trim() != "0")
    {
        return Err(StreamCopyError::Fallback(
            "video stream carries rotation metadata".into(),
        ));
    }

    let avg_frame_rate =
        Some(stream.avg_frame_rate()).filter(|rate| rate.numerator() > 0 && rate.denominator() > 0);
    let stream_duration = stream.duration();
    if stream_duration > 0 {
        let stream_duration_secs = stream_duration as f64 * f64::from(input_time_base);
        if !within_tolerance(
            stream_duration_secs - display_duration,
            2.0 / f64::from(fps),
        ) {
            return Err(StreamCopyError::Fallback(format!(
                "video stream duration {stream_duration_secs:.3}s differs from expected {display_duration:.3}s"
            )));
        }
    }

    let first_packet = read_next_stream_packet(&mut input, stream_index, is_cancelled)?
        .ok_or_else(|| StreamCopyError::Fallback("no video packets in display source".into()))?;
    if is_discard_packet(&first_packet) {
        return Err(StreamCopyError::Fallback(
            "first video packet is marked discard".into(),
        ));
    }
    if !first_packet.is_key() {
        return Err(StreamCopyError::Fallback(
            "first video packet is not a keyframe".into(),
        ));
    }

    let base_ts = first_packet
        .pts()
        .or_else(|| first_packet.dts())
        .ok_or_else(|| StreamCopyError::Fallback("first video packet has no timestamp".into()))?;
    let first_pts_secs = base_ts as f64 * f64::from(input_time_base);
    if !within_tolerance(first_pts_secs, 0.5 / f64::from(fps)) {
        return Err(StreamCopyError::Fallback(format!(
            "first video timestamp {first_pts_secs:.4}s exceeds start tolerance"
        )));
    }

    Ok(ProbedVideoStream {
        input,
        stream_index,
        input_time_base,
        avg_frame_rate,
        first_packet,
        base_ts,
    })
}

fn is_standard_8bit_420(format: i32) -> bool {
    format == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUV420P as i32
        || format == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32
        || format == ffmpeg::ffi::AVPixelFormat::AV_PIX_FMT_NV12 as i32
}

pub(super) async fn export<F>(
    settings: Mp4ExportSettings,
    base: &mut ExporterBase,
    plan: StreamCopyPlan,
    on_progress: Arc<Mutex<F>>,
) -> Result<PathBuf, StreamCopyError>
where
    F: FnMut(u32) -> bool + Send + 'static,
{
    let user_cancellation = base
        .user_cancellation
        .clone()
        .or_else(|| base.audio_cancellation.as_ref().map(|c| c.user.clone()));
    if user_cancellation
        .as_ref()
        .is_some_and(|c| c.load(Ordering::Relaxed))
    {
        return Err(StreamCopyError::Cancelled);
    }

    let total_frames = base.total_frames(plan.fps);
    if total_frames == 0 {
        return Err(StreamCopyError::Fallback("zero frames to export".into()));
    }

    let probe_path = plan.display_path.clone();
    let probe_size = plan.output_size;
    let probe_fps = plan.fps;
    let probe_duration = plan.display_duration;
    let probe_cancel = user_cancellation.clone();
    let probed = tokio::task::spawn_blocking(move || {
        let is_cancelled = || {
            probe_cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
        };
        probe_copyable_h264(
            &probe_path,
            probe_size,
            probe_fps,
            probe_duration,
            &is_cancelled,
        )
    })
    .await
    .map_err(|e| StreamCopyError::Fallback(format!("probe task failed: {e}")))??;

    let input_sounds = InputSounds::for_segments(&base.project_config, &base.segments);
    let mut streaming_audio = base
        .streaming_audio
        .take()
        .map(|audio| audio.with_input_sounds(input_sounds.clone()));
    let audio_control = base.audio_cancellation.take();
    let audio_cancellation = audio_control.as_ref().map(|c| c.stop.clone());
    let temporary_output = base.staged_output.clone();

    let unused_audio = streaming_audio
        .as_mut()
        .and_then(|audio| audio.take_unused_sources(&base.project_config));
    let audio_validation = unused_audio.map(|validation| {
        let abort = audio_cancellation.as_ref().unwrap().clone();
        let worker_abort = abort.clone();
        let temp_guard = temporary_output.clone();
        tokio::task::spawn_blocking(move || {
            let _temp_guard = temp_guard;
            let result = validation.validate_to_end().map_err(Mp4PipelineError::from);
            if result.is_err() {
                worker_abort.store(true, Ordering::Relaxed);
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

    let output_path = base.output_path.clone();
    let reserved_encoder_path = base.reserved_encoder_path.clone();
    let encoder_output_path = temporary_output
        .as_ref()
        .map(|path| path.to_path_buf())
        .unwrap_or_else(|| output_path.clone());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let remux_input = RemuxInput {
        probed,
        encoder_output_path,
        reserved_encoder_path,
        audio,
        remaining_streaming_audio: streaming_audio,
        total_frames,
        fps: settings.fps,
        display_duration: plan.display_duration,
        on_progress: on_progress.clone(),
        stop_flag,
        audio_cancellation: audio_cancellation.clone(),
        user_cancellation: user_cancellation.clone(),
    };
    let remux_result = tokio::task::spawn_blocking(move || {
        let _temporary_output_guard = temporary_output;
        remux_h264(remux_input)
    })
    .await
    .map_err(|e| StreamCopyError::Fallback(format!("remux task failed: {e}")))?;
    #[cfg(feature = "test-hooks")]
    let remux_result = remux_result.and_then(|frames| match base.stream_copy_failure {
        true => Err(StreamCopyError::Fallback(
            "injected stream copy failure".into(),
        )),
        false => Ok(frames),
    });

    if let Some(task) = audio_validation {
        if remux_result.is_err()
            && let Some(abort) = &audio_cancellation
        {
            abort.store(true, Ordering::Relaxed);
        }
        match task.await {
            Ok(Ok(())) => {}
            Ok(Err(Mp4PipelineError::Interrupted)) => {
                if remux_result.is_ok() {
                    return Err(StreamCopyError::Cancelled);
                }
            }
            Ok(Err(error)) => return Err(StreamCopyError::Failed(error.message())),
            Err(error) => {
                return Err(StreamCopyError::Failed(format!(
                    "Audio validation task failed: {error}"
                )));
            }
        }
    }

    let reported_frames = remux_result?;

    let mut progress = on_progress.lock().unwrap_or_else(PoisonError::into_inner);
    for frame in reported_frames..total_frames {
        if user_cancellation
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
            || !progress(frame)
        {
            return Err(StreamCopyError::Cancelled);
        }
    }
    drop(progress);

    if base.reserved_encoder_path.is_none() {
        let display_path = plan.display_path;
        let project_path = base.project_path.clone();
        let _screenshot_task = tokio::task::spawn_blocking(move || {
            save_first_frame_screenshot(&display_path, &project_path);
        });
    }

    info!(
        width = plan.output_size.0,
        height = plan.output_size.1,
        fps = plan.fps,
        "Exported MP4 via direct H.264 stream copy"
    );

    Ok(output_path)
}

struct RemuxInput<F> {
    probed: ProbedVideoStream,
    encoder_output_path: PathBuf,
    reserved_encoder_path: Option<crate::ReservedEncoderPath>,
    audio: Option<(ExportAudioSource, ProjectConfiguration)>,
    remaining_streaming_audio: Option<cap_editor::ExportAudioRenderer>,
    total_frames: u32,
    fps: u32,
    display_duration: f64,
    on_progress: Arc<Mutex<F>>,
    stop_flag: Arc<AtomicBool>,
    audio_cancellation: Option<Arc<AtomicBool>>,
    user_cancellation: Option<Arc<AtomicBool>>,
}

fn remux_h264<F>(input: RemuxInput<F>) -> Result<u32, StreamCopyError>
where
    F: FnMut(u32) -> bool,
{
    let RemuxInput {
        probed,
        encoder_output_path,
        reserved_encoder_path,
        audio,
        mut remaining_streaming_audio,
        total_frames,
        fps,
        display_duration,
        on_progress,
        stop_flag,
        audio_cancellation,
        user_cancellation,
    } = input;
    let is_cancelled = || {
        stop_flag.load(Ordering::Relaxed)
            || audio_cancellation
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
            || user_cancellation
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed))
    };

    struct StopOnDrop(Arc<AtomicBool>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let _stop_guard = StopOnDrop(stop_flag.clone());

    let ProbedVideoStream {
        mut input,
        stream_index,
        input_time_base,
        avg_frame_rate,
        first_packet,
        base_ts,
    } = probed;

    let mut output = match reserved_encoder_path.as_deref() {
        Some(path) => {
            crate::check_reserved_path(path).map_err(|e| StreamCopyError::Failed(e.to_string()))?;
            ffmpeg::format::output_as(path, "mp4")
                .map_err(|e| StreamCopyError::Fallback(format!("open reserved output: {e}")))?
        }
        None => ffmpeg::format::output_as(&encoder_output_path, "mp4")
            .map_err(|e| StreamCopyError::Fallback(format!("open output: {e}")))?,
    };

    let out_video_index = {
        let in_stream = input
            .stream(stream_index)
            .ok_or_else(|| StreamCopyError::Fallback("missing input video stream".into()))?;
        let mut out_stream = output
            .add_stream(None)
            .map_err(|e| StreamCopyError::Fallback(format!("add video stream: {e}")))?;
        out_stream.set_parameters(in_stream.parameters());
        unsafe {
            let raw_stream = out_stream.as_mut_ptr();
            (*(*raw_stream).codecpar).codec_tag = 0;
            (*raw_stream).time_base = (*in_stream.as_ptr()).time_base;
        }
        if let Some(rate) = avg_frame_rate {
            out_stream.set_avg_frame_rate(rate);
        }
        out_stream.index()
    };

    let audio_encoder = match &audio {
        Some(_) => Some(
            AACEncoder::init_for_export(AudioRenderer::info(), &mut output)
                .map_err(|e| StreamCopyError::Fallback(format!("init AAC encoder: {e}")))?,
        ),
        None => None,
    };

    let mut options = ffmpeg::Dictionary::new();
    options.set("movflags", "+faststart");
    output
        .write_header_with(options)
        .map_err(|e| StreamCopyError::Fallback(format!("write MP4 header: {e}")))?;

    let out_video_time_base = output
        .stream(out_video_index)
        .ok_or_else(|| StreamCopyError::Fallback("missing output video stream".into()))?
        .time_base();

    let mut audio_worker = match (audio, audio_encoder) {
        (Some((source, project)), Some(encoder)) => {
            let audio_time_base = output
                .stream(encoder.stream_index())
                .ok_or_else(|| StreamCopyError::Fallback("missing output audio stream".into()))?
                .time_base();
            let stop = stop_flag.clone();
            let audio_cancel = audio_cancellation.clone();
            let user_cancel = user_cancellation.clone();
            let worker = ExportAudioWorker::spawn(
                audio_time_base,
                encoder,
                source,
                ExportAudioTimeline {
                    project,
                    fps,
                    sampled: false,
                },
                move || {
                    stop.load(Ordering::Relaxed)
                        || audio_cancel
                            .as_ref()
                            .is_some_and(|c| c.load(Ordering::Relaxed))
                        || user_cancel
                            .as_ref()
                            .is_some_and(|c| c.load(Ordering::Relaxed))
                },
            )
            .map_err(pipeline_to_stream_copy_error)?;
            Some(worker)
        }
        _ => None,
    };

    let mut last_in_dts: Option<i64> = None;
    let mut last_out_dts: Option<i64> = None;
    let mut max_in_end_pts: i64 = 0;
    let mut requested_audio_frames = 0u32;
    let mut reported_frames = 0u32;
    let live_progress_limit = total_frames.saturating_sub(1);

    let report_progress_up_to = |target: u32, reported: &mut u32| -> Result<(), StreamCopyError> {
        let clamped = target.min(live_progress_limit);
        if *reported >= clamped {
            return Ok(());
        }
        let mut progress = on_progress.lock().unwrap_or_else(PoisonError::into_inner);
        while *reported < clamped {
            if is_cancelled() || !progress(*reported) {
                return Err(StreamCopyError::Cancelled);
            }
            *reported += 1;
        }
        Ok(())
    };

    let request_audio_up_to = |target: u32,
                               requested_audio: &mut u32,
                               audio_worker: &mut Option<ExportAudioWorker>,
                               output: &mut ffmpeg::format::context::Output|
     -> Result<(), StreamCopyError> {
        let clamped = target.min(total_frames);
        while *requested_audio < clamped {
            if is_cancelled() {
                return Err(StreamCopyError::Cancelled);
            }
            if let Some(worker) = audio_worker.as_mut() {
                worker.request(*requested_audio, *requested_audio);
                if worker.requested - worker.completed > worker.lag_limit {
                    drain_ready_audio(worker, output)?;
                }
            }
            *requested_audio += 1;
        }
        if let Some(worker) = audio_worker.as_mut() {
            drain_ready_audio(worker, output)?;
        }
        Ok(())
    };

    let mut write_video_packet = |mut packet: ffmpeg::Packet,
                                  output: &mut ffmpeg::format::context::Output,
                                  audio_worker: &mut Option<ExportAudioWorker>|
     -> Result<(), StreamCopyError> {
        if is_cancelled() {
            return Err(StreamCopyError::Cancelled);
        }
        if is_discard_packet(&packet) {
            return Err(StreamCopyError::Fallback(
                "video packet is marked discard".into(),
            ));
        }

        let raw_dts = packet.dts();
        let raw_pts = packet.pts();
        let eff_dts = raw_dts
            .or(raw_pts)
            .ok_or_else(|| StreamCopyError::Fallback("video packet missing timestamp".into()))?;
        let shifted_dts = eff_dts
            .checked_sub(base_ts)
            .ok_or_else(|| StreamCopyError::Fallback("overflow shifting video DTS".into()))?;
        if let Some(prev) = last_in_dts
            && shifted_dts <= prev
        {
            return Err(StreamCopyError::Fallback("non-monotonic video DTS".into()));
        }
        let shifted_pts = match raw_pts {
            Some(pts) => {
                let shifted = pts.checked_sub(base_ts).ok_or_else(|| {
                    StreamCopyError::Fallback("overflow shifting video PTS".into())
                })?;
                if shifted < 0 || shifted < shifted_dts {
                    return Err(StreamCopyError::Fallback(
                        "invalid shifted video PTS".into(),
                    ));
                }
                shifted
            }
            None => {
                if shifted_dts < 0 {
                    return Err(StreamCopyError::Fallback(
                        "negative video DTS without PTS".into(),
                    ));
                }
                shifted_dts
            }
        };
        last_in_dts = Some(shifted_dts);
        max_in_end_pts = max_in_end_pts.max(shifted_pts.saturating_add(packet.duration().max(0)));

        packet.set_dts(Some(shifted_dts));
        packet.set_pts(Some(shifted_pts));
        packet.rescale_ts(input_time_base, out_video_time_base);

        if last_out_dts.is_none()
            && packet.duration() <= 0
            && let Some(rate) = avg_frame_rate
        {
            packet.set_duration(
                ffmpeg::Rescale::rescale(&1i64, rate.invert(), out_video_time_base).max(1),
            );
        }

        let out_dts = packet
            .dts()
            .ok_or_else(|| StreamCopyError::Fallback("rescaled video DTS missing".into()))?;
        if let Some(prev) = last_out_dts
            && out_dts <= prev
        {
            return Err(StreamCopyError::Fallback(
                "non-monotonic rescaled video DTS".into(),
            ));
        }
        last_out_dts = Some(out_dts);

        packet.set_stream(out_video_index);
        packet.set_position(-1);
        packet
            .write_interleaved(output)
            .map_err(|e| StreamCopyError::Fallback(format!("write video packet: {e}")))?;

        let packet_secs = (shifted_pts as f64 * f64::from(input_time_base)).max(0.0);
        let packet_frame_target = ((packet_secs * f64::from(fps)).floor() as u32).saturating_add(1);
        let audio_target = packet_frame_target.max(requested_audio_frames.saturating_add(1));
        request_audio_up_to(
            audio_target,
            &mut requested_audio_frames,
            audio_worker,
            output,
        )?;
        report_progress_up_to(packet_frame_target, &mut reported_frames)?;

        Ok(())
    };

    write_video_packet(first_packet, &mut output, &mut audio_worker)?;

    while let Some(packet) = read_next_stream_packet(&mut input, stream_index, &is_cancelled)? {
        write_video_packet(packet, &mut output, &mut audio_worker)?;
    }

    let copied_duration_secs = max_in_end_pts as f64 * f64::from(input_time_base);
    if !within_tolerance(
        copied_duration_secs - display_duration,
        2.0 / f64::from(fps),
    ) {
        return Err(StreamCopyError::Fallback(format!(
            "copied video duration {copied_duration_secs:.3}s differs from expected {display_duration:.3}s"
        )));
    }

    request_audio_up_to(
        total_frames,
        &mut requested_audio_frames,
        &mut audio_worker,
        &mut output,
    )?;
    report_progress_up_to(total_frames, &mut reported_frames)?;

    if let Some(worker) = audio_worker {
        finish_audio_worker(worker, &mut output)?;
    }
    if let Some(audio) = &mut remaining_streaming_audio {
        audio
            .validate_to_end()
            .map_err(|e| pipeline_to_stream_copy_error(Mp4PipelineError::from(e)))?;
    }

    if is_cancelled() {
        return Err(StreamCopyError::Cancelled);
    }

    output
        .write_trailer()
        .map_err(|e| StreamCopyError::Fallback(format!("write MP4 trailer: {e}")))?;

    Ok(reported_frames)
}

fn drain_ready_audio(
    worker: &mut ExportAudioWorker,
    output: &mut ffmpeg::format::context::Output,
) -> Result<(), StreamCopyError> {
    loop {
        let packets = if worker.requested - worker.completed > worker.lag_limit {
            worker.packets.recv().ok()
        } else {
            match worker.packets.try_recv() {
                Ok(packets) => Some(packets),
                Err(std::sync::mpsc::TryRecvError::Empty) => return Ok(()),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
            }
        };
        let Some(packets) = packets else {
            let error = worker
                .thread
                .take()
                .and_then(|thread| join_audio_thread(thread).err())
                .unwrap_or_else(|| {
                    Mp4PipelineError::Failure("Export audio thread stopped early".to_string())
                });
            return Err(pipeline_to_stream_copy_error(error));
        };
        worker.completed += 1;
        for packet in packets {
            packet
                .write_interleaved(output)
                .map_err(|e| StreamCopyError::Fallback(format!("write audio packet: {e}")))?;
        }
    }
}

fn finish_audio_worker(
    worker: ExportAudioWorker,
    output: &mut ffmpeg::format::context::Output,
) -> Result<(), StreamCopyError> {
    let ExportAudioWorker {
        jobs,
        packets,
        thread,
        ..
    } = worker;
    drop(jobs);
    for batch in packets {
        for packet in batch {
            packet
                .write_interleaved(output)
                .map_err(|e| StreamCopyError::Fallback(format!("write audio packet: {e}")))?;
        }
    }
    let thread = thread
        .ok_or_else(|| StreamCopyError::Failed("Export audio thread stopped early".to_string()))?;
    let mut encoder = join_audio_thread(thread).map_err(pipeline_to_stream_copy_error)?;
    encoder
        .flush(output)
        .map_err(|e| StreamCopyError::Failed(format!("Audio encoding failed: {e}")))
}

fn pipeline_to_stream_copy_error(error: Mp4PipelineError) -> StreamCopyError {
    match error {
        Mp4PipelineError::Interrupted => StreamCopyError::Cancelled,
        Mp4PipelineError::Failure(message)
        | Mp4PipelineError::AudioSourceFailure { message, .. } => StreamCopyError::Failed(message),
    }
}

fn save_first_frame_screenshot(display_path: &Path, project_path: &Path) {
    let Ok(mut input) = cap_enc_ffmpeg::decode_limit::open_input(display_path) else {
        return;
    };
    let Some(stream) = input.streams().best(ffmpeg::media::Type::Video) else {
        return;
    };
    let stream_index = stream.index();
    let Ok(mut context) = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
    else {
        return;
    };
    cap_enc_ffmpeg::decode_limit::apply_decode_pixel_limit(&mut context);
    let Ok(mut decoder) = context.decoder().video() else {
        return;
    };

    let mut decoded = ffmpeg::frame::Video::empty();
    let mut got_frame = false;
    while let Ok(Some(packet)) = read_next_stream_packet(&mut input, stream_index, &|| false) {
        if decoder.send_packet(&packet).is_err() {
            break;
        }
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        got_frame = decoder.receive_frame(&mut decoded).is_ok();
    }
    if !got_frame {
        return;
    }

    let width = decoded.width();
    let height = decoded.height();
    let Ok(mut scaler) = ffmpeg::software::scaling::Context::get(
        decoded.format(),
        width,
        height,
        ffmpeg::format::Pixel::RGB24,
        width,
        height,
        ffmpeg::software::scaling::Flags::BILINEAR,
    ) else {
        return;
    };
    let src_space = match decoded.color_space() {
        ffmpeg::util::color::Space::BT470BG | ffmpeg::util::color::Space::SMPTE170M => {
            ffmpeg::ffi::SWS_CS_ITU601
        }
        _ => ffmpeg::ffi::SWS_CS_ITU709,
    };
    let src_range = i32::from(decoded.color_range() == ffmpeg::util::color::Range::JPEG);
    unsafe {
        ffmpeg::ffi::sws_setColorspaceDetails(
            scaler.as_mut_ptr(),
            ffmpeg::ffi::sws_getCoefficients(src_space),
            src_range,
            ffmpeg::ffi::sws_getCoefficients(ffmpeg::ffi::SWS_CS_ITU709),
            1,
            0,
            1 << 16,
            1 << 16,
        );
    }

    let mut rgb = ffmpeg::frame::Video::empty();
    if scaler.run(&decoded, &mut rgb).is_err() {
        return;
    }

    let row_bytes = (width as usize) * 3;
    let stride = rgb.stride(0);
    let data = rgb.data(0);
    if stride < row_bytes || data.len() < stride * (height as usize) {
        return;
    }
    let mut packed = Vec::with_capacity(row_bytes * (height as usize));
    for row in 0..(height as usize) {
        let start = row * stride;
        packed.extend_from_slice(&data[start..start + row_bytes]);
    }
    let Some(image) = ImageBuffer::<image::Rgb<u8>, Vec<u8>>::from_raw(width, height, packed)
    else {
        return;
    };
    let screenshots_dir = project_path.join("screenshots");
    if std::fs::create_dir_all(&screenshots_dir).is_err() {
        return;
    }
    let _ = image.save(screenshots_dir.join("display.jpg"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{
        BorderConfiguration, CaptionsData, Crop, FrameConfiguration, FrameStyle, KeyboardData,
        NotchConfiguration, TimelineConfiguration, TimelineSegment,
    };
    use std::process::Command;

    fn unaltered_project(duration: f64) -> ProjectConfiguration {
        ProjectConfiguration {
            timeline: Some(TimelineConfiguration {
                segments: vec![TimelineSegment {
                    recording_clip: 0,
                    timescale: 1.0,
                    start: 0.0,
                    end: duration,
                    name: None,
                    speed_audio_mode: None,
                    volume: None,
                    hide_cursor: None,
                    voice_eq: None,
                }],
                transitions: Vec::new(),
                zoom_segments: Vec::new(),
                scene_segments: Vec::new(),
                mask_segments: Vec::new(),
                text_segments: Vec::new(),
                caption_segments: Vec::new(),
                keyboard_segments: Vec::new(),
                audio_segments: Vec::new(),
                style_segments: Vec::new(),
                image_segments: Vec::new(),
                shape_segments: Vec::new(),
                camera3d_segments: Vec::new(),
            }),
            ..Default::default()
        }
    }

    fn check(
        project: &ProjectConfiguration,
        has_camera: bool,
        recorded_notch: Option<DisplayNotch>,
        has_cursor_events: bool,
    ) -> bool {
        is_visually_unaltered(
            project,
            XY::new(1920, 1080),
            10.0,
            has_camera,
            recorded_notch,
            has_cursor_events,
        )
    }

    #[test]
    fn eligibility_accepts_unaltered_project_and_rejects_visual_edits() {
        let base = unaltered_project(10.0);
        assert!(check(&base, false, None, false));

        let mut hidden_cam = base.clone();
        hidden_cam.camera.hide = true;
        hidden_cam.camera_picture = Some("avatar.png".into());
        assert!(check(&hidden_cam, true, None, false));
        assert!(!check(&base, true, None, false));

        let mut cam_pic = base.clone();
        cam_pic.camera_picture = Some("avatar.png".into());
        assert!(!check(&cam_pic, false, None, false));

        assert!(!check(&base, false, None, true));
        let mut hidden_cursor = base.clone();
        hidden_cursor.cursor.hide = true;
        assert!(check(&hidden_cursor, false, None, true));
        hidden_cursor.timeline.as_mut().unwrap().segments[0].hide_cursor = Some(false);
        assert!(check(&hidden_cursor, false, None, true));
        let mut seg_hidden_cursor = base.clone();
        seg_hidden_cursor.timeline.as_mut().unwrap().segments[0].hide_cursor = Some(true);
        assert!(check(&seg_hidden_cursor, false, None, true));

        let mut nan_pos = base.clone();
        nan_pos.background.display_position = Some(XY::new(f64::NAN, 0.5));
        assert!(!check(&nan_pos, false, None, false));
        let mut nan_scale = base.clone();
        nan_scale.timeline.as_mut().unwrap().segments[0].timescale = f64::NAN;
        assert!(!check(&nan_scale, false, None, false));

        let mut padded = base.clone();
        padded.background.padding = 4.0;
        assert!(!check(&padded, false, None, false));

        let mut rounded = base.clone();
        rounded.background.rounding = 8.0;
        assert!(!check(&rounded, false, None, false));

        let mut cropped = base.clone();
        cropped.background.crop = Some(Crop {
            position: XY::new(10, 0),
            size: XY::new(1900, 1080),
        });
        assert!(!check(&cropped, false, None, false));

        let mut bordered = base.clone();
        bordered.background.border = Some(BorderConfiguration {
            enabled: true,
            width: 4.0,
            color: [255, 255, 255],
            opacity: 80.0,
        });
        assert!(!check(&bordered, false, None, false));

        let mut framed = base.clone();
        framed.background.frame = Some(FrameConfiguration {
            style: FrameStyle::Macbook,
            ..Default::default()
        });
        assert!(!check(&framed, false, None, false));

        let mut notched = base.clone();
        notched.background.notch = Some(NotchConfiguration {
            enabled: true,
            ..Default::default()
        });
        assert!(!check(
            &notched,
            false,
            Some(DisplayNotch {
                x: 0.4,
                width: 0.2,
                height: 0.03,
            }),
            false,
        ));

        let mut graded = base.clone();
        graded.color_correction.screen.exposure = 0.2;
        assert!(!check(&graded, false, None, false));
        let mut grained = base.clone();
        grained.color_correction.screen.intensity = 0.0;
        grained.color_correction.screen.grain = 0.2;
        assert!(!check(&grained, false, None, false));

        let mut annotated = base.clone();
        annotated.annotations.push(
            serde_json::from_value(serde_json::json!({
                "id": "a",
                "type": "arrow",
                "x": 0.1,
                "y": 0.1,
                "width": 0.2,
                "height": 0.2,
                "strokeColor": "#fff",
                "strokeWidth": 2.0,
                "fillColor": "#000",
                "opacity": 1.0,
                "rotation": 0.0
            }))
            .unwrap(),
        );
        assert!(!check(&annotated, false, None, false));

        let mut zoomed = base.clone();
        zoomed.timeline.as_mut().unwrap().zoom_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 1.0,
                "end": 2.0,
                "amount": 2.0,
                "mode": { "manual": { "x": 0.5, "y": 0.5 } }
            }))
            .unwrap(),
        );
        assert!(!check(&zoomed, false, None, false));

        let mut trimmed = base.clone();
        trimmed.timeline.as_mut().unwrap().segments[0].end = 9.5;
        assert!(!check(&trimmed, false, None, false));

        let mut sped_up = base.clone();
        sped_up.timeline.as_mut().unwrap().segments[0].timescale = 1.5;
        assert!(!check(&sped_up, false, None, false));

        let mut disabled_captions = base.clone();
        disabled_captions.captions = Some(CaptionsData::default());
        disabled_captions
            .captions
            .as_mut()
            .unwrap()
            .settings
            .enabled = false;
        disabled_captions
            .timeline
            .as_mut()
            .unwrap()
            .caption_segments
            .push(
                serde_json::from_value(serde_json::json!({
                    "id": "c1",
                    "start": 0.0,
                    "end": 1.0,
                    "text": "hi",
                    "words": []
                }))
                .unwrap(),
            );
        assert!(check(&disabled_captions, false, None, false));
        disabled_captions
            .captions
            .as_mut()
            .unwrap()
            .settings
            .enabled = true;
        assert!(!check(&disabled_captions, false, None, false));

        let mut disabled_kb = base.clone();
        disabled_kb.keyboard = Some(KeyboardData::default());
        disabled_kb.keyboard.as_mut().unwrap().settings.enabled = false;
        disabled_kb
            .timeline
            .as_mut()
            .unwrap()
            .keyboard_segments
            .push(
                serde_json::from_value(serde_json::json!({
                    "id": "k1",
                    "start": 0.0,
                    "end": 1.0,
                    "displayText": "Cmd+C",
                    "keys": []
                }))
                .unwrap(),
            );
        assert!(check(&disabled_kb, false, None, false));
        disabled_kb.keyboard.as_mut().unwrap().settings.enabled = true;
        assert!(!check(&disabled_kb, false, None, false));
    }

    fn framemd5(path: &Path) -> Vec<String> {
        let output = Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(path)
            .args([
                "-map",
                "0:v:0",
                "-fps_mode",
                "passthrough",
                "-f",
                "framemd5",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter(|line| !line.starts_with('#'))
            .map(|line| line.split(',').next_back().unwrap().trim().to_string())
            .collect()
    }

    #[test]
    #[ignore = "requires ffmpeg"]
    fn stream_copy_remux_preserves_exact_video_frames_with_b_frames_and_rejects_non_h264() {
        let dir = tempfile::tempdir().unwrap();
        let h264_path = dir.path().join("display_bf.mp4");
        let encoded = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=128x128:rate=30:duration=1",
                "-c:v",
                "libx264",
                "-bf",
                "2",
                "-pix_fmt",
                "yuv420p",
                "-vf",
                "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709",
                "-preset",
                "ultrafast",
            ])
            .arg(&h264_path)
            .output()
            .unwrap();
        assert!(
            encoded.status.success(),
            "{}",
            String::from_utf8_lossy(&encoded.stderr)
        );

        let probed = probe_copyable_h264(&h264_path, (128, 128), 30, 1.0, &|| false).unwrap();
        let out_path = dir.path().join("copied.mp4");
        let live_progress = Arc::new(Mutex::new(Vec::new()));
        let live_progress_sink = live_progress.clone();
        let reported = remux_h264(RemuxInput {
            probed,
            encoder_output_path: out_path.clone(),
            reserved_encoder_path: None,
            audio: None,
            remaining_streaming_audio: None,
            total_frames: 30,
            fps: 30,
            display_duration: 1.0,
            on_progress: Arc::new(Mutex::new(move |frame| {
                live_progress_sink.lock().unwrap().push(frame);
                true
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            audio_cancellation: None,
            user_cancellation: None,
        })
        .unwrap();
        assert_eq!(reported, 29);
        assert_eq!(*live_progress.lock().unwrap(), (0..29).collect::<Vec<_>>());

        assert_eq!(framemd5(&out_path), framemd5(&h264_path));

        let cancel_probed =
            probe_copyable_h264(&h264_path, (128, 128), 30, 1.0, &|| false).unwrap();
        let cancel_out = dir.path().join("mid_cancel.mp4");
        let cancel_frames = Arc::new(Mutex::new(Vec::new()));
        let cancel_frames_sink = cancel_frames.clone();
        assert!(matches!(
            remux_h264(RemuxInput {
                probed: cancel_probed,
                encoder_output_path: cancel_out,
                reserved_encoder_path: None,
                audio: None,
                remaining_streaming_audio: None,
                total_frames: 30,
                fps: 30,
                display_duration: 1.0,
                on_progress: Arc::new(Mutex::new(move |frame| {
                    cancel_frames_sink.lock().unwrap().push(frame);
                    frame < 5
                })),
                stop_flag: Arc::new(AtomicBool::new(false)),
                audio_cancellation: None,
                user_cancellation: None,
            }),
            Err(StreamCopyError::Cancelled)
        ));
        assert_eq!(*cancel_frames.lock().unwrap(), (0..=5).collect::<Vec<_>>());

        assert!(matches!(
            probe_copyable_h264(&h264_path, (128, 128), 30, 1.0, &|| true),
            Err(StreamCopyError::Cancelled)
        ));

        let late_probed = probe_copyable_h264(&h264_path, (128, 128), 30, 1.0, &|| false).unwrap();
        let late_out = dir.path().join("late_fallback.mp4");
        assert!(matches!(
            remux_h264(RemuxInput {
                probed: late_probed,
                encoder_output_path: late_out,
                reserved_encoder_path: None,
                audio: None,
                remaining_streaming_audio: None,
                total_frames: 60,
                fps: 30,
                display_duration: 2.0,
                on_progress: Arc::new(Mutex::new(|_| true)),
                stop_flag: Arc::new(AtomicBool::new(false)),
                audio_cancellation: None,
                user_cancellation: None,
            }),
            Err(StreamCopyError::Fallback(_))
        ));

        let mpeg4_path = dir.path().join("mpeg4.mp4");
        let gen_mpeg4 = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=128x128:rate=30:duration=1",
                "-c:v",
                "mpeg4",
            ])
            .arg(&mpeg4_path)
            .output()
            .unwrap();
        assert!(
            gen_mpeg4.status.success(),
            "{}",
            String::from_utf8_lossy(&gen_mpeg4.stderr)
        );
        assert!(matches!(
            probe_copyable_h264(&mpeg4_path, (128, 128), 30, 1.0, &|| false),
            Err(StreamCopyError::Fallback(_))
        ));

        let rotated_path = dir.path().join("rotated.mp4");
        let gen_rot = Command::new("ffmpeg")
            .args(["-v", "error", "-display_rotation:v:0", "90", "-i"])
            .arg(&h264_path)
            .args(["-c", "copy"])
            .arg(&rotated_path)
            .output()
            .unwrap();
        assert!(
            gen_rot.status.success(),
            "{}",
            String::from_utf8_lossy(&gen_rot.stderr)
        );
        assert!(matches!(
            probe_copyable_h264(&rotated_path, (128, 128), 30, 1.0, &|| false),
            Err(StreamCopyError::Fallback(_))
        ));

        let anamorphic_path = dir.path().join("anamorphic.mp4");
        let gen_sar = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=128x128:rate=30:duration=1",
                "-vf",
                "setsar=2/1,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-preset",
                "ultrafast",
            ])
            .arg(&anamorphic_path)
            .output()
            .unwrap();
        assert!(
            gen_sar.status.success(),
            "{}",
            String::from_utf8_lossy(&gen_sar.stderr)
        );
        assert!(matches!(
            probe_copyable_h264(&anamorphic_path, (128, 128), 30, 1.0, &|| false),
            Err(StreamCopyError::Fallback(_))
        ));
    }

    #[test]
    #[ignore = "requires ffmpeg"]
    fn stream_copy_only_takes_limited_range_bt709_sources() {
        let dir = tempfile::tempdir().unwrap();
        let tagged = |name: &str, tags: &[&str]| {
            let path = dir.path().join(name);
            let encoded = Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=128x128:rate=30:duration=1",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                    "-preset",
                    "ultrafast",
                ])
                .args(tags)
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                encoded.status.success(),
                "{}",
                String::from_utf8_lossy(&encoded.stderr)
            );
            probe_copyable_h264(&path, (128, 128), 30, 1.0, &|| false)
        };
        let bt709 = [
            "-vf",
            "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709",
        ];
        let windows_bt601 = [
            "-vf",
            "setparams=colorspace=smpte170m:color_primaries=smpte170m:color_trc=smpte170m",
        ];
        let bt709_matrix_only = ["-vf", "setparams=colorspace=bt709"];
        let bt709_full_range = [
            "-vf",
            "setparams=range=pc:colorspace=bt709:color_primaries=bt709:color_trc=bt709",
        ];
        let hdr = [
            "-vf",
            "setparams=colorspace=bt2020nc:color_primaries=bt2020:color_trc=smpte2084",
        ];

        assert!(tagged("bt709.mp4", &bt709).is_ok());
        for (name, tags) in [
            ("untagged.mp4", &[][..]),
            ("bt601.mp4", &windows_bt601[..]),
            ("bt709-matrix-only.mp4", &bt709_matrix_only[..]),
            ("bt709-full-range.mp4", &bt709_full_range[..]),
            ("hdr.mp4", &hdr[..]),
        ] {
            assert!(
                matches!(tagged(name, tags), Err(StreamCopyError::Fallback(_))),
                "{name} was stream-copied"
            );
        }
    }

    fn mp4_moov_precedes_mdat(path: &Path) -> bool {
        let bytes = std::fs::read(path).unwrap();
        let mut offset = 0usize;
        let mut moov_pos = None;
        let mut mdat_pos = None;
        while offset + 8 <= bytes.len() {
            let size32 = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            let box_type = &bytes[offset + 4..offset + 8];
            let box_size = if size32 == 1 && offset + 16 <= bytes.len() {
                u64::from_be_bytes(bytes[offset + 8..offset + 16].try_into().unwrap()) as usize
            } else if size32 == 0 {
                bytes.len() - offset
            } else {
                size32
            };
            if box_size < 8 || offset + box_size > bytes.len() {
                break;
            }
            if box_type == b"moov" {
                moov_pos = Some(offset);
            } else if box_type == b"mdat" {
                mdat_pos = Some(offset);
            }
            offset += box_size;
        }
        matches!((moov_pos, mdat_pos), (Some(moov), Some(mdat)) if moov < mdat)
    }

    fn h264_project_with_audio(dir: &Path) -> PathBuf {
        let h264_project = dir.join("h264.cap");
        std::fs::create_dir_all(&h264_project).unwrap();
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=128x128:rate=30:duration=1",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-vf",
                "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709",
                "-preset",
                "ultrafast",
            ])
            .arg(h264_project.join("display.mp4"))
            .status()
            .unwrap();
        assert!(status.success());
        let audio_status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-ac",
                "2",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(h264_project.join("audio-input.wav"))
            .status()
            .unwrap();
        assert!(audio_status.success());
        std::fs::write(
            h264_project.join("recording-meta.json"),
            serde_json::to_vec(&serde_json::json!({
                "pretty_name": "Stream copy audio",
                "display": { "path": "display.mp4", "fps": 30 },
                "audio": { "path": "audio-input.wav" }
            }))
            .unwrap(),
        )
        .unwrap();
        h264_project
    }

    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn end_to_end_stream_copy_with_audio_and_non_h264_fallback() {
        let dir = tempfile::tempdir().unwrap();

        let h264_project = h264_project_with_audio(dir.path());

        let settings = Mp4ExportSettings {
            fps: 30,
            resolution_base: XY::new(128, 128),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        };
        let out_h264 = dir.path().join("h264_out.mp4");
        let base = Box::pin(
            ExporterBase::builder(h264_project.clone())
                .with_config(ProjectConfiguration::default())
                .with_output_path(out_h264.clone())
                .build(),
        )
        .await
        .unwrap();
        let copy_progress = Arc::new(Mutex::new(Vec::new()));
        let copy_progress_sink = copy_progress.clone();
        let written = Box::pin(settings.export(base, move |frame| {
            copy_progress_sink.lock().unwrap().push(frame);
            true
        }))
        .await
        .unwrap();
        assert_eq!(written, out_h264);
        assert_eq!(*copy_progress.lock().unwrap(), (0..30).collect::<Vec<_>>());
        assert_eq!(
            framemd5(&written),
            framemd5(&h264_project.join("display.mp4"))
        );
        assert!(mp4_moov_precedes_mdat(&written));

        let cancelled_out = dir.path().join("cancelled_out.mp4");
        let cancel_base = Box::pin(
            ExporterBase::builder(h264_project.clone())
                .with_config(ProjectConfiguration::default())
                .with_output_path(cancelled_out.clone())
                .build(),
        )
        .await
        .unwrap();
        let cancelled = Box::pin(settings.export(cancel_base, |frame| frame < 5)).await;
        assert_eq!(
            cancelled.as_ref().map_err(String::as_str),
            Err("Export cancelled")
        );
        assert!(!cancelled_out.exists());

        let token_cancelled_out = dir.path().join("token_cancelled_out.mp4");
        let mut token_base = Box::pin(
            ExporterBase::builder(h264_project.clone())
                .with_config(ProjectConfiguration::default())
                .with_output_path(token_cancelled_out.clone())
                .build(),
        )
        .await
        .unwrap();
        token_base.user_cancellation = Some(Arc::new(AtomicBool::new(true)));
        let token_cancelled = Box::pin(settings.export(token_base, |_| true)).await;
        assert_eq!(
            token_cancelled.as_ref().map_err(String::as_str),
            Err("Export cancelled")
        );
        assert!(!token_cancelled_out.exists());
        let input = ffmpeg::format::input(&written).unwrap();
        assert_eq!(
            input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .unwrap()
                .parameters()
                .id(),
            ffmpeg::codec::Id::H264
        );
        assert_eq!(
            input
                .streams()
                .best(ffmpeg::media::Type::Audio)
                .unwrap()
                .parameters()
                .id(),
            ffmpeg::codec::Id::AAC
        );

        let fallback_project = dir.path().join("mpeg4.cap");
        std::fs::create_dir_all(&fallback_project).unwrap();
        let mpeg4_status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=128x128:rate=30:duration=1",
                "-c:v",
                "mpeg4",
            ])
            .arg(fallback_project.join("display.mp4"))
            .status()
            .unwrap();
        assert!(mpeg4_status.success());
        std::fs::copy(
            h264_project.join("audio-input.wav"),
            fallback_project.join("audio-input.wav"),
        )
        .unwrap();
        std::fs::copy(
            h264_project.join("recording-meta.json"),
            fallback_project.join("recording-meta.json"),
        )
        .unwrap();

        let out_fallback = dir.path().join("fallback_out.mp4");
        let fallback_base = Box::pin(
            ExporterBase::builder(fallback_project)
                .with_config(ProjectConfiguration::default())
                .with_output_path(out_fallback.clone())
                .build(),
        )
        .await
        .unwrap();
        let fallback_progress = Arc::new(Mutex::new(Vec::new()));
        let fallback_progress_sink = fallback_progress.clone();
        let fallback_written = Box::pin(settings.export(fallback_base, move |frame| {
            fallback_progress_sink.lock().unwrap().push(frame);
            true
        }))
        .await
        .unwrap();
        assert_eq!(fallback_written, out_fallback);
        assert_eq!(
            *fallback_progress.lock().unwrap(),
            (0..30).collect::<Vec<_>>()
        );
        assert_eq!(framemd5(&fallback_written).len(), 30);
        let fallback_input = ffmpeg::format::input(&fallback_written).unwrap();
        assert_eq!(
            fallback_input
                .streams()
                .best(ffmpeg::media::Type::Video)
                .unwrap()
                .parameters()
                .id(),
            ffmpeg::codec::Id::H264
        );
        assert_eq!(
            fallback_input
                .streams()
                .best(ffmpeg::media::Type::Audio)
                .unwrap()
                .parameters()
                .id(),
            ffmpeg::codec::Id::AAC
        );
    }

    #[cfg(feature = "test-hooks")]
    #[tokio::test]
    #[ignore = "requires ffmpeg and a wgpu adapter"]
    async fn late_stream_copy_failure_falls_back_with_streaming_audio() {
        let dir = tempfile::tempdir().unwrap();
        let project = h264_project_with_audio(dir.path());
        let settings = Mp4ExportSettings {
            fps: 30,
            resolution_base: XY::new(128, 128),
            compression: ExportCompression::Maximum,
            custom_bpp: None,
            force_ffmpeg_decoder: false,
            optimize_filesize: false,
        };
        let copied =
            export_with_streaming_audio(&project, &dir.path().join("copied.mp4"), settings, false)
                .await;
        let fallback =
            export_with_streaming_audio(&project, &dir.path().join("fallback.mp4"), settings, true)
                .await;

        assert_eq!(framemd5(&copied), framemd5(&project.join("display.mp4")));
        assert_ne!(framemd5(&fallback), framemd5(&copied));
        assert_eq!(framemd5(&fallback).len(), 30);
        let copied_audio = decode_mono_audio(&copied);
        let fallback_audio = decode_mono_audio(&fallback);
        assert!(
            (fallback_audio.len() as f64 / 48_000.0 - 1.0).abs() < 0.05,
            "fallback audio lasts {} samples",
            fallback_audio.len()
        );
        assert!(
            (rms(&fallback_audio) - rms(&copied_audio)).abs() < 0.01,
            "fallback audio rms {} vs copied {}",
            rms(&fallback_audio),
            rms(&copied_audio)
        );
        assert!(rms(&copied_audio) > 0.05);
    }

    #[cfg(feature = "test-hooks")]
    async fn export_with_streaming_audio(
        project: &Path,
        out: &Path,
        settings: Mp4ExportSettings,
        fail_stream_copy: bool,
    ) -> PathBuf {
        let mut base = Box::pin(
            ExporterBase::builder(project.to_path_buf())
                .with_config(ProjectConfiguration::default())
                .with_output_path(out.to_path_buf())
                .build_for_mp4(Arc::new(AtomicBool::new(false))),
        )
        .await
        .unwrap();
        assert!(base.uses_streaming_audio());
        if fail_stream_copy {
            base.fail_stream_copy();
        }
        let progress = Arc::new(Mutex::new(Vec::new()));
        let sink = progress.clone();
        let written = Box::pin(settings.export_prepared(base, move |frame| {
            sink.lock().unwrap().push(frame);
            true
        }))
        .await
        .unwrap();
        assert!(
            progress
                .lock()
                .unwrap()
                .ends_with(&(0..30).collect::<Vec<_>>())
        );
        written
    }

    #[cfg(feature = "test-hooks")]
    fn decode_mono_audio(path: &Path) -> Vec<f32> {
        let decoded = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(path)
            .args(["-vn", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"])
            .output()
            .unwrap();
        assert!(decoded.status.success());
        decoded
            .stdout
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
            .collect()
    }

    #[cfg(feature = "test-hooks")]
    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
    }
}
