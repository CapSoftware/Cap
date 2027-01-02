use super::*;
use crate::{KeyboardData, KeyboardSettings, KeyboardTrackSegment};

fn press(key: &str, time_ms: f64, down: bool) -> KeyPressEvent {
    KeyPressEvent {
        key: key.to_string(),
        key_code: key.to_string(),
        time_ms,
        down,
    }
}

fn click(time_ms: f64, down: bool) -> CursorClickEvent {
    CursorClickEvent {
        active_modifiers: Vec::new(),
        cursor_num: 0,
        cursor_id: "0".into(),
        time_ms,
        down,
    }
}

fn shown(start: f64, end: f64) -> KeyboardTrackSegment {
    serde_json::from_value(serde_json::json!({
        "id": format!("kb-{start}"), "start": start, "end": end, "displayText": "x"
    }))
    .unwrap()
}

fn project(timeline: serde_json::Value, keys: bool, clicks: bool) -> ProjectConfiguration {
    let mut project: ProjectConfiguration =
        serde_json::from_value(serde_json::json!({ "timeline": timeline })).unwrap();
    project.keyboard = Some(KeyboardData {
        settings: KeyboardSettings {
            enabled: true,
            key_sounds: keys,
            ..Default::default()
        },
    });
    project.cursor.click_sounds = clicks;
    project
}

fn cut_and_sped_timeline() -> serde_json::Value {
    serde_json::json!({
        "segments": [
            { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
            { "start": 4.0, "end": 6.0, "timescale": 2.0, "recordingSegment": 0,
              "speedAudioMode": "maintainPitch" },
            { "start": 1.0, "end": 2.0, "timescale": 0.5, "recordingSegment": 1,
              "speedAudioMode": "maintainPitch" }
        ],
        "zoomSegments": []
    })
}

fn key_times(events: &[InputSoundEvent], want_down: bool) -> Vec<f64> {
    events
        .iter()
        .filter_map(|event| match event.kind {
            InputSoundKind::Key { down, .. } if down == want_down => Some(event.time),
            _ => None,
        })
        .collect()
}

#[test]
fn off_by_default_and_for_old_projects() {
    let project: ProjectConfiguration = serde_json::from_value(serde_json::json!({
        "timeline": cut_and_sped_timeline(),
        "keyboard": { "settings": { "enabled": true, "showModifiers": false } },
        "cursor": { "size": 120 }
    }))
    .unwrap();
    let settings = &project.keyboard.as_ref().unwrap().settings;
    assert!(!settings.key_sounds);
    assert_eq!(settings.key_sound_type, crate::KeySoundType::Mechanical);
    assert_eq!(settings.key_sound_volume, crate::DEFAULT_INPUT_SOUND_VOLUME);
    assert!(!settings.show_modifiers);
    assert!(!project.cursor.click_sounds);
    assert_eq!(
        project.cursor.click_sound_type,
        crate::ClickSoundType::Mouse
    );
    assert_eq!(project.cursor.size, 120);

    let keyboard = KeyboardEvents {
        presses: vec![press("a", 500.0, true), press("a", 560.0, false)],
    };
    let clicks = [click(500.0, true), click(580.0, false)];
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    assert!(input_sound_events(&project, &takes).is_empty());
    assert!(input_sound_events(&ProjectConfiguration::default(), &takes).is_empty());
}

#[test]
fn settings_round_trip_through_json() {
    let mut project = ProjectConfiguration {
        keyboard: Some(KeyboardData {
            settings: KeyboardSettings {
                key_sounds: true,
                key_sound_type: crate::KeySoundType::Typewriter,
                key_sound_volume: 0.25,
                ..Default::default()
            },
        }),
        ..Default::default()
    };
    project.cursor.click_sounds = true;
    project.cursor.click_sound_type = crate::ClickSoundType::Trackpad;
    project.cursor.click_sound_volume = 0.8;
    let json = serde_json::to_value(&project).unwrap();
    assert_eq!(json["keyboard"]["settings"]["keySoundType"], "typewriter");
    assert_eq!(json["cursor"]["clickSoundType"], "trackpad");
    let back: ProjectConfiguration = serde_json::from_value(json).unwrap();
    let settings = back.keyboard.unwrap().settings;
    assert!(settings.key_sounds);
    assert_eq!(settings.key_sound_type, crate::KeySoundType::Typewriter);
    assert_eq!(settings.key_sound_volume, 0.25);
    assert!(back.cursor.click_sounds);
    assert_eq!(
        back.cursor.click_sound_type,
        crate::ClickSoundType::Trackpad
    );
    assert_eq!(back.cursor.click_sound_volume, 0.8);
}

#[test]
fn presses_follow_cuts_speed_and_clip_order() {
    let mut project = project(cut_and_sped_timeline(), true, true);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.0, 10.0)];
    let offset = 0.25;
    let first = KeyboardEvents {
        presses: [1.0, 3.0, 5.0]
            .into_iter()
            .flat_map(|secs| {
                let ms = (secs + offset) * 1000.0;
                [press("a", ms, true), press("a", ms + 40.0, false)]
            })
            .collect(),
    };
    let second = KeyboardEvents {
        presses: vec![press("b", 1_500.0, true), press("b", 1_540.0, false)],
    };
    let first_clicks = [
        click(1_000.0, true),
        click(3_000.0, true),
        click(5_000.0, true),
    ];
    let takes = [
        InputSoundTake {
            keyboard: &first,
            keyboard_offset_secs: offset,
            clicks: &first_clicks,
        },
        InputSoundTake {
            keyboard: &second,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        },
    ];
    let events = input_sound_events(&project, &takes);
    let downs = key_times(&events, true);
    let ups = key_times(&events, false);
    let expected_downs = [1.0, 2.0 + 1.0 / 2.0, 3.0 + 0.5 / 0.5];
    assert_eq!(downs.len(), expected_downs.len());
    for (got, want) in downs.iter().zip(expected_downs) {
        assert!((got - want).abs() < 1e-9, "{got} vs {want}");
    }
    let expected_ups = [1.04, 2.5 + 0.02, 4.0 + 0.08];
    for (got, want) in ups.iter().zip(expected_ups) {
        assert!((got - want).abs() < 1e-9, "{got} vs {want}");
    }
    let clicks: Vec<f64> = events
        .iter()
        .filter(|event| matches!(event.kind, InputSoundKind::Click { .. }))
        .map(|event| event.time)
        .collect();
    assert_eq!(clicks, vec![1.0, 2.5]);
    assert!(events.windows(2).all(|pair| pair[0].time <= pair[1].time));

    for event in &events {
        let (source, segment) = project.get_segment_time(event.time).unwrap();
        let recorded = match (event.kind, segment.recording_clip) {
            (InputSoundKind::Key { .. }, 0) => source + offset,
            _ => source,
        };
        let matches_input = takes[segment.recording_clip as usize]
            .keyboard
            .presses
            .iter()
            .map(|press| press.time_ms / 1000.0)
            .chain(
                takes[segment.recording_clip as usize]
                    .clicks
                    .iter()
                    .map(|click| click.time_ms / 1000.0),
            )
            .any(|time| (time - recorded).abs() < 1e-6);
        assert!(matches_input, "{event:?} does not land on its source frame");
    }
}

