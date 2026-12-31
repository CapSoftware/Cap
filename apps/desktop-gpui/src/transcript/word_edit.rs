use cap_project::caption_words::caption_text_from_words;
use cap_project::disfluency::normalize_word;
use cap_project::{CaptionWord, CaptionsData};

use super::model::{Word, word_sources};

const LOCATE_WINDOW: f64 = 1.0;

fn is_spoken(text: &str) -> bool {
    !normalize_word(text).is_empty()
}

/// Rewrites transcript word `word` as `text` in the source-time captions.
///
/// The word keeps the time it is spoken at, so it stays cut or kept exactly as
/// before and the captions, the export and later word cuts all see the new
/// spelling at the same moment. A replacement with as many spoken words as the
/// original keeps each one's own timing; any other count shares the word's
/// span evenly. Empty text drops the word from the captions only: the video is
/// never cut by an edit. `false` when nothing changed.
pub fn replace_word(
    captions: &mut CaptionsData,
    word: usize,
    text: &str,
    recording_durations: &[f64],
) -> bool {
    let (words, sources) = word_sources(captions);
    let (Some(current), Some(members)) = (words.get(word), sources.get(word)) else {
        return false;
    };
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.join(" ") == current.text {
        return false;
    }
    let spoken: Vec<_> = members
        .iter()
        .copied()
        .filter(|&(segment, index)| is_spoken(&captions.segments[segment].words[index].text))
        .collect();
    let Some(&head) = spoken.first() else {
        return false;
    };
    let timing = |(segment, index): (usize, usize)| {
        let segment = &captions.segments[segment];
        let start = segment.words[index].start;
        (start, segment.source_word_end(index).max(f64::from(start)))
    };
    let mut edits = std::collections::HashMap::new();
    let tied = spoken
        .iter()
        .find_map(|&(segment, _)| captions.segments[segment].recording_clip);
    let spans_recordings = tied.is_some_and(|clip| {
        let start: f64 = recording_durations.iter().take(clip as usize).sum();
        let end = recording_durations
            .get(clip as usize)
            .map(|duration| start + duration);
        let destination = captions.segments[head.0].recording_clip;
        spoken.iter().any(|&source| {
            let tie = captions.segments[source.0].recording_clip;
            if tie == Some(clip) && destination == tie {
                return false;
            }
            let (from, to) = timing(source);
            tie.is_some_and(|other| other != clip)
                || f64::from(from) < start
                || end.is_none_or(|end| to > end)
        })
    });
    if spans_recordings {
        // A contraction may join words from different recordings. A tied
        // caption can only render the replacements on its own recording.
        let count = tokens
            .iter()
            .filter(|token| is_spoken(token))
            .count()
            .max(1);
        let mut groups = vec![Vec::new(); spoken.len()];
        let mut seen = 0usize;
        for token in tokens {
            seen += usize::from(is_spoken(token));
            groups[seen.saturating_sub(1) * spoken.len() / count].push(token);
        }
        for (source, group) in spoken.into_iter().zip(groups) {
            if !group.is_empty() {
                edits.insert(source, retime(&group, &[timing(source)]));
            }
        }
    } else {
        let spans: Vec<_> = spoken.into_iter().map(timing).collect();
        edits.insert(head, retime(&tokens, &spans));
    }

    let mut removing = members.clone();
    removing.sort_unstable();
    for &(segment, index) in removing.iter().rev() {
        let (replacements, replacement_ends) = edits.remove(&(segment, index)).unwrap_or_default();
        let segment = &mut captions.segments[segment];
        if segment.migrated_ends.is_some()
            || replacement_ends
                .iter()
                .any(|&end| f64::from(end as f32) != end)
        {
            let mut ends: Vec<_> = (0..segment.words.len())
                .map(|i| segment.source_word_end(i))
                .collect();
            ends.splice(index..=index, replacement_ends);
            segment.migrated_ends = Some(Box::new(cap_project::MigratedCaptionEnds {
                end: segment.source_end(),
                words: ends,
            }));
        }
        segment.words.splice(index..=index, replacements);
    }

    let mut touched: Vec<usize> = removing.iter().map(|(segment, _)| *segment).collect();
    touched.dedup();
    for &segment in &touched {
        let segment = &mut captions.segments[segment];
        segment.text = caption_text_from_words(&segment.words);
    }
    for &segment in touched.iter().rev() {
        if captions.segments[segment].words.is_empty() {
            captions.segments.remove(segment);
        }
    }
    true
}

