use cap_project::{
    KeyPressEvent, KeyboardData, KeyboardEvents, KeyboardSettings, MANUAL_KEYBOARD_PREFIX,
    ProjectConfiguration, RecordingMeta, TimelineConfiguration, generate_project_keyboard_segments,
    manual_key_presses, synchronize_legacy_keyboard,
};
use serde_json::json;
use std::{
    collections::hash_map::DefaultHasher,
    error::Error,
    hash::{Hash, Hasher},
    hint::black_box,
    time::Instant,
};

fn capture(seconds: usize) -> KeyboardEvents {
    let mut presses = Vec::new();
    let mut press = |key: &str, time_ms: usize, down| {
        presses.push(KeyPressEvent {
            key: key.into(),
            key_code: key.into(),
            time_ms: time_ms as f64,
            down,
        });
    };
    for base in (0..seconds * 1000).step_by(10_000) {
        for (i, key) in ["c", "a", "p", "s"]
            .into_iter()
            .cycle()
            .take(24)
            .enumerate()
        {
            let time = base + 1500 + i * 250;
            press(key, time, true);
            press(key, time + 80, false);
        }
        press("LMeta", base + 8100, true);
        press("s", base + 8200, true);
        press("s", base + 8280, false);
        press("LMeta", base + 8350, false);
    }
    KeyboardEvents { presses }
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("case,events,segments,phase,sample,ns_per_call,fingerprint");
    for (name, seconds, show_typing, manual) in [
        ("shortcuts_1m", 60, false, true),
        ("shortcuts_10m", 600, false, true),
        ("shortcuts_30m", 1800, false, true),
        ("typing_10m", 600, true, true),
        ("manual_no_log", 0, false, true),
        ("generated_only_10m", 600, false, false),
    ] {
        let directory = tempfile::tempdir()?;
        let events = capture(seconds);
        if seconds > 0 {
            events.write_to_file(&directory.path().join("keyboard.bin"))?;
        }
        let mut meta: RecordingMeta = serde_json::from_value(json!({
            "pretty_name": "Keyboard sync benchmark",
            "segments": [{"display": {"path": "display.mp4", "fps": 30, "start_time": 0.0},
                          "keyboard": (seconds > 0).then_some("keyboard.bin")}],
            "cursors": {}
        }))?;
        meta.project_path = directory.path().to_path_buf();
        let settings = KeyboardSettings {
            enabled: true,
            show_typing,
            ..Default::default()
        };
        let mut timeline: TimelineConfiguration = serde_json::from_value(json!({
            "segments": [{"start": 0.0, "end": seconds.max(60), "timescale": 1.0}],
            "zoomSegments": []
        }))?;
        let mut segments = generate_project_keyboard_segments(&meta, &timeline, &settings)?;
        assert_eq!(
            segments.iter().filter(|s| s.display_text == "⌘S").count(),
            seconds / 10
        );
        if manual {
            segments.insert(
                0,
                serde_json::from_value(json!({
                    "id": format!("{MANUAL_KEYBOARD_PREFIX}0"), "start": 0.1, "end": 1.3,
                    "displayText": "⌘K", "keys": manual_key_presses("⌘K")
                }))?,
            );
        }
        let count = segments.len();
        timeline.keyboard_segments = segments;
        ProjectConfiguration {
            timeline: Some(timeline),
            keyboard: Some(KeyboardData { settings }),
            ..Default::default()
        }
        .write(directory.path())?;
        let mut project = meta.project_config();
        assert_eq!(
            project.timeline.as_ref().unwrap().keyboard_segments.len(),
            count
        );
        let expected = serde_json::to_vec(&project)?;
        let mut hash = DefaultHasher::new();
        expected.hash(&mut hash);
        for phase in ["sync", "load_and_sync"] {
            let iterations = if phase == "sync" && !manual {
                10_000
            } else {
                10
            };
            for sample in 0..9 {
                let start = Instant::now();
                for _ in 0..iterations {
                    if phase == "load_and_sync" {
                        project = black_box(&meta).project_config();
                    }
                    synchronize_legacy_keyboard(black_box(&meta), black_box(&mut project));
                    black_box(&project);
                }
                let ns = start.elapsed().as_nanos() as f64 / iterations as f64;
                assert_eq!(serde_json::to_vec(&project)?, expected);
                if sample >= 2 {
                    println!(
                        "{name},{},{count},{phase},{sample},{ns:.2},{}",
                        events.presses.len(),
                        hash.finish()
                    );
                }
            }
        }
    }
    Ok(())
}