#[test]
fn key_sounds_play_only_where_the_keyboard_track_shows_keys() {
    let mut project = project(cut_and_sped_timeline(), true, false);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.9, 1.2)];
    let keyboard = KeyboardEvents {
        presses: vec![
            press("LShift", 800.0, true),
            press("a", 1_000.0, true),
            press("LShift", 1_050.0, false),
            press("a", 1_080.0, false),
            press("b", 1_500.0, true),
            press("b", 1_560.0, false),
        ],
    };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let events = input_sound_events(&project, &takes);
    assert_eq!(
        events.iter().map(|event| event.kind).collect::<Vec<_>>(),
        vec![
            InputSoundKind::Key {
                class: KeySoundClass::Letter,
                down: true
            },
            InputSoundKind::Key {
                class: KeySoundClass::Letter,
                down: false
            },
        ]
    );

    project.keyboard.as_mut().unwrap().settings.enabled = false;
    assert!(input_sound_events(&project, &takes).is_empty());
}

#[test]
fn hidden_cursor_mutes_clicks() {
    let mut project = project(cut_and_sped_timeline(), false, true);
    let clicks = [click(500.0, true), click(560.0, false)];
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    assert_eq!(input_sound_events(&project, &takes).len(), 2);
    project.cursor.hide = true;
    assert!(input_sound_events(&project, &takes).is_empty());
}

#[test]
fn transitions_and_holds_match_the_keyboard_track() {
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 3.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 5.0, "end": 9.0, "timescale": 1.5, "recordingSegment": 0,
                  "speedAudioMode": "maintainPitch" }
            ],
            "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 0.5 }],
            "zoomSegments": [],
            "textSegments": [{ "start": 1.0, "end": 2.25, "layout": "fullscreen" }]
        }),
        true,
        false,
    );
    let presses = (0..90)
        .flat_map(|index| {
            let ms = index as f64 * 100.0 + 37.0;
            [press("k", ms, true), press("k", ms + 30.0, false)]
        })
        .collect();
    let keyboard = KeyboardEvents { presses };
    // Plain letters are typing, which new projects hide; show it.
    let settings = KeyboardSettings {
        show_modifiers: true,
        show_typing: true,
        ..Default::default()
    };
    let timeline = project.timeline.clone().unwrap();
    let track =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], &timeline, &settings);
    assert!(!track.is_empty());
    let mut shown_times: Vec<f64> = track
        .iter()
        .flat_map(|segment| {
            segment
                .keys
                .iter()
                .map(move |key| segment.start + key.time_offset / 1000.0)
        })
        .collect();
    shown_times.sort_by(f64::total_cmp);
    project.timeline.as_mut().unwrap().keyboard_segments = track;
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let downs = key_times(&input_sound_events(&project, &takes), true);
    assert_eq!(downs.len(), shown_times.len());
    for (sound, shown) in downs.iter().zip(&shown_times) {
        assert!((sound - shown).abs() < 1e-6, "{sound} vs {shown}");
    }
}

