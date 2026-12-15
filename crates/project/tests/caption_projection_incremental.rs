use cap_project::{
    CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration, ProjectHistory,
    caption_text_from_words, derive_caption_track_segments, synchronize_captions,
};

fn words(prefix: &str, start: f32, span: f32, count: usize) -> Vec<CaptionWord> {
    (0..count)
        .map(|index| CaptionWord {
            text: format!("{prefix}{index}"),
            start: start + index as f32 * (span / count as f32),
            end: start + index as f32 * (span / count as f32) + span / count as f32 * 0.8,
        })
        .collect()
}

fn caption(id: &str, start: f32, end: f32) -> CaptionSegment {
    let words = words(id, start, (end - start) * 0.8, 8);
    CaptionSegment {
        id: id.into(),
        start,
        end,
        text: caption_text_from_words(&words).into(),
        words: words.into(),
        recording_clip: None,
    }
}

fn fixture() -> (ProjectConfiguration, [f64; 1]) {
    let segments: Vec<CaptionSegment> = (0..40)
        .map(|index| {
            if index == 19 {
                return CaptionSegment {
                    id: "caption-cross".into(),
                    start: 9.8,
                    end: 10.2,
                    text: "a b".into(),
                    words: vec![
                        CaptionWord {
                            text: "a".into(),
                            start: 9.9,
                            end: 10.1,
                        },
                        CaptionWord {
                            text: "b".into(),
                            start: 10.1,
                            end: 10.15,
                        },
                    ]
                    .into(),
                    recording_clip: None,
                };
            }
            let start = index as f32 * 0.5;
            caption(&format!("caption-{index}"), start, start + 0.45)
        })
        .collect();
    let timeline = serde_json::from_value(serde_json::json!({
        "segments": [
            {"recordingSegment": 0, "start": 0.0, "end": 10.0, "timescale": 1.0},
            {"recordingSegment": 0, "start": 10.0, "end": 20.0, "timescale": 1.0}
        ],
        "zoomSegments": []
    }))
    .unwrap();
    let mut project = ProjectConfiguration {
        timeline: Some(timeline),
        captions: Some(
            CaptionsData {
                segments: segments.into(),
                source_timed: true,
                ..Default::default()
            }
            .into(),
        ),
        ..Default::default()
    };
    let durations = [20.0];
    synchronize_captions(&mut project, &durations);
    (project, durations)
}

fn assert_matches_full_derive(project: &ProjectConfiguration, durations: &[f64]) {
    let captions = project.captions.as_ref().unwrap();
    let timeline = project.timeline.as_ref().unwrap();
    let expected = derive_caption_track_segments(&captions.segments, timeline, durations);
    assert_eq!(
        serde_json::to_value(&*timeline.caption_segments).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
}

#[test]
fn incremental_caption_edits_match_full_projection_and_preserve_state() {
    let (mut project, durations) = fixture();
    let initial_track_len = project.timeline.as_ref().unwrap().caption_segments.len();
    assert!(initial_track_len > 40);
    project.hidden_text_segments = vec![1, 3];
    let override_source = project.captions.as_ref().unwrap().segments[2]
        .id
        .to_string();
    {
        let track = &mut project.timeline.as_mut().unwrap().caption_segments;
        let segment = track
            .iter_mut()
            .find(|segment| cap_project::source_caption_id(&segment.id) == override_source.as_str())
            .unwrap();
        segment.color_override = Some("#abcdef".into());
        segment.position_override = Some("top".into());
    }
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);
    assert_eq!(project.hidden_text_segments, [1, 3]);

    for index in [20usize, 5, 31] {
        let captions = project.captions.as_mut().unwrap();
        let segment = &mut captions.segments[index];
        let mut changed_words: Vec<CaptionWord> = segment.words.iter().cloned().collect();
        changed_words[0].text = format!("edited-{index}");
        segment.words = changed_words.into();
        segment.text = caption_text_from_words(&segment.words).into();
        synchronize_captions(&mut project, &durations);
        assert_matches_full_derive(&project, &durations);
    }

    {
        let captions = project.captions.as_mut().unwrap();
        let segment = &mut captions.segments[7];
        segment.words[3].text = "corrected".into();
        segment.text = caption_text_from_words(&segment.words).into();
    }
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);

    {
        let captions = project.captions.as_mut().unwrap();
        let segment = &mut captions.segments[7];
        segment.start += 0.02;
        segment.end += 0.02;
    }
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);

    project
        .captions
        .as_mut()
        .unwrap()
        .segments
        .insert(10, caption("caption-inserted", 4.75, 5.05));
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);
    project.captions.as_mut().unwrap().segments.remove(10);
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);

    {
        let track = &mut project.timeline.as_mut().unwrap().caption_segments;
        let segment = track
            .iter_mut()
            .find(|segment| cap_project::source_caption_id(&segment.id) == override_source.as_str())
            .unwrap();
        segment.fade_duration_override = Some(0.3);
        segment.color_override = None;
    }
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);
    assert_eq!(project.hidden_text_segments, [1, 3]);
    let preserved = project
        .timeline
        .as_ref()
        .unwrap()
        .caption_segments
        .iter()
        .find(|segment| cap_project::source_caption_id(&segment.id) == override_source.as_str())
        .unwrap();
    assert_eq!(preserved.fade_duration_override, Some(0.3));
    assert_eq!(preserved.position_override.as_deref(), Some("top"));
    assert_eq!(preserved.color_override, None);
}

