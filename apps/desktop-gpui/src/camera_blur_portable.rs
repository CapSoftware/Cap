use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context as _, anyhow};

pub const MAX_DIMS: (u32, u32) = (640, 360);
const INFERENCE_INTERVAL: Duration = Duration::from_millis(150);
const LOW_MEMORY_THRESHOLD_BYTES: u64 = 8 * 1024 * 1024 * 1024;

pub fn blur_allowed() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED
        .get_or_init(|| total_memory_bytes().is_none_or(|bytes| bytes > LOW_MEMORY_THRESHOLD_BYTES))
}

#[cfg(unix)]
fn total_memory_bytes() -> Option<u64> {
    let pages = u64::try_from(unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) }).ok()?;
    let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    pages.checked_mul(page_size)
}

#[cfg(windows)]
fn total_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullTotalPhys)
}

pub fn fitted_dimensions(width: u32, height: u32, max: (u32, u32)) -> Option<(u32, u32)> {
    if width == 0 || height == 0 {
        return None;
    }

    let scale = (max.0 as f64 / width as f64)
        .min(max.1 as f64 / height as f64)
        .min(1.0);
    Some((
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    ))
}

pub struct PortableCameraBlur {
    device: wgpu::Device,
    queue: wgpu::Queue,
    processor: cap_camera_effects::BlurProcessor,
    format: wgpu::TextureFormat,
    source: Option<wgpu::Texture>,
    readback: Option<wgpu::Buffer>,
    dimensions: Option<(u32, u32)>,
    padded_bytes_per_row: u32,
    rgba: Vec<u8>,
}

/// The source and output stay `Bgra8Unorm` where the adapter can sample,
/// render and copy it, so neither side of the GPU trip swaps channels on the
/// CPU. Sampling returns the same values for either channel order.
fn bgra_supported(adapter: &wgpu::Adapter) -> bool {
    let features = adapter.get_texture_format_features(wgpu::TextureFormat::Bgra8Unorm);
    features.allowed_usages.contains(
        wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC,
    ) && features
        .flags
        .contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
}

impl PortableCameraBlur {
    pub fn new() -> anyhow::Result<Self> {
        Self::with_bgra(true)
    }