#[test]
fn events_are_deterministic_and_vary_per_press() {
    let mut project = project(cut_and_sped_timeline(), true, true);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.0, 10.0)];
    let keyboard = KeyboardEvents {
        presses: (0..20)
            .flat_map(|index| {
                let ms = 100.0 + index as f64 * 80.0;
                [press("a", ms, true), press("a", ms + 30.0, false)]
            })
            .collect(),
    };
    let clicks = [click(100.0, true), click(150.0, false)];
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    let first = input_sound_events(&project, &takes);
    let second = input_sound_events(&project, &takes);
    assert_eq!(first, second);
    let mut seeds: Vec<u64> = first.iter().map(|event| event.seed).collect();
    seeds.sort_unstable();
    seeds.dedup();
    assert_eq!(seeds.len(), first.len());
}

#[test]
fn keys_are_classed_and_placed_across_the_keyboard() {
    assert_eq!(KeySoundClass::of("Space"), KeySoundClass::Space);
    assert_eq!(KeySoundClass::of("Enter"), KeySoundClass::Enter);
    assert_eq!(KeySoundClass::of("Backspace"), KeySoundClass::Backspace);
    assert_eq!(KeySoundClass::of("LShift"), KeySoundClass::Modifier);
    assert_eq!(KeySoundClass::of("Meta"), KeySoundClass::Modifier);
    assert_eq!(KeySoundClass::of("a"), KeySoundClass::Letter);
    assert!(key_pan("Q") < key_pan("P"));
    assert!(key_pan("LShift") < 0.0 && key_pan("Enter") > 0.0);
    assert!(key_pan("Space").abs() < 0.05);
    assert_eq!(key_pan("SomethingElse"), 0.0);
    for code in ["Grave", "Q", "A", "Z", "Backspace", "RShift", "Right"] {
        assert!(key_pan(code).abs() <= 0.35);
    }
}

#[test]
fn muted_clips_stay_silent_and_clip_volume_carries_over() {
    let mut project = project(cut_and_sped_timeline(), true, true);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.0, 10.0)];
    let keyboard = KeyboardEvents {
        presses: vec![press("a", 1_000.0, true), press("a", 5_000.0, true)],
    };
    let clicks = [click(1_000.0, true), click(5_000.0, true)];
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    {
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[0].speed_audio_mode = Some(crate::ClipSpeedAudioMode::Mute);
        timeline.segments[1].volume = Some(0.5);
    }
    let events = input_sound_events(&project, &takes);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| (event.time - 2.5).abs() < 1e-9));
    assert!(events.iter().all(|event| event.gain == 0.5));

    // A sped-up clip is silent unless its audio was kept, as its own sound
    // is, and so is a clip faster than audio can follow.
    project.timeline.as_mut().unwrap().segments[1].speed_audio_mode = None;
    assert!(input_sound_events(&project, &takes).is_empty());
    {
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments[1].speed_audio_mode = Some(crate::ClipSpeedAudioMode::MatchSpeed);
        timeline.segments[1].timescale = 16.0;
    }
    assert!(input_sound_events(&project, &takes).is_empty());
}

#[test]
fn a_split_keeps_a_held_key_and_a_cut_drops_its_release() {
    let keyboard = KeyboardEvents {
        presses: vec![press("a", 1000.0, true), press("a", 1080.0, false)],
    };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let events_for = |segments: serde_json::Value| {
        let mut project = project(
            serde_json::json!({ "segments": segments, "zoomSegments": [] }),
            true,
            false,
        );
        project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.0, 3.0)];
        input_sound_events(&project, &takes)
    };
    let whole = events_for(serde_json::json!([
        { "start": 0.0, "end": 3.0, "timescale": 1.0, "recordingSegment": 0 }
    ]));
    let split = events_for(serde_json::json!([
        { "start": 0.0, "end": 1.04, "timescale": 1.0, "recordingSegment": 0 },
        { "start": 1.04, "end": 3.0, "timescale": 1.0, "recordingSegment": 0 }
    ]));
    assert_eq!(key_times(&whole, true).len(), 1);
    assert_eq!(key_times(&whole, false).len(), 1);
    // Splitting without removing anything sounds exactly the same.
    assert_eq!(split.len(), whole.len());
    for (a, b) in split.iter().zip(&whole) {
        assert!((a.time - b.time).abs() < 1e-9);
        assert_eq!(a.kind, b.kind);
    }
    // Cutting out the moment between press and release drops the release.
    let cut = events_for(serde_json::json!([
        { "start": 0.0, "end": 1.04, "timescale": 1.0, "recordingSegment": 0 },
        { "start": 1.06, "end": 3.0, "timescale": 1.0, "recordingSegment": 0 }
    ]));
    assert_eq!(key_times(&cut, true).len(), 1);
    assert!(key_times(&cut, false).is_empty());
}

