use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::UNIX_EPOCH,
};

use cap_project::{
    BackgroundSource, Camera3DBlurMode, ClipTransitionType, CursorEvents, CursorType, FrameStyle,
    FrameTheme, OverlayTrackKind, ProjectConfiguration, ProjectStyleCache, RecordingMeta,
    SceneMode, ShapeArrowHead, ShapeKind, StudioRecordingMeta, TextAlign, TextBackgroundStyle,
    TimelineFrameMapping, XY,
};
use glyphon::fontdb;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

use crate::{
    AudioLevels, CursorAnchors, DecodedSegmentFrames, DisplayMotionDelta, FrameInputs,
    HoverChanges, InterpolatedScene, MaskRenderMode, PrecomputedCursorTimeline, PreparedMask,
    PreparedShape, PreparedText, ProjectRecordingsMeta, ProjectUniforms, RenderOptions,
    RenderQuality, RenderingError, TakeoverDisplayMorph, UniformsContext, ZoomTransformTimeline,
    camera_picture::CameraPictureCache,
    camera3d::{Camera3DBlurFrame, Camera3DFrame, Camera3DScreenZoom},
    composite_frame::{ColorGradeUniformParams, CompositeVideoFrameUniforms},
    cursor_interpolation::InterpolatedCursorPosition,
    frame_chrome::FrameChromeUniforms,
    layers::{
        NotchUniforms, active_caption_for_key, active_keyboard_for_key, clean_background_path,
        cursor_dynamic_state_for_key, font_template, visible_images_for_key,
    },
    screen_enhance::ScreenEnhanceFrame,
    segment_timing,
    spring_mass_damper::SpringMassDamperSimulationConfig,
    text::StaggerEdge,
};

const ZOOM_PRECOMPUTE_STEP_SECS: f32 = 60.0;

pub fn hash_text_fonts() -> [u8; 32] {
    let (locale, fonts) = font_template();
    let files: BTreeSet<&Path> = fonts
        .faces()
        .filter_map(|face| match &face.source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => {
                Some(path.as_path())
            }
            fontdb::Source::Binary(_) => None,
        })
        .collect();
    let mut hasher = Sha256::new();
    hash_font_files(&mut hasher, locale, &files);
    hasher.finalize().into()
}

fn hash_font_files(hasher: &mut Sha256, locale: &str, files: &BTreeSet<&Path>) {
    hash_str(hasher, locale);
    hasher.update((files.len() as u64).to_le_bytes());
    for path in files {
        hash_str(hasher, &path.to_string_lossy());
        let Ok(meta) = fs::metadata(path) else {
            hasher.update([0u8]);
            continue;
        };
        hasher.update([1u8]);
        hasher.update(meta.len().to_le_bytes());
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |age| age.as_nanos());
        hasher.update(modified.to_le_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            hasher.update(meta.dev().to_le_bytes());
            hasher.update(meta.ino().to_le_bytes());
        }
    }
}

pub struct SegmentKeyClipInput<'a> {
    pub cursor: &'a CursorEvents,
    pub hover_changes: &'a HoverChanges,
    pub screen_size: XY<u32>,
    pub camera_size: Option<XY<u32>>,
}

pub struct SegmentKeyContext<'a> {
    pub options: RenderOptions,
    pub recording_meta: &'a RecordingMeta,
    pub studio_meta: &'a StudioRecordingMeta,
    pub recordings: &'a ProjectRecordingsMeta,
    pub project: &'a ProjectConfiguration,
    pub clips: &'a [SegmentKeyClipInput<'a>],
    pub fps: u32,
    pub resolution_base: XY<u32>,
    pub audio_levels: Option<Arc<AudioLevels>>,
    pub cancelled: Option<&'a AtomicBool>,
}

impl SegmentKeyContext<'_> {
    fn stop_if_cancelled(&self) -> Result<(), SegmentKeyError> {
        match self.cancelled {
            Some(flag) if flag.load(Ordering::Relaxed) => Err(SegmentKeyError::Cancelled),
            _ => Ok(()),
        }
    }

    fn precompute_zoom(
        &self,
        mut timeline: ZoomTransformTimeline,
        until_secs: f32,
    ) -> Result<ZoomTransformTimeline, SegmentKeyError> {
        let mut covered_secs = 0.0;
        while covered_secs < until_secs {
            self.stop_if_cancelled()?;
            covered_secs = until_secs.min(covered_secs + ZOOM_PRECOMPUTE_STEP_SECS);
            timeline.ensure_precomputed_until(covered_secs);
        }
        Ok(timeline)
    }
}

