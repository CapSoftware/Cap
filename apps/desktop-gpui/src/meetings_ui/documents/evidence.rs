use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use unicode_segmentation::UnicodeSegmentation;

use cap_meetings::{
    sources::{SourceTurn, Tuning, link, stems},
    transcript::{Source, Transcript, Word},
};

use super::player::Part;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Excerpt {
    pub source: Source,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl Excerpt {
    fn covered_by(self, part: &Part) -> bool {
        self.source == part.source
            && part.offset_ms <= self.start_ms
            && self.end_ms <= part.offset_ms.saturating_add(part.duration_ms)
            && self.start_ms < self.end_ms
    }

    pub(super) fn audio(self, parts: &[Part]) -> Option<Part> {
        let mut part = parts.iter().find(|p| self.covered_by(p))?.clone();
        part.duration_ms = self.end_ms - part.offset_ms;
        Some(part)
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Passage {
    id: String,
    text: String,
    time: Excerpt,
    words: Vec<Word>,
    playable: Range<u64>,
}

pub(super) fn passages(transcript: &Transcript, hidden: &HashSet<String>) -> Vec<Passage> {
    let mut passages: Vec<Passage> = Vec::new();
    let mut tracks: HashMap<Source, (u64, Vec<usize>)> = HashMap::new();
    for u in transcript.utterances() {
        let (after, pending) = tracks.entry(u.source).or_default();
        if hidden.contains(&u.id)
            || transcript.is_left_out(u.source, u.speaker.as_deref(), u.speaker_id)
        {
            // Removing a line can make the lines on either side look adjacent.
            // Keep its audio out of both paired excerpts and their padding.
            for index in pending.drain(..) {
                passages[index].playable.end = u.start_ms;
            }
            *after = (*after).max(u.end_ms);
            continue;
        }
        if !u.is_final || u.text.trim().is_empty() {
            continue;
        }
        pending.push(passages.len());
        passages.push(Passage {
            id: u.id.clone(),
            text: u.text.clone(),
            words: u.words.clone(),
            playable: *after..u64::MAX,
            time: Excerpt {
                source: u.source,
                start_ms: u.start_ms,
                end_ms: u.end_ms,
            },
        });
    }
    passages
}

pub(super) struct Match {
    pub range: Range<usize>,
    pub ids: Vec<String>,
    pub start_ms: u64,
    pub excerpt: Excerpt,
}

fn numbers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_numeric() && !matches!(c, '.' | ',' | '%' | '$' | '£' | '€'))
        .map(|word| word.trim_matches(['.', ',']))
        .filter(|word| word.chars().any(char::is_numeric))
}

pub(super) fn consistent(point: &str, said: &str) -> bool {
    let negated = |phrase: &str| {
        phrase.unicode_words().any(|word| {
            let word = word.to_lowercase();
            matches!(word.as_str(), "not" | "never" | "cannot")
                || word.ends_with("n’t")
                || word.ends_with("n't")
        })
    };
    if !numbers(point).all(|number| numbers(said).any(|word| word == number)) {
        return false;
    }
    if !negated(point) && !negated(said) {
        return true;
    }
    let words = stems(point);
    let closest = said.unicode_sentences().max_by_key(|sentence| {
        stems(sentence)
            .iter()
            .filter(|word| words.contains(word))
            .count()
    });
    closest.is_some_and(|sentence| negated(point) == negated(sentence))
}

fn claims(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    for (offset, sentence) in text.split_sentence_bound_indices() {
        let mut start = 0;
        for (i, c) in sentence.char_indices() {
            let tail = &sentence[i + c.len_utf8()..];
            if c == ';'
                || (c == ':' && tail.starts_with(' '))
                || (c == ','
                    && [" and ", " plus ", " but "]
                        .iter()
                        .any(|p| tail.starts_with(p)))
            {
                out.push(offset + start..offset + i);
                start = i + c.len_utf8();
            }
        }
        out.push(offset + start..offset + sentence.len());
    }
    out.retain_mut(|range| {
        let claim = &text[range.clone()];
        range.start += claim.len() - claim.trim_start().len();
        range.end = range.start + claim.trim().len();
        range.start < range.end
    });
    out
}

fn focus(time: Excerpt, lines: &[Passage], text: &str) -> Excerpt {
    if lines.iter().any(|p| {
        p.words.is_empty()
            || p.words.iter().any(|w| {
                w.start_ms < p.time.start_ms || w.end_ms > p.time.end_ms || w.end_ms <= w.start_ms
            })
    }) {
        return time;
    }
    let wanted = stems(text);
    let mut matched = HashSet::new();
    let mut start = time.end_ms;
    let mut end = time.start_ms;
    for word in lines.iter().flat_map(|line| &line.words) {
        for stem in stems(&word.text) {
            if wanted.contains(&stem) {
                matched.insert(stem);
                start = start.min(word.start_ms);
                end = end.max(word.end_ms);
            }
        }
    }
    if matched.len() < 4 {
        return time;
    }
    Excerpt {
        start_ms: start.saturating_sub(1_500).max(time.start_ms),
        end_ms: end.saturating_add(1_200).min(time.end_ms),
        ..time
    }
}

pub(super) fn matches(points: &[&str], passages: &[Passage], parts: &[Part]) -> Vec<Option<Match>> {
    let turns: Vec<_> = passages
        .iter()
        .map(|p| SourceTurn {
            text: &p.text,
            speaker: "",
        })
        .collect();
    let tuning = Tuning {
        min_coverage: 0.5,
        min_shared: 4,
        min_margin: 0.2,
        neighbourhood: 0,
    };
    let retained: Vec<_> = parts.iter().filter(|p| p.path.is_file()).collect();
    let mut results: Vec<Option<Match>> = (0..points.len()).map(|_| None).collect();
    if retained.is_empty() {
        return results;
    }
    let claims: Vec<_> = points
        .iter()
        .enumerate()
        .flat_map(|(index, point)| claims(point).into_iter().map(move |range| (index, range)))
        .collect();
    let texts: Vec<_> = claims
        .iter()
        .map(|(index, range)| &points[*index][range.clone()])
        .collect();
    let mut scores = vec![0.; points.len()];
    let matched = link(&texts, &turns, tuning);
    for (((index, range), text), found) in claims.into_iter().zip(texts).zip(matched) {
        let Some(found) = found else {
            continue;
        };
        if found.score <= scores[index] {
            continue;
        }
        let lines = &passages[found.turn..found.turn + found.span];
        let first = lines[0].time;
        let last = lines[lines.len() - 1].time;
        let end_ms = first.end_ms.max(last.end_ms);
        if passages
            .get(found.turn + found.span)
            .is_some_and(|next| next.text.eq_ignore_ascii_case(&lines[0].text))
            || first.source != last.source
            || first.end_ms <= first.start_ms
            || last.end_ms <= last.start_ms
            || last.start_ms.saturating_sub(first.end_ms) > 2_000
            || end_ms.saturating_sub(first.start_ms) > 24_000
            || !consistent(
                text,
                &lines
                    .iter()
                    .map(|p| p.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        {
            continue;
        }
        let time = focus(Excerpt { end_ms, ..first }, lines, text);
        let playable = &lines[0].playable;
        if time.start_ms < playable.start || time.end_ms > playable.end {
            continue;
        }
        let Some(part) = retained.iter().find(|p| time.covered_by(p)) else {
            continue;
        };
        scores[index] = found.score;
        results[index] = Some(Match {
            range,
            ids: lines.iter().map(|p| p.id.clone()).collect(),
            start_ms: time.start_ms,
            excerpt: Excerpt {
                start_ms: time
                    .start_ms
                    .saturating_sub(300)
                    .max(part.offset_ms)
                    .max(playable.start),
                end_ms: time
                    .end_ms
                    .saturating_add(400)
                    .min(part.offset_ms.saturating_add(part.duration_ms))
                    .min(playable.end),
                ..time
            },
        });
    }
    results
}

#[cfg(test)]
mod tests {
    use cap_meetings::transcript::{Utterance, Voice};

    use super::*;

    const CLAIM: &str = "Move the conference budget into the launch video";

    fn part(source: Source) -> Part {
        Part {
            source,
            path: std::env::current_exe().unwrap(),
            offset_ms: 10_000,
            duration_ms: 6_000,
        }
    }

    fn line(id: &str, text: &str) -> Utterance {
        Utterance {
            id: id.into(),
            text: text.into(),
            start_ms: 10_050,
            end_ms: 15_800,
            source: Source::System,
            is_final: true,
            ..Utterance::default()
        }
    }

    fn collect(lines: Vec<Utterance>) -> Vec<Passage> {
        let mut transcript = Transcript::new();
        for line in lines {
            assert!(transcript.upsert(line));
        }
        passages(&transcript, &HashSet::new())
    }

    #[test]
    fn plays_only_the_matched_claim_and_track_inside_a_resumed_part() {
        let lines = collect(vec![line("a", CLAIM)]);
        let point = format!("Unrelated context. {CLAIM}.");
        let parts = [part(Source::Mic), part(Source::System)];
        let [Some(hit)] = &matches(&[&point], &lines, &parts)[..] else {
            panic!("missing excerpt");
        };
        assert_eq!(&point[hit.range.clone()], format!("{CLAIM}."));
        assert_eq!(hit.ids, ["a"]);
        assert_eq!(hit.start_ms, 10_050);
        assert_eq!(hit.excerpt.start_ms, 10_000);
        assert_eq!(hit.excerpt.end_ms, 16_000);
        assert_eq!(hit.excerpt.audio(&parts), Some(parts[1].clone()));
        assert!(hit.excerpt.audio(&parts[..1]).is_none());
    }

    #[test]
    fn no_playback_for_missing_wrong_short_or_conflicting_audio() {
        let lines = collect(vec![line("a", CLAIM)]);
        let mut track = part(Source::System);
        track.path = track.path.join("missing.ogg");
        assert!(matches(&[CLAIM], &lines, &[track])[0].is_none());
        assert!(matches(&[CLAIM], &lines, &[part(Source::Mic)])[0].is_none());
        let mut short = part(Source::System);
        short.duration_ms = 3_000;
        assert!(matches(&[CLAIM], &lines, &[short])[0].is_none());
        let wrong_amount = format!("{CLAIM} for $25.");
        let negated = format!("Do not {CLAIM}");
        assert!(
            matches(&[&wrong_amount, &negated], &lines, &[part(Source::System)])
                .iter()
                .all(Option::is_none)
        );
        assert!(!consistent("The fee is 50%.", "The fee is 150%."));
        assert!(!consistent("The fee is $50.", "The fee is £50."));
    }

    #[test]
    fn partial_hidden_and_left_out_lines_never_become_audio_sources() {
        let mut transcript = Transcript::new();
        let mut partial = line("a", CLAIM);
        partial.is_final = false;
        assert!(transcript.upsert(partial));
        assert!(transcript.upsert(line("b", CLAIM)));
        assert!(passages(&transcript, &HashSet::from(["b".into()])).is_empty());
        transcript.choose_voice(Voice::Source(Source::System), Some(true));
        assert!(passages(&transcript, &HashSet::new()).is_empty());
    }

    #[test]
    fn an_excluded_interjection_cannot_be_played_between_two_claims() {
        let mut first = line("a", "Conference budget launch");
        first.end_ms = 11_000;
        let mut aside = line("b", "Please leave this comment out");
        aside.start_ms = 11_000;
        aside.end_ms = 12_000;
        aside.speaker = Some("Guest".into());
        let mut last = line("c", "Video contract signature");
        last.start_ms = 12_000;
        let mut transcript = Transcript::new();
        for turn in [first, aside, last] {
            assert!(transcript.upsert(turn));
        }
        let point = "Conference budget launch video contract signature";
        let parts = [part(Source::System)];
        let hidden = HashSet::from(["b".into()]);
        assert!(matches(&[point], &passages(&transcript, &hidden), &parts)[0].is_none());
        transcript.choose_voice(Voice::Named("Guest".into()), Some(true));
        assert!(matches(&[point], &passages(&transcript, &HashSet::new()), &parts)[0].is_none());
    }

    #[test]
    fn excerpt_padding_stays_clear_of_hidden_audio_on_the_same_track() {
        let mut before = line("before", "Private");
        before.end_ms = 11_000;
        let mut speech = line("speech", CLAIM);
        speech.start_ms = 11_100;
        speech.end_ms = 14_900;
        let mut after = line("after", "Private");
        after.start_ms = 15_000;
        let mut transcript = Transcript::new();
        for turn in [before, speech, after] {
            assert!(transcript.upsert(turn));
        }
        let hidden = HashSet::from(["before".into(), "after".into()]);
        let lines = passages(&transcript, &hidden);
        let hit = matches(&[CLAIM], &lines, &[part(Source::System)])
            .pop()
            .flatten()
            .unwrap();
        assert_eq!(hit.excerpt.start_ms, 11_000);
        assert_eq!(hit.excerpt.end_ms, 15_000);
        let mut overlapping = line("after", "Private");
        overlapping.start_ms = 14_600;
        assert!(transcript.upsert(overlapping.clone()));
        assert!(
            matches(
                &[CLAIM],
                &passages(&transcript, &hidden),
                &[part(Source::System)]
            )[0]
            .is_none()
        );
        overlapping.source = Source::Mic;
        assert!(transcript.upsert(overlapping));
        assert!(
            matches(
                &[CLAIM],
                &passages(&transcript, &hidden),
                &[part(Source::System)]
            )[0]
            .is_some()
        );
    }

    #[test]
    fn rejects_repeated_sources_and_cross_track_or_distant_pairs() {
        let mut second = line("b", CLAIM);
        second.source = Source::Mic;
        let parts = [part(Source::System), part(Source::Mic)];
        let lines = collect(vec![line("a", CLAIM), second]);
        assert!(matches(&[CLAIM], &lines, &parts)[0].is_none());
        let point = "Conference budget launch video contract signature";
        let mut first = line("a", "Conference budget launch");
        first.end_ms = 11_000;
        let mut second = line("b", "Video contract signature");
        second.start_ms = 14_000;
        let lines = collect(vec![first.clone(), second.clone()]);
        assert!(matches(&[point], &lines, &parts)[0].is_none());
        second.start_ms = 11_100;
        second.source = Source::Mic;
        let lines = collect(vec![first.clone(), second.clone()]);
        assert!(matches(&[point], &lines, &parts)[0].is_none());
        second.source = Source::System;
        let lines = collect(vec![first, second]);
        assert!(matches(&[point], &lines, &parts)[0].is_some());
    }

    #[test]
    fn word_timings_focus_the_quote_and_the_player_stops_at_its_end() {
        let mut speech = line("a", CLAIM);
        speech.words = CLAIM
            .split_whitespace()
            .enumerate()
            .map(|(i, word)| {
                let start_ms = 12_500 + i as u64 * 100;
                Word {
                    text: word.into(),
                    start_ms,
                    end_ms: start_ms + 100,
                }
            })
            .collect();
        let lines = collect(vec![speech]);
        let parts = [part(Source::System)];
        let hit = matches(&[CLAIM], &lines, &parts).pop().flatten().unwrap();
        assert!(hit.excerpt.start_ms > 10_050);
        assert!(hit.excerpt.end_ms < 15_800);
        let clipped = hit.excerpt.audio(&parts).unwrap();
        assert_eq!(clipped.offset_ms + clipped.duration_ms, hit.excerpt.end_ms);
    }
}
