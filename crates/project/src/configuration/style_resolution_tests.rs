use super::*;

fn baseline_style_at(project: &ProjectConfiguration, time: f64) -> Cow<'_, ProjectConfiguration> {
    let mut configuration = Cow::Borrowed(project);
    if let Some(background) =
        project.style_override_at(time, |overrides| overrides.background.as_ref())
    {
        configuration.to_mut().background = background.clone();
    }
    if let Some(camera) = project.style_override_at(time, |overrides| overrides.camera.as_ref()) {
        configuration.to_mut().camera = camera.clone();
    }
    if let Some(cursor) = project.style_override_at(time, |overrides| overrides.cursor.as_ref()) {
        configuration.to_mut().cursor = cursor.clone();
    }
    configuration
}

fn fixture(count: usize, overlap: bool) -> ProjectConfiguration {
    let mut timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
        "segments": [{"start": 0.0, "end": 3600.0, "timescale": 1.0}],
        "zoomSegments": []
    }))
    .unwrap();
    timeline.style_segments = (0..count)
        .map(|index| {
            let start = if overlap {
                (index % 7) as f64 * 0.5
            } else {
                index as f64 * 2.0
            };
            StyleSegment {
                start,
                end: start + 1.0,
                track: (index % 4) as u32,
                enabled: index % 11 != 10,
                overrides: StyleOverrides {
                    background: (index % 3 != 1).then(|| BackgroundConfiguration {
                        padding: index as f64,
                        ..Default::default()
                    }),
                    camera: (index % 3 != 2).then(|| Camera {
                        size: index as f32,
                        ..Default::default()
                    }),
                    cursor: (index % 3 != 0).then(|| CursorConfiguration {
                        size: index as u32,
                        ..Default::default()
                    }),
                    camera_only_padding: Some(index as f64),
                },
                ..Default::default()
            }
        })
        .collect();
    ProjectConfiguration {
        timeline: Some(timeline),
        ..Default::default()
    }
}

#[test]
fn one_pass_styles_match_independent_group_selection() {
    let mut project = fixture(70, true);
    let timeline = project.timeline.as_mut().unwrap();
    for (index, start, end) in [
        (0, -0.0, 5.0),
        (1, 0.0, 5.0),
        (2, -1.0, 5.0),
        (3, f64::NAN, 5.0),
        (4, 0.0, f64::INFINITY),
        (5, 3.0, 2.0),
        (6, 2.0, 2.0),
    ] {
        timeline.style_segments[index].start = start;
        timeline.style_segments[index].end = end;
    }
    let original = serde_json::to_value(&project).unwrap();
    let project = Arc::new(project);
    let cache = ProjectStyleCache::default();
    let times = [
        -1.0,
        -0.0,
        0.0,
        0.5,
        0.5_f64.next_down(),
        0.5_f64.next_up(),
        1.0,
        2.0,
        3.0,
        3.5,
        4.0,
        5.0,
        10.0,
        f64::NAN,
        f64::NEG_INFINITY,
        f64::INFINITY,
    ];
    for time in times.into_iter().chain(times.into_iter().rev()) {
        let expected = baseline_style_at(&project, time);
        let actual = project.style_at(time);
        assert_eq!(
            matches!(actual, Cow::Borrowed(_)),
            matches!(expected, Cow::Borrowed(_))
        );
        assert_eq!(
            serde_json::to_value(actual.as_ref()).unwrap(),
            serde_json::to_value(expected.as_ref()).unwrap()
        );
        let cached = cache.resolve(&project, time);
        assert_eq!(
            serde_json::to_value(cached.as_ref()).unwrap(),
            serde_json::to_value(expected.as_ref()).unwrap()
        );
        assert_eq!(
            Arc::ptr_eq(&cached, &project),
            matches!(expected, Cow::Borrowed(_))
        );
    }
    assert_eq!(serde_json::to_value(project.as_ref()).unwrap(), original);
    let project = ProjectConfiguration::default();
    assert!(matches!(project.style_at(1.0), Cow::Borrowed(_)));
}

