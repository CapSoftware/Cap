use bytemuck::{Pod, Zeroable};
use cap_project::XY;
use wgpu::{include_wgsl, util::DeviceExt};

pub struct CompositeVideoFramePipeline {
    pub bind_group_layout: wgpu::BindGroupLayout,
    plain_pipeline: Option<wgpu::RenderPipeline>,
    full_pipeline: std::sync::OnceLock<wgpu::RenderPipeline>,
    full_pipeline_build: std::sync::Mutex<Option<FullPipelineBuild>>,
    sampler: wgpu::Sampler,
    no_enhancement: wgpu::TextureView,
}

/// How the full pipeline gets built next to the plain one.
enum FullPipelineBuild {
    /// Compiling on the `composite-pipeline` thread.
    Background(std::thread::JoinHandle<wgpu::RenderPipeline>),
    /// Compiled by the first draw that needs it, for exports whose project
    /// leaves no layer filter anything to do.
    OnFirstUse(Box<dyn FnOnce() -> wgpu::RenderPipeline + Send>),
}

fn shader_cache_path(
    data_dir: &std::path::Path,
    adapter: &wgpu::AdapterInfo,
) -> Option<std::path::PathBuf> {
    let key = wgpu::util::pipeline_cache_key(adapter)?;
    Some(data_dir.join("Cap").join(format!("{key}.bin")))
}

fn shader_cache_dir() -> Option<std::path::PathBuf> {
    #[cfg(test)]
    {
        let override_dir = TEST_SHADER_CACHE_DIR.with(|dir| dir.borrow().clone());
        if override_dir.is_some() {
            return override_dir;
        }
    }
    dirs::data_local_dir()
}

#[cfg(test)]
thread_local! {
    static TEST_SHADER_CACHE_DIR: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

fn cache_adapter(device: &wgpu::Device) -> Option<wgpu::AdapterInfo> {
    #[cfg(target_os = "linux")]
    {
        unsafe {
            device.as_hal::<wgpu_hal::api::Vulkan, _, _>(|hal_device| {
                let hal_device = hal_device?;
                let properties = hal_device
                    .shared_instance()
                    .raw_instance()
                    .get_physical_device_properties(hal_device.raw_physical_device());
                Some(wgpu::AdapterInfo {
                    name: String::new(),
                    vendor: properties.vendor_id,
                    device: properties.device_id,
                    device_type: wgpu::DeviceType::Other,
                    driver: String::new(),
                    driver_info: String::new(),
                    backend: wgpu::Backend::Vulkan,
                })
            })
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = device;
        None
    }
}

fn cache_path_for(device: &wgpu::Device) -> Option<std::path::PathBuf> {
    shader_cache_path(shader_cache_dir()?.as_path(), &cache_adapter(device)?)
}

fn load_pipeline_cache(device: &wgpu::Device) -> Option<wgpu::PipelineCache> {
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return None;
    }
    let path = cache_path_for(device);
    let bytes = path.as_ref().and_then(|path| std::fs::read(path).ok());
    match create_pipeline_cache(device, bytes.as_deref()) {
        Ok(cache) => Some(cache),
        Err(error) if bytes.is_some() => {
            if let Some(path) = &path {
                let _ = std::fs::remove_file(path);
            }
            tracing::warn!(%error, "shader cache rejected for this adapter; starting a new one");
            create_pipeline_cache(device, None).ok()
        }
        Err(_) => None,
    }
}

fn create_pipeline_cache(
    device: &wgpu::Device,
    data: Option<&[u8]>,
) -> Result<wgpu::PipelineCache, String> {
    device.push_error_scope(wgpu::ErrorFilter::Validation);
    let cache = unsafe {
        device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("Cap Pipeline Cache"),
            data,
            fallback: true,
        })
    };
    if let Some(error) = validation_error(device) {
        return Err(error);
    }
    Ok(cache)
}

fn validation_error(device: &wgpu::Device) -> Option<String> {
    let mut future = std::pin::pin!(device.pop_error_scope());
    let waker = std::task::Waker::noop();
    let mut context = std::task::Context::from_waker(waker);
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(error) => error.map(|error| error.to_string()),
        std::task::Poll::Pending => Some(String::from("shader cache validation did not resolve")),
    }
}

fn save_pipeline_cache(path: Option<&std::path::Path>, cache: &wgpu::PipelineCache) {
    static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _saving = SAVING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(path) = path else {
        return;
    };
    let Some(data) = cache.get_data() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temporary = path.with_extension("tmp");
    if std::fs::write(&temporary, data).is_err() {
        return;
    }
    if std::fs::rename(&temporary, path).is_err() {
        let _ = std::fs::remove_file(temporary);
    }
}

#[cfg(test)]
mod scissor_tests {
    use super::CompositeVideoFrameUniforms;

    const TARGET: wgpu::Extent3d = wgpu::Extent3d {
        width: 320,
        height: 180,
        depth_or_array_layers: 1,
    };

    fn card() -> CompositeVideoFrameUniforms {
        CompositeVideoFrameUniforms {
            target_bounds: [100.25, 25.75, 180.25, 65.75],
            target_size: [80.0, 40.0],
            border_width: 0.0,
            ..Default::default()
        }
    }

    #[test]
    fn composite_bounds_include_the_border_and_shadow_and_clip_to_the_attachment() {
        let mut card = card();
        assert_eq!(card.scissor(TARGET), Some([98, 22, 86, 46]));
        card.border_width = 5.0;
        assert_eq!(card.scissor(TARGET), Some([92, 18, 96, 56]));
        card.shadow = 50.0;
        card.shadow_size = 75.0;
        card.shadow_blur = 25.0;
        assert_eq!(card.scissor(TARGET), Some([88, 12, 106, 66]));
        card.target_bounds = [-30.0, 160.0, 50.0, 200.0];
        assert_eq!(card.scissor(TARGET), Some([0, 148, 62, 32]));
        card.target_bounds = [400.0, 160.0, 480.0, 200.0];
        assert_eq!(card.scissor(TARGET), Some([320, 148, 0, 32]));
    }

    #[test]
    fn whole_pixel_quads_stop_at_odd_attachment_edges() {
        let target = wgpu::Extent3d {
            width: 181,
            height: 65,
            ..TARGET
        };
        let mut card = card();
        assert_eq!(card.scissor(target), Some([98, 22, 83, 43]));
        card.target_bounds = [200.0, 25.75, 280.0, 65.75];
        assert_eq!(card.scissor(target), Some([181, 22, 0, 43]));
    }

    #[test]
    fn an_enabled_shadow_without_a_finite_falloff_keeps_the_full_draw() {
        let mut card = card();
        card.shadow = 100.0;
        card.shadow_opacity = 75.0;
        assert_eq!(card.scissor(TARGET), None);
        card.shadow = f32::MAX;
        card.shadow_size = f32::MAX;
        assert_eq!(card.scissor(TARGET), None);
    }

