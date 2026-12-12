#[path = "../src/app_windows/keyboard_initialization.rs"]
mod keyboard_initialization;

use cap_project::{KeyPressEvent, KeyboardEvents, ProjectConfiguration, RecordingMeta};
use keyboard_initialization::initialize;
use serde_json::json;

fn fixture() -> (tempfile::TempDir, RecordingMeta, ProjectConfiguration) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("recording-meta.json"),
        serde_json::to_vec(&json!({
            "pretty_name": "Keyboard recording",
            "segments": [{
                "display": {"path": "display.mp4", "fps": 60, "start_time": 0.1},
                "keyboard": "keyboard.bin"
            }],
            "cursors": {},
            "status": {"status": "Complete"}
        }))
        .unwrap(),
    )
    .unwrap();
    KeyboardEvents {
        presses: vec![
            KeyPressEvent {
                key: "LMeta".into(),
                key_code: "LMeta".into(),
                time_ms: 600.0,
                down: true,
            },
            KeyPressEvent {
                key: "a".into(),
                key_code: "A".into(),
                time_ms: 600.0,
                down: true,
            },
            KeyPressEvent {
                key: "a".into(),
                key_code: "A".into(),
                time_ms: 700.0,
                down: false,
            },
            KeyPressEvent {
                key: "LMeta".into(),
                key_code: "LMeta".into(),
                time_ms: 700.0,
                down: false,
            },
        ],
    }
    .write_to_file(&dir.path().join("keyboard.bin"))
    .unwrap();
    let meta = RecordingMeta::load_for_project(dir.path()).unwrap();
    let project = serde_json::from_value(json!({
        "timeline": {
            "segments": [{"recordingSegment": 0, "start": 0.0, "end": 3.0, "timescale": 1.0}],
            "zoomSegments": [],
            "keyboardSegments": []
        }
    }))
    .unwrap();
    (dir, meta, project)
}

#[test]
fn opening_a_recording_initializes_keys_without_enabling_the_overlay() {
    let (dir, meta, mut project) = fixture();
    assert!(initialize(&meta, &mut project).unwrap());
    assert!(!project.keyboard.as_ref().unwrap().settings.enabled);
    let segments = &project.timeline.as_ref().unwrap().keyboard_segments;
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].display_text, "⌘A");
    assert!((segments[0].start - 0.4).abs() < 1e-6);
    let initialized = serde_json::to_value(&project).unwrap();
    project.write(dir.path()).unwrap();
    let mut reopened =
        serde_json::from_slice(&std::fs::read(dir.path().join("project-config.json")).unwrap())
            .unwrap();
    assert!(!initialize(&meta, &mut reopened).unwrap());
    assert_eq!(serde_json::to_value(reopened).unwrap(), initialized);
}

#[test]
fn existing_keyboard_settings_are_preserved() {
    let (_dir, meta, mut project) = fixture();
    project.keyboard = Some(
        serde_json::from_value(json!({
            "settings": {"enabled": true, "size": 72, "lingerDuration": 0.2}
        }))
        .unwrap(),
    );
    let settings = serde_json::to_value(&project.keyboard).unwrap();
    assert!(initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(&project.keyboard).unwrap(), settings);
    let segments = &project.timeline.as_ref().unwrap().keyboard_segments;
    assert!((segments[0].end - 0.7).abs() < 1e-6);
}

#[test]
fn typing_filtered_out_by_default_leaves_the_project_unchanged() {
    let (dir, meta, mut project) = fixture();
    let mut events = KeyboardEvents::load_from_file(&dir.path().join("keyboard.bin")).unwrap();
    events.presses.retain(|event| event.key != "LMeta");
    events
        .write_to_file(&dir.path().join("keyboard.bin"))
        .unwrap();
    let original = serde_json::to_value(&project).unwrap();
    assert!(!initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}

#[test]
fn typing_is_initialized_when_the_project_explicitly_shows_it() {
    let (dir, meta, mut project) = fixture();
    let mut events = KeyboardEvents::load_from_file(&dir.path().join("keyboard.bin")).unwrap();
    events.presses.retain(|event| event.key != "LMeta");
    events
        .write_to_file(&dir.path().join("keyboard.bin"))
        .unwrap();
    let keyboard = project.keyboard.get_or_insert_with(Default::default);
    keyboard.settings.show_typing = true;
    assert!(initialize(&meta, &mut project).unwrap());
    let segments = &project.timeline.as_ref().unwrap().keyboard_segments;
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].display_text, "a");
}

#[test]
fn edited_segments_are_preserved_without_reading_the_capture_again() {
    let (dir, meta, mut project) = fixture();
    project.timeline.as_mut().unwrap().keyboard_segments = serde_json::from_value(json!([{
        "id": "edited-key", "start": 1.0, "end": 2.0, "displayText": "Edited"
    }]))
    .unwrap();
    std::fs::write(dir.path().join("keyboard.bin"), b"corrupt").unwrap();
    let original = serde_json::to_value(&project).unwrap();
    assert!(!initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}

#[test]
fn empty_recorded_input_leaves_the_project_unchanged() {
    let (dir, meta, mut project) = fixture();
    KeyboardEvents::default()
        .write_to_file(&dir.path().join("keyboard.bin"))
        .unwrap();
    let original = serde_json::to_value(&project).unwrap();
    assert!(!initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}

#[test]
fn corrupt_recorded_input_reports_an_error_without_changing_the_project() {
    let (dir, meta, mut project) = fixture();
    std::fs::write(dir.path().join("keyboard.bin"), b"corrupt").unwrap();
    let original = serde_json::to_value(&project).unwrap();
    assert!(initialize(&meta, &mut project).is_err());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}

#[test]
fn recordings_without_keyboard_capture_are_not_initialized() {
    let (_dir, mut meta, mut project) = fixture();
    let cap_project::RecordingMetaInner::Studio(studio) = &mut meta.inner else {
        panic!("expected a Studio recording");
    };
    let cap_project::StudioRecordingMeta::MultipleSegments { inner } = studio.as_mut() else {
        panic!("expected a segmented recording");
    };
    inner.segments[0].keyboard = None;
    let original = serde_json::to_value(&project).unwrap();
    assert!(!initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}

#[test]
fn projects_without_a_timeline_are_not_initialized() {
    let (_dir, meta, mut project) = fixture();
    project.timeline = None;
    let original = serde_json::to_value(&project).unwrap();
    assert!(!initialize(&meta, &mut project).unwrap());
    assert_eq!(serde_json::to_value(project).unwrap(), original);
}
