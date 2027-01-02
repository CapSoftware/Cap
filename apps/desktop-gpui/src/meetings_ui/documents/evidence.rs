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

pub(super) fn passages(transcript: Transcript, hidden: &HashSet<String>) -> Vec<Passage> {
    let mut passages: Vec<Passage> = Vec::new();
    let mut tracks: HashMap<Source, (u64, Vec<usize>)> = HashMap::new();
    for (u, left_out) in transcript.into_utterances_with_exclusions() {
        let (after, pending) = tracks.entry(u.source).or_default();
        if hidden.contains(&u.id) || left_out {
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
            id: u.id,
            text: u.text,
            words: u.words,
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

#[derive(PartialEq, Eq)]
enum Qualifier {
    If,
    Unless,
    Whether,
    Check,
    Availability,
    QualifiedInquiry,
    WhatIf,
}

fn condition_marker(word: &str) -> bool {
    word.eq_ignore_ascii_case("if")
        || word.eq_ignore_ascii_case("unless")
        || word.eq_ignore_ascii_case("whether")
}

fn speaker_prefix(prefix: &str) -> bool {
    let lower = prefix.to_ascii_lowercase().replace('’', "'");
    matches!(
        lower.strip_suffix(" please").unwrap_or(&lower),
        "i" | "we"
            | "you"
            | "i'll"
            | "we'll"
            | "i will"
            | "we will"
            | "let's"
            | "can you"
            | "could you"
            | "would you"
            | "we should"
            | "you should"
    )
}

fn inquiry(text: &str, allow_speaker: bool) -> Option<(Qualifier, &str)> {
    for (start, verb) in text.unicode_word_indices() {
        if !verb.eq_ignore_ascii_case("check") && !verb.eq_ignore_ascii_case("see") {
            continue;
        }
        let rest = &text[start + verb.len()..];
        let mut words = rest.unicode_word_indices();
        let (_, mut marker) = words.next()?;
        let qualifier =
            if marker.eq_ignore_ascii_case("if") || marker.eq_ignore_ascii_case("whether") {
                Qualifier::Check
            } else {
                if marker.eq_ignore_ascii_case("the") {
                    marker = words.next()?.1;
                }
                if !marker.eq_ignore_ascii_case("availability")
                    || !words.next()?.1.eq_ignore_ascii_case("of")
                {
                    continue;
                }
                Qualifier::Availability
            };
        let prefix = text[..start].trim();
        let plain = prefix.is_empty()
            || prefix.eq_ignore_ascii_case("please")
            || (allow_speaker && speaker_prefix(prefix));
        if !plain {
            return Some((Qualifier::QualifiedInquiry, text));
        }
        let (subject, _) = words.next()?;
        return Some((qualifier, &rest[subject..]));
    }
    None
}

fn condition(text: &str) -> Option<(Qualifier, &str)> {
    if let Some(inquiry) = inquiry(text, false) {
        return Some(inquiry);
    }
    let (start, marker) = text
        .unicode_word_indices()
        .find(|(_, word)| condition_marker(word))?;
    let previous = text[..start]
        .unicode_words()
        .next_back()
        .unwrap_or_default();
    let qualifier = if marker.eq_ignore_ascii_case("unless") {
        Qualifier::Unless
    } else if marker.eq_ignore_ascii_case("whether") {
        Qualifier::Whether
    } else if previous.eq_ignore_ascii_case("what") {
        Qualifier::WhatIf
    } else {
        Qualifier::If
    };
    let tail = &text[start + marker.len()..];
    let leading = text[..start].unicode_words().all(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "well" | "so" | "uh" | "um"
        )
    });
    let clause = if leading {
        tail.split_once(',').map_or(tail, |(first, _)| first)
    } else {
        tail
    };
    Some((qualifier, clause))
}

fn condition_words(clause: &str) -> impl Iterator<Item = String> {
    clause
        .unicode_words()
        .map(str::to_lowercase)
        .filter(|word| !matches!(word.as_str(), "the" | "uh" | "um"))
}

fn same_availability(request: &str, question: &str) -> bool {
    fn terms(text: &str) -> impl Iterator<Item = String> {
        text.trim_end()
            .trim_end_matches(['.', '?', '!'])
            .split_whitespace()
            .map(str::to_lowercase)
    }
    let words: Vec<_> = terms(question).collect();
    let Some(i) = words
        .windows(2)
        .position(|pair| matches!(pair[0].as_str(), "is" | "are") && pair[1] == "available")
    else {
        return false;
    };
    i > 0 && terms(request).eq(words[..i].iter().chain(&words[i + 2..]).cloned())
}

fn free_of_charge(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.split(['.', ',', ';', ':', '!', '?']).any(|clause| {
        clause.trim_end().ends_with("for free")
            || clause.contains("free of charge")
            || clause.contains("at no cost")
            || clause.contains("at no charge")
    })
}

fn is_price(number: &str) -> bool {
    number.starts_with(['$', '£', '€'])
}

fn rate_units(text: &str) -> impl Iterator<Item = &str> {
    let words = text.unicode_words();
    text.unicode_words()
        .zip(words.skip(1))
        .filter_map(|(word, unit)| word.eq_ignore_ascii_case("per").then_some(unit))
}

fn period(word: &str) -> Option<&'static str> {
    match word.to_ascii_lowercase().as_str() {
        "year" | "yearly" | "annual" | "annually" => Some("year"),
        "month" | "monthly" => Some("month"),
        "week" | "weekly" => Some("week"),
        "day" | "daily" => Some("day"),
        _ => None,
    }
}