#[test]
fn cached_styles_follow_edits_and_keep_old_frames_unchanged() {
    let cache = ProjectStyleCache::default();
    let mut source = Arc::new(fixture(1, false));
    let first = cache.resolve(&source, 0.25);
    assert!(Arc::ptr_eq(&first, &cache.resolve(&source, 0.75)));
    assert!(Arc::get_mut(&mut source).is_none());
    let mut frame = Arc::clone(&first);
    Arc::make_mut(&mut frame).background.padding = 99.0;
    assert_eq!(cache.resolve(&source, 0.5).background.padding, 0.0);
    Arc::make_mut(&mut source).hidden_text_segments.push(17);
    let updated = cache.resolve(&source, 0.5);
    assert_eq!(updated.hidden_text_segments, [17]);
    assert!(first.hidden_text_segments.is_empty());
    assert!(!Arc::ptr_eq(&first, &updated));
    assert!(Arc::ptr_eq(&cache.resolve(&source, 1.0), &source));
    let old = Arc::downgrade(&updated);
    drop(updated);
    let replacement = Arc::new(fixture(1, false));
    assert!(
        cache
            .resolve(&replacement, 0.5)
            .hidden_text_segments
            .is_empty()
    );
    assert!(old.upgrade().is_none());
}

#[test]
fn concurrent_frames_share_the_cached_snapshot() {
    let source = Arc::new(fixture(1, false));
    let cache = ProjectStyleCache::default();
    let barrier = std::sync::Barrier::new(8);
    let frames = std::thread::scope(|scope| {
        (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    cache.resolve(&source, 0.5)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(frames.iter().all(|frame| Arc::ptr_eq(frame, &frames[0])));
}

#[test]
fn concurrent_projects_never_exchange_cached_snapshots() {
    let cache = ProjectStyleCache::default();
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4)
            .map(|worker| {
                let cache = &cache;
                scope.spawn(move || {
                    let mut project = fixture(1, false);
                    project.hidden_text_segments.push(worker);
                    let source = Arc::new(project);
                    for _ in 0..200 {
                        assert_eq!(cache.resolve(&source, 0.5).hidden_text_segments, [worker]);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    });
}

#[test]
#[ignore]
fn benchmark_style_resolution() {
    use std::{hint::black_box, time::Instant};
    for count in [0, 20, 200, 1000] {
        let project = fixture(count, false);
        for active in [false, true] {
            let time = if active && count > 0 {
                let segment = project
                    .timeline
                    .as_ref()
                    .unwrap()
                    .style_segments
                    .iter()
                    .skip(count / 2)
                    .find(|segment| segment.enabled)
                    .unwrap();
                segment.start + 0.25
            } else {
                count as f64 * 2.0 + 0.25
            };
            let expected = baseline_style_at(&project, time);
            let actual = project.style_at(time);
            assert_eq!(matches!(actual, Cow::Owned(_)), active && count > 0);
            assert_eq!(
                serde_json::to_value(actual.as_ref()).unwrap(),
                serde_json::to_value(expected.as_ref()).unwrap()
            );
            let run = |baseline: bool, iterations| {
                let started = Instant::now();
                for _ in 0..iterations {
                    let output = if baseline {
                        baseline_style_at(black_box(&project), black_box(time))
                    } else {
                        black_box(&project).style_at(black_box(time))
                    };
                    black_box(output);
                }
                started.elapsed().as_secs_f64() * 1e9 / f64::from(iterations)
            };
            let iterations = if active && count > 0 { 1000 } else { 10000 };
            run(true, 10);
            run(false, 10);
            let mut baseline = Vec::new();
            let mut single = Vec::new();
            for sample in 0..7 {
                if sample % 2 == 0 {
                    baseline.push(run(true, iterations));
                    single.push(run(false, iterations));
                } else {
                    single.push(run(false, iterations));
                    baseline.push(run(true, iterations));
                }
            }
            baseline.sort_by(f64::total_cmp);
            single.sort_by(f64::total_cmp);
            println!(
                "styles={count} active={active} before_ns={:.3} after_ns={:.3} speedup={:.2}",
                baseline[3],
                single[3],
                baseline[3] / single[3]
            );
        }
    }
}

fn baseline_cursor_at(project: &ProjectConfiguration, time: f64) -> &CursorConfiguration {
    project
        .style_override_at(time, |overrides| overrides.cursor.as_ref())
        .unwrap_or(&project.cursor)
}

fn baseline_padding_at(project: &ProjectConfiguration, time: f64) -> f64 {
    project
        .style_override_at(time, |overrides| {
            overrides
                .camera_only_padding
                .as_ref()
                .filter(|padding| padding.is_finite())
        })
        .copied()
        .unwrap_or(0.0)
        .clamp(0.0, 40.0)
}

fn baseline_requires_camera(project: &ProjectConfiguration) -> bool {
    !project.camera.hide
        || project.timeline.as_ref().is_some_and(|timeline| {
            timeline.style_segments.iter().any(|segment| {
                segment.is_active_at(segment.start)
                    && segment
                        .overrides
                        .camera
                        .as_ref()
                        .is_some_and(|camera| !camera.hide)
            })
        })
}

fn random_project(seed: u64, count: usize) -> ProjectConfiguration {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1);
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut segments = Vec::with_capacity(count);
    for index in 0..count {
        let start_choice = next() % 8;
        let start = match start_choice {
            0 => 0.0,
            1 => -0.0,
            2 => (next() % 20) as f64 * 0.5,
            3 => (next() % 100) as f64 / 37.0,
            4 => -((next() % 5) as f64),
            5 => f64::NAN,
            6 => f64::INFINITY,
            _ => (next() % 30) as f64,
        };
        let end_choice = next() % 7;
        let end = match end_choice {
            0 => start + (next() % 10) as f64 * 0.25,
            1 => start,
            2 => start - 1.0,
            3 => start + 5.0,
            4 => f64::INFINITY,
            5 => f64::NAN,
            _ => (next() % 40) as f64 * 0.75,
        };
        let track = (next() % 5) as u32;
        let enabled = next() % 9 != 0;
        let has_background = next() % 3 != 0;
        let has_camera = next() % 3 != 0;
        let has_cursor = next() % 3 != 0;
        let padding = match next() % 6 {
            0 => None,
            1 => Some(f64::NAN),
            2 => Some(f64::INFINITY),
            3 => Some(-5.0),
            4 => Some(45.0),
            _ => Some((next() % 30) as f64),
        };
        segments.push(StyleSegment {
            start,
            end,
            track,
            enabled,
            name: format!("style-{index}"),
            overrides: StyleOverrides {
                background: has_background.then(|| BackgroundConfiguration {
                    padding: (next() % 100) as f64,
                    shadow: (next() % 100) as f32,
                    ..Default::default()
                }),
                camera: has_camera.then(|| Camera {
                    size: (next() % 120) as f32,
                    hide: next() % 5 == 0,
                    ..Default::default()
                }),
                cursor: has_cursor.then(|| CursorConfiguration {
                    size: (next() % 200) as u32,
                    hide: next() % 5 == 0,
                    raw: next() % 4 == 0,
                    ..Default::default()
                }),
                camera_only_padding: padding,
            },
        });
    }
    ProjectConfiguration {
        timeline: Some(TimelineConfiguration {
            segments: Vec::new(),
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            style_segments: segments,
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        }),
        camera: Camera {
            hide: next() % 3 == 0,
            ..Default::default()
        },
        cursor: CursorConfiguration {
            hide: next() % 3 == 0,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn indexed_style_resolution_matches_linear_baseline_across_random_stacks() {
    for seed in 1..=10u64 {
        let count = 1 + (seed as usize * 13) % 80;
        let project = random_project(seed, count);
        let timeline = project.timeline.as_ref().unwrap();
        let mut times: Vec<f64> = vec![
            -1.0,
            -0.0,
            0.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.25,
            2.5,
            10.0,
            100.0,
        ];
        for segment in timeline.style_segments.iter().take(8) {
            if segment.start.is_finite() && segment.end.is_finite() {
                times.extend([
                    segment.start,
                    segment.start - f64::EPSILON,
                    segment.start + f64::EPSILON,
                    segment.end,
                    segment.end - f64::EPSILON,
                    segment.end + f64::EPSILON,
                    (segment.start + segment.end) * 0.5,
                ]);
            }
        }
        let unregistered_index = StyleIndex::from_project(&project);
        let snapshot = Arc::new(project.clone());
        let snapshot_index = register_project_snapshot(&snapshot);
        let cache = ProjectStyleCache::default();
        for &time in &times {
            let expected = baseline_style_at(&project, time);
            let actual = project.style_at(time);
            assert_eq!(
                serde_json::to_value(&actual.background).unwrap(),
                serde_json::to_value(&expected.background).unwrap(),
                "seed={seed} time={time}"
            );
            assert_eq!(
                serde_json::to_value(&actual.camera).unwrap(),
                serde_json::to_value(&expected.camera).unwrap(),
                "seed={seed} time={time}"
            );
            assert_eq!(
                serde_json::to_value(&actual.cursor).unwrap(),
                serde_json::to_value(&expected.cursor).unwrap(),
                "seed={seed} time={time}"
            );
            assert!(std::ptr::eq(
                baseline_cursor_at(&project, time),
                project.cursor_at(time)
            ));
            assert_eq!(
                baseline_padding_at(&project, time),
                project.camera_only_padding_at(time)
            );
            let view = project.style_view_at(time);
            assert_eq!(
                serde_json::to_value(view.background()).unwrap(),
                serde_json::to_value(&expected.background).unwrap()
            );
            assert_eq!(
                serde_json::to_value(view.camera()).unwrap(),
                serde_json::to_value(&expected.camera).unwrap()
            );
            assert_eq!(
                serde_json::to_value(view.cursor()).unwrap(),
                serde_json::to_value(&expected.cursor).unwrap()
            );
            let expected_selection = StyleSelection {
                background: project
                    .style_override_at(time, |o| o.background.as_ref())
                    .map(|value| {
                        timeline
                            .style_segments
                            .iter()
                            .position(|segment| {
                                segment
                                    .overrides
                                    .background
                                    .as_ref()
                                    .is_some_and(|background| std::ptr::eq(background, value))
                            })
                            .unwrap()
                    }),
                camera: project
                    .style_override_at(time, |o| o.camera.as_ref())
                    .map(|value| {
                        timeline
                            .style_segments
                            .iter()
                            .position(|segment| {
                                segment
                                    .overrides
                                    .camera
                                    .as_ref()
                                    .is_some_and(|camera| std::ptr::eq(camera, value))
                            })
                            .unwrap()
                    }),
                cursor: project
                    .style_override_at(time, |o| o.cursor.as_ref())
                    .map(|value| {
                        timeline
                            .style_segments
                            .iter()
                            .position(|segment| {
                                segment
                                    .overrides
                                    .cursor
                                    .as_ref()
                                    .is_some_and(|cursor| std::ptr::eq(cursor, value))
                            })
                            .unwrap()
                    }),
                camera_only_padding: project
                    .style_override_at(time, |o| {
                        o.camera_only_padding.as_ref().filter(|p| p.is_finite())
                    })
                    .map(|value| {
                        timeline
                            .style_segments
                            .iter()
                            .position(|segment| {
                                segment
                                    .overrides
                                    .camera_only_padding
                                    .as_ref()
                                    .is_some_and(|padding| std::ptr::eq(padding, value))
                            })
                            .unwrap()
                    }),
            };
            let selection = unregistered_index.selection_at(time);
            assert_eq!(selection.background, expected_selection.background);
            assert_eq!(selection.camera, expected_selection.camera);
            assert_eq!(selection.cursor, expected_selection.cursor);
            assert_eq!(
                selection.camera_only_padding,
                expected_selection.camera_only_padding
            );
            assert_eq!(
                snapshot_index.selection_at(time),
                unregistered_index.selection_at(time)
            );
            let styled_view = cache.resolve_view(&snapshot, time);
            assert_eq!(styled_view.selection(), snapshot_index.selection_at(time));
            let cached = cache.resolve(&snapshot, time);
            assert_eq!(
                serde_json::to_value(&cached.background).unwrap(),
                serde_json::to_value(&expected.background).unwrap()
            );
            assert_eq!(
                serde_json::to_value(&cached.camera).unwrap(),
                serde_json::to_value(&expected.camera).unwrap()
            );
            assert_eq!(
                serde_json::to_value(&cached.cursor).unwrap(),
                serde_json::to_value(&expected.cursor).unwrap()
            );
        }
        assert_eq!(
            baseline_requires_camera(&project),
            project.requires_camera()
        );
        let baseline_reveals_non_raw = timeline.style_segments.iter().any(|segment| {
            segment.is_active_at(segment.start)
                && segment
                    .overrides
                    .cursor
                    .as_ref()
                    .is_some_and(|cursor| !cursor.raw)
        });
        assert_eq!(
            baseline_reveals_non_raw,
            project.reveals_non_raw_cursor_at_start()
        );
        let baseline_visible_cursor = timeline.style_segments.iter().any(|segment| {
            segment.enabled
                && segment
                    .overrides
                    .cursor
                    .as_ref()
                    .is_some_and(|cursor| !cursor.hide)
        });
        assert_eq!(
            baseline_visible_cursor,
            project.has_enabled_visible_cursor_override()
        );
        assert_eq!(
            serde_json::to_value(baseline_cursor_at(&project, 0.0)).unwrap(),
            serde_json::to_value(snapshot.cursor_at(0.0)).unwrap()
        );
    }
}

#[test]
fn style_snapshot_index_follows_arc_edits_and_isolates_old_snapshots() {
    let style = |start: f64, track: u32, padding: f64| StyleSegment {
        start,
        end: start + 4.0,
        track,
        overrides: StyleOverrides {
            background: Some(BackgroundConfiguration {
                padding,
                ..Default::default()
            }),
            camera: Some(Camera {
                size: 40.0,
                ..Default::default()
            }),
            camera_only_padding: Some(padding),
            ..Default::default()
        },
        ..Default::default()
    };
    let project = ProjectConfiguration {
        timeline: Some(TimelineConfiguration {
            segments: Vec::new(),
            transitions: Vec::new(),
            zoom_segments: Vec::new(),
            scene_segments: Vec::new(),
            mask_segments: Vec::new(),
            text_segments: Vec::new(),
            caption_segments: Vec::new(),
            keyboard_segments: Vec::new(),
            audio_segments: Vec::new(),
            style_segments: vec![style(0.0, 0, 10.0), style(2.0, 1, 20.0)],
            image_segments: Vec::new(),
            shape_segments: Vec::new(),
            camera3d_segments: Vec::new(),
        }),
        camera: Camera {
            hide: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut snapshot = Arc::new(project);
    let old_snapshot = Arc::clone(&snapshot);
    let old_index = register_project_snapshot(&old_snapshot);
    assert_eq!(old_index.selection_at(1.0).background, Some(0));
    assert_eq!(old_index.selection_at(3.0).background, Some(1));
    assert_eq!(old_snapshot.style_view_at(1.0).background().padding, 10.0);
    assert_eq!(old_snapshot.camera_only_padding_at(1.0), 10.0);
    assert!(old_snapshot.requires_camera());
    Arc::make_mut(&mut snapshot)
        .timeline
        .as_mut()
        .unwrap()
        .style_segments[0]
        .overrides
        .background
        .as_mut()
        .unwrap()
        .padding = 77.0;
    Arc::make_mut(&mut snapshot)
        .timeline
        .as_mut()
        .unwrap()
        .style_segments[1]
        .overrides
        .camera = Some(Camera {
        hide: true,
        ..Default::default()
    });
    assert!(!Arc::ptr_eq(&snapshot, &old_snapshot));
    let new_index = register_project_snapshot(&snapshot);
    assert_eq!(new_index.selection_at(1.0).background, Some(0));
    assert_eq!(snapshot.style_view_at(1.0).background().padding, 77.0);
    assert_eq!(old_snapshot.style_view_at(1.0).background().padding, 10.0);
    assert!(snapshot.style_view_at(3.0).camera().hide);
    assert!(!old_snapshot.style_view_at(3.0).camera().hide);
    assert_eq!(old_snapshot.camera_only_padding_at(1.0), 10.0);
    assert_eq!(snapshot.camera_only_padding_at(1.0), 10.0);
    assert!(snapshot.requires_camera());
    let hidden = ProjectConfiguration {
        timeline: snapshot.timeline.clone(),
        camera: Camera {
            hide: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut hidden = Arc::new(hidden);
    let hidden_index = register_project_snapshot(&hidden);
    assert!(hidden.requires_camera_with_index(&hidden_index));
    Arc::make_mut(&mut hidden)
        .timeline
        .as_mut()
        .unwrap()
        .style_segments
        .clear();
    let cleared = register_project_snapshot(&hidden);
    assert!(!hidden.requires_camera_with_index(&cleared));
}

#[test]
fn style_view_resolves_border_shadow_and_camera_cursor_overrides() {
    let base_border = BorderConfiguration {
        enabled: false,
        width: 2.0,
        color: [10, 20, 30],
        opacity: 25.0,
    };
    let style_border = BorderConfiguration {
        enabled: true,
        width: 9.0,
        color: [200, 100, 50],
        opacity: 80.0,
    };
    let style_shadow = ShadowConfiguration {
        size: 44.0,
        opacity: 55.0,
        blur: 66.0,
    };
    let style_camera_shadow = ShadowConfiguration {
        size: 21.0,
        opacity: 32.0,
        blur: 43.0,
    };
    let mut timeline: TimelineConfiguration = serde_json::from_value(serde_json::json!({
        "segments": [{"start": 0.0, "end": 5.0, "timescale": 1.0}],
        "zoomSegments": []
    }))
    .unwrap();
    timeline.style_segments.push(StyleSegment {
        start: 1.0,
        end: 3.0,
        enabled: true,
        name: "styled".to_string(),
        overrides: StyleOverrides {
            background: Some(BackgroundConfiguration {
                shadow: 77.0,
                advanced_shadow: Some(style_shadow.clone()),
                border: Some(style_border.clone()),
                rounding: 40.0,
                ..Default::default()
            }),
            camera: Some(Camera {
                shadow: 88.0,
                advanced_shadow: Some(style_camera_shadow.clone()),
                ..Default::default()
            }),
            cursor: Some(CursorConfiguration::default().with_size(123)),
            camera_only_padding: None,
        },
        ..Default::default()
    });
    let project = ProjectConfiguration {
        timeline: Some(timeline),
        background: BackgroundConfiguration {
            shadow: 12.0,
            advanced_shadow: Some(ShadowConfiguration {
                size: 11.0,
                opacity: 22.0,
                blur: 33.0,
            }),
            border: Some(base_border.clone()),
            rounding: 15.0,
            ..Default::default()
        },
        camera: Camera {
            shadow: 7.0,
            advanced_shadow: Some(ShadowConfiguration {
                size: 1.0,
                opacity: 2.0,
                blur: 3.0,
            }),
            ..Default::default()
        },
        cursor: CursorConfiguration::default().with_size(33),
        ..Default::default()
    };

    let view = project.style_view_at(2.0);
    assert_eq!(view.background().shadow, 77.0);
    let shadow = view.background().advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (shadow.size, shadow.opacity, shadow.blur),
        (44.0, 55.0, 66.0)
    );
    assert_eq!(view.background().border.as_ref(), Some(&style_border));
    assert_eq!(view.background().rounding, 40.0);
    assert_eq!(view.camera().shadow, 88.0);
    let camera_shadow = view.camera().advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (
            camera_shadow.size,
            camera_shadow.opacity,
            camera_shadow.blur
        ),
        (21.0, 32.0, 43.0)
    );
    assert_eq!(view.cursor().size, 123);

    let snapshot = Arc::new(project);
    let cache = ProjectStyleCache::default();
    let cached = cache.resolve(&snapshot, 2.0);
    assert_eq!(cached.background.shadow, 77.0);
    let shadow = cached.background.advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (shadow.size, shadow.opacity, shadow.blur),
        (44.0, 55.0, 66.0)
    );
    assert_eq!(cached.background.border.as_ref(), Some(&style_border));
    assert_eq!(cached.camera.shadow, 88.0);
    let camera_shadow = cached.camera.advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (
            camera_shadow.size,
            camera_shadow.opacity,
            camera_shadow.blur
        ),
        (21.0, 32.0, 43.0)
    );
    assert_eq!(cached.cursor.size, 123);
    let resolved = cache.resolve_view(&snapshot, 2.0);
    let styled = StyledProject::new(Arc::new((*snapshot).clone()), resolved.selection());
    assert_eq!(styled.background().shadow, 77.0);
    assert_eq!(styled.background().border.as_ref(), Some(&style_border));
    assert_eq!(styled.camera().shadow, 88.0);
    assert_eq!(styled.cursor().size, 123);

    let base = snapshot.style_view_at(0.5);
    assert_eq!(base.background().shadow, 12.0);
    let shadow = base.background().advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (shadow.size, shadow.opacity, shadow.blur),
        (11.0, 22.0, 33.0)
    );
    assert_eq!(base.background().border.as_ref(), Some(&base_border));
    assert_eq!(base.background().rounding, 15.0);
    assert_eq!(base.camera().shadow, 7.0);
    assert_eq!(base.cursor().size, 33);

    let mut disabled = (*snapshot).clone();
    disabled.timeline.as_mut().unwrap().style_segments[0].enabled = false;
    let disabled = Arc::new(disabled);
    let view = disabled.style_view_at(2.0);
    assert_eq!(view.background().shadow, 12.0);
    let shadow = view.background().advanced_shadow.as_ref().unwrap();
    assert_eq!(
        (shadow.size, shadow.opacity, shadow.blur),
        (11.0, 22.0, 33.0)
    );
    assert_eq!(view.background().border.as_ref(), Some(&base_border));
    assert_eq!(view.camera().shadow, 7.0);
    assert_eq!(view.cursor().size, 33);
    let cached = ProjectStyleCache::default().resolve(&disabled, 2.0);
    assert!(Arc::ptr_eq(&cached, &disabled));
    assert_eq!(cached.background.shadow, 12.0);
    assert_eq!(cached.background.border.as_ref(), Some(&base_border));
    assert_eq!(cached.cursor.size, 33);
}