#[test]
fn a_clip_that_hides_the_cursor_hides_its_clicks() {
    let clicks = [
        click(500.0, true),
        click(560.0, false),
        click(3500.0, true),
        click(3560.0, false),
    ];
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 2.0, "end": 5.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "zoomSegments": []
        }),
        false,
        true,
    );
    assert_eq!(input_sound_events(&project, &takes).len(), 4);
    project.timeline.as_mut().unwrap().segments[1].hide_cursor = Some(true);
    let events = input_sound_events(&project, &takes);
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|event| event.time < 1.0));
}

#[test]
fn click_gain_follows_cursor_fades_across_a_hold_and_transition() {
    let project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 2.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0, "hideCursor": true },
                { "start": 4.0, "end": 6.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 0.5 }],
            "textSegments": [{"start": 0.5, "end": 1.5, "layout": "fullscreen"}],
            "zoomSegments": []
        }),
        false,
        true,
    );
    let half_fade = crate::CLIP_CURSOR_FADE_SECS * 500.0;
    let clicks = [
        click(250.0, true),
        click(2000.0 + half_fade, true),
        click(3000.0, false),
        click(4000.0 - half_fade, true),
        click(4500.0, false),
    ];
    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &KeyboardEvents::default(),
            keyboard_offset_secs: 0.0,
            clicks: &clicks,
        }],
    );
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].gain, 1.0);
    assert_eq!(events[1].gain, 0.5);
    assert_eq!(events[2].gain, 0.5);
    assert_eq!(events[3].gain, 1.0);
    for event in events {
        assert_eq!(event.gain, project.cursor_visibility_at(event.time) as f32);
    }
}

#[test]
fn a_transition_never_sounds_a_release_before_its_press() {
    let keyboard = KeyboardEvents {
        presses: vec![press("a", 1900.0, true), press("a", 2100.0, false)],
    };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 2.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "transitions": [{ "segmentIndex": 1, "type": "cross-fade", "duration": 0.5 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shown(0.0, 4.0)];
    let events = input_sound_events(&project, &takes);
    let downs = key_times(&events, true);
    let ups = key_times(&events, false);
    assert_eq!(downs.len(), 1);
    for up in ups {
        assert!(
            up >= downs[0],
            "release at {up} before press at {}",
            downs[0]
        );
    }
}

#[test]
fn a_style_segment_that_hides_or_shows_the_cursor_gates_its_clicks() {
    let clicks = [click(1_000.0, true), click(3_000.0, true)];
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &clicks,
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 5.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        false,
        true,
    );
    let mut hidden = project.cursor.clone();
    hidden.hide = true;
    project.timeline.as_mut().unwrap().style_segments = vec![crate::StyleSegment {
        start: 2.0,
        end: 4.0,
        overrides: crate::StyleOverrides {
            cursor: Some(hidden),
            ..Default::default()
        },
        ..Default::default()
    }];
    let times: Vec<f64> = input_sound_events(&project, &takes)
        .iter()
        .map(|event| event.time)
        .collect();
    assert_eq!(times, vec![1.0]);

    // The other way round: hidden everywhere but shown in the segment.
    project.cursor.hide = true;
    let timeline = project.timeline.as_mut().unwrap();
    let cursor = timeline.style_segments[0]
        .overrides
        .cursor
        .as_mut()
        .unwrap();
    cursor.hide = false;
    let times: Vec<f64> = input_sound_events(&project, &takes)
        .iter()
        .map(|event| event.time)
        .collect();
    assert_eq!(times, vec![3.0]);
}

