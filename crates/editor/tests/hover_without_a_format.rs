use std::{path::Path, sync::atomic::AtomicBool, time::Duration};

use cap_project::{CursorEvents, CursorMoveEvent};

fn blank_the_pictures(path: &Path) {
    let mut file = std::fs::read(path).unwrap();
    let mut at = 0;
    let mut blanked = false;
    while at + 8 <= file.len() {
        let size = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        assert!(size >= 8, "box size {size}");
        if &file[at + 4..at + 8] == b"mdat" {
            file[at + 8..at + size].fill(0);
            blanked = true;
        }
        at += size;
    }
    assert!(blanked);
    std::fs::write(path, file).unwrap();
}

// Runs in a process of its own.
#[test]
fn a_recording_without_a_readable_picture_fails_the_analysis_only() {
    ffmpeg::init().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let display = directory.path().join("display.mp4");
    cap_enc_ffmpeg::standin::write_black_standin(
        &display,
        640,
        360,
        30,
        Duration::from_secs(1),
        &["libx264"],
    )
    .unwrap();
    let cursor = CursorEvents {
        moves: vec![CursorMoveEvent {
            active_modifiers: Vec::new(),
            cursor_id: "0".into(),
            time_ms: 0.0,
            x: 0.5,
            y: 0.5,
        }],
        ..Default::default()
    };
    let analyze = || {
        cap_editor::hover_analysis::analyze(
            &display,
            &cursor,
            0.0,
            &AtomicBool::new(false),
            &|| false,
            &mut |_| {},
        )
    };
    assert_eq!(analyze(), Ok(Some(Vec::new())));

    blank_the_pictures(&display);
    assert_eq!(
        analyze(),
        Err("video has no known pixel format".to_string())
    );
}
