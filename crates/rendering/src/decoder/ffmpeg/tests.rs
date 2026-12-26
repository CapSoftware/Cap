use super::*;
use crate::yuv_converter::{YuvConversionError, YuvConverterPipelines, YuvToRgbaConverter};

#[test]
fn odd_yuv_frames_preserve_every_chroma_row() {
    for format in [format::Pixel::YUV420P, format::Pixel::NV12] {
        for (width, height) in [(1, 1), (3, 4), (4, 3), (17, 9), (18, 10)] {
            let mut source = frame::Video::new(format, width, height);
            for plane in 0..source.planes() {
                for (index, byte) in source.data_mut(plane).iter_mut().enumerate() {
                    *byte = (index * 37 + plane * 59) as u8;
                }
            }
            let expected: Vec<_> = (0..source.planes())
                .map(|plane| source.data(plane).to_vec())
                .collect();
            let expected_bytes: usize = expected.iter().map(Vec::len).sum();
            let mut cached = CachedFrame::Raw {
                frame: source,
                number: 7,
                presentation_secs: 0.0,
            };
            let raw_bytes = cached.estimated_bytes();
            let output = cached.produce(&mut FrameConverter::new());
            assert_eq!(output.number, 7);
            let decoded = output.frame;
            assert_eq!(decoded.byte_len(), expected_bytes);
            assert_eq!(raw_bytes, expected_bytes);
            assert_eq!(cached.estimated_bytes(), expected_bytes);
            assert!(
                decoded.data().is_empty(),
                "{format:?} {width}x{height} should borrow its planes"
            );
            assert_eq!(decoded.y_plane().unwrap(), expected[0]);
            for (plane, data) in match format {
                format::Pixel::YUV420P => vec![
                    (1, decoded.u_plane().unwrap()),
                    (2, decoded.v_plane().unwrap()),
                ],
                _ => vec![(1, decoded.uv_plane().unwrap())],
            } {
                assert_eq!(
                    data, expected[plane],
                    "{format:?} {width}x{height}, plane {plane}"
                );
            }
        }
    }
}

fn read_pixels(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let stride = (width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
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
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (sender, receiver) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap();
        });
    device.poll(wgpu::PollType::Wait).unwrap();
    receiver.recv().unwrap().unwrap();
    let pixels = buffer
        .slice(..)
        .get_mapped_range()
        .chunks(stride as usize)
        .flat_map(|row| row[..width as usize * 4].iter().copied())
        .collect();
    buffer.unmap();
    pixels
}

fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = crate::create_wgpu_instance_sync();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn render_rgba(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    converter: &mut YuvToRgbaConverter,
    frame: &DecodedFrame,
) -> Vec<u8> {
    let width = frame.width();
    let height = frame.height();
    match frame.format() {
        PixelFormat::Nv12 => converter
            .convert_nv12(
                device,
                queue,
                frame.y_plane().unwrap(),
                frame.uv_plane().unwrap(),
                width,
                height,
                frame.y_stride(),
                frame.uv_stride(),
            )
            .unwrap(),
        PixelFormat::Yuv420p => converter
            .convert_yuv420p(
                device,
                queue,
                frame.y_plane().unwrap(),
                frame.u_plane().unwrap(),
                frame.v_plane().unwrap(),
                width,
                height,
                frame.y_stride(),
                frame.uv_stride(),
            )
            .unwrap(),
        PixelFormat::Rgba => panic!("the test only builds YUV frames"),
    };
    read_pixels(
        device,
        queue,
        converter.output_texture().unwrap(),
        width,
        height,
    )
}

#[test]
fn borrowed_planes_render_the_same_rgba_as_the_copy_path() {
    let Some((device, queue)) = gpu() else {
        eprintln!("no GPU adapter available, skipping borrowed-plane pixel parity");
        return;
    };

    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../video-decode/tests/fixtures/h264-no-reordering.mp4");
    let mut decoder = cap_video_decode::FFmpegDecoder::new(fixture, None).unwrap();
    let mut sources: Vec<frame::Video> = decoder.frames().take(4).map(Result::unwrap).collect();

    for (width, height) in [(1u32, 1u32), (3, 4), (17, 9)] {
        for format in [format::Pixel::YUV420P, format::Pixel::NV12] {
            let mut frame = frame::Video::new(format, width, height);
            for plane in 0..frame.planes() {
                for (index, byte) in frame.data_mut(plane).iter_mut().enumerate() {
                    *byte = (index * 37 + plane * 59) as u8;
                }
            }
            sources.push(frame);
        }
    }

    let mut rgba_converter = YuvToRgbaConverter::new(&device);
    for source in sources {
        let width = source.width();
        let height = source.height();
        let (format, y_stride, uv_stride) = match source.format() {
            format::Pixel::YUV420P => (
                PixelFormat::Yuv420p,
                source.stride(0) as u32,
                source.stride(1) as u32,
            ),
            format::Pixel::NV12 => (
                PixelFormat::Nv12,
                source.stride(0) as u32,
                source.stride(1) as u32,
            ),
            other => panic!("unexpected decoded format {other:?}"),
        };

        let mut plane_converter = FrameConverter::new();
        let (copied, _, _, _) = extract_yuv_planes(&source, plane_converter.plane_pool()).unwrap();
        let copied = match format {
            PixelFormat::Nv12 => DecodedFrame::new_nv12_with_arc(
                Arc::new(copied),
                width,
                height,
                y_stride,
                uv_stride,
            ),
            PixelFormat::Yuv420p => DecodedFrame::new_yuv420p_with_arc(
                Arc::new(copied),
                width,
                height,
                y_stride,
                uv_stride,
            ),
            PixelFormat::Rgba => unreachable!(),
        };

        let borrowed = CachedFrame::Raw {
            frame: source,
            number: 0,
            presentation_secs: 0.0,
        }
        .produce(&mut plane_converter);
        assert!(
            borrowed.frame.data().is_empty(),
            "{format:?} {width}x{height} should borrow"
        );

        let expected = render_rgba(&device, &queue, &mut rgba_converter, &copied);
        let actual = render_rgba(&device, &queue, &mut rgba_converter, &borrowed.frame);
        assert_eq!(actual, expected, "{format:?} {width}x{height}");
    }
}

