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

#[cfg(target_os = "linux")]
fn write_reordered_packets(
    encoder: &mut ffmpeg::encoder::Video,
    output: &mut ffmpeg::format::context::Output,
    time_base: ffmpeg::Rational,
) -> bool {
    let mut packet = ffmpeg::Packet::empty();
    let mut reordered = false;
    while encoder.receive_packet(&mut packet).is_ok() {
        reordered |= packet.pts() != packet.dts();
        packet.set_stream(0);
        packet.rescale_ts((1, 30), time_base);
        packet.write_interleaved(output).unwrap();
    }
    reordered
}

#[cfg(target_os = "linux")]
fn encode_reordered_h264(path: &std::path::Path) {
    ffmpeg::init().unwrap();
    let codec = ffmpeg::encoder::find(ffmpeg::codec::Id::H264).unwrap();
    let mut output = ffmpeg::format::output_as(path, "mp4").unwrap();
    let global_header = output
        .format()
        .flags()
        .contains(ffmpeg::format::Flags::GLOBAL_HEADER);
    let mut encoder = ffmpeg::codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()
        .unwrap();
    encoder.set_width(320);
    encoder.set_height(240);
    encoder.set_format(format::Pixel::YUV420P);
    encoder.set_frame_rate(Some((30, 1)));
    encoder.set_time_base((1, 30));
    encoder.set_gop(30);
    encoder.set_max_b_frames(3);
    if global_header {
        encoder.set_flags(ffmpeg::codec::Flags::GLOBAL_HEADER);
    }
    let mut options = ffmpeg::Dictionary::new();
    options.set("x264-params", "b-adapt=0");
    let mut encoder = encoder.open_as_with(codec, options).unwrap();
    {
        let mut stream = output.add_stream(codec).unwrap();
        stream.set_time_base((1, 30));
        stream.set_parameters(&encoder);
    }
    output.write_header().unwrap();
    let time_base = output.stream(0).unwrap().time_base();
    let mut reordered = false;
    for index in 0..90_u32 {
        let mut frame = frame::Video::new(format::Pixel::YUV420P, 320, 240);
        for plane in 0..3 {
            let stride = frame.stride(plane);
            for (offset, byte) in frame.data_mut(plane).iter_mut().enumerate() {
                let (x, y) = ((offset % stride) as u32, (offset / stride) as u32);
                *byte = ((x * 3 + y * 2 + index * 7 + plane as u32 * 50) % 200 + 20) as u8;
            }
        }
        frame.set_pts(Some(index.into()));
        encoder.send_frame(&frame).unwrap();
        reordered |= write_reordered_packets(&mut encoder, &mut output, time_base);
    }
    encoder.send_eof().unwrap();
    reordered |= write_reordered_packets(&mut encoder, &mut output, time_base);
    output.write_trailer().unwrap();
    assert!(reordered, "the test video needs B-frames");
}

#[cfg(target_os = "linux")]
fn visible_pixels(frame: &DecodedFrame) -> (Option<f64>, Vec<u8>) {
    let rows = |plane: Option<&[u8]>, stride: u32, width: u32, height: u32| {
        plane
            .unwrap()
            .chunks(stride as usize)
            .take(height as usize)
            .flat_map(|row| row[..width as usize].to_vec())
            .collect::<Vec<_>>()
    };
    let (width, height) = (frame.width(), frame.height());
    let (chroma_width, chroma_height) = (width.div_ceil(2), height.div_ceil(2));
    let mut pixels = rows(frame.y_plane(), frame.y_stride(), width, height);
    match frame.format() {
        PixelFormat::Yuv420p => {
            pixels.extend(rows(
                frame.u_plane(),
                frame.uv_stride(),
                chroma_width,
                chroma_height,
            ));
            pixels.extend(rows(
                frame.v_plane(),
                frame.uv_stride(),
                chroma_width,
                chroma_height,
            ));
        }
        PixelFormat::Nv12 => pixels.extend(rows(
            frame.uv_plane(),
            frame.uv_stride(),
            chroma_width * 2,
            chroma_height,
        )),
        PixelFormat::Rgba => panic!("software decoding returns YUV frames"),
    }
    (frame.presentation_secs(), pixels)
}

#[cfg(target_os = "linux")]
fn idle_worker(
    path: &std::path::Path,
    idle: Duration,
) -> (
    mpsc::Sender<VideoDecoderMessage>,
    std::thread::JoinHandle<()>,
) {
    let (sender, receiver) = mpsc::channel();
    let (ready_tx, ready_rx) = oneshot::channel();
    let join = FfmpegDecoder::spawn_idle_test_worker(path.to_path_buf(), receiver, ready_tx, idle);
    ready_rx.blocking_recv().unwrap().unwrap();
    (sender, join)
}