/// Times each token. Punctuation and other unspoken tokens share the span of
/// the spoken token they sit beside, so the transcript folds them back into
/// it and its span is unchanged.
fn retime(tokens: &[&str], spoken: &[(f32, f64)]) -> (Vec<CaptionWord>, Vec<f64>) {
    let spoken_tokens = tokens.iter().filter(|token| is_spoken(token)).count();
    let spans: Vec<(f32, f64)> = if spoken_tokens == spoken.len() {
        spoken.to_vec()
    } else {
        let parts = spoken_tokens.max(1);
        let from = f64::from(spoken[0].0);
        let end = spoken.iter().fold(from, |end, span| end.max(span.1));
        let step = (end - from) / parts as f64;
        (0..parts)
            .map(|part| {
                let part_end = if part + 1 == parts {
                    end
                } else {
                    f64::from((from + step * (part + 1) as f64) as f32)
                };
                ((from + step * part as f64) as f32, part_end)
            })
            .collect()
    };
    let mut unit = 0;
    let mut seen_spoken = false;
    tokens
        .iter()
        .map(|token| {
            if is_spoken(token) {
                if seen_spoken {
                    unit += 1;
                }
                seen_spoken = true;
            }
            let (start, end) = spans[unit.min(spans.len() - 1)];
            (
                CaptionWord {
                    text: (*token).to_string(),
                    start,
                    end: end as f32,
                },
                end,
            )
        })
        .unzip()
}

