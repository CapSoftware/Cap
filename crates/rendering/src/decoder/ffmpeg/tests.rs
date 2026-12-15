use super::*;
use crate::yuv_converter::{YuvConversionError, YuvConverterPipelines, YuvToRgbaConverter};

#[test]
fn backward_scrub_reuses_exact_1080p_h264_frames_across_evictions() {
    use cap_enc_ffmpeg::{
        h264::{H264Encoder, H264Preset},
        mp4::MP4File,
    };
    use std::time::Duration;

    ffmpeg::init().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("display.mp4");
    let video_info = cap_media_info::VideoInfo {
        pixel_format: cap_media_info::Pixel::NV12,
        width: 1920,
        height: 1080,
        time_base: ffmpeg::Rational(1, 1_000_000),
        frame_rate: ffmpeg::Rational(60, 1),
    };
    // Force libx264 (g=120, keyint_min=120) so all 96 frames share one GOP across
    // platforms; macOS VideoToolbox emits shorter GOPs that split the sweep.
    let mut encoder = MP4File::init(
        "backward-scrub-test",
        path.clone(),
        false,
        |o| {
            H264Encoder::builder(video_info)
                .with_preset(H264Preset::Ultrafast)
                .with_encoder_priority_override(&["libx264"])
                .build(o)
        },
        |_| None,
    )
    .unwrap();
    for number in 0..96_u64 {
        let mut frame = frame::Video::new(format::Pixel::NV12, 1920, 1080);
        let stride = frame.stride(0);
        frame.data_mut(0).fill(32);
        frame.data_mut(1).fill(128);
        for row in frame.data_mut(0).chunks_mut(stride).take(64) {
            for bit in 0..7 {
                if number & (1 << bit) != 0 {
                    row[bit * 64..(bit + 1) * 64].fill(224);
                }
            }
        }
        encoder
            .queue_video_frame(frame, Duration::from_micros(number * 1_000_000 / 60))
            .unwrap();
    }
    encoder.finish().unwrap();

    let mut input = ffmpeg::format::input(&path).unwrap();
    let video_stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .unwrap()
        .index();
    let keyframes = input
        .packets()
        .filter(|(stream, packet)| stream.index() == video_stream && packet.is_key())
        .count();
    assert_eq!(keyframes, 1);

    with_software_decoder::<MAX_FRAME_CACHE_BYTES>(path, 60, |read| {
        let check = |number| {
            let frame = read(number);
            let y = frame.y_plane().unwrap();
            let start = 32 * frame.y_stride() as usize + 32;
            let identity = (0..7).fold(0, |id, bit| {
                id | (u32::from(y[start + bit * 64] > 128) << bit)
            });
            assert_eq!(identity, number);
            frame
        };
        check(95);
        let anchor = check(47);
        for number in (12..47).rev() {
            check(number);
        }
        assert!(
            anchor
                .storage_identity()
                .matches(&check(47).storage_identity())
        );
    });
}

pub(super) fn with_software_decoder<const CACHE_BYTES: usize>(
    path: PathBuf,
    fps: u32,
    check: impl FnOnce(&dyn Fn(u32) -> DecodedFrame),
) {
    let decoder = ScriptedDecoder::spawn::<CACHE_BYTES>(path, fps);
    check(&|number| decoder.read(number));
}

struct ScriptedDecoder {
    sender: Option<mpsc::Sender<VideoDecoderMessage>>,
    worker: Option<std::thread::JoinHandle<()>>,
    fps: u32,
}

impl ScriptedDecoder {
    fn spawn<const CACHE_BYTES: usize>(path: PathBuf, fps: u32) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let worker = std::thread::spawn(move || {
            FfmpegDecoder::run::<CACHE_BYTES>(
                "scrub-test",
                DecoderInput::Ordinary(path),
                fps,
                receiver,
                ready_tx,
                false,
                None,
            );
        });
        ready_rx.blocking_recv().unwrap().unwrap();
        Self {
            sender: Some(sender),
            worker: Some(worker),
            fps,
        }
    }

    fn start(&self, number: u32) -> oneshot::Receiver<DecodedFrame> {
        let (reply, result) = oneshot::channel();
        self.sender
            .as_ref()
            .unwrap()
            .send(VideoDecoderMessage::GetFrame(
                number as f32 / self.fps as f32,
                crate::decoder::FrameRequest::new(0),
                reply,
            ))
            .unwrap();
        result
    }

    fn read(&self, number: u32) -> DecodedFrame {
        self.start(number).blocking_recv().unwrap()
    }
}

impl Drop for ScriptedDecoder {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn scripted_series(length: i64, gop: i64) -> cap_video_decode::scripted::Registration {
    use cap_video_decode::scripted::{self, Script, ScriptFrame};