#[test]
fn keys_added_by_hand_sound_as_their_text_strikes_them() {
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let mut shortcut = shown(2.0, 3.0);
    shortcut.id = format!("{}1", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    shortcut.display_text = "⌘K".into();
    shortcut.keys = crate::keyboard::manual_key_presses("⌘K");
    let mut typed = shown(5.0, 6.0);
    typed.id = format!("{}2", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    typed.display_text = "hi".into();
    typed.keys = crate::keyboard::manual_key_presses("hi");
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shortcut, typed];

    let events = input_sound_events(&project, &takes);
    let downs: Vec<(f64, KeySoundClass)> = events
        .iter()
        .filter_map(|event| match event.kind {
            InputSoundKind::Key { class, down: true } => Some((event.time, class)),
            _ => None,
        })
        .collect();
    // ⌘ goes down at the start with K a beat behind; "hi" one key at a time.
    assert_eq!(downs.len(), 4);
    assert!((downs[0].0 - 2.0).abs() < 1e-9 && downs[0].1 == KeySoundClass::Modifier);
    assert!((downs[1].0 - 2.07).abs() < 1e-9 && downs[1].1 == KeySoundClass::Letter);
    assert!((downs[2].0 - 5.0).abs() < 1e-9 && (downs[3].0 - 5.11).abs() < 1e-9);
    assert_eq!(key_times(&events, false).len(), 4);

    // A recorded segment of the same text makes no sound of its own.
    project.timeline.as_mut().unwrap().keyboard_segments[0].id = "kb-1".into();
    assert_eq!(
        key_times(&input_sound_events(&project, &takes), true).len(),
        2
    );
}

#[test]
fn a_key_added_by_hand_sounds_only_its_own_keys_over_recorded_typing() {
    let keyboard = KeyboardEvents {
        presses: vec![press("a", 2_200.0, true), press("a", 2_260.0, false)],
    };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let mut shortcut = shown(2.0, 3.0);
    shortcut.id = format!("{}0", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    shortcut.display_text = "⌘K".into();
    shortcut.keys = crate::keyboard::manual_key_presses("⌘K");
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shortcut];
    let downs = key_times(&input_sound_events(&project, &takes), true);
    assert_eq!(downs.len(), 2, "{downs:?}");
    assert!(downs.iter().all(|time| (*time - 2.2).abs() > 1e-6));
}

#[test]
fn a_function_key_shortcut_added_by_hand_sounds_once_per_key() {
    let keyboard = KeyboardEvents { presses: vec![] };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let mut shortcut = shown(2.0, 3.0);
    shortcut.id = format!("{}0", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    shortcut.display_text = crate::keyboard::manual_key_text("ctrl F5");
    shortcut.keys = crate::keyboard::manual_key_presses(&shortcut.display_text);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shortcut];
    let events = input_sound_events(&project, &takes);
    // Control, then F5 once: two presses and two releases.
    assert_eq!(key_times(&events, true).len(), 2);
    assert_eq!(key_times(&events, false).len(), 2);
}

#[test]
fn a_joined_character_typed_by_hand_sounds_once() {
    let keyboard = KeyboardEvents { presses: vec![] };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let mut typed = shown(1.0, 3.0);
    typed.id = format!("{}1", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    typed.display_text = "a👍🏽b".into();
    typed.keys = crate::keyboard::manual_key_presses("a👍🏽b");
    assert_eq!(typed.keys.len(), 4);
    project.timeline.as_mut().unwrap().keyboard_segments = vec![typed];

    let events = input_sound_events(&project, &takes);
    let downs = key_times(&events, true);
    // "a", the thumb (its skin tone silent), then "b".
    assert_eq!(downs.len(), 3, "{downs:?}");
    assert!((downs[0] - 1.0).abs() < 1e-9);
    assert!((downs[1] - 1.11).abs() < 1e-9);
    assert!((downs[2] - 1.33).abs() < 1e-9);
    assert_eq!(key_times(&events, false).len(), 3);
}

#[test]
fn typing_hidden_under_a_shortcut_stays_silent() {
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let presses = vec![
        press("LMeta", 980.0, true),
        press("K", 1000.0, true),
        press("K", 1060.0, false),
        press("LMeta", 1100.0, false),
        press("LShift", 1450.0, true),
        press("A", 1500.0, true),
        press("A", 1540.0, false),
        press("LShift", 1560.0, false),
        press("B", 1700.0, true),
        press("B", 1740.0, false),
    ];
    let keyboard = KeyboardEvents { presses };
    let settings = project.keyboard.as_ref().unwrap().settings.clone();
    assert!(!settings.show_typing);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.keyboard_segments =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], timeline, &settings);
    assert_eq!(timeline.keyboard_segments.len(), 1);
    let segment = &timeline.keyboard_segments[0];
    assert!(
        segment.start < 1.5 && segment.end > 1.7,
        "the label covers the typing"
    );

    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert_eq!(key_times(&events, true), [0.98, 1.0]);
    assert_eq!(key_times(&events, false), [1.06, 1.1]);

    project.keyboard.as_mut().unwrap().settings.show_typing = true;
    let typing = KeyboardSettings {
        show_typing: true,
        ..settings
    };
    let timeline = project.timeline.as_mut().unwrap();
    timeline.keyboard_segments =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], timeline, &typing);
    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert!(key_times(&events, true).len() > 2, "shown typing sounds");
}