pub fn locate(words: &[Word], hint: usize, text: &str, start: f64) -> Option<usize> {
    if words
        .get(hint)
        .is_some_and(|word| word.text == text && (word.start - start).abs() < 1e-6)
    {
        return Some(hint);
    }
    let from = words.partition_point(|word| word.start < start - LOCATE_WINDOW);
    words[from..]
        .iter()
        .take_while(|word| word.start <= start + LOCATE_WINDOW)
        .enumerate()
        .filter(|(_, word)| word.text == text)
        .min_by(|a, b| {
            (a.1.start - start)
                .abs()
                .total_cmp(&(b.1.start - start).abs())
        })
        .map(|(offset, _)| from + offset)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_project::{CaptionSegment, MigratedCaptionEnds};

    fn spoken_part(text: &str, start: f32, end: f64, clip: u32) -> CaptionSegment {
        CaptionSegment {
            id: format!("part-{clip}"),
            recording_clip: Some(clip),
            start,
            end: end as f32,
            text: text.into(),
            words: vec![CaptionWord {
                text: text.into(),
                start,
                end: end as f32,
            }],
            migrated_ends: Some(Box::new(MigratedCaptionEnds {
                end,
                words: vec![end],
            })),
        }
    }

    #[test]
    fn replacing_a_contraction_keeps_each_recordings_spoken_words() {
        let cut = 1025.00004;
        let mut project = cap_project::ProjectConfiguration {
            timeline: Some(
                serde_json::from_value(serde_json::json!({
                    "segments":[
                        {"start":1024.,"end":cut,"timescale":1.},
                        {"recordingSegment":1,"start":0.,"end":1.,"timescale":1.}
                    ], "zoomSegments":[]
                }))
                .unwrap(),
            ),
            captions: Some(CaptionsData {
                source_timed: true,
                segments: vec![
                    spoken_part("it", 1024.5, cut, 0),
                    spoken_part("'s", 1025.1, 1025.5, 1),
                ],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(replace_word(
            project.captions.as_mut().unwrap(),
            0,
            "that is",
            &[cut, 1.]
        ));
        cap_project::synchronize_captions(&mut project, &[cut, 1.]);
        let track = project.timeline.unwrap().caption_segments;
        assert_eq!(
            track
                .iter()
                .map(|part| part.text.as_str())
                .collect::<Vec<_>>(),
            ["that", "is"]
        );
        assert_eq!(
            project.captions.unwrap().segments[0].source_word_end(0),
            cut
        );
    }

    #[test]
    fn folded_words_keep_precise_timing_when_only_the_suffix_was_migrated() {
        let mut first = spoken_part("it", 1024., 1024.5, 0);
        first.migrated_ends = None;
        let cut = 1025.00005;
        let mut captions = CaptionsData {
            source_timed: true,
            segments: vec![first, spoken_part("'s", 1024.5, cut, 0)],
            ..Default::default()
        };
        assert!(replace_word(&mut captions, 0, "that is", &[1030.]));
        assert_eq!(captions.segments[0].source_word_end(1), cut);
    }

    #[test]
    fn replacing_a_contraction_keeps_the_visible_suffix_on_the_same_recording() {
        let end = 1025.00007;
        let mut first = spoken_part("it", 1024.5, 1024.75, 0);
        first.recording_clip = None;
        first.migrated_ends = None;
        let mut captions = CaptionsData {
            source_timed: true,
            segments: vec![first, spoken_part("'s", 1024.75, end, 0)],
            ..Default::default()
        };
        assert!(replace_word(&mut captions, 0, "that", &[end]));
        let timeline = serde_json::from_value(serde_json::json!({
            "segments":[{"start":1024.75,"end":end,"timescale":1.}],
            "zoomSegments":[]
        }))
        .unwrap();
        let track =
            cap_project::derive_caption_track_segments(&captions.segments, &timeline, &[end]);
        assert_eq!(track.len(), 1);
        assert_eq!(track[0].text, "that");
        assert_eq!(captions.segments[0].source_word_end(0), end);
    }

    #[test]
    fn a_tied_suffix_in_a_held_tail_stays_off_the_next_recording() {
        let mut first = spoken_part("it", 1., 1.5, 0);
        first.recording_clip = None;
        let mut captions = CaptionsData {
            source_timed: true,
            segments: vec![first, spoken_part("'s", 1.5, 2.5, 0)],
            ..Default::default()
        };
        assert!(replace_word(&mut captions, 0, "that is", &[2., 2.]));
        assert_eq!(captions.segments.len(), 2);
        assert_eq!(captions.segments[1].recording_clip, Some(0));
        assert_eq!(captions.segments[1].text, "is");
    }

    #[test]
    fn playback_ends_on_the_trim_that_contains_the_word() {
        use super::super::model::{TranscriptDoc, TranscriptEdl};
        let cut = 1025.00005;
        let captions = CaptionsData {
            source_timed: true,
            segments: vec![spoken_part("hello", 1024.5, cut, 0)],
            ..Default::default()
        };
        let timeline = serde_json::from_value(serde_json::json!({
            "segments":[
                {"start":cut,"end":1030.,"timescale":1.},
                {"start":1024.,"end":cut,"timescale":1.}
            ], "zoomSegments":[]
        }))
        .unwrap();
        let doc = TranscriptDoc::build(&captions);
        let edl = TranscriptEdl::build(&doc, &timeline, &[1030.]);
        assert_eq!(
            edl.playback_range(&doc.voiced[0], &doc.voiced[0])
                .unwrap()
                .end,
            6.
        );
    }

    #[test]
    fn precise_word_ends_affect_the_transcript_and_its_cache_key() {
        use super::super::model::{TranscriptDoc, TranscriptEdl, captions_signature};
        let mut captions = CaptionsData {
            source_timed: true,
            segments: vec![spoken_part("hello", 1024.5, 1025.00005, 0)],
            ..Default::default()
        };
        let timeline = serde_json::from_value(serde_json::json!({
            "segments":[{"start":1024.75001,"end":1026.,"timescale":1.}],
            "zoomSegments":[]
        }))
        .unwrap();
        let doc = TranscriptDoc::build(&captions);
        assert!(TranscriptEdl::build(&doc, &timeline, &[1030.]).is_kept(0));
        captions.segments[0].migrated_ends = None;
        assert_ne!(doc.signature, captions_signature(Some(&captions)));
    }

    #[test]
    fn editing_words_keeps_migrated_ends_aligned() {
        let cut = 1025.00007;
        let mut captions = CaptionsData {
            source_timed: true,
            segments: vec![CaptionSegment {
                start: 1024.,
                end: cut as f32,
                words: vec![
                    CaptionWord {
                        text: "one".into(),
                        start: 1024.,
                        end: 1024.5,
                    },
                    CaptionWord {
                        text: "two".into(),
                        start: 1024.5,
                        end: cut as f32,
                    },
                ],
                migrated_ends: Some(Box::new(MigratedCaptionEnds {
                    end: cut,
                    words: vec![1024.5, cut],
                })),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(replace_word(&mut captions, 0, "first part", &[1030.]));
        assert_eq!(captions.segments[0].source_word_end(2), cut);
        assert!(replace_word(&mut captions, 0, "", &[1030.]));
        assert!(replace_word(&mut captions, 0, "", &[1030.]));
        assert_eq!(captions.segments[0].source_word_end(0), cut);
        assert!(replace_word(&mut captions, 0, "last word !", &[1030.]));
        assert_eq!(captions.segments[0].source_word_end(1), cut);
        assert_eq!(captions.segments[0].source_word_end(2), cut);
    }
}
