use super::{RestoreBlocker, restore_hole, restore_words};
use crate::{
    editor_edits,
    transcript::model::{TranscriptDoc, TranscriptEdl, captions_signature},
};
use cap_project::{
    CaptionSegment, CaptionWord, CaptionsData, ProjectConfiguration, TimelineConfiguration,
};
use std::ops::Range;

fn fixture(
    count: usize,
    durations: &[f64],
    cut_words: &[usize],
) -> (ProjectConfiguration, TranscriptDoc) {
    let words: Vec<_> = (0..count)
        .map(|index| {
            let start = 1.0 + index as f64 * 0.4;
            CaptionWord {
                text: "word".into(),
                start: start as f32,
                end: (start + 0.2) as f32,
            }
        })
        .collect();
    let captions = CaptionsData {
        segments: words
            .chunks(6)
            .enumerate()
            .map(|(index, words)| CaptionSegment {
                id: format!("segment-{index}"),
                start: words[0].start,
                end: words[words.len() - 1].end,
                text: words
                    .iter()
                    .map(|word| word.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                words: words.to_vec(),
                recording_clip: None,
            })
            .collect(),
        settings: Default::default(),
        source_timed: true,
    };
    let doc = TranscriptDoc::build(&captions);
    let mut project = ProjectConfiguration {
        captions: Some(captions),
        ..Default::default()
    };
    assert!(editor_edits::ensure_timeline(&mut project, durations));
    let timeline = project.timeline.as_mut().unwrap();
    let selection: Vec<_> = cut_words.iter().map(|&word| word..word + 1).collect();
    let cuts = super::plan_word_cuts(&doc, None, None, &selection);
    assert_eq!(
        super::apply_source_cuts(timeline, durations, &cuts).applied,
        cut_words.len()
    );
    cap_project::synchronize_captions(&mut project, durations);
    (project, doc)
}

fn restore_words_baseline(
    timeline: &mut TimelineConfiguration,
    recording_durations: &[f64],
    removed_takes: &[cap_project::TimelineSegment],
    doc: &TranscriptDoc,
    words: Range<usize>,
) -> Result<usize, RestoreBlocker> {
    let mut next = timeline.clone();
    let mut restored = 0;
    for _ in 0..=words.len() {
        let edl = TranscriptEdl::build(doc, &next, recording_durations);
        let Some(index) = words.clone().find(|word| !edl.is_kept(*word)) else {
            break;
        };
        let word = &doc.voiced[index];
        let first = edl
            .kept_ranges
            .partition_point(|range| range.end <= word.start);
        let uncovered = match edl.kept_ranges.get(first) {
            Some(range) if range.start <= word.start => range.end,
            _ => word.start,
        };
        let point = if uncovered < word.end {
            uncovered
        } else {
            word.start
        };
        let hole = edl.hole_around(point).ok_or(RestoreBlocker::NotAdjacent)?;
        next = restore_hole(
            next.clone(),
            recording_durations,
            removed_takes,
            hole,
            point,
        )?;
        restored += 1;
    }
    *timeline = next;
    Ok(restored)
}

#[test]
fn selected_restore_matches_per_gap_snapshot() {
    let durations = [12.0];
    let (project, mut doc) = fixture(20, &durations, &[2, 5, 9, 14]);
    for refine in [false, true] {
        if refine {
            doc.voiced[3].start = doc.voiced[5].end;
            doc.voiced[4].start = f64::NAN;
            doc.voiced[5].end = doc.voiced[5].start;
            doc.voiced[9].start -= 0.2;
            doc.voiced[14].end += 0.2;
        }
        for start in 0..=doc.voiced.len() {
            for end in start..=doc.voiced.len() {
                let mut before = project.timeline.as_ref().unwrap().clone();
                let mut after = before.clone();
                let expected =
                    restore_words_baseline(&mut before, &durations, &[], &doc, start..end);
                let actual = restore_words(&mut after, &durations, &[], &doc, start..end);
                assert_eq!(
                    actual, expected,
                    "selection {start}..{end}, refined {refine}"
                );
                assert_eq!(
                    serde_json::to_vec(&after).unwrap(),
                    serde_json::to_vec(&before).unwrap()
                );
            }
        }
    }
}

#[test]
fn leading_takes_use_original_neighbor_after_an_insertion() {
    let durations = [2.0, 2.0, 2.0];
    let (mut project, doc) = fixture(10, &durations, &[]);
    let timeline = project.timeline.as_mut().unwrap();
    let mut removed = timeline.segments[0].clone();
    removed.name = Some("first take".into());
    removed.volume = Some(0.25);
    timeline.segments[2].volume = Some(0.75);
    drop(timeline.segments.drain(..2));

    assert_eq!(
        restore_words(timeline, &durations, &[removed], &doc, 0..1),
        Ok(1)
    );
    assert_eq!(timeline.segments.len(), 3);
    assert_eq!(timeline.segments[0].name.as_deref(), Some("first take"));
    assert_eq!(timeline.segments[0].volume, Some(0.25));
    assert_eq!(timeline.segments[1].volume, Some(0.75));
    assert_eq!(timeline.segments[2].volume, Some(0.75));
}

#[test]
#[ignore = "performance benchmark"]
fn bench_restore_selected_words() {
    use std::{hint::black_box, time::Instant};

    for (word_count, first, gaps) in [(2_000, 1_000, 1), (12_000, 6_000, 32), (16_000, 8_000, 100)]
    {
        let durations = [word_count as f64 * 0.4 + 2.0];
        let cut_words: Vec<_> = (0..gaps).map(|gap| first + gap * 4).collect();
        let (project, doc) = fixture(word_count, &durations, &cut_words);
        let selection = first..first + gaps * 4;

        let mut before = project.timeline.as_ref().unwrap().clone();
        let mut after = before.clone();
        let expected =
            restore_words_baseline(&mut before, &durations, &[], &doc, selection.clone());
        let actual = restore_words(&mut after, &durations, &[], &doc, selection.clone());
        assert_eq!(expected, Ok(gaps));
        assert_eq!(actual, expected);
        assert_eq!(
            serde_json::to_vec(&after).unwrap(),
            serde_json::to_vec(&before).unwrap()
        );

        for refresh in [false, true] {
            let run = |baseline| {
                let mut edited = project.clone();
                let restore = if baseline {
                    restore_words_baseline
                } else {
                    restore_words
                };
                let start = Instant::now();
                let count = restore(
                    edited.timeline.as_mut().unwrap(),
                    black_box(&durations),
                    &[],
                    black_box(&doc),
                    selection.clone(),
                );
                if refresh {
                    cap_project::synchronize_captions(&mut edited, &durations);
                    black_box(captions_signature(edited.captions.as_ref()));
                    black_box(TranscriptEdl::build(
                        &doc,
                        edited.timeline.as_ref().unwrap(),
                        &durations,
                    ));
                }
                let elapsed = start.elapsed();
                assert_eq!(count, Ok(gaps));
                black_box(edited);
                elapsed
            };
            for _ in 0..5 {
                run(true);
                run(false);
            }
            let mut baseline_times = Vec::new();
            let mut updated_times = Vec::new();
            for pair in 0..31 {
                if pair % 2 == 0 {
                    baseline_times.push(run(true));
                    updated_times.push(run(false));
                } else {
                    updated_times.push(run(false));
                    baseline_times.push(run(true));
                }
            }
            baseline_times.sort_unstable();
            updated_times.sort_unstable();
            println!(
                "words={word_count} gaps={gaps} refresh={refresh} baseline={:?} updated={:?}",
                baseline_times[15], updated_times[15]
            );
        }
    }
}