#[test]
fn caption_shapes_round_trip_through_json_without_serializing_cache() {
    let (project, _) = fixture();
    let value = serde_json::to_value(&project).unwrap();
    let text = serde_json::to_string(&value).unwrap();
    assert!(!text.contains("captionProjectionCache"));
    let captions = value.get("captions").unwrap();
    let segment = &captions["segments"][0];
    assert!(segment["id"].is_string());
    assert!(segment["text"].is_string());
    assert!(segment["words"].is_array());
    assert!(segment["words"][0]["text"].is_string());
    let track = &value["timeline"]["captionSegments"][0];
    assert!(track["id"].is_string());
    assert!(track["text"].is_string());
    assert!(track["words"].is_array());

    let loaded: ProjectConfiguration = serde_json::from_value(value).unwrap();
    assert_eq!(project, loaded);
    assert_eq!(
        serde_json::to_value(&project).unwrap(),
        serde_json::to_value(&loaded).unwrap()
    );
    let mut resynced = loaded;
    synchronize_captions(&mut resynced, &[20.0]);
    assert_eq!(
        serde_json::to_value(&project.timeline.as_ref().unwrap().caption_segments).unwrap(),
        serde_json::to_value(&resynced.timeline.as_ref().unwrap().caption_segments).unwrap()
    );
}

#[test]
fn history_undo_redo_keeps_caption_snapshots_isolated() {
    let (mut project, durations) = fixture();
    let mut history = ProjectHistory::new(project.clone());
    let before_track =
        serde_json::to_value(&*project.timeline.as_ref().unwrap().caption_segments).unwrap();
    let before_captions =
        serde_json::to_value(&*project.captions.as_ref().unwrap().segments).unwrap();

    {
        let segment = &mut project.captions.as_mut().unwrap().segments[12];
        let mut changed_words: Vec<CaptionWord> = segment.words.iter().cloned().collect();
        changed_words[2].text = "history-edit".into();
        segment.words = changed_words.into();
        segment.text = caption_text_from_words(&segment.words).into();
    }
    synchronize_captions(&mut project, &durations);
    assert_matches_full_derive(&project, &durations);
    let after_track =
        serde_json::to_value(&*project.timeline.as_ref().unwrap().caption_segments).unwrap();
    assert_ne!(before_track, after_track);
    history.record(&project);

    let undone = history.undo().unwrap();
    assert_eq!(
        serde_json::to_value(&*undone.timeline.as_ref().unwrap().caption_segments).unwrap(),
        before_track
    );
    assert_eq!(
        serde_json::to_value(&*undone.captions.as_ref().unwrap().segments).unwrap(),
        before_captions
    );
    assert_eq!(
        history.redo().unwrap().captions.as_ref().unwrap().segments[12].words[2].text,
        "history-edit"
    );

    let mut diverged = project.clone();
    diverged.captions.as_mut().unwrap().segments[12].words[2].text = "diverged".into();
    assert_eq!(
        project.captions.as_ref().unwrap().segments[12].words[2].text,
        "history-edit"
    );
    assert_eq!(
        serde_json::to_value(&*project.timeline.as_ref().unwrap().caption_segments).unwrap(),
        after_track
    );
}