#[test]
fn a_shortcut_whose_label_waits_for_the_one_before_still_sounds() {
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let presses = vec![
        press("LMeta", 950.0, true),
        press("C", 1000.0, true),
        press("C", 1050.0, false),
        press("V", 1200.0, true),
        press("V", 1250.0, false),
        press("LMeta", 1300.0, false),
    ];
    let keyboard = KeyboardEvents { presses };
    let settings = project.keyboard.as_ref().unwrap().settings.clone();
    assert!(!settings.show_typing);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.keyboard_segments =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], timeline, &settings);
    assert_eq!(timeline.keyboard_segments.len(), 2);
    let paste = &timeline.keyboard_segments[1];
    assert!(paste.start > 1.2, "the second label waits for the first");
    assert_eq!(paste.keys[0].time_offset, 0.0);

    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert_eq!(key_times(&events, true), [0.95, 1.0, 1.2]);
    assert_eq!(key_times(&events, false), [1.05, 1.25, 1.3]);
}

#[test]
fn hidden_typing_just_before_a_waiting_shortcut_stays_silent() {
    let mut project = project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let presses = vec![
        press("LMeta", 950.0, true),
        press("C", 1000.0, true),
        press("C", 1050.0, false),
        press("LMeta", 1100.0, false),
        press("V", 1150.0, true),
        press("V", 1170.0, false),
        press("LMeta", 1180.0, true),
        press("V", 1200.0, true),
        press("V", 1250.0, false),
        press("LMeta", 1300.0, false),
    ];
    let keyboard = KeyboardEvents { presses };
    let settings = project.keyboard.as_ref().unwrap().settings.clone();
    assert!(!settings.show_typing);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.keyboard_segments =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], timeline, &settings);
    assert_eq!(timeline.keyboard_segments.len(), 2);
    assert!(timeline.keyboard_segments[1].start > 1.2);

    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert_eq!(key_times(&events, true), [0.95, 1.0, 1.18, 1.2]);
    assert_eq!(key_times(&events, false), [1.05, 1.1, 1.25, 1.3]);
}

#[test]
fn a_split_between_a_modifier_and_its_key_keeps_both_sounds() {
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 0.99, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 0.99, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let keyboard = KeyboardEvents {
        presses: vec![
            press("LMeta", 980.0, true),
            press("K", 1000.0, true),
            press("K", 1060.0, false),
            press("LMeta", 1100.0, false),
        ],
    };
    let settings = project.keyboard.as_ref().unwrap().settings.clone();
    let timeline = project.timeline.as_mut().unwrap();
    timeline.keyboard_segments =
        crate::keyboard::project_keyboard_events(&[(keyboard.clone(), 0.0)], timeline, &settings);
    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert_eq!(key_times(&events, true), [0.98, 1.0]);
    assert_eq!(key_times(&events, false), [1.06, 1.1]);
}

#[test]
fn a_repeated_range_sounds_only_the_shortcut_each_place_shows() {
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "zoomSegments": []
        }),
        true,
        false,
    );
    let keyboard = KeyboardEvents {
        presses: vec![
            press("LMeta", 980.0, true),
            press("K", 1000.0, true),
            press("K", 1060.0, false),
            press("LMeta", 1100.0, false),
        ],
    };
    let shortcut: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
        "id": "kb-k", "start": 0.9, "end": 2.0, "displayText": "⌘K",
        "keys": [{ "key": "K", "timeOffset": 100.0 }]
    }))
    .unwrap();
    let other: KeyboardTrackSegment = serde_json::from_value(serde_json::json!({
        "id": "kb-j", "start": 2.8, "end": 3.6, "displayText": "⌘J",
        "keys": [{ "key": "J", "timeOffset": 300.0 }]
    }))
    .unwrap();
    project.timeline.as_mut().unwrap().keyboard_segments = vec![shortcut, other];
    let events = input_sound_events(
        &project,
        &[InputSoundTake {
            keyboard: &keyboard,
            keyboard_offset_secs: 0.0,
            clicks: &[],
        }],
    );
    assert_eq!(key_times(&events, true), [0.98, 1.0]);
    assert_eq!(key_times(&events, false), [1.06, 1.1]);
}

fn manual(id: &str, start: f64, end: f64, text: &str) -> KeyboardTrackSegment {
    let mut segment = shown(start, end);
    segment.id = format!("{}{id}", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
    segment.display_text = text.into();
    segment.keys = crate::keyboard::manual_key_presses(text);
    segment
}

fn one_clip(keys: bool) -> ProjectConfiguration {
    project(
        serde_json::json!({
            "segments": [{ "start": 0.0, "end": 10.0, "timescale": 1.0, "recordingSegment": 0 }],
            "zoomSegments": []
        }),
        keys,
        false,
    )
}

fn assert_times(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-6, "{actual:?} != {expected:?}");
    }
}

