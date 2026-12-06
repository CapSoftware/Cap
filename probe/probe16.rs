use cap_rendering::composite_frame::{
    CompositeUniformsBuffer, CompositeVideoFramePipeline, CompositeVideoFrameUniforms,
    editor_plain_pipeline_enabled, plain_pipeline_enabled,
};

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: CompositeVideoFramePipeline,
    plain_enabled: bool,
    adapter: wgpu::AdapterInfo,
}

fn gpu() -> Option<Gpu> {
    let instance = cap_rendering::create_wgpu_instance_sync();
    let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("no GPU adapter available, skipping downscale filter tests");
        return None;
    };
    eprintln!("Downscale filter adapter: {:?}", adapter.get_info());
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("create downscale filter test device");
    let info = adapter.get_info();
    let pipeline = CompositeVideoFramePipeline::new_for_export(&device, &info, true);
    Some(Gpu {
        device,
        queue,
        pipeline,
        plain_enabled: plain_pipeline_enabled(&info),
        adapter: info,
    })
}

struct Source {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Source {
    fn from_fn(width: u32, height: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Self {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&f(x, y));
            }
        }
        Self {
            width,
            height,
            rgba,
        }
    }
}

struct Draw {
    output: [u32; 2],
    crop: [f32; 4],
    target: [f32; 4],
    preserve_alpha: bool,
    motion_blur: [f32; 2],
    // Enhance quality's 8-tap filter (`enhance_params.y`).
    detail: bool,
    adjust: fn(&mut CompositeVideoFrameUniforms),
}

fn uniforms_for(source: &Source, draw: &Draw) -> CompositeVideoFrameUniforms {
    let [width, height] = draw.output;
    let target_size = [
        draw.target[2] - draw.target[0],
        draw.target[3] - draw.target[1],
    ];
    let mut uniforms = CompositeVideoFrameUniforms {
        output_size: [width as f32, height as f32],
        frame_size: [source.width as f32, source.height as f32],
        crop_bounds: draw.crop,
        target_bounds: draw.target,
        target_size,
        rounding_px: 0.0,
        corner_radii: [0.0; 4],
        preserve_source_alpha: if draw.preserve_alpha { 1.0 } else { 0.0 },
        motion_blur_vector: draw.motion_blur,
        motion_blur_params: if draw.motion_blur == [0.0; 2] {
            [0.0; 4]
        } else {
            [1.0, 1.0, 0.0, 0.0]
        },
        enhance_params: [0.0, if draw.detail { 1.0 } else { 0.0 }, 0.0, 0.0],
        ..Default::default()
    };
    (draw.adjust)(&mut uniforms);
    uniforms
}

fn render(gpu: &Gpu, source: &Source, draw: &Draw) -> Vec<u8> {
    render_with(gpu, source, draw, gpu.pipeline.render_pipeline())
}

fn render_with(
    gpu: &Gpu,
    source: &Source,
    draw: &Draw,
    render_pipeline: &wgpu::RenderPipeline,
) -> Vec<u8> {
    let uniforms_buffer = uniforms_for(source, draw).to_buffer(&gpu.device);
    render_from_buffer(gpu, source, draw, render_pipeline, &uniforms_buffer)
}

/// Draws `source` with the uniforms already in `uniforms_buffer`; `draw` only
/// gives the output size.
fn render_from_buffer(
    gpu: &Gpu,
    source: &Source,
    draw: &Draw,
    render_pipeline: &wgpu::RenderPipeline,
    uniforms_buffer: &wgpu::Buffer,
) -> Vec<u8> {
    let Gpu {
        device,
        queue,
        pipeline,
        ..
    } = gpu;
    let frame = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: source.width,
            height: source.height,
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
            texture: &frame,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &source.rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(source.width * 4),
            rows_per_image: Some(source.height),
        },
        frame.size(),
    );
    let [width, height] = draw.output;
    let frame_view = frame.create_view(&Default::default());
    let bind_group = pipeline.bind_group(device, uniforms_buffer, &frame_view);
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
    let padded_row = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (padded_row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let view = output.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
        pass.set_pipeline(render_pipeline);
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
                bytes_per_row: Some(padded_row),
                rows_per_image: Some(height),
            },
        },
        output.size(),
    );
    queue.submit([encoder.finish()]);
    readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::Wait)
        .expect("wait for downscale readback");
    let mapped = readback.slice(..).get_mapped_range();
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = (row * padded_row) as usize;
        pixels.extend_from_slice(&mapped[start..start + (width * 4) as usize]);
    }
    pixels
}

fn full_frame_draw(source: &Source, output: [u32; 2]) -> Draw {
    Draw {
        output,
        crop: [0.0, 0.0, source.width as f32, source.height as f32],
        target: [0.0, 0.0, output[0] as f32, output[1] as f32],
        preserve_alpha: false,
        motion_blur: [0.0; 2],
        detail: false,
        adjust: |_| {},
    }
}

