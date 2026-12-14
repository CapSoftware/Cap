use cap_project::{ProjectConfiguration, TimelineFrameMapping};
use serde_json::json;
use std::{error::Error, hint::black_box, time::Instant};

const FPS: f64 = 60.0;
const FRAMES: usize = 36_000;

fn project(
    clips: usize,
    titles: usize,
    hidden_clip: Option<usize>,
) -> Result<ProjectConfiguration, Box<dyn Error>> {
    let segments: Vec<_> = (0..clips)
        .map(|index| {
            json!({
                "start": index as f64 * 60.0,
                "end": (index + 1) as f64 * 60.0,
                "timescale": 1.0,
                "recordingSegment": 0,
                "hideCursor": hidden_clip == Some(index),
            })
        })
        .collect();
    let text_segments: Vec<_> = (0..titles)
        .map(|index| {
            let start = index as f64 * 90.0;
            json!({ "start": start, "end": start + 2.5, "layout": "fullscreen" })
        })
        .collect();
    Ok(serde_json::from_value(json!({
        "timeline": {
            "segments": segments,
            "zoomSegments": [],
            "textSegments": text_segments,
        }
    }))?)
}

fn mapping_checksum(mapping: Option<TimelineFrameMapping<'_>>) -> f64 {
    match mapping {
        Some(TimelineFrameMapping::Single { source, output_end }) => {
            source.source_time + output_end
        }
        Some(TimelineFrameMapping::Transition {
            progress,
            output_end,
            ..
        }) => progress + output_end,
        Some(TimelineFrameMapping::Hold { output_end, .. }) => output_end,
        None => -1.0,
    }
}

fn frame_loop(project: &ProjectConfiguration) -> f64 {
    let mut checksum = 0.0;
    for frame in 0..FRAMES {
        let time = frame as f64 / FPS;
        checksum += mapping_checksum(project.timeline.as_ref().unwrap().get_frame_mapping(time));
        checksum += project.cursor_visibility_at(time);
    }
    checksum
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("case,clips,titles,hidden_clip,sample,total_ms,checksum");
    for (case, clips, titles, hidden_clip) in [
        ("no-title", 60, 0, None),
        ("one-title", 60, 1, None),
        ("one-title-hidden-clip", 60, 1, Some(7)),
        ("four-titles-hidden-clip", 60, 4, Some(7)),
    ] {
        let project = project(clips, titles, hidden_clip)?;
        let timeline = project.timeline.as_ref().unwrap();
        assert!(timeline.get_frame_mapping(1.0).is_some());
        for sample in 0..5 {
            let started = Instant::now();
            let checksum = black_box(frame_loop(black_box(&project)));
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            println!(
                "{case},{clips},{titles},{},{sample},{elapsed:.3},{checksum:.6}",
                hidden_clip.is_some(),
            );
        }
    }
    Ok(())
}
