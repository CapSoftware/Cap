use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU64, Ordering},
};

use cap_project::{
    Camera3DBlurMode, Camera3DProperties, FrameStyle, FrameTheme, ProjectConfiguration, SceneMode,
    ShapeArrowHead, ShapeKind, TextAlign, TextBackgroundStyle, XY,
};

use crate::{
    ClickRipple, DecodedFrame, MaskRenderMode, PreparedMask, PreparedShape, RenderQuality,
    ScreenEnhanceFrame,
    camera3d::{Camera3DBlurFrame, Camera3DFrame, Camera3DScreenZoom},
    frame_chrome::FrameChromeUniforms,
    layers::NotchUniforms,
    scene::InterpolatedScene,
    text::{PreparedText, StaggerEdge},
    zoom::{InterpolatedZoom, SegmentBounds},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fingerprint(pub u128);

impl Fingerprint {
    pub(crate) fn write_to(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u64(self.0 as u64);
        hasher.write_u64((self.0 >> 64) as u64);
    }
}

#[derive(Clone, Debug)]
pub struct FingerprintHasher {
    a: u64,
    b: u64,
}

fn mix64(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

impl Default for FingerprintHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl FingerprintHasher {
    pub fn new() -> Self {
        Self {
            a: 0x243f_6a88_85a3_08d3,
            b: 0x1319_8a2e_0370_7344,
        }
    }

    fn write_block(&mut self, value: u64, index: u64) {
        let mixed = mix64(value ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        self.a = mix64(self.a ^ mixed).wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.b = mix64(self.b.rotate_left(17) ^ mixed.rotate_left(31) ^ 0xd6e8_feb8_6659_fd93);
    }

    fn write_raw(&mut self, bytes: &[u8]) {
        let mut index = 0u64;
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let value = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            self.write_block(value, index);
            index = index.wrapping_add(1);
        }
        let remainder = chunks.remainder();
        if !remainder.is_empty() {
            let mut value = 0u64;
            for (shift, byte) in remainder.iter().enumerate() {
                value |= u64::from(*byte) << (shift * 8);
            }
            self.write_block(value ^ ((remainder.len() as u64) << 56), index);
        }
        if bytes.is_empty() {
            self.write_block(0, 0);
        }
    }

    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        self.write_raw(bytes);
    }

    pub fn write_u8(&mut self, value: u8) {
        self.write_raw(&[value]);
    }

    pub fn write_bool(&mut self, value: bool) {
        self.write_u8(u8::from(value));
    }

    pub fn write_u32(&mut self, value: u32) {
        self.write_raw(&value.to_le_bytes());
    }

    pub fn write_u64(&mut self, value: u64) {
        self.write_raw(&value.to_le_bytes());
    }

    pub fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    pub fn write_f64(&mut self, value: f64) {
        self.write_u64(value.to_bits());
    }

    pub fn write_str(&mut self, value: &str) {
        self.write_bytes(value.as_bytes());
    }

    pub fn finish(self) -> Fingerprint {
        Fingerprint(((self.a as u128) << 64) | self.b as u128)
    }
}

pub trait PixelHash {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher);
}

impl PixelHash for bool {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_bool(*self);
    }
}

impl PixelHash for u8 {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(*self);
    }
}

impl PixelHash for u32 {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u32(*self);
    }
}

impl PixelHash for usize {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u64(*self as u64);
    }
}

impl PixelHash for f32 {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_f32(*self);
    }
}

impl PixelHash for f64 {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_f64(*self);
    }
}

impl PixelHash for str {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_str(self);
    }
}

impl PixelHash for String {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_str(self);
    }
}

impl<T: PixelHash + ?Sized> PixelHash for &T {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        (*self).pixel_hash(hasher);
    }
}

impl<T: PixelHash> PixelHash for Option<T> {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        match self {
            Some(value) => {
                hasher.write_u8(1);
                value.pixel_hash(hasher);
            }
            None => hasher.write_u8(0),
        }
    }
}

impl<T: PixelHash> PixelHash for Vec<T> {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u64(self.len() as u64);
        for item in self {
            item.pixel_hash(hasher);
        }
    }
}

impl<T: PixelHash> PixelHash for [T] {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u64(self.len() as u64);
        for item in self {
            item.pixel_hash(hasher);
        }
    }
}

