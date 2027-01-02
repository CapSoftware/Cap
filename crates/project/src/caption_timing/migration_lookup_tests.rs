use super::*;
use crate::CaptionsData;
use std::{hint::black_box, time::Instant};

fn fixture(clips: usize, words_per_clip: usize) -> (ProjectConfiguration, Vec<f64>) {
    let duration = words_per_clip as f64 * 0.4;
    let timeline = serde_json::from_value(serde_json::json!({
        "segments": (0..clips).map(|index| {
            let start = index as f64 * (duration + 3.0);
            serde_json::json!({"start": start, "end": start + duration, "timescale": 1.0})
        }).collect::<Vec<_>>(),
        "zoomSegments": [],
        "captionSegments": [{"id": "caption-0", "start": 0.0, "end": 1.0, "text": "old", "colorOverride": "#abcdef"}]
    })).unwrap();
    let words: Vec<_> = (0..clips * words_per_clip)
        .map(|index| CaptionWord {
            text: format!("word{index}"),
            start: (index as f64 * 0.4) as f32,
            end: (index as f64 * 0.4 + 0.3) as f32,
        })
        .collect();
    let segments = words
        .chunks(6)
        .enumerate()
        .map(|(index, words)| CaptionSegment {
            migrated_ends: None,
            id: format!("caption-{index}"),
            start: words[0].start,
            end: words.last().unwrap().end,
            text: caption_text_from_words(words),
            words: words.to_vec(),
            recording_clip: None,
        })
        .collect();
    (
        ProjectConfiguration {
            timeline: Some(timeline),
            captions: Some(CaptionsData {
                segments,
                source_timed: false,
                ..Default::default()
            }),
            ..Default::default()
        },
        vec![clips as f64 * (duration + 3.0)],
    )
}