fn luma_spread(pixels: &[u8], width: u32, inset: u32) -> (f64, f64) {
    let height = pixels.len() as u32 / 4 / width;
    let mut values = Vec::new();
    for y in inset..height - inset {
        for x in inset..width - inset {
            values.push(pixels[((y * width + x) * 4 + 1) as usize] as f64);
        }
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len() as f64;
    (mean, variance.sqrt())
}

#[test]
fn one_to_one_draw_returns_the_source() {
    let Some(gpu) = gpu() else { return };
    let source = Source::from_fn(96, 64, |x, y| {
        let v = ((x * 37 + y * 91 + (x * y) % 13 * 17) % 256) as u8;
        [v, v.wrapping_mul(3), 255 - v, 255]
    });
    let pixels = render(&gpu, &source, &full_frame_draw(&source, [96, 64]));
    for y in 3..61 {
        for x in 3..93 {
            let at = ((y * 96 + x) * 4) as usize;
            assert_eq!(pixels[at..at + 4], source.rgba[at..at + 4], "pixel {x},{y}");
        }
    }
}

#[test]
fn shrunk_one_pixel_stripes_average_instead_of_beating() {
    let Some(gpu) = gpu() else { return };
    let source = Source::from_fn(192, 96, |x, _| {
        let v = if x % 2 == 0 { 0 } else { 255 };
        [v, v, v, 255]
    });
    let output = [128, 64];
    for preserve_alpha in [false, true] {
        let draw = Draw {
            preserve_alpha,
            ..full_frame_draw(&source, output)
        };
        let pixels = render(&gpu, &source, &draw);
        let (mean, spread) = luma_spread(&pixels, output[0], 3);
        // A 1.5x shrink of 1 px stripes is above the output's Nyquist limit, so
        // the ideal result is flat mid grey. One tap plus an unsharp mask left a
        // full-contrast beat pattern (spread about 92 levels); four box taps
        // bring it to about 32.
        assert!(
            (mean - 127.5).abs() < 4.0,
            "preserve_alpha {preserve_alpha}: mean {mean:.1}"
        );
        assert!(
            spread < 45.0,
            "preserve_alpha {preserve_alpha}: spread {spread:.1}"
        );
    }
}

#[test]
fn shrunk_cutout_edges_keep_their_colour() {
    let Some(gpu) = gpu() else { return };
    // White foreground on transparent black, as a background-removed camera
    // frame: shrinking must soften the edge alpha without pulling in the
    // colour hidden under the transparent texels.
    let source = Source::from_fn(192, 96, |x, y| {
        if (40..150).contains(&x) && (20..76).contains(&y) {
            [255, 255, 255, 255]
        } else {
            [0, 0, 0, 0]
        }
    });
    let draw = Draw {
        preserve_alpha: true,
        ..full_frame_draw(&source, [64, 32])
    };
    let pixels = render(&gpu, &source, &draw);
    let mut edge_pixels = 0;
    for (index, pixel) in pixels.chunks_exact(4).enumerate() {
        let (x, y) = (index as u32 % 64, index as u32 / 64);
        // Output pixel n centres on source texel 3n + 1; where that texel is
        // opaque the shrink filter runs, and its result blended over the
        // transparent clear colour must be white scaled by its alpha.
        let (cx, cy) = (3 * x + 1, 3 * y + 1);
        if !((40..150).contains(&cx) && (20..76).contains(&cy)) {
            continue;
        }
        let alpha = pixel[3] as i32;
        for channel in &pixel[..3] {
            assert!(
                (*channel as i32 - alpha).abs() <= 2,
                "pixel {x},{y} is {pixel:?}"
            );
        }
        if alpha < 255 {
            edge_pixels += 1;
        }
    }
    assert!(
        edge_pixels > 0,
        "the shrunk edge should be partly transparent"
    );
}

#[test]
fn heavily_shrunk_stripes_stay_flat() {
    let Some(gpu) = gpu() else { return };
    // A 1 px stripe pattern shrunk 3.3x, as a Retina recording in a 720p
    // export. A 2x2 box of bilinear taps passed about a third of the stripe
    // contrast as a beat (spread about 62 levels); the turned ring takes it to
    // about 9.
    let source = Source::from_fn(330, 99, |x, _| {
        let v = if x % 2 == 0 { 0 } else { 255 };
        [v, v, v, 255]
    });
    let output = [100, 30];
    let pixels = render(&gpu, &source, &full_frame_draw(&source, output));
    let (mean, spread) = luma_spread(&pixels, output[0], 4);
    assert!((mean - 127.5).abs() < 4.0, "mean {mean:.1}");
    assert!(spread < 25.0, "spread {spread:.1}");
}

#[test]
fn motion_blur_keeps_the_shrink_filter() {
    let Some(gpu) = gpu() else { return };
    // Horizontal 1 px stripes shrunk 3.3x and blurred by a horizontal move:
    // the blur runs along the stripes, so it can't hide aliasing and the
    // blurred frame has to be as flat as the still one (spread about 9). The
    // 2x2 box left a beat with a spread of about 60 levels in both.
    let source = Source::from_fn(330, 99, |_, y| {
        let v = if y % 2 == 0 { 0 } else { 255 };
        [v, v, v, 255]
    });
    let output = [100, 30];
    let still = render(&gpu, &source, &full_frame_draw(&source, output));
    let moving = render(
        &gpu,
        &source,
        &Draw {
            motion_blur: [0.02, 0.0],
            ..full_frame_draw(&source, output)
        },
    );
    let (_, still_spread) = luma_spread(&still, output[0], 4);
    let (mean, moving_spread) = luma_spread(&moving, output[0], 4);
    assert!((mean - 127.5).abs() < 4.0, "mean {mean:.1}");
    assert!(
        moving_spread < 25.0,
        "still {still_spread:.1}, moving {moving_spread:.1}"
    );
}

fn text_like(width: u32, height: u32) -> Source {
    Source::from_fn(width, height, |x, y| {
        let ink = (x / 3 + y / 5) % 4 == 0 || (x * 7 + y * 3) % 11 < 2;
        let v = if ink { 30 } else { 230 };
        [v, v, v, 255]
    })
}

#[test]
fn detail_filter_leaves_large_shrinks_and_their_blur_alone() {
    let Some(gpu) = gpu() else { return };
    // 3.3x: past the 2.2x to 2.8x handover, Enhance quality renders exactly
    // like main, still and with short or long motion smears.
    let source = text_like(330, 99);
    let output = [100, 30];
    for blur in [0.0, 0.002, 0.005, 0.01, 0.02] {
        let draw = |detail| Draw {
            motion_blur: [blur, 0.0],
            detail,
            ..full_frame_draw(&source, output)
        };
        assert_eq!(
            render(&gpu, &source, &draw(false)),
            render(&gpu, &source, &draw(true)),
            "blur {blur}"
        );
    }
}

#[test]
fn detail_filter_fades_in_from_full_size() {
    let Some(gpu) = gpu() else { return };
    let source = text_like(420, 210);
    let change = |ratio: f32| {
        let output = [(420.0 / ratio).ceil() as u32, (210.0 / ratio).ceil() as u32];
        let draw = |detail| Draw {
            target: [0.0, 0.0, 420.0 / ratio, 210.0 / ratio],
            detail,
            ..full_frame_draw(&source, output)
        };
        let off = render(&gpu, &source, &draw(false));
        let on = render(&gpu, &source, &draw(true));
        let total: u64 = off
            .iter()
            .zip(&on)
            .map(|(a, b)| a.abs_diff(*b) as u64)
            .sum();
        total as f64 / off.len() as f64
    };
    assert_eq!(change(1.0), 0.0);
    let steps = [1.005, 1.02, 1.04, 1.06].map(change);
    assert!(
        steps.windows(2).all(|pair| pair[0] <= pair[1]),
        "change should grow towards full strength: {steps:?}"
    );
    assert!(
        steps[0] * 4.0 < steps[3],
        "a near-1:1 shrink should barely change: {steps:?}"
    );
}

#[test]
fn detail_filter_keeps_sharpness_when_motion_stops() {
    let Some(gpu) = gpu() else { return };
    // 2.5x is inside the 2.2x to 2.8x handover, where the still sample is a
    // partial blend of the 8-tap filter. A smear far under half a pixel has to
    // look like that still frame, not like a softer one.
    let source = text_like(500, 250);
    let output = [200, 100];
    let worst = |detail| {
        let draw = |blur| Draw {
            motion_blur: [blur, 0.0],
            detail,
            ..full_frame_draw(&source, output)
        };
        let still = render(&gpu, &source, &draw(0.0));
        let settling = render(&gpu, &source, &draw(0.0001));
        still
            .iter()
            .zip(&settling)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0)
    };
    // Without the option a near-zero smear already rounds a level or two away
    // from the still sample; with it, it may not drift further than that.
    let (plain, detail) = (worst(false), worst(true));
    assert!(
        detail <= plain + 1,
        "largest difference {detail} levels with the filter, {plain} without"
    );
}