fn billing_period(text: &str) -> Option<&'static str> {
    rate_units(text)
        .find_map(period)
        .or_else(|| text.unicode_words().find_map(period))
}

fn price_period(text: &str, price: &str) -> Option<&'static str> {
    if !numbers(text).any(|word| word == price) {
        return None;
    }
    if numbers(text).filter(|word| is_price(word)).nth(1).is_none() {
        return billing_period(text);
    }
    let (start, _) = text
        .match_indices(price)
        .find(|(i, _)| numbers(&text[*i..]).next() == Some(price))?;
    let tail = &text[start + price.len()..];
    billing_period(tail.split(['$', '£', '€']).next()?)
}

fn supports_rate(point: &str, said: &str, price: &str) -> bool {
    if let Some(billing) = price_period(point, price)
        && !said
            .unicode_sentences()
            .any(|sentence| price_period(sentence, price) == Some(billing))
    {
        return false;
    }
    rate_units(point)
        .filter(|unit| period(unit).is_none())
        .all(|unit| {
            let plural = format!("{unit}s");
            said.unicode_words()
                .any(|word| word.eq_ignore_ascii_case(unit) || word.eq_ignore_ascii_case(&plural))
        })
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
    for number in numbers(point) {
        if !numbers(said).any(|word| word == number)
            || (is_price(number) && !supports_rate(point, said, number))
        {
            return false;
        }
    }
    let free = free_of_charge(point);
    let guard = condition(point);
    if !free && guard.is_none() && condition(said).is_none() && !negated(point) && !negated(said) {
        return true;
    }
    let words = stems(point);
    let closest = said.unicode_sentences().max_by_key(|sentence| {
        stems(sentence)
            .iter()
            .filter(|word| words.contains(word))
            .count()
    });
    let Some(sentence) = closest else {
        return false;
    };
    if negated(point) != negated(sentence) || (free && !free_of_charge(sentence)) {
        return false;
    }
    let spoken = match guard {
        Some((Qualifier::Check | Qualifier::Availability, _)) => inquiry(sentence, true),
        _ => condition(sentence),
    };
    match (guard, spoken) {
        (None, None) => true,
        (Some((Qualifier::Availability, request)), Some((Qualifier::Check, question)))
        | (Some((Qualifier::Check, question)), Some((Qualifier::Availability, request))) => {
            same_availability(request, question)
        }
        (Some((marker, clause)), Some((spoken, spoken_clause))) => {
            marker == spoken
                && !stems(clause).is_empty()
                && condition_words(clause).eq(condition_words(spoken_clause))
        }
        _ => false,
    }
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
                    && tail.starts_with(" or ")
                    && numbers(&sentence[start..i]).any(is_price)
                    && numbers(tail).any(is_price))
                || (c == ','
                    && [" and ", " plus ", " but "]
                        .iter()
                        .any(|p| tail.starts_with(p))
                    && tail
                        .split([';', ':', ','])
                        .next()
                        .unwrap_or_default()
                        .unicode_words()
                        .nth(3)
                        .is_some())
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
    if numbers(text).any(is_price)
        || lines.iter().any(|p| {
            p.words.is_empty()
                || p.words.iter().any(|w| {
                    w.start_ms < p.time.start_ms
                        || w.end_ms > p.time.end_ms
                        || w.end_ms <= w.start_ms
                })
        })
    {
        return time;
    }
    let wanted = stems(text);
    let guard = condition(text);
    let mut matched = HashSet::new();
    let mut start = time.end_ms;
    let mut end = time.start_ms;
    for word in lines.iter().flat_map(|line| &line.words) {
        if guard.is_some()
            && word.text.unicode_words().any(|token| {
                condition_marker(token)
                    || token.eq_ignore_ascii_case("what")
                    || token.eq_ignore_ascii_case("check")
                    || token.eq_ignore_ascii_case("see")
            })
        {
            start = start.min(word.start_ms);
            end = end.max(word.end_ms);
        }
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
    let mut matched = link(&texts, &turns, tuning);
    let (indices, guarded): (Vec<_>, Vec<_>) = texts
        .iter()
        .copied()
        .enumerate()
        .filter(|(_, text)| condition(text).is_some())
        .unzip();
    if !guarded.is_empty() {
        let conditional_turns: Vec<_> = turns
            .iter()
            .map(|turn| SourceTurn {
                text: if condition(turn.text).is_some() {
                    turn.text
                } else {
                    ""
                },
                speaker: "",
            })
            .collect();
        for (i, found) in indices
            .into_iter()
            .zip(link(&guarded, &conditional_turns, tuning))
        {
            matched[i] = found;
        }
    }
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
        passages(transcript, &HashSet::new())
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
    fn linking_a_price_needs_the_right_terms_in_the_quote() {
        let point = "Move the shared company archives for free, usually within hours.";
        for said in [
            "We move the shared company archives within hours.",
            "We move the shared company archives for free plan users.",
            "We move the shared company archives within hours. Try the editor for free.",
        ] {
            assert!(!consistent(point, said));
        }
        assert!(consistent(
            point,
            "We move the shared company archives at no cost."
        ));
        assert!(!consistent(
            "The archive plan is $25 per year.",
            "The archive plan is $25 per month. Renew each year."
        ));
        assert!(!consistent(
            "The archive plan is $25 per user per year.",
            "The archive plan is $25 per year for the entire company."
        ));
        assert!(!consistent(
            "The archive plan is $25 per year.",
            "Last year we charged $25 per month."
        ));
        let mixed = "We charge $250 per year or $25 per month.";
        assert!(!consistent(
            "The archive service costs $25 per year.",
            mixed
        ));
        assert!(consistent(
            "The archive service costs $25 per month.",
            mixed
        ));
        assert!(consistent(
            "The archive service costs $250 per year.",
            mixed
        ));
        assert!(consistent(
            "The archive plan is $25 per user per year.",
            "How many users? The archive plan is $25 annually."
        ));
    }

    #[test]
    fn separate_prices_and_short_lists_highlight_only_complete_supported_phrases() {
        let rate = "The archive service costs $25 per year";
        let point = format!("{rate}, or $750 for 30 accounts.");
        let list = "Team members can view, comment on, and download files";
        let lines = collect(vec![line("rate", rate), line("features", list)]);
        let parts = [part(Source::System)];
        let [Some(first), Some(second)] = &matches(&[&point, list], &lines, &parts)[..] else {
            panic!("missing excerpts");
        };
        assert_eq!(&point[first.range.clone()], rate);
        assert_eq!(&list[second.range.clone()], list);
    }

    fn assert_source_link(point: &str, said: &str, expected: bool) {
        let parts = [part(Source::System)];
        let lines = collect(vec![line("source", said)]);
        assert_eq!(
            matches(&[point], &lines, &parts)[0].is_some(),
            expected,
            "{point} / {said}"
        );
        let turns = vec![(said.into(), "Guest".into(), 10_050, "source".into())];
        let links = super::super::pane::link_points(vec![(0, point.into())], turns, None);
        assert_eq!(links.len(), usize::from(expected), "{point} / {said}");
    }

    #[test]
    fn a_bare_inquiry_can_omit_a_spoken_request_or_speaker() {
        let point = "Check if the downtown hall is available";
        let promise = "I'll check if the downtown hall is available.";
        let request = "Can you check if the downtown hall is available?";
        for said in [
            promise,
            request,
            "We’ll check whether the downtown hall is available.",
            "We should check whether the downtown hall is available.",
            "Could you please check if the downtown hall is available?",
        ] {
            assert_source_link(point, said, true);
        }
        assert_source_link(
            "Check availability of the downtown hall",
            "I'll check the availability of the downtown hall.",
            true,
        );
        assert_source_link(
            "Check availability of the downtown conference hall",
            "I will check whether the downtown conference hall is available.",
            true,
        );
        assert_source_link(
            "See if the downtown conference hall is available",
            "Let’s see if the downtown conference hall is available.",
            true,
        );
        assert_source_link(promise, promise, true);
        for said in [
            point,
            request,
            "We'll check if the downtown hall is available.",
        ] {
            assert_source_link(promise, said, false);
        }
        for said in [
            "I won't check if the downtown hall is available.",
            "I might check if the downtown hall is available.",
            "If the client signs, I'll check if the downtown hall is available.",
            "On Friday I'll check if the downtown hall is available.",
            "I'll check if the downtown hall is available for $50.",
            "I'll check if the downtown hall is available on Friday.",
            "I'll check if the uptown hall is available.",
            "I'll book the room and check if the downtown hall is available.",
        ] {
            assert_source_link(point, said, false);
        }
    }

    #[test]
    fn availability_inquiries_require_the_same_subject_and_scope() {
        let request = "Check availability of the downtown conference hall";
        let inquiry = "Check if the downtown conference hall is available";
        let check = |a: &str, b: &str, expected: bool| {
            assert_source_link(a, b, expected);
            assert_source_link(b, a, expected);
        };
        check(request, inquiry, true);
        check(
            "Check the availability of the downtown conference hall on Friday at 3 pm.",
            "Check whether the downtown conference hall is available on Friday at 3 pm.",
            true,
        );
        for other in [
            "Check if the uptown conference hall is available.",
            "On Friday, check if the downtown conference hall is available.",
            "Book the room and check if the downtown conference hall is available.",
            "Check if the downtown conference hall is not available.",
            "Check if the downtown conference hall is available on Friday.",
            "Check if the downtown conference hall is available for $50.",
            "Check if the downtown conference hall is available if the client signs.",
            "Book the downtown conference hall.",
            "Book the downtown conference hall if it is available.",
            "What if the downtown conference hall is available?",
        ] {
            check(request, other, false);
        }
        check(
            "Book the large downtown conference hall.",
            "Please check the availability of the large downtown conference hall.",
            false,
        );
        check(
            "Book the downtown conference hall if the client signs.",
            "Check availability of the downtown conference hall if the client signs.",
            false,
        );
        check(
            &format!("{request} for $50"),
            &format!("{inquiry} for £50"),
            false,
        );
        check(
            &format!("{request} at 3 pm"),
            &format!("{inquiry} at 4 pm"),
            false,
        );
    }

    #[test]
    fn equivalent_availability_checks_keep_their_source_links() {
        let point = "Check whether the downtown hall is available";
        let said = "Check if the downtown hall is available.";
        let parts = [part(Source::System)];
        for (point, said) in [(point, said), (said, point)] {
            let lines = collect(vec![line("check", said)]);
            assert!(matches(&[point], &lines, &parts)[0].is_some());
            let turns = vec![(said.into(), "Guest".into(), 10_050, "check".into())];
            let links = super::super::pane::link_points(vec![(0, point.into())], turns, None);
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].ids, ["check"]);
        }
    }

    #[test]
    fn a_question_or_a_suggestion_does_not_confirm_a_booking() {
        for said in [
            "Someone should check if we can book the downtown hall.",
            "See whether we can book the downtown hall.",
            "What if we book the downtown hall?",
        ] {
            assert!(!consistent("Book the downtown hall", said));
            let turns = vec![(said.into(), "Guest".into(), 10_050, "question".into())];
            let points = vec![(0, "Book the downtown hall".into())];
            assert!(super::super::pane::link_points(points, turns, None).is_empty());
            let longer = said.replace("downtown hall", "downtown conference hall");
            let lines = collect(vec![line("question", &longer)]);
            let parts = [part(Source::System)];
            assert!(matches(&["Book the downtown conference hall"], &lines, &parts)[0].is_none());
        }
        assert!(!consistent(
            "Check whether the downtown hall is available.",
            "What if the downtown hall is available?"
        ));
        assert!(!consistent(
            "Check whether the downtown hall is available.",
            "Book the venue if the downtown hall is available."
        ));
    }

    #[test]
    fn neither_audio_nor_transcript_links_can_drop_a_condition() {
        let point = "Reserve the conference hall downtown";
        let parts = [part(Source::System)];
        for (said, supported) in [
            (
                "Reserve the conference hall downtown if the client signs.",
                "If the client signs, reserve the conference hall downtown.",
            ),
            (
                "Unless funding falls through, reserve the conference hall downtown.",
                "Reserve the conference hall downtown unless funding falls through.",
            ),
        ] {
            let lines = collect(vec![line("offer", said)]);
            let hits = matches(&[point, supported], &lines, &parts);
            assert!(hits[0].is_none());
            assert!(hits[1].is_some());
            let turns = vec![(said.into(), "Guest".into(), 10_050, "offer".into())];
            let points = vec![(0, point.into()), (1, supported.into())];
            let links = super::super::pane::link_points(points, turns, None);
            assert_eq!(links.len(), 1);
            assert_eq!(links[0].block, 1);
        }
    }

    #[test]
    fn source_links_keep_the_terms_of_the_matched_condition() {
        assert!(!consistent(
            "Reserve the conference hall downtown if the client signs.",
            "Reserve the conference hall downtown if the client signs and funding clears."
        ));
        assert!(!consistent(
            "Reserve the hall if the client signs or funding clears.",
            "Reserve the hall if the client signs and funding clears."
        ));
        assert!(!consistent(
            "Reserve the hall if directors sign.",
            "Reserve the hall if 5 directors sign."
        ));
        assert!(consistent(
            "Reserve the hall if the client signs.",
            "Well, if the client signs, reserve the hall."
        ));
        assert!(consistent(
            "Reserve the conference hall downtown",
            "If the weather changes, call a taxi. Reserve the conference hall downtown."
        ));
    }

    #[test]
    fn conditional_actions_require_the_condition_and_keep_it_audible() {
        let claim = "Reserve the conference hall downtown if the client signs";
        let unconditional = "Reserve the conference hall downtown once the client signs";
        assert!(!consistent(claim, unconditional));
        assert!(!consistent(
            "We will move the files if the client signs.",
            "We will move the files if the client declines."
        ));
        assert!(!consistent(
            "We will move the files if the client signs.",
            "If the client declines, someone else signs and we will move the files."
        ));
        assert!(!consistent(
            claim,
            "Reserve the conference hall downtown unless the client signs"
        ));
        assert!(!consistent(
            claim,
            "Reserve the conference hall downtown if funding clears"
        ));
        let mut offer = line(
            "conditional",
            "If the client signs, reserve the conference hall downtown",
        );
        offer.words = offer
            .text
            .split_whitespace()
            .enumerate()
            .map(|(i, word)| {
                let start_ms = if i == 0 {
                    10_050
                } else {
                    13_000 + i as u64 * 100
                };
                Word {
                    text: word.into(),
                    start_ms,
                    end_ms: start_ms + 100,
                }
            })
            .collect();
        let mut earlier = line("other", unconditional);
        earlier.start_ms = 1_000;
        earlier.end_ms = 3_000;
        let lines = collect(vec![earlier, offer]);
        let parts = [part(Source::System)];
        let [Some(hit)] = &matches(&[claim], &lines, &parts)[..] else {
            panic!("missing conditional excerpt");
        };
        assert_eq!(hit.ids, ["conditional"]);
        assert_eq!(hit.excerpt.start_ms, 10_000);
    }

    #[test]
    fn partial_hidden_and_left_out_lines_never_become_audio_sources() {
        let mut transcript = Transcript::new();
        let mut partial = line("a", CLAIM);
        partial.is_final = false;
        assert!(transcript.upsert(partial));
        assert!(transcript.upsert(line("b", CLAIM)));
        assert!(passages(transcript.clone(), &HashSet::from(["b".into()])).is_empty());
        transcript.choose_voice(Voice::Source(Source::System), Some(true));
        assert!(passages(transcript, &HashSet::new()).is_empty());
    }

    #[test]
    fn a_name_can_restore_one_line_without_restoring_the_rest_of_the_track() {
        let mut transcript = Transcript::new();
        let mut before = line("before", "Private");
        before.end_ms = 11_000;
        let mut speech = line("speech", CLAIM);
        speech.speaker = Some("Guest".into());
        speech.start_ms = 11_100;
        speech.end_ms = 14_900;
        let mut after = line("after", "Private");
        after.start_ms = 15_000;
        for turn in [before, speech, after] {
            assert!(transcript.upsert(turn));
        }
        transcript.choose_voice(Voice::Source(Source::System), Some(true));
        transcript.choose_voice(Voice::Named("Guest".into()), Some(false));

        let lines = passages(transcript, &HashSet::new());
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].id, "speech");
        assert_eq!(lines[0].playable, 11_000..15_000);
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
        assert!(matches(&[point], &passages(transcript.clone(), &hidden), &parts)[0].is_none());
        transcript.choose_voice(Voice::Named("Guest".into()), Some(true));
        assert!(matches(&[point], &passages(transcript, &HashSet::new()), &parts)[0].is_none());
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
        let lines = passages(transcript.clone(), &hidden);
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
                &passages(transcript.clone(), &hidden),
                &[part(Source::System)]
            )[0]
            .is_none()
        );
        overlapping.source = Source::Mic;
        assert!(transcript.upsert(overlapping));
        assert!(
            matches(
                &[CLAIM],
                &passages(transcript, &hidden),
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