impl<T: PixelHash + ?Sized> PixelHash for Arc<T> {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        (**self).pixel_hash(hasher);
    }
}

impl<T: PixelHash, const N: usize> PixelHash for [T; N] {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        for item in self {
            item.pixel_hash(hasher);
        }
    }
}

impl<A: PixelHash, B: PixelHash> PixelHash for (A, B) {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.0.pixel_hash(hasher);
        self.1.pixel_hash(hasher);
    }
}

impl<T: PixelHash> PixelHash for XY<T> {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.x.pixel_hash(hasher);
        self.y.pixel_hash(hasher);
    }
}

impl PixelHash for SceneMode {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            SceneMode::Default => 0,
            SceneMode::CameraOnly => 1,
            SceneMode::HideCamera => 2,
            SceneMode::SplitScreen => 3,
            SceneMode::Floating => 4,
        });
    }
}

impl PixelHash for TextAlign {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            TextAlign::Left => 0,
            TextAlign::Center => 1,
            TextAlign::Right => 2,
        });
    }
}

impl PixelHash for TextBackgroundStyle {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            TextBackgroundStyle::Box => 0,
            TextBackgroundStyle::Pill => 1,
            TextBackgroundStyle::Highlight => 2,
        });
    }
}

impl PixelHash for ShapeKind {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            ShapeKind::Arrow => 0,
            ShapeKind::Line => 1,
            ShapeKind::Rectangle => 2,
            ShapeKind::Ellipse => 3,
            ShapeKind::Highlight => 4,
            ShapeKind::Badge => 5,
        });
    }
}

impl PixelHash for ShapeArrowHead {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            ShapeArrowHead::Filled => 0,
            ShapeArrowHead::Open => 1,
            ShapeArrowHead::Double => 2,
        });
    }
}

impl PixelHash for FrameStyle {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            FrameStyle::None => 0,
            FrameStyle::MacOS => 1,
            FrameStyle::Windows => 2,
            FrameStyle::Browser => 3,
            FrameStyle::Macbook => 4,
        });
    }
}

impl PixelHash for FrameTheme {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            FrameTheme::Dark => 0,
            FrameTheme::Light => 1,
        });
    }
}

impl PixelHash for Camera3DBlurMode {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            Camera3DBlurMode::None => 0,
            Camera3DBlurMode::Radial => 1,
            Camera3DBlurMode::Directional => 2,
            Camera3DBlurMode::TiltShift => 3,
        });
    }
}

impl PixelHash for MaskRenderMode {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            MaskRenderMode::Pixelate => 0,
            MaskRenderMode::Highlight => 1,
            MaskRenderMode::Blur => 2,
            MaskRenderMode::Solid => 3,
        });
    }
}

impl PixelHash for RenderQuality {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        hasher.write_u8(match self {
            RenderQuality::Playback => 0,
            RenderQuality::PausedPreview => 1,
            RenderQuality::Export => 2,
        });
    }
}

impl PixelHash for crate::composite_frame::CompositeVideoFrameUniforms {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        let mut normalized = *self;
        if normalized.grain_params[2] < 0.5 || normalized.grain_params[0] <= 0.0 {
            normalized.grain_params[1] = 0.0;
        }
        hasher.write_bytes(bytemuck::bytes_of(&normalized));
    }
}

impl PixelHash for crate::composite_frame::ColorGradeUniformParams {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        if self.grain_params[2] < 0.5 {
            hasher.write_u8(0);
            return;
        }
        hasher.write_u8(1);
        self.color_adjust_a.pixel_hash(hasher);
        self.color_adjust_b.pixel_hash(hasher);
        let mut grain_params = self.grain_params;
        if grain_params[0] <= 0.0 {
            grain_params[1] = 0.0;
        }
        grain_params.pixel_hash(hasher);
    }
}

impl PixelHash for FrameChromeUniforms {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.composite.pixel_hash(hasher);
        self.style.pixel_hash(hasher);
        self.theme.pixel_hash(hasher);
        self.url.pixel_hash(hasher);
        self.title.pixel_hash(hasher);
        self.raster_size.pixel_hash(hasher);
        self.content_height.pixel_hash(hasher);
    }
}

impl PixelHash for NotchUniforms {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.composite.pixel_hash(hasher);
        self.raster_size.pixel_hash(hasher);
        self.source_crop.pixel_hash(hasher);
    }
}