fn shrunk_draw(source: &Source, ratio: f32) -> Draw {
    let output = [
        (source.width as f32 / ratio).ceil() as u32,
        (source.height as f32 / ratio).ceil() as u32,
    ];
    Draw {
        target: [
            0.0,
            0.0,
            source.width as f32 / ratio,
            source.height as f32 / ratio,
        ],
        ..full_frame_draw(source, output)
    }
}

#[test]
fn plain_pipeline_draws_the_same_pixels_when_no_layer_filter_applies() {
    let Some(gpu) = gpu() else { return };
    let opaque = text_like(440, 220);
    // A background-removed camera frame: transparent texels keep an unrelated
    // colour that straight-alpha filtering must not pull in.
    let cutout = Source::from_fn(440, 220, |x, y| {
        let (dx, dy) = (x as f32 - 220.0, y as f32 - 110.0);
        if dx * dx / 160.0f32.powi(2) + dy * dy / 90.0f32.powi(2) < 1.0 {
            let v = if (x / 3 + y / 5) % 4 == 0 { 40 } else { 220 };
            [v, v, v, 255]
        } else {
            [255, 0, (x % 256) as u8, 0]
        }
    });
    let styled: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.target_bounds = [
            6.0,
            5.0,
            uniforms.target_bounds[2] - 6.0,
            uniforms.target_bounds[3] - 5.0,
        ];
        uniforms.target_size = [
            uniforms.target_bounds[2] - uniforms.target_bounds[0],
            uniforms.target_bounds[3] - uniforms.target_bounds[1],
        ];
        uniforms.rounding_px = 9.0;
        uniforms.corner_radii = [1.0; 4];
        uniforms.shadow = 40.0;
        uniforms.shadow_size = 30.0;
        uniforms.shadow_opacity = 60.0;
        uniforms.shadow_blur = 50.0;
        uniforms.border_enabled = 1.0;
        uniforms.border_width = 2.0;
        uniforms.border_color = [0.2, 0.4, 0.9, 1.0];
        uniforms.mirror_x = 1.0;
    };
    let zoom_blur: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
        uniforms.motion_blur_zoom_center = [0.3, 0.6];
    };
    let graded: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.color_adjust_a = [0.3, 0.2, -0.3, 0.4];
        uniforms.color_adjust_b = [0.1, 0.3, 0.5, 0.6];
        uniforms.grain_params = [0.4, 17.0, 1.0, 0.0];
    };
    let vignette: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.color_adjust_a = [-0.2, -0.1, 0.25, -0.3];
        uniforms.color_adjust_b = [-0.2, 0.0, -0.4, 0.8];
        uniforms.grain_params = [0.0, 3.0, 1.0, 1.0];
    };
    // A camera bubble or notch: a cropped source in a smaller card inside the
    // output, squircle corners squared on top, partly transparent.
    let camera_like: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        let [width, height] = uniforms.output_size;
        uniforms.target_bounds = [width * 0.35, height * 0.25, width * 0.95, height * 0.9];
        uniforms.crop_bounds = [
            uniforms.frame_size[0] * 0.05,
            uniforms.frame_size[1] * 0.05,
            uniforms.frame_size[0] * 0.95,
            uniforms.frame_size[1] * 0.95,
        ];
        uniforms.target_size = [width * 0.6, height * 0.65];
        uniforms.rounding_px = height * 0.25;
        uniforms.rounding_type = 1.0;
        uniforms.corner_radii = [0.0, 0.0, 1.0, 1.0];
        uniforms.opacity = 0.8;
        uniforms.shadow = 60.0;
        uniforms.shadow_size = 33.0;
        uniforms.shadow_opacity = 44.0;
        uniforms.shadow_blur = 10.0;
    };
    let mut checked = 0;
    let mut mismatches = 0;
    let mut dumped = 0;
    let mut index: Vec<String> = Vec::new();
    let mut selfdiff = 0;
    for (source, ratio) in [
        0.45, 0.8, 1.0, 1.03, 1.5, 2.0, 2.17, 2.18, 2.2, 2.21, 2.5, 3.3,
    ]
    .into_iter()
    .flat_map(|ratio| [(&opaque, ratio), (&cutout, ratio)])
    {
        for preserve_alpha in [false, true] {
            for motion_blur in [[0.0; 2], [0.004, 0.0], [0.03, 0.01]] {
                for (kind, adjust) in [
                    ("plain", (|_| {}) as fn(&mut CompositeVideoFrameUniforms)),
                    ("styled", styled),
                    ("zoom blur", zoom_blur),
                    ("graded", graded),
                    ("vignette", vignette),
                    ("camera", camera_like),
                ] {
                    let draw = Draw {
                        preserve_alpha,
                        motion_blur,
                        adjust,
                        ..shrunk_draw(&source, ratio)
                    };
                    let uniforms = uniforms_for(&source, &draw);
                    let chosen = gpu.pipeline.pipeline_for(&uniforms);
                    let shrink = ((uniforms.crop_bounds[2] - uniforms.crop_bounds[0])
                        / uniforms.target_size[0])
                        .max(
                            (uniforms.crop_bounds[3] - uniforms.crop_bounds[1])
                                / uniforms.target_size[1],
                        );
                    let zoom_blur = uniforms.motion_blur_params[0] > 1.5;
                    let filtered =
                        !gpu.plain_enabled || zoom_blur || (shrink > 2.19 && !preserve_alpha);
                    assert_eq!(
                        std::ptr::eq(chosen, gpu.pipeline.render_pipeline()),
                        filtered,
                        "{kind} ratio {ratio} preserve_alpha {preserve_alpha}"
                    );
                    if let Ok(dir) = std::env::var("PROBE_DUMP") {
                        let full = render(&gpu, &source, &draw);
                        std::fs::write(format!("{dir}/{dumped:04}.rgba"), &full).unwrap();
                        index.push(format!(
                            "{dumped:04} {} {} {kind:?} {ratio} {preserve_alpha} {} {}",
                            draw.output[0], draw.output[1], motion_blur[0], motion_blur[1]
                        ));
                        dumped += 1;
                        if filtered {
                            continue;
                        }
                        checked += 1;
                        continue;
                    }
                    if filtered {
                        continue;
                    }
                    let stats = |x: &[u8], y: &[u8]| {
                        let n = x.iter().zip(y).filter(|(p, q)| p != q).count();
                        let m = x.iter().zip(y).map(|(p, q)| p.abs_diff(*q)).max().unwrap_or(0);
                        (n, m)
                    };
                    let a = render_with(&gpu, &source, &draw, chosen);
                    let b = render(&gpu, &source, &draw);
                    let b2 = render(&gpu, &source, &draw);
                    if b != b2 {
                        let width = draw.output[0] as usize;
                        let at: Vec<String> = b
                            .chunks(4)
                            .zip(b2.chunks(4))
                            .enumerate()
                            .filter(|(_, (p, q))| p != q)
                            .map(|(i, (p, q))| format!("({},{}) {:?} vs {:?}", i % width, i / width, p, q))
                            .collect();
                        eprintln!("PROBE SELF full {kind} ratio {ratio} pa {preserve_alpha} blur {motion_blur:?} {:?} output {:?} target {:?} at {}", stats(&b, &b2), draw.output, uniforms.target_bounds, at.join(" "));
                        selfdiff += 1;
                    }
                    if a != b {
                        let width = draw.output[0] as usize;
                        let height = draw.output[1] as usize;
                        let tb = uniforms.target_bounds;
                        let (mut px, mut mx, mut edge, mut rest) = (0usize, 0u8, 0usize, 0usize);
                        let (mut dmin, mut dmax) = (f32::MAX, f32::MIN);
                        let mut first: Vec<String> = Vec::new();
                        for (i, (p, q)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
                            let m = p.iter().zip(q).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                            if m == 0 {
                                continue;
                            }
                            let (x, y) = (i % width, i / width);
                            let (cx, cy) = (x as f32 + 0.5, y as f32 + 0.5);
                            let d = (tb[0] - cx).max(cx - tb[2]).max(tb[1] - cy).max(cy - tb[3]);
                            px += 1;
                            mx = mx.max(m);
                            dmin = dmin.min(d);
                            dmax = dmax.max(d);
                            if d.abs() <= 4.0 { edge += 1 } else { rest += 1 }
                            if first.len() < 6 {
                                first.push(format!("({x},{y}) d {d:.2} m {m}{}", if x + 1 == width || y + 1 == height { " last" } else { "" }));
                            }
                        }
                        let frame = width * height;
                        eprintln!(
                            "PROBE PIXELS {kind} ratio {ratio} pa {preserve_alpha} blur {motion_blur:?} output {width}x{height} pixels={px} share={:.5}% max={mx} edge4={edge} rest={rest} d=[{dmin:.2},{dmax:.2}] at {}",
                            px as f64 * 100.0 / frame as f64, first.join(" ")
                        );
                        let a2 = render_with(&gpu, &source, &draw, chosen);
                        let b3 = render(&gpu, &source, &draw);
                        eprintln!(
                            "PROBE MISMATCH {kind} ratio {ratio} pa {preserve_alpha} blur {motion_blur:?} plain_vs_full={:?} plain_vs_full2={:?} again={:?} plain_self={:?} full_self={:?}",
                            stats(&a, &b), stats(&a, &b2), stats(&a2, &b3), stats(&a, &a2), stats(&b, &b3)
                        );
                        mismatches += 1;
                    }
                    checked += 1;
                }
            }
        }
    }
    if let Ok(dir) = std::env::var("PROBE_DUMP") {
        std::fs::write(format!("{dir}/index.txt"), index.join("\n")).unwrap();
    }
    eprintln!("PROBE TOTAL checked={checked} mismatches={mismatches} selfdiff={selfdiff} dumped={dumped}");
    assert!(
        !gpu.plain_enabled || checked > 100,
        "{checked} draws compared"
    );
    assert_eq!(mismatches + selfdiff, 0);
}

