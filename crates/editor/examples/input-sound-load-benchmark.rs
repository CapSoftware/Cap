use cap_editor::InputSounds;
use cap_project::{
    CursorClickEvent, CursorEvents, CursorMoveEvent, ProjectConfiguration, RecordingMeta,
    TimelineConfiguration,
};
use serde_json::json;
use std::{error::Error, hint::black_box, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let move_count = std::env::args()
        .nth(1)
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(36_000);
    let iterations = std::env::args()
        .nth(2)
        .map(|value| value.parse::<usize>())
        .transpose()?
        .unwrap_or(10);
    if move_count == 0 || iterations == 0 {
        return Err("move count and iterations must be positive".into());
    }

    let directory = tempfile::tempdir()?;
    let segment_dir = directory.path().join("segment-0");
    std::fs::create_dir_all(&segment_dir)?;
    let duration_secs = move_count as f64 / 60.0;
    let events = CursorEvents {
        moves: (0..move_count)
            .map(|index| CursorMoveEvent {
                active_modifiers: Vec::new(),
                cursor_id: "0".into(),
                time_ms: index as f64 * 1_000.0 / 60.0,
                x: (index % 1_920) as f64 / 1_920.0,
                y: (index % 1_080) as f64 / 1_080.0,
            })
            .collect(),
        clicks: (0..move_count / 300)
            .flat_map(|index| {
                [true, false].map(|down| CursorClickEvent {
                    active_modifiers: Vec::new(),
                    cursor_num: 0,
                    cursor_id: "0".into(),
                    time_ms: index as f64 * 5_000.0 + f64::from(u8::from(!down)) * 80.0,
                    down,
                })
            })
            .collect(),
    };
    let cursor_json = serde_json::to_vec(&events)?;
    std::fs::write(segment_dir.join("cursor.json"), &cursor_json)?;

    let mut meta: RecordingMeta = serde_json::from_value(json!({
        "pretty_name": "synthetic-input-sounds",
        "segments": [{
            "display": {"path": "segment-0/display.mp4", "fps": 30, "start_time": 0.0},
            "cursor": "segment-0/cursor.json"
        }],
        "cursors": {}
    }))?;
    meta.project_path = directory.path().to_path_buf();
    let studio = meta.studio_meta().unwrap();

    let mut project = ProjectConfiguration::default();
    project.cursor.click_sounds = true;
    project.timeline = Some(serde_json::from_value::<TimelineConfiguration>(json!({
        "segments": [{
            "recordingSegment": 0,
            "start": 0.0,
            "end": duration_secs,
            "timescale": 1.0
        }],
        "zoomSegments": []
    }))?);

    let load = || -> Result<(usize, u64), Box<dyn Error>> {
        let sounds = InputSounds::load(black_box(&project), black_box(&meta), black_box(studio))
            .ok_or("input sounds did not load")?;
        Ok((sounds.len(), sounds.fingerprint()))
    };
    let (len, fingerprint) = load()?;
    println!("moves,bytes,sample,ms_per_load,len,fingerprint");
    for _ in 0..3 {
        black_box(load()?);
    }
    for sample in 0..5 {
        let started = Instant::now();
        for _ in 0..iterations {
            black_box(load()?);
        }
        let elapsed = started.elapsed().as_secs_f64() * 1_000.0 / iterations as f64;
        println!(
            "{move_count},{},{sample},{elapsed:.6},{len},{fingerprint}",
            cursor_json.len()
        );
        assert_eq!(load()?, (len, fingerprint));
    }
    Ok(())
}