    #[test]
    fn full_frame_motion_blur_and_invalid_geometry_keep_the_full_draw() {
        let mut card = card();
        for mode in [1.0, 2.0] {
            card.motion_blur_params = [mode, 1.0, 0.08, 0.0];
            assert_eq!(card.scissor(TARGET), None);
        }
        card.motion_blur_params = [0.0; 4];
        card.shadow_size = f32::NAN;
        assert_eq!(card.scissor(TARGET), None);
        card.shadow_size = 0.0;
        card.target_bounds[2] = f32::INFINITY;
        assert_eq!(card.scissor(TARGET), None);
        card.target_bounds = [0.0, 0.0, 320.0, 180.0];
        card.target_size = [320.0, 180.0];
        assert_eq!(card.scissor(TARGET), None);
    }
}

#[cfg(test)]
mod plain_pipeline_gate_tests {
    use super::{
        CompositeVideoFrameUniforms, editor_plain_pipeline_enabled, plain_pipeline_enabled,
    };

    /// Fails to compile when a uniform is added, until someone decides whether
    /// it can give a layer filter work: then uses_layer_filters(), the
    /// shader's plain stand-ins and crate::export_may_need_layer_filters()
    /// must agree with that decision.
    #[test]
    fn path_kernel_blur_keeps_the_full_pipeline() {
        let pan = |kernel: f32, strength: f32| CompositeVideoFrameUniforms {
            frame_size: [1920.0, 1080.0],
            crop_bounds: [0.0, 0.0, 1920.0, 1080.0],
            target_size: [1920.0, 1080.0],
            motion_blur_vector: [0.01, 0.0],
            motion_blur_params: [1.0, strength, 0.0, 0.0],
            motion_blur_kernel: kernel,
            ..Default::default()
        };
        assert!(!pan(0.0, 1.0).uses_layer_filters());
        assert!(pan(1.0, 1.0).uses_layer_filters());
        // Still, or no blur: nothing for the path kernel to do.
        assert!(!pan(1.0, 0.0).uses_layer_filters());
        let still = CompositeVideoFrameUniforms {
            motion_blur_params: [0.0, 0.0, 0.0, 0.0],
            ..pan(1.0, 1.0)
        };
        assert!(!still.uses_layer_filters());
    }

    #[test]
    fn the_plain_shader_leaves_the_path_kernel_out() {
        let plain = super::plain_composite_shader();
        for path_code in ["PATH_SHADOW_TAPS", "PATH_MOVE_TAPS", "PATH_ZOOM_TAPS"] {
            assert!(!plain.contains(path_code), "plain shader keeps {path_code}");
        }
        assert!(plain.contains("fn path_kernel_on(blur_active: bool) -> bool {"));
        let full = include_str!("shaders/composite-video-frame.wgsl");
        assert!(full.contains("select(PATH_MOVE_TAPS, PATH_ZOOM_TAPS, zoom)"));
    }

    #[test]
    fn every_uniform_has_a_layer_filter_decision() {
        let CompositeVideoFrameUniforms {
            // Read by uses_layer_filters(): they give the shrink ratio.
            crop_bounds: _,
            frame_size: _,
            target_size: _,
            // Read: zoom blur keeps the full pipeline.
            motion_blur_params: _,
            // Read: blur with the path kernel keeps the full pipeline.
            motion_blur_kernel: _,
            // Read: preserved alpha turns both filters off.
            preserve_source_alpha: _,
            // Read: Enhance quality's upscale mix and detail flag.
            enhance_params: _,
            // Not read: no layer filter looks at these.
            target_bounds: _,
            output_size: _,
            motion_blur_vector: _,
            motion_blur_zoom_center: _,
            rounding_px: _,
            rounding_type: _,
            mirror_x: _,
            shadow: _,
            shadow_size: _,
            shadow_opacity: _,
            shadow_blur: _,
            opacity: _,
            border_enabled: _,
            border_width: _,
            _padding1: _,
            border_color: _,
            corner_radii: _,
            color_adjust_a: _,
            color_adjust_b: _,
            grain_params: _,
            // Only read when enhance_params.x is above zero.
            enhance_region: _,
        } = CompositeVideoFrameUniforms::default();
    }

    fn adapter(
        backend: wgpu::Backend,
        device_type: wgpu::DeviceType,
        vendor: u32,
        name: &str,
    ) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.to_string(),
            vendor,
            device: 0,
            device_type,
            driver: String::new(),
            driver_info: String::new(),
            backend,
        }
    }

    #[test]
    fn software_gl_preview_is_limited_to_llvmpipe() {
        use wgpu::{Backend::*, DeviceType::*};
        for (backend, kind, name, expected) in [
            (
                Gl,
                Cpu,
                "llvmpipe (LLVM 20.1.2, 256 bits)",
                cfg!(target_os = "linux"),
            ),
            (Gl, Cpu, "softpipe", false),
            (Gl, IntegratedGpu, "Intel", false),
            (Vulkan, Cpu, "llvmpipe", false),
            (Dx12, Cpu, "Microsoft Basic Render Driver", false),
            (Metal, IntegratedGpu, "Apple M4", false),
        ] {
            assert_eq!(
                super::software_gl_preview(&adapter(backend, kind, 0, name)),
                expected
            );
        }
    }

    #[test]
    fn only_software_adapters_get_the_plain_pipeline_in_the_editor() {
        use wgpu::{Backend::*, DeviceType::*};
        let cases = [
            (Dx12, Cpu, 0x1414, "Microsoft Basic Render Driver", true),
            (
                Vulkan,
                Cpu,
                0x10005,
                "llvmpipe (LLVM 20.1.2, 256 bits)",
                true,
            ),
            (Vulkan, Cpu, 0x1ae0, "SwiftShader Device", false),
            (Gl, Cpu, 0x10005, "llvmpipe (LLVM 20.1.2, 256 bits)", false),
            (Dx12, DiscreteGpu, 0x10de, "NVIDIA Tesla T4", false),
            (
                Dx12,
                DiscreteGpu,
                0x1002,
                "AMD Radeon PRO V710 MxGPU",
                false,
            ),
            (
                Dx12,
                IntegratedGpu,
                0x8086,
                "Intel(R) UHD Graphics 770",
                false,
            ),
            (Dx12, VirtualGpu, 0x1414, "Microsoft Hyper-V Video", false),
            (Metal, IntegratedGpu, 0, "Apple M4", false),
            (
                Vulkan,
                DiscreteGpu,
                0x10de,
                "NVIDIA GeForce RTX 4090",
                false,
            ),
        ];
        for (backend, device_type, vendor, name, expected) in cases {
            assert_eq!(
                editor_plain_pipeline_enabled(&adapter(backend, device_type, vendor, name)),
                expected,
                "{name} on {backend:?}"
            );
        }
    }

    #[test]
    fn direct3d_metal_and_lavapipe_get_the_plain_pipeline() {
        use wgpu::{Backend::*, DeviceType::*};
        let cases = [
            (Dx12, Cpu, 0x1414, "Microsoft Basic Render Driver", true),
            (
                Vulkan,
                Cpu,
                0x10005,
                "llvmpipe (LLVM 20.1.2, 256 bits)",
                true,
            ),
            (Dx12, DiscreteGpu, 0x10de, "NVIDIA Tesla T4", true),
            (Metal, IntegratedGpu, 0, "Apple M4", true),
            (
                Metal,
                IntegratedGpu,
                0x8086,
                "Intel(R) Iris(TM) Plus Graphics",
                true,
            ),
            (Vulkan, Cpu, 0x1ae0, "SwiftShader Device", false),
            (
                Dx12,
                IntegratedGpu,
                0x8086,
                "Intel(R) UHD Graphics 770",
                true,
            ),
            (Dx12, DiscreteGpu, 0x1002, "AMD Radeon PRO V710 MxGPU", true),
            (Dx12, VirtualGpu, 0x1414, "Microsoft Hyper-V Video", true),
            (
                Vulkan,
                DiscreteGpu,
                0x10de,
                "NVIDIA GeForce RTX 4090",
                false,
            ),
            (Vulkan, DiscreteGpu, 0x1002, "AMD Radeon RX 7900 XTX", false),
            (Vulkan, IntegratedGpu, 0x8086, "Intel(R) Arc", false),
            (Gl, DiscreteGpu, 0x10de, "NVIDIA GeForce RTX 4090", false),
            (Dx12, Other, 0x5143, "Qualcomm Adreno X1-85", true),
        ];
        for (backend, device_type, vendor, name, expected) in cases {
            assert_eq!(
                plain_pipeline_enabled(&adapter(backend, device_type, vendor, name)),
                expected,
                "{name} on {backend:?}"
            );
        }
    }
}