#[test]
fn full_pipeline_compiled_on_first_use_draws_the_same_pixels() {
    let Some(gpu) = gpu() else { return };
    let on_first_use =
        CompositeVideoFramePipeline::new_for_export(&gpu.device, &gpu.adapter, false);
    let source = text_like(440, 220);
    for ratio in [1.0, 3.0] {
        let draw = shrunk_draw(&source, ratio);
        let uniforms = uniforms_for(&source, &draw);
        assert_eq!(uniforms.uses_layer_filters(), ratio > 2.19);
        assert!(
            render_with(&gpu, &source, &draw, on_first_use.pipeline_for(&uniforms))
                == render_with(&gpu, &source, &draw, gpu.pipeline.pipeline_for(&uniforms)),
            "ratio {ratio}"
        );
    }
}

/// The editor redraws one layer while the project changes under it: a crop, a
/// zoom with zoom blur, Enhance in the paused preview, the preview quality.
/// Every write has to pick the pipeline its uniforms need and draw the full
/// pipeline's pixels.
#[test]
fn editor_pipeline_draws_the_same_pixels_through_live_changes() {
    let Some(gpu) = gpu() else { return };
    let editor = CompositeVideoFramePipeline::new_for_editor(&gpu.device, &gpu.adapter);
    let mut uniforms_buffer = CompositeUniformsBuffer::new(&gpu.device);
    let source = text_like(800, 600);
    let none: fn(&mut CompositeVideoFrameUniforms) = |_| {};
    let crop: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.crop_bounds = [200.0, 150.0, 600.0, 450.0];
    };
    let zoom_blur: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
    };
    let enhance: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.enhance_params = [0.0, 1.0, 0.0, 0.0];
    };
    let steps = [
        ("full quality", 0.85, none),
        ("crop", 0.85, crop),
        ("half quality", 1.7, none),
        ("large source in a small preview", 3.0, none),
        ("zoom blur", 0.85, zoom_blur),
        ("Enhance in the paused preview", 0.85, enhance),
        ("Enhance off again", 0.85, none),
        ("half quality, cropped", 1.7, crop),
    ];
    let mut plain_draws = 0;
    for (step, ratio, adjust) in steps {
        let draw = Draw {
            adjust,
            ..shrunk_draw(&source, ratio)
        };
        let uniforms = uniforms_for(&source, &draw);
        uniforms_buffer.write(&gpu.queue, &uniforms);
        let chosen = uniforms_buffer.pipeline(&editor);
        assert!(
            std::ptr::eq(chosen, editor.pipeline_for(&uniforms)),
            "{step}"
        );
        if !std::ptr::eq(chosen, editor.render_pipeline()) {
            plain_draws += 1;
        }
        // Drawn from the buffer the write filled, so the pixels also check
        // that the write uploaded these uniforms.
        assert!(
            render_from_buffer(&gpu, &source, &draw, chosen, uniforms_buffer.buffer())
                == render(&gpu, &source, &draw),
            "{step}"
        );
    }
    let expected = if editor_plain_pipeline_enabled(&gpu.adapter) {
        5
    } else {
        0
    };
    assert_eq!(plain_draws, expected);
}

