use std::{path::PathBuf, sync::Arc, time::Instant};

use cap_editor::{EditorInstance, PlaybackEvent};
use cap_project::XY;

const SEEK_FRAME: u32 = 15;

fn millis(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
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

    let opened = Instant::now();
    let editor = EditorInstance::new(project, |_| {}, Box::new(|_, _| {}), None).await?;
    let open_ms = millis(opened);

    let pressed = Instant::now();
    let press = tokio::spawn({
        let editor = Arc::clone(&editor);
        async move {
            let handle = editor
                .start_playback_with_handle(30, XY::new(640, 360), Some(0))
                .await;
            (handle, millis(pressed))
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let seeking = Instant::now();
    if !editor.seek_playback(SEEK_FRAME).await {
        return Err("the seek found no playback".into());
    }
    let seek_call_returns_ms = millis(seeking);

    let (handle, press_returned_ms) = press.await?;
    let mut handle = handle.map_err(|error| format!("{error:?}"))?;
    let mut seek_applied_ms = None;
    let playing_ms = loop {
        match *handle.receive_event().await {
            PlaybackEvent::Frame(frame) if frame >= SEEK_FRAME => match seek_applied_ms {
                None => seek_applied_ms = Some(millis(seeking)),
                Some(_) if frame > SEEK_FRAME => break millis(pressed),
                Some(_) => {}
            },
            PlaybackEvent::Stop => return Err("playback stopped before it ran".into()),
            _ => {}
        }
    };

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
            "seek_applied_ms": seek_applied_ms,
            "playing_ms": playing_ms,
            "stop_ms": stop_ms,
        })
    );
    Ok(())
}
