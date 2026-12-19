use super::*;
use x11rb::protocol::xproto::{ChangeGCAux, CreateGCAux, CreateWindowAux, Rectangle, WindowClass};

async fn configured_source(
    crop: Option<CropBounds>,
    limit: Option<(u32, u32)>,
) -> VideoSourceConfig {
    let config = ScreenCaptureConfig::<X11Capture>::init(
        Display::primary(),
        crop,
        false,
        30,
        limit,
        SystemTime::now(),
        false,
        if crop.is_some() {
            LinuxCaptureSource::Area
        } else {
            LinuxCaptureSource::Display
        },
    )
    .await
    .unwrap();
    let (source, audio) = config.to_sources().await.unwrap();
    assert!(audio.is_none());
    source
}

async fn capture_frame(
    crop: Option<CropBounds>,
    limit: Option<(u32, u32)>,
) -> (VideoInfo, ffmpeg::frame::Video) {
    let source = configured_source(crop, limit).await;
    let LinuxInputConfig::X11(input) = source.input else {
        panic!("requires an X11 session");
    };
    let info = source.video_info;
    let (tx, mut rx) = mpsc::channel(1);
    let (health_tx, _health_rx) = tokio::sync::mpsc::channel(4);
    let stop = CancellationToken::new();
    let thread_stop = stop.clone();
    let thread = std::thread::spawn(move || capture_x11(info, input, tx, thread_stop, health_tx));
    let frame = tokio::time::timeout(Duration::from_secs(5), rx.next()).await;
    stop.cancel();
    drop(rx);
    thread.join().unwrap().unwrap();
    (info, frame.unwrap().unwrap().inner)
}

static DISPLAY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
#[ignore = "requires a dedicated Xvfb display with Composite and no compositor"]
async fn x11_first_frame_waits_for_a_covered_window_to_repaint() {
    let _guard = DISPLAY.lock().await;
    let (client, screen) = x11rb::connect(None).unwrap();
    let root = client.setup().roots[screen].root;
    let target = client.generate_id().unwrap();
    let cover = client.generate_id().unwrap();
    for (window, background) in [(target, 0x00ff00), (cover, 0xff0000)] {
        client
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                64,
                64,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(background),
            )
            .unwrap()
            .check()
            .unwrap();
        client.map_window(window).unwrap().check().unwrap();
    }
    client
        .change_window_attributes(
            target,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::EXPOSURE),
        )
        .unwrap()
        .check()
        .unwrap();
    let repaint = std::thread::spawn(move || {
        let start = Instant::now();
        loop {
            if let Some(Event::Expose(event)) = client.poll_for_event().unwrap()
                && event.window == target
            {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(20));
        client
            .change_window_attributes(
                target,
                &ChangeWindowAttributesAux::new().background_pixel(0x0000ffu32),
            )
            .unwrap()
            .check()
            .unwrap();
        client
            .clear_area(false, target, 0, 0, 0, 0)
            .unwrap()
            .check()
            .unwrap();
        client
    });
    let config = X11InputConfig {
        display_name: std::env::var("DISPLAY").unwrap(),
        window_id: Some(target),
        x: 0,
        y: 0,
        width: 64,
        height: 64,
        fps: 30,
        show_cursor: false,
    };
    let frame = X11Grabber::new(&config).unwrap().grab().unwrap();
    let _client = repaint.join().unwrap();
    assert_eq!(&frame.data(0)[..3], &[255, 0, 0]);
}

/// The tests share one root window, so each holds the display from painting
/// until its last capture.
async fn paint_display() -> (tokio::sync::MutexGuard<'static, ()>, RustConnection) {
    let guard = DISPLAY.lock().await;
    let (conn, screen) = x11rb::connect(None).unwrap();
    let root = conn.setup().roots[screen].root;
    let gc = conn.generate_id().unwrap();
    conn.create_gc(gc, root, &CreateGCAux::new().foreground(0xff0000))
        .unwrap()
        .check()
        .unwrap();
    conn.poly_fill_rectangle(
        root,
        gc,
        &[Rectangle {
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        }],
    )
    .unwrap()
    .check()
    .unwrap();
    conn.change_gc(gc, &ChangeGCAux::new().foreground(0x0000ff))
        .unwrap()
        .check()
        .unwrap();
    conn.poly_fill_rectangle(
        root,
        gc,
        &[Rectangle {
            x: 400,
            y: 0,
            width: 400,
            height: 600,
        }],
    )
    .unwrap()
    .check()
    .unwrap();
    conn.free_gc(gc).unwrap().check().unwrap();
    (guard, conn)
}

fn assert_frame(info: VideoInfo, frame: &ffmpeg::frame::Video, expected: (u32, u32)) {
    assert_eq!((info.width, info.height), expected);
    assert_eq!((frame.width(), frame.height()), expected);
    assert_eq!(frame.format(), ffmpeg::format::Pixel::BGRZ);
    let y = frame.height() as usize / 2;
    let left = y * frame.stride(0) + 4 * 4;
    let right = y * frame.stride(0) + (frame.width() as usize - 5) * 4;
    assert_eq!(&frame.data(0)[left..left + 3], &[0, 0, 255]);
    assert_eq!(&frame.data(0)[right..right + 3], &[255, 0, 0]);
}

