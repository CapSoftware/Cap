use super::*;

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("recording-meta.json"),
        json!({"pretty_name":"Editing","display":{"path":"content/display.mp4","fps":30}})
            .to_string(),
    )
    .unwrap();
    dir
}

fn config() -> ProjectConfiguration {
    serde_json::from_value(json!({
        "timeline":{
            "segments":[{"recordingSegment":0,"start":0,"end":8,"timescale":1}],
            "zoomSegments":[]
        },
        "textSizeVersion":1,"textAnimVersion":1
    }))
    .unwrap()
}

fn change(config: &ProjectConfiguration, changes: Value) -> ProjectConfiguration {
    prepare(config, changes, &[8.0], &[8.0]).unwrap()
}

#[test]
fn every_effect_example_round_trips_through_the_project_model() {
    let catalog = effects::catalog(None).unwrap();
    let entries = catalog["entries"].as_array().unwrap();
    for track in effects::TIMELINE_TRACKS {
        assert!(entries.iter().any(|item| item["name"] == *track), "{track}");
    }
    for item in entries {
        let name = item["name"].as_str().unwrap();
        assert_eq!(
            effects::catalog(Some(name)).unwrap()["entries"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let edited = prepare(&config(), item["example"].clone(), &[8.0], &[8.0])
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let round_trip = decode(&json!(edited)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(json!(round_trip), json!(edited), "{name}");
    }
    assert!(effects::catalog(Some("unknown")).is_err());
}

#[test]
fn cuts_speeds_and_caption_projection_use_the_same_clocks_as_export() {
    let edited = change(
        &config(),
        json!({
            "set":{"timeline":{"segments":[
                {"start":0,"end":1,"timescale":1},
                {"start":3,"end":7,"timescale":2}
            ]}},
            "append":{
                "captionSegments":[{"id":"test","start":4,"end":6,"text":"Now"}],
                "markers":[{"id":"beat","recordingSegment":0,"time":5}],
                "textSegments":[{"start":1,"end":2,"content":"Intro","layout":"fullscreen"}]
            }
        }),
    );
    let timeline = edited.timeline.unwrap();
    assert_eq!(timeline.duration(), 4.0);
    assert_eq!(timeline.output_time_for_source(0, 5.0), Some(3.0));
    assert_eq!(timeline.caption_segments.len(), 1);
    assert_eq!(timeline.caption_segments[0].start, 2.5);
    assert_eq!(timeline.caption_segments[0].end, 3.5);
}

#[test]
fn caption_updates_invalidate_old_words_and_keep_explicit_replacements() {
    let before = change(
        &config(),
        json!({"append":{"captionSegments":[{
            "id":"caption","start":1,"end":3,"text":"PRIVATE",
            "words":[{"start":1,"end":3,"text":"PRIVATE"}]
        }]}}),
    );
    for (fields, start, end, text) in [
        (json!({"text":"REDACTED"}), 1.0, 3.0, "REDACTED"),
        (json!({"start":2}), 2.0, 3.0, "PRIVATE"),
        (json!({"end":2}), 1.0, 2.0, "PRIVATE"),
    ] {
        let after = change(
            &before,
            json!({"update":{"captionSegments":[{"index":0,"set":fields}]}}),
        );
        let source = &after.captions.as_ref().unwrap().segments[0];
        let rendered = &after.timeline.as_ref().unwrap().caption_segments[0];
        if text == "REDACTED" {
            assert!(source.words.is_empty() && rendered.words.is_empty());
        } else {
            assert_eq!(source.words.len(), 1);
            assert_eq!(rendered.words.len(), 1);
            assert_eq!(f64::from(rendered.words[0].start), start);
            assert_eq!(f64::from(rendered.words[0].end), end);
        }
        assert_eq!(
            (rendered.start, rendered.end, rendered.text.as_str()),
            (start, end, text)
        );
    }
    let replaced = change(
        &before,
        json!({"update":{"captionSegments":[{"index":0,"set":{
            "text":"PUBLIC","start":1.5,
            "words":[{"start":1.5,"end":3,"text":"PUBLIC"}]
        }}]}}),
    );
    let rendered = &replaced.timeline.as_ref().unwrap().caption_segments[0];
    assert_eq!(rendered.words[0].text, "PUBLIC");
    assert_eq!(rendered.text, "PUBLIC");
    assert_eq!(rendered.start, 1.5);
    let cleared = change(&before, json!({"set":{"captions":null}}));
    let master = cleared.captions.unwrap();
    assert!(!master.settings.enabled && master.segments.is_empty());
    assert!(cleared.timeline.unwrap().caption_segments.is_empty());
}

fn timed_caption() -> Value {
    json!({
        "id":"spoken","start":0.125,"end":1.875,"text":"SECRET visible",
        "words":[
            {"start":0.125,"end":0.875,"text":"SECRET"},
            {"start":1.125,"end":1.875,"text":"visible"}
        ]
    })
}

#[test]
fn caption_source_clock_cannot_be_switched_after_loading() {
    for speed in [1.0, 0.5] {
        let before = change(
            &config(),
            json!({"set":{
                "timeline":{"segments":[{"start":1,"end":2,"timescale":speed}]},
                "captions":{"segments":[timed_caption()]}
            }}),
        );
        let master = json!(before.captions);
        assert_eq!(master["sourceTimed"], true);
        assert_eq!(
            before.timeline.as_ref().unwrap().caption_segments[0].text,
            "visible"
        );
        let replayed = change(&before, json!({"set":{"captions":master}}));
        assert_eq!(json!(replayed), json!(before));
        for changes in [
            json!({"set":{"captions":{"sourceTimed":false}}}),
            json!({"set":{"captions":{"segments":[timed_caption()],"sourceTimed":false}}}),
        ] {
            let error = prepare(&before, changes, &[8.0], &[8.0]).unwrap_err();
            assert!(error.contains("captions.sourceTimed is managed"), "{error}");
        }
    }

    let mut old = json!(config());
    old["timeline"]["segments"] = json!([{"start":1,"end":2,"timescale":1}]);
    old["captions"] = json!({"settings":{"enabled":true},"segments":[
        {"id":"old","start":0.125,"end":0.875,"text":"visible"}
    ]});
    let mut loaded = decode_file(&old.to_string()).unwrap();
    assert!(!loaded.captions.as_ref().unwrap().source_timed);
    cap_project::synchronize_captions(&mut loaded, &[8.0]);
    let master = json!(loaded.captions);
    assert_eq!(master["sourceTimed"], true);
    assert_eq!(master["segments"][0]["start"], 1.125);
    let replayed = change(&loaded, json!({"set":{"captions":master}}));
    assert_eq!(json!(replayed.captions), master);
}

#[test]
fn reordered_caption_replacements_require_a_unique_timed_match() {
    let mut spoken = timed_caption();
    spoken["recordingSegment"] = json!(0);
    let mut later = spoken.clone();
    later["id"] = json!("later");
    later["start"] = json!(2.125);
    later["end"] = json!(3.875);
    for word in later["words"].as_array_mut().unwrap() {
        for key in ["start", "end"] {
            word[key] = json!(word[key].as_f64().unwrap() + 2.0);
        }
    }
    let before = change(
        &config(),
        json!({"set":{
            "timeline":{"segments":[{"start":1,"end":2,"timescale":1}]},
            "captions":{"segments":[spoken,later]}
        }}),
    );
    let replacement = json!({"id":"spoken2","text":"SECRET  visible","start":0.125,"end":1.875});
    let edits = |segment: &Value| {
        json!({"set":{"captions":{"segments":[
            {"id":"pre","text":"other","start":0,"end":0.1},segment
        ]}}})
    };
    let after = change(&before, edits(&replacement));
    let restored = &after.captions.as_ref().unwrap().segments[1];
    assert_eq!(restored.recording_clip, Some(0));
    assert_eq!(json!(restored.words), spoken["words"]);
    assert_eq!(
        after.timeline.as_ref().unwrap().caption_segments[0].text,
        "visible"
    );
    let mut cleared = replacement.clone();
    cleared["words"] = json!([]);
    let error = prepare(&before, edits(&cleared), &[8.0], &[8.0]).unwrap_err();
    assert!(error.contains("would reveal words from a cut"), "{error}");

    let mut reused = replacement.clone();
    reused["id"] = json!("later");
    let mut wordless = before.clone();
    wordless.captions.as_mut().unwrap().segments[1]
        .words
        .clear();
    for original in [&before, &wordless] {
        let restored = change(original, edits(&reused));
        assert_eq!(
            json!(restored.captions.unwrap().segments[1].words),
            spoken["words"]
        );
        assert_eq!(
            restored.timeline.unwrap().caption_segments[0].text,
            "visible"
        );
    }

    let mut duplicate = spoken.clone();
    duplicate["id"] = json!("duplicate");
    let ambiguous = change(
        &config(),
        json!({"set":{"captions":{"segments":[spoken,duplicate]}}}),
    );
    let error = prepare(&ambiguous, edits(&replacement), &[8.0], &[8.0]).unwrap_err();
    assert!(error.contains("matches multiple timed captions"), "{error}");
    let mut identified = replacement;
    identified["id"] = json!("spoken");
    let resolved = change(&ambiguous, edits(&identified));
    assert_eq!(
        json!(resolved.captions.unwrap().segments[1].words),
        spoken["words"]
    );
}

#[test]
fn caption_edits_reject_missing_recordings_without_blocking_unrelated_legacy_edits() {
    let mut caption = timed_caption();
    let mut before = change(&config(), json!({"append":{"captionSegments":[caption]}}));
    caption["recordingSegment"] = json!(1);
    for (original, edits) in [
        (config(), json!({"append":{"captionSegments":[caption]}})),
        (
            before.clone(),
            json!({"set":{"captions":{"segments":[caption]}}}),
        ),
        (
            before.clone(),
            json!({"update":{"captionSegments":[{"index":0,"set":{"recordingSegment":1}}]}}),
        ),
    ] {
        let error = prepare(&original, edits, &[8.0], &[8.0]).unwrap_err();
        assert!(error.contains("missing recordingSegment 1"), "{error}");
    }
    let tied = change(
        &before,
        json!({"update":{"captionSegments":[
            {"index":0,"set":{"recordingSegment":0}}
        ]}}),
    );
    assert_eq!(
        tied.timeline.unwrap().caption_segments[0].text,
        "SECRET visible"
    );
    before.captions.as_mut().unwrap().segments[0].recording_clip = Some(1);
    let restyled = change(
        &before,
        json!({"set":{"captions":{"settings":{"size":45}}}}),
    );
    assert_eq!(json!(restyled.captions.unwrap().segments[0]), caption);
}

#[test]
fn reordered_caption_matches_the_renderers_punctuation_spacing() {
    let mut spoken = timed_caption();
    spoken["text"] = json!("SECRET, visible");
    spoken["words"][0]["text"] = json!("SECRET,");
    let before = change(
        &config(),
        json!({"set":{
            "timeline":{"segments":[{"start":1,"end":2,"timescale":1}]},
            "captions":{"segments":[spoken]}
        }}),
    );
    let after = change(
        &before,
        json!({"set":{"captions":{"segments":[
            {"id":"pre","text":"other","start":0,"end":0.1},
            {"id":"new","text":"SECRET , visible","start":0.125,"end":1.875}
        ]}}}),
    );
    assert_eq!(
        json!(after.captions.unwrap().segments[1].words),
        spoken["words"]
    );
    assert_eq!(after.timeline.unwrap().caption_segments[0].text, "visible");
}

#[test]
fn caption_no_ops_and_shorter_ranges_preserve_cut_words_in_every_repeat() {
    let caption = timed_caption();
    for clips in [
        json!([{"start":1,"end":2,"timescale":1}]),
        json!([
            {"start":0,"end":2,"timescale":1},
            {"start":1,"end":2,"timescale":1},
            {"start":1,"end":2,"timescale":2}
        ]),
    ] {
        let before = change(
            &config(),
            json!({"set":{"timeline":{"segments":clips},"captions":{"segments":[caption]}}}),
        );
        let source = &before.captions.as_ref().unwrap().segments[0];
        let original = &before.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(original.last().unwrap().text, "visible");
        for fields in [
            json!({"text":"SECRET visible"}),
            json!({"end":1.875}),
            json!({"start":0.125000001,"end":1.87500001}),
        ] {
            let same = change(
                &before,
                json!({"update":{"captionSegments":[{"index":0,"set":fields}]}}),
            );
            assert_eq!(json!(same), json!(before));
        }
        let mut replacement = caption.clone();
        replacement.as_object_mut().unwrap().remove("words");
        let same = change(
            &before,
            json!({"set":{"captions":{"segments":[replacement]}}}),
        );
        assert_eq!(json!(same), json!(before));
        replacement["end"] = json!(1.75);
        for edits in [
            json!({"update":{"captionSegments":[{"index":0,"set":{"end":1.75}}]}}),
            json!({"set":{"captions":{"segments":[replacement]}}}),
        ] {
            let after = change(&before, edits);
            let words = &after.captions.as_ref().unwrap().segments[0].words;
            assert_eq!(json!(words[0]), json!(source.words[0]));
            assert_eq!(words[1].end, 1.75);
            let projected = &after.timeline.as_ref().unwrap().caption_segments;
            assert_eq!(projected.len(), original.len());
            for (new, old) in projected.iter().zip(original) {
                assert_eq!(new.text, old.text);
            }
        }
        replacement["words"] = json!([]);
        let mut exposed = caption.clone();
        exposed["words"][0]["end"] = json!(1.0625);
        for edits in [
            json!({"update":{"captionSegments":[{"index":0,"set":{"words":[]}}]}}),
            json!({"set":{"captions":{"segments":[replacement]}}}),
            json!({"set":{"captions":{"segments":[exposed]}}}),
        ] {
            let error = prepare(&before, edits, &[8.0], &[8.0]).unwrap_err();
            assert!(error.contains("would reveal words from a cut"), "{error}");
        }
    }
}

#[test]
fn caption_renames_and_batched_updates_preserve_the_latest_word_timings() {
    let cut = change(
        &config(),
        json!({"set":{"timeline":{"segments":[
            {"start":0,"end":2,"timescale":1},
            {"start":1,"end":2,"timescale":1}
        ]}}}),
    );
    let caption = timed_caption();
    let before = change(&cut, json!({"append":{"captionSegments":[caption]}}));
    let replay = change(
        &cut,
        json!({
            "set":{"captions":{"segments":[caption]}},
            "update":{"captionSegments":[{"index":0,"set":{"end":1.875}}]}
        }),
    );
    assert_eq!(json!(replay), json!(before));

    let mut fresh_words = caption["words"].clone();
    fresh_words[0]["end"] = json!(0.75);
    for (project, edits, expected_end) in [
        (
            &before,
            json!({"update":{"captionSegments":[
                {"index":0,"set":{"id":"renamed","end":1.75}}
            ]}}),
            0.875,
        ),
        (
            &before,
            json!({"set":{"captions":{"segments":[
                {"id":"renamed","text":"SECRET visible","start":0.125,"end":1.75}
            ]}}}),
            0.875,
        ),
        (
            &before,
            json!({"update":{"captionSegments":[
                {"index":0,"set":{"words":fresh_words}},
                {"index":0,"set":{"id":"renamed","end":1.75}}
            ]}}),
            0.75,
        ),
        (
            &cut,
            json!({
                "set":{"captions":{"segments":[
                    {"id":"remove","text":"Discard","start":0,"end":0.1},caption
                ]}},
                "update":{"captionSegments":[{"index":1,"set":{"id":"renamed","end":1.75}}]},
                "remove":{"captionSegments":[0]}
            }),
            0.875,
        ),
    ] {
        let after = change(project, edits);
        let source = &after.captions.as_ref().unwrap().segments[0];
        assert_eq!(source.id, "renamed");
        assert_eq!(source.words[0].end, expected_end);
        assert_eq!(source.words[1].end, 1.75);
        let projected = &after.timeline.as_ref().unwrap().caption_segments;
        assert_eq!(projected.len(), 2);
        assert_eq!(projected[0].text, "SECRET visible");
        assert_eq!(projected[1].text, "visible");
    }
    let clearing = json!({"captionSegments":[{"index":0,"set":{
        "id":"renamed","end":1.75,"words":[]
    }}]});
    for (project, edits) in [
        (&before, json!({"update":clearing})),
        (
            &cut,
            json!({"set":{"captions":{"segments":[caption]}},"update":clearing}),
        ),
    ] {
        let error = prepare(project, edits, &[8.0], &[8.0]).unwrap_err();
        assert!(error.contains("would reveal words from a cut"), "{error}");
    }
}

#[test]
fn caption_token_splits_must_preserve_the_visible_text_of_each_occurrence() {
    let mut caption = timed_caption();
    caption["text"] = json!("SECRET, visible");
    caption["words"][0]["text"] = json!(" SECRET,");
    let before = change(
        &config(),
        json!({"set":{
            "timeline":{"segments":[
                {"start":0,"end":2,"timescale":1},
                {"start":1,"end":2,"timescale":1}
            ]},
            "captions":{"segments":[caption]}
        }}),
    );
    let mut words = json!([
        {"start":0.125,"end":0.75,"text":"SECRET"},
        {"start":0.75,"end":0.875,"text":","},
        {"start":1.125,"end":1.875,"text":" visible"}
    ]);
    let edit = |words: &Value| {
        json!({"update":{"captionSegments":[
            {"index":0,"set":{"words":words}}
        ]}})
    };
    let after = change(&before, edit(&words));
    let projected = &after.timeline.as_ref().unwrap().caption_segments;
    assert_eq!(projected[0].text, "SECRET, visible");
    assert_eq!(projected[1].text, "visible");
    words[1]["end"] = json!(1.0625);
    let error = prepare(&before, edit(&words), &[8.0], &[8.0]).unwrap_err();
    assert!(error.contains("would reveal words from a cut"), "{error}");
}

#[test]
fn integer_caption_no_ops_preserve_words_and_crossing_a_cut_is_rejected() {
    let before = change(
        &config(),
        json!({
            "set":{"timeline":{"segments":[
                {"start":0,"end":1.5,"timescale":1},
                {"start":2.5,"end":4,"timescale":1}
            ]}},
            "append":{"captionSegments":[{
                "id":"spoken","start":1,"end":2,"text":"SECRET",
                "words":[{"start":1,"end":2,"text":"SECRET"}]
            }]}
        }),
    );
    let same = change(
        &before,
        json!({"update":{"captionSegments":[{"index":0,"set":{"start":1,"end":2}}]}}),
    );
    assert_eq!(json!(same), json!(before));
    let error = prepare(
        &before,
        json!({"update":{"captionSegments":[{"index":0,"set":{"end":3}}]}}),
        &[8.0],
        &[8.0],
    )
    .unwrap_err();
    assert!(error.contains("would reveal words from a cut"), "{error}");
}

#[test]
fn explicit_caption_words_cannot_override_new_text_or_timing() {
    let segment = json!({
        "id":"caption","start":1,"end":3,"text":"PRIVATE",
        "words":[{"start":1,"end":3,"text":"PRIVATE"}]
    });
    let before = change(&config(), json!({"append":{"captionSegments":[segment]}}));
    for (key, value) in [
        ("text", json!("REDACTED")),
        ("start", json!(0.5)),
        ("end", json!(4)),
    ] {
        let mut stale = segment.clone();
        stale[key] = value;
        for changes in [
            json!({"set":{"captions":{"segments":[stale]}}}),
            json!({"update":{"captionSegments":[{"index":0,"set":stale}]}}),
        ] {
            let error = prepare(&before, changes, &[8.0], &[8.0]).unwrap_err();
            assert!(error.contains("words would override"), "{error}");
        }
        let changes = json!({"append":{"captionSegments":[stale]}});
        assert!(prepare(&config(), changes, &[8.0], &[8.0]).is_err());
    }
}

#[test]
fn explicit_caption_words_round_trip_punctuation_spacing_and_legacy_bounds() {
    let segment = json!({
        "id":"spoken","start":1,"end":3,"text":"Hello,  Café!",
        "words":[
            {"start":1,"end":1.5,"text":" Hello"},
            {"start":1.5,"end":1.75,"text":","},
            {"start":1.75,"end":2.75,"text":" Café"},
            {"start":2.75,"end":3,"text":"!"}
        ]
    });
    let mut original = change(&config(), json!({"append":{"captionSegments":[segment]}}));
    assert_eq!(
        original.timeline.as_ref().unwrap().caption_segments[0].text,
        "Hello, Café!"
    );
    let restored = change(
        &original,
        json!({"set":{"captions":{"segments":[segment]}}}),
    );
    assert_eq!(json!(restored), json!(original));
    let old = &mut original.captions.as_mut().unwrap().segments[0];
    old.text = " Hello , Café ! ".into();
    old.end = 3.125;
    let legacy = json!(old);
    let replayed = change(
        &original,
        json!({"update":{"captionSegments":[{"index":0,"set":legacy}]}}),
    );
    assert_eq!(json!(replayed.captions), json!(original.captions));
    let restyled = change(
        &original,
        json!({"set":{"captions":{"settings":{"size":45}}}}),
    );
    assert_eq!(json!(restyled.captions.unwrap().segments[0]), legacy);
}

#[test]
fn retiming_a_caption_accepts_the_spacing_it_was_saved_with() {
    let mut segment = json!({
        "id":"spoken","start":1,"end":3,"text":"built with .NET",
        "words":[
            {"start":1,"end":1.5,"text":"built"},
            {"start":1.5,"end":2,"text":"with"},
            {"start":2,"end":3,"text":".NET"}
        ]
    });
    let mut original = change(&config(), json!({"append":{"captionSegments":[segment]}}));
    original.captions.as_mut().unwrap().segments[0].text = "built with.NET".into();
    segment["text"] = json!("built with.NET");
    segment["start"] = json!(1.25);
    segment["words"][0]["start"] = json!(1.25);
    let retimed = change(
        &original,
        json!({"update":{"captionSegments":[{"index":0,"set":segment}]}}),
    );
    assert_eq!(retimed.captions.unwrap().segments[0].start, 1.25);

    let respaced = change(
        &original,
        json!({"update":{"captionSegments":[{"index":0,"set":{"text":"built with .NET"}}]}}),
    );
    let before = &original.captions.as_ref().unwrap().segments[0];
    let after = &respaced.captions.unwrap().segments[0];
    assert_eq!(after.text, "built with .NET");
    assert_eq!(json!(after.words), json!(before.words));

    let mut legacy_bounds = original;
    legacy_bounds.captions.as_mut().unwrap().segments[0].end = 3.125;
    let respaced_legacy = change(
        &legacy_bounds,
        json!({"update":{"captionSegments":[{"index":0,"set":{"text":"built with .NET"}}]}}),
    );
    let legacy_before = &legacy_bounds.captions.as_ref().unwrap().segments[0];
    let legacy_after = &respaced_legacy.captions.unwrap().segments[0];
    assert_eq!(legacy_after.text, "built with .NET");
    assert_eq!(legacy_after.end, 3.125);
    assert_eq!(json!(legacy_after.words), json!(legacy_before.words));
}

#[test]
fn sparse_changes_preserve_other_settings_and_untouched_track_items() {
    let before = change(
        &config(),
        json!({
            "set":{"camera":{"mirror":true},"cursor":{"hideWhenIdle":true}},
            "append":{"textSegments":[
                {"start":1,"end":2,"content":"First"},
                {"start":2,"end":3,"content":"Second","fontSize":55},
                {"start":3,"end":4,"content":"Third"}
            ]}
        }),
    );
    let after = change(
        &before,
        json!({
            "set":{"cursor":{"type":"tahoe","motionBlur":0.25},"background":{"source":{"type":"gradient","from":[1,2,3],"to":[4,5,6]}}},
            "update":{"textSegments":[{"index":1,"set":{"content":"Edited"}}]},
            "remove":{"textSegments":[0,2]},
            "append":{"textSegments":[{"start":4,"end":6,"content":"End"}]}
        }),
    );
    assert!(after.camera.mirror && after.cursor.hide_when_idle);
    assert_eq!(after.screen_motion_blur, 0.25);
    let text = &after.timeline.unwrap().text_segments;
    assert_eq!(text.len(), 2);
    assert_eq!(text[0].content, "Edited");
    assert_eq!(text[0].font_size, 55.0);
    assert_eq!(text[1].content, "End");
}

#[test]
fn overlay_text_can_extend_output_without_stretching_the_recording() {
    let edited = change(
        &config(),
        json!({"append":{"textSegments":[{"start":0,"end":20}]}}),
    );
    let timeline = edited.timeline.unwrap();
    assert_eq!(timeline.text_segments.len(), 1);
    assert_eq!(timeline.text_segments[0].end, 20.0);
    assert_eq!(timeline.video_duration(), 8.0);
    assert_eq!(timeline.duration(), 20.0);
    assert!(timeline.get_frame_mapping(12.0).is_none());
}

#[test]
fn invalid_edits_cannot_silently_disappear_or_damage_the_timeline() {
    for bad in [
        json!({}),
        json!({"settings":{"cursor":{"hide":true}}}),
        json!({"set":{"cursor":{"hied":true}}}),
        json!({"set":{"background":{"source":{"type":"color","colour":[1,2,3]}}}}),
        json!({"set":{"background":{"crop":{"position":{"x":0,"y":0},"size":{"x":0,"y":4}}}}}),
        json!({"append":{"zoomSegments":[{"start":1,"end":3,"amount":1.5,"mode":"missing"}]}}),
        json!({"append":{"maskSegments":[{"start":2,"end":1}]}}),
        json!({"append":{"textSegments":[{"start":0,"end":1_000_000_000}]}}),
        json!({"append":{"zoomSegments":[{"start":0,"end":20,"amount":1.5,"mode":"auto"}]}}),
        json!({"append":{"markers":[{"time":1}]}}),
        json!({"append":{"transitions":[{"type":"typo","segmentIndex":1,"duration":0.25}]}}),
        json!({"update":{"segments":[{"index":0,"set":{"recordingSegment":1}}]}}),
        json!({"update":{"segments":[{"index":0,"set":{"timescale":0}}]}}),
        json!({"update":{"segments":[{"index":0,"set":{"end":9}}]}}),
        json!({"remove":{"segments":[0]}}),
        json!({"remove":{"shapeSegments":[1]}}),
        json!({"append":{"mistake":[]}}),
        json!({"set":{"captions":false},"append":{"captionSegments":[{}]}}),
    ] {
        assert!(
            prepare(&config(), bad.clone(), &[8.0], &[8.0]).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn staged_edits_preserve_original_bytes_and_refuse_stale_writes_and_undo() {
    let dir = project();
    let project = dir.path();
    let original = "{ \"background\": { \"padding\": 7 } }\n";
    fs::write(project.join(CONFIG), original).unwrap();
    let rev = revision(project).unwrap();
    let meta = load_meta(project).unwrap();
    assert_eq!(
        meta.try_project_config_read_only()
            .unwrap()
            .background
            .padding,
        7.0
    );
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), original);
    let snapshot = Snapshot::read(project, Some(&rev)).unwrap();
    let stale = Snapshot::read(project, Some(&rev)).unwrap();
    let edited = serde_json::to_string(&config()).unwrap();
    let next = snapshot.with_config(Some(&edited));
    snapshot.save(project, &edited, next.clone()).unwrap();
    assert_eq!(revision(project).unwrap(), next);
    assert!(stale.save(project, "{}", String::new()).is_err());
    assert!(undo(project, Some(&rev), false).is_err());
    undo(project, Some(&next), true).unwrap();
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), edited);
    fs::write(project.join(CONFIG), "{}").unwrap();
    assert!(undo(project, None, false).is_err());
    fs::write(project.join(CONFIG), &edited).unwrap();
    undo(project, Some(&next), false).unwrap();
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), original);
    assert_eq!(revision(project).unwrap(), rev);
}

