//! Records a connected phone or tablet through the real Studio actor.
//!
//! Needs a device: set `CAP_DEVICE_E2E_ID` to an id from the device list,
//! e.g. `android:emulator-5554` with an emulator running and adb started, or
//! `ios:<udid>` for an unlocked, trusted iPhone on a Mac.

use cap_enc_ffmpeg::remux::{get_media_duration, probe_media_valid, probe_video_can_decode};
use cap_recording::{sources::screen_capture::ScreenCaptureTarget, studio_recording};
use std::time::Duration;
use tempfile::TempDir;

fn init() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .with_test_writer()
        .try_init()
        .ok();
    ffmpeg::init().expect("failed to initialize ffmpeg");
}

fn video_size(path: &std::path::Path) -> (u32, u32) {
    let input = ffmpeg::format::input(path).expect("open display track");
    let stream = input
        .streams()
        .best(ffmpeg::media::Type::Video)
        .expect("video stream");
    let decoder = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .expect("codec context")
        .decoder()
        .video()
        .expect("video decoder");
    (decoder.width(), decoder.height())
}

#[tokio::test(flavor = "multi_thread")]
async fn studio_records_a_connected_device_across_a_pause() {
    let Ok(device_id) = std::env::var("CAP_DEVICE_E2E_ID") else {
        eprintln!("CAP_DEVICE_E2E_ID not set; skipping");
        return;
    };
    init();

    let temp = TempDir::new().unwrap();
    let recording_dir = temp.path().join("device.cap");
    let builder = studio_recording::Actor::builder(
        recording_dir.clone(),
        ScreenCaptureTarget::Device {
            id: device_id.clone(),
        },
    )
    .with_system_audio(true)
    .with_max_fps(60)
    .with_keyboard_capture(false);
    #[cfg(target_os = "macos")]
    let handle = builder.build(None).await.expect("device recording starts");
    #[cfg(not(target_os = "macos"))]
    let handle = builder.build().await.expect("device recording starts");

    tokio::time::sleep(Duration::from_secs(5)).await;
    handle
        .pause()
        .await
        .map_err(|error| format!("{error:#}"))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    handle.resume().await.unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;

    let report = tokio::time::timeout(
        Duration::from_secs(20),
        handle.stop_with_intent(studio_recording::StudioStopIntent::Preserve),
    )
    .await
    .expect("stop completes");
    let completed = report.result.expect("recording completes");
    let cap_project::StudioRecordingMeta::MultipleSegments { inner } = completed.meta else {
        panic!("expected multiple segments");
    };
    assert_eq!(inner.segments.len(), 2, "pause makes a second segment");
    assert!(
        inner.segments.iter().all(|s| s.cursor.is_none()),
        "device recordings carry no cursor track"
    );

    cap_recording::recovery::RecoveryManager::remux_if_needed(&recording_dir)
        .expect("the take finalizes like the app finalizes it");
    let finalized =
        cap_project::RecordingMeta::load_for_project(&recording_dir).expect("finalized meta");
    let Some(cap_project::StudioRecordingMeta::MultipleSegments { inner }) =
        finalized.studio_meta().cloned()
    else {
        panic!("expected multiple segments after finalizing");
    };
    assert_eq!(inner.segments.len(), 2, "both segments survive finalizing");

    let device = cap_project::RecordedDevice::load(&recording_dir).expect("recorded device saved");
    eprintln!(
        "recorded device: {} -> frame {}",
        device.name,
        device.frame_spec(None).id
    );

    for (index, (segment, expected)) in inner.segments.iter().zip([5.0, 4.0]).enumerate() {
        let display = segment.display.path.to_path(&recording_dir);
        assert!(
            probe_media_valid(&display),
            "segment {index} display track is a valid mp4"
        );
        assert!(
            probe_video_can_decode(&display).unwrap_or(false),
            "segment {index} video decodes"
        );
        let duration = get_media_duration(&display)
            .expect("display duration")
            .as_secs_f64();
        assert!(
            (duration - expected).abs() < 0.35,
            "segment {index} video lasts {duration:.2}s, expected about {expected}s"
        );
        let (w, h) = video_size(&display);
        assert!(w >= 200 && h >= 200, "segment {index} size {w}x{h}");
        eprintln!("segment {index}: {w}x{h}, {duration:.2}s");

        let audio = segment
            .system_audio
            .as_ref()
            .expect("device audio track")
            .path
            .to_path(&recording_dir);
        let audio_duration = get_media_duration(&audio)
            .expect("device audio duration")
            .as_secs_f64();
        assert!(
            (audio_duration - duration).abs() < 0.35,
            "segment {index} device audio lasts {audio_duration:.2}s against {duration:.2}s of video"
        );
    }
}
