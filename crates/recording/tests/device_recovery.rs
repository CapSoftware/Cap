//! Recovers a device recording whose recorder was killed mid-take.
//!
//! Needs a killed recording: set `CAP_DEVICE_RECOVER_PATH` to its `.cap`
//! folder (record a device with `cap record --device`, then kill the
//! recorder with SIGKILL partway through).

use cap_enc_ffmpeg::remux::{get_media_duration, probe_video_can_decode};
use cap_recording::recovery::RecoveryManager;

#[test]
fn a_killed_device_recording_is_recovered() {
    let Ok(path) = std::env::var("CAP_DEVICE_RECOVER_PATH") else {
        eprintln!("CAP_DEVICE_RECOVER_PATH not set; skipping");
        return;
    };
    ffmpeg::init().expect("ffmpeg");
    let project = std::path::PathBuf::from(path);
    let incomplete =
        RecoveryManager::inspect_recording(&project).expect("the killed recording is incomplete");
    assert!(
        !incomplete.recoverable_segments.is_empty(),
        "a segment can be recovered"
    );
    let recovered = RecoveryManager::salvage(&incomplete).expect("recovery succeeds");
    let cap_project::StudioRecordingMeta::MultipleSegments { inner } = recovered.meta else {
        panic!("expected multiple segments");
    };
    let segment = &inner.segments[0];
    let display = segment.display.path.to_path(&project);
    assert!(probe_video_can_decode(&display).unwrap_or(false));
    let video = get_media_duration(&display).expect("video duration");
    eprintln!("recovered video {:.2}s", video.as_secs_f64());
    if let Some(audio) = &segment.system_audio {
        let audio = get_media_duration(&audio.path.to_path(&project)).expect("audio duration");
        eprintln!("recovered device audio {:.2}s", audio.as_secs_f64());
    }
    assert!(video.as_secs_f64() > 2.0, "most of the take survives");
}