#[test]
fn editor_pipeline_only_draws_with_the_full_pipeline() {
    let Some(gpu) = gpu() else { return };
    let editor = CompositeVideoFramePipeline::new(&gpu.device);
    let source = text_like(440, 220);
    let uniforms = uniforms_for(&source, &shrunk_draw(&source, 1.0));
    assert!(!uniforms.uses_layer_filters());
    assert!(std::ptr::eq(
        editor.pipeline_for(&uniforms),
        editor.render_pipeline()
    ));
}

#[test]
fn enhance_quality_and_zoom_blur_keep_the_full_pipeline() {
    let Some(gpu) = gpu() else { return };
    let source = text_like(440, 220);
    for ratio in [0.5, 1.0, 1.5, 2.5] {
        let detail = uniforms_for(
            &source,
            &Draw {
                detail: true,
                ..shrunk_draw(&source, ratio)
            },
        );
        assert!(std::ptr::eq(
            gpu.pipeline.pipeline_for(&detail),
            gpu.pipeline.render_pipeline()
        ));
        let mut upscale = uniforms_for(&source, &shrunk_draw(&source, ratio));
        upscale.enhance_params[0] = 0.4;
        assert!(std::ptr::eq(
            gpu.pipeline.pipeline_for(&upscale),
            gpu.pipeline.render_pipeline()
        ));
    }
    let mut broken = uniforms_for(&source, &shrunk_draw(&source, 1.0));
    broken.target_size = [0.0, 0.0];
    assert!(broken.uses_layer_filters());
    broken = uniforms_for(&source, &shrunk_draw(&source, 1.0));
    broken.enhance_params[0] = f32::NAN;
    assert!(broken.uses_layer_filters());
    let mut zooming = uniforms_for(&source, &shrunk_draw(&source, 1.0));
    zooming.motion_blur_params = [2.0, 1.0, 0.05, 0.0];
    assert!(zooming.uses_layer_filters());
    zooming.motion_blur_params = [1.0, 1.0, 0.0, 0.0];
    assert!(!zooming.uses_layer_filters());
}

fn padded_card(uniforms: &mut CompositeVideoFrameUniforms) {
    let [width, height] = uniforms.output_size;
    uniforms.target_bounds = [width * 0.35, height * 0.35, width * 0.65, height * 0.65];
    uniforms.target_size = [width * 0.3, height * 0.3];
    uniforms.rounding_px = 40.0;
    uniforms.corner_radii = [1.0; 4];
    uniforms.shadow = 50.0;
    uniforms.shadow_size = 30.0;
    uniforms.shadow_opacity = 50.0;
    uniforms.shadow_blur = 40.0;
}

#[test]
fn probe_timing() {
    let Ok(reps) = std::env::var("PROBE_TIMING") else {
        return;
    };
    let reps: usize = reps.parse().unwrap();
    let Some(gpu) = gpu() else { return };
    let source = text_like(1920, 1080);
    let padded: fn(&mut CompositeVideoFrameUniforms) = padded_card;
    let padded_path: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        padded_card(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    };
    let padded_zoom: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        padded_card(uniforms);
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
        uniforms.motion_blur_zoom_center = [0.3, 0.6];
    };
    let full: fn(&mut CompositeVideoFrameUniforms) = |_| {};
    let cases: [(&str, [f32; 2], fn(&mut CompositeVideoFrameUniforms)); 6] = [
        ("still_padded_4k", [0.0; 2], padded),
        ("move_padded_4k", [0.03, 0.01], padded),
        ("path_move_padded_4k", [0.03, 0.01], padded_path),
        ("zoom_padded_4k", [0.0; 2], padded_zoom),
        ("move_full_card_4k", [0.03, 0.01], full),
        ("still_full_card_4k", [0.0; 2], full),
    ];
    for (name, motion_blur, adjust) in cases {
        let draw = Draw {
            motion_blur,
            adjust,
            ..full_frame_draw(&source, [3840, 2160])
        };
        let uniforms = uniforms_for(&source, &draw);
        let chosen = gpu.pipeline.pipeline_for(&uniforms);
        let _ = render_with(&gpu, &source, &draw, chosen);
        let mut times = Vec::new();
        for _ in 0..reps {
            let start = std::time::Instant::now();
            let _ = render_with(&gpu, &source, &draw, chosen);
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let samples: Vec<String> = times.iter().map(|t| format!("{t:.2}")).collect();
        eprintln!("TIMING {name} samples={}", samples.join(","));
    }
}