#[test]
fn odd_yuv_gpu_conversion_matches_even_frame_edges() {
    let instance = crate::create_wgpu_instance_sync();
    let Ok(adapter) =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
    else {
        eprintln!("no GPU adapter available, skipping YUV edge regression");
        return;
    };
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let pipelines = Arc::new(YuvConverterPipelines::new(&device));

    for planar in [true, false] {
        for (width, height) in [(1_u32, 1_u32), (3, 4), (4, 3), (17, 9), (18, 10)] {
            let even_width = width.div_ceil(2) * 2;
            let even_height = height.div_ceil(2) * 2;
            let y_stride = even_width + 8;
            let uv_stride = even_width / 2 + 8;
            let y = vec![128; (y_stride * even_height) as usize];
            let u: Vec<_> = (0..uv_stride * even_height / 2)
                .map(|index| (index * 37 + 64) as u8)
                .collect();
            let v: Vec<_> = (0..uv_stride * even_height / 2)
                .map(|index| (index * 59 + 192) as u8)
                .collect();
            let uv: Vec<_> = u.iter().zip(&v).flat_map(|(&u, &v)| [u, v]).collect();
            let mut expected = Vec::new();

            for (w, h, batched) in [
                (even_width, even_height, false),
                (width, height, false),
                (width, height, true),
            ] {
                let mut converter =
                    YuvToRgbaConverter::new_with_shared_pipelines(&device, Arc::clone(&pipelines));
                let mut encoder = device.create_command_encoder(&Default::default());
                match (planar, batched) {
                    (true, false) => converter
                        .convert_yuv420p(&device, &queue, &y, &u, &v, w, h, y_stride, uv_stride),
                    (true, true) => converter.convert_yuv420p_to_encoder(
                        &device,
                        &queue,
                        &mut encoder,
                        &y,
                        &u,
                        &v,
                        w,
                        h,
                        y_stride,
                        uv_stride,
                    ),
                    (false, false) => converter.convert_nv12(
                        &device,
                        &queue,
                        &y,
                        &uv,
                        w,
                        h,
                        y_stride,
                        uv_stride * 2,
                    ),
                    (false, true) => converter.convert_nv12_to_encoder(
                        &device,
                        &queue,
                        &mut encoder,
                        &y,
                        &uv,
                        w,
                        h,
                        y_stride,
                        uv_stride * 2,
                    ),
                }
                .unwrap();
                queue.submit([encoder.finish()]);
                let actual = read_pixels(
                    &device,
                    &queue,
                    converter.output_texture().unwrap(),
                    width,
                    height,
                );
                if expected.is_empty() {
                    expected = actual;
                } else {
                    assert_eq!(
                        actual, expected,
                        "{width}x{height}, planar={planar}, batched={batched}"
                    );
                }
            }
        }
    }

    for batched in [false, true] {
        for uv_stride in [3, 4] {
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut converter =
                YuvToRgbaConverter::new_with_shared_pipelines(&device, Arc::clone(&pipelines));
            let result = if batched {
                converter.convert_nv12_to_encoder(
                    &device,
                    &queue,
                    &mut encoder,
                    &[128; 9],
                    &[128; 4],
                    3,
                    3,
                    3,
                    uv_stride,
                )
            } else {
                converter.convert_nv12(&device, &queue, &[128; 9], &[128; 4], 3, 3, 3, uv_stride)
            };
            if uv_stride == 3 {
                assert!(matches!(
                    result,
                    Err(YuvConversionError::PlaneStrideTooSmall {
                        plane: "UV",
                        expected: 4,
                        actual: 3,
                    })
                ));
            } else {
                assert!(matches!(
                    result,
                    Err(YuvConversionError::PlaneSizeMismatch {
                        plane: "UV",
                        expected: 8,
                        actual: 4,
                    })
                ));
            }
        }
    }
}

