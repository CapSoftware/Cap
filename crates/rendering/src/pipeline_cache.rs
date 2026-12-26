use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use crate::{
    composite_frame::CompositeSharedPipelines,
    layers::{GradientOrColorPipeline, ImageBackgroundPipeline},
    screen_enhance::ScreenEnhancePipelines,
    yuv_converter::YuvConverterPipelines,
};

const MAX_CACHED_DEVICES: usize = 4;

struct DeviceCacheEntry {
    key: usize,
    _device: wgpu::Device,
    pipelines: Arc<DevicePipelines>,
}

// Bounded LRU keyed by the live HAL device pointer; wgpu 25's Device::eq
// compares only per-Instance DeviceId, so distinct wgpu::Instances collide.
// Holding `wgpu::Device` alongside the key keeps the HAL allocation pinned
// until eviction. Holds strictly immutable pipelines, layouts, samplers, and
// glyphon::Cache (no frame buffers or textures).
static DEVICE_CACHE: LazyLock<Mutex<Vec<DeviceCacheEntry>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn device_identity(device: &wgpu::Device) -> Option<usize> {
    #[cfg(target_os = "macos")]
    {
        unsafe {
            device.as_hal::<wgpu_hal::api::Metal, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        }
    }
    #[cfg(target_os = "windows")]
    {
        let dx12 = unsafe {
            device.as_hal::<wgpu_hal::api::Dx12, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        };
        if dx12.is_some() {
            return dx12;
        }
        let vulkan = unsafe {
            device.as_hal::<wgpu_hal::api::Vulkan, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        };
        if vulkan.is_some() {
            return vulkan;
        }
        unsafe {
            device.as_hal::<wgpu_hal::api::Gles, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        }
    }
    #[cfg(target_os = "linux")]
    {
        let vulkan = unsafe {
            device.as_hal::<wgpu_hal::api::Vulkan, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        };
        if vulkan.is_some() {
            return vulkan;
        }
        unsafe {
            device.as_hal::<wgpu_hal::api::Gles, _, _>(|raw| {
                raw.map(|hal| std::ptr::from_ref(hal) as usize)
            })
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let _ = device;
        None
    }
}

#[derive(Clone)]
pub(crate) struct PipelineWithLayout {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) render_pipeline: wgpu::RenderPipeline,
}

#[derive(Clone)]
pub(crate) struct ComputePipelineWithLayout {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) pipeline: wgpu::ComputePipeline,
}

#[derive(Clone)]
pub(crate) struct AnimatedGradientPipelines {
    pub(crate) surface_layout: wgpu::BindGroupLayout,
    pub(crate) composite_layout: wgpu::BindGroupLayout,
    pub(crate) surface_pipeline: wgpu::RenderPipeline,
    pub(crate) composite_pipeline: wgpu::RenderPipeline,
    pub(crate) sampler: wgpu::Sampler,
}

#[derive(Clone)]
pub(crate) struct CursorPipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) render_pipeline: wgpu::RenderPipeline,
    pub(crate) texture_sampler: wgpu::Sampler,
}

#[derive(Clone)]
pub(crate) struct MaskPipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) render_pipeline: wgpu::RenderPipeline,
    pub(crate) blend_pipeline: wgpu::RenderPipeline,
}

#[derive(Clone)]
pub(crate) struct ImageOverlayPipelines {
    pub(crate) pipeline: wgpu::RenderPipeline,
    pub(crate) sampler: wgpu::Sampler,
}

#[derive(Clone)]
pub(crate) struct TransitionPipelines {
    pub(crate) bind_group_layout: wgpu::BindGroupLayout,
    pub(crate) frames_pipeline: wgpu::RenderPipeline,
    pub(crate) layers_pipeline: wgpu::RenderPipeline,
    pub(crate) sampler: wgpu::Sampler,
}

