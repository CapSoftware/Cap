use cap_project::{
    CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration, synchronize_captions,
};
use std::{error::Error, time::Instant};

fn fixture(minutes: usize) -> ProjectConfiguration {
    if minutes == 0 {
        return ProjectConfiguration::default();
    }
    let seconds = minutes * 60;
    let segments = (0..seconds / 4)
        .map(|index| {
            let start = (index * 4) as f32;
            let text = "Here is how to record a video with Cap today";
            CaptionSegment {
                id: format!("caption-{index}"),
                start,
                end: start + 4.0,
                text: text.into(),
                words: text
                    .split_whitespace()
                    .enumerate()
                    .map(|(word, text)| {
                        let start = start + word as f32 * 0.4;
                        CaptionWord {
                            text: text.into(),
                            start,
                            end: start + 0.3,
                        }
                    })
                    .collect(),
                recording_clip: None,
            }
        })
        .collect();
    let mut config = ProjectConfiguration {
        captions: Some(CaptionsData {
            source_timed: true,
            segments,
            ..Default::default()
        }),
        timeline: Some(
            serde_json::from_value(serde_json::json!({
                "segments": [{"start": 0, "end": seconds, "timescale": 1.0, "recordingSegment": 0}],
                "zoomSegments": []
            }))
            .unwrap(),
        ),
        ..Default::default()
    };
    synchronize_captions(&mut config, &[seconds as f64]);
    assert_eq!(
        config.timeline.as_ref().unwrap().caption_segments.len(),
        seconds / 4
    );
    config
}

fn main() -> Result<(), Box<dyn Error>> {
    let minutes = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "60".into())
        .parse()?;
    let config = fixture(minutes);
    let project = tempfile::tempdir()?;
    let path = project.path().join("project-config.json");
    config.write(project.path())?;
    let mut samples = Vec::new();
    for _ in 0..31 {
        let start = Instant::now();
        config.write(project.path())?;
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    println!(
        "{minutes} min, {} bytes, median {:?}",
        path.metadata()?.len(),
        samples[15]
    );
    Ok(())
}
