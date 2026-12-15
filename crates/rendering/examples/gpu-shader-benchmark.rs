use anyhow::{Context, Result, ensure};
use bytemuck::{Pod, Zeroable};
use cap_rendering::create_wgpu_instance_sync;
use clap::Parser;
use std::path::{Path, PathBuf};
use std::time::Instant;
use wgpu::util::DeviceExt;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    snapshot: Option<PathBuf>,
    #[arg(long, default_value_t = 200)]
    frames: u32,
    #[arg(long, default_value_t = 60)]
    frames_4k: u32,
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn gpu() -> Result<Gpu> {
    let instance = create_wgpu_instance_sync();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .context("request GPU adapter")?;
    let info = adapter.get_info();
    eprintln!(
        "adapter={} backend={:?} device_type={:?} software={}",
        info.name,
        info.backend,
        info.device_type,
        info.device_type == wgpu::DeviceType::Cpu
    );
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .context("create GPU device")?;
    Ok(Gpu { device, queue })
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CursorUniforms {
    position_size: [f32; 4],
    output_size: [f32; 4],
    screen_bounds: [f32; 4],
    motion_vector_strength: [f32; 4],
    rotation_params: [f32; 4],
    color_adjust_a: [f32; 4],
    color_adjust_b: [f32; 4],
    grain_params: [f32; 4],
    screen_blur: [f32; 4],
    screen_card: [f32; 4],
    screen_reach: [f32; 4],
}

#[derive(Clone, Copy)]
enum CursorMode {
    PanTap,
    ZoomTap,
    PanPath,
    ZoomPath,
    OwnOnly,
    ScreenOnlyPan,
}

impl CursorMode {
    fn name(self) -> &'static str {
        match self {
            Self::PanTap => "pan-tap",
            Self::ZoomTap => "zoom-tap",
            Self::PanPath => "pan-path",
            Self::ZoomPath => "zoom-path",
            Self::OwnOnly => "own-only",
            Self::ScreenOnlyPan => "screen-only-pan",
        }
    }
}

fn cursor_uniforms(mode: CursorMode, width: u32, height: u32) -> CursorUniforms {
    let w = width as f32;
    let h = height as f32;
    let path = matches!(mode, CursorMode::PanPath | CursorMode::ZoomPath) as u32 as f32;
    let (motion, screen_blur) = match mode {
        CursorMode::PanTap | CursorMode::PanPath => (
            [w * 0.35, h * 0.12, 1.0, 1.0],
            [1.0, w * 0.12, -h * 0.04, 0.0],
        ),
        CursorMode::ZoomTap | CursorMode::ZoomPath => {
            ([w * 0.35, h * 0.12, 1.0, 1.0], [2.0, 0.5, 0.5, 0.2])
        }
        CursorMode::OwnOnly => ([w * 0.35, h * 0.12, 1.0, 1.0], [0.0; 4]),
        CursorMode::ScreenOnlyPan => ([0.0; 4], [1.0, w * 0.12, -h * 0.04, 0.0]),
    };
    CursorUniforms {
        position_size: [0.0, 0.0, w, h],
        output_size: [w, h, 0.0, 0.0],
        screen_bounds: [0.0, 0.0, w, h],
        motion_vector_strength: motion,
        rotation_params: [0.0, 0.0, 0.0, 0.0],
        color_adjust_a: [0.0; 4],
        color_adjust_b: [0.0; 4],
        grain_params: [0.0; 4],
        screen_blur,
        screen_card: [0.0, 0.0, w, h],
        screen_reach: [0.0, path, 0.0, 0.0],
    }
}

struct CursorPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    _uniform_buffer: wgpu::Buffer,
}

fn cursor_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> (wgpu::Texture, wgpu::TextureView) {
    const SIZE: u32 = 512;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let i = ((y * SIZE + x) * 4) as usize;
            let dx = x as f32 - 256.0;
            let dy = y as f32 - 190.0;
            let body = dx.abs() * 0.85 + (dy + 40.0).max(0.0) * 0.2;
            let radius = 160.0 - (x as f32 * 0.06);
            let alpha = (radius - body).clamp(0.0, 1.0);
            let stripe = ((x / 18 + y / 18) % 2) as f32 * 18.0;
            pixels[i] = (225.0 - stripe) as u8;
            pixels[i + 1] = (40.0 + (y * 120 / SIZE) as f32 + stripe * 0.5) as u8;
            pixels[i + 2] = (30.0 + (x * 100 / SIZE) as f32) as u8;
            pixels[i + 3] = (alpha * 255.0) as u8;
        }
    }
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("benchmark cursor texture"),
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
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(SIZE * 4),
            rows_per_image: Some(SIZE),
        },
        texture.size(),
    );
    let view = texture.create_view(&Default::default());
    (texture, view)
}