impl PixelHash for ClickRipple {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.position.coord.pixel_hash(hasher);
        self.progress.pixel_hash(hasher);
    }
}

impl PixelHash for InterpolatedZoom {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.t.pixel_hash(hasher);
        self.bounds.pixel_hash(hasher);
    }
}

impl PixelHash for SegmentBounds {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.top_left.pixel_hash(hasher);
        self.bottom_right.pixel_hash(hasher);
    }
}

impl PixelHash for InterpolatedScene {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.camera_opacity.pixel_hash(hasher);
        self.screen_opacity.pixel_hash(hasher);
        self.camera_scale.pixel_hash(hasher);
        self.scene_mode.pixel_hash(hasher);
        self.transition_progress.pixel_hash(hasher);
        self.from_mode.pixel_hash(hasher);
        self.to_mode.pixel_hash(hasher);
        self.camera_only_zoom.pixel_hash(hasher);
        self.split_factor.pixel_hash(hasher);
        self.floating_factor.pixel_hash(hasher);
    }
}

impl PixelHash for crate::SplitPaneLayout {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.target.pixel_hash(hasher);
        self.crop.pixel_hash(hasher);
        self.focal.pixel_hash(hasher);
        self.zoom.pixel_hash(hasher);
        self.src_origin.pixel_hash(hasher);
        self.src_size.pixel_hash(hasher);
    }
}

impl PixelHash for crate::SplitLayoutComputed {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.screen.pixel_hash(hasher);
        self.camera.pixel_hash(hasher);
        self.factor.pixel_hash(hasher);
        self.floating.pixel_hash(hasher);
    }
}

impl PixelHash for crate::TakeoverDisplayMorph {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.t.pixel_hash(hasher);
        self.from.pixel_hash(hasher);
        self.to.pixel_hash(hasher);
        self.overlay_fade.pixel_hash(hasher);
    }
}

impl PixelHash for crate::DisplayMotionDelta {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.bounds.pixel_hash(hasher);
        self.start_delta.pixel_hash(hasher);
        self.size_delta.pixel_hash(hasher);
    }
}

impl PixelHash for crate::cursor_interpolation::InterpolatedCursorPosition {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.position.coord.pixel_hash(hasher);
        self.velocity.pixel_hash(hasher);
        self.cursor_id.pixel_hash(hasher);
    }
}

impl PixelHash for PreparedMask {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.track.pixel_hash(hasher);
        self.center.pixel_hash(hasher);
        self.size.pixel_hash(hasher);
        self.feather.pixel_hash(hasher);
        self.opacity.pixel_hash(hasher);
        self.effect_size.pixel_hash(hasher);
        self.darkness.pixel_hash(hasher);
        self.mode.pixel_hash(hasher);
        self.output_size.pixel_hash(hasher);
    }
}

impl PixelHash for StaggerEdge {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.by_word.pixel_hash(hasher);
        self.progress.pixel_hash(hasher);
    }
}

impl PixelHash for PreparedText {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.track.pixel_hash(hasher);
        self.content.pixel_hash(hasher);
        self.bounds.pixel_hash(hasher);
        self.color.pixel_hash(hasher);
        self.background_color.pixel_hash(hasher);
        self.font_family.pixel_hash(hasher);
        self.font_size.pixel_hash(hasher);
        self.font_weight.pixel_hash(hasher);
        self.italic.pixel_hash(hasher);
        self.opacity.pixel_hash(hasher);
        self.align.pixel_hash(hasher);
        self.letter_spacing.pixel_hash(hasher);
        self.line_height.pixel_hash(hasher);
        self.shadow.pixel_hash(hasher);
        self.offset.pixel_hash(hasher);
        self.scale.pixel_hash(hasher);
        self.stroke.pixel_hash(hasher);
        self.glow.pixel_hash(hasher);
        self.gradient_color.pixel_hash(hasher);
        self.background_style.pixel_hash(hasher);
        self.wipe.pixel_hash(hasher);
        self.stagger_in.pixel_hash(hasher);
        self.stagger_out.pixel_hash(hasher);
    }
}