#[test]
#[ignore = "release benchmark"]
fn bench_manual_key_sounds() {
    let mut project = one_clip(true);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.segments = (0..4096)
        .map(|i| crate::TimelineSegment {
            start: f64::from(i),
            end: f64::from(i + 1),
            timescale: 1.,
            ..Default::default()
        })
        .collect();
    timeline.keyboard_segments = (0..1024)
        .map(|i| {
            let start = f64::from(i * 4);
            manual(&i.to_string(), start, start + 3., "show example")
        })
        .collect();
    let mut runs = [std::time::Duration::ZERO; 7];
    for run in &mut runs {
        let start = std::time::Instant::now();
        let events = input_sound_events(std::hint::black_box(&project), &[]);
        *run = start.elapsed();
        assert_eq!(events.len(), 1024 * 12 * 2);
    }
    runs.sort_unstable();
    eprintln!("manual key sounds median {:?}", runs[3]);
}

#[test]
fn only_the_keyboard_segment_on_screen_makes_sound_where_two_overlap() {
    let keyboard = KeyboardEvents {
        presses: [3_000.0, 4_050.0, 6_000.0]
            .into_iter()
            .flat_map(|at| [press("a", at, true), press("a", at + 40.0, false)])
            .collect(),
    };
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    // Keys added by hand over a recorded segment hide it while they run.
    let mut project = one_clip(true);
    project.timeline.as_mut().unwrap().keyboard_segments =
        vec![shown(2.0, 8.0), manual("1", 4.0, 5.0, "hi")];
    assert_times(
        &key_times(&input_sound_events(&project, &takes), true),
        &[3.0, 4.0, 4.11, 6.0],
    );

    // A recorded segment that starts later hides the hand-made keys after it.
    project.timeline.as_mut().unwrap().keyboard_segments =
        vec![manual("1", 2.9, 6.0, "hi"), shown(3.0, 8.0)];
    assert_times(
        &key_times(&input_sound_events(&project, &takes), true),
        &[2.9, 3.0, 4.05, 6.0],
    );
}

#[test]
fn keys_trimmed_off_a_hand_made_segment_stay_silent() {
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = one_clip(true);
    let mut typed = manual("1", 2.0, 6.0, "hi");
    // Trimming the start keeps each key at its time, so "h" now sits before
    // the segment.
    typed.start = 2.05;
    for key in &mut typed.keys {
        key.time_offset -= 50.0;
    }
    project.timeline.as_mut().unwrap().keyboard_segments = vec![typed];
    let events = input_sound_events(&project, &takes);
    assert_times(&key_times(&events, true), &[2.11]);
    assert_eq!(key_times(&events, false).len(), 1);
}

#[test]
fn the_segment_on_screen_matches_the_renderers_choice_on_a_long_track() {
    // The renderer's rule, checked directly: the running segment that started
    // last, the later one in the list on a tie.
    fn brute(segments: &[KeyboardTrackSegment], time: f64) -> Option<usize> {
        segments
            .iter()
            .enumerate()
            .filter(|(_, s)| s.start <= time && time < s.end)
            .max_by(|(_, a), (_, b)| a.start.total_cmp(&b.start))
            .map(|(index, _)| index)
    }
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let segments = (0..5_000)
        .map(|index| {
            // Quarter-second steps so starts, ends and ties line up often.
            let start = (next() * 4_000.0).floor() / 4.0;
            let length = ((next() * 12.0).floor() + 1.0) / 4.0;
            let mut segment = shown(start, start + length);
            if index % 3 == 0 {
                segment.id = format!("{}{index}", crate::keyboard::MANUAL_KEYBOARD_PREFIX);
            }
            segment
        })
        .collect::<Vec<_>>();
    let began = std::time::Instant::now();
    let spans = shown_keyboard_spans(&segments);
    assert!(
        began.elapsed() < std::time::Duration::from_millis(250),
        "{:?}",
        began.elapsed()
    );
    for step in 0..8_000 {
        let time = step as f64 * 0.125 + if step % 2 == 0 { 0.0 } else { 0.01 };
        assert_eq!(shown_at(&spans, time), brute(&segments, time), "at {time}");
    }
}

/// Two 2 s clips behind a 1 s opening title, with a closing title after
/// them: the titles hold 0..1 and 5..7 of the output.
fn titled_clips() -> ProjectConfiguration {
    let mut project = project(
        serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "timescale": 1.0, "recordingSegment": 0 },
                { "start": 2.0, "end": 4.0, "timescale": 1.0, "recordingSegment": 0 }
            ],
            "zoomSegments": [],
            "textSegments": [
                { "start": 0.0, "end": 1.0, "layout": "fullscreen" },
                { "start": 5.0, "end": 7.0, "layout": "fullscreen" }
            ]
        }),
        true,
        false,
    );
    let timeline = project.timeline.as_mut().unwrap();
    timeline.segments[0].volume = Some(0.5);
    timeline.segments[1].volume = Some(0.25);
    assert_eq!(timeline.hold_windows(), [(0.0, 1.0), (5.0, 7.0)]);
    project
}