#[derive(thiserror::Error, Debug)]
pub enum SegmentKeyError {
    #[error("Planning the export was cancelled")]
    Cancelled,
    #[error(transparent)]
    Rendering(#[from] RenderingError),
    #[error("Failed to serialize segment key input: {0}")]
    Serialization(#[from] serde_json::Error),
}

#[derive(Clone, Debug)]
pub struct EvaluatedSegmentInputs {
    pub start_frame: u32,
    pub end_frame: u32,
    pub frame_inputs_hash: [u8; 32],
    pub referenced_clips: Vec<usize>,
    pub referenced_assets: Vec<PathBuf>,
    pub uses_fonts: bool,
    pub has_camera_blur: bool,
}

fn camera_blur_preroll_frames(fps: u32, start: u32) -> u32 {
    (fps / 2).clamp(16.min(start), start)
}

pub fn evaluate_segments(
    ctx: &SegmentKeyContext<'_>,
    gop: u32,
    total_frames: u32,
) -> Result<Vec<EvaluatedSegmentInputs>, SegmentKeyError> {
    let gop = gop.max(1);
    crate::validate_timeline(ctx.project, ctx.clips.len())?;

    let duration = crate::get_duration(
        ctx.recordings,
        ctx.recording_meta,
        ctx.studio_meta,
        ctx.project,
    );
    let project = Arc::new(ctx.project.clone());
    let cursor_smoothing = (!project.cursor.raw).then_some(SpringMassDamperSimulationConfig {
        tension: project.cursor.tension,
        mass: project.cursor.mass,
        friction: project.cursor.friction,
    });
    let click_spring = project.cursor.click_spring_config();
    let anchors = CursorAnchors::from_config(&project.cursor);

    let precomputed_cursors = ctx
        .clips
        .iter()
        .map(|clip| {
            ctx.stop_if_cancelled()?;
            Ok(Arc::new(PrecomputedCursorTimeline::new_with_anchors(
                clip.cursor,
                cursor_smoothing,
                Some(click_spring),
                anchors,
                &clip.hover_changes.times_ms(),
            )))
        })
        .collect::<Result<Vec<_>, SegmentKeyError>>()?;

    let zoom_until = (total_frames as f32 + 1.0) / ctx.fps.max(1) as f32;
    let zoom_timelines = ctx
        .clips
        .iter()
        .enumerate()
        .map(|(recording_clip, clip)| {
            ctx.stop_if_cancelled()?;
            let timeline = ZoomTransformTimeline::from_project_for_clip(
                &project,
                clip.cursor,
                duration,
                ctx.options.screen_size,
                ctx.options
                    .camera_size
                    .filter(|_| clip.camera_size.is_some()),
                recording_clip as u32,
            );
            ctx.precompute_zoom(timeline, zoom_until)
        })
        .collect::<Result<Vec<_>, _>>()?;

    let outgoing_zoom_timelines = project
        .timeline
        .as_ref()
        .is_some_and(|timeline| !timeline.transitions.is_empty())
        .then(|| {
            ctx.clips
                .iter()
                .enumerate()
                .map(|(recording_clip, clip)| {
                    ctx.stop_if_cancelled()?;
                    let timeline = ZoomTransformTimeline::from_project_for_outgoing_clip(
                        &project,
                        clip.cursor,
                        duration,
                        ctx.options.screen_size,
                        ctx.options
                            .camera_size
                            .filter(|_| clip.camera_size.is_some()),
                        recording_clip as u32,
                    );
                    ctx.precompute_zoom(timeline, zoom_until)
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;

    let clip_timings: Vec<segment_timing::SegmentVideoTiming> = (0..ctx.clips.len())
        .map(|index| segment_timing::segment_video_timing(ctx.studio_meta, index))
        .collect();

    let camera_picture_size = project.camera_picture.as_deref().and_then(|relative| {
        CameraPictureCache::default()
            .frame(&ctx.recording_meta.project_path, relative)
            .map(|frame| XY::new(frame.width(), frame.height()))
    });

    let shared = SegmentEvalShared {
        ctx,
        project: &project,
        duration,
        camera_picture_size,
        precomputed_cursors: &precomputed_cursors,
        zoom_timelines: &zoom_timelines,
        outgoing_zoom_timelines: outgoing_zoom_timelines.as_deref(),
        clip_timings: &clip_timings,
    };
    let segment_count = total_frames.div_ceil(gop);
    let results: Result<Vec<EvaluatedSegmentInputs>, SegmentKeyError> = (0..segment_count)
        .into_par_iter()
        .map(|seg_idx| {
            ctx.stop_if_cancelled()?;
            let start_frame = seg_idx * gop;
            let end_frame = ((seg_idx + 1) * gop).min(total_frames);
            evaluate_single_segment(&shared, start_frame, end_frame)
        })
        .collect();
    results
}

struct SegmentEvalShared<'a> {
    ctx: &'a SegmentKeyContext<'a>,
    project: &'a Arc<ProjectConfiguration>,
    duration: f64,
    camera_picture_size: Option<XY<u32>>,
    precomputed_cursors: &'a [Arc<PrecomputedCursorTimeline>],
    zoom_timelines: &'a [ZoomTransformTimeline],
    outgoing_zoom_timelines: Option<&'a [ZoomTransformTimeline]>,
    clip_timings: &'a [segment_timing::SegmentVideoTiming],
}

fn evaluate_single_segment(
    shared: &SegmentEvalShared<'_>,
    start_frame: u32,
    end_frame: u32,
) -> Result<EvaluatedSegmentInputs, SegmentKeyError> {
    let SegmentEvalShared {
        ctx,
        project,
        duration,
        camera_picture_size,
        precomputed_cursors,
        zoom_timelines,
        outgoing_zoom_timelines,
        clip_timings,
    } = *shared;
    let style_cache = ProjectStyleCache::default();
    let mut hasher = Sha256::new();
    let mut referenced_clips = BTreeSet::new();
    let mut referenced_assets = BTreeSet::new();
    let mut uses_fonts = false;
    let mut has_camera_blur = false;

    hash_u32(&mut hasher, start_frame);
    hash_u32(&mut hasher, end_frame);
    hash_u32(&mut hasher, ctx.fps);

    let build_frame_state = |frame_number: u32| -> Result<Option<EvaluatedFrame>, RenderingError> {
        let frame_time = f64::from(frame_number) / f64::from(ctx.fps.max(1));
        let Some((source_range, clip_index)) = crate::timeline_frame_range(project, frame_time)
        else {
            return Ok(None);
        };
        let clip = ctx
            .clips
            .get(clip_index)
            .ok_or(RenderingError::MissingRecordingSegment {
                segment: clip_index as u32,
                available: ctx.clips.len(),
            })?;
        let timing = clip_timings[clip_index];
        let camera_offset = project
            .clips
            .iter()
            .find(|c| c.index as usize == clip_index)
            .map(|c| c.offsets.camera)
            .unwrap_or(0.0);
        let segment_offset = timing.latest_start_time.unwrap_or(0.0);
        let (segment_frames, source_start_bits, source_end_bits, camera_request_time) =
            match source_range {
                Some(range) => {
                    let seg_time = range.start as f32;
                    let (cam_req, rec_time) = segment_timing::segment_frame_times(
                        seg_time,
                        segment_offset,
                        cap_project::ClipOffsets {
                            camera: camera_offset,
                            mic: 0.0,
                            system_audio: 0.0,
                        },
                    );
                    let segment_has_camera = clip.camera_size.is_some()
                        && (cam_req + timing.camera_offset as f32) >= 0.0;
                    let frames = DecodedSegmentFrames {
                        screen_size: clip.screen_size,
                        screen_frame: None,
                        camera_frame: None,
                        segment_time: seg_time,
                        recording_time: rec_time,
                        segment_has_camera,
                        display_placeholder: ctx.studio_meta.segment_hides_display(clip_index),
                    };
                    (
                        frames,
                        Some(range.start.to_bits()),
                        Some(range.end.to_bits()),
                        cam_req,
                    )
                }
                None => (
                    DecodedSegmentFrames::timeline_tail(ctx.options.screen_size),
                    None,
                    None,
                    0.0,
                ),
            };
        let uniforms_ctx = UniformsContext {
            options: &ctx.options,
            meta: ctx.studio_meta,
            project_styles: &style_cache,
            camera_picture_size,
            camera_frame_size_override: segment_frames
                .segment_has_camera
                .then_some(clip.camera_size)
                .flatten(),
            audio_levels: ctx.audio_levels.clone(),
        };
        let uniforms = ProjectUniforms::new_with_precomputed_cursor_and_context(
            &uniforms_ctx,
            FrameInputs {
                project,
                frame_number,
                fps: ctx.fps,
                resolution_base: ctx.resolution_base,
                cursor_events: clip.cursor,
                segment_frames: &segment_frames,
                total_duration: duration,
                zoom_timeline: &zoom_timelines[clip_index],
            },
            &precomputed_cursors[clip_index],
        )
        .with_quality(RenderQuality::Export);

        Ok(Some(EvaluatedFrame {
            frame_number,
            clip_index,
            source_start_bits,
            source_end_bits,
            camera_offset_bits: camera_offset.to_bits(),
            camera_request_time_bits: camera_request_time.to_bits(),
            segment_frames,
            uniforms,
        }))
    };

    let build_outgoing_state = |frame_number: u32| -> Result<
        Option<(EvaluatedFrame, ClipTransitionType, f64)>,
        RenderingError,
    > {
        let Some(timeline) = project
            .timeline
            .as_ref()
            .filter(|timeline| !timeline.transitions.is_empty())
        else {
            return Ok(None);
        };
        let frame_time = f64::from(frame_number) / f64::from(ctx.fps.max(1));
        let Some(TimelineFrameMapping::Transition {
            outgoing,
            kind,
            progress,
            ..
        }) = timeline.get_frame_mapping(frame_time)
        else {
            return Ok(None);
        };
        let out_clip_index = outgoing.segment.recording_clip as usize;
        let out_clip =
            ctx.clips
                .get(out_clip_index)
                .ok_or(RenderingError::MissingRecordingSegment {
                    segment: out_clip_index as u32,
                    available: ctx.clips.len(),
                })?;
        let out_timing = clip_timings[out_clip_index];
        let out_camera_offset = project
            .clips
            .iter()
            .find(|c| c.index as usize == out_clip_index)
            .map(|c| c.offsets.camera)
            .unwrap_or(0.0);
        let out_seg_offset = out_timing.latest_start_time.unwrap_or(0.0);
        let out_seg_time = outgoing.source_time as f32;
        let (out_cam_req, out_rec_time) = segment_timing::segment_frame_times(
            out_seg_time,
            out_seg_offset,
            cap_project::ClipOffsets {
                camera: out_camera_offset,
                mic: 0.0,
                system_audio: 0.0,
            },
        );
        let out_has_camera = out_clip.camera_size.is_some()
            && (out_cam_req + out_timing.camera_offset as f32) >= 0.0;
        let out_frames = DecodedSegmentFrames {
            screen_size: out_clip.screen_size,
            screen_frame: None,
            camera_frame: None,
            segment_time: out_seg_time,
            recording_time: out_rec_time,
            segment_has_camera: out_has_camera,
            display_placeholder: ctx.studio_meta.segment_hides_display(out_clip_index),
        };
        let out_ctx = UniformsContext {
            options: &ctx.options,
            meta: ctx.studio_meta,
            project_styles: &style_cache,
            camera_picture_size,
            camera_frame_size_override: out_frames
                .segment_has_camera
                .then_some(out_clip.camera_size)
                .flatten(),
            audio_levels: ctx.audio_levels.clone(),
        };
        let out_zoom = outgoing_zoom_timelines
            .map(|timelines| &timelines[out_clip_index])
            .unwrap_or(&zoom_timelines[out_clip_index]);
        let out_uniforms = ProjectUniforms::new_with_precomputed_cursor_and_context(
            &out_ctx,
            FrameInputs {
                project,
                frame_number,
                fps: ctx.fps,
                resolution_base: ctx.resolution_base,
                cursor_events: out_clip.cursor,
                segment_frames: &out_frames,
                total_duration: duration,
                zoom_timeline: out_zoom,
            },
            &precomputed_cursors[out_clip_index],
        )
        .with_quality(RenderQuality::Export);
        let outgoing_frame = EvaluatedFrame {
            frame_number,
            clip_index: out_clip_index,
            source_start_bits: Some(outgoing.source_time.to_bits()),
            source_end_bits: Some(outgoing.segment.end.to_bits()),
            camera_offset_bits: out_camera_offset.to_bits(),
            camera_request_time_bits: out_cam_req.to_bits(),
            segment_frames: out_frames,
            uniforms: out_uniforms,
        };
        Ok(Some((outgoing_frame, kind, progress)))
    };

    if start_frame > 0 {
        hash_u8(&mut hasher, 1);
        if let Some(prev) = build_frame_state(start_frame - 1)? {
            hash_u8(&mut hasher, 1);
            hash_u32(&mut hasher, prev.clip_index as u32);
            hash_opt_u64(&mut hasher, prev.source_start_bits);
            hash_u32(&mut hasher, prev.segment_frames.recording_time.to_bits());
            hash_u32(&mut hasher, prev.camera_request_time_bits);
            hash_bool(&mut hasher, prev.segment_frames.segment_has_camera);
            hash_bool(&mut hasher, prev.segment_frames.display_placeholder);
        } else {
            hash_u8(&mut hasher, 0);
        }
    } else {
        hash_u8(&mut hasher, 0);
    }

    for frame_number in start_frame..end_frame {
        let Some(frame) = build_frame_state(frame_number)? else {
            hash_u8(&mut hasher, 0);
            break;
        };
        hash_u8(&mut hasher, 1);
        let clip_index = frame.clip_index;
        if frame.source_start_bits.is_some() {
            referenced_clips.insert(clip_index);
        }

        if frame.uniforms.camera_background_effect_mode().is_some() {
            has_camera_blur = true;
        }

        hash_evaluated_frame(
            &mut hasher,
            ctx,
            project,
            &frame,
            &mut referenced_assets,
            &mut uses_fonts,
        )?;

        if let Some((outgoing, kind, progress)) = build_outgoing_state(frame_number)? {
            hash_u8(&mut hasher, 1);
            hash_transition_kind(&mut hasher, kind);
            hash_u32(&mut hasher, (progress as f32).to_bits());
            referenced_clips.insert(outgoing.clip_index);
            if outgoing.uniforms.camera_background_effect_mode().is_some() {
                has_camera_blur = true;
            }
            hash_evaluated_frame(
                &mut hasher,
                ctx,
                project,
                &outgoing,
                &mut referenced_assets,
                &mut uses_fonts,
            )?;
        } else {
            hash_u8(&mut hasher, 0);
        }
    }

    hash_bool(&mut hasher, has_camera_blur);
    if has_camera_blur && start_frame > 0 {
        let preroll = camera_blur_preroll_frames(ctx.fps, start_frame);
        hash_u32(&mut hasher, preroll);
        for frame_number in (start_frame - preroll)..start_frame {
            let frame = build_frame_state(frame_number)?;
            let outgoing = build_outgoing_state(frame_number)?.map(|(frame, ..)| frame);
            for frame in [frame, outgoing] {
                let Some(frame) = frame else {
                    hash_u8(&mut hasher, 0);
                    continue;
                };
                hash_u8(&mut hasher, 1);
                if frame.source_start_bits.is_some() {
                    referenced_clips.insert(frame.clip_index);
                }
                hash_u32(&mut hasher, frame.clip_index as u32);
                hash_opt_u64(&mut hasher, frame.source_start_bits);
                hash_u32(&mut hasher, frame.camera_offset_bits);
                hash_u32(&mut hasher, frame.camera_request_time_bits);
                hash_u32(&mut hasher, frame.segment_frames.recording_time.to_bits());
                hash_bool(&mut hasher, frame.segment_frames.segment_has_camera);
                hash_bool(&mut hasher, frame.uniforms.camera.is_some());
                hash_bool(&mut hasher, frame.uniforms.camera_only.is_some());
                hash_opt_blur_mode(&mut hasher, frame.uniforms.camera_background_effect_mode());
            }
        }
    }

    Ok(EvaluatedSegmentInputs {
        start_frame,
        end_frame,
        frame_inputs_hash: hasher.finalize().into(),
        referenced_clips: referenced_clips.into_iter().collect(),
        referenced_assets: referenced_assets.into_iter().collect(),
        uses_fonts,
        has_camera_blur,
    })
}

struct EvaluatedFrame {
    frame_number: u32,
    clip_index: usize,
    source_start_bits: Option<u64>,
    source_end_bits: Option<u64>,
    camera_offset_bits: u32,
    camera_request_time_bits: u32,
    segment_frames: DecodedSegmentFrames,
    uniforms: ProjectUniforms,
}

fn hash_evaluated_frame(
    hasher: &mut Sha256,
    ctx: &SegmentKeyContext<'_>,
    base_project: &Arc<ProjectConfiguration>,
    frame: &EvaluatedFrame,
    referenced_assets: &mut BTreeSet<PathBuf>,
    uses_fonts: &mut bool,
) -> Result<(), SegmentKeyError> {
    hash_u32(hasher, frame.frame_number);
    hash_u32(hasher, frame.clip_index as u32);
    hash_opt_u64(hasher, frame.source_start_bits);
    hash_opt_u64(hasher, frame.source_end_bits);
    hash_u32(hasher, frame.camera_offset_bits);
    hash_u32(hasher, frame.camera_request_time_bits);
    hash_u32(hasher, frame.segment_frames.screen_size.x);
    hash_u32(hasher, frame.segment_frames.screen_size.y);
    hash_u32(hasher, frame.segment_frames.segment_time.to_bits());
    hash_u32(hasher, frame.segment_frames.recording_time.to_bits());
    hash_bool(hasher, frame.segment_frames.segment_has_camera);
    hash_bool(hasher, frame.segment_frames.display_placeholder);

    let ProjectUniforms {
        timeline_tail,
        black_background,
        output_size,
        cursor_size,
        cursor_x_axis_tilt_radians,
        frame_rate,
        frame_number,
        recording_time,
        display,
        camera,
        camera_only,
        camera_is_picture,
        frame_chrome,
        notch,
        screen_color_grade,
        display_outer_bounds,
        interpolated_cursor,
        prev_cursor,
        cursor_clip_visibility,
        click_ripples,
        cursor_event_order: _,
        project,
        zoom,
        scene,
        split,
        takeover,
        resolution_base,
        display_motion,
        motion_blur_amount,
        masks,
        texts,
        shapes,
        audio_visualizer,
        camera3d,
        camera3d_zoom,
        screen_enhance,
        quality,
    } = &frame.uniforms;

    hash_bool(hasher, *timeline_tail);
    hash_bool(hasher, *black_background);
    hash_u32(hasher, output_size.0);
    hash_u32(hasher, output_size.1);
    hash_u32(hasher, cursor_size.to_bits());
    hash_u32(hasher, cursor_x_axis_tilt_radians.to_bits());
    hash_u32(hasher, *frame_rate);
    hash_u32(hasher, *frame_number);
    hash_u64(hasher, recording_time.to_bits());
    hash_composite(hasher, display);
    hash_option(hasher, camera.as_ref(), hash_composite);
    hash_option(hasher, camera_only.as_ref(), hash_composite);
    hash_bool(hasher, *camera_is_picture);
    if *camera_is_picture && let Some(relative) = project.camera_picture.as_deref() {
        referenced_assets.insert(ctx.recording_meta.project_path.join(relative));
    }
    hash_option(hasher, frame_chrome.as_ref(), |h, chrome| {
        *uses_fonts = true;
        hash_frame_chrome(h, chrome);
    });
    hash_option(hasher, notch.as_ref(), hash_notch);
    hash_color_grade(hasher, screen_color_grade);
    hash_f32_slice(hasher, display_outer_bounds);
    hash_option(hasher, interpolated_cursor.as_ref(), hash_cursor_pos);
    hash_option(hasher, prev_cursor.as_ref(), hash_cursor_pos);
    hash_u32(hasher, cursor_clip_visibility.to_bits());

    hash_u32(hasher, click_ripples.len() as u32);
    for ripple in click_ripples {
        hash_u64(hasher, ripple.position.coord.x.to_bits());
        hash_u64(hasher, ripple.position.coord.y.to_bits());
        hash_u32(hasher, ripple.progress.to_bits());
    }
    if !click_ripples.is_empty() && cursor_clip_visibility.clamp(0.0, 1.0) > f32::EPSILON {
        let ripple = &project.cursor.ripple;
        hash_bool(hasher, ripple.enabled);
        for c in ripple.color {
            hash_u16(hasher, c);
        }
        hash_u32(hasher, ripple.strength_clamped().to_bits());
        hash_u32(hasher, ripple.size_clamped().to_bits());
    }

    hash_u64(hasher, zoom.t.to_bits());
    hash_u64(hasher, zoom.bounds.top_left.x.to_bits());
    hash_u64(hasher, zoom.bounds.top_left.y.to_bits());
    hash_u64(hasher, zoom.bounds.bottom_right.x.to_bits());
    hash_u64(hasher, zoom.bounds.bottom_right.y.to_bits());
    hash_scene(hasher, scene);
    hash_option(hasher, split.as_ref(), |h, s| {
        hash_u64(h, s.factor.to_bits());
        hash_u64(h, s.floating.to_bits());
        for pane in [&s.screen, &s.camera] {
            hash_f32_slice(h, &pane.target);
            hash_f32_slice(h, &pane.crop);
            hash_f32_slice(h, &pane.focal);
            hash_u32(h, pane.zoom.to_bits());
            hash_f32_slice(h, &pane.src_origin);
            hash_f32_slice(h, &pane.src_size);
        }
    });
    hash_option(hasher, takeover.as_ref(), hash_takeover);
    hash_u32(hasher, resolution_base.x);
    hash_u32(hasher, resolution_base.y);
    hash_option(hasher, display_motion.as_ref(), hash_display_motion);
    hash_u32(hasher, motion_blur_amount.to_bits());

    hash_u32(hasher, masks.len() as u32);
    for mask in masks {
        hash_mask(hasher, mask);
    }

    hash_u32(hasher, texts.len() as u32);
    if !texts.is_empty() {
        *uses_fonts = true;
    }
    for text in texts {
        hash_text(hasher, text);
    }

    hash_u32(hasher, shapes.len() as u32);
    for shape in shapes {
        if shape.kind == ShapeKind::Badge {
            *uses_fonts = true;
        }
        hash_shape(hasher, shape);
    }

    hash_u32(hasher, audio_visualizer.len() as u32);
    for shape in audio_visualizer {
        hash_shape(hasher, shape);
    }

    hash_option(hasher, camera3d.as_ref(), hash_camera3d);
    hash_option(hasher, camera3d_zoom.as_ref(), hash_camera3d_zoom);
    hash_screen_enhance(hasher, screen_enhance);
    hash_u8(
        hasher,
        match quality {
            RenderQuality::Playback => 0,
            RenderQuality::Export => 1,
            RenderQuality::PausedPreview => 2,
        },
    );

    hash_opt_blur_mode(hasher, frame.uniforms.camera_background_effect_mode());

    if !*black_background {
        hash_background_source(hasher, &project.background.source, referenced_assets)?;
        hash_u64(hasher, project.background.blur.to_bits());
    }

    if !Arc::ptr_eq(project, base_project) {
        hash_u8(hasher, 1);
        hash_resolved_style_project(hasher, project)?;
    } else {
        hash_u8(hasher, 0);
    }

    let clip_cursor = ctx.clips[frame.clip_index].cursor;
    let cursor_state = cursor_dynamic_state_for_key(
        frame.segment_frames.recording_time,
        clip_cursor,
        &frame.uniforms,
    );
    hash_option(hasher, cursor_state.as_ref(), |h, state| {
        for v in state.scaled_motion_bits {
            hash_u32(h, v);
        }
        hash_bool(h, state.cursor_strength_positive);
        hash_u32(h, state.cursor_opacity_bits);
        hash_u32(h, state.click_scale_factor_bits);
        for v in state.screen_blur_bits {
            hash_u32(h, v);
        }
        for v in state.screen_card_bits {
            hash_u32(h, v);
        }
        hash_u32(h, state.screen_reach_bits);
        hash_u32(h, state.path_kernel_bits);
        hash_cursor_type(h, project.cursor.cursor_type());
        hash_bool(h, project.cursor.use_svg);
        hash_u32(h, project.cursor.base_rotation.to_bits());
        hash_bool(h, project.color_correction.grade_cursor);
        hash_u32(h, project.screen_motion_version);
    });

    if let Some(timeline) = &project.timeline {
        let images = visible_images_for_key(
            &timeline.image_segments,
            *frame_number,
            *frame_rate,
            *output_size,
        );
        hash_u32(hasher, images.len() as u32);
        for (track, path, bytes) in images {
            hash_u32(hasher, track);
            hash_str(hasher, &path);
            hasher.update(bytes);
            referenced_assets.insert(ctx.recording_meta.project_path.join(&path));
        }
    } else {
        hash_u32(hasher, 0);
    }

    if let Some(caption) = active_caption_for_key(&frame.uniforms) {
        *uses_fonts = true;
        hash_u8(hasher, 1);
        hash_json_serialized(hasher, &caption.segment)?;
        hash_u32(hasher, caption.fade_opacity_bits);
        hash_u64(hasher, caption.bounce_offset_bits);
        hash_u64(hasher, caption.pop_scale_bits);
        hash_option(hasher, caption.active_word_index.as_ref(), |h, &idx| {
            hash_u64(h, idx as u64);
        });
        hash_option(
            hasher,
            caption.active_word_progress_bits.as_ref(),
            |h, &bits| hash_u32(h, bits),
        );
        if let Some(captions_data) = &project.captions {
            let mut val = serde_json::to_value(&captions_data.settings)?;
            if let Some(obj) = val.as_object_mut() {
                remove_keys(obj, &["exportWithSubtitles"]);
            }
            hash_json_value(hasher, &val);
        }
    } else {
        hash_u8(hasher, 0);
    }

    if let Some(keyboard) = active_keyboard_for_key(&frame.uniforms) {
        *uses_fonts = true;
        hash_u8(hasher, 1);
        hash_json_serialized(hasher, &keyboard.segment)?;
        hash_str(hasher, &keyboard.visible_text);
        hash_u32(hasher, keyboard.fade_opacity_bits);
        hash_u64(hasher, keyboard.bounce_offset_bits);
        hash_bool(hasher, keyboard.styled_keys);
        hash_bool(hasher, keyboard.handed_over);
        hash_u64(hasher, keyboard.next_start_bits);
        hash_u64(hasher, keyboard.chord_cut_bits);
        hash_option(
            hasher,
            keyboard.previous_handoff.as_ref(),
            |h, (text, typed, manual)| {
                hash_str(h, text);
                hash_bool(h, *typed);
                hash_bool(h, *manual);
            },
        );
        if let Some(keyboard_data) = &project.keyboard {
            let mut val = serde_json::to_value(&keyboard_data.settings)?;
            if let Some(obj) = val.as_object_mut() {
                remove_keys(obj, &["keySounds", "keySoundType", "keySoundVolume"]);
            }
            hash_json_value(hasher, &val);
        }
    } else {
        hash_u8(hasher, 0);
    }

    if project.has_overlay_order() {
        hash_u8(hasher, 1);
        for track in project.overlay_tracks() {
            hash_u8(
                hasher,
                match track.kind {
                    OverlayTrackKind::Image => 0,
                    OverlayTrackKind::Text => 1,
                    OverlayTrackKind::Shape => 2,
                    OverlayTrackKind::Mask => 3,
                },
            );
            hash_u32(hasher, track.track);
        }
    } else {
        hash_u8(hasher, 0);
    }
    Ok(())
}

pub fn remove_keys(map: &mut serde_json::Map<String, serde_json::Value>, keys: &[&str]) {
    map.retain(|key, _| !keys.contains(&key.as_str()));
}

fn hash_resolved_style_project(
    hasher: &mut Sha256,
    project: &ProjectConfiguration,
) -> Result<(), SegmentKeyError> {
    hash_json_serialized(hasher, &project.background)?;
    hash_json_serialized(hasher, &project.camera)?;
    let mut cursor_val = serde_json::to_value(&project.cursor)?;
    if let Some(obj) = cursor_val.as_object_mut() {
        remove_keys(obj, &["clickSounds", "clickSoundType", "clickSoundVolume"]);
    }
    hash_json_value(hasher, &cursor_val);
    Ok(())
}

fn hash_background_source(
    hasher: &mut Sha256,
    source: &BackgroundSource,
    referenced_assets: &mut BTreeSet<PathBuf>,
) -> Result<(), SegmentKeyError> {
    match source {
        BackgroundSource::Wallpaper { path } => {
            hash_u8(hasher, 0);
            hash_option(hasher, path.as_ref(), |h, p| hash_str(h, p));
            if let Some(raw) = path.as_deref()
                && let Some(clean) = clean_background_path(raw)
            {
                referenced_assets.insert(PathBuf::from(clean));
            }
        }
        BackgroundSource::Image { path } => {
            hash_u8(hasher, 1);
            hash_option(hasher, path.as_ref(), |h, p| hash_str(h, p));
            if let Some(raw) = path.as_deref()
                && let Some(clean) = clean_background_path(raw)
            {
                referenced_assets.insert(PathBuf::from(clean));
            }
        }
        BackgroundSource::Color { value, alpha } => {
            hash_u8(hasher, 2);
            for c in value {
                hash_u16(hasher, *c);
            }
            hash_u8(hasher, *alpha);
        }
        BackgroundSource::Gradient {
            from,
            to,
            angle,
            noise_intensity,
            noise_scale,
            animated,
            animation_speed,
        } => {
            hash_u8(hasher, 3);
            for c in from {
                hash_u16(hasher, *c);
            }
            for c in to {
                hash_u16(hasher, *c);
            }
            hash_u16(hasher, *angle);
            hash_option(hasher, noise_intensity.as_ref(), |h, v| {
                hash_u32(h, v.to_bits())
            });
            hash_option(hasher, noise_scale.as_ref(), |h, v| {
                hash_u32(h, v.to_bits())
            });
            hash_option(hasher, animated.as_ref(), |h, v| hash_bool(h, *v));
            hash_option(hasher, animation_speed.as_ref(), |h, v| {
                hash_u32(h, v.to_bits())
            });
        }
        BackgroundSource::AnimatedGradient { config } => {
            hash_u8(hasher, 4);
            hash_json_serialized(hasher, config)?;
        }
    }
    Ok(())
}

fn hash_cursor_type(hasher: &mut Sha256, cursor_type: &CursorType) {
    hash_u8(
        hasher,
        match cursor_type {
            CursorType::Auto => 0,
            CursorType::Pointer => 1,
            CursorType::Circle => 2,
            CursorType::MacOS => 3,
            CursorType::MacOSTahoe => 4,
            CursorType::Windows => 5,
        },
    );
}

fn hash_scene_mode(hasher: &mut Sha256, mode: &SceneMode) {
    hash_u8(
        hasher,
        match mode {
            SceneMode::Default => 0,
            SceneMode::CameraOnly => 1,
            SceneMode::HideCamera => 2,
            SceneMode::SplitScreen => 3,
            SceneMode::Floating => 4,
        },
    );
}

fn hash_composite(hasher: &mut Sha256, composite: &CompositeVideoFrameUniforms) {
    hasher.update(bytemuck::bytes_of(composite));
}

fn hash_color_grade(hasher: &mut Sha256, grade: &ColorGradeUniformParams) {
    hash_f32_slice(hasher, &grade.color_adjust_a);
    hash_f32_slice(hasher, &grade.color_adjust_b);
    hash_f32_slice(hasher, &grade.grain_params);
}

fn hash_frame_chrome(hasher: &mut Sha256, chrome: &FrameChromeUniforms) {
    hash_composite(hasher, &chrome.composite);
    hash_u8(
        hasher,
        match chrome.style {
            FrameStyle::None => 0,
            FrameStyle::MacOS => 1,
            FrameStyle::Windows => 2,
            FrameStyle::Browser => 3,
            FrameStyle::Macbook => 4,
        },
    );
    hash_u8(
        hasher,
        match chrome.theme {
            FrameTheme::Dark => 0,
            FrameTheme::Light => 1,
        },
    );
    hash_str(hasher, &chrome.url);
    hash_str(hasher, &chrome.title);
    hash_u64(hasher, chrome.raster_size.x.to_bits());
    hash_u64(hasher, chrome.raster_size.y.to_bits());
    hash_u64(hasher, chrome.content_height.to_bits());
}

fn hash_notch(hasher: &mut Sha256, notch: &NotchUniforms) {
    hash_composite(hasher, &notch.composite);
    hash_u64(hasher, notch.raster_size[0].to_bits());
    hash_u64(hasher, notch.raster_size[1].to_bits());
    hash_f32_slice(hasher, &notch.source_crop);
}

fn hash_cursor_pos(hasher: &mut Sha256, pos: &InterpolatedCursorPosition) {
    hash_u64(hasher, pos.position.coord.x.to_bits());
    hash_u64(hasher, pos.position.coord.y.to_bits());
    hash_u32(hasher, pos.velocity.x.to_bits());
    hash_u32(hasher, pos.velocity.y.to_bits());
    hash_str(hasher, &pos.cursor_id);
}

fn hash_scene(hasher: &mut Sha256, scene: &InterpolatedScene) {
    hash_u64(hasher, scene.camera_opacity.to_bits());
    hash_u64(hasher, scene.screen_opacity.to_bits());
    hash_u64(hasher, scene.camera_scale.to_bits());
    hash_scene_mode(hasher, &scene.scene_mode);
    hash_u64(hasher, scene.transition_progress.to_bits());
    hash_scene_mode(hasher, &scene.from_mode);
    hash_scene_mode(hasher, &scene.to_mode);
    hash_u64(hasher, scene.camera_only_zoom.to_bits());
    hash_u64(hasher, scene.split_factor.to_bits());
    hash_u64(hasher, scene.floating_factor.to_bits());
}

fn hash_takeover(hasher: &mut Sha256, takeover: &TakeoverDisplayMorph) {
    hash_u32(hasher, takeover.t.to_bits());
    hash_f32_slice(hasher, &takeover.from);
    hash_f32_slice(hasher, &takeover.to);
    hash_u32(hasher, takeover.overlay_fade.to_bits());
}

fn hash_display_motion(hasher: &mut Sha256, motion: &DisplayMotionDelta) {
    hash_f32_slice(hasher, &motion.bounds);
    hash_u32(hasher, motion.start_delta.x.to_bits());
    hash_u32(hasher, motion.start_delta.y.to_bits());
    hash_u32(hasher, motion.size_delta.x.to_bits());
    hash_u32(hasher, motion.size_delta.y.to_bits());
}

fn hash_mask(hasher: &mut Sha256, mask: &PreparedMask) {
    hash_u32(hasher, mask.track);
    hash_u32(hasher, mask.center.x.to_bits());
    hash_u32(hasher, mask.center.y.to_bits());
    hash_u32(hasher, mask.size.x.to_bits());
    hash_u32(hasher, mask.size.y.to_bits());
    hash_u32(hasher, mask.feather.to_bits());
    hash_u32(hasher, mask.opacity.to_bits());
    hash_u32(hasher, mask.effect_size.to_bits());
    hash_u32(hasher, mask.darkness.to_bits());
    hash_u8(
        hasher,
        match mask.mode {
            MaskRenderMode::Pixelate => 0,
            MaskRenderMode::Highlight => 1,
            MaskRenderMode::Blur => 2,
            MaskRenderMode::Solid => 3,
        },
    );
    hash_u32(hasher, mask.output_size.x);
    hash_u32(hasher, mask.output_size.y);
}

fn hash_stagger_edge(hasher: &mut Sha256, edge: &StaggerEdge) {
    hash_bool(hasher, edge.by_word);
    hash_u32(hasher, edge.progress.to_bits());
}

fn hash_text(hasher: &mut Sha256, text: &PreparedText) {
    hash_u32(hasher, text.track);
    hash_str(hasher, &text.content);
    hash_f32_slice(hasher, &text.bounds);
    hash_f32_slice(hasher, &text.color);
    hash_option(hasher, text.background_color.as_ref(), |h, c| {
        hash_f32_slice(h, c);
    });
    hash_str(hasher, &text.font_family);
    hash_u32(hasher, text.font_size.to_bits());
    hash_u32(hasher, text.font_weight.to_bits());
    hash_bool(hasher, text.italic);
    hash_u32(hasher, text.opacity.to_bits());
    hash_u8(
        hasher,
        match text.align {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        },
    );
    hash_u32(hasher, text.letter_spacing.to_bits());
    hash_u32(hasher, text.line_height.to_bits());
    hash_u32(hasher, text.shadow.to_bits());
    hash_f32_slice(hasher, &text.offset);
    hash_u32(hasher, text.scale.to_bits());
    hash_option(hasher, text.stroke.as_ref(), |h, (width, color)| {
        hash_u32(h, width.to_bits());
        hash_f32_slice(h, color);
    });
    hash_u32(hasher, text.glow.to_bits());
    hash_option(hasher, text.gradient_color.as_ref(), |h, c| {
        hash_f32_slice(h, c);
    });
    hash_u8(
        hasher,
        match text.background_style {
            TextBackgroundStyle::Box => 0,
            TextBackgroundStyle::Pill => 1,
            TextBackgroundStyle::Highlight => 2,
        },
    );
    hash_u32(hasher, text.wipe.to_bits());
    hash_option(hasher, text.stagger_in.as_ref(), hash_stagger_edge);
    hash_option(hasher, text.stagger_out.as_ref(), hash_stagger_edge);
}

fn hash_shape(hasher: &mut Sha256, shape: &PreparedShape) {
    hash_u32(hasher, shape.track);
    hash_u8(
        hasher,
        match shape.kind {
            ShapeKind::Arrow => 0,
            ShapeKind::Line => 1,
            ShapeKind::Rectangle => 2,
            ShapeKind::Ellipse => 3,
            ShapeKind::Highlight => 4,
            ShapeKind::Badge => 5,
        },
    );
    hash_f32_slice(hasher, &shape.from);
    hash_f32_slice(hasher, &shape.to);
    hash_u32(hasher, shape.stroke_width.to_bits());
    hash_f32_slice(hasher, &shape.stroke_color);
    hash_option(hasher, shape.fill.as_ref(), |h, c| hash_f32_slice(h, c));
    hash_u32(hasher, shape.corner_radius.to_bits());
    hash_u8(
        hasher,
        match shape.arrow_head {
            ShapeArrowHead::Filled => 0,
            ShapeArrowHead::Open => 1,
            ShapeArrowHead::Double => 2,
        },
    );
    hash_u32(hasher, shape.shadow.to_bits());
    hash_u32(hasher, shape.alpha.to_bits());
    hash_u32(hasher, shape.draw.to_bits());
    hash_u32(hasher, shape.unit.to_bits());
    hash_u32(hasher, shape.number);
}

fn hash_camera3d(hasher: &mut Sha256, cam: &Camera3DFrame) {
    hash_option(hasher, cam.pose.as_ref(), |h, p| {
        hash_u64(h, p.tilt_x.to_bits());
        hash_u64(h, p.tilt_y.to_bits());
        hash_u64(h, p.roll.to_bits());
        hash_u64(h, p.rotate_x.to_bits());
        hash_u64(h, p.rotate_y.to_bits());
        hash_u64(h, p.fov.to_bits());
        hash_u64(h, p.zoom.to_bits());
        hash_u64(h, p.pan_x.to_bits());
        hash_u64(h, p.pan_y.to_bits());
    });
    hash_option(hasher, cam.blur.as_ref(), |h, b: &Camera3DBlurFrame| {
        hash_u8(
            h,
            match b.mode {
                Camera3DBlurMode::None => 0,
                Camera3DBlurMode::Radial => 1,
                Camera3DBlurMode::Directional => 2,
                Camera3DBlurMode::TiltShift => 3,
            },
        );
        hash_u64(h, b.strength.to_bits());
        hash_u64(h, b.falloff.to_bits());
        hash_u64(h, b.focus_x.to_bits());
        hash_u64(h, b.focus_y.to_bits());
        hash_u64(h, b.focus_size.to_bits());
        hash_u64(h, b.angle.to_bits());
        hash_u64(h, b.dir_position.to_bits());
        hash_bool(h, b.bokeh);
    });
    hash_u64(hasher, cam.activity.to_bits());
}

fn hash_camera3d_zoom(hasher: &mut Sha256, zoom: &Camera3DScreenZoom) {
    hash_u64(hasher, zoom.content_uv.x.to_bits());
    hash_u64(hasher, zoom.content_uv.y.to_bits());
    hash_u64(hasher, zoom.amount.to_bits());
}

fn hash_screen_enhance(hasher: &mut Sha256, enhance: &ScreenEnhanceFrame) {
    hash_u32(hasher, enhance.deband_threshold.to_bits());
    hash_u32(hasher, enhance.deband_iterations);
    hash_u32(hasher, enhance.upscale_strength.to_bits());
    hash_bool(hasher, enhance.detail_downscale);
}

fn hash_transition_kind(hasher: &mut Sha256, kind: ClipTransitionType) {
    hash_u8(
        hasher,
        match kind {
            ClipTransitionType::CrossFade => 0,
            ClipTransitionType::FadeThroughBlack => 1,
            ClipTransitionType::FadeThroughWhite => 2,
            ClipTransitionType::PushLeft => 3,
            ClipTransitionType::PushRight => 4,
            ClipTransitionType::PushUp => 5,
            ClipTransitionType::PushDown => 6,
            ClipTransitionType::WipeLeft => 7,
            ClipTransitionType::WipeRight => 8,
            ClipTransitionType::WipeUp => 9,
            ClipTransitionType::WipeDown => 10,
            ClipTransitionType::Zoom => 11,
        },
    );
}

fn hash_opt_blur_mode(hasher: &mut Sha256, mode: Option<cap_camera_effects::BlurMode>) {
    hash_u8(
        hasher,
        match mode {
            None => 0,
            Some(cap_camera_effects::BlurMode::Light) => 1,
            Some(cap_camera_effects::BlurMode::Heavy) => 2,
            Some(cap_camera_effects::BlurMode::Remove) => 3,
        },
    );
}

pub fn hash_json_value(hasher: &mut Sha256, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => hash_u8(hasher, 0),
        serde_json::Value::Bool(b) => {
            hash_u8(hasher, 1);
            hash_bool(hasher, *b);
        }
        serde_json::Value::Number(n) => {
            hash_u8(hasher, 2);
            if let Some(i) = n.as_i64() {
                hash_u8(hasher, 0);
                hasher.update(i.to_le_bytes());
            } else if let Some(u) = n.as_u64() {
                hash_u8(hasher, 1);
                hasher.update(u.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                hash_u8(hasher, 2);
                hasher.update(f.to_bits().to_le_bytes());
            } else {
                hash_u8(hasher, 3);
                hash_str(hasher, &n.to_string());
            }
        }
        serde_json::Value::String(s) => {
            hash_u8(hasher, 3);
            hash_str(hasher, s);
        }
        serde_json::Value::Array(items) => {
            hash_u8(hasher, 4);
            hash_u64(hasher, items.len() as u64);
            for item in items {
                hash_json_value(hasher, item);
            }
        }
        serde_json::Value::Object(map) => {
            hash_u8(hasher, 5);
            let mut entries: Vec<(&String, &serde_json::Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            hash_u64(hasher, entries.len() as u64);
            for (key, val) in entries {
                hash_str(hasher, key);
                hash_json_value(hasher, val);
            }
        }
    }
}

fn hash_json_serialized<T: serde::Serialize>(
    hasher: &mut Sha256,
    value: &T,
) -> Result<(), SegmentKeyError> {
    let json = serde_json::to_value(value)?;
    hash_json_value(hasher, &json);
    Ok(())
}

fn hash_option<T>(hasher: &mut Sha256, value: Option<&T>, f: impl FnOnce(&mut Sha256, &T)) {
    match value {
        Some(v) => {
            hash_u8(hasher, 1);
            f(hasher, v);
        }
        None => hash_u8(hasher, 0),
    }
}

fn hash_u8(hasher: &mut Sha256, v: u8) {
    hasher.update([v]);
}

fn hash_bool(hasher: &mut Sha256, v: bool) {
    hash_u8(hasher, u8::from(v));
}

fn hash_u16(hasher: &mut Sha256, v: u16) {
    hasher.update(v.to_le_bytes());
}

fn hash_u32(hasher: &mut Sha256, v: u32) {
    hasher.update(v.to_le_bytes());
}

fn hash_u64(hasher: &mut Sha256, v: u64) {
    hasher.update(v.to_le_bytes());
}

fn hash_opt_u64(hasher: &mut Sha256, v: Option<u64>) {
    match v {
        Some(v) => {
            hash_u8(hasher, 1);
            hash_u64(hasher, v);
        }
        None => hash_u8(hasher, 0),
    }
}

fn hash_str(hasher: &mut Sha256, s: &str) {
    hash_u64(hasher, s.len() as u64);
    hasher.update(s.as_bytes());
}

fn hash_f32_slice(hasher: &mut Sha256, slice: &[f32]) {
    for v in slice {
        hash_u32(hasher, v.to_bits());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingSerialize;

    impl serde::Serialize for FailingSerialize {
        fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("injected serialization failure"))
        }
    }

    #[test]
    fn hash_json_serialized_propagates_errors() {
        let mut hasher = Sha256::new();
        let err = hash_json_serialized(&mut hasher, &FailingSerialize).unwrap_err();
        assert!(matches!(err, SegmentKeyError::Serialization(_)));
    }

    #[test]
    fn text_fonts_hash_follows_the_font_files() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, added) = (dir.path().join("kept.ttf"), dir.path().join("added.ttf"));
        fs::write(&kept, b"font").unwrap();
        let digest = |locale: &str, files: &[&Path]| {
            let mut hasher = Sha256::new();
            hash_font_files(&mut hasher, locale, &files.iter().copied().collect());
            hasher.finalize()
        };
        let before = digest("en-US", &[&kept]);
        assert_eq!(digest("en-US", &[&kept]), before);
        assert_ne!(digest("ja-JP", &[&kept]), before);
        fs::write(&added, b"font").unwrap();
        assert_ne!(digest("en-US", &[&kept, &added]), before);
        fs::write(&kept, b"another font").unwrap();
        assert_ne!(digest("en-US", &[&kept]), before);

        assert_eq!(hash_text_fonts(), hash_text_fonts());
    }
}