impl PixelHash for PreparedShape {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.track.pixel_hash(hasher);
        self.kind.pixel_hash(hasher);
        self.from.pixel_hash(hasher);
        self.to.pixel_hash(hasher);
        self.stroke_width.pixel_hash(hasher);
        self.stroke_color.pixel_hash(hasher);
        self.fill.pixel_hash(hasher);
        self.corner_radius.pixel_hash(hasher);
        self.arrow_head.pixel_hash(hasher);
        self.shadow.pixel_hash(hasher);
        self.alpha.pixel_hash(hasher);
        self.draw.pixel_hash(hasher);
        self.unit.pixel_hash(hasher);
        self.number.pixel_hash(hasher);
    }
}

impl PixelHash for Camera3DProperties {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.tilt_x.pixel_hash(hasher);
        self.tilt_y.pixel_hash(hasher);
        self.roll.pixel_hash(hasher);
        self.rotate_x.pixel_hash(hasher);
        self.rotate_y.pixel_hash(hasher);
        self.fov.pixel_hash(hasher);
        self.zoom.pixel_hash(hasher);
        self.pan_x.pixel_hash(hasher);
        self.pan_y.pixel_hash(hasher);
    }
}

impl PixelHash for Camera3DBlurFrame {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.mode.pixel_hash(hasher);
        self.strength.pixel_hash(hasher);
        self.falloff.pixel_hash(hasher);
        self.focus_x.pixel_hash(hasher);
        self.focus_y.pixel_hash(hasher);
        self.focus_size.pixel_hash(hasher);
        self.angle.pixel_hash(hasher);
        self.dir_position.pixel_hash(hasher);
        self.bokeh.pixel_hash(hasher);
    }
}

impl PixelHash for Camera3DFrame {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.pose.pixel_hash(hasher);
        self.blur.pixel_hash(hasher);
        self.activity.pixel_hash(hasher);
    }
}

impl PixelHash for Camera3DScreenZoom {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.content_uv.pixel_hash(hasher);
        self.amount.pixel_hash(hasher);
    }
}

impl PixelHash for ScreenEnhanceFrame {
    fn pixel_hash(&self, hasher: &mut FingerprintHasher) {
        self.deband_threshold.pixel_hash(hasher);
        self.deband_iterations.pixel_hash(hasher);
        self.upscale_strength.pixel_hash(hasher);
        self.detail_downscale.pixel_hash(hasher);
    }
}

struct HasherWriter<'a>(&'a mut FingerprintHasher);

impl std::io::Write for HasherWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write_bytes(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn hash_json<T: serde::Serialize>(value: &T, hasher: &mut FingerprintHasher) {
    let serialized = {
        let mut writer = HasherWriter(hasher);
        serde_json::to_writer(&mut writer, value).is_ok()
    };
    if !serialized {
        hasher.write_bytes(b"serialize-error");
    }
}

pub(crate) fn hash_project(project: &ProjectConfiguration, hasher: &mut FingerprintHasher) {
    hash_json(project, hasher);
    hasher.write_u64(project.hidden_text_segments.len() as u64);
    for index in &project.hidden_text_segments {
        hasher.write_u64(*index as u64);
    }
    hasher.write_bool(project.screen_enhancement.enabled);
    hasher.write_f32(project.screen_enhancement.strength);
}

pub(crate) fn hash_base_project(project: &ProjectConfiguration, hasher: &mut FingerprintHasher) {
    hash_json(&project.background, hasher);
    hash_json(&project.camera, hasher);
    hash_json(&project.aspect_ratio, hasher);
    hash_json(&project.color_correction, hasher);
    hash_json(&project.screen_motion_blur, hasher);
    hash_json(&project.screen_movement_spring, hasher);
    hash_json(&project.screen_motion_version, hasher);
    hash_json(&project.camera_picture, hasher);
    hasher.write_bool(project.screen_enhancement.enabled);
    hasher.write_f32(project.screen_enhancement.strength);
}

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        !std::env::var("CAP_RENDER_DISABLE_FRAME_SPANS").is_ok_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
    })
}

pub fn reset_stats() {
    for counter in STAT_COUNTERS {
        counter.store(0, Ordering::Relaxed);
    }
}

