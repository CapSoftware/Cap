use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Instant,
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

    let seeking = Arc::new(OnceLock::<Instant>::new());
    let state_seek = Arc::clone(&seeking);
    let video_seek = Arc::clone(&seeking);
    let (playhead, mut playhead_rx) = tokio::sync::watch::channel(None);
    let (video, mut video_rx) = tokio::sync::watch::channel(None);
    let opened = Instant::now();
    let editor = EditorInstance::new(
        project,
        move |state| {
            if state.playhead_position >= SEEK_FRAME && state_seek.get().is_some() {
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
            if number > SEEK_FRAME && video_seek.get().is_some() {
                video.send_if_modified(|time| record_first(time, Instant::now()));
            }
        }),
        None,
    )
    .await?;
    let open_ms = millis(opened);
    let mut active = editor.playback_watch();
    let pressed = Instant::now();
    let mut handle = editor
        .start_playback_with_handle(30, XY::new(640, 360), Some(0))
        .await
        .map_err(|error| format!("{error:?}"))?;
    let press_returned_ms = millis(pressed);
    let seek_start = *seeking.get_or_init(Instant::now);
    if !editor.seek_playback(SEEK_FRAME).await {
        return Err("the seek found no playback".into());
    }
    let seek_call_returns_ms = millis(seek_start);
    let (playhead_at, video_at) = tokio::select! {
        result = async { tokio::try_join!(playhead_rx.changed(), video_rx.changed()) } => {
            result?;
            (playhead_rx.borrow().unwrap(), video_rx.borrow().unwrap())
        }
        _ = active.wait_for(|playing| !*playing) => return Err("playback stopped before video resumed".into()),
    };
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