    fn with_bgra(allow_bgra: bool) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .context("camera blur runtime")?;
        let (format, device, queue) = runtime.block_on(async {
            let instance = cap_rendering::create_wgpu_instance_sync();
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    force_fallback_adapter: cap_rendering::force_software_wgpu_adapter(),
                    compatible_surface: None,
                })
                .await
                .map_err(|error| anyhow!("camera blur adapter: {error}"))?;
            let format = if allow_bgra && bgra_supported(&adapter) {
                wgpu::TextureFormat::Bgra8Unorm
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            };
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("Camera Preview Blur"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                        .using_resolution(adapter.limits()),
                    memory_hints: Default::default(),
                    trace: wgpu::Trace::Off,
                })
                .await
                .map_err(|error| anyhow!("camera blur device: {error}"))?;
            cap_rendering::log_uncaptured_errors(&device, "camera-preview-blur");
            anyhow::Ok((format, device, queue))
        })?;
        device.push_error_scope(wgpu::ErrorFilter::Validation);
        let processor = cap_camera_effects::BlurProcessor::new(&device, format);
        if let Some(error) = runtime.block_on(device.pop_error_scope()) {
            anyhow::bail!("camera blur GPU validation: {error}");
        }
        let mut processor = processor.context("camera blur processor")?;
        processor.set_inference_interval(INFERENCE_INTERVAL);

        Ok(Self {
            device,
            queue,
            processor,
            format,
            source: None,
            readback: None,
            dimensions: None,
            padded_bytes_per_row: 0,
            rgba: Vec::new(),
        })
    }

    pub fn reset_mask_history(&mut self) {
        self.processor.reset_mask_history();
    }

    pub fn process(
        &mut self,
        image: &gpui::RenderImage,
        dimensions: (usize, usize),
        mode: cap_camera_effects::BlurMode,
    ) -> anyhow::Result<Arc<gpui::RenderImage>> {
        self.process_with_status(image, dimensions, mode)
            .map(|(image, _)| image)
    }

    pub fn process_with_status(
        &mut self,
        image: &gpui::RenderImage,
        dimensions: (usize, usize),
        mode: cap_camera_effects::BlurMode,
    ) -> anyhow::Result<(Arc<gpui::RenderImage>, cap_camera_effects::BlurOutputStatus)> {
        let width = u32::try_from(dimensions.0).context("camera frame width")?;
        let height = u32::try_from(dimensions.1).context("camera frame height")?;
        let row_bytes = width.checked_mul(4).context("camera frame row size")?;
        let expected_bytes = usize::try_from(row_bytes)
            .ok()
            .and_then(|row| row.checked_mul(dimensions.1))
            .context("camera frame size")?;
        let bgra = image
            .as_bytes(0)
            .context("camera frame pixels unavailable")?;
        if bgra.len() != expected_bytes {
            anyhow::bail!("camera frame pixel data does not match its dimensions");
        }

        self.ensure_resources(width, height)?;
        let pixels = if self.format == wgpu::TextureFormat::Bgra8Unorm {
            bgra
        } else {
            cap_gpui_kernels::frame::swap_red_blue_into(bgra, &mut self.rgba);
            self.rgba.as_slice()
        };

        let source = self.source.as_ref().context("camera blur source missing")?;
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: source,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Camera Preview Blur"),
            });
        self.processor
            .process_into_encoder(&self.device, &self.queue, source, &mut encoder, mode);
        let output = self
            .processor
            .process_returning_output()
            .context("camera blur output missing")?;
        let readback = self
            .readback
            .as_ref()
            .context("camera blur readback missing")?;
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: output,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit(std::iter::once(encoder.finish()));

        let (sender, receiver) = flume::bounded(1);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.device
            .poll(wgpu::PollType::Wait)
            .map_err(|error| anyhow!("camera blur GPU polling: {error}"))?;
        receiver
            .recv()
            .context("camera blur GPU readback channel")?
            .map_err(|error| anyhow!("camera blur GPU readback: {error}"))?;

        let pixels = {
            let mapped = readback.slice(..).get_mapped_range();
            if self.format == wgpu::TextureFormat::Bgra8Unorm {
                cap_gpui_kernels::frame::unpad_rows(
                    &mapped,
                    width as usize * 4,
                    self.padded_bytes_per_row as usize,
                    height as usize,
                )
            } else {
                cap_gpui_kernels::frame::unpad_rgba_to_bgra(
                    &mapped,
                    width as usize,
                    self.padded_bytes_per_row as usize,
                    height as usize,
                )
            }
        };
        readback.unmap();
        let pixels = pixels.context("camera blur readback rows")?;

        let image = image::RgbaImage::from_raw(width, height, pixels)
            .context("camera blur output image")?;
        let status = self
            .processor
            .output_status()
            .context("camera blur output status missing")?;
        Ok((
            Arc::new(gpui::RenderImage::new(smallvec::smallvec![
                image::Frame::new(image)
            ])),
            status,
        ))
    }

    fn ensure_resources(&mut self, width: u32, height: u32) -> anyhow::Result<()> {
        if self.dimensions == Some((width, height)) {
            return Ok(());
        }

        let row_bytes = width.checked_mul(4).context("camera blur row size")?;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bytes_per_row = row_bytes
            .checked_add(alignment - 1)
            .context("camera blur row alignment")?
            / alignment
            * alignment;
        let readback_size = u64::from(padded_bytes_per_row)
            .checked_mul(u64::from(height))
            .context("camera blur readback size")?;
        self.source = Some(self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Camera Preview Blur Source"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        }));
        self.readback = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Camera Preview Blur Readback"),
            size: readback_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }));
        self.dimensions = Some((width, height));
        self.padded_bytes_per_row = padded_bytes_per_row;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_dimensions_are_bounded_without_upscaling() {
        assert_eq!(fitted_dimensions(1920, 1080, MAX_DIMS), Some((640, 360)));
        assert_eq!(fitted_dimensions(1280, 720, MAX_DIMS), Some((640, 360)));
        assert_eq!(fitted_dimensions(640, 480, MAX_DIMS), Some((480, 360)));
        assert_eq!(fitted_dimensions(320, 180, MAX_DIMS), Some((320, 180)));
        assert_eq!(fitted_dimensions(0, 180, MAX_DIMS), None);
        assert_eq!(fitted_dimensions(320, 0, MAX_DIMS), None);
    }

    #[test]
    fn low_memory_devices_skip_gpu_blur() {
        assert_eq!(
            blur_allowed(),
            total_memory_bytes().is_none_or(|bytes| bytes > LOW_MEMORY_THRESHOLD_BYTES)
        );
    }

    fn test_frame(width: u32, height: u32, seed: u32) -> gpui::RenderImage {
        let image = image::RgbaImage::from_fn(width, height, |x, y| {
            let inside = (x + seed * 7) % width < width / 3 && (y + seed * 3) % height < height / 2;
            image::Rgba([
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                if inside { 230 } else { (seed * 40) as u8 },
                255,
            ])
        });
        gpui::RenderImage::new(smallvec::smallvec![image::Frame::new(image)])
    }

    fn deterministic_blur(allow_bgra: bool) -> Option<PortableCameraBlur> {
        #[cfg(not(target_os = "macos"))]
        if std::env::var_os("CAP_GPUI_TEST_PORTABLE_BLUR").is_none() {
            return None;
        }
        match PortableCameraBlur::with_bgra(allow_bgra) {
            Ok(mut blur) => {
                blur.processor.set_frame_synchronous(true);
                Some(blur)
            }
            Err(error) => {
                eprintln!("skipping: portable camera blur unavailable: {error:#}");
                None
            }
        }
    }

    #[test]
    fn unsupported_gpu_returns_an_error_without_panicking() {
        if std::env::var_os("CAP_GPUI_TEST_UNSUPPORTED_BLUR_GPU").is_none() {
            return;
        }

        cap_camera_effects::initialize_onnx_runtime().expect("ONNX Runtime available");
        let error = PortableCameraBlur::new()
            .err()
            .expect("unsupported GPU rejected");
        assert!(error.to_string().contains("camera blur GPU validation"));
    }

    #[test]
    fn portable_blur_processes_bgra_frames_without_changing_dimensions() {
        #[cfg(not(target_os = "macos"))]
        if std::env::var_os("CAP_GPUI_TEST_PORTABLE_BLUR").is_none() {
            return;
        }

        let mut pixels = Vec::with_capacity(64 * 32 * 4);
        for y in 0..32u8 {
            for x in 0..64u8 {
                pixels.extend_from_slice(&[x * 3, y * 5, x.saturating_add(y), 255]);
            }
        }
        let image = image::RgbaImage::from_raw(64, 32, pixels).unwrap();
        let input = gpui::RenderImage::new(smallvec::smallvec![image::Frame::new(image)]);
        let mut processor = PortableCameraBlur::new().expect("portable camera blur initialized");
        let (output, status) = processor
            .process_with_status(&input, (64, 32), cap_camera_effects::BlurMode::Heavy)
            .expect("portable camera blur processed a frame");

        assert_eq!(status.mode, cap_camera_effects::BlurMode::Heavy);
        assert_eq!(status.output_sequence, 1);
        assert_eq!(status.output_dimensions, (64, 32));
        assert_eq!(output.size(0).width.0, 64);
        assert_eq!(output.size(0).height.0, 32);
        assert_eq!(output.as_bytes(0).unwrap().len(), 64 * 32 * 4);
        assert!(
            output
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .all(|pixel| pixel[3] == 255)
        );

        let staging = processor.rgba.as_ptr();
        processor
            .process(&input, (64, 32), cap_camera_effects::BlurMode::Light)
            .expect("portable camera blur reuses GPU resources");
        assert_eq!(processor.rgba.as_ptr(), staging);
        assert_eq!(processor.dimensions, Some((64, 32)));

        let image = image::RgbaImage::from_pixel(640, 360, image::Rgba([32, 96, 160, 255]));
        let preview = gpui::RenderImage::new(smallvec::smallvec![image::Frame::new(image)]);
        let started = std::time::Instant::now();
        for _ in 0..12 {
            let output = processor
                .process(&preview, (640, 360), cap_camera_effects::BlurMode::Heavy)
                .expect("portable camera blur processed a full-size preview frame");
            assert_eq!(output.as_bytes(0).unwrap().len(), 640 * 360 * 4);
        }

        eprintln!(
            "portable heavy-blur preview: {:.1} frames/s, staging={} bytes, readback={} bytes",
            12.0 / started.elapsed().as_secs_f64(),
            processor.rgba.capacity(),
            processor.readback.as_ref().unwrap().size()
        );
        assert_eq!(processor.dimensions, Some((640, 360)));
        assert_eq!(processor.readback.as_ref().unwrap().size(), 640 * 360 * 4);
    }

    #[test]
    fn portable_blur_bgra_textures_match_the_rgba_swap_path() {
        let Some(mut rgba) = deterministic_blur(false) else {
            return;
        };
        let Some(mut bgra) = deterministic_blur(true) else {
            return;
        };
        assert_eq!(rgba.format, wgpu::TextureFormat::Rgba8Unorm);
        if bgra.format != wgpu::TextureFormat::Bgra8Unorm {
            eprintln!("skipping: the adapter cannot sample, render and copy Bgra8Unorm");
            return;
        }

        for (dimensions, mode) in [
            ((640, 360), cap_camera_effects::BlurMode::Heavy),
            ((480, 360), cap_camera_effects::BlurMode::Light),
            ((64, 32), cap_camera_effects::BlurMode::Remove),
        ] {
            for seed in 0..4 {
                let frame = test_frame(dimensions.0 as u32, dimensions.1 as u32, seed);
                let (expected, expected_status) = rgba
                    .process_with_status(&frame, dimensions, mode)
                    .expect("rgba path blurred a frame");
                let (actual, actual_status) = bgra
                    .process_with_status(&frame, dimensions, mode)
                    .expect("bgra path blurred a frame");
                assert_eq!(
                    actual_status.output_dimensions,
                    expected_status.output_dimensions
                );
                assert!(
                    actual.as_bytes(0) == expected.as_bytes(0),
                    "bgra output differs at {dimensions:?} {mode:?} frame {seed}"
                );
            }
        }
        assert!(bgra.rgba.is_empty());
    }

    #[test]
    fn portable_blur_mode_switch_reuse_matches_fresh_processor_bit_exact() {
        let Some(mut reused) = deterministic_blur(true) else {
            return;
        };

        for (dimensions, first_mode, second_mode) in [
            (
                (640, 360),
                cap_camera_effects::BlurMode::Light,
                cap_camera_effects::BlurMode::Heavy,
            ),
            (
                (640, 360),
                cap_camera_effects::BlurMode::Heavy,
                cap_camera_effects::BlurMode::Light,
            ),
            (
                (480, 360),
                cap_camera_effects::BlurMode::Light,
                cap_camera_effects::BlurMode::Heavy,
            ),
        ] {
            let frame = test_frame(dimensions.0 as u32, dimensions.1 as u32, 1);
            reused.reset_mask_history();
            reused
                .process_with_status(&frame, dimensions, first_mode)
                .expect("first blur mode processed");
            let (actual, actual_status) = reused
                .process_with_status(&frame, dimensions, second_mode)
                .expect("switched blur mode processed on reused processor");

            let Some(mut fresh) = deterministic_blur(true) else {
                return;
            };
            let (expected, expected_status) = fresh
                .process_with_status(&frame, dimensions, second_mode)
                .expect("fresh processor blurred frame");

            assert_eq!(actual_status.mode, second_mode);
            assert_eq!(
                actual_status.output_dimensions,
                expected_status.output_dimensions
            );
            assert!(matches!(
                actual_status.mask,
                cap_camera_effects::BlurMaskStatus::Ready(_)
            ));
            assert_eq!(
                actual.as_bytes(0),
                expected.as_bytes(0),
                "reused processor output differs after {first_mode:?} -> {second_mode:?} at {dimensions:?}"
            );
        }
    }

    #[test]
    fn portable_blur_reset_mask_history_matches_fresh_processor_after_inflight_readback() {
        #[cfg(not(target_os = "macos"))]
        if std::env::var_os("CAP_GPUI_TEST_PORTABLE_BLUR").is_none() {
            return;
        }

        let Ok(mut reused) = PortableCameraBlur::new() else {
            return;
        };
        let Ok(mut fresh) = PortableCameraBlur::new() else {
            return;
        };

        let dimensions = (640, 360);
        let first_frame = test_frame(dimensions.0 as u32, dimensions.1 as u32, 1);
        let second_frame = test_frame(dimensions.0 as u32, dimensions.1 as u32, 5);

        reused.processor.set_inference_interval(Duration::ZERO);
        reused
            .process_with_status(
                &first_frame,
                dimensions,
                cap_camera_effects::BlurMode::Light,
            )
            .expect("initial frame processed");
        reused
            .process_with_status(
                &first_frame,
                dimensions,
                cap_camera_effects::BlurMode::Light,
            )
            .expect("second frame with async segmentation readback processed");

        reused.processor.set_inference_interval(INFERENCE_INTERVAL);
        reused.reset_mask_history();

        let (actual, actual_status) = reused
            .process_with_status(
                &second_frame,
                dimensions,
                cap_camera_effects::BlurMode::Heavy,
            )
            .expect("resumed processor blurred new frame");
        let (expected, expected_status) = fresh
            .process_with_status(
                &second_frame,
                dimensions,
                cap_camera_effects::BlurMode::Heavy,
            )
            .expect("fresh processor blurred new frame");

        assert_eq!(actual_status.mode, cap_camera_effects::BlurMode::Heavy);
        assert_eq!(
            actual_status.output_dimensions,
            expected_status.output_dimensions
        );
        assert!(matches!(
            actual_status.mask,
            cap_camera_effects::BlurMaskStatus::Ready(_)
        ));
        assert_eq!(
            actual.as_bytes(0),
            expected.as_bytes(0),
            "reused processor output differs from fresh processor after reset_mask_history"
        );
    }

    #[test]
    #[ignore = "interleaved release benchmark"]
    fn bench_portable_blur_switches_interleaved() {
        use std::time::Instant;

        fn stats(samples: &[f64]) -> (f64, f64, f64) {
            let mut sorted = samples.to_vec();
            sorted.sort_by(f64::total_cmp);
            let median = sorted[sorted.len() / 2];
            (median, sorted[0], sorted[sorted.len() - 1])
        }

        let dims = (640usize, 360usize);
        let frame_a = test_frame(dims.0 as u32, dims.1 as u32, 1);
        let frame_b = test_frame(dims.0 as u32, dims.1 as u32, 5);

        // Warmup
        {
            let mut p = PortableCameraBlur::new().expect("warmup init");
            p.process(&frame_a, dims, cap_camera_effects::BlurMode::Light)
                .expect("warmup light");
            p.process(&frame_a, dims, cap_camera_effects::BlurMode::Heavy)
                .expect("warmup heavy");
        }

        const ROUNDS: usize = 7;

        let mut light_to_heavy_before = Vec::with_capacity(ROUNDS);
        let mut light_to_heavy_after = Vec::with_capacity(ROUNDS);
        let mut off_to_on_before = Vec::with_capacity(ROUNDS);
        let mut off_to_on_after = Vec::with_capacity(ROUNDS);
        let mut steady_frame_ms = Vec::with_capacity(ROUNDS);

        let mut reused = PortableCameraBlur::new().expect("reused init");
        reused
            .process(&frame_a, dims, cap_camera_effects::BlurMode::Light)
            .expect("prime reused");

        for round in 0..ROUNDS {
            // Interleaved Light -> Heavy switch
            let (before_l2h, after_l2h) = if round % 2 == 0 {
                let t0 = Instant::now();
                let mut fresh = PortableCameraBlur::new().expect("fresh init");
                let before_img = fresh
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("fresh heavy");
                let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

                reused.reset_mask_history();
                reused
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Light)
                    .expect("prime light");
                let t1 = Instant::now();
                let after_img = reused
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("reused heavy");
                let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

                assert_eq!(before_img.as_bytes(0), after_img.as_bytes(0));
                (before_ms, after_ms)
            } else {
                reused.reset_mask_history();
                reused
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Light)
                    .expect("prime light");
                let t1 = Instant::now();
                let after_img = reused
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("reused heavy");
                let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

                let t0 = Instant::now();
                let mut fresh = PortableCameraBlur::new().expect("fresh init");
                let before_img = fresh
                    .process(&frame_a, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("fresh heavy");
                let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

                assert_eq!(before_img.as_bytes(0), after_img.as_bytes(0));
                (before_ms, after_ms)
            };
            light_to_heavy_before.push(before_l2h);
            light_to_heavy_after.push(after_l2h);

            // Interleaved Off -> On within TTL (new frame B)
            let (before_o2o, after_o2o) = if round % 2 == 0 {
                let t0 = Instant::now();
                let mut fresh = PortableCameraBlur::new().expect("fresh init");
                let before_img = fresh
                    .process(&frame_b, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("fresh heavy b");
                let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

                let t1 = Instant::now();
                reused.reset_mask_history();
                let after_img = reused
                    .process(&frame_b, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("reused heavy b");
                let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

                assert_eq!(before_img.as_bytes(0), after_img.as_bytes(0));
                (before_ms, after_ms)
            } else {
                let t1 = Instant::now();
                reused.reset_mask_history();
                let after_img = reused
                    .process(&frame_b, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("reused heavy b");
                let after_ms = t1.elapsed().as_secs_f64() * 1000.0;

                let t0 = Instant::now();
                let mut fresh = PortableCameraBlur::new().expect("fresh init");
                let before_img = fresh
                    .process(&frame_b, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("fresh heavy b");
                let before_ms = t0.elapsed().as_secs_f64() * 1000.0;

                assert_eq!(before_img.as_bytes(0), after_img.as_bytes(0));
                (before_ms, after_ms)
            };
            off_to_on_before.push(before_o2o);
            off_to_on_after.push(after_o2o);

            // Steady-state per-frame Heavy blur (20 frames)
            let t2 = Instant::now();
            for _ in 0..20 {
                let out = reused
                    .process(&frame_b, dims, cap_camera_effects::BlurMode::Heavy)
                    .expect("steady heavy");
                std::hint::black_box(out);
            }
            steady_frame_ms.push(t2.elapsed().as_secs_f64() * 1000.0 / 20.0);
        }

        let (l2h_b_med, l2h_b_min, l2h_b_max) = stats(&light_to_heavy_before);
        let (l2h_a_med, l2h_a_min, l2h_a_max) = stats(&light_to_heavy_after);
        let (o2o_b_med, o2o_b_min, o2o_b_max) = stats(&off_to_on_before);
        let (o2o_a_med, o2o_a_min, o2o_a_max) = stats(&off_to_on_after);
        let (sf_med, sf_min, sf_max) = stats(&steady_frame_ms);

        let backend = std::env::var("CAP_CAMERA_SEGMENTATION").unwrap_or_else(|_| "vision".into());
        eprintln!("=== BENCH [{backend}] 640x360 ({ROUNDS} interleaved rounds) ===");
        eprintln!(
            "Light->Heavy BEFORE (rebuild+process): median={l2h_b_med:.2}ms (min={l2h_b_min:.2}ms, max={l2h_b_max:.2}ms)"
        );
        eprintln!(
            "Light->Heavy AFTER  (reuse process):   median={l2h_a_med:.2}ms (min={l2h_a_min:.2}ms, max={l2h_a_max:.2}ms) | speedup={:.1}x",
            l2h_b_med / l2h_a_med
        );
        eprintln!(
            "Off->On(TTL) BEFORE (rebuild+process): median={o2o_b_med:.2}ms (min={o2o_b_min:.2}ms, max={o2o_b_max:.2}ms)"
        );
        eprintln!(
            "Off->On(TTL) AFTER  (reset+process):   median={o2o_a_med:.2}ms (min={o2o_a_min:.2}ms, max={o2o_a_max:.2}ms) | speedup={:.1}x",
            o2o_b_med / o2o_a_med
        );
        eprintln!(
            "Steady Heavy per-frame:                median={sf_med:.2}ms (min={sf_min:.2}ms, max={sf_max:.2}ms) ({:.1} fps)",
            1000.0 / sf_med
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn portable_blur_processes_real_webcam_frames_when_requested() {
        if std::env::var_os("CAP_GPUI_TEST_REAL_CAMERA").is_none() {
            return;
        }

        use cap_recording::feeds::camera::{
            AddSender, CameraFeed, DeviceOrModelID, RemoveInput, SetInput,
        };
        use kameo::Actor as _;

        let camera = cap_camera::list_cameras().next().expect("connected webcam");
        let camera_name = camera.display_name().to_string();
        let camera_id = DeviceOrModelID::from_info(&camera);
        let mut processor = PortableCameraBlur::new().expect("portable camera blur initialized");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_time()
            .build()
            .expect("camera runtime");

        runtime.block_on(async {
            let actor = CameraFeed::spawn(CameraFeed::default());
            let (sender, receiver) = flume::bounded(4);
            actor.ask(AddSender(sender)).await.expect("camera sender");
            let ready = actor
                .ask(SetInput {
                    id: camera_id,
                    settings: None,
                })
                .await
                .expect("camera selected");
            ready.await.expect("camera initialized");

            let mut scaler = None;
            let mut frames = 0;
            let started = std::time::Instant::now();
            while frames < 12 {
                let frame = tokio::time::timeout(Duration::from_secs(8), receiver.recv_async())
                    .await
                    .expect("camera frame arrived")
                    .expect("camera frame available");
                let (preview, dimensions) = crate::feeds::camera_preview_image(
                    &frame.inner,
                    &mut scaler,
                    true,
                    Some(MAX_DIMS),
                )
                .expect("camera preview converted");
                assert!(dimensions.0 <= MAX_DIMS.0 as usize);
                assert!(dimensions.1 <= MAX_DIMS.1 as usize);
                let blurred = processor
                    .process(&preview, dimensions, cap_camera_effects::BlurMode::Heavy)
                    .expect("real camera frame blurred");
                assert_eq!(blurred.as_bytes(0).unwrap().len(), dimensions.0 * dimensions.1 * 4);
                frames += 1;
            }

            eprintln!(
                "portable heavy-blur real webcam: camera={camera_name}, frames={frames}, rate={:.1}/s, dimensions={:?}",
                frames as f64 / started.elapsed().as_secs_f64(),
                processor.dimensions
            );
            actor.ask(RemoveInput).await.expect("camera released");
        });
    }
}