impl CursorPipeline {
    fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        cursor_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        uniforms: CursorUniforms,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("cursor benchmark layout"),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cursor benchmark pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("cursor benchmark pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cursor benchmark uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("cursor benchmark bind group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(cursor_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        Self {
            pipeline,
            bind_group,
            _uniform_buffer: uniform_buffer,
        }
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder, target: &wgpu::TextureView) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("cursor benchmark pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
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
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..4, 0..1);
    }
}

fn target_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("benchmark target"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

fn read_back(gpu: &Gpu, texture: &wgpu::Texture, width: u32, height: u32) -> Result<Vec<u8>> {
    let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("benchmark readback"),
        size: u64::from(padded_row) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    gpu.device.poll(wgpu::PollType::Wait)?;
    let data = buffer.slice(..).get_mapped_range();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height as usize {
        let start = row * padded_row as usize;
        pixels.extend_from_slice(&data[start..start + width as usize * 4]);
    }
    drop(data);
    buffer.unmap();
    Ok(pixels)
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn save_snapshot(dir: &Path, name: &str, pixels: &[u8], width: u32, height: u32) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    image::RgbaImage::from_raw(width, height, pixels.to_vec())
        .context("snapshot dimensions")?
        .save(dir.join(format!("{name}.png")))?;
    Ok(())
}

fn percentile(samples: &[f64], fraction: f64) -> f64 {
    samples[((samples.len() - 1) as f64 * fraction).round() as usize]
}

fn report(name: &str, width: u32, height: u32, samples: &mut [f64], hash: u64) {
    samples.sort_by(f64::total_cmp);
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    println!(
        "name={name} width={width} height={height} frames={} mean_ms={mean:.4} p50_ms={:.4} min_ms={:.4} max_ms={:.4} hash={hash:016x}",
        samples.len(),
        percentile(samples, 0.5),
        samples[0],
        samples[samples.len() - 1],
    );
}

fn render_cursor_snapshot(
    gpu: &Gpu,
    shader: &wgpu::ShaderModule,
    cursor_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    mode: CursorMode,
    dir: &Path,
) -> Result<()> {
    let (width, height) = (960u32, 540u32);
    let (target, target_view) = target_texture(&gpu.device, width, height);
    let bench = CursorPipeline::new(
        &gpu.device,
        shader,
        cursor_view,
        sampler,
        cursor_uniforms(mode, width, height),
    );
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    bench.encode(&mut encoder, &target_view);
    gpu.queue.submit([encoder.finish()]);
    gpu.device.poll(wgpu::PollType::Wait)?;
    let pixels = read_back(gpu, &target, width, height)?;
    save_snapshot(
        dir,
        &format!("cursor_{}", mode.name()),
        &pixels,
        width,
        height,
    )
}

fn benchmark_cursor(
    gpu: &Gpu,
    warmup: &GpuWarmup,
    mode: CursorMode,
    width: u32,
    height: u32,
    frames: u32,
    snapshot: Option<&Path>,
) -> Result<()> {
    let shader = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("cursor benchmark shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../src/shaders/cursor.wgsl").into()),
        });
    let (_cursor_texture, cursor_view) = cursor_texture(&gpu.device, &gpu.queue);
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::FilterMode::Linear,
        anisotropy_clamp: 4,
        ..Default::default()
    });
    let (target, target_view) = target_texture(&gpu.device, width, height);
    let bench = CursorPipeline::new(
        &gpu.device,
        &shader,
        &cursor_view,
        &sampler,
        cursor_uniforms(mode, width, height),
    );
    warmup.burn(gpu)?;
    for _ in 0..10 {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        bench.encode(&mut encoder, &target_view);
        gpu.queue.submit([encoder.finish()]);
        gpu.device.poll(wgpu::PollType::Wait)?;
    }
    let mut samples = Vec::with_capacity(frames as usize);
    for _ in 0..frames {
        let started = Instant::now();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        bench.encode(&mut encoder, &target_view);
        gpu.queue.submit([encoder.finish()]);
        gpu.device.poll(wgpu::PollType::Wait)?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let pixels = read_back(gpu, &target, width, height)?;
    let hash = hash_bytes(&pixels);
    let name = format!("cursor_{}_{}p", mode.name(), height);
    report(&name, width, height, &mut samples, hash);
    if let Some(dir) = snapshot {
        render_cursor_snapshot(gpu, &shader, &cursor_view, &sampler, mode, dir)?;
    }
    Ok(())
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Camera3DBlurUniforms {
    params0: [f32; 4],
    params1: [f32; 4],
    params2: [f32; 4],
}

struct GaussianPipeline {
    pipeline: wgpu::RenderPipeline,
    _h_buffer: wgpu::Buffer,
    _v_buffer: wgpu::Buffer,
    h_bind_group: wgpu::BindGroup,
    v_bind_group: wgpu::BindGroup,
}

impl GaussianPipeline {
    fn new(
        device: &wgpu::Device,
        source_view: &wgpu::TextureView,
        temp_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        h_uniforms: Camera3DBlurUniforms,
        v_uniforms: Camera3DBlurUniforms,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("camera3d blur benchmark shader"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../src/shaders/camera3d-blur.wgsl").into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("camera3d blur benchmark layout"),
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
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("camera3d blur benchmark pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("camera3d blur benchmark pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let make_buffer = |label: &str, uniforms: Camera3DBlurUniforms| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::bytes_of(&uniforms),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
        };
        let h_buffer = make_buffer("camera3d blur benchmark h", h_uniforms);
        let v_buffer = make_buffer("camera3d blur benchmark v", v_uniforms);
        let make_bind_group = |buffer: &wgpu::Buffer, view: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("camera3d blur benchmark bind group"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        let h_bind_group = make_bind_group(&h_buffer, source_view);
        let v_bind_group = make_bind_group(&v_buffer, temp_view);
        Self {
            pipeline,
            _h_buffer: h_buffer,
            _v_buffer: v_buffer,
            h_bind_group,
            v_bind_group,
        }
    }

    fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        temp_view: &wgpu::TextureView,
        output_view: &wgpu::TextureView,
    ) {
        for (view, bind_group) in [
            (temp_view, &self.h_bind_group),
            (output_view, &self.v_bind_group),
        ] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("camera3d blur benchmark pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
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
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

fn gaussian_source_pixels(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let checker = ((x / 4) + (y / 4)) % 2 == 0;
            let r = if checker { 245 } else { 10 };
            let g = ((x * 17 + y * 9) % 256) as u8;
            let b = ((x * 5 + y * 23) % 256) as u8;
            pixels.extend_from_slice(&[r, g, b, 255]);
        }
    }
    pixels
}

fn gaussian_uniforms(pass: f32, strength_px: f32, width: u32, height: u32) -> Camera3DBlurUniforms {
    Camera3DBlurUniforms {
        params0: [pass, 1.0, strength_px, 0.5],
        params1: [0.5, 0.5, 0.15, 0.0],
        params2: [0.5, width as f32, height as f32, 0.0],
    }
}

fn render_gaussian_snapshot(
    gpu: &Gpu,
    dir: &Path,
    name: &str,
    strength_at_1080: f32,
) -> Result<()> {
    let (width, height) = (1920u32, 1080u32);
    let pixels = gaussian_source_pixels(width, height);
    let source = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("camera3d snapshot source"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        source.size(),
    );
    let source_view = source.create_view(&Default::default());
    let (_temp, temp_view) = target_texture(&gpu.device, width, height);
    let (output, output_view) = target_texture(&gpu.device, width, height);
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let strength_px = strength_at_1080 * height as f32 / 1080.0;
    let pipeline = GaussianPipeline::new(
        &gpu.device,
        &source_view,
        &temp_view,
        &sampler,
        gaussian_uniforms(0.0, strength_px, width, height),
        gaussian_uniforms(1.0, strength_px, width, height),
    );
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    pipeline.encode(&mut encoder, &temp_view, &output_view);
    gpu.queue.submit([encoder.finish()]);
    gpu.device.poll(wgpu::PollType::Wait)?;
    let result = read_back(gpu, &output, width, height)?;
    save_snapshot(dir, name, &result, width, height)
}

fn benchmark_gaussian(
    gpu: &Gpu,
    warmup: &GpuWarmup,
    name: &str,
    width: u32,
    height: u32,
    strength_at_1080: f32,
    frames: u32,
) -> Result<()> {
    let pixels = gaussian_source_pixels(width, height);
    let source = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("camera3d benchmark source"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        source.size(),
    );
    let source_view = source.create_view(&Default::default());
    let (_temp, temp_view) = target_texture(&gpu.device, width, height);
    let (output, output_view) = target_texture(&gpu.device, width, height);
    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::FilterMode::Nearest,
        ..Default::default()
    });
    let strength_px = strength_at_1080 * height as f32 / 1080.0;
    let pipeline = GaussianPipeline::new(
        &gpu.device,
        &source_view,
        &temp_view,
        &sampler,
        gaussian_uniforms(0.0, strength_px, width, height),
        gaussian_uniforms(1.0, strength_px, width, height),
    );
    warmup.burn(gpu)?;
    for _ in 0..10 {
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        pipeline.encode(&mut encoder, &temp_view, &output_view);
        gpu.queue.submit([encoder.finish()]);
        gpu.device.poll(wgpu::PollType::Wait)?;
    }
    let mut samples = Vec::with_capacity(frames as usize);
    for _ in 0..frames {
        let started = Instant::now();
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        pipeline.encode(&mut encoder, &temp_view, &output_view);
        gpu.queue.submit([encoder.finish()]);
        gpu.device.poll(wgpu::PollType::Wait)?;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    let result = read_back(gpu, &output, width, height)?;
    let hash = hash_bytes(&result);
    report(name, width, height, &mut samples, hash);
    Ok(())
}

const WARMUP_SHADER: &str = r#"
struct VOut {
    @builtin(position) pos: vec4<f32>,
};
@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: VOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, y * 2.0 - 1.0, 0.0, 1.0);
    return out;
}
@fragment
fn fs_main(in: VOut) -> @location(0) vec4<f32> {
    var acc = 0.0;
    let base = in.pos.xy * 0.001;
    for (var i = 0; i < 1024; i = i + 1) {
        let fi = f32(i);
        acc += sin(base.x + fi * 0.37) * cos(base.y + fi * 0.53);
    }
    return vec4<f32>(fract(acc), 0.0, 0.0, 1.0);
}
"#;