    scripted::register(Script {
        time_base: (1, 30),
        frames: (0..length)
            .map(|pts| ScriptFrame {
                pts,
                keyframe: pts % gop == 0,
            })
            .collect(),
        last_duration: 1,
    })
}

fn scripted_identity(frame: &DecodedFrame) -> Option<u32> {
    cap_video_decode::scripted::frame_id(frame.y_plane()?)
}

fn abandon_after_first_vend(
    registration: &cap_video_decode::scripted::Registration,
    receiver: oneshot::Receiver<DecodedFrame>,
    delay_after_vend: std::time::Duration,
) -> Vec<u32> {
    let mut vended = Vec::new();
    for _ in 0..200 {
        let batch = registration.take_vended();
        if !batch.is_empty() {
            vended.extend(batch);
            std::thread::sleep(delay_after_vend);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        !vended.is_empty(),
        "decoder did not vend a frame before abandoning request"
    );
    drop(receiver);
    vended
}

#[test]
fn backward_seek_past_cache_size_seeks_once() {
    let registration = scripted_series(240, 60);
    let decoder =
        ScriptedDecoder::spawn::<MAX_FRAME_CACHE_BYTES>(registration.path().to_path_buf(), 30);
    assert_eq!(scripted_identity(&decoder.read(200)), Some(200));
    let before = registration.seeks();
    assert_eq!(scripted_identity(&decoder.read(130)), Some(130));
    assert_eq!(registration.seeks() - before, 1);
}

#[test]
fn abandoned_request_stops_reading_early() {
    use std::time::Duration;

    let registration = scripted_series(900, 600);
    let decoder =
        ScriptedDecoder::spawn::<MAX_FRAME_CACHE_BYTES>(registration.path().to_path_buf(), 30);
    registration.take_vended();
    registration.set_vend_delay(Duration::from_millis(2));
    let mut vended =
        abandon_after_first_vend(&registration, decoder.start(550), Duration::from_millis(30));
    registration.set_vend_delay(Duration::ZERO);
    assert_eq!(scripted_identity(&decoder.read(620)), Some(620));
    vended.extend(registration.take_vended());
    let read = vended.into_iter().filter(|&n| n < 600).count();
    assert!(
        (1..450).contains(&read),
        "read {read} frames towards the abandoned request"
    );
}

#[test]
fn abandoned_request_preserves_vfr_hold() {
    use cap_video_decode::scripted::{self, Script, ScriptFrame};
    use std::time::Duration;

    for abandon_after_ms in [20_u64, 75] {
        let registration = scripted::register(Script {
            time_base: (1, 30),
            frames: [0, 40, 200]
                .into_iter()
                .map(|pts| ScriptFrame {
                    pts,
                    keyframe: pts == 0,
                })
                .collect(),
            last_duration: 1,
        });
        let decoder =
            ScriptedDecoder::spawn::<MAX_FRAME_CACHE_BYTES>(registration.path().to_path_buf(), 30);
        assert_eq!(scripted_identity(&decoder.read(0)), Some(0));

        registration.set_vend_delay(Duration::from_millis(50));
        let pending = decoder.start(90);
        std::thread::sleep(Duration::from_millis(abandon_after_ms));
        drop(pending);

        registration.set_vend_delay(Duration::ZERO);
        assert_eq!(
            scripted_identity(&decoder.read(60)),
            Some(1),
            "abandon_after_ms={abandon_after_ms} should preserve sample at pts 40"
        );
    }
}

#[test]
fn abandoned_forward_request_continues_without_reset() {
    use std::time::Duration;

    let registration = scripted_series(240, 120);
    let decoder =
        ScriptedDecoder::spawn::<MAX_FRAME_CACHE_BYTES>(registration.path().to_path_buf(), 30);
    assert_eq!(scripted_identity(&decoder.read(30)), Some(30));

    let seeks_before = registration.seeks();
    registration.take_vended();
    registration.set_vend_delay(Duration::from_millis(40));
    let mut vended =
        abandon_after_first_vend(&registration, decoder.start(45), Duration::from_millis(15));
    registration.set_vend_delay(Duration::ZERO);

    assert_eq!(scripted_identity(&decoder.read(50)), Some(50));
    vended.extend(registration.take_vended());
    assert_eq!(registration.seeks(), seeks_before);
    assert_eq!(vended, (31..=50).collect::<Vec<_>>());

    assert_eq!(scripted_identity(&decoder.read(200)), Some(200));

    let seeks_before_backward = registration.seeks();
    registration.take_vended();
    registration.set_vend_delay(Duration::from_millis(40));
    let mut backward_vended =
        abandon_after_first_vend(&registration, decoder.start(145), Duration::from_millis(15));
    registration.set_vend_delay(Duration::ZERO);

    assert_eq!(scripted_identity(&decoder.read(150)), Some(150));
    backward_vended.extend(registration.take_vended());
    assert_eq!(registration.seeks() - seeks_before_backward, 1);
    assert_eq!(backward_vended, (120..=150).collect::<Vec<_>>());
}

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