#[cfg(test)]
mod shader_cache_tests {
    use super::*;

    fn adapter(backend: wgpu::Backend, vendor: u32, device: u32) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: String::new(),
            vendor,
            device,
            device_type: wgpu::DeviceType::Other,
            driver: String::new(),
            driver_info: String::new(),
            backend,
        }
    }

    #[test]
    fn shader_cache_file_follows_the_adapter() {
        let dir = std::path::Path::new("cap-data");
        let intel = adapter(wgpu::Backend::Vulkan, 0x8086, 0x5917);
        let nvidia = adapter(wgpu::Backend::Vulkan, 0x10de, 0x1d10);
        let intel_path = shader_cache_path(dir, &intel).expect("vulkan cache path");
        let nvidia_path = shader_cache_path(dir, &nvidia).expect("vulkan cache path");
        assert_ne!(intel_path, nvidia_path);
        assert_eq!(
            intel_path,
            dir.join("Cap").join(format!(
                "{}.bin",
                wgpu::util::pipeline_cache_key(&intel).unwrap()
            ))
        );
        assert_eq!(shader_cache_path(dir, &intel), Some(intel_path.clone()));
        assert_ne!(
            intel_path.file_name().and_then(|name| name.to_str()),
            Some("shader_cache.bin")
        );
        assert!(shader_cache_path(dir, &adapter(wgpu::Backend::Metal, 0x8086, 0x5917)).is_none());
        assert!(shader_cache_path(dir, &adapter(wgpu::Backend::Dx12, 0x8086, 0x5917)).is_none());
    }

    struct CacheDir(tempfile::TempDir);

    impl CacheDir {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            TEST_SHADER_CACHE_DIR.with(|slot| *slot.borrow_mut() = Some(dir.path().to_path_buf()));
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            self.0.path()
        }
    }

    impl Drop for CacheDir {
        fn drop(&mut self) {
            TEST_SHADER_CACHE_DIR.with(|slot| *slot.borrow_mut() = None);
        }
    }

    struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn foreign_header() -> Vec<u8> {
        let mut bytes = vec![0u8; 64];
        bytes[..8].copy_from_slice(b"WGPUPLCH");
        bytes[8..12].copy_from_slice(&1u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&8u32.to_be_bytes());
        bytes[16] = 1;
        let adapter_key = [255, 255, 255, 0, 0, 0, 1, 0, 0, 0, 2, 255, 255, 255, 255];
        bytes[17..32].copy_from_slice(&adapter_key);
        bytes[56..64].copy_from_slice(&0x0FED_CBA9_8765_4321u64.to_be_bytes());
        bytes
    }

    fn pipeline_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .ok()?;
        if !adapter.features().contains(wgpu::Features::PIPELINE_CACHE) {
            eprintln!("adapter {:?} has no pipeline cache", adapter.get_info());
            return None;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("shader-cache-test"),
            required_features: wgpu::Features::PIPELINE_CACHE,
            ..Default::default()
        }))
        .expect("device");
        Some((adapter, device, queue))
    }

    fn assert_saved_cache(path: &std::path::Path, rejected: &[u8]) {
        let stored = std::fs::read(path).expect("shader cache file after recovery");
        assert!(!stored.is_empty(), "shader cache file is empty");
        assert_ne!(stored.as_slice(), rejected);
    }

    fn reload_saved_cache(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        path: &std::path::Path,
        rejected: &[u8],
        logs: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    ) {
        assert_saved_cache(path, rejected);
        let mark = logs.lock().unwrap().len();
        let pipeline = CompositeVideoFramePipeline::new(device);
        assert_eq!(draw_red(device, queue, &pipeline), vec![255, 0, 0, 255]);
        let text = {
            let bytes = logs.lock().unwrap();
            String::from_utf8_lossy(&bytes[mark..]).into_owned()
        };
        assert!(!text.contains("uncaptured wgpu error"), "{text}");
        assert!(
            !text.contains("shader cache rejected"),
            "saved cache was rejected on reload: {text}"
        );
        assert_saved_cache(path, rejected);
    }

    fn draw_red(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &CompositeVideoFramePipeline,
    ) -> Vec<u8> {
        const SIZE: u32 = 8;
        let frame = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let red = [255, 0, 0, 255].repeat((SIZE * SIZE) as usize);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &frame,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &red,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(SIZE * 4),
                rows_per_image: Some(SIZE),
            },
            frame.size(),
        );
        let side = SIZE as f32;
        let uniforms = CompositeVideoFrameUniforms {
            output_size: [side, side],
            frame_size: [side, side],
            crop_bounds: [0.0, 0.0, side, side],
            target_bounds: [0.0, 0.0, side, side],
            target_size: [side, side],
            ..Default::default()
        };
        let view = frame.create_view(&Default::default());
        let uniforms_buffer = uniforms.to_buffer(device);
        let bind_group = pipeline.bind_group(device, &uniforms_buffer, &view);
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let padded = (SIZE * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (padded * SIZE) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let out_view = output.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &out_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline.render_pipeline());
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &output,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(SIZE),
                },
            },
            output.size(),
        );
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::Wait).expect("poll");
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait).expect("map");
        let mapped = readback.slice(..).get_mapped_range();
        let center = ((4 * padded) + 16) as usize;
        mapped[center..center + 4].to_vec()
    }

    #[test]
    fn foreign_or_corrupt_shader_cache_still_draws() {
        let Some((adapter, device, queue)) = pipeline_device() else {
            eprintln!("no pipeline-cache adapter; skipping");
            return;
        };
        let cache_dir = CacheDir::new();
        let path = cache_path_for(&device).expect("per-adapter cache path");
        let expected = shader_cache_path(cache_dir.path(), &adapter.get_info())
            .expect("path from adapter info");
        assert_eq!(path, expected);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let writer = logs.clone();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(move || LogWriter(writer.clone()))
                .finish(),
        );
        crate::log_uncaptured_errors(&device, "shader-cache-test");

        let foreign = foreign_header();
        std::fs::write(&path, &foreign).unwrap();
        let pipeline = CompositeVideoFramePipeline::new(&device);
        assert_eq!(draw_red(&device, &queue, &pipeline), vec![255, 0, 0, 255]);
        reload_saved_cache(&device, &queue, &path, &foreign, &logs);

        let corrupt = b"not-a-cache";
        std::fs::write(&path, corrupt).unwrap();
        let pipeline = CompositeVideoFramePipeline::new(&device);
        assert_eq!(draw_red(&device, &queue, &pipeline), vec![255, 0, 0, 255]);
        reload_saved_cache(&device, &queue, &path, corrupt, &logs);

        let text = String::from_utf8(logs.lock().unwrap().clone()).unwrap_or_default();
        assert!(!text.contains("uncaptured wgpu error"), "{text}");
    }
}