#[test]
fn first_edit_undo_restores_an_absent_config_and_edit_locks_are_exclusive() {
    let dir = project();
    let project = dir.path();
    let guard = lock(project).unwrap();
    assert!(lock(project).is_err());
    drop(guard);
    let snapshot = Snapshot::read(project, None).unwrap();
    let next = snapshot.with_config(Some("{}"));
    snapshot.save(project, "{}", next).unwrap();
    undo(project, None, false).unwrap();
    assert!(!project.join(CONFIG).exists());
    assert!(undo(project, None, false).is_err());
}

#[test]
fn desktop_editor_lock_blocks_config_edit_and_undo_but_allows_preview() {
    let dir = project();
    let project = dir.path();
    let first = Snapshot::read(project, None).unwrap();
    let next = first.with_config(Some("{}"));
    first.save(project, "{}", next.clone()).unwrap();
    let editor = ProjectEditLock::try_acquire(&project.canonicalize().unwrap()).unwrap();
    let original_undo = fs::read(project.join(UNDO)).unwrap();
    let snapshot = Snapshot::read(project, Some(&next)).unwrap();
    let edited = r#"{"background":{"padding":8}}"#;
    let after = snapshot.with_config(Some(edited));
    for error in [
        crate::project::config_set(project.to_owned(), edited, OutputFormat::Text).unwrap_err(),
        snapshot.save(project, edited, after).unwrap_err(),
        undo(project, Some(&next), false).unwrap_err(),
    ] {
        assert!(error.contains("Close its Cap desktop editor"), "{error}");
    }
    undo(project, Some(&next), true).unwrap();
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), "{}");
    assert_eq!(fs::read(project.join(UNDO)).unwrap(), original_undo);
    drop(editor);
    undo(project, Some(&next), false).unwrap();
    assert!(!project.join(CONFIG).exists());
}