#[test]
fn probe_repeat() {
    let Ok(count) = std::env::var("PROBE_REPEAT") else {
        return;
    };
    let count: usize = count.parse().unwrap();
    let Some(gpu) = gpu() else { return };
    let cutout = Source::from_fn(440, 220, |x, y| {
        let (dx, dy) = (x as f32 - 220.0, y as f32 - 110.0);
        if dx * dx / 160.0f32.powi(2) + dy * dy / 90.0f32.powi(2) < 1.0 {
            let v = if (x / 3 + y / 5) % 4 == 0 { 40 } else { 220 };
            [v, v, v, 255]
        } else {
            [255, 0, (x % 256) as u8, 0]
        }
    });
    let opaque = text_like(440, 220);
    let styled: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.target_bounds = [
            6.0,
            5.0,
            uniforms.target_bounds[2] - 6.0,
            uniforms.target_bounds[3] - 5.0,
        ];
        uniforms.target_size = [
            uniforms.target_bounds[2] - uniforms.target_bounds[0],
            uniforms.target_bounds[3] - uniforms.target_bounds[1],
        ];
        uniforms.rounding_px = 9.0;
        uniforms.corner_radii = [1.0; 4];
        uniforms.shadow = 40.0;
        uniforms.shadow_size = 30.0;
        uniforms.shadow_opacity = 60.0;
        uniforms.shadow_blur = 50.0;
        uniforms.border_enabled = 1.0;
        uniforms.border_width = 2.0;
        uniforms.border_color = [0.2, 0.4, 0.9, 1.0];
        uniforms.mirror_x = 1.0;
    };
    for (label, source) in [("opaque", &opaque), ("cutout", &cutout)] {
        for motion_blur in [[0.004, 0.0], [0.03, 0.01]] {
            let draw = Draw {
                preserve_alpha: true,
                motion_blur,
                adjust: styled,
                ..shrunk_draw(source, 2.5)
            };
            let first = render(&gpu, source, &draw);
            let width = draw.output[0] as usize;
            let at = |pixels: &[u8]| pixels[(81 * width + 13) * 4..(81 * width + 13) * 4 + 4].to_vec();
            let mut differ = 0;
            let mut values = std::collections::BTreeSet::new();
            values.insert(at(&first));
            for _ in 1..count {
                let next = render(&gpu, source, &draw);
                values.insert(at(&next));
                if next != first {
                    differ += 1;
                }
            }
            eprintln!(
                "REPEAT {label} blur {motion_blur:?} draws={count} differ_from_first={differ} values_at_13_81={values:?}"
            );
        }
    }
}

/// GPU time per draw: `batch` draws of the same frame in one submission, so
/// upload and readback are paid once and the GPU stays busy.
fn time_batch(
    gpu: &Gpu,
    source: &Source,
    draw: &Draw,
    render_pipeline: &wgpu::RenderPipeline,
    batch: usize,
) -> f64 {
    let Gpu {
        device,
        queue,
        pipeline,
        ..
    } = gpu;
    let uniforms_buffer = uniforms_for(source, draw).to_buffer(device);
    let frame = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: source.width,
            height: source.height,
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
            texture: &frame,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &source.rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(source.width * 4),
            rows_per_image: Some(source.height),
        },
        frame.size(),
    );
    let frame_view = frame.create_view(&Default::default());
    let bind_group = pipeline.bind_group(device, &uniforms_buffer, &frame_view);
    let [width, height] = draw.output;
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
    let view = output.create_view(&Default::default());
    device.poll(wgpu::PollType::Wait).unwrap();
    let start = std::time::Instant::now();
    let mut encoder = device.create_command_encoder(&Default::default());
    for _ in 0..batch {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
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
        pass.set_pipeline(render_pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    queue.submit([encoder.finish()]);
    device.poll(wgpu::PollType::Wait).unwrap();
    start.elapsed().as_secs_f64() * 1000.0 / batch as f64
}

#[test]
fn probe_batch() {
    let Ok(spec) = std::env::var("PROBE_BATCH") else {
        return;
    };
    let (batch, reps) = spec.split_once(',').unwrap();
    let (batch, reps): (usize, usize) = (batch.parse().unwrap(), reps.parse().unwrap());
    let Some(gpu) = gpu() else { return };
    let source = text_like(1920, 1080);
    let padded: fn(&mut CompositeVideoFrameUniforms) = padded_card;
    let padded_path: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        padded_card(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    };
    let padded_zoom: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        padded_card(uniforms);
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
        uniforms.motion_blur_zoom_center = [0.3, 0.6];
    };
    let full: fn(&mut CompositeVideoFrameUniforms) = |_| {};
    fn square_top(uniforms: &mut CompositeVideoFrameUniforms) {
        uniforms.rounding_px = 40.0;
        uniforms.corner_radii = [0.0, 0.0, 1.0, 1.0];
    }
    fn padded_square_top(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        square_top(uniforms);
    }
    // A framed recording at default rounding: square-top multipliers, no rounding.
    fn framed_r0(uniforms: &mut CompositeVideoFrameUniforms) {
        uniforms.rounding_px = 0.0;
        uniforms.corner_radii = [0.0, 0.0, 1.0, 1.0];
    }
    fn padded_framed_r0(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        framed_r0(uniforms);
    }
    let cases: [(&str, [f32; 2], fn(&mut CompositeVideoFrameUniforms)); 10] = [
        ("still_padded_4k", [0.0; 2], padded),
        ("move_padded_4k", [0.03, 0.01], padded),
        ("path_move_padded_4k", [0.03, 0.01], padded_path),
        ("zoom_padded_4k", [0.0; 2], padded_zoom),
        ("move_full_card_4k", [0.03, 0.01], full),
        ("still_full_card_4k", [0.0; 2], full),
        ("move_full_card_square_top_4k", [0.03, 0.01], square_top),
        ("move_padded_square_top_4k", [0.03, 0.01], padded_square_top),
        ("move_full_card_framed_r0_4k", [0.03, 0.01], framed_r0),
        ("move_padded_framed_r0_4k", [0.03, 0.01], padded_framed_r0),
    ];
    for (name, motion_blur, adjust) in cases {
        if let Ok(only) = std::env::var("PROBE_ONLY") {
            if !only.split(',').any(|o| o == name) {
                continue;
            }
        }
        let draw = Draw {
            motion_blur,
            adjust,
            ..full_frame_draw(&source, [3840, 2160])
        };
        let uniforms = uniforms_for(&source, &draw);
        let chosen = gpu.pipeline.pipeline_for(&uniforms);
        let _ = time_batch(&gpu, &source, &draw, chosen, 2);
        let samples: Vec<String> = (0..reps)
            .map(|_| format!("{:.3}", time_batch(&gpu, &source, &draw, chosen, batch)))
            .collect();
        eprintln!("TIMING {name} samples={}", samples.join(","));
    }
}