#[cfg(target_os = "linux")]
fn send_request(
    sender: &mpsc::Sender<VideoDecoderMessage>,
    time: f32,
    exact: bool,
) -> oneshot::Receiver<DecodedFrame> {
    let (reply, frame) = oneshot::channel();
    let mut request = crate::decoder::FrameRequest::new(FRAME_CACHE_SIZE as u32);
    request.exact = exact.then(ExactFrame::default);
    sender
        .send(VideoDecoderMessage::GetFrame(time, request, reply))
        .unwrap();
    frame
}

#[cfg(target_os = "linux")]
fn request_pixels(
    sender: &mpsc::Sender<VideoDecoderMessage>,
    time: f32,
    exact: bool,
) -> (Option<f64>, Vec<u8>) {
    visible_pixels(&send_request(sender, time, exact).blocking_recv().unwrap())
}

#[cfg(target_os = "linux")]
fn descriptors_open_on(path: &std::path::Path) -> usize {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .filter(|target| target == path)
        .count()
}

#[cfg(target_os = "linux")]
fn wait_for(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

/// Every request after an idle release reopens the input like a newly spawned
/// decoder, and answers with the bytes a decoder that never released gives:
/// across B-frames, GOP boundaries, backward seeks and exact export requests.
#[cfg(target_os = "linux")]
#[test]
fn idle_decoder_closes_its_input_and_reopens_to_the_same_frames() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().canonicalize().unwrap().join("idle.mp4");
    let reference_path = path.with_file_name("reference.mp4");
    encode_reordered_h264(&path);
    std::fs::copy(&path, &reference_path).unwrap();
    let requests = [
        (0.0, false),
        (1.5, false),
        (1.534, false),
        (0.4, false),
        (2.95, true),
        (1.0, false),
        (0.1, true),
        (2.0, false),
        (2.033, false),
    ];
    let playback = (0..90).map(|frame| frame as f32 / 30.0).collect::<Vec<_>>();

    let (reference, reference_join) = idle_worker(&reference_path, Duration::from_secs(3600));
    let expected = requests.map(|(time, exact)| request_pixels(&reference, time, exact));
    let expected_playback = playback
        .iter()
        .map(|&time| request_pixels(&reference, time, false))
        .collect::<Vec<_>>();

    let (decoder, join) = idle_worker(&path, Duration::from_millis(100));
    for ((time, exact), expected) in requests.iter().zip(&expected) {
        assert!(
            wait_for(|| descriptors_open_on(&path) == 0),
            "idle decoder kept its input open"
        );
        assert_eq!(
            &request_pixels(&decoder, *time, *exact),
            expected,
            "time {time}"
        );
    }
    assert!(wait_for(|| descriptors_open_on(&path) == 0));
    for ((time, exact), expected) in requests.iter().zip(&expected) {
        assert_eq!(
            &request_pixels(&decoder, *time, *exact),
            expected,
            "time {time} after one reopen"
        );
    }
    for (index, (&time, expected)) in playback.iter().zip(&expected_playback).enumerate() {
        if index == 45 {
            assert!(wait_for(|| descriptors_open_on(&path) == 0));
        }
        assert_eq!(
            &request_pixels(&decoder, time, false),
            expected,
            "playback {time}"
        );
    }

    drop((reference, decoder));
    reference_join.join().unwrap();
    join.join().unwrap();
    assert_eq!(descriptors_open_on(&path), 0);
}

/// A request that cannot reopen the input drops its reply, marks an exact
/// request failed so export does not take it for a missing frame, and leaves
/// the worker waiting; one after the input is back decodes as before, and closing
/// the channel while idle ends the worker.
#[cfg(target_os = "linux")]
#[test]
fn idle_decoder_survives_a_failed_reopen_and_exits_when_dropped() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().canonicalize().unwrap().join("idle.mp4");
    let moved = path.with_file_name("moved.mp4");
    encode_reordered_h264(&path);

    let (decoder, join) = idle_worker(&path, Duration::from_millis(100));
    let expected = request_pixels(&decoder, 1.2, false);
    assert!(wait_for(|| descriptors_open_on(&path) == 0));

    std::fs::rename(&path, &moved).unwrap();
    assert!(send_request(&decoder, 1.2, false).blocking_recv().is_err());
    let exact = ExactFrame::default();
    let (reply, frame) = oneshot::channel();
    let mut request = crate::decoder::FrameRequest::new(FRAME_CACHE_SIZE as u32);
    request.exact = Some(exact.clone());
    decoder
        .send(VideoDecoderMessage::GetFrame(1.2, request, reply))
        .unwrap();
    assert!(frame.blocking_recv().is_err());
    assert!(exact.failed());
    std::fs::rename(&moved, &path).unwrap();
    assert_eq!(request_pixels(&decoder, 1.2, false), expected);

    assert!(wait_for(|| descriptors_open_on(&path) == 0));
    drop(decoder);
    assert!(wait_for(|| join.is_finished()), "idle worker did not exit");
    join.join().unwrap();
}