#[cfg(test)]
mod shader_hotpath_tests {
    use super::*;

    fn test_device() -> Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
        let instance = crate::create_wgpu_instance_sync();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .ok()?;
        #[cfg(windows)]
        assert!(
            !crate::software_adapters_unusable()
                || !crate::is_software_wgpu_adapter(&adapter.get_info()),
            "drawing on WARP requires the bundled DXC compiler"
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("composite-shader-hotpath-test"),
            ..Default::default()
        }))
        .expect("create composite shader test device");
        Some((adapter, device, queue))
    }

    fn render_frame(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &CompositeVideoFramePipeline,
        src_view: &wgpu::TextureView,
        uniforms: CompositeVideoFrameUniforms,
        width: u32,
        height: u32,
    ) -> Vec<u8> {
        let uniform_buf = uniforms.to_buffer(device);
        let bind_group = pipeline.bind_group(device, &uniform_buf, src_view);
        let output = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let padded = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(padded * height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let out_view = output.create_view(&Default::default());
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &out_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(pipeline.pipeline_for(&uniforms));
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &output,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(height),
                },
            },
            output.size(),
        );
        queue.submit([encoder.finish()]);
        device.poll(wgpu::PollType::Wait).expect("poll");
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::Wait).expect("map");
        let mapped = readback.slice(..).get_mapped_range();
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for row in 0..height as usize {
            let start = row * padded as usize;
            pixels.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
        }
        pixels
    }

    #[test]
    fn shader_variants_mirror_blur_and_shadow_paths_stay_consistent() {
        let Some((_adapter, device, queue)) = test_device() else {
            return;
        };
        let src_w = 128u32;
        let src_h = 96u32;
        let out_w = 96u32;
        let out_h = 72u32;
        let mut src_pixels = vec![0u8; (src_w * src_h * 4) as usize];
        for y in 0..src_h {
            for x in 0..src_w {
                let i = ((y * src_w + x) * 4) as usize;
                src_pixels[i] = ((x * 255) / src_w) as u8;
                src_pixels[i + 1] = ((y * 255) / src_h) as u8;
                src_pixels[i + 2] = 120;
                src_pixels[i + 3] = 255;
            }
        }
        let src = CompositeVideoFramePipeline::create_frame_texture(&device, src_w, src_h);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &src,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &src_pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(src_w * 4),
                rows_per_image: Some(src_h),
            },
            src.size(),
        );
        let src_view = src.create_view(&Default::default());

        let full = CompositeVideoFramePipeline::new(&device);
        let plain = CompositeVideoFramePipeline::build(&device, true, false);
        let sw_gl = CompositeVideoFramePipeline::new_for_software_gl_preview(&device);

        let base = CompositeVideoFrameUniforms {
            crop_bounds: [0.0, 0.0, src_w as f32, src_h as f32],
            target_bounds: [12.0, 9.0, 84.0, 63.0],
            output_size: [out_w as f32, out_h as f32],
            frame_size: [src_w as f32, src_h as f32],
            target_size: [72.0, 54.0],
            rounding_px: 8.0,
            rounding_type: 1.0,
            opacity: 1.0,
            corner_radii: [1.0; 4],
            ..Default::default()
        };

        let full_still = render_frame(&device, &queue, &full, &src_view, base, out_w, out_h);
        let plain_still = render_frame(&device, &queue, &plain, &src_view, base, out_w, out_h);
        let sw_still = render_frame(&device, &queue, &sw_gl, &src_view, base, out_w, out_h);
        assert_eq!(full_still, plain_still);
        assert_eq!(full_still, sw_still);
        assert_eq!(full_still[3], 0);

        let mut pan = base;
        pan.motion_blur_vector = [0.08, 0.0];
        pan.motion_blur_params = [1.0, 0.5, 0.0, 0.0];
        let pan_unmirrored = render_frame(&device, &queue, &full, &src_view, pan, out_w, out_h);
        let pan_plain = render_frame(&device, &queue, &plain, &src_view, pan, out_w, out_h);
        assert_eq!(pan_unmirrored, pan_plain);
        let bordered_pan = CompositeVideoFrameUniforms {
            border_enabled: 1.0,
            border_width: 2.0,
            border_color: [0.2, 0.4, 0.9, 1.0],
            motion_blur_vector: [0.004, 0.0],
            ..pan
        };
        let bordered_full = render_frame(
            &device,
            &queue,
            &full,
            &src_view,
            bordered_pan,
            out_w,
            out_h,
        );
        let bordered_plain = render_frame(
            &device,
            &queue,
            &plain,
            &src_view,
            bordered_pan,
            out_w,
            out_h,
        );
        assert!(bordered_full == bordered_plain, "bordered pan blur differs");
        let mut pan_mirrored = pan;
        pan_mirrored.mirror_x = 1.0;
        pan_mirrored.motion_blur_vector = [-0.08, 0.0];
        let pan_mirrored_px = render_frame(
            &device,
            &queue,
            &full,
            &src_view,
            pan_mirrored,
            out_w,
            out_h,
        );
        for y in 20..52 {
            for x in 28..68 {
                let a = ((y * out_w + x) * 4) as usize;
                let mx = out_w - 1 - x;
                let b = ((y * out_w + mx) * 4) as usize;
                for c in 0..4 {
                    assert!(
                        pan_unmirrored[a + c].abs_diff(pan_mirrored_px[b + c]) <= 2,
                        "mirror pan mismatch at ({x},{y}) ch={c}: {} vs {}",
                        pan_unmirrored[a + c],
                        pan_mirrored_px[b + c]
                    );
                }
            }
        }

        let mut path_translucent = pan;
        path_translucent.motion_blur_kernel = 1.0;
        path_translucent.opacity = 0.5;
        path_translucent.shadow = 80.0;
        path_translucent.shadow_size = 50.0;
        path_translucent.shadow_opacity = 80.0;
        path_translucent.shadow_blur = 50.0;
        let with_shadow = render_frame(
            &device,
            &queue,
            &full,
            &src_view,
            path_translucent,
            out_w,
            out_h,
        );
        let mut path_no_shadow = path_translucent;
        path_no_shadow.shadow = 0.0;
        let without_shadow = render_frame(
            &device,
            &queue,
            &full,
            &src_view,
            path_no_shadow,
            out_w,
            out_h,
        );
        let inside_near_edge = (((out_h / 2) * out_w + 18) * 4) as usize;
        let outside_card = (((out_h / 2) * out_w + 4) * 4) as usize;
        assert!(with_shadow[inside_near_edge + 3] > without_shadow[inside_near_edge + 3]);
        assert!(with_shadow[outside_card + 3] > 0);
        assert_eq!(without_shadow[outside_card + 3], 0);

        let mut zoom = base;
        zoom.motion_blur_zoom_center = [0.5, 0.5];
        zoom.motion_blur_params = [2.0, 0.5, 0.08, 0.0];
        let zoom_full = render_frame(&device, &queue, &full, &src_view, zoom, out_w, out_h);
        let zoom_plain = render_frame(&device, &queue, &plain, &src_view, zoom, out_w, out_h);
        assert_eq!(zoom_full, zoom_plain);

        let mut path_opaque = path_translucent;
        path_opaque.opacity = 1.0;
        let opaque_with_shadow =
            render_frame(&device, &queue, &full, &src_view, path_opaque, out_w, out_h);
        let mut path_opaque_no_shadow = path_opaque;
        path_opaque_no_shadow.shadow = 0.0;
        let opaque_without_shadow = render_frame(
            &device,
            &queue,
            &full,
            &src_view,
            path_opaque_no_shadow,
            out_w,
            out_h,
        );
        let center = (((out_h / 2) * out_w + (out_w / 2)) * 4) as usize;
        assert_eq!(
            opaque_with_shadow[center..center + 4],
            opaque_without_shadow[center..center + 4]
        );
        assert!(opaque_with_shadow[outside_card + 3] > 0);
    }
}

