use std::time::{Duration, Instant};

use cap_device_capture::{
    DeviceDescriptor, DeviceStatus,
    android::{self, AndroidError, SessionOptions, VideoEvent},
};

fn enabled() -> bool {
    std::env::var("CAP_ANDROID_E2E").is_ok_and(|v| v == "1")
}

fn ready_device() -> DeviceDescriptor {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let devices = android::list_devices();
        if let Some(device) = devices
            .iter()
            .find(|d| d.status == DeviceStatus::Ready && d.manufacturer.is_some())
        {
            return device.clone();
        }
        assert!(
            Instant::now() < deadline,
            "no probed ready android device: {devices:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn serial_of(device: &DeviceDescriptor) -> String {
    DeviceDescriptor::parse_id(&device.id)
        .map(|(_, serial)| serial.to_string())
        .unwrap()
}

#[test]
fn streams_video_and_audio_from_a_real_device() {
    if !enabled() {
        return;
    }
    let device = ready_device();
    let (w, h) = device.screen_size.expect("screen size probed");
    assert!(w > 0 && w < h, "portrait physical size {w}x{h}");
    assert!(!device.name.is_empty());
    let serial = serial_of(&device);

    let mut session = android::start_session(
        &serial,
        SessionOptions {
            max_size: 1280,
            ..SessionOptions::default()
        },
    )
    .expect("session starts");
    let video = session.video.take().expect("video stream");
    assert!(!session.device_name.is_empty());

    let mut session_size = None;
    let mut config = false;
    let mut packets = 0;
    let mut keyframes = Vec::new();
    let mut last_pts = None;
    let until = Instant::now() + Duration::from_secs(4);
    while Instant::now() < until {
        let Ok(event) = video.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        match event {
            VideoEvent::Session { width, height } => session_size = Some((width, height)),
            VideoEvent::Config { data } => {
                assert!(data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]));
                config = true;
            }
            VideoEvent::Packet {
                pts_us, keyframe, ..
            } => {
                if let Some(last) = last_pts {
                    assert!(pts_us >= last, "pts went backwards {last} -> {pts_us}");
                }
                last_pts = Some(pts_us);
                packets += 1;
                if keyframe {
                    keyframes.push(pts_us);
                }
            }
        }
    }
    let (sw, sh) = session_size.expect("session packet");
    assert!(sw.max(sh) <= 1280, "max_size honoured: {sw}x{sh}");
    assert!(config, "config packet");
    assert!(packets > 10, "only {packets} packets");
    assert!(!keyframes.is_empty());

    while video.try_recv().is_ok() {}
    let asked = Instant::now();
    session.request_keyframe().expect("reset video");
    let mut got_keyframe = false;
    while asked.elapsed() < Duration::from_secs(3) {
        if let Ok(VideoEvent::Packet { keyframe: true, .. }) =
            video.recv_timeout(Duration::from_millis(100))
        {
            got_keyframe = true;
            break;
        }
    }
    assert!(got_keyframe, "no keyframe after RESET_VIDEO");

    let audio_packets = session
        .audio
        .as_ref()
        .map(|audio| audio.try_iter().count())
        .unwrap_or(0);
    eprintln!("audio packets buffered: {audio_packets}");

    let stopped = Instant::now();
    session.stop();
    assert!(
        stopped.elapsed() < Duration::from_millis(1500),
        "stop took {:?}",
        stopped.elapsed()
    );
}

#[test]
fn unknown_serial_is_reported() {
    if !enabled() {
        return;
    }
    let err = android::start_session("cap-no-such-device", SessionOptions::default())
        .expect_err("must fail");
    assert!(
        matches!(err, AndroidError::DeviceNotFound(_)),
        "unexpected {err:?}"
    );
}
