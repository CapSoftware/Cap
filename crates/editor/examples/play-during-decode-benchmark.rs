use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use cap_editor::{EditorFrameOutput, EditorInstance, PlaybackEvent};
use cap_project::XY;

const SEEK_FRAME: u32 = 15;

fn millis(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn record_first(time: &mut Option<Instant>, now: Instant) -> bool {
    if time.is_some() {
        return false;
    }
    *time = Some(now);
    true
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let project = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: play-during-decode-benchmark <project.cap>")?;

    let (playhead, mut playhead_rx) = tokio::sync::watch::channel(None);
    let (video, mut video_rx) = tokio::sync::watch::channel(None);
    let opened = Instant::now();
    let editor = EditorInstance::new(
        project,
        move |state| {
            if state.playhead_position >= SEEK_FRAME {
                playhead.send_if_modified(|time| record_first(time, Instant::now()));
            }
        },
        Box::new(move |output, _| {
            let number = match output {
                EditorFrameOutput::Rgba(frame) => frame.frame_number,
                EditorFrameOutput::Nv12(frame) => frame.frame_number,
                #[cfg(target_os = "macos")]
                EditorFrameOutput::Surface(frame) => frame.frame_number,
            };
            if number >= SEEK_FRAME {
                video.send_if_modified(|time| record_first(time, Instant::now()));
            }
        }),
        None,
    )
    .await?;
    let open_ms = millis(opened);
    let pressed = Instant::now();
    let mut handle = editor
        .start_playback_with_handle(30, XY::new(640, 360), Some(0))
        .await
        .map_err(|error| format!("{error:?}"))?;
    let press_returned_ms = millis(pressed);
    let seek_start = Instant::now();
    if !handle.seek(SEEK_FRAME) {
        return Err("the seek found no playback".into());
    }
    let seek_call_returns_ms = millis(seek_start);
    tokio::time::timeout(Duration::from_secs(30), async {
        tokio::try_join!(playhead_rx.changed(), video_rx.changed())
    })
    .await
    .map_err(|_| "timed out waiting for the seek playhead and rendered frame")??;
    let playhead_at = playhead_rx.borrow().unwrap();
    let video_at = video_rx.borrow().unwrap();
    if playhead_at < seek_start || video_at < seek_start {
        return Err("playback reached the target before the seek was issued".into());
    }
    let seek_playhead_ms = playhead_at
        .saturating_duration_since(seek_start)
        .as_secs_f64()
        * 1000.0;
    let playing_ms = video_at.saturating_duration_since(pressed).as_secs_f64() * 1000.0;

    let stopping = Instant::now();
    handle.stop();
    while !matches!(*handle.receive_event().await, PlaybackEvent::Stop) {}
    let stop_ms = millis(stopping);
    editor.dispose().await;

    println!(
        "{}",
        serde_json::json!({
            "open_ms": open_ms,
            "press_returned_ms": press_returned_ms,
            "seek_call_returns_ms": seek_call_returns_ms,
            "seek_playhead_ms": seek_playhead_ms,
            "playing_ms": playing_ms,
            "stop_ms": stop_ms,
        })
    );
    Ok(())
}