#[derive(Debug, Clone, Copy, Pod, Zeroable)]
#[repr(C)]
pub struct CompositeVideoFrameUniforms {
    pub crop_bounds: [f32; 4],
    pub target_bounds: [f32; 4],
    pub output_size: [f32; 2],
    pub frame_size: [f32; 2],
    pub motion_blur_vector: [f32; 2],
    pub motion_blur_zoom_center: [f32; 2],
    pub motion_blur_params: [f32; 4],
    pub target_size: [f32; 2],
    pub rounding_px: f32,
    pub rounding_type: f32,
    pub mirror_x: f32,
    pub shadow: f32,
    pub shadow_size: f32,
    pub shadow_opacity: f32,
    pub shadow_blur: f32,
    pub opacity: f32,
    pub border_enabled: f32,
    pub border_width: f32,
    pub preserve_source_alpha: f32,
    /// 1 blurs along each pixel's full frame-to-frame path with equal taps
    /// and trails the shadow with the card; 0 keeps the fixed 21-tap kernels.
    pub motion_blur_kernel: f32,
    pub _padding1: [f32; 2],
    pub border_color: [f32; 4],
    /// Per-corner multipliers on `rounding_px` (top-left, top-right,
    /// bottom-left, bottom-right). All 1s = uniform rounding; the display
    /// squares its top corners against decorative frame chrome with
    /// `[0, 0, 1, 1]`.
    pub corner_radii: [f32; 4],
    /// (exposure stops, contrast, saturation, temperature).
    pub color_adjust_a: [f32; 4],
    /// (tint, fade, split_tone, vignette).
    pub color_adjust_b: [f32; 4],
    /// (grain amount, grain seed, grade-active flag, full-frame vignette
    /// flag). The active flag gates the shader's whole color pass in one
    /// uniform branch, keeping ungraded layers bit-identical to before.
    pub grain_params: [f32; 4],
    /// Output-pixel rect (x, y, width, height) of the enhanced screen texture.
    pub enhance_region: [f32; 4],
    /// (upscale mix, unused, unused, unused); zero samples the frame as is.
    pub enhance_params: [f32; 4],
}

impl Default for CompositeVideoFrameUniforms {
    fn default() -> Self {
        Self {
            crop_bounds: Default::default(),
            target_bounds: Default::default(),
            output_size: Default::default(),
            frame_size: Default::default(),
            motion_blur_vector: Default::default(),
            motion_blur_zoom_center: [0.5, 0.5],
            motion_blur_params: Default::default(),
            target_size: Default::default(),
            rounding_px: Default::default(),
            rounding_type: 0.0,
            mirror_x: Default::default(),
            shadow: Default::default(),
            shadow_size: Default::default(),
            shadow_opacity: Default::default(),
            shadow_blur: Default::default(),
            opacity: 1.0,
            border_enabled: 0.0,
            border_width: 5.0,
            preserve_source_alpha: 0.0,
            motion_blur_kernel: 0.0,
            _padding1: [0.0; 2],
            border_color: [0.0, 0.0, 0.0, 0.0],
            corner_radii: [1.0; 4],
            color_adjust_a: [0.0; 4],
            color_adjust_b: [0.0; 4],
            grain_params: [0.0; 4],
            enhance_region: [0.0; 4],
            enhance_params: [0.0; 4],
        }
    }
}

/// Intensity scaling and range clamping happen here, Rust-side, so the
/// shader never sees unscaled values and a hand-edited config can't push it
/// outside its designed ranges.
#[derive(Debug, Clone, Copy)]
pub struct ColorGradeUniformParams {
    pub color_adjust_a: [f32; 4],
    pub color_adjust_b: [f32; 4],
    pub grain_params: [f32; 4],
}

impl ColorGradeUniformParams {
    pub const IDENTITY: Self = Self {
        color_adjust_a: [0.0; 4],
        color_adjust_b: [0.0; 4],
        grain_params: [0.0; 4],
    };

    /// Must mirror the shader's own gate on `grain_params.z`.
    pub fn is_active(&self) -> bool {
        self.grain_params[2] > 0.5
    }