#[derive(Default)]
pub(crate) struct DevicePipelines {
    image_background: OnceLock<ImageBackgroundPipeline>,
    gradient_or_color: OnceLock<GradientOrColorPipeline>,
    animated_gradient: OnceLock<AnimatedGradientPipelines>,
    blur: OnceLock<PipelineWithLayout>,
    color_grade: OnceLock<PipelineWithLayout>,
    click_ripple: OnceLock<PipelineWithLayout>,
    cursor_main: OnceLock<CursorPipelines>,
    cursor_software_gl: OnceLock<CursorPipelines>,
    mask: OnceLock<MaskPipelines>,
    camera3d: OnceLock<PipelineWithLayout>,
    camera3d_blur: OnceLock<PipelineWithLayout>,
    yuv_converter: OnceLock<Arc<YuvConverterPipelines>>,
    composite: OnceLock<Arc<CompositeSharedPipelines>>,
    image_overlay: OnceLock<ImageOverlayPipelines>,
    shape_overlay: OnceLock<PipelineWithLayout>,
    text_bg: OnceLock<PipelineWithLayout>,
    caption_bg: OnceLock<PipelineWithLayout>,
    keycap: OnceLock<PipelineWithLayout>,
    glyphon_cache: OnceLock<glyphon::Cache>,
    rgba_to_nv12: OnceLock<ComputePipelineWithLayout>,
    #[cfg(target_os = "macos")]
    nv12_planes: OnceLock<ComputePipelineWithLayout>,
    #[cfg(target_os = "macos")]
    rgba_to_bgra_surface: OnceLock<PipelineWithLayout>,
    transition: OnceLock<TransitionPipelines>,
    screen_enhance: OnceLock<Arc<ScreenEnhancePipelines>>,
}

impl DevicePipelines {
    pub(crate) fn core_layers_warm(&self) -> bool {
        self.image_background.get().is_some()
            && self.gradient_or_color.get().is_some()
            && self.blur.get().is_some()
            && self.color_grade.get().is_some()
            && self.click_ripple.get().is_some()
            && self.camera3d.get().is_some()
            && self.camera3d_blur.get().is_some()
            && self.yuv_converter.get().is_some()
            && self.composite.get().is_some()
    }

    pub(crate) fn image_background(
        &self,
        init: impl FnOnce() -> ImageBackgroundPipeline,
    ) -> ImageBackgroundPipeline {
        self.image_background.get_or_init(init).clone()
    }

    pub(crate) fn gradient_or_color(
        &self,
        init: impl FnOnce() -> GradientOrColorPipeline,
    ) -> GradientOrColorPipeline {
        self.gradient_or_color.get_or_init(init).clone()
    }

    pub(crate) fn animated_gradient(
        &self,
        init: impl FnOnce() -> AnimatedGradientPipelines,
    ) -> AnimatedGradientPipelines {
        self.animated_gradient.get_or_init(init).clone()
    }

    pub(crate) fn blur(&self, init: impl FnOnce() -> PipelineWithLayout) -> PipelineWithLayout {
        self.blur.get_or_init(init).clone()
    }

    pub(crate) fn color_grade(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.color_grade.get_or_init(init).clone()
    }

    pub(crate) fn click_ripple(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.click_ripple.get_or_init(init).clone()
    }

    pub(crate) fn cursor(
        &self,
        software_gl_preview: bool,
        init: impl FnOnce() -> CursorPipelines,
    ) -> CursorPipelines {
        let slot = if software_gl_preview {
            &self.cursor_software_gl
        } else {
            &self.cursor_main
        };
        slot.get_or_init(init).clone()
    }

    pub(crate) fn mask(&self, init: impl FnOnce() -> MaskPipelines) -> MaskPipelines {
        self.mask.get_or_init(init).clone()
    }

    pub(crate) fn camera3d(&self, init: impl FnOnce() -> PipelineWithLayout) -> PipelineWithLayout {
        self.camera3d.get_or_init(init).clone()
    }