static FRAMES_FULL_PREPARED: AtomicU64 = AtomicU64::new(0);
static FRAMES_DYNAMIC_PREPARED: AtomicU64 = AtomicU64::new(0);
static FRAMES_FULL_COMPOSITED: AtomicU64 = AtomicU64::new(0);
static FRAMES_DYNAMIC_COMPOSITED: AtomicU64 = AtomicU64::new(0);
static FRAMES_CONVERTED_NV12: AtomicU64 = AtomicU64::new(0);
static FULL_FRAME_SPANS_SKIPPED: AtomicU64 = AtomicU64::new(0);
static PREPARED_FRAME_SPANS_SKIPPED: AtomicU64 = AtomicU64::new(0);
static CONTENT_COMPARES: AtomicU64 = AtomicU64::new(0);
static STORAGE_IDENTITY_MATCHES: AtomicU64 = AtomicU64::new(0);
static CONTENT_DIGEST_COMPUTES: AtomicU64 = AtomicU64::new(0);
static CONTENT_DIGEST_BYTES: AtomicU64 = AtomicU64::new(0);
static CONTENT_DIGEST_COMPARES: AtomicU64 = AtomicU64::new(0);
static BASE_TEXTURE_REUSED: AtomicU64 = AtomicU64::new(0);
static BASE_TEXTURE_STORED: AtomicU64 = AtomicU64::new(0);
static FRAMES_RENDERED: AtomicU64 = AtomicU64::new(0);
static FRAMES_READ_BACK: AtomicU64 = AtomicU64::new(0);