fn stage_second_edit(project: &Path) -> PendingEdit<'_> {
    let first = Snapshot::read(project, None).unwrap();
    let next = first.with_config(Some("{}"));
    first.save(project, "{}", next.clone()).unwrap();
    let second = Snapshot::read(project, Some(&next)).unwrap();
    let edited = r#"{"background":{"padding":7}}"#;
    let after = second.with_config(Some(edited));
    second.stage_edit(project, edited, after).unwrap()
}

#[test]
fn failed_config_commit_keeps_the_previous_undo() {
    let dir = project();
    let project = dir.path();
    let pending = stage_second_edit(project);
    fs::remove_file(pending.config.path()).unwrap();
    assert!(pending.commit().unwrap_err().contains("Cannot commit"));
    assert!(!project.join(PENDING_UNDO).exists());
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), "{}");
    undo(project, None, false).unwrap();
    assert!(!project.join(CONFIG).exists());
}

#[test]
fn revision_change_after_staging_keeps_the_previous_undo() {
    let dir = project();
    let project = dir.path();
    let pending = stage_second_edit(project);
    let previous = fs::read(project.join(UNDO)).unwrap();
    fs::write(project.join("captions.json"), "[]").unwrap();
    assert!(pending.commit().unwrap_err().contains("Project changed"));
    assert!(!project.join(PENDING_UNDO).exists());
    assert_eq!(fs::read(project.join(UNDO)).unwrap(), previous);
    assert!(undo(project, None, false).is_err());
    fs::remove_file(project.join("captions.json")).unwrap();
    undo(project, None, false).unwrap();
    assert!(!project.join(CONFIG).exists());
}