struct GpuWarmup {
    pipeline: wgpu::RenderPipeline,
    _target: wgpu::Texture,
    target_view: wgpu::TextureView,
}

impl GpuWarmup {
    fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gpu warmup shader"),
            source: wgpu::ShaderSource::Wgsl(WARMUP_SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("gpu warmup layout"),
            bind_group_layouts: &[],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("gpu warmup pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let (target, target_view) = target_texture(device, 1280, 720);
        Self {
            pipeline,
            _target: target,
            target_view,
        }
    }

    fn burn(&self, gpu: &Gpu) -> Result<()> {
        let started = Instant::now();
        while started.elapsed().as_secs_f64() < 0.4 {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("gpu warmup pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.target_view,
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
                pass.set_pipeline(&self.pipeline);
                pass.draw(0..3, 0..1);
            }
            gpu.queue.submit([encoder.finish()]);
            gpu.device.poll(wgpu::PollType::Wait)?;
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    ensure!(args.frames > 0 && args.frames_4k > 0);
    let gpu = gpu()?;
    let warmup = GpuWarmup::new(&gpu.device);
    let snapshot = args.snapshot.as_deref();

    for mode in [
        CursorMode::PanTap,
        CursorMode::ZoomTap,
        CursorMode::PanPath,
        CursorMode::ZoomPath,
        CursorMode::OwnOnly,
        CursorMode::ScreenOnlyPan,
    ] {
        benchmark_cursor(&gpu, &warmup, mode, 1920, 1080, args.frames, snapshot)?;
    }
    for mode in [
        CursorMode::PanTap,
        CursorMode::PanPath,
        CursorMode::ZoomPath,
    ] {
        benchmark_cursor(&gpu, &warmup, mode, 3840, 2160, args.frames_4k, None)?;
    }

    benchmark_gaussian(
        &gpu,
        &warmup,
        "camera3d_gaussian_mild_1080p",
        1920,
        1080,
        12.0,
        args.frames,
    )?;
    benchmark_gaussian(
        &gpu,
        &warmup,
        "camera3d_gaussian_cap_1080p",
        1920,
        1080,
        120.0,
        args.frames,
    )?;
    benchmark_gaussian(
        &gpu,
        &warmup,
        "camera3d_gaussian_cap_4k",
        3840,
        2160,
        120.0,
        args.frames_4k,
    )?;

    if let Some(dir) = snapshot {
        render_gaussian_snapshot(&gpu, dir, "camera3d_gaussian_mild", 12.0)?;
        render_gaussian_snapshot(&gpu, dir, "camera3d_gaussian_cap", 120.0)?;
    }
    Ok(())
}