    pub(crate) fn camera3d_blur(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.camera3d_blur.get_or_init(init).clone()
    }

    pub(crate) fn yuv_converter(
        &self,
        init: impl FnOnce() -> YuvConverterPipelines,
    ) -> Arc<YuvConverterPipelines> {
        Arc::clone(self.yuv_converter.get_or_init(|| Arc::new(init())))
    }

    pub(crate) fn composite(
        &self,
        init: impl FnOnce() -> CompositeSharedPipelines,
    ) -> Arc<CompositeSharedPipelines> {
        Arc::clone(self.composite.get_or_init(|| Arc::new(init())))
    }

    pub(crate) fn image_overlay(
        &self,
        init: impl FnOnce() -> ImageOverlayPipelines,
    ) -> ImageOverlayPipelines {
        self.image_overlay.get_or_init(init).clone()
    }

    pub(crate) fn shape_overlay(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.shape_overlay.get_or_init(init).clone()
    }

    pub(crate) fn text_bg(&self, init: impl FnOnce() -> PipelineWithLayout) -> PipelineWithLayout {
        self.text_bg.get_or_init(init).clone()
    }

    pub(crate) fn caption_bg(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.caption_bg.get_or_init(init).clone()
    }

    pub(crate) fn keycap(&self, init: impl FnOnce() -> PipelineWithLayout) -> PipelineWithLayout {
        self.keycap.get_or_init(init).clone()
    }

    pub(crate) fn glyphon_cache(&self, device: &wgpu::Device) -> glyphon::Cache {
        self.glyphon_cache
            .get_or_init(|| glyphon::Cache::new(device))
            .clone()
    }