#[test]
fn interrupted_undo_promotion_recovers_only_the_committed_edit() {
    let dir = project();
    let project = dir.path();
    {
        let mut pending = stage_second_edit(project);
        persist(pending.config, &project.join(CONFIG)).unwrap();
        pending.backup.disable_cleanup(true);
    }
    let previous = fs::read(project.join(UNDO)).unwrap();
    undo(project, None, true).unwrap();
    assert_eq!(fs::read(project.join(UNDO)).unwrap(), previous);
    assert!(project.join(PENDING_UNDO).exists());
    undo(project, None, false).unwrap();
    assert!(!project.join(PENDING_UNDO).exists());
    assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), "{}");
    assert!(undo(project, None, false).is_err());
}

#[test]
fn unrecognized_undo_files_are_never_replaced() {
    for name in [UNDO, PENDING_UNDO] {
        let dir = project();
        let project = dir.path();
        let path = project.join(name);
        fs::write(&path, "unrelated").unwrap();
        let snapshot = Snapshot::read(project, None).unwrap();
        let next = snapshot.with_config(Some("{}"));
        assert!(snapshot.save(project, "{}", next).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "unrelated");
        assert!(!project.join(CONFIG).exists());
    }
}

#[test]
fn exact_aspect_ratios_survive_compatible_saves_and_further_edits() {
    for (exact, legacy) in [
        ("fiveByFour", "classic"),
        ("threeByTwo", "classic"),
        ("fourByFive", "tall"),
    ] {
        let edited = change(&config(), json!({"set":{"aspectRatio":exact}}));
        let raw = edited.to_file_json().unwrap();
        let disk: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(disk["aspectRatio"], legacy);
        assert_eq!(disk["aspectRatioExact"], exact);
        let loaded = decode_file(&raw).unwrap();
        let next = change(&loaded, json!({"set":{"camera":{"mirror":true}}}));
        assert_eq!(json!(next)["aspectRatio"], exact);
    }
    assert!(decode_file(r#"{"aspectRatioExact":"unknown"}"#).is_err());
    assert!(decode_file(r#"{"aspectRatioExact":"fiveByFour","futureSetting":true}"#).is_err());
}

#[test]
fn config_set_keeps_the_exact_aspect_ratio_of_a_saved_file() {
    let dir = project();
    let project = dir.path();
    for exact in ["fiveByFour", "threeByTwo", "fourByFive"] {
        change(&config(), json!({"set":{"aspectRatio":exact}}))
            .write(project)
            .unwrap();
        let saved = fs::read_to_string(project.join(CONFIG)).unwrap();
        crate::project::config_set(project.to_owned(), &saved, OutputFormat::Text).unwrap();
        assert_eq!(fs::read_to_string(project.join(CONFIG)).unwrap(), saved);

        let mut changed: Value = serde_json::from_str(&saved).unwrap();
        changed["aspectRatio"] = json!("square");
        crate::project::config_set(project.to_owned(), &changed.to_string(), OutputFormat::Text)
            .unwrap();
        let disk: Value =
            serde_json::from_str(&fs::read_to_string(project.join(CONFIG)).unwrap()).unwrap();
        assert_eq!(disk["aspectRatio"], "square");
        assert!(disk.get("aspectRatioExact").is_none());
    }
}

#[test]
fn voice_presets_set_the_bands_and_preserve_independent_declick() {
    let initial = change(
        &config(),
        json!({"update":{"segments":[{"index":0,"set":{"voiceEq":{"preset":"broadcast","declick":"strong"}}}]}}),
    );
    let mut expected = cap_project::VoiceEq::from_preset(cap_project::VoiceEqPreset::Broadcast);
    expected.declick = cap_project::VoiceDeclick::Strong;
    assert_eq!(
        initial.timeline.as_ref().unwrap().segments[0].voice_eq,
        Some(expected)
    );
    let next = change(
        &initial,
        json!({"update":{"segments":[{"index":0,"set":{"voiceEq":{"preset":"warm","high":{"gainDb":1.0}}}}]}}),
    );
    expected = expected.with_preset(cap_project::VoiceEqPreset::Warm);
    expected.high.gain_db = 1.0;
    assert_eq!(
        next.timeline.as_ref().unwrap().segments[0].voice_eq,
        Some(expected)
    );
    let replacement = change(
        &next,
        json!({"set":{"timeline":{"segments":[{"start":1,"end":4,"timescale":1,"voiceEq":{"preset":"bright"}}]}}}),
    );
    assert_eq!(
        replacement.timeline.unwrap().segments[0].voice_eq,
        Some(cap_project::VoiceEq::from_preset(
            cap_project::VoiceEqPreset::Bright
        ))
    );
}

#[test]
fn new_controls_are_validated_and_manual_offsets_survive_loading() {
    let before = change(
        &config(),
        json!({"set":{"clips":[{"index":0,"offsetsAutoCalculated":true}]}}),
    );
    let edited = change(
        &before,
        json!({
            "set":{"cursor":{"follow":"trailing","pressAnimation":"held"},"background":{"paddingMode":"even"}},
            "update":{"clips":[{"index":0,"set":{"offsets":{"camera":0.25}}}]},
            "append":{"zoomSegments":[{"start":0,"end":1,"mode":"auto","amount":2,"inSpeed":2,"outSpeed":0.5}]}
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    edited.write(dir.path()).unwrap();
    let reopened = ProjectConfiguration::load_read_only(dir.path()).unwrap();
    assert_eq!(reopened.clips[0].offsets.camera, 0.25);
    assert!(!reopened.clips[0].offsets_auto_calculated);
    assert_eq!(reopened.cursor.follow, cap_project::CursorFollow::Trailing);
    assert_eq!(reopened.timeline.unwrap().zoom_segments[0].out_speed, 0.5);
    for invalid in [
        json!({"set":{"audioVisuals":{"color":"bad-color"}}}),
        json!({"set":{"audioVisuals":{"size":2}}}),
        json!({"set":{"autoZoomPending":true}}),
        json!({"set":{"clipAlignmentVersion":0}}),
        json!({"set":{"aspectRatioExact":"tall"}}),
        json!({"set":{"clips":[{"index":3}]}}),
        json!({"set":{"clips":["bad"]},"update":{"clips":[{"index":0,"set":{"offsets":{"camera":0.5}}}]}}),
        json!({"update":{"segments":[{"index":0,"set":{"voiceEq":{"highPassHz":400}}}]}}),
        json!({"append":{"zoomSegments":[{"start":0,"end":1,"mode":"auto","amount":2,"inSpeed":"fast"}]}}),
        json!({"append":{"zoomSegments":[{"start":0,"end":1,"mode":"auto","amount":2,"outSpeed":6}]}}),
    ] {
        assert!(
            prepare(&before, invalid.clone(), &[8.0], &[8.0]).is_err(),
            "{invalid}"
        );
    }
}
