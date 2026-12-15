use std::{
    sync::{Arc, Barrier},
    time::Instant,
};

use cap_rendering::yuv_converter::{YuvConverterPipelines, YuvToRgbaConverter};

const WIDTH: u32 = 3774;
const HEIGHT: u32 = 1912;
const Y_STRIDE: u32 = 3840;
const U_STRIDE: u32 = 1920;

fn create_target_texture(device: &wgpu::Device) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Bench Target Frame Texture"),
        size: wgpu::Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn make_planes() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let y = vec![128u8; Y_STRIDE as usize * HEIGHT as usize];
    let u = vec![96u8; U_STRIDE as usize * (HEIGHT.div_ceil(2) as usize)];
    let v = vec![160u8; U_STRIDE as usize * (HEIGHT.div_ceil(2) as usize)];
    (y, u, v)
}

#[derive(Clone, Copy)]
enum Mode {
    BaselineWriteTextureCopy,
    DirectTargetWriteTexture,
    StagedPoolWithCopy,
    StagedPoolDirectTarget,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Self::BaselineWriteTextureCopy => "baseline (write_texture + copy)",
            Self::DirectTargetWriteTexture => "idea-b   (write_texture + direct)",
            Self::StagedPoolWithCopy => "idea-a   (staged_pool   + copy)",
            Self::StagedPoolDirectTarget => "idea-ab  (staged_pool   + direct)",
        }
    }
}

fn run_baseline_write_texture_worker(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Arc<YuvConverterPipelines>,
    direct_target: bool,
    frames: usize,
    barrier: &Barrier,
) -> f64 {
    let (y, u, v) = make_planes();
    let half_w = WIDTH.div_ceil(2);
    let half_h = HEIGHT.div_ceil(2);
    let alloc_w = WIDTH.div_ceil(64) * 64;
    let alloc_h = HEIGHT.div_ceil(64) * 64;

    let targets = [create_target_texture(device), create_target_texture(device)];
    let target_views = [
        targets[0].create_view(&Default::default()),
        targets[1].create_view(&Default::default()),
    ];

    let y_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Bench Y"),
        size: wgpu::Extent3d {
            width: alloc_w,
            height: alloc_h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let u_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Bench U"),
        size: wgpu::Extent3d {
            width: alloc_w / 2,
            height: alloc_h / 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let v_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Bench V"),
        size: wgpu::Extent3d {
            width: alloc_w / 2,
            height: alloc_h / 2,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let y_view = y_tex.create_view(&Default::default());
    let u_view = u_tex.create_view(&Default::default());
    let v_view = v_tex.create_view(&Default::default());

    let internal_outputs = (!direct_target).then(|| {
        let mk = |label| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: alloc_w,
                    height: alloc_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let t0 = mk("Bench Out 0");
        let t1 = mk("Bench Out 1");
        let v0 = t0.create_view(&Default::default());
        let v1 = t1.create_view(&Default::default());
        ([t0, t1], [v0, v1])
    });

    let bind_groups: [wgpu::BindGroup; 2] = std::array::from_fn(|i| {
        let out_view = match &internal_outputs {
            Some((_, views)) => &views[i],
            None => &target_views[i],
        };
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Bench BG"),
            layout: &pipelines.yuv420p_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&y_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&u_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&v_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(out_view),
                },
            ],
        })
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Bench YUV420P"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
            "../src/shaders/yuv420p_to_rgba.wgsl"
        ))),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[&pipelines.yuv420p_bind_group_layout],
        push_constant_ranges: &[],
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&pipeline_layout),
        module: &shader,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });

    barrier.wait();
    let started = Instant::now();
    for frame in 0..frames {
        let slot = frame % 2;
        queue.write_texture(
            y_tex.as_image_copy(),
            &y,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(Y_STRIDE),
                rows_per_image: Some(HEIGHT),
            },
            wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            u_tex.as_image_copy(),
            &u,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(U_STRIDE),
                rows_per_image: Some(half_h),
            },
            wgpu::Extent3d {
                width: half_w,
                height: half_h,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            v_tex.as_image_copy(),
            &v,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(U_STRIDE),
                rows_per_image: Some(half_h),
            },
            wgpu::Extent3d {
                width: half_w,
                height: half_h,
                depth_or_array_layers: 1,
            },
        );

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_groups[slot], &[]);
            pass.dispatch_workgroups(WIDTH.div_ceil(8), HEIGHT.div_ceil(8), 1);
        }
        if let Some((out_texs, _)) = &internal_outputs {
            encoder.copy_texture_to_texture(
                out_texs[slot].as_image_copy(),
                targets[slot].as_image_copy(),
                wgpu::Extent3d {
                    width: WIDTH,
                    height: HEIGHT,
                    depth_or_array_layers: 1,
                },
            );
        }
        let sub = queue.submit(std::iter::once(encoder.finish()));
        let _ = device.poll(wgpu::PollType::WaitForSubmissionIndex(sub));
    }
    started.elapsed().as_secs_f64() * 1000.0
}