    /// `full_frame_vignette` selects the vignette's coordinate space: full
    /// output frame for the screen (one continuous field across card and
    /// backdrop), card-local for the camera.
    pub fn from_config(
        config: &cap_project::ColorCorrection,
        frame_number: u32,
        full_frame_vignette: bool,
    ) -> Self {
        let intensity = config.intensity.clamp(0.0, 1.0);
        let exposure_stops = config.exposure.clamp(-1.0, 1.0) * 1.5 * intensity;
        let contrast = config.contrast.clamp(-1.0, 1.0) * intensity;
        let saturation = config.saturation.clamp(-1.0, 1.0) * intensity;
        let temperature = config.temperature.clamp(-1.0, 1.0) * intensity;
        let tint = config.tint.clamp(-1.0, 1.0) * intensity;
        let fade = config.fade.clamp(0.0, 1.0) * intensity;
        let split_tone = config.split_tone.clamp(-1.0, 1.0) * intensity;
        let vignette = config.vignette.clamp(0.0, 1.0) * intensity;
        let grain = config.grain.clamp(0.0, 1.0);

        let active = [
            exposure_stops,
            contrast,
            saturation,
            temperature,
            tint,
            fade,
            split_tone,
            vignette,
            grain,
        ]
        .iter()
        .any(|v| v.abs() > 1e-4);

        // Seed is deterministic per frame number so preview and export match.
        let grain_seed = (frame_number % 600) as f32;

        Self {
            color_adjust_a: [exposure_stops, contrast, saturation, temperature],
            color_adjust_b: [tint, fade, split_tone, vignette],
            grain_params: [
                grain,
                grain_seed,
                if active { 1.0 } else { 0.0 },
                if full_frame_vignette { 1.0 } else { 0.0 },
            ],
        }
    }
}

impl CompositeVideoFrameUniforms {
    pub(crate) fn scissor(&self, target: wgpu::Extent3d) -> Option<[u32; 4]> {
        let [left, top, right, bottom] = self.target_bounds;
        let [width, height] = self.target_size;
        if self.motion_blur_params[0] != 0.0
            || !self.target_bounds.into_iter().all(f32::is_finite)
            || right <= left
            || bottom <= top
            || !self
                .target_size
                .into_iter()
                .all(|v| v.is_finite() && v > 0.0)
            || ![
                self.border_width,
                self.shadow,
                self.shadow_size,
                self.shadow_blur,
                self.shadow_opacity,
                self.rounding_px,
            ]
            .into_iter()
            .all(|v| v.is_finite() && v >= 0.0)
        {
            return None;
        }

        // In composite-video-frame.wgsl, beyond border_width + 2 only the
        // shadow can draw. Its falloff ends at shadow_size + shadow_blur,
        // both percentages of the shorter half-side scaled by shadow strength.
        // A moving card can trail a shadow beyond that, so keep its full draw.
        let half_side = (right - left).min(bottom - top) * 0.5;
        let strength = self.shadow / 100.0;
        let shadow = strength * (self.shadow_size / 100.0) * half_side
            + strength * (self.shadow_blur / 100.0) * half_side;
        // A zero-width falloff divides by zero in the shader's smoothstep.
        if !shadow.is_finite() || (self.shadow > 0.0 && shadow < f32::MIN_POSITIVE) {
            return None;
        }
        let pad = self.border_width.max(shadow) + 2.0;
        // WARP on Server 2022 can change pixels just inside an odd scissor edge.
        // Round out to whole 2x2 pixel quads before clipping to the attachment.
        let axis = |start: f32, end: f32, limit: u32| {
            let min = (2.0 * ((start - pad) / 2.0).floor()) as u32;
            let max = (2.0 * ((end + pad) / 2.0).ceil()) as u32;
            (min.min(limit), max.min(limit))
        };
        let (x, end_x) = axis(left, right.max(left + width), target.width);
        let (y, end_y) = axis(top, bottom.max(top + height), target.height);
        (x != 0 || y != 0 || end_x != target.width || end_y != target.height).then_some([
            x,
            y,
            end_x - x,
            end_y - y,
        ])
    }

    pub(crate) fn draw_in_bounds(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: wgpu::Extent3d,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) {
        // Keep rollout limited to the profiled Metal path.
        if cfg!(target_os = "macos") {
            self.draw_scissored(pass, target, draw);
        } else {
            draw(pass);
        }
    }