static STAT_COUNTERS: [&AtomicU64; 16] = [
    &FRAMES_FULL_PREPARED,
    &FRAMES_DYNAMIC_PREPARED,
    &FRAMES_FULL_COMPOSITED,
    &FRAMES_DYNAMIC_COMPOSITED,
    &FRAMES_CONVERTED_NV12,
    &FULL_FRAME_SPANS_SKIPPED,
    &PREPARED_FRAME_SPANS_SKIPPED,
    &CONTENT_COMPARES,
    &STORAGE_IDENTITY_MATCHES,
    &CONTENT_DIGEST_COMPUTES,
    &CONTENT_DIGEST_BYTES,
    &CONTENT_DIGEST_COMPARES,
    &BASE_TEXTURE_REUSED,
    &BASE_TEXTURE_STORED,
    &FRAMES_RENDERED,
    &FRAMES_READ_BACK,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct FrameSpanStatsSnapshot {
    pub frames_full_prepared: u64,
    pub frames_dynamic_prepared: u64,
    pub frames_full_composited: u64,
    pub frames_dynamic_composited: u64,
    pub frames_converted_nv12: u64,
    pub full_frame_spans_skipped: u64,
    pub prepared_frame_spans_skipped: u64,
    pub content_compares: u64,
    pub storage_identity_matches: u64,
    pub content_digest_computes: u64,
    pub content_digest_bytes: u64,
    pub content_digest_compares: u64,
    pub base_texture_reused: u64,
    pub base_texture_stored: u64,
    pub frames_rendered: u64,
    pub frames_read_back: u64,
}

pub fn stats_snapshot() -> FrameSpanStatsSnapshot {
    FrameSpanStatsSnapshot {
        frames_full_prepared: FRAMES_FULL_PREPARED.load(Ordering::Relaxed),
        frames_dynamic_prepared: FRAMES_DYNAMIC_PREPARED.load(Ordering::Relaxed),
        frames_full_composited: FRAMES_FULL_COMPOSITED.load(Ordering::Relaxed),
        frames_dynamic_composited: FRAMES_DYNAMIC_COMPOSITED.load(Ordering::Relaxed),
        frames_converted_nv12: FRAMES_CONVERTED_NV12.load(Ordering::Relaxed),
        full_frame_spans_skipped: FULL_FRAME_SPANS_SKIPPED.load(Ordering::Relaxed),
        prepared_frame_spans_skipped: PREPARED_FRAME_SPANS_SKIPPED.load(Ordering::Relaxed),
        content_compares: CONTENT_COMPARES.load(Ordering::Relaxed),
        storage_identity_matches: STORAGE_IDENTITY_MATCHES.load(Ordering::Relaxed),
        content_digest_computes: CONTENT_DIGEST_COMPUTES.load(Ordering::Relaxed),
        content_digest_bytes: CONTENT_DIGEST_BYTES.load(Ordering::Relaxed),
        content_digest_compares: CONTENT_DIGEST_COMPARES.load(Ordering::Relaxed),
        base_texture_reused: BASE_TEXTURE_REUSED.load(Ordering::Relaxed),
        base_texture_stored: BASE_TEXTURE_STORED.load(Ordering::Relaxed),
        frames_rendered: FRAMES_RENDERED.load(Ordering::Relaxed),
        frames_read_back: FRAMES_READ_BACK.load(Ordering::Relaxed),
    }
}

pub(crate) fn note_full_prepared() {
    FRAMES_FULL_PREPARED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_dynamic_prepared() {
    FRAMES_DYNAMIC_PREPARED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_full_composited() {
    FRAMES_FULL_COMPOSITED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_dynamic_composited() {
    FRAMES_DYNAMIC_COMPOSITED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_nv12_converted() {
    FRAMES_CONVERTED_NV12.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_full_frame_skip() {
    FULL_FRAME_SPANS_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_prepared_frame_skip() {
    PREPARED_FRAME_SPANS_SKIPPED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_content_compare() {
    CONTENT_COMPARES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_storage_identity_match() {
    STORAGE_IDENTITY_MATCHES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_content_digest_computed(bytes: u64) {
    CONTENT_DIGEST_COMPUTES.fetch_add(1, Ordering::Relaxed);
    CONTENT_DIGEST_BYTES.fetch_add(bytes, Ordering::Relaxed);
}

pub(crate) fn note_content_digest_compare() {
    CONTENT_DIGEST_COMPARES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_base_texture_reused() {
    BASE_TEXTURE_REUSED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_base_texture_stored() {
    BASE_TEXTURE_STORED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_frame_rendered() {
    FRAMES_RENDERED.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_frame_read_back() {
    FRAMES_READ_BACK.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone)]
pub struct FrameSpanKey {
    pub fingerprint: Fingerprint,
    pub render_display: bool,
    pub screen_frame: Option<DecodedFrame>,
    pub camera_frame: Option<DecodedFrame>,
}

impl FrameSpanKey {
    pub fn matches(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint
            && self.render_display == other.render_display
            && decoded_frames_equal(&self.screen_frame, &other.screen_frame)
            && decoded_frames_equal(&self.camera_frame, &other.camera_frame)
    }
}

pub fn decoded_frames_equal(a: &Option<DecodedFrame>, b: &Option<DecodedFrame>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.pixel_content_eq(b),
        _ => false,
    }
}

#[derive(Default)]
pub struct FrameSpanTracker {
    last: Option<FrameSpanKey>,
    full_frames: u64,
    identical_spans: u64,
}

impl FrameSpanTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_identical(&self, candidate: &FrameSpanKey) -> bool {
        self.last
            .as_ref()
            .is_some_and(|last| last.matches(candidate))
    }

    pub fn record_rendered(&mut self, key: FrameSpanKey) {
        self.last = Some(key);
        self.full_frames += 1;
    }

    pub fn note_identical_skip(&mut self) {
        self.identical_spans += 1;
    }

    pub fn full_frames(&self) -> u64 {
        self.full_frames
    }

    pub fn identical_spans(&self) -> u64 {
        self.identical_spans
    }

    pub fn last(&self) -> Option<&FrameSpanKey> {
        self.last.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_separate_field_order_and_lengths() {
        let mut left = FingerprintHasher::new();
        left.write_str("ab");
        left.write_str("c");
        let mut right = FingerprintHasher::new();
        right.write_str("a");
        right.write_str("bc");
        assert_ne!(left.finish(), right.finish());

        let mut a = FingerprintHasher::new();
        a.write_u64(1);
        a.write_u64(2);
        let mut b = FingerprintHasher::new();
        b.write_u64(2);
        b.write_u64(1);
        assert_ne!(a.finish(), b.finish());
    }

    #[test]
    fn fingerprints_are_deterministic() {
        let hash = || {
            let mut hasher = FingerprintHasher::new();
            hasher.write_bytes(b"frame-span-test");
            hasher.write_f32(0.25);
            hasher.write_f64(-12.5);
            hasher.finish()
        };
        assert_eq!(hash(), hash());
    }

    #[test]
    fn floating_point_sign_and_nan_bits_are_distinct() {
        let mut positive = FingerprintHasher::new();
        positive.write_f32(0.0);
        let mut negative = FingerprintHasher::new();
        negative.write_f32(-0.0);
        assert_ne!(positive.finish(), negative.finish());
    }
}