    pub(crate) fn rgba_to_nv12(
        &self,
        init: impl FnOnce() -> ComputePipelineWithLayout,
    ) -> ComputePipelineWithLayout {
        self.rgba_to_nv12.get_or_init(init).clone()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn nv12_planes(
        &self,
        init: impl FnOnce() -> ComputePipelineWithLayout,
    ) -> ComputePipelineWithLayout {
        self.nv12_planes.get_or_init(init).clone()
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn rgba_to_bgra_surface(
        &self,
        init: impl FnOnce() -> PipelineWithLayout,
    ) -> PipelineWithLayout {
        self.rgba_to_bgra_surface.get_or_init(init).clone()
    }

    pub(crate) fn transition(
        &self,
        init: impl FnOnce() -> TransitionPipelines,
    ) -> TransitionPipelines {
        self.transition.get_or_init(init).clone()
    }

    pub(crate) fn screen_enhance(
        &self,
        init: impl FnOnce() -> ScreenEnhancePipelines,
    ) -> Arc<ScreenEnhancePipelines> {
        Arc::clone(self.screen_enhance.get_or_init(|| Arc::new(init())))
    }
}

pub(crate) fn for_device(device: &wgpu::Device) -> Arc<DevicePipelines> {
    let Some(key) = device_identity(device) else {
        return Arc::new(DevicePipelines::default());
    };
    let mut cache = DEVICE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(index) = cache.iter().position(|entry| entry.key == key) {
        let entry = cache.remove(index);
        let pipelines = Arc::clone(&entry.pipelines);
        cache.push(entry);
        return pipelines;
    }
    if cache.len() >= MAX_CACHED_DEVICES {
        cache.remove(0);
    }
    let pipelines = Arc::new(DevicePipelines::default());
    cache.push(DeviceCacheEntry {
        key,
        _device: device.clone(),
        pipelines: Arc::clone(&pipelines),
    });
    pipelines
}

pub(crate) fn core_layers_warm(device: &wgpu::Device) -> bool {
    let Some(key) = device_identity(device) else {
        return false;
    };
    let cache = DEVICE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache
        .iter()
        .find(|entry| entry.key == key)
        .is_some_and(|entry| entry.pipelines.core_layers_warm())
}

pub(crate) fn same_device(a: &wgpu::Device, b: &wgpu::Device) -> bool {
    match (device_identity(a), device_identity(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

pub fn evict_device_pipelines(device: &wgpu::Device) {
    let Some(key) = device_identity(device) else {
        return;
    };
    let mut cache = DEVICE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.retain(|entry| entry.key != key);
    drop(cache);
    crate::evict_pooled_layers(device);
}

#[cfg(test)]
pub(crate) fn is_device_cached(device: &wgpu::Device) -> bool {
    let Some(key) = device_identity(device) else {
        return false;
    };
    let cache = DEVICE_CACHE.lock().unwrap_or_else(PoisonError::into_inner);
    cache.iter().any(|entry| entry.key == key)
}

#[cfg(test)]
pub(crate) fn cached_device_count() -> usize {
    DEVICE_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        BackgroundTextureCache, DecodedFrame, DecodedSegmentFrames, FrameRenderer, ProjectUniforms,
        RenderOptions, RenderQuality, RenderVideoConstants, RendererLayers, ZoomTransformTimeline,
        create_shared_device,
    };
    use cap_project::{BackgroundSource, CursorEvents, ProjectConfiguration, RecordingMeta, XY};

    static PIPELINE_CACHE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[tokio::test]
    async fn pipeline_cache_is_bounded_and_evicts_lru() {
        let _guard = PIPELINE_CACHE_TEST_LOCK.lock().await;
        let mut devices = Vec::new();
        for _ in 0..=MAX_CACHED_DEVICES {
            let Ok(shared) = create_shared_device().await else {
                eprintln!("no wgpu device; skipping");
                return;
            };
            let _ = for_device(&shared.device);
            devices.push(shared.device);
        }

        assert!(cached_device_count() <= MAX_CACHED_DEVICES);
        assert!(
            !is_device_cached(&devices[0]),
            "oldest device should be evicted once cache exceeds MAX_CACHED_DEVICES"
        );
        assert!(same_device(&devices[0], &devices[0]));
        assert!(!same_device(&devices[0], &devices[1]));

        let target = &devices[MAX_CACHED_DEVICES];
        let _ = for_device(target);
        assert!(is_device_cached(target));
        evict_device_pipelines(target);
        assert!(!is_device_cached(target));

        for device in &devices {
            evict_device_pipelines(device);
        }
    }

    fn write_wallpaper(path: &std::path::Path, seed: u8) {
        let img = image::RgbaImage::from_fn(128, 72, |x, y| {
            image::Rgba([
                ((x * 3) as u8).wrapping_add(seed),
                ((y * 5) as u8).wrapping_add(seed.wrapping_mul(2)),
                ((x + y) as u8).wrapping_add(seed.wrapping_mul(3)),
                255,
            ])
        });
        img.save(path).unwrap();
    }

    fn test_screen_frame(size: XY<u32>, frame: u32) -> DecodedSegmentFrames {
        let mut pixels = Vec::with_capacity((size.x * size.y * 4) as usize);
        for y in 0..size.y {
            for x in 0..size.x {
                pixels.push(((x * 2 + frame * 7) % 256) as u8);
                pixels.push(((y * 3 + frame * 11) % 256) as u8);
                pixels.push(((x + y + frame * 13) % 256) as u8);
                pixels.push(255);
            }
        }
        DecodedSegmentFrames {
            screen_size: size,
            screen_frame: Some(DecodedFrame::new(pixels, size.x, size.y)),
            camera_frame: None,
            segment_time: frame as f32 / 30.0,
            recording_time: frame as f32 / 30.0,
            segment_has_camera: false,
            display_placeholder: false,
        }
    }

    async fn render_single_export_frame(
        constants: &RenderVideoConstants,
        project: &Arc<ProjectConfiguration>,
        output: XY<u32>,
        screen: XY<u32>,
        frame: u32,
    ) -> Vec<u8> {
        let cursor = CursorEvents::default();
        let mut zoom = ZoomTransformTimeline::new(
            &[],
            None,
            &cursor,
            project.screen_movement_spring,
            1.0,
            None,
        );
        zoom.ensure_precomputed_until((frame as f32 + 1.0) / 30.0);
        let segment_frames = test_screen_frame(screen, frame);
        let uniforms = ProjectUniforms::new(
            constants,
            project,
            frame,
            30,
            output,
            &cursor,
            &segment_frames,
            1.0,
            &zoom,
        )
        .with_quality(RenderQuality::Export);
        let mut renderer = FrameRenderer::new(constants);
        let mut layers = RendererLayers::new_for_export(
            &constants.device,
            &constants.queue,
            constants.is_software_adapter,
            &constants._adapter.get_info(),
            true,
        );
        let rendered = renderer
            .render_immediate(segment_frames, uniforms, &cursor, true, &mut layers)
            .await
            .unwrap();
        let mut packed = Vec::with_capacity((rendered.width * rendered.height * 4) as usize);
        let row_bytes = (rendered.width * 4) as usize;
        for row in rendered
            .data
            .chunks(rendered.padded_bytes_per_row as usize)
            .take(rendered.height as usize)
        {
            packed.extend_from_slice(&row[..row_bytes]);
        }
        packed
    }

    #[tokio::test]
    async fn cached_pipelines_and_backgrounds_are_bit_exact_across_resolutions_and_updates() {
        let _guard = PIPELINE_CACHE_TEST_LOCK.lock().await;
        let Ok(warm_device) = create_shared_device().await else {
            eprintln!("no wgpu device; skipping");
            return;
        };
        let Ok(cold_device) = create_shared_device().await else {
            return;
        };

        let dir = tempfile::tempdir().unwrap();
        let wp1 = dir.path().join("wp1.png");
        let wp2 = dir.path().join("wp2.png");
        write_wallpaper(&wp1, 10);
        write_wallpaper(&wp2, 90);

        let screen = XY::new(160, 90);
        let mut recording_meta: RecordingMeta = serde_json::from_value(serde_json::json!({
            "pretty_name": "cache-equivalence",
            "segments": [{ "display": { "path": "display.mp4", "fps": 30 } }]
        }))
        .unwrap();
        recording_meta.project_path = dir.path().to_path_buf();
        let studio_meta = recording_meta.studio_meta().unwrap().clone();
        let options = RenderOptions {
            screen_size: screen,
            camera_size: None,
            preserve_screen_alpha: false,
        };

        let editor_constants = RenderVideoConstants::from_shared_device(
            warm_device.clone(),
            options,
            studio_meta.clone(),
            recording_meta.clone(),
            Arc::new(BackgroundTextureCache::default()),
        );

        let mut preview_project = ProjectConfiguration::default();
        preview_project.background.source = BackgroundSource::Wallpaper {
            path: Some(wp1.to_string_lossy().into_owned()),
        };
        preview_project.background.blur = 12.0;
        preview_project.background.padding = 10.0;
        let preview_project = Arc::new(preview_project);

        // Tests that do not take the lock share DEVICE_CACHE and can evict this
        // device while the preview renders, so only an undisturbed run counts.
        let mut warmed = None;
        for _ in 0..20 {
            let pipelines = for_device(&warm_device.device);
            let cursor = CursorEvents::default();
            let mut zoom = ZoomTransformTimeline::new(
                &[],
                None,
                &cursor,
                preview_project.screen_movement_spring,
                1.0,
                None,
            );
            zoom.ensure_precomputed_until(1.0 / 30.0);
            let seg = test_screen_frame(screen, 0);
            let uniforms = ProjectUniforms::new(
                &editor_constants,
                &preview_project,
                0,
                30,
                XY::new(320, 180),
                &cursor,
                &seg,
                1.0,
                &zoom,
            );
            let mut renderer = FrameRenderer::new(&editor_constants);
            let mut editor_layers = RendererLayers::new_for_editor(
                &editor_constants.device,
                &editor_constants.queue,
                editor_constants.is_software_adapter,
                &editor_constants._adapter.get_info(),
            );
            let _ = renderer
                .render_immediate(seg, uniforms, &cursor, true, &mut editor_layers)
                .await
                .unwrap();
            if Arc::ptr_eq(&pipelines, &for_device(&warm_device.device)) {
                warmed = Some(pipelines.core_layers_warm());
                break;
            }
        }
        assert_eq!(warmed, Some(true));

        let mut project_wp2 = (*preview_project).clone();
        project_wp2.background.source = BackgroundSource::Wallpaper {
            path: Some(wp2.to_string_lossy().into_owned()),
        };
        project_wp2.background.blur = 0.0;
        let project_wp2 = Arc::new(project_wp2);

        let mut project_gradient = (*preview_project).clone();
        project_gradient.background.source = BackgroundSource::Gradient {
            from: [20, 40, 220],
            to: [240, 100, 30],
            angle: 45,
            noise_intensity: Some(15.0),
            noise_scale: Some(4.0),
            animated: None,
            animation_speed: None,
        };
        let project_gradient = Arc::new(project_gradient);

        let cases: [(&str, Arc<ProjectConfiguration>, XY<u32>, u32); 4] = [
            ("wp1-1080p", preview_project.clone(), XY::new(640, 360), 0),
            ("wp1-4k-like", preview_project.clone(), XY::new(960, 540), 1),
            ("wp2-switch", project_wp2.clone(), XY::new(640, 360), 2),
            ("gradient-switch", project_gradient, XY::new(480, 270), 3),
        ];

        for (name, project, output, frame) in cases {
            let warm_export_constants = RenderVideoConstants::from_shared_device(
                editor_constants.shared_device(),
                options,
                studio_meta.clone(),
                recording_meta.clone(),
                Arc::clone(&editor_constants.background_textures),
            );
            evict_device_pipelines(&cold_device.device);
            let cold_constants = RenderVideoConstants::from_shared_device(
                cold_device.clone(),
                options,
                studio_meta.clone(),
                recording_meta.clone(),
                Arc::new(BackgroundTextureCache::default()),
            );

            let warm_pixels =
                render_single_export_frame(&warm_export_constants, &project, output, screen, frame)
                    .await;
            let cold_pixels =
                render_single_export_frame(&cold_constants, &project, output, screen, frame).await;
            assert_eq!(warm_pixels, cold_pixels, "mismatch on case {name}");
        }

        let replaced = image::RgbaImage::from_fn(96, 54, |x, y| {
            image::Rgba([250, ((x * 4) % 256) as u8, ((y * 4) % 256) as u8, 255])
        });
        replaced.save(&wp2).unwrap();

        let warm_after_edit = RenderVideoConstants::from_shared_device(
            editor_constants.shared_device(),
            options,
            studio_meta.clone(),
            recording_meta.clone(),
            Arc::clone(&editor_constants.background_textures),
        );
        evict_device_pipelines(&cold_device.device);
        let cold_after_edit = RenderVideoConstants::from_shared_device(
            cold_device.clone(),
            options,
            studio_meta,
            recording_meta,
            Arc::new(BackgroundTextureCache::default()),
        );
        let warm_pixels = render_single_export_frame(
            &warm_after_edit,
            &project_wp2,
            XY::new(640, 360),
            screen,
            2,
        )
        .await;
        let cold_pixels = render_single_export_frame(
            &cold_after_edit,
            &project_wp2,
            XY::new(640, 360),
            screen,
            2,
        )
        .await;
        assert_eq!(
            warm_pixels, cold_pixels,
            "stale cached wallpaper after in-place disk update"
        );
        assert!(editor_constants.audio_levels().is_none());

        evict_device_pipelines(&warm_device.device);
        evict_device_pipelines(&cold_device.device);
    }
}
