use cap_project::{
    AnimatedGradientConfig, BackgroundSource, Camera3DBlurMode, CursorEvents, CursorType,
    FrameStyle, FrameTheme, OverlayTrack, SceneMode, ShapeArrowHead, ShapeKind, TextAlign,
    TextBackgroundStyle,
};

use crate::{
    DecodedFrame, DecodedSegmentFrames, MaskRenderMode, PreparedMask, PreparedShape, PreparedText,
    ProjectUniforms, RenderQuality, RenderVideoConstants,
    camera3d::{Camera3DBlurFrame, Camera3DFrame, Camera3DScreenZoom},
    composite_frame::{ColorGradeUniformParams, CompositeVideoFrameUniforms},
    decoder::DecodedFrameStorageIdentity,
    frame_chrome::FrameChromeUniforms,
    layers::{
        self, CursorDynamicState, CursorLayer, NotchUniforms, VisibleImageKey, has_active_caption,
        has_active_keyboard, visible_image_keys,
    },
    scene::InterpolatedScene,
    screen_enhance::ScreenEnhanceFrame,
    takeover::TakeoverDisplayMorph,
    text::StaggerEdge,
};

pub fn frame_skip_disabled() -> bool {
    std::env::var("CAP_EXPORT_DISABLE_FRAME_SKIP").is_ok_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameSkipStats {
    pub total_frames: u32,
    pub rendered_frames: u32,
    pub skipped_frames: u32,
}

type CompositeUniformsBytes = [u8; std::mem::size_of::<CompositeVideoFrameUniforms>()];

fn composite_has_active_grain(uniforms: &CompositeVideoFrameUniforms) -> bool {
    uniforms.grain_params[2] > 0.5 && uniforms.grain_params[0] > 0.0
}

fn composite_has_motion_blur(uniforms: &CompositeVideoFrameUniforms) -> bool {
    uniforms.motion_blur_params[0] != 0.0
}

fn color_grade_has_active_grain(grade: &ColorGradeUniformParams) -> bool {
    grade.grain_params[2] > 0.5 && grade.grain_params[0] > 0.0
}

fn canonical_composite_bytes(mut uniforms: CompositeVideoFrameUniforms) -> CompositeUniformsBytes {
    // grain_params[1] carries the per-frame grain seed even when grain is off;
    // callers bail out whenever grain is active so zeroing it here is exact.
    uniforms.grain_params[1] = 0.0;
    bytemuck::bytes_of(&uniforms)
        .try_into()
        .expect("CompositeVideoFrameUniforms byte length matches array size")
}

fn canonical_color_grade_bits(mut grade: ColorGradeUniformParams) -> [u32; 12] {
    grade.grain_params[1] = 0.0;
    [
        grade.color_adjust_a[0].to_bits(),
        grade.color_adjust_a[1].to_bits(),
        grade.color_adjust_a[2].to_bits(),
        grade.color_adjust_a[3].to_bits(),
        grade.color_adjust_b[0].to_bits(),
        grade.color_adjust_b[1].to_bits(),
        grade.color_adjust_b[2].to_bits(),
        grade.color_adjust_b[3].to_bits(),
        grade.grain_params[0].to_bits(),
        grade.grain_params[1].to_bits(),
        grade.grain_params[2].to_bits(),
        grade.grain_params[3].to_bits(),
    ]
}

fn f32x2_bits(v: [f32; 2]) -> [u32; 2] {
    [v[0].to_bits(), v[1].to_bits()]
}

fn f32x3_bits(v: [f32; 3]) -> [u32; 3] {
    [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
}

fn f32x4_bits(v: [f32; 4]) -> [u32; 4] {
    [
        v[0].to_bits(),
        v[1].to_bits(),
        v[2].to_bits(),
        v[3].to_bits(),
    ]
}

#[derive(Clone, PartialEq)]
enum BackgroundSourceKey {
    Wallpaper(Option<String>),
    Image(Option<String>),
    Color([u16; 3], u8),
    Gradient {
        from: [u16; 3],
        to: [u16; 3],
        angle: u16,
        noise_intensity_bits: Option<u32>,
        noise_scale_bits: Option<u32>,
    },
    AnimatedGradient(AnimatedGradientConfig),
}

impl BackgroundSourceKey {
    fn from_source(source: &BackgroundSource) -> Option<Self> {
        match source {
            BackgroundSource::Wallpaper { path } => Some(Self::Wallpaper(path.clone())),
            BackgroundSource::Image { path } => Some(Self::Image(path.clone())),
            BackgroundSource::Color { value, alpha } => Some(Self::Color(*value, *alpha)),
            BackgroundSource::Gradient {
                from,
                to,
                angle,
                noise_intensity,
                noise_scale,
                animated,
                animation_speed: _,
            } => {
                if animated.unwrap_or(false) {
                    return None;
                }
                Some(Self::Gradient {
                    from: *from,
                    to: *to,
                    angle: *angle,
                    noise_intensity_bits: noise_intensity.map(f32::to_bits),
                    noise_scale_bits: noise_scale.map(f32::to_bits),
                })
            }
            BackgroundSource::AnimatedGradient { config } => {
                let normalized = config.normalized();
                if normalized.motion_speed != 0.0 {
                    return None;
                }
                Some(Self::AnimatedGradient(normalized))
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FrameChromeKey {
    composite: CompositeUniformsBytes,
    style: FrameStyle,
    theme: FrameTheme,
    url: String,
    title: String,
    raster_size_bits: [u64; 2],
    content_height_bits: u64,
}

impl FrameChromeKey {
    fn from_uniforms(chrome: &FrameChromeUniforms) -> Option<Self> {
        if composite_has_active_grain(&chrome.composite)
            || composite_has_motion_blur(&chrome.composite)
        {
            return None;
        }
        Some(Self {
            composite: canonical_composite_bytes(chrome.composite),
            style: chrome.style,
            theme: chrome.theme,
            url: chrome.url.clone(),
            title: chrome.title.clone(),
            raster_size_bits: [
                chrome.raster_size.x.to_bits(),
                chrome.raster_size.y.to_bits(),
            ],
            content_height_bits: chrome.content_height.to_bits(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct NotchKey {
    composite: CompositeUniformsBytes,
    raster_size_bits: [u64; 2],
    source_crop_bits: [u32; 4],
}

impl NotchKey {
    fn from_uniforms(notch: &NotchUniforms) -> Option<Self> {
        if composite_has_active_grain(&notch.composite)
            || composite_has_motion_blur(&notch.composite)
        {
            return None;
        }
        Some(Self {
            composite: canonical_composite_bytes(notch.composite),
            raster_size_bits: [
                notch.raster_size[0].to_bits(),
                notch.raster_size[1].to_bits(),
            ],
            source_crop_bits: f32x4_bits(notch.source_crop),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CursorKey {
    position_bits: [u64; 2],
    cursor_id: String,
    cursor_size_bits: u32,
    cursor_x_axis_tilt_radians_bits: u32,
    base_rotation_bits: u32,
    cursor_type: CursorType,
    use_svg: bool,
    grade_cursor: bool,
    screen_motion_version: u32,
    dynamic: CursorDynamicState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClickRippleKey {
    position_bits: [u64; 2],
    progress_bits: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ClickRippleStyleKey {
    clip_visibility_bits: u32,
    cursor_size_bits: u32,
    color: [u16; 3],
    strength_bits: u32,
    size_bits: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SceneKey {
    camera_opacity_bits: u64,
    screen_opacity_bits: u64,
    camera_scale_bits: u64,
    scene_mode: std::mem::Discriminant<SceneMode>,
    transition_progress_bits: u64,
    from_mode: std::mem::Discriminant<SceneMode>,
    to_mode: std::mem::Discriminant<SceneMode>,
    camera_only_zoom_bits: u64,
    split_factor_bits: u64,
    floating_factor_bits: u64,
}

impl From<InterpolatedScene> for SceneKey {
    fn from(scene: InterpolatedScene) -> Self {
        Self {
            camera_opacity_bits: scene.camera_opacity.to_bits(),
            screen_opacity_bits: scene.screen_opacity.to_bits(),
            camera_scale_bits: scene.camera_scale.to_bits(),
            scene_mode: std::mem::discriminant(&scene.scene_mode),
            transition_progress_bits: scene.transition_progress.to_bits(),
            from_mode: std::mem::discriminant(&scene.from_mode),
            to_mode: std::mem::discriminant(&scene.to_mode),
            camera_only_zoom_bits: scene.camera_only_zoom.to_bits(),
            split_factor_bits: scene.split_factor.to_bits(),
            floating_factor_bits: scene.floating_factor.to_bits(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TakeoverKey {
    t_bits: u32,
    from_bits: [u32; 4],
    to_bits: [u32; 4],
    overlay_fade_bits: u32,
}

impl From<TakeoverDisplayMorph> for TakeoverKey {
    fn from(morph: TakeoverDisplayMorph) -> Self {
        Self {
            t_bits: morph.t.to_bits(),
            from_bits: f32x4_bits(morph.from),
            to_bits: f32x4_bits(morph.to),
            overlay_fade_bits: morph.overlay_fade.to_bits(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MaskKey {
    track: u32,
    center_bits: [u32; 2],
    size_bits: [u32; 2],
    feather_bits: u32,
    opacity_bits: u32,
    effect_size_bits: u32,
    darkness_bits: u32,
    mode: MaskRenderMode,
    output_size: [u32; 2],
}

impl From<&PreparedMask> for MaskKey {
    fn from(mask: &PreparedMask) -> Self {
        Self {
            track: mask.track,
            center_bits: [mask.center.x.to_bits(), mask.center.y.to_bits()],
            size_bits: [mask.size.x.to_bits(), mask.size.y.to_bits()],
            feather_bits: mask.feather.to_bits(),
            opacity_bits: mask.opacity.to_bits(),
            effect_size_bits: mask.effect_size.to_bits(),
            darkness_bits: mask.darkness.to_bits(),
            mode: mask.mode,
            output_size: [mask.output_size.x, mask.output_size.y],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct StaggerEdgeKey {
    by_word: bool,
    progress_bits: u32,
}

impl From<StaggerEdge> for StaggerEdgeKey {
    fn from(edge: StaggerEdge) -> Self {
        Self {
            by_word: edge.by_word,
            progress_bits: edge.progress.to_bits(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct TextKey {
    track: u32,
    content: String,
    bounds_bits: [u32; 4],
    color_bits: [u32; 4],
    background_color_bits: Option<[u32; 4]>,
    font_family: String,
    font_size_bits: u32,
    font_weight_bits: u32,
    italic: bool,
    opacity_bits: u32,
    align: TextAlign,
    letter_spacing_bits: u32,
    line_height_bits: u32,
    shadow_bits: u32,
    offset_bits: [u32; 2],
    scale_bits: u32,
    stroke_bits: Option<(u32, [u32; 4])>,
    glow_bits: u32,
    gradient_color_bits: Option<[u32; 4]>,
    background_style: TextBackgroundStyle,
    wipe_bits: u32,
    stagger_in: Option<StaggerEdgeKey>,
    stagger_out: Option<StaggerEdgeKey>,
}

impl From<&PreparedText> for TextKey {
    fn from(text: &PreparedText) -> Self {
        Self {
            track: text.track,
            content: text.content.clone(),
            bounds_bits: f32x4_bits(text.bounds),
            color_bits: f32x4_bits(text.color),
            background_color_bits: text.background_color.map(f32x4_bits),
            font_family: text.font_family.clone(),
            font_size_bits: text.font_size.to_bits(),
            font_weight_bits: text.font_weight.to_bits(),
            italic: text.italic,
            opacity_bits: text.opacity.to_bits(),
            align: text.align,
            letter_spacing_bits: text.letter_spacing.to_bits(),
            line_height_bits: text.line_height.to_bits(),
            shadow_bits: text.shadow.to_bits(),
            offset_bits: f32x2_bits(text.offset),
            scale_bits: text.scale.to_bits(),
            stroke_bits: text
                .stroke
                .map(|(width, color)| (width.to_bits(), f32x4_bits(color))),
            glow_bits: text.glow.to_bits(),
            gradient_color_bits: text.gradient_color.map(f32x4_bits),
            background_style: text.background_style,
            wipe_bits: text.wipe.to_bits(),
            stagger_in: text.stagger_in.map(Into::into),
            stagger_out: text.stagger_out.map(Into::into),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ShapeKey {
    track: u32,
    kind: ShapeKind,
    from_bits: [u32; 2],
    to_bits: [u32; 2],
    stroke_width_bits: u32,
    stroke_color_bits: [u32; 3],
    fill_bits: Option<[u32; 4]>,
    corner_radius_bits: u32,
    arrow_head: ShapeArrowHead,
    shadow_bits: u32,
    alpha_bits: u32,
    draw_bits: u32,
    unit_bits: u32,
    number: u32,
}

impl From<&PreparedShape> for ShapeKey {
    fn from(shape: &PreparedShape) -> Self {
        Self {
            track: shape.track,
            kind: shape.kind,
            from_bits: f32x2_bits(shape.from),
            to_bits: f32x2_bits(shape.to),
            stroke_width_bits: shape.stroke_width.to_bits(),
            stroke_color_bits: f32x3_bits(shape.stroke_color),
            fill_bits: shape.fill.map(f32x4_bits),
            corner_radius_bits: shape.corner_radius.to_bits(),
            arrow_head: shape.arrow_head,
            shadow_bits: shape.shadow.to_bits(),
            alpha_bits: shape.alpha.to_bits(),
            draw_bits: shape.draw.to_bits(),
            unit_bits: shape.unit.to_bits(),
            number: shape.number,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Camera3DPoseKey {
    tilt_x: u64,
    tilt_y: u64,
    roll: u64,
    rotate_x: u64,
    rotate_y: u64,
    fov: u64,
    zoom: u64,
    pan_x: u64,
    pan_y: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Camera3DBlurKey {
    mode: Camera3DBlurMode,
    strength: u64,
    falloff: u64,
    focus_x: u64,
    focus_y: u64,
    focus_size: u64,
    angle: u64,
    dir_position: u64,
    bokeh: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Camera3DKey {
    pose: Option<Camera3DPoseKey>,
    blur: Option<Camera3DBlurKey>,
    activity: u64,
}

impl From<Camera3DFrame> for Camera3DKey {
    fn from(frame: Camera3DFrame) -> Self {
        Self {
            pose: frame.pose.map(|p| Camera3DPoseKey {
                tilt_x: p.tilt_x.to_bits(),
                tilt_y: p.tilt_y.to_bits(),
                roll: p.roll.to_bits(),
                rotate_x: p.rotate_x.to_bits(),
                rotate_y: p.rotate_y.to_bits(),
                fov: p.fov.to_bits(),
                zoom: p.zoom.to_bits(),
                pan_x: p.pan_x.to_bits(),
                pan_y: p.pan_y.to_bits(),
            }),
            blur: frame.blur.map(|b: Camera3DBlurFrame| Camera3DBlurKey {
                mode: b.mode,
                strength: b.strength.to_bits(),
                falloff: b.falloff.to_bits(),
                focus_x: b.focus_x.to_bits(),
                focus_y: b.focus_y.to_bits(),
                focus_size: b.focus_size.to_bits(),
                angle: b.angle.to_bits(),
                dir_position: b.dir_position.to_bits(),
                bokeh: b.bokeh,
            }),
            activity: frame.activity.to_bits(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Camera3DZoomKey {
    content_uv_bits: [u64; 2],
    amount_bits: u64,
}

impl From<Camera3DScreenZoom> for Camera3DZoomKey {
    fn from(zoom: Camera3DScreenZoom) -> Self {
        Self {
            content_uv_bits: [zoom.content_uv.x.to_bits(), zoom.content_uv.y.to_bits()],
            amount_bits: zoom.amount.to_bits(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ScreenEnhanceKey {
    deband_threshold_bits: u32,
    deband_iterations: u32,
    upscale_strength_bits: u32,
    detail_downscale: bool,
}

impl From<ScreenEnhanceFrame> for ScreenEnhanceKey {
    fn from(enhance: ScreenEnhanceFrame) -> Self {
        Self {
            deband_threshold_bits: enhance.deband_threshold.to_bits(),
            deband_iterations: enhance.deband_iterations,
            upscale_strength_bits: enhance.upscale_strength.to_bits(),
            detail_downscale: enhance.detail_downscale,
        }
    }
}

pub(crate) struct FrameRenderKey {
    render_display: bool,
    timeline_tail: bool,
    black_background: bool,
    output_size: (u32, u32),
    frame_rate: u32,
    display_placeholder: bool,
    screen_frame: Option<DecodedFrameStorageIdentity>,
    camera_is_picture: bool,
    camera_picture: Option<DecodedFrameStorageIdentity>,
    segment_has_camera: bool,
    camera_frame: Option<DecodedFrameStorageIdentity>,
    display: CompositeUniformsBytes,
    camera: Option<CompositeUniformsBytes>,
    camera_only: Option<CompositeUniformsBytes>,
    frame_chrome: Option<FrameChromeKey>,
    notch: Option<NotchKey>,
    screen_color_grade: [u32; 12],
    background_source: Option<BackgroundSourceKey>,
    background_blur_bits: u64,
    cursor: Option<CursorKey>,
    click_ripples: Vec<ClickRippleKey>,
    click_ripple_style: Option<ClickRippleStyleKey>,
    scene: SceneKey,
    takeover: Option<TakeoverKey>,
    masks: Vec<MaskKey>,
    texts: Vec<TextKey>,
    shapes: Vec<ShapeKey>,
    visible_images: Vec<VisibleImageKey>,
    camera3d: Option<Camera3DKey>,
    camera3d_zoom: Option<Camera3DZoomKey>,
    screen_enhance: ScreenEnhanceKey,
    quality: RenderQuality,
    overlay_order: Option<Vec<OverlayTrack>>,
}

fn opt_storage_matches(
    a: Option<&DecodedFrameStorageIdentity>,
    b: Option<&DecodedFrameStorageIdentity>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.matches(b),
        (None, None) => true,
        _ => false,
    }
}

impl FrameRenderKey {
    pub(crate) fn build(
        constants: &RenderVideoConstants,
        segment_frames: &DecodedSegmentFrames,
        uniforms: &ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
    ) -> Option<Box<Self>> {
        let effective_render_display = render_display && !uniforms.timeline_tail;
        if effective_render_display
            && segment_frames.screen_frame.is_none()
            && !segment_frames.display_placeholder
        {
            return None;
        }
        if uniforms.camera_background_effect_mode().is_some() {
            return None;
        }
        if !uniforms.audio_visualizer.is_empty() {
            return None;
        }
        if color_grade_has_active_grain(&uniforms.screen_color_grade)
            || composite_has_active_grain(&uniforms.display)
            || composite_has_motion_blur(&uniforms.display)
        {
            return None;
        }
        if has_active_caption(
            &uniforms.project,
            uniforms.frame_number,
            uniforms.frame_rate,
        ) || has_active_keyboard(
            &uniforms.project,
            uniforms.frame_number,
            uniforms.frame_rate,
        ) {
            return None;
        }

        let background_source = if uniforms.black_background {
            None
        } else {
            Some(BackgroundSourceKey::from_source(
                &uniforms.project.background.source,
            )?)
        };

        let camera_picture_frame = if uniforms.camera_is_picture {
            constants.camera_picture(&uniforms.project)
        } else {
            None
        };
        let has_camera = segment_frames.segment_has_camera || camera_picture_frame.is_some();

        let camera = if effective_render_display && has_camera {
            match uniforms.camera {
                Some(cam) => {
                    if composite_has_active_grain(&cam) || composite_has_motion_blur(&cam) {
                        return None;
                    }
                    Some(canonical_composite_bytes(cam))
                }
                None => None,
            }
        } else {
            None
        };

        let camera_only = if effective_render_display && has_camera {
            match uniforms.camera_only {
                Some(cam) => {
                    if composite_has_active_grain(&cam) || composite_has_motion_blur(&cam) {
                        return None;
                    }
                    Some(canonical_composite_bytes(cam))
                }
                None => None,
            }
        } else {
            None
        };

        let frame_chrome = if effective_render_display {
            match uniforms.frame_chrome.as_ref() {
                Some(chrome) => Some(FrameChromeKey::from_uniforms(chrome)?),
                None => None,
            }
        } else {
            None
        };

        let notch = if effective_render_display {
            match uniforms.notch.as_ref() {
                Some(notch) => Some(NotchKey::from_uniforms(notch)?),
                None => None,
            }
        } else {
            None
        };

        let cursor_key = match CursorLayer::dynamic_state(segment_frames, cursor, uniforms) {
            Some(dynamic) => {
                if dynamic.blur_active {
                    return None;
                }
                let interpolated = uniforms.interpolated_cursor.as_ref()?;
                Some(CursorKey {
                    position_bits: [
                        interpolated.position.coord.x.to_bits(),
                        interpolated.position.coord.y.to_bits(),
                    ],
                    cursor_id: interpolated.cursor_id.clone(),
                    cursor_size_bits: uniforms.cursor_size.to_bits(),
                    cursor_x_axis_tilt_radians_bits: uniforms.cursor_x_axis_tilt_radians.to_bits(),
                    base_rotation_bits: uniforms.project.cursor.base_rotation.to_bits(),
                    cursor_type: uniforms.project.cursor.cursor_type().clone(),
                    use_svg: uniforms.project.cursor.use_svg,
                    grade_cursor: uniforms.project.color_correction.grade_cursor,
                    screen_motion_version: uniforms.project.screen_motion_version,
                    dynamic,
                })
            }
            None => None,
        };

        let clip_visibility = uniforms.cursor_clip_visibility.clamp(0.0, 1.0);
        let (click_ripples, click_ripple_style) =
            if !uniforms.click_ripples.is_empty() && clip_visibility > f32::EPSILON {
                let ripple = &uniforms.project.cursor.ripple;
                let ripples = uniforms
                    .click_ripples
                    .iter()
                    .take(layers::MAX_CLICK_RIPPLES)
                    .map(|r| ClickRippleKey {
                        position_bits: [r.position.coord.x.to_bits(), r.position.coord.y.to_bits()],
                        progress_bits: r.progress.to_bits(),
                    })
                    .collect();
                let style = ClickRippleStyleKey {
                    clip_visibility_bits: clip_visibility.to_bits(),
                    cursor_size_bits: uniforms.cursor_size.to_bits(),
                    color: ripple.color,
                    strength_bits: ripple.strength_clamped().to_bits(),
                    size_bits: ripple.size_clamped().to_bits(),
                };
                (ripples, Some(style))
            } else {
                (Vec::new(), None)
            };

        let visible_images = if render_display {
            visible_image_keys(
                &uniforms.project,
                uniforms.frame_number,
                uniforms.frame_rate,
                uniforms.output_size,
            )
        } else {
            Vec::new()
        };

        let camera_frame = if camera_picture_frame.is_none()
            && segment_frames.segment_has_camera
            && constants.options.camera_size.is_some()
        {
            segment_frames
                .camera_frame
                .as_ref()
                .map(DecodedFrame::storage_identity)
        } else {
            None
        };

        let overlay_order = uniforms
            .project
            .has_overlay_order()
            .then(|| uniforms.project.overlay_tracks());

        Some(Box::new(Self {
            render_display,
            timeline_tail: uniforms.timeline_tail,
            black_background: uniforms.black_background,
            output_size: uniforms.output_size,
            frame_rate: uniforms.frame_rate,
            display_placeholder: segment_frames.display_placeholder,
            screen_frame: effective_render_display
                .then(|| {
                    segment_frames
                        .screen_frame
                        .as_ref()
                        .map(DecodedFrame::storage_identity)
                })
                .flatten(),
            camera_is_picture: uniforms.camera_is_picture,
            camera_picture: camera_picture_frame
                .as_ref()
                .map(DecodedFrame::storage_identity),
            segment_has_camera: segment_frames.segment_has_camera,
            camera_frame,
            display: canonical_composite_bytes(uniforms.display),
            camera,
            camera_only,
            frame_chrome,
            notch,
            screen_color_grade: canonical_color_grade_bits(uniforms.screen_color_grade),
            background_source,
            background_blur_bits: uniforms.project.background.blur.to_bits(),
            cursor: cursor_key,
            click_ripples,
            click_ripple_style,
            scene: uniforms.scene.into(),
            takeover: uniforms.takeover.map(Into::into),
            masks: uniforms.masks.iter().map(Into::into).collect(),
            texts: uniforms.texts.iter().map(Into::into).collect(),
            shapes: uniforms.shapes.iter().map(Into::into).collect(),
            visible_images,
            camera3d: uniforms.camera3d.map(Into::into),
            camera3d_zoom: uniforms.camera3d_zoom.map(Into::into),
            screen_enhance: uniforms.screen_enhance.into(),
            quality: uniforms.quality,
            overlay_order,
        }))
    }

    pub(crate) fn uploaded_frames_match(&self, layers: &crate::RendererLayers) -> bool {
        // DisplayLayer/CameraLayer may suppress an upload via their legacy
        // recording_time tolerance across a clip cut; only allow skipping next
        // frame if the GPU textures actually hold this key's backing storage.
        if self.render_display && !self.timeline_tail {
            if let Some(expected_screen) = &self.screen_frame
                && !layers
                    .display
                    .last_frame_storage()
                    .is_some_and(|actual| actual.matches(expected_screen))
            {
                return false;
            }
            let expected_camera = self.camera_picture.as_ref().or(self.camera_frame.as_ref());
            if self.camera.is_some()
                && let Some(expected_camera) = expected_camera
                && !layers
                    .camera
                    .last_frame_storage()
                    .is_some_and(|actual| actual.matches(expected_camera))
            {
                return false;
            }
            if self.camera_only.is_some()
                && let Some(expected_camera) = expected_camera
                && !layers
                    .camera_only
                    .last_frame_storage()
                    .is_some_and(|actual| actual.matches(expected_camera))
            {
                return false;
            }
        }
        true
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.render_display == other.render_display
            && self.timeline_tail == other.timeline_tail
            && self.black_background == other.black_background
            && self.output_size == other.output_size
            && self.frame_rate == other.frame_rate
            && self.display_placeholder == other.display_placeholder
            && opt_storage_matches(self.screen_frame.as_ref(), other.screen_frame.as_ref())
            && self.camera_is_picture == other.camera_is_picture
            && opt_storage_matches(self.camera_picture.as_ref(), other.camera_picture.as_ref())
            && self.segment_has_camera == other.segment_has_camera
            && opt_storage_matches(self.camera_frame.as_ref(), other.camera_frame.as_ref())
            && self.display == other.display
            && self.camera == other.camera
            && self.camera_only == other.camera_only
            && self.frame_chrome == other.frame_chrome
            && self.notch == other.notch
            && self.screen_color_grade == other.screen_color_grade
            && self.background_source == other.background_source
            && self.background_blur_bits == other.background_blur_bits
            && self.cursor == other.cursor
            && self.click_ripples == other.click_ripples
            && self.click_ripple_style == other.click_ripple_style
            && self.scene == other.scene
            && self.takeover == other.takeover
            && self.masks == other.masks
            && self.texts == other.texts
            && self.shapes == other.shapes
            && self.visible_images == other.visible_images
            && self.camera3d == other.camera3d
            && self.camera3d_zoom == other.camera3d_zoom
            && self.screen_enhance == other.screen_enhance
            && self.quality == other.quality
            && self.overlay_order == other.overlay_order
    }
}

#[cfg(test)]
mod field_coverage_tests {
    use super::*;

    // Exhaustive destructuring ensures any new field added to ProjectUniforms or
    // DecodedSegmentFrames causes a compile error here until FrameRenderKey is audited.
    #[allow(dead_code)]
    fn assert_all_fields_audited(u: ProjectUniforms, f: DecodedSegmentFrames) {
        let ProjectUniforms {
            timeline_tail: _,
            black_background: _,
            output_size: _,
            cursor_size: _,
            cursor_x_axis_tilt_radians: _,
            frame_rate: _,
            frame_number: _,
            recording_time: _,
            display: _,
            camera: _,
            camera_only: _,
            camera_is_picture: _,
            frame_chrome: _,
            notch: _,
            screen_color_grade: _,
            display_outer_bounds: _,
            interpolated_cursor: _,
            prev_cursor: _,
            cursor_clip_visibility: _,
            click_ripples: _,
            cursor_event_order: _,
            project: _,
            zoom: _,
            scene: _,
            split: _,
            takeover: _,
            resolution_base: _,
            display_motion: _,
            motion_blur_amount: _,
            masks: _,
            texts: _,
            shapes: _,
            audio_visualizer: _,
            camera3d: _,
            camera3d_zoom: _,
            screen_enhance: _,
            quality: _,
        } = u;

        let DecodedSegmentFrames {
            screen_size: _,
            screen_frame: _,
            camera_frame: _,
            segment_time: _,
            recording_time: _,
            segment_has_camera: _,
            display_placeholder: _,
        } = f;
    }
}

#[cfg(test)]
mod bit_exact_tests {
    use std::sync::{Arc, Mutex};

    use cap_project::{
        AnimatedGradientConfig, BackgroundSource, CaptionSettings, CaptionTrackSegment,
        CaptionWord, CaptionsData, CursorClickEvent, CursorEvents, CursorMoveEvent, ImageSegment,
        KeyboardData, KeyboardSettings, ProjectConfiguration, RecordingMeta, XY,
    };
    use tokio::sync::mpsc;

    use crate::{
        AudioLevels, BackgroundTextureCache, DecodedFrame, FrameSelection, FrameSkipStats,
        Nv12RenderedFrame, ProjectRecordingsMeta, ProjectStyleCache, RecordingSegmentDecoders,
        RenderOptions, RenderSegment, RenderVideoConstants, RenderedFrame,
        create_wgpu_instance_sync,
        decoder::{AsyncVideoDecoderHandle, VideoDecoderMessage},
        render_video_to_channel_nv12_with_skip, render_video_to_channel_with_skip,
    };

    const SIZE: u32 = 160;
    const HEIGHT: u32 = 90;
    const FPS: u32 = 60;

    static GPU_LOCK: Mutex<()> = Mutex::new(());

    async fn test_constants(
        software_path: bool,
        with_camera: bool,
        audio_levels: Option<AudioLevels>,
    ) -> Option<RenderVideoConstants> {
        let instance = create_wgpu_instance_sync();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .ok()?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("wgpu device");
        let recording_meta: RecordingMeta = if audio_levels.is_some() {
            serde_json::from_value(serde_json::json!({
                "pretty_name": "frame-skip-audio-viz",
                "audio_only": true,
                "segments": [{
                    "display": { "path": "display.mp4", "fps": FPS },
                    "audio_only": true
                }]
            }))
            .expect("audio-only recording metadata")
        } else {
            serde_json::from_value(serde_json::json!({
                "pretty_name": "frame-skip-test",
                "display": { "path": "display.mp4", "fps": FPS },
                "camera": if with_camera { serde_json::json!({ "path": "camera.mp4", "fps": FPS }) } else { serde_json::Value::Null },
                "audio": null,
                "cursor": null
            }))
            .expect("recording metadata")
        };
        let is_sw = adapter.get_info().device_type == wgpu::DeviceType::Cpu || software_path;
        let mut meta = recording_meta.studio_meta().expect("studio meta").clone();
        if audio_levels.is_some()
            && let cap_project::StudioRecordingMeta::MultipleSegments { inner } = &mut meta
        {
            inner.audio_only = true;
        }
        assert_eq!(meta.is_audio_only(), audio_levels.is_some());
        Some(RenderVideoConstants {
            adapter_name: adapter.get_info().name,
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options: RenderOptions {
                screen_size: XY::new(SIZE, HEIGHT),
                camera_size: with_camera.then_some(XY::new(SIZE, HEIGHT)),
                preserve_screen_alpha: false,
            },
            meta,
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            camera_picture: Default::default(),
            audio_levels: std::sync::RwLock::new(audio_levels.map(Arc::new)),
            background_textures: Arc::new(BackgroundTextureCache::default()),
            is_software_adapter: is_sw,
        })
    }

    fn pattern_frame(tag: u8, width: u32, height: u32) -> DecodedFrame {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.push(((x * 3 + u32::from(tag) * 29) & 0xff) as u8);
                rgba.push(((y * 5 + u32::from(tag) * 43) & 0xff) as u8);
                rgba.push((((x ^ y) + u32::from(tag) * 61) & 0xff) as u8);
                rgba.push(255);
            }
        }
        DecodedFrame::new(rgba, width, height)
    }

    fn repeating_decoder(
        frames_by_index: Arc<Vec<DecodedFrame>>,
        width: u32,
        height: u32,
    ) -> AsyncVideoDecoderHandle {
        let (sender, receiver) = std::sync::mpsc::channel::<VideoDecoderMessage>();
        std::thread::spawn(move || {
            while let Ok(VideoDecoderMessage::GetFrame(time, _, reply)) = receiver.recv() {
                let idx = ((time * FPS as f32).round().max(0.0) as usize)
                    .min(frames_by_index.len().saturating_sub(1));
                let frame = frames_by_index[idx]
                    .clone()
                    .with_presentation_secs(f64::from(time));
                let _ = reply.send(frame);
            }
        });
        AsyncVideoDecoderHandle::for_test(sender, width, height)
    }

    fn extract_nv12_bytes(frame: &Nv12RenderedFrame) -> Vec<u8> {
        let width = frame.width as usize;
        let height = frame.height as usize;
        #[cfg(target_os = "macos")]
        if let Some(surface) = &frame.surface {
            return surface
                .with_locked_planes(|y_plane, y_stride, uv_plane, uv_stride| {
                    let mut out = Vec::with_capacity(width * height * 3 / 2);
                    for row in 0..height {
                        out.extend_from_slice(&y_plane[row * y_stride..row * y_stride + width]);
                    }
                    for row in 0..(height / 2) {
                        out.extend_from_slice(&uv_plane[row * uv_stride..row * uv_stride + width]);
                    }
                    out
                })
                .expect("lock NV12 surface");
        }
        let y_stride = frame.y_stride as usize;
        let y_plane_size = y_stride * height;
        let mut out = Vec::with_capacity(width * height * 3 / 2);
        for row in 0..height {
            out.extend_from_slice(&frame.data[row * y_stride..row * y_stride + width]);
        }
        for row in 0..(height / 2) {
            let start = y_plane_size + row * width;
            out.extend_from_slice(&frame.data[start..start + width]);
        }
        out
    }

    fn extract_rgba_bytes(frame: &RenderedFrame) -> Vec<u8> {
        let row_bytes = (frame.width * 4) as usize;
        let stride = frame.padded_bytes_per_row as usize;
        let mut out = Vec::with_capacity(row_bytes * frame.height as usize);
        for row in 0..frame.height as usize {
            out.extend_from_slice(&frame.data[row * stride..row * stride + row_bytes]);
        }
        out
    }

    fn base_project(frame_count: u32) -> ProjectConfiguration {
        let mut project = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{
                        "recordingSegment": 0,
                        "timescale": 1.0,
                        "start": 0.0,
                        "end": frame_count as f64 / FPS as f64
                    }],
                    "zoomSegments": []
                }))
                .expect("timeline"),
            ),
            ..Default::default()
        };
        project.camera.hide = true;
        project
    }

    #[derive(Clone)]
    struct TestSegmentSpec {
        screen: Arc<Vec<DecodedFrame>>,
        camera: Option<Arc<Vec<DecodedFrame>>>,
        cursor: Arc<CursorEvents>,
        display_placeholder: bool,
    }

    fn make_segments(specs: &[TestSegmentSpec]) -> Vec<RenderSegment> {
        specs
            .iter()
            .map(|spec| RenderSegment {
                cursor: Arc::clone(&spec.cursor),
                hover_changes: Arc::default(),
                keyboard: Arc::new(Default::default()),
                decoders: RecordingSegmentDecoders {
                    screen: repeating_decoder(Arc::clone(&spec.screen), SIZE, HEIGHT),
                    display_placeholder: spec.display_placeholder,
                    camera: spec
                        .camera
                        .as_ref()
                        .map(|cam| repeating_decoder(Arc::clone(cam), SIZE, HEIGHT)),
                    source_video: None,
                    segment_offset: 0.0,
                    transition_readers: None,
                },
                render_display: true,
            })
            .collect()
    }

    struct CapturedFrame {
        frame_number: u32,
        target_time_ns: u64,
        width: u32,
        height: u32,
        bytes: Vec<u8>,
        backing_addr: usize,
    }

    struct ComparisonOutcome {
        nv12_stats: FrameSkipStats,
        rgba_stats: FrameSkipStats,
        nv12_frames: Vec<CapturedFrame>,
        rgba_frames: Vec<CapturedFrame>,
    }

    fn nv12_backing_addr(frame: &Nv12RenderedFrame) -> usize {
        #[cfg(target_os = "macos")]
        if let Some(surface) = &frame.surface {
            return surface.as_pixel_buffer_ptr() as usize;
        }
        frame.data.as_ptr() as usize
    }

    fn run_bit_exact_comparison(
        project: ProjectConfiguration,
        specs: Vec<TestSegmentSpec>,
        software_nv12: bool,
        audio_levels: Option<AudioLevels>,
    ) -> ComparisonOutcome {
        let _guard = GPU_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let with_camera = specs.iter().any(|s| s.camera.is_some());
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime")
                    .block_on(async move {
                        let constants = test_constants(software_nv12, with_camera, audio_levels)
                            .await
                            .expect("wgpu adapter");
                        let recordings = ProjectRecordingsMeta { segments: vec![] };

                        let run_nv12 = |skip: bool| {
                            let constants = &constants;
                            let project = &project;
                            let specs = &specs;
                            let recordings = &recordings;
                            async move {
                                let (tx, mut rx) = mpsc::channel(8);
                                let render = render_video_to_channel_nv12_with_skip(
                                    constants,
                                    project,
                                    tx,
                                    &constants.recording_meta,
                                    &constants.meta,
                                    make_segments(specs),
                                    FPS,
                                    XY::new(SIZE, HEIGHT),
                                    recordings,
                                    None,
                                    None,
                                    None,
                                    skip,
                                );
                                let collect = async {
                                    let mut out = Vec::new();
                                    while let Some((frame, _)) = rx.recv().await {
                                        let captured = CapturedFrame {
                                            frame_number: frame.frame_number,
                                            target_time_ns: frame.target_time_ns,
                                            width: frame.width,
                                            height: frame.height,
                                            bytes: extract_nv12_bytes(&frame),
                                            backing_addr: nv12_backing_addr(&frame),
                                        };
                                        out.push(captured);
                                    }
                                    out
                                };
                                let (stats, frames) = tokio::join!(render, collect);
                                (stats.expect("nv12 render"), frames)
                            }
                        };

                        let run_rgba = |skip: bool| {
                            let constants = &constants;
                            let project = &project;
                            let specs = &specs;
                            let recordings = &recordings;
                            async move {
                                let (tx, mut rx) = mpsc::channel(8);
                                let render = render_video_to_channel_with_skip(
                                    constants,
                                    project,
                                    tx,
                                    &constants.recording_meta,
                                    &constants.meta,
                                    make_segments(specs),
                                    FPS,
                                    XY::new(SIZE, HEIGHT),
                                    recordings,
                                    FrameSelection::Export(None),
                                    false,
                                    skip,
                                );
                                let collect = async {
                                    let mut out = Vec::new();
                                    while let Some((frame, _)) = rx.recv().await {
                                        let captured = CapturedFrame {
                                            frame_number: frame.frame_number,
                                            target_time_ns: frame.target_time_ns,
                                            width: frame.width,
                                            height: frame.height,
                                            bytes: extract_rgba_bytes(&frame),
                                            backing_addr: frame.data.as_ptr() as usize,
                                        };
                                        out.push(captured);
                                    }
                                    out
                                };
                                let (stats, frames) = tokio::join!(render, collect);
                                (stats.expect("rgba render"), frames)
                            }
                        };

                        let assert_frame_bytes_equal =
                            |label: &str,
                             i: usize,
                             off: &CapturedFrame,
                             on: &CapturedFrame,
                             prev_on: Option<&CapturedFrame>,
                             stats: FrameSkipStats| {
                                if on.bytes == off.bytes {
                                    return;
                                }
                                let mut diff_count = 0usize;
                                let mut first_diff = None;
                                let mut max_abs_diff = 0u8;
                                for (idx, (&a, &b)) in
                                    on.bytes.iter().zip(off.bytes.iter()).enumerate()
                                {
                                    if a != b {
                                        diff_count += 1;
                                        let delta = a.abs_diff(b);
                                        if delta > max_abs_diff {
                                            max_abs_diff = delta;
                                        }
                                        if first_diff.is_none() {
                                            first_diff = Some((idx, a, b));
                                        }
                                    }
                                }
                                let same_as_prev =
                                    prev_on.is_some_and(|p| p.backing_addr == on.backing_addr);
                                let bytes_equal_prev =
                                    prev_on.is_some_and(|p| p.bytes == on.bytes);
                                panic!(
                                    "{label} pixel mismatch at frame {i} (adapter={}, sw={}, stats={stats:?}, same_as_prev={same_as_prev}, bytes_equal_prev={bytes_equal_prev}, len={}/{}, diff_count={diff_count}, max_abs_diff={max_abs_diff}, first_diff={first_diff:?})",
                                    constants.adapter_name,
                                    constants.is_software_adapter,
                                    on.bytes.len(),
                                    off.bytes.len(),
                                );
                            };

                        let (nv12_off_stats, nv12_off) = run_nv12(false).await;
                        let (nv12_on_stats, nv12_on) = run_nv12(true).await;
                        assert_eq!(nv12_off_stats.skipped_frames, 0);
                        assert_eq!(nv12_on.len(), nv12_off.len(), "NV12 frame count mismatch");
                        let mut nv12_baseline_recheck: Option<Vec<CapturedFrame>> = None;
                        for (i, (off, on)) in nv12_off.iter().zip(&nv12_on).enumerate() {
                            assert_eq!(on.frame_number, off.frame_number, "NV12 frame_number {i}");
                            assert_eq!(
                                on.target_time_ns, off.target_time_ns,
                                "NV12 target_time_ns {i}"
                            );
                            assert_eq!((on.width, on.height), (off.width, off.height));
                            let prev_on = i.checked_sub(1).map(|p| &nv12_on[p]);
                            let same_as_prev =
                                prev_on.is_some_and(|p| p.backing_addr == on.backing_addr);
                            if on.bytes != off.bytes
                                && constants.is_software_adapter
                                && !same_as_prev
                            {
                                let recheck = match &nv12_baseline_recheck {
                                    Some(frames) => frames,
                                    None => {
                                        let (_, frames) = run_nv12(false).await;
                                        nv12_baseline_recheck.insert(frames)
                                    }
                                };
                                let off2 = &recheck[i];
                                // Software rasterizers (e.g. Windows DX12 WARP with glyphon) can
                                // vary on isolated non-skipped pixels across identical baseline
                                // runs; only excuse bytes where two skip=false baselines already
                                // disagree, and still require exact match on every other byte.
                                if off2.bytes != off.bytes
                                    && on
                                        .bytes
                                        .iter()
                                        .zip(off.bytes.iter().zip(off2.bytes.iter()))
                                        .all(|(&a, (&b1, &b2))| a == b1 || a == b2 || b1 != b2)
                                {
                                    continue;
                                }
                            }
                            assert_frame_bytes_equal("NV12", i, off, on, prev_on, nv12_on_stats);
                        }

                        let (rgba_off_stats, rgba_off) = run_rgba(false).await;
                        let (rgba_on_stats, rgba_on) = run_rgba(true).await;
                        assert_eq!(rgba_off_stats.skipped_frames, 0);
                        assert_eq!(rgba_on.len(), rgba_off.len(), "RGBA frame count mismatch");
                        let mut rgba_baseline_recheck: Option<Vec<CapturedFrame>> = None;
                        for (i, (off, on)) in rgba_off.iter().zip(&rgba_on).enumerate() {
                            assert_eq!(on.frame_number, off.frame_number, "RGBA frame_number {i}");
                            assert_eq!(
                                on.target_time_ns, off.target_time_ns,
                                "RGBA target_time_ns {i}"
                            );
                            assert_eq!((on.width, on.height), (off.width, off.height));
                            let prev_on = i.checked_sub(1).map(|p| &rgba_on[p]);
                            let same_as_prev =
                                prev_on.is_some_and(|p| p.backing_addr == on.backing_addr);
                            if on.bytes != off.bytes
                                && constants.is_software_adapter
                                && !same_as_prev
                            {
                                let recheck = match &rgba_baseline_recheck {
                                    Some(frames) => frames,
                                    None => {
                                        let (_, frames) = run_rgba(false).await;
                                        rgba_baseline_recheck.insert(frames)
                                    }
                                };
                                let off2 = &recheck[i];
                                if off2.bytes != off.bytes
                                    && on
                                        .bytes
                                        .iter()
                                        .zip(off.bytes.iter().zip(off2.bytes.iter()))
                                        .all(|(&a, (&b1, &b2))| a == b1 || a == b2 || b1 != b2)
                                {
                                    continue;
                                }
                            }
                            assert_frame_bytes_equal("RGBA", i, off, on, prev_on, rgba_on_stats);
                        }

                        ComparisonOutcome {
                            nv12_stats: nv12_on_stats,
                            rgba_stats: rgba_on_stats,
                            nv12_frames: nv12_on,
                            rgba_frames: rgba_on,
                        }
                    })
            })
            .expect("test thread")
            .join()
            .expect("test thread panicked")
    }

    #[test]
    fn static_hold_and_vfr_30_to_60_bit_exact() {
        let a = pattern_frame(1, SIZE, HEIGHT);
        let b = pattern_frame(2, SIZE, HEIGHT);
        let c = pattern_frame(3, SIZE, HEIGHT);
        let d = pattern_frame(4, SIZE, HEIGHT);

        let mut sequence = vec![
            a.clone(),
            a.clone(),
            b.clone(),
            b.clone(),
            c.clone(),
            c.clone(),
        ];
        for _ in 0..40 {
            sequence.push(d.clone());
        }
        let total = sequence.len() as u32;
        let project = base_project(total);
        let spec = vec![TestSegmentSpec {
            screen: Arc::new(sequence),
            camera: None,
            cursor: Arc::new(CursorEvents::default()),
            display_placeholder: false,
        }];

        for software_nv12 in [false, true] {
            let outcome =
                run_bit_exact_comparison(project.clone(), spec.clone(), software_nv12, None);
            assert_eq!(outcome.nv12_stats.total_frames, total);
            assert_eq!(outcome.nv12_stats.rendered_frames, 4);
            assert_eq!(outcome.nv12_stats.skipped_frames, total - 4);
            assert_eq!(outcome.rgba_stats.rendered_frames, 4);
            assert_eq!(outcome.rgba_stats.skipped_frames, total - 4);

            assert_eq!(
                outcome.rgba_frames[0].backing_addr,
                outcome.rgba_frames[1].backing_addr
            );
            assert_eq!(
                outcome.rgba_frames[6].backing_addr,
                outcome.rgba_frames[45].backing_addr
            );
            assert_eq!(
                outcome.nv12_frames[0].backing_addr,
                outcome.nv12_frames[1].backing_addr
            );
            assert_eq!(
                outcome.nv12_frames[6].backing_addr,
                outcome.nv12_frames[45].backing_addr
            );
        }
    }

    #[test]
    fn cursor_motion_click_shrink_ripples_and_idle_fade_bit_exact() {
        let frame = pattern_frame(7, SIZE, HEIGHT);
        let total = 60u32;
        let sequence = vec![frame; total as usize];

        let mut project = base_project(total);
        project.cursor.hide = false;
        project.cursor.raw = true;
        project.cursor.hide_when_idle = true;
        project.cursor.hide_when_idle_delay = 0.5;
        project.cursor.ripple.enabled = true;
        project.cursor.ripple.duration = 0.25;
        project
            .cursor
            .set_cursor_type(cap_project::CursorType::Circle);

        let cursor = CursorEvents {
            moves: vec![
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 0.0,
                    x: 0.2,
                    y: 0.3,
                },
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 50.0,
                    x: 0.5,
                    y: 0.5,
                },
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 100.0,
                    x: 0.5,
                    y: 0.5,
                },
            ],
            clicks: vec![
                CursorClickEvent {
                    active_modifiers: vec![],
                    cursor_num: 0,
                    cursor_id: "0".to_string(),
                    time_ms: 120.0,
                    down: true,
                },
                CursorClickEvent {
                    active_modifiers: vec![],
                    cursor_num: 0,
                    cursor_id: "0".to_string(),
                    time_ms: 170.0,
                    down: false,
                },
            ],
        };

        let outcome = run_bit_exact_comparison(
            project,
            vec![TestSegmentSpec {
                screen: Arc::new(sequence),
                camera: None,
                cursor: Arc::new(cursor),
                display_placeholder: false,
            }],
            false,
            None,
        );
        assert!(
            outcome.nv12_stats.skipped_frames > 0,
            "settled cursor frames should still skip"
        );
        assert!(
            outcome.nv12_stats.rendered_frames > 15,
            "moving/clicking/fading cursor frames must render"
        );
    }

    #[test]
    fn zoom_spring_and_text_shape_mask_image_overlays_bit_exact() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("badge.png");
        image::RgbaImage::from_pixel(16, 16, image::Rgba([220, 40, 90, 255]))
            .save(&img_path)
            .unwrap();

        let frame = pattern_frame(11, SIZE, HEIGHT);
        let total = 120u32;
        let mut project = base_project(total);
        let timeline = project.timeline.as_mut().unwrap();
        timeline.zoom_segments = serde_json::from_value(serde_json::json!([{
            "start": 0.1,
            "end": 0.5,
            "amount": 1.6,
            "mode": { "manual": { "x": 0.4, "y": 0.4 } }
        }]))
        .expect("zoom segment");
        timeline.text_segments = serde_json::from_value(serde_json::json!([{
            "start": 0.0,
            "end": 1.8,
            "content": "Hello Cap",
            "fadeDuration": 0.1
        }]))
        .expect("text segment");
        timeline.shape_segments = serde_json::from_value(serde_json::json!([{
            "start": 0.0,
            "end": 1.8,
            "kind": "rectangle",
            "from": { "x": 0.1, "y": 0.1 },
            "to": { "x": 0.4, "y": 0.4 }
        }]))
        .expect("shape segment");
        timeline.mask_segments = serde_json::from_value(serde_json::json!([{
            "start": 0.2,
            "end": 1.6,
            "center": { "x": 0.5, "y": 0.5 },
            "size": { "x": 0.2, "y": 0.2 },
            "maskType": "sensitive"
        }]))
        .expect("mask segment");
        timeline.image_segments.push(ImageSegment {
            path: img_path.to_string_lossy().into_owned(),
            start: 0.0,
            end: 1.9,
            ..Default::default()
        });

        let outcome = run_bit_exact_comparison(
            project,
            vec![TestSegmentSpec {
                screen: Arc::new(vec![frame; total as usize]),
                camera: None,
                cursor: Arc::new(CursorEvents::default()),
                display_placeholder: false,
            }],
            false,
            None,
        );
        assert!(
            outcome.nv12_stats.skipped_frames > 0,
            "settled overlay/zoom frames should skip"
        );
    }

    #[test]
    fn captions_and_keyboard_overlays_bit_exact() {
        let frame = pattern_frame(19, SIZE, HEIGHT);
        let total = 48u32;
        let mut project = base_project(total);
        project.captions = Some(CaptionsData {
            segments: vec![],
            settings: CaptionSettings {
                enabled: true,
                fade_duration: 0.05,
                ..Default::default()
            },
            source_timed: false,
        });
        project.keyboard = Some(KeyboardData {
            settings: KeyboardSettings {
                enabled: true,
                fade_duration: 0.05,
                ..Default::default()
            },
        });
        let timeline = project.timeline.as_mut().unwrap();
        timeline.caption_segments.push(CaptionTrackSegment {
            id: "c1".to_string(),
            start: 0.1,
            end: 0.35,
            text: "Testing captions".to_string(),
            words: vec![
                CaptionWord {
                    text: "Testing".to_string(),
                    start: 0.1,
                    end: 0.22,
                },
                CaptionWord {
                    text: "captions".to_string(),
                    start: 0.22,
                    end: 0.35,
                },
            ],
            fade_duration_override: None,
            linger_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: None,
        });
        timeline.keyboard_segments.push(
            serde_json::from_value(serde_json::json!({
                "id": "k1",
                "start": 0.45,
                "end": 0.65,
                "displayText": "⌘K",
                "keys": [{ "key": "k", "keyCode": "KeyK", "timeOffset": 0.0, "down": true }]
            }))
            .expect("keyboard segment"),
        );

        let outcome = run_bit_exact_comparison(
            project,
            vec![TestSegmentSpec {
                screen: Arc::new(vec![frame; total as usize]),
                camera: None,
                cursor: Arc::new(CursorEvents::default()),
                display_placeholder: false,
            }],
            false,
            None,
        );
        assert!(
            outcome.nv12_stats.skipped_frames > 0,
            "frames outside active captions/keyboard should skip"
        );
        assert!(
            outcome.nv12_stats.rendered_frames >= 25,
            "active caption and keyboard frames must never skip"
        );
    }

    #[test]
    fn animated_gradient_and_film_grain_bail_out_and_match_bit_exact() {
        let frame = pattern_frame(23, SIZE, HEIGHT);
        let total = 12u32;
        let spec = vec![TestSegmentSpec {
            screen: Arc::new(vec![frame; total as usize]),
            camera: None,
            cursor: Arc::new(CursorEvents::default()),
            display_placeholder: false,
        }];

        let mut animated_project = base_project(total);
        animated_project.background.padding = 12.0;
        animated_project.background.source = BackgroundSource::AnimatedGradient {
            config: AnimatedGradientConfig {
                motion_speed: 60.0,
                ..AnimatedGradientConfig::default()
            },
        };
        let moving = run_bit_exact_comparison(animated_project, spec.clone(), false, None);
        assert_eq!(moving.nv12_stats.skipped_frames, 0);
        assert_eq!(moving.rgba_stats.skipped_frames, 0);

        let mut frozen_project = base_project(total);
        frozen_project.background.padding = 12.0;
        frozen_project.background.source = BackgroundSource::AnimatedGradient {
            config: AnimatedGradientConfig {
                motion_speed: 0.0,
                ..AnimatedGradientConfig::default()
            },
        };
        let frozen = run_bit_exact_comparison(frozen_project, spec.clone(), false, None);
        assert_eq!(frozen.nv12_stats.skipped_frames, total - 1);
        assert_eq!(frozen.rgba_stats.skipped_frames, total - 1);

        let mut grain_project = base_project(total);
        grain_project.color_correction.screen.grain = 0.5;
        let grain = run_bit_exact_comparison(grain_project, spec.clone(), false, None);
        assert_eq!(grain.nv12_stats.skipped_frames, 0);
        assert_eq!(grain.rgba_stats.skipped_frames, 0);

        let mut grade_only_project = base_project(total);
        grade_only_project.color_correction.screen.exposure = 0.35;
        grade_only_project.color_correction.screen.grain = 0.0;
        let grade_only = run_bit_exact_comparison(grade_only_project, spec, false, None);
        assert_eq!(grade_only.nv12_stats.skipped_frames, total - 1);
        assert_eq!(grade_only.rgba_stats.skipped_frames, total - 1);
    }

    #[test]
    fn transitions_audio_visualizer_and_changing_camera_bit_exact() {
        let screen_a = pattern_frame(31, SIZE, HEIGHT);
        let screen_b = pattern_frame(97, SIZE, HEIGHT);
        let cam_1 = pattern_frame(51, SIZE, HEIGHT);
        let cam_2 = pattern_frame(141, SIZE, HEIGHT);

        let total = 12u32;
        let mut cam_project = base_project(total);
        cam_project.camera.hide = false;
        let cam_seq = vec![
            cam_1.clone(),
            cam_1.clone(),
            cam_1.clone(),
            cam_2.clone(),
            cam_2.clone(),
            cam_2.clone(),
            cam_1.clone(),
            cam_1.clone(),
            cam_2.clone(),
            cam_2.clone(),
            cam_2.clone(),
            cam_2.clone(),
        ];
        let cam_outcome = run_bit_exact_comparison(
            cam_project,
            vec![TestSegmentSpec {
                screen: Arc::new(vec![screen_a.clone(); total as usize]),
                camera: Some(Arc::new(cam_seq)),
                cursor: Arc::new(CursorEvents::default()),
                display_placeholder: false,
            }],
            false,
            None,
        );
        assert_eq!(cam_outcome.nv12_stats.rendered_frames, 4);
        assert_eq!(cam_outcome.nv12_stats.skipped_frames, total - 4);

        let mut hard_cut_project = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [
                        { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 0.2 },
                        { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 0.2 }
                    ],
                    "zoomSegments": []
                }))
                .expect("hard cut timeline"),
            ),
            ..Default::default()
        };
        hard_cut_project.camera.hide = true;
        let hard_cut_outcome = run_bit_exact_comparison(
            hard_cut_project,
            vec![
                TestSegmentSpec {
                    screen: Arc::new(vec![screen_a.clone(); 24]),
                    camera: None,
                    cursor: Arc::new(CursorEvents::default()),
                    display_placeholder: false,
                },
                TestSegmentSpec {
                    screen: Arc::new(vec![screen_b.clone(); 24]),
                    camera: None,
                    cursor: Arc::new(CursorEvents::default()),
                    display_placeholder: false,
                },
            ],
            false,
            None,
        );
        assert!(hard_cut_outcome.nv12_stats.skipped_frames > 0);

        let mut transition_project = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [
                        { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 0.5 },
                        { "recordingSegment": 1, "timescale": 1.0, "start": 0.0, "end": 0.5 }
                    ],
                    "zoomSegments": [],
                    "transitions": [
                        { "segmentIndex": 1, "type": "crossFade", "duration": 0.25 }
                    ]
                }))
                .expect("transition timeline"),
            ),
            ..Default::default()
        };
        transition_project.camera.hide = true;
        let transition_outcome = run_bit_exact_comparison(
            transition_project,
            vec![
                TestSegmentSpec {
                    screen: Arc::new(vec![screen_a.clone(); 45]),
                    camera: None,
                    cursor: Arc::new(CursorEvents::default()),
                    display_placeholder: false,
                },
                TestSegmentSpec {
                    screen: Arc::new(vec![screen_b; 45]),
                    camera: None,
                    cursor: Arc::new(CursorEvents::default()),
                    display_placeholder: false,
                },
            ],
            false,
            None,
        );
        assert_eq!(transition_outcome.nv12_frames.len(), 45);
        assert!(transition_outcome.nv12_stats.skipped_frames >= 25);
        assert!(transition_outcome.nv12_stats.rendered_frames >= 17);

        let mut viz_project = base_project(10);
        viz_project.audio_visuals = Some(Box::new(
            serde_json::from_value(serde_json::json!({
                "enabled": true
            }))
            .expect("audio visualizer"),
        ));
        let levels = AudioLevels {
            clips: vec![vec![0.6; 30]],
        };
        let viz_outcome = run_bit_exact_comparison(
            viz_project,
            vec![TestSegmentSpec {
                screen: Arc::new(vec![screen_a; 10]),
                camera: None,
                cursor: Arc::new(CursorEvents::default()),
                display_placeholder: true,
            }],
            false,
            Some(levels),
        );
        assert_eq!(viz_outcome.nv12_stats.skipped_frames, 0);
        assert_eq!(viz_outcome.rgba_stats.skipped_frames, 0);
    }
}
