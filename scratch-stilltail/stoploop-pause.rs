//! Scratch only, never in a PR. Copied unchanged into both trees as
//! crates/recording/examples/stoploop-pause.rs. One Studio recording of the
//! primary display with a pause in it; prints one JSON line with the timings.
//!
//! stoploop-pause <project dir> <record ms> <pause ms> <record ms> <system audio: 0 or 1>

use cap_recording::{screen_capture::ScreenCaptureTarget, studio_recording};
use scap_targets::Display;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(std::io::stderr)
        .init();
    ffmpeg::init().unwrap();

    let args: Vec<String> = std::env::args().collect();
    let project = std::path::PathBuf::from(&args[1]);
    let millis = |index: usize| Duration::from_millis(args[index].parse().unwrap());
    let (first, paused_for, second) = (millis(2), millis(3), millis(4));
    let system_audio = args[5] == "1";

    let handle = studio_recording::Actor::builder(
        project,
        ScreenCaptureTarget::Display {
            id: Display::primary().id(),
        },
    )
    .with_system_audio(system_audio)
    .with_max_fps(30)
    .with_keyboard_capture(false)
    .build(
        #[cfg(target_os = "macos")]
        Some(cap_recording::SendableShareableContent::from(
            cidre::sc::ShareableContent::current().await.unwrap(),
        )),
    )
    .await
    .unwrap();
    let started = Instant::now();

    tokio::time::sleep(first).await;
    let asked = Instant::now();
    let paused = handle.pause().await;
    let pause_ms = asked.elapsed().as_secs_f64() * 1000.0;

    tokio::time::sleep(paused_for).await;
    let asked = Instant::now();
    let resumed = handle.resume().await;
    let resume_ms = asked.elapsed().as_secs_f64() * 1000.0;

    tokio::time::sleep(second).await;
    let recorded_ms = started.elapsed().as_secs_f64() * 1000.0;
    let asked = Instant::now();
    let stopped = handle.stop().await;
    let stop_ms = asked.elapsed().as_secs_f64() * 1000.0;

    println!(
        "{{\"pause_ok\":{},\"resume_ok\":{},\"stop_ok\":{},\"pause_ms\":{pause_ms:.1},\"resume_ms\":{resume_ms:.1},\"stop_ms\":{stop_ms:.1},\"wall_ms\":{recorded_ms:.1},\"segments\":{}}}",
        paused.is_ok(),
        resumed.is_ok(),
        stopped.is_ok(),
        match &stopped {
            Ok(completed) => match &completed.meta {
                cap_project::StudioRecordingMeta::MultipleSegments { inner } =>
                    inner.segments.len(),
                _ => 1,
            },
            Err(_) => 0,
        }
    );
    if let Err(error) = paused.and(resumed).and(stopped.map(|_| ())) {
        eprintln!("FAILED: {error:#}");
        std::process::exit(1);
    }
}
