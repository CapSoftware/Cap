use super::*;

async fn read_output(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
) -> Vec<u8> {
    let stride = (texture.width() * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride) * u64::from(texture.height()),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(texture.height()),
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = tokio::sync::oneshot::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
    device.poll(wgpu::PollType::Wait).unwrap();
    rx.await.unwrap().unwrap();
    let mapped = buffer.slice(..).get_mapped_range();
    mapped
        .chunks_exact(stride as usize)
        .flat_map(|row| row[..texture.width() as usize * 4].iter().copied())
        .collect()
}

#[tokio::test]
#[ignore = "requires a GPU and ONNX Runtime"]
async fn effects_preserve_foreground_alpha_and_suppress_background_detail() {
    let instance = wgpu::Instance::default();
    let adapter = instance.request_adapter(&Default::default()).await.unwrap();
    let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
    let width = 640;
    let height = 360;
    let input = device.create_texture(&wgpu::TextureDescriptor {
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
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let pixel = if x > width / 2 {
                [255, 0, 0, 255]
            } else {
                let value = if (x / 12 + y / 12) % 2 == 0 { 255 } else { 0 };
                [0, value, value, 255]
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    queue.write_texture(
        input.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        input.size(),
    );
    let mut processor = BlurProcessor::new(&device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    processor.ensure_textures(&device, width, height);
    processor.set_frame_synchronous(true);
    processor.inference_requested = false;
    processor.mask_initialized = true;
    processor.mask_dimensions = (SEGMENTATION_SIZE, SEGMENTATION_SIZE);
    processor.mask_bytes = (0..SEGMENTATION_SIZE * SEGMENTATION_SIZE)
        .map(|index| {
            if index % SEGMENTATION_SIZE > SEGMENTATION_SIZE / 2 {
                255
            } else {
                0
            }
        })
        .collect();
    processor.mask_dirty = true;
    let mut blurred = Vec::new();
    for mode in [
        BlurMode::Remove,
        BlurMode::Light,
        BlurMode::Heavy,
        BlurMode::Remove,
    ] {
        let output = processor.process(&device, &queue, &input, mode);
        let actual = read_output(&device, &queue, output).await;
        let foreground = ((height / 2 * width + width * 3 / 4) * 4) as usize;
        assert_eq!(&actual[foreground..foreground + 4], &[255, 0, 0, 255]);
        for y in 20..height - 20 {
            for x in 20..width / 2 - 20 {
                let index = ((y * width + x) * 4) as usize;
                if mode == BlurMode::Remove {
                    assert_eq!(actual[index + 3], 0);
                } else {
                    assert_eq!(actual[index + 3], 255);
                    assert!(
                        actual[index] <= 2,
                        "foreground color leaked into the background: {}",
                        actual[index]
                    );
                }
            }
        }
        if mode != BlurMode::Remove {
            let mut detail = 0.0;
            for y in 40..height - 40 {
                for x in 40..width / 2 - 40 {
                    let index = ((y * width + x) * 4 + 1) as usize;
                    detail += (f64::from(actual[index]) - 127.5).powi(2);
                }
            }
            blurred.push(detail);
        }
    }
    assert!(
        blurred[1] < blurred[0] * 0.25,
        "Heavy should remove more detail than Light: {blurred:?}"
    );
    // A soft mask edge a few pixels off a hard colour edge: the guided
    // filter must pull the matte onto the colour edge and keep it sharp.
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[40, 60, 200, 255]);
    }
    let colour_edge = width * 3 / 5;
    for row in pixels.chunks_exact_mut(width as usize * 4) {
        for pixel in row.chunks_exact_mut(4).skip(colour_edge as usize) {
            pixel.copy_from_slice(&[230, 180, 140, 255]);
        }
    }
    queue.write_texture(
        input.as_image_copy(),
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        input.size(),
    );
    let mask_edge = (colour_edge - 3) as f32 / width as f32;
    processor.mask_bytes = (0..SEGMENTATION_SIZE * SEGMENTATION_SIZE)
        .map(|index| {
            let x = (index % SEGMENTATION_SIZE) as f32 / SEGMENTATION_SIZE as f32;
            (((x - mask_edge) * 40.0 + 0.5).clamp(0.0, 1.0) * 255.0) as u8
        })
        .collect();
    processor.mask_dirty = true;
    let output = processor.process(&device, &queue, &input, BlurMode::Remove);
    let snapped = read_output(&device, &queue, output).await;
    for row in snapped
        .chunks_exact(width as usize * 4)
        .skip(40)
        .take(height as usize - 80)
    {
        let alpha: Vec<_> = row.chunks_exact(4).map(|pixel| pixel[3]).collect();
        let transition = alpha.iter().position(|&value| value >= 128).unwrap() as i32;
        assert!(
            (transition - colour_edge as i32).abs() <= 2,
            "matte edge at {transition}, colour edge at {colour_edge}"
        );
        let soft = alpha
            .iter()
            .filter(|&&value| value > 8 && value < 247)
            .count();
        // The mask ramps over 16 pixels; the matte must be far tighter.
        assert!(soft <= 6, "matte edge spread over {soft} pixels");
    }
    processor.frame_time = Some(1.0);
    processor.inference_requested = false;
    processor.set_frame_time(1.0);
    assert!(!processor.inference_requested);
    processor.set_frame_time(1.0 + 1.0 / 30.0);
    assert!(processor.inference_requested);
    let readback_dimensions = processor.segmenter.input_dimensions(width, height);
    let mut readback_pointer = None;
    for value in [80, 160] {
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        queue.write_texture(
            input.as_image_copy(),
            &pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            input.size(),
        );
        assert!(
            processor
                .readback_downsampled(&device, &queue, &input, true, |_| device
                    .poll(wgpu::PollType::Wait))
                .is_some()
        );
        assert_eq!(
            *readback_pointer.get_or_insert(processor.readback_pixels.as_ptr()),
            processor.readback_pixels.as_ptr()
        );
        assert_eq!(
            processor.readback_pixels.len(),
            (readback_dimensions.0 * readback_dimensions.1 * 4) as usize
        );
        assert!(
            processor
                .readback_pixels
                .chunks_exact(4)
                .all(|pixel| pixel == [value, value, value, 255])
        );
    }
    assert!(processor.mask_initialized);
    processor.set_frame_time(0.5);
    assert!(!processor.mask_initialized);
    assert_eq!(processor.mask_status.status, BlurMaskStatus::Pending);
    processor.ensure_textures(&device, 320, 180);
    assert!(!processor.mask_initialized);
    assert_eq!(processor.mask_status.status, BlurMaskStatus::Pending);
    assert!(processor.inference_requested);
}

fn format_timings(label: &str, mut timings: Vec<f64>) {
    timings.sort_by(f64::total_cmp);
    let mean = timings.iter().sum::<f64>() / timings.len() as f64;
    println!(
        "{label}: mean={mean:.3}ms p50={:.3}ms p95={:.3}ms max={:.3}ms (n={})",
        timings[timings.len() / 2],
        timings[timings.len() * 95 / 100],
        timings[timings.len() - 1],
        timings.len()
    );
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn benchmark_frame(width: u32, height: u32, shift: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let sx = x + shift;
            let person = {
                let dx = (x as i64 * 2 - width as i64) as f32 / (width as f32 * 0.35);
                let dy = (y as i64 * 2 - height as i64) as f32 / (height as f32 * 0.75);
                dx * dx + dy * dy < 1.0
            };
            let checker = ((sx / 27) + (y / 19)) % 2 == 0;
            let pixel = if person {
                let r = 180 + ((sx * 3 + y) % 50) as u8;
                let g = 120 + ((sx + y * 2) % 60) as u8;
                let b = 80 + ((sx * 5 / 3 + y) % 70) as u8;
                [r, g, b, 255]
            } else if checker {
                let value = 40 + ((sx * 7 + y * 3) % 150) as u8;
                [value / 2, value, value.saturating_add(30), 255]
            } else {
                let value = 10 + ((sx + y * 5) % 80) as u8;
                [value, value / 2, value * 2, 255]
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    pixels
}

fn benchmark_mask() -> Vec<u8> {
    let size = SEGMENTATION_SIZE;
    let mut mask = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - size as f32 * 0.5) / (size as f32 * 0.34);
            let dy = (y as f32 - size as f32 * 0.48) / (size as f32 * 0.78);
            let body = dx * dx + dy * dy < 1.0;
            let hole = ((x as i32 - 128).pow(2) + (y as i32 - 100).pow(2)) < 90;
            let head = (x as i32 - 128).pow(2) + (y as i32 - 36).pow(2) < 350;
            let value = if hole {
                70
            } else if body || head {
                255
            } else if x > 180 && x < 205 && y > 60 && y < 85 {
                160
            } else {
                ((x + y) % 17) as u8
            };
            mask.push(value);
        }
    }
    mask
}

#[tokio::test]
#[ignore = "requires a GPU; run with --release --ignored --nocapture"]
async fn benchmark_camera_effects_1080p() {
    let instance = wgpu::Instance::default();
    let adapter = instance.request_adapter(&Default::default()).await.unwrap();
    let (device, queue) = adapter.request_device(&Default::default()).await.unwrap();
    let width = 1920;
    let height = 1080;
    let create_input = |pixels: &[u8]| {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Benchmark Input"),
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
        queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: Some(height),
            },
            texture.size(),
        );
        texture
    };
    let frame_a = benchmark_frame(width, height, 0);
    let frame_b = benchmark_frame(width, height, 37);
    let input_a = create_input(&frame_a);
    let input_b = create_input(&frame_b);
    let source_views = [
        input_a.create_view(&Default::default()),
        input_b.create_view(&Default::default()),
    ];

    let mut processor = BlurProcessor::new(&device, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    processor.ensure_textures(&device, width, height);
    processor.set_frame_synchronous(true);
    processor.inference_requested = false;
    processor.mask_initialized = true;
    processor.mask_dimensions = (SEGMENTATION_SIZE, SEGMENTATION_SIZE);
    processor.mask_bytes = benchmark_mask();
    processor.mask_dirty = true;

    {
        let textures = processor.textures.as_ref().unwrap();
        let mask_view = &textures.mask_view;
        let matte_textures = &textures.matte;
        for index in 0..10 {
            let mut encoder = device.create_command_encoder(&Default::default());
            processor.matte_pipeline.refine(
                &device,
                &mut encoder,
                &source_views[index % 2],
                mask_view,
                matte_textures,
            );
            queue.submit(std::iter::once(encoder.finish()));
            device.poll(wgpu::PollType::Wait).unwrap();
        }
        let mut timings = Vec::with_capacity(120);
        let mut encode_timings = Vec::with_capacity(120);
        let mut wait_timings = Vec::with_capacity(120);
        for index in 0..120 {
            let mut encoder = device.create_command_encoder(&Default::default());
            let encode_start = Instant::now();
            processor.matte_pipeline.refine(
                &device,
                &mut encoder,
                &source_views[index % 2],
                mask_view,
                matte_textures,
            );
            let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
            let wait_start = Instant::now();
            queue.submit(std::iter::once(encoder.finish()));
            device.poll(wgpu::PollType::Wait).unwrap();
            let wait_ms = wait_start.elapsed().as_secs_f64() * 1000.0;
            timings.push(encode_ms + wait_ms);
            encode_timings.push(encode_ms);
            wait_timings.push(wait_ms);
        }
        format_timings("matte_refine_1080p", timings);
        format_timings("matte_refine_1080p_encode", encode_timings);
        format_timings("matte_refine_1080p_gpu_wait", wait_timings);
        let mut encoder = device.create_command_encoder(&Default::default());
        let encode_start = Instant::now();
        for index in 0..100 {
            processor.matte_pipeline.refine(
                &device,
                &mut encoder,
                &source_views[index % 2],
                mask_view,
                matte_textures,
            );
        }
        let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0 / 100.0;
        let wait_start = Instant::now();
        queue.submit(std::iter::once(encoder.finish()));
        device.poll(wgpu::PollType::Wait).unwrap();
        let wait_ms = wait_start.elapsed().as_secs_f64() * 1000.0 / 100.0;
        println!(
            "matte_refine_1080p_batched: encode={encode_ms:.3}ms gpu_wait={wait_ms:.3}ms mean={:.3}ms (n=100)",
            encode_ms + wait_ms
        );
    }

    for index in 0..8 {
        let input = if index % 2 == 0 { &input_a } else { &input_b };
        let _ = processor.process(&device, &queue, input, BlurMode::Heavy);
        device.poll(wgpu::PollType::Wait).unwrap();
    }
    let mut timings = Vec::with_capacity(80);
    let mut encode_timings = Vec::with_capacity(80);
    let mut wait_timings = Vec::with_capacity(80);
    for index in 0..80 {
        let input = if index % 2 == 0 { &input_a } else { &input_b };
        let mut encoder = device.create_command_encoder(&Default::default());
        let encode_start = Instant::now();
        processor.process_into_encoder(&device, &queue, input, &mut encoder, BlurMode::Heavy);
        let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
        let wait_start = Instant::now();
        queue.submit(std::iter::once(encoder.finish()));
        device.poll(wgpu::PollType::Wait).unwrap();
        let wait_ms = wait_start.elapsed().as_secs_f64() * 1000.0;
        timings.push(encode_ms + wait_ms);
        encode_timings.push(encode_ms);
        wait_timings.push(wait_ms);
    }
    format_timings("full_pipeline_1080p_heavy_moving", timings);
    format_timings("full_pipeline_1080p_heavy_encode", encode_timings);
    format_timings("full_pipeline_1080p_heavy_gpu_wait", wait_timings);
    {
        let mut encoder = device.create_command_encoder(&Default::default());
        let encode_start = Instant::now();
        for index in 0..100 {
            let input = if index % 2 == 0 { &input_a } else { &input_b };
            processor.process_into_encoder(&device, &queue, input, &mut encoder, BlurMode::Heavy);
        }
        let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0 / 100.0;
        let wait_start = Instant::now();
        queue.submit(std::iter::once(encoder.finish()));
        device.poll(wgpu::PollType::Wait).unwrap();
        let wait_ms = wait_start.elapsed().as_secs_f64() * 1000.0 / 100.0;
        println!(
            "full_pipeline_1080p_heavy_batched: encode={encode_ms:.3}ms gpu_wait={wait_ms:.3}ms mean={:.3}ms (n=100)",
            encode_ms + wait_ms
        );
    }

    let output = processor.process(&device, &queue, &input_a, BlurMode::Heavy);
    let bytes = read_output(&device, &queue, output).await;
    println!("output_fnv1a={:016x} bytes={}", fnv1a(&bytes), bytes.len());
    if let Ok(path) = std::env::var("CAP_EFFECTS_BENCH_OUT") {
        std::fs::write(path, &bytes).unwrap();
    }
    if let Ok(path) = std::env::var("CAP_EFFECTS_BENCH_BASELINE") {
        let baseline = std::fs::read(path).unwrap();
        assert_eq!(baseline.len(), bytes.len());
        let mut max_diff = 0u8;
        let mut squared = 0.0_f64;
        for (&a, &b) in baseline.iter().zip(&bytes) {
            let diff = a.abs_diff(b);
            max_diff = max_diff.max(diff);
            squared += f64::from(diff).powi(2);
        }
        let mse = squared / bytes.len() as f64;
        let psnr = if mse == 0.0 {
            f64::INFINITY
        } else {
            10.0 * (255.0_f64 * 255.0 / mse).log10()
        };
        println!("vs_baseline max_diff={max_diff} psnr_db={psnr:.3}");
    }
}