    pub(crate) fn draw_scissored(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        target: wgpu::Extent3d,
        draw: impl FnOnce(&mut wgpu::RenderPass<'_>),
    ) {
        let Some([x, y, width, height]) = self.scissor(target) else {
            draw(pass);
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        pass.set_scissor_rect(x, y, width, height);
        draw(pass);
        pass.set_scissor_rect(0, 0, target.width, target.height);
    }

    pub(crate) fn for_source_frame(mut self, source_size: XY<u32>) -> Self {
        let scale_x = source_size.x as f32 / self.frame_size[0].max(1.0);
        let scale_y = source_size.y as f32 / self.frame_size[1].max(1.0);

        self.crop_bounds = [
            self.crop_bounds[0] * scale_x,
            self.crop_bounds[1] * scale_y,
            self.crop_bounds[2] * scale_x,
            self.crop_bounds[3] * scale_y,
        ];
        self.frame_size = [source_size.x as f32, source_size.y as f32];

        let crop_w = self.crop_bounds[2] - self.crop_bounds[0];
        let crop_h = self.crop_bounds[3] - self.crop_bounds[1];
        let target_w = self.target_bounds[2] - self.target_bounds[0];
        let target_h = self.target_bounds[3] - self.target_bounds[1];

        if crop_w > 0.0 && crop_h > 0.0 && target_w > 0.0 && target_h > 0.0 {
            let source_aspect = crop_w / crop_h;
            let target_aspect = target_w / target_h;

            if (source_aspect - target_aspect).abs() > 0.001 {
                let scale = (target_w / crop_w).min(target_h / crop_h);
                let fitted_w = crop_w * scale;
                let fitted_h = crop_h * scale;
                let new_x0 = self.target_bounds[0] + (target_w - fitted_w) * 0.5;
                let new_y0 = self.target_bounds[1] + (target_h - fitted_h) * 0.5;

                self.target_bounds = [new_x0, new_y0, new_x0 + fitted_w, new_y0 + fitted_h];
                self.target_size = [fitted_w, fitted_h];
            }
        }

        self
    }

    pub(crate) fn source_uv_to_target(&self, position: XY<f64>) -> XY<f64> {
        let crop_size = XY::new(
            (self.crop_bounds[2] - self.crop_bounds[0]).max(f32::EPSILON) as f64,
            (self.crop_bounds[3] - self.crop_bounds[1]).max(f32::EPSILON) as f64,
        );
        let source_position =
            position * XY::new(self.frame_size[0] as f64, self.frame_size[1] as f64);
        let mut position_in_crop = (source_position
            - XY::new(self.crop_bounds[0] as f64, self.crop_bounds[1] as f64))
            / crop_size;
        if self.mirror_x != 0.0 {
            position_in_crop.x = 1.0 - position_in_crop.x;
        }

        XY::new(self.target_bounds[0] as f64, self.target_bounds[1] as f64)
            + position_in_crop * XY::new(self.target_size[0] as f64, self.target_size[1] as f64)
    }

    pub fn to_buffer(self, device: &wgpu::Device) -> wgpu::Buffer {
        device.create_buffer_init(
            &(wgpu::util::BufferInitDescriptor {
                label: Some("CompositeVideoFrameUniforms Buffer"),
                contents: bytemuck::cast_slice(&[self]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            }),
        )
    }

    /// Whether the shader's shrink ring, Enhance quality's detail filter or
    /// its upscaled texture can change this draw. Mirrors the shader's own
    /// tests in shrink_ring(), detail_amount() and sample_texture(), written
    /// so NaN counts as in use, and keeps the full pipeline from a 2.19x
    /// shrink up so the GPU's rounding of the ratio can't cross 2.2.
    ///
    /// Zoom blur draws keep the full pipeline too: its taps are dithered by a
    /// sin() hash that amplifies the last bit, and the two compiles of that
    /// same maths left some pixels one level apart on WARP and NVIDIA.
    ///
    /// So do draws that blur with the path kernel (the newer screen motion
    /// rules): the plain pipeline leaves its code out, which keeps it as
    /// cheap as before on software renderers.
    pub fn uses_layer_filters(&self) -> bool {
        let plain_sample = self.enhance_params[0] <= 0.0 && self.enhance_params[1] < 0.5;
        let no_zoom_blur = self.motion_blur_params[0] < 1.5 || self.motion_blur_params[1] < 0.001;
        let no_path_blur = self.motion_blur_kernel < 0.5
            || self.motion_blur_params[0] < 0.5
            || self.motion_blur_params[1] < 0.001;
        if !plain_sample || !no_zoom_blur || !no_path_blur {
            return true;
        }
        if self.preserve_source_alpha > 0.5 {
            return false;
        }
        let ratio = |axis: usize| {
            let crop_uv = self.crop_bounds[axis + 2] / self.frame_size[axis]
                - self.crop_bounds[axis] / self.frame_size[axis];
            self.frame_size[axis] * crop_uv / self.target_size[axis]
        };
        let below_ring = ratio(0) <= 2.19 && ratio(1) <= 2.19;
        !below_ring
    }

    pub fn write_to_buffer(&self, queue: &wgpu::Queue, buffer: &wgpu::Buffer) {
        queue.write_buffer(buffer, 0, bytemuck::bytes_of(self));
    }
}

/// Adapters that export with the plain pipeline: every adapter on Direct3D 12
/// and Metal, and lavapipe. Hardware adapters on Vulkan, which include the
/// render farm's, and GL keep the single full pipeline.
pub fn plain_pipeline_enabled(adapter: &wgpu::AdapterInfo) -> bool {
    match (adapter.backend, adapter.device_type) {
        (wgpu::Backend::Dx12 | wgpu::Backend::Metal, _) => true,
        (wgpu::Backend::Vulkan, wgpu::DeviceType::Cpu) => adapter.name.contains("llvmpipe"),
        _ => false,
    }
}

/// Adapters whose editor preview also draws with the plain pipeline: the
/// software renderers [`plain_pipeline_enabled`] accepts, where every draw's
/// shader runs on the CPU. GPUs keep the single full pipeline in the editor,
/// where a second pipeline cost memory and lengthened the worst playback frame
/// on Apple GPUs.
pub fn editor_plain_pipeline_enabled(adapter: &wgpu::AdapterInfo) -> bool {
    adapter.device_type == wgpu::DeviceType::Cpu && plain_pipeline_enabled(adapter)
}

pub(crate) fn software_gl_preview(adapter: &wgpu::AdapterInfo) -> bool {
    cfg!(target_os = "linux")
        && adapter.backend == wgpu::Backend::Gl
        && adapter.device_type == wgpu::DeviceType::Cpu
        && adapter.name.starts_with("llvmpipe")
}

/// A layer's composite uniforms on the GPU and the pipeline their last write
/// needs, so the layer always draws with the one that matches its buffer.
pub struct CompositeUniformsBuffer {
    buffer: wgpu::Buffer,
    layer_filters: bool,
}

impl CompositeUniformsBuffer {
    pub fn new(device: &wgpu::Device) -> Self {
        let uniforms = CompositeVideoFrameUniforms::default();
        Self {
            buffer: uniforms.to_buffer(device),
            layer_filters: uniforms.uses_layer_filters(),
        }
    }

    pub fn write(&mut self, queue: &wgpu::Queue, uniforms: &CompositeVideoFrameUniforms) {
        uniforms.write_to_buffer(queue, &self.buffer);
        self.layer_filters = uniforms.uses_layer_filters();
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    pub fn pipeline<'a>(
        &self,
        pipeline: &'a CompositeVideoFramePipeline,
    ) -> &'a wgpu::RenderPipeline {
        match &pipeline.plain_pipeline {
            Some(plain) if !self.layer_filters => plain,
            _ => pipeline.render_pipeline(),
        }
    }
}

// pub struct CompositeFrameResources {
//     pub bind_group: wgpu::BindGroup,
//     pub bind_group_layout: wgpu::BindGroupLayout,
//     pub uniforms_buffer: wgpu::Buffer,
//     pub sampler: wgpu::Sampler,
// }

/// composite-video-frame.wgsl with each region between `// layer filters:
/// begin <name>` and `// layer filters: end <name>` replaced by the section of
/// composite-video-frame-plain.wgsl headed `// stand-in: <name>`.
fn plain_composite_shader() -> String {
    composite_shader_with(include_str!("shaders/composite-video-frame-plain.wgsl"))
}

fn composite_shader_with(stand_ins: &str) -> String {
    let mut shader = include_str!("shaders/composite-video-frame.wgsl").to_string();
    for section in stand_ins.split("// stand-in: ").skip(1) {
        let (name, stand_in) = section.split_once('\n').expect("stand-in name line");
        let name = name.trim();
        let begin = format!("// layer filters: begin {name}");
        let end = format!("// layer filters: end {name}");
        let start = shader.find(&begin).expect("layer filter region begins");
        let stop = start
            + shader[start..]
                .find(&end)
                .expect("layer filter region ends")
            + end.len();
        shader.replace_range(start..stop, stand_in.trim());
    }
    shader
}

fn create_composite_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    cache: Option<&wgpu::PipelineCache>,
    label: &'static str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[],
                zero_initialize_workgroup_memory: false,
            },
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("PRECOMPUTE_MOTION_EDGES", f64::from(cfg!(windows)))],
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
        cache,
    })
}

impl CompositeVideoFramePipeline {
    /// One pipeline with every layer filter, for the editor, previews and
    /// thumbnails.
    pub fn new(device: &wgpu::Device) -> Self {
        Self::build(device, false, true)
    }