#[tokio::test]
#[ignore = "requires a dedicated 800x600 Xvfb display"]
async fn x11_resolution_limit_preserves_the_whole_display_and_area() {
    let _display = paint_display().await;
    let (info, frame) = capture_frame(None, Some((320, 240))).await;
    assert_frame(info, &frame, (320, 240));

    let crop = CropBounds::new(
        PhysicalPosition::new(200.0, 100.0),
        PhysicalSize::new(400.0, 300.0),
    );
    let (info, frame) = capture_frame(Some(crop), Some((160, 120))).await;
    assert_frame(info, &frame, (160, 120));

    let (info, frame) = capture_frame(None, Some((320, 200))).await;
    assert_frame(info, &frame, (266, 200));
}

#[tokio::test]
#[ignore = "requires a dedicated 800x600 Xvfb display"]
async fn x11_resolution_without_a_limit_keeps_native_dimensions() {
    let _display = paint_display().await;
    let (info, frame) = capture_frame(None, None).await;
    assert_frame(info, &frame, (800, 600));

    let crop = CropBounds::new(
        PhysicalPosition::new(200.0, 100.0),
        PhysicalSize::new(400.0, 300.0),
    );
    let (info, frame) = capture_frame(Some(crop), None).await;
    assert_frame(info, &frame, (400, 300));

    let (info, frame) = capture_frame(Some(crop), Some((800, 600))).await;
    assert_frame(info, &frame, (400, 300));

    let clipped = CropBounds::new(
        PhysicalPosition::new(600.0, 300.0),
        PhysicalSize::new(400.0, 400.0),
    );
    let (info, frame) = capture_frame(Some(clipped), None).await;
    assert_eq!((info.width, info.height), (200, 300));
    assert_eq!((frame.width(), frame.height()), (200, 300));
}

#[tokio::test]
#[ignore = "requires a dedicated 800x600 Xvfb display"]
async fn x11_resolution_limit_reaches_the_encoded_recording() {
    let _display = paint_display().await;
    let source = configured_source(None, Some((320, 240))).await;
    let output = tempfile::tempdir().unwrap();
    let pipeline = output_pipeline::OutputPipeline::builder(output.path().to_path_buf())
        .with_video::<VideoSource>(source)
        .with_timestamps(cap_timestamp::Timestamps::now())
        .build::<output_pipeline::ffmpeg::SegmentedVideoMuxer>(Default::default())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    let finished = pipeline.stop().await.unwrap();
    assert!(finished.video_frame_count > 0);
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.path().join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["is_complete"], true);
    assert_eq!(manifest["codec_info"]["width"], 320);
    assert_eq!(manifest["codec_info"]["height"], 240);
    let input = ffmpeg::format::input(
        &output
            .path()
            .join(manifest["init_segment"].as_str().unwrap()),
    )
    .unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .unwrap()
        .decoder()
        .video()
        .unwrap();
    assert_eq!((decoder.width(), decoder.height()), (320, 240));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a dedicated 800x600 Xvfb display and a built cap-muxer"]
async fn x11_studio_keeps_recording_after_the_writer_exits() {
    use crate::{
        ffmpeg::{SegmentedVideoMuxerConfig, linux_studio::StudioMuxer},
        recovery::RecoveryManager,
    };
    use std::os::unix::fs::{PermissionsExt, symlink};
    let _display = paint_display().await;
    let source = configured_source(None, Some((320, 240))).await;
    let root = tempfile::tempdir().unwrap();
    let output = root.path().join("display");
    let binary = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .join("../cap-muxer");
    assert!(binary.is_file());
    symlink(binary, root.path().join("real")).unwrap();
    let wrapper = root.path().join("writer");
    std::fs::write(
        &wrapper,
        r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
if mkdir first 2>/dev/null; then
    exec timeout --foreground --signal=KILL 0.6 ./real
fi
exec ./real
"#,
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = SegmentedVideoMuxerConfig {
        timed_fragments: true,
        output_size: Some((256, 192)),
        segment_duration: Duration::from_millis(500),
        ..Default::default()
    };
    let mut pipeline = output_pipeline::OutputPipeline::builder(output.clone())
        .with_video::<VideoSource>(source)
        .with_timestamps(cap_timestamp::Timestamps::now())
        .build::<StudioMuxer>((config, wrapper))
        .await
        .unwrap();
    let mut health = pipeline.take_health_rx().unwrap();
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            if matches!(
                health.recv().await.unwrap(),
                crate::PipelineHealthEvent::MuxerCrashed { .. }
            ) {
                break;
            }
        }
        while !output.join("respawn-1/init.mp4").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let finished = pipeline.stop().await.unwrap();
    assert!(finished.video_frame_count > 0);
    assert!(!output.join("respawn-2").exists());
    let file = root.path().join("result.mp4");
    RecoveryManager::finalize_to_progressive_mp4(&output, &file).unwrap();
    let mut input = ffmpeg::format::input(&file).unwrap();
    let stream = input.streams().best(ffmpeg::media::Type::Video).unwrap();
    let index = stream.index();
    let mut decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .unwrap()
        .decoder()
        .video()
        .unwrap();
    assert_eq!((decoder.width(), decoder.height()), (256, 192));
    let mut times = Vec::new();
    let mut collect = |decoder: &mut ffmpeg::decoder::Video| {
        let mut frame = ffmpeg::frame::Video::empty();
        while decoder.receive_frame(&mut frame).is_ok() {
            times.push(frame.pts().unwrap());
        }
    };
    for (track, packet) in input.packets() {
        if track.index() == index {
            decoder.send_packet(&packet).unwrap();
            collect(&mut decoder);
        }
    }
    decoder.send_eof().unwrap();
    collect(&mut decoder);
    assert!(times.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(times.len() as u64, finished.video_frame_count);
}
