use anyhow::Result;
use cap_project::{
    AspectRatio, Camera, CameraShape, CameraXPosition, CameraYPosition, ClipOffsets,
    ClipTransitionType, CornerStyle, Crop, CursorEvents, CursorType, FrameConfiguration,
    FrameStyle, OverlayTrackKind, PaddingMode, ProjectConfiguration, ProjectStyleCache,
    RecordingMeta, SceneMode, StudioRecordingMeta, TimelineFrameMapping, TimelineSource, XY,
};
use composite_frame::{ColorGradeUniformParams, CompositeVideoFrameUniforms};
use core::f64;
use cursor_interpolation::{
    InterpolatedCursorPosition, interpolate_cursor, interpolate_cursor_with_click_spring,
};
use decoder::{AsyncVideoDecoderHandle, spawn_decoder};
#[cfg(target_os = "macos")]
use frame_pipeline::finish_encoder_bgra_surface;
use frame_pipeline::{
    NV12BufferPool, RenderSession, finish_encoder_nv12_pooled, finish_encoder_timed,
    flush_pending_readback,
};
use frame_spans::{Fingerprint, FingerprintHasher, PixelHash};
use futures::future::OptionFuture;
use layer_build::{GlContextLock, join_layer, with_layer_scope};
use layers::{
    BackgroundLayer, BlurLayer, Camera3DBlurKind, Camera3DLayer, CameraLayer, ClickRippleLayer,
    ColorGradeLayer, CursorLayer, DisplayLayer, FrameLayer, MaskLayer, NotchLayer, NotchUniforms,
    ShapeLayer,
};
use specta::Type;
use spring_mass_damper::SpringMassDamperSimulationConfig;
use std::collections::HashSet;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};
use tokio::sync::mpsc;

pub mod audio_visualizer;
pub mod camera3d;
pub mod camera_picture;
pub mod composite_frame;
mod coord;
pub mod cpu_yuv;
mod cursor_interpolation;
#[cfg(target_os = "windows")]
pub mod d3d_texture;
pub mod decoder;
mod export_activity;
pub mod frame_chrome;
mod frame_pipeline;
pub mod frame_spans;
mod frame_windows;
#[cfg(target_os = "macos")]
pub mod iosurface_texture;
mod layer_build;
mod layers;
#[cfg(target_os = "linux")]
pub mod linux_gpu;
mod managed_segment;
mod mask;
pub mod notch_shape;
mod overlay_index;
mod overlay_layers;
#[cfg(test)]
mod overlay_probe;
#[cfg(test)]
mod overlay_scale_bench;
mod project_recordings;
mod readiness;
mod recorded_cursor_assets;
mod scene;
pub mod screen_enhance;
#[cfg(test)]
mod screen_enhance_render_tests;
mod screen_upscale_net;
mod segment_timing;
mod shape;
pub mod spring_mass_damper;
mod takeover;
mod text;
mod transition;
#[cfg(test)]
mod transition_render_tests;
pub mod yuv_converter;
mod zoom;
#[cfg(test)]
mod zoom_speed_render_tests;
mod zoom_spring;

pub use coord::*;
pub use decoder::{DecodedFrame, DecoderStatus, DecoderType, PixelFormat};
#[cfg(target_os = "macos")]
pub use frame_pipeline::Nv12Surface;
#[cfg(target_os = "macos")]
pub use frame_pipeline::SurfaceFrame;
pub use frame_pipeline::{GpuOutputFormat, Nv12RenderedFrame, RenderedFrame, SharedNv12Buffer};
#[cfg(target_os = "macos")]
pub use frame_pipeline::{PendingSurface, RgbaToBgraSurfaceConverter};
pub use frame_windows::FrameWindows;
pub use layers::keycaps;
pub use layers::{
    BackgroundTextureCache, CaptionFrameBox, clean_background_path, drawn_caption_id,
    last_caption_center, new_font_system,
};
pub use managed_segment::{
    ManagedRecordingSegmentDecoders, ManagedSegmentDecoderStatus, ManagedSegmentStopHandles,
    ManagedSegmentVideoError, ManagedSegmentVideoExit, ManagedSegmentVideoInput,
    ManagedVideoTrackInput,
};
use overlay_index::OverlayCaches;
use overlay_layers::{OverlayLayers, OverlayPlan};
pub use project_recordings::{ProjectRecordingsMeta, SegmentRecordings, Video};
pub use recorded_cursor_assets::{FrozenCursorAssetError, FrozenRecordedCursorAssets};
pub use screen_enhance::{RenderQuality, ScreenEnhanceFrame};
pub use transition::{
    TransitionComposite, TransitionDip, TransitionLayer, TransitionWipe, ease_in_out_cubic,
};
use transition::{TransitionCompositor, TransitionParameters};

/// Warms the process-wide system-font scan used by the text/captions/keyboard
/// layers. The first scan is the slow part (hundreds of ms to over a second on
/// macOS); calling this off the hot path at startup keeps the first editor or
/// screenshot-editor open fast. Subsequent `FontSystem` creations clone the cached
/// font database cheaply.
pub fn prewarm_fonts() {
    drop(layers::new_font_system());
}

/// Renders one small RGBA frame and one NV12 frame through the full frame
/// pipeline with `layers`, then discards them. A fresh process waits on the
/// driver finishing each pipeline the first time it draws (the first preview
/// of the first editor took ~50 ms longer than any later one); building
/// `layers` and drawing once off the hot path moves both costs there.
pub async fn prewarm_first_frame(
    shared: SharedWgpuDevice,
    layers: &mut RendererLayers,
) -> Result<(), RenderingError> {
    const SIZE: u32 = 64;
    let studio_meta = StudioRecordingMeta::SingleSegment {
        segment: cap_project::SingleSegment {
            display: cap_project::VideoMeta {
                path: "prewarm.png".into(),
                fps: 30,
                start_time: Some(0.0),
                device_id: None,
            },
            camera: None,
            audio: None,
            cursor: None,
        },
    };
    let recording_meta = RecordingMeta {
        platform: None,
        project_path: std::env::temp_dir(),
        pretty_name: "Prewarm".to_string(),
        sharing: None,
        inner: cap_project::RecordingMetaInner::Studio(Box::new(studio_meta.clone())),
        upload: None,
    };
    let constants = RenderVideoConstants::from_shared_device(
        shared,
        RenderOptions {
            screen_size: XY::new(SIZE, SIZE),
            camera_size: None,
            preserve_screen_alpha: true,
        },
        studio_meta,
        recording_meta,
        Arc::new(BackgroundTextureCache::default()),
    );
    let config = Arc::new(ProjectConfiguration::default());
    let cursor_events = CursorEvents::default();
    let mut zoom_timeline = ZoomTransformTimeline::new(
        &[],
        None,
        &cursor_events,
        config.screen_movement_spring,
        0.0,
        None,
    );
    zoom_timeline.ensure_precomputed_until(1.0 / 30.0);
    let (base_w, base_h) = ProjectUniforms::get_base_size(&constants.options, &config);
    let mut frame_renderer = FrameRenderer::new(&constants);
    let pixels = (SIZE * SIZE) as usize;
    for screen_frame in [
        DecodedFrame::new(vec![255; pixels * 4], SIZE, SIZE),
        DecodedFrame::new_nv12(vec![128; pixels * 3 / 2], SIZE, SIZE, SIZE, SIZE),
    ] {
        let segment_frames = DecodedSegmentFrames {
            screen_size: XY::new(SIZE, SIZE),
            screen_frame: Some(screen_frame),
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let uniforms = ProjectUniforms::new(
            &constants,
            &config,
            0,
            30,
            XY::new(base_w, base_h),
            &cursor_events,
            &segment_frames,
            0.0,
            &zoom_timeline,
        );
        frame_renderer
            .render_immediate(segment_frames, uniforms, &cursor_events, true, layers)
            .await?;
    }
    Ok(())
}

/// Unique installed font family names, sorted, for the editor's font picker.
/// Reuses the process-wide font database scan (see [`prewarm_fonts`]).
/// Dot-prefixed families (macOS-internal UI fonts) are hidden the same way
/// browser font pickers hide them.
pub fn system_font_families() -> Vec<String> {
    let font_system = layers::new_font_system();
    let mut families = std::collections::BTreeSet::new();
    for face in font_system.db().faces() {
        if let Some((name, _)) = face.families.first()
            && !name.starts_with('.')
            && !name.is_empty()
        {
            families.insert(name.clone());
        }
    }
    families.into_iter().collect()
}

#[cfg(test)]
mod font_family_tests {
    #[test]
    fn system_font_families_are_deduped_and_visible() {
        let families = super::system_font_families();
        assert!(!families.is_empty());
        assert!(families.iter().all(|name| !name.starts_with('.')));
        let mut sorted = families.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(families, sorted);
    }
}

pub use audio_visualizer::AudioLevels;
use camera3d::Camera3DFrame;
pub use cursor_interpolation::{
    CursorAnchors, CursorEventOrder, HoverChanges, PrecomputedCursorTimeline,
};
pub use export_activity::ExportActivity;
use layers::image::PreparedImage;
use scene::*;
pub use shape::PreparedShape;
pub use takeover::TakeoverDisplayMorph;
use text::PreparedText;
use zoom::*;
pub use zoom_spring::{CursorCropMap, ZoomTransformTimeline};

#[derive(Debug, Clone, serde::Serialize)]
pub struct Nv12RenderStartupBreakdownMs {
    pub ffmpeg_init_ms: u64,
    pub zoom_focus_interpolators_construct_ms: u64,
    pub frame_renderer_and_layers_setup_ms: u64,
    pub frame_index_zero_zoom_precompute_ms: Option<u64>,
    pub frame_index_zero_decode_ms: Option<u64>,
    pub frame_index_zero_render_nv12_ms: Option<u64>,
    pub frame_index_zero_prefetch_decode_parallel_ms: Option<u64>,
    pub frame_index_zero_join_wall_ms: Option<u64>,
    pub first_queued_zoom_precompute_ms: Option<u64>,
    pub first_queued_decode_ms: Option<u64>,
    pub first_queued_render_nv12_ms: Option<u64>,
    pub first_queued_prefetch_decode_parallel_ms: Option<u64>,
    pub first_queued_join_wall_ms: Option<u64>,
}

impl Nv12RenderStartupBreakdownMs {
    fn new_header(
        ffmpeg_init_ms: u64,
        zoom_focus_interpolators_construct_ms: u64,
        frame_renderer_and_layers_setup_ms: u64,
    ) -> Self {
        Self {
            ffmpeg_init_ms,
            zoom_focus_interpolators_construct_ms,
            frame_renderer_and_layers_setup_ms,
            frame_index_zero_zoom_precompute_ms: None,
            frame_index_zero_decode_ms: None,
            frame_index_zero_render_nv12_ms: None,
            frame_index_zero_prefetch_decode_parallel_ms: None,
            frame_index_zero_join_wall_ms: None,
            first_queued_zoom_precompute_ms: None,
            first_queued_decode_ms: None,
            first_queued_render_nv12_ms: None,
            first_queued_prefetch_decode_parallel_ms: None,
            first_queued_join_wall_ms: None,
        }
    }
}

static FORCE_SOFTWARE_WGPU_ADAPTER: AtomicBool = AtomicBool::new(false);

const NON_HARDWARE_WGPU_ADAPTER_MARKERS: &[&str] = &[
    "parsec",
    "displaylink",
    "splashtop",
    "synergy",
    "virtual display",
    "microsoft basic render",
    "microsoft basic",
    "warp",
];

pub fn is_software_wgpu_adapter(info: &wgpu::AdapterInfo) -> bool {
    matches!(
        info.device_type,
        wgpu::DeviceType::Cpu | wgpu::DeviceType::VirtualGpu
    ) || {
        let name = info.name.to_ascii_lowercase();
        NON_HARDWARE_WGPU_ADAPTER_MARKERS
            .iter()
            .any(|marker| name.contains(marker))
    }
}

pub fn set_force_software_wgpu_adapter(value: bool) {
    FORCE_SOFTWARE_WGPU_ADAPTER.store(value, Ordering::Release);
}

pub fn force_software_wgpu_adapter() -> bool {
    FORCE_SOFTWARE_WGPU_ADAPTER.load(Ordering::Acquire)
        || std::env::var("CAP_RENDER_FORCE_SOFTWARE_ADAPTER").is_ok_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

pub fn create_wgpu_instance_sync() -> wgpu::Instance {
    #[cfg(not(target_os = "windows"))]
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());

    #[cfg(target_os = "windows")]
    let instance = match DX12_SHADER_COMPILER.get() {
        Some((compiler, _)) => dx12_instance(compiler.clone()),
        None => {
            let bundled = bundled_dxc_compiler();
            let bundled_found = !matches!(bundled, wgpu::Dx12Compiler::Fxc);
            let (instance, compiler) = dx12_instance_with_fxc_fallback(bundled);
            let shaders = Dx12Shaders::resolve(bundled_found, &compiler);
            let _ = DX12_SHADER_COMPILER.set((compiler, shaders));
            instance
        }
    };

    instance
}

/// The compiler the first instance ended up on, so later instances skip a
/// DXC that already failed to load, and what compiles the shaders with it.
#[cfg(target_os = "windows")]
static DX12_SHADER_COMPILER: std::sync::OnceLock<(wgpu::Dx12Compiler, Dx12Shaders)> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dx12Shaders {
    BundledDxc,
    FxcWithoutBundledDxc,
    FxcAfterBundledDxcFailed,
}

#[cfg(target_os = "windows")]
impl Dx12Shaders {
    fn resolve(bundled_found: bool, compiler: &wgpu::Dx12Compiler) -> Self {
        match (compiler, bundled_found) {
            (wgpu::Dx12Compiler::Fxc, false) => Self::FxcWithoutBundledDxc,
            (wgpu::Dx12Compiler::Fxc, true) => Self::FxcAfterBundledDxcFailed,
            _ => Self::BundledDxc,
        }
    }

    /// WARP crashes on the first frame rendered with FXC-compiled shaders, or
    /// draws it wrong, so FXC only renders on hardware adapters.
    fn renders_on(self, software_adapter: bool) -> bool {
        self == Self::BundledDxc || !software_adapter
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn software_adapters_unusable() -> bool {
    #[cfg(target_os = "windows")]
    let unusable = DX12_SHADER_COMPILER
        .get()
        .is_some_and(|(_, shaders)| !shaders.renders_on(true));
    #[cfg(not(target_os = "windows"))]
    let unusable = false;

    unusable
}

#[cfg(not(target_arch = "wasm32"))]
fn missing_bundled_dxc_error() -> Option<RenderingError> {
    #[cfg(target_os = "windows")]
    let error = matches!(
        DX12_SHADER_COMPILER.get(),
        Some((_, Dx12Shaders::FxcWithoutBundledDxc))
    )
    .then(|| RenderingError::BundledShaderCompilerMissing {
        directory: executable_dir()
            .map(|dir| dir.display().to_string())
            .unwrap_or_else(|| "its folder".to_string()),
    });
    #[cfg(not(target_os = "windows"))]
    let error = None;

    error
}

#[cfg(target_os = "windows")]
fn dx12_instance_descriptor(shader_compiler: wgpu::Dx12Compiler) -> wgpu::InstanceDescriptor {
    wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        backend_options: wgpu::BackendOptions {
            dx12: wgpu::Dx12BackendOptions { shader_compiler },
            ..Default::default()
        },
        ..Default::default()
    }
}

#[cfg(target_os = "windows")]
fn dx12_instance(shader_compiler: wgpu::Dx12Compiler) -> wgpu::Instance {
    wgpu::Instance::new(&dx12_instance_descriptor(shader_compiler))
}

/// wgpu drops a backend that fails to initialise and only logs it at debug
/// level, so a DXC that will not load leaves an instance with no DX12 adapters
/// at all, not even WARP. FXC ships with Windows, so rebuild on it instead.
#[cfg(target_os = "windows")]
fn dx12_instance_with_fxc_fallback(
    compiler: wgpu::Dx12Compiler,
) -> (wgpu::Instance, wgpu::Dx12Compiler) {
    let instance = dx12_instance(compiler.clone());
    // SAFETY: the raw instance is only checked for presence, never used.
    let has_dx12 = unsafe { instance.as_hal::<wgpu_hal::api::Dx12>() }.is_some();
    if has_dx12 || matches!(compiler, wgpu::Dx12Compiler::Fxc) {
        return (instance, compiler);
    }

    tracing::warn!(
        error = dx12_init_error(compiler),
        "DX12 with bundled DXC failed to initialise; retrying with FXC"
    );
    (
        dx12_instance(wgpu::Dx12Compiler::Fxc),
        wgpu::Dx12Compiler::Fxc,
    )
}

/// wgpu does not surface why a backend failed, so initialise the DX12 backend
/// directly once more to get the error for the log.
#[cfg(target_os = "windows")]
fn dx12_init_error(compiler: wgpu::Dx12Compiler) -> String {
    use wgpu_hal::Instance as _;

    let desc = dx12_instance_descriptor(compiler);
    let hal_desc = wgpu_hal::InstanceDescriptor {
        name: "wgpu",
        flags: desc.flags,
        backend_options: desc.backend_options,
    };
    // SAFETY: the same call wgpu-core makes in `Instance::new`; the instance,
    // if any, is dropped straight away.
    match unsafe { wgpu_hal::dx12::Instance::init(&hal_desc) } {
        Ok(_) => "unknown".to_string(),
        Err(error) => {
            let mut message = error.to_string();
            let mut source = std::error::Error::source(&error);
            while let Some(cause) = source {
                message.push_str(": ");
                message.push_str(&cause.to_string());
                source = cause.source();
            }
            message
        }
    }
}

#[cfg(target_os = "windows")]
fn bundled_dxc_compiler() -> wgpu::Dx12Compiler {
    let Some((dxc_path, dxil_path)) = bundled_dxc_paths() else {
        tracing::debug!("Bundled DXC unavailable; using FXC for DX12 shader compilation");
        return wgpu::Dx12Compiler::Fxc;
    };

    tracing::info!(
        dxc_path = %dxc_path.display(),
        dxil_path = %dxil_path.display(),
        "Using bundled DXC for DX12 shader compilation"
    );
    wgpu::Dx12Compiler::DynamicDxc {
        dxc_path: dxc_path.to_string_lossy().into_owned(),
        dxil_path: dxil_path.to_string_lossy().into_owned(),
        max_shader_model: wgpu::DxcShaderModel::V6_7,
    }
}

#[cfg(target_os = "windows")]
fn executable_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
}

#[cfg(target_os = "windows")]
fn bundled_dxc_paths() -> Option<(PathBuf, PathBuf)> {
    let executable_dir = executable_dir()?;
    let executable_dir = executable_dir.as_path();
    let profile_dir = matches!(
        executable_dir.file_name()?.to_str(),
        Some("deps" | "examples")
    )
    .then(|| executable_dir.parent())
    .flatten();

    [Some(executable_dir), profile_dir]
        .into_iter()
        .flatten()
        .map(|dir| (dir.join("dxcompiler.dll"), dir.join("dxil.dll")))
        .find(|(dxc_path, dxil_path)| dxc_path.is_file() && dxil_path.is_file())
}

pub async fn create_wgpu_instance() -> wgpu::Instance {
    create_wgpu_instance_sync()
}

pub async fn probe_software_adapter() -> Option<(bool, String)> {
    let instance = create_wgpu_instance().await;

    let force_software_adapter = force_software_wgpu_adapter();
    let hardware_adapter = if force_software_adapter {
        None
    } else {
        instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
            })
            .await
            .ok()
    };

    let adapter = match hardware_adapter {
        Some(adapter) => adapter,
        None => instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: true,
                compatible_surface: None,
            })
            .await
            .ok()?,
    };
    let info = adapter.get_info();
    Some((is_software_wgpu_adapter(&info), info.name))
}

pub const STANDARD_CURSOR_HEIGHT: f32 = 60.0;

fn rounding_type_value(style: CornerStyle) -> f32 {
    match style {
        CornerStyle::Rounded => 0.0,
        CornerStyle::Squircle => 1.0,
    }
}

#[derive(Debug, Clone, Copy, Type)]
pub struct RenderOptions {
    pub camera_size: Option<XY<u32>>,
    pub screen_size: XY<u32>,
    pub preserve_screen_alpha: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskRenderMode {
    Pixelate,
    Highlight,
    Blur,
    Solid,
}

#[derive(Debug, Clone)]
pub struct PreparedMask {
    pub track: u32,
    pub center: XY<f32>,
    pub size: XY<f32>,
    pub feather: f32,
    pub opacity: f32,
    pub effect_size: f32,
    pub darkness: f32,
    pub mode: MaskRenderMode,
    pub output_size: XY<u32>,
}

#[derive(Clone, Copy)]
enum FrameFetch {
    Playback,
    PlaybackInitial,
    Still,
    Offline(OfflineFetch),
}

#[derive(Clone, Copy)]
enum OfflineFetch {
    Export { initial: bool, end: f64 },
    ExactPreview { initial: bool, end: f64 },
}

impl FrameFetch {
    async fn frame(
        self,
        decoder: &AsyncVideoDecoderHandle,
        time: f32,
        track_offset: f32,
    ) -> Result<Option<DecodedFrame>, decoder::ExportDecodeError> {
        match self {
            Self::Playback => Ok(decoder.get_frame(time).await),
            Self::PlaybackInitial | Self::Still => Ok(decoder.get_frame_initial(time).await),
            Self::Offline(OfflineFetch::Export { initial, end }) => {
                decoder
                    .get_frame_for_clip(time, initial, end + f64::from(track_offset))
                    .await
            }
            Self::Offline(OfflineFetch::ExactPreview { initial, end }) => {
                decoder
                    .get_frame_for_exact_preview(time, initial, end + f64::from(track_offset))
                    .await
            }
        }
    }
}

#[derive(Clone)]
pub struct RecordingSegmentDecoders {
    screen: AsyncVideoDecoderHandle,
    /// This clip's screen is the stand-in a blank project starts from, so it
    /// is never drawn; clips imported later show as usual.
    display_placeholder: bool,
    camera: Option<AsyncVideoDecoderHandle>,
    source_video: Option<Arc<SourceVideo>>,
    pub segment_offset: f64,
    transition_readers: Option<Arc<TransitionSideDecoders>>,
}

/// The file an import keeps next to `display.mp4` when the source has
/// chroma a re-encode would subsample. `display.mp4` stays the re-encode, so
/// playback, scrubbing and export read it as before; the settled editor frame
/// reads this one.
pub fn source_video_path(display: &Path) -> PathBuf {
    display.with_file_name("display-source.mp4")
}

/// The screen reader for a segment's kept source video, opened on first use
/// so a session that only plays, scrubs or exports never pays for it.
struct SourceVideo {
    source: DecoderSource,
    force_ffmpeg: bool,
    decoder: tokio::sync::OnceCell<Option<AsyncVideoDecoderHandle>>,
}

impl SourceVideo {
    fn find(display: &DecoderSource, force_ffmpeg: bool) -> Option<Arc<Self>> {
        if display.path.file_name() != Some(std::ffi::OsStr::new("display.mp4")) {
            return None;
        }
        let path = source_video_path(&display.path);
        path.is_file().then(|| {
            Arc::new(Self {
                source: DecoderSource {
                    path,
                    ..display.clone()
                },
                force_ffmpeg,
                decoder: tokio::sync::OnceCell::new(),
            })
        })
    }

    fn reopened(&self) -> Arc<Self> {
        Arc::new(Self {
            source: self.source.clone(),
            force_ffmpeg: self.force_ffmpeg,
            decoder: tokio::sync::OnceCell::new(),
        })
    }

    async fn decoder(&self) -> Option<&AsyncVideoDecoderHandle> {
        self.decoder
            .get_or_init(|| async {
                spawn_screen_decoder(self.source.clone(), self.force_ffmpeg)
                    .await
                    .inspect_err(|error| {
                        tracing::warn!(%error, "Kept source video failed to open; using display");
                    })
                    .ok()
            })
            .await
            .as_ref()
    }
}

/// A second set of readers for this clip, opened on first use, for the
/// outgoing side of a transition between two parts of the same clip. The
/// FFmpeg and Media Foundation readers each hold one position, so two sides
/// read through one reader take each other's frames or seek every frame.
/// The AVAssetReader pool opens readers per position itself and is shared.
struct TransitionSideDecoders {
    screen: DecoderSource,
    camera: Option<DecoderSource>,
    force_ffmpeg: bool,
    decoders: tokio::sync::OnceCell<Option<RecordingSegmentDecoders>>,
}

#[derive(Clone)]
struct DecoderSource {
    path: PathBuf,
    fps: u32,
    offset: f64,
}

async fn spawn_screen_decoder(
    source: DecoderSource,
    force_ffmpeg: bool,
) -> Result<AsyncVideoDecoderHandle, String> {
    spawn_decoder(
        "screen",
        source.path,
        source.fps,
        source.offset,
        force_ffmpeg,
    )
    .await
    .map(|decoder| decoder.with_max_fallback_distance(SCREEN_MAX_FALLBACK_DISTANCE))
    .map_err(|e| format!("Screen:{e}"))
}

async fn spawn_camera_decoder(
    source: DecoderSource,
    force_ffmpeg: bool,
) -> Result<AsyncVideoDecoderHandle, String> {
    spawn_decoder(
        "camera",
        source.path,
        source.fps,
        source.offset,
        force_ffmpeg,
    )
    .await
    .map(|decoder| decoder.with_max_fallback_distance(CAMERA_MAX_FALLBACK_DISTANCE))
    .map_err(|e| format!("Camera:{e}"))
}

fn serves_two_positions(decoder: &AsyncVideoDecoderHandle) -> bool {
    #[cfg(target_os = "macos")]
    if decoder.decoder_status().decoder_type == decoder::DecoderType::AVAssetReader {
        return true;
    }
    let _ = decoder;
    false
}

const SCREEN_MAX_FALLBACK_DISTANCE: u32 = 4;
const CAMERA_MAX_FALLBACK_DISTANCE: u32 = 2;

pub struct SegmentVideoPaths {
    pub display: PathBuf,
    pub camera: Option<PathBuf>,
}

impl RecordingSegmentDecoders {
    pub fn has_camera(&self) -> bool {
        self.camera.is_some()
    }

    pub async fn new(
        _recording_meta: &RecordingMeta,
        meta: &StudioRecordingMeta,
        segment: SegmentVideoPaths,
        segment_i: usize,
        force_ffmpeg: bool,
    ) -> Result<Self, String> {
        let SegmentVideoPaths {
            display: display_path,
            camera: camera_path,
        } = segment;

        let segment_timing::SegmentVideoTiming {
            latest_start_time,
            screen_fps,
            camera_fps,
            screen_offset,
            camera_offset,
        } = segment_timing::segment_video_timing(meta, segment_i);

        // A meta fps of 0 means "not recorded" (recovery fills it in); frame
        // indexing divides by it, so until then decode at the legacy rate.
        let decoder_fps = |fps: u32| if fps == 0 { 30 } else { fps };
        let screen_source = DecoderSource {
            path: display_path,
            fps: decoder_fps(screen_fps),
            offset: screen_offset,
        };
        let camera_source = match camera_path {
            Some(path) => Some(DecoderSource {
                path,
                fps: decoder_fps(camera_fps.ok_or_else(|| "Camera metadata missing".to_string())?),
                offset: camera_offset,
            }),
            None => None,
        };

        // Decoders spawn their own threads and just signal readiness, so screen
        // and camera can always initialize concurrently.
        let camera = async {
            match camera_source.clone() {
                Some(source) => spawn_camera_decoder(source, force_ffmpeg).await.map(Some),
                None => Ok(None),
            }
        };
        let (screen, camera) = tokio::try_join!(
            spawn_screen_decoder(screen_source.clone(), force_ffmpeg),
            camera
        )?;

        Ok(Self {
            screen,
            display_placeholder: meta.segment_hides_display(segment_i),
            camera,
            source_video: SourceVideo::find(&screen_source, force_ffmpeg),
            segment_offset: latest_start_time.unwrap_or(0.0),
            transition_readers: Some(Arc::new(TransitionSideDecoders {
                screen: screen_source,
                camera: camera_source,
                force_ffmpeg,
                decoders: tokio::sync::OnceCell::new(),
            })),
        })
    }

    /// The decoders for the outgoing side of a transition whose incoming
    /// side is read from this clip too. Opens the second readers on first
    /// use; falls back to these decoders if they cannot open.
    pub async fn transition_side(&self) -> &RecordingSegmentDecoders {
        let Some(side) = &self.transition_readers else {
            return self;
        };
        let screen_shared = serves_two_positions(&self.screen);
        let camera_shared = self.camera.as_ref().is_none_or(serves_two_positions);
        if screen_shared && camera_shared && self.source_video.is_none() {
            return self;
        }
        let decoders = side
            .decoders
            .get_or_init(|| async {
                let screen = async {
                    if screen_shared {
                        Ok(self.screen.clone())
                    } else {
                        spawn_screen_decoder(side.screen.clone(), side.force_ffmpeg).await
                    }
                };
                let camera = async {
                    match (&self.camera, &side.camera) {
                        (Some(_), Some(source)) if !camera_shared => {
                            spawn_camera_decoder(source.clone(), side.force_ffmpeg)
                                .await
                                .map(Some)
                        }
                        (camera, _) => Ok(camera.clone()),
                    }
                };
                match tokio::try_join!(screen, camera) {
                    Ok((screen, camera)) => Some(RecordingSegmentDecoders {
                        screen,
                        display_placeholder: self.display_placeholder,
                        camera,
                        source_video: self.source_video.as_ref().map(|video| video.reopened()),
                        segment_offset: self.segment_offset,
                        transition_readers: None,
                    }),
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "Transition decoders failed to open; both sides share one reader"
                        );
                        None
                    }
                }
            })
            .await;
        decoders.as_ref().unwrap_or(self)
    }

    pub async fn get_frames(
        &self,
        segment_time: f32,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
    ) -> Option<DecodedSegmentFrames> {
        self.fetch_frames(
            segment_time,
            needs_camera,
            needs_display,
            offsets,
            FrameFetch::Playback,
        )
        .await
        .ok()
        .flatten()
    }

    pub async fn get_frames_initial(
        &self,
        segment_time: f32,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
    ) -> Option<DecodedSegmentFrames> {
        self.fetch_frames(
            segment_time,
            needs_camera,
            needs_display,
            offsets,
            FrameFetch::PlaybackInitial,
        )
        .await
        .ok()
        .flatten()
    }

    /// A frame the editor shows once the playhead has settled: read from the
    /// kept source video when the segment has one, otherwise the same as
    /// [`Self::get_frames_initial`].
    pub async fn get_frames_still(
        &self,
        segment_time: f32,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
    ) -> Option<DecodedSegmentFrames> {
        self.fetch_frames(
            segment_time,
            needs_camera,
            needs_display,
            offsets,
            FrameFetch::Still,
        )
        .await
        .ok()
        .flatten()
    }

    pub fn has_source_video(&self) -> bool {
        self.source_video.is_some()
    }

    async fn get_offline_frames(
        &self,
        segment_time: f32,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
        fetch: OfflineFetch,
    ) -> Result<Option<DecodedSegmentFrames>, decoder::ExportDecodeError> {
        let exact = matches!(fetch, OfflineFetch::ExactPreview { .. });
        let frames = self
            .fetch_frames(
                segment_time,
                needs_camera,
                needs_display && !(exact && self.display_placeholder),
                offsets,
                FrameFetch::Offline(fetch),
            )
            .await?;
        if exact
            && needs_camera
            && frames
                .as_ref()
                .is_some_and(|frames| frames.segment_has_camera && frames.camera_frame.is_none())
        {
            return Ok(None);
        }
        Ok(frames)
    }

    /// The raw frames the rendered export would composite at the start of the remaining clip,
    /// with the same offline waits, retries and initial-frame recovery.
    #[allow(clippy::too_many_arguments)]
    pub async fn decode_for_export(
        &self,
        remaining: std::ops::Range<f64>,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
        frame_number: u32,
        is_initial_frame: bool,
        fps: u32,
    ) -> Result<Option<DecodedSegmentFrames>, RenderingError> {
        decode_segment_frames_with_retry(
            self,
            remaining.start,
            needs_camera,
            needs_display,
            offsets,
            frame_number,
            OfflineFetch::Export {
                initial: is_initial_frame,
                end: remaining.end,
            },
            fps,
        )
        .await
    }

    async fn fetch_frames(
        &self,
        segment_time: f32,
        needs_camera: bool,
        needs_display: bool,
        offsets: ClipOffsets,
        fetch: FrameFetch,
    ) -> Result<Option<DecodedSegmentFrames>, decoder::ExportDecodeError> {
        let (camera_request_time, recording_time) =
            segment_timing::segment_frame_times(segment_time, self.segment_offset, offsets);
        let (screen_width, screen_height) = self.screen_video_dimensions();
        let screen_size = XY::new(screen_width, screen_height);
        let camera = self
            .camera
            .as_ref()
            .filter(|decoder| decoder.get_time(camera_request_time) >= 0.0);
        let segment_has_camera = camera.is_some();
        let camera = camera.filter(|_| needs_camera);

        if needs_display {
            let screen_decoder = match (&self.source_video, fetch) {
                (Some(video), FrameFetch::Still) => video.decoder().await.unwrap_or(&self.screen),
                _ => &self.screen,
            };
            let (screen, camera) = tokio::join!(
                fetch.frame(screen_decoder, segment_time, 0.0),
                OptionFuture::from(camera.map(|d| fetch.frame(
                    d,
                    camera_request_time,
                    offsets.camera
                )))
            );

            let camera_frame = camera.transpose()?.flatten();
            let screen = screen?;

            if screen.is_none() && !matches!(fetch, FrameFetch::PlaybackInitial | FrameFetch::Still)
            {
                tracing::warn!(segment_time, "screen decoder returned no frame");
            }

            let Some(screen) = screen else {
                return Ok(None);
            };

            Ok(Some(DecodedSegmentFrames {
                screen_size,
                screen_frame: Some(screen),
                camera_frame,
                segment_time,
                recording_time,
                segment_has_camera,
                display_placeholder: self.display_placeholder,
            }))
        } else {
            let camera_frame = OptionFuture::from(
                camera.map(|d| fetch.frame(d, camera_request_time, offsets.camera)),
            )
            .await
            .transpose()?
            .flatten();

            tracing::debug!(
                segment_time,
                "get_frames: skipping display decoding (needs_display=false)"
            );

            Ok(Some(DecodedSegmentFrames {
                screen_size,
                screen_frame: None,
                camera_frame,
                segment_time,
                recording_time,
                segment_has_camera,
                display_placeholder: self.display_placeholder,
            }))
        }
    }

    pub fn screen_decoder_status(&self) -> &decoder::DecoderStatus {
        self.screen.decoder_status()
    }

    pub fn camera_decoder_status(&self) -> Option<&decoder::DecoderStatus> {
        self.camera
            .as_ref()
            .map(AsyncVideoDecoderHandle::decoder_status)
    }

    pub fn prefer_sequential_access(&self) {
        self.screen.prefer_sequential_access();
        if let Some(camera) = &self.camera {
            camera.prefer_sequential_access();
        }
    }

    pub fn screen_video_dimensions(&self) -> (u32, u32) {
        self.screen.video_dimensions()
    }

    pub fn camera_video_dimensions(&self) -> Option<(u32, u32)> {
        self.camera.as_ref().map(|c| c.video_dimensions())
    }
}

#[derive(thiserror::Error, Debug)]
pub enum RenderingError {
    #[error("No GPU adapter found")]
    NoAdapter,
    #[cfg(target_os = "windows")]
    #[error(
        "No GPU adapter found. dxcompiler.dll and dxil.dll are missing from {directory}, and Cap needs both next to its executable to render without a hardware GPU. Reinstall Cap to restore them."
    )]
    BundledShaderCompilerMissing { directory: String },
    #[error("Project overlays require ordinary editor loading")]
    PreparingOverlayContent,
    #[error("No segments available in recording")]
    NoSegments,
    #[error(
        "The timeline uses recording segment {segment}, but the recording only has {available}"
    )]
    MissingRecordingSegment { segment: u32, available: usize },
    #[error("Timeline clip {index} has an invalid {field}: {value}")]
    InvalidTimelineSegment {
        index: usize,
        field: &'static str,
        value: f64,
    },
    #[error(transparent)]
    RequestDeviceFailed(#[from] wgpu::RequestDeviceError),
    #[error("Failed to wait for buffer mapping")]
    BufferMapWaitingFailed,
    #[error(transparent)]
    BufferMapFailed(#[from] wgpu::BufferAsyncError),
    #[error(
        "Not enough memory to read back frame {frame_number}. Close other apps or lower the export resolution and try again."
    )]
    ReadbackAllocationFailed { frame_number: u32 },
    #[error("Sending frame to channel failed")]
    ChannelSendFrameFailed(#[from] mpsc::error::SendError<(RenderedFrame, u32)>),
    #[error("Sending NV12 frame to channel failed")]
    ChannelSendNv12FrameFailed(#[from] mpsc::error::SendError<(Nv12RenderedFrame, u32)>),
    #[error("Failed to load image: {0}")]
    ImageLoadError(String),
    #[error("Error polling wgpu: {0}")]
    PollError(#[from] wgpu::PollError),
    #[error("Failed to upload display frame {frame_number} at recording time {recording_time}")]
    DisplayFrameUploadFailed {
        frame_number: u32,
        recording_time: f32,
    },
    #[error("Failed to create preview surface: {0}")]
    Surface(String),
    #[error(
        "Camera background blur is unavailable. Export stopped to avoid showing your unblurred camera. Try again, or turn Background Blur off in the editor to export without it."
    )]
    CameraBlurUnavailable,
    #[error(
        "Failed to decode video frames. The recording may be corrupted or incomplete. Try re-recording or contact support if the issue persists."
    )]
    FrameDecodeFailed {
        frame_number: u32,
        consecutive_failures: u32,
    },
    #[error(
        "Export stopped because frame {frame_number} took more than {waited_secs} seconds to decode. Close other apps that are using the computer heavily and try again."
    )]
    FrameDecodeStalled { frame_number: u32, waited_secs: u64 },
    #[error(
        "Export stopped because frame {frame_number} of the recording could not be decoded. The recording may be damaged."
    )]
    FrameUndecodable { frame_number: u32 },
    #[error(
        "Export stopped because frame {frame_number} was lost while rendering. Try exporting again."
    )]
    ExportFrameLost { frame_number: u32 },
}

impl RenderingError {
    fn export_decode(frame_number: u32, error: decoder::ExportDecodeError) -> Self {
        match error {
            decoder::ExportDecodeError::Stalled { waited } => Self::FrameDecodeStalled {
                frame_number,
                waited_secs: waited.as_secs(),
            },
            decoder::ExportDecodeError::Failed => Self::FrameUndecodable { frame_number },
        }
    }
}

pub struct RenderSegment {
    pub cursor: Arc<CursorEvents>,
    pub hover_changes: Arc<HoverChanges>,
    pub keyboard: Arc<cap_project::KeyboardEvents>,
    pub decoders: RecordingSegmentDecoders,
    pub render_display: bool,
}

pub fn timeline_tail_clip(project: &ProjectConfiguration, time: f64) -> Option<usize> {
    let timeline = project.timeline.as_ref()?;
    (time >= timeline.video_duration() && time < timeline.duration()).then(|| {
        timeline
            .segments
            .last()
            .map_or(0, |segment| segment.recording_clip as usize)
    })
}

pub fn timeline_frame_source(
    project: &ProjectConfiguration,
    time: f64,
) -> Option<(Option<f64>, usize)> {
    timeline_frame_range(project, time).map(|(range, clip)| (range.map(|range| range.start), clip))
}

fn timeline_frame_range(
    project: &ProjectConfiguration,
    time: f64,
) -> Option<(Option<std::ops::Range<f64>>, usize)> {
    if let Some((source_time, segment)) = project.get_segment_time(time) {
        return Some((
            Some(source_time..segment.end),
            segment.recording_clip as usize,
        ));
    }
    timeline_tail_clip(project, time).map(|clip| (None, clip))
}

fn active_timeline_segment_index(project: &ProjectConfiguration, time: f64) -> Option<usize> {
    let timeline = project.timeline.as_ref()?;
    let source = match timeline.get_frame_mapping(time)? {
        TimelineFrameMapping::Single { source, .. } | TimelineFrameMapping::Hold { source, .. } => {
            source
        }
        TimelineFrameMapping::Transition { incoming, .. } => incoming,
    };
    Some(source.segment_index)
}

fn clip_span_fingerprint(
    clip_index: usize,
    timeline_segment: Option<usize>,
    base: frame_spans::Fingerprint,
) -> frame_spans::Fingerprint {
    let mut hasher = frame_spans::FingerprintHasher::new();
    hasher.write_u64(clip_index as u64);
    hasher.write_u64(timeline_segment.map_or(u64::MAX, |index| index as u64));
    base.write_to(&mut hasher);
    hasher.finish()
}

fn validate_timeline(
    project: &ProjectConfiguration,
    available: usize,
) -> Result<(), RenderingError> {
    let Some(timeline) = &project.timeline else {
        return Ok(());
    };
    for (index, segment) in timeline.segments.iter().enumerate() {
        if segment.recording_clip as usize >= available {
            return Err(RenderingError::MissingRecordingSegment {
                segment: segment.recording_clip,
                available,
            });
        }
        let invalid = |field, value| RenderingError::InvalidTimelineSegment {
            index,
            field,
            value,
        };
        if !segment.start.is_finite() {
            return Err(invalid("start", segment.start));
        }
        // Rounding in trim edits can leave a zero-length clip's end a hair
        // before its start; only a clip that genuinely runs backwards fails.
        if !segment.end.is_finite() || segment.end < segment.start - 1e-6 {
            return Err(invalid("end", segment.end));
        }
        if !segment.timescale.is_finite() || segment.timescale <= 0.0 {
            return Err(invalid("speed", segment.timescale));
        }
    }
    Ok(())
}

/// Whether an export of `project` can draw a composite layer that needs the
/// full pipeline ([`CompositeVideoFrameUniforms::uses_layer_filters`]). False
/// only for a project with none of what can: Enhance, a visible camera, a
/// decorative frame, zooms, scenes, clip transitions, titles, style or 3D
/// camera segments, or a screen drawn more than 2x smaller than its source.
/// A project this gets wrong still renders the same pixels: its first draw
/// that needs the full pipeline compiles it.
pub(crate) fn export_may_need_layer_filters(
    options: &RenderOptions,
    project: &ProjectConfiguration,
    resolution_base: XY<u32>,
    screen_sizes: &[XY<u32>],
    has_camera: bool,
    software_adapter: bool,
) -> bool {
    let enhances = !software_adapter
        && !options.preserve_screen_alpha
        && project.screen_enhancement.effective_strength() > 0.0;
    let framed = project
        .background
        .frame
        .as_ref()
        .is_some_and(FrameConfiguration::is_active);
    let camera_shown = has_camera && !project.camera.hide;
    let animated = project.timeline.as_ref().is_some_and(|timeline| {
        // Every track, so a new one doesn't compile until it has a decision.
        let cap_project::TimelineConfiguration {
            // Zoom blur, or they move or resize the screen and camera
            // (titles through their takeover layouts).
            zoom_segments,
            scene_segments,
            transitions,
            text_segments,
            style_segments,
            camera3d_segments,
            // Drawn by their own layers, or not drawn.
            segments: _,
            mask_segments: _,
            caption_segments: _,
            keyboard_segments: _,
            audio_segments: _,
            image_segments: _,
            shape_segments: _,
        } = timeline;
        !zoom_segments.is_empty()
            || !scene_segments.is_empty()
            || !transitions.is_empty()
            || !text_segments.is_empty()
            || !style_segments.is_empty()
            || !camera3d_segments.is_empty()
    });
    if enhances || framed || camera_shown || animated {
        return true;
    }
    let crop = ProjectUniforms::get_crop(options, project)
        .size
        .map(f64::from);
    let screen_size = options.screen_size.map(f64::from);
    screen_sizes.iter().any(|&source_size| {
        let layout =
            ProjectUniforms::display_layout(options, project, resolution_base, source_size);
        let shrink = crop * source_size.map(f64::from) / screen_size / layout.content_size;
        // Written so NaN counts as shrunk.
        !(shrink.x <= 2.0 && shrink.y <= 2.0)
    })
}

fn export_segments_may_need_layer_filters(
    constants: &RenderVideoConstants,
    project: &ProjectConfiguration,
    resolution_base: XY<u32>,
    render_segments: &[RenderSegment],
) -> bool {
    let screen_sizes: Vec<XY<u32>> = render_segments
        .iter()
        .map(|segment| {
            let (width, height) = segment.decoders.screen_video_dimensions();
            XY::new(width, height)
        })
        .collect();
    let has_camera = render_segments
        .iter()
        .any(|segment| segment.decoders.camera_video_dimensions().is_some());
    export_may_need_layer_filters(
        &constants.options,
        project,
        resolution_base,
        &screen_sizes,
        has_camera,
        constants.is_software_adapter,
    )
}

pub enum FrameSelection {
    Export(Option<FrameWindows>),
    Exact(FrameWindows),
}

impl From<Option<FrameWindows>> for FrameSelection {
    fn from(windows: Option<FrameWindows>) -> Self {
        Self::Export(windows)
    }
}

impl FrameSelection {
    fn fetch(&self, initial: bool, end: f64) -> OfflineFetch {
        match self {
            Self::Export(_) => OfflineFetch::Export { initial, end },
            Self::Exact(_) => OfflineFetch::ExactPreview { initial, end },
        }
    }

    fn windows(&self, total_frames: u32) -> FrameWindows {
        match self {
            Self::Export(None) => FrameWindows::all(total_frames),
            Self::Export(Some(windows)) | Self::Exact(windows) => {
                windows.clone().clamped_to(total_frames)
            }
        }
    }

    fn check_decode(
        &self,
        frame_number: u32,
        decoded: bool,
        transition_ready: bool,
    ) -> Result<(), RenderingError> {
        if matches!(self, Self::Exact(_)) && !(decoded && transition_ready) {
            return Err(RenderingError::FrameUndecodable { frame_number });
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn render_video_to_channel(
    constants: &RenderVideoConstants,
    project: &ProjectConfiguration,
    sender: mpsc::Sender<(RenderedFrame, u32)>,
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    render_segments: Vec<RenderSegment>,
    fps: u32,
    resolution_base: XY<u32>,
    recordings: &ProjectRecordingsMeta,
    selection: impl Into<FrameSelection>,
    owned_frames: bool,
) -> Result<(), RenderingError> {
    ffmpeg::init().unwrap();
    validate_timeline(project, render_segments.len())?;

    let project = &Arc::new(project.clone());
    let start_time = Instant::now();

    let duration = get_duration(recordings, recording_meta, meta, project);

    let total_frames = (fps as f64 * duration).ceil() as u32;
    let selection = selection.into();
    let frame_windows = selection.windows(total_frames);

    let cursor_smoothing =
        (!project.cursor.raw).then_some(spring_mass_damper::SpringMassDamperSimulationConfig {
            tension: project.cursor.tension,
            mass: project.cursor.mass,
            friction: project.cursor.friction,
        });

    let click_spring = project.cursor.click_spring_config();

    let precomputed_cursor_timelines: Vec<Arc<PrecomputedCursorTimeline>> = render_segments
        .iter()
        .map(|segment| {
            PrecomputedCursorTimeline::shared_with_arc(
                &segment.cursor,
                &segment.hover_changes,
                cursor_smoothing,
                Some(click_spring),
                CursorAnchors::from_config(&project.cursor),
            )
        })
        .collect();

    let mut zoom_timelines: Vec<ZoomTransformTimeline> = render_segments
        .iter()
        .enumerate()
        .map(|(recording_clip, segment)| {
            ZoomTransformTimeline::from_project_for_clip(
                project,
                &segment.cursor,
                duration,
                constants.options.screen_size,
                constants
                    .options
                    .camera_size
                    .filter(|_| segment.decoders.has_camera()),
                recording_clip as u32,
            )
        })
        .collect();
    let mut outgoing_zoom_timelines = project
        .timeline
        .as_ref()
        .is_some_and(|timeline| !timeline.transitions.is_empty())
        .then(|| {
            render_segments
                .iter()
                .enumerate()
                .map(|(recording_clip, segment)| {
                    ZoomTransformTimeline::from_project_for_outgoing_clip(
                        project,
                        &segment.cursor,
                        duration,
                        constants.options.screen_size,
                        constants
                            .options
                            .camera_size
                            .filter(|_| segment.decoders.has_camera()),
                        recording_clip as u32,
                    )
                })
                .collect::<Vec<_>>()
        });

    let mut next_frame = frame_windows.first();
    let mut frames_rendered = 0u32;
    let mut last_frame_number = 0u32;

    let mut frame_renderer = FrameRenderer::new(constants);
    frame_renderer.use_export_deadlines();
    if owned_frames {
        frame_renderer.deliver_owned_frames();
    }
    let mut span_tracker = frame_spans::FrameSpanTracker::new();
    let mut last_clip_identity: Option<(usize, Option<usize>)> = None;
    let mut last_was_transition = false;

    let mut layers = RendererLayers::new_for_project_export(
        constants,
        project,
        resolution_base,
        &render_segments,
    );

    if let Some(first_segment) = render_segments.first() {
        let (screen_w, screen_h) = first_segment.decoders.screen_video_dimensions();
        let camera_dims = first_segment.decoders.camera_video_dimensions();
        layers.prepare_for_video_dimensions(
            &constants.device,
            screen_w,
            screen_h,
            camera_dims.map(|(w, _)| w),
            camera_dims.map(|(_, h)| h),
        );
    }

    let needs_camera = project.requires_camera();
    let mut last_successful_frame: Option<RenderedFrame> = None;
    let mut consecutive_failures = 0u32;
    const MAX_CONSECUTIVE_FAILURES: u32 = 200;

    let mut prefetched_decode: Option<PrefetchedDecode> = None;
    let mut in_flight = InFlightFrame::default();

    loop {
        let Some(current_frame_number) = next_frame else {
            break;
        };

        let frame_time = current_frame_number as f64 / fps as f64;
        let transition_mapping = project.timeline.as_ref().and_then(|timeline| {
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

        let Some((source_range, segment_clip_index)) = timeline_frame_range(project, frame_time)
        else {
            break;
        };
        let segment_index = active_timeline_segment_index(project, frame_time);
        let clip_identity = (segment_clip_index, segment_index);
        if last_clip_identity != Some(clip_identity) {
            last_clip_identity = Some(clip_identity);
            // A new clip can start at the previous clip's recording time, so
            // cached layer frames must be cleared to upload the new picture.
            layers.reset_frame_state();
        }
        let in_transition = transition_mapping.is_some();
        if last_was_transition && !in_transition {
            layers.reset_frame_state();
        }
        last_was_transition = in_transition;

        let clip_config = project
            .clips
            .iter()
            .find(|v| v.index as usize == segment_clip_index);

        next_frame = frame_windows.next_after(current_frame_number);
        last_frame_number = current_frame_number;
        frames_rendered += 1;

        let render_segment = render_segments.get(segment_clip_index).ok_or(
            RenderingError::MissingRecordingSegment {
                segment: segment_clip_index as u32,
                available: render_segments.len(),
            },
        )?;
        let is_initial_frame = current_frame_number == 0 || last_successful_frame.is_none();

        let zoom_until = (current_frame_number as f32 + 1.0) / fps as f32;
        zoom_timelines[segment_clip_index].ensure_precomputed_until(zoom_until);
        if let Some(timelines) = &mut outgoing_zoom_timelines {
            timelines[segment_clip_index].ensure_precomputed_until(zoom_until);
        }

        let incoming_decode = async {
            let Some(segment) = source_range.as_ref() else {
                return Ok(Some(DecodedSegmentFrames::timeline_tail(
                    constants.options.screen_size,
                )));
            };
            if let Some((pf_num, _pf_time, pf_clip, pf_result)) = prefetched_decode.take() {
                if pf_num == current_frame_number && pf_clip == segment_clip_index {
                    pf_result
                } else {
                    decode_segment_frames_with_retry(
                        &render_segment.decoders,
                        segment.start,
                        needs_camera && render_segment.render_display,
                        render_segment.render_display,
                        clip_config.map(|v| v.offsets).unwrap_or_default(),
                        current_frame_number,
                        selection.fetch(is_initial_frame, segment.end),
                        fps,
                    )
                    .await
                }
            } else {
                decode_segment_frames_with_retry(
                    &render_segment.decoders,
                    segment.start,
                    needs_camera && render_segment.render_display,
                    render_segment.render_display,
                    clip_config.map(|v| v.offsets).unwrap_or_default(),
                    current_frame_number,
                    selection.fetch(is_initial_frame, segment.end),
                    fps,
                )
                .await
            }
        };
        let (segment_frames, outgoing_frames) = if let Some((outgoing, _, _)) = transition_mapping {
            let (incoming, outgoing) = tokio::join!(
                incoming_decode,
                decode_transition_outgoing_frames(
                    project,
                    &render_segments,
                    outgoing,
                    segment_clip_index,
                    needs_camera,
                    current_frame_number,
                    selection.fetch(is_initial_frame, outgoing.segment.end),
                    fps,
                )
            );
            (incoming, outgoing?)
        } else {
            (incoming_decode.await, None)
        };
        let segment_frames = segment_frames?;
        selection.check_decode(
            current_frame_number,
            segment_frames.is_some(),
            transition_mapping.is_none() || outgoing_frames.is_some(),
        )?;

        if let Some(segment_frames) = segment_frames {
            consecutive_failures = 0;

            let zoom_timeline = &zoom_timelines[segment_clip_index];
            let precomputed_cursor = &precomputed_cursor_timelines[segment_clip_index];

            let uniforms = ProjectUniforms::new_with_precomputed_cursor(
                constants,
                project,
                current_frame_number,
                fps,
                resolution_base,
                &render_segment.cursor,
                &segment_frames,
                duration,
                zoom_timeline,
                precomputed_cursor,
            )
            .with_quality(RenderQuality::Export);

            let mut next_prefetch_meta: Option<(u32, f64, usize)> = None;
            let prefetch_future = if let Some(next_frame_number) = next_frame
                && next_frame_number == current_frame_number + 1
            {
                if let Some((next_seg_time, next_segment)) =
                    project.get_segment_time(next_frame_number as f64 / fps as f64)
                {
                    let next_clip_index = next_segment.recording_clip as usize;
                    next_prefetch_meta = Some((next_frame_number, next_seg_time, next_clip_index));
                    let next_render_segment = &render_segments[next_clip_index];
                    let next_clip_config = project
                        .clips
                        .iter()
                        .find(|v| v.index == next_segment.recording_clip);
                    let next_is_initial = last_successful_frame.is_none();

                    Some(decode_segment_frames_with_retry(
                        &next_render_segment.decoders,
                        next_seg_time,
                        needs_camera && next_render_segment.render_display,
                        next_render_segment.render_display,
                        next_clip_config.map(|v| v.offsets).unwrap_or_default(),
                        next_frame_number,
                        selection.fetch(next_is_initial, next_segment.end),
                        fps,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

            let spans_enabled = frame_spans::enabled();
            let defer_prepared_layers = spans_enabled && uniforms.has_prepared_dynamic_layers();
            let span_key = (spans_enabled && !in_transition).then(|| frame_spans::FrameSpanKey {
                fingerprint: clip_span_fingerprint(
                    segment_clip_index,
                    segment_index,
                    uniforms.frame_span_fingerprint(
                        &segment_frames,
                        &render_segment.cursor,
                        render_segment.render_display,
                    ),
                ),
                render_display: render_segment.render_display,
                screen_frame: segment_frames.screen_frame.clone(),
                camera_frame: segment_frames.camera_frame.clone(),
            });
            let span_static = spans_enabled
                && transition_mapping.is_none()
                && (last_successful_frame.is_some() || in_flight.has_pending())
                && span_key
                    .as_ref()
                    .is_some_and(|key| span_tracker.is_identical(key));
            let allow_prepared_span_skip = span_static && defer_prepared_layers;
            if span_static && !defer_prepared_layers {
                if let Some(prefetch) = prefetch_future {
                    let decoded = prefetch.await;
                    if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                        next_prefetch_meta
                    {
                        prefetched_decode =
                            Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                    }
                }
                if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline().await)?
                    && frame.width > 0
                    && frame.height > 0
                {
                    last_successful_frame = Some(frame.clone());
                    sender.send((frame, current_frame_number)).await?;
                }
                if let Some(ref last_frame) = last_successful_frame {
                    let held = held_rgba_frame(last_frame, current_frame_number, fps);
                    last_successful_frame = Some(held.clone());
                    span_tracker.note_identical_skip();
                    frame_spans::note_full_frame_skip();
                    sender.send((held, current_frame_number)).await?;
                }
                continue;
            }

            let render_result = if let Some((outgoing, kind, progress)) = transition_mapping {
                let render_future = render_transition_rgba(
                    TransitionExportContext {
                        constants,
                        project,
                        render_segments: &render_segments,
                        outgoing_zoom_timelines: outgoing_zoom_timelines
                            .as_mut()
                            .expect("transition zoom timelines are initialized"),
                        precomputed_cursor_timelines: &precomputed_cursor_timelines,
                        current_frame_number,
                        fps,
                        resolution_base,
                        duration,
                    },
                    &mut frame_renderer,
                    &mut layers,
                    (outgoing, outgoing_frames),
                    kind,
                    progress,
                    TransitionRenderInput {
                        segment_frames,
                        uniforms,
                        cursor: &render_segment.cursor,
                        render_display: render_segment.render_display,
                    },
                );
                if let Some(prefetch) = prefetch_future {
                    let (render, decoded) = tokio::join!(render_future, prefetch);
                    if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                        next_prefetch_meta
                    {
                        prefetched_decode =
                            Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                    }
                    render.map(SpanRenderOutcome::Frame)
                } else {
                    render_future.await.map(SpanRenderOutcome::Frame)
                }
            } else if let Some(prefetch) = prefetch_future {
                let (render, decoded) = tokio::join!(
                    frame_renderer.render_span(
                        segment_frames,
                        uniforms,
                        &render_segment.cursor,
                        render_segment.render_display,
                        &mut layers,
                        allow_prepared_span_skip,
                    ),
                    prefetch
                );

                if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                    next_prefetch_meta
                {
                    prefetched_decode =
                        Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                }

                render
            } else {
                frame_renderer
                    .render_span(
                        segment_frames,
                        uniforms,
                        &render_segment.cursor,
                        render_segment.render_display,
                        &mut layers,
                        allow_prepared_span_skip,
                    )
                    .await
            };

            if layers.camera_blur_unavailable {
                return Err(RenderingError::CameraBlurUnavailable);
            }

            if matches!(render_result, Ok(SpanRenderOutcome::Frame(_)))
                && let Some(key) = span_key
            {
                span_tracker.record_rendered(key);
            }

            match render_result {
                Ok(SpanRenderOutcome::Skipped) => {
                    if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline().await)?
                        && frame.width > 0
                        && frame.height > 0
                    {
                        last_successful_frame = Some(frame.clone());
                        sender.send((frame, current_frame_number)).await?;
                    }
                    if let Some(ref last_frame) = last_successful_frame {
                        let held = held_rgba_frame(last_frame, current_frame_number, fps);
                        last_successful_frame = Some(held.clone());
                        span_tracker.note_identical_skip();
                        frame_spans::note_full_frame_skip();
                        frame_spans::note_prepared_frame_skip();
                        sender.send((held, current_frame_number)).await?;
                    }
                    continue;
                }
                Ok(SpanRenderOutcome::Frame(Some(frame)))
                    if frame.width > 0 && frame.height > 0 =>
                {
                    in_flight.rendered(current_frame_number, Some(frame.frame_number))?;
                    last_successful_frame = Some(frame.clone());
                    sender.send((frame, current_frame_number)).await?;
                }
                Ok(SpanRenderOutcome::Frame(Some(frame)))
                    if matches!(selection, FrameSelection::Exact(_)) =>
                {
                    return Err(RenderingError::ExportFrameLost {
                        frame_number: frame.frame_number,
                    });
                }
                Ok(SpanRenderOutcome::Frame(Some(frame))) => {
                    in_flight.rendered(current_frame_number, Some(frame.frame_number))?;
                    tracing::warn!(
                        frame_number = frame.frame_number,
                        "Rendered frame has zero dimensions"
                    );
                    if let Some(ref last_frame) = last_successful_frame {
                        let fallback = last_frame.held_as(frame.frame_number, fps);
                        sender.send((fallback, current_frame_number)).await?;
                    }
                }
                Ok(SpanRenderOutcome::Frame(None)) => {
                    in_flight.rendered(current_frame_number, None)?
                }
                Err(e) if matches!(selection, FrameSelection::Exact(_)) => return Err(e),
                Err(e @ RenderingError::ReadbackAllocationFailed { .. }) => return Err(e),
                Err(e) => {
                    tracing::error!(
                        frame_number = current_frame_number,
                        error = %e,
                        "Frame rendering failed"
                    );
                    if last_successful_frame.is_none() {
                        return Err(e);
                    }
                    // A substitute must not overtake the frame still in the GPU.
                    if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline().await)?
                        && frame.width > 0
                        && frame.height > 0
                    {
                        last_successful_frame = Some(frame.clone());
                        sender.send((frame, current_frame_number)).await?;
                    }
                    if let Some(ref last_frame) = last_successful_frame {
                        let fallback = last_frame.held_as(current_frame_number, fps);
                        sender.send((fallback, current_frame_number)).await?;
                    }
                }
            }
        } else {
            consecutive_failures += 1;

            if last_successful_frame.is_none()
                && consecutive_failures >= MAX_INITIAL_CONSECUTIVE_FAILURES
            {
                tracing::error!(
                    frame_number = current_frame_number,
                    consecutive_failures = consecutive_failures,
                    max_retries = DECODE_MAX_RETRIES_INITIAL,
                    "No initial frame could be decoded - aborting export"
                );
                return Err(RenderingError::FrameDecodeFailed {
                    frame_number: current_frame_number,
                    consecutive_failures,
                });
            }

            if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                tracing::error!(
                    frame_number = current_frame_number,
                    consecutive_failures = consecutive_failures,
                    "Too many consecutive frame failures - aborting export"
                );
                return Err(RenderingError::FrameDecodeFailed {
                    frame_number: current_frame_number,
                    consecutive_failures,
                });
            }

            if last_successful_frame.is_some() {
                tracing::warn!(
                    frame_number = current_frame_number,
                    segment_time = source_range.as_ref().map(|range| range.start),
                    consecutive_failures = consecutive_failures,
                    max_retries = if is_initial_frame {
                        DECODE_MAX_RETRIES_INITIAL
                    } else {
                        DECODE_MAX_RETRIES_STEADY
                    },
                    "Frame decode failed after retries - using previous frame"
                );
                // A substitute must not overtake the frame still in the GPU.
                if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline().await)?
                    && frame.width > 0
                    && frame.height > 0
                {
                    last_successful_frame = Some(frame.clone());
                    sender.send((frame, current_frame_number)).await?;
                }
                if let Some(ref last_frame) = last_successful_frame {
                    let fallback = last_frame.held_as(current_frame_number, fps);
                    sender.send((fallback, current_frame_number)).await?;
                }
            } else {
                tracing::error!(
                    frame_number = current_frame_number,
                    segment_time = source_range.as_ref().map(|range| range.start),
                    max_retries = if is_initial_frame {
                        DECODE_MAX_RETRIES_INITIAL
                    } else {
                        DECODE_MAX_RETRIES_STEADY
                    },
                    "First frame decode failed after retries - cannot continue"
                );
                continue;
            }
        }
    }

    if let Some(final_frame) = in_flight.drain(frame_renderer.flush_pipeline().await)?
        && final_frame.width > 0
        && final_frame.height > 0
    {
        sender.send((final_frame, last_frame_number)).await?;
    }

    let total_time = start_time.elapsed();
    tracing::info!(
        frames = frames_rendered,
        elapsed_secs = format!("{:.2}", total_time.as_secs_f32()),
        "Render complete"
    );

    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// Escape hatch for the export zero-copy VideoToolbox path: when set, the
/// renderer reads NV12 frames back to CPU and the encoder consumes software
/// frames, exactly as before the IOSurface path existed.
#[cfg(target_os = "macos")]
pub fn zero_copy_export_disabled() -> bool {
    std::env::var("CAP_EXPORT_DISABLE_ZERO_COPY").is_ok_and(|value| {
        matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Cumulative wall time per stage of the NV12 export loop (µs), for finding
/// which stage a render slot waits on. Off unless CAP_RENDER_LOOP_STATS=1;
/// `take` reads and resets.
pub mod loop_stats {
    use std::sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    };

    pub static DECODE: AtomicU64 = AtomicU64::new(0);
    pub static RENDER: AtomicU64 = AtomicU64::new(0);
    pub static PREFETCH: AtomicU64 = AtomicU64::new(0);
    pub static JOIN: AtomicU64 = AtomicU64::new(0);
    pub static SEND: AtomicU64 = AtomicU64::new(0);
    pub static FRAMES: AtomicU64 = AtomicU64::new(0);

    pub fn enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var("CAP_RENDER_LOOP_STATS").as_deref() == Ok("1"))
    }

    pub fn add(counter: &AtomicU64, elapsed: std::time::Duration) {
        if enabled() {
            counter.fetch_add(elapsed.as_micros() as u64, Ordering::Relaxed);
        }
    }

    /// [decode wait, render, next-frame decode, render+decode join, send wait, frames]
    pub fn take() -> [u64; 6] {
        [&DECODE, &RENDER, &PREFETCH, &JOIN, &SEND, &FRAMES]
            .map(|counter| counter.swap(0, Ordering::Relaxed))
    }
}

/// Layer pipelines take ~0.25-0.5 s to build per render. A process that
/// renders many ranges of the same project (a render-farm engine) can set a
/// key naming that project; successful renders then hand their layers to the
/// next render with the same key on the same device. Layers cache per-project
/// assets (cursor images, backgrounds) under ids that are only unique within
/// a recording, so they are never shared across keys.
static LAYERS_REUSE_KEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static LAYERS_POOL: std::sync::Mutex<Vec<(wgpu::Device, String, RendererLayers)>> =
    std::sync::Mutex::new(Vec::new());

pub fn set_layers_reuse_key(key: Option<String>) {
    if let Ok(mut current) = LAYERS_REUSE_KEY.lock() {
        *current = key;
    }
}

/// Key of never-used layers: they hold no project state, so any project
/// may take them.
const SPARE_LAYERS: &str = "\0spare";

fn take_pooled_layers(device: &wgpu::Device, key: &str) -> Option<RendererLayers> {
    let mut pool = LAYERS_POOL.lock().ok()?;
    // Layers for other projects will not be asked for again.
    pool.retain(|(_, pooled_key, _)| pooled_key == key || pooled_key == SPARE_LAYERS);
    let index = pool
        .iter()
        .position(|(owner, pooled_key, _)| owner == device && pooled_key == key)
        .or_else(|| pool.iter().position(|(owner, _, _)| owner == device))?;
    Some(pool.swap_remove(index).2)
}

/// Builds a fresh set of layers for the next project's first render, off
/// its critical path (an idle engine calls this between tasks).
pub fn prebuild_spare_layers(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    adapter: &wgpu::AdapterInfo,
    is_software_adapter: bool,
) {
    let has_spare = LAYERS_POOL.lock().is_ok_and(|pool| {
        pool.iter()
            .any(|(owner, key, _)| owner == device && key == SPARE_LAYERS)
    });
    if has_spare {
        return;
    }
    // No project yet, so the full pipeline compiles in the background.
    let layers = RendererLayers::new_for_export(device, queue, is_software_adapter, adapter, true);
    return_pooled_layers(device.clone(), SPARE_LAYERS.to_string(), layers);
}

fn return_pooled_layers(device: wgpu::Device, key: String, layers: RendererLayers) {
    if let Ok(mut pool) = LAYERS_POOL.lock() {
        pool.push((device, key, layers));
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn render_video_to_channel_nv12(
    constants: &RenderVideoConstants,
    project: &ProjectConfiguration,
    sender: mpsc::Sender<(Nv12RenderedFrame, u32)>,
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    render_segments: Vec<RenderSegment>,
    fps: u32,
    resolution_base: XY<u32>,
    recordings: &ProjectRecordingsMeta,
    frame_windows: Option<FrameWindows>,
    stop_after_frames_sent: Option<u32>,
    startup_breakdown_ms: Option<Arc<Mutex<Option<Nv12RenderStartupBreakdownMs>>>>,
) -> Result<(), RenderingError> {
    render_video_to_channel_nv12_impl(
        constants,
        project,
        sender,
        recording_meta,
        meta,
        render_segments,
        fps,
        resolution_base,
        recordings,
        frame_windows,
        stop_after_frames_sent,
        startup_breakdown_ms,
        frame_spans::enabled(),
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn render_video_to_channel_nv12_impl(
    constants: &RenderVideoConstants,
    project: &ProjectConfiguration,
    sender: mpsc::Sender<(Nv12RenderedFrame, u32)>,
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    render_segments: Vec<RenderSegment>,
    fps: u32,
    resolution_base: XY<u32>,
    recordings: &ProjectRecordingsMeta,
    frame_windows: Option<FrameWindows>,
    stop_after_frames_sent: Option<u32>,
    startup_breakdown_ms: Option<Arc<Mutex<Option<Nv12RenderStartupBreakdownMs>>>>,
    span_optimizations: bool,
    force_cpu_readback: bool,
) -> Result<(), RenderingError> {
    let _ = force_cpu_readback;
    let project = &Arc::new(project.clone());
    let ffmpeg_init_start = Instant::now();
    ffmpeg::init().unwrap();
    let ffmpeg_init_ms = ffmpeg_init_start.elapsed().as_millis() as u64;
    validate_timeline(project, render_segments.len())?;

    let start_time = Instant::now();

    let duration = get_duration(recordings, recording_meta, meta, project);

    let total_frames = (fps as f64 * duration).ceil() as u32;
    let frame_windows = frame_windows
        .unwrap_or_else(|| FrameWindows::all(total_frames))
        .clamped_to(total_frames);

    let cursor_smoothing =
        (!project.cursor.raw).then_some(spring_mass_damper::SpringMassDamperSimulationConfig {
            tension: project.cursor.tension,
            mass: project.cursor.mass,
            friction: project.cursor.friction,
        });

    let click_spring = project.cursor.click_spring_config();

    let precomputed_cursor_timelines: Vec<Arc<PrecomputedCursorTimeline>> = render_segments
        .iter()
        .map(|segment| {
            PrecomputedCursorTimeline::shared_with_arc(
                &segment.cursor,
                &segment.hover_changes,
                cursor_smoothing,
                Some(click_spring),
                CursorAnchors::from_config(&project.cursor),
            )
        })
        .collect();

    let zoom_build_start = Instant::now();
    let mut zoom_timelines: Vec<ZoomTransformTimeline> = render_segments
        .iter()
        .enumerate()
        .map(|(recording_clip, segment)| {
            ZoomTransformTimeline::from_project_for_clip(
                project,
                &segment.cursor,
                duration,
                constants.options.screen_size,
                constants
                    .options
                    .camera_size
                    .filter(|_| segment.decoders.has_camera()),
                recording_clip as u32,
            )
        })
        .collect();
    let mut outgoing_zoom_timelines = project
        .timeline
        .as_ref()
        .is_some_and(|timeline| !timeline.transitions.is_empty())
        .then(|| {
            render_segments
                .iter()
                .enumerate()
                .map(|(recording_clip, segment)| {
                    ZoomTransformTimeline::from_project_for_outgoing_clip(
                        project,
                        &segment.cursor,
                        duration,
                        constants.options.screen_size,
                        constants
                            .options
                            .camera_size
                            .filter(|_| segment.decoders.has_camera()),
                        recording_clip as u32,
                    )
                })
                .collect::<Vec<_>>()
        });
    let zoom_focus_interpolators_construct_ms = zoom_build_start.elapsed().as_millis() as u64;

    let mut next_frame = frame_windows.first();
    let mut frames_rendered = 0u32;
    let mut last_frame_number = 0u32;

    let renderer_setup_start = Instant::now();
    let mut frame_renderer = FrameRenderer::new(constants);
    frame_renderer.use_export_deadlines();
    frame_renderer.set_base_reuse_enabled(span_optimizations);
    #[cfg(target_os = "macos")]
    if !force_cpu_readback && !zero_copy_export_disabled() {
        frame_renderer.enable_nv12_surface_output();
    }
    let mut span_tracker = frame_spans::FrameSpanTracker::new();
    let mut last_clip_identity: Option<(usize, Option<usize>)> = None;
    let mut last_was_transition = false;

    let layers_reuse_key = LAYERS_REUSE_KEY.lock().ok().and_then(|key| key.clone());
    let mut layers = layers_reuse_key
        .as_deref()
        .and_then(|key| take_pooled_layers(&constants.device, key))
        .map(|mut layers| {
            layers.reset_frame_state();
            layers
        })
        .unwrap_or_else(|| {
            RendererLayers::new_for_project_export(
                constants,
                project,
                resolution_base,
                &render_segments,
            )
        });

    if let Some(first_segment) = render_segments.first() {
        let (screen_w, screen_h) = first_segment.decoders.screen_video_dimensions();
        let camera_dims = first_segment.decoders.camera_video_dimensions();
        layers.prepare_for_video_dimensions(
            &constants.device,
            screen_w,
            screen_h,
            camera_dims.map(|(w, _)| w),
            camera_dims.map(|(_, h)| h),
        );
    }
    let frame_renderer_and_layers_setup_ms = renderer_setup_start.elapsed().as_millis() as u64;

    let needs_camera = project.requires_camera();

    let mut last_successful_frame: Option<Nv12RenderedFrame> = None;
    let mut consecutive_failures = 0u32;
    const MAX_CONSECUTIVE_FAILURES: u32 = 200;

    let mut prefetched_decode: Option<PrefetchedDecode> = None;
    let mut in_flight = InFlightFrame::default();

    let mut channel_frames_sent = 0u32;
    let mut stopped_after_frame_limit = false;

    let mut record_first_frame_nv12_phases = startup_breakdown_ms.is_some();

    loop {
        let Some(current_frame_number) = next_frame else {
            break;
        };

        let frame_time = current_frame_number as f64 / fps as f64;
        let transition_mapping = project.timeline.as_ref().and_then(|timeline| {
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

        let Some((source_range, segment_clip_index)) = timeline_frame_range(project, frame_time)
        else {
            break;
        };
        let segment_index = active_timeline_segment_index(project, frame_time);
        let clip_identity = (segment_clip_index, segment_index);
        if last_clip_identity != Some(clip_identity) {
            last_clip_identity = Some(clip_identity);
            // A new clip can start at the previous clip's recording time, so
            // cached layer frames must be cleared to upload the new picture.
            layers.reset_frame_state();
        }
        let in_transition = transition_mapping.is_some();
        if last_was_transition && !in_transition {
            layers.reset_frame_state();
        }
        last_was_transition = in_transition;

        let clip_config = project
            .clips
            .iter()
            .find(|v| v.index as usize == segment_clip_index);

        next_frame = frame_windows.next_after(current_frame_number);
        last_frame_number = current_frame_number;
        frames_rendered += 1;

        let render_segment = render_segments.get(segment_clip_index).ok_or(
            RenderingError::MissingRecordingSegment {
                segment: segment_clip_index as u32,
                available: render_segments.len(),
            },
        )?;
        let is_initial_frame = current_frame_number == 0 || last_successful_frame.is_none();

        let zoom_pre_start = Instant::now();
        let zoom_until = (current_frame_number as f32 + 1.0) / fps as f32;
        zoom_timelines[segment_clip_index].ensure_precomputed_until(zoom_until);
        if let Some(timelines) = &mut outgoing_zoom_timelines {
            timelines[segment_clip_index].ensure_precomputed_until(zoom_until);
        }
        let this_zoom_pre_ms = zoom_pre_start.elapsed().as_millis() as u64;

        let decode_wall_start = Instant::now();
        let incoming_decode = async {
            let Some(segment) = source_range.as_ref() else {
                return Ok(Some(DecodedSegmentFrames::timeline_tail(
                    constants.options.screen_size,
                )));
            };
            if let Some((pf_num, _pf_time, pf_clip, pf_result)) = prefetched_decode.take() {
                if pf_num == current_frame_number && pf_clip == segment_clip_index {
                    pf_result
                } else {
                    decode_segment_frames_with_retry(
                        &render_segment.decoders,
                        segment.start,
                        needs_camera && render_segment.render_display,
                        render_segment.render_display,
                        clip_config.map(|v| v.offsets).unwrap_or_default(),
                        current_frame_number,
                        OfflineFetch::Export {
                            initial: is_initial_frame,
                            end: segment.end,
                        },
                        fps,
                    )
                    .await
                }
            } else {
                decode_segment_frames_with_retry(
                    &render_segment.decoders,
                    segment.start,
                    needs_camera && render_segment.render_display,
                    render_segment.render_display,
                    clip_config.map(|v| v.offsets).unwrap_or_default(),
                    current_frame_number,
                    OfflineFetch::Export {
                        initial: is_initial_frame,
                        end: segment.end,
                    },
                    fps,
                )
                .await
            }
        };
        let (segment_frames, outgoing_frames) = if let Some((outgoing, _, _)) = transition_mapping {
            let (incoming, outgoing) = tokio::join!(
                incoming_decode,
                decode_transition_outgoing_frames(
                    project,
                    &render_segments,
                    outgoing,
                    segment_clip_index,
                    needs_camera,
                    current_frame_number,
                    OfflineFetch::Export {
                        initial: is_initial_frame,
                        end: outgoing.segment.end,
                    },
                    fps,
                )
            );
            (incoming, outgoing?)
        } else {
            (incoming_decode.await, None)
        };
        let segment_frames = segment_frames?;
        let this_decode_ms = decode_wall_start.elapsed().as_millis() as u64;
        loop_stats::add(&loop_stats::DECODE, decode_wall_start.elapsed());

        if let Some(segment_frames) = segment_frames {
            consecutive_failures = 0;

            let zoom_timeline = &zoom_timelines[segment_clip_index];
            let precomputed_cursor = &precomputed_cursor_timelines[segment_clip_index];

            let uniforms = ProjectUniforms::new_with_precomputed_cursor(
                constants,
                project,
                current_frame_number,
                fps,
                resolution_base,
                &render_segment.cursor,
                &segment_frames,
                duration,
                zoom_timeline,
                precomputed_cursor,
            )
            .with_quality(RenderQuality::Export);

            let mut next_prefetch_meta: Option<(u32, f64, usize)> = None;
            let prefetch_future = if let Some(next_frame_number) = next_frame
                && next_frame_number == current_frame_number + 1
            {
                if let Some((next_seg_time, next_segment)) =
                    project.get_segment_time(next_frame_number as f64 / fps as f64)
                {
                    let next_clip_index = next_segment.recording_clip as usize;
                    next_prefetch_meta = Some((next_frame_number, next_seg_time, next_clip_index));
                    let next_render_segment = &render_segments[next_clip_index];
                    let next_clip_config = project
                        .clips
                        .iter()
                        .find(|v| v.index == next_segment.recording_clip);
                    let next_is_initial = last_successful_frame.is_none();

                    Some(decode_segment_frames_with_retry(
                        &next_render_segment.decoders,
                        next_seg_time,
                        needs_camera && next_render_segment.render_display,
                        next_render_segment.render_display,
                        next_clip_config.map(|v| v.offsets).unwrap_or_default(),
                        next_frame_number,
                        OfflineFetch::Export {
                            initial: next_is_initial,
                            end: next_segment.end,
                        },
                        fps,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

            let defer_prepared_layers =
                span_optimizations && uniforms.has_prepared_dynamic_layers();
            let span_key =
                (span_optimizations && !in_transition).then(|| frame_spans::FrameSpanKey {
                    fingerprint: clip_span_fingerprint(
                        segment_clip_index,
                        segment_index,
                        uniforms.frame_span_fingerprint(
                            &segment_frames,
                            &render_segment.cursor,
                            render_segment.render_display,
                        ),
                    ),
                    render_display: render_segment.render_display,
                    screen_frame: segment_frames.screen_frame.clone(),
                    camera_frame: segment_frames.camera_frame.clone(),
                });
            let span_static = span_optimizations
                && transition_mapping.is_none()
                && (last_successful_frame.is_some() || in_flight.has_pending())
                && span_key
                    .as_ref()
                    .is_some_and(|key| span_tracker.is_identical(key));
            let allow_prepared_span_skip = span_static && defer_prepared_layers;
            if span_static && !defer_prepared_layers {
                if let Some(prefetch) = prefetch_future {
                    let decoded = prefetch.await;
                    if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                        next_prefetch_meta
                    {
                        prefetched_decode =
                            Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                    }
                }
                if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline_nv12().await)?
                    && frame.width > 0
                    && frame.height > 0
                {
                    last_successful_frame = Some(frame.clone_metadata_with_data());
                    sender.send((frame, current_frame_number)).await?;
                    channel_frames_sent += 1;
                    if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                        stopped_after_frame_limit = true;
                        break;
                    }
                }
                if let Some(ref last_frame) = last_successful_frame {
                    let held = last_frame.held_as(current_frame_number, fps);
                    last_successful_frame = Some(held.clone_metadata_with_data());
                    span_tracker.note_identical_skip();
                    frame_spans::note_full_frame_skip();
                    sender.send((held, current_frame_number)).await?;
                    channel_frames_sent += 1;
                    if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                        stopped_after_frame_limit = true;
                        break;
                    }
                }
                continue;
            }

            let (
                render_result,
                first_phase_render_ms,
                first_phase_prefetch_ms,
                first_phase_join_wall_ms,
            ) = if let Some((outgoing, kind, progress)) = transition_mapping {
                let render_future = async {
                    render_transition_nv12_export(
                        TransitionExportContext {
                            constants,
                            project,
                            render_segments: &render_segments,
                            outgoing_zoom_timelines: outgoing_zoom_timelines
                                .as_mut()
                                .expect("transition zoom timelines are initialized"),
                            precomputed_cursor_timelines: &precomputed_cursor_timelines,
                            current_frame_number,
                            fps,
                            resolution_base,
                            duration,
                        },
                        &mut frame_renderer,
                        &mut layers,
                        (outgoing, outgoing_frames),
                        kind,
                        progress,
                        TransitionRenderInput {
                            segment_frames,
                            uniforms,
                            cursor: &render_segment.cursor,
                            render_display: render_segment.render_display,
                        },
                    )
                    .await
                    .map(SpanRenderOutcome::Frame)
                };
                if let Some(prefetch) = prefetch_future {
                    if record_first_frame_nv12_phases {
                        let join_wall_start = Instant::now();
                        let render_fut = async {
                            let started = Instant::now();
                            let result = render_future.await;
                            (started.elapsed(), result)
                        };
                        let prefetch_fut = async {
                            let started = Instant::now();
                            let decoded = prefetch.await;
                            (started.elapsed(), decoded)
                        };
                        let ((render_elapsed, render), (prefetch_elapsed, decoded)) =
                            tokio::join!(render_fut, prefetch_fut);
                        if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                            next_prefetch_meta
                        {
                            prefetched_decode =
                                Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                        }
                        (
                            render,
                            Some(render_elapsed.as_millis() as u64),
                            Some(prefetch_elapsed.as_millis() as u64),
                            Some(join_wall_start.elapsed().as_millis() as u64),
                        )
                    } else {
                        let (render, decoded) = tokio::join!(render_future, prefetch);
                        if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                            next_prefetch_meta
                        {
                            prefetched_decode =
                                Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                        }
                        (render, None, None, None)
                    }
                } else {
                    let render_start = Instant::now();
                    let render = render_future.await;
                    (
                        render,
                        Some(render_start.elapsed().as_millis() as u64),
                        None,
                        None,
                    )
                }
            } else if let Some(prefetch) = prefetch_future {
                if record_first_frame_nv12_phases || loop_stats::enabled() {
                    let join_wall_start = Instant::now();
                    let render_fut = async {
                        let t0 = Instant::now();
                        let r = frame_renderer
                            .render_nv12_span(
                                segment_frames,
                                uniforms,
                                &render_segment.cursor,
                                render_segment.render_display,
                                &mut layers,
                                allow_prepared_span_skip,
                            )
                            .await;
                        (t0.elapsed(), r)
                    };
                    let prefetch_fut = async {
                        let t0 = Instant::now();
                        let d = prefetch.await;
                        (t0.elapsed(), d)
                    };
                    let ((render_elapsed, render), (prefetch_elapsed, decoded)) =
                        tokio::join!(render_fut, prefetch_fut);
                    loop_stats::add(&loop_stats::RENDER, render_elapsed);
                    loop_stats::add(&loop_stats::PREFETCH, prefetch_elapsed);
                    loop_stats::add(&loop_stats::JOIN, join_wall_start.elapsed());
                    if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                        next_prefetch_meta
                    {
                        prefetched_decode =
                            Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                    }
                    (
                        render,
                        Some(render_elapsed.as_millis() as u64),
                        Some(prefetch_elapsed.as_millis() as u64),
                        Some(join_wall_start.elapsed().as_millis() as u64),
                    )
                } else {
                    let (render, decoded) = tokio::join!(
                        frame_renderer.render_nv12_span(
                            segment_frames,
                            uniforms,
                            &render_segment.cursor,
                            render_segment.render_display,
                            &mut layers,
                            allow_prepared_span_skip,
                        ),
                        prefetch
                    );

                    if let Some((next_frame_number, next_seg_time, next_clip_index)) =
                        next_prefetch_meta
                    {
                        prefetched_decode =
                            Some((next_frame_number, next_seg_time, next_clip_index, decoded));
                    }

                    (render, None, None, None)
                }
            } else if record_first_frame_nv12_phases || loop_stats::enabled() {
                let render_start = Instant::now();
                let render = frame_renderer
                    .render_nv12_span(
                        segment_frames,
                        uniforms,
                        &render_segment.cursor,
                        render_segment.render_display,
                        &mut layers,
                        allow_prepared_span_skip,
                    )
                    .await;
                loop_stats::add(&loop_stats::RENDER, render_start.elapsed());
                loop_stats::add(&loop_stats::JOIN, render_start.elapsed());
                (
                    render,
                    Some(render_start.elapsed().as_millis() as u64),
                    None,
                    None,
                )
            } else {
                let render = frame_renderer
                    .render_nv12_span(
                        segment_frames,
                        uniforms,
                        &render_segment.cursor,
                        render_segment.render_display,
                        &mut layers,
                        allow_prepared_span_skip,
                    )
                    .await;
                (render, None, None, None)
            };

            if current_frame_number == 0
                && let Some(ref slot) = startup_breakdown_ms
                && let Ok(mut guard) = slot.lock()
            {
                let b = guard.get_or_insert(Nv12RenderStartupBreakdownMs::new_header(
                    ffmpeg_init_ms,
                    zoom_focus_interpolators_construct_ms,
                    frame_renderer_and_layers_setup_ms,
                ));
                b.frame_index_zero_zoom_precompute_ms = Some(this_zoom_pre_ms);
                b.frame_index_zero_decode_ms = Some(this_decode_ms);
                b.frame_index_zero_render_nv12_ms = first_phase_render_ms;
                b.frame_index_zero_prefetch_decode_parallel_ms = first_phase_prefetch_ms;
                b.frame_index_zero_join_wall_ms = first_phase_join_wall_ms;
            }

            if layers.camera_blur_unavailable {
                return Err(RenderingError::CameraBlurUnavailable);
            }

            if matches!(render_result, Ok(SpanRenderOutcome::Frame(_)))
                && let Some(key) = span_key
            {
                span_tracker.record_rendered(key);
            }

            match render_result {
                Ok(SpanRenderOutcome::Skipped) => {
                    if let Some(frame) =
                        in_flight.drain(frame_renderer.flush_pipeline_nv12().await)?
                        && frame.width > 0
                        && frame.height > 0
                    {
                        last_successful_frame = Some(frame.clone_metadata_with_data());
                        sender.send((frame, current_frame_number)).await?;
                        channel_frames_sent += 1;
                        if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                            stopped_after_frame_limit = true;
                            break;
                        }
                    }
                    if let Some(ref last_frame) = last_successful_frame {
                        let held = last_frame.held_as(current_frame_number, fps);
                        last_successful_frame = Some(held.clone_metadata_with_data());
                        span_tracker.note_identical_skip();
                        frame_spans::note_full_frame_skip();
                        frame_spans::note_prepared_frame_skip();
                        sender.send((held, current_frame_number)).await?;
                        channel_frames_sent += 1;
                        if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                            stopped_after_frame_limit = true;
                            break;
                        }
                    }
                    continue;
                }
                Ok(SpanRenderOutcome::Frame(Some(frame)))
                    if frame.width > 0 && frame.height > 0 =>
                {
                    in_flight.rendered(current_frame_number, Some(frame.frame_number))?;
                    if record_first_frame_nv12_phases {
                        if let Some(ref slot) = startup_breakdown_ms
                            && let Ok(mut guard) = slot.lock()
                        {
                            let b = guard.get_or_insert(Nv12RenderStartupBreakdownMs::new_header(
                                ffmpeg_init_ms,
                                zoom_focus_interpolators_construct_ms,
                                frame_renderer_and_layers_setup_ms,
                            ));
                            b.first_queued_zoom_precompute_ms = Some(this_zoom_pre_ms);
                            b.first_queued_decode_ms = Some(this_decode_ms);
                            b.first_queued_render_nv12_ms = first_phase_render_ms;
                            b.first_queued_prefetch_decode_parallel_ms = first_phase_prefetch_ms;
                            b.first_queued_join_wall_ms = first_phase_join_wall_ms;
                        }
                        record_first_frame_nv12_phases = false;
                    }
                    last_successful_frame = Some(frame.clone_metadata_with_data());
                    let send_started = Instant::now();
                    sender.send((frame, current_frame_number)).await?;
                    loop_stats::add(&loop_stats::SEND, send_started.elapsed());
                    if loop_stats::enabled() {
                        loop_stats::FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    channel_frames_sent += 1;
                    if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                        stopped_after_frame_limit = true;
                        break;
                    }
                }
                Ok(SpanRenderOutcome::Frame(Some(frame))) => {
                    in_flight.rendered(current_frame_number, Some(frame.frame_number))?;
                    tracing::warn!(
                        frame_number = frame.frame_number,
                        "Rendered NV12 frame has zero dimensions"
                    );
                    if let Some(ref last_frame) = last_successful_frame {
                        let fallback = last_frame.held_as(frame.frame_number, fps);
                        sender.send((fallback, current_frame_number)).await?;
                        channel_frames_sent += 1;
                        if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                            stopped_after_frame_limit = true;
                            break;
                        }
                    }
                }
                Ok(SpanRenderOutcome::Frame(None)) => {
                    in_flight.rendered(current_frame_number, None)?
                }
                Err(e @ RenderingError::ReadbackAllocationFailed { .. }) => return Err(e),
                Err(e) => {
                    tracing::error!(
                        frame_number = current_frame_number,
                        error = %e,
                        "NV12 frame rendering failed"
                    );
                    if last_successful_frame.is_none() {
                        return Err(e);
                    }
                    // A substitute must not overtake the frame still in the GPU.
                    if let Some(frame) =
                        in_flight.drain(frame_renderer.flush_pipeline_nv12().await)?
                        && frame.width > 0
                        && frame.height > 0
                    {
                        last_successful_frame = Some(frame.clone_metadata_with_data());
                        sender.send((frame, current_frame_number)).await?;
                        channel_frames_sent += 1;
                        if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                            stopped_after_frame_limit = true;
                            break;
                        }
                    }
                    if let Some(ref last_frame) = last_successful_frame {
                        let fallback = last_frame.held_as(current_frame_number, fps);
                        sender.send((fallback, current_frame_number)).await?;
                        channel_frames_sent += 1;
                        if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                            stopped_after_frame_limit = true;
                            break;
                        }
                    }
                }
            }
        } else {
            consecutive_failures += 1;

            if last_successful_frame.is_none()
                && consecutive_failures >= MAX_INITIAL_CONSECUTIVE_FAILURES
            {
                tracing::error!(
                    frame_number = current_frame_number,
                    consecutive_failures = consecutive_failures,
                    max_retries = DECODE_MAX_RETRIES_INITIAL,
                    "No initial frame could be decoded - aborting export"
                );
                return Err(RenderingError::FrameDecodeFailed {
                    frame_number: current_frame_number,
                    consecutive_failures,
                });
            }

            if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                tracing::error!(
                    frame_number = current_frame_number,
                    consecutive_failures = consecutive_failures,
                    "Too many consecutive frame failures - aborting export"
                );
                return Err(RenderingError::FrameDecodeFailed {
                    frame_number: current_frame_number,
                    consecutive_failures,
                });
            }

            if last_successful_frame.is_some() {
                tracing::warn!(
                    frame_number = current_frame_number,
                    segment_time = source_range.as_ref().map(|range| range.start),
                    consecutive_failures = consecutive_failures,
                    max_retries = if is_initial_frame {
                        DECODE_MAX_RETRIES_INITIAL
                    } else {
                        DECODE_MAX_RETRIES_STEADY
                    },
                    "Frame decode failed after retries - using previous NV12 frame"
                );
                // A substitute must not overtake the frame still in the GPU.
                if let Some(frame) = in_flight.drain(frame_renderer.flush_pipeline_nv12().await)?
                    && frame.width > 0
                    && frame.height > 0
                {
                    last_successful_frame = Some(frame.clone_metadata_with_data());
                    sender.send((frame, current_frame_number)).await?;
                    channel_frames_sent += 1;
                    if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                        stopped_after_frame_limit = true;
                        break;
                    }
                }
                if let Some(ref last_frame) = last_successful_frame {
                    let fallback = last_frame.held_as(current_frame_number, fps);
                    sender.send((fallback, current_frame_number)).await?;
                    channel_frames_sent += 1;
                    if stop_after_frames_sent.is_some_and(|m| channel_frames_sent >= m) {
                        stopped_after_frame_limit = true;
                        break;
                    }
                }
            } else {
                tracing::error!(
                    frame_number = current_frame_number,
                    segment_time = source_range.as_ref().map(|range| range.start),
                    max_retries = if is_initial_frame {
                        DECODE_MAX_RETRIES_INITIAL
                    } else {
                        DECODE_MAX_RETRIES_STEADY
                    },
                    "First frame decode failed after retries - cannot continue"
                );
                continue;
            }
        }
    }

    if !stopped_after_frame_limit
        && let Some(final_frame) = in_flight.drain(frame_renderer.flush_pipeline_nv12().await)?
        && final_frame.width > 0
        && final_frame.height > 0
    {
        sender.send((final_frame, last_frame_number)).await?;
    }

    let total_time = start_time.elapsed();
    tracing::info!(
        frames = frames_rendered,
        elapsed_secs = format!("{:.2}", total_time.as_secs_f32()),
        "NV12 render complete"
    );

    // Only after a clean run: a failed render may leave layer state behind.
    if let Some(key) = layers_reuse_key {
        return_pooled_layers(constants.device.clone(), key, layers);
    }

    Ok(())
}

type PrefetchedDecode = (
    u32,
    f64,
    usize,
    Result<Option<DecodedSegmentFrames>, RenderingError>,
);

/// A frame the offline export loops send to the encoder.
trait ExportFrame: Sized {
    fn frame_number(&self) -> u32;
    /// A copy of this picture shown at `frame_number`, for a frame that has
    /// no picture of its own.
    fn held_as(&self, frame_number: u32, fps: u32) -> Self;
}

impl ExportFrame for RenderedFrame {
    fn frame_number(&self) -> u32 {
        self.frame_number
    }

    fn held_as(&self, frame_number: u32, fps: u32) -> Self {
        let mut held = self.clone();
        held.frame_number = frame_number;
        held.target_time_ns = (frame_number as u64 * 1_000_000_000) / fps as u64;
        held
    }
}

impl ExportFrame for Nv12RenderedFrame {
    fn frame_number(&self) -> u32 {
        self.frame_number
    }

    fn held_as(&self, frame_number: u32, fps: u32) -> Self {
        let mut held = self.clone_metadata_with_data();
        held.frame_number = frame_number;
        held.target_time_ns = (frame_number as u64 * 1_000_000_000) / fps as u64;
        held
    }
}

fn held_rgba_frame(frame: &RenderedFrame, frame_number: u32, fps: u32) -> RenderedFrame {
    let mut held = frame.clone();
    held.frame_number = frame_number;
    held.target_time_ns = (frame_number as u64 * 1_000_000_000) / fps.max(1) as u64;
    held
}

/// The export renderer is pipelined one frame deep: rendering frame N submits
/// it and returns frame N-1. This tracks the frame the GPU still holds, so a
/// substitute frame is never sent ahead of it and a frame the renderer dropped
/// (a session reset after a readback failure) stops the export instead of
/// leaving a gap or shifting every later timestamp.
#[derive(Debug, Default)]
struct InFlightFrame(Option<u32>);

impl InFlightFrame {
    fn has_pending(&self) -> bool {
        self.0.is_some()
    }

    fn rendered(&mut self, submitted: u32, returned: Option<u32>) -> Result<(), RenderingError> {
        let expected = self.0.replace(submitted);
        Self::check(expected, returned)
    }

    fn drain<F: ExportFrame>(
        &mut self,
        flushed: Option<Result<F, RenderingError>>,
    ) -> Result<Option<F>, RenderingError> {
        let expected = self.0.take();
        let frame = match flushed.transpose() {
            Ok(frame) => frame,
            Err(error @ RenderingError::ReadbackAllocationFailed { .. }) => return Err(error),
            Err(error) => {
                if let Some(frame_number) = expected {
                    tracing::error!(frame_number, %error, "In-flight export frame readback failed");
                    return Err(RenderingError::ExportFrameLost { frame_number });
                }
                return Err(error);
            }
        };
        Self::check(expected, frame.as_ref().map(ExportFrame::frame_number))?;
        Ok(frame)
    }

    fn check(expected: Option<u32>, returned: Option<u32>) -> Result<(), RenderingError> {
        match (expected, returned) {
            (Some(expected), Some(returned)) if expected == returned => Ok(()),
            (None, None) => Ok(()),
            (expected, returned) => {
                let frame_number = expected.or(returned).unwrap_or_default();
                tracing::error!(
                    ?expected,
                    ?returned,
                    "Export renderer lost a frame; stopping instead of writing it out of order"
                );
                Err(RenderingError::ExportFrameLost { frame_number })
            }
        }
    }
}

struct TransitionExportContext<'a> {
    constants: &'a RenderVideoConstants,
    project: &'a Arc<ProjectConfiguration>,
    render_segments: &'a [RenderSegment],
    outgoing_zoom_timelines: &'a mut [ZoomTransformTimeline],
    precomputed_cursor_timelines: &'a [Arc<PrecomputedCursorTimeline>],
    current_frame_number: u32,
    fps: u32,
    resolution_base: XY<u32>,
    duration: f64,
}

#[allow(clippy::too_many_arguments)]
async fn decode_transition_outgoing_frames(
    project: &ProjectConfiguration,
    render_segments: &[RenderSegment],
    source: TimelineSource<'_>,
    incoming_clip_index: usize,
    needs_camera: bool,
    current_frame_number: u32,
    fetch: OfflineFetch,
    fps: u32,
) -> Result<Option<DecodedSegmentFrames>, RenderingError> {
    let clip_index = source.segment.recording_clip as usize;
    let render_segment = &render_segments[clip_index];
    let decoders = if clip_index == incoming_clip_index {
        render_segment.decoders.transition_side().await
    } else {
        &render_segment.decoders
    };
    let clip_config = project
        .clips
        .iter()
        .find(|clip| clip.index == source.segment.recording_clip);
    decode_segment_frames_with_retry(
        decoders,
        source.source_time,
        needs_camera && render_segment.render_display,
        render_segment.render_display,
        clip_config.map(|clip| clip.offsets).unwrap_or_default(),
        current_frame_number,
        fetch,
        fps,
    )
    .await
}

async fn render_transition_rgba(
    context: TransitionExportContext<'_>,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    outgoing: (TimelineSource<'_>, Option<DecodedSegmentFrames>),
    kind: ClipTransitionType,
    progress: f64,
    incoming: TransitionRenderInput<'_>,
) -> Result<Option<RenderedFrame>, RenderingError> {
    let (outgoing, outgoing_frames) = outgoing;
    let outgoing_clip_index = outgoing.segment.recording_clip as usize;
    let outgoing_render_segment = &context.render_segments[outgoing_clip_index];
    context.outgoing_zoom_timelines[outgoing_clip_index]
        .ensure_precomputed_until((context.current_frame_number as f32 + 1.0) / context.fps as f32);

    let Some(outgoing_frames) = outgoing_frames else {
        tracing::warn!(
            frame_number = context.current_frame_number,
            "Outgoing transition frame decode failed; rendering incoming frame"
        );
        return frame_renderer
            .render(
                incoming.segment_frames,
                incoming.uniforms,
                incoming.cursor,
                incoming.render_display,
                layers,
            )
            .await;
    };
    let outgoing_uniforms = ProjectUniforms::new_with_precomputed_cursor(
        context.constants,
        context.project,
        context.current_frame_number,
        context.fps,
        context.resolution_base,
        &outgoing_render_segment.cursor,
        &outgoing_frames,
        context.duration,
        &context.outgoing_zoom_timelines[outgoing_clip_index],
        &context.precomputed_cursor_timelines[outgoing_clip_index],
    )
    .with_quality(RenderQuality::Export);

    frame_renderer
        .render_transition(
            TransitionRenderInput {
                segment_frames: outgoing_frames,
                uniforms: outgoing_uniforms,
                cursor: &outgoing_render_segment.cursor,
                render_display: outgoing_render_segment.render_display,
            },
            incoming,
            kind,
            progress as f32,
            layers,
        )
        .await
}

async fn render_transition_nv12_export(
    context: TransitionExportContext<'_>,
    frame_renderer: &mut FrameRenderer<'_>,
    layers: &mut RendererLayers,
    outgoing: (TimelineSource<'_>, Option<DecodedSegmentFrames>),
    kind: ClipTransitionType,
    progress: f64,
    incoming: TransitionRenderInput<'_>,
) -> Result<Option<Nv12RenderedFrame>, RenderingError> {
    let (outgoing, outgoing_frames) = outgoing;
    let outgoing_clip_index = outgoing.segment.recording_clip as usize;
    let outgoing_render_segment = &context.render_segments[outgoing_clip_index];
    context.outgoing_zoom_timelines[outgoing_clip_index]
        .ensure_precomputed_until((context.current_frame_number as f32 + 1.0) / context.fps as f32);

    let Some(outgoing_frames) = outgoing_frames else {
        tracing::warn!(
            frame_number = context.current_frame_number,
            "Outgoing transition frame decode failed; rendering incoming NV12 frame"
        );
        return frame_renderer
            .render_nv12(
                incoming.segment_frames,
                incoming.uniforms,
                incoming.cursor,
                incoming.render_display,
                layers,
            )
            .await;
    };
    let outgoing_uniforms = ProjectUniforms::new_with_precomputed_cursor(
        context.constants,
        context.project,
        context.current_frame_number,
        context.fps,
        context.resolution_base,
        &outgoing_render_segment.cursor,
        &outgoing_frames,
        context.duration,
        &context.outgoing_zoom_timelines[outgoing_clip_index],
        &context.precomputed_cursor_timelines[outgoing_clip_index],
    )
    .with_quality(RenderQuality::Export);

    frame_renderer
        .render_transition_nv12(
            TransitionRenderInput {
                segment_frames: outgoing_frames,
                uniforms: outgoing_uniforms,
                cursor: &outgoing_render_segment.cursor,
                render_display: outgoing_render_segment.render_display,
            },
            incoming,
            kind,
            progress as f32,
            layers,
        )
        .await
}

const DECODE_MAX_RETRIES_INITIAL: u32 = 5;
const DECODE_MAX_RETRIES_STEADY: u32 = 2;
const MAX_INITIAL_CONSECUTIVE_FAILURES: u32 = 8;
const INITIAL_FRAME_BACKTRACK_FRAMES: [u32; 12] = [1, 2, 4, 8, 12, 16, 24, 32, 48, 64, 96, 128];

fn initial_decode_recovery_times(segment_time: f32, fps: u32) -> Vec<f32> {
    if segment_time <= 0.0 || fps == 0 {
        return Vec::new();
    }

    INITIAL_FRAME_BACKTRACK_FRAMES
        .into_iter()
        .filter_map(|frames| {
            let candidate = segment_time - frames as f32 / fps as f32;
            (candidate >= 0.0).then_some(candidate)
        })
        .collect()
}

/// Offline export decode. A decode that is merely slow is waited for (see
/// `EXPORT_STALL_LIMIT`); retries and `Ok(None)` are only for requests the
/// decoder answered without a frame.
#[allow(clippy::too_many_arguments)]
async fn decode_segment_frames_with_retry(
    decoders: &RecordingSegmentDecoders,
    segment_time: f64,
    needs_camera: bool,
    needs_display: bool,
    offsets: cap_project::ClipOffsets,
    current_frame_number: u32,
    fetch: OfflineFetch,
    fps: u32,
) -> Result<Option<DecodedSegmentFrames>, RenderingError> {
    let is_initial_frame = match fetch {
        OfflineFetch::Export { initial, .. } | OfflineFetch::ExactPreview { initial, .. } => {
            initial
        }
    };
    let request =
        |time, kind| decoders.get_offline_frames(time, needs_camera, needs_display, offsets, kind);
    let failed = |error| RenderingError::export_decode(current_frame_number, error);
    let mut result = None;
    let mut retry_count = 0u32;
    let max_retries = if is_initial_frame {
        DECODE_MAX_RETRIES_INITIAL
    } else {
        DECODE_MAX_RETRIES_STEADY
    };

    while result.is_none() && retry_count < max_retries {
        if retry_count > 0 {
            let delay = if is_initial_frame {
                500 * (retry_count as u64 + 1)
            } else {
                10
            };
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }

        result = request(segment_time as f32, fetch).await.map_err(failed)?;

        if result.is_none() {
            retry_count += 1;
            if retry_count < max_retries {
                tracing::warn!(
                    frame_number = current_frame_number,
                    segment_time = segment_time,
                    retry_count = retry_count,
                    is_initial = is_initial_frame,
                    "Frame decode failed, retrying..."
                );
            }
        }
    }

    if result.is_none() && is_initial_frame {
        let recovery = match fetch {
            OfflineFetch::Export { end, .. } => OfflineFetch::Export {
                initial: false,
                end,
            },
            OfflineFetch::ExactPreview { end, .. } => OfflineFetch::ExactPreview {
                initial: false,
                end,
            },
        };
        for recovery_time in initial_decode_recovery_times(segment_time as f32, fps) {
            if request(recovery_time, recovery)
                .await
                .map_err(failed)?
                .is_none()
            {
                continue;
            }
            if let Some(frame) = request(segment_time as f32, recovery)
                .await
                .map_err(failed)?
            {
                tracing::warn!(
                    frame_number = current_frame_number,
                    segment_time,
                    recovery_time,
                    backtrack_ms = ((segment_time as f32 - recovery_time) * 1000.0).round(),
                    "Recovered initial frame by backtracking decode"
                );
                return Ok(Some(frame));
            }
        }
    }

    Ok(result)
}

pub fn get_duration(
    recordings: &ProjectRecordingsMeta,
    recording_meta: &RecordingMeta,
    meta: &StudioRecordingMeta,
    project: &ProjectConfiguration,
) -> f64 {
    let mut max_duration = recordings.duration();

    if let Some(camera_path) = meta.camera_path()
        && let Ok(camera_duration) =
            recordings.get_source_duration(&recording_meta.path(&camera_path))
    {
        max_duration = max_duration.max(camera_duration);
        tracing::debug!(
            camera_duration,
            max_duration,
            "Adjusted project duration using camera recording"
        );
    }

    if let Some(timeline) = &project.timeline {
        timeline.duration()
    } else {
        tracing::debug!(max_duration, "Using recording duration without timeline");
        max_duration
    }
}

pub struct RenderVideoConstants {
    pub _instance: wgpu::Instance,
    pub _adapter: wgpu::Adapter,
    pub queue: wgpu::Queue,
    pub device: wgpu::Device,
    pub options: RenderOptions,
    pub meta: StudioRecordingMeta,
    pub recording_meta: RecordingMeta,
    pub background_textures: std::sync::Arc<BackgroundTextureCache>,
    pub is_software_adapter: bool,
    camera_picture: camera_picture::CameraPictureCache,
    adapter_name: String,
    frozen_recorded_cursors: Option<FrozenRecordedCursorAssets>,
    project_styles: ProjectStyleCache,
    overlay_cache: OverlayCaches,
    /// Loudness envelope an audio-only recording's visualiser draws from. Set
    /// once it is computed; until then the visualiser rests flat.
    audio_levels: std::sync::RwLock<Option<Arc<AudioLevels>>>,
}

/// Instance, adapter and device the way every renderer creates them. A
/// long-lived process can make one up front and hand it to
/// [`RenderVideoConstants::new_with_device`].
#[cfg(not(target_arch = "wasm32"))]
pub async fn create_shared_device() -> Result<SharedWgpuDevice, RenderingError> {
    let instance_phase = readiness::Phase::start("wgpu.instance");
    let instance = create_wgpu_instance().await;
    instance_phase.finish("returned");

    let force_software_adapter = force_software_wgpu_adapter();
    if force_software_adapter {
        tracing::warn!("Forcing software WGPU adapter");
    }
    let software_adapter_refused = AtomicBool::new(false);
    let usable = |adapter: &wgpu::Adapter| {
        let usable =
            !software_adapters_unusable() || !is_software_wgpu_adapter(&adapter.get_info());
        if !usable {
            software_adapter_refused.store(true, Ordering::Relaxed);
        }
        usable
    };

    let adapter_phase = readiness::Phase::start("wgpu.adapter");
    let preferred = if force_software_adapter {
        None
    } else {
        instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: None,
            })
            .await
            .ok()
    };
    adapter_phase.finish(if preferred.is_some() {
        "preferred"
    } else {
        "none"
    });

    let device_phase = readiness::Phase::start("wgpu.device");
    let mut last_error = None;
    let mut created = None;
    if let Some(adapter) = preferred.filter(usable) {
        match try_rendering_device(adapter).await {
            Ok(found) => created = Some(found),
            Err(error) => last_error = Some(error),
        }
    }
    // A driver can list an adapter it cannot make a device on (a GL context
    // without compute shaders, a broken install). Only then are the others
    // enumerated, hardware first, then the fallback adapter.
    if created.is_none() {
        for adapter in other_wgpu_adapters(&instance, force_software_adapter)
            .await
            .into_iter()
            .filter(usable)
        {
            match try_rendering_device(adapter).await {
                Ok(found) => {
                    created = Some(found);
                    break;
                }
                Err(error) => last_error = Some(error),
            }
        }
    }
    let Some((adapter, device, queue)) = created else {
        device_phase.finish("failed");
        if software_adapter_refused.load(Ordering::Relaxed)
            && let Some(error) = missing_bundled_dxc_error()
        {
            return Err(error);
        }
        return Err(last_error.map_or(RenderingError::NoAdapter, Into::into));
    };
    device_phase.finish("returned");

    let adapter_info = adapter.get_info();
    let is_software_adapter = is_software_wgpu_adapter(&adapter_info);
    if is_software_adapter {
        tracing::warn!(
            adapter_name = adapter_info.name,
            adapter_backend = ?adapter_info.backend,
            adapter_device_type = ?adapter_info.device_type,
            "Using software adapter (CPU rendering - performance may be reduced)"
        );
    } else {
        tracing::info!(
            adapter_name = adapter_info.name,
            adapter_backend = ?adapter_info.backend,
            adapter_device_type = ?adapter_info.device_type,
            "Using hardware GPU adapter"
        );
    }
    log_uncaptured_errors(&device, "cap-rendering-device");
    Ok(SharedWgpuDevice {
        instance,
        adapter,
        device,
        queue,
        is_software_adapter,
    })
}

// Identical cards report identical `AdapterInfo` (wgpu 25 has no bus id), so
// the preferred adapter is not filtered out: one more failed attempt on it is
// cheaper than skipping a working twin.
#[cfg(not(target_arch = "wasm32"))]
async fn other_wgpu_adapters(
    instance: &wgpu::Instance,
    force_software_adapter: bool,
) -> Vec<wgpu::Adapter> {
    let mut adapters = if force_software_adapter {
        Vec::new()
    } else {
        instance.enumerate_adapters(wgpu::Backends::all())
    };
    adapters.sort_by_key(|adapter| is_software_wgpu_adapter(&adapter.get_info()));
    if let Ok(fallback) = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: true,
            compatible_surface: None,
        })
        .await
    {
        adapters.push(fallback);
    }
    adapters
}

#[cfg(not(target_arch = "wasm32"))]
async fn try_rendering_device(
    adapter: wgpu::Adapter,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    let info = adapter.get_info();
    match request_rendering_device(&adapter).await {
        Ok((device, queue)) => Ok((adapter, device, queue)),
        Err(error) => {
            tracing::warn!(
                adapter_name = info.name,
                adapter_backend = ?info.backend,
                %error,
                "Could not create a rendering device; trying the next adapter"
            );
            Err(error)
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn request_rendering_device(
    adapter: &wgpu::Adapter,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    let mut required_features = wgpu::Features::empty();
    if adapter.features().contains(wgpu::Features::PIPELINE_CACHE) {
        required_features |= wgpu::Features::PIPELINE_CACHE;
    }
    if adapter
        .features()
        .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
    {
        required_features |= wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
    }
    adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("cap-rendering-device"),
            required_features,
            ..Default::default()
        })
        .await
}

/// wgpu panics on an error nothing captured. After a device is lost (a driver
/// reset, sleep, a GPU switch) every call on it fails validation, so that
/// default ended the app at the next frame or export. Log those errors
/// instead, at most a few per second; the operation that hit them fails on
/// its own (a readback that cannot map, a frame that never presents) and the
/// next device request gets a new device.
pub fn log_uncaptured_errors(device: &wgpu::Device, label: &'static str) {
    use std::sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    };
    const MIN_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);
    let last = Mutex::new(None::<std::time::Instant>);
    let suppressed = AtomicU64::new(0);
    device.on_uncaptured_error(Box::new(move |error| {
        let now = std::time::Instant::now();
        let mut last = last.lock().unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|last| now.duration_since(last) < MIN_INTERVAL) {
            suppressed.fetch_add(1, Ordering::Relaxed);
            return;
        }
        *last = Some(now);
        let suppressed = suppressed.swap(0, Ordering::Relaxed);
        tracing::error!(device = label, suppressed, %error, "uncaptured wgpu error");
    }));
}

#[derive(Clone, Debug)]
pub struct SharedWgpuDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub is_software_adapter: bool,
}

impl RenderVideoConstants {
    pub fn is_audio_only(&self) -> bool {
        self.meta.is_audio_only()
    }

    /// The project's camera picture, for a recording with no camera track.
    /// A recorded camera always wins over a picture.
    pub fn camera_picture(&self, project: &ProjectConfiguration) -> Option<DecodedFrame> {
        if self.options.camera_size.is_some() {
            return None;
        }
        let picture = project.camera_picture.as_deref()?;
        self.camera_picture
            .frame(&self.recording_meta.project_path, picture)
    }

    pub fn set_audio_levels(&self, levels: Option<Arc<AudioLevels>>) {
        if let Ok(mut current) = self.audio_levels.write() {
            *current = levels;
        }
    }

    pub fn audio_levels(&self) -> Option<Arc<AudioLevels>> {
        self.audio_levels
            .read()
            .ok()
            .and_then(|levels| levels.clone())
    }

    pub fn with_frozen_recorded_cursors(mut self, assets: FrozenRecordedCursorAssets) -> Self {
        self.frozen_recorded_cursors = Some(assets);
        self
    }

    pub fn frozen_cursor_error(&self) -> Option<FrozenCursorAssetError> {
        self.frozen_recorded_cursors
            .as_ref()
            .and_then(FrozenRecordedCursorAssets::first_error)
    }

    pub fn new_with_device(
        shared: SharedWgpuDevice,
        segments: &[SegmentRecordings],
        recording_meta: RecordingMeta,
        meta: StudioRecordingMeta,
    ) -> Result<Self, RenderingError> {
        let first_segment = segments.first().ok_or(RenderingError::NoSegments)?;

        let options = RenderOptions {
            screen_size: XY::new(first_segment.display.width, first_segment.display.height),
            camera_size: first_segment
                .camera
                .as_ref()
                .map(|c| XY::new(c.width, c.height)),
            preserve_screen_alpha: false,
        };

        let background_textures = Arc::new(BackgroundTextureCache::default());

        let adapter_name = shared.adapter.get_info().name;

        if shared.is_software_adapter {
            frame_pipeline::note_software_adapter_in_use();
        }

        Ok(Self {
            _instance: shared.instance,
            _adapter: shared.adapter,
            device: shared.device,
            queue: shared.queue,
            options,
            background_textures,
            meta,
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            is_software_adapter: shared.is_software_adapter,
            adapter_name,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub fn from_shared_device(
        shared: SharedWgpuDevice,
        options: RenderOptions,
        meta: StudioRecordingMeta,
        recording_meta: RecordingMeta,
        background_textures: Arc<BackgroundTextureCache>,
    ) -> Self {
        let adapter_name = shared.adapter.get_info().name;
        if shared.is_software_adapter {
            frame_pipeline::note_software_adapter_in_use();
        }
        Self {
            _instance: shared.instance,
            _adapter: shared.adapter,
            device: shared.device,
            queue: shared.queue,
            options,
            background_textures,
            meta,
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            is_software_adapter: shared.is_software_adapter,
            adapter_name,
        }
    }

    pub async fn new(
        segments: &[SegmentRecordings],
        recording_meta: RecordingMeta,
        meta: StudioRecordingMeta,
    ) -> Result<Self, RenderingError> {
        let first_segment = segments.first().ok_or(RenderingError::NoSegments)?;

        let options = RenderOptions {
            screen_size: XY::new(first_segment.display.width, first_segment.display.height),
            camera_size: first_segment
                .camera
                .as_ref()
                .map(|c| XY::new(c.width, c.height)),
            preserve_screen_alpha: false,
        };

        Self::new_with_options(options, recording_meta, meta).await
    }

    /// [`Self::new`] with the `RenderOptions` supplied by the caller instead
    /// of probed from segment videos -- the still-image path (screenshot
    /// editors), where there is no `SegmentRecordings` to measure and the
    /// alpha channel must survive (`preserve_screen_alpha`).
    pub async fn new_with_options(
        options: RenderOptions,
        recording_meta: RecordingMeta,
        meta: StudioRecordingMeta,
    ) -> Result<Self, RenderingError> {
        let constants_phase = readiness::Phase::start("constants.new");
        let shared = create_shared_device().await?;
        let adapter_name = shared.adapter.get_info().name;
        let SharedWgpuDevice {
            instance,
            adapter,
            device,
            queue,
            is_software_adapter,
        } = shared;

        let background_textures = Arc::new(BackgroundTextureCache::default());

        if is_software_adapter {
            frame_pipeline::note_software_adapter_in_use();
        }

        constants_phase.finish("returned");
        Ok(Self {
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options,
            background_textures,
            meta,
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            is_software_adapter,
            adapter_name,
        })
    }
}

/// One pane of the split-screen layout. `target` is the fully-split destination
/// rect in output px `[x0,y0,x1,y1]`. The crop is NOT stored as a fixed rect —
/// during the morph it is re-derived each frame from the *current* (lerped)
/// target's aspect so crop aspect always equals target aspect (no distortion);
/// `focal`/`zoom` (within `src_origin`+`src_size`, the source sub-region in frame
/// px) are blended from identity toward these as the morph completes. `crop` is
/// the fully-split crop, kept only for the cursor remap.
#[derive(Clone, Copy, Debug)]
pub struct SplitPaneLayout {
    pub target: [f32; 4],
    pub crop: [f32; 4],
    pub focal: [f32; 2],
    pub zoom: f32,
    pub src_origin: [f32; 2],
    pub src_size: [f32; 2],
}

impl SplitPaneLayout {
    /// Crop matching `target_t`'s aspect, with focal/zoom blended from identity
    /// (centre, 1.0) toward this pane's values by `t`. At `t == 0` this
    /// reproduces the layer's pre-split crop (full source at the pre-split
    /// aspect); at `t == 1` it is the fully-split crop.
    fn crop_for(&self, target_t: [f32; 4], t: f32) -> [f32; 4] {
        let aspect = (target_t[2] - target_t[0]) / (target_t[3] - target_t[1]).max(f32::EPSILON);
        let focal = [
            lerp_f32(0.5, self.focal[0], t),
            lerp_f32(0.5, self.focal[1], t),
        ];
        let zoom = lerp_f32(1.0, self.zoom, t);
        fit_crop_to_target(self.src_origin, self.src_size, aspect, focal, zoom)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SplitLayoutComputed {
    pub screen: SplitPaneLayout,
    pub camera: SplitPaneLayout,
    /// 0..1 morph amount; the layers lerp from their normal layout toward these
    /// panes by this factor, giving the fade in/out at segment boundaries.
    pub factor: f64,
    /// 0..1 share of the split that is the floating-cards variant (always
    /// <= `factor`). The pane targets above already blend toward the padded
    /// cards by it; the uniform builders use it to keep rounding/shadow chrome
    /// alive on the cards instead of fading it out like classic split-screen.
    pub floating: f64,
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_bounds(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        lerp_f32(a[0], b[0], t),
        lerp_f32(a[1], b[1], t),
        lerp_f32(a[2], b[2], t),
        lerp_f32(a[3], b[3], t),
    ]
}

fn snap_bounds_to_output_pixels(bounds: [f32; 4], output_size: [f32; 2]) -> [f32; 4] {
    let max_x = output_size[0].max(1.0);
    let max_y = output_size[1].max(1.0);
    let mut x0 = bounds[0].round().clamp(0.0, max_x);
    let mut y0 = bounds[1].round().clamp(0.0, max_y);
    let mut x1 = bounds[2].round().clamp(0.0, max_x);
    let mut y1 = bounds[3].round().clamp(0.0, max_y);

    if x1 <= x0 {
        if x0 < max_x {
            x1 = (x0 + 1.0).min(max_x);
        } else {
            x0 = (x1 - 1.0).max(0.0);
        }
    }

    if y1 <= y0 {
        if y0 < max_y {
            y1 = (y0 + 1.0).min(max_y);
        } else {
            y0 = (y1 - 1.0).max(0.0);
        }
    }

    [x0, y0, x1, y1]
}

fn inset_crop_bounds(bounds: [f32; 4], frame_size: [f32; 2], inset: f32) -> [f32; 4] {
    let max_x = frame_size[0].max(1.0);
    let max_y = frame_size[1].max(1.0);
    let x0 = bounds[0].min(bounds[2]).clamp(0.0, max_x);
    let y0 = bounds[1].min(bounds[3]).clamp(0.0, max_y);
    let x1 = bounds[0].max(bounds[2]).clamp(0.0, max_x);
    let y1 = bounds[1].max(bounds[3]).clamp(0.0, max_y);
    let inset_x = inset.min(((x1 - x0) - 1.0).max(0.0) * 0.5);
    let inset_y = inset.min(((y1 - y0) - 1.0).max(0.0) * 0.5);

    [x0 + inset_x, y0 + inset_y, x1 - inset_x, y1 - inset_y]
}

/// Size of the camera bubble in output px at `scale` of the frame's shorter
/// axis.
fn camera_bubble_size(
    shape: CameraShape,
    frame_size: [f32; 2],
    min_axis: f32,
    scale: f32,
    camera_padding: f32,
) -> [f32; 2] {
    let aspect = frame_size[0] / frame_size[1];
    match shape {
        CameraShape::Source => {
            if aspect >= 1.0 {
                [
                    (min_axis * scale + camera_padding) * aspect,
                    min_axis * scale + camera_padding,
                ]
            } else {
                [
                    min_axis * scale + camera_padding,
                    (min_axis * scale + camera_padding) / aspect,
                ]
            }
        }
        CameraShape::Square => [
            min_axis * scale + camera_padding,
            min_axis * scale + camera_padding,
        ],
    }
}

/// Top-left of the camera rect in output px. `manual_position` (normalized
/// center, clamped fully in-frame) overrides the corner/edge `position` enum.
fn compute_camera_position(
    camera: &Camera,
    output_size: [f32; 2],
    subject_size: [f32; 2],
    camera_padding: f32,
) -> [f32; 2] {
    if let Some(manual) = camera.manual_position {
        let x = manual.x as f32 * output_size[0] - subject_size[0] / 2.0;
        let y = manual.y as f32 * output_size[1] - subject_size[1] / 2.0;
        return [
            x.clamp(0.0, (output_size[0] - subject_size[0]).max(0.0)),
            y.clamp(0.0, (output_size[1] - subject_size[1]).max(0.0)),
        ];
    }

    let camera_padding = if camera.background_blur.removes_background() {
        0.0
    } else {
        camera_padding
    };
    let x = match &camera.position.x {
        CameraXPosition::Left => camera_padding,
        CameraXPosition::Center => output_size[0] / 2.0 - subject_size[0] / 2.0,
        CameraXPosition::Right => output_size[0] - camera_padding - subject_size[0],
    };
    let y = match &camera.position.y {
        CameraYPosition::Top => camera_padding,
        CameraYPosition::Bottom => output_size[1] - subject_size[1] - camera_padding,
    };

    [x, y]
}

/// Largest centred crop of `src` (origin+size, frame px) matching `target_aspect`
/// (aspect-fill, no letterboxing), then tightened by `zoom` (>=1 zooms in) and
/// recentred on the normalized `focal` point, clamped to stay inside `src`.
/// Mirrors the camera-only fill-crop derivation, generalized with pan + zoom.
fn fit_crop_to_target(
    src_origin: [f32; 2],
    src_size: [f32; 2],
    target_aspect: f32,
    focal: [f32; 2],
    zoom: f32,
) -> [f32; 4] {
    let src_aspect = src_size[0] / src_size[1].max(f32::EPSILON);
    let (base_w, base_h) = if src_aspect > target_aspect {
        (src_size[1] * target_aspect, src_size[1])
    } else {
        (src_size[0], src_size[0] / target_aspect.max(f32::EPSILON))
    };
    let zoom = zoom.max(0.01);
    let w = (base_w / zoom).min(src_size[0]);
    let h = (base_h / zoom).min(src_size[1]);
    let focal_px = [
        src_origin[0] + focal[0].clamp(0.0, 1.0) * src_size[0],
        src_origin[1] + focal[1].clamp(0.0, 1.0) * src_size[1],
    ];
    let x0 = (focal_px[0] - w * 0.5).clamp(src_origin[0], src_origin[0] + src_size[0] - w);
    let y0 = (focal_px[1] - h * 0.5).clamp(src_origin[1], src_origin[1] + src_size[1] - h);
    [x0, y0, x0 + w, y0 + h]
}

/// One in-flight click ripple: where the drawn cursor was when the button
/// went down, and how far through its animation it is.
#[derive(Clone, Debug)]
pub struct ClickRipple {
    pub position: Coord<RawDisplayUVSpace>,
    pub progress: f32,
}

#[derive(Clone, Debug)]
pub struct ProjectUniforms {
    pub timeline_tail: bool,
    black_background: bool,
    pub output_size: (u32, u32),
    pub cursor_size: f32,
    pub cursor_x_axis_tilt_radians: f32,
    pub frame_rate: u32,
    pub frame_number: u32,
    pub recording_time: f64,
    display: CompositeVideoFrameUniforms,
    camera: Option<CompositeVideoFrameUniforms>,
    camera_only: Option<CompositeVideoFrameUniforms>,
    /// The camera slot shows the project's still picture: there is nothing
    /// for the per-frame background blur to do.
    camera_is_picture: bool,
    /// Decorative frame chrome around the display; `None` when no frame style
    /// is active.
    pub frame_chrome: Option<frame_chrome::FrameChromeUniforms>,
    /// The recording device's physical notch, redrawn over the capture;
    /// `None` when the overlay is off or the recording has no notch.
    pub notch: Option<layers::NotchUniforms>,
    /// Shared verbatim by the display card, background grade pass, and
    /// cursor — grain/vignette continuity depends on identical params.
    screen_color_grade: ColorGradeUniformParams,
    /// Final placement of the outer display card (chrome included) in output
    /// px. Equals `display.target_bounds` when no frame is active.
    display_outer_bounds: [f32; 4],
    interpolated_cursor: Option<InterpolatedCursorPosition>,
    pub prev_cursor: Option<InterpolatedCursorPosition>,
    /// 0..1 multiplier from clips that hide the cursor (with the fade at
    /// their edges); the cursor and click-ripple layers scale by it.
    pub cursor_clip_visibility: f32,
    pub click_ripples: Vec<ClickRipple>,
    cursor_event_order: CursorEventOrder,
    pub project: Arc<ProjectConfiguration>,
    pub zoom: InterpolatedZoom,
    pub scene: InterpolatedScene,
    pub split: Option<SplitLayoutComputed>,
    /// Display-card morph driven by a non-Overlay text segment; `None` when
    /// no takeover is active. The cursor layer follows it the same way it
    /// follows `split`.
    pub takeover: Option<TakeoverDisplayMorph>,
    pub resolution_base: XY<u32>,
    /// How the display card moved since the previous frame, per frame;
    /// `None` on the first frame and across a zoom snap. The cursor rides
    /// inside the card, so its blur is measured with this motion added.
    pub display_motion: Option<DisplayMotionDelta>,
    pub motion_blur_amount: f32,
    pub masks: Arc<[PreparedMask]>,
    pub texts: Arc<[PreparedText]>,
    /// Shape-track marks for this frame, drawn in output-frame space like
    /// text: zoom, crop, scenes and the 3D camera never move them.
    pub shapes: Arc<[PreparedShape]>,
    pub(crate) images: Arc<[PreparedImage]>,
    pub(crate) image_referenced: Arc<HashSet<PathBuf>>,
    pub audio_visualizer: Vec<PreparedShape>,
    /// Effective 3D camera state for this frame; `None` when the frame is
    /// outside every 3d segment (the warp and blur passes are skipped).
    pub camera3d: Option<Camera3DFrame>,
    /// The 2D zoom re-expressed as an on-screen card magnification while a 3D
    /// pose is active (the display itself renders unzoomed into the card).
    pub camera3d_zoom: Option<camera3d::Camera3DScreenZoom>,
    /// The screen's enhancement for this frame, used only when `quality`
    /// enhances.
    pub screen_enhance: ScreenEnhanceFrame,
    pub quality: RenderQuality,
}

#[derive(Clone, Copy)]
enum UniformHashScope {
    Full,
    Base,
}

impl ProjectUniforms {
    fn hash_uniform_fields(
        &self,
        hasher: &mut FingerprintHasher,
        scope: UniformHashScope,
        include_time: bool,
    ) {
        use frame_spans::PixelHash;

        self.timeline_tail.pixel_hash(hasher);
        self.black_background.pixel_hash(hasher);
        self.output_size.pixel_hash(hasher);
        self.frame_rate.pixel_hash(hasher);
        if include_time {
            self.frame_number.pixel_hash(hasher);
            self.recording_time.pixel_hash(hasher);
        }
        self.display.pixel_hash(hasher);
        self.camera.pixel_hash(hasher);
        self.camera_only.pixel_hash(hasher);
        self.camera_is_picture.pixel_hash(hasher);
        self.frame_chrome.pixel_hash(hasher);
        self.notch.pixel_hash(hasher);
        self.screen_color_grade.pixel_hash(hasher);
        self.display_outer_bounds.pixel_hash(hasher);
        if matches!(scope, UniformHashScope::Base) {
            frame_spans::hash_base_project(&self.project, hasher);
        } else {
            frame_spans::hash_project(&self.project, hasher);
        }
        self.zoom.pixel_hash(hasher);
        self.scene.pixel_hash(hasher);
        self.split.pixel_hash(hasher);
        self.takeover.pixel_hash(hasher);
        self.resolution_base.pixel_hash(hasher);
        self.camera3d.pixel_hash(hasher);
        self.camera3d_zoom.pixel_hash(hasher);
        self.screen_enhance.pixel_hash(hasher);
        self.quality.pixel_hash(hasher);
        if matches!(scope, UniformHashScope::Full) {
            self.cursor_size.pixel_hash(hasher);
            self.cursor_x_axis_tilt_radians.pixel_hash(hasher);
            self.interpolated_cursor.pixel_hash(hasher);
            self.prev_cursor.pixel_hash(hasher);
            self.cursor_clip_visibility.pixel_hash(hasher);
            self.click_ripples.pixel_hash(hasher);
            match &self.display_motion {
                Some(motion)
                    if motion.start_delta.x != 0.0
                        || motion.start_delta.y != 0.0
                        || motion.size_delta.x != 0.0
                        || motion.size_delta.y != 0.0 =>
                {
                    hasher.write_u8(1);
                    motion.pixel_hash(hasher);
                }
                _ => hasher.write_u8(0),
            }
            self.motion_blur_amount.pixel_hash(hasher);
            self.masks.pixel_hash(hasher);
            self.texts.pixel_hash(hasher);
            self.shapes.pixel_hash(hasher);
            self.audio_visualizer.pixel_hash(hasher);
        }
    }

    pub(crate) fn has_prepared_dynamic_layers(&self) -> bool {
        let project = &self.project;
        let timeline = project.timeline.as_ref();
        let captions_active = project
            .captions
            .as_ref()
            .is_some_and(|captions| captions.settings.enabled)
            && timeline.is_some_and(|timeline| !timeline.caption_segments.is_empty());
        let keyboard_active = project
            .keyboard
            .as_ref()
            .is_some_and(|keyboard| keyboard.settings.enabled)
            && timeline.is_some_and(|timeline| !timeline.keyboard_segments.is_empty());
        let images_active = timeline.is_some_and(|timeline| {
            timeline
                .image_segments
                .iter()
                .any(|segment| segment.enabled)
        });
        captions_active || keyboard_active || images_active
    }

    pub(crate) fn full_frame_time_variant(
        &self,
        segment_frames: &DecodedSegmentFrames,
        cursor_events: &CursorEvents,
    ) -> bool {
        let project = &self.project;
        if matches!(
            project.background.source,
            cap_project::BackgroundSource::AnimatedGradient { .. }
        ) {
            return true;
        }
        if self.screen_enhance.is_active() {
            return true;
        }
        let cursor_drawn = !project.cursor.hide
            && self.cursor_clip_visibility > 0.0
            && self.interpolated_cursor.is_some();
        if cursor_drawn {
            if project.cursor.hide_when_idle && !cursor_events.moves.is_empty() {
                return true;
            }
            let time_ms = f64::from(segment_frames.recording_time) * 1000.0;
            if layers::cursor_press_time_variant(
                cursor_events,
                time_ms,
                project.cursor.press_animation,
            ) {
                return true;
            }
        }
        false
    }

    pub(crate) fn frame_span_fingerprint(
        &self,
        segment_frames: &DecodedSegmentFrames,
        cursor_events: &CursorEvents,
        render_display: bool,
    ) -> Fingerprint {
        let mut hasher = FingerprintHasher::new();
        render_display.pixel_hash(&mut hasher);
        let time_variant = self.full_frame_time_variant(segment_frames, cursor_events);
        self.hash_uniform_fields(&mut hasher, UniformHashScope::Full, time_variant);
        hasher.finish()
    }

    pub(crate) fn base_frame_fingerprint(&self, render_display: bool) -> Fingerprint {
        let mut hasher = FingerprintHasher::new();
        render_display.pixel_hash(&mut hasher);
        self.hash_uniform_fields(&mut hasher, UniformHashScope::Base, false);
        hasher.finish()
    }

    pub(crate) fn base_reuse_eligible(
        &self,
        segment_frames: &DecodedSegmentFrames,
        render_display: bool,
    ) -> bool {
        let _ = render_display;
        if self.timeline_tail {
            return false;
        }
        if self.camera3d.is_some() || self.camera3d_zoom.is_some() {
            return false;
        }
        if self.camera_background_effect_mode().is_some() {
            return false;
        }
        if !self.audio_visualizer.is_empty() {
            return false;
        }
        if self.notch.is_some() {
            return false;
        }
        if self.camera_is_picture
            || self.camera.is_some()
            || self.camera_only.is_some()
            || segment_frames.segment_has_camera
            || self.project.camera_picture.is_some()
        {
            return false;
        }
        if self.screen_enhance.is_active() {
            return false;
        }
        if matches!(
            self.project.background.source,
            cap_project::BackgroundSource::AnimatedGradient { .. }
        ) {
            return false;
        }
        true
    }
}

fn cursor_freeze_time(project: &ProjectConfiguration, duration: f64) -> Option<f32> {
    let seconds = project.cursor.stop_movement_in_last_seconds?;
    let video_end = project
        .timeline
        .as_ref()
        .filter(|timeline| !timeline.segments.is_empty())
        .map_or(duration, |timeline| timeline.video_duration());
    Some((video_end - f64::from(seconds)).max(0.0) as f32)
}

fn cursor_time_for_interpolation(time: f32, stop_time: Option<f32>) -> f32 {
    stop_time.map_or(time, |stop_time| time.min(stop_time))
}

fn collect_click_ripples(
    project: &ProjectConfiguration,
    cursor_events: &CursorEvents,
    now_ms: f64,
    cursor_stop_time: Option<f32>,
    cursor_interp_fn: &dyn Fn(f32) -> Option<InterpolatedCursorPosition>,
    clicks_ordered: bool,
) -> Vec<ClickRipple> {
    let ripple = &project.cursor.ripple;
    if project.cursor.hide || !ripple.enabled {
        return Vec::new();
    }

    let duration_ms = ripple.duration_clamped() as f64 * 1000.0;
    let clicks = cursor_events.clicks.as_slice();
    let clicks = if clicks_ordered {
        let start = clicks.partition_point(|click| now_ms - click.time_ms >= duration_ms);
        let clicks = &clicks[start..];
        let end = clicks.partition_point(|click| {
            let age_ms = now_ms - click.time_ms;
            age_ms >= 0.0 || age_ms.is_nan()
        });
        &clicks[..end]
    } else {
        clicks
    };
    let mut ripples: Vec<ClickRipple> = clicks
        .iter()
        .filter(|click| click.down)
        .filter_map(|click| {
            let age_ms = now_ms - click.time_ms;
            if age_ms < 0.0 || age_ms >= duration_ms {
                return None;
            }

            let cursor_time =
                cursor_time_for_interpolation((click.time_ms / 1000.0) as f32, cursor_stop_time);
            let position = cursor_interp_fn(cursor_time)?.position;

            Some(ClickRipple {
                position,
                progress: (age_ms / duration_ms) as f32,
            })
        })
        .collect();

    if ripples.len() > layers::MAX_CLICK_RIPPLES {
        ripples.drain(..ripples.len() - layers::MAX_CLICK_RIPPLES);
    }

    ripples
}

#[derive(Debug, Clone)]
pub struct Zoom {
    pub amount: f64,
    pub zoom_origin: Coord<FrameSpace>,
}

impl Zoom {
    pub fn apply_scale(&self, screen_position: Coord<FrameSpace>) -> Coord<FrameSpace> {
        (screen_position - self.zoom_origin) * self.amount + self.zoom_origin
    }
}

#[derive(Clone, Copy, Debug)]
struct MotionBounds {
    start: Coord<FrameSpace>,
    end: Coord<FrameSpace>,
}

impl MotionBounds {
    fn new(start: Coord<FrameSpace>, end: Coord<FrameSpace>) -> Self {
        Self { start, end }
    }

    fn size(&self) -> XY<f64> {
        (self.end - self.start).coord
    }

    fn center(&self) -> XY<f64> {
        (self.start.coord + self.end.coord) * 0.5
    }

    fn diagonal(&self) -> f64 {
        let size = self.size();
        (size.x * size.x + size.y * size.y).sqrt().max(f64::EPSILON)
    }

    fn point_to_uv(&self, point: XY<f64>) -> XY<f32> {
        let size = self.size();
        XY::new(
            ((point.x - self.start.coord.x) / size.x.max(f64::EPSILON)) as f32,
            ((point.y - self.start.coord.y) / size.y.max(f64::EPSILON)) as f32,
        )
    }

    fn top_left(&self) -> XY<f64> {
        self.start.coord
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct MotionAnalysis {
    movement_px: XY<f32>,
    movement_uv: XY<f32>,
    movement_magnitude: f32,
    /// Length of the per-frame (width, height) size delta in px. Compared
    /// against the center delta to decide zoom-vs-move dominance.
    size_delta_px: f32,
    zoom_center_uv: XY<f32>,
    zoom_magnitude: f32,
    /// The frame is larger than it was: a zoom in.
    zoom_growing: bool,
    /// Forces the zoom (radial) branch regardless of dominance — used by
    /// scene transitions that inject synthetic zoom blur.
    prefer_zoom: bool,
}

#[derive(Clone, Copy, Debug)]
struct MotionBlurComputation {
    descriptor: MotionBlurDescriptor,
}

/// The display card this frame and how it changed since the previous one,
/// in output px per frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayMotionDelta {
    /// `[x0, y0, x1, y1]`.
    pub bounds: [f32; 4],
    pub start_delta: XY<f32>,
    pub size_delta: XY<f32>,
}

impl DisplayMotionDelta {
    /// How far the card carried a point at `position` (output px, this
    /// frame) since the previous frame.
    pub fn carried(&self, position: XY<f32>) -> XY<f32> {
        let width = (self.bounds[2] - self.bounds[0]).max(f32::EPSILON);
        let height = (self.bounds[3] - self.bounds[1]).max(f32::EPSILON);
        let relative = XY::new(
            (position.x - self.bounds[0]) / width,
            (position.y - self.bounds[1]) / height,
        );
        XY::new(
            self.start_delta.x + relative.x * self.size_delta.x,
            self.start_delta.y + relative.y * self.size_delta.y,
        )
    }
}

impl MotionBlurComputation {
    fn none() -> Self {
        Self {
            descriptor: MotionBlurDescriptor::none(),
        }
    }
}

fn analyze_motion(current: &MotionBounds, previous: &MotionBounds) -> MotionAnalysis {
    let mut analysis = MotionAnalysis::default();

    let current_center = current.center();
    let prev_center = previous.center();
    let movement_px = XY::new(
        (current_center.x - prev_center.x) as f32,
        (current_center.y - prev_center.y) as f32,
    );

    let current_size = current.size();
    let previous_size = previous.size();

    // Normalize per axis (the shader converts UV back to px by multiplying
    // each axis by its own target size); a shared min-span divisor would
    // stretch the smear on the longer axis of a non-square card.
    let span_x = (current_size.x.max(previous_size.x)).max(1.0) as f32;
    let span_y = (current_size.y.max(previous_size.y)).max(1.0) as f32;
    let movement_uv = XY::new(movement_px.x / span_x, movement_px.y / span_y);
    let movement_magnitude = (movement_uv.x * movement_uv.x + movement_uv.y * movement_uv.y).sqrt();

    let size_delta = XY::new(
        (current_size.x - previous_size.x) as f32,
        (current_size.y - previous_size.y) as f32,
    );
    let size_delta_px = (size_delta.x * size_delta.x + size_delta.y * size_delta.y).sqrt();

    let prev_diag = previous.diagonal();
    let curr_diag = current.diagonal();
    let zoom_magnitude = if prev_diag <= f64::EPSILON {
        0.0
    } else {
        ((curr_diag - prev_diag).abs() / prev_diag) as f32
    };

    // The radial blur converges on the point the frame scales about, for a
    // zoom in and a zoom out alike.
    let zoom_center_point = zoom_fixed_point(current, previous).unwrap_or(previous.center());

    analysis.movement_px = movement_px;
    analysis.movement_uv = movement_uv;
    analysis.movement_magnitude = movement_magnitude;
    analysis.size_delta_px = size_delta_px;
    analysis.zoom_magnitude = zoom_magnitude;
    analysis.zoom_growing = curr_diag > prev_diag;
    // Not clamped to the card: a zoom that also pans scales about a point
    // off the card, and the rays still converge on it.
    let zoom_center_uv = current.point_to_uv(zoom_center_point);
    analysis.zoom_center_uv = if zoom_center_uv.x.is_finite() && zoom_center_uv.y.is_finite() {
        zoom_center_uv
    } else {
        XY::new(0.5, 0.5)
    };
    analysis
}

/// The point that stays put while the frame scales from `previous` to
/// `current`: where every corner's path meets. Solved per axis from
/// `x' = s * x + t` (`s` the diagonal ratio), so it holds for every target,
/// including one on the frame's diagonal where pairing opposite corners'
/// paths gives two collinear lines and no single crossing.
fn zoom_fixed_point(current: &MotionBounds, previous: &MotionBounds) -> Option<XY<f64>> {
    let previous_diagonal = previous.diagonal();
    if previous_diagonal <= f64::EPSILON {
        return None;
    }
    let scale = current.diagonal() / previous_diagonal;
    if !scale.is_finite() || (1.0 - scale).abs() <= 1e-9 {
        return None;
    }
    let point = (current.top_left() - previous.top_left() * scale) / (1.0 - scale);
    (point.x.is_finite() && point.y.is_finite()).then_some(point)
}

fn clamp_vector(vec: XY<f32>, max_len: f32) -> XY<f32> {
    let len = (vec.x * vec.x + vec.y * vec.y).sqrt();
    if len <= max_len || len <= f32::EPSILON {
        vec
    } else {
        vec * (max_len / len)
    }
}

/// Length-based blur semantics: the user amount scales the LENGTH of the
/// smear (linear in the per-frame delta, no response curve) and the shader
/// outputs the fully blurred result — strength is a pure on/off gate, never a
/// crossfade with the sharp frame. Per frame the dominant delta wins: a size
/// change larger than the center shift renders radial zoom blur, anything
/// else a directional smear. Both fade out naturally because a zero-length
/// kernel is the identity, so no threshold ramp is needed — just a ~1px
/// activation floor to skip imperceptible work.
fn resolve_motion_descriptor(
    analysis: &MotionAnalysis,
    base_amount: f32,
    move_multiplier: f32,
    zoom_multiplier: f32,
) -> MotionBlurDescriptor {
    if base_amount <= f32::EPSILON {
        return MotionBlurDescriptor::none();
    }

    let move_px = (analysis.movement_px.x * analysis.movement_px.x
        + analysis.movement_px.y * analysis.movement_px.y)
        .sqrt();
    let zoom_dominant = analysis.prefer_zoom || analysis.size_delta_px > move_px;

    if zoom_dominant {
        let zoom_strength = base_amount * zoom_multiplier;
        if zoom_strength <= 0.0
            || (analysis.size_delta_px < MOTION_ACTIVATION_PX && !analysis.prefer_zoom)
        {
            return MotionBlurDescriptor::none();
        }
        let zoom_cap = if analysis.prefer_zoom {
            TRANSITION_ZOOM_CAP
        } else {
            MAX_ZOOM_BLUR_AMOUNT
        };
        let zoom_amount = (analysis.zoom_magnitude * zoom_strength).min(zoom_cap);
        if zoom_amount <= f32::EPSILON {
            return MotionBlurDescriptor::none();
        }
        MotionBlurDescriptor::zoom(
            analysis.zoom_center_uv,
            zoom_amount,
            1.0,
            analysis.zoom_growing,
        )
    } else {
        let move_strength = base_amount * move_multiplier;
        if move_strength <= 0.0 || move_px < MOTION_ACTIVATION_PX {
            return MotionBlurDescriptor::none();
        }
        let vector = XY::new(
            analysis.movement_uv.x * move_strength,
            analysis.movement_uv.y * move_strength,
        );
        MotionBlurDescriptor::movement(clamp_vector(vector, MOTION_VECTOR_CAP), 1.0)
    }
}

/// The blur kernel the composite shader runs for this project's screen
/// motion rules.
fn motion_blur_kernel(project: &ProjectConfiguration) -> f32 {
    if project.screen_motion_version >= cap_project::SCREEN_MOTION_VERSION {
        1.0
    } else {
        0.0
    }
}

fn normalized_motion_amount(user_motion_blur: f32, fps: f32) -> f32 {
    if user_motion_blur <= f32::EPSILON {
        0.0
    } else {
        (user_motion_blur * (fps / MOTION_BLUR_BASELINE_FPS)).max(0.0)
    }
}

const CAMERA_PADDING: f32 = 50.0;
const CAMERA_EDGE_CROP_INSET_PX: f32 = 2.0;

/// Output aspect ratio at/above which split-screen lays the screen and camera
/// side-by-side (left/right). Below it (portrait/narrow output) the panes stack
/// top/bottom instead.
const SPLIT_STACK_ASPECT_THRESHOLD: f32 = 1.0;

/// Floating split layout ([`SceneMode::Floating`]): outer padding around the
/// cards AND the gap between them, as a fraction of the output's smaller axis.
/// Mirrored in the editor overlay (SplitScreenOverlay.tsx) so its drag panes
/// line up with the rendered cards.
const FLOATING_PADDING_FRAC: f32 = 0.05;
/// Share of the content span (after padding + gap) given to the camera card
/// when the cards sit side-by-side. The remainder goes to the screen card.
const FLOATING_CAMERA_FRAC: f32 = 0.30;
/// As above when the cards stack vertically (portrait/narrow outputs).
const FLOATING_CAMERA_FRAC_STACKED: f32 = 0.40;
/// Corner radius of both floating cards as a fraction of the output's smaller
/// axis. The mode supplies its own radius (instead of the background/camera
/// rounding settings, which are tuned for full-frame and PiP sizes) so the two
/// cards always share one corner language out of the box.
const FLOATING_ROUNDING_FRAC: f32 = 0.028;

const SCREEN_MAX_PADDING: f64 = 0.4;
const MAX_OUTPUT_DIMENSION: u32 = 8192;

#[derive(Clone, Copy, Debug, PartialEq)]
struct NotchPlacement {
    bounds: [f32; 4],
    size: [f32; 2],
    full_size: [f32; 2],
    source_crop: [f32; 4],
}

/// Places the visible part of a notch on the output frame while retaining the
/// source crop and full raster size, or returns `None` when nothing remains.
///
/// The notch is part of the screen rather than decoration around it, so it goes
/// through the same RawDisplaySpace -> zoomed frame space chain the cursor
/// uses. Crop, padding, aspect fit and zoom all follow from that for free.
fn notch_bounds(
    notch: cap_project::DisplayNotch,
    options: &RenderOptions,
    project: &ProjectConfiguration,
    layout: DisplayLayout,
    zoom: &InterpolatedZoom,
) -> Option<NotchPlacement> {
    let screen = options.screen_size.map(|v| v as f64);
    let crop = ProjectUniforms::get_crop(options, project);
    let crop_start = crop.position.map(|v| v as f64);
    let crop_end = crop_start + crop.size.map(|v| v as f64);

    let notch_start = XY::new(notch.x * screen.x, 0.0);
    let notch_end = XY::new((notch.x + notch.width) * screen.x, notch.height * screen.y);
    let notch_size = notch_end - notch_start;
    if notch_size.x <= 0.0 || notch_size.y <= 0.0 {
        return None;
    }

    let left = notch_start.x.max(crop_start.x);
    let right = notch_end.x.min(crop_end.x);
    let top = notch_start.y.max(crop_start.y);
    let bottom = notch_end.y.min(crop_end.y);

    if right <= left || bottom <= top {
        return None;
    }

    let to_output = |p: XY<f64>| {
        let position = (p - crop_start) / crop.size.map(f64::from);
        let scale = zoom.bounds.bottom_right - zoom.bounds.top_left;
        position * layout.content_size * scale
            + zoom.bounds.top_left * layout.content_size
            + layout.content_offset
    };

    let start = to_output(XY::new(left, top));
    let end = to_output(XY::new(right, bottom));
    let full_start = to_output(notch_start);
    let full_end = to_output(notch_end);
    let size = [(end.x - start.x) as f32, (end.y - start.y) as f32];
    let full_size = [
        (full_end.x - full_start.x) as f32,
        (full_end.y - full_start.y) as f32,
    ];
    if size[0] <= 0.0 || size[1] <= 0.0 || full_size[0] <= 0.0 || full_size[1] <= 0.0 {
        return None;
    }

    Some(NotchPlacement {
        bounds: [start.x as f32, start.y as f32, end.x as f32, end.y as f32],
        size,
        full_size,
        source_crop: [
            ((left - notch_start.x) / notch_size.x).clamp(0.0, 1.0) as f32,
            ((top - notch_start.y) / notch_size.y).clamp(0.0, 1.0) as f32,
            ((right - notch_start.x) / notch_size.x).clamp(0.0, 1.0) as f32,
            ((bottom - notch_start.y) / notch_size.y).clamp(0.0, 1.0) as f32,
        ],
    })
}

const MOTION_BLUR_BASELINE_FPS: f32 = 60.0;
/// Velocity is measured strictly against the previous frame (frame f vs
/// f-1); averaging over more frames lags peaks and lets blur linger after
/// motion stops.
const DISPLAY_MOTION_SAMPLE_FRAMES: u32 = 1;
/// Skip blur when the per-frame delta is under ~1px — a sub-pixel kernel is
/// visually the identity, so there is no pop at the boundary.
const MOTION_ACTIVATION_PX: f32 = 1.0;
/// Safety ceiling on the smear length (in display-card UV, 1.0 = the card's
/// smaller axis). Real spring motion peaks around 0.05-0.10; this only guards
/// pathological single-frame teleports.
const MOTION_VECTOR_CAP: f32 = 0.15;
/// Safety ceiling on the radial zoom strength (|1 - diag ratio| per frame,
/// scaled by the user amount). Real zoom springs peak around 0.05-0.06.
const MAX_ZOOM_BLUR_AMOUNT: f32 = 0.5;
const DISPLAY_MOVE_MULTIPLIER: f32 = 1.0;
const DISPLAY_ZOOM_MULTIPLIER: f32 = 1.0;
const CAMERA_MULTIPLIER: f32 = 1.0;
const TRANSITION_ZOOM_CAP: f32 = 0.08;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MotionBlurMode {
    None,
    Movement,
    Zoom,
}

impl MotionBlurMode {
    fn as_f32(self) -> f32 {
        match self {
            MotionBlurMode::None => 0.0,
            MotionBlurMode::Movement => 1.0,
            MotionBlurMode::Zoom => 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct MotionBlurDescriptor {
    mode: MotionBlurMode,
    strength: f32,
    movement_vector_uv: [f32; 2],
    zoom_center_uv: [f32; 2],
    zoom_amount: f32,
    /// The frame grew this frame: the radial taps run away from the zoom
    /// centre, so the smear trails the motion as it does zooming out.
    zoom_outward: bool,
}

impl Default for MotionBlurDescriptor {
    fn default() -> Self {
        Self {
            mode: MotionBlurMode::None,
            strength: 0.0,
            movement_vector_uv: [0.0, 0.0],
            zoom_center_uv: [0.5, 0.5],
            zoom_amount: 0.0,
            zoom_outward: false,
        }
    }
}

impl MotionBlurDescriptor {
    fn none() -> Self {
        Self::default()
    }

    fn movement(vector_uv: XY<f32>, strength: f32) -> Self {
        Self {
            mode: MotionBlurMode::Movement,
            strength,
            movement_vector_uv: [vector_uv.x, vector_uv.y],
            zoom_center_uv: [0.5, 0.5],
            zoom_amount: 0.0,
            zoom_outward: false,
        }
    }

    fn zoom(center_uv: XY<f32>, zoom_amount: f32, strength: f32, outward: bool) -> Self {
        Self {
            mode: MotionBlurMode::Zoom,
            strength,
            movement_vector_uv: [0.0, 0.0],
            zoom_center_uv: [center_uv.x, center_uv.y],
            zoom_amount,
            zoom_outward: outward,
        }
    }

    /// The uniform's fourth parameter: 1 when the radial taps run outward.
    fn zoom_direction(&self) -> f32 {
        if self.zoom_outward { 1.0 } else { 0.0 }
    }
}

/// Final rendered placement of the display and camera layers in output-frame
/// pixels ([x0, y0, x1, y1]), used by the editor preview for hit-testing the
/// on-canvas move/resize overlays. `display` is the outer card — chrome
/// included when a decorative frame is active — so the overlay handles glue
/// to what the user actually sees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameLayout {
    pub display: [f32; 4],
    pub display_content: [f32; 4],
    pub camera: Option<[f32; 4]>,
    pub output_size: [u32; 2],
    /// Only the caption layer measures its box, so this is filled in after
    /// the frame renders and stays `None` from [`ProjectUniforms::frame_layout`].
    pub caption: Option<CaptionFrameBox>,
}

/// Unzoomed placement of the display card in output-frame pixels. Without a
/// decorative frame, outer == content.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DisplayLayout {
    pub outer_offset: XY<f64>,
    pub outer_size: XY<f64>,
    pub content_offset: XY<f64>,
    pub content_size: XY<f64>,
}

impl ProjectUniforms {
    pub fn with_quality(mut self, quality: RenderQuality) -> Self {
        self.quality = quality;
        self
    }

    /// Software adapters keep the plain frame: on one the network costs ten
    /// times the rest of the frame.
    pub(crate) fn display_enhancement(&self, software_adapter: bool) -> Option<ScreenEnhanceFrame> {
        (self.quality.enhances() && !software_adapter).then_some(self.screen_enhance)
    }

    /// 0..1 multiplier for recording-anchored overlays (captions, keyboard).
    /// A Fullscreen takeover hides the recording and pauses its clock, so the
    /// overlays fade with the display — they would otherwise hang frozen over
    /// the title card. Split takeovers keep the recording visible and playing,
    /// so the overlays stay.
    pub fn takeover_overlay_fade(&self) -> f32 {
        self.takeover
            .as_ref()
            .map_or(1.0, |takeover| takeover.overlay_fade)
    }

    pub fn frame_layout(&self) -> FrameLayout {
        FrameLayout {
            display: self.display_outer_bounds,
            display_content: self.display.target_bounds,
            camera: self.camera.as_ref().map(|c| c.target_bounds),
            output_size: [self.output_size.0, self.output_size.1],
            caption: None,
        }
    }

    fn auto_padding_factor(project: &ProjectConfiguration) -> f64 {
        let padding = project.background.padding;
        let padding = if padding.is_finite() {
            padding.clamp(0.0, 100.0)
        } else {
            0.0
        };
        padding / 100.0 * SCREEN_MAX_PADDING
    }

    /// The even-padding ratio `r`: every side of the screen gets `r` times
    /// the shorter crop side as margin in auto aspect. `None` in
    /// proportional mode and at zero padding, where both modes are the same
    /// layout and the proportional path keeps it bit-exact.
    fn even_padding_ratio(project: &ProjectConfiguration) -> Option<f64> {
        if project.background.padding_mode != PaddingMode::Even {
            return None;
        }
        let padding = project.background.padding;
        let ratio = if padding.is_finite() {
            padding.clamp(0.0, 100.0) / 100.0
        } else {
            0.0
        };
        (ratio > 0.0).then_some(ratio)
    }

    /// Fraction of the canvas's shorter side inset on every edge to get the
    /// area the screen fits in. Growing a canvas by `r` times the content's
    /// shorter side and insetting it by this fraction of the canvas's shorter
    /// side lands back on the content.
    fn even_canvas_inset(ratio: f64) -> f64 {
        ratio / (1.0 + 2.0 * ratio)
    }

    fn round_base_dimension(value: f64) -> u32 {
        ((value.ceil() as u32).saturating_add(1) & !1).max(2)
    }

    fn even_base_size(crop: &Crop, aspect: Option<f64>, ratio: f64) -> (u32, u32) {
        let crop_size = XY::new(f64::from(crop.size.x), f64::from(crop.size.y));
        let Some(target_aspect) = aspect else {
            let margin = crop_size.x.min(crop_size.y) * ratio;
            return (
                ((crop_size.x + 2.0 * margin) as u32).saturating_add(1) & !1,
                ((crop_size.y + 2.0 * margin) as u32).saturating_add(1) & !1,
            );
        };
        // Smallest canvas of the target aspect whose area, inset on every
        // edge by `even_canvas_inset` of its shorter side, holds the crop at
        // its own size, so a fixed aspect keeps source resolution. `share`
        // is each axis's length over the canvas's shorter side; solving
        // `axis * (1 - 2 * inset * share) = crop` per axis gives these.
        let grow = 1.0 + 2.0 * ratio;
        let height_share = target_aspect.min(1.0);
        let width_share = target_aspect.recip().min(1.0);
        let height = crop_size.y * grow / (grow - 2.0 * ratio * height_share);
        let width = crop_size.x * grow / (grow - 2.0 * ratio * width_share);
        let (width, height) = if width / target_aspect > height {
            (width, width / target_aspect)
        } else {
            (height * target_aspect, height)
        };
        (
            Self::round_even_base_dimension(width),
            Self::round_even_base_dimension(height),
        )
    }

    /// `round_base_dimension` with float noise from the inset divisions
    /// (1296.0000000000002) kept from rounding up a whole extra pair.
    fn round_even_base_dimension(value: f64) -> u32 {
        Self::round_base_dimension(value - 1e-6)
    }

    /// Even-padding display offset. The screen keeps its exact aspect and
    /// is centred, so the output's even-dimension rounding lands in the
    /// margins (at most a pixel per side) instead of stretching the screen.
    fn even_display_offset(
        output_size: XY<f64>,
        crop: &Crop,
        aspect: Option<f64>,
        cropped_aspect: f64,
        ratio: f64,
        output_scale: f64,
    ) -> XY<f64> {
        let Some(_) = aspect else {
            let crop_size = XY::new(f64::from(crop.size.x), f64::from(crop.size.y));
            let scale = output_scale
                .min(output_size.x / crop_size.x.max(1.0))
                .min(output_size.y / crop_size.y.max(1.0));
            return (output_size - crop_size * scale) / 2.0;
        };
        let margin = output_size.x.min(output_size.y) * Self::even_canvas_inset(ratio);
        let available = XY::new(
            (output_size.x - 2.0 * margin).max(1.0),
            (output_size.y - 2.0 * margin).max(1.0),
        );
        let content = if cropped_aspect <= available.x / available.y {
            XY::new(available.y * cropped_aspect, available.y)
        } else {
            XY::new(available.x, available.x / cropped_aspect)
        };
        (output_size - content) / 2.0
    }

    fn aspect_ratio_value(aspect: &AspectRatio) -> f64 {
        match aspect {
            AspectRatio::Square => 1.0,
            AspectRatio::Wide => 16.0 / 9.0,
            AspectRatio::Vertical => 9.0 / 16.0,
            AspectRatio::Classic => 4.0 / 3.0,
            AspectRatio::Tall => 3.0 / 4.0,
            AspectRatio::FiveByFour => 5.0 / 4.0,
            AspectRatio::ThreeByTwo => 3.0 / 2.0,
            AspectRatio::FourByFive => 4.0 / 5.0,
        }
    }

    fn fixed_aspect_base_size(crop: &Crop, target_aspect: f64, padding_factor: f64) -> (u32, u32) {
        let crop_aspect = crop.aspect_ratio() as f64;
        let padding = f64::from(u32::max(crop.size.x, crop.size.y)) * padding_factor * 2.0;

        if crop_aspect > target_aspect {
            let width = crop.size.x as f64 + padding;
            let height = width / target_aspect;
            (
                Self::round_base_dimension(width),
                Self::round_base_dimension(height),
            )
        } else {
            let height = crop.size.y as f64 + padding;
            let width = height * target_aspect;
            (
                Self::round_base_dimension(width),
                Self::round_base_dimension(height),
            )
        }
    }

    pub fn get_crop(options: &RenderOptions, project: &ProjectConfiguration) -> Crop {
        project.background.crop.as_ref().cloned().unwrap_or(Crop {
            position: XY { x: 0, y: 0 },
            size: XY {
                x: options.screen_size.x,
                y: options.screen_size.y,
            },
        })
    }

    #[allow(unused)]
    fn get_padding(options: &RenderOptions, project: &ProjectConfiguration) -> f64 {
        let crop = Self::get_crop(options, project);

        let basis = u32::max(crop.size.x, crop.size.y);
        let padding_factor = Self::auto_padding_factor(project);

        basis as f64 * padding_factor
    }

    pub fn get_base_size(options: &RenderOptions, project: &ProjectConfiguration) -> (u32, u32) {
        let crop = Self::get_crop(options, project);
        if let Some(ratio) = Self::even_padding_ratio(project) {
            let aspect = project.aspect_ratio.as_ref().map(Self::aspect_ratio_value);
            return Self::even_base_size(&crop, aspect, ratio);
        }
        let padding_factor = Self::auto_padding_factor(project);

        match &project.aspect_ratio {
            None => {
                let scale = 1.0 + padding_factor * 2.0;
                let width = ((crop.size.x as f64 * scale) as u32).saturating_add(1) & !1;
                let height = ((crop.size.y as f64 * scale) as u32).saturating_add(1) & !1;
                (width, height)
            }
            Some(AspectRatio::Square) => Self::fixed_aspect_base_size(&crop, 1.0, padding_factor),
            Some(AspectRatio::Wide) => {
                Self::fixed_aspect_base_size(&crop, 16.0 / 9.0, padding_factor)
            }
            Some(AspectRatio::Vertical) => {
                Self::fixed_aspect_base_size(&crop, 9.0 / 16.0, padding_factor)
            }
            Some(AspectRatio::Classic) => {
                Self::fixed_aspect_base_size(&crop, 4.0 / 3.0, padding_factor)
            }
            Some(AspectRatio::Tall) => {
                Self::fixed_aspect_base_size(&crop, 3.0 / 4.0, padding_factor)
            }
            Some(AspectRatio::FiveByFour) => {
                Self::fixed_aspect_base_size(&crop, 5.0 / 4.0, padding_factor)
            }
            Some(AspectRatio::ThreeByTwo) => {
                Self::fixed_aspect_base_size(&crop, 3.0 / 2.0, padding_factor)
            }
            Some(AspectRatio::FourByFive) => {
                Self::fixed_aspect_base_size(&crop, 4.0 / 5.0, padding_factor)
            }
        }
    }

    pub fn get_output_size(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
    ) -> (u32, u32) {
        let (base_width, base_height) = Self::get_base_size(options, project);

        let width_scale = resolution_base.x as f32 / base_width as f32;
        let height_scale = resolution_base.y as f32 / base_height as f32;
        // Past the device's texture limit every render target fails to
        // allocate (a padded 6K recording exported at its own size), so
        // scale down to fit it instead.
        let limit_scale = (MAX_OUTPUT_DIMENSION as f32 / base_width as f32)
            .min(MAX_OUTPUT_DIMENSION as f32 / base_height as f32);
        let scale = width_scale.min(height_scale).min(limit_scale);

        let scaled_width = (((base_width as f32 * scale) as u32).saturating_add(3) & !3)
            .clamp(4, MAX_OUTPUT_DIMENSION);
        let scaled_height = (((base_height as f32 * scale) as u32).saturating_add(1) & !1)
            .clamp(2, MAX_OUTPUT_DIMENSION);
        (scaled_width, scaled_height)
    }

    pub fn display_offset(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
    ) -> Coord<FrameSpace> {
        Coord::new(
            Self::display_layout(options, project, resolution_base, options.screen_size)
                .content_offset,
        )
    }

    /// Placement of the display card in output-frame pixels.
    ///
    /// Without a decorative frame the outer card IS the video, so the two
    /// rects are identical and every value matches the pre-frames math
    /// exactly. With a frame active, the outer card (video + chrome insets)
    /// is what fits the padded box, is centered / positioned by
    /// `display_position`, and is scaled by zoom; the video content rect sits
    /// inside it. Cursor and zoom math flow through the content rect via
    /// [`Self::display_offset`] / [`Self::display_size`].
    pub(crate) fn display_layout(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
        source_size: XY<u32>,
    ) -> DisplayLayout {
        let aspect = Self::display_source_aspect(options, project, source_size);
        let base = Self::display_base_offset(options, project, resolution_base, aspect).coord;
        let output_size = Self::get_output_size(options, project, resolution_base);
        Self::display_layout_in_box(project, output_size, base, aspect)
    }

    fn display_source_aspect(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        source_size: XY<u32>,
    ) -> f64 {
        let crop_size = Self::get_crop(options, project).size.map(f64::from);
        let source_scale = source_size.map(f64::from) / options.screen_size.map(f64::from);
        let crop_size = crop_size * source_scale;
        (crop_size.x / crop_size.y.max(f64::EPSILON)).max(f64::EPSILON)
    }

    /// The display layout a style segment renders with: its own padding and
    /// crop fitted inside the base project's output, or the plain layout when
    /// the style leaves those alone.
    fn styled_or_base_display_layout(
        options: &RenderOptions,
        base: &ProjectConfiguration,
        styled: &ProjectConfiguration,
        output_size: (u32, u32),
        resolution_base: XY<u32>,
        source_size: XY<u32>,
    ) -> DisplayLayout {
        let has_layout_override = Self::get_crop(options, base).size
            != Self::get_crop(options, styled).size
            || base.background.padding != styled.background.padding
            || base.background.padding_mode != styled.background.padding_mode;
        if has_layout_override {
            Self::styled_display_layout(options, styled, output_size, resolution_base, source_size)
        } else {
            Self::display_layout(options, styled, resolution_base, source_size)
        }
    }

    fn styled_display_layout(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        output_size: (u32, u32),
        resolution_base: XY<u32>,
        source_size: XY<u32>,
    ) -> DisplayLayout {
        let canvas = XY::new(output_size.0 as f64, output_size.1 as f64);
        let styled_output = Self::get_output_size(options, project, resolution_base);
        let styled_canvas = XY::new(styled_output.0 as f64, styled_output.1 as f64);
        let aspect = Self::display_source_aspect(options, project, source_size);
        let styled_offset =
            Self::display_base_offset(options, project, resolution_base, aspect).coord;
        let content = (styled_canvas - styled_offset) - styled_offset;
        let scale = (canvas.x / styled_canvas.x).min(canvas.y / styled_canvas.y);
        let base = (canvas - content * scale) / 2.0;
        Self::display_layout_in_box(project, output_size, base, aspect)
    }

    fn display_layout_in_box(
        project: &ProjectConfiguration,
        output_size: (u32, u32),
        base: XY<f64>,
        aspect: f64,
    ) -> DisplayLayout {
        let output_size = XY::new(output_size.0 as f64, output_size.1 as f64);
        // Same op order as the legacy display_size (end - offset - offset) so
        // the no-frame path stays bit-exact.
        let box_size = (output_size - base) - base;

        let style = FrameConfiguration::active_style(project.background.frame.as_ref());
        let (outer_offset, outer_size, content_offset, content_size) = if style == FrameStyle::None
        {
            (base, box_size, base, box_size)
        } else {
            let insets = frame_chrome::chrome_insets(style);
            // Insets are fractions of the content height; solve for the
            // largest content that keeps the outer card inside the box.
            let outer_w_per_h = aspect + insets.left + insets.right;
            let outer_h_per_h = 1.0 + insets.top + insets.bottom;
            let content_h = (box_size.x / outer_w_per_h)
                .min(box_size.y / outer_h_per_h)
                .max(1.0);
            let content_size = XY::new(content_h * aspect, content_h);
            let outer_size = XY::new(content_h * outer_w_per_h, content_h * outer_h_per_h);
            let outer_offset = base + (box_size - outer_size) / 2.0;
            let content_offset =
                outer_offset + XY::new(insets.left * content_h, insets.top * content_h);
            (outer_offset, outer_size, content_offset, content_size)
        };

        // The center may sit anywhere in-frame, so the display can overhang
        // the edges (revealing background) but can never be dragged fully
        // out of view.
        let delta = project
            .background
            .display_position
            .map(|position| {
                XY::new(
                    (position.x.clamp(0.0, 1.0) - 0.5) * output_size.x,
                    (position.y.clamp(0.0, 1.0) - 0.5) * output_size.y,
                )
            })
            .unwrap_or(XY::new(0.0, 0.0));

        DisplayLayout {
            outer_offset: outer_offset + delta,
            outer_size,
            content_offset: content_offset + delta,
            content_size,
        }
    }

    fn display_base_offset(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
        cropped_aspect: f64,
    ) -> Coord<FrameSpace> {
        let output_size = Self::get_output_size(options, project, resolution_base);
        let output_size = XY::new(output_size.0 as f64, output_size.1 as f64);
        let crop = Self::get_crop(options, project);

        if let Some(ratio) = Self::even_padding_ratio(project) {
            let (base_w, base_h) = Self::get_base_size(options, project);
            let output_scale = f64::min(
                output_size.x / f64::max(base_w as f64, 1.0),
                output_size.y / f64::max(base_h as f64, 1.0),
            );
            let aspect = project.aspect_ratio.as_ref().map(Self::aspect_ratio_value);
            return Coord::new(Self::even_display_offset(
                output_size,
                &crop,
                aspect,
                cropped_aspect,
                ratio,
                output_scale,
            ));
        }

        if project.aspect_ratio.is_none() {
            let (base_w, base_h) = Self::get_base_size(options, project);
            let output_scale = f64::min(
                output_size.x / f64::max(base_w as f64, 1.0),
                output_size.y / f64::max(base_h as f64, 1.0),
            );
            let padding_factor = Self::auto_padding_factor(project);

            return Coord::new(XY::new(
                crop.size.x as f64 * padding_factor * output_scale,
                crop.size.y as f64 * padding_factor * output_scale,
            ));
        }

        let output_aspect = output_size.x / output_size.y;

        let crop_start =
            Coord::<RawDisplaySpace>::new(XY::new(crop.position.x as f64, crop.position.y as f64));
        let crop_end = Coord::<RawDisplaySpace>::new(XY::new(
            (crop.position.x + crop.size.x) as f64,
            (crop.position.y + crop.size.y) as f64,
        ));

        let cropped_size = crop_end.coord - crop_start.coord;

        let padding = {
            let padding_factor = project.background.padding / 100.0 * SCREEN_MAX_PADDING;
            let crop_basis = f64::max(cropped_size.x, cropped_size.y);
            let base_padding = crop_basis * padding_factor;

            let (base_w, base_h) = Self::get_base_size(options, project);
            let output_scale = f64::min(
                output_size.x / f64::max(base_w as f64, 1.0),
                output_size.y / f64::max(base_h as f64, 1.0),
            );
            let max_padding = f64::max(
                f64::min((output_size.x - 1.0) / 2.0, (output_size.y - 1.0) / 2.0),
                0.0,
            );
            (base_padding * output_scale).min(max_padding)
        };

        let is_height_constrained = cropped_aspect <= output_aspect;

        let available_size = XY::new(
            (output_size.x - 2.0 * padding).max(1.0),
            (output_size.y - 2.0 * padding).max(1.0),
        );

        let target_size = if is_height_constrained {
            XY::new(available_size.y * cropped_aspect, available_size.y)
        } else {
            XY::new(available_size.x, available_size.x / cropped_aspect)
        };

        let target_offset = (output_size - target_size) / 2.0;

        Coord::new(if is_height_constrained {
            XY::new(target_offset.x, padding)
        } else {
            XY::new(padding, target_offset.y)
        })
    }

    pub fn display_size(
        options: &RenderOptions,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
    ) -> Coord<FrameSpace> {
        Coord::new(
            Self::display_layout(options, project, resolution_base, options.screen_size)
                .content_size,
        )
    }

    fn display_bounds(
        zoom: &InterpolatedZoom,
        display_offset: Coord<FrameSpace>,
        display_size: Coord<FrameSpace>,
    ) -> (Coord<FrameSpace>, Coord<FrameSpace>) {
        let base_end = display_offset + display_size;
        let zoom_start = Coord::new(zoom.bounds.top_left * display_size.coord);
        let zoom_end = Coord::new((zoom.bounds.bottom_right - 1.0) * display_size.coord);
        let start = display_offset + zoom_start;
        let end = base_end + zoom_end;
        (start, end)
    }

    fn camera_background_effect_mode(&self) -> Option<cap_camera_effects::BlurMode> {
        if self.timeline_tail || self.camera_is_picture {
            return None;
        }
        blur_mode_from_config(&self.project.camera.background_blur).filter(|mode| {
            *mode != cap_camera_effects::BlurMode::Remove
                || (self.camera.is_some() && self.scene.regular_camera_transition_opacity() > 0.01)
        })
    }

    fn compute_display_motion_blur(
        current: MotionBounds,
        previous: MotionBounds,
        has_previous: bool,
        base_amount: f32,
        extra_zoom: f32,
        frame_span: f32,
    ) -> MotionBlurComputation {
        if !has_previous || base_amount <= f32::EPSILON {
            return MotionBlurComputation::none();
        }

        let mut analysis = analyze_motion(&current, &previous);
        let frame_span = frame_span.max(1.0);
        analysis.movement_px = analysis.movement_px / frame_span;
        analysis.movement_uv = analysis.movement_uv / frame_span;
        analysis.movement_magnitude /= frame_span;
        analysis.size_delta_px /= frame_span;
        analysis.zoom_magnitude /= frame_span;
        if extra_zoom > 0.0 {
            analysis.zoom_magnitude = (analysis.zoom_magnitude + extra_zoom).min(3.0);
            analysis.prefer_zoom = true;
        }

        let descriptor = resolve_motion_descriptor(
            &analysis,
            base_amount,
            DISPLAY_MOVE_MULTIPLIER,
            DISPLAY_ZOOM_MULTIPLIER,
        );
        MotionBlurComputation { descriptor }
    }

    fn camera_zoom_factor(
        zoom: &InterpolatedZoom,
        scene: &InterpolatedScene,
        base_size: f32,
        scale_during_zoom: f32,
    ) -> f32 {
        let t = zoom.t as f32;
        let zoomed_size = base_size * scale_during_zoom;
        let lerp = t * zoomed_size + (1.0 - t) * base_size;
        lerp * scene.camera_scale as f32
    }

    fn compute_camera_motion_blur(
        current: MotionBounds,
        previous: MotionBounds,
        has_previous: bool,
        base_amount: f32,
    ) -> MotionBlurDescriptor {
        if !has_previous || base_amount <= f32::EPSILON {
            return MotionBlurDescriptor::none();
        }

        let analysis = analyze_motion(&current, &previous);
        resolve_motion_descriptor(&analysis, base_amount, CAMERA_MULTIPLIER, CAMERA_MULTIPLIER)
    }

    #[allow(dead_code)]
    fn auto_zoom_focus(
        cursor_events: &CursorEvents,
        time_secs: f32,
        smoothing: Option<SpringMassDamperSimulationConfig>,
        current_cursor: Option<InterpolatedCursorPosition>,
    ) -> Coord<RawDisplayUVSpace> {
        const PREVIOUS_SAMPLE_DELTA: f32 = 0.1;
        const MIN_LOOKAHEAD: f64 = 0.05;
        const MAX_LOOKAHEAD: f64 = 0.18;
        const MIN_FOLLOW_FACTOR: f64 = 0.2;
        const MAX_FOLLOW_FACTOR: f64 = 0.65;
        const SPEED_RESPONSE: f64 = 12.0;
        const VELOCITY_BLEND: f64 = 0.25;
        const MAX_SHIFT: f64 = 0.25;
        const MIN_SPEED: f64 = 0.002;

        let fallback = Coord::<RawDisplayUVSpace>::new(XY::new(0.5, 0.5));

        let current_cursor = match current_cursor
            .or_else(|| interpolate_cursor(cursor_events, time_secs, smoothing))
        {
            Some(cursor) => cursor,
            None => return fallback,
        };

        let previous_time = (time_secs - PREVIOUS_SAMPLE_DELTA).max(0.0);
        let previous_cursor = if previous_time < time_secs {
            interpolate_cursor(cursor_events, previous_time, smoothing)
        } else {
            None
        };

        let current_position = current_cursor.position.coord;
        let previous_position = previous_cursor
            .as_ref()
            .map(|c| c.position.coord)
            .unwrap_or(current_position);

        let delta_time = (time_secs - previous_time).max(f32::EPSILON) as f64;

        let simulation_velocity = XY::new(
            current_cursor.velocity.x as f64,
            current_cursor.velocity.y as f64,
        );

        let finite_velocity = if previous_cursor.is_some() {
            (current_position - previous_position) / delta_time
        } else {
            XY::new(0.0, 0.0)
        };

        let mut velocity = if smoothing.is_some() {
            simulation_velocity * (1.0 - VELOCITY_BLEND) + finite_velocity * VELOCITY_BLEND
        } else {
            finite_velocity
        };

        if velocity.x.is_nan() || velocity.y.is_nan() {
            velocity = XY::new(0.0, 0.0);
        }

        let speed = (velocity.x * velocity.x + velocity.y * velocity.y).sqrt();

        if speed < MIN_SPEED {
            return Coord::new(XY::new(
                current_position.x.clamp(0.0, 1.0),
                current_position.y.clamp(0.0, 1.0),
            ));
        }

        let speed_factor = (1.0 - (-speed / SPEED_RESPONSE).exp()).clamp(0.0, 1.0);

        let lookahead = MIN_LOOKAHEAD + (MAX_LOOKAHEAD - MIN_LOOKAHEAD) * speed_factor;
        let follow_strength =
            MIN_FOLLOW_FACTOR + (MAX_FOLLOW_FACTOR - MIN_FOLLOW_FACTOR) * speed_factor;

        let predicted_shift = XY::new(
            (velocity.x * lookahead).clamp(-MAX_SHIFT, MAX_SHIFT),
            (velocity.y * lookahead).clamp(-MAX_SHIFT, MAX_SHIFT),
        );

        let predicted_center = current_position + predicted_shift;
        let base_center = previous_cursor
            .map(|prev| {
                let retention = 0.45 + 0.25 * speed_factor;
                prev.position.coord * retention + current_position * (1.0 - retention)
            })
            .unwrap_or(current_position);

        let final_center =
            base_center * (1.0 - follow_strength) + predicted_center * follow_strength;

        Coord::new(XY::new(
            final_center.x.clamp(0.0, 1.0),
            final_center.y.clamp(0.0, 1.0),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
        cursor_events: &CursorEvents,
        segment_frames: &DecodedSegmentFrames,
        total_duration: f64,
        zoom_timeline: &ZoomTransformTimeline,
    ) -> Self {
        Self::new_with_cursor_event_order(
            constants,
            project,
            frame_number,
            fps,
            resolution_base,
            cursor_events,
            segment_frames,
            total_duration,
            zoom_timeline,
            CursorEventOrder::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_cursor_event_order(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
        cursor_events: &CursorEvents,
        segment_frames: &DecodedSegmentFrames,
        total_duration: f64,
        zoom_timeline: &ZoomTransformTimeline,
        cursor_event_order: CursorEventOrder,
    ) -> Self {
        let cursor = project.cursor_at(f64::from(frame_number) / f64::from(fps.max(1)));
        let cursor_smoothing = (!cursor.raw).then_some(SpringMassDamperSimulationConfig {
            tension: cursor.tension,
            mass: cursor.mass,
            friction: cursor.friction,
        });
        let click_spring_cfg = cursor.click_spring_config();

        let cursor_interp_fn = |time: f32| -> Option<InterpolatedCursorPosition> {
            match cursor_smoothing {
                Some(cfg) => interpolate_cursor_with_click_spring(
                    cursor_events,
                    time,
                    Some(cfg),
                    Some(click_spring_cfg),
                ),
                None => cursor_event_order.interpolate_raw(cursor_events, time),
            }
        };

        Self::new_inner(
            constants,
            project,
            frame_number,
            fps,
            resolution_base,
            cursor_events,
            segment_frames,
            total_duration,
            zoom_timeline,
            &cursor_interp_fn,
            cursor_event_order,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_precomputed_cursor(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
        cursor_events: &CursorEvents,
        segment_frames: &DecodedSegmentFrames,
        total_duration: f64,
        zoom_timeline: &ZoomTransformTimeline,
        precomputed_cursor: &PrecomputedCursorTimeline,
    ) -> Self {
        let frame_time = f64::from(frame_number) / f64::from(fps.max(1));
        let cursor = project.cursor_at(frame_time);
        let current_click = cursor.click_spring_config();
        let base_click = project.cursor.click_spring_config();
        let variant = if !cursor.raw
            && (cursor.raw != project.cursor.raw
                || cursor.tension != project.cursor.tension
                || cursor.mass != project.cursor.mass
                || cursor.friction != project.cursor.friction
                || current_click.tension != base_click.tension
                || current_click.mass != base_click.mass
                || current_click.friction != base_click.friction
                || CursorAnchors::from_config(cursor)
                    != CursorAnchors::from_config(&project.cursor))
        {
            Some(precomputed_cursor.cached_variant(
                cursor_events,
                SpringMassDamperSimulationConfig {
                    tension: cursor.tension,
                    mass: cursor.mass,
                    friction: cursor.friction,
                },
                current_click,
                CursorAnchors::from_config(cursor),
            ))
        } else {
            None
        };
        let cursor_interp_fn = |time: f32| -> Option<InterpolatedCursorPosition> {
            if cursor.raw {
                precomputed_cursor.interpolate_raw(cursor_events, time)
            } else {
                variant
                    .as_deref()
                    .unwrap_or(precomputed_cursor)
                    .interpolate(time)
            }
        };

        Self::new_inner(
            constants,
            project,
            frame_number,
            fps,
            resolution_base,
            cursor_events,
            segment_frames,
            total_duration,
            zoom_timeline,
            &cursor_interp_fn,
            precomputed_cursor.event_order(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        constants: &RenderVideoConstants,
        shared_project: &Arc<ProjectConfiguration>,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
        cursor_events: &CursorEvents,
        segment_frames: &DecodedSegmentFrames,
        total_duration: f64,
        zoom_timeline: &ZoomTransformTimeline,
        cursor_interp_fn: &dyn Fn(f32) -> Option<InterpolatedCursorPosition>,
        cursor_event_order: CursorEventOrder,
    ) -> Self {
        let project = shared_project.as_ref();
        let options = &constants.options;
        let timeline_time = f64::from(frame_number) / f64::from(fps.max(1));
        let timeline_tail = segment_frames.display_placeholder
            && segment_frames.screen_frame.is_none()
            && project
                .timeline
                .as_ref()
                .is_some_and(|timeline| timeline_time >= timeline.video_duration());
        let black_background = timeline_tail
            && !project.timeline.as_ref().is_some_and(|timeline| {
                timeline.style_segments.iter().any(|style| {
                    style.overrides.background.is_some() && style.is_active_at(timeline_time)
                })
            });
        let camera_picture = if timeline_tail {
            None
        } else {
            constants.camera_picture(project)
        };
        let camera_size = match &camera_picture {
            Some(picture) => Some(XY::new(picture.width(), picture.height())),
            None if timeline_tail => None,
            None => options.camera_size.map(|size| {
                segment_frames
                    .camera_frame
                    .as_ref()
                    .map_or(size, |frame| XY::new(frame.width(), frame.height()))
            }),
        };
        let output_size = Self::get_output_size(options, project, resolution_base);
        let source_size = segment_frames
            .screen_frame
            .as_ref()
            .map_or(segment_frames.screen_size, |frame| {
                XY::new(frame.width(), frame.height())
            });
        let fps_f32 = fps.max(1) as f32;
        let frame_time = timeline_time as f32;
        let cursor_clip_visibility = if timeline_tail {
            0.0
        } else {
            project.cursor_visibility_at(timeline_time) as f32
        };
        let camera_only_padding = project.camera_only_padding_at(timeline_time);
        let styled_project = constants
            .project_styles
            .resolve(shared_project, timeline_time);
        let display_layout = Self::styled_or_base_display_layout(
            options,
            project,
            styled_project.as_ref(),
            output_size,
            resolution_base,
            source_size,
        );
        let project = styled_project.as_ref();
        let prev_frame_time = if frame_number == 0 {
            0.0
        } else {
            (frame_number - 1) as f32 / fps_f32
        };
        let current_recording_time = segment_frames.recording_time;
        let prev_recording_time = (segment_frames.recording_time - 1.0 / fps_f32).max(0.0);

        let screen_color_grade = ColorGradeUniformParams::from_config(
            &project.color_correction.screen,
            frame_number,
            true,
        );
        let camera_color_grade = ColorGradeUniformParams::from_config(
            &project.color_correction.camera,
            frame_number,
            false,
        );

        let cursor_stop_time = cursor_freeze_time(project, total_duration);

        let cursor_time_for_interp =
            cursor_time_for_interpolation(current_recording_time, cursor_stop_time);
        let prev_cursor_time_for_interp =
            cursor_time_for_interpolation(prev_recording_time, cursor_stop_time);

        let cursor_motion_blur = project.cursor.motion_blur.clamp(0.0, 1.0);
        let screen_motion_blur = project.screen_motion_blur.clamp(0.0, 1.0);
        let has_previous = frame_number > 0;
        let normalized_screen_motion = normalized_motion_amount(screen_motion_blur, fps_f32);
        let motion_blur_kernel = motion_blur_kernel(project);

        let crop = Self::get_crop(options, project);

        let interpolated_cursor = cursor_interp_fn(cursor_time_for_interp);
        let cursor_history = |time| {
            if cursor_event_order.continuous_between(cursor_events, time, cursor_time_for_interp) {
                cursor_interp_fn(time)
            } else {
                None
            }
        };
        let prev_interpolated_cursor = cursor_history(prev_cursor_time_for_interp);
        let click_ripples = collect_click_ripples(
            project,
            cursor_events,
            current_recording_time as f64 * 1000.0,
            cursor_stop_time,
            cursor_interp_fn,
            cursor_event_order.clicks,
        );
        let lookback_t = (cursor_time_for_interp - 0.4).max(0.0);
        let past_cursor_for_tilt = cursor_history(lookback_t);

        let cursor_x_axis_tilt_radians =
            if let (Some(cur), Some(past)) = (&interpolated_cursor, past_cursor_for_tilt) {
                let delta_x_norm = cur.position.coord.x - past.position.coord.x;
                let delta_x_px = delta_x_norm * resolution_base.x as f64;
                let deg =
                    (delta_x_px * 0.03 * project.cursor.rotation_amount as f64).clamp(-20.0, 20.0);
                deg.to_radians() as f32
            } else {
                0.0
            };

        let scene_segments = project
            .timeline
            .as_ref()
            .map(|t| t.scene_segments.as_slice())
            .unwrap_or(&[]);

        // All zoom transforms come from the precomputed spring timeline
        // (TIMELINE-time domain). The old easing construction — and the
        // segment_end_focus/segment_end_cursor plumbing that patched its
        // boundary discontinuities — is gone: the spring is continuous across
        // segment starts, ends and re-aims by construction.
        let zoom = zoom_timeline.sample(frame_time);
        let prev_zoom = zoom_timeline.sample(prev_frame_time);

        let motion_sample_frames = frame_number.min(DISPLAY_MOTION_SAMPLE_FRAMES);
        let motion_frame_delta = motion_sample_frames as f32 / fps_f32;
        let motion_prev_frame_time = (frame_time - motion_frame_delta).max(0.0);
        let motion_frame_span = if has_previous {
            ((frame_time - motion_prev_frame_time) * fps_f32).max(1.0)
        } else {
            1.0
        };
        let motion_prev_zoom = zoom_timeline.sample(motion_prev_frame_time);

        let mut scene =
            InterpolatedScene::new(SceneSegmentsCursor::new(timeline_time, scene_segments));
        let mut prev_scene = InterpolatedScene::new(SceneSegmentsCursor::new(
            f64::from(frame_number.saturating_sub(1)) / f64::from(fps.max(1)),
            scene_segments,
        ));
        let audio_only = constants.is_audio_only();
        if audio_only || segment_frames.display_placeholder {
            scene.screen_opacity = 0.0;
            prev_scene.screen_opacity = 0.0;
        }

        let camera3d = constants.overlay_cache.camera3d.sample(
            &styled_project,
            timeline_time,
            output_size.0 as f64 / output_size.1.max(1) as f64,
        );
        // The card's flat drop shadow is baked into the warped texture, so in
        // 3D it would rotate with the plane and clip at the texture edge.
        // A floating card has no baked shadow, so fade ours out.
        let camera3d_shadow_fade = 1.0 - camera3d.map_or(0.0, |c| c.activity) as f32;

        // While a 3D pose is active the 2D zoom must not crop the display
        // inside the card texture (the crop edge reads as the card arbitrarily
        // cutting content off). The content renders unzoomed and the sampled
        // zoom becomes a screen-space magnification of the whole card about
        // the zoom target instead (see `camera3d_zoom` below).
        let camera3d_pose_active = camera3d.as_ref().is_some_and(|c| c.pose.is_some());
        let raw_zoom = zoom;
        let (zoom, prev_zoom, motion_prev_zoom) = if camera3d_pose_active {
            (
                InterpolatedZoom::default(),
                InterpolatedZoom::default(),
                InterpolatedZoom::default(),
            )
        } else {
            (zoom, prev_zoom, motion_prev_zoom)
        };

        // Resolve the side-by-side layout once and share it with the display,
        // camera and cursor layers. Only engages when a camera actually exists;
        // otherwise the layers render normally (graceful full-screen fallback).
        let split_layout: Option<SplitLayoutComputed> = if scene.is_split() {
            camera_size
                .filter(|_| !project.camera.hide)
                .map(|camera_size| {
                    let out_w = output_size.0 as f32;
                    let out_h = output_size.1 as f32;
                    let horizontal =
                        (out_w / out_h.max(f32::EPSILON)) >= SPLIT_STACK_ASPECT_THRESHOLD;

                    let (screen_full, camera_full) = if horizontal {
                        let mid = out_w * 0.5;
                        ([0.0, 0.0, mid, out_h], [mid, 0.0, out_w, out_h])
                    } else {
                        let mid = out_h * 0.5;
                        ([0.0, 0.0, out_w, mid], [0.0, mid, out_w, out_h])
                    };

                    // Floating variant: the panes become padded cards floating
                    // over the background instead of full-bleed halves.
                    let pad = out_w.min(out_h) * FLOATING_PADDING_FRAC;
                    let (screen_card, camera_card) = if horizontal {
                        let content_w = (out_w - pad * 3.0).max(2.0);
                        let camera_w = content_w * FLOATING_CAMERA_FRAC;
                        (
                            [pad, pad, pad + (content_w - camera_w), out_h - pad],
                            [out_w - pad - camera_w, pad, out_w - pad, out_h - pad],
                        )
                    } else {
                        let content_h = (out_h - pad * 3.0).max(2.0);
                        let camera_h = content_h * FLOATING_CAMERA_FRAC_STACKED;
                        (
                            [pad, pad, out_w - pad, pad + (content_h - camera_h)],
                            [pad, out_h - pad - camera_h, out_w - pad, out_h - pad],
                        )
                    };

                    // Blend the halves toward the floating cards by the share
                    // of the split that is the floating variant, so back-to-back
                    // splitScreen <-> floating segments morph smoothly.
                    let card_share = if scene.split_factor > f64::EPSILON {
                        (scene.floating_factor / scene.split_factor).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    let screen_target = lerp_bounds(screen_full, screen_card, card_share);
                    let camera_target = lerp_bounds(camera_full, camera_card, card_share);

                    let params = scene_segments
                        .iter()
                        .find(|s| {
                            matches!(s.mode, SceneMode::SplitScreen | SceneMode::Floating)
                                && timeline_time >= s.start - s.transition_in.max(0.0)
                                && timeline_time < s.end + s.transition_out.max(0.0)
                        })
                        .and_then(|s| s.split_layout)
                        .unwrap_or_default();

                    let screen_src_origin = [crop.position.x as f32, crop.position.y as f32];
                    let screen_src_size = [crop.size.x as f32, crop.size.y as f32];
                    let camera_src_size = [camera_size.x as f32, camera_size.y as f32];

                    let screen = SplitPaneLayout {
                        target: screen_target,
                        crop: fit_crop_to_target(
                            screen_src_origin,
                            screen_src_size,
                            (screen_target[2] - screen_target[0])
                                / (screen_target[3] - screen_target[1]).max(f32::EPSILON),
                            [
                                params.screen_position.x as f32,
                                params.screen_position.y as f32,
                            ],
                            params.screen_zoom as f32,
                        ),
                        focal: [
                            params.screen_position.x as f32,
                            params.screen_position.y as f32,
                        ],
                        zoom: params.screen_zoom as f32,
                        src_origin: screen_src_origin,
                        src_size: screen_src_size,
                    };
                    let camera = SplitPaneLayout {
                        target: camera_target,
                        crop: fit_crop_to_target(
                            [0.0, 0.0],
                            camera_src_size,
                            (camera_target[2] - camera_target[0])
                                / (camera_target[3] - camera_target[1]).max(f32::EPSILON),
                            [
                                params.camera_position.x as f32,
                                params.camera_position.y as f32,
                            ],
                            params.camera_zoom as f32,
                        ),
                        focal: [
                            params.camera_position.x as f32,
                            params.camera_position.y as f32,
                        ],
                        zoom: params.camera_zoom as f32,
                        src_origin: [0.0, 0.0],
                        src_size: camera_src_size,
                    };

                    SplitLayoutComputed {
                        screen,
                        camera,
                        factor: scene.split_factor,
                        floating: scene.floating_factor,
                    }
                })
        } else {
            None
        };

        // Text-takeover morph: a non-Overlay text segment pushes the display
        // aside (Fullscreen) or into a padded half (Split*). None on every
        // frame without such a segment, which leaves all the math below
        // exactly as it was.
        let takeover = constants
            .overlay_cache
            .takeover
            .sample(&styled_project, timeline_time);

        let mut camera3d_zoom: Option<camera3d::Camera3DScreenZoom> = None;
        let (
            display,
            display_motion_delta,
            display_slowest_motion_px,
            frame_chrome,
            display_outer_bounds,
            notch,
            takeover_morph,
        ) = {
            let output_size = XY::new(output_size.0 as f64, output_size.1 as f64);
            let size = [options.screen_size.x as f32, options.screen_size.y as f32];

            let crop_start = Coord::<RawDisplaySpace>::new(XY::new(
                crop.position.x as f64,
                crop.position.y as f64,
            ));
            let crop_end = Coord::<RawDisplaySpace>::new(XY::new(
                (crop.position.x + crop.size.x) as f64,
                (crop.position.y + crop.size.y) as f64,
            ));

            let layout = display_layout;
            let display_offset = Coord::<FrameSpace>::new(layout.content_offset);
            let display_size = Coord::<FrameSpace>::new(layout.content_size);
            let frame_config = project.background.frame.clone().filter(|f| f.is_active());

            if camera3d_pose_active {
                // Re-express the (neutralized) 2D zoom as a magnification of
                // the whole card about the zoom target's on-card position.
                let bounds = raw_zoom.bounds;
                let span = bounds.bottom_right - bounds.top_left;
                let amount = ((span.x + span.y) / 2.0).max(1.0);
                if amount > 1.001 {
                    let center_u = (0.5 - bounds.top_left.x) / span.x.max(1e-6);
                    let center_v = (0.5 - bounds.top_left.y) / span.y.max(1e-6);
                    let frame_x = display_offset.coord.x + center_u * display_size.coord.x;
                    let frame_y = display_offset.coord.y + center_v * display_size.coord.y;
                    camera3d_zoom = Some(camera3d::Camera3DScreenZoom {
                        content_uv: XY::new(
                            frame_x / output_size.x.max(1.0),
                            frame_y / output_size.y.max(1.0),
                        ),
                        amount,
                    });
                }
            }

            let (start, end) = Self::display_bounds(&zoom, display_offset, display_size);
            let (prev_start, prev_end) =
                Self::display_bounds(&motion_prev_zoom, display_offset, display_size);

            let scene_blur_strength = if camera_size.is_some() && !project.camera.hide {
                scene.camera_only_motion(&prev_scene)
            } else {
                0.0
            };

            // An instant-animation zoom snap is a deliberate hard cut; the
            // bounds delta across it is not motion, so blurring it would smear
            // a single frame. Suppress display blur whenever the timeline
            // snapped inside the sampling window.
            let zoom_snapped_in_window =
                zoom_timeline.snapped_within(motion_prev_frame_time, frame_time);

            let display_motion = if zoom_snapped_in_window {
                MotionBlurComputation::none()
            } else {
                Self::compute_display_motion_blur(
                    MotionBounds::new(start, end),
                    MotionBounds::new(prev_start, prev_end),
                    has_previous,
                    normalized_screen_motion,
                    scene_blur_strength,
                    motion_frame_span,
                )
            };
            let descriptor = display_motion.descriptor;
            let display_motion_delta = (has_previous && !zoom_snapped_in_window).then(|| {
                let span = motion_frame_span.max(1.0);
                DisplayMotionDelta {
                    bounds: [start.x as f32, start.y as f32, end.x as f32, end.y as f32],
                    start_delta: XY::new(
                        ((start.x - prev_start.x) as f32) / span,
                        ((start.y - prev_start.y) as f32) / span,
                    ),
                    size_delta: XY::new(
                        (((end.x - start.x) - (prev_end.x - prev_start.x)) as f32) / span,
                        (((end.y - start.y) - (prev_end.y - prev_start.y)) as f32) / span,
                    ),
                }
            });
            let display_slowest_motion_px = if has_previous && !zoom_snapped_in_window {
                screen_enhance::slowest_pixel_motion(
                    [start.x as f32, start.y as f32, end.x as f32, end.y as f32],
                    [
                        prev_start.x as f32,
                        prev_start.y as f32,
                        prev_end.x as f32,
                        prev_end.y as f32,
                    ],
                ) / motion_frame_span
            } else {
                0.0
            };

            // Morph the screen toward its split-screen half (and its
            // aspect-matched crop) by the scene's split factor; the normal
            // full-frame rect is untouched when not splitting (split_t == 0).
            let base_target_bounds = [start.x as f32, start.y as f32, end.x as f32, end.y as f32];
            let base_crop_bounds = [
                crop_start.x as f32,
                crop_start.y as f32,
                crop_end.x as f32,
                crop_end.y as f32,
            ];
            let split_t = split_layout.as_ref().map_or(0.0, |s| s.factor as f32);
            let floating_t = split_layout.as_ref().map_or(0.0, |s| s.floating as f32);
            let split_fade = 1.0 - split_t;
            // Classic split-screen fades the rounding/shadow chrome out as the
            // pane goes full-bleed; the floating variant keeps it on its card,
            // so the chrome follows 1 - (split_t - floating_t).
            let chrome_fade = (1.0 - split_t + floating_t).clamp(0.0, 1.0);
            let floating_rounding_px =
                output_size.x.min(output_size.y) as f32 * FLOATING_ROUNDING_FRAC;
            let final_target_bounds = split_layout.as_ref().map_or(base_target_bounds, |s| {
                lerp_bounds(base_target_bounds, s.screen.target, split_t)
            });
            // Derive the crop from the CURRENT (lerped) target aspect so crop
            // aspect always equals target aspect during the morph — a linear
            // crop lerp would distort the image mid-transition.
            let final_crop_bounds = split_layout.as_ref().map_or(base_crop_bounds, |s| {
                s.screen.crop_for(final_target_bounds, split_t)
            });

            // Text takeover composes after the split morph at the same seam:
            // lerp the (possibly split) rect toward the takeover target. The
            // target preserves the current rect's aspect, so the crop derived
            // above stays valid and content never distorts.
            let takeover_t = takeover.map_or(0.0, |tk| tk.t);
            let takeover_display_fade = takeover.map_or(1.0, |tk| tk.display_fade());
            let takeover_accessory_fade = takeover.map_or(1.0, |tk| tk.accessory_fade());
            let takeover_card_t = takeover.map_or(0.0, |tk| tk.card_style_t());
            let takeover_padding = output_size.x.min(output_size.y) as f32 * FLOATING_PADDING_FRAC;
            let pre_takeover_bounds = final_target_bounds;
            let takeover_target = takeover.map(|tk| {
                tk.display_target(
                    pre_takeover_bounds,
                    (output_size.x as f32, output_size.y as f32),
                    takeover_padding,
                )
            });
            let final_target_bounds = takeover_target.map_or(final_target_bounds, |target| {
                lerp_bounds(pre_takeover_bounds, target, takeover_t)
            });

            let final_target_size = [
                final_target_bounds[2] - final_target_bounds[0],
                final_target_bounds[3] - final_target_bounds[1],
            ];
            // The cursor is placed on the card after the split and takeover
            // morphs, which the zoom bounds above know nothing about; while
            // either moves the card, its carried motion is not the zoom's.
            let display_motion_delta = display_motion_delta.filter(|_| {
                final_target_bounds
                    .iter()
                    .zip(base_target_bounds)
                    .all(|(placed, zoomed)| (placed - zoomed).abs() < 0.01)
            });
            let final_min_axis = final_target_size[0].min(final_target_size[1]) as f64;

            let display_rounding_px =
                (project.background.rounding / 100.0 * 0.5 * final_min_axis) as f32 * split_fade
                    + floating_rounding_px * floating_t;
            // A split takeover styles the display as a floating card.
            let display_rounding_px =
                lerp_f32(display_rounding_px, floating_rounding_px, takeover_card_t);
            let frame_active = frame_config.is_some();
            // With a frame active the card decoration (shadow/border) moves to
            // the chrome pass; the video keeps only the floating-card shadow
            // that appears as a Floating scene morphs in (the chrome itself
            // fades out with any split, so nothing double-draws).
            let display_decoration_fade = if frame_active {
                floating_t
            } else {
                chrome_fade
            };
            // Top-bar frame styles butt the video flush under the chrome bar,
            // so the video's top corners go square (bottom corners keep the
            // card rounding). As a split/floating scene morphs in the chrome
            // fades out, so the multipliers relax back to uniform rounding.
            let display_corner_radii = match frame_config.as_ref().map(|f| f.style) {
                Some(FrameStyle::MacOS | FrameStyle::Windows | FrameStyle::Browser) => {
                    // The chrome bar also fades out under a takeover, so the
                    // top corners regain their rounding the same way they do
                    // in a split.
                    let top = split_t.max(takeover_t);
                    [top, top, 1.0, 1.0]
                }
                _ => [1.0; 4],
            };
            // The shader draws border and shadow outside the card shape,
            // unscaled by the opacity uniform — fade them explicitly or they
            // outlive a Fullscreen takeover's fade.
            let border_color = if let Some(b) = project.background.border.as_ref() {
                [
                    b.color[0] as f32 / 255.0,
                    b.color[1] as f32 / 255.0,
                    b.color[2] as f32 / 255.0,
                    (b.opacity / 100.0).clamp(0.0, 1.0) * takeover_display_fade,
                ]
            } else {
                [0.0, 0.0, 0.0, 0.0]
            };
            let border_on = project
                .background
                .border
                .as_ref()
                .is_some_and(|b| b.enabled);

            let frame_chrome = frame_config.map(|frame| {
                // The chrome rect is the outer card pushed through the exact
                // same zoom transform as the video content rect.
                let zoom_scale = zoom.bounds.bottom_right - zoom.bounds.top_left;
                let zoomed = |p: XY<f64>| start.coord + (p - layout.content_offset) * zoom_scale;
                let outer_start = zoomed(layout.outer_offset);
                let outer_end = zoomed(layout.outer_offset + layout.outer_size);
                let base_outer_bounds = [
                    outer_start.x as f32,
                    outer_start.y as f32,
                    outer_end.x as f32,
                    outer_end.y as f32,
                ];
                // Follow the same split morph as the video so the chrome hugs
                // the card while it fades out.
                let chrome_bounds = split_layout.as_ref().map_or(base_outer_bounds, |s| {
                    lerp_bounds(base_outer_bounds, s.screen.target, split_t)
                });
                let chrome_bounds = takeover_target.map_or(chrome_bounds, |target| {
                    lerp_bounds(chrome_bounds, target, takeover_t)
                });
                let chrome_size = [
                    chrome_bounds[2] - chrome_bounds[0],
                    chrome_bounds[3] - chrome_bounds[1],
                ];
                let decorated = frame_chrome::style_uses_card_decoration(frame.style);

                frame_chrome::FrameChromeUniforms {
                    composite: CompositeVideoFrameUniforms {
                        output_size: [output_size.x as f32, output_size.y as f32],
                        // frame_size/crop_bounds are texture-dependent; the
                        // frame layer fills them once the texture exists.
                        frame_size: [1.0, 1.0],
                        crop_bounds: [0.0, 0.0, 1.0, 1.0],
                        target_bounds: chrome_bounds,
                        target_size: chrome_size,
                        rounding_px: if decorated { display_rounding_px } else { 0.0 },
                        rounding_type: rounding_type_value(project.background.rounding_type),
                        mirror_x: 0.0,
                        motion_blur_vector: descriptor.movement_vector_uv,
                        motion_blur_zoom_center: descriptor.zoom_center_uv,
                        motion_blur_params: [
                            descriptor.mode.as_f32(),
                            descriptor.strength,
                            descriptor.zoom_amount,
                            descriptor.zoom_direction(),
                        ],
                        shadow: if decorated {
                            project.background.shadow
                                * split_fade
                                * camera3d_shadow_fade
                                * takeover_accessory_fade
                        } else {
                            0.0
                        },
                        shadow_size: project
                            .background
                            .advanced_shadow
                            .as_ref()
                            .map_or(50.0, |s| s.size),
                        shadow_opacity: project
                            .background
                            .advanced_shadow
                            .as_ref()
                            .map_or(18.0, |s| s.opacity)
                            * split_fade
                            * camera3d_shadow_fade
                            * takeover_accessory_fade,
                        shadow_blur: project
                            .background
                            .advanced_shadow
                            .as_ref()
                            .map_or(50.0, |s| s.blur),
                        opacity: scene.screen_opacity as f32 * split_fade * takeover_accessory_fade,
                        border_enabled: if decorated && border_on { 1.0 } else { 0.0 },
                        border_width: project.background.border.as_ref().map_or(5.0, |b| b.width),
                        preserve_source_alpha: 1.0,
                        motion_blur_kernel,
                        _padding1: [0.0; 2],
                        border_color,
                        corner_radii: [1.0; 4],
                        // Chrome is decoration, not video: never graded.
                        color_adjust_a: [0.0; 4],
                        color_adjust_b: [0.0; 4],
                        grain_params: [0.0; 4],
                        enhance_region: [0.0; 4],
                        enhance_params: [0.0; 4],
                    },
                    style: frame.style,
                    theme: frame.theme,
                    url: frame.url,
                    title: frame.title,
                    raster_size: layout.outer_size,
                    content_height: layout.content_size.y,
                }
            });

            let display_outer_bounds = frame_chrome
                .as_ref()
                .map(|f| f.composite.target_bounds)
                .unwrap_or(final_target_bounds);

            let notch = project
                .background
                .notch
                .and_then(|config| config.resolve(constants.meta.display_notch()))
                .and_then(|notch| {
                    let placement = notch_bounds(notch, options, project, layout, &zoom)?;
                    // Rasterize at the unzoomed size and let zoom scale the
                    // texture, so an animating zoom reuses one rasterization.
                    let unzoomed = notch_bounds(
                        notch,
                        options,
                        project,
                        layout,
                        &InterpolatedZoom {
                            t: 0.0,
                            bounds: SegmentBounds::default(),
                        },
                    )?;

                    Some(NotchUniforms {
                        composite: CompositeVideoFrameUniforms {
                            output_size: [output_size.x as f32, output_size.y as f32],
                            target_bounds: placement.bounds,
                            target_size: placement.size,
                            // The outline is baked into the texture's alpha, so
                            // the SDF has to leave the edges alone.
                            preserve_source_alpha: 1.0,
                            rounding_px: 0.0,
                            corner_radii: [0.0; 4],
                            rounding_type: rounding_type_value(CornerStyle::Rounded),
                            mirror_x: 0.0,
                            motion_blur_vector: [0.0; 2],
                            motion_blur_zoom_center: [0.0; 2],
                            motion_blur_params: [0.0; 4],
                            shadow: 0.0,
                            shadow_size: 0.0,
                            shadow_opacity: 0.0,
                            shadow_blur: 0.0,
                            // Fades out as a split-screen scene or a text
                            // takeover morphs in, where the geometry above
                            // stops describing the pane.
                            opacity: scene.screen_opacity as f32
                                * split_fade
                                * takeover_accessory_fade,
                            border_enabled: 0.0,
                            border_width: 0.0,
                            motion_blur_kernel: 0.0,
                            _padding1: [0.0; 2],
                            border_color: [0.0; 4],
                            frame_size: [1.0, 1.0],
                            crop_bounds: [0.0, 0.0, 1.0, 1.0],
                            // Hardware redraw, not video: never graded.
                            color_adjust_a: [0.0; 4],
                            color_adjust_b: [0.0; 4],
                            grain_params: [0.0; 4],
                            enhance_region: [0.0; 4],
                            enhance_params: [0.0; 4],
                        },
                        raster_size: [unzoomed.full_size[0] as f64, unzoomed.full_size[1] as f64],
                        source_crop: placement.source_crop,
                    })
                });

            (
                CompositeVideoFrameUniforms {
                    output_size: [output_size.x as f32, output_size.y as f32],
                    frame_size: size,
                    crop_bounds: final_crop_bounds,
                    target_bounds: final_target_bounds,
                    target_size: final_target_size,
                    rounding_px: display_rounding_px,
                    rounding_type: rounding_type_value(project.background.rounding_type),
                    mirror_x: 0.0,
                    motion_blur_vector: descriptor.movement_vector_uv,
                    motion_blur_zoom_center: descriptor.zoom_center_uv,
                    motion_blur_params: [
                        descriptor.mode.as_f32(),
                        descriptor.strength,
                        descriptor.zoom_amount,
                        descriptor.zoom_direction(),
                    ],
                    shadow: project.background.shadow
                        * display_decoration_fade
                        * camera3d_shadow_fade
                        * takeover_display_fade,
                    shadow_size: project
                        .background
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.size),
                    shadow_opacity: project
                        .background
                        .advanced_shadow
                        .as_ref()
                        .map_or(18.0, |s| s.opacity)
                        * display_decoration_fade
                        * camera3d_shadow_fade
                        * takeover_display_fade,
                    shadow_blur: project
                        .background
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.blur),
                    opacity: scene.screen_opacity as f32 * takeover_display_fade,
                    border_enabled: if border_on && !frame_active { 1.0 } else { 0.0 },
                    border_width: project.background.border.as_ref().map_or(5.0, |b| b.width),
                    preserve_source_alpha: if options.preserve_screen_alpha {
                        1.0
                    } else {
                        0.0
                    },
                    motion_blur_kernel,
                    _padding1: [0.0; 2],
                    border_color,
                    corner_radii: display_corner_radii,
                    color_adjust_a: screen_color_grade.color_adjust_a,
                    color_adjust_b: screen_color_grade.color_adjust_b,
                    grain_params: screen_color_grade.grain_params,
                    enhance_region: [0.0; 4],
                    enhance_params: [0.0; 4],
                },
                display_motion_delta,
                display_slowest_motion_px,
                frame_chrome,
                display_outer_bounds,
                notch,
                takeover
                    .zip(takeover_target)
                    .map(|(tk, target)| TakeoverDisplayMorph {
                        t: tk.t,
                        from: pre_takeover_bounds,
                        to: target,
                        overlay_fade: tk.display_fade(),
                    }),
            )
        };

        let display = display.for_source_frame(source_size);
        let screen_enhance = if options.preserve_screen_alpha {
            ScreenEnhanceFrame::NONE
        } else {
            ScreenEnhanceFrame::resolve(
                project.screen_enhancement.effective_strength(),
                display_slowest_motion_px,
                screen_motion_blur,
                screen_enhance::magnification(&display),
            )
        };
        let display_outer_bounds = if frame_chrome.is_none() {
            display.target_bounds
        } else {
            display_outer_bounds
        };

        let camera = camera_size
            .filter(|_| !project.camera.hide && scene.should_render_camera())
            .map(|camera_size| {
                let output_size = [output_size.0 as f32, output_size.1 as f32];
                let frame_size = [camera_size.x as f32, camera_size.y as f32];
                let min_axis = output_size[0].min(output_size[1]);

                const BASE_HEIGHT: f32 = 1080.0;
                let resolution_scale = output_size[1] / BASE_HEIGHT;
                let camera_padding = CAMERA_PADDING * resolution_scale;

                let base_size = project.camera.size / 100.0;
                let scale_during_zoom = project.camera.scale_during_zoom;

                let zoomed_size =
                    Self::camera_zoom_factor(&zoom, &scene, base_size, scale_during_zoom);
                let prev_zoomed_size =
                    Self::camera_zoom_factor(&prev_zoom, &prev_scene, base_size, scale_during_zoom);

                let camera_size_for = |scale: f32| {
                    camera_bubble_size(
                        project.camera.shape,
                        frame_size,
                        min_axis,
                        scale,
                        camera_padding,
                    )
                };

                let size = camera_size_for(zoomed_size);
                let prev_size = camera_size_for(prev_zoomed_size);

                let position_for = |subject_size: [f32; 2]| {
                    compute_camera_position(
                        &project.camera,
                        output_size,
                        subject_size,
                        camera_padding,
                    )
                };

                let position = position_for(size);
                let prev_position = position_for(prev_size);

                let target_bounds = snap_bounds_to_output_pixels(
                    [
                        position[0],
                        position[1],
                        position[0] + size[0],
                        position[1] + size[1],
                    ],
                    output_size,
                );
                let prev_target_bounds = snap_bounds_to_output_pixels(
                    [
                        prev_position[0],
                        prev_position[1],
                        prev_position[0] + prev_size[0],
                        prev_position[1] + prev_size[1],
                    ],
                    output_size,
                );

                let current_bounds = MotionBounds::new(
                    Coord::new(XY::new(target_bounds[0] as f64, target_bounds[1] as f64)),
                    Coord::new(XY::new(target_bounds[2] as f64, target_bounds[3] as f64)),
                );
                let prev_bounds = MotionBounds::new(
                    Coord::new(XY::new(
                        prev_target_bounds[0] as f64,
                        prev_target_bounds[1] as f64,
                    )),
                    Coord::new(XY::new(
                        prev_target_bounds[2] as f64,
                        prev_target_bounds[3] as f64,
                    )),
                );

                // Camera size rides the zoom activity spring, so a zoom snap
                // also jumps the camera rect — suppress blur across snaps here
                // for the same reason as the display layer.
                let camera_snapped_in_window =
                    zoom_timeline.snapped_within(prev_frame_time, frame_time);
                let camera_descriptor = if camera_snapped_in_window {
                    MotionBlurDescriptor::none()
                } else {
                    Self::compute_camera_motion_blur(
                        current_bounds,
                        prev_bounds,
                        has_previous,
                        normalized_screen_motion,
                    )
                };

                let crop_bounds = match project.camera.shape {
                    CameraShape::Source => [0.0, 0.0, frame_size[0], frame_size[1]],
                    CameraShape::Square => {
                        if frame_size[0] > frame_size[1] {
                            let offset = (frame_size[0] - frame_size[1]) / 2.0;
                            [offset, 0.0, frame_size[0] - offset, frame_size[1]]
                        } else {
                            let offset = (frame_size[1] - frame_size[0]) / 2.0;
                            [0.0, offset, frame_size[0], frame_size[1] - offset]
                        }
                    }
                };

                // Morph the camera from its PiP overlay toward its split-screen
                // half by the split factor. The crop is re-derived from the
                // current (lerped) target's aspect so it never distorts: at
                // t == 0 it reproduces the shape crop (square center-crop /
                // source), at t == 1 it is the aspect-fill split crop.
                let split_t = split_layout.as_ref().map_or(0.0, |s| s.factor as f32);
                let floating_t = split_layout.as_ref().map_or(0.0, |s| s.floating as f32);
                let split_fade = 1.0 - split_t;
                // Same chrome rule as the display layer: classic split strips
                // rounding/shadow, the floating card keeps them.
                let chrome_fade = (1.0 - split_t + floating_t).clamp(0.0, 1.0);
                // The shader draws the drop shadow outside the card without the
                // opacity uniform, so a takeover must fade the shadow uniforms
                // explicitly or it outlives the hidden bubble.
                let takeover_fade = takeover.map_or(1.0, |tk| tk.accessory_fade());
                let final_target_bounds = snap_bounds_to_output_pixels(
                    split_layout.as_ref().map_or(target_bounds, |s| {
                        lerp_bounds(target_bounds, s.camera.target, split_t)
                    }),
                    output_size,
                );
                let final_crop_bounds = inset_crop_bounds(
                    split_layout.as_ref().map_or(crop_bounds, |s| {
                        s.camera.crop_for(final_target_bounds, split_t)
                    }),
                    frame_size,
                    CAMERA_EDGE_CROP_INSET_PX,
                );
                let final_target_size = [
                    final_target_bounds[2] - final_target_bounds[0],
                    final_target_bounds[3] - final_target_bounds[1],
                ];

                CompositeVideoFrameUniforms {
                    output_size,
                    frame_size,
                    crop_bounds: final_crop_bounds,
                    target_bounds: final_target_bounds,
                    target_size: final_target_size,
                    rounding_px: project.camera.rounding / 100.0
                        * 0.5
                        * final_target_size[0].min(final_target_size[1])
                        * split_fade
                        + min_axis * FLOATING_ROUNDING_FRAC * floating_t,
                    rounding_type: rounding_type_value(project.camera.rounding_type),
                    mirror_x: if project.camera.mirror { 1.0 } else { 0.0 },
                    motion_blur_vector: camera_descriptor.movement_vector_uv,
                    motion_blur_zoom_center: camera_descriptor.zoom_center_uv,
                    motion_blur_params: [
                        camera_descriptor.mode.as_f32(),
                        camera_descriptor.strength,
                        camera_descriptor.zoom_amount,
                        camera_descriptor.zoom_direction(),
                    ],
                    shadow: project.camera.shadow
                        * chrome_fade
                        * camera3d_shadow_fade
                        * takeover_fade,
                    shadow_size: project
                        .camera
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.size),
                    shadow_opacity: project
                        .camera
                        .advanced_shadow
                        .as_ref()
                        .map_or(18.0, |s| s.opacity)
                        * chrome_fade
                        * camera3d_shadow_fade
                        * takeover_fade,
                    shadow_blur: project
                        .camera
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.blur),
                    // The bubble yields to a text takeover so it can never
                    // collide with the text's half of the frame.
                    opacity: scene.regular_camera_transition_opacity() as f32 * takeover_fade,
                    border_enabled: 0.0,
                    border_width: 0.0,
                    preserve_source_alpha: 0.0,
                    motion_blur_kernel,
                    _padding1: [0.0; 2],
                    border_color: [0.0, 0.0, 0.0, 0.0],
                    corner_radii: [1.0; 4],
                    color_adjust_a: camera_color_grade.color_adjust_a,
                    color_adjust_b: camera_color_grade.color_adjust_b,
                    grain_params: camera_color_grade.grain_params,
                    enhance_region: [0.0; 4],
                    enhance_params: [0.0; 4],
                }
            });

        let camera_only = camera_size
            .filter(|_| !project.camera.hide && scene.is_transitioning_camera_only())
            .map(|camera_size| {
                let output_size = [output_size.0 as f32, output_size.1 as f32];
                let frame_size = [camera_size.x as f32, camera_size.y as f32];

                let aspect = frame_size[0] / frame_size[1];
                let padding =
                    output_size[0].min(output_size[1]) * camera_only_padding as f32 / 100.0;
                let padded_size = [
                    output_size[0] - padding * 2.0,
                    output_size[1] - padding * 2.0,
                ];
                let output_aspect = padded_size[0] / padded_size[1];

                let zoom_factor = scene.camera_only_zoom as f32;
                let size = [padded_size[0] * zoom_factor, padded_size[1] * zoom_factor];

                let position = [
                    (output_size[0] - size[0]) / 2.0,
                    (output_size[1] - size[1]) / 2.0,
                ];

                let target_bounds = snap_bounds_to_output_pixels(
                    [
                        position[0],
                        position[1],
                        position[0] + size[0],
                        position[1] + size[1],
                    ],
                    output_size,
                );

                // In camera-only mode, we ignore the camera shape setting (Square/Source)
                // and just apply the minimum crop needed to fill the output aspect ratio.
                // This prevents excessive zooming when shape is set to Square.
                let crop_bounds = if aspect > output_aspect {
                    // Camera is wider than output - crop left and right
                    let visible_width = frame_size[1] * output_aspect;
                    let crop_x = (frame_size[0] - visible_width) / 2.0;
                    [crop_x, 0.0, frame_size[0] - crop_x, frame_size[1]]
                } else {
                    // Camera is taller than output - crop top and bottom
                    let visible_height = frame_size[0] / output_aspect;
                    let crop_y = (frame_size[1] - visible_height) / 2.0;
                    [0.0, crop_y, frame_size[0], frame_size[1] - crop_y]
                };
                let crop_bounds =
                    inset_crop_bounds(crop_bounds, frame_size, CAMERA_EDGE_CROP_INSET_PX);

                let camera_only_blur =
                    scene.camera_only_motion(&prev_scene) * normalized_screen_motion;
                let camera_only_descriptor = if camera_only_blur <= f32::EPSILON {
                    MotionBlurDescriptor::none()
                } else {
                    MotionBlurDescriptor::zoom(
                        XY::new(0.5, 0.5),
                        camera_only_blur.min(TRANSITION_ZOOM_CAP),
                        1.0,
                        false,
                    )
                };

                let visibility = scene.camera_only_transition_opacity() as f32
                    * takeover.map_or(1.0, |tk| tk.accessory_fade());
                CompositeVideoFrameUniforms {
                    output_size,
                    frame_size,
                    crop_bounds,
                    target_bounds,
                    target_size: [
                        target_bounds[2] - target_bounds[0],
                        target_bounds[3] - target_bounds[1],
                    ],
                    rounding_px: if padding > 0.0 {
                        project.background.rounding as f32 / 100.0 * 0.5 * size[0].min(size[1])
                    } else {
                        0.0
                    },
                    rounding_type: rounding_type_value(project.camera.rounding_type),
                    mirror_x: if project.camera.mirror { 1.0 } else { 0.0 },
                    motion_blur_vector: camera_only_descriptor.movement_vector_uv,
                    motion_blur_zoom_center: camera_only_descriptor.zoom_center_uv,
                    motion_blur_params: [
                        camera_only_descriptor.mode.as_f32(),
                        camera_only_descriptor.strength,
                        camera_only_descriptor.zoom_amount,
                        camera_only_descriptor.zoom_direction(),
                    ],
                    shadow: if padding > 0.0 {
                        project.background.shadow * visibility
                    } else {
                        0.0
                    },
                    shadow_size: project
                        .background
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.size),
                    shadow_opacity: if padding > 0.0 {
                        project
                            .background
                            .advanced_shadow
                            .as_ref()
                            .map_or(18.0, |s| s.opacity)
                            * visibility
                    } else {
                        0.0
                    },
                    shadow_blur: project
                        .background
                        .advanced_shadow
                        .as_ref()
                        .map_or(50.0, |s| s.blur),
                    opacity: visibility,
                    border_enabled: 0.0,
                    border_width: 0.0,
                    preserve_source_alpha: 0.0,
                    motion_blur_kernel,
                    _padding1: [0.0; 2],
                    border_color: [0.0, 0.0, 0.0, 0.0],
                    corner_radii: [1.0; 4],
                    color_adjust_a: camera_color_grade.color_adjust_a,
                    color_adjust_b: camera_color_grade.color_adjust_b,
                    grain_params: camera_color_grade.grain_params,
                    enhance_region: [0.0; 4],
                    enhance_params: [0.0; 4],
                }
            });
        let cutout_uniforms = |mut uniforms: CompositeVideoFrameUniforms| {
            if project.camera.background_blur.removes_background() {
                uniforms.preserve_source_alpha = 1.0;
                uniforms.rounding_px = 0.0;
                uniforms.shadow = 0.0;
                uniforms.shadow_opacity = 0.0;
                uniforms.border_enabled = 0.0;
            }
            uniforms
        };
        let camera = camera.map(cutout_uniforms);

        let output_xy = XY::new(output_size.0, output_size.1);
        let masks =
            constants
                .overlay_cache
                .masks
                .prepare(&styled_project, output_xy, timeline_time);
        let texts =
            constants
                .overlay_cache
                .texts
                .prepare(&styled_project, output_xy, timeline_time);
        let shapes =
            constants
                .overlay_cache
                .shapes
                .prepare(&styled_project, output_xy, timeline_time);
        let prepared_images = constants.overlay_cache.images.prepare(
            &styled_project,
            output_size,
            frame_number,
            fps,
            &constants.recording_meta.project_path,
        );

        let audio_visualizer = match (audio_only, project.audio_visuals.as_ref()) {
            (true, Some(visuals)) if visuals.enabled && !timeline_tail => {
                let levels = constants.audio_levels().unwrap_or_default();
                let clip = project
                    .get_segment_time(timeline_time)
                    .map_or(0, |(_, segment)| segment.recording_clip as usize);
                audio_visualizer::visualizer_shapes(
                    visuals,
                    &levels,
                    clip,
                    f64::from(segment_frames.recording_time),
                    output_size,
                )
            }
            _ => Vec::new(),
        };

        Self {
            timeline_tail,
            black_background,
            output_size,
            cursor_size: project.cursor.size as f32,
            cursor_x_axis_tilt_radians,
            resolution_base,
            display,
            camera,
            camera_only,
            camera_is_picture: camera_picture.is_some(),
            frame_chrome,
            notch,
            display_outer_bounds,
            project: styled_project,
            zoom,
            scene,
            split: split_layout,
            takeover: takeover_morph,
            interpolated_cursor,
            frame_rate: fps,
            frame_number,
            recording_time: current_recording_time as f64,
            prev_cursor: prev_interpolated_cursor,
            cursor_clip_visibility,
            click_ripples,
            cursor_event_order,
            display_motion: display_motion_delta,
            motion_blur_amount: cursor_motion_blur,
            masks,
            texts,
            shapes,
            images: prepared_images.active,
            image_referenced: prepared_images.referenced,
            audio_visualizer,
            camera3d,
            camera3d_zoom,
            screen_color_grade,
            screen_enhance,
            quality: RenderQuality::Playback,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_blur_kernel_runs_only_for_new_screen_motion() {
        let saved = ProjectConfiguration::default();
        assert_eq!(motion_blur_kernel(&saved), 0.0);
        assert_eq!(
            motion_blur_kernel(&ProjectConfiguration::for_new_project()),
            1.0
        );
        let spring_only = ProjectConfiguration {
            screen_movement_spring: cap_project::ScreenMovementSpring::NEW_PROJECT,
            ..ProjectConfiguration::default()
        };
        assert_eq!(motion_blur_kernel(&spring_only), 0.0);
    }

    #[test]
    fn color_components_parse_rgb_hex_with_either_case_and_optional_hash() {
        for hex in ["#4785FF", "4785ff", "#4785ff"] {
            assert_eq!(parse_color_component(hex, 0), 71.0 / 255.0);
            assert_eq!(parse_color_component(hex, 1), 133.0 / 255.0);
            assert_eq!(parse_color_component(hex, 2), 1.0);
        }
    }

    #[test]
    fn color_components_fall_back_for_unsupported_hex_formats() {
        for hex in ["", "#abc", "#abcd", "#12345678", " #123456 ", "#GGHHII"] {
            for index in 0..3 {
                assert_eq!(parse_color_component(hex, index), 1.0, "{hex:?}");
            }
        }
    }

    #[test]
    fn color_components_fall_back_for_six_byte_unicode_colors() {
        for hex in ["#白色", "白色", "#a白bc", "#ab白c", "#abc白", "#💙ab"] {
            for index in 0..3 {
                assert_eq!(parse_color_component(hex, index), 1.0, "{hex:?}");
            }
        }
    }

    #[test]
    fn camera_blur_output_rejects_missing_pending_and_failed_masks() {
        use cap_camera_effects::{BlurFailure, BlurMaskStatus, BlurMode, BlurOutputStatus};

        assert!(!camera_blur_output_is_available(
            None,
            BlurMode::Heavy,
            (640, 360)
        ));
        for mask in [
            BlurMaskStatus::Pending,
            BlurMaskStatus::Failed(BlurFailure::Inference("model failed".into())),
            BlurMaskStatus::Failed(BlurFailure::Readback("GPU readback failed".into())),
        ] {
            let status = BlurOutputStatus {
                mode: BlurMode::Heavy,
                output_sequence: 1,
                output_dimensions: (640, 360),
                mask,
            };
            assert!(!camera_blur_output_is_available(
                Some(&status),
                BlurMode::Heavy,
                (640, 360)
            ));
        }
    }

    #[test]
    fn camera_blur_output_requires_matching_mode_and_mask_geometry() {
        use cap_camera_effects::{BlurMaskReceipt, BlurMaskStatus, BlurMode, BlurOutputStatus};

        let now = Instant::now();
        let status = BlurOutputStatus {
            mode: BlurMode::Heavy,
            output_sequence: 1,
            output_dimensions: (640, 360),
            mask: BlurMaskStatus::Ready(BlurMaskReceipt {
                generation: 1,
                input_submitted_at: now,
                inference_completed_at: now,
                input_dimensions: (640, 360),
            }),
        };
        assert!(camera_blur_output_is_available(
            Some(&status),
            BlurMode::Heavy,
            (640, 360)
        ));
        assert!(!camera_blur_output_is_available(
            Some(&status),
            BlurMode::Light,
            (640, 360)
        ));
        assert!(!camera_blur_output_is_available(
            Some(&status),
            BlurMode::Heavy,
            (1280, 720)
        ));
        let mut stale_geometry = status;
        stale_geometry.output_dimensions = (1280, 720);
        assert!(!camera_blur_output_is_available(
            Some(&stale_geometry),
            BlurMode::Heavy,
            (1280, 720)
        ));
    }

    fn ripple_click(time_ms: f64, down: bool) -> cap_project::CursorClickEvent {
        cap_project::CursorClickEvent {
            active_modifiers: Vec::new(),
            cursor_num: 0,
            cursor_id: "cursor".to_owned(),
            time_ms,
            down,
        }
    }

    fn ripple_cursor_at(time: f32) -> Option<InterpolatedCursorPosition> {
        Some(InterpolatedCursorPosition {
            position: Coord::new(XY::new(f64::from(time), 0.5)),
            velocity: XY::new(0.0, 0.0),
            cursor_id: "cursor".to_owned(),
        })
    }

    #[test]
    fn click_ripples_share_cursor_freeze_without_freezing_the_animation() {
        let mut project = ProjectConfiguration::default();
        project.cursor.ripple.enabled = true;
        project.cursor.ripple.duration = 1.0;
        let events = CursorEvents {
            clicks: vec![ripple_click(8_500.0, true)],
            ..Default::default()
        };

        for (now_ms, expected_progress) in [(8_750.0, 0.25), (9_000.0, 0.5)] {
            let ripples = collect_click_ripples(
                &project,
                &events,
                now_ms,
                Some(8.0),
                &ripple_cursor_at,
                true,
            );
            let displayed = ripple_cursor_at(cursor_time_for_interpolation(
                (now_ms / 1000.0) as f32,
                Some(8.0),
            ))
            .unwrap();

            assert_eq!(ripples.len(), 1);
            assert_eq!(ripples[0].position.coord, displayed.position.coord);
            assert_eq!(ripples[0].position.coord.x, 8.0);
            assert_eq!(ripples[0].progress, expected_progress);
        }
    }

    #[test]
    fn click_ripples_preserve_click_positions_before_the_freeze_or_without_it() {
        let mut project = ProjectConfiguration::default();
        project.cursor.ripple.enabled = true;
        let events = CursorEvents {
            clicks: vec![ripple_click(8_500.0, true)],
            ..Default::default()
        };

        for (stop_time, expected_position) in [(None, 8.5), (Some(9.0), 8.5), (Some(0.0), 0.0)] {
            let ripples = collect_click_ripples(
                &project,
                &events,
                8_750.0,
                stop_time,
                &ripple_cursor_at,
                true,
            );

            assert_eq!(ripples.len(), 1);
            assert_eq!(ripples[0].position.coord.x, expected_position);
        }
    }

    #[test]
    fn click_ripples_exclude_future_expired_and_release_events() {
        let mut project = ProjectConfiguration::default();
        project.cursor.ripple.enabled = true;
        project.cursor.ripple.duration = 1.0;
        let events = CursorEvents {
            clicks: vec![
                ripple_click(8_000.0, true),
                ripple_click(8_500.0, false),
                ripple_click(9_000.0, true),
                ripple_click(9_001.0, true),
            ],
            ..Default::default()
        };

        let ripples = collect_click_ripples(
            &project,
            &events,
            9_000.0,
            Some(8.0),
            &ripple_cursor_at,
            true,
        );

        assert_eq!(ripples.len(), 1);
        assert_eq!(ripples[0].progress, 0.0);
        assert_eq!(ripples[0].position.coord.x, 8.0);
    }

    #[test]
    fn click_ripples_respect_visibility_and_the_instance_limit() {
        let mut project = ProjectConfiguration::default();
        let events = CursorEvents {
            clicks: (0..10)
                .map(|index| ripple_click(index as f64, true))
                .collect(),
            ..Default::default()
        };
        assert!(
            collect_click_ripples(&project, &events, 10.0, None, &ripple_cursor_at, true)
                .is_empty()
        );

        project.cursor.ripple.enabled = true;
        project.cursor.hide = true;
        assert!(
            collect_click_ripples(&project, &events, 10.0, None, &ripple_cursor_at, true)
                .is_empty()
        );

        project.cursor.hide = false;
        let ripples = collect_click_ripples(&project, &events, 10.0, None, &ripple_cursor_at, true);
        assert_eq!(ripples.len(), layers::MAX_CLICK_RIPPLES);
        assert_eq!(ripples[0].position.coord.x, f64::from(0.004_f32));
        assert_eq!(
            ripples.last().unwrap().position.coord.x,
            f64::from(0.009_f32)
        );
    }

    #[test]
    fn ordered_click_ripple_window_matches_linear_scan() {
        let cases = [
            vec![0.0, 0.0, 400.0, 400.0, 900.0, 1500.0, 1500.0, 2600.0],
            vec![-0.0, 0.0, 0.0, 10.0, 100.0],
            vec![f64::NEG_INFINITY, 0.0, 10.0, f64::INFINITY],
            vec![0.0, 400.0, 200.0, 900.0],
            vec![0.0, f64::NAN, 900.0],
            vec![f64::NAN],
            vec![],
        ];
        let mut project = ProjectConfiguration::default();
        project.cursor.ripple.enabled = true;
        let mut compared = 0;
        for times in cases {
            let events = CursorEvents {
                clicks: times
                    .iter()
                    .enumerate()
                    .map(|(index, &time)| ripple_click(time, index % 3 != 1))
                    .collect(),
                ..Default::default()
            };
            if !PrecomputedCursorTimeline::new(&events, None, None)
                .event_order()
                .clicks
            {
                continue;
            }
            for duration in [0.25, 0.6, 1.0, 5.0] {
                project.cursor.ripple.duration = duration;
                let duration_ms = project.cursor.ripple.duration_clamped() as f64 * 1000.0;
                let queries = times.iter().flat_map(|&time| {
                    [time, time + duration_ms]
                        .into_iter()
                        .flat_map(|base| [base.next_down(), base, base.next_up()])
                });
                for now_ms in queries.chain([f64::NAN, f64::NEG_INFINITY, f64::INFINITY, 1.0e9]) {
                    for stop_time in [None, Some(0.5)] {
                        let bits = |ordered| {
                            collect_click_ripples(
                                &project,
                                &events,
                                now_ms,
                                stop_time,
                                &ripple_cursor_at,
                                ordered,
                            )
                            .iter()
                            .map(|ripple| {
                                (
                                    ripple.position.coord.x.to_bits(),
                                    ripple.position.coord.y.to_bits(),
                                    ripple.progress.to_bits(),
                                )
                            })
                            .collect::<Vec<_>>()
                        };
                        assert_eq!(bits(true), bits(false), "{times:?} at {now_ms}");
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 0);
    }

    fn render_options(screen_width: u32, screen_height: u32) -> RenderOptions {
        RenderOptions {
            screen_size: XY::new(screen_width, screen_height),
            camera_size: None,
            preserve_screen_alpha: false,
        }
    }

    fn motion_bounds(start: XY<f64>, end: XY<f64>) -> MotionBounds {
        MotionBounds::new(
            Coord::<FrameSpace>::new(start),
            Coord::<FrameSpace>::new(end),
        )
    }

    #[test]
    fn snap_bounds_to_output_pixels_stabilizes_fractional_camera_bounds() {
        let bounds = snap_bounds_to_output_pixels([10.4, 20.6, 110.49, 220.51], [1920.0, 1080.0]);

        assert_eq!(bounds, [10.0, 21.0, 110.0, 221.0]);
    }

    #[test]
    fn snap_bounds_to_output_pixels_preserves_minimum_size_at_edges() {
        let bounds =
            snap_bounds_to_output_pixels([1919.7, 1079.8, 1920.2, 1080.4], [1920.0, 1080.0]);

        assert_eq!(bounds, [1919.0, 1079.0, 1920.0, 1080.0]);
    }

    #[test]
    fn inset_crop_bounds_keeps_camera_sampling_away_from_source_edges() {
        let bounds = inset_crop_bounds([0.0, 0.0, 640.0, 480.0], [640.0, 480.0], 2.0);

        assert_eq!(bounds, [2.0, 2.0, 638.0, 478.0]);
    }

    #[test]
    fn inset_crop_bounds_preserves_tiny_crops() {
        let bounds = inset_crop_bounds([0.0, 0.0, 1.0, 1.0], [1.0, 1.0], 2.0);

        assert_eq!(bounds, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn auto_aspect_ratio_preserves_source_ratio_with_padding() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 50.0;

        let (width, height) = ProjectUniforms::get_base_size(&options, &project);

        assert_eq!((width, height), (2688, 1512));
        assert_eq!(width * 1080, height * 1920);
    }

    #[test]
    fn auto_aspect_ratio_preserves_crop_ratio_with_padding() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 25.0;
        project.background.crop = Some(Crop {
            position: XY::new(100, 50),
            size: XY::new(1000, 500),
        });

        let (width, height) = ProjectUniforms::get_base_size(&options, &project);
        let offset = ProjectUniforms::display_offset(&options, &project, XY::new(width, height));

        assert_eq!((width, height), (1200, 600));
        assert_eq!(offset.coord, XY::new(100.0, 50.0));
    }

    fn even_project(padding: f64, aspect_ratio: Option<AspectRatio>) -> ProjectConfiguration {
        let mut project = ProjectConfiguration {
            aspect_ratio,
            ..ProjectConfiguration::default()
        };
        project.background.padding = padding;
        project.background.padding_mode = PaddingMode::Even;
        project
    }

    fn layout_at_base(
        options: &RenderOptions,
        project: &ProjectConfiguration,
    ) -> ((u32, u32), XY<f64>, XY<f64>) {
        let base = ProjectUniforms::get_base_size(options, project);
        let resolution = XY::new(base.0, base.1);
        let output = ProjectUniforms::get_output_size(options, project, resolution);
        let layout =
            ProjectUniforms::display_layout(options, project, resolution, options.screen_size);
        (output, layout.content_offset, layout.content_size)
    }

    #[test]
    fn even_padding_puts_the_same_margin_on_every_side() {
        // 10% of the shorter side: 108 px around a 1080p screen, on a
        // 2136 x 1296 canvas.
        let options = render_options(1920, 1080);
        let (output, offset, size) = layout_at_base(&options, &even_project(10.0, None));
        assert_eq!(output, (2136, 1296));
        assert_eq!(offset, XY::new(108.0, 108.0));
        assert_eq!(size, XY::new(1920.0, 1080.0));

        for ((width, height), margin) in [((1080, 1920), 108.0), ((3440, 1440), 144.0)] {
            let options = render_options(width, height);
            let (output, offset, size) = layout_at_base(&options, &even_project(10.0, None));
            assert_eq!(offset, XY::new(margin, margin), "{width}x{height}");
            assert_eq!(size, XY::new(f64::from(width), f64::from(height)));
            assert_eq!(output.0 % 2, 0);
            assert_eq!(output.1 % 2, 0);
        }
    }

    #[test]
    fn even_padding_follows_the_crop_and_scales_with_the_output() {
        let options = render_options(1920, 1080);
        let mut project = even_project(10.0, None);
        project.background.crop = Some(Crop {
            position: XY::new(100, 50),
            size: XY::new(1000, 500),
        });
        let (output, offset, size) = layout_at_base(&options, &project);
        assert_eq!(output, (1100, 600));
        assert_eq!(offset, XY::new(50.0, 50.0));
        assert_eq!(size, XY::new(1000.0, 500.0));

        // A 1080p export of the 1080p screen: same proportions, scaled.
        let project = even_project(10.0, None);
        let resolution = XY::new(1920, 1080);
        let output = ProjectUniforms::get_output_size(&options, &project, resolution);
        let layout =
            ProjectUniforms::display_layout(&options, &project, resolution, options.screen_size);
        assert_eq!(output, (1780, 1080));
        assert!((layout.content_offset.x - 90.0).abs() < 1e-9);
        assert!((layout.content_offset.y - 90.0).abs() < 1e-9);
    }

    #[test]
    fn even_padding_in_a_fixed_aspect_insets_the_canvas_evenly() {
        let options = render_options(1920, 1080);
        // 16:9 keeps the screen at source size: 108 px above and below,
        // centred across.
        let (output, offset, size) =
            layout_at_base(&options, &even_project(10.0, Some(AspectRatio::Wide)));
        assert_eq!(output, (2304, 1296));
        for (got, want) in [
            (offset.x, 192.0),
            (offset.y, 108.0),
            (size.x, 1920.0),
            (size.y, 1080.0),
        ] {
            assert!((got - want).abs() < 1e-9, "{got} vs {want}");
        }

        for aspect in [
            AspectRatio::Square,
            AspectRatio::Vertical,
            AspectRatio::Classic,
            AspectRatio::Tall,
            AspectRatio::FiveByFour,
            AspectRatio::ThreeByTwo,
            AspectRatio::FourByFive,
        ] {
            let (output, offset, size) =
                layout_at_base(&options, &even_project(10.0, Some(aspect.clone())));
            let canvas_margin = f64::from(output.0.min(output.1)) * 0.1 / 1.2;
            let margin = offset.x.min(offset.y);
            assert!(
                (margin - canvas_margin).abs() < 1.0,
                "{aspect:?}: {margin} vs {canvas_margin}"
            );
            assert!(
                size.x >= 1919.0 && size.y >= 1079.0,
                "{aspect:?} kept {size:?}"
            );
            assert!(
                (size.x / size.y - 1920.0 / 1080.0).abs() < 1e-6,
                "{aspect:?}"
            );
        }
    }

    #[test]
    fn even_padding_keeps_full_margins_when_the_crop_is_near_the_frame_aspect() {
        // A crop slightly wider than 16:9 and a portrait screen in 9:16: the
        // side that binds is the one the inset area runs out of.
        for ((width, height), aspect) in [
            ((1900, 1000), AspectRatio::Wide),
            ((1080, 1920), AspectRatio::Vertical),
        ] {
            let options = render_options(width, height);
            let (output, offset, size) =
                layout_at_base(&options, &even_project(10.0, Some(aspect.clone())));
            let margin = f64::from(output.0.min(output.1)) * 0.1 / 1.2;
            assert!(
                offset.x.min(offset.y) >= margin - 1e-6,
                "{aspect:?}: {offset:?} inside {margin}"
            );
            assert!(
                (offset.x.min(offset.y) - margin).abs() < 1.0,
                "{aspect:?}: {offset:?}"
            );
            assert!(
                (size.x - f64::from(width)).abs() < 1.0 && (size.y - f64::from(height)).abs() < 1.0,
                "{aspect:?}: kept {size:?}"
            );
        }
    }

    #[test]
    fn zero_padding_lays_out_the_same_in_both_modes() {
        for (width, height) in [
            (1920, 1080),
            (1918, 1077),
            (1081, 1923),
            (3441, 1439),
            (7, 5),
        ] {
            let options = render_options(width, height);
            for aspect in [
                None,
                Some(AspectRatio::Wide),
                Some(AspectRatio::Square),
                Some(AspectRatio::Vertical),
                Some(AspectRatio::Classic),
                Some(AspectRatio::Tall),
            ] {
                let even = even_project(0.0, aspect.clone());
                let proportional = ProjectConfiguration {
                    aspect_ratio: aspect.clone(),
                    ..ProjectConfiguration::default()
                };
                for resolution in [
                    XY::new(1920, 1080),
                    XY::new(1280, 720),
                    XY::new(width, height),
                ] {
                    let a = ProjectUniforms::display_layout(
                        &options,
                        &even,
                        resolution,
                        options.screen_size,
                    );
                    let b = ProjectUniforms::display_layout(
                        &options,
                        &proportional,
                        resolution,
                        options.screen_size,
                    );
                    assert_eq!(
                        ProjectUniforms::get_output_size(&options, &even, resolution),
                        ProjectUniforms::get_output_size(&options, &proportional, resolution)
                    );
                    assert_eq!(
                        a.content_offset, b.content_offset,
                        "{width}x{height} {aspect:?}"
                    );
                    assert_eq!(
                        a.content_size, b.content_size,
                        "{width}x{height} {aspect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn even_padding_keeps_odd_sources_inside_even_outputs() {
        for (width, height) in [(1917, 1079), (1001, 1999), (641, 479)] {
            let options = render_options(width, height);
            for aspect in [None, Some(AspectRatio::Wide), Some(AspectRatio::Vertical)] {
                for padding in [0.1, 3.3, 10.0, 25.0, 40.0, 100.0] {
                    let project = even_project(padding, aspect.clone());
                    for resolution in [XY::new(1920, 1080), XY::new(width, height)] {
                        let output =
                            ProjectUniforms::get_output_size(&options, &project, resolution);
                        assert_eq!(output.0 % 2, 0);
                        assert_eq!(output.1 % 2, 0);
                        let layout = ProjectUniforms::display_layout(
                            &options,
                            &project,
                            resolution,
                            options.screen_size,
                        );
                        assert!(layout.content_offset.x >= 0.0 && layout.content_offset.y >= 0.0);
                        assert!(
                            layout.content_offset.x + layout.content_size.x
                                <= f64::from(output.0) + 1e-6
                        );
                        assert!(
                            layout.content_offset.y + layout.content_size.y
                                <= f64::from(output.1) + 1e-6
                        );
                        let source = f64::from(width) / f64::from(height);
                        let shown = layout.content_size.x / layout.content_size.y;
                        assert!(
                            (shown / source - 1.0).abs() < 0.01,
                            "{width}x{height} {aspect:?} {padding}: {shown} vs {source}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn style_padding_continues_the_base_layout_without_jumping() {
        let options = render_options(1280, 720);
        let resolution = XY::new(1920, 1080);
        for aspect_ratio in [None, Some(AspectRatio::Wide), Some(AspectRatio::Square)] {
            let mut project = ProjectConfiguration {
                aspect_ratio,
                ..ProjectConfiguration::default()
            };
            project.background.padding = 25.0;
            let output = ProjectUniforms::get_output_size(&options, &project, resolution);
            let base = ProjectUniforms::display_layout(
                &options,
                &project,
                resolution,
                options.screen_size,
            );
            let copied = ProjectUniforms::styled_display_layout(
                &options,
                &project,
                output,
                resolution,
                options.screen_size,
            );
            for (before, after) in [
                (base.content_size.x, copied.content_size.x),
                (base.content_size.y, copied.content_size.y),
            ] {
                assert!(
                    (before - after).abs() < 2.0,
                    "{:?}: {before} -> {after}",
                    project.aspect_ratio
                );
            }
            project.background.padding += 0.01;
            let resized = ProjectUniforms::styled_display_layout(
                &options,
                &project,
                output,
                resolution,
                options.screen_size,
            );
            assert!((copied.content_size.x - resized.content_size.x).abs() < 4.0);
            assert!((copied.content_size.y - resized.content_size.y).abs() < 4.0);
        }
    }

    #[test]
    fn fixed_aspect_ratio_clamps_padding_to_keep_display_visible() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration {
            aspect_ratio: Some(AspectRatio::Vertical),
            ..ProjectConfiguration::default()
        };
        project.background.padding = 100.0;

        let (width, height) = ProjectUniforms::get_base_size(&options, &project);
        let offset = ProjectUniforms::display_offset(&options, &project, XY::new(width, height));
        let size = ProjectUniforms::display_size(&options, &project, XY::new(width, height));

        assert!(offset.x >= 0.0);
        assert!(offset.y >= 0.0);
        assert!(size.x >= 1.0);
        assert!(size.y >= 1.0);
        assert!(offset.x + size.x <= width as f64 + f64::EPSILON);
        assert!(offset.y + size.y <= height as f64 + f64::EPSILON);
    }

    #[test]
    fn fixed_aspect_ratio_preserves_source_resolution_with_padding() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration {
            aspect_ratio: Some(AspectRatio::Square),
            ..ProjectConfiguration::default()
        };
        project.background.padding = 20.0;

        let (width, height) = ProjectUniforms::get_base_size(&options, &project);
        let size = ProjectUniforms::display_size(&options, &project, XY::new(width, height));

        assert_eq!((width, height), (2228, 2228));
        assert!((size.x - 1920.0).abs() <= 1.0);
        assert!((size.y - 1080.0).abs() <= 1.0);
    }

    #[test]
    fn display_position_translates_and_can_overhang_edges() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 50.0;
        project.background.display_position = Some(XY::new(0.0, 1.0));

        let resolution_base = XY::new(2688, 1512);
        let offset = ProjectUniforms::display_offset(&options, &project, resolution_base);
        let size = ProjectUniforms::display_size(&options, &project, resolution_base);

        // Base (centered) offset is (384, 216); centering on the left/bottom
        // frame edges leaves half the display overhanging on each axis.
        assert_eq!(offset.coord, XY::new(-960.0, 972.0));
        // Position never changes the display size.
        assert_eq!(size.coord, XY::new(1920.0, 1080.0));
    }

    #[test]
    fn frame_none_layout_has_identical_outer_and_content_rects() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 25.0;

        let layout = ProjectUniforms::display_layout(
            &options,
            &project,
            XY::new(2688, 1512),
            options.screen_size,
        );

        assert_eq!(layout.outer_offset, layout.content_offset);
        assert_eq!(layout.outer_size, layout.content_size);
    }

    #[test]
    fn frame_chrome_insets_video_within_centered_outer_card() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 10.0;
        project.background.frame = Some(cap_project::FrameConfiguration {
            style: FrameStyle::Browser,
            ..Default::default()
        });

        let resolution_base = XY::new(2112, 1188);
        let (out_w, out_h) = ProjectUniforms::get_output_size(&options, &project, resolution_base);
        let layout = ProjectUniforms::display_layout(
            &options,
            &project,
            resolution_base,
            options.screen_size,
        );
        let insets = frame_chrome::chrome_insets(FrameStyle::Browser);

        // The video keeps the recording's aspect ratio.
        let content_aspect = layout.content_size.x / layout.content_size.y;
        assert!((content_aspect - 1920.0 / 1080.0).abs() < 1e-9);

        // The browser toolbar insets the video from the outer card's top.
        assert!(
            (layout.content_offset.y
                - (layout.outer_offset.y + insets.top * layout.content_size.y))
                .abs()
                < 1e-9
        );
        assert_eq!(layout.content_offset.x, layout.outer_offset.x);

        // The outer card (not the video) is centered in the output.
        let outer_center_x = layout.outer_offset.x + layout.outer_size.x / 2.0;
        let outer_center_y = layout.outer_offset.y + layout.outer_size.y / 2.0;
        assert!((outer_center_x - out_w as f64 / 2.0).abs() < 1.0);
        assert!((outer_center_y - out_h as f64 / 2.0).abs() < 1.0);

        // And it stays inside the frame.
        assert!(layout.outer_offset.x >= 0.0 && layout.outer_offset.y >= 0.0);
        assert!(layout.outer_offset.x + layout.outer_size.x <= out_w as f64 + 1e-6);
        assert!(layout.outer_offset.y + layout.outer_size.y <= out_h as f64 + 1e-6);
    }

    #[test]
    fn frame_display_position_shifts_outer_and_content_together() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 20.0;
        project.background.frame = Some(cap_project::FrameConfiguration {
            style: FrameStyle::MacOS,
            ..Default::default()
        });

        let resolution_base = XY::new(2304, 1296);
        let centered = ProjectUniforms::display_layout(
            &options,
            &project,
            resolution_base,
            options.screen_size,
        );
        project.background.display_position = Some(XY::new(0.25, 0.75));
        let moved = ProjectUniforms::display_layout(
            &options,
            &project,
            resolution_base,
            options.screen_size,
        );

        let outer_delta = moved.outer_offset - centered.outer_offset;
        let content_delta = moved.content_offset - centered.content_offset;
        assert_eq!(outer_delta, content_delta);
        assert_eq!(moved.outer_size, centered.outer_size);
        assert_eq!(moved.content_size, centered.content_size);
    }

    #[test]
    fn display_position_center_matches_legacy_centered_layout() {
        let options = render_options(1920, 1080);
        let mut legacy = ProjectConfiguration::default();
        legacy.background.padding = 50.0;
        let mut positioned = legacy.clone();
        positioned.background.display_position = Some(XY::new(0.5, 0.5));

        let resolution_base = XY::new(2688, 1512);

        assert_eq!(
            ProjectUniforms::display_offset(&options, &legacy, resolution_base).coord,
            ProjectUniforms::display_offset(&options, &positioned, resolution_base).coord,
        );
    }

    #[test]
    fn display_position_shifts_display_even_without_padding() {
        let options = render_options(1920, 1080);
        let mut project = ProjectConfiguration::default();
        project.background.padding = 0.0;
        project.background.display_position = Some(XY::new(0.25, 0.5));

        let offset = ProjectUniforms::display_offset(&options, &project, XY::new(1920, 1080));

        assert_eq!(offset.coord, XY::new(-480.0, 0.0));
    }

    #[test]
    fn display_position_center_is_clamped_to_frame() {
        let options = render_options(1920, 1080);
        let mut wild = ProjectConfiguration {
            aspect_ratio: Some(AspectRatio::Vertical),
            ..ProjectConfiguration::default()
        };
        wild.background.display_position = Some(XY::new(-5.0, 7.0));
        let mut edge = wild.clone();
        edge.background.display_position = Some(XY::new(0.0, 1.0));

        let (width, height) = ProjectUniforms::get_base_size(&options, &wild);
        let resolution_base = XY::new(width, height);

        assert_eq!(
            ProjectUniforms::display_offset(&options, &wild, resolution_base).coord,
            ProjectUniforms::display_offset(&options, &edge, resolution_base).coord,
        );
    }

    #[test]
    fn manual_camera_position_centers_rect() {
        let camera = Camera {
            manual_position: Some(XY::new(0.5, 0.5)),
            ..Camera::default()
        };

        let position = compute_camera_position(&camera, [1920.0, 1080.0], [400.0, 400.0], 50.0);

        assert_eq!(position, [760.0, 340.0]);
    }

    #[test]
    fn manual_camera_position_clamps_fully_on_screen() {
        let camera = Camera {
            manual_position: Some(XY::new(1.0, 1.0)),
            ..Camera::default()
        };

        let position = compute_camera_position(&camera, [1920.0, 1080.0], [400.0, 400.0], 50.0);

        assert_eq!(position, [1520.0, 680.0]);
    }

    #[test]
    fn camera_without_manual_position_uses_legacy_enum_layout() {
        let camera = Camera::default(); // Right / Bottom

        let position = compute_camera_position(&camera, [1920.0, 1080.0], [400.0, 400.0], 50.0);

        assert_eq!(position, [1470.0, 630.0]);
    }

    #[test]
    fn camera_position_presets_keep_cutouts_flush_at_every_size() {
        for output in [[1920.0, 1080.0], [1080.0, 1920.0], [1280.0, 720.0]] {
            for subject in [[200.0, 200.0], [400.0, 250.0], [650.0, 650.0]] {
                for x in [
                    CameraXPosition::Left,
                    CameraXPosition::Center,
                    CameraXPosition::Right,
                ] {
                    for y in [CameraYPosition::Top, CameraYPosition::Bottom] {
                        let mut camera = Camera {
                            position: cap_project::CameraPosition {
                                x: x.clone(),
                                y: y.clone(),
                            },
                            ..Default::default()
                        };
                        camera.background_blur.mode = cap_project::BackgroundBlurMode::Remove;
                        let padding = if cfg!(target_os = "macos") { 0.0 } else { 50.0 };
                        let expected_x = match x {
                            CameraXPosition::Left => padding,
                            CameraXPosition::Center => (output[0] - subject[0]) / 2.0,
                            CameraXPosition::Right => output[0] - subject[0] - padding,
                        };
                        let expected_y = match y {
                            CameraYPosition::Top => padding,
                            CameraYPosition::Bottom => output[1] - subject[1] - padding,
                        };
                        assert_eq!(
                            compute_camera_position(&camera, output, subject, 50.0),
                            [expected_x, expected_y]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cutout_manual_camera_position_remains_free() {
        let mut camera = Camera {
            manual_position: Some(XY::new(0.5, 0.5)),
            ..Camera::default()
        };
        camera.background_blur.mode = cap_project::BackgroundBlurMode::Remove;
        assert_eq!(
            compute_camera_position(&camera, [1920.0, 1080.0], [400.0, 400.0], 50.0),
            [760.0, 340.0]
        );
    }

    #[test]
    fn display_zoom_blur_is_symmetric_in_and_out() {
        // Zoom-in and zoom-out are treated identically: the radial
        // amount is |1 - diag ratio| either way.
        let small = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let large = motion_bounds(XY::new(-960.0, -540.0), XY::new(2880.0, 1620.0));

        let zoom_in =
            ProjectUniforms::compute_display_motion_blur(large, small, true, 1.0, 0.0, 1.0);
        let zoom_out =
            ProjectUniforms::compute_display_motion_blur(small, large, true, 1.0, 0.0, 1.0);

        assert_eq!(zoom_in.descriptor.mode, MotionBlurMode::Zoom);
        assert_eq!(zoom_out.descriptor.mode, MotionBlurMode::Zoom);
        // in: diag 2200->4400 => |1 - 2| = 1 (capped); out: |1 - 0.5| = 0.5.
        // Both must land in the same order of magnitude — no 10x asymmetry.
        assert!(zoom_in.descriptor.zoom_amount > 0.0);
        assert!(zoom_out.descriptor.zoom_amount > 0.0);
        assert!(zoom_in.descriptor.zoom_amount <= MAX_ZOOM_BLUR_AMOUNT);
        assert!(zoom_out.descriptor.zoom_amount <= MAX_ZOOM_BLUR_AMOUNT);
        assert_eq!(zoom_in.descriptor.strength, 1.0);
        assert_eq!(zoom_out.descriptor.strength, 1.0);
    }

    #[test]
    fn display_zoom_blur_converges_on_the_point_the_frame_scales_about() {
        // A frame scaled by `scale` about `fixed`: x' = fixed + scale * (x - fixed).
        let frame = |scale: f64, fixed: XY<f64>| {
            let start = XY::new(0.0, 0.0);
            let end = XY::new(1920.0, 1080.0);
            motion_bounds(
                fixed + (start - fixed) * scale,
                fixed + (end - fixed) * scale,
            )
        };
        // The centre and another point on the frame's diagonal (where pairing
        // opposite corners' paths gives no single crossing), one off the
        // diagonal, and one off the card (a zoom that also pans).
        for fixed in [
            XY::new(960.0, 540.0),
            XY::new(480.0, 270.0),
            XY::new(1500.0, 200.0),
            XY::new(2400.0, -100.0),
        ] {
            // In, then out.
            for (from, to) in [(1.0, 1.04), (1.04, 1.0)] {
                let current = frame(to, fixed);
                let blur = ProjectUniforms::compute_display_motion_blur(
                    current,
                    frame(from, fixed),
                    true,
                    1.0,
                    0.0,
                    1.0,
                );
                assert_eq!(blur.descriptor.mode, MotionBlurMode::Zoom);
                let size = current.size();
                let expected = XY::new(
                    ((fixed.x - current.start.coord.x) / size.x) as f32,
                    ((fixed.y - current.start.coord.y) / size.y) as f32,
                );
                let [x, y] = blur.descriptor.zoom_center_uv;
                assert!(
                    (x - expected.x).abs() < 1e-4 && (y - expected.y).abs() < 1e-4,
                    "{fixed:?} {from} -> {to}: centre ({x}, {y}), expected {expected:?}"
                );
            }
        }
    }

    #[test]
    fn display_zoom_blur_trails_the_motion_both_ways() {
        // Zooming in, the frame grows and content moves away from the centre,
        // so the taps run outward; zooming out they run inward.
        let small = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let large = motion_bounds(XY::new(-38.4, -21.6), XY::new(1958.4, 1101.6));
        let zoom_in =
            ProjectUniforms::compute_display_motion_blur(large, small, true, 1.0, 0.0, 1.0);
        let zoom_out =
            ProjectUniforms::compute_display_motion_blur(small, large, true, 1.0, 0.0, 1.0);
        assert_eq!(zoom_in.descriptor.mode, MotionBlurMode::Zoom);
        assert!(zoom_in.descriptor.zoom_outward);
        assert_eq!(zoom_in.descriptor.zoom_direction(), 1.0);
        assert_eq!(zoom_out.descriptor.mode, MotionBlurMode::Zoom);
        assert!(!zoom_out.descriptor.zoom_outward);
    }

    #[test]
    fn display_motion_carries_a_point_with_the_card() {
        // The card moved 10px right and grew 100x50px since the last frame.
        let motion = DisplayMotionDelta {
            bounds: [100.0, 100.0, 1100.0, 600.0],
            start_delta: XY::new(10.0, 0.0),
            size_delta: XY::new(100.0, 50.0),
        };
        let carried = |x, y| motion.carried(XY::new(x, y));
        assert_eq!(carried(100.0, 100.0), XY::new(10.0, 0.0));
        assert_eq!(carried(600.0, 350.0), XY::new(60.0, 25.0));
        assert_eq!(carried(1100.0, 600.0), XY::new(110.0, 50.0));
    }

    #[test]
    fn display_movement_blur_length_is_linear_in_velocity() {
        // The smear length must track the per-frame delta linearly (Screen
        // Studio semantics) — no response curve shortening medium speeds and
        // no crossfade: strength is a pure gate pinned at 1.
        let base = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let slow = motion_bounds(XY::new(0.5, 0.0), XY::new(1920.5, 1080.0));
        let medium = motion_bounds(XY::new(12.0, 0.0), XY::new(1932.0, 1080.0));
        let fast = motion_bounds(XY::new(48.0, 0.0), XY::new(1968.0, 1080.0));

        let slow_blur =
            ProjectUniforms::compute_display_motion_blur(slow, base, true, 1.0, 0.0, 1.0);
        let medium_blur =
            ProjectUniforms::compute_display_motion_blur(medium, base, true, 1.0, 0.0, 1.0);
        let fast_blur =
            ProjectUniforms::compute_display_motion_blur(fast, base, true, 1.0, 0.0, 1.0);

        // Sub-pixel motion stays off (identity kernel, no visible pop).
        assert_eq!(slow_blur.descriptor.mode, MotionBlurMode::None);
        assert_eq!(medium_blur.descriptor.mode, MotionBlurMode::Movement);
        assert_eq!(medium_blur.descriptor.strength, 1.0);
        assert_eq!(fast_blur.descriptor.strength, 1.0);

        // 12px and 48px x-deltas normalize against the card's own x span
        // (1920): lengths are exact and scale 4x.
        let len = |d: &MotionBlurDescriptor| {
            (d.movement_vector_uv[0].powi(2) + d.movement_vector_uv[1].powi(2)).sqrt()
        };
        let medium_len = len(&medium_blur.descriptor);
        let fast_len = len(&fast_blur.descriptor);
        assert!((medium_len - 12.0 / 1920.0).abs() < 1e-6);
        assert!((fast_len - 4.0 * medium_len).abs() < 1e-6);
    }

    #[test]
    fn display_movement_blur_scales_with_user_amount() {
        let base = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let moved = motion_bounds(XY::new(24.0, 0.0), XY::new(1944.0, 1080.0));

        let half = ProjectUniforms::compute_display_motion_blur(moved, base, true, 0.5, 0.0, 1.0);
        let full = ProjectUniforms::compute_display_motion_blur(moved, base, true, 1.0, 0.0, 1.0);

        // The amount scales the smear LENGTH, not an opacity mix.
        assert!(
            (half.descriptor.movement_vector_uv[0] * 2.0 - full.descriptor.movement_vector_uv[0])
                .abs()
                < 1e-6
        );
        assert_eq!(half.descriptor.strength, 1.0);
        assert_eq!(full.descriptor.strength, 1.0);
    }

    #[test]
    fn display_movement_motion_blur_caps_extreme_velocity() {
        let base = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let extreme = motion_bounds(XY::new(5000.0, 0.0), XY::new(6920.0, 1080.0));

        let blur = ProjectUniforms::compute_display_motion_blur(extreme, base, true, 1.0, 0.0, 1.0);
        let len = (blur.descriptor.movement_vector_uv[0].powi(2)
            + blur.descriptor.movement_vector_uv[1].powi(2))
        .sqrt();

        assert_eq!(blur.descriptor.mode, MotionBlurMode::Movement);
        assert!(len <= MOTION_VECTOR_CAP + f32::EPSILON);
    }

    #[test]
    fn display_dominant_delta_picks_blur_mode() {
        // Size change dominating the center shift => radial zoom blur.
        let previous = motion_bounds(XY::new(-800.0, -700.0), XY::new(3040.0, 1460.0));
        let current = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let blur =
            ProjectUniforms::compute_display_motion_blur(current, previous, true, 1.0, 0.0, 1.0);
        assert_eq!(blur.descriptor.mode, MotionBlurMode::Zoom);

        // Center shift dominating a tiny size ripple => directional smear,
        // even though the size did change (the old zoom-priority rule turned
        // fast re-aim pans into weak radial blur instead of a streak).
        let previous = motion_bounds(XY::new(0.0, 0.0), XY::new(3840.0, 2160.0));
        let current = motion_bounds(XY::new(-40.0, -22.0), XY::new(3802.0, 2139.0));
        let blur =
            ProjectUniforms::compute_display_motion_blur(current, previous, true, 1.0, 0.0, 1.0);
        assert_eq!(blur.descriptor.mode, MotionBlurMode::Movement);
    }

    #[test]
    fn display_scene_transition_forces_zoom_blur() {
        // Scene morphs inject synthetic radial blur; the pan delta must not
        // win the dominance vote, and the amount stays on the transition's
        // own visual scale.
        let previous = motion_bounds(XY::new(0.0, 0.0), XY::new(1920.0, 1080.0));
        let current = motion_bounds(XY::new(200.0, 0.0), XY::new(2120.0, 1080.0));

        let blur =
            ProjectUniforms::compute_display_motion_blur(current, previous, true, 1.0, 0.8, 1.0);

        assert_eq!(blur.descriptor.mode, MotionBlurMode::Zoom);
        assert!(blur.descriptor.zoom_amount <= TRANSITION_ZOOM_CAP + f32::EPSILON);
    }
}

#[derive(Clone)]
pub struct DecodedSegmentFrames {
    pub screen_size: XY<u32>,
    pub screen_frame: Option<DecodedFrame>,
    pub camera_frame: Option<DecodedFrame>,
    pub segment_time: f32,
    pub recording_time: f32,
    pub segment_has_camera: bool,
    pub display_placeholder: bool,
}

impl DecodedSegmentFrames {
    pub fn timeline_tail(screen_size: XY<u32>) -> Self {
        Self {
            screen_size,
            screen_frame: None,
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: true,
        }
    }
}

#[derive(Clone)]
pub struct TransitionRenderInput<'a> {
    pub segment_frames: DecodedSegmentFrames,
    pub uniforms: ProjectUniforms,
    pub cursor: &'a CursorEvents,
    pub render_display: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FrameRenderStageTimings {
    pub prepare_duration: std::time::Duration,
    pub background_prepare_duration: std::time::Duration,
    pub background_blur_prepare_duration: std::time::Duration,
    pub display_prepare_duration: std::time::Duration,
    pub cursor_prepare_duration: std::time::Duration,
    pub camera_prepare_duration: std::time::Duration,
    pub camera_only_prepare_duration: std::time::Duration,
    pub camera_blur_prepare_duration: std::time::Duration,
    pub text_prepare_duration: std::time::Duration,
    pub captions_prepare_duration: std::time::Duration,
    pub keyboard_prepare_duration: std::time::Duration,
    pub layer_render_duration: std::time::Duration,
    pub finish_duration: std::time::Duration,
    pub finish_wait_previous_duration: std::time::Duration,
    pub finish_resize_duration: std::time::Duration,
    pub finish_submit_readback_duration: std::time::Duration,
    pub immediate_flush_duration: std::time::Duration,
}

#[cfg(test)]
mod style_image_tests {
    use super::*;
    use cap_project::{BackgroundSource, ImageSegment, StyleOverrides, StyleSegment};

    #[test]
    fn frame_span_fingerprint_changes_when_active_clip_changes() {
        let base = crate::frame_spans::Fingerprint(0x1234);
        assert_eq!(
            clip_span_fingerprint(0, Some(0), base),
            clip_span_fingerprint(0, Some(0), base)
        );
        assert_ne!(
            clip_span_fingerprint(0, Some(0), base),
            clip_span_fingerprint(0, Some(1), base)
        );
        assert_ne!(
            clip_span_fingerprint(0, Some(0), base),
            clip_span_fingerprint(1, Some(0), base)
        );
        assert_ne!(
            clip_span_fingerprint(0, Some(0), base),
            clip_span_fingerprint(0, None, base)
        );
    }

    #[test]
    fn timeline_tail_starts_after_holds_and_stops_at_the_last_overlay() {
        let mut project = ProjectConfiguration {
            timeline: Some(serde_json::from_value(serde_json::json!({
                "segments": [{ "recordingSegment": 2, "start": 1.0, "end": 5.0, "timescale": 2.0 }],
                "zoomSegments": [],
                "textSegments": [{ "start": 2.0, "end": 3.0, "layout": "fullscreen" }],
                "imageSegments": [{ "start": 4.0, "end": 5.0 }]
            })).expect("timeline")),
            ..Default::default()
        };
        assert_eq!(timeline_frame_source(&project, 1.0), Some((Some(3.0), 2)));
        assert_eq!(
            timeline_frame_range(&project, 1.0),
            Some((Some(3.0..5.0), 2))
        );
        assert_eq!(timeline_frame_range(&project, 3.0), Some((None, 2)));
        assert!(matches!(
            timeline_frame_source(&project, 2.5),
            Some((Some(_), 2))
        ));
        assert_eq!(timeline_frame_source(&project, 3.0), Some((None, 2)));
        assert_eq!(timeline_frame_source(&project, 4.5), Some((None, 2)));
        assert_eq!(timeline_frame_source(&project, 5.0), None);
        assert_eq!(timeline_frame_source(&project, f64::NAN), None);
        project.cursor.stop_movement_in_last_seconds = Some(0.5);
        assert_eq!(cursor_freeze_time(&project, 5.0), Some(2.5));
    }

    #[tokio::test]
    async fn camera_only_ignores_cutout_and_preserves_background_blur() {
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "camera-only-cutout",
            "display": { "path": "display.mp4", "fps": 60 },
            "camera": { "path": "camera.mp4", "fps": 60 },
            "audio": null, "cursor": null
        }))
        .expect("metadata");
        let meta = recording_meta.studio_meta().expect("studio").clone();
        let size = XY::new(160, 90);
        let constants = RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: size,
                camera_size: Some(size),
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .expect("graphics device");
        let mut project = ProjectConfiguration::default();
        project.background.source = BackgroundSource::Color {
            value: [0, 255, 0],
            alpha: 255,
        };
        project.camera.background_blur.mode = cap_project::BackgroundBlurMode::Remove;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [], "zoomSegments": [],
                "sceneSegments": [{
                    "start": 2.0, "end": 5.0, "mode": "cameraOnly",
                    "transitionIn": 0.3, "transitionOut": 0.3
                }]
            }))
            .expect("timeline"),
        );
        let cursor = CursorEvents::default();
        let frames = DecodedSegmentFrames {
            screen_size: size,
            screen_frame: Some(DecodedFrame::new(
                [0, 0, 255, 255].repeat(160 * 90),
                160,
                90,
            )),
            camera_frame: Some(DecodedFrame::new(
                [255, 0, 0, 255].repeat(160 * 90),
                160,
                90,
            )),
            segment_time: 3.0,
            recording_time: 3.0,
            segment_has_camera: true,
            display_placeholder: false,
        };
        let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 6.0, size);
        let at = |project: &ProjectConfiguration, frame| {
            ProjectUniforms::new(
                &constants,
                &Arc::new(project.clone()),
                frame,
                60,
                size,
                &cursor,
                &frames,
                6.0,
                &zoom,
            )
        };
        let uniforms = at(&project, 180);
        assert!(uniforms.camera_background_effect_mode().is_none());
        assert_eq!(
            uniforms
                .camera_only
                .expect("full camera")
                .preserve_source_alpha,
            0.0
        );
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        layers
            .prepare(&constants, &uniforms, &frames, &cursor, true)
            .await
            .expect("preview preparation");
        assert!(layers.camera_blur_processor.is_none());
        let mut renderer = FrameRenderer::new(&constants);
        let preview = renderer
            .render_immediate(frames.clone(), uniforms.clone(), &cursor, true, &mut layers)
            .await
            .expect("preview");
        for row in preview
            .data
            .chunks_exact(preview.padded_bytes_per_row as usize)
            .skip(2)
            .take(86)
        {
            for pixel in row.chunks_exact(4).skip(2).take(156) {
                assert_eq!(pixel, [255, 0, 0, 255]);
            }
        }
        let export = match renderer
            .render(frames.clone(), uniforms, &cursor, true, &mut layers)
            .await
            .expect("export")
        {
            Some(frame) => frame,
            None => renderer
                .flush_pipeline()
                .await
                .expect("flush")
                .expect("frame"),
        };
        assert_eq!(preview.data, export.data);
        assert!(layers.camera_blur_processor.is_none());

        for frame in [60, 108, 288, 330] {
            let uniforms = at(&project, frame);
            let camera = uniforms.camera.expect("overlay");
            assert_eq!(
                camera.preserve_source_alpha,
                if cfg!(target_os = "macos") { 1.0 } else { 0.0 }
            );
            assert_eq!(
                uniforms.camera_background_effect_mode(),
                cfg!(target_os = "macos").then_some(cap_camera_effects::BlurMode::Remove)
            );
            if let Some(camera_only) = uniforms.camera_only {
                assert_eq!(camera_only.preserve_source_alpha, 0.0);
            }
        }
        project.screen_motion_blur = 0.0;
        let transition = at(&project, 108);
        assert_eq!(transition.display.motion_blur_params, [0.0; 4]);
        assert_eq!(
            transition
                .camera_only
                .expect("transition camera")
                .motion_blur_params,
            [0.0; 4]
        );
        project.background.rounding = 50.0;
        project.background.shadow = 50.0;
        project
            .timeline
            .as_mut()
            .expect("timeline")
            .style_segments
            .push(StyleSegment {
                start: 2.0,
                end: 5.0,
                overrides: StyleOverrides {
                    camera_only_padding: Some(10.0),
                    ..Default::default()
                },
                ..Default::default()
            });
        let padded_camera = at(&project, 180).camera_only.expect("padded camera");
        assert!(padded_camera.rounding_px > 0.0);
        assert!(padded_camera.shadow > 0.0);
        for (setting, mode) in [
            (
                cap_project::BackgroundBlurMode::Light,
                cap_camera_effects::BlurMode::Light,
            ),
            (
                cap_project::BackgroundBlurMode::Heavy,
                cap_camera_effects::BlurMode::Heavy,
            ),
        ] {
            project.camera.background_blur.mode = setting;
            assert_eq!(
                at(&project, 180).camera_background_effect_mode(),
                Some(mode)
            );
        }
    }

    #[tokio::test]
    async fn timed_styles_and_images_share_preview_and_export_canvas() {
        let instance = create_wgpu_instance_sync();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .expect("graphics adapter");
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("graphics device");
        let mut recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "style-image-test",
            "display": { "path": "display.mp4", "fps": 60 },
            "camera": null, "audio": null, "cursor": null
        }))
        .expect("metadata");
        let directory = std::env::temp_dir().join(format!(
            "cap-style-image-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(directory.join("content/images")).expect("image directory");
        let image_path = directory.join("content/images/overlay.png");
        image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255]))
            .save(&image_path)
            .expect("image asset");
        recording_meta.project_path = directory.clone();
        let constants = RenderVideoConstants {
            adapter_name: adapter.get_info().name,
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options: RenderOptions {
                screen_size: XY::new(160, 90),
                camera_size: Some(XY::new(80, 60)),
                preserve_screen_alpha: false,
            },
            meta: recording_meta
                .studio_meta()
                .expect("studio metadata")
                .clone(),
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            background_textures: Arc::new(BackgroundTextureCache::default()),
            is_software_adapter: false,
        };
        let mut project = ProjectConfiguration::default();
        project.background.shadow = 0.0;
        project.background.source = BackgroundSource::Color {
            value: [0, 0, 255],
            alpha: 255,
        };
        let mut background = project.background.clone();
        background.source = BackgroundSource::Color {
            value: [255, 0, 0],
            alpha: 255,
        };
        background.crop = Some(Crop {
            position: XY::new(40, 0),
            size: XY::new(80, 90),
        });
        background.padding = 10.0;
        let mut timeline: cap_project::TimelineConfiguration =
            serde_json::from_value(serde_json::json!({ "segments": [], "zoomSegments": [] }))
                .expect("timeline");
        timeline.style_segments.push(StyleSegment {
            start: 0.7,
            end: 1.4,
            overrides: StyleOverrides {
                background: Some(background),
                camera_only_padding: Some(10.0),
                ..Default::default()
            },
            ..Default::default()
        });
        timeline.scene_segments.push(cap_project::SceneSegment {
            start: 0.7,
            end: 1.4,
            mode: SceneMode::CameraOnly,
            split_layout: None,
            transition_in: 0.0,
            transition_out: 0.0,
        });
        timeline.image_segments.push(ImageSegment {
            start: 0.7,
            end: 1.4,
            path: "content/images/overlay.png".to_string(),
            center: XY::new(0.25, 0.5),
            size: XY::new(0.2, 0.4),
            ..Default::default()
        });
        project.timeline = Some(timeline);
        let cursor = CursorEvents::default();
        let frames = DecodedSegmentFrames {
            screen_size: XY::new(160, 90),
            screen_frame: Some(DecodedFrame::new(
                [0, 0, 255, 255].repeat(160 * 90),
                160,
                90,
            )),
            camera_frame: Some(DecodedFrame::new(vec![255; 80 * 60 * 4], 80, 60)),
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: true,
            display_placeholder: false,
        };
        let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 3.0, XY::new(160, 90));
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut renderer = FrameRenderer::new(&constants);
        let shared_project = Arc::new(project.clone());
        let mut previous_styled = None;
        for frame_number in [41, 42, 60, 83, 84] {
            let uniforms = ProjectUniforms::new(
                &constants,
                &shared_project,
                frame_number,
                60,
                XY::new(160, 90),
                &cursor,
                &frames,
                3.0,
                &zoom,
            );
            assert_eq!(uniforms.output_size, (160, 90));
            let active = (42..84).contains(&frame_number);
            if active {
                if let Some(previous) = &previous_styled {
                    assert!(Arc::ptr_eq(previous, &uniforms.project));
                }
                previous_styled = Some(Arc::clone(&uniforms.project));
                assert!(uniforms.display.target_size[0] < uniforms.display.target_size[1]);
                let camera = uniforms.camera_only.expect("camera-only layout");
                assert_eq!(camera.target_bounds, [9.0, 9.0, 151.0, 81.0]);
            }
            let preview = renderer
                .render_immediate(frames.clone(), uniforms.clone(), &cursor, true, &mut layers)
                .await
                .expect("preview frame");
            let pixel = |frame: &RenderedFrame, x: usize, y: usize| {
                let offset = y * frame.padded_bytes_per_row as usize + x * 4;
                <[u8; 4]>::try_from(&frame.data[offset..offset + 4]).expect("pixel")
            };
            assert_eq!(
                pixel(&preview, 2, 2),
                if active {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            );
            assert_eq!(
                pixel(&preview, 40, 45),
                if active {
                    [0, 255, 0, 255]
                } else {
                    [0, 0, 255, 255]
                }
            );
            let export = match renderer
                .render(frames.clone(), uniforms, &cursor, true, &mut layers)
                .await
                .expect("export render")
            {
                Some(frame) => frame,
                None => renderer
                    .flush_pipeline()
                    .await
                    .expect("queued export")
                    .expect("export frame"),
            };
            assert_eq!(export.data, preview.data);
        }
        let tail = DecodedSegmentFrames::timeline_tail(constants.options.screen_size);
        for (frame_number, styled) in [(41, false), (60, true), (41, false)] {
            let uniforms = ProjectUniforms::new(
                &constants,
                &shared_project,
                frame_number,
                60,
                XY::new(160, 90),
                &cursor,
                &tail,
                3.0,
                &zoom,
            );
            assert!(uniforms.timeline_tail);
            assert_eq!(uniforms.cursor_clip_visibility, 0.0);
            assert!(uniforms.camera.is_none() && uniforms.camera_only.is_none());
            let preview = renderer
                .render_immediate(tail.clone(), uniforms.clone(), &cursor, true, &mut layers)
                .await
                .expect("tail preview");
            let cursor_only = renderer
                .render_immediate(tail.clone(), uniforms.clone(), &cursor, false, &mut layers)
                .await
                .expect("cursor-only tail");
            for row in cursor_only
                .data
                .chunks_exact(cursor_only.padded_bytes_per_row as usize)
            {
                assert!(
                    row[..cursor_only.width as usize * 4]
                        .iter()
                        .all(|byte| *byte == 0)
                );
            }
            let export = renderer
                .render_immediate(
                    tail.clone(),
                    uniforms.with_quality(RenderQuality::Export),
                    &cursor,
                    true,
                    &mut layers,
                )
                .await
                .expect("tail export");
            assert_eq!(preview.data, export.data);
            let row = &preview.data[45 * preview.padded_bytes_per_row as usize..];
            assert_eq!(
                &row[40 * 4..41 * 4],
                if styled {
                    &[0, 255, 0, 255]
                } else {
                    &[0, 0, 0, 255]
                }
            );
            assert_eq!(
                &row[80 * 4..81 * 4],
                if styled {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 0, 255]
                }
            );
        }
        assert_eq!(project.background.padding, 0.0);
        assert!(project.background.crop.is_none());
        let timeline = project.timeline.as_mut().expect("timeline");
        timeline.style_segments[0]
            .overrides
            .background
            .as_mut()
            .expect("style background")
            .shadow = 50.0;
        timeline.text_segments.push(
            serde_json::from_value(serde_json::json!({
                "start": 0.0,
                "end": 3.0,
                "layout": "fullscreen"
            }))
            .expect("fullscreen title"),
        );
        let uniforms = ProjectUniforms::new(
            &constants,
            &Arc::new(project.clone()),
            60,
            60,
            XY::new(160, 90),
            &cursor,
            &frames,
            3.0,
            &zoom,
        );
        let camera = uniforms.camera_only.expect("camera during title takeover");
        assert_eq!(camera.opacity, 0.0);
        assert_eq!(camera.shadow, 0.0);
        assert_eq!(camera.shadow_opacity, 0.0);

        // A clip that hides the cursor reaches the layers as a 0..1 multiplier
        // on the uniforms: full on the first clip, zero deep inside the hidden
        // one, ramping in between.
        let timeline = project.timeline.as_mut().expect("timeline");
        timeline.text_segments.clear();
        timeline.segments = serde_json::from_value(serde_json::json!([
            { "recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 1.5 },
            { "recordingSegment": 0, "timescale": 1.0, "start": 1.5, "end": 3.0, "hideCursor": true }
        ]))
        .expect("clip segments");
        let visibility_at = |frame_number: u32| {
            ProjectUniforms::new(
                &constants,
                &Arc::new(project.clone()),
                frame_number,
                60,
                XY::new(160, 90),
                &cursor,
                &frames,
                3.0,
                &zoom,
            )
            .cursor_clip_visibility
        };
        assert_eq!(visibility_at(30), 1.0);
        assert_eq!(visibility_at(89), 1.0);
        let ramp = visibility_at(96);
        assert!(ramp > 0.0 && ramp < 1.0, "{ramp}");
        assert_eq!(visibility_at(150), 0.0);
        std::fs::remove_dir_all(directory).expect("remove test assets");
    }
}

/// The next-index check (`decoder::request_next_frame`) as a decoder handle
/// and an export see it: samples captured 0.75 of a frame after each grid
/// line, read 0.98 of a frame into each cell.
#[cfg(test)]
mod next_index_tests {
    use super::*;
    use std::{collections::BTreeSet, time::Duration};

    const FPS: u32 = 60;

    fn sample_secs(index: u32) -> f64 {
        (f64::from(index) - 0.25) / f64::from(FPS)
    }

    /// Answers each request with the sample filed under its grid index
    /// (identified by its first byte), presented at `sample_secs`, and never
    /// answers the indices in `stalled`. Polls on the paused clock so only an
    /// unanswered request lets time run out.
    fn decoder(stalled: &[u32]) -> RecordingSegmentDecoders {
        let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
        let stalled: BTreeSet<u32> = stalled.iter().copied().collect();
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                match receiver.try_recv() {
                    Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) => {
                        let index = decoder::request_frame(time, FPS);
                        if stalled.contains(&index) {
                            held.push(reply);
                            continue;
                        }
                        let _ = reply.send(
                            DecodedFrame::new(vec![index as u8; 16 * 16 * 4], 16, 16)
                                .with_presentation_secs(sample_secs(index)),
                        );
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            }
        });
        RecordingSegmentDecoders {
            screen: AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(FPS),
            display_placeholder: false,
            camera: None,
            source_video: None,
            segment_offset: 0.0,
            transition_readers: None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_camera_is_absent_before_its_first_sample_and_after_a_cut_back() {
        let mut decoders = decoder(&[]);
        decoders.camera = Some(decoder(&[]).screen);
        let offsets = ClipOffsets {
            camera: -0.5,
            ..Default::default()
        };
        for (time, end, active) in [
            (0.0, 0.25, false),
            (0.5, 1.0, true),
            (0.75, 2.0, true),
            (0.0, 1.0, false),
        ] {
            for fetch in [
                FrameFetch::Playback,
                FrameFetch::Still,
                FrameFetch::Offline(OfflineFetch::Export { initial: true, end }),
                FrameFetch::Offline(OfflineFetch::ExactPreview { initial: true, end }),
            ] {
                let frames = decoders
                    .fetch_frames(time, true, true, offsets, fetch)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(frames.screen_frame.is_some());
                assert_eq!(frames.segment_has_camera, active);
                assert_eq!(frames.camera_frame.is_some(), active);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn exact_frames_retry_unmarked_drops_and_only_return_the_requested_sample() {
        for camera in [false, true] {
            for misses in [1, DECODE_MAX_RETRIES_INITIAL] {
                let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
                let reader = AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(FPS);
                let mut decoders = decoder(&[]);
                if camera {
                    decoders.camera = Some(reader);
                } else {
                    decoders.screen = reader;
                }
                let worker = tokio::spawn(async move {
                    let mut requests = Vec::new();
                    loop {
                        match receiver.try_recv() {
                            Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) => {
                                let index = decoder::request_frame(time, FPS);
                                requests.push(index);
                                if requests.len() > misses as usize {
                                    let _ = reply.send(
                                        DecodedFrame::new(vec![index as u8; 16 * 16 * 4], 16, 16)
                                            .with_presentation_secs(f64::from(time)),
                                    );
                                }
                            }
                            Err(std::sync::mpsc::TryRecvError::Empty) => {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => return requests,
                        }
                    }
                });
                let frames = decode_segment_frames_with_retry(
                    &decoders,
                    0.5,
                    camera,
                    true,
                    ClipOffsets::default(),
                    30,
                    OfflineFetch::ExactPreview {
                        initial: true,
                        end: 1.0,
                    },
                    FPS,
                )
                .await
                .unwrap()
                .unwrap();
                drop(decoders);
                let requests = worker.await.unwrap();
                if misses == 1 {
                    assert_eq!(requests, [30, 30]);
                } else {
                    assert_eq!(requests, [30, 30, 30, 30, 30, 29, 30]);
                }
                assert_eq!(shown(&frames), 30);
                if camera {
                    assert_eq!(frames.camera_frame.unwrap().data()[0], 30);
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_undecodable_frame_fails_the_export() {
        let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
        tokio::spawn(async move {
            loop {
                match receiver.try_recv() {
                    Ok(decoder::VideoDecoderMessage::GetFrame(_, request, reply)) => {
                        if let Some(exact) = request.exact {
                            exact.fail();
                        }
                        drop(reply);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                }
            }
        });
        let decoders = RecordingSegmentDecoders {
            screen: AsyncVideoDecoderHandle::for_test(sender, 16, 16).with_test_fps(FPS),
            camera: None,
            display_placeholder: false,
            source_video: None,
            segment_offset: 0.0,
            transition_readers: None,
        };
        let result = decode_segment_frames_with_retry(
            &decoders,
            10.0 / f64::from(FPS),
            false,
            true,
            Default::default(),
            10,
            OfflineFetch::Export {
                initial: false,
                end: f64::INFINITY,
            },
            FPS,
        )
        .await;
        assert!(
            matches!(
                result,
                Err(RenderingError::FrameUndecodable { frame_number: 10 })
            ),
            "{:?}",
            result.map(|frames| frames.map(|frames| shown(&frames)))
        );
    }

    fn shown(frames: &DecodedSegmentFrames) -> u8 {
        frames.screen_frame.as_ref().expect("screen frame").data()[0]
    }

    /// 0.98 of a frame into the cell before grid index 11.
    const OFF_GRID: f32 = 10.98 / FPS as f32;

    #[tokio::test(start_paused = true)]
    async fn a_sample_captured_before_the_request_is_shown() {
        let decoders = decoder(&[]);
        let offsets = cap_project::ClipOffsets::default();
        let frames = decoders
            .get_offline_frames(
                OFF_GRID,
                false,
                true,
                offsets,
                OfflineFetch::Export {
                    initial: false,
                    end: f64::INFINITY,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            shown(&frames),
            11,
            "sample 11 is captured at 10.75, before 10.98"
        );
        let frames = decoders
            .get_offline_frames(
                10.0 / FPS as f32,
                false,
                true,
                offsets,
                OfflineFetch::Export {
                    initial: false,
                    end: f64::INFINITY,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(shown(&frames), 10);
    }

    #[tokio::test(start_paused = true)]
    async fn a_sample_captured_after_the_request_is_not_shown() {
        let decoders = decoder(&[]);
        let frames = decoders
            .get_offline_frames(
                10.6 / FPS as f32,
                false,
                true,
                Default::default(),
                OfflineFetch::Export {
                    initial: false,
                    end: f64::INFINITY,
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            shown(&frames),
            10,
            "sample 11 is captured at 10.75, after 10.6"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_next_index_fails_the_export_like_a_stalled_grid_index() {
        for (stalled, time) in [(11, OFF_GRID), (10, OFF_GRID), (10, 10.0 / FPS as f32)] {
            let decoders = decoder(&[stalled]);
            let result = decode_segment_frames_with_retry(
                &decoders,
                f64::from(time),
                false,
                true,
                Default::default(),
                10,
                OfflineFetch::Export {
                    initial: false,
                    end: f64::INFINITY,
                },
                FPS,
            )
            .await;
            match result {
                Err(RenderingError::FrameDecodeStalled {
                    frame_number,
                    waited_secs,
                }) => {
                    assert_eq!(frame_number, 10);
                    assert!(waited_secs >= decoder::EXPORT_STALL_LIMIT.as_secs());
                }
                other => panic!(
                    "stalled index {stalled} at {time}: {:?}",
                    other.map(|frames| frames.map(|frames| shown(&frames)))
                ),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn playback_shows_the_grid_sample_when_the_next_index_misses_its_deadline() {
        let decoders = decoder(&[11]);
        let started = tokio::time::Instant::now();
        let frames = decoders
            .get_frames(OFF_GRID, false, true, Default::default())
            .await
            .unwrap();
        assert_eq!(shown(&frames), 10);
        // The lookahead waits a quarter second, not the frame deadline.
        assert!(started.elapsed() < Duration::from_millis(500));
    }
}

/// Offline export under load: a decode or GPU readback that misses its
/// playback deadline must not change which frames are written or their order.
#[cfg(test)]
mod export_order_tests {
    use super::*;
    use std::time::Duration;

    const FPS: u32 = 60;
    const SIZE: u32 = 16;
    const FRAMES: u32 = 12;
    const SLOW_DECODE_FRAME: u32 = 6;
    const SLOW_READBACK_FRAME: u32 = 5;

    /// One export at a time: each builds its own device and pipelines, which
    /// is heavy on software rasterizers shared with the crate's other GPU
    /// tests.
    static EXPORTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// `software_path` renders through the software adapter path (RGBA
    /// readback, CPU NV12) that Windows WARP and Linux lavapipe use. `None`
    /// without an adapter, or when `software_path` would repeat the run a
    /// software adapter already did.
    async fn constants(software_path: bool) -> Option<RenderVideoConstants> {
        let instance = create_wgpu_instance_sync();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .ok()?;
        let is_software_adapter = adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        if software_path && is_software_adapter {
            return None;
        }
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("graphics device");
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "export-order",
            "display": { "path": "display.mp4", "fps": FPS },
            "camera": null,
            "audio": null,
            "cursor": null
        }))
        .expect("recording metadata");
        Some(RenderVideoConstants {
            adapter_name: adapter.get_info().name,
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options: RenderOptions {
                screen_size: XY::new(SIZE, SIZE),
                camera_size: None,
                preserve_screen_alpha: false,
            },
            meta: recording_meta
                .studio_meta()
                .expect("studio metadata")
                .clone(),
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            background_textures: Arc::new(BackgroundTextureCache::default()),
            is_software_adapter: is_software_adapter || software_path,
        })
    }

    /// Answers every request with that source frame. Requests for
    /// `slow_frame` are answered only after `delay`, like a decoder on a
    /// starved machine.
    fn scripted_decoder(
        slow_frame: Option<(u32, Duration)>,
        missing: Option<u32>,
    ) -> AsyncVideoDecoderHandle {
        let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
        std::thread::spawn(move || {
            while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) = receiver.recv() {
                let frame = (time * FPS as f32).round() as u32;
                if missing == Some(frame) {
                    continue;
                }
                if let Some((slow, delay)) = slow_frame
                    && slow == frame
                {
                    std::thread::sleep(delay);
                }
                let level = (frame * 5 % 256) as u8;
                let _ = reply.send(
                    DecodedFrame::new(vec![level; (SIZE * SIZE * 4) as usize], SIZE, SIZE)
                        .with_presentation_secs(f64::from(time)),
                );
            }
        });
        AsyncVideoDecoderHandle::for_test(sender, SIZE, SIZE)
    }

    /// Exports `FRAMES` frames and returns the encoder-side frame order.
    async fn export(
        constants: &RenderVideoConstants,
        screen: AsyncVideoDecoderHandle,
        rgba: bool,
        selection: FrameSelection,
        video_frames: u32,
    ) -> (Result<(), RenderingError>, Vec<u32>) {
        let mut project = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{
                        "recordingSegment": 0,
                        "timescale": 1.0,
                        "start": 0.0,
                        "end": video_frames as f64 / FPS as f64
                    }],
                    "zoomSegments": []
                }))
                .expect("timeline"),
            ),
            ..Default::default()
        };
        if video_frames < FRAMES {
            project
                .timeline
                .as_mut()
                .expect("timeline")
                .style_segments
                .push(cap_project::StyleSegment {
                    start: f64::from(video_frames) / f64::from(FPS),
                    end: f64::from(FRAMES) / f64::from(FPS),
                    ..Default::default()
                });
        }
        let segments = vec![RenderSegment {
            cursor: Arc::new(CursorEvents {
                clicks: vec![],
                moves: vec![],
            }),
            hover_changes: Arc::default(),
            keyboard: Arc::new(Default::default()),
            decoders: RecordingSegmentDecoders {
                screen,
                display_placeholder: false,
                camera: None,
                source_video: None,
                segment_offset: 0.0,
                transition_readers: None,
            },
            render_display: true,
        }];
        let recordings = ProjectRecordingsMeta { segments: vec![] };
        if rgba {
            let (sender, mut receiver) = mpsc::channel(8);
            let render = render_video_to_channel(
                constants,
                &project,
                sender,
                &constants.recording_meta,
                &constants.meta,
                segments,
                FPS,
                XY::new(SIZE, SIZE),
                &recordings,
                selection,
                false,
            );
            let collect = async {
                let mut order = Vec::new();
                while let Some((frame, _)) = receiver.recv().await {
                    order.push(frame.frame_number);
                }
                order
            };
            return tokio::join!(render, collect);
        }
        let (sender, mut receiver) = mpsc::channel(8);
        let render = render_video_to_channel_nv12(
            constants,
            &project,
            sender,
            &constants.recording_meta,
            &constants.meta,
            segments,
            FPS,
            XY::new(SIZE, SIZE),
            &recordings,
            None,
            None,
            None,
        );
        let collect = async {
            let mut order = Vec::new();
            while let Some((frame, _)) = receiver.recv().await {
                order.push(frame.frame_number);
            }
            order
        };
        tokio::join!(render, collect)
    }

    /// Runs an export on its own thread: the unoptimized export future needs
    /// more stack than a test thread has, and the readback delay seam is per
    /// thread.
    fn run_export(
        software_path: bool,
        slow_decode: Option<(u32, Duration)>,
        slow_readback: Option<(u32, Duration)>,
    ) -> Option<(Result<(), RenderingError>, Vec<u32>)> {
        run_export_case(
            software_path,
            slow_decode,
            slow_readback,
            None,
            false,
            FRAMES,
        )
    }

    fn run_export_case(
        software_path: bool,
        slow_decode: Option<(u32, Duration)>,
        slow_readback: Option<(u32, Duration)>,
        allocation_failure: Option<u32>,
        rgba: bool,
        video_frames: u32,
    ) -> Option<(Result<(), RenderingError>, Vec<u32>)> {
        let _one_export_at_a_time = EXPORTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let started = std::time::Instant::now();
        let result = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime")
                    .block_on(async move {
                        let Some(mut constants) = constants(software_path).await else {
                            eprintln!("No graphics adapter available for export order test");
                            return None;
                        };
                        if let Some((frame_number, delay)) = slow_readback {
                            frame_pipeline::readback_delay::inject(frame_number, delay);
                        }
                        if let Some(frame_number) = allocation_failure {
                            constants.is_software_adapter = true;
                            frame_pipeline::readback_allocation_failure::inject(frame_number);
                        }
                        Some(
                            export(
                                &constants,
                                scripted_decoder(slow_decode, None),
                                rgba,
                                FrameSelection::Export(None),
                                video_frames,
                            )
                            .await,
                        )
                    })
            })
            .expect("export thread")
            .join()
            .expect("export thread panicked");
        eprintln!(
            "export_order_tests: software_path={software_path} took {:?}",
            started.elapsed()
        );
        result
    }

    #[test]
    fn exact_frames_cannot_hold_a_previous_sample_or_drop_a_transition() {
        let windows = FrameWindows::new(vec![0..1, 600..601]);
        let export = FrameSelection::Export(Some(windows.clone()));
        let preview = FrameSelection::Exact(windows);
        assert_eq!(preview.windows(601), export.windows(601));
        preview.check_decode(0, true, true).unwrap();
        for (incoming, outgoing) in [(false, true), (true, false), (false, false)] {
            export.check_decode(600, incoming, outgoing).unwrap();
            assert!(matches!(
                preview.check_decode(600, incoming, outgoing),
                Err(RenderingError::FrameUndecodable { frame_number: 600 })
            ));
        }
    }

    #[test]
    fn exact_frames_reject_a_missing_later_sample_in_the_render_loop() {
        let _guard = EXPORTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(async {
                        let Some(constants) = constants(false).await else {
                            eprintln!("No graphics adapter available for the sparse frame test");
                            return;
                        };
                        let windows = FrameWindows::new(vec![0..3, 10..11]);
                        let (result, order) = export(
                            &constants,
                            scripted_decoder(None, Some(10)),
                            true,
                            FrameSelection::Export(Some(windows.clone())),
                            FRAMES,
                        )
                        .await;
                        result.unwrap();
                        assert_eq!(order, [0, 1, 2, 10]);
                        let (result, order) = export(
                            &constants,
                            scripted_decoder(None, Some(10)),
                            true,
                            FrameSelection::Exact(windows),
                            FRAMES,
                        )
                        .await;
                        assert!(
                            matches!(
                                result,
                                Err(RenderingError::FrameUndecodable { frame_number: 10 })
                            ),
                            "{result:?}"
                        );
                        assert!(!order.contains(&10));
                        assert_eq!(order.first(), Some(&0));
                    });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn rgba_and_nv12_export_every_frame_after_the_video_ends() {
        for rgba in [true, false] {
            let Some((result, order)) = run_export_case(false, None, None, None, rgba, FRAMES / 2)
            else {
                return;
            };
            result.expect("tail renders without a source frame");
            assert_eq!(order, (0..FRAMES).collect::<Vec<_>>(), "rgba={rgba}");
        }
    }

    #[test]
    fn readback_allocation_failure_stops_export_without_retry_or_substitution() {
        for rgba in [true, false] {
            for failed_frame in [0, 5, FRAMES - 1] {
                let Some((result, order)) =
                    run_export_case(false, None, None, Some(failed_frame), rgba, FRAMES)
                else {
                    return;
                };
                assert!(
                    matches!(
                        result,
                        Err(RenderingError::ReadbackAllocationFailed { frame_number })
                            if frame_number == failed_frame
                    ),
                    "rgba={rgba}, failed_frame={failed_frame}: {result:?}"
                );
                assert_eq!(
                    order,
                    (0..failed_frame).collect::<Vec<_>>(),
                    "rgba={rgba}, failed_frame={failed_frame}"
                );
            }
        }
    }

    #[test]
    fn slow_decode_keeps_every_frame_in_order() {
        let decode_deadline = Duration::from_secs(2);
        for software_path in [false, true] {
            let Some((result, order)) = run_export(
                software_path,
                Some((
                    SLOW_DECODE_FRAME,
                    decode_deadline + Duration::from_millis(250),
                )),
                None,
            ) else {
                return;
            };

            result.expect("a slow decode is waited for, not substituted");
            assert_eq!(
                order,
                (0..FRAMES).collect::<Vec<_>>(),
                "software path: {software_path}"
            );
        }
    }

    #[test]
    fn slow_readback_keeps_every_frame_in_order() {
        for software_path in [false, true] {
            let Some((result, order)) = run_export(
                software_path,
                None,
                Some((SLOW_READBACK_FRAME, Duration::from_secs(61))),
            ) else {
                return;
            };

            result.expect("a slow readback is waited for, not dropped");
            assert_eq!(
                order,
                (0..FRAMES).collect::<Vec<_>>(),
                "software path: {software_path}"
            );
        }
    }

    #[test]
    fn stalled_readback_stops_the_export_instead_of_dropping_the_frame() {
        for software_path in [false, true] {
            let Some((result, order)) = run_export(
                software_path,
                None,
                Some((SLOW_READBACK_FRAME, Duration::from_secs(3600))),
            ) else {
                return;
            };

            assert!(
                matches!(
                    result,
                    Err(RenderingError::ExportFrameLost {
                        frame_number: SLOW_READBACK_FRAME
                    })
                ),
                "software path: {software_path}: {result:?}"
            );
            assert_eq!(
                order,
                (0..SLOW_READBACK_FRAME).collect::<Vec<_>>(),
                "software path: {software_path}"
            );
        }
    }

    #[test]
    fn in_flight_frame_preserves_readback_allocation_failure() {
        let mut in_flight = InFlightFrame::default();
        in_flight.rendered(5, None).unwrap();
        assert!(matches!(
            in_flight.drain::<RenderedFrame>(Some(Err(RenderingError::ReadbackAllocationFailed {
                frame_number: 5,
            }))),
            Err(RenderingError::ReadbackAllocationFailed { frame_number: 5 })
        ));
    }

    #[test]
    fn in_flight_frame_must_come_out_next() {
        let mut in_flight = InFlightFrame::default();
        in_flight.rendered(0, None).unwrap();
        in_flight.rendered(1, Some(0)).unwrap();
        assert!(matches!(
            in_flight.rendered(2, None),
            Err(RenderingError::ExportFrameLost { frame_number: 1 })
        ));

        let mut in_flight = InFlightFrame::default();
        in_flight.rendered(5, None).unwrap();
        assert!(matches!(
            in_flight.rendered(6, Some(4)),
            Err(RenderingError::ExportFrameLost { frame_number: 5 })
        ));
    }
}

#[cfg(test)]
mod nv12_flush_tests {
    use super::*;

    async fn nv12_test_constants(is_software_adapter: bool) -> Option<RenderVideoConstants> {
        let instance = create_wgpu_instance_sync();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions::default())
            .await
            .ok()?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor::default())
            .await
            .expect("graphics device");
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "nv12-flush",
            "display": { "path": "display.mp4", "fps": 60 },
            "camera": null,
            "audio": null,
            "cursor": null
        }))
        .expect("recording metadata");
        Some(RenderVideoConstants {
            adapter_name: adapter.get_info().name,
            _instance: instance,
            _adapter: adapter,
            device,
            queue,
            options: RenderOptions {
                screen_size: XY::new(4, 4),
                camera_size: None,
                preserve_screen_alpha: false,
            },
            meta: recording_meta
                .studio_meta()
                .expect("studio metadata")
                .clone(),
            recording_meta,
            frozen_recorded_cursors: None,
            project_styles: ProjectStyleCache::default(),
            overlay_cache: OverlayCaches::default(),
            camera_picture: Default::default(),
            audio_levels: Default::default(),
            background_textures: Arc::new(BackgroundTextureCache::default()),
            is_software_adapter,
        })
    }

    #[tokio::test]
    async fn nv12_frames_keep_their_contents_while_the_next_frame_renders() {
        let Some(constants) = nv12_test_constants(false).await else {
            eprintln!("No graphics adapter available for NV12 overlap regression test");
            return;
        };
        let project = ProjectConfiguration::default();
        let cursor = CursorEvents {
            clicks: vec![],
            moves: vec![],
        };
        let frames = DecodedSegmentFrames {
            screen_size: XY::new(4, 4),
            screen_frame: None,
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 1.0, XY::new(4, 4));
        let mut renderer = FrameRenderer::new(&constants);
        let mut session = RenderSession::new(&constants.device, 4, 4);
        let mut converter = frame_pipeline::RgbaToNv12Converter::new(&constants.device);
        let mut received = Vec::new();

        for frame_number in 0..5u32 {
            let uniforms = ProjectUniforms::new(
                &constants,
                &Arc::new(project.clone()),
                frame_number,
                60,
                XY::new(4, 4),
                &cursor,
                &frames,
                1.0,
                &zoom,
            );
            let mut encoder = constants
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            let target = if session.current_is_left {
                &session.textures.0
            } else {
                &session.textures.1
            };
            let level = f64::from(40 + 40 * frame_number) / 255.0;
            let view = target.create_view(&Default::default());
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("NV12 overlap test frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: level,
                            g: level,
                            b: level,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            }));
            if let Some(frame) = frame_pipeline::finish_encoder_nv12_pooled(
                &mut session,
                &mut converter,
                &constants.device,
                &constants.queue,
                &uniforms,
                encoder,
                Some(&mut renderer.nv12_buffer_pool),
            )
            .await
            .expect("NV12 readback submission")
            {
                received.push(frame);
            }
        }
        renderer.session = Some(session);
        renderer.nv12_converter = Some(converter);
        received.push(
            renderer
                .flush_pipeline_nv12()
                .await
                .expect("last frame remains pending")
                .expect("last frame readback completes"),
        );

        assert_eq!(
            received
                .iter()
                .map(|frame| frame.frame_number)
                .collect::<Vec<_>>(),
            [0, 1, 2, 3, 4]
        );
        let lumas = received
            .iter()
            .map(|frame| {
                let data: &[u8] = frame.data.as_ref();
                let stride = frame.y_stride as usize;
                let luma = (0..frame.height as usize)
                    .flat_map(|row| &data[row * stride..row * stride + frame.width as usize])
                    .copied()
                    .collect::<Vec<_>>();
                assert!(
                    luma.iter().all(|value| *value == luma[0]),
                    "frame {} mixes contents: {luma:?}",
                    frame.frame_number
                );
                luma[0]
            })
            .collect::<Vec<_>>();
        assert!(
            lumas.windows(2).all(|pair| pair[0] < pair[1]),
            "each frame keeps its own contents: {lumas:?}"
        );
    }

    #[tokio::test]
    async fn nv12_flush_drains_the_active_readback_pipeline() {
        for software in [true, false] {
            let Some(constants) = nv12_test_constants(software).await else {
                eprintln!("No graphics adapter available for NV12 flush regression test");
                return;
            };
            let mut project = ProjectConfiguration::default();
            project.background.padding = 0.0;
            let cursor = CursorEvents {
                clicks: vec![],
                moves: vec![],
            };
            let frames = DecodedSegmentFrames {
                screen_size: XY::new(4, 4),
                screen_frame: None,
                camera_frame: None,
                segment_time: 0.0,
                recording_time: 0.0,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 1.0, XY::new(4, 4));
            let uniforms = ProjectUniforms::new(
                &constants,
                &Arc::new(project.clone()),
                7,
                60,
                XY::new(4, 4),
                &cursor,
                &frames,
                1.0,
                &zoom,
            );
            let mut renderer = FrameRenderer::new(&constants);
            assert!(renderer.flush_pipeline_nv12().await.is_none());
            let mut session = RenderSession::new(&constants.device, 4, 4);
            let encoder = constants
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());

            if software {
                assert!(
                    frame_pipeline::finish_encoder(
                        &mut session,
                        &constants.device,
                        &constants.queue,
                        &uniforms,
                        encoder,
                    )
                    .await
                    .expect("RGBA readback submission")
                    .is_none()
                );
            } else {
                let mut converter = frame_pipeline::RgbaToNv12Converter::new(&constants.device);
                assert!(
                    frame_pipeline::finish_encoder_nv12_pooled(
                        &mut session,
                        &mut converter,
                        &constants.device,
                        &constants.queue,
                        &uniforms,
                        encoder,
                        Some(&mut renderer.nv12_buffer_pool),
                    )
                    .await
                    .expect("NV12 readback submission")
                    .is_none()
                );
                renderer.nv12_converter = Some(converter);
            }
            renderer.session = Some(session);

            let frame = renderer
                .flush_pipeline_nv12()
                .await
                .expect("final frame remains pending")
                .expect("final frame readback completes");
            assert_eq!((frame.width, frame.height), (4, 4));
            assert_eq!(frame.frame_number, 7);
            assert_eq!(frame.target_time_ns, 116_666_666);
            assert!(frame.data.len() >= 24);
            assert!(renderer.flush_pipeline_nv12().await.is_none());
        }
    }
}

struct BaseFrameCache {
    key: Option<frame_spans::Fingerprint>,
    width: u32,
    height: u32,
    screen_frame: Option<DecodedFrame>,
    camera_frame: Option<DecodedFrame>,
    texture: wgpu::Texture,
}

#[derive(Clone, Copy)]
enum BaseFramePlan {
    Disabled,
    Full { key: frame_spans::Fingerprint },
    Reuse,
}

pub(crate) enum SpanRenderOutcome<T> {
    Frame(Option<T>),
    Skipped,
}

pub struct FrameRenderer<'a> {
    constants: &'a RenderVideoConstants,
    readiness_first_render: bool,
    session: Option<RenderSession>,
    nv12_converter: Option<frame_pipeline::RgbaToNv12Converter>,
    #[cfg(target_os = "macos")]
    nv12_surface_output: bool,
    #[cfg(target_os = "macos")]
    bgra_surface_converter: Option<RgbaToBgraSurfaceConverter>,
    nv12_buffer_pool: NV12BufferPool,
    transition_compositor: Option<TransitionCompositor>,
    base_cache: Option<BaseFrameCache>,
    last_overlay_state: Option<frame_spans::Fingerprint>,
    base_reuse_enabled: bool,
    export_deadlines: bool,
    owned_frames: bool,
}

impl<'a> FrameRenderer<'a> {
    const MAX_RENDER_RETRIES: u32 = 3;

    pub fn new(constants: &'a RenderVideoConstants) -> Self {
        Self {
            constants,
            readiness_first_render: true,
            session: None,
            nv12_converter: None,
            #[cfg(target_os = "macos")]
            nv12_surface_output: false,
            #[cfg(target_os = "macos")]
            bgra_surface_converter: None,
            nv12_buffer_pool: NV12BufferPool::new(6),
            transition_compositor: None,
            base_cache: None,
            last_overlay_state: None,
            base_reuse_enabled: frame_spans::enabled(),
            export_deadlines: false,
            owned_frames: false,
        }
    }

    fn plan_base_frame(
        &mut self,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        render_display: bool,
    ) -> BaseFramePlan {
        if !self.base_reuse_enabled || !uniforms.base_reuse_eligible(segment_frames, render_display)
        {
            self.base_cache = None;
            return BaseFramePlan::Disabled;
        }
        let width = uniforms.output_size.0;
        let height = uniforms.output_size.1;
        if width == 0 || height == 0 {
            self.base_cache = None;
            return BaseFramePlan::Disabled;
        }
        let key = uniforms.base_frame_fingerprint(render_display);
        if let Some(cache) = &self.base_cache
            && cache.key == Some(key)
            && cache.width == width
            && cache.height == height
            && frame_spans::decoded_frames_equal(&cache.screen_frame, &segment_frames.screen_frame)
            && frame_spans::decoded_frames_equal(&cache.camera_frame, &segment_frames.camera_frame)
        {
            return BaseFramePlan::Reuse;
        }
        let needs_new_texture = self
            .base_cache
            .as_ref()
            .is_none_or(|cache| cache.width != width || cache.height != height);
        if needs_new_texture {
            let texture = self
                .constants
                .device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some("Cached Base Frame Texture"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::COPY_SRC
                        | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
            self.base_cache = Some(BaseFrameCache {
                key: None,
                width,
                height,
                screen_frame: None,
                camera_frame: None,
                texture,
            });
        } else if let Some(cache) = &mut self.base_cache {
            cache.key = None;
        }
        BaseFramePlan::Full { key }
    }

    fn base_cache_texture(&self) -> Option<wgpu::Texture> {
        self.base_cache.as_ref().map(|cache| cache.texture.clone())
    }

    fn commit_base_cache(&mut self, plan: BaseFramePlan, segment_frames: &DecodedSegmentFrames) {
        if let BaseFramePlan::Full { key } = plan
            && let Some(cache) = &mut self.base_cache
        {
            cache.key = Some(key);
            cache.screen_frame = segment_frames.screen_frame.clone();
            cache.camera_frame = segment_frames.camera_frame.clone();
            frame_spans::note_base_texture_stored();
        }
    }

    fn invalidate_base_cache(&mut self) {
        self.base_cache = None;
        self.last_overlay_state = None;
    }

    /// Offline export: a slow GPU readback is waited for up to the export
    /// stall limit instead of failing at the playback deadline, because a
    /// failed readback costs the export a frame.
    pub(crate) fn use_export_deadlines(&mut self) {
        self.export_deadlines = true;
    }

    /// Frames are delivered with no other owner: the readback does not keep
    /// a clone for recycling, so the consumer can take the buffer by value
    /// instead of copying it out of a shared `Arc`.
    pub(crate) fn deliver_owned_frames(&mut self) {
        self.owned_frames = true;
    }

    /// NV12 frames come back as IOSurface-backed CVPixelBuffers instead of
    /// CPU readbacks, for zero-copy VideoToolbox encoding. Only meaningful on
    /// macOS with a hardware adapter; the converter falls back to readback
    /// output on its own if the surface machinery is unavailable.
    #[cfg(target_os = "macos")]
    pub fn enable_nv12_surface_output(&mut self) {
        if !self.constants.is_software_adapter {
            self.nv12_surface_output = true;
        }
    }

    fn new_nv12_converter(&self) -> frame_pipeline::RgbaToNv12Converter {
        let mut converter = self.new_nv12_output_converter();
        if self.export_deadlines {
            converter.use_export_deadlines();
        }
        converter
    }

    fn new_nv12_output_converter(&self) -> frame_pipeline::RgbaToNv12Converter {
        #[cfg(target_os = "macos")]
        {
            let mut converter = frame_pipeline::RgbaToNv12Converter::new(&self.constants.device);
            if self.nv12_surface_output {
                converter.enable_surface_output();
            }
            converter
        }
        #[cfg(target_os = "linux")]
        {
            let mut converter = frame_pipeline::RgbaToNv12Converter::new(&self.constants.device);
            if crate::linux_gpu::enabled() && !self.constants.is_software_adapter {
                converter.enable_external_output();
            }
            converter
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        frame_pipeline::RgbaToNv12Converter::new(&self.constants.device)
    }

    pub fn reset_session(&mut self) {
        self.session = None;
        self.invalidate_base_cache();
    }

    pub(crate) fn set_base_reuse_enabled(&mut self, enabled: bool) {
        self.base_reuse_enabled = enabled;
        if !enabled {
            self.invalidate_base_cache();
        }
    }

    pub fn disable_base_texture_reuse(&mut self) {
        self.set_base_reuse_enabled(false);
    }

    pub fn prepare_output_size(&mut self, width: u32, height: u32) {
        let session = self.session.get_or_insert_with(|| {
            RenderSession::new(&self.constants.device, width, height)
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
        });
        session.update_texture_size(&self.constants.device, width, height);
    }

    pub async fn render(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<Option<RenderedFrame>, RenderingError> {
        self.render_with_timings(segment_frames, uniforms, cursor, render_display, layers)
            .await
            .map(|(frame, _)| frame)
    }

    pub async fn render_with_timings(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<(Option<RenderedFrame>, FrameRenderStageTimings), RenderingError> {
        let (outcome, timings) = self
            .render_with_timings_inner(
                segment_frames,
                uniforms,
                cursor,
                render_display,
                layers,
                false,
            )
            .await?;
        match outcome {
            SpanRenderOutcome::Frame(frame) => Ok((frame, timings)),
            SpanRenderOutcome::Skipped => unreachable!("prepared span skip was not requested"),
        }
    }

    pub(crate) async fn render_span(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        allow_prepared_span_skip: bool,
    ) -> Result<SpanRenderOutcome<RenderedFrame>, RenderingError> {
        self.render_with_timings_inner(
            segment_frames,
            uniforms,
            cursor,
            render_display,
            layers,
            allow_prepared_span_skip,
        )
        .await
        .map(|(outcome, _)| outcome)
    }

    async fn render_with_timings_inner(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        allow_prepared_span_skip: bool,
    ) -> Result<(SpanRenderOutcome<RenderedFrame>, FrameRenderStageTimings), RenderingError> {
        let phase = std::mem::take(&mut self.readiness_first_render)
            .then(|| readiness::Phase::start("frame.rgba_first_render"));
        let mut last_error = None;

        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying frame render after GPU error"
                );
                self.reset_session();
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }

            let base_plan = self.plan_base_frame(&uniforms, &segment_frames, render_display);
            let base_texture = self.base_cache_texture();
            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    uniforms.output_size.0,
                    uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });

            session.update_texture_size(
                &self.constants.device,
                uniforms.output_size.0,
                uniforms.output_size.1,
            );

            let result = produce_frame_with_timings(
                self.constants,
                segment_frames.clone(),
                uniforms.clone(),
                cursor,
                render_display,
                layers,
                session,
                base_plan,
                base_texture.as_ref(),
                allow_prepared_span_skip && matches!(base_plan, BaseFramePlan::Reuse),
                self.last_overlay_state,
            )
            .await;
            match result {
                Ok((outcome, result_timings, overlay_state)) => {
                    if matches!(outcome, SpanRenderOutcome::Frame(_)) {
                        self.commit_base_cache(base_plan, &segment_frames);
                        self.last_overlay_state = Some(overlay_state);
                        frame_spans::note_frame_rendered();
                        if matches!(outcome, SpanRenderOutcome::Frame(Some(_))) {
                            frame_spans::note_frame_read_back();
                        }
                    }
                    if let Some(phase) = phase {
                        phase.finish("submitted");
                    }
                    return Ok((outcome, result_timings));
                }
                Err(RenderingError::BufferMapWaitingFailed) => {
                    tracing::warn!(
                        frame_number = uniforms.frame_number,
                        attempt = attempt + 1,
                        "GPU buffer mapping failed, will retry"
                    );
                    self.invalidate_base_cache();
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(RenderingError::BufferMapFailed(e)) => {
                    tracing::warn!(
                        frame_number = uniforms.frame_number,
                        attempt = attempt + 1,
                        error = %e,
                        "GPU buffer async error, will retry"
                    );
                    self.invalidate_base_cache();
                    last_error = Some(RenderingError::BufferMapFailed(e));
                }
                Err(e) => {
                    self.invalidate_base_cache();
                    return Err(e);
                }
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }

    pub async fn render_transition(
        &mut self,
        outgoing: TransitionRenderInput<'_>,
        incoming: TransitionRenderInput<'_>,
        kind: ClipTransitionType,
        progress: f32,
        layers: &mut RendererLayers,
    ) -> Result<Option<RenderedFrame>, RenderingError> {
        self.invalidate_base_cache();
        let mut last_error = None;

        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = incoming.uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying transition frame render after GPU error"
                );
                self.reset_session();
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }

            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    incoming.uniforms.output_size.0,
                    incoming.uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });
            session.update_texture_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );
            let compositor = self
                .transition_compositor
                .get_or_insert_with(|| TransitionCompositor::new(&self.constants.device));
            compositor.ensure_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );

            let encoder = match produce_transition_texture(
                self.constants,
                &outgoing,
                &incoming,
                (kind, progress),
                layers,
                session,
                compositor,
            )
            .await
            {
                Ok(encoder) => encoder,
                Err(error) => return Err(error),
            };

            match finish_encoder_timed(
                session,
                &self.constants.device,
                &self.constants.queue,
                &incoming.uniforms,
                encoder,
            )
            .await
            {
                Ok((frame, _)) => return Ok(frame),
                Err(RenderingError::BufferMapWaitingFailed) => {
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(RenderingError::BufferMapFailed(error)) => {
                    last_error = Some(RenderingError::BufferMapFailed(error));
                }
                Err(error) => return Err(error),
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }

    pub async fn render_transition_immediate(
        &mut self,
        outgoing: TransitionRenderInput<'_>,
        incoming: TransitionRenderInput<'_>,
        kind: ClipTransitionType,
        progress: f32,
        layers: &mut RendererLayers,
    ) -> Result<RenderedFrame, RenderingError> {
        if let Some(frame) = self
            .render_transition(outgoing, incoming, kind, progress, layers)
            .await?
        {
            return Ok(frame);
        }

        self.flush_pipeline()
            .await
            .unwrap_or(Err(RenderingError::BufferMapWaitingFailed))
    }

    pub async fn render_immediate(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<RenderedFrame, RenderingError> {
        self.render_immediate_with_timings(segment_frames, uniforms, cursor, render_display, layers)
            .await
            .map(|(frame, _)| frame)
    }

    pub async fn render_immediate_with_timings(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<(RenderedFrame, FrameRenderStageTimings), RenderingError> {
        let (frame, mut timings) = self
            .render_with_timings(segment_frames, uniforms, cursor, render_display, layers)
            .await?;

        if let Some(frame) = frame {
            return Ok((frame, timings));
        }

        let flush_start = Instant::now();
        let frame = self
            .flush_pipeline()
            .await
            .unwrap_or(Err(RenderingError::BufferMapWaitingFailed))?;
        timings.immediate_flush_duration = flush_start.elapsed();
        Ok((frame, timings))
    }

    pub async fn flush_pipeline(&mut self) -> Option<Result<RenderedFrame, RenderingError>> {
        if let Some(session) = &mut self.session {
            let result = flush_pending_readback(session, &self.constants.device).await;
            if matches!(result, Some(Ok(_))) {
                frame_spans::note_frame_read_back();
            }
            result
        } else {
            None
        }
    }

    pub async fn render_immediate_nv12(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<frame_pipeline::Nv12RenderedFrame, RenderingError> {
        if let Some(frame) = self
            .render_nv12(segment_frames, uniforms, cursor, render_display, layers)
            .await?
        {
            return Ok(frame);
        }
        self.flush_pipeline_nv12()
            .await
            .unwrap_or(Err(RenderingError::BufferMapWaitingFailed))
    }

    #[cfg(target_os = "macos")]
    pub async fn render_immediate_bgra_surface(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<SurfaceFrame, RenderingError> {
        self.invalidate_base_cache();
        let phase = std::mem::take(&mut self.readiness_first_render)
            .then(|| readiness::Phase::start("frame.bgra_first_render"));
        let mut last_error = None;
        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying BGRA surface frame render after GPU error"
                );
                self.reset_session();
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }
            if self.bgra_surface_converter.is_none() {
                self.bgra_surface_converter =
                    Some(RgbaToBgraSurfaceConverter::new(&self.constants.device)?);
            }
            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    uniforms.output_size.0,
                    uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });
            session.update_texture_size(
                &self.constants.device,
                uniforms.output_size.0,
                uniforms.output_size.1,
            );
            let mut encoder = self.constants.device.create_command_encoder(
                &(wgpu::CommandEncoderDescriptor {
                    label: Some("Render Encoder (NV12 Surface)"),
                }),
            );

            if let Err(error) = layers
                .prepare_with_encoder(
                    self.constants,
                    &uniforms,
                    &segment_frames,
                    cursor,
                    &mut encoder,
                    render_display,
                )
                .await
            {
                last_error = Some(error);
                continue;
            }
            layers.render(
                &self.constants.device,
                &self.constants.queue,
                &mut encoder,
                session,
                &uniforms,
                render_display,
            )?;
            let converter = self
                .bgra_surface_converter
                .as_mut()
                .expect("BGRA surface converter initialized");
            match finish_encoder_bgra_surface(
                session,
                converter,
                &self.constants.device,
                &self.constants.queue,
                &uniforms,
                encoder,
            )
            .await
            {
                Ok(frame) => {
                    if let Some(phase) = phase {
                        phase.finish("frame_ready");
                    }
                    return Ok(frame);
                }
                Err(RenderingError::BufferMapWaitingFailed) => {
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(error) => return Err(error),
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }

    pub async fn flush_pipeline_nv12(
        &mut self,
    ) -> Option<Result<frame_pipeline::Nv12RenderedFrame, RenderingError>> {
        if self.constants.is_software_adapter {
            let frame = self.flush_pipeline().await?;
            return Some(frame.map(|frame| self.convert_rgba_to_nv12(frame)));
        }

        let nv12_converter = self.nv12_converter.as_mut()?;
        let pending = nv12_converter.take_pending()?;
        let result = pending
            .wait_with_pool(&self.constants.device, Some(&mut self.nv12_buffer_pool))
            .await;
        if result.is_ok() {
            frame_spans::note_frame_read_back();
        }
        Some(result)
    }

    pub async fn render_nv12(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
    ) -> Result<Option<frame_pipeline::Nv12RenderedFrame>, RenderingError> {
        match self
            .render_nv12_span(
                segment_frames,
                uniforms,
                cursor,
                render_display,
                layers,
                false,
            )
            .await?
        {
            SpanRenderOutcome::Frame(frame) => Ok(frame),
            SpanRenderOutcome::Skipped => unreachable!("prepared span skip was not requested"),
        }
    }

    pub(crate) async fn render_nv12_span(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        allow_prepared_span_skip: bool,
    ) -> Result<SpanRenderOutcome<frame_pipeline::Nv12RenderedFrame>, RenderingError> {
        if self.constants.is_software_adapter {
            return self
                .render_nv12_software_path(
                    segment_frames,
                    uniforms,
                    cursor,
                    render_display,
                    layers,
                    allow_prepared_span_skip,
                )
                .await;
        }

        self.render_nv12_gpu_path(
            segment_frames,
            uniforms,
            cursor,
            render_display,
            layers,
            allow_prepared_span_skip,
        )
        .await
    }

    pub async fn render_transition_nv12(
        &mut self,
        outgoing: TransitionRenderInput<'_>,
        incoming: TransitionRenderInput<'_>,
        kind: ClipTransitionType,
        progress: f32,
        layers: &mut RendererLayers,
    ) -> Result<Option<frame_pipeline::Nv12RenderedFrame>, RenderingError> {
        self.invalidate_base_cache();
        if self.constants.is_software_adapter {
            let frame = self
                .render_transition(outgoing, incoming, kind, progress, layers)
                .await?;
            return Ok(frame.map(|frame| self.convert_rgba_to_nv12(frame)));
        }

        let mut last_error = None;
        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = incoming.uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying NV12 transition frame render after GPU error"
                );
                self.reset_session();
                self.nv12_converter = None;
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }

            if self.nv12_converter.is_none() {
                self.nv12_converter = Some(self.new_nv12_converter());
            }
            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    incoming.uniforms.output_size.0,
                    incoming.uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });
            session.update_texture_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );
            let compositor = self
                .transition_compositor
                .get_or_insert_with(|| TransitionCompositor::new(&self.constants.device));
            compositor.ensure_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );
            let encoder = produce_transition_texture(
                self.constants,
                &outgoing,
                &incoming,
                (kind, progress),
                layers,
                session,
                compositor,
            )
            .await?;
            let nv12_converter = self
                .nv12_converter
                .as_mut()
                .expect("nv12 converter initialized above");

            match finish_encoder_nv12_pooled(
                session,
                nv12_converter,
                &self.constants.device,
                &self.constants.queue,
                &incoming.uniforms,
                encoder,
                Some(&mut self.nv12_buffer_pool),
            )
            .await
            {
                Ok(frame) => return Ok(frame),
                Err(RenderingError::BufferMapWaitingFailed) => {
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(RenderingError::BufferMapFailed(error)) => {
                    last_error = Some(RenderingError::BufferMapFailed(error));
                }
                Err(error) => return Err(error),
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }

    #[cfg(target_os = "macos")]
    pub async fn render_transition_bgra_surface(
        &mut self,
        outgoing: TransitionRenderInput<'_>,
        incoming: TransitionRenderInput<'_>,
        kind: ClipTransitionType,
        progress: f32,
        layers: &mut RendererLayers,
    ) -> Result<SurfaceFrame, RenderingError> {
        self.invalidate_base_cache();
        let mut last_error = None;
        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = incoming.uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying BGRA surface transition frame after GPU error"
                );
                self.reset_session();
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }
            if self.bgra_surface_converter.is_none() {
                self.bgra_surface_converter =
                    Some(RgbaToBgraSurfaceConverter::new(&self.constants.device)?);
            }
            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    incoming.uniforms.output_size.0,
                    incoming.uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });
            session.update_texture_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );
            let compositor = self
                .transition_compositor
                .get_or_insert_with(|| TransitionCompositor::new(&self.constants.device));
            compositor.ensure_size(
                &self.constants.device,
                incoming.uniforms.output_size.0,
                incoming.uniforms.output_size.1,
            );
            let encoder = match produce_transition_texture(
                self.constants,
                &outgoing,
                &incoming,
                (kind, progress),
                layers,
                session,
                compositor,
            )
            .await
            {
                Ok(encoder) => encoder,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            let converter = self
                .bgra_surface_converter
                .as_mut()
                .expect("BGRA surface converter initialized");
            match finish_encoder_bgra_surface(
                session,
                converter,
                &self.constants.device,
                &self.constants.queue,
                &incoming.uniforms,
                encoder,
            )
            .await
            {
                Ok(frame) => return Ok(frame),
                Err(RenderingError::BufferMapWaitingFailed) => {
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(error) => return Err(error),
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }

    async fn render_nv12_software_path(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        allow_prepared_span_skip: bool,
    ) -> Result<SpanRenderOutcome<frame_pipeline::Nv12RenderedFrame>, RenderingError> {
        let rgba_frame = match self
            .render_span(
                segment_frames,
                uniforms,
                cursor,
                render_display,
                layers,
                allow_prepared_span_skip,
            )
            .await?
        {
            SpanRenderOutcome::Skipped => return Ok(SpanRenderOutcome::Skipped),
            SpanRenderOutcome::Frame(frame) => frame,
        };

        let Some(rgba_frame) = rgba_frame else {
            return Ok(SpanRenderOutcome::Frame(None));
        };

        Ok(SpanRenderOutcome::Frame(Some(
            self.convert_rgba_to_nv12(rgba_frame),
        )))
    }

    fn convert_rgba_to_nv12(
        &mut self,
        rgba_frame: RenderedFrame,
    ) -> frame_pipeline::Nv12RenderedFrame {
        let width = rgba_frame.width;
        let height = rgba_frame.height;
        let padded_bytes_per_row = rgba_frame.padded_bytes_per_row;
        let frame_number = rgba_frame.frame_number;
        let target_time_ns = rgba_frame.target_time_ns;

        frame_spans::note_nv12_converted();
        let nv12_size = (width as usize) * (height as usize) * 3 / 2;
        let mut nv12_buf = self.nv12_buffer_pool.acquire(nv12_size);

        let y_plane_size = width as usize * height as usize;
        let uv_plane_size = width as usize * (height as usize / 2);
        nv12_buf.resize(y_plane_size + uv_plane_size, 0);

        cpu_yuv::rgba_to_nv12(
            &rgba_frame.data,
            padded_bytes_per_row as usize,
            width as usize,
            height as usize,
            &mut nv12_buf,
        );

        frame_pipeline::Nv12RenderedFrame {
            data: self.nv12_buffer_pool.wrap(nv12_buf),
            width,
            height,
            y_stride: width,
            frame_number,
            target_time_ns,
            format: frame_pipeline::GpuOutputFormat::Nv12,
            #[cfg(target_os = "macos")]
            surface: None,
            #[cfg(target_os = "linux")]
            gpu: None,
        }
    }

    async fn render_nv12_gpu_path(
        &mut self,
        segment_frames: DecodedSegmentFrames,
        uniforms: ProjectUniforms,
        cursor: &CursorEvents,
        render_display: bool,
        layers: &mut RendererLayers,
        allow_prepared_span_skip: bool,
    ) -> Result<SpanRenderOutcome<frame_pipeline::Nv12RenderedFrame>, RenderingError> {
        let mut last_error = None;

        for attempt in 0..Self::MAX_RENDER_RETRIES {
            if attempt > 0 {
                tracing::warn!(
                    frame_number = uniforms.frame_number,
                    attempt = attempt + 1,
                    "Retrying NV12 frame render after GPU error"
                );
                self.reset_session();
                self.nv12_converter = None;
                tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1)))
                    .await;
            }

            if self.nv12_converter.is_none() {
                self.nv12_converter = Some(self.new_nv12_converter());
            }
            let base_plan = self.plan_base_frame(&uniforms, &segment_frames, render_display);
            let base_texture = self.base_cache_texture();
            let reuse_base = matches!(base_plan, BaseFramePlan::Reuse) && base_texture.is_some();
            let session = self.session.get_or_insert_with(|| {
                RenderSession::new(
                    &self.constants.device,
                    uniforms.output_size.0,
                    uniforms.output_size.1,
                )
                .with_export_deadlines(self.export_deadlines)
                .with_recycle_readback_frames(!self.owned_frames)
            });

            session.update_texture_size(
                &self.constants.device,
                uniforms.output_size.0,
                uniforms.output_size.1,
            );

            let nv12_converter = self
                .nv12_converter
                .as_mut()
                .expect("nv12 converter initialized above");

            let mut encoder = self.constants.device.create_command_encoder(
                &(wgpu::CommandEncoderDescriptor {
                    label: Some("Render Encoder (NV12)"),
                }),
            );

            if reuse_base {
                frame_spans::note_dynamic_prepared();
                if let Err(e) = layers
                    .prepare_dynamic_with_encoder_timed(
                        self.constants,
                        &uniforms,
                        &segment_frames,
                        cursor,
                        &mut encoder,
                        render_display,
                    )
                    .await
                {
                    self.invalidate_base_cache();
                    last_error = Some(e);
                    continue;
                }
            } else {
                frame_spans::note_full_prepared();
                if let Err(e) = layers
                    .prepare_with_encoder(
                        self.constants,
                        &uniforms,
                        &segment_frames,
                        cursor,
                        &mut encoder,
                        render_display,
                    )
                    .await
                {
                    self.invalidate_base_cache();
                    last_error = Some(e);
                    continue;
                }
            }

            let overlay_state = layers.prepared_state_fingerprint();
            if allow_prepared_span_skip
                && reuse_base
                && self.last_overlay_state == Some(overlay_state)
            {
                return Ok(SpanRenderOutcome::Skipped);
            }

            let render_result = if reuse_base {
                frame_spans::note_dynamic_composited();
                frame_spans::note_base_texture_reused();
                layers.render_over_cached_base(
                    &self.constants.device,
                    &self.constants.queue,
                    &mut encoder,
                    session,
                    base_texture.as_ref().expect("reuse_base checked texture"),
                    &uniforms,
                    render_display,
                )
            } else {
                frame_spans::note_full_composited();
                if let BaseFramePlan::Full { .. } = base_plan
                    && let Some(texture) = &base_texture
                {
                    layers.render_full_with_cached_base(
                        &self.constants.device,
                        &self.constants.queue,
                        &mut encoder,
                        session,
                        texture,
                        &uniforms,
                        render_display,
                    )
                } else {
                    layers.render(
                        &self.constants.device,
                        &self.constants.queue,
                        &mut encoder,
                        session,
                        &uniforms,
                        render_display,
                    )
                }
            };
            if let Err(e) = render_result {
                self.invalidate_base_cache();
                return Err(e);
            }

            match finish_encoder_nv12_pooled(
                session,
                nv12_converter,
                &self.constants.device,
                &self.constants.queue,
                &uniforms,
                encoder,
                Some(&mut self.nv12_buffer_pool),
            )
            .await
            {
                Ok(opt_frame) => {
                    self.commit_base_cache(base_plan, &segment_frames);
                    self.last_overlay_state = Some(overlay_state);
                    frame_spans::note_frame_rendered();
                    frame_spans::note_nv12_converted();
                    if opt_frame.is_some() {
                        frame_spans::note_frame_read_back();
                    }
                    return Ok(SpanRenderOutcome::Frame(opt_frame));
                }
                Err(RenderingError::BufferMapWaitingFailed) => {
                    self.invalidate_base_cache();
                    last_error = Some(RenderingError::BufferMapWaitingFailed);
                }
                Err(RenderingError::BufferMapFailed(e)) => {
                    self.invalidate_base_cache();
                    last_error = Some(RenderingError::BufferMapFailed(e));
                }
                Err(e) => {
                    self.invalidate_base_cache();
                    return Err(e);
                }
            }
        }

        Err(last_error.unwrap_or(RenderingError::BufferMapWaitingFailed))
    }
}

pub struct RendererLayers {
    background: BackgroundLayer,
    background_blur: BlurLayer,
    background_color_grade: ColorGradeLayer,
    frame: FrameLayer,
    display: DisplayLayer,
    notch: NotchLayer,
    click_ripple: ClickRippleLayer,
    cursor: Option<CursorLayer>,
    camera: CameraLayer,
    camera_only: CameraLayer,
    mask: Option<MaskLayer>,
    deferred_overlays: bool,
    overlays: Option<OverlayLayers>,
    audio_visualizer: Option<ShapeLayer>,
    camera3d: Camera3DLayer,
    camera_blur_processor: Option<cap_camera_effects::BlurProcessor>,
    camera_blur_init_failed: bool,
    camera_blur_unavailable: bool,
    realtime_camera_effects: bool,
    /// The camera picture the camera layers last showed. A replaced picture
    /// arrives at the same recording time as the old one, which the layers
    /// would otherwise take for the frame they already have.
    camera_picture_shown: Option<decoder::DecodedFrameStorageIdentity>,
    #[cfg(test)]
    split_layer_passes: bool,
}

/// Which composite pipelines a set of layers compiles.
#[derive(Clone, Copy)]
enum CompositePipelines<'a> {
    /// Main's single full pipeline: previews, thumbnails and tests.
    Full,
    /// [`composite_frame::CompositeVideoFramePipeline::new_for_editor`].
    Editor(&'a wgpu::AdapterInfo),
    SoftwareGlPreview,
    /// [`composite_frame::CompositeVideoFramePipeline::new_for_export`].
    Export(&'a wgpu::AdapterInfo, bool),
}

#[derive(Clone, Copy)]
struct LayerPlan {
    cursor: bool,
    mask: bool,
    overlays: OverlayPlan,
}

impl LayerPlan {
    const ALL: Self = Self {
        cursor: true,
        mask: true,
        overlays: OverlayPlan::All,
    };

    fn for_export(project: &ProjectConfiguration, segments: &[RenderSegment]) -> Self {
        Self {
            cursor: segments.iter().any(|s| !s.cursor.moves.is_empty()),
            mask: project
                .timeline
                .as_ref()
                .is_some_and(|t| !t.mask_segments.is_empty()),
            overlays: OverlayPlan::for_export(project),
        }
    }
}

impl RendererLayers {
    pub fn caption_frame_box(&self) -> Option<CaptionFrameBox> {
        self.overlays.as_ref()?.captions.frame_box()
    }

    pub fn refresh_overlay_assets(&mut self) {
        if let Some(overlays) = &mut self.overlays {
            overlays.images.refresh_metadata();
        }
    }

    pub fn reset_frame_state(&mut self) {
        self.display.reset_frame_state();
        self.camera.reset_frame_state();
        self.camera_only.reset_frame_state();
        self.camera_picture_shown = None;
    }

    fn follow_camera_picture(&mut self, picture: Option<&DecodedFrame>) {
        let Some(picture) = picture else {
            self.camera_picture_shown = None;
            return;
        };
        let identity = picture.storage_identity();
        if self
            .camera_picture_shown
            .as_ref()
            .is_some_and(|shown| shown.matches(&identity))
        {
            return;
        }
        self.camera.reset_frame_state();
        self.camera_only.reset_frame_state();
        self.camera_picture_shown = Some(identity);
    }

    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self::new_with_options(device, queue, false)
    }

    pub fn new_with_options(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
    ) -> Self {
        Self::new_with_overlay_layers(
            device,
            queue,
            prefer_cpu_conversion,
            LayerPlan::ALL,
            CompositePipelines::Full,
        )
    }

    /// Layers for the editor's preview, with
    /// [`composite_frame::CompositeVideoFramePipeline::new_for_editor`].
    pub fn new_for_editor(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
        adapter: &wgpu::AdapterInfo,
    ) -> Self {
        Self::new_with_overlay_layers(
            device,
            queue,
            prefer_cpu_conversion,
            LayerPlan::ALL,
            if prefer_cpu_conversion && composite_frame::software_gl_preview(adapter) {
                CompositePipelines::SoftwareGlPreview
            } else {
                CompositePipelines::Editor(adapter)
            },
        )
    }

    /// Layers for an export, with
    /// [`composite_frame::CompositeVideoFramePipeline::new_for_export`].
    pub fn new_for_export(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
        adapter: &wgpu::AdapterInfo,
        may_need_layer_filters: bool,
    ) -> Self {
        Self::new_with_overlay_layers(
            device,
            queue,
            prefer_cpu_conversion,
            LayerPlan::ALL,
            CompositePipelines::Export(adapter, may_need_layer_filters),
        )
    }

    fn new_for_project_export(
        constants: &RenderVideoConstants,
        project: &ProjectConfiguration,
        resolution_base: XY<u32>,
        render_segments: &[RenderSegment],
    ) -> Self {
        let filters = export_segments_may_need_layer_filters(
            constants,
            project,
            resolution_base,
            render_segments,
        );
        Self::new_with_overlay_layers(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
            LayerPlan::for_export(project, render_segments),
            CompositePipelines::Export(&constants._adapter.get_info(), filters),
        )
    }

    pub fn new_for_preparing_preview_on(
        constants: &RenderVideoConstants,
        project: &ProjectConfiguration,
    ) -> Result<Self, RenderingError> {
        let software = constants.is_software_adapter;
        let pipeline =
            if software && composite_frame::software_gl_preview(&constants._adapter.get_info()) {
                CompositePipelines::SoftwareGlPreview
            } else {
                CompositePipelines::Full
            };
        Self::preparing_preview(
            &constants.device,
            &constants.queue,
            software,
            project,
            pipeline,
        )
    }

    pub fn new_for_preparing_preview(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
        project: &ProjectConfiguration,
    ) -> Result<Self, RenderingError> {
        Self::preparing_preview(
            device,
            queue,
            prefer_cpu_conversion,
            project,
            CompositePipelines::Full,
        )
    }

    fn preparing_preview(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
        project: &ProjectConfiguration,
        pipeline: CompositePipelines,
    ) -> Result<Self, RenderingError> {
        OverlayLayers::validate_omission(project, false)?;
        Ok(Self::new_with_overlay_layers(
            device,
            queue,
            prefer_cpu_conversion,
            LayerPlan {
                overlays: OverlayPlan::None,
                ..LayerPlan::ALL
            },
            pipeline,
        ))
    }

    fn new_with_overlay_layers(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prefer_cpu_conversion: bool,
        plan: LayerPlan,
        composite_pipelines: CompositePipelines,
    ) -> Self {
        let layers_phase = readiness::Phase::start("layers.new");
        let layers = with_layer_scope(device, |scope| {
            let background = scope
                .spawn(|| readiness::measure("layers.background", || BackgroundLayer::new(device)));
            let background_blur = scope
                .spawn(|| readiness::measure("layers.background_blur", || BlurLayer::new(device)));
            let background_color_grade = scope.spawn(|| {
                readiness::measure("layers.background_color_grade", || {
                    ColorGradeLayer::new(device)
                })
            });
            let click_ripple = scope.spawn(|| {
                readiness::measure("layers.click_ripple", || ClickRippleLayer::new(device))
            });
            let cursor = scope.spawn(|| {
                plan.cursor.then(|| {
                    Self::new_cursor(
                        device,
                        matches!(composite_pipelines, CompositePipelines::SoftwareGlPreview),
                    )
                })
            });
            let mask = scope.spawn(|| plan.mask.then(|| Self::new_mask(device)));
            let overlays = scope.spawn(|| OverlayLayers::new(device, queue, plan.overlays));
            let camera3d = scope
                .spawn(|| readiness::measure("layers.camera3d", || Camera3DLayer::new(device)));
            let shared_yuv_pipelines = scope.spawn(|| {
                readiness::measure("layers.shared_yuv", || {
                    Arc::new(yuv_converter::YuvConverterPipelines::new(device))
                })
            });
            let shared_composite_pipeline = readiness::measure("layers.shared_composite", || {
                Arc::new(match composite_pipelines {
                    CompositePipelines::Export(adapter, may_need_layer_filters) => {
                        composite_frame::CompositeVideoFramePipeline::new_for_export(
                            device,
                            adapter,
                            may_need_layer_filters,
                        )
                    }
                    CompositePipelines::Editor(adapter) => {
                        composite_frame::CompositeVideoFramePipeline::new_for_editor(
                            device, adapter,
                        )
                    }
                    CompositePipelines::SoftwareGlPreview => {
                        composite_frame::CompositeVideoFramePipeline::new_for_software_gl_preview(
                            device,
                        )
                    }
                    CompositePipelines::Full => {
                        composite_frame::CompositeVideoFramePipeline::new(device)
                    }
                })
            });
            let shared_yuv_pipelines = join_layer(shared_yuv_pipelines);

            Self {
                background: join_layer(background),
                background_blur: join_layer(background_blur),
                background_color_grade: join_layer(background_color_grade),
                frame: readiness::measure("layers.frame", || {
                    FrameLayer::new(device, shared_composite_pipeline.clone())
                }),
                notch: readiness::measure("layers.notch", || {
                    NotchLayer::new(device, shared_composite_pipeline.clone())
                }),
                display: readiness::measure("layers.display", || {
                    DisplayLayer::new_with_all_shared_pipelines(
                        device,
                        shared_yuv_pipelines.clone(),
                        shared_composite_pipeline.clone(),
                        prefer_cpu_conversion,
                    )
                }),
                click_ripple: join_layer(click_ripple),
                cursor: join_layer(cursor),
                camera: readiness::measure("layers.camera", || {
                    CameraLayer::new_with_all_shared_pipelines(
                        device,
                        shared_yuv_pipelines.clone(),
                        shared_composite_pipeline.clone(),
                    )
                }),
                camera_only: readiness::measure("layers.camera_only", || {
                    CameraLayer::new_with_all_shared_pipelines(
                        device,
                        shared_yuv_pipelines,
                        shared_composite_pipeline,
                    )
                }),
                mask: join_layer(mask),
                deferred_overlays: plan.overlays == OverlayPlan::DeferAll,
                overlays: join_layer(overlays),
                audio_visualizer: None,
                camera3d: join_layer(camera3d),
                camera_blur_processor: None,
                camera_blur_init_failed: false,
                camera_blur_unavailable: false,
                realtime_camera_effects: false,
                camera_picture_shown: None,
                #[cfg(test)]
                split_layer_passes: false,
            }
        });
        layers_phase.finish("returned");
        layers
    }

    /// The visualiser gets its own shape layer, made the first time a frame
    /// has one, so every other recording renders exactly as before.
    fn prepare_audio_visualizer(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
    ) {
        if uniforms.audio_visualizer.is_empty() && self.audio_visualizer.is_none() {
            return;
        }
        self.audio_visualizer
            .get_or_insert_with(|| ShapeLayer::new(&constants.device))
            .prepare(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.audio_visualizer,
            );
    }

    fn new_mask(device: &wgpu::Device) -> MaskLayer {
        readiness::measure("layers.mask", || MaskLayer::new(device))
    }

    fn new_cursor(device: &wgpu::Device, software_gl_preview: bool) -> CursorLayer {
        readiness::measure("layers.cursor", || {
            CursorLayer::new(device, software_gl_preview)
        })
    }

    fn prepare_cursor(
        &mut self,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        uniforms: &ProjectUniforms,
        constants: &RenderVideoConstants,
    ) {
        if self.cursor.is_none() && uniforms.interpolated_cursor.is_none() {
            return;
        }
        self.cursor
            .get_or_insert_with(|| Self::new_cursor(&constants.device, false))
            .prepare(segment_frames, cursor, uniforms, constants);
    }

    fn ensure_overlay_layers(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
    ) -> Result<(), RenderingError> {
        if self.overlays.is_some() {
            return Ok(());
        }
        let admission = self.validate_overlay_uniforms(uniforms);
        if self.deferred_overlays && (admission.is_err() || !uniforms.shapes.is_empty()) {
            self.overlays =
                OverlayLayers::new(&constants.device, &constants.queue, OverlayPlan::All);
            return Ok(());
        }
        admission
    }

    fn validate_overlay_uniforms(&self, uniforms: &ProjectUniforms) -> Result<(), RenderingError> {
        if self.overlays.is_none() {
            OverlayLayers::validate_omission(&uniforms.project, !uniforms.texts.is_empty())?;
        }
        Ok(())
    }

    /// Editor playback: camera segmentation runs beside rendering and each
    /// frame composites with the newest finished mask, refined against that
    /// frame. Seeks still wait for an exact mask. Exports keep the default,
    /// where every frame waits for its own mask.
    pub fn set_realtime_camera_effects(&mut self, realtime: bool) {
        self.realtime_camera_effects = realtime;
        if let Some(processor) = &mut self.camera_blur_processor {
            configure_camera_blur_processor(processor, realtime);
        }
    }

    fn ensure_camera_blur_processor(&mut self, device: &wgpu::Device) {
        if self.camera_blur_processor.is_none() && !self.camera_blur_init_failed {
            match cap_camera_effects::BlurProcessor::new(device, wgpu::TextureFormat::Rgba8Unorm) {
                Ok(mut processor) => {
                    configure_camera_blur_processor(&mut processor, self.realtime_camera_effects);
                    self.camera_blur_processor = Some(processor);
                }
                Err(e) => {
                    tracing::warn!("Failed to init camera background blur in renderer: {e}");
                    self.camera_blur_init_failed = true;
                }
            }
        }
    }

    fn run_shared_camera_blur(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mode: cap_camera_effects::BlurMode,
    ) {
        if self.camera.source_texture_for_blur().is_none()
            && self.camera_only.source_texture_for_blur().is_none()
        {
            return;
        }

        self.camera_blur_unavailable = true;
        self.ensure_camera_blur_processor(device);
        let Some(processor) = self.camera_blur_processor.as_mut() else {
            return;
        };

        let source_texture = self
            .camera
            .source_texture_for_blur()
            .or_else(|| self.camera_only.source_texture_for_blur());
        let Some(source_texture) = source_texture else {
            return;
        };

        let dimensions = (source_texture.width(), source_texture.height());
        reset_camera_blur_for_dimensions(processor, dimensions);
        if let Some(time) = self
            .camera
            .source_time_for_blur()
            .or_else(|| self.camera_only.source_time_for_blur())
        {
            processor.set_frame_time(time);
        }
        let _ = processor.process(device, queue, source_texture, mode);
        self.camera_blur_unavailable =
            !camera_blur_output_is_available(processor.output_status().as_ref(), mode, dimensions);

        let processor: &cap_camera_effects::BlurProcessor = processor;
        self.camera.attach_shared_blur(device, processor, mode);
        if mode != cap_camera_effects::BlurMode::Remove {
            self.camera_only.attach_shared_blur(device, processor, mode);
        }
    }

    fn run_shared_camera_blur_with_encoder(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        mode: cap_camera_effects::BlurMode,
    ) {
        if self.camera.source_texture_for_blur().is_none()
            && self.camera_only.source_texture_for_blur().is_none()
        {
            return;
        }

        let gl = GlContextLock::for_device(device);
        let mut guard = gl.lock();
        self.camera_blur_unavailable = true;
        self.ensure_camera_blur_processor(device);
        let Some(processor) = self.camera_blur_processor.as_mut() else {
            return;
        };

        let source_texture = self
            .camera
            .source_texture_for_blur()
            .or_else(|| self.camera_only.source_texture_for_blur());
        let Some(source_texture) = source_texture else {
            return;
        };

        let dimensions = (source_texture.width(), source_texture.height());
        reset_camera_blur_for_dimensions(processor, dimensions);
        if let Some(time) = self
            .camera
            .source_time_for_blur()
            .or_else(|| self.camera_only.source_time_for_blur())
        {
            processor.set_frame_time(time);
        }
        // YUV conversion in the caller's encoder must complete before segmentation reads this frame.
        let pending = std::mem::replace(
            encoder,
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Camera effects and composition"),
            }),
        );
        queue.submit([pending.finish()]);
        if gl.is_gl() {
            processor.process_into_encoder_with_mask_wait(
                device,
                queue,
                source_texture,
                encoder,
                mode,
                |ready| gl.wait_for_mask(&mut guard, ready, || device.poll(wgpu::PollType::Poll)),
            );
        } else {
            processor.process_into_encoder(device, queue, source_texture, encoder, mode);
        }
        self.camera_blur_unavailable =
            !camera_blur_output_is_available(processor.output_status().as_ref(), mode, dimensions);

        let processor: &cap_camera_effects::BlurProcessor = processor;
        self.camera.attach_shared_blur(device, processor, mode);
        if mode != cap_camera_effects::BlurMode::Remove {
            self.camera_only.attach_shared_blur(device, processor, mode);
        }
    }

    pub fn prepare_for_video_dimensions(
        &mut self,
        device: &wgpu::Device,
        screen_width: u32,
        screen_height: u32,
        camera_width: Option<u32>,
        camera_height: Option<u32>,
    ) {
        // macOS converts IOSurface frames into the layer textures; a fallback
        // conversion grows the converter textures on first use.
        if cfg!(target_os = "macos") {
            return;
        }
        tracing::info!(
            screen_width = screen_width,
            screen_height = screen_height,
            camera_width = camera_width,
            camera_height = camera_height,
            "Pre-allocating YUV converter textures for video dimensions"
        );
        let _guard = GlContextLock::for_device(device).lock();
        self.display
            .prepare_for_video_dimensions(device, screen_width, screen_height);
        if let (Some(cw), Some(ch)) = (camera_width, camera_height) {
            self.camera.prepare_for_video_dimensions(device, cw, ch);
            self.camera_only
                .prepare_for_video_dimensions(device, cw, ch);
        }
    }

    pub fn preload_cursor_assets(
        &mut self,
        constants: &RenderVideoConstants,
        use_svg: bool,
        cursor_type: &CursorType,
    ) {
        let _guard = GlContextLock::for_device(&constants.device).lock();
        readiness::measure("cursor.preload", || {
            self.cursor
                .get_or_insert_with(|| Self::new_cursor(&constants.device, false))
                .preload_assets(constants, use_svg, cursor_type)
        });
    }

    pub async fn prepare(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        render_display: bool,
    ) -> Result<(), RenderingError> {
        self.ensure_overlay_layers(constants, uniforms)?;
        self.camera_blur_unavailable = false;
        let render_display = render_display && !uniforms.timeline_tail;
        if !uniforms.black_background {
            let background = self.background.background_for(
                &uniforms.project.background.source,
                constants.options.preserve_screen_alpha,
            );
            self.background
                .prepare(constants, uniforms, background)
                .await?;
        }

        self.background_blur.prepare(&constants.queue, uniforms);

        self.background_color_grade
            .prepare(&constants.queue, uniforms);

        if render_display {
            self.frame.prepare(constants, uniforms);
            self.notch
                .prepare(&constants.device, &constants.queue, uniforms.notch);
            self.display
                .set_enhancement(uniforms.display_enhancement(constants.is_software_adapter));
            self.display.prepare(
                &constants.device,
                &constants.queue,
                segment_frames,
                constants.options.screen_size,
                uniforms.display,
            );
        }

        self.click_ripple.prepare(uniforms, constants);

        self.prepare_cursor(segment_frames, cursor, uniforms, constants);

        let camera_picture = if uniforms.camera_is_picture {
            constants.camera_picture(&uniforms.project)
        } else {
            None
        };
        self.follow_camera_picture(camera_picture.as_ref());
        let has_camera = segment_frames.segment_has_camera || camera_picture.is_some();
        let camera_frame_data = if let Some(picture) = &camera_picture {
            Some((
                XY::new(picture.width(), picture.height()),
                picture,
                segment_frames.recording_time,
            ))
        } else if segment_frames.segment_has_camera {
            constants.options.camera_size.and_then(|_| {
                segment_frames.camera_frame.as_ref().map(|frame| {
                    // Use the decoded frame's own dimensions rather than the project's
                    // configured `camera_size` (which is taken from the first recording).
                    // An imported clip can carry a camera recorded at a different
                    // resolution; uploading it with the first clip's size makes the YUV
                    // upload fail and leaves the previous clip's camera on screen.
                    (
                        XY::new(frame.width(), frame.height()),
                        frame,
                        segment_frames.recording_time,
                    )
                })
            })
        } else {
            None
        };

        self.camera.prepare(
            &constants.device,
            &constants.queue,
            if render_display && has_camera {
                uniforms.camera
            } else {
                None
            },
            camera_frame_data,
        );

        self.camera_only.prepare(
            &constants.device,
            &constants.queue,
            if render_display && has_camera {
                uniforms.camera_only
            } else {
                None
            },
            camera_frame_data,
        );

        if let Some(mode) = uniforms.camera_background_effect_mode() {
            self.run_shared_camera_blur(&constants.device, &constants.queue, mode);
        }

        self.prepare_audio_visualizer(constants, uniforms);

        if let Some(overlays) = &mut self.overlays {
            overlays.images.prepare(constants, uniforms).await;
            overlays.shapes.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.shapes,
            );
            overlays.text.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.texts,
                uniforms.project.has_overlay_order(),
            );

            overlays.captions.prepare(
                uniforms,
                segment_frames,
                XY::new(uniforms.output_size.0, uniforms.output_size.1),
                constants,
            );

            overlays.prepare_keyboard(uniforms, segment_frames, constants);
        }

        Ok(())
    }

    pub async fn prepare_with_encoder(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        encoder: &mut wgpu::CommandEncoder,
        render_display: bool,
    ) -> Result<(), RenderingError> {
        self.prepare_with_encoder_timed(
            constants,
            uniforms,
            segment_frames,
            cursor,
            encoder,
            render_display,
        )
        .await
        .map(|_| ())
    }

    pub async fn prepare_with_encoder_timed(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        encoder: &mut wgpu::CommandEncoder,
        render_display: bool,
    ) -> Result<FrameRenderStageTimings, RenderingError> {
        let gl = GlContextLock::for_device(&constants.device);
        let sources = self.prepare_sources_with_encoder(
            constants,
            uniforms,
            segment_frames,
            cursor,
            encoder,
            render_display,
        );
        let mut timings = gl.guard_polls(sources).await?;

        let start = Instant::now();
        if let Some(mode) = uniforms.camera_background_effect_mode() {
            self.run_shared_camera_blur_with_encoder(
                &constants.device,
                &constants.queue,
                encoder,
                mode,
            );
        }
        timings.camera_blur_prepare_duration = start.elapsed();

        gl.guard_polls(self.prepare_frame_overlays(
            constants,
            uniforms,
            segment_frames,
            &mut timings,
        ))
        .await;
        Ok(timings)
    }

    pub(crate) async fn prepare_dynamic_with_encoder_timed(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        _encoder: &mut wgpu::CommandEncoder,
        render_display: bool,
    ) -> Result<FrameRenderStageTimings, RenderingError> {
        let _ = render_display;
        let gl = GlContextLock::for_device(&constants.device);
        let sources = async {
            self.ensure_overlay_layers(constants, uniforms)?;
            self.camera_blur_unavailable = false;
            let mut timings = FrameRenderStageTimings::default();
            let start = Instant::now();
            self.click_ripple.prepare(uniforms, constants);
            self.prepare_cursor(segment_frames, cursor, uniforms, constants);
            timings.cursor_prepare_duration = start.elapsed();
            Ok::<FrameRenderStageTimings, RenderingError>(timings)
        };
        let mut timings = gl.guard_polls(sources).await?;
        gl.guard_polls(self.prepare_dynamic_overlays(
            constants,
            uniforms,
            segment_frames,
            &mut timings,
        ))
        .await;
        Ok(timings)
    }

    async fn prepare_dynamic_overlays(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        timings: &mut FrameRenderStageTimings,
    ) {
        if let Some(overlays) = &mut self.overlays {
            let start = Instant::now();
            overlays.images.prepare(constants, uniforms).await;
            overlays.shapes.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.shapes,
            );
            overlays.text.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.texts,
                uniforms.project.has_overlay_order(),
            );
            timings.text_prepare_duration = start.elapsed();

            let start = Instant::now();
            overlays.captions.prepare(
                uniforms,
                segment_frames,
                XY::new(uniforms.output_size.0, uniforms.output_size.1),
                constants,
            );
            timings.captions_prepare_duration = start.elapsed();

            let start = Instant::now();
            overlays.prepare_keyboard(uniforms, segment_frames, constants);
            timings.keyboard_prepare_duration = start.elapsed();
        }
    }

    pub(crate) fn prepared_state_fingerprint(&self) -> Fingerprint {
        let mut hasher = FingerprintHasher::new();
        match &self.overlays {
            Some(overlays) => {
                hasher.write_u8(1);
                overlays.captions.state_fingerprint().write_to(&mut hasher);
                overlays.images.state_fingerprint().write_to(&mut hasher);
                match &overlays.keyboard {
                    Some(keyboard) => {
                        hasher.write_u8(1);
                        keyboard.state_fingerprint().write_to(&mut hasher);
                    }
                    None => hasher.write_u8(0),
                }
            }
            None => hasher.write_u8(0),
        }
        hasher.finish()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_full_with_cached_base(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        session: &mut RenderSession,
        base_texture: &wgpu::Texture,
        uniforms: &ProjectUniforms,
        render_display: bool,
    ) -> Result<(), RenderingError> {
        self.validate_overlay_uniforms(uniforms)?;
        let session_views = [session.current_texture_view(), session.other_texture_view()];
        self.background_blur.retain_views(session_views);
        self.background_color_grade.retain_views(session_views);
        self.camera3d.retain_views(session_views);
        if let Some(mask) = &mut self.mask {
            mask.begin_frame(session_views);
        }

        if render_display {
            self.display.copy_to_texture(encoder);
            self.display.encode_enhancement(device, queue, encoder);
        }
        if !uniforms.black_background {
            self.background.render_surface(encoder);
        }

        let mut passes = LayerPasses {
            encoder,
            open: None,
            #[cfg(test)]
            split: self.split_layer_passes,
        };
        if uniforms.black_background {
            passes.pass(
                session.current_texture_view(),
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            );
        } else {
            self.render_background(device, &mut passes, session, uniforms);
        }

        let should_render_screen = render_display
            && uniforms.scene.should_render_screen()
            && uniforms.display.opacity > 0.001
            && self.display.has_valid_frame();
        if should_render_screen && self.frame.has_content() {
            self.frame
                .render(passes.pass(session.current_texture_view(), wgpu::LoadOp::Load));
        }
        if should_render_screen {
            self.display
                .render(passes.pass(session.current_texture_view(), wgpu::LoadOp::Load));
        }

        let size = session.current_texture().size();
        let base_size = base_texture.size();
        if size.width != base_size.width || size.height != base_size.height {
            return Err(RenderingError::ImageLoadError(
                "Cached base texture size does not match output".to_string(),
            ));
        }
        passes.encoder().copy_texture_to_texture(
            session.current_texture().as_image_copy(),
            base_texture.as_image_copy(),
            wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
        );

        let should_render_cursor = if render_display {
            uniforms.scene.should_render_screen()
        } else {
            true
        };
        if should_render_cursor {
            let pass = passes.pass(session.current_texture_view(), wgpu::LoadOp::Load);
            self.click_ripple.render(pass);
            if let Some(cursor) = &self.cursor {
                cursor.render(pass);
            }
        }
        self.render_overlays(
            device,
            queue,
            &mut passes,
            session,
            uniforms,
            render_display,
            LayerParts::ALL,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_over_cached_base(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        session: &mut RenderSession,
        base_texture: &wgpu::Texture,
        uniforms: &ProjectUniforms,
        render_display: bool,
    ) -> Result<(), RenderingError> {
        self.validate_overlay_uniforms(uniforms)?;
        let size = session.current_texture().size();
        let base_size = base_texture.size();
        if size.width != base_size.width || size.height != base_size.height {
            return Err(RenderingError::ImageLoadError(
                "Cached base texture size does not match output".to_string(),
            ));
        }
        encoder.copy_texture_to_texture(
            base_texture.as_image_copy(),
            session.current_texture().as_image_copy(),
            wgpu::Extent3d {
                width: size.width,
                height: size.height,
                depth_or_array_layers: 1,
            },
        );

        let session_views = [session.current_texture_view(), session.other_texture_view()];
        if let Some(mask) = &mut self.mask {
            mask.begin_frame(session_views);
        }

        let mut passes = LayerPasses {
            encoder,
            open: None,
            #[cfg(test)]
            split: self.split_layer_passes,
        };
        let should_render_cursor = if render_display {
            uniforms.scene.should_render_screen()
        } else {
            true
        };
        if should_render_cursor {
            let pass = passes.pass(session.current_texture_view(), wgpu::LoadOp::Load);
            self.click_ripple.render(pass);
            if let Some(cursor) = &self.cursor {
                cursor.render(pass);
            }
        }
        self.render_overlays(
            device,
            queue,
            &mut passes,
            session,
            uniforms,
            render_display,
            LayerParts {
                background: false,
                content: false,
                masks: true,
                overlays: true,
            },
        );
        Ok(())
    }

    async fn prepare_sources_with_encoder(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        cursor: &CursorEvents,
        encoder: &mut wgpu::CommandEncoder,
        render_display: bool,
    ) -> Result<FrameRenderStageTimings, RenderingError> {
        self.ensure_overlay_layers(constants, uniforms)?;
        self.camera_blur_unavailable = false;
        let mut timings = FrameRenderStageTimings::default();

        let start = Instant::now();
        let render_display = render_display && !uniforms.timeline_tail;
        if !uniforms.black_background {
            let background = self.background.background_for(
                &uniforms.project.background.source,
                constants.options.preserve_screen_alpha,
            );
            self.background
                .prepare(constants, uniforms, background)
                .await?;
        }
        timings.background_prepare_duration = start.elapsed();

        let start = Instant::now();
        self.background_blur.prepare(&constants.queue, uniforms);
        self.background_color_grade
            .prepare(&constants.queue, uniforms);
        timings.background_blur_prepare_duration = start.elapsed();

        let start = Instant::now();
        if render_display {
            self.frame.prepare(constants, uniforms);
            self.notch
                .prepare(&constants.device, &constants.queue, uniforms.notch);
            self.display
                .set_enhancement(uniforms.display_enhancement(constants.is_software_adapter));
            let display_ready = self.display.prepare_with_encoder(
                &constants.device,
                &constants.queue,
                segment_frames,
                uniforms.display,
                encoder,
            );
            let hidden_placeholder =
                segment_frames.display_placeholder && segment_frames.screen_frame.is_none();
            if !display_ready && !hidden_placeholder {
                return Err(RenderingError::DisplayFrameUploadFailed {
                    frame_number: uniforms.frame_number,
                    recording_time: segment_frames.recording_time,
                });
            }
        }
        timings.display_prepare_duration = start.elapsed();

        let start = Instant::now();
        self.click_ripple.prepare(uniforms, constants);
        self.prepare_cursor(segment_frames, cursor, uniforms, constants);
        timings.cursor_prepare_duration = start.elapsed();

        let camera_picture = if uniforms.camera_is_picture {
            constants.camera_picture(&uniforms.project)
        } else {
            None
        };
        self.follow_camera_picture(camera_picture.as_ref());
        let has_camera = segment_frames.segment_has_camera || camera_picture.is_some();
        let camera_frame_data = if let Some(picture) = &camera_picture {
            Some((
                XY::new(picture.width(), picture.height()),
                picture,
                segment_frames.recording_time,
            ))
        } else if segment_frames.segment_has_camera {
            constants.options.camera_size.and_then(|_| {
                segment_frames.camera_frame.as_ref().map(|frame| {
                    // Use the decoded frame's own dimensions rather than the project's
                    // configured `camera_size` (which is taken from the first recording).
                    // An imported clip can carry a camera recorded at a different
                    // resolution; uploading it with the first clip's size makes the YUV
                    // upload fail and leaves the previous clip's camera on screen.
                    (
                        XY::new(frame.width(), frame.height()),
                        frame,
                        segment_frames.recording_time,
                    )
                })
            })
        } else {
            None
        };

        let start = Instant::now();
        self.camera.prepare_with_encoder(
            &constants.device,
            &constants.queue,
            if render_display && has_camera {
                uniforms.camera
            } else {
                None
            },
            camera_frame_data,
            encoder,
        );
        timings.camera_prepare_duration = start.elapsed();

        let start = Instant::now();
        self.camera_only.prepare_with_encoder(
            &constants.device,
            &constants.queue,
            if render_display && has_camera {
                uniforms.camera_only
            } else {
                None
            },
            camera_frame_data,
            encoder,
        );
        timings.camera_only_prepare_duration = start.elapsed();

        Ok(timings)
    }

    async fn prepare_frame_overlays(
        &mut self,
        constants: &RenderVideoConstants,
        uniforms: &ProjectUniforms,
        segment_frames: &DecodedSegmentFrames,
        timings: &mut FrameRenderStageTimings,
    ) {
        self.prepare_audio_visualizer(constants, uniforms);

        if let Some(overlays) = &mut self.overlays {
            let start = Instant::now();
            overlays.images.prepare(constants, uniforms).await;
            overlays.shapes.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.shapes,
            );
            overlays.text.prepare_shared(
                &constants.device,
                &constants.queue,
                uniforms.output_size,
                &uniforms.texts,
                uniforms.project.has_overlay_order(),
            );
            timings.text_prepare_duration = start.elapsed();

            let start = Instant::now();
            overlays.captions.prepare(
                uniforms,
                segment_frames,
                XY::new(uniforms.output_size.0, uniforms.output_size.1),
                constants,
            );
            timings.captions_prepare_duration = start.elapsed();

            let start = Instant::now();
            overlays.prepare_keyboard(uniforms, segment_frames, constants);
            timings.keyboard_prepare_duration = start.elapsed();
        }

        self.camera3d.prepare(&constants.queue, uniforms);
    }

    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        session: &mut RenderSession,
        uniforms: &ProjectUniforms,
        render_display: bool,
    ) -> Result<(), RenderingError> {
        self.render_parts(
            device,
            queue,
            encoder,
            session,
            uniforms,
            render_display,
            LayerParts {
                content: !uniforms.timeline_tail,
                ..LayerParts::ALL
            },
        )
    }

    /// What one side of a layered transition draws: its own content on a
    /// transparent frame, with its masks, so a blurred region moves with the
    /// footage it hides. Masks and a focus blur read and cover the
    /// background too (a pixelated cell at a clip's edge samples it), so a
    /// side with either keeps its background to stay identical to its plain
    /// frames. When a mask is ordered above a text or
    /// image overlay it has to cover that overlay as well, which only a whole
    /// frame can show correctly, so the overlays travel with the clips then.
    fn transition_side_parts(&self, uniforms: &ProjectUniforms) -> LayerParts {
        let background = self.camera3d.blur_kind().is_some() || !uniforms.masks.is_empty();
        LayerParts {
            background,
            content: true,
            masks: true,
            overlays: self.masks_cover_overlays(uniforms),
        }
    }

    fn masks_cover_overlays(&self, uniforms: &ProjectUniforms) -> bool {
        let Some(overlays) = &self.overlays else {
            return false;
        };
        if uniforms.masks.is_empty() || !uniforms.project.has_overlay_order() {
            return false;
        }
        let mut overlay_below = false;
        for overlay in uniforms.project.overlay_tracks().into_iter().rev() {
            match overlay.kind {
                OverlayTrackKind::Image => {
                    overlay_below |= overlays.images.has_track(overlay.track)
                }
                OverlayTrackKind::Text => overlay_below |= overlays.text.has_track(overlay.track),
                OverlayTrackKind::Shape => {
                    overlay_below |= overlays.shapes.has_track(overlay.track)
                }
                OverlayTrackKind::Mask => {
                    if overlay_below
                        && uniforms
                            .masks
                            .iter()
                            .any(|mask| mask.track == overlay.track)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn render_parts(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        session: &mut RenderSession,
        uniforms: &ProjectUniforms,
        render_display: bool,
        parts: LayerParts,
    ) -> Result<(), RenderingError> {
        self.validate_overlay_uniforms(uniforms)?;

        let session_views = [session.current_texture_view(), session.other_texture_view()];
        self.background_blur.retain_views(session_views);
        self.background_color_grade.retain_views(session_views);
        self.camera3d.retain_views(session_views);
        if parts.masks
            && let Some(mask) = &mut self.mask
        {
            mask.begin_frame(session_views);
        }

        if parts.content {
            if render_display {
                self.display.copy_to_texture(encoder);
                self.display.encode_enhancement(device, queue, encoder);
            }
            self.camera.copy_to_texture(encoder);
            self.camera_only.copy_to_texture(encoder);
        }
        if parts.background && !uniforms.black_background {
            self.background.render_surface(encoder);
        }

        let mut passes = LayerPasses {
            encoder,
            open: None,
            #[cfg(test)]
            split: self.split_layer_passes,
        };
        if uniforms.timeline_tail && !render_display {
            passes.pass(
                session.current_texture_view(),
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            );
            return Ok(());
        }
        if parts.background && uniforms.black_background {
            passes.pass(
                session.current_texture_view(),
                wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            );
        } else if parts.background {
            self.render_background(device, &mut passes, session, uniforms);
        } else if parts.content {
            passes.pass(
                session.current_texture_view(),
                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
            );
        }
        if parts.content {
            self.render_content(device, &mut passes, session, uniforms, render_display);
        }
        if parts.masks || parts.overlays {
            self.render_overlays(
                device,
                queue,
                &mut passes,
                session,
                uniforms,
                render_display,
                parts,
            );
        }
        Ok(())
    }

    fn render_background(
        &mut self,
        device: &wgpu::Device,
        passes: &mut LayerPasses<'_>,
        session: &mut RenderSession,
        uniforms: &ProjectUniforms,
    ) {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let load = wgpu::LoadOp::Load;

        let blur_key = (self.background_blur.blur_amount > 0.0)
            .then(|| self.background.static_generation())
            .flatten()
            .map(|background_generation| {
                let size = session.current_texture().size();
                layers::BlurResultKey {
                    background_generation,
                    blur_amount_bits: self.background_blur.blur_amount.to_bits(),
                    output_size: uniforms.output_size,
                    texture_size: (size.width, size.height),
                }
            });
        if blur_key.is_none() {
            self.background_blur.clear_result();
        }
        if let Some(cached) = blur_key.and_then(|key| self.background_blur.cached_result(key)) {
            passes.encoder().copy_texture_to_texture(
                cached.as_image_copy(),
                session.current_texture().as_image_copy(),
                cached.size(),
            );
        } else {
            self.background
                .render(passes.pass(session.current_texture_view(), clear));

            // Separable gaussian: horizontal into the spare texture, vertical
            // back into the current one, so the result ends up where it
            // started and no swap is needed.
            if self.background_blur.blur_amount > 0.0 {
                self.background_blur.render_h(
                    passes.pass(session.other_texture_view(), load),
                    device,
                    session.current_texture_view(),
                );
                self.background_blur.render_v(
                    passes.pass(session.current_texture_view(), load),
                    device,
                    session.other_texture_view(),
                );
            }

            if let Some(key) = blur_key {
                self.background_blur.store_result(
                    device,
                    passes.encoder(),
                    key,
                    session.current_texture(),
                );
            }
        }

        // Runs before content layers so the screen grade covers the whole
        // backdrop; content layers grade themselves. The fullscreen triangle
        // overwrites every pixel, so the old target contents never load.
        if self.background_color_grade.is_active() {
            self.background_color_grade.render(
                passes.pass(session.other_texture_view(), clear),
                device,
                session.current_texture_view(),
            );

            session.swap_textures();
        }
    }

    fn render_content(
        &mut self,
        device: &wgpu::Device,
        passes: &mut LayerPasses<'_>,
        session: &mut RenderSession,
        uniforms: &ProjectUniforms,
        render_display: bool,
    ) {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        let load = wgpu::LoadOp::Load;

        let should_render_screen = render_display
            && uniforms.scene.should_render_screen()
            // A fully-faded card (e.g. a held Fullscreen text takeover) draws
            // nothing visible; skip the pass entirely.
            && uniforms.display.opacity > 0.001
            && self.display.has_valid_frame();
        let should_render_cursor = if render_display {
            uniforms.scene.should_render_screen()
        } else {
            true
        };

        // When a 3D camera pose is active, the content group (frame chrome,
        // display, cursor, notch, camera) renders into the spare ping-pong
        // texture, and the camera3d pass then warps it over the untouched
        // background. Overlay annotations (masks, text, keyboard, captions)
        // stay flat on top. When inactive this is exactly the flat path.
        let camera3d_active = self.camera3d.is_active();
        if camera3d_active {
            passes.pass(session.other_texture_view(), clear);
        }
        macro_rules! content_view {
            () => {
                if camera3d_active {
                    session.other_texture_view()
                } else {
                    session.current_texture_view()
                }
            };
        }

        if should_render_screen && self.frame.has_content() {
            self.frame.render(passes.pass(content_view!(), load));
        }

        if should_render_screen {
            self.display.render(passes.pass(content_view!(), load));
        }

        if should_render_cursor {
            let pass = passes.pass(content_view!(), load);
            self.click_ripple.render(pass);
            if let Some(cursor) = &self.cursor {
                cursor.render(pass);
            }
        }

        // After the cursor, which really does disappear behind the notch on a
        // Mac, but before masks and text, which are editor annotations.
        if should_render_screen && self.notch.has_content() {
            self.notch.render(passes.pass(content_view!(), load));
        }

        if let Some(visualizer) = self
            .audio_visualizer
            .as_ref()
            .filter(|visualizer| visualizer.has_content())
        {
            visualizer.render(passes.pass(content_view!(), load));
        }

        // Render camera-only layer when transitioning with CameraOnly mode
        if uniforms.scene.is_transitioning_camera_only() {
            self.camera_only.render(passes.pass(content_view!(), load));
        }

        // Also render regular camera overlay during transitions when its opacity > 0
        if uniforms.scene.should_render_camera()
            && uniforms.scene.regular_camera_transition_opacity() > 0.01
        {
            self.camera.render(passes.pass(content_view!(), load));
        }

        if camera3d_active {
            self.camera3d.render(
                passes.pass(session.current_texture_view(), load),
                device,
                session.other_texture_view(),
            );
        }

        // Focus blur over the composed frame (background and warped content
        // together), before the flat annotations.
        match self.camera3d.blur_kind() {
            Some(Camera3DBlurKind::Gaussian) => {
                self.camera3d.render_blur_h(
                    passes.pass(session.other_texture_view(), load),
                    device,
                    session.current_texture_view(),
                );
                self.camera3d.render_blur_v(
                    passes.pass(session.current_texture_view(), load),
                    device,
                    session.other_texture_view(),
                );
            }
            Some(Camera3DBlurKind::Bokeh) => {
                self.camera3d.render_blur_v(
                    passes.pass(session.other_texture_view(), load),
                    device,
                    session.current_texture_view(),
                );
                session.swap_textures();
            }
            None => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_overlays(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        passes: &mut LayerPasses<'_>,
        session: &mut RenderSession,
        uniforms: &ProjectUniforms,
        render_display: bool,
        parts: LayerParts,
    ) {
        let load = wgpu::LoadOp::Load;

        if !uniforms.project.has_overlay_order() {
            if parts.masks {
                for mask in uniforms.masks.iter() {
                    self.mask
                        .get_or_insert_with(|| Self::new_mask(device))
                        .render(device, queue, session, passes.encoder(), mask);
                }
            }

            if let Some(overlays) = self.overlays.as_ref().filter(|_| parts.overlays) {
                if render_display && overlays.images.has_content() {
                    overlays
                        .images
                        .render(passes.pass(session.current_texture_view(), load));
                }

                if overlays.shapes.has_content() {
                    overlays
                        .shapes
                        .render(passes.pass(session.current_texture_view(), load));
                }

                if !uniforms.texts.is_empty() {
                    overlays
                        .text
                        .render(passes.pass(session.current_texture_view(), load));
                }
            }
        } else if let Some(overlays) = &self.overlays {
            for overlay in uniforms.project.overlay_tracks().into_iter().rev() {
                match overlay.kind {
                    OverlayTrackKind::Mask if parts.masks => {
                        for mask in uniforms
                            .masks
                            .iter()
                            .filter(|mask| mask.track == overlay.track)
                        {
                            self.mask
                                .get_or_insert_with(|| Self::new_mask(device))
                                .render(device, queue, session, passes.encoder(), mask);
                        }
                    }
                    OverlayTrackKind::Image
                        if parts.overlays
                            && render_display
                            && overlays.images.has_track(overlay.track) =>
                    {
                        overlays.images.render_track(
                            passes.pass(session.current_texture_view(), load),
                            overlay.track,
                        );
                    }
                    OverlayTrackKind::Text
                        if parts.overlays && overlays.text.has_track(overlay.track) =>
                    {
                        overlays.text.render_track(
                            passes.pass(session.current_texture_view(), load),
                            overlay.track,
                        );
                    }
                    OverlayTrackKind::Shape
                        if parts.overlays && overlays.shapes.has_track(overlay.track) =>
                    {
                        overlays.shapes.render_track(
                            passes.pass(session.current_texture_view(), load),
                            overlay.track,
                        );
                    }
                    OverlayTrackKind::Mask
                    | OverlayTrackKind::Text
                    | OverlayTrackKind::Image
                    | OverlayTrackKind::Shape => {}
                }
            }
        }

        if let Some(overlays) = self.overlays.as_ref().filter(|_| parts.overlays) {
            if let Some(keyboard) = &overlays.keyboard
                && keyboard.has_content()
            {
                keyboard.render(passes.pass(session.current_texture_view(), load));
            }

            if overlays.captions.has_content() {
                overlays
                    .captions
                    .render(passes.pass(session.current_texture_view(), load));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayerParts {
    background: bool,
    content: bool,
    masks: bool,
    /// Every overlay but masks: images, text, keyboard and captions.
    overlays: bool,
}

impl LayerParts {
    const ALL: Self = Self {
        background: true,
        content: true,
        masks: true,
        overlays: true,
    };
    const BACKGROUND: Self = Self {
        background: true,
        content: false,
        masks: false,
        overlays: false,
    };
    const OVERLAYS: Self = Self {
        background: false,
        content: false,
        masks: false,
        overlays: true,
    };
}

/// Lets consecutive layer draws into the same texture share one render pass.
/// Every pass boundary costs a store and reload of the whole attachment on
/// Apple's tile-based GPUs, and wgpu-core gives each pass its own native
/// command buffer, so a pass per layer multiplied both by the layer count.
/// Because consecutive layers share one pass, a layer that changes dynamic
/// pass state (scissor, viewport, blend constant, stencil reference) must
/// restore it before returning.
struct LayerPasses<'a> {
    encoder: &'a mut wgpu::CommandEncoder,
    open: Option<(wgpu::TextureView, wgpu::RenderPass<'static>)>,
    #[cfg(test)]
    split: bool,
}

impl LayerPasses<'_> {
    fn pass(
        &mut self,
        view: &wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> &mut wgpu::RenderPass<'static> {
        let continues_open_pass = matches!(load, wgpu::LoadOp::Load)
            && !self.splits_every_layer()
            && self
                .open
                .as_ref()
                .is_some_and(|(open_view, _)| open_view == view);
        if !continues_open_pass {
            self.open = None;
            let pass = self
                .encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Render Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                })
                .forget_lifetime();
            self.open = Some((view.clone(), pass));
        }
        let Some((_, pass)) = &mut self.open else {
            unreachable!("a render pass was opened above")
        };
        pass
    }

    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.open = None;
        self.encoder
    }

    #[cfg(test)]
    fn splits_every_layer(&self) -> bool {
        self.split
    }

    #[cfg(not(test))]
    fn splits_every_layer(&self) -> bool {
        false
    }
}

#[allow(clippy::too_many_arguments)]
async fn produce_frame_with_timings(
    constants: &RenderVideoConstants,
    segment_frames: DecodedSegmentFrames,
    uniforms: ProjectUniforms,
    cursor: &CursorEvents,
    render_display: bool,
    layers: &mut RendererLayers,
    session: &mut RenderSession,
    base_plan: BaseFramePlan,
    base_texture: Option<&wgpu::Texture>,
    allow_prepared_span_skip: bool,
    last_overlay_state: Option<Fingerprint>,
) -> Result<
    (
        SpanRenderOutcome<RenderedFrame>,
        FrameRenderStageTimings,
        Fingerprint,
    ),
    RenderingError,
> {
    let mut encoder = constants.device.create_command_encoder(
        &(wgpu::CommandEncoderDescriptor {
            label: Some("Render Encoder"),
        }),
    );

    let prepare_start = Instant::now();
    let reuse_base = matches!(base_plan, BaseFramePlan::Reuse) && base_texture.is_some();
    let mut timings = if reuse_base {
        frame_spans::note_dynamic_prepared();
        layers
            .prepare_dynamic_with_encoder_timed(
                constants,
                &uniforms,
                &segment_frames,
                cursor,
                &mut encoder,
                render_display,
            )
            .await?
    } else {
        frame_spans::note_full_prepared();
        layers
            .prepare_with_encoder_timed(
                constants,
                &uniforms,
                &segment_frames,
                cursor,
                &mut encoder,
                render_display,
            )
            .await?
    };
    timings.prepare_duration = prepare_start.elapsed();
    let overlay_state = layers.prepared_state_fingerprint();
    if allow_prepared_span_skip && last_overlay_state == Some(overlay_state) {
        return Ok((SpanRenderOutcome::Skipped, timings, overlay_state));
    }

    let layer_render_start = Instant::now();
    {
        let _guard = session.gl.lock();
        if reuse_base {
            frame_spans::note_dynamic_composited();
            frame_spans::note_base_texture_reused();
            layers.render_over_cached_base(
                &constants.device,
                &constants.queue,
                &mut encoder,
                session,
                base_texture.expect("reuse_base checked base_texture"),
                &uniforms,
                render_display,
            )?;
        } else {
            frame_spans::note_full_composited();
            if let BaseFramePlan::Full { .. } = base_plan
                && let Some(texture) = base_texture
            {
                layers.render_full_with_cached_base(
                    &constants.device,
                    &constants.queue,
                    &mut encoder,
                    session,
                    texture,
                    &uniforms,
                    render_display,
                )?;
            } else {
                layers.render(
                    &constants.device,
                    &constants.queue,
                    &mut encoder,
                    session,
                    &uniforms,
                    render_display,
                )?;
            }
        }
    }
    timings.layer_render_duration = layer_render_start.elapsed();

    let finish_start = Instant::now();
    let (frame, finish_timings) = finish_encoder_timed(
        session,
        &constants.device,
        &constants.queue,
        &uniforms,
        encoder,
    )
    .await?;
    timings.finish_duration = finish_start.elapsed();
    timings.finish_wait_previous_duration = finish_timings.wait_previous_duration;
    timings.finish_resize_duration = finish_timings.resize_duration;
    timings.finish_submit_readback_duration = finish_timings.submit_readback_duration;

    Ok((SpanRenderOutcome::Frame(frame), timings, overlay_state))
}

async fn produce_transition_texture(
    constants: &RenderVideoConstants,
    outgoing: &TransitionRenderInput<'_>,
    incoming: &TransitionRenderInput<'_>,
    transition: (ClipTransitionType, f32),
    layers: &mut RendererLayers,
    session: &mut RenderSession,
    compositor: &TransitionCompositor,
) -> Result<wgpu::CommandEncoder, RenderingError> {
    let parameters = TransitionParameters {
        kind: transition.0,
        progress: transition.1,
        opaque: outgoing.render_display || incoming.render_display,
    };
    let layered = parameters.composite().is_layered();

    let mut outgoing_encoder =
        constants
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Outgoing Transition Render Encoder"),
            });
    layers
        .prepare_with_encoder(
            constants,
            &outgoing.uniforms,
            &outgoing.segment_frames,
            outgoing.cursor,
            &mut outgoing_encoder,
            outgoing.render_display,
        )
        .await?;
    let outgoing_parts = if layered {
        layers.transition_side_parts(&outgoing.uniforms)
    } else {
        LayerParts::ALL
    };
    layers.render_parts(
        &constants.device,
        &constants.queue,
        &mut outgoing_encoder,
        session,
        &outgoing.uniforms,
        outgoing.render_display,
        outgoing_parts,
    )?;
    compositor.capture_outgoing(&mut outgoing_encoder, session.current_texture());
    constants
        .queue
        .submit(std::iter::once(outgoing_encoder.finish()));

    let outgoing_camera_blur_unavailable = layers.camera_blur_unavailable;
    let mut incoming_encoder =
        constants
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Incoming Transition Render Encoder"),
            });
    let incoming_prepare = layers
        .prepare_with_encoder(
            constants,
            &incoming.uniforms,
            &incoming.segment_frames,
            incoming.cursor,
            &mut incoming_encoder,
            incoming.render_display,
        )
        .await;
    layers.camera_blur_unavailable |= outgoing_camera_blur_unavailable;
    incoming_prepare?;

    if !layered {
        layers.render(
            &constants.device,
            &constants.queue,
            &mut incoming_encoder,
            session,
            &incoming.uniforms,
            incoming.render_display,
        )?;
        compositor.capture_incoming_and_render(
            &constants.queue,
            &mut incoming_encoder,
            session.current_texture(),
            session.current_texture_view(),
            parameters,
        );
        return Ok(incoming_encoder);
    }

    // Both sides take the outgoing side's parts: masks, 3D blur and overlay
    // order are timeline state shared by the two, and a background drawn
    // into the sides must not be drawn again underneath them.
    let incoming_parts = outgoing_parts;
    layers.render_parts(
        &constants.device,
        &constants.queue,
        &mut incoming_encoder,
        session,
        &incoming.uniforms,
        incoming.render_display,
        incoming_parts,
    )?;
    compositor.capture_incoming(&mut incoming_encoder, session.current_texture());
    if !incoming_parts.background {
        layers.render_parts(
            &constants.device,
            &constants.queue,
            &mut incoming_encoder,
            session,
            &incoming.uniforms,
            incoming.render_display,
            LayerParts::BACKGROUND,
        )?;
    }
    compositor.render_layers(
        &constants.queue,
        &mut incoming_encoder,
        session.current_texture_view(),
        parameters,
        incoming_parts.background,
    );
    if !incoming_parts.overlays {
        layers.render_parts(
            &constants.device,
            &constants.queue,
            &mut incoming_encoder,
            session,
            &incoming.uniforms,
            incoming.render_display,
            LayerParts::OVERLAYS,
        )?;
    }

    Ok(incoming_encoder)
}

fn configure_camera_blur_processor(
    processor: &mut cap_camera_effects::BlurProcessor,
    realtime: bool,
) {
    processor.set_frame_synchronous(!realtime);
    if realtime {
        processor.set_inference_interval(std::time::Duration::ZERO);
    }
}

fn reset_camera_blur_for_dimensions(
    processor: &mut cap_camera_effects::BlurProcessor,
    dimensions: (u32, u32),
) {
    if processor
        .output_status()
        .is_some_and(|status| status.output_dimensions != dimensions)
    {
        processor.reset_mask_history();
    }
}

fn camera_blur_output_is_available(
    status: Option<&cap_camera_effects::BlurOutputStatus>,
    mode: cap_camera_effects::BlurMode,
    dimensions: (u32, u32),
) -> bool {
    status.is_some_and(|status| {
        status.mode == mode
            && status.output_dimensions == dimensions
            && matches!(
                status.mask,
                cap_camera_effects::BlurMaskStatus::Ready(mask)
                    if mask.input_dimensions == dimensions
            )
    })
}

fn blur_mode_from_config(
    config: &cap_project::BackgroundBlurConfig,
) -> Option<cap_camera_effects::BlurMode> {
    match config.mode {
        cap_project::BackgroundBlurMode::Off => None,
        cap_project::BackgroundBlurMode::Light => Some(cap_camera_effects::BlurMode::Light),
        cap_project::BackgroundBlurMode::Heavy => Some(cap_camera_effects::BlurMode::Heavy),
        cap_project::BackgroundBlurMode::Remove => {
            cfg!(target_os = "macos").then_some(cap_camera_effects::BlurMode::Remove)
        }
    }
}

fn parse_color_component(hex_color: &str, index: usize) -> f32 {
    let color = hex_color.trim_start_matches('#');

    if color.len() == 6 && color.is_ascii() {
        let start = index * 2;
        if let Ok(value) = u8::from_str_radix(&color[start..start + 2], 16) {
            return value as f32 / 255.0;
        }
    }

    match index {
        0 => 1.0,
        1 => 1.0,
        2 => 1.0,
        _ => 1.0,
    }
}

pub fn create_shader_render_pipeline(
    device: &wgpu::Device,
    bind_group_layout: &wgpu::BindGroupLayout,
    shader: wgpu::ShaderModuleDescriptor,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(shader);

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("Render Pipeline Layout"),
        bind_group_layouts: &[bind_group_layout],
        push_constant_ranges: &[],
    });

    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("Render Pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: false,
            },
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: false,
            },
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: Some(wgpu::Face::Back),
            polygon_mode: wgpu::PolygonMode::Fill,
            unclipped_depth: false,
            conservative: false,
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        multiview: None,
        cache: None,
    })
}

#[cfg(test)]
mod notch_bounds_tests {
    use super::*;
    use cap_project::{Crop, DisplayNotch, XY as ProjectXY};

    /// 14" MacBook Pro panel and the notch measured on it.
    const SCREEN: XY<u32> = XY { x: 3024, y: 1964 };
    const NOTCH: DisplayNotch = DisplayNotch {
        x: 0.438_492_063_492_063_5,
        width: 0.122_354_497_354_497_35,
        height: 0.032_586_558_044_806_514,
    };

    fn options() -> RenderOptions {
        RenderOptions {
            screen_size: SCREEN,
            camera_size: None,
            preserve_screen_alpha: false,
        }
    }

    fn place(project: &ProjectConfiguration, zoom: &InterpolatedZoom) -> Option<NotchPlacement> {
        notch_bounds(
            NOTCH,
            &options(),
            project,
            ProjectUniforms::display_layout(&options(), project, SCREEN, SCREEN),
            zoom,
        )
    }

    fn no_zoom() -> InterpolatedZoom {
        InterpolatedZoom {
            t: 0.0,
            bounds: SegmentBounds::default(),
        }
    }

    #[test]
    fn sits_flush_against_the_top_of_the_screen() {
        let project = ProjectConfiguration::default();
        let placement = place(&project, &no_zoom()).unwrap();

        let display_offset = ProjectUniforms::display_offset(&options(), &project, SCREEN);
        assert!(
            (placement.bounds[1] as f64 - display_offset.coord.y).abs() < 1e-3,
            "notch top {} should meet the display top {}",
            placement.bounds[1],
            display_offset.coord.y
        );
        assert!(placement.size[0] > 0.0 && placement.size[1] > 0.0);
        assert_eq!(placement.source_crop, [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn is_horizontally_centred_on_the_display() {
        let project = ProjectConfiguration::default();
        let placement = place(&project, &no_zoom()).unwrap();

        let display_offset = ProjectUniforms::display_offset(&options(), &project, SCREEN);
        let display_size = ProjectUniforms::display_size(&options(), &project, SCREEN);

        let notch_centre = (placement.bounds[0] + placement.bounds[2]) as f64 / 2.0;
        let display_centre = display_offset.coord.x + display_size.coord.x / 2.0;

        // The measured notch is half a point off-centre on a 1512pt panel.
        assert!(
            (notch_centre - display_centre).abs() < 2.0,
            "notch centre {notch_centre} vs display centre {display_centre}"
        );
    }

    #[test]
    fn keeps_its_proportions_relative_to_the_display() {
        let project = ProjectConfiguration::default();
        let placement = place(&project, &no_zoom()).unwrap();
        let display_size = ProjectUniforms::display_size(&options(), &project, SCREEN);

        let width_frac = placement.size[0] as f64 / display_size.coord.x;
        let height_frac = placement.size[1] as f64 / display_size.coord.y;

        assert!((width_frac - NOTCH.width).abs() < 1e-3, "{width_frac}");
        assert!((height_frac - NOTCH.height).abs() < 1e-3, "{height_frac}");
    }

    #[test]
    fn scales_and_translates_with_zoom() {
        let project = ProjectConfiguration::default();
        let unzoomed = place(&project, &no_zoom()).unwrap();

        let zoom = InterpolatedZoom {
            t: 1.0,
            bounds: SegmentBounds::from_amount_center(2.0, ProjectXY::new(0.5, 0.5)),
        };
        let zoomed = place(&project, &zoom).unwrap();

        assert!(
            zoomed.size[0] > unzoomed.size[0] * 1.9,
            "2x zoom should roughly double the notch width: {} -> {}",
            unzoomed.size[0],
            zoomed.size[0]
        );
        assert!(
            zoomed.bounds[1] < unzoomed.bounds[1],
            "zooming into the centre should push the top edge off-frame"
        );
    }

    #[test]
    fn travels_off_frame_when_zoomed_into_the_bottom_right() {
        let project = ProjectConfiguration::default();
        let zoom = InterpolatedZoom {
            t: 1.0,
            bounds: SegmentBounds::from_amount_center(3.0, ProjectXY::new(1.0, 1.0)),
        };

        let placement = place(&project, &zoom).unwrap();
        let output = ProjectUniforms::get_output_size(&options(), &project, SCREEN);

        assert!(
            placement.bounds[3] < 0.0 || placement.bounds[0] > output.0 as f32,
            "notch should leave the frame entirely, got {:?}",
            placement.bounds
        );
    }

    #[test]
    fn disappears_when_the_crop_excludes_the_top_of_the_screen() {
        let mut project = ProjectConfiguration::default();
        project.background.crop = Some(Crop {
            position: ProjectXY::new(0, SCREEN.y / 2),
            size: ProjectXY::new(SCREEN.x, SCREEN.y / 2),
        });

        assert_eq!(place(&project, &no_zoom()), None);
    }

    #[test]
    fn survives_a_crop_that_keeps_the_top_of_the_screen() {
        let mut project = ProjectConfiguration::default();
        project.background.crop = Some(Crop {
            position: ProjectXY::new(0, 0),
            size: ProjectXY::new(SCREEN.x, SCREEN.y / 2),
        });

        let placement = place(&project, &no_zoom()).expect("notch is still visible");
        assert!(placement.size[0] > 0.0 && placement.size[1] > 0.0);
    }

    #[test]
    fn partial_crop_preserves_source_coordinates() {
        let notch_mid_x = ((NOTCH.x + NOTCH.width / 2.0) * SCREEN.x as f64).round() as u32;
        let notch_mid_y = (NOTCH.height * SCREEN.y as f64 / 2.0).round() as u32;
        let mut project = ProjectConfiguration::default();
        project.background.crop = Some(Crop {
            position: ProjectXY::new(notch_mid_x, notch_mid_y),
            size: ProjectXY::new(SCREEN.x - notch_mid_x, SCREEN.y - notch_mid_y),
        });

        let placement = place(&project, &no_zoom()).unwrap();

        assert!((placement.source_crop[0] - 0.5).abs() < 0.01);
        assert!((placement.source_crop[1] - 0.5).abs() < 0.01);
        assert_eq!(placement.source_crop[2..], [1.0, 1.0]);
        assert!((placement.size[0] / placement.full_size[0] - 0.5).abs() < 0.01);
        assert!((placement.size[1] / placement.full_size[1] - 0.5).abs() < 0.01);
    }

    #[test]
    fn padding_shrinks_the_notch_with_the_display() {
        let mut project = ProjectConfiguration::default();
        let unpadded = place(&project, &no_zoom()).unwrap();

        project.background.padding = 40.0;
        let padded = place(&project, &no_zoom()).unwrap();

        assert!(
            padded.size[0] < unpadded.size[0],
            "padded notch {padded:?} should be narrower than {unpadded:?}"
        );
    }
}

#[cfg(test)]
mod project_uniforms_tests {
    use super::*;
    use cap_project::{BackgroundSource, CursorMoveEvent};

    #[test]
    fn export_layer_filter_check_counts_every_feature_that_can_need_one() {
        let options = RenderOptions {
            camera_size: None,
            screen_size: XY::new(1920, 1080),
            preserve_screen_alpha: false,
        };
        let screens = [options.screen_size];
        let check = |project: &ProjectConfiguration, has_camera: bool, software_adapter: bool| {
            export_may_need_layer_filters(
                &options,
                project,
                XY::new(1920, 1080),
                &screens,
                has_camera,
                software_adapter,
            )
        };
        let plain = ProjectConfiguration::default();
        assert!(!check(&plain, false, false));

        let mut enhanced = plain.clone();
        enhanced.screen_enhancement = cap_project::ScreenEnhancement::on();
        assert!(check(&enhanced, false, false));
        // Software adapters never enhance.
        assert!(!check(&enhanced, false, true));

        assert!(check(&plain, true, false));
        let mut hidden_camera = plain.clone();
        hidden_camera.camera.hide = true;
        assert!(!check(&hidden_camera, true, false));

        let mut framed = plain.clone();
        framed.background.frame = Some(FrameConfiguration {
            style: FrameStyle::Browser,
            ..Default::default()
        });
        assert!(check(&framed, false, false));

        let with_timeline = |timeline: serde_json::Value| {
            let mut project = plain.clone();
            project.timeline = Some(serde_json::from_value(timeline).expect("timeline"));
            project
        };
        let empty = with_timeline(serde_json::json!({ "segments": [], "zoomSegments": [] }));
        assert!(!check(&empty, false, false));
        assert!(check(
            &with_timeline(serde_json::json!({
                "segments": [], "zoomSegments": [],
                "sceneSegments": [{
                    "start": 2.0, "end": 5.0, "mode": "cameraOnly",
                    "transitionIn": 0.3, "transitionOut": 0.3
                }]
            })),
            false,
            false
        ));
        let mut styled = empty.clone();
        let timeline = styled.timeline.as_mut().expect("timeline");
        timeline.style_segments.push(Default::default());
        assert!(check(&styled, false, false));
        // Images and shapes draw with their own layers.
        let mut overlaid = empty.clone();
        let timeline = overlaid.timeline.as_mut().expect("timeline");
        timeline.image_segments.push(Default::default());
        timeline.shape_segments.push(Default::default());
        assert!(!check(&overlaid, false, false));
    }

    /// The editor's layers draw the same frames as main's while the project
    /// changes under one session: a crop, a zoom with zoom blur, padding, the
    /// preview quality, and Enhance in the paused preview.
    #[tokio::test]
    async fn editor_layers_draw_the_same_frames_through_live_changes() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(800, 600);
        constants.options.screen_size = size;
        let mut rgba = Vec::with_capacity((size.x * size.y * 4) as usize);
        for y in 0..size.y {
            for x in 0..size.x {
                let ink = (x / 3 + y / 5) % 4 == 0 || (x % 41 < 2 && y % 7 < 5);
                let v = if ink { 30 } else { 225 };
                rgba.extend_from_slice(&[v, (x % 256) as u8, (y % 256) as u8, 255]);
            }
        }
        let source = DecodedFrame::new(rgba, size.x, size.y);
        let events = CursorEvents::default();
        let adapter = constants._adapter.get_info();
        let mut editor_renderer = FrameRenderer::new(&constants);
        let mut main_renderer = FrameRenderer::new(&constants);
        let mut editor_layers = RendererLayers::new_for_editor(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
            &adapter,
        );
        let mut main_layers = RendererLayers::new_with_options(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
        );
        let zoom_segment = cap_project::ZoomSegment {
            start: 0.5,
            end: 1.5,
            amount: 2.0,
            mode: cap_project::ZoomMode::Manual { x: 0.3, y: 0.4 },
            glide_direction: Default::default(),
            glide_speed: 0.5,
            instant_animation: false,
            in_speed: 1.0,
            out_speed: 1.0,
            instant_in: false,
            instant_out: false,
            separate_transition_speeds: false,
            edge_snap_ratio: 0.25,
        };
        let full = XY::new(936, 702);
        let half = XY::new(468, 351);
        let steps: [(&str, XY<u32>, u32, fn(&mut ProjectConfiguration), bool); 8] = [
            ("full quality", full, 6, |_| {}, false),
            (
                "crop",
                full,
                12,
                |project| {
                    project.background.crop = Some(Crop {
                        position: XY::new(100, 80),
                        size: XY::new(500, 400),
                    });
                },
                false,
            ),
            ("half quality", half, 18, |_| {}, false),
            (
                "padding",
                full,
                24,
                |project| project.background.padding = 20.0,
                false,
            ),
            (
                "zooming in, with zoom blur",
                full,
                18,
                |project| project.screen_motion_blur = 1.0,
                true,
            ),
            ("zoomed in", half, 36, |_| {}, true),
            (
                "Enhance in the paused preview",
                full,
                36,
                |project| project.screen_enhancement = cap_project::ScreenEnhancement::on(),
                true,
            ),
            (
                "Enhance off again",
                full,
                6,
                |project| project.screen_enhancement = Default::default(),
                false,
            ),
        ];
        let mut project = ProjectConfiguration::default();
        for (step, resolution_base, frame_number, change, zoomed) in steps {
            change(&mut project);
            let mut timeline: cap_project::TimelineConfiguration =
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": 2.0, "timescale": 1.0 }],
                    "zoomSegments": []
                }))
                .expect("timeline");
            if zoomed {
                timeline.zoom_segments.push(zoom_segment.clone());
            }
            project.timeline = Some(timeline);
            let zoom = ZoomTransformTimeline::from_project(&project, &events, 2.0, size);
            let project_arc = Arc::new(project.clone());
            let time = frame_number as f32 / 30.0;
            let frames = DecodedSegmentFrames {
                screen_size: size,
                screen_frame: Some(source.clone()),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let uniforms = |constants: &RenderVideoConstants| {
                let uniforms = ProjectUniforms::new(
                    constants,
                    &project_arc,
                    frame_number,
                    30,
                    resolution_base,
                    &events,
                    &frames,
                    2.0,
                    &zoom,
                );
                if step.starts_with("Enhance in") {
                    uniforms.with_quality(RenderQuality::PausedPreview)
                } else {
                    uniforms
                }
            };
            let edited = editor_renderer
                .render_immediate(
                    frames.clone(),
                    uniforms(&constants),
                    &events,
                    true,
                    &mut editor_layers,
                )
                .await
                .expect("editor frame");
            let main = main_renderer
                .render_immediate(
                    frames.clone(),
                    uniforms(&constants),
                    &events,
                    true,
                    &mut main_layers,
                )
                .await
                .expect("main frame");
            assert!(edited.data == main.data, "{step}: preview pixels changed");
        }
    }

    /// The export check against the uniforms the screen really gets: a
    /// project it clears draws no frame with a layer filter, and it counts a
    /// screen drawn more than 2x smaller than its source as needing one.
    #[tokio::test]
    async fn export_layer_filter_check_matches_the_screen_uniforms() {
        let mut constants = cursor_test_constants().await;
        let cursor = CursorEvents::default();
        let (mut cleared, mut flagged) = (0, 0);
        for (screen, base) in [
            ((1280, 720), (1920, 1080)),
            ((1920, 1080), (1920, 1080)),
            ((2880, 1800), (1920, 1080)),
            ((3024, 1964), (1920, 1080)),
            ((3840, 2160), (1920, 1080)),
            ((3840, 2160), (1280, 720)),
            ((1920, 1080), (640, 360)),
            ((2560, 1600), (854, 480)),
            ((1920, 1080), (3840, 2160)),
        ] {
            let screen_size = XY::new(screen.0, screen.1);
            let resolution_base = XY::new(base.0, base.1);
            constants.options.screen_size = screen_size;
            for padding in [0.0, 10.0, 40.0] {
                for aspect in [
                    None,
                    Some(AspectRatio::Wide),
                    Some(AspectRatio::Vertical),
                    Some(AspectRatio::Square),
                ] {
                    for half_crop in [false, true] {
                        for position in [None, Some(XY::new(0.3, 0.6))] {
                            let mut project = ProjectConfiguration::default();
                            project.background.padding = padding;
                            project.aspect_ratio = aspect.clone();
                            project.background.display_position = position;
                            project.background.crop = half_crop.then(|| Crop {
                                position: XY::new(screen.0 / 4, screen.1 / 4),
                                size: XY::new(screen.0 / 2, screen.1 / 2),
                            });
                            let may_need = export_may_need_layer_filters(
                                &constants.options,
                                &project,
                                resolution_base,
                                &[screen_size],
                                false,
                                true,
                            );
                            let frames = DecodedSegmentFrames {
                                screen_size,
                                screen_frame: None,
                                camera_frame: None,
                                segment_time: 1.0,
                                recording_time: 1.0,
                                segment_has_camera: false,
                                display_placeholder: false,
                            };
                            let zoom = ZoomTransformTimeline::from_project(
                                &project,
                                &cursor,
                                2.0,
                                screen_size,
                            );
                            let display = ProjectUniforms::new(
                                &constants,
                                &Arc::new(project),
                                30,
                                30,
                                resolution_base,
                                &cursor,
                                &frames,
                                2.0,
                                &zoom,
                            )
                            .display;
                            let shrink = (0..2)
                                .map(|axis| {
                                    (display.crop_bounds[axis + 2] - display.crop_bounds[axis])
                                        / display.target_size[axis]
                                })
                                .fold(0.0f32, f32::max);
                            let case = format!(
                                "{screen:?} into {base:?}, padding {padding}, {aspect:?}, half crop {half_crop}, position {position:?}: shrink {shrink}"
                            );
                            assert!(may_need || !display.uses_layer_filters(), "{case}");
                            if (shrink - 2.0).abs() > 0.02 {
                                assert_eq!(may_need, shrink > 2.0, "{case}");
                            }
                            if may_need {
                                flagged += 1;
                            } else {
                                cleared += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(
            cleared > 50 && flagged > 50,
            "cleared {cleared}, flagged {flagged}"
        );
    }

    async fn cursor_test_constants() -> RenderVideoConstants {
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "mixed-aspect-cursor",
            "display": { "path": "display.mp4", "fps": 30 },
            "camera": null,
            "audio": null,
            "cursor": null
        }))
        .unwrap();
        let meta = recording_meta.studio_meta().unwrap().clone();
        let screen_size = XY::new(1600, 900);
        RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size,
                camera_size: None,
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn raw_precomputed_cursor_preserves_rendered_pixels() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        let events = CursorEvents {
            moves: vec![
                cursor_move(0.0, 0.1, 0.5),
                cursor_move(0.0, 0.2, 0.5),
                cursor_move(250.0, 0.3, 0.4),
                cursor_move(800.0, 0.8, 0.6),
                cursor_move(1500.0, 0.4, 0.3),
                cursor_move(1800.0, 0.6, 0.5),
            ],
            clicks: vec![cap_project::CursorClickEvent {
                active_modifiers: Vec::new(),
                cursor_num: 0,
                cursor_id: "primary".to_string(),
                time_ms: 300.0,
                down: true,
            }],
        };
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        for base_raw in [true, false] {
            let mut project = ProjectConfiguration::default();
            project.cursor.raw = base_raw;
            project.cursor.set_cursor_type(CursorType::Circle);
            project.cursor.motion_blur = 0.6;
            project.cursor.rotation_amount = 1.0;
            project.cursor.stop_movement_in_last_seconds = Some(0.5);
            project.cursor.ripple.enabled = true;
            project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": 2.0, "timescale": 1.0 }],
                    "zoomSegments": []
                }))
                .unwrap(),
            );
            if !base_raw {
                let mut style_cursor = project.cursor.clone();
                style_cursor.raw = true;
                project.timeline = Some(
                    serde_json::from_value(serde_json::json!({
                        "segments": [{ "start": 0.0, "end": 2.0, "timescale": 1.0 }],
                        "zoomSegments": [],
                        "styleSegments": [{
                            "start": 0.0, "end": 2.0,
                            "overrides": { "cursor": style_cursor }
                        }]
                    }))
                    .unwrap(),
                );
            }
            let cursor = PrecomputedCursorTimeline::new(
                &events,
                (!base_raw).then_some(SpringMassDamperSimulationConfig {
                    tension: project.cursor.tension,
                    mass: project.cursor.mass,
                    friction: project.cursor.friction,
                }),
                Some(project.cursor.click_spring_config()),
            );
            let zoom = ZoomTransformTimeline::from_project(&project, &events, 2.0, size);
            let project = Arc::new(project);
            let mut legacy_renderer = FrameRenderer::new(&constants);
            let mut indexed_renderer = FrameRenderer::new(&constants);
            let mut hidden_renderer = FrameRenderer::new(&constants);
            let mut legacy_layers = RendererLayers::new(&constants.device, &constants.queue);
            let mut indexed_layers = RendererLayers::new(&constants.device, &constants.queue);
            let mut hidden_layers = RendererLayers::new(&constants.device, &constants.queue);
            for frame_number in [0, 24, 36, 75, 105] {
                let time = frame_number as f32 / 60.0;
                let frames = DecodedSegmentFrames {
                    screen_size: size,
                    screen_frame: Some(source.clone()),
                    camera_frame: None,
                    segment_time: time,
                    recording_time: time,
                    segment_has_camera: false,
                    display_placeholder: false,
                };
                let legacy = ProjectUniforms::new(
                    &constants,
                    &project,
                    frame_number,
                    60,
                    size,
                    &events,
                    &frames,
                    2.0,
                    &zoom,
                );
                let indexed = ProjectUniforms::new_with_precomputed_cursor(
                    &constants,
                    &project,
                    frame_number,
                    60,
                    size,
                    &events,
                    &frames,
                    2.0,
                    &zoom,
                    &cursor,
                );
                let legacy = legacy_renderer
                    .render_immediate(frames.clone(), legacy, &events, true, &mut legacy_layers)
                    .await
                    .unwrap();
                let indexed = indexed_renderer
                    .render_immediate(frames.clone(), indexed, &events, true, &mut indexed_layers)
                    .await
                    .unwrap();
                assert!(
                    legacy.data == indexed.data,
                    "raw={base_raw} frame={frame_number}: rendered cursor pixels changed"
                );
                if frame_number == 24 {
                    let mut hidden = ProjectUniforms::new(
                        &constants,
                        &project,
                        frame_number,
                        60,
                        size,
                        &events,
                        &frames,
                        2.0,
                        &zoom,
                    );
                    Arc::make_mut(&mut hidden.project).cursor.hide = true;
                    let hidden = hidden_renderer
                        .render_immediate(frames, hidden, &events, true, &mut hidden_layers)
                        .await
                        .unwrap();
                    assert!(
                        legacy.data != hidden.data,
                        "raw={base_raw}: the fixture must draw a cursor"
                    );
                }
            }
        }
    }

    #[tokio::test]
    #[ignore]
    async fn benchmark_raw_cursor_uniform_preparation() {
        use std::hint::black_box;

        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        println!("raw_uniforms adapter={}", constants.adapter_name());
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        for duration_secs in [60, 600, 3600] {
            let mut project = ProjectConfiguration::default();
            project.cursor.raw = true;
            project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": duration_secs, "timescale": 1.0 }],
                    "zoomSegments": []
                }))
                .unwrap(),
            );
            let project = Arc::new(project);
            let events = CursorEvents {
                moves: (0..=duration_secs * 60)
                    .map(|index| {
                        cursor_move(
                            index as f64 * 1000.0 / 60.0,
                            (index % 479) as f64 / 479.0,
                            (index % 283) as f64 / 283.0,
                        )
                    })
                    .collect(),
                clicks: Vec::new(),
            };
            let cursor = PrecomputedCursorTimeline::new(&events, None, None);
            let zoom =
                ZoomTransformTimeline::from_project(&project, &events, duration_secs as f64, size);
            let mut samples = Vec::new();
            for index in 0..544 {
                let frame_number = (duration_secs - 3) * 60 + index % 120;
                let time = frame_number as f32 / 60.0;
                let frames = DecodedSegmentFrames {
                    screen_size: size,
                    screen_frame: Some(source.clone()),
                    camera_frame: None,
                    segment_time: time,
                    recording_time: time,
                    segment_has_camera: false,
                    display_placeholder: false,
                };
                let started = Instant::now();
                let uniforms = ProjectUniforms::new_with_precomputed_cursor(
                    black_box(&constants),
                    black_box(&project),
                    black_box(frame_number),
                    60,
                    size,
                    black_box(&events),
                    black_box(&frames),
                    duration_secs as f64,
                    black_box(&zoom),
                    black_box(&cursor),
                );
                let elapsed = started.elapsed().as_secs_f64() * 1e6;
                drop(black_box(uniforms));
                if index >= 32 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            println!(
                "raw_uniforms duration_secs={duration_secs} moves={} frames={} p50_us={:.3} p95_us={:.3}",
                events.moves.len(),
                samples.len(),
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100],
            );
        }
    }

    #[tokio::test]
    async fn raw_cursor_event_order_preserves_preview_uniforms_and_pixels() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        let click = |time_ms: f64, down: bool| cap_project::CursorClickEvent {
            active_modifiers: Vec::new(),
            cursor_num: 0,
            cursor_id: "primary".to_string(),
            time_ms,
            down,
        };
        let mut seed = 0x9e37_79b9_u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        let mut random_time = 0.0;
        let random_moves = (0..400)
            .map(|index| {
                if next() % 4 != 0 {
                    random_time += f64::from(next() % 40);
                }
                let mut event = cursor_move(
                    random_time,
                    f64::from(next() % 1000) / 1000.0,
                    f64::from(next() % 1000) / 1000.0,
                );
                event.cursor_id = (index / 37 % 3).to_string();
                event
            })
            .collect::<Vec<_>>();
        let mut click_time = 0.0;
        let random_clicks = (0..40)
            .map(|index| {
                click_time += f64::from(next() % 400);
                click(click_time, index % 2 == 0)
            })
            .collect::<Vec<_>>();
        let mut unordered_moves = random_moves.clone();
        unordered_moves.swap(120, 121);
        unordered_moves.swap(10, 300);
        let mut unordered_clicks = random_clicks.clone();
        unordered_clicks.swap(3, 30);
        let cases = [
            CursorEvents {
                moves: random_moves.clone(),
                clicks: random_clicks.clone(),
            },
            CursorEvents {
                moves: unordered_moves,
                clicks: unordered_clicks,
            },
            CursorEvents {
                moves: vec![
                    cursor_move(0.0, 0.1, 0.5),
                    cursor_move(0.0, 0.2, 0.5),
                    cursor_move(250.0, 0.3, 0.4),
                    cursor_move(250.0, 0.35, 0.45),
                    cursor_move(800.0, 0.8, 0.6),
                ],
                clicks: vec![click(250.0, true), click(250.0, false), click(260.0, true)],
            },
            CursorEvents {
                moves: Vec::new(),
                clicks: random_clicks,
            },
        ];
        let mut project = ProjectConfiguration::default();
        project.cursor.raw = true;
        project.cursor.set_cursor_type(CursorType::Circle);
        project.cursor.motion_blur = 0.6;
        project.cursor.rotation_amount = 1.0;
        project.cursor.hide_when_idle = true;
        project.cursor.hide_when_idle_delay = 0.5;
        project.cursor.stop_movement_in_last_seconds = Some(0.5);
        project.cursor.ripple.enabled = true;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0 }],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        let project = Arc::new(project);
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        let mut linear_renderer = FrameRenderer::new(&constants);
        let mut ordered_renderer = FrameRenderer::new(&constants);
        let mut linear_layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut ordered_layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut ordered_cases = 0;
        for events in &cases {
            let order = CursorEventOrder::new(events);
            if order != CursorEventOrder::default() {
                ordered_cases += 1;
            }
            let zoom = ZoomTransformTimeline::from_project(&project, events, 10.0, size);
            let event_frames = events
                .moves
                .iter()
                .map(|event| event.time_ms)
                .chain(events.clicks.iter().map(|click| click.time_ms))
                .step_by(7)
                .map(|time_ms| (time_ms * 60.0 / 1000.0) as u32);
            for frame_number in [0, 1, 15, 16, 48, 120, 300, 599]
                .into_iter()
                .chain(event_frames)
            {
                let time = frame_number as f32 / 60.0;
                let frames = DecodedSegmentFrames {
                    screen_size: size,
                    screen_frame: Some(source.clone()),
                    camera_frame: None,
                    segment_time: time,
                    recording_time: time,
                    segment_has_camera: false,
                    display_placeholder: false,
                };
                let linear = ProjectUniforms::new(
                    &constants,
                    &project,
                    frame_number,
                    60,
                    size,
                    events,
                    &frames,
                    10.0,
                    &zoom,
                );
                let ordered = ProjectUniforms::new_with_cursor_event_order(
                    &constants,
                    &project,
                    frame_number,
                    60,
                    size,
                    events,
                    &frames,
                    10.0,
                    &zoom,
                    order,
                );
                assert_eq!(ordered.cursor_event_order, order);
                let mut neutral = ordered.clone();
                neutral.cursor_event_order = CursorEventOrder::default();
                assert_eq!(
                    format!("{linear:?}"),
                    format!("{neutral:?}"),
                    "frame={frame_number}: uniforms changed"
                );
                let linear = linear_renderer
                    .render_immediate(frames.clone(), linear, events, true, &mut linear_layers)
                    .await
                    .unwrap();
                let ordered = ordered_renderer
                    .render_immediate(frames, ordered, events, true, &mut ordered_layers)
                    .await
                    .unwrap();
                assert!(
                    linear.data == ordered.data,
                    "frame={frame_number}: rendered cursor pixels changed"
                );
            }
        }
        assert_eq!(ordered_cases, 3);
    }

    #[tokio::test]
    #[ignore]
    async fn benchmark_raw_cursor_preview_uniforms() {
        use std::hint::black_box;

        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        for duration_secs in [60, 600, 3600] {
            let mut project = ProjectConfiguration::default();
            project.cursor.raw = true;
            project.cursor.ripple.enabled = true;
            project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": duration_secs, "timescale": 1.0 }],
                    "zoomSegments": []
                }))
                .unwrap(),
            );
            let project = Arc::new(project);
            let events = CursorEvents {
                moves: (0..=duration_secs * 60)
                    .map(|index| {
                        cursor_move(
                            index as f64 * 1000.0 / 60.0,
                            (index % 479) as f64 / 479.0,
                            (index % 283) as f64 / 283.0,
                        )
                    })
                    .collect(),
                clicks: (0..duration_secs * 2)
                    .map(|index| cap_project::CursorClickEvent {
                        active_modifiers: Vec::new(),
                        cursor_num: 0,
                        cursor_id: "primary".to_string(),
                        time_ms: index as f64 * 500.0,
                        down: index % 2 == 0,
                    })
                    .collect(),
            };
            let started = Instant::now();
            let order = CursorEventOrder::new(black_box(&events));
            let order_us = started.elapsed().as_secs_f64() * 1e6;
            assert_eq!(
                order,
                CursorEventOrder {
                    moves: true,
                    clicks: true,
                    visibility_breaks: false,
                }
            );
            let zoom =
                ZoomTransformTimeline::from_project(&project, &events, duration_secs as f64, size);
            for workload in ["middle", "end"] {
                let mut baseline = Vec::new();
                let mut optimized = Vec::new();
                for index in 0..544u32 {
                    let frame_number = match workload {
                        "middle" => duration_secs * 30,
                        _ => (duration_secs - 3) * 60,
                    } + index % 120;
                    let time = frame_number as f32 / 60.0;
                    let frames = DecodedSegmentFrames {
                        screen_size: size,
                        screen_frame: Some(source.clone()),
                        camera_frame: None,
                        segment_time: time,
                        recording_time: time,
                        segment_has_camera: false,
                        display_placeholder: false,
                    };
                    let old = || {
                        ProjectUniforms::new(
                            black_box(&constants),
                            black_box(&project),
                            black_box(frame_number),
                            60,
                            size,
                            black_box(&events),
                            black_box(&frames),
                            duration_secs as f64,
                            black_box(&zoom),
                        )
                    };
                    let new = || {
                        ProjectUniforms::new_with_cursor_event_order(
                            black_box(&constants),
                            black_box(&project),
                            black_box(frame_number),
                            60,
                            size,
                            black_box(&events),
                            black_box(&frames),
                            duration_secs as f64,
                            black_box(&zoom),
                            black_box(order),
                        )
                    };
                    let measure = |build: &dyn Fn() -> ProjectUniforms| {
                        let started = Instant::now();
                        let uniforms = build();
                        (started.elapsed().as_secs_f64() * 1e6, uniforms)
                    };
                    let ((old_us, old_uniforms), (new_us, new_uniforms)) = if index % 2 == 0 {
                        (measure(&old), measure(&new))
                    } else {
                        let new = measure(&new);
                        (measure(&old), new)
                    };
                    let mut neutral = new_uniforms;
                    neutral.cursor_event_order = CursorEventOrder::default();
                    assert!(old_uniforms.interpolated_cursor.is_some());
                    assert_eq!(format!("{old_uniforms:?}"), format!("{neutral:?}"));
                    if index >= 32 {
                        baseline.push(old_us);
                        optimized.push(new_us);
                    }
                }
                baseline.sort_by(f64::total_cmp);
                optimized.sort_by(f64::total_cmp);
                let p50 = baseline.len() / 2;
                let p95 = baseline.len() * 95 / 100;
                println!(
                    "raw_preview_uniforms duration_secs={duration_secs} workload={workload} moves={} clicks={} frames={} order_setup_us={order_us:.3} baseline_p50_us={:.3} baseline_p95_us={:.3} optimized_p50_us={:.3} optimized_p95_us={:.3}",
                    events.moves.len(),
                    events.clicks.len(),
                    baseline.len(),
                    baseline[p50],
                    baseline[p95],
                    optimized[p50],
                    optimized[p95],
                );
            }
        }
    }

    #[tokio::test]
    async fn ordered_cursor_event_lookups_preserve_rendered_pixels() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        let events = CursorEvents {
            moves: [0.0, 100.0, 200.0, 300.0, 3000.0, 3050.0, 3100.0]
                .into_iter()
                .enumerate()
                .map(|(index, time)| cursor_move(time, 0.3 + index as f64 * 0.05, 0.5))
                .collect(),
            clicks: [
                (150.0, true),
                (230.0, false),
                (3060.0, true),
                (3120.0, false),
            ]
            .into_iter()
            .map(|(time_ms, down)| cap_project::CursorClickEvent {
                active_modifiers: Vec::new(),
                cursor_num: 0,
                cursor_id: "primary".to_string(),
                time_ms,
                down,
            })
            .collect(),
        };
        let mut project = ProjectConfiguration::default();
        project.cursor.set_cursor_type(CursorType::Circle);
        project.cursor.hide_when_idle = true;
        project.cursor.hide_when_idle_delay = 0.5;
        project.cursor.ripple.enabled = true;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0 }],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        let cursor = PrecomputedCursorTimeline::new(
            &events,
            Some(SpringMassDamperSimulationConfig {
                tension: project.cursor.tension,
                mass: project.cursor.mass,
                friction: project.cursor.friction,
            }),
            Some(project.cursor.click_spring_config()),
        );
        assert_eq!(
            cursor.event_order(),
            CursorEventOrder {
                moves: true,
                clicks: true,
                visibility_breaks: false,
            }
        );
        let zoom = ZoomTransformTimeline::from_project(&project, &events, 4.0, size);
        let project = Arc::new(project);
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        let mut ordered_renderer = FrameRenderer::new(&constants);
        let mut linear_renderer = FrameRenderer::new(&constants);
        let mut ordered_layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut linear_layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut distinct_frames = std::collections::HashSet::new();
        for frame_number in [10, 12, 14, 18, 54, 60, 66, 72, 120, 181, 184, 188, 192, 200] {
            let time = frame_number as f32 / 60.0;
            let frames = DecodedSegmentFrames {
                screen_size: size,
                screen_frame: Some(source.clone()),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let ordered = ProjectUniforms::new_with_precomputed_cursor(
                &constants,
                &project,
                frame_number,
                60,
                size,
                &events,
                &frames,
                4.0,
                &zoom,
                &cursor,
            );
            let mut linear = ordered.clone();
            linear.cursor_event_order = CursorEventOrder::default();
            linear.click_ripples = collect_click_ripples(
                &project,
                &events,
                f64::from(time) * 1000.0,
                None,
                &|time| cursor.interpolate(time),
                false,
            );
            let ordered = ordered_renderer
                .render_immediate(frames.clone(), ordered, &events, true, &mut ordered_layers)
                .await
                .unwrap();
            let linear = linear_renderer
                .render_immediate(frames, linear, &events, true, &mut linear_layers)
                .await
                .unwrap();
            assert!(
                ordered.data == linear.data,
                "frame={frame_number}: rendered cursor pixels changed"
            );
            distinct_frames.insert(ordered.data);
        }
        assert!(distinct_frames.len() > 8);
    }

    #[tokio::test]
    async fn cursor_visibility_break_leaves_no_pixels_after_a_right_edge_exit() {
        let directory = tempfile::tempdir().unwrap();
        image::RgbaImage::from_pixel(52, 52, image::Rgba([255, 30, 30, 255]))
            .save(directory.path().join("pointer.png"))
            .unwrap();
        let mut recording: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "cursor-exit",
            "segments": [{ "display": { "path": "display.mp4", "fps": 60 } }],
            "cursors": {
                "primary": { "imagePath": "pointer.png", "hotspot": { "x": 0.5, "y": 0.5 } }
            }
        }))
        .unwrap();
        recording.project_path = directory.path().to_path_buf();
        let size = XY::new(640, 360);
        let meta = recording.studio_meta().unwrap().clone();
        let constants = RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: size,
                camera_size: None,
                preserve_screen_alpha: false,
            },
            recording,
            meta,
        )
        .await
        .unwrap();
        let events = CursorEvents {
            moves: vec![
                cursor_move(0.0, 0.999, 0.8),
                cursor_move(995.0, 0.999, 0.8),
                cursor_move(1000.0, -1.0, -1.0),
            ],
            clicks: vec![],
        };
        let mut project = ProjectConfiguration::default();
        project.background.padding = 0.0;
        project.cursor.use_svg = false;
        let cursor = PrecomputedCursorTimeline::from_project(&events, &[], &project);
        let zoom = ZoomTransformTimeline::from_project(&project, &events, 2.0, size);
        let project = Arc::new(project);
        let source = DecodedFrame::new([160, 160, 160, 255].repeat(640 * 360), size.x, size.y);
        let mut renderer = FrameRenderer::new(&constants);
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut render = async |frame_number: u32, hide: bool| {
            let time = frame_number as f32 / 60.0;
            let frames = DecodedSegmentFrames {
                screen_size: size,
                screen_frame: Some(source.clone()),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let mut uniforms = ProjectUniforms::new_with_precomputed_cursor(
                &constants,
                &project,
                frame_number,
                60,
                size,
                &events,
                &frames,
                2.0,
                &zoom,
                &cursor,
            );
            Arc::make_mut(&mut uniforms.project).cursor.hide = hide;
            renderer
                .render_immediate(frames, uniforms, &events, true, &mut layers)
                .await
                .unwrap()
                .data
        };
        for frame in [0, 57, 59, 60, 61, 63, 66, 69] {
            let with_cursor = render(frame, false).await;
            let without_cursor = render(frame, true).await;
            assert_eq!(with_cursor != without_cursor, frame < 60, "frame {frame}");
        }
    }

    #[tokio::test]
    async fn idle_hidden_cursor_never_flashes_while_resuming() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        // The pointer rests until 3s, then resumes. A move to the exact same
        // position is a shape change, not movement, so the resume changes the
        // recorded position, by far less than the f32 the cursor is drawn at
        // resolves, so every frame draws the circle in the same place.
        let events = CursorEvents {
            moves: [(0.0, 0.5), (3000.0, 0.5 + 1e-9), (3050.0, 0.5 + 2e-9)]
                .into_iter()
                .map(|(time, x)| cursor_move(time, x, 0.5))
                .collect(),
            clicks: Vec::new(),
        };
        let mut project = ProjectConfiguration::default();
        project.cursor.raw = true;
        project.cursor.set_cursor_type(CursorType::Circle);
        project.cursor.hide_when_idle = true;
        project.cursor.hide_when_idle_delay = 0.5;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0 }],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        let cursor = PrecomputedCursorTimeline::new(&events, None, None);
        let zoom = ZoomTransformTimeline::from_project(&project, &events, 4.0, size);
        let mut hidden_project = project.clone();
        hidden_project.cursor.hide = true;
        let project = Arc::new(project);
        let hidden_project = Arc::new(hidden_project);
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        let mut renderer = FrameRenderer::new(&constants);
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        let mut render = async |project: &Arc<ProjectConfiguration>, frame_number: u32| {
            let time = frame_number as f32 / 60.0;
            let frames = DecodedSegmentFrames {
                screen_size: size,
                screen_frame: Some(source.clone()),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let uniforms = ProjectUniforms::new_with_precomputed_cursor(
                &constants,
                project,
                frame_number,
                60,
                size,
                &events,
                &frames,
                4.0,
                &zoom,
                &cursor,
            );
            renderer
                .render_immediate(frames, uniforms, &events, true, &mut layers)
                .await
                .unwrap()
                .data
        };
        let background = render(&hidden_project, 180).await;
        let mut coverage = Vec::new();
        for frame_number in 160..=212 {
            let frame = render(&project, frame_number).await;
            let drawn: u64 = frame
                .iter()
                .zip(background.iter())
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            coverage.push((frame_number, drawn));
        }
        assert_eq!(coverage[0].1, 0, "the cursor must start idle-hidden");
        let full = coverage.last().unwrap().1;
        assert!(full > 0, "the fixture must draw a cursor");
        for pair in coverage.windows(2) {
            assert!(
                pair[1].1 >= pair[0].1,
                "cursor coverage fell from {} at frame {} to {} at frame {}",
                pair[0].1,
                pair[0].0,
                pair[1].1,
                pair[1].0,
            );
        }
        let at_resume = coverage.iter().find(|(frame, _)| *frame == 180).unwrap().1;
        assert_eq!(
            at_resume, full,
            "the cursor must be fully visible when it moves"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn benchmark_idle_cursor_frame_preparation() {
        let mut constants = cursor_test_constants().await;
        let size = XY::new(320, 180);
        constants.options.screen_size = size;
        println!("idle_cursor adapter={}", constants.adapter_name());
        let source = DecodedFrame::new(vec![160; 320 * 180 * 4], size.x, size.y);
        for duration_secs in [60u32, 600, 3600] {
            let mut project = ProjectConfiguration::default();
            project.cursor.set_cursor_type(CursorType::Circle);
            project.cursor.hide_when_idle = true;
            project.cursor.ripple.enabled = true;
            project.timeline = Some(
                serde_json::from_value(serde_json::json!({
                    "segments": [{ "start": 0.0, "end": duration_secs, "timescale": 1.0 }],
                    "zoomSegments": []
                }))
                .unwrap(),
            );
            let periods = duration_secs / 6;
            let events = CursorEvents {
                moves: (0..periods)
                    .flat_map(|period| {
                        (0..240).map(move |index| {
                            cursor_move(
                                f64::from(period) * 6000.0 + f64::from(index) * 1000.0 / 60.0,
                                f64::from((period * 240 + index) % 479) / 479.0,
                                f64::from((period * 240 + index) % 283) / 283.0,
                            )
                        })
                    })
                    .collect(),
                clicks: (0..periods)
                    .flat_map(|period| {
                        [1000.0, 1080.0, 3000.0, 3080.0]
                            .into_iter()
                            .enumerate()
                            .map(move |(index, offset)| cap_project::CursorClickEvent {
                                active_modifiers: Vec::new(),
                                cursor_num: 0,
                                cursor_id: "primary".to_string(),
                                time_ms: f64::from(period) * 6000.0 + offset,
                                down: index % 2 == 0,
                            })
                    })
                    .collect(),
            };
            let cursor = PrecomputedCursorTimeline::new(
                &events,
                Some(SpringMassDamperSimulationConfig {
                    tension: project.cursor.tension,
                    mass: project.cursor.mass,
                    friction: project.cursor.friction,
                }),
                Some(project.cursor.click_spring_config()),
            );
            let zoom = ZoomTransformTimeline::from_project(
                &project,
                &events,
                f64::from(duration_secs),
                size,
            );
            let project = Arc::new(project);
            let mut renderer = FrameRenderer::new(&constants);
            let mut layers = RendererLayers::new(&constants.device, &constants.queue);
            let mut random = 0x9e37_79b9_u32;
            for workload in ["start", "middle", "end", "random_seek"] {
                let mut uniform_samples = Vec::new();
                let mut cursor_samples = Vec::new();
                for index in 0..544u32 {
                    random ^= random << 13;
                    random ^= random >> 17;
                    random ^= random << 5;
                    let period = match workload {
                        "start" => index % 4,
                        "middle" => periods / 2 + index % 4,
                        "end" => periods - 4 + index % 4,
                        _ => random % periods,
                    };
                    let frame_number = period * 360 + 255 + index % 90;
                    let time = frame_number as f32 / 60.0;
                    let frames = DecodedSegmentFrames {
                        screen_size: size,
                        screen_frame: Some(source.clone()),
                        camera_frame: None,
                        segment_time: time,
                        recording_time: time,
                        segment_has_camera: false,
                        display_placeholder: false,
                    };
                    let started = Instant::now();
                    let uniforms = ProjectUniforms::new_with_precomputed_cursor(
                        &constants,
                        &project,
                        frame_number,
                        60,
                        size,
                        &events,
                        &frames,
                        f64::from(duration_secs),
                        &zoom,
                        &cursor,
                    );
                    let uniforms_us = started.elapsed().as_secs_f64() * 1e6;
                    let (_, timings) = renderer
                        .render_immediate_with_timings(frames, uniforms, &events, true, &mut layers)
                        .await
                        .unwrap();
                    if index >= 32 {
                        uniform_samples.push(uniforms_us);
                        cursor_samples.push(timings.cursor_prepare_duration.as_secs_f64() * 1e6);
                    }
                }
                uniform_samples.sort_by(f64::total_cmp);
                cursor_samples.sort_by(f64::total_cmp);
                let percentile =
                    |samples: &[f64], percent: usize| samples[samples.len() * percent / 100];
                println!(
                    "idle_cursor duration_secs={duration_secs} moves={} clicks={} workload={workload} \
                     uniforms_p50_us={:.3} uniforms_p95_us={:.3} \
                     cursor_prepare_p50_us={:.3} cursor_prepare_p95_us={:.3}",
                    events.moves.len(),
                    events.clicks.len(),
                    percentile(&uniform_samples, 50),
                    percentile(&uniform_samples, 95),
                    percentile(&cursor_samples, 50),
                    percentile(&cursor_samples, 95),
                );
            }
        }
    }

    #[tokio::test]
    async fn cursor_tracks_each_clips_display_aspect_ratio() {
        let constants = cursor_test_constants().await;
        let screen_size = constants.options.screen_size;
        let mut project = ProjectConfiguration::default();
        project.background.padding = 0.0;
        let events = CursorEvents::default();
        let zoom_timeline =
            ZoomTransformTimeline::from_project(&project, &events, 1.0, screen_size);

        for (source_size, bounds) in [
            (XY::new(1600, 900), [0.0, 0.0, 1600.0, 900.0]),
            (XY::new(1600, 776), [0.0, 62.0, 1600.0, 838.0]),
            (XY::new(900, 1600), [546.875, 0.0, 1053.125, 900.0]),
            (XY::new(800, 450), [0.0, 0.0, 1600.0, 900.0]),
        ] {
            let mut frames = DecodedSegmentFrames {
                screen_size: source_size,
                screen_frame: Some(DecodedFrame::new(Vec::new(), source_size.x, source_size.y)),
                camera_frame: None,
                segment_time: 0.0,
                recording_time: 0.0,
                segment_has_camera: false,
                display_placeholder: false,
            };
            for decode_display in [true, false] {
                frames.screen_size = if decode_display {
                    screen_size
                } else {
                    source_size
                };
                if !decode_display {
                    frames.screen_frame = None;
                }
                let uniforms = ProjectUniforms::new(
                    &constants,
                    &Arc::new(project.clone()),
                    0,
                    30,
                    screen_size,
                    &events,
                    &frames,
                    1.0,
                    &zoom_timeline,
                );
                for (actual, expected) in uniforms.frame_layout().display.iter().zip(bounds) {
                    assert!((*actual - expected).abs() < 0.001);
                }
                let placement = layers::CursorPlacement {
                    uniforms: &uniforms,
                };

                for position in [
                    XY::new(0.1, 0.1),
                    XY::new(0.5, 0.5),
                    XY::new(0.9, 0.9),
                    XY::new(-0.1, 1.1),
                ] {
                    let (rect, _) = placement.map(
                        position,
                        Coord::new(XY::new(24.0, 36.0)),
                        XY::new(0.25, 0.75),
                        1.0,
                    );
                    let expected = [
                        bounds[0] + position.x as f32 * (bounds[2] - bounds[0]),
                        bounds[1] + position.y as f32 * (bounds[3] - bounds[1]),
                    ];
                    let tip = [rect[0] + 6.0, rect[1] + 27.0];
                    for (axis, (actual, expected)) in tip.iter().zip(expected).enumerate() {
                        assert!(
                            (*actual - expected).abs() < 0.001,
                            "source {source_size:?}, position {position:?}, axis {axis}: {actual} != {expected}",
                        );
                    }
                    assert_eq!(rect[2..], [24.0, 36.0]);
                }
            }
        }
    }

    fn pixel_center(
        frame: &RenderedFrame,
        selected: impl Fn(&[u8], usize, usize) -> bool,
    ) -> XY<f64> {
        let mut sum = XY::new(0.0, 0.0);
        let mut count = 0;
        let mut min = XY::new(frame.width as usize, frame.height as usize);
        let mut max = XY::new(0, 0);
        for (y, row) in frame
            .data
            .chunks_exact(frame.padded_bytes_per_row as usize)
            .take(frame.height as usize)
            .enumerate()
        {
            for (x, pixel) in row.chunks_exact(4).take(frame.width as usize).enumerate() {
                if selected(pixel, x, y) {
                    sum = sum + XY::new(x as f64 + 0.5, y as f64 + 0.5);
                    count += 1;
                    min.x = min.x.min(x);
                    min.y = min.y.min(y);
                    max.x = max.x.max(x);
                    max.y = max.y.max(y);
                }
            }
        }
        eprintln!("selected pixels: count={count}, bounds={min:?}..={max:?}");
        assert!(count > 0, "expected visible pixels");
        sum / count as f64
    }

    fn pixel_selection_mask(
        frame: &RenderedFrame,
        center: XY<f64>,
        selected: impl Fn(&[u8], usize, usize) -> bool,
    ) -> String {
        let x_min = (center.x.max(0.0) as usize).saturating_sub(32);
        let y_min = (center.y.max(0.0) as usize).saturating_sub(32);
        let x_max = (x_min + 64).min(frame.width as usize);
        let y_max = (y_min + 64).min(frame.height as usize);
        let mut mask = format!("region x={x_min}..{x_max}, y={y_min}..{y_max}\n");
        for y in y_min..y_max {
            for x in x_min..x_max {
                let offset = y * frame.padded_bytes_per_row as usize + x * 4;
                mask.push(if selected(&frame.data[offset..offset + 4], x, y) {
                    '#'
                } else {
                    '.'
                });
            }
            mask.push('\n');
        }
        mask
    }

    fn report_pixel_changes(
        label: &str,
        frame: &RenderedFrame,
        base: &RenderedFrame,
        center: XY<f64>,
    ) {
        let mut changed = 0;
        let mut distant = 0;
        let mut max_error = 0;
        let mut samples = Vec::new();
        for (y, row) in frame
            .data
            .chunks_exact(frame.padded_bytes_per_row as usize)
            .take(frame.height as usize)
            .enumerate()
        {
            for (x, pixel) in row.chunks_exact(4).take(frame.width as usize).enumerate() {
                let offset = y * base.padded_bytes_per_row as usize + x * 4;
                let previous = &base.data[offset..offset + 4];
                let error = pixel[..3]
                    .iter()
                    .zip(&previous[..3])
                    .map(|(actual, base)| actual.abs_diff(*base))
                    .max()
                    .unwrap_or(0);
                max_error = max_error.max(error);
                if error > 12 {
                    changed += 1;
                    if (x as f64 + 0.5 - center.x).abs() >= 32.0
                        || (y as f64 + 0.5 - center.y).abs() >= 32.0
                    {
                        distant += 1;
                        if samples.len() < 16 {
                            samples.push((x, y, previous.to_vec(), pixel.to_vec()));
                        }
                    }
                }
            }
        }
        eprintln!(
            "{label}: changed={changed}, distant={distant}, max_rgb_error={max_error}, distant_samples(x,y,base,actual)={samples:?}"
        );
    }

    fn changes_outside_alpha_support(
        frame: &RenderedFrame,
        base: &RenderedFrame,
        support: &RenderedFrame,
    ) -> (usize, u8) {
        let mut changed = 0;
        let mut max_error = 0;
        for (y, row) in frame
            .data
            .chunks_exact(frame.padded_bytes_per_row as usize)
            .take(frame.height as usize)
            .enumerate()
        {
            for (x, pixel) in row.chunks_exact(4).take(frame.width as usize).enumerate() {
                let support_offset = y * support.padded_bytes_per_row as usize + x * 4;
                if support.data[support_offset + 3] == 0 {
                    let base_offset = y * base.padded_bytes_per_row as usize + x * 4;
                    let error = pixel[..3]
                        .iter()
                        .zip(&base.data[base_offset..base_offset + 3])
                        .map(|(actual, base)| actual.abs_diff(*base))
                        .max()
                        .unwrap_or(0);
                    max_error = max_error.max(error);
                    if error != 0 {
                        changed += 1;
                    }
                }
            }
        }
        (changed, max_error)
    }

    #[tokio::test]
    async fn cursor_and_ripple_pixels_follow_the_display_through_layout_changes() {
        let mut constants = cursor_test_constants().await;
        constants.options.camera_size = Some(XY::new(1280, 720));
        let mut project = ProjectConfiguration::default();
        project.background.source = BackgroundSource::Color {
            value: [255, 255, 255],
            alpha: 255,
        };
        project.background.shadow = 0.0;
        project.screen_motion_blur = 0.0;
        project.cursor.motion_blur = 0.0;
        project.cursor.raw = true;
        project.cursor.set_cursor_type(CursorType::Circle);
        project.cursor.ripple.enabled = true;
        project.cursor.ripple.color = [0, 255, 0];
        project.cursor.ripple.strength = 1.0;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0 }],
                "zoomSegments": []
            }))
            .unwrap(),
        );
        let short = XY::new(1600, 776);
        let mut cases = vec![
            ("original", project.clone(), XY::new(1600, 900), 120),
            ("shorter", project.clone(), short, 120),
            ("portrait", project.clone(), XY::new(900, 1600), 120),
            (
                "same-aspect-low-resolution",
                project.clone(),
                XY::new(800, 450),
                120,
            ),
        ];

        let mut cropped = project.clone();
        cropped.background.crop = Some(Crop {
            position: XY::new(160, 90),
            size: XY::new(1280, 630),
        });
        cropped.background.padding = 20.0;
        cropped.background.display_position = Some(XY::new(0.55, 0.45));
        cases.push(("crop-padding-position", cropped, short, 120));

        let mut framed = project.clone();
        framed.background.frame = Some(FrameConfiguration {
            style: FrameStyle::Browser,
            ..Default::default()
        });
        cases.push(("decorative-frame", framed, short, 120));

        let mut zoomed = project.clone();
        zoomed.timeline.as_mut().unwrap().zoom_segments = vec![
            serde_json::from_value(serde_json::json!({
                "start": 0.0, "end": 4.0, "amount": 2.0,
                "mode": { "manual": { "x": 0.6, "y": 0.4 } },
                "instantAnimation": true
            }))
            .unwrap(),
        ];
        cases.push(("zoom", zoomed, short, 120));

        for (name, mode, frame_number) in [
            ("split-morph", SceneMode::SplitScreen, 105),
            ("split", SceneMode::SplitScreen, 150),
            ("floating", SceneMode::Floating, 150),
        ] {
            let mut split = project.clone();
            split.timeline.as_mut().unwrap().scene_segments = vec![cap_project::SceneSegment {
                start: 2.0,
                end: 4.0,
                mode,
                split_layout: None,
                transition_in: 0.5,
                transition_out: 0.5,
            }];
            cases.push((name, split, short, frame_number));
        }

        for layout in ["fullscreen", "splitLeft", "splitRight"] {
            let mut takeover = project.clone();
            takeover.timeline.as_mut().unwrap().text_segments = vec![
                serde_json::from_value(serde_json::json!({
                    "start": 0.0, "end": 4.0, "content": "",
                    "layout": layout, "layoutTransition": 0.5
                }))
                .unwrap(),
            ];
            cases.push((layout, takeover, short, 15));
        }

        let mut renderer = FrameRenderer::new(&constants);
        let mut layers = RendererLayers::new(&constants.device, &constants.queue);
        for (index, (name, project, source_size, frame_number)) in cases.into_iter().enumerate() {
            let marker = XY::new(
                source_size.x * (55 + index as u32 % 3) / 100,
                source_size.y * (30 + index as u32 % 4) / 100,
            );
            let position = XY::new(
                (marker.x as f64 + 0.5) / source_size.x as f64,
                (marker.y as f64 + 0.5) / source_size.y as f64,
            );
            let mut pixels = vec![255; (source_size.x * source_size.y * 4) as usize];
            for y in marker.y - 5..=marker.y + 5 {
                for x in marker.x - 5..=marker.x + 5 {
                    let offset = ((y * source_size.x + x) * 4) as usize;
                    pixels[offset..offset + 4].copy_from_slice(&[0, 0, 255, 255]);
                }
            }
            let frames = DecodedSegmentFrames {
                screen_size: source_size,
                screen_frame: Some(DecodedFrame::new(pixels, source_size.x, source_size.y)),
                camera_frame: Some(DecodedFrame::new(vec![255; 1280 * 720 * 4], 1280, 720)),
                segment_time: index as f32 * 0.125,
                recording_time: index as f32 * 0.125,
                segment_has_camera: true,
                display_placeholder: false,
            };
            let events = CursorEvents {
                moves: vec![cursor_move(0.0, position.x, position.y)],
                clicks: vec![],
            };
            let zoom_timeline = ZoomTransformTimeline::from_project(
                &project,
                &events,
                4.0,
                constants.options.screen_size,
            );
            let uniforms = ProjectUniforms::new(
                &constants,
                &Arc::new(project.clone()),
                frame_number,
                60,
                XY::new(800, 450),
                &events,
                &frames,
                4.0,
                &zoom_timeline,
            );
            if let Some(chrome) = &uniforms.frame_chrome {
                assert_eq!(
                    uniforms.frame_layout().display,
                    chrome.composite.target_bounds
                );
            }
            if matches!(name, "fullscreen" | "splitLeft" | "splitRight") {
                let (_, opacity) = layers::CursorPlacement {
                    uniforms: &uniforms,
                }
                .map(
                    position,
                    Coord::new(XY::new(24.0, 36.0)),
                    XY::new(0.25, 0.75),
                    0.8,
                );
                let expected = if name == "fullscreen" { 0.4 } else { 0.8 };
                assert!((opacity - expected).abs() < 0.001);
            }
            let mut display_uniforms = uniforms.clone();
            Arc::make_mut(&mut display_uniforms.project).cursor.hide = true;
            let display = renderer
                .render_immediate(frames.clone(), display_uniforms, &events, true, &mut layers)
                .await
                .unwrap();
            let marker_center = pixel_center(&display, |pixel, _, _| {
                pixel[2] > pixel[0].saturating_add(50) && pixel[2] > pixel[1].saturating_add(50)
            });

            for ripple_only in [false, true] {
                let mut overlay_uniforms = uniforms.clone();
                if ripple_only {
                    Arc::make_mut(&mut overlay_uniforms.project).cursor.hide = true;
                    overlay_uniforms.click_ripples = vec![ClickRipple {
                        position: Coord::new(position),
                        progress: 0.35,
                    }];
                }
                let overlay = renderer
                    .render_immediate(frames.clone(), overlay_uniforms, &events, true, &mut layers)
                    .await
                    .unwrap();
                let overlay_selected = |pixel: &[u8], x: usize, y: usize| {
                    let offset = y * display.padded_bytes_per_row as usize + x * 4;
                    pixel[..3]
                        .iter()
                        .zip(&display.data[offset..offset + 3])
                        .any(|(actual, base)| actual.abs_diff(*base) > 12)
                };
                let overlay_center = pixel_center(&overlay, overlay_selected);

                let mut cursor_only_frames = frames.clone();
                cursor_only_frames.screen_frame = None;
                cursor_only_frames.camera_frame = None;
                let mut cursor_only_uniforms = ProjectUniforms::new(
                    &constants,
                    &Arc::new(project.clone()),
                    frame_number,
                    60,
                    XY::new(800, 450),
                    &events,
                    &cursor_only_frames,
                    4.0,
                    &zoom_timeline,
                );
                Arc::make_mut(&mut cursor_only_uniforms.project)
                    .background
                    .source = BackgroundSource::Color {
                    value: [0, 0, 0],
                    alpha: 0,
                };
                if ripple_only {
                    Arc::make_mut(&mut cursor_only_uniforms.project).cursor.hide = true;
                    cursor_only_uniforms.click_ripples = vec![ClickRipple {
                        position: Coord::new(position),
                        progress: 0.35,
                    }];
                }
                let cursor_only = renderer
                    .render_immediate(
                        cursor_only_frames,
                        cursor_only_uniforms,
                        &events,
                        false,
                        &mut layers,
                    )
                    .await
                    .unwrap();
                let cursor_only_center = pixel_center(&cursor_only, |pixel, _, _| pixel[3] > 12);
                let (outside_support_changes, outside_support_max_error) =
                    changes_outside_alpha_support(&overlay, &display, &cursor_only);
                eprintln!(
                    "{name}, ripple={ripple_only}: marker {marker_center:?}, overlay {overlay_center:?}, cursor-only {cursor_only_center:?}, outside-support changes={outside_support_changes}, max_rgb_error={outside_support_max_error}"
                );
                if (marker_center.x - overlay_center.x).abs() >= 1.5
                    || (marker_center.y - overlay_center.y).abs() >= 1.5
                    || (marker_center.x - cursor_only_center.x).abs() >= 1.5
                    || (marker_center.y - cursor_only_center.y).abs() >= 1.5
                    || outside_support_changes != 0
                {
                    eprintln!(
                        "overlay mask:\n{}cursor-only mask:\n{}",
                        pixel_selection_mask(&overlay, marker_center, overlay_selected),
                        pixel_selection_mask(&cursor_only, marker_center, |pixel, _, _| pixel[3]
                            > 12),
                    );
                    eprintln!(
                        "{name}: adapter={:?}, display={:?}, camera={:?}, camera-only={:?}",
                        constants._adapter.get_info(),
                        uniforms.display,
                        uniforms.camera,
                        uniforms.camera_only,
                    );
                    report_pixel_changes("overlay vs original", &overlay, &display, marker_center);
                    let mut hidden_uniforms = uniforms.clone();
                    Arc::make_mut(&mut hidden_uniforms.project).cursor.hide = true;
                    let hidden_repeat = renderer
                        .render_immediate(
                            frames.clone(),
                            hidden_uniforms.clone(),
                            &events,
                            true,
                            &mut layers,
                        )
                        .await
                        .unwrap();
                    let hidden_repeat_again = renderer
                        .render_immediate(
                            frames.clone(),
                            hidden_uniforms,
                            &events,
                            true,
                            &mut layers,
                        )
                        .await
                        .unwrap();
                    report_pixel_changes(
                        "hidden repeat vs original",
                        &hidden_repeat,
                        &display,
                        marker_center,
                    );
                    report_pixel_changes(
                        "second hidden repeat vs original",
                        &hidden_repeat_again,
                        &display,
                        marker_center,
                    );
                    report_pixel_changes(
                        "second hidden repeat vs first repeat",
                        &hidden_repeat_again,
                        &hidden_repeat,
                        marker_center,
                    );
                }
                assert!(
                    (marker_center.x - overlay_center.x).abs() < 1.5
                        && (marker_center.y - overlay_center.y).abs() < 1.5,
                    "{name}, ripple={ripple_only}: marker {marker_center:?}, overlay {overlay_center:?}",
                );
                assert!(
                    (marker_center.x - cursor_only_center.x).abs() < 1.5
                        && (marker_center.y - cursor_only_center.y).abs() < 1.5,
                    "{name}, ripple={ripple_only}: marker {marker_center:?}, cursor-only {cursor_only_center:?}",
                );
                assert_eq!(
                    outside_support_changes, 0,
                    "{name}, ripple={ripple_only}: RGB changed outside overlay alpha support; max error={outside_support_max_error}",
                );
            }
        }
    }

    fn cursor_move(time_ms: f64, x: f64, y: f64) -> CursorMoveEvent {
        CursorMoveEvent {
            active_modifiers: vec![],
            cursor_id: "primary".to_string(),
            time_ms,
            x,
            y,
        }
    }

    fn default_smoothing() -> SpringMassDamperSimulationConfig {
        SpringMassDamperSimulationConfig {
            tension: 100.0,
            mass: 1.0,
            friction: 20.0,
        }
    }

    #[test]
    fn auto_zoom_focus_defaults_without_cursor_data() {
        let events = CursorEvents {
            clicks: vec![],
            moves: vec![],
        };

        let focus = ProjectUniforms::auto_zoom_focus(&events, 0.3, None, None);

        assert_eq!(focus.coord.x, 0.5);
        assert_eq!(focus.coord.y, 0.5);
    }

    #[test]
    fn auto_zoom_focus_is_stable_for_slow_motion() {
        let events = CursorEvents {
            clicks: vec![],
            moves: vec![
                cursor_move(0.0, 0.5, 0.5),
                cursor_move(200.0, 0.55, 0.5),
                cursor_move(400.0, 0.6, 0.5),
            ],
        };

        let smoothing = Some(default_smoothing());

        let current = interpolate_cursor(&events, 0.4, smoothing).expect("cursor position");
        let focus =
            ProjectUniforms::auto_zoom_focus(&events, 0.4, smoothing, Some(current.clone()));

        let dx = (focus.coord.x - current.position.coord.x).abs();
        let dy = (focus.coord.y - current.position.coord.y).abs();

        assert!(dx < 0.05, "expected minimal horizontal drift, got {dx}");
        assert!(dy < 0.05, "expected minimal vertical drift, got {dy}");
    }

    #[test]
    fn auto_zoom_focus_leans_into_velocity_for_fast_motion() {
        let events = CursorEvents {
            clicks: vec![],
            moves: vec![cursor_move(0.0, 0.1, 0.5), cursor_move(40.0, 0.9, 0.5)],
        };

        let smoothing = Some(default_smoothing());
        let query_time = 0.045; // slightly after the fast movement

        let current = interpolate_cursor(&events, query_time, smoothing).expect("cursor position");
        let focus =
            ProjectUniforms::auto_zoom_focus(&events, query_time, smoothing, Some(current.clone()));
        let delta = focus.coord.x - current.position.coord.x;
        assert!(delta < 0.2, "focus moved too far ahead: {delta}");
        assert!(delta > -0.25, "focus lagged too far behind: {delta}");
    }

    fn uniforms_at(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        frame_number: u32,
    ) -> ProjectUniforms {
        let screen_size = constants.options.screen_size;
        let events = CursorEvents::default();
        let mut zoom_timeline =
            ZoomTransformTimeline::from_project(project, &events, 60.0, screen_size);
        zoom_timeline.ensure_precomputed_until(60.0);
        let frames = DecodedSegmentFrames {
            screen_size,
            screen_frame: Some(DecodedFrame::new(Vec::new(), screen_size.x, screen_size.y)),
            camera_frame: None,
            segment_time: frame_number as f32 / 30.0,
            recording_time: frame_number as f32 / 30.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        ProjectUniforms::new(
            constants,
            project,
            frame_number,
            30,
            screen_size,
            &events,
            &frames,
            60.0,
            &zoom_timeline,
        )
    }

    fn captioned_project(segments: u32) -> ProjectConfiguration {
        let captions: Vec<_> = (0..segments)
            .map(|i| {
                let start = f64::from(i) * 3.0;
                serde_json::json!({
                    "id": format!("caption-{i}"),
                    "start": start,
                    "end": start + 2.5,
                    "text": "the quick brown fox jumps over the lazy dog",
                    "words": (0..8).map(|w| serde_json::json!({
                        "text": format!("word{w}"),
                        "start": start + f64::from(w) * 0.3,
                        "end": start + f64::from(w) * 0.3 + 0.25,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{"recordingClip": 0, "start": 0.0, "end": f64::from(segments) * 3.0, "timescale": 1.0}],
                "zoomSegments": [],
                "captionSegments": captions,
            },
            "captions": {"segments": captions, "settings": {}},
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn uniforms_share_base_and_styled_project_snapshots() {
        let constants = cursor_test_constants().await;
        let mut project = captioned_project(10);
        project.timeline.as_mut().unwrap().style_segments = serde_json::from_value(
            serde_json::json!([{"start": 1.0, "end": 2.0, "overrides": {"background": {"padding": 30.0}}}]),
        )
        .unwrap();
        let mut project = Arc::new(project);

        let before = uniforms_at(&constants, &project, 15);
        let styled = uniforms_at(&constants, &project, 45);
        let next_styled = uniforms_at(&constants, &project, 46);
        let after = uniforms_at(&constants, &project, 75);

        assert!(Arc::ptr_eq(&before.project, &project));
        assert!(Arc::ptr_eq(&after.project, &project));
        assert!(!Arc::ptr_eq(&styled.project, &project));
        assert!(Arc::ptr_eq(&styled.project, &next_styled.project));
        assert_eq!(styled.project.background.padding, 30.0);
        assert_eq!(
            styled.project.captions.as_ref().unwrap().segments.len(),
            project.captions.as_ref().unwrap().segments.len()
        );
        Arc::make_mut(&mut project)
            .timeline
            .as_mut()
            .unwrap()
            .style_segments[0]
            .overrides
            .background
            .as_mut()
            .unwrap()
            .padding = 15.0;
        let edited = uniforms_at(&constants, &project, 45);
        assert_eq!(edited.project.background.padding, 15.0);
        assert_eq!(styled.project.background.padding, 30.0);
        assert!(!Arc::ptr_eq(&edited.project, &styled.project));
    }

    #[tokio::test]
    #[ignore]
    async fn benchmark_project_uniforms() {
        use std::hint::black_box;

        let constants = cursor_test_constants().await;
        let screen_size = constants.options.screen_size;
        let events = CursorEvents::default();
        let frames = DecodedSegmentFrames {
            screen_size,
            screen_frame: Some(DecodedFrame::new(Vec::new(), screen_size.x, screen_size.y)),
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        for (transcript, segments) in [
            ("none", 0),
            ("10 min", 200),
            ("30 min", 600),
            ("60 min", 1200),
        ] {
            let project = Arc::new(captioned_project(segments));
            let mut zoom_timeline =
                ZoomTransformTimeline::from_project(&project, &events, 60.0, screen_size);
            zoom_timeline.ensure_precomputed_until(60.0);
            let mut runs: Vec<f64> = (0..400)
                .map(|frame| {
                    let start = Instant::now();
                    let uniforms = ProjectUniforms::new(
                        &constants,
                        &project,
                        frame % 1800,
                        30,
                        screen_size,
                        &events,
                        &frames,
                        60.0,
                        &zoom_timeline,
                    );
                    let elapsed = start.elapsed().as_secs_f64() * 1_000_000.0;
                    black_box(uniforms);
                    elapsed
                })
                .collect();
            runs.sort_by(f64::total_cmp);
            println!(
                "{}",
                serde_json::json!({
                    "transcript": transcript,
                    "caption_segments": segments,
                    "median_us": runs[runs.len() / 2],
                    "p95_us": runs[runs.len() * 95 / 100],
                })
            );
        }
    }
}

#[cfg(test)]
mod initial_decode_recovery_tests {
    use super::initial_decode_recovery_times;

    #[test]
    fn initial_decode_recovery_times_backtrack_in_descending_order() {
        let times = initial_decode_recovery_times(5.0, 20);

        assert!(!times.is_empty());

        for window in times.windows(2) {
            assert!(window[0] > window[1]);
        }
    }

    #[test]
    fn initial_decode_recovery_times_stop_at_zero() {
        let times = initial_decode_recovery_times(0.15, 30);

        assert!(times.iter().all(|time| *time >= 0.0));
        assert!(times.last().copied().unwrap_or_default() >= 0.0);
    }
}

#[cfg(test)]
mod per_frame_cache_tests {
    use super::*;
    use cap_project::{BackgroundSource, CursorMoveEvent, CursorType};

    #[tokio::test]
    async fn steady_frames_reuse_bind_groups_and_the_resolved_wallpaper() {
        let recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "per-frame-caches",
            "display": { "path": "display.mp4", "fps": 30 },
            "camera": null, "audio": null, "cursor": null
        }))
        .expect("metadata");
        let meta = recording_meta.studio_meta().expect("studio").clone();
        let size = XY::new(160, 90);
        let constants = RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: size,
                camera_size: None,
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .expect("graphics device");

        let directory = tempfile::tempdir().expect("temp dir");
        let wallpaper = directory.path().join("wallpaper.png");
        image::RgbaImage::from_pixel(64, 48, image::Rgba([40, 90, 160, 255]))
            .save(&wallpaper)
            .expect("wallpaper");

        let mut project = ProjectConfiguration::default();
        project.background.source = BackgroundSource::Wallpaper {
            path: Some(wallpaper.to_string_lossy().into_owned()),
        };
        project.background.padding = 10.0;
        project.cursor.set_cursor_type(CursorType::Circle);
        project.color_correction.screen.exposure = 0.4;
        project.timeline = Some(
            serde_json::from_value(serde_json::json!({
                "segments": [], "zoomSegments": [],
                "maskSegments": [
                    {
                        "start": 0.0, "end": 10.0, "maskType": "sensitive",
                        "center": { "x": 0.3, "y": 0.4 }, "size": { "x": 0.3, "y": 0.3 },
                        "pixelation": 1024.0
                    },
                    {
                        "start": 0.0, "end": 10.0, "maskType": "sensitive",
                        "center": { "x": 0.6, "y": 0.5 }, "size": { "x": 0.2, "y": 0.2 },
                        "pixelation": 18.0
                    }
                ]
            }))
            .expect("timeline"),
        );
        let project = Arc::new(project);

        let frame_count = 10;
        let cursor = CursorEvents {
            clicks: vec![],
            moves: (0..frame_count)
                .map(|frame| CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: frame as f64 * 1000.0 / 30.0,
                    x: 0.2 + frame as f64 * 0.05,
                    y: 0.5,
                })
                .collect(),
        };
        let zoom = ZoomTransformTimeline::from_project(&project, &cursor, 1.0, size);
        let mut renderer = FrameRenderer::new(&constants);
        let mut layers = RendererLayers::new_for_preparing_preview(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
            &project,
        )
        .expect("layers");

        let mut first_cursor_bind_group = None;
        let mut first_background_generation = None;
        let mut first_mask_passes = 0;
        for frame_number in 0..frame_count {
            let time = frame_number as f32 / 30.0;
            let frames = DecodedSegmentFrames {
                screen_size: size,
                screen_frame: Some(DecodedFrame::new(
                    [200, 120, 60, 255].repeat(160 * 90),
                    160,
                    90,
                )),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let uniforms = ProjectUniforms::new(
                &constants,
                &project,
                frame_number,
                30,
                size,
                &cursor,
                &frames,
                1.0,
                &zoom,
            );
            assert_eq!(uniforms.masks.len(), 2);
            renderer
                .render_immediate(frames, uniforms, &cursor, true, &mut layers)
                .await
                .expect("frame");

            let bind_group = layers
                .cursor
                .as_ref()
                .unwrap()
                .bind_group()
                .cloned()
                .expect("cursor drawn");
            let generation = layers.background.static_generation();
            if frame_number == 0 {
                first_cursor_bind_group = Some(bind_group);
                first_background_generation = generation;
                first_mask_passes = layers.mask.as_ref().unwrap().uniform_buffer_count();
                assert!(first_mask_passes >= 2);
                std::fs::remove_file(&wallpaper).expect("remove wallpaper");
            } else {
                assert_eq!(Some(bind_group), first_cursor_bind_group);
                assert_eq!(generation, first_background_generation);
            }
        }

        // The second mask's passes read the session's other texture on every
        // second frame, hence at most two bind groups per pass.
        assert_eq!(
            layers.mask.as_ref().unwrap().uniform_buffer_count(),
            first_mask_passes
        );
        assert!(layers.mask.as_ref().unwrap().bind_groups_created() <= 2 * first_mask_passes);
        assert!(layers.background_color_grade.bind_groups_created() <= 2);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod dx12_compiler_fallback_tests {
    use super::*;

    #[test]
    #[ignore = "requires the bundled DXC libraries and a DX12 adapter"]
    fn bundled_dxc_compiles_concurrent_pipelines_on_one_device() {
        const WORKERS: usize = 8;
        const PIPELINES: usize = WORKERS * 4;

        let compiler = bundled_dxc_compiler();
        assert!(
            matches!(compiler, wgpu::Dx12Compiler::DynamicDxc { .. }),
            "place dxcompiler.dll and dxil.dll next to the test binary"
        );
        let instance = dx12_instance(compiler);
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("DX12 adapter with bundled DXC");
        let (device, queue) =
            pollster::block_on(request_rendering_device(&adapter)).expect("DX12 device");
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("parallel DXC test"),
            source: wgpu::ShaderSource::Wgsl(
                "override slot: u32;
                 @group(0) @binding(0) var<storage, read_write> words: array<u32>;
                 @compute @workgroup_size(1) fn main() { words[slot] = slot + 1u; }"
                    .into(),
            ),
        });
        let start = std::sync::Barrier::new(WORKERS);
        let compile = |worker| {
            start.wait();
            (worker..PIPELINES)
                .step_by(WORKERS)
                .map(|slot| {
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: None,
                        layout: None,
                        module: &module,
                        entry_point: Some("main"),
                        compilation_options: wgpu::PipelineCompilationOptions {
                            constants: &[("slot", slot as f64)],
                            ..Default::default()
                        },
                        cache: None,
                    })
                })
                .collect::<Vec<_>>()
        };
        let pipelines = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..WORKERS)
                .map(|worker| scope.spawn(move || compile(worker)))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("DXC worker"))
                .collect::<Vec<_>>()
        });

        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (PIPELINES * size_of::<u32>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        for pipeline in &pipelines {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: output.as_entire_binding(),
                }],
            });
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        wgpu::util::DownloadBuffer::read_buffer(
            &device,
            &queue,
            &output.slice(..),
            move |result| {
                tx.send(result.map(|bytes| bytes.to_vec())).unwrap();
            },
        );
        device
            .poll(wgpu::PollType::Wait)
            .expect("finish dispatches");
        let actual = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("DXC readback callback")
            .expect("read DXC output");
        let expected: Vec<u32> = (1..=PIPELINES as u32).collect();
        assert_eq!(actual, bytemuck::cast_slice::<_, u8>(&expected));
    }

    #[test]
    fn unloadable_dxc_falls_back_to_fxc() {
        let dir = tempfile::tempdir().expect("temp dir");
        let dxc_path = dir.path().join("dxcompiler.dll");
        let dxil_path = dir.path().join("dxil.dll");
        std::fs::write(&dxc_path, b"").expect("write dxcompiler.dll");
        std::fs::write(&dxil_path, b"").expect("write dxil.dll");
        let broken = wgpu::Dx12Compiler::DynamicDxc {
            dxc_path: dxc_path.to_string_lossy().into_owned(),
            dxil_path: dxil_path.to_string_lossy().into_owned(),
            max_shader_model: wgpu::DxcShaderModel::V6_7,
        };

        assert!(
            dx12_instance(broken.clone())
                .enumerate_adapters(wgpu::Backends::all())
                .is_empty(),
            "a DXC that fails to load should drop the DX12 backend"
        );
        println!("dx12 init error: {}", dx12_init_error(broken.clone()));

        let (instance, compiler) = dx12_instance_with_fxc_fallback(broken);
        assert!(matches!(compiler, wgpu::Dx12Compiler::Fxc));
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .expect("FXC instance has a DX12 adapter");
        let (device, queue) =
            pollster::block_on(request_rendering_device(&adapter)).expect("device on FXC");

        // FXC compiles at pipeline creation, so build every production
        // rendering pipeline on the fallback device.
        device.push_error_scope(wgpu::ErrorFilter::Internal);
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let started = Instant::now();
        let _layers = RendererLayers::new(&device, &queue);
        let _transitions = TransitionCompositor::new(&device);
        let compile_time = started.elapsed();
        let validation = pollster::block_on(device.pop_error_scope());
        let internal = pollster::block_on(device.pop_error_scope());
        assert!(
            validation.is_none() && internal.is_none(),
            "pipeline on FXC failed: {validation:?} {internal:?}"
        );

        let info = adapter.get_info();
        println!(
            "device created on FXC: adapter={} backend={:?} type={:?} pipelines={compile_time:?}",
            info.name, info.backend, info.device_type
        );
    }

    #[test]
    fn fxc_shaders_render_on_hardware_adapters_only() {
        let dxc = wgpu::Dx12Compiler::DynamicDxc {
            dxc_path: "dxcompiler.dll".to_string(),
            dxil_path: "dxil.dll".to_string(),
            max_shader_model: wgpu::DxcShaderModel::V6_7,
        };
        let without_bundled = Dx12Shaders::resolve(false, &wgpu::Dx12Compiler::Fxc);
        let after_failure = Dx12Shaders::resolve(true, &wgpu::Dx12Compiler::Fxc);
        let bundled = Dx12Shaders::resolve(true, &dxc);
        assert_eq!(without_bundled, Dx12Shaders::FxcWithoutBundledDxc);
        assert_eq!(after_failure, Dx12Shaders::FxcAfterBundledDxcFailed);
        assert_eq!(bundled, Dx12Shaders::BundledDxc);

        for (shaders, software, hardware) in [
            (without_bundled, false, true),
            (after_failure, false, true),
            (bundled, true, true),
        ] {
            assert_eq!(
                shaders.renders_on(true),
                software,
                "{shaders:?} on software"
            );
            assert_eq!(
                shaders.renders_on(false),
                hardware,
                "{shaders:?} on hardware"
            );
        }
    }

    #[test]
    fn missing_bundled_dxc_error_names_both_files_and_the_folder() {
        let message = RenderingError::BundledShaderCompilerMissing {
            directory: r"C:\Cap".to_string(),
        }
        .to_string();
        assert!(message.starts_with("No GPU adapter found"), "{message}");
        for part in ["dxcompiler.dll", "dxil.dll", r"C:\Cap"] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn loadable_bundled_dxc_is_kept() {
        let compiler = bundled_dxc_compiler();
        if matches!(compiler, wgpu::Dx12Compiler::Fxc) {
            println!("no bundled DXC next to the test binary; nothing to check");
            return;
        }

        let (instance, kept) = dx12_instance_with_fxc_fallback(compiler);
        assert!(matches!(kept, wgpu::Dx12Compiler::DynamicDxc { .. }));
        assert!(!instance.enumerate_adapters(wgpu::Backends::DX12).is_empty());
    }
}

#[cfg(test)]
mod source_video_tests {
    use super::*;

    fn constant_decoder(level: u8) -> AsyncVideoDecoderHandle {
        let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
        std::thread::spawn(move || {
            while let Ok(decoder::VideoDecoderMessage::GetFrame(_, _, reply)) = receiver.recv() {
                let _ = reply.send(DecodedFrame::new(vec![level; 4 * 4 * 4], 4, 4));
            }
        });
        AsyncVideoDecoderHandle::for_test(sender, 4, 4)
    }

    fn segment(kept_source: bool) -> RecordingSegmentDecoders {
        RecordingSegmentDecoders {
            screen: constant_decoder(10),
            display_placeholder: false,
            camera: None,
            source_video: kept_source.then(|| {
                Arc::new(SourceVideo {
                    source: DecoderSource {
                        path: PathBuf::from("display-source.mp4"),
                        fps: 30,
                        offset: 0.0,
                    },
                    force_ffmpeg: false,
                    decoder: tokio::sync::OnceCell::new_with(Some(Some(constant_decoder(200)))),
                })
            }),
            segment_offset: 0.0,
            transition_readers: None,
        }
    }

    fn level(frames: Option<DecodedSegmentFrames>) -> u8 {
        frames.unwrap().screen_frame.unwrap().data()[0]
    }

    #[tokio::test]
    async fn only_settled_frames_read_the_kept_source() {
        let segment = segment(true);
        let offsets = ClipOffsets::default();
        assert_eq!(
            level(segment.get_frames(0.5, false, true, offsets).await),
            10
        );
        assert_eq!(
            level(segment.get_frames_initial(0.5, false, true, offsets).await),
            10
        );
        assert_eq!(
            level(segment.get_frames_still(0.5, false, true, offsets).await),
            200
        );
        let exported = segment
            .get_offline_frames(
                0.5,
                false,
                true,
                offsets,
                OfflineFetch::Export {
                    initial: true,
                    end: f64::INFINITY,
                },
            )
            .await
            .unwrap();
        assert_eq!(level(exported), 10);
    }

    #[tokio::test]
    async fn without_a_kept_source_every_fetch_reads_display() {
        let segment = segment(false);
        let offsets = ClipOffsets::default();
        assert!(!segment.has_source_video());
        assert_eq!(
            level(segment.get_frames_still(0.5, false, true, offsets).await),
            10
        );
        let exported = segment
            .get_offline_frames(
                0.5,
                false,
                true,
                offsets,
                OfflineFetch::Export {
                    initial: true,
                    end: f64::INFINITY,
                },
            )
            .await
            .unwrap();
        assert_eq!(level(exported), 10);
    }

    #[test]
    fn the_kept_source_is_found_only_next_to_display() {
        let directory = tempfile::tempdir().unwrap();
        let display = DecoderSource {
            path: directory.path().join("display.mp4"),
            fps: 30,
            offset: 0.0,
        };
        assert!(SourceVideo::find(&display, false).is_none());
        std::fs::write(source_video_path(&display.path), b"").unwrap();
        assert!(SourceVideo::find(&display, false).is_some());
        let camera = DecoderSource {
            path: directory.path().join("camera.mp4"),
            ..display
        };
        assert!(SourceVideo::find(&camera, false).is_none());
    }
}

#[cfg(test)]
mod frame_span_tests {
    use super::*;
    use crate::{
        cursor_interpolation::InterpolatedCursorPosition,
        frame_spans::{FrameSpanKey, FrameSpanTracker},
    };
    use cap_project::{
        BackgroundSource, CursorClickEvent, CursorMoveEvent, FrameConfiguration, FrameStyle,
        ShapeArrowHead, ShapeKind, TextAlign, TextBackgroundStyle,
    };

    const FPS: u32 = 30;
    const SIZE: u32 = 32;

    fn base_project() -> ProjectConfiguration {
        ProjectConfiguration::default()
    }

    fn captioned_project(text: &str, start: f64, end: f64, enabled: bool) -> ProjectConfiguration {
        let captions = vec![serde_json::json!({
            "id": "caption-0",
            "start": start,
            "end": end,
            "text": text,
            "words": [],
        })];
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": 10.0,
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "captionSegments": captions,
            },
            "captions": {
                "segments": captions,
                "settings": { "enabled": enabled },
            },
        }))
        .expect("captioned project")
    }

    async fn constants(camera: bool) -> RenderVideoConstants {
        let recording_meta: RecordingMeta = serde_json::from_value(if camera {
            serde_json::json!({
                "pretty_name": "frame-span-camera",
                "display": { "path": "display.mp4", "fps": FPS },
                "camera": { "path": "camera.mp4", "fps": FPS },
                "audio": null,
                "cursor": null
            })
        } else {
            serde_json::json!({
                "pretty_name": "frame-span",
                "display": { "path": "display.mp4", "fps": FPS },
                "camera": null,
                "audio": null,
                "cursor": null
            })
        })
        .expect("metadata");
        let meta = recording_meta.studio_meta().expect("studio").clone();
        RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: XY::new(SIZE, SIZE),
                camera_size: camera.then(|| XY::new(SIZE, SIZE)),
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .expect("graphics device")
    }

    fn screen_pixels(tag: u8) -> Vec<u8> {
        let mut data = vec![0u8; (SIZE * SIZE * 4) as usize];
        for (index, pixel) in data.chunks_exact_mut(4).enumerate() {
            pixel[0] = (index as u8).wrapping_add(tag);
            pixel[1] = tag.wrapping_mul(3).wrapping_add((index / 7) as u8);
            pixel[2] = tag.wrapping_mul(7).wrapping_add(40);
            pixel[3] = 255;
        }
        data
    }

    fn screen_frame(tag: u8) -> DecodedFrame {
        DecodedFrame::new(screen_pixels(tag), SIZE, SIZE)
    }

    fn decoders_frames(
        screen: Option<DecodedFrame>,
        camera: Option<DecodedFrame>,
        recording_time: f32,
        has_camera: bool,
    ) -> DecodedSegmentFrames {
        DecodedSegmentFrames {
            screen_size: XY::new(SIZE, SIZE),
            screen_frame: screen,
            camera_frame: camera,
            segment_time: recording_time,
            recording_time,
            segment_has_camera: has_camera,
            display_placeholder: false,
        }
    }

    fn build_uniforms(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        cursor: &CursorEvents,
        frames: &DecodedSegmentFrames,
        frame_number: u32,
        fps: u32,
        resolution_base: XY<u32>,
    ) -> ProjectUniforms {
        let cursor_smoothing = (!project.cursor.raw).then_some(SpringMassDamperSimulationConfig {
            tension: project.cursor.tension,
            mass: project.cursor.mass,
            friction: project.cursor.friction,
        });
        let click_spring = project.cursor.click_spring_config();
        let precomputed = PrecomputedCursorTimeline::new_with_anchors(
            cursor,
            cursor_smoothing,
            Some(click_spring),
            CursorAnchors::from_config(&project.cursor),
            &[],
        );
        let mut zoom = ZoomTransformTimeline::from_project(
            project,
            cursor,
            600.0,
            constants.options.screen_size,
        );
        zoom.ensure_precomputed_until((frame_number as f32 + 1.0) / fps as f32 + 1.0);
        ProjectUniforms::new_with_precomputed_cursor(
            constants,
            project,
            frame_number,
            fps,
            resolution_base,
            cursor,
            frames,
            600.0,
            &zoom,
            &precomputed,
        )
        .with_quality(RenderQuality::Export)
    }

    fn cursor_moves() -> CursorEvents {
        CursorEvents {
            clicks: vec![],
            moves: vec![
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 0.0,
                    x: 0.2,
                    y: 0.5,
                },
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 100.0,
                    x: 0.7,
                    y: 0.4,
                },
                CursorMoveEvent {
                    active_modifiers: vec![],
                    cursor_id: "0".to_string(),
                    time_ms: 1000.0,
                    x: 0.8,
                    y: 0.6,
                },
            ],
        }
    }

    fn sample_text() -> PreparedText {
        PreparedText {
            track: 0,
            content: "hello".into(),
            bounds: [0.0; 4],
            color: [1.0; 4],
            background_color: None,
            font_family: "Inter".into(),
            font_size: 24.0,
            font_weight: 400.0,
            italic: false,
            opacity: 1.0,
            align: TextAlign::Center,
            letter_spacing: 0.0,
            line_height: 1.2,
            shadow: 0.0,
            offset: [0.0; 2],
            scale: 1.0,
            stroke: None,
            glow: 0.0,
            gradient_color: None,
            background_style: TextBackgroundStyle::Box,
            wipe: 1.0,
            stagger_in: None,
            stagger_out: None,
        }
    }

    fn sample_shape() -> PreparedShape {
        PreparedShape {
            track: 0,
            kind: ShapeKind::Rectangle,
            from: [0.1, 0.1],
            to: [0.4, 0.4],
            stroke_width: 2.0,
            stroke_color: [1.0, 0.0, 0.0],
            fill: None,
            corner_radius: 0.0,
            arrow_head: ShapeArrowHead::Filled,
            shadow: 0.0,
            alpha: 1.0,
            draw: 1.0,
            unit: 1.0,
            number: 0,
        }
    }

    fn sample_mask() -> PreparedMask {
        PreparedMask {
            track: 0,
            center: XY::new(0.5, 0.5),
            size: XY::new(0.2, 0.2),
            feather: 0.0,
            opacity: 1.0,
            effect_size: 12.0,
            darkness: 0.0,
            mode: MaskRenderMode::Pixelate,
            output_size: XY::new(SIZE, SIZE),
        }
    }

    #[tokio::test]
    async fn fingerprint_invalidates_every_pixel_state_category() {
        let constants = constants(false).await;
        let project = Arc::new(base_project());
        let cursor = CursorEvents::default();
        let frames = decoders_frames(Some(screen_frame(1)), None, 0.0, false);
        let resolution = XY::new(SIZE, SIZE);
        let base = build_uniforms(&constants, &project, &cursor, &frames, 0, FPS, resolution);
        let base_fingerprint = base.frame_span_fingerprint(&frames, &cursor, true);
        assert_eq!(
            base_fingerprint,
            base.frame_span_fingerprint(&frames, &cursor, true)
        );
        let later = build_uniforms(&constants, &project, &cursor, &frames, 7, FPS, resolution);
        assert_eq!(
            base_fingerprint,
            later.frame_span_fingerprint(&frames, &cursor, true)
        );

        let mut mutations: Vec<(&str, ProjectUniforms)> = Vec::new();
        let mut push = |name: &'static str, mutate: &dyn Fn(&mut ProjectUniforms)| {
            let mut value = base.clone();
            mutate(&mut value);
            mutations.push((name, value));
        };
        push("timeline_tail", &|u| u.timeline_tail = true);
        push("black_background", &|u| u.black_background = true);
        push("output_size", &|u| u.output_size = (64, 36));
        push("cursor_size", &|u| u.cursor_size += 1.0);
        push("cursor_tilt", &|u| u.cursor_x_axis_tilt_radians = 0.2);
        push("frame_rate", &|u| u.frame_rate = 60);
        push("resolution_base", &|u| {
            u.resolution_base = XY::new(64, SIZE)
        });
        push("display_uniforms", &|u| u.display.crop_bounds[0] += 0.05);
        push("display_alpha", &|u| u.display.preserve_source_alpha = 1.0);
        push("quality", &|u| u.quality = RenderQuality::Playback);
        push("camera", &|u| {
            u.camera = Some(CompositeVideoFrameUniforms::default())
        });
        push("camera_only", &|u| {
            u.camera_only = Some(CompositeVideoFrameUniforms::default())
        });
        push("camera_is_picture", &|u| u.camera_is_picture = true);
        push("frame_chrome", &|u| {
            u.frame_chrome = Some(frame_chrome::FrameChromeUniforms {
                composite: CompositeVideoFrameUniforms::default(),
                style: FrameStyle::MacOS,
                theme: cap_project::FrameTheme::Dark,
                url: "cap.so".to_string(),
                title: "title".to_string(),
                raster_size: XY::new(10.0, 10.0),
                content_height: 10.0,
            })
        });
        push("notch", &|u| {
            u.notch = Some(layers::NotchUniforms {
                composite: CompositeVideoFrameUniforms::default(),
                raster_size: [10.0, 10.0],
                source_crop: [0.0, 0.0, 1.0, 1.0],
            })
        });
        push("screen_color_grade", &|u| {
            u.screen_color_grade.grain_params = [0.5, 3.0, 1.0, 1.0];
            u.screen_color_grade.color_adjust_a[0] = 0.2;
        });
        push("display_outer_bounds", &|u| {
            u.display_outer_bounds = [0.0, 0.0, 2.0, 2.0]
        });
        push("interpolated_cursor", &|u| {
            u.interpolated_cursor = Some(InterpolatedCursorPosition {
                position: Coord::new(XY::new(0.5, 0.5)),
                velocity: XY::new(0.0, 0.0),
                cursor_id: "0".to_string(),
            })
        });
        push("prev_cursor", &|u| {
            u.prev_cursor = Some(InterpolatedCursorPosition {
                position: Coord::new(XY::new(0.4, 0.4)),
                velocity: XY::new(0.1, 0.0),
                cursor_id: "0".to_string(),
            })
        });
        push("cursor_clip_visibility", &|u| {
            u.cursor_clip_visibility = 0.5
        });
        push("click_ripples", &|u| {
            u.click_ripples.push(ClickRipple {
                position: Coord::new(XY::new(0.2, 0.2)),
                progress: 0.3,
            })
        });
        push("zoom", &|u| {
            u.zoom = zoom::InterpolatedZoom {
                t: 0.5,
                bounds: zoom::SegmentBounds::new(XY::new(0.1, 0.1), XY::new(0.9, 0.9)),
            }
        });
        push("scene", &|u| u.scene.screen_opacity = 0.25);
        push("scene_mode", &|u| {
            u.scene.scene_mode = cap_project::SceneMode::SplitScreen
        });
        push("split", &|u| {
            let pane = SplitPaneLayout {
                target: [0.0, 0.0, 1.0, 1.0],
                crop: [0.0, 0.0, 1.0, 1.0],
                focal: [0.5, 0.5],
                zoom: 1.0,
                src_origin: [0.0; 2],
                src_size: [1.0; 2],
            };
            u.split = Some(SplitLayoutComputed {
                screen: pane,
                camera: pane,
                factor: 1.0,
                floating: 0.0,
            })
        });
        push("takeover", &|u| {
            u.takeover = Some(TakeoverDisplayMorph {
                t: 0.5,
                from: [0.0; 4],
                to: [1.0; 4],
                overlay_fade: 0.5,
            })
        });
        push("display_motion", &|u| {
            u.display_motion = Some(DisplayMotionDelta {
                bounds: [0.0; 4],
                start_delta: XY::new(1.0, 0.0),
                size_delta: XY::new(0.0, 0.0),
            })
        });
        push("motion_blur_amount", &|u| u.motion_blur_amount = 0.5);
        push("masks", &|u| {
            let mut masks = u.masks.to_vec();
            masks.push(sample_mask());
            u.masks = masks.into();
        });
        push("texts", &|u| {
            let mut texts = u.texts.to_vec();
            texts.push(sample_text());
            u.texts = texts.into();
        });
        push("shapes", &|u| {
            let mut shapes = u.shapes.to_vec();
            shapes.push(sample_shape());
            u.shapes = shapes.into();
        });
        push("audio_visualizer", &|u| {
            u.audio_visualizer.push(sample_shape())
        });
        push("camera3d", &|u| {
            u.camera3d = Some(camera3d::Camera3DFrame {
                pose: None,
                blur: None,
                activity: 0.5,
            })
        });
        push("camera3d_zoom", &|u| {
            u.camera3d_zoom = Some(camera3d::Camera3DScreenZoom {
                content_uv: XY::new(0.5, 0.5),
                amount: 1.2,
            })
        });
        push("screen_enhance", &|u| {
            u.screen_enhance = ScreenEnhanceFrame {
                deband_threshold: 0.1,
                deband_iterations: 1,
                upscale_strength: 0.5,
                detail_downscale: false,
            }
        });

        for (name, uniforms) in mutations {
            let fingerprint = uniforms.frame_span_fingerprint(&frames, &cursor, true);
            assert_ne!(
                fingerprint, base_fingerprint,
                "{name} did not invalidate the frame fingerprint"
            );
        }

        let project_mutations: Vec<(&str, Box<dyn Fn(&mut ProjectConfiguration)>)> = vec![
            (
                "background_source",
                Box::new(|project| {
                    project.background.source = BackgroundSource::Color {
                        value: [1, 2, 3],
                        alpha: 255,
                    }
                }),
            ),
            (
                "background_padding",
                Box::new(|project| project.background.padding = 12.0),
            ),
            (
                "background_frame",
                Box::new(|project| {
                    project.background.frame = Some(FrameConfiguration {
                        style: FrameStyle::MacOS,
                        ..Default::default()
                    })
                }),
            ),
            (
                "color_correction",
                Box::new(|project| project.color_correction.screen.exposure = 0.4),
            ),
            ("cursor_size", Box::new(|project| project.cursor.size = 70)),
            (
                "camera_hide",
                Box::new(|project| project.camera.hide = true),
            ),
            (
                "screen_enhancement",
                Box::new(|project| project.screen_enhancement.enabled = true),
            ),
        ];
        for (name, mutate) in project_mutations {
            let mut changed = base_project();
            mutate(&mut changed);
            let uniforms = build_uniforms(
                &constants,
                &Arc::new(changed),
                &cursor,
                &frames,
                0,
                FPS,
                resolution,
            );
            assert_ne!(
                uniforms.frame_span_fingerprint(&frames, &cursor, true),
                base_fingerprint,
                "{name} did not invalidate the frame fingerprint"
            );
        }

        let disabled_captions = captioned_project("hello", 0.0, 5.0, false);
        let enabled_captions = captioned_project("hello", 0.0, 5.0, true);
        let edited_captions = captioned_project("goodbye", 0.0, 5.0, true);
        let fp_of = |project: &Arc<ProjectConfiguration>| {
            build_uniforms(&constants, project, &cursor, &frames, 0, FPS, resolution)
                .frame_span_fingerprint(&frames, &cursor, true)
        };
        let fp_disabled = fp_of(&Arc::new(disabled_captions));
        let fp_enabled = fp_of(&Arc::new(enabled_captions));
        let fp_edited = fp_of(&Arc::new(edited_captions));
        assert_ne!(fp_disabled, fp_enabled);
        assert_ne!(fp_enabled, fp_edited);
        assert_ne!(base_fingerprint, fp_enabled);

        let fps_changed = build_uniforms(&constants, &project, &cursor, &frames, 0, 60, resolution);
        assert_ne!(
            fps_changed.frame_span_fingerprint(&frames, &cursor, true),
            base_fingerprint
        );
        let resolution_changed = build_uniforms(
            &constants,
            &project,
            &cursor,
            &frames,
            0,
            FPS,
            XY::new(SIZE * 2, SIZE),
        );
        assert_ne!(
            resolution_changed.frame_span_fingerprint(&frames, &cursor, true),
            base_fingerprint
        );
        let render_display_changed = base.frame_span_fingerprint(&frames, &cursor, false);
        assert_ne!(render_display_changed, base_fingerprint);
    }

    #[tokio::test]
    async fn fingerprint_tracks_time_variant_sources_conservatively() {
        let constants = constants(false).await;
        let resolution = XY::new(SIZE, SIZE);
        let cursor = cursor_moves();
        let project = Arc::new(base_project());
        let frames = decoders_frames(Some(screen_frame(1)), None, 0.5, false);
        let fp_at = |project: &Arc<ProjectConfiguration>,
                     cursor: &CursorEvents,
                     frames: &DecodedSegmentFrames,
                     frame_number: u32| {
            build_uniforms(
                &constants,
                project,
                cursor,
                frames,
                frame_number,
                FPS,
                resolution,
            )
            .frame_span_fingerprint(frames, cursor, true)
        };
        let frame3 = fp_at(&project, &cursor, &frames, 3);
        let frame4 = fp_at(&project, &cursor, &frames, 4);
        assert_eq!(frame3, frame4);
        assert!(
            !build_uniforms(&constants, &project, &cursor, &frames, 3, FPS, resolution)
                .full_frame_time_variant(&frames, &cursor)
        );

        let mut clicking = cursor.clone();
        clicking.clicks.push(CursorClickEvent {
            active_modifiers: vec![],
            cursor_num: 0,
            cursor_id: "0".to_string(),
            time_ms: 480.0,
            down: true,
        });
        let click_frame3 = fp_at(&project, &clicking, &frames, 3);
        let click_frame4 = fp_at(&project, &clicking, &frames, 4);
        assert_ne!(click_frame3, click_frame4);
        assert!(
            build_uniforms(&constants, &project, &clicking, &frames, 3, FPS, resolution)
                .full_frame_time_variant(&frames, &clicking)
        );

        let mut idle = base_project();
        idle.cursor.hide_when_idle = true;
        let idle = Arc::new(idle);
        let idle_frame3 = fp_at(&idle, &cursor, &frames, 3);
        let idle_frame4 = fp_at(&idle, &cursor, &frames, 4);
        assert_ne!(idle_frame3, idle_frame4);

        let animated = Arc::new(ProjectConfiguration {
            background: cap_project::BackgroundConfiguration {
                source: BackgroundSource::AnimatedGradient {
                    config: Default::default(),
                },
                ..Default::default()
            },
            ..Default::default()
        });
        let animated_frame3 = fp_at(&animated, &CursorEvents::default(), &frames, 3);
        let animated_frame4 = fp_at(&animated, &CursorEvents::default(), &frames, 4);
        assert_ne!(animated_frame3, animated_frame4);
        assert!(
            build_uniforms(
                &constants,
                &animated,
                &CursorEvents::default(),
                &frames,
                3,
                FPS,
                resolution
            )
            .full_frame_time_variant(&frames, &CursorEvents::default())
        );

        let captions = Arc::new(captioned_project("hello", 0.0, 5.0, true));
        let caption_frame3 = fp_at(&captions, &CursorEvents::default(), &frames, 3);
        let caption_frame4 = fp_at(&captions, &CursorEvents::default(), &frames, 4);
        assert_eq!(caption_frame3, caption_frame4);
        assert!(
            build_uniforms(
                &constants,
                &captions,
                &CursorEvents::default(),
                &frames,
                3,
                FPS,
                resolution
            )
            .has_prepared_dynamic_layers()
        );

        let disabled_captions = Arc::new(captioned_project("hello", 0.0, 5.0, false));
        let disabled_frame3 = fp_at(&disabled_captions, &CursorEvents::default(), &frames, 3);
        let disabled_frame4 = fp_at(&disabled_captions, &CursorEvents::default(), &frames, 4);
        assert_eq!(disabled_frame3, disabled_frame4);

        let image_project: Arc<ProjectConfiguration> = Arc::new(
            serde_json::from_value(serde_json::json!({
                "timeline": {
                    "segments": [{
                        "recordingClip": 0,
                        "start": 0.0,
                        "end": 5.0,
                        "timescale": 1.0
                    }],
                    "zoomSegments": [],
                    "imageSegments": [{
                        "start": 0.0,
                        "end": 5.0,
                        "path": "missing.png"
                    }]
                }
            }))
            .unwrap(),
        );
        let image_uniforms = build_uniforms(
            &constants,
            &image_project,
            &CursorEvents::default(),
            &frames,
            3,
            FPS,
            resolution,
        );
        assert!(!image_uniforms.full_frame_time_variant(&frames, &CursorEvents::default()));
        assert!(image_uniforms.has_prepared_dynamic_layers());

        let mut grain = base_project();
        grain.color_correction.screen.grain = 1.0;
        grain.color_correction.screen.intensity = 1.0;
        let grain = Arc::new(grain);
        let grain0 = fp_at(&grain, &CursorEvents::default(), &frames, 0);
        let grain1 = fp_at(&grain, &CursorEvents::default(), &frames, 1);
        let grain600 = fp_at(&grain, &CursorEvents::default(), &frames, 600);
        assert_ne!(grain0, grain1);
        assert_eq!(grain0, grain600);
    }

    #[tokio::test]
    async fn frame_span_key_requires_exact_frame_content_and_display_flag() {
        let constants = constants(false).await;
        let project = Arc::new(base_project());
        let cursor = CursorEvents::default();
        let frames = decoders_frames(Some(screen_frame(1)), None, 0.0, false);
        let uniforms = build_uniforms(
            &constants,
            &project,
            &cursor,
            &frames,
            0,
            FPS,
            XY::new(SIZE, SIZE),
        );
        let fingerprint = uniforms.frame_span_fingerprint(&frames, &cursor, true);
        let key = FrameSpanKey {
            fingerprint,
            render_display: true,
            screen_frame: frames.screen_frame.clone(),
            camera_frame: None,
        };
        let same = FrameSpanKey {
            fingerprint,
            render_display: true,
            screen_frame: Some(screen_frame(1)),
            camera_frame: None,
        };
        assert!(key.matches(&same));

        let mut tracker = FrameSpanTracker::new();
        assert!(!tracker.is_identical(&key));
        tracker.record_rendered(key.clone());
        assert!(tracker.is_identical(&same));
        assert_eq!(tracker.full_frames(), 1);

        let changed_screen = FrameSpanKey {
            screen_frame: Some(screen_frame(2)),
            ..same.clone()
        };
        assert!(!key.matches(&changed_screen));
        assert!(!tracker.is_identical(&changed_screen));

        let added_camera = FrameSpanKey {
            camera_frame: Some(screen_frame(1)),
            ..same.clone()
        };
        assert!(!key.matches(&added_camera));

        let flipped_display = FrameSpanKey {
            render_display: false,
            ..same.clone()
        };
        assert!(!key.matches(&flipped_display));

        let mut changed_fp = key.clone();
        changed_fp.fingerprint = crate::frame_spans::Fingerprint(fingerprint.0 ^ 1);
        assert!(!key.matches(&changed_fp));
    }

    #[tokio::test]
    async fn base_fingerprint_ignores_dynamic_layers_and_tracks_base_layers() {
        let constants = constants(false).await;
        let project = Arc::new(base_project());
        let cursor = cursor_moves();
        let frames = decoders_frames(Some(screen_frame(1)), None, 0.2, false);
        let resolution = XY::new(SIZE, SIZE);
        let base = build_uniforms(&constants, &project, &cursor, &frames, 6, FPS, resolution);
        assert!(base.base_reuse_eligible(&frames, true));
        let base_fp = base.base_frame_fingerprint(true);

        let mut dynamic = base.clone();
        dynamic.interpolated_cursor = Some(InterpolatedCursorPosition {
            position: Coord::new(XY::new(0.3, 0.4)),
            velocity: XY::new(0.0, 0.0),
            cursor_id: "0".to_string(),
        });
        dynamic.cursor_size = 80.0;
        dynamic.cursor_clip_visibility = 0.4;
        dynamic.click_ripples.push(ClickRipple {
            position: Coord::new(XY::new(0.5, 0.5)),
            progress: 0.5,
        });
        let mut dynamic_texts = dynamic.texts.to_vec();
        dynamic_texts.push(sample_text());
        dynamic.texts = dynamic_texts.into();
        let mut dynamic_shapes = dynamic.shapes.to_vec();
        dynamic_shapes.push(sample_shape());
        dynamic.shapes = dynamic_shapes.into();
        let mut dynamic_masks = dynamic.masks.to_vec();
        dynamic_masks.push(sample_mask());
        dynamic.masks = dynamic_masks.into();
        dynamic.audio_visualizer.push(sample_shape());
        dynamic.display_motion = Some(DisplayMotionDelta {
            bounds: [0.0; 4],
            start_delta: XY::new(2.0, 0.0),
            size_delta: XY::new(0.0, 0.0),
        });
        dynamic.motion_blur_amount = 0.9;
        assert_eq!(base_fp, dynamic.base_frame_fingerprint(true));

        let mut changed_display = base.clone();
        changed_display.display.crop_bounds[0] += 0.25;
        assert_ne!(base_fp, changed_display.base_frame_fingerprint(true));

        let mut changed_frame = base.clone();
        changed_frame.frame_chrome = Some(frame_chrome::FrameChromeUniforms {
            composite: CompositeVideoFrameUniforms::default(),
            style: FrameStyle::MacOS,
            theme: cap_project::FrameTheme::Dark,
            url: "cap.so".to_string(),
            title: String::new(),
            raster_size: XY::new(10.0, 10.0),
            content_height: 10.0,
        });
        assert_ne!(base_fp, changed_frame.base_frame_fingerprint(true));
        assert_ne!(base_fp, base.base_frame_fingerprint(false));

        let padded = Arc::new(ProjectConfiguration {
            background: cap_project::BackgroundConfiguration {
                padding: 12.0,
                ..Default::default()
            },
            ..Default::default()
        });
        let padded_uniforms =
            build_uniforms(&constants, &padded, &cursor, &frames, 6, FPS, resolution);
        assert_ne!(base_fp, padded_uniforms.base_frame_fingerprint(true));
        assert_eq!(
            base_fp,
            build_uniforms(
                &constants,
                &Arc::new(captioned_project("hello", 0.0, 5.0, true)),
                &CursorEvents::default(),
                &frames,
                6,
                FPS,
                resolution,
            )
            .base_frame_fingerprint(true)
        );

        let mut ineligible = base.clone();
        ineligible.camera = Some(CompositeVideoFrameUniforms::default());
        assert!(!ineligible.base_reuse_eligible(&frames, true));
        let mut ineligible = base.clone();
        ineligible.camera3d = Some(camera3d::Camera3DFrame {
            pose: None,
            blur: None,
            activity: 0.5,
        });
        assert!(!ineligible.base_reuse_eligible(&frames, true));
        let mut ineligible = base.clone();
        ineligible.notch = Some(layers::NotchUniforms {
            composite: CompositeVideoFrameUniforms::default(),
            raster_size: [10.0, 10.0],
            source_crop: [0.0, 0.0, 1.0, 1.0],
        });
        assert!(!ineligible.base_reuse_eligible(&frames, true));
        let mut ineligible = base.clone();
        ineligible.audio_visualizer.push(sample_shape());
        assert!(!ineligible.base_reuse_eligible(&frames, true));
        let mut ineligible = base.clone();
        ineligible.screen_enhance = ScreenEnhanceFrame {
            deband_threshold: 0.1,
            deband_iterations: 1,
            upscale_strength: 0.5,
            detail_downscale: false,
        };
        assert!(!ineligible.base_reuse_eligible(&frames, true));
        let mut ineligible = base.clone();
        ineligible.timeline_tail = true;
        assert!(!ineligible.base_reuse_eligible(&frames, false));
        let camera_frames =
            decoders_frames(Some(screen_frame(1)), Some(screen_frame(2)), 0.2, true);
        assert!(!base.base_reuse_eligible(&camera_frames, true));
        let animated = Arc::new(ProjectConfiguration {
            background: cap_project::BackgroundConfiguration {
                source: BackgroundSource::AnimatedGradient {
                    config: Default::default(),
                },
                ..Default::default()
            },
            ..Default::default()
        });
        let animated_uniforms = build_uniforms(
            &constants,
            &animated,
            &CursorEvents::default(),
            &frames,
            6,
            FPS,
            resolution,
        );
        assert!(!animated_uniforms.base_reuse_eligible(&frames, true));
    }

    fn keyboard_project(
        style: &str,
        display_text: &str,
        keys: Vec<serde_json::Value>,
        show_typing: bool,
    ) -> ProjectConfiguration {
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": 5.0,
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "keyboardSegments": [{
                    "id": "kb-manual-0",
                    "start": 0.0,
                    "end": 5.0,
                    "displayText": display_text,
                    "keys": keys,
                }],
            },
            "keyboard": {
                "settings": {
                    "enabled": true,
                    "style": style,
                    "fadeDuration": 0.0,
                    "showTyping": show_typing,
                },
            },
        }))
        .expect("keyboard project")
    }

    #[tokio::test]
    async fn overlay_layer_state_fingerprints_track_static_and_changing_states() {
        use crate::layers::{CaptionsLayer, KeyboardLayer};

        let constants = constants(false).await;
        let resolution = XY::new(SIZE, SIZE);
        let frames = decoders_frames(Some(screen_frame(1)), None, 0.0, false);

        let captions_project = Arc::new(captioned_project("hello", 0.0, 5.0, true));
        let mut captions = CaptionsLayer::new(&constants.device, &constants.queue);
        let caption_state = |layer: &mut CaptionsLayer, frame_number: u32| {
            let uniforms = build_uniforms(
                &constants,
                &captions_project,
                &CursorEvents::default(),
                &frames,
                frame_number,
                FPS,
                resolution,
            );
            layer.prepare(&uniforms, &frames, resolution, &constants);
            layer.state_fingerprint()
        };
        let animated_early = caption_state(&mut captions, 3);
        let animated_later = caption_state(&mut captions, 4);
        assert_ne!(animated_early, animated_later);
        let held_early = caption_state(&mut captions, 10);
        let held_later = caption_state(&mut captions, 11);
        assert_eq!(held_early, held_later);

        let mut keyboard = KeyboardLayer::new(&constants.device, &constants.queue);
        let keyboard_state =
            |layer: &mut KeyboardLayer, project: &Arc<ProjectConfiguration>, frame_number: u32| {
                let uniforms = build_uniforms(
                    &constants,
                    project,
                    &CursorEvents::default(),
                    &frames,
                    frame_number,
                    FPS,
                    resolution,
                );
                layer.prepare(&uniforms, &frames, resolution, &constants, None);
                layer.state_fingerprint()
            };
        for style in ["classic", "macos"] {
            let static_project = Arc::new(keyboard_project(style, "C", vec![], false));
            let held_early = keyboard_state(&mut keyboard, &static_project, 3);
            let held_later = keyboard_state(&mut keyboard, &static_project, 4);
            assert_eq!(
                held_early, held_later,
                "static keyboard style {style} state changed"
            );
        }
        let typing_project = Arc::new(keyboard_project(
            "classic",
            "abc",
            vec![
                serde_json::json!({"key": "a", "timeOffset": 0.0}),
                serde_json::json!({"key": "b", "timeOffset": 100.0}),
                serde_json::json!({"key": "c", "timeOffset": 200.0}),
            ],
            true,
        ));
        let typing_early = keyboard_state(&mut keyboard, &typing_project, 1);
        let typing_later = keyboard_state(&mut keyboard, &typing_project, 4);
        assert_ne!(typing_early, typing_later);
        let keycaps_project = Arc::new(keyboard_project(
            "macos",
            "abc",
            vec![
                serde_json::json!({"key": "a", "timeOffset": 0.0}),
                serde_json::json!({"key": "b", "timeOffset": 100.0}),
                serde_json::json!({"key": "c", "timeOffset": 200.0}),
            ],
            true,
        ));
        let keycaps_early = keyboard_state(&mut keyboard, &keycaps_project, 1);
        let keycaps_later = keyboard_state(&mut keyboard, &keycaps_project, 4);
        assert_ne!(keycaps_early, keycaps_later);

        let directory = tempfile::tempdir().expect("tempdir");
        let image_path = directory.path().join("overlay.png");
        image::RgbaImage::from_pixel(16, 16, image::Rgba([10, 20, 30, 255]))
            .save(&image_path)
            .expect("write image");
        let image_project = Arc::new(
            serde_json::from_value::<ProjectConfiguration>(serde_json::json!({
                "timeline": {
                    "segments": [{
                        "recordingClip": 0,
                        "start": 0.0,
                        "end": 5.0,
                        "timescale": 1.0
                    }],
                    "zoomSegments": [],
                    "imageSegments": [{
                        "start": 0.0,
                        "end": 5.0,
                        "path": image_path.to_string_lossy(),
                    }],
                }
            }))
            .expect("image project"),
        );
        let image_uniforms = build_uniforms(
            &constants,
            &image_project,
            &CursorEvents::default(),
            &frames,
            3,
            FPS,
            resolution,
        );
        let mut images = crate::layers::ImageLayer::new(&constants.device);
        images.prepare(&constants, &image_uniforms).await;
        let first_state = images.state_fingerprint();
        images.prepare(&constants, &image_uniforms).await;
        assert_eq!(first_state, images.state_fingerprint());
        image::RgbaImage::from_pixel(32, 32, image::Rgba([40, 50, 60, 255]))
            .save(&image_path)
            .expect("rewrite image");
        images.refresh_metadata();
        images.prepare(&constants, &image_uniforms).await;
        assert_ne!(first_state, images.state_fingerprint());
    }
}

#[cfg(test)]
mod frame_span_gpu_tests {
    use super::*;
    use crate::frame_spans::stats_snapshot;
    use cap_project::{CursorClickEvent, CursorMoveEvent};

    macro_rules! large_stack_gpu_test {
        ($(#[$attribute:meta])* async fn $name:ident() $body:block) => {
            $(#[$attribute])*
            #[test]
            fn $name() {
                run_gpu_test(async $body);
            }
        };
    }

    fn run_gpu_test(future: impl std::future::Future<Output = ()> + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime")
                    .block_on(future);
            })
            .expect("spawn test thread")
            .join()
            .expect("test thread");
    }

    const FPS: u32 = 30;

    async fn gpu_constants(width: u32, height: u32, camera: bool) -> RenderVideoConstants {
        let recording_meta: RecordingMeta = serde_json::from_value(if camera {
            serde_json::json!({
                "pretty_name": "frame-span-gpu-camera",
                "display": { "path": "display.mp4", "fps": FPS },
                "camera": { "path": "camera.mp4", "fps": FPS },
                "audio": null,
                "cursor": null
            })
        } else {
            serde_json::json!({
                "pretty_name": "frame-span-gpu",
                "display": { "path": "display.mp4", "fps": FPS },
                "camera": null,
                "audio": null,
                "cursor": null
            })
        })
        .expect("metadata");
        let meta = recording_meta.studio_meta().expect("studio").clone();
        RenderVideoConstants::new_with_options(
            RenderOptions {
                screen_size: XY::new(width, height),
                camera_size: camera.then(|| XY::new(width, height)),
                preserve_screen_alpha: false,
            },
            recording_meta,
            meta,
        )
        .await
        .expect("graphics device")
    }

    fn pixels(width: u32, height: u32, tag: u8) -> Vec<u8> {
        let mut data = vec![0u8; (width * height * 4) as usize];
        for (index, pixel) in data.chunks_exact_mut(4).enumerate() {
            pixel[0] = ((index as u32 % 251) as u8).wrapping_add(tag);
            pixel[1] = tag
                .wrapping_mul(5)
                .wrapping_add(((index / 13) as u32 % 251) as u8);
            pixel[2] = tag.wrapping_mul(11).wrapping_add(70);
            pixel[3] = 255;
        }
        data
    }

    fn moving_cursor(frame_count: u32) -> CursorEvents {
        let mut moves: Vec<_> = (0..frame_count + 2)
            .map(|frame| CursorMoveEvent {
                active_modifiers: vec![],
                cursor_id: "0".to_string(),
                time_ms: f64::from(frame) * 1000.0 / f64::from(FPS),
                x: 0.15 + 0.55 * ((frame as f64) / frame_count.max(1) as f64),
                y: 0.35 + 0.2 * (((frame as f64) * 0.7).sin().abs()),
            })
            .collect();
        moves.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        CursorEvents {
            clicks: vec![CursorClickEvent {
                active_modifiers: vec![],
                cursor_num: 0,
                cursor_id: "0".to_string(),
                time_ms: 120.0,
                down: true,
            }],
            moves,
        }
    }

    fn captioned_project(texts: &[(&str, f64, f64)]) -> ProjectConfiguration {
        let captions: Vec<_> = texts
            .iter()
            .enumerate()
            .map(|(index, (text, start, end))| {
                serde_json::json!({
                    "id": format!("caption-{index}"),
                    "start": start,
                    "end": end,
                    "text": text,
                    "words": [],
                })
            })
            .collect();
        let end = texts.last().map_or(1.0, |(_, _, end)| *end);
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": end,
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "captionSegments": captions,
            },
            "captions": {
                "segments": captions,
                "settings": { "enabled": true },
            },
        }))
        .expect("captioned project")
    }

    fn typing_project(frame_count: u32, width: u32, height: u32) -> ProjectConfiguration {
        let text_segments: Vec<_> = (0..frame_count)
            .map(|frame| {
                let start = f64::from(frame) / f64::from(FPS);
                let end = start + 1.0 / f64::from(FPS);
                let text = "a".repeat((frame as usize % 24) + 1);
                serde_json::json!({
                    "start": start,
                    "end": end,
                    "content": text,
                    "enabled": true,
                    "center": { "x": 0.5, "y": 0.82 },
                    "size": { "x": 0.8, "y": 0.12 },
                    "fontSize": 42.0,
                    "fadeDuration": 0.0,
                    "animationIn": "none",
                    "animationOut": "none",
                    "animationInDuration": 0.0,
                    "animationOutDuration": 0.0,
                })
            })
            .collect();
        let _ = (width, height);
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": f64::from(frame_count) / f64::from(FPS),
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "textSegments": text_segments,
            }
        }))
        .expect("typing project")
    }

    fn build_uniforms(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        cursor: &CursorEvents,
        frames: &DecodedSegmentFrames,
        frame_number: u32,
        resolution_base: XY<u32>,
    ) -> ProjectUniforms {
        let cursor_smoothing = (!project.cursor.raw).then_some(SpringMassDamperSimulationConfig {
            tension: project.cursor.tension,
            mass: project.cursor.mass,
            friction: project.cursor.friction,
        });
        let click_spring = project.cursor.click_spring_config();
        let precomputed = PrecomputedCursorTimeline::new_with_anchors(
            cursor,
            cursor_smoothing,
            Some(click_spring),
            CursorAnchors::from_config(&project.cursor),
            &[],
        );
        let mut zoom = ZoomTransformTimeline::from_project(
            project,
            cursor,
            600.0,
            constants.options.screen_size,
        );
        zoom.ensure_precomputed_until((frame_number as f32 + 1.0) / FPS as f32 + 1.0);
        ProjectUniforms::new_with_precomputed_cursor(
            constants,
            project,
            frame_number,
            FPS,
            resolution_base,
            cursor,
            frames,
            600.0,
            &zoom,
            &precomputed,
        )
        .with_quality(RenderQuality::Export)
    }

    async fn export_nv12_frames(
        constants: &RenderVideoConstants,
        project: &ProjectConfiguration,
        decoders: RecordingSegmentDecoders,
        cursor: Arc<CursorEvents>,
        resolution: XY<u32>,
        frame_count: u32,
        span_optimizations: bool,
        force_cpu_readback: bool,
    ) -> Vec<(u32, u64, u32, u32, Vec<u8>)> {
        let _ = frame_count;
        let segments = vec![RenderSegment {
            cursor,
            hover_changes: Arc::default(),
            keyboard: Arc::new(Default::default()),
            decoders,
            render_display: true,
        }];
        let recordings = ProjectRecordingsMeta { segments: vec![] };
        let (sender, mut receiver) = mpsc::channel(8);
        let render = render_video_to_channel_nv12_impl(
            constants,
            project,
            sender,
            &constants.recording_meta,
            &constants.meta,
            segments,
            FPS,
            resolution,
            &recordings,
            None,
            None,
            None,
            span_optimizations,
            force_cpu_readback,
        );
        let collect = async {
            let mut frames = Vec::new();
            while let Some((frame, _)) = receiver.recv().await {
                frames.push((
                    frame.frame_number,
                    frame.target_time_ns,
                    frame.width,
                    frame.height,
                    frame.data.as_ref().to_vec(),
                ));
            }
            frames
        };
        let (result, frames) = tokio::join!(render, collect);
        result.expect("export");
        frames
    }

    large_stack_gpu_test! {
    async fn base_reuse_matches_full_render_over_cursor_captions_and_resolution_change() {
        let width = 64;
        let height = 48;
        let constants = gpu_constants(width, height, false).await;
        let cursor = Arc::new(moving_cursor(6));
        let project = Arc::new(captioned_project(&[
            ("hello", 0.0, 0.08),
            ("world", 0.08, 0.16),
            ("caption", 0.16, 1.0),
        ]));
        let frames_count = 6;
        let mut optimized = FrameRenderer::new(&constants);
        let mut baseline = FrameRenderer::new(&constants);
        baseline.set_base_reuse_enabled(false);
        let mut layers_opt =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);
        let mut layers_base =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);
        let screen_bytes = pixels(width, height, 0);
        for frame_number in 0..frames_count {
            let time = frame_number as f32 / FPS as f32;
            let frames = DecodedSegmentFrames {
                screen_size: XY::new(width, height),
                screen_frame: Some(DecodedFrame::new(screen_bytes.clone(), width, height)),
                camera_frame: None,
                segment_time: time,
                recording_time: time,
                segment_has_camera: false,
                display_placeholder: false,
            };
            let resolution = if frame_number < 4 {
                XY::new(width, height)
            } else {
                XY::new(width + width / 2, height)
            };
            let uniforms = build_uniforms(
                &constants,
                &project,
                &cursor,
                &frames,
                frame_number,
                resolution,
            );
            let optimized_frame = optimized
                .render_immediate_nv12(
                    frames.clone(),
                    uniforms.clone(),
                    &cursor,
                    true,
                    &mut layers_opt,
                )
                .await
                .expect("optimized render");
            let baseline_frame = baseline
                .render_immediate_nv12(frames, uniforms, &cursor, true, &mut layers_base)
                .await
                .expect("baseline render");
            assert_eq!(optimized_frame.width, baseline_frame.width);
            assert_eq!(optimized_frame.height, baseline_frame.height);
            assert_eq!(optimized_frame.frame_number, baseline_frame.frame_number);
            assert_eq!(
                optimized_frame.target_time_ns,
                baseline_frame.target_time_ns
            );
            assert_eq!(
                optimized_frame.data.as_ref(),
                baseline_frame.data.as_ref(),
                "frame {frame_number} pixels differ"
            );
            assert_eq!(optimized_frame.y_plane(), baseline_frame.y_plane());
            assert_eq!(optimized_frame.uv_plane(), baseline_frame.uv_plane());
        }
    }
    }

    large_stack_gpu_test! {
    async fn camera_frames_change_every_frame_and_match_baseline() {
        let width = 48;
        let height = 48;
        let constants = gpu_constants(width, height, true).await;
        let cursor = Arc::new(CursorEvents::default());
        let project = Arc::new(ProjectConfiguration::default());
        let mut optimized = FrameRenderer::new(&constants);
        let mut baseline = FrameRenderer::new(&constants);
        baseline.set_base_reuse_enabled(false);
        let mut layers_opt =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);
        let mut layers_base =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);
        let screen_bytes = pixels(width, height, 0);
        for frame_number in 0..4 {
            let time = frame_number as f32 / FPS as f32;
            let frames = DecodedSegmentFrames {
                screen_size: XY::new(width, height),
                screen_frame: Some(DecodedFrame::new(screen_bytes.clone(), width, height)),
                camera_frame: Some(DecodedFrame::new(
                    pixels(width, height, (frame_number + 1) as u8),
                    width,
                    height,
                )),
                segment_time: time,
                recording_time: time,
                segment_has_camera: true,
                display_placeholder: false,
            };
            let uniforms = build_uniforms(
                &constants,
                &project,
                &cursor,
                &frames,
                frame_number,
                XY::new(width, height),
            );
            let optimized_frame = optimized
                .render_immediate_nv12(
                    frames.clone(),
                    uniforms.clone(),
                    &cursor,
                    true,
                    &mut layers_opt,
                )
                .await
                .expect("optimized camera render");
            let baseline_frame = baseline
                .render_immediate_nv12(frames, uniforms, &cursor, true, &mut layers_base)
                .await
                .expect("baseline camera render");
            assert_eq!(optimized_frame.width, baseline_frame.width);
            assert_eq!(optimized_frame.height, baseline_frame.height);
            assert_eq!(
                optimized_frame.data.as_ref(),
                baseline_frame.data.as_ref(),
                "camera frame {frame_number} differs"
            );
        }
    }
    }

    large_stack_gpu_test! {
    async fn export_static_cursor_only_and_caption_spans_match_baseline_and_timestamps() {
        let width = 32;
        let height = 32;
        let constants = gpu_constants(width, height, false).await;
        let frame_count = 6;
        let screen_bytes = pixels(width, height, 7);
        let make_decoder = || {
            let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
            let bytes = screen_bytes.clone();
            std::thread::spawn(move || {
                while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) =
                    receiver.recv()
                {
                    let _ = reply.send(
                        DecodedFrame::new(bytes.clone(), width, height)
                            .with_presentation_secs(f64::from(time)),
                    );
                }
            });
            AsyncVideoDecoderHandle::for_test(sender, width, height)
        };
        let make_decoders = || RecordingSegmentDecoders {
            screen: make_decoder(),
            display_placeholder: false,
            camera: None,
            source_video: None,
            segment_offset: 0.0,
            transition_readers: None,
        };
        let timeline_project = |extra: serde_json::Value| -> ProjectConfiguration {
            let mut timeline = serde_json::json!({
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": f64::from(frame_count) / f64::from(FPS),
                    "timescale": 1.0
                }],
                "zoomSegments": [],
            });
            if let Some(map) = extra.as_object() {
                for (key, value) in map {
                    timeline[key] = value.clone();
                }
            }
            serde_json::from_value(serde_json::json!({ "timeline": timeline })).expect("timeline")
        };

        let static_project = timeline_project(serde_json::json!({}));
        let static_opt = export_nv12_frames(
            &constants,
            &static_project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            true,
            true,
        )
        .await;
        let static_base = export_nv12_frames(
            &constants,
            &static_project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            false,
            true,
        )
        .await;
        assert_eq!(static_opt.len(), frame_count as usize);
        assert_eq!(static_opt, static_base);
        for (index, (frame_number, target_time_ns, ..)) in static_opt.iter().enumerate() {
            let expected = index as u32;
            assert_eq!(*frame_number, expected);
            assert_eq!(
                *target_time_ns,
                (expected as u64 * 1_000_000_000) / FPS as u64
            );
        }

        let cursor_project = timeline_project(serde_json::json!({}));
        let cursor = Arc::new(moving_cursor(frame_count));
        let reuse_before = stats_snapshot();
        let cursor_opt = export_nv12_frames(
            &constants,
            &cursor_project,
            make_decoders(),
            cursor.clone(),
            XY::new(width, height),
            frame_count,
            true,
            true,
        )
        .await;
        let reuse_after = stats_snapshot();
        let cursor_base = export_nv12_frames(
            &constants,
            &cursor_project,
            make_decoders(),
            cursor,
            XY::new(width, height),
            frame_count,
            false,
            true,
        )
        .await;
        assert_eq!(cursor_opt.len(), frame_count as usize);
        assert_eq!(cursor_opt, cursor_base);
        if crate::frame_spans::enabled() {
            assert!(
                reuse_after
                    .base_texture_reused
                    .saturating_sub(reuse_before.base_texture_reused)
                    >= u64::from(frame_count - 2),
                "cursor-only span did not reuse the base texture"
            );
        }

        let caption_project = captioned_project(&[
            ("hello", 0.0, 0.08),
            ("world", 0.08, 0.16),
            ("caption", 0.16, 0.2),
        ]);
        let caption_opt = export_nv12_frames(
            &constants,
            &caption_project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            true,
            true,
        )
        .await;
        let caption_base = export_nv12_frames(
            &constants,
            &caption_project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            false,
            true,
        )
        .await;
        assert_eq!(caption_opt.len(), frame_count as usize);
        assert_eq!(caption_opt, caption_base);

        let skip_before = stats_snapshot();
        let _ = export_nv12_frames(
            &constants,
            &static_project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            true,
            true,
        )
        .await;
        let skip_after = stats_snapshot();
        if crate::frame_spans::enabled() {
            assert!(
                skip_after
                    .full_frame_spans_skipped
                    .saturating_sub(skip_before.full_frame_spans_skipped)
                    >= u64::from(frame_count - 1),
                "static span did not skip identical frames"
            );
        }
    }
    }

    large_stack_gpu_test! {
    async fn export_camera_change_matches_baseline() {
        let width = 32;
        let height = 32;
        let constants = gpu_constants(width, height, true).await;
        let frame_count = 5;
        let screen_pixels = pixels(width, height, 3);
        let make_decoders = || {
            let (screen_sender, screen_receiver) =
                std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
            let screen_bytes = screen_pixels.clone();
            std::thread::spawn(move || {
                while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) =
                    screen_receiver.recv()
                {
                    let _ = reply.send(
                        DecodedFrame::new(screen_bytes.clone(), width, height)
                            .with_presentation_secs(f64::from(time)),
                    );
                }
            });
            let (camera_sender, camera_receiver) =
                std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
            std::thread::spawn(move || {
                while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) =
                    camera_receiver.recv()
                {
                    let frame = (f64::from(time) * f64::from(FPS)).round() as u8;
                    let _ = reply.send(
                        DecodedFrame::new(pixels(width, height, frame + 20), width, height)
                            .with_presentation_secs(f64::from(time)),
                    );
                }
            });
            RecordingSegmentDecoders {
                screen: AsyncVideoDecoderHandle::for_test(screen_sender, width, height),
                display_placeholder: false,
                camera: Some(AsyncVideoDecoderHandle::for_test(
                    camera_sender,
                    width,
                    height,
                )),
                source_video: None,
                segment_offset: 0.0,
                transition_readers: None,
            }
        };
        let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": f64::from(frame_count) / f64::from(FPS),
                    "timescale": 1.0
                }],
                "zoomSegments": [],
            }
        }))
        .expect("timeline");
        let optimized = export_nv12_frames(
            &constants,
            &project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            true,
            true,
        )
        .await;
        let baseline = export_nv12_frames(
            &constants,
            &project,
            make_decoders(),
            Arc::new(CursorEvents::default()),
            XY::new(width, height),
            frame_count,
            false,
            true,
        )
        .await;
        assert_eq!(optimized.len(), frame_count as usize);
        assert_eq!(optimized, baseline);
        assert!(
            optimized
                .iter()
                .all(|(_, _, w, h, _)| *w == width && *h == height)
        );
    }
    }

    fn static_test_decoder(width: u32, height: u32, bytes: Vec<u8>) -> AsyncVideoDecoderHandle {
        let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
        std::thread::spawn(move || {
            while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) = receiver.recv() {
                let _ = reply.send(
                    DecodedFrame::new(bytes.clone(), width, height)
                        .with_presentation_secs(f64::from(time)),
                );
            }
        });
        AsyncVideoDecoderHandle::for_test(sender, width, height)
    }

    fn simple_timeline(end: f64, extra: serde_json::Value) -> ProjectConfiguration {
        let mut timeline = serde_json::json!({
            "segments": [{
                "recordingClip": 0,
                "start": 0.0,
                "end": end,
                "timescale": 1.0
            }],
            "zoomSegments": [],
        });
        if let Some(map) = extra.as_object() {
            for (key, value) in map {
                timeline[key] = value.clone();
            }
        }
        serde_json::from_value(serde_json::json!({ "timeline": timeline })).expect("timeline")
    }

    fn static_caption_project(frame_count: u32) -> ProjectConfiguration {
        let end = f64::from(frame_count) / f64::from(FPS);
        let segments = serde_json::json!([{"id": "caption-0", "start": 0.0, "end": end, "text": "hello", "words": []}]);
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": end,
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "captionSegments": segments,
            },
            "captions": {
                "segments": segments,
                "settings": {
                    "enabled": true,
                    "fadeDuration": 0.0,
                    "animation": "none",
                    "activeWordHighlight": false,
                },
            },
        }))
        .expect("static caption project")
    }

    fn static_keyboard_project(frame_count: u32, style: &str) -> ProjectConfiguration {
        let end = f64::from(frame_count) / f64::from(FPS);
        serde_json::from_value(serde_json::json!({
            "timeline": {
                "segments": [{
                    "recordingClip": 0,
                    "start": 0.0,
                    "end": end,
                    "timescale": 1.0
                }],
                "zoomSegments": [],
                "keyboardSegments": [{
                    "id": "keys-0",
                    "start": 0.0,
                    "end": end,
                    "displayText": "C",
                    "keys": [],
                }],
            },
            "keyboard": {
                "settings": {
                    "enabled": true,
                    "style": style,
                    "fadeDuration": 0.0,
                    "showTyping": false,
                },
            },
        }))
        .expect("static keyboard project")
    }

    fn export_fixture(
        constants: &RenderVideoConstants,
        project: &ProjectConfiguration,
        width: u32,
        height: u32,
        frame_count: u32,
        cursor: CursorEvents,
        span_optimizations: bool,
    ) -> impl std::future::Future<Output = Vec<(u32, u64, u32, u32, Vec<u8>)>> {
        let screen_bytes = pixels(width, height, 7);
        let decoders = RecordingSegmentDecoders {
            screen: static_test_decoder(width, height, screen_bytes),
            display_placeholder: false,
            camera: None,
            source_video: None,
            segment_offset: 0.0,
            transition_readers: None,
        };
        let project = project.clone();
        async move {
            export_nv12_frames(
                constants,
                &project,
                decoders,
                Arc::new(cursor),
                XY::new(width, height),
                frame_count,
                span_optimizations,
                true,
            )
            .await
        }
    }

    large_stack_gpu_test! {
    async fn export_static_caption_keyboard_and_image_spans_skip_and_match_baseline() {
        let width = 64;
        let height = 48;
        let frame_count = 8;
        let constants = gpu_constants(width, height, false).await;

        let caption_project = static_caption_project(frame_count);
        for style in ["classic", "macos"] {
            let project = static_keyboard_project(frame_count, style);
            let baseline = export_fixture(
                &constants,
                &project,
                width,
                height,
                frame_count,
                CursorEvents::default(),
                false,
            )
            .await;
            let before = stats_snapshot();
            let optimized = export_fixture(
                &constants,
                &project,
                width,
                height,
                frame_count,
                CursorEvents::default(),
                true,
            )
            .await;
            let after = stats_snapshot();
            assert_eq!(optimized, baseline, "keyboard style {style} diverged");
            if crate::frame_spans::enabled() {
                assert!(
                    after
                        .prepared_frame_spans_skipped
                        .saturating_sub(before.prepared_frame_spans_skipped)
                        >= u64::from(frame_count - 2),
                    "static keyboard style {style} did not skip prepared spans: {:?}",
                    after
                );
            }
        }

        let baseline = export_fixture(
            &constants,
            &caption_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            false,
        )
        .await;
        let before = stats_snapshot();
        let optimized = export_fixture(
            &constants,
            &caption_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            true,
        )
        .await;
        let after = stats_snapshot();
        assert_eq!(optimized, baseline, "static caption span diverged");
        if crate::frame_spans::enabled() {
            assert!(
                after
                    .prepared_frame_spans_skipped
                    .saturating_sub(before.prepared_frame_spans_skipped)
                    >= u64::from(frame_count - 2),
                "static caption did not skip prepared spans: {:?}",
                after
            );
        }

        let directory = tempfile::tempdir().expect("tempdir");
        let image_path = directory.path().join("overlay.png");
        image::RgbaImage::from_pixel(24, 24, image::Rgba([200, 40, 20, 255]))
            .save(&image_path)
            .expect("write image");
        let end = f64::from(frame_count) / f64::from(FPS);
        let image_project = simple_timeline(
            end,
            serde_json::json!({
                "imageSegments": [{
                    "start": 0.0,
                    "end": end,
                    "path": image_path.to_string_lossy(),
                }],
            }),
        );
        let baseline = export_fixture(
            &constants,
            &image_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            false,
        )
        .await;
        let before = stats_snapshot();
        let optimized = export_fixture(
            &constants,
            &image_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            true,
        )
        .await;
        let after = stats_snapshot();
        assert_eq!(optimized, baseline, "static image span diverged");
        if crate::frame_spans::enabled() {
            assert!(
                after
                    .prepared_frame_spans_skipped
                    .saturating_sub(before.prepared_frame_spans_skipped)
                    >= u64::from(frame_count - 2),
                "static image did not skip prepared spans: {:?}",
                after
            );
        }

        let missing_project = simple_timeline(
            end,
            serde_json::json!({
                "imageSegments": [{
                    "start": 0.0,
                    "end": end,
                    "path": "definitely-missing-overlay.png",
                }],
            }),
        );
        let baseline = export_fixture(
            &constants,
            &missing_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            false,
        )
        .await;
        let before = stats_snapshot();
        let optimized = export_fixture(
            &constants,
            &missing_project,
            width,
            height,
            frame_count,
            CursorEvents::default(),
            true,
        )
        .await;
        let after = stats_snapshot();
        assert_eq!(optimized, baseline, "missing image fallback diverged");
        if crate::frame_spans::enabled() {
            assert!(
                after
                    .prepared_frame_spans_skipped
                    .saturating_sub(before.prepared_frame_spans_skipped)
                    >= u64::from(frame_count - 2),
                "missing image fallback did not skip prepared spans: {:?}",
                after
            );
        }
    }
    }

    large_stack_gpu_test! {
    async fn prepared_span_skip_invalidates_on_resolution_change_and_reset() {
        let width = 64;
        let height = 48;
        let constants = gpu_constants(width, height, false).await;
        let project = Arc::new(static_caption_project(30));
        let cursor = CursorEvents::default();
        let screen_bytes = pixels(width, height, 3);
        let frames_for = |time: f32| DecodedSegmentFrames {
            screen_size: XY::new(width, height),
            screen_frame: Some(DecodedFrame::new(screen_bytes.clone(), width, height)),
            camera_frame: None,
            segment_time: time,
            recording_time: time,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let uniforms_for =
            |frames: &DecodedSegmentFrames, frame_number: u32, resolution: XY<u32>| {
                build_uniforms(
                    &constants,
                    &project,
                    &cursor,
                    frames,
                    frame_number,
                    resolution,
                )
            };

        let mut optimized = FrameRenderer::new(&constants);
        let mut baseline = FrameRenderer::new(&constants);
        baseline.set_base_reuse_enabled(false);
        let mut layers_opt =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);
        let mut layers_base =
            RendererLayers::new_with_options(&constants.device, &constants.queue, false);

        let resolution = XY::new(width, height);
        let frames0 = frames_for(0.0);
        let uniforms0 = uniforms_for(&frames0, 0, resolution);
        let frame0 = baseline
            .render_immediate_nv12(
                frames0.clone(),
                uniforms0.clone(),
                &cursor,
                true,
                &mut layers_base,
            )
            .await
            .expect("baseline frame 0");
        let outcome0 = optimized
            .render_nv12_span(
                frames0.clone(),
                uniforms0.clone(),
                &cursor,
                true,
                &mut layers_opt,
                true,
            )
            .await
            .expect("optimized frame 0");
        assert!(matches!(outcome0, SpanRenderOutcome::Frame(_)));

        let frames1 = frames_for(1.0 / f32::from(FPS as u16));
        let uniforms1 = uniforms_for(&frames1, 1, resolution);
        let outcome1 = optimized
            .render_nv12_span(
                frames1.clone(),
                uniforms1.clone(),
                &cursor,
                true,
                &mut layers_opt,
                true,
            )
            .await
            .expect("optimized frame 1");
        assert!(
            matches!(outcome1, SpanRenderOutcome::Skipped),
            "unchanged prepared span did not skip"
        );
        let rendered0 = optimized
            .flush_pipeline_nv12()
            .await
            .expect("pending frame")
            .expect("readback frame 0");
        assert_eq!(rendered0.data.as_ref(), frame0.data.as_ref());
        assert_eq!(rendered0.frame_number, frame0.frame_number);
        assert_eq!(rendered0.target_time_ns, frame0.target_time_ns);

        let new_resolution = XY::new(width + width / 2, height);
        let frames2 = frames_for(2.0 / f32::from(FPS as u16));
        let uniforms2 = uniforms_for(&frames2, 2, new_resolution);
        let baseline2 = baseline
            .render_immediate_nv12(
                frames2.clone(),
                uniforms2.clone(),
                &cursor,
                true,
                &mut layers_base,
            )
            .await
            .expect("baseline frame 2");
        let outcome2 = optimized
            .render_nv12_span(
                frames2.clone(),
                uniforms2.clone(),
                &cursor,
                true,
                &mut layers_opt,
                true,
            )
            .await
            .expect("optimized frame 2");
        assert!(matches!(outcome2, SpanRenderOutcome::Frame(_)));
        let rendered2 = optimized
            .flush_pipeline_nv12()
            .await
            .expect("pending frame")
            .expect("readback frame 2");
        assert_eq!(rendered2.width, baseline2.width);
        assert_eq!(rendered2.height, baseline2.height);
        assert_eq!(rendered2.data.as_ref(), baseline2.data.as_ref());

        let frames3 = frames_for(3.0 / f32::from(FPS as u16));
        let uniforms3 = uniforms_for(&frames3, 3, new_resolution);
        let outcome3 = optimized
            .render_nv12_span(
                frames3.clone(),
                uniforms3.clone(),
                &cursor,
                true,
                &mut layers_opt,
                true,
            )
            .await
            .expect("optimized frame 3");
        assert!(matches!(outcome3, SpanRenderOutcome::Skipped));
        optimized.reset_session();
        let outcome4 = optimized
            .render_nv12_span(
                frames3.clone(),
                uniforms3.clone(),
                &cursor,
                true,
                &mut layers_opt,
                true,
            )
            .await
            .expect("optimized frame after reset");
        assert!(matches!(outcome4, SpanRenderOutcome::Frame(_)));
    }
    }

    #[test]
    fn animated_captions_words_and_typing_never_false_skip_and_match_baseline() {
        // Debug-build future frames for the GPU export path are large; use the
        // same generous stack as the other rendering tests.
        std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("runtime")
                    .block_on(async {
                        let width = 48;
                        let height = 32;
                        let frame_count = 8;
                        let constants = gpu_constants(width, height, false).await;

                        let animated_frames = 4;
                        let animated_end = f64::from(animated_frames) / f64::from(FPS);
                        let animated_segments = serde_json::json!([{
                            "id": "caption-0",
                            "start": 0.0,
                            "end": animated_end,
                            "text": "hello world",
                            "words": [],
                        }]);
                        let animated: ProjectConfiguration =
                            serde_json::from_value(serde_json::json!({
                                "timeline": {
                                    "segments": [{
                                        "recordingClip": 0,
                                        "start": 0.0,
                                        "end": animated_end,
                                        "timescale": 1.0
                                    }],
                                    "zoomSegments": [],
                                    "captionSegments": animated_segments,
                                },
                                "captions": {
                                    "segments": animated_segments,
                                    "settings": { "enabled": true },
                                },
                            }))
                            .expect("animated captions");
                        let baseline = export_fixture(
                            &constants,
                            &animated,
                            width,
                            height,
                            animated_frames,
                            CursorEvents::default(),
                            false,
                        )
                        .await;
                        let before = stats_snapshot();
                        let optimized = export_fixture(
                            &constants,
                            &animated,
                            width,
                            height,
                            animated_frames,
                            CursorEvents::default(),
                            true,
                        )
                        .await;
                        let after = stats_snapshot();
                        assert_eq!(optimized, baseline, "animated caption span diverged");
                        assert_eq!(
                            after.prepared_frame_spans_skipped, before.prepared_frame_spans_skipped,
                            "animated caption skipped a changing frame: {:?}",
                            after
                        );

                        let words = serde_json::to_value(vec![
                            serde_json::json!({"text": "hello", "start": 0.0, "end": 0.12}),
                            serde_json::json!({"text": "world", "start": 0.12, "end": 0.24}),
                        ])
                        .unwrap();
                        let end = f64::from(frame_count) / f64::from(FPS);
                        let word_captions = serde_json::json!([{
                            "id": "caption-0",
                            "start": 0.0,
                            "end": end,
                            "text": "hello world",
                            "words": words,
                        }]);
                        let word_project: ProjectConfiguration =
                            serde_json::from_value(serde_json::json!({
                                "timeline": {
                                    "segments": [{
                                        "recordingClip": 0,
                                        "start": 0.0,
                                        "end": end,
                                        "timescale": 1.0
                                    }],
                                    "zoomSegments": [],
                                    "captionSegments": word_captions,
                                },
                                "captions": {
                                    "segments": word_captions,
                                    "settings": {
                                        "enabled": true,
                                        "fadeDuration": 0.0,
                                        "animation": "none",
                                        "activeWordHighlight": true,
                                        "wordTransitionDuration": 0.08,
                                    },
                                },
                            }))
                            .expect("word captions");
                        let baseline = export_fixture(
                            &constants,
                            &word_project,
                            width,
                            height,
                            frame_count,
                            CursorEvents::default(),
                            false,
                        )
                        .await;
                        let before = stats_snapshot();
                        let optimized = export_fixture(
                            &constants,
                            &word_project,
                            width,
                            height,
                            frame_count,
                            CursorEvents::default(),
                            true,
                        )
                        .await;
                        let after = stats_snapshot();
                        assert_eq!(optimized, baseline, "word-highlight caption span diverged");
                        assert!(
                            after
                                .prepared_frame_spans_skipped
                                .saturating_sub(before.prepared_frame_spans_skipped)
                                <= 1,
                            "word-highlight caption skipped a changing frame: {:?}",
                            after
                        );

                        let typing = typing_project(frame_count, width, height);
                        let baseline = export_fixture(
                            &constants,
                            &typing,
                            width,
                            height,
                            frame_count,
                            CursorEvents::default(),
                            false,
                        )
                        .await;
                        let optimized = export_fixture(
                            &constants,
                            &typing,
                            width,
                            height,
                            frame_count,
                            CursorEvents::default(),
                            true,
                        )
                        .await;
                        assert_eq!(optimized, baseline, "typing span diverged");
                    });
            })
            .expect("spawn test thread")
            .join()
            .expect("test thread");
    }

    large_stack_gpu_test! {
        #[ignore = "performance benchmark; run filtered with --test-threads=1 --nocapture"]
        async fn benchmark_frame_spans() {
        let directory = tempfile::tempdir().expect("benchmark image dir");
        let image_path = directory.path().join("overlay.png");
        image::RgbaImage::from_pixel(128, 128, image::Rgba([200, 40, 20, 255]))
            .save(&image_path)
            .expect("benchmark image");

        for (label, width, height, fixture) in [
            ("1080p-static", 1920u32, 1080u32, "static"),
            ("1080p-cursor", 1920, 1080, "cursor"),
            ("1080p-typing", 1920, 1080, "typing"),
            ("1080p-captions-hold", 1920, 1080, "captions-hold"),
            ("1080p-captions-animated", 1920, 1080, "captions-animated"),
            ("1080p-keyboard-hold", 1920, 1080, "keyboard-hold"),
            ("1080p-keycaps-hold", 1920, 1080, "keycaps-hold"),
            ("1080p-image-hold", 1920, 1080, "image-hold"),
            ("4k-static", 3840, 2160, "static"),
            ("4k-cursor", 3840, 2160, "cursor"),
            ("4k-captions-hold", 3840, 2160, "captions-hold"),
            ("4k-keyboard-hold", 3840, 2160, "keyboard-hold"),
        ] {
            let constants = gpu_constants(width, height, false).await;
            let frame_count = if width >= 3840 { 6 } else { 12 };
            let screen_bytes = pixels(width, height, 9);
            let make_decoder = || {
                let (sender, receiver) = std::sync::mpsc::channel::<decoder::VideoDecoderMessage>();
                let bytes = screen_bytes.clone();
                std::thread::spawn(move || {
                    while let Ok(decoder::VideoDecoderMessage::GetFrame(time, _, reply)) =
                        receiver.recv()
                    {
                        let _ = reply.send(
                            DecodedFrame::new(bytes.clone(), width, height)
                                .with_presentation_secs(f64::from(time)),
                        );
                    }
                });
                AsyncVideoDecoderHandle::for_test(sender, width, height)
            };
            let make_decoders = || RecordingSegmentDecoders {
                screen: make_decoder(),
                display_placeholder: false,
                camera: None,
                source_video: None,
                segment_offset: 0.0,
                transition_readers: None,
            };
            let end = f64::from(frame_count) / f64::from(FPS);
            let project = match fixture {
                "typing" => typing_project(frame_count, width, height),
                "captions-hold" => static_caption_project(frame_count),
                "captions-animated" => {
                    let segments = serde_json::json!([{
                        "id": "caption-0",
                        "start": 0.0,
                        "end": end,
                        "text": "hello world",
                        "words": [],
                    }]);
                    serde_json::from_value(serde_json::json!({
                        "timeline": {
                            "segments": [{
                                "recordingClip": 0,
                                "start": 0.0,
                                "end": end,
                                "timescale": 1.0
                            }],
                            "zoomSegments": [],
                            "captionSegments": segments,
                        },
                        "captions": {
                            "segments": segments,
                            "settings": {
                                "enabled": true,
                                "fadeDuration": 1.0,
                                "animation": "pop",
                                "activeWordHighlight": false,
                            },
                        },
                    }))
                    .expect("animated captions")
                }
                "keyboard-hold" => static_keyboard_project(frame_count, "classic"),
                "keycaps-hold" => static_keyboard_project(frame_count, "macos"),
                "image-hold" => simple_timeline(
                    end,
                    serde_json::json!({
                        "imageSegments": [{
                            "start": 0.0,
                            "end": end,
                            "path": image_path.to_string_lossy(),
                        }],
                    }),
                ),
                _ => serde_json::from_value(serde_json::json!({
                    "timeline": {
                        "segments": [{
                            "recordingClip": 0,
                            "start": 0.0,
                            "end": end,
                            "timescale": 1.0
                        }],
                        "zoomSegments": [],
                    }
                }))
                .expect("timeline"),
            };
            let cursor = if fixture == "cursor" {
                Arc::new(moving_cursor(frame_count))
            } else {
                Arc::new(CursorEvents::default())
            };
            let enabled = crate::frame_spans::enabled();
            let mode = if enabled { "after" } else { "before" };
            let before = stats_snapshot();
            let started = Instant::now();
            let frames = export_nv12_frames(
                &constants,
                &project,
                make_decoders(),
                cursor.clone(),
                XY::new(width, height),
                frame_count,
                enabled,
                false,
            )
            .await;
            let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
            let after = stats_snapshot();
            let delta = serde_json::json!({
                "fixture": label,
                "mode": mode,
                "frames": frames.len(),
                "wall_ms": (wall_ms * 100.0).round() / 100.0,
                "full_prepared": after.frames_full_prepared - before.frames_full_prepared,
                "dynamic_prepared": after.frames_dynamic_prepared - before.frames_dynamic_prepared,
                "full_composited": after.frames_full_composited - before.frames_full_composited,
                "dynamic_composited": after.frames_dynamic_composited - before.frames_dynamic_composited,
                "nv12_converted": after.frames_converted_nv12 - before.frames_converted_nv12,
                "read_back": after.frames_read_back - before.frames_read_back,
                "full_frame_skipped": after.full_frame_spans_skipped - before.full_frame_spans_skipped,
                "prepared_frame_skipped": after.prepared_frame_spans_skipped - before.prepared_frame_spans_skipped,
                "base_reused": after.base_texture_reused - before.base_texture_reused,
                "base_stored": after.base_texture_stored - before.base_texture_stored,
                "content_compares": after.content_compares - before.content_compares,
                "storage_identity_matches": after.storage_identity_matches - before.storage_identity_matches,
                "content_digest_computes": after.content_digest_computes - before.content_digest_computes,
                "content_digest_bytes": after.content_digest_bytes - before.content_digest_bytes,
                "content_digest_compares": after.content_digest_compares - before.content_digest_compares,
            });
            println!("{delta}");
        }
    }
    }
}