#[test]
fn keys_added_by_hand_over_a_closing_title_sound_as_the_last_clip_does() {
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = titled_clips();
    project.timeline.as_mut().unwrap().keyboard_segments = vec![manual("1", 5.0, 6.2, "⌘K")];
    let events = input_sound_events(&project, &takes);
    assert_times(&key_times(&events, true), &[5.0, 5.07]);
    assert_eq!(key_times(&events, false).len(), 2);
    assert!(events.iter().all(|event| event.gain == 0.25));

    // Silent where the last clip is.
    project.timeline.as_mut().unwrap().segments[1].speed_audio_mode =
        Some(crate::ClipSpeedAudioMode::Mute);
    assert!(input_sound_events(&project, &takes).is_empty());

    // With no title there the timeline is over, and so are the sounds.
    let timeline = project.timeline.as_mut().unwrap();
    timeline.segments[1].speed_audio_mode = None;
    timeline.text_segments.pop();
    assert_eq!(timeline.hold_windows(), [(0.0, 1.0)]);
    assert!(input_sound_events(&project, &takes).is_empty());
}

#[test]
fn keys_added_by_hand_over_an_opening_title_sound_as_the_first_clip_does() {
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    let mut project = titled_clips();
    project.timeline.as_mut().unwrap().keyboard_segments = vec![manual("1", 0.0, 0.9, "⌘K")];
    let events = input_sound_events(&project, &takes);
    assert_times(&key_times(&events, true), &[0.0, 0.07]);
    assert_eq!(key_times(&events, false).len(), 2);
    assert!(events.iter().all(|event| event.gain == 0.5));
}

#[test]
fn a_shift_shortcut_added_by_hand_sounds_once_per_key() {
    let keyboard = KeyboardEvents::default();
    let takes = [InputSoundTake {
        keyboard: &keyboard,
        keyboard_offset_secs: 0.0,
        clicks: &[],
    }];
    for (typed, key) in [
        ("shift+tab", KeySoundClass::Modifier),
        ("shift+f5", KeySoundClass::Letter),
        ("shift+a", KeySoundClass::Letter),
    ] {
        let mut project = one_clip(true);
        let text = crate::keyboard::manual_key_text(typed);
        project.timeline.as_mut().unwrap().keyboard_segments = vec![manual("1", 2.0, 3.2, &text)];
        let events = input_sound_events(&project, &takes);
        let downs: Vec<(f64, KeySoundClass)> = events
            .iter()
            .filter_map(|event| match event.kind {
                InputSoundKind::Key { class, down: true } => Some((event.time, class)),
                _ => None,
            })
            .collect();
        assert_eq!(downs.len(), 2, "{typed}: {downs:?}");
        assert!((downs[0].0 - 2.0).abs() < 1e-9 && downs[0].1 == KeySoundClass::Modifier);
        assert!(
            (downs[1].0 - 2.07).abs() < 1e-9 && downs[1].1 == key,
            "{typed}"
        );
        assert_eq!(key_times(&events, false).len(), 2, "{typed}");
    }
}

#[test]
fn manual_sound_lookup_keeps_outgoing_crossfade_volume_and_exclusive_ends() {
    let mut project = one_clip(true);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.segments = (0..40)
        .map(|i| crate::TimelineSegment {
            end: 2.,
            timescale: 1.,
            volume: Some(if i % 2 == 0 { 0.25 } else { 1. }),
            ..Default::default()
        })
        .collect();
    timeline.transitions = vec![crate::ClipTransition {
        segment_index: 1,
        kind: crate::ClipTransitionType::CrossFade,
        duration: 0.5,
    }];
    timeline.keyboard_segments = vec![manual("a", 1.75, 1.9, "a"), manual("b", 2., 2.2, "b")];
    let mut windows = clip_windows(timeline);
    assert!(ordered_key_windows(&windows));
    for tick in -1..=650 {
        let edited = f64::from(tick) / 8.;
        assert_eq!(
            manual_key_window(&windows, true, edited).map(|window| window.index),
            manual_key_window(&windows, false, edited).map(|window| window.index)
        );
    }
    windows.reverse();
    assert!(!ordered_key_windows(&windows));
    let events = input_sound_events(&project, &[]);
    assert_eq!(
        events.iter().map(|event| event.gain).collect::<Vec<_>>(),
        [0.25, 0.25, 1., 1.]
    );
}