#[test]
#[ignore = "performance probe: compares the 4K NV12 plane copy against borrowing"]
fn nv12_4k_plane_copy_benchmark() {
    const WIDTH: u32 = 3840;
    const HEIGHT: u32 = 2160;
    const ITERS: u32 = 60;

    let mut source = frame::Video::new(format::Pixel::NV12, WIDTH, HEIGHT);
    for plane in 0..source.planes() {
        for (index, byte) in source.data_mut(plane).iter_mut().enumerate() {
            *byte = (index * 37 + plane * 59) as u8;
        }
    }

    let y_stride = source.stride(0) as u32;
    let uv_stride = source.stride(1) as u32;
    let bytes = yuv_plane_bytes(PixelFormat::Nv12, y_stride, uv_stride, HEIGHT)
        .saturating_mul(ITERS as usize);

    let copy_start = std::time::Instant::now();
    let pool = PlanePool::new();
    for _ in 0..ITERS {
        let copied = extract_yuv_planes(&source, &pool).unwrap();
        std::hint::black_box(copied.0.len());
        pool.recycle(copied.0);
    }
    let copy = copy_start.elapsed();

    let borrow_start = std::time::Instant::now();
    for _ in 0..ITERS {
        let y = source
            .data(0)
            .get(..(y_stride as usize * HEIGHT as usize))
            .unwrap();
        let uv = source
            .data(1)
            .get(..(uv_stride as usize * HEIGHT.div_ceil(2) as usize))
            .unwrap();
        std::hint::black_box(y.len() + uv.len());
    }
    let borrow = borrow_start.elapsed();

    let mib = bytes as f64 / (1024.0 * 1024.0);
    println!(
        "4K NV12 plane copy: {:.2} ms/frame, {:.1} MiB/s; borrowed: {:.3} ms/frame, {:.1} MiB/s",
        copy.as_secs_f64() * 1000.0 / ITERS as f64,
        mib / copy.as_secs_f64(),
        borrow.as_secs_f64() * 1000.0 / ITERS as f64,
        mib / borrow.as_secs_f64(),
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_decodes_on_vaapi_only_when_asked() {
    use ffmpeg::sys::AVHWDeviceType::{AV_HWDEVICE_TYPE_CUDA, AV_HWDEVICE_TYPE_VAAPI};

    // Software stays the default, with or without an Intel or AMD GPU.
    assert_eq!(linux_hw_device_type(None, true), None);
    assert_eq!(linux_hw_device_type(None, false), None);
    assert_eq!(linux_hw_device_type(Some(""), true), None);
    assert_eq!(
        linux_hw_device_type(Some("vaapi"), true),
        Some(AV_HWDEVICE_TYPE_VAAPI)
    );
    assert_eq!(linux_hw_device_type(Some("vaapi"), false), None);
    // Render farm workers opt in to NVDEC.
    assert_eq!(
        linux_hw_device_type(Some("cuda"), true),
        Some(AV_HWDEVICE_TYPE_CUDA)
    );
    assert_eq!(
        linux_hw_device_type(Some("cuda"), false),
        Some(AV_HWDEVICE_TYPE_CUDA)
    );
}

#[cfg(target_os = "linux")]
fn scripted_worker_with_device(
    device: ffmpeg::sys::AVHWDeviceType,
) -> (cap_video_decode::scripted::Registration, DecoderInitResult) {
    use cap_video_decode::scripted::{Script, ScriptFrame, register};

    let registration = register(Script {
        time_base: (1, 30),
        frames: (0..60)
            .map(|pts| ScriptFrame {
                pts,
                keyframe: pts % 30 == 0,
            })
            .collect(),
        last_duration: 1,
    });
    registration.fall_back_to_software_after_the_first_hardware_frame();
    let path = registration.path().to_path_buf();
    TEST_HW_INPUTS.lock().unwrap().push((path.clone(), device));

    let (sender, receiver) = mpsc::channel();
    let (ready_tx, ready_rx) = oneshot::channel();
    let join =
        FfmpegDecoder::spawn_ordinary_test_worker(path.clone(), 30, receiver, ready_tx, true);
    let init = ready_rx.blocking_recv().unwrap().unwrap();
    TEST_HW_INPUTS
        .lock()
        .unwrap()
        .retain(|(input, _)| input != &path);
    drop(sender);
    join.join().unwrap();
    (registration, init)
}

/// VA-API whose driver cannot decode the stream hands back software frames
/// after the first one. The worker reopens the input in software, with the
/// usual frame threads, instead of decoding on the hardware decoder.
#[cfg(target_os = "linux")]
#[test]
fn linux_vaapi_that_falls_back_after_the_first_frame_reopens_in_software() {
    let (registration, init) =
        scripted_worker_with_device(ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI);
    assert_eq!(init.decoder_type, DecoderType::FFmpegSoftware);
    // The hardware reader decoded sample 0; the software reader then opened
    // the input from the start and decoded it again.
    assert_eq!(registration.take_vended(), vec![0, 0]);
}

/// The NVDEC path keeps its behaviour: no reopen after a fallback.
#[cfg(target_os = "linux")]
#[test]
fn linux_cuda_that_falls_back_after_the_first_frame_is_not_reopened() {
    let (registration, init) =
        scripted_worker_with_device(ffmpeg::sys::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA);
    assert_eq!(init.decoder_type, DecoderType::FFmpegSoftware);
    assert_eq!(registration.take_vended(), vec![0]);
}

mod clip_readahead_tests {
    use super::*;
    use crate::decoder::{
        AsyncVideoDecoderHandle, DecoderStatus, ExportDecodeError, FrameRequest,
        ManagedVideoControl, ManagedVideoError, ManagedVideoInput,
        ffmpeg::presentation::DEFAULT_CLIP_READAHEAD_FRAMES,
    };
    use cap_enc_ffmpeg::segmented_stream::{SegmentedVideoEncoder, SegmentedVideoEncoderConfig};
    use cap_video_decode::scripted::{Script, ScriptFrame, register};
    use std::time::Duration;

    fn frame_plane_bytes(frame: &DecodedFrame) -> Vec<u8> {
        let mut pixels = Vec::new();
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        let mut append_rows = |plane: &[u8], stride: usize, row_bytes: usize, rows: usize| {
            for row in plane.chunks(stride).take(rows) {
                pixels.extend_from_slice(&row[..row_bytes]);
            }
        };
        match frame.format() {
            PixelFormat::Rgba => append_rows(frame.data(), width * 4, width * 4, height),
            PixelFormat::Nv12 => {
                append_rows(
                    frame.y_plane().unwrap(),
                    frame.y_stride() as usize,
                    width,
                    height,
                );
                append_rows(
                    frame.uv_plane().unwrap(),
                    frame.uv_stride() as usize,
                    width,
                    height.div_ceil(2),
                );
            }
            PixelFormat::Yuv420p => {
                append_rows(
                    frame.y_plane().unwrap(),
                    frame.y_stride() as usize,
                    width,
                    height,
                );
                append_rows(
                    frame.u_plane().unwrap(),
                    frame.uv_stride() as usize,
                    width.div_ceil(2),
                    height.div_ceil(2),
                );
                append_rows(
                    frame.v_plane().unwrap(),
                    frame.uv_stride() as usize,
                    width.div_ceil(2),
                    height.div_ceil(2),
                );
            }
        }
        pixels
    }

    fn assert_frames_bit_exact(actual: &DecodedFrame, expected: &DecodedFrame, context: &str) {
        assert_eq!(actual.width(), expected.width(), "{context}: width");
        assert_eq!(actual.height(), expected.height(), "{context}: height");
        assert_eq!(actual.format(), expected.format(), "{context}: format");
        assert_eq!(actual.matrix(), expected.matrix(), "{context}: matrix");
        assert_eq!(
            actual.presentation_secs().map(f64::to_bits),
            expected.presentation_secs().map(f64::to_bits),
            "{context}: presentation_secs ({:?} vs {:?})",
            actual.presentation_secs(),
            expected.presentation_secs()
        );
        assert_eq!(
            frame_plane_bytes(actual),
            frame_plane_bytes(expected),
            "{context}: pixel bytes differ"
        );
    }

    async fn spawn_handle(
        path: PathBuf,
        fps: u32,
        use_hw: bool,
        config: ClipReadaheadConfig,
    ) -> (
        AsyncVideoDecoderHandle,
        DecoderStatus,
        std::thread::JoinHandle<()>,
    ) {
        let (sender, receiver) = mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let join = FfmpegDecoder::spawn_ordinary_test_worker_with_clip_readahead(
            path, fps, receiver, ready_tx, use_hw, config,
        );
        let init = tokio::time::timeout(Duration::from_secs(30), ready_rx)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let status = DecoderStatus {
            decoder_type: init.decoder_type,
            video_width: init.width,
            video_height: init.height,
            fallback_reason: None,
        };
        let handle =
            AsyncVideoDecoderHandle::for_test(sender, init.width, init.height).with_test_fps(fps);
        (handle, status, join)
    }

    fn encode_segmented_h264(
        directory: &std::path::Path,
        fps: u32,
        frame_count: u64,
    ) -> Vec<PathBuf> {
        ffmpeg::init().unwrap();
        let mut encoder = SegmentedVideoEncoder::init(
            directory.to_path_buf(),
            cap_media_info::VideoInfo {
                pixel_format: cap_media_info::Pixel::NV12,
                width: 160,
                height: 120,
                time_base: ffmpeg::Rational(1, 1_000_000),
                frame_rate: ffmpeg::Rational(fps as i32, 1),
            },
            SegmentedVideoEncoderConfig {
                segment_duration: Duration::from_secs(1),
                ..Default::default()
            },
        )
        .unwrap();
        for index in 0..frame_count {
            let mut frame = frame::Video::new(format::Pixel::NV12, 160, 120);
            let luma = 24 + ((index * 7) % 200) as u8;
            let stripe = ((index * 3) % 120) as usize;
            let y_stride = frame.stride(0);
            for (row_idx, row) in frame.data_mut(0).chunks_mut(y_stride).take(120).enumerate() {
                row[..160].fill(if row_idx == stripe { 235 } else { luma });
            }
            frame.data_mut(1).fill(64 + ((index * 11) % 128) as u8);
            encoder
                .queue_frame(
                    frame,
                    Duration::from_micros(index * 1_000_000 / u64::from(fps)),
                )
                .unwrap();
        }
        encoder.finish().unwrap();
        let mut paths: Vec<PathBuf> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| PathBuf::from(entry.unwrap().file_name()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "m4s"))
            .collect();
        paths.sort();
        paths.insert(0, PathBuf::from("init.mp4"));
        paths
    }

    fn disabled_config() -> ClipReadaheadConfig {
        ClipReadaheadConfig {
            max_frames: 0,
            ..ClipReadaheadConfig::default()
        }
    }

    #[tokio::test]
    async fn clip_readahead_bit_exact_sequential_30fps_to_60fps_and_60fps_to_60fps() {
        let dir = tempfile::tempdir().unwrap();
        let src_30 = dir.path().join("src30");
        let src_60 = dir.path().join("src60");
        encode_segmented_h264(&src_30, 30, 45);
        encode_segmented_h264(&src_60, 60, 90);

        let fixture_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../video-decode/tests/fixtures");
        let bframe_fixture = fixture_dir.join("h264-varying-composition-offset.mp4");
        let tick_reorder_fixture = fixture_dir.join("h264-one-tick-backward-pts.mp4");

        let hw_modes: &[bool] = if cfg!(target_os = "macos") {
            &[false, true]
        } else {
            &[false]
        };

        struct SequentialCase {
            label: &'static str,
            path: PathBuf,
            fps: u32,
            requests: Vec<(f32, f64)>,
        }

        for &use_hw in hw_modes {
            let cases = vec![
                SequentialCase {
                    label: "30fps_to_60fps",
                    path: src_30.clone(),
                    fps: 30,
                    requests: (0..90u32).map(|i| (i as f32 / 60.0, 1.5)).collect(),
                },
                SequentialCase {
                    label: "60fps_to_60fps",
                    path: src_60.clone(),
                    fps: 60,
                    requests: (0..90u32).map(|i| (i as f32 / 60.0, 1.5)).collect(),
                },
                SequentialCase {
                    label: "60fps_to_30fps",
                    path: src_60.clone(),
                    fps: 60,
                    requests: (0..45u32).map(|i| (i as f32 / 30.0, 1.5)).collect(),
                },
                SequentialCase {
                    label: "bframe_varying_composition_offset",
                    path: bframe_fixture.clone(),
                    fps: 30,
                    requests: (0..40u32).map(|i| (i as f32 / 60.0, 2.0)).collect(),
                },
                SequentialCase {
                    label: "tick_reorder_bframes",
                    path: tick_reorder_fixture.clone(),
                    fps: 30,
                    requests: (0..68u32).map(|i| (i as f32 / 60.0, 10.0)).collect(),
                },
            ];

            for SequentialCase {
                label,
                path,
                fps,
                requests,
            } in cases
            {
                let (baseline, _, base_join) =
                    spawn_handle(path.clone(), fps, use_hw, disabled_config()).await;
                let (prefetched, _, pf_join) =
                    spawn_handle(path, fps, use_hw, ClipReadaheadConfig::default()).await;

                for (index, &(time, end)) in requests.iter().enumerate() {
                    let expected = baseline
                        .get_frame_for_clip(time, index == 0, end)
                        .await
                        .unwrap()
                        .unwrap();
                    let actual = prefetched
                        .get_frame_for_clip(time, index == 0, end)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_frames_bit_exact(
                        &actual,
                        &expected,
                        &format!("{label} hw={use_hw} req={index} t={time}"),
                    );
                }

                drop(baseline);
                drop(prefetched);
                base_join.join().unwrap();
                pf_join.join().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn clip_readahead_bit_exact_multi_clip_jumps_backward_seeks_and_clip_end_changes() {
        let script = Script {
            time_base: (1, 30_000),
            frames: (0..120)
                .map(|index| ScriptFrame {
                    pts: match index {
                        14 => 14_760,
                        15 => 15_180,
                        40..=44 => 40_000 + (index - 40) * 1_100,
                        _ => index * 1_000,
                    },
                    keyframe: index % 30 == 0,
                })
                .collect(),
            last_duration: 1_000,
        };
        let registration = register(script);
        let path = registration.path().to_path_buf();

        let (baseline, _, base_join) =
            spawn_handle(path.clone(), 30, false, disabled_config()).await;
        let (prefetched, _, pf_join) =
            spawn_handle(path, 30, false, ClipReadaheadConfig::default()).await;

        enum Step {
            Clip(f32, bool, f64),
            Playback(f32),
        }

        let mut steps = Vec::new();
        for i in 0..24u32 {
            steps.push(Step::Clip(i as f32 / 60.0, i == 0, 0.592));
        }
        steps.push(Step::Clip(0.506, false, 0.506));
        steps.push(Step::Clip(0.506, false, 0.592));
        steps.push(Step::Clip(0.492, false, 0.592));
        for i in 0..20u32 {
            steps.push(Step::Clip(2.5 + i as f32 / 60.0, i == 0, 3.2));
        }
        for i in 0..16u32 {
            let end = if i < 8 { 1.4 } else { 2.4 };
            steps.push(Step::Clip(1.0 + i as f32 / 30.0, i == 0, end));
        }
        steps.push(Step::Playback(0.0));
        steps.push(Step::Playback(0.5));
        for i in 0..12u32 {
            steps.push(Step::Clip(0.2 + i as f32 / 30.0, i == 0, 0.8));
        }

        for (step_idx, step) in steps.iter().enumerate() {
            match *step {
                Step::Clip(time, initial, end) => {
                    let expected = baseline
                        .get_frame_for_clip(time, initial, end)
                        .await
                        .unwrap()
                        .unwrap();
                    let actual = prefetched
                        .get_frame_for_clip(time, initial, end)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_frames_bit_exact(
                        &actual,
                        &expected,
                        &format!("step {step_idx} clip t={time} end={end}"),
                    );
                }
                Step::Playback(time) => {
                    let expected = baseline.get_frame(time).await.unwrap();
                    let actual = prefetched.get_frame(time).await.unwrap();
                    assert_frames_bit_exact(
                        &actual,
                        &expected,
                        &format!("step {step_idx} playback t={time}"),
                    );
                }
            }
        }

        drop(baseline);
        drop(prefetched);
        base_join.join().unwrap();
        pf_join.join().unwrap();
    }

    #[tokio::test]
    async fn clip_readahead_respects_clip_end_and_trailing_eof_boundaries() {
        let script = Script {
            time_base: (1, 30),
            frames: (0..90)
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts % 30 == 0,
                })
                .collect(),
            last_duration: 1,
        };
        let registration = register(script.clone());
        let baseline_reg = register(script);

        let (prefetched, _, pf_join) = spawn_handle(
            registration.path().to_path_buf(),
            30,
            false,
            ClipReadaheadConfig::default(),
        )
        .await;
        let (baseline, _, base_join) = spawn_handle(
            baseline_reg.path().to_path_buf(),
            30,
            false,
            disabled_config(),
        )
        .await;

        let clip_end = 1.0;
        for i in 0..30u32 {
            let time = i as f32 / 30.0;
            let expected = baseline
                .get_frame_for_clip(time, i == 0, clip_end)
                .await
                .unwrap()
                .unwrap();
            let actual = prefetched
                .get_frame_for_clip(time, i == 0, clip_end)
                .await
                .unwrap()
                .unwrap();
            assert_frames_bit_exact(&actual, &expected, &format!("clip_end req={i}"));
        }
        let expected_tail = baseline
            .get_frame_for_clip(0.999, false, clip_end)
            .await
            .unwrap()
            .unwrap();
        let actual_tail = prefetched
            .get_frame_for_clip(0.999, false, clip_end)
            .await
            .unwrap()
            .unwrap();
        assert_frames_bit_exact(&actual_tail, &expected_tail, "clip_end boundary 0.999");

        // Sample 30 sits at pts=1.0 (the first boundary sample >= clip_end);
        // read-ahead stops there so later samples are never decoded.
        let vended = registration.take_vended();
        let max_vended = vended.iter().copied().max().unwrap_or(0);
        assert!(
            max_vended <= 30,
            "readahead must not decode past clip_end boundary sample 30, saw max {max_vended}: {vended:?}"
        );

        for (idx, time) in [2.80, 2.867, 2.933, 2.967, 3.0, 3.25, 4.0]
            .into_iter()
            .enumerate()
        {
            let expected = baseline
                .get_frame_for_clip(time, idx == 0, 5.0)
                .await
                .unwrap()
                .unwrap();
            let actual = prefetched
                .get_frame_for_clip(time, idx == 0, 5.0)
                .await
                .unwrap()
                .unwrap();
            assert_frames_bit_exact(&actual, &expected, &format!("eof t={time}"));
        }

        drop(baseline);
        drop(prefetched);
        base_join.join().unwrap();
        pf_join.join().unwrap();
    }

    #[tokio::test]
    async fn clip_readahead_handles_decode_errors_identically() {
        let make_script = || Script {
            time_base: (1, 30),
            frames: (0..180)
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts % 61 == 0,
                })
                .collect(),
            last_duration: 1,
        };

        let base_reg = register(make_script());
        base_reg.fail_ffmpeg_decode_from(158);
        let pf_reg = register(make_script());
        pf_reg.fail_ffmpeg_decode_from(158);

        let (baseline, _, base_join) =
            spawn_handle(base_reg.path().to_path_buf(), 30, false, disabled_config()).await;
        let (prefetched, _, pf_join) = spawn_handle(
            pf_reg.path().to_path_buf(),
            30,
            false,
            ClipReadaheadConfig::default(),
        )
        .await;

        for sample in 148..166u32 {
            let time = sample as f32 / 30.0;
            let expected = baseline.get_frame_for_clip(time, sample == 148, 6.0).await;
            let actual = prefetched
                .get_frame_for_clip(time, sample == 148, 6.0)
                .await;
            if sample < 158 {
                assert_frames_bit_exact(
                    &actual.unwrap().unwrap(),
                    &expected.unwrap().unwrap(),
                    &format!("pre-error sample {sample}"),
                );
            } else {
                assert!(matches!(expected, Err(ExportDecodeError::Failed)));
                assert!(matches!(actual, Err(ExportDecodeError::Failed)));
            }
        }

        drop(baseline);
        drop(prefetched);
        base_join.join().unwrap();
        pf_join.join().unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    async fn clip_readahead_handles_hardware_fallback_and_midstream_hw_error_identically() {
        let make_script = || Script {
            time_base: (1, 30),
            frames: (0..180)
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts % 61 == 0,
                })
                .collect(),
            last_duration: 1,
        };

        for fail_from in [0usize, 158usize] {
            let base_reg = register(make_script());
            base_reg.fail_ffmpeg_hardware_decode_from(fail_from);
            let pf_reg = register(make_script());
            pf_reg.fail_ffmpeg_hardware_decode_from(fail_from);

            let (baseline, base_status, base_join) =
                spawn_handle(base_reg.path().to_path_buf(), 30, true, disabled_config()).await;
            let (prefetched, pf_status, pf_join) = spawn_handle(
                pf_reg.path().to_path_buf(),
                30,
                true,
                ClipReadaheadConfig::default(),
            )
            .await;
            assert_eq!(pf_status.decoder_type, base_status.decoder_type);
            if fail_from == 0 {
                assert_eq!(pf_status.decoder_type, DecoderType::FFmpegSoftware);
            } else {
                assert_eq!(pf_status.decoder_type, DecoderType::FFmpegHardware);
            }

            let start = if fail_from == 0 { 0 } else { 150 };
            for sample in start..170u32 {
                let time = sample as f32 / 30.0;
                let expected = baseline
                    .get_frame_for_clip(time, sample == start, 6.0)
                    .await
                    .unwrap()
                    .unwrap();
                let actual = prefetched
                    .get_frame_for_clip(time, sample == start, 6.0)
                    .await
                    .unwrap()
                    .unwrap();
                assert_frames_bit_exact(
                    &actual,
                    &expected,
                    &format!("hw fail_from={fail_from} sample={sample}"),
                );
            }

            drop(baseline);
            drop(prefetched);
            base_join.join().unwrap();
            pf_join.join().unwrap();
        }
    }

    #[test]
    fn clip_samples_readahead_enforces_frame_and_byte_budgets_and_idle_eviction() {
        let registration = register(Script {
            time_base: (1, 30),
            frames: (0..40)
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts % 10 == 0,
                })
                .collect(),
            last_duration: 1,
        });
        let path = registration.path().to_path_buf();
        let input = DecoderInput::Ordinary(path.clone());
        let mut decoder = cap_video_decode::FFmpegDecoder::new(path.clone(), None).unwrap();
        let mut ref_decoder = cap_video_decode::FFmpegDecoder::new(path, None).unwrap();
        let time_base = decoder.decoder().time_base();
        let mut converter = FrameConverter::new();
        let mut ref_converter = FrameConverter::new();

        let mut ref_clips = ClipSamples::with_config(disabled_config());
        let first_ref = ref_clips
            .read(
                "ref",
                &input,
                &mut ref_decoder,
                &mut ref_converter,
                None,
                ClipRequest {
                    time: 0.0,
                    end: 2.0,
                    fps: 30,
                    time_base,
                },
            )
            .unwrap();
        let one_frame_bytes = first_ref.byte_len();
        assert!(one_frame_bytes > 0);

        let config = ClipReadaheadConfig {
            max_frames: 6,
            max_bytes: one_frame_bytes * 3,
            idle_timeout: Duration::from_secs(2),
        };
        let mut clips = ClipSamples::with_config(config);
        assert!(!clips.can_readahead(), "no clip request served yet");

        let first = clips
            .read(
                "test",
                &input,
                &mut decoder,
                &mut converter,
                None,
                ClipRequest {
                    time: 0.0,
                    end: 2.0,
                    fps: 30,
                    time_base,
                },
            )
            .unwrap();
        assert_frames_bit_exact(&first, &first_ref, "frame 0");

        let mut steps = 0usize;
        while clips.can_readahead() {
            clips.readahead_one(&mut decoder, &mut converter, time_base, 30);
            steps += 1;
            assert!(steps <= 10, "readahead must terminate cleanly");
        }
        assert_eq!(clips.readahead_len(), 2);
        assert!(clips.total_bytes() <= one_frame_bytes * 3);

        clips.drop_readahead_on_idle();
        assert_eq!(clips.readahead_len(), 0);
        assert!(!clips.has_readahead());
        assert!(!clips.can_readahead());
        assert_eq!(clips.frames_len(), 1);

        let repeat = clips
            .read(
                "test",
                &input,
                &mut decoder,
                &mut converter,
                None,
                ClipRequest {
                    time: 0.0,
                    end: 2.0,
                    fps: 30,
                    time_base,
                },
            )
            .unwrap();
        assert_frames_bit_exact(&repeat, &first_ref, "repeat after idle");

        for frame_idx in 1..15u32 {
            let time = frame_idx as f32 / 30.0;
            let req = ClipRequest {
                time,
                end: 2.0,
                fps: 30,
                time_base,
            };
            let expected = ref_clips
                .read(
                    "ref",
                    &input,
                    &mut ref_decoder,
                    &mut ref_converter,
                    None,
                    req,
                )
                .unwrap();
            let actual = clips
                .read("test", &input, &mut decoder, &mut converter, None, req)
                .unwrap();
            assert_frames_bit_exact(&actual, &expected, &format!("post-idle frame {frame_idx}"));
            if clips.can_readahead() {
                clips.readahead_one(&mut decoder, &mut converter, time_base, 30);
            }
            assert!(clips.total_bytes() <= one_frame_bytes * 3);
        }

        let tiny_budget = ClipReadaheadConfig {
            max_frames: 6,
            max_bytes: one_frame_bytes,
            idle_timeout: Duration::from_secs(2),
        };
        let mut tiny_clips = ClipSamples::with_config(tiny_budget);
        let mut tiny_decoder =
            cap_video_decode::FFmpegDecoder::new(registration.path().to_path_buf(), None).unwrap();
        let _ = tiny_clips
            .read(
                "tiny",
                &input,
                &mut tiny_decoder,
                &mut converter,
                None,
                ClipRequest {
                    time: 0.0,
                    end: 2.0,
                    fps: 30,
                    time_base,
                },
            )
            .unwrap();
        assert!(!tiny_clips.can_readahead());
    }

    #[tokio::test]
    async fn managed_worker_exits_cleanly_on_cancel_while_clip_readahead_is_active() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("segments");
        let paths = encode_segmented_h264(&original, 30, 120);
        let source = cap_enc_ffmpeg::RelocatableSource::new(original).unwrap();
        let control = ManagedVideoControl::new();
        let (sender, receiver) = mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let join = FfmpegDecoder::spawn_managed(
            "managed-clip-readahead",
            ManagedVideoInput { source, paths },
            30,
            receiver,
            ready_tx,
            false,
            control.clone(),
        )
        .unwrap();
        let init = tokio::time::timeout(Duration::from_secs(10), ready_rx)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let handle = AsyncVideoDecoderHandle::for_test(sender.clone(), init.width, init.height)
            .with_test_fps(30);

        for i in 0..4u32 {
            let frame = handle
                .get_frame_for_clip(i as f32 / 30.0, i == 0, 4.0)
                .await
                .unwrap()
                .unwrap();
            assert_eq!((frame.width(), frame.height()), (init.width, init.height));
        }

        control.cancel();
        let (wake_tx, wake_rx) = oneshot::channel();
        drop(wake_rx);
        let _ = sender.send(VideoDecoderMessage::GetFrame(
            0.0,
            FrameRequest::new(0),
            wake_tx,
        ));

        tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || join.join().unwrap()),
        )
        .await
        .expect("managed worker must exit promptly on cancel during read-ahead")
        .unwrap();
        assert_eq!(control.terminal(), Some(ManagedVideoError::Cancelled));
    }

    #[tokio::test]
    async fn dropping_sender_stops_active_clip_readahead_promptly() {
        let registration = register(Script {
            time_base: (1, 30),
            frames: (0..240)
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts % 30 == 0,
                })
                .collect(),
            last_duration: 1,
        });
        registration.set_vend_delay(Duration::from_millis(5));
        let (handle, _, join) = spawn_handle(
            registration.path().to_path_buf(),
            30,
            false,
            ClipReadaheadConfig::default(),
        )
        .await;

        let frame = handle
            .get_frame_for_clip(0.0, true, 8.0)
            .await
            .unwrap()
            .unwrap();
        assert!(frame.presentation_secs().is_some());
        drop(handle);

        tokio::time::timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || join.join().unwrap()),
        )
        .await
        .expect("worker must exit promptly when sender is dropped during read-ahead")
        .unwrap();

        let max_vended = registration.take_vended().into_iter().max().unwrap_or(0);
        assert!(
            max_vended <= DEFAULT_CLIP_READAHEAD_FRAMES as u32 + 1,
            "worker decoded too far past drop: max_vended={max_vended}"
        );
    }

    fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    fn frame_digest(frame: &DecodedFrame) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        if let Some(secs) = frame.presentation_secs() {
            hash = fnv1a_update(hash, &secs.to_bits().to_le_bytes());
        }
        let width = frame.width() as usize;
        let height = frame.height() as usize;
        match frame.format() {
            PixelFormat::Rgba => {
                for row in frame.data().chunks(width * 4).take(height) {
                    hash = fnv1a_update(hash, &row[..width * 4]);
                }
            }
            PixelFormat::Nv12 => {
                for row in frame
                    .y_plane()
                    .unwrap()
                    .chunks(frame.y_stride() as usize)
                    .take(height)
                {
                    hash = fnv1a_update(hash, &row[..width]);
                }
                for row in frame
                    .uv_plane()
                    .unwrap()
                    .chunks(frame.uv_stride() as usize)
                    .take(height.div_ceil(2))
                {
                    hash = fnv1a_update(hash, &row[..width]);
                }
            }
            PixelFormat::Yuv420p => {
                for row in frame
                    .y_plane()
                    .unwrap()
                    .chunks(frame.y_stride() as usize)
                    .take(height)
                {
                    hash = fnv1a_update(hash, &row[..width]);
                }
                for plane in [frame.u_plane().unwrap(), frame.v_plane().unwrap()] {
                    for row in plane
                        .chunks(frame.uv_stride() as usize)
                        .take(height.div_ceil(2))
                    {
                        hash = fnv1a_update(hash, &row[..width.div_ceil(2)]);
                    }
                }
            }
        }
        hash
    }

    fn generate_h264_mp4(path: &std::path::Path, width: u32, height: u32, fps: u32, secs: u32) {
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("testsrc2=size={width}x{height}:rate={fps}:duration={secs}"),
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-pix_fmt",
                "yuv420p",
                "-g",
                &fps.to_string(),
                "-bf",
                "2",
                "-movflags",
                "+faststart",
            ])
            .arg(path)
            .status()
            .expect("ffmpeg CLI must be installed for benchmark");
        assert!(
            status.success(),
            "ffmpeg failed generating {width}x{height}"
        );
    }

    fn spin_pacing(duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let start = Instant::now();
        while start.elapsed() < duration {
            std::hint::spin_loop();
        }
    }

    #[tokio::test]
    #[ignore = "performance benchmark: compares clip read-ahead against synchronous decode"]
    async fn clip_readahead_release_benchmark() {
        const ROUNDS: usize = 5;
        const SECS: u32 = 3;
        const FPS: u32 = 60;
        const FRAMES: u32 = SECS * FPS;

        let dir = tempfile::tempdir().unwrap();
        let mp4_1080p = dir.path().join("1080p60.mp4");
        let mp4_4k = dir.path().join("4k60.mp4");
        generate_h264_mp4(&mp4_1080p, 1920, 1080, FPS, SECS);
        generate_h264_mp4(&mp4_4k, 3840, 2160, FPS, SECS);

        struct Scenario<'a> {
            name: &'a str,
            path: &'a std::path::Path,
            use_hw: bool,
            pacing: Duration,
        }

        let scenarios = [
            Scenario {
                name: "1080p60_sw_paced_3ms",
                path: &mp4_1080p,
                use_hw: false,
                pacing: Duration::from_millis(3),
            },
            Scenario {
                name: "1080p60_sw_fullspeed",
                path: &mp4_1080p,
                use_hw: false,
                pacing: Duration::ZERO,
            },
            Scenario {
                name: "1080p60_hw_paced_3ms",
                path: &mp4_1080p,
                use_hw: true,
                pacing: Duration::from_millis(3),
            },
            Scenario {
                name: "4k60_sw_paced_5ms",
                path: &mp4_4k,
                use_hw: false,
                pacing: Duration::from_millis(5),
            },
            Scenario {
                name: "4k60_sw_fullspeed",
                path: &mp4_4k,
                use_hw: false,
                pacing: Duration::ZERO,
            },
            Scenario {
                name: "4k60_hw_paced_3ms",
                path: &mp4_4k,
                use_hw: true,
                pacing: Duration::from_millis(3),
            },
            Scenario {
                name: "4k60_hw_fullspeed",
                path: &mp4_4k,
                use_hw: true,
                pacing: Duration::ZERO,
            },
        ];

        for scenario in scenarios {
            let mut reference_digests: Option<Vec<u64>> = None;
            for use_readahead in [false, true] {
                let config = if use_readahead {
                    ClipReadaheadConfig::default()
                } else {
                    disabled_config()
                };
                let (handle, status, join) =
                    spawn_handle(scenario.path.to_path_buf(), FPS, scenario.use_hw, config).await;
                if !use_readahead {
                    println!("scenario={} decoder={}", scenario.name, status.decoder_type);
                }
                let mut digests = Vec::with_capacity(FRAMES as usize);
                for i in 0..FRAMES {
                    let time = i as f32 / FPS as f32;
                    let frame = handle
                        .get_frame_for_clip(time, i == 0, f64::from(SECS))
                        .await
                        .unwrap()
                        .unwrap();
                    digests.push(frame_digest(&frame));
                }
                drop(handle);
                join.join().unwrap();
                if let Some(expected) = &reference_digests {
                    assert_eq!(
                        &digests, expected,
                        "bit-exact parity mismatch on {}",
                        scenario.name
                    );
                } else {
                    reference_digests = Some(digests);
                }
            }

            let mut sync_ms = Vec::with_capacity(ROUNDS);
            let mut async_ms = Vec::with_capacity(ROUNDS);
            let mut sync_wait_ms = Vec::with_capacity(ROUNDS);
            let mut async_wait_ms = Vec::with_capacity(ROUNDS);

            for round in 0..ROUNDS {
                let order = if round % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                };
                for use_readahead in order {
                    let config = if use_readahead {
                        ClipReadaheadConfig::default()
                    } else {
                        disabled_config()
                    };
                    let (handle, _, join) =
                        spawn_handle(scenario.path.to_path_buf(), FPS, scenario.use_hw, config)
                            .await;
                    let total_start = Instant::now();
                    let mut wait_total = Duration::ZERO;
                    for i in 0..FRAMES {
                        let time = i as f32 / FPS as f32;
                        let t0 = Instant::now();
                        let frame = handle
                            .get_frame_for_clip(time, i == 0, f64::from(SECS))
                            .await
                            .unwrap()
                            .unwrap();
                        wait_total += t0.elapsed();
                        std::hint::black_box(frame.width());
                        drop(frame);
                        spin_pacing(scenario.pacing);
                    }
                    let total_elapsed = total_start.elapsed();
                    drop(handle);
                    join.join().unwrap();

                    if use_readahead {
                        async_ms.push(total_elapsed.as_secs_f64() * 1000.0);
                        async_wait_ms.push(wait_total.as_secs_f64() * 1000.0);
                    } else {
                        sync_ms.push(total_elapsed.as_secs_f64() * 1000.0);
                        sync_wait_ms.push(wait_total.as_secs_f64() * 1000.0);
                    }
                }
            }

            let median = |vals: &[f64]| {
                let mut sorted = vals.to_vec();
                sorted.sort_by(|a, b| a.total_cmp(b));
                sorted[sorted.len() / 2]
            };
            let s_med = median(&sync_ms);
            let a_med = median(&async_ms);
            let sw_med = median(&sync_wait_ms);
            let aw_med = median(&async_wait_ms);
            println!(
                "BENCH {:22} | total median: sync={:7.1}ms async={:7.1}ms ({:.2}x) | decode-wait median: sync={:7.1}ms async={:7.1}ms ({:.2}x) | bit-exact=OK | sync_rounds={:?} async_rounds={:?}",
                scenario.name,
                s_med,
                a_med,
                s_med / a_med,
                sw_med,
                aw_med,
                sw_med / aw_med,
                sync_ms
                    .iter()
                    .map(|v| (v * 10.0).round() / 10.0)
                    .collect::<Vec<_>>(),
                async_ms
                    .iter()
                    .map(|v| (v * 10.0).round() / 10.0)
                    .collect::<Vec<_>>(),
            );
        }
    }
}