    /// For exports: adds a pipeline compiled without the layer filters, which
    /// draws the same pixels for less work when none applies, as in most
    /// frames of most exports, on the adapters [`plain_pipeline_enabled`]
    /// accepts. Any other adapter gets exactly [`Self::new`]. The editor uses
    /// [`Self::new_for_editor`].
    ///
    /// `may_need_layer_filters` false, from [`crate::export_may_need_layer_filters`],
    /// leaves the full pipeline uncompiled until a draw needs it, which then
    /// waits for its compile.
    pub fn new_for_export(
        device: &wgpu::Device,
        adapter: &wgpu::AdapterInfo,
        may_need_layer_filters: bool,
    ) -> Self {
        let plain = plain_pipeline_enabled(adapter);
        tracing::info!(
            adapter = %adapter.name,
            vendor = adapter.vendor,
            backend = ?adapter.backend,
            device_type = ?adapter.device_type,
            plain,
            may_need_layer_filters,
            "export composite pipelines: {}",
            match (plain, may_need_layer_filters) {
                (false, _) => "full only (plain pipeline not enabled on this adapter)",
                (true, true) => "plain, full compiling in the background",
                (true, false) => "plain, full compiled on first use (project uses no layer filter)",
            }
        );
        Self::build(device, plain, may_need_layer_filters)
    }

    /// For the editor's preview: on the adapters [`editor_plain_pipeline_enabled`]
    /// accepts, adds the plain pipeline and compiles the full one in the
    /// background, as an export that may need it does. Any other adapter gets
    /// exactly [`Self::new`].
    pub fn new_for_editor(device: &wgpu::Device, adapter: &wgpu::AdapterInfo) -> Self {
        let plain = editor_plain_pipeline_enabled(adapter);
        tracing::info!(
            adapter = %adapter.name,
            backend = ?adapter.backend,
            device_type = ?adapter.device_type,
            plain,
            "editor composite pipelines: {}",
            if plain {
                "plain, full compiling in the background (software adapter)"
            } else {
                "full only"
            }
        );
        Self::build(device, plain, true)
    }

    pub(crate) fn new_for_software_gl_preview(device: &wgpu::Device) -> Self {
        Self::build_with_shader(device, false, false, || wgpu::ShaderModuleDescriptor {
            label: Some("Composite software GL preview"),
            source: wgpu::ShaderSource::Wgsl(
                composite_shader_with(include_str!(
                    "shaders/composite-video-frame-software-gl.wgsl"
                ))
                .into(),
            ),
        })
    }

    fn build(device: &wgpu::Device, plain: bool, full_in_background: bool) -> Self {
        Self::build_with_shader(device, plain, full_in_background, || {
            include_wgsl!("shaders/composite-video-frame.wgsl")
        })
    }

    fn build_with_shader(
        device: &wgpu::Device,
        plain: bool,
        full_in_background: bool,
        shader_source: fn() -> wgpu::ShaderModuleDescriptor<'static>,
    ) -> Self {
        let pipeline_cache = load_pipeline_cache(device);
        let bind_group_layout = Self::bind_group_layout(device);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Composite Render Pipeline Layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let plain_pipeline = plain.then(|| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("composite-video-frame.wgsl (plain stand-ins)"),
                source: wgpu::ShaderSource::Wgsl(plain_composite_shader().into()),
            });
            create_composite_pipeline(
                device,
                &pipeline_layout,
                &shader,
                pipeline_cache.as_ref(),
                "Composite Render Pipeline (plain sample)",
            )
        });
        // With the plain pipeline, the usual case, the full one compiles off
        // the startup path: on a software adapter its compile is a noticeable
        // part of a short export. The first draw that needs it waits for the
        // rest of that compile, or compiles it when the project can't need it
        // and the background compile would only take CPU from the export.
        let cache_path = pipeline_cache.as_ref().and_then(|_| cache_path_for(device));
        let build_full = {
            let device = device.clone();
            let cache_path = cache_path.clone();
            let layout = pipeline_layout.clone();
            let cache = pipeline_cache.clone();
            move || {
                let shader = device.create_shader_module(shader_source());
                let pipeline = create_composite_pipeline(
                    &device,
                    &layout,
                    &shader,
                    cache.as_ref(),
                    "Composite Render Pipeline",
                );
                if let Some(cache) = &cache {
                    save_pipeline_cache(cache_path.as_deref(), cache);
                }
                pipeline
            }
        };
        let full_pipeline = std::sync::OnceLock::new();
        let full_pipeline_build = if plain_pipeline.is_some() && !full_in_background {
            Some(FullPipelineBuild::OnFirstUse(Box::new(build_full)))
        } else if plain_pipeline.is_some() {
            match std::thread::Builder::new()
                .name("composite-pipeline".into())
                .spawn(build_full.clone())
            {
                Ok(build) => Some(FullPipelineBuild::Background(build)),
                Err(error) => {
                    tracing::warn!(%error, "compiling the composite pipeline on this thread");
                    let _ = full_pipeline.set(build_full());
                    None
                }
            }
        } else {
            let _ = full_pipeline.set(build_full());
            None
        };

        if plain_pipeline.is_some()
            && let Some(cache) = &pipeline_cache
        {
            save_pipeline_cache(cache_path.as_deref(), cache);
        }

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let no_enhancement = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("Composite no-enhancement texture"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());

        Self {
            bind_group_layout,
            plain_pipeline,
            full_pipeline,
            full_pipeline_build: std::sync::Mutex::new(full_pipeline_build),
            sampler,
            no_enhancement,
        }
    }

    /// The full pipeline, which renders every layer filter.
    pub fn render_pipeline(&self) -> &wgpu::RenderPipeline {
        self.full_pipeline.get_or_init(|| {
            let build = self
                .full_pipeline_build
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("composite pipeline build runs once");
            match build {
                FullPipelineBuild::Background(build) => build
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                FullPipelineBuild::OnFirstUse(build) => {
                    tracing::info!("compiling the full composite pipeline for its first draw");
                    build()
                }
            }
        })
    }

    /// The pipeline to draw a layer with these uniforms: the full one when a
    /// layer filter can change its pixels or there is no plain pipeline,
    /// otherwise the plain one, which renders the same pixels for less work.
    pub fn pipeline_for(&self, uniforms: &CompositeVideoFrameUniforms) -> &wgpu::RenderPipeline {
        match &self.plain_pipeline {
            Some(plain) if !uniforms.uses_layer_filters() => plain,
            _ => self.render_pipeline(),
        }
    }

    fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite-video-frame.wgsl Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        })
    }

    pub fn bind_group(
        &self,
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        frame: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        self.bind_group_with_enhancement(device, uniforms, frame, None)
    }

    pub fn bind_group_with_enhancement(
        &self,
        device: &wgpu::Device,
        uniforms: &wgpu::Buffer,
        frame: &wgpu::TextureView,
        enhanced: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(frame),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(
                        enhanced.unwrap_or(&self.no_enhancement),
                    ),
                },
            ],
            label: Some("bind_group"),
        })
    }

    pub fn create_frame_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
        #[cfg(target_os = "macos")]
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_DST;
        #[cfg(not(target_os = "macos"))]
        let usage = wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST;
        device.create_texture(
            &(wgpu::TextureDescriptor {
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                label: Some("Frame Composite texture"),
                view_formats: &[],
            }),
        )
    }
}

impl Drop for CompositeVideoFramePipeline {
    fn drop(&mut self) {
        let build = self
            .full_pipeline_build
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(FullPipelineBuild::Background(build)) = build {
            let _ = build.join();
        }
    }
}