fn run_converter_worker(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Arc<YuvConverterPipelines>,
    direct_target: bool,
    frames: usize,
    barrier: &Barrier,
) -> f64 {
    let (y, u, v) = make_planes();
    let targets = [create_target_texture(device), create_target_texture(device)];
    let target_views = [
        targets[0].create_view(&Default::default()),
        targets[1].create_view(&Default::default()),
    ];
    let mut converter =
        YuvToRgbaConverter::new_with_shared_pipelines(device, Arc::clone(pipelines));

    let mut warm_encoder = device.create_command_encoder(&Default::default());
    if direct_target {
        converter
            .convert_yuv420p_into(
                device,
                &mut warm_encoder,
                &y,
                &u,
                &v,
                WIDTH,
                HEIGHT,
                Y_STRIDE,
                U_STRIDE,
                &target_views[0],
            )
            .expect("warmup");
    } else {
        converter
            .convert_yuv420p_to_encoder(
                device,
                queue,
                &mut warm_encoder,
                &y,
                &u,
                &v,
                WIDTH,
                HEIGHT,
                Y_STRIDE,
                U_STRIDE,
            )
            .expect("warmup");
    }
    let sub = queue.submit(std::iter::once(warm_encoder.finish()));
    let _ = device.poll(wgpu::PollType::WaitForSubmissionIndex(sub));

    barrier.wait();
    let started = Instant::now();
    for frame in 0..frames {
        let slot = frame % 2;
        converter.recall_staging();
        let mut encoder = device.create_command_encoder(&Default::default());
        if direct_target {
            converter
                .convert_yuv420p_into(
                    device,
                    &mut encoder,
                    &y,
                    &u,
                    &v,
                    WIDTH,
                    HEIGHT,
                    Y_STRIDE,
                    U_STRIDE,
                    &target_views[slot],
                )
                .expect("convert_yuv420p_into");
        } else {
            converter
                .convert_yuv420p_to_encoder(
                    device,
                    queue,
                    &mut encoder,
                    &y,
                    &u,
                    &v,
                    WIDTH,
                    HEIGHT,
                    Y_STRIDE,
                    U_STRIDE,
                )
                .expect("convert_yuv420p_to_encoder");
            if let Some(src) = converter.output_texture() {
                encoder.copy_texture_to_texture(
                    src.as_image_copy(),
                    targets[slot].as_image_copy(),
                    wgpu::Extent3d {
                        width: WIDTH,
                        height: HEIGHT,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
        let sub = queue.submit(std::iter::once(encoder.finish()));
        let _ = device.poll(wgpu::PollType::WaitForSubmissionIndex(sub));
    }
    started.elapsed().as_secs_f64() * 1000.0
}

fn bench_mode(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Arc<YuvConverterPipelines>,
    mode: Mode,
    threads: usize,
    frames_per_thread: usize,
) -> (f64, f64) {
    let barrier = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let device = device.clone();
            let queue = queue.clone();
            let pipelines = Arc::clone(pipelines);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || match mode {
                Mode::BaselineWriteTextureCopy => run_baseline_write_texture_worker(
                    &device,
                    &queue,
                    &pipelines,
                    false,
                    frames_per_thread,
                    &barrier,
                ),
                Mode::DirectTargetWriteTexture => run_baseline_write_texture_worker(
                    &device,
                    &queue,
                    &pipelines,
                    true,
                    frames_per_thread,
                    &barrier,
                ),
                Mode::StagedPoolWithCopy => run_converter_worker(
                    &device,
                    &queue,
                    &pipelines,
                    false,
                    frames_per_thread,
                    &barrier,
                ),
                Mode::StagedPoolDirectTarget => run_converter_worker(
                    &device,
                    &queue,
                    &pipelines,
                    true,
                    frames_per_thread,
                    &barrier,
                ),
            })
        })
        .collect();

    let mut max_ms = 0.0f64;
    for handle in handles {
        let ms = handle.join().expect("worker");
        max_ms = max_ms.max(ms);
    }
    let _ = device.poll(wgpu::PollType::Wait);
    let total_frames = (threads * frames_per_thread) as f64;
    let fps = total_frames / (max_ms / 1000.0);
    let ms_per_frame = max_ms / frames_per_thread as f64;
    (ms_per_frame, fps)
}

fn main() {
    let instance = cap_rendering::create_wgpu_instance_sync();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: None,
    }))
    .expect("GPU adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("GPU device");
    let pipelines = Arc::new(YuvConverterPipelines::new(&device));

    let modes = [
        Mode::BaselineWriteTextureCopy,
        Mode::DirectTargetWriteTexture,
        Mode::StagedPoolWithCopy,
        Mode::StagedPoolDirectTarget,
    ];

    for threads in [1usize, 4usize] {
        let frames_per_thread = if threads == 1 { 120 } else { 80 };
        println!(
            "\n=== YUV420P {WIDTH}x{HEIGHT} ({threads} thread(s), {frames_per_thread} frames/thread, 5 rounds) ==="
        );
        let mut results: [Vec<(f64, f64)>; 4] = Default::default();
        for round in 0..5 {
            for offset in 0..modes.len() {
                let idx = (round + offset) % modes.len();
                let res = bench_mode(
                    &device,
                    &queue,
                    &pipelines,
                    modes[idx],
                    threads,
                    frames_per_thread,
                );
                results[idx].push(res);
            }
        }
        let mut base_fps_vals: Vec<f64> = results[0].iter().map(|r| r.1).collect();
        base_fps_vals.sort_by(f64::total_cmp);
        let base_fps = base_fps_vals[base_fps_vals.len() / 2];

        for (idx, mode) in modes.iter().enumerate() {
            let mut ms_vals: Vec<f64> = results[idx].iter().map(|r| r.0).collect();
            let mut fps_vals: Vec<f64> = results[idx].iter().map(|r| r.1).collect();
            ms_vals.sort_by(f64::total_cmp);
            fps_vals.sort_by(f64::total_cmp);
            let ms_med = ms_vals[ms_vals.len() / 2];
            let fps_med = fps_vals[fps_vals.len() / 2];
            let speedup = (fps_med / base_fps - 1.0) * 100.0;
            println!(
                "  {:34} | {:6.3} ms/f ({:.3}-{:.3}) | {:7.1} fps ({:+6.1}%)",
                mode.label(),
                ms_med,
                ms_vals[0],
                ms_vals[ms_vals.len() - 1],
                fps_med,
                speedup,
            );
        }
    }
}