#[test]
fn probe_dump_padded() {
    let Ok(dir) = std::env::var("PROBE_DUMP_PADDED") else {
        return;
    };
    let Some(gpu) = gpu() else { return };
    let source = text_like(1920, 1080);
    fn padded_border(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        uniforms.border_enabled = 1.0;
        uniforms.border_width = 4.0;
        uniforms.border_color = [0.2, 0.4, 0.9, 1.0];
    }
    fn padded_path(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    }
    fn padded_path_border(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_border(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    }
    fn padded_zoom(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_border(uniforms);
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
        uniforms.motion_blur_zoom_center = [0.3, 0.6];
    }
    fn padded_path_zoom(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_zoom(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    }
    let padded: fn(&mut CompositeVideoFrameUniforms) = padded_card;
    // Pills whose rounding reaches the centre line, with unequal corner
    // radii: the distance jumps across the quadrant seams.
    fn pill(uniforms: &mut CompositeVideoFrameUniforms, radii: [f32; 4], squircle: bool) {
        padded_card(uniforms);
        uniforms.rounding_px = uniforms.target_size[1] * 0.75;
        uniforms.corner_radii = radii;
        uniforms.rounding_type = if squircle { 1.0 } else { 0.0 };
    }
    fn pill_square_top(uniforms: &mut CompositeVideoFrameUniforms) {
        pill(uniforms, [0.0, 0.0, 1.0, 1.0], false);
    }
    fn pill_half_top_squircle(uniforms: &mut CompositeVideoFrameUniforms) {
        pill(uniforms, [0.5, 0.5, 1.0, 1.0], true);
    }
    fn pill_mixed_path(uniforms: &mut CompositeVideoFrameUniforms) {
        pill(uniforms, [1.0, 0.0, 0.3, 1.0], false);
        uniforms.motion_blur_kernel = 1.0;
    }
    fn pill_square_top_zoom(uniforms: &mut CompositeVideoFrameUniforms) {
        pill_square_top(uniforms);
        uniforms.motion_blur_params = [2.0, 1.0, 0.08, 0.0];
        uniforms.motion_blur_zoom_center = [0.3, 0.6];
    }
    fn framed_r0(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        uniforms.rounding_px = 0.0;
        uniforms.corner_radii = [0.0, 0.0, 1.0, 1.0];
    }
    fn framed_r0_path(uniforms: &mut CompositeVideoFrameUniforms) {
        framed_r0(uniforms);
        uniforms.motion_blur_kernel = 1.0;
    }
    fn square_top_at(uniforms: &mut CompositeVideoFrameUniforms, radius: f32) {
        padded_card(uniforms);
        uniforms.rounding_px = radius;
        uniforms.corner_radii = [0.0, 0.0, 1.0, 1.0];
    }
    fn square_top_40(uniforms: &mut CompositeVideoFrameUniforms) {
        square_top_at(uniforms, 40.0);
    }
    fn square_top_full(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        let radius = uniforms.target_size[0].min(uniforms.target_size[1]) * 0.5;
        square_top_at(uniforms, radius);
    }
    fn square_top_past_half(uniforms: &mut CompositeVideoFrameUniforms) {
        padded_card(uniforms);
        let radius = uniforms.target_size[1] * 0.5 + 2.0;
        square_top_at(uniforms, radius);
    }
    let cases: [(&str, [f32; 2], fn(&mut CompositeVideoFrameUniforms)); 17] = [
        ("pill_square_top", [0.03, 0.01], pill_square_top as fn(&mut CompositeVideoFrameUniforms)),
        ("pill_half_top_squircle", [0.03, 0.01], pill_half_top_squircle),
        ("pill_mixed_path", [0.03, 0.01], pill_mixed_path),
        ("zoom blur", [0.0; 2], pill_square_top_zoom),
        ("still_padded", [0.0; 2], padded),
        ("still_padded_border", [0.0; 2], padded_border),
        ("move_padded", [0.03, 0.01], padded),
        ("move_padded_border", [0.03, 0.01], padded_border),
        ("path_move_padded", [0.03, 0.01], padded_path),
        ("path_move_padded_border", [0.03, 0.01], padded_path_border),
        ("zoom blur", [0.0; 2], padded_zoom),
        ("zoom blur", [0.0; 2], padded_path_zoom),
        ("framed_r0", [0.03, 0.01], framed_r0),
        ("framed_r0_path", [0.03, 0.01], framed_r0_path),
        ("square_top_40", [0.03, 0.01], square_top_40),
        ("square_top_full", [0.03, 0.01], square_top_full),
        ("square_top_past_half", [0.03, 0.01], square_top_past_half),
    ];
    let mut index = Vec::new();
    for (n, (name, motion_blur, adjust)) in cases.into_iter().enumerate() {
        let draw = Draw {
            motion_blur,
            adjust,
            ..full_frame_draw(&source, [1920, 1080])
        };
        let uniforms = uniforms_for(&source, &draw);
        let pixels = render_with(&gpu, &source, &draw, gpu.pipeline.pipeline_for(&uniforms));
        std::fs::write(format!("{dir}/{n:04}.rgba"), &pixels).unwrap();
        index.push(format!(
            "{n:04} 1920 1080 {name:?} 1 false {} {}",
            motion_blur[0], motion_blur[1]
        ));
    }
    std::fs::write(format!("{dir}/index.txt"), index.join("\n")).unwrap();
}

/// How long building the export pipelines (full and plain modules) takes on
/// this adapter, and the first and second blurred 4K draw after it, on
/// `PROBE_COMPILE` fresh devices.
#[test]
fn probe_compile() {
    let Ok(reps) = std::env::var("PROBE_COMPILE") else {
        return;
    };
    let reps: usize = reps.parse().unwrap();
    let instance = cap_rendering::create_wgpu_instance_sync();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    let source = text_like(1920, 1080);
    let padded: fn(&mut CompositeVideoFrameUniforms) = padded_card;
    let draw = Draw {
        motion_blur: [0.03, 0.01],
        adjust: padded,
        ..full_frame_draw(&source, [3840, 2160])
    };
    let uniforms = uniforms_for(&source, &draw);
    let mut rows = Vec::new();
    for _ in 0..reps {
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let start = std::time::Instant::now();
        let editor = CompositeVideoFramePipeline::new_for_editor(&device, &info);
        let editor_ms = start.elapsed().as_secs_f64() * 1000.0;
        drop(editor);
        let start = std::time::Instant::now();
        let pipeline = CompositeVideoFramePipeline::new_for_export(&device, &info, true);
        let export_ms = start.elapsed().as_secs_f64() * 1000.0;
        let gpu = Gpu {
            device,
            queue,
            pipeline,
            plain_enabled: plain_pipeline_enabled(&info),
            adapter: info.clone(),
        };
        let chosen = gpu.pipeline.pipeline_for(&uniforms);
        let start = std::time::Instant::now();
        let _ = render_with(&gpu, &source, &draw, chosen);
        let first_ms = start.elapsed().as_secs_f64() * 1000.0;
        let start = std::time::Instant::now();
        let _ = render_with(&gpu, &source, &draw, chosen);
        let second_ms = start.elapsed().as_secs_f64() * 1000.0;
        rows.push(format!(
            "editor={editor_ms:.1},export={export_ms:.1},first_blur={first_ms:.1},second_blur={second_ms:.1}"
        ));
    }
    eprintln!("COMPILE {}", rows.join(" "));
}

/// On fresh devices: build the export pipelines, then the first and second
/// draw of one kind followed by the first and second draw of the other kind.
/// `PROBE_FIRST=<reps>,<still|blur>` picks which kind goes first.
#[test]
fn probe_first() {
    let Ok(spec) = std::env::var("PROBE_FIRST") else {
        return;
    };
    let (reps, first) = spec.split_once(',').unwrap();
    let reps: usize = reps.parse().unwrap();
    let instance = cap_rendering::create_wgpu_instance_sync();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .unwrap();
    let info = adapter.get_info();
    let source = text_like(1920, 1080);
    let padded: fn(&mut CompositeVideoFrameUniforms) = padded_card;
    let still = Draw {
        adjust: padded,
        ..full_frame_draw(&source, [3840, 2160])
    };
    let blur = Draw {
        motion_blur: [0.03, 0.01],
        adjust: padded,
        ..full_frame_draw(&source, [3840, 2160])
    };
    let order: [(&str, &Draw); 2] = if first == "still" {
        [("still", &still), ("blur", &blur)]
    } else {
        [("blur", &blur), ("still", &still)]
    };
    for _ in 0..reps {
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let start = std::time::Instant::now();
        let pipeline = CompositeVideoFramePipeline::new_for_export(&device, &info, true);
        let build_ms = start.elapsed().as_secs_f64() * 1000.0;
        let gpu = Gpu {
            device,
            queue,
            pipeline,
            plain_enabled: plain_pipeline_enabled(&info),
            adapter: info.clone(),
        };
        let mut row = format!("build={build_ms:.0}");
        for (name, draw) in order {
            let uniforms = uniforms_for(&source, draw);
            let chosen = gpu.pipeline.pipeline_for(&uniforms);
            let which = if std::ptr::eq(chosen, gpu.pipeline.render_pipeline()) {
                "full"
            } else {
                "plain"
            };
            for pass in ["first", "second"] {
                let start = std::time::Instant::now();
                let _ = render_with(&gpu, &source, draw, chosen);
                row += &format!(
                    " {name}_{pass}_{which}={:.0}",
                    start.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        eprintln!("FIRST order={first} {row}");
    }
}

/// The failing CI case, drawn `PROBE_CASE_LOOP` times with the plain and the full
/// pipeline: self-stability of each, plain-vs-full mismatches, the max difference,
/// and where the differing pixels sit against the card edge and the all-inside
/// skip threshold (card distance <= -(reach + 4)).
#[test]
fn probe_case_loop() {
    let Ok(n) = std::env::var("PROBE_CASE_LOOP") else {
        return;
    };
    let n: usize = n.parse().unwrap();
    let Some(gpu) = gpu() else { return };
    let opaque = text_like(440, 220);
    let graded: fn(&mut CompositeVideoFrameUniforms) = |uniforms| {
        uniforms.color_adjust_a = [0.3, 0.2, -0.3, 0.4];
        uniforms.color_adjust_b = [0.1, 0.3, 0.5, 0.6];
        uniforms.grain_params = [0.4, 17.0, 1.0, 0.0];
    };
    let ratio: f32 = std::env::var("PROBE_CASE_RATIO").ok().and_then(|r| r.parse().ok()).unwrap_or(0.45);
    let draw = Draw {
        preserve_alpha: false,
        motion_blur: [0.004, 0.0],
        adjust: graded,
        ..shrunk_draw(&opaque, ratio)
    };
    let uniforms = uniforms_for(&opaque, &draw);
    let chosen = gpu.pipeline.pipeline_for(&uniforms);
    let plain_chosen = !std::ptr::eq(chosen, gpu.pipeline.render_pipeline());
    eprintln!(
        "CASE ratio {ratio} output {:?} target {:?} size {:?} rounding {} radii {:?} blur {:?} params {:?} plain_chosen {plain_chosen} plain_enabled {}",
        draw.output, uniforms.target_bounds, uniforms.target_size, uniforms.rounding_px,
        uniforms.corner_radii, uniforms.motion_blur_vector, uniforms.motion_blur_params, gpu.plain_enabled
    );
    let width = draw.output[0] as usize;
    let height = draw.output[1] as usize;
    let p0 = render_with(&gpu, &opaque, &draw, chosen);
    let f0 = render(&gpu, &opaque, &draw);
    let (mut plain_self, mut full_self, mut mism) = (0usize, 0usize, 0usize);
    let mut where_px: std::collections::BTreeMap<(usize, usize), u8> = Default::default();
    for _ in 0..n {
        let p = render_with(&gpu, &opaque, &draw, chosen);
        let f = render(&gpu, &opaque, &draw);
        if p != p0 { plain_self += 1; }
        if f != f0 { full_self += 1; }
        if p != f {
            mism += 1;
            for (i, (a, b)) in p.chunks(4).zip(f.chunks(4)).enumerate() {
                let m = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
                if m > 0 {
                    let e = where_px.entry((i % width, i / width)).or_insert(0);
                    *e = (*e).max(m);
                }
            }
        }
    }
    let reach = ((uniforms.motion_blur_vector[0] * uniforms.target_size[0]).powi(2)
        + (uniforms.motion_blur_vector[1] * uniforms.target_size[1]).powi(2))
    .sqrt();
    let tb = uniforms.target_bounds;
    let maxd = where_px.values().copied().max().unwrap_or(0);
    eprintln!(
        "CASE RESULT draws={n} plain_self_diff={plain_self} full_self_diff={full_self} plain_vs_full_mismatch_draws={mism} pixels={} max={maxd} reach={reach:.3} skip_threshold={:.3}",
        where_px.len(), reach + 4.0
    );
    for ((x, y), m) in where_px.iter().take(40) {
        let (cx, cy) = (*x as f32 + 0.5, *y as f32 + 0.5);
        let d = (tb[0] - cx).max(cx - tb[2]).max(tb[1] - cy).max(cy - tb[3]);
        eprintln!("CASE PIXEL ({x},{y}) max {m} card_distance {d:.2} last_col {} last_row {}", *x + 1 == width, *y + 1 == height);
    }
    // Same-pixel values from the first draw pair, at the first mismatching pixels.
    for ((x, y), _) in where_px.iter().take(5) {
        let i = (y * width + x) * 4;
        eprintln!("CASE VALUES ({x},{y}) plain {:?} full {:?}", &p0[i..i + 4], &f0[i..i + 4]);
    }
}