#[test]
fn indexed_migration_preserves_complete_projects_and_repeated_sync() {
    for clips in [1, 2, 32, 60, 128, 200] {
        for transitions in [false, true] {
            for holds in [false, true] {
                let (mut project, durations) = fixture(clips, 10);
                let timeline = project.timeline.as_mut().unwrap();
                if transitions && clips > 1 {
                    timeline.transitions = serde_json::from_value(serde_json::json!([
                        {"segmentIndex": 1, "type": "cross-fade", "duration": 0.4}
                    ]))
                    .unwrap();
                }
                if holds {
                    timeline.text_segments = serde_json::from_value(serde_json::json!([
                        {"start": 1.0, "end": 2.0, "layout": "fullscreen"},
                        {"start": 1.5, "end": 3.0, "layout": "fullscreen"}
                    ]))
                    .unwrap();
                }
                timeline.segments.reverse();
                let mut expected = project.clone();
                for _ in 0..2 {
                    baseline_synchronize(&mut expected, &durations);
                    synchronize_captions(&mut project, &durations);
                    assert_eq!(
                        serde_json::to_value(&project).unwrap(),
                        serde_json::to_value(&expected).unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn indexed_lookup_matches_reverse_scan_at_shared_edges_and_gaps() {
    let mappings: Vec<_> = [(0.0, 2.0), (1.5, 3.0), (3.0, 3.0), (3.0, 4.0), (5.0, 6.0)]
        .into_iter()
        .enumerate()
        .map(|(index, (start, end))| SourceToEditedMapping {
            source_start: index as f64 * 10.0,
            source_end: index as f64 * 10.0 + end - start,
            edited_start: start,
            edited_end: end,
            timescale: 1.0,
        })
        .collect();
    let mut times = vec![f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0, 0.0, 4.5];
    for mapping in &mappings {
        for time in [mapping.edited_start, mapping.edited_end] {
            times.extend([time.next_down(), time, time.next_up()]);
        }
    }
    for is_end in [false, true] {
        for &time in &times {
            let expected = mappings.iter().rev().find_map(|mapping| {
                let after_start = if is_end && time != 0.0 {
                    time > mapping.edited_start
                } else {
                    time >= mapping.edited_start
                };
                (after_start && time <= mapping.edited_end).then_some(migrated_time(mapping, time))
            });
            assert_eq!(
                source_time_at(&mappings, time, is_end).map(f64::to_bits),
                expected.map(f64::to_bits)
            );
        }
    }
}

#[test]
fn migration_falls_back_for_nonmonotonic_and_nonfinite_clips() {
    for value in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for field in 0..3 {
            let (mut project, durations) = fixture(128, 10);
            let clip = &mut project.timeline.as_mut().unwrap().segments[1];
            match field {
                0 => clip.start = value,
                1 => clip.end = value,
                _ => clip.timescale = value,
            }
            let mut expected = project.clone();
            baseline_synchronize(&mut expected, &durations);
            synchronize_captions(&mut project, &durations);
            let actual = &project.captions.as_ref().unwrap().segments;
            let expected = &expected.captions.as_ref().unwrap().segments;
            assert_eq!(actual.len(), expected.len());
            for (actual, expected) in actual.iter().zip(expected) {
                assert_eq!(actual.id, expected.id);
                assert_eq!(actual.start.to_bits(), expected.start.to_bits());
                assert_eq!(actual.end.to_bits(), expected.end.to_bits());
                for (actual, expected) in actual.words.iter().zip(&expected.words) {
                    assert_eq!(actual.start.to_bits(), expected.start.to_bits());
                    assert_eq!(actual.end.to_bits(), expected.end.to_bits());
                }
            }
        }
    }
}

fn measure(
    project: &ProjectConfiguration,
    durations: &[f64],
    migrate: fn(&mut ProjectConfiguration, &[f64]),
) -> f64 {
    let mut projects: Vec<_> = (0..5).map(|_| project.clone()).collect();
    let started = Instant::now();
    for project in &mut projects {
        migrate(black_box(project), black_box(durations));
        black_box(&project.captions);
        black_box(&project.timeline);
    }
    started.elapsed().as_secs_f64() * 1e3 / projects.len() as f64
}

#[test]
#[ignore]
fn benchmark_caption_migration_lookup() {
    println!("clips,words,before_ms,after_ms,speedup");
    for (clips, words_per_clip) in [(1, 9_000), (60, 25), (500, 20), (2_000, 10)] {
        let (project, durations) = fixture(clips, words_per_clip);
        let mut expected = project.clone();
        let mut actual = project.clone();
        baseline_synchronize(&mut expected, &durations);
        synchronize_captions(&mut actual, &durations);
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        for _ in 0..2 {
            black_box(measure(&project, &durations, baseline_synchronize));
            black_box(measure(&project, &durations, synchronize_captions));
        }
        let mut before = Vec::new();
        let mut after = Vec::new();
        for run in 0..7 {
            if run % 2 == 0 {
                before.push(measure(&project, &durations, baseline_synchronize));
                after.push(measure(&project, &durations, synchronize_captions));
            } else {
                after.push(measure(&project, &durations, synchronize_captions));
                before.push(measure(&project, &durations, baseline_synchronize));
            }
        }
        before.sort_by(f64::total_cmp);
        after.sort_by(f64::total_cmp);
        println!(
            "{clips},{},{:.4},{:.4},{:.2}",
            clips * words_per_clip,
            before[3],
            after[3],
            before[3] / after[3]
        );
    }
}

#[test]
#[ignore]
fn benchmark_caption_migration_with_holds() {
    println!("clips,words,holds,reference_ms,migration_ms");
    for clips in [60, 128, 500] {
        let (mut project, durations) = fixture(clips, 20);
        let timeline = project.timeline.as_mut().unwrap();
        timeline.segments.reverse();
        let holds: Vec<_> = (0..100)
            .map(|index| {
                let start = index as f64 * 4.0 + 1.0;
                serde_json::json!({"start": start, "end": start + 1.0, "layout": "fullscreen"})
            })
            .collect();
        timeline.text_segments = serde_json::from_value(serde_json::json!(holds)).unwrap();
        assert_eq!(timeline.hold_windows().len(), 100);
        let mut expected = project.clone();
        let mut actual = project.clone();
        baseline_synchronize(&mut expected, &durations);
        synchronize_captions(&mut actual, &durations);
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        let mut reference = Vec::new();
        let mut samples = Vec::new();
        for _ in 0..7 {
            reference.push(measure(&project, &durations, baseline_synchronize));
            samples.push(measure(&project, &durations, synchronize_captions));
        }
        reference.sort_by(f64::total_cmp);
        samples.sort_by(f64::total_cmp);
        println!(
            "{clips},{},100,{:.4},{:.4}",
            clips * 20,
            reference[3],
            samples[3]
        );
        assert!(
            samples[3] * 1.5 < reference[3],
            "hold-heavy migration should be faster than the uncached reference"
        );
    }
}

fn baseline_synchronize(project: &mut ProjectConfiguration, recording_durations: &[f64]) {
    let (Some(captions), Some(timeline)) = (&mut project.captions, &mut project.timeline) else {
        return;
    };
    if recording_durations.is_empty() || timeline.segments.is_empty() {
        return;
    }
    if !captions.source_timed {
        let holds = timeline.hold_windows();
        let mappings = build_source_to_edited_mappings(timeline, recording_durations);
        let output_end = timeline.duration() as f32;
        let to_source = |output: f32, is_end: bool| -> Option<f32> {
            if output == output_end {
                return mappings.last().map(|mapping| mapping.source_end as f32);
            }
            let output_time = f64::from(output);
            let effective = output_time
                - holds
                    .iter()
                    .map(|(start, end)| (output_time.min(*end) - start).max(0.0))
                    .sum::<f64>();
            let effective = if is_end {
                mappings
                    .iter()
                    .rev()
                    .find(|mapping| {
                        effective_to_output(&holds, mapping.edited_start) as f32 == output
                    })
                    .map_or(effective, |mapping| mapping.edited_start)
            } else {
                effective
            };
            mappings.iter().rev().find_map(|mapping| {
                let end = mapping.edited_end;
                let after_start = if is_end && effective != 0.0 {
                    effective > mapping.edited_start
                } else {
                    effective >= mapping.edited_start
                };
                (after_start && effective <= end).then(|| migrated_time(mapping, effective) as f32)
            })
        };
        captions.segments = captions
            .segments
            .iter()
            .filter_map(|caption| {
                let start = to_source(caption.start, false)?;
                let end = to_source(caption.end, true)?;
                let words = caption
                    .words
                    .iter()
                    .filter_map(|word| {
                        Some(CaptionWord {
                            text: word.text.clone(),
                            start: to_source(word.start, false)?,
                            end: to_source(word.end, true)?,
                        })
                    })
                    .collect();
                Some(CaptionSegment {
                    migrated_ends: None,
                    id: caption.id.clone(),
                    start,
                    end,
                    text: caption.text.clone(),
                    words,
                    recording_clip: None,
                })
            })
            .collect();
        captions
            .segments
            .sort_by(|a, b| a.start.total_cmp(&b.start));
        captions.source_timed = true;
    }
    timeline.caption_segments =
        derive_caption_track_segments(&captions.segments, timeline, recording_durations);
}

#[test]
fn legacy_caption_ending_at_a_reordered_cut_keeps_its_source_end() {
    for (clips, timescale, hold, first_recording_duration, clip_end) in [
        (2, 1.0, false, 5.0, 5.0),
        (128, 1.0, false, 5.0, 5.0),
        (2, 2.0, false, 5.0, 5.0),
        (128, 0.5, true, 5.0, 5.0),
        (2, 1.0, false, 7.633333333333334, 5.0),
        (128, 1.0, false, 7.633333333333334, 5.0),
        (2, 1.0, false, 5.0, 41.0 / 15.0),
        (2, 1.0, false, 5.0, 7.0 / 3.0),
        (128, 1.0, true, 5.0, 82.0 / 15.0),
    ] {
        for with_words in [false, true] {
            let end = (clip_end / timescale + if hold { 1.0 } else { 0.0 }) as f32;
            let mut project = ProjectConfiguration {
                timeline: Some(
                    serde_json::from_value(serde_json::json!({
                        "segments": (0..clips).rev().map(|index| serde_json::json!({
                            "recordingSegment": index,
                            "start": 0.0,
                            "end": clip_end,
                            "timescale": timescale,
                        })).collect::<Vec<_>>(),
                        "zoomSegments": [],
                        "textSegments": if hold {
                            serde_json::json!([{"start": 1.0, "end": 2.0, "layout": "fullscreen"}])
                        } else {
                            serde_json::json!([])
                        },
                    }))
                    .unwrap(),
                ),
                captions: Some(CaptionsData {
                    segments: vec![CaptionSegment {
                        migrated_ends: None,
                        id: "at-cut".into(),
                        recording_clip: None,
                        start: end - 1.0,
                        end,
                        text: "hello".into(),
                        words: if with_words {
                            vec![CaptionWord {
                                text: "hello".into(),
                                start: end - 1.0,
                                end,
                            }]
                        } else {
                            Vec::new()
                        },
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let mut durations = vec![clip_end; clips];
            durations[0] = first_recording_duration;
            let source_end = durations.iter().sum::<f64>();

            synchronize_captions(&mut project, &durations);

            let source = &project.captions.as_ref().unwrap().segments;
            assert_eq!(source.len(), 1);
            assert!(
                (source[0].start - (source_end - timescale) as f32).abs()
                    <= source[0].start.abs() * f32::EPSILON
            );
            assert_eq!(source[0].end, source_end as f32);
            if with_words {
                assert_eq!(source[0].words[0].end, source[0].end);
            }
            let track = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(track.len(), 1);
            assert!((track[0].start - f64::from(end - 1.0)).abs() < 1e-4);
            assert!((track[0].end - f64::from(end)).abs() < 1e-4);
            let saved = serde_json::to_string(&project).unwrap();
            synchronize_captions(&mut project, &durations);
            assert_eq!(serde_json::to_string(&project).unwrap(), saved);
        }
    }
}

#[test]
fn zero_length_caption_and_word_stay_empty_at_a_reordered_cut() {
    for clips in [2, 128] {
        let (mut project, durations) = fixture(clips, 5);
        project.timeline.as_mut().unwrap().segments.swap(0, 1);
        let segments = &mut project.captions.as_mut().unwrap().segments;
        segments.truncate(1);
        let caption = &mut segments[0];
        caption.start = 2.0;
        caption.end = 2.0;
        caption.words.truncate(1);
        caption.words[0].start = 2.0;
        caption.words[0].end = 2.0;

        synchronize_captions(&mut project, &durations);

        let caption = &project.captions.as_ref().unwrap().segments[0];
        assert_eq!((caption.start, caption.end), (0.0, 0.0));
        let word = &caption.words[0];
        assert_eq!((word.start, word.end), (0.0, 0.0));
        assert!(project.timeline.unwrap().caption_segments.is_empty());
    }
}

#[test]
fn migrated_ends_keep_holds_without_spilling_across_recordings() {
    for (clips, durations, start, end, expected_start) in [
        (
            serde_json::json!([{"recordingSegment":0,"start":1024.0,"end":1025.00007,"timescale":1.0},{"recordingSegment":1,"start":0.0,"end":1.0,"timescale":1.0}]),
            vec![1030.0, 1.0],
            0.5,
            2.00007,
            0.5,
        ),
        (
            serde_json::json!([{"recordingSegment":1,"start":0.0,"end":5.0,"timescale":1.0},{"recordingSegment":0,"start":1024.0,"end":1025.00007,"timescale":1.0}]),
            vec![1025.00007, 5.0],
            6.5,
            7.00007,
            6.5,
        ),
    ] {
        let mut project = ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments": clips, "zoomSegments": [],
                    "textSegments": [{"start":1.00005,"end":2.00005,"layout":"fullscreen"}],
                }))
                .unwrap(),
            ),
            captions: Some(CaptionsData {
                segments: vec![CaptionSegment {
                    migrated_ends: None,
                    id: "boundary".into(),
                    recording_clip: None,
                    start,
                    end,
                    text: "hello".into(),
                    words: vec![],
                }],
                ..Default::default()
            }),
            ..Default::default()
        };
        synchronize_captions(&mut project, &durations);
        let track = &project.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(track.len(), 1);
        assert!((track[0].start - expected_start).abs() < 0.0001);
        assert!((track[0].end - f64::from(end)).abs() < 0.0001);
    }
}

#[test]
fn rounded_ends_survive_holds_empty_trims_and_extending_the_next_recording() {
    let cut = 1025.0000610361562;
    for with_words in [false, true] {
        for (clips, durations, hold, start, end, extend) in [
            (
                serde_json::json!([
                    {"start":1024.0,"end":cut,"timescale":1.0},
                    {"start":0.0,"end":5.0,"timescale":1.0},
                    {"start":cut,"end":1030.0,"timescale":1.0}
                ]),
                vec![1030.0],
                serde_json::json!([]),
                0.5,
                (cut - 1024.0) as f32,
                false,
            ),
            (
                serde_json::json!([
                    {"start":1024.0,"end":1025.00007,"timescale":1.0},
                    {"start":0.0,"end":5.0,"timescale":1.0},
                    {"start":1025.00007,"end":1025.00007,"timescale":1.0}
                ]),
                vec![1030.0],
                serde_json::json!([]),
                1.00001,
                1.00007,
                false,
            ),
            (
                serde_json::json!([
                    {"start":1024.0,"end":1025.00007,"timescale":1.0},
                    {"start":0.0,"end":5.0,"timescale":1.0},
                    {"start":1025.00007,"end":1030.0,"timescale":1.0}
                ]),
                vec![1030.0],
                serde_json::json!([{"start":1.00005,"end":2.00005,"layout":"fullscreen"}]),
                0.5,
                2.00007,
                false,
            ),
            (
                serde_json::json!([
                    {"recordingSegment":1,"start":1.0,"end":5.0,"timescale":1.0},
                    {"start":1024.0,"end":1025.00007,"timescale":1.0}
                ]),
                vec![1025.00007, 5.0],
                serde_json::json!([]),
                4.5,
                5.00007,
                true,
            ),
            (
                serde_json::json!([
                    {"recordingSegment":1,"start":1.0,"end":5.0,"timescale":1.0},
                    {"start":1024.0,"end":1025.00007,"timescale":1.0}
                ]),
                vec![1025.00007, 5.0],
                serde_json::json!([{"start":5.00005,"end":6.00005,"layout":"fullscreen"}]),
                4.5,
                6.00007,
                true,
            ),
        ] {
            let mut project = ProjectConfiguration {
                timeline: Some(
                    serde_json::from_value(
                        serde_json::json!({"segments":clips,"zoomSegments":[],"textSegments":hold}),
                    )
                    .unwrap(),
                ),
                captions: Some(CaptionsData {
                    segments: vec![CaptionSegment {
                        migrated_ends: None,
                        id: "legacy".into(),
                        start,
                        end,
                        text: "hello".into(),
                        words: if with_words {
                            vec![CaptionWord {
                                start,
                                end,
                                text: "hello".into(),
                            }]
                        } else {
                            Vec::new()
                        },
                        recording_clip: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            };
            synchronize_captions(&mut project, &durations);
            let track = &project.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(track.len(), 1);
            assert!((track[0].end - f64::from(end)).abs() < 0.0001);
            let mut reopened: ProjectConfiguration =
                serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
            if extend {
                reopened.timeline.as_mut().unwrap().segments[0].start = 0.0;
            }
            synchronize_captions(&mut reopened, &durations);
            let track = &reopened.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(track.len(), 1);
            let shift = if extend { 1.0 } else { 0.0 };
            let expected_start = if extend && !hold.as_array().unwrap().is_empty() {
                6.5
            } else {
                f64::from(start) + shift
            };
            assert!((track[0].start - expected_start).abs() < 0.0001);
            assert!((track[0].end - f64::from(end) - shift).abs() < 0.0001);
            assert!(track[0].end > track[0].start);
        }
    }
}

#[test]
fn a_point_at_project_end_uses_the_last_source_endpoint() {
    let (mut project, durations) = fixture(2, 5);
    let timeline = project.timeline.as_mut().unwrap();
    timeline.segments[0].end = 1.2;
    timeline.segments[1].start = 0.;
    timeline.segments[1].end = 1.0000000596046448;
    let end = timeline.duration() as f32;
    let captions = &mut project.captions.as_mut().unwrap().segments;
    captions.truncate(1);
    let caption = &mut captions[0];
    caption.start = end;
    caption.end = end;
    caption.words.truncate(1);
    caption.words[0].start = end;
    caption.words[0].end = end;
    synchronize_captions(&mut project, &durations);
    let point = &project.captions.unwrap().segments[0];
    assert_eq!((point.start, point.end), (1., 1.));
    assert_eq!((point.words[0].start, point.words[0].end), (1., 1.));
}

fn boundary_project(clips: serde_json::Value, start: f32, end: f32) -> ProjectConfiguration {
    ProjectConfiguration {
        timeline: Some(
            serde_json::from_value(serde_json::json!({"segments":clips,"zoomSegments":[]}))
                .unwrap(),
        ),
        captions: Some(CaptionsData {
            segments: vec![CaptionSegment {
                id: "caption-test".into(),
                start,
                end,
                text: "hello".into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[test]
fn a_tied_caption_can_continue_past_a_cut_into_held_media() {
    let mut project = boundary_project(
        serde_json::json!([
            {"start":1024.0,"end":1025.00007,"timescale":1.0},
            {"start":1025.00007,"end":1026.0,"timescale":1.0}
        ]),
        1024.5,
        1025.00007_f64 as f32,
    );
    let captions = project.captions.as_mut().unwrap();
    captions.source_timed = true;
    captions.segments[0].recording_clip = Some(0);
    synchronize_captions(&mut project, &[1025.00007, 5.0]);
    assert_eq!(project.timeline.unwrap().caption_segments.len(), 2);
}

#[test]
fn the_migrated_end_survives_extending_the_first_trim() {
    let mut project = boundary_project(
        serde_json::json!([
            {"start":1024.0,"end":1025.00007,"timescale":1.0},
            {"start":0.0,"end":5.0,"timescale":1.0},
            {"start":1025.00007,"end":1030.0,"timescale":1.0}
        ]),
        0.5,
        1.00007,
    );
    synchronize_captions(&mut project, &[1030.0]);
    let mut project: ProjectConfiguration =
        serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    project.timeline.as_mut().unwrap().segments[0].end = 1025.25;
    synchronize_captions(&mut project, &[1030.0]);
    let track = project.timeline.unwrap().caption_segments;
    assert_eq!(track.len(), 1);
    assert!((track[0].end - 1.00007).abs() < 1e-9);
}

#[test]
fn separate_cuts_that_round_to_the_same_time_keep_the_second_piece() {
    let mut project = boundary_project(
        serde_json::json!([
            {"start":1024.0,"end":1025.00007,"timescale":1.0},
            {"start":1025.00007,"end":1025.00010,"timescale":1.0},
            {"recordingSegment":1,"start":1.0,"end":5.0,"timescale":1.0}
        ]),
        0.5,
        1.0001,
    );
    synchronize_captions(&mut project, &[1025.00010, 5.0]);
    let track = project.timeline.unwrap().caption_segments;
    assert_eq!(track.len(), 2);
    assert!((track[1].end - 1.0001).abs() < 1e-9);
}

#[test]
fn a_word_in_a_cross_recording_caption_keeps_the_full_hold() {
    let mut project = boundary_project(
        serde_json::json!([
            {"recordingSegment":1,"start":1.0,"end":5.0,"timescale":1.0},
            {"start":1024.0,"end":1025.00007,"timescale":1.0}
        ]),
        3.5,
        6.00007,
    );
    project.timeline.as_mut().unwrap().text_segments = serde_json::from_value(serde_json::json!([
        {"start":5.00005,"end":6.00005,"layout":"fullscreen"}
    ]))
    .unwrap();
    project.captions.as_mut().unwrap().segments[0].words = vec![
        CaptionWord {
            text: "one".into(),
            start: 3.5,
            end: 3.9,
        },
        CaptionWord {
            text: "two".into(),
            start: 4.5,
            end: 6.00007,
        },
    ];
    synchronize_captions(&mut project, &[1025.00007, 5.0]);
    let track = project.timeline.unwrap().caption_segments;
    assert_eq!(track.len(), 2);
    assert!((track[1].end - 6.00007).abs() < 1e-5);
}

#[test]
fn extending_a_later_trim_does_not_repeat_a_migrated_word() {
    let mut project = boundary_project(
        serde_json::json!([
            {"start":1024.0,"end":1025.00007,"timescale":1.0},
            {"start":1025.00007,"end":1026.00007,"timescale":1.0},
            {"start":1027.0,"end":1030.0,"timescale":1.0}
        ]),
        0.5,
        2.00007,
    );
    project.captions.as_mut().unwrap().segments[0].words = vec![
        CaptionWord {
            text: "one".into(),
            start: 0.5,
            end: 1.00007,
        },
        CaptionWord {
            text: "two".into(),
            start: 1.5,
            end: 2.00007,
        },
    ];
    synchronize_captions(&mut project, &[1030.]);
    let mut reopened: ProjectConfiguration =
        serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    reopened.timeline.as_mut().unwrap().segments[2].start = 1026.00007;
    synchronize_captions(&mut reopened, &[1030.]);
    let timeline = reopened.timeline.unwrap();
    assert_eq!(
        timeline
            .caption_segments
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
}

#[test]
fn internal_cuts_keep_precise_ends_without_restricting_caption_drags() {
    for end in [1025.00005, 1025.00007] {
        let mut project = boundary_project(
            serde_json::json!([
                {"start":1024.0,"end":end,"timescale":1.0},
                {"start":end,"end":1030.0,"timescale":1.0}
            ]),
            0.5,
            (end - 1024.) as f32,
        );
        synchronize_captions(&mut project, &[1030.]);
        let caption = &project.captions.unwrap().segments[0];
        assert_eq!(caption.source_end(), end);
        assert_eq!(caption.recording_clip, None);
        assert_eq!(project.timeline.unwrap().caption_segments.len(), 1);
    }
}
