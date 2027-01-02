use std::borrow::Cow;

use crate::{CaptionTrackSegment, CaptionWord, disfluency::is_hesitation_filler};

#[cfg(test)]
mod normalization_tests;

/// Whisper/Parakeet sometimes stretch a trailing word's end across a following
/// silence (e.g. a 16s "seconds."), which leaves the rendered caption stuck on
/// screen and duplicates the word across timeline cuts once projected. Real
/// spoken words never approach this, so cap each word's duration to keep timing
/// tied to speech rather than silence.
pub const MAX_CAPTION_WORD_DURATION: f32 = 2.5;
pub const TARGET_CAPTION_WORDS_PER_SEGMENT: usize = 6;
pub const MAX_CAPTION_WORDS_PER_SEGMENT: usize = 8;
pub const MIN_FINAL_CAPTION_WORDS: usize = 3;

fn caption_char_attaches_to_previous(value: char) -> bool {
    matches!(
        value,
        ',' | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | '%'
            | ')'
            | ']'
            | '}'
            | '\''
            | '’'
            | '、'
            | '。'
            | '！'
            | '？'
            | '；'
            | '：'
            | '，'
    )
}

fn caption_token_attaches_to_previous(text: &str) -> bool {
    text.trim()
        .chars()
        .next()
        .is_some_and(caption_char_attaches_to_previous)
}

/// A caption segment should not end on a one letter word or a short connector
/// when more words follow, since that reads badly on screen.
pub fn caption_boundary_word_is_weak(word: &CaptionWord) -> bool {
    let mut letters = word
        .text
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase);
    let (Some(first), Some(second)) = (letters.next(), letters.next()) else {
        return true;
    };

    letters.next().is_none()
        && matches!(
            (first, second),
            ('a', 'n' | 's' | 't')
                | ('b' | 'm', 'e' | 'y')
                | ('d' | 's' | 't', 'o')
                | ('h' | 'w', 'e')
                | ('i', 'f' | 'n' | 's' | 't')
                | ('o', 'f' | 'n' | 'r')
                | ('u', 'p')
        )
}

pub fn normalize_caption_words(mut words: Vec<CaptionWord>) -> Vec<CaptionWord> {
    words.retain_mut(|word| {
        let trimmed = word.text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let start = word.text.len() - word.text.trim_start().len();
        let end = start + trimmed.len();
        word.text.truncate(end);
        drop(word.text.drain(..start));
        true
    });
    words.dedup_by(|word, previous| {
        if caption_token_attaches_to_previous(&word.text) {
            previous.text.push_str(&word.text);
            previous.end = word.end;
            true
        } else {
            false
        }
    });

    for word in &mut words {
        word.end = word.end.min(word.start + MAX_CAPTION_WORD_DURATION);
    }

    words
}

pub fn caption_text_from_words<'a>(words: impl IntoIterator<Item = &'a CaptionWord>) -> String {
    let mut text = String::new();

    for word in words {
        let word_text = word.text.trim();
        if word_text.is_empty() {
            continue;
        }

        if !text.is_empty() && !caption_token_attaches_to_previous(word_text) {
            text.push(' ');
        }
        text.push_str(word_text);
    }

    text
}

/// Groups normalized words into caption segments aiming for
/// [`TARGET_CAPTION_WORDS_PER_SEGMENT`] words. The boundary word may move past
/// the target, up to [`MAX_CAPTION_WORDS_PER_SEGMENT`], to avoid ending on a
/// weak word, and a trailing fragment shorter than [`MIN_FINAL_CAPTION_WORDS`]
/// merges into the previous segment when it starts with a weak word, which can
/// put the merged segment over the max.
pub fn caption_word_chunks(words: &[CaptionWord]) -> Vec<&[CaptionWord]> {
    chunk_spans(words.len(), |index| {
        caption_boundary_word_is_weak(&words[index])
    })
    .into_iter()
    .map(|range| &words[range])
    .collect()
}

/// [`caption_word_chunks`] for an English transcript whose hesitation
/// fillers are hidden from display. Fillers do not count toward the target
/// size. A filler carrying a closing quote stays with the preceding cue.
pub fn caption_word_chunks_skipping_fillers(words: &[CaptionWord]) -> Vec<&[CaptionWord]> {
    let mut spoken: Vec<std::ops::Range<usize>> = Vec::new();
    let mut quotes = QuotePairs::default();
    for (index, word) in words.iter().enumerate() {
        let spoken_word = is_spoken_token(&word.text);
        let mut closes = false;
        quotes.scan(&word.text, |_, opening| closes |= !opening);
        if spoken_word {
            spoken.push(index..index + 1);
        } else if closes && let Some(previous) = spoken.last_mut() {
            // Display filters each cue independently. Keep a closing quote
            // with the word that will inherit it when the filler disappears.
            previous.end = index + 1;
        }
    }
    if spoken.is_empty() {
        return caption_word_chunks(words);
    }
    let spans = chunk_spans(spoken.len(), |index| {
        caption_boundary_word_is_weak(&words[spoken[index].start])
    });
    let last = spans.len() - 1;
    let mut start = 0;
    spans
        .into_iter()
        .enumerate()
        .map(|(chunk, range)| {
            let end = if chunk == last {
                words.len()
            } else {
                spoken[range.end - 1].end
            };
            let slice = &words[start..end];
            start = end;
            slice
        })
        .collect()
}

fn chunk_spans(len: usize, weak: impl Fn(usize) -> bool) -> Vec<std::ops::Range<usize>> {
    let mut chunks = Vec::with_capacity(len.div_ceil(TARGET_CAPTION_WORDS_PER_SEGMENT));
    let mut start = 0;

    while start < len {
        let remaining = len - start;
        if remaining <= TARGET_CAPTION_WORDS_PER_SEGMENT {
            chunks.push(start..len);
            break;
        }

        let mut end = (start + TARGET_CAPTION_WORDS_PER_SEGMENT).min(len);
        while end < len && end - start < MAX_CAPTION_WORDS_PER_SEGMENT && weak(end - 1) {
            end += 1;
        }

        let remaining_after = len - end;
        if remaining_after > 0 && remaining_after < MIN_FINAL_CAPTION_WORDS && weak(end) {
            end = len;
        }

        chunks.push(start..end);
        start = end;
    }

    chunks
}

fn closing_quote(open: char) -> Option<char> {
    match open {
        '"' => Some('"'),
        '“' => Some('”'),
        '„' => Some('“'),
        '«' => Some('»'),
        '»' => Some('«'),
        '‘' => Some('’'),
        _ => None,
    }
}

fn is_quote(c: char) -> bool {
    closing_quote(c).is_some() || matches!(c, '”' | '’')
}

fn is_spoken_token(text: &str) -> bool {
    !is_hesitation_filler(text) && !text.trim().chars().all(is_quote)
}

#[derive(Default)]
struct QuotePairs {
    ends: Vec<char>,
}

impl QuotePairs {
    fn scan(&mut self, text: &str, mut visit: impl FnMut(char, bool)) {
        // A standalone straight quote can open or close. For attached
        // quotes, the side of the word disambiguates even across cues.
        let mut suffix = false;
        for c in text.chars() {
            if c.is_alphanumeric() {
                suffix = true;
            } else if is_quote(c) {
                if self.ends.last() == Some(&c)
                    && (suffix || !text.chars().any(char::is_alphanumeric))
                {
                    self.ends.pop();
                    visit(c, false);
                } else if !suffix && let Some(end) = closing_quote(c) {
                    self.ends.push(end);
                    visit(c, true);
                } else {
                    visit(c, false);
                }
            }
        }
    }
}

fn without_fillers<'a>(tokens: impl Iterator<Item = &'a str>) -> Vec<(usize, String)> {
    let mut visible: Vec<(usize, String)> = Vec::new();
    let mut pending = Vec::new();
    let mut quotes = QuotePairs::default();
    for (index, token) in tokens.enumerate() {
        if is_spoken_token(token) {
            quotes.scan(token, |_, _| {});
            let mut text = token.to_owned();
            if !pending.is_empty() {
                let start = text.len() - text.trim_start().len();
                for (c, _) in pending.drain(..).rev() {
                    text.insert(start, c);
                }
            }
            visible.push((index, text));
            continue;
        }

        quotes.scan(token, |c, opening| {
            if opening {
                pending.push((c, token.trim().chars().all(is_quote)));
            } else if pending.last().and_then(|&(open, _)| closing_quote(open)) == Some(c) {
                pending.pop();
            } else if let Some((_, previous)) = visible.last_mut() {
                previous.insert(previous.trim_end().len(), c);
            }
        });
    }
    // A cue can start inside a quote. Only after its last filler do we
    // know an unmatched delimiter has no following speech to open.
    if let Some((_, previous)) = visible.last_mut() {
        for (c, standalone) in pending {
            if standalone && matches!(c, '"' | '“' | '«' | '»') {
                previous.insert(previous.trim_end().len(), c);
            }
        }
    }
    visible
}

/// The caption as it should be drawn: with `hide_fillers`, hesitation fillers
/// leave its words and text, and a filler at either edge no longer holds the
/// caption on screen. `None` when nothing but fillers is left.
pub fn caption_display_segment(
    segment: &CaptionTrackSegment,
    hide_fillers: bool,
) -> Option<Cow<'_, CaptionTrackSegment>> {
    if !hide_fillers
        || (!segment
            .words
            .iter()
            .any(|word| is_hesitation_filler(&word.text))
            && !segment.text.split_whitespace().any(is_hesitation_filler))
    {
        return Some(Cow::Borrowed(segment));
    }
    let mut words: Vec<CaptionWord> =
        without_fillers(segment.words.iter().map(|word| word.text.as_str()))
            .into_iter()
            .map(|(index, text)| CaptionWord {
                text,
                ..segment.words[index]
            })
            .collect();
    let text_follows_words = segment
        .text
        .split_whitespace()
        .eq(caption_text_from_words(&segment.words).split_whitespace());
    let text = if text_follows_words {
        caption_text_from_words(&words)
    } else {
        let edited = without_fillers(segment.text.split_whitespace());
        // Both highlight styles locate the timed tokens in the displayed text.
        // A punctuation edit should not restore quotes from the transcript.
        if edited.len() == words.len() {
            for (word, (_, text)) in words.iter_mut().zip(&edited) {
                let punctuation = |c: char| {
                    is_quote(c)
                        || c.is_whitespace()
                        || matches!(
                            c,
                            ',' | '.' | '!' | '?' | ':' | ';' | '…' | '，' | '。' | '！' | '？'
                        )
                };
                if word.text != *text
                    && word.text.trim_matches(punctuation) == text.trim_matches(punctuation)
                {
                    word.text.clone_from(text);
                }
            }
        }
        edited
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join(" ")
    };
    if text.is_empty() {
        return None;
    }
    let mut start = segment.start;
    let mut end = segment.end;
    if let (Some(first), Some(last)) = (words.first(), words.last()) {
        if segment
            .words
            .first()
            .is_some_and(|word| !is_spoken_token(&word.text))
        {
            start = start.max(f64::from(first.start));
        }
        if segment
            .words
            .last()
            .is_some_and(|word| !is_spoken_token(&word.text))
        {
            end = end.min(f64::from(last.end)).max(start);
        }
    }
    Some(Cow::Owned(CaptionTrackSegment {
        start,
        end,
        text,
        words,
        ..segment.clone()
    }))
}

const ENGLISH_MARKERS: [&str; 24] = [
    "the", "and", "a", "to", "of", "i", "you", "it", "is", "that", "in", "we", "this", "so", "for",
    "on", "but", "with", "was", "just", "be", "are", "have", "what",
];

const GREETING_ENDINGS: &[&str] = &[
    "there",
    "everyone",
    "everybody",
    "all",
    "folks",
    "friends",
    "team",
    "world",
];

// A quote can wrap the greeting, but a quote after "Um" may introduce a German title.
enum GreetingQuotes {
    Start,
    Plain,
    Open(char),
    NeedsPause(char),
    Closed,
}

impl GreetingQuotes {
    fn accepts(&mut self, text: &str, hesitation: bool) -> bool {
        for c in text.chars() {
            if c.is_whitespace() {
                continue;
            }
            if matches!(c, ',' | '.' | '!' | '?' | ':' | ';' | '…' | '-' | '–' | '—') {
                if let Self::NeedsPause(end) = *self {
                    *self = Self::Open(end);
                }
                continue;
            }
            if c.is_ascii_alphabetic() {
                match self {
                    Self::Start => *self = Self::Plain,
                    Self::NeedsPause(_) | Self::Closed if !hesitation => return false,
                    _ => {}
                }
                continue;
            }
            *self = match self {
                Self::Start => {
                    let Some(end) = closing_quote(c) else {
                        return false;
                    };
                    Self::Open(end)
                }
                Self::Open(end) if *end == c => Self::Closed,
                _ => return false,
            };
        }
        true
    }
}

/// Whether a transcript reads as English: plain letters only, and enough of
/// its words are common English ones. The filler list is English ("er" and
/// "um" are ordinary German words), so only English captions hide fillers.
pub fn reads_as_english<'a>(words: impl IntoIterator<Item = &'a CaptionWord>) -> bool {
    let mut total = 0usize;
    let mut markers = 0usize;
    let mut greeting = true;
    let mut greeting_words = 0;
    let mut quotes = GreetingQuotes::Start;
    for word in words {
        let lower = crate::disfluency::normalize_word(&word.text);
        let hesitation = matches!(lower.as_str(), "um" | "umm" | "uh" | "uhh" | "uhm");
        greeting = greeting && quotes.accepts(&word.text, hesitation);
        // In a quoted reply, an unpunctuated leading "Um" can mean "about" in German.
        if total == 0
            && lower == "um"
            && let GreetingQuotes::Open(end) = quotes
            && word.text.trim_end().ends_with(char::is_alphabetic)
        {
            quotes = GreetingQuotes::NeedsPause(end);
        }
        if lower.is_empty() {
            continue;
        }
        total += 1;
        if greeting && !hesitation {
            greeting_words += 1;
            greeting = match greeting_words {
                1 => lower == "hello",
                2 => GREETING_ENDINGS.contains(&lower.as_str()),
                _ => false,
            };
        }
        if ENGLISH_MARKERS.contains(&lower.as_str()) {
            markers += 1;
        }
        if !lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '\'' || c == '-')
        {
            return false;
        }
    }
    let filler_greeting = greeting
        && matches!(quotes, GreetingQuotes::Plain | GreetingQuotes::Closed)
        && greeting_words > 0
        && total > greeting_words;
    filler_greeting || (total > 0 && markers * 8 >= total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, index: usize) -> CaptionWord {
        CaptionWord {
            text: text.to_string(),
            start: index as f32,
            end: index as f32 + 0.5,
        }
    }

    #[test]
    fn normalize_caption_words_attaches_punctuation() {
        let words = normalize_caption_words(vec![
            word("test", 0),
            word(",", 1),
            word("test", 2),
            word(".", 3),
        ]);

        assert_eq!(caption_text_from_words(&words), "test, test.");
        assert_eq!(words.len(), 2);
    }

    #[test]
    fn normalize_caption_words_clamps_inflated_trailing_word() {
        let words = normalize_caption_words(vec![CaptionWord {
            text: "seconds.".to_string(),
            start: 53.92,
            end: 70.16,
        }]);

        assert_eq!(words.len(), 1);
        assert!((words[0].end - (53.92 + MAX_CAPTION_WORD_DURATION)).abs() < 1e-4);
    }

    #[test]
    fn normalize_caption_words_keeps_normal_word_durations() {
        let words = normalize_caption_words(vec![CaptionWord {
            text: "hello".to_string(),
            start: 1.0,
            end: 1.4,
        }]);

        assert_eq!(words.len(), 1);
        assert!((words[0].end - 1.4).abs() < 1e-4);
    }

    #[test]
    fn boundary_words_ignore_punctuation_and_count_lowercase_expansions() {
        for text in ["", "!", "à", "日", "I-N.", "A’s", "We…", "a\u{300}"] {
            assert!(caption_boundary_word_is_weak(&word(text, 0)), "{text}");
        }
        for text in ["İ", "İn", "日語", "ßa", "on2", "you", "OK", "wë"] {
            assert!(!caption_boundary_word_is_weak(&word(text, 0)), "{text}");
        }
    }

    #[test]
    fn caption_word_chunks_do_not_end_on_short_connector_when_more_words_follow() {
        for connector in ["I", "à", "à,", "a\u{300}", "日"] {
            let words = [
                "This", "is", "where", "we", "record", connector, "want", "clean", "captions",
            ]
            .iter()
            .enumerate()
            .map(|(index, text)| word(text, index))
            .collect::<Vec<_>>();

            let chunks = caption_word_chunks(&words);

            assert_eq!(
                caption_text_from_words(chunks[0]),
                format!("This is where we record {connector} want"),
                "connector {connector}"
            );
            assert_eq!(caption_text_from_words(chunks[1]), "clean captions");
        }
    }

    #[test]
    fn caption_word_chunks_merge_short_tail_starting_with_connector() {
        for connector in ["I", "à", "à,", "a\u{300}", "日"] {
            let words = [
                "These", "captions", "should", "stay", "grouped", "together", connector, "Paris",
            ]
            .iter()
            .enumerate()
            .map(|(index, text)| word(text, index))
            .collect::<Vec<_>>();

            let chunks = caption_word_chunks(&words);

            assert_eq!(chunks.len(), 1, "connector {connector}");
            assert_eq!(
                caption_text_from_words(chunks[0]),
                format!("These captions should stay grouped together {connector} Paris")
            );
        }
    }

    #[test]
    fn caption_word_chunks_target_size_groups_strong_boundaries() {
        let words = (0..12)
            .map(|index| word(&format!("w{index}"), index))
            .collect::<Vec<_>>();

        let chunks = caption_word_chunks(&words);

        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 6);
        assert_eq!(chunks[1].len(), 6);
    }

    fn words(texts: &[&str]) -> Vec<CaptionWord> {
        texts
            .iter()
            .enumerate()
            .map(|(index, text)| word(text, index))
            .collect()
    }

    fn texts<'a>(chunks: &[&'a [CaptionWord]]) -> Vec<Vec<&'a str>> {
        chunks
            .iter()
            .map(|chunk| chunk.iter().map(|word| word.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn caption_word_chunks_do_not_count_fillers() {
        let plain = words(&[
            "So",
            "I",
            "think",
            "we",
            "should",
            "start",
            "with",
            "the",
            "dashboard",
            "today",
            "please",
            "now",
        ]);
        let verbatim = words(&[
            "So,",
            "um,",
            "I",
            "think",
            "we",
            "should,",
            "uh,",
            "start",
            "with",
            "the",
            "dashboard",
            "today",
            "please",
            "now",
        ]);

        assert_eq!(
            texts(&caption_word_chunks_skipping_fillers(&verbatim)),
            vec![
                vec!["So,", "um,", "I", "think", "we", "should,", "uh,", "start"],
                vec!["with", "the", "dashboard", "today", "please", "now"],
            ]
        );
        let spoken = |chunks: Vec<&[CaptionWord]>| {
            chunks
                .iter()
                .map(|chunk| {
                    chunk
                        .iter()
                        .filter(|word| !is_hesitation_filler(&word.text))
                        .count()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            spoken(caption_word_chunks_skipping_fillers(&verbatim)),
            spoken(caption_word_chunks(&plain))
        );
    }

    #[test]
    fn caption_word_chunks_keep_trailing_and_all_filler_runs() {
        let tail = words(&["one", "two", "three", "four", "five", "six", "seven", "um"]);
        let chunks = caption_word_chunks_skipping_fillers(&tail);
        assert_eq!(chunks.concat().len(), tail.len());
        assert_eq!(chunks.last().unwrap().last().unwrap().text, "um");

        let fillers = words(&["um", "uh", "hmm", "um", "uh", "er", "ah", "mm"]);
        let chunks = caption_word_chunks_skipping_fillers(&fillers);
        assert_eq!(chunks.concat().len(), fillers.len());
        assert_eq!(chunks.len(), 2);

        assert!(caption_word_chunks_skipping_fillers(&[]).is_empty());
    }

    fn track(text: &str, words: &[(&str, f32, f32)]) -> CaptionTrackSegment {
        CaptionTrackSegment {
            id: "caption".into(),
            start: f64::from(words.first().map_or(0.0, |w| w.1)),
            end: f64::from(words.last().map_or(1.0, |w| w.2)),
            text: text.into(),
            words: words
                .iter()
                .map(|(text, start, end)| CaptionWord {
                    text: (*text).into(),
                    start: *start,
                    end: *end,
                })
                .collect(),
            fade_duration_override: Some(0.3),
            linger_duration_override: None,
            position_override: None,
            color_override: None,
            background_color_override: None,
            font_size_override: Some(40),
        }
    }

    #[test]
    fn display_hides_fillers_and_trims_edges() {
        let segment = track(
            "Um, so I, uh, think um",
            &[
                ("Um,", 1.0, 1.4),
                ("so", 1.6, 1.8),
                ("I,", 1.8, 1.9),
                ("uh,", 2.0, 2.3),
                ("think", 2.4, 2.7),
                ("um", 2.8, 3.2),
            ],
        );

        let shown = caption_display_segment(&segment, true).unwrap();
        assert_eq!(shown.text, "so I, think");
        assert_eq!(
            shown
                .words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>(),
            ["so", "I,", "think"]
        );
        assert!((shown.start - 1.6).abs() < 1e-6);
        assert!((shown.end - 2.7).abs() < 1e-6);
        assert_eq!(shown.font_size_override, Some(40));
        assert_eq!(shown.fade_duration_override, Some(0.3));

        let verbatim = caption_display_segment(&segment, false).unwrap();
        assert!(matches!(verbatim, Cow::Borrowed(_)));
        assert_eq!(verbatim.text, segment.text);
    }

    #[test]
    fn display_keeps_plain_captions_borrowed_and_drops_filler_only_ones() {
        let plain = track(
            "so I think",
            &[("so", 1.0, 1.2), ("I", 1.2, 1.3), ("think", 1.3, 1.6)],
        );
        assert!(matches!(
            caption_display_segment(&plain, true),
            Some(Cow::Borrowed(_))
        ));
        let fillers = track("Um, uh.", &[("Um,", 1.0, 1.4), ("uh.", 1.5, 1.9)]);
        assert!(caption_display_segment(&fillers, true).is_none());
        assert!(caption_display_segment(&fillers, false).is_some());
    }

    #[test]
    fn display_filters_edited_text_and_wordless_captions() {
        let edited = track(
            "Um we ship today",
            &[("um", 1.0, 1.3), ("we", 1.4, 1.6), ("ship", 1.6, 2.0)],
        );
        let shown = caption_display_segment(&edited, true).unwrap();
        assert_eq!(shown.text, "we ship today");
        assert_eq!(shown.words.len(), 2);

        let mut wordless = track("hmm okay then", &[]);
        wordless.start = 4.0;
        wordless.end = 6.0;
        let shown = caption_display_segment(&wordless, true).unwrap();
        assert_eq!(shown.text, "okay then");
        assert_eq!((shown.start, shown.end), (4.0, 6.0));
    }

    #[test]
    fn a_quoted_reply_about_a_title_is_not_an_english_hesitation() {
        for reply in [
            &["„Um", "Hello", "World.“"][..],
            &["„", "Um", "Hello", "World.", "“"],
            &["»Um", "Hello", "World.«"],
            &["“Um", "Hello", "World.”"],
        ] {
            assert!(!reads_as_english(&words(reply)), "{reply:?}");
        }
    }

    #[test]
    fn a_hesitation_can_follow_a_complete_quoted_greeting() {
        for greeting in [
            &["“Hello,", "everyone!”", "uh"][..],
            &["«Hello!»", "umm,", "uh"],
            &["\"", "Hello", "\"", "uh."],
        ] {
            assert!(reads_as_english(&words(greeting)), "{greeting:?}");
        }
        assert!(!reads_as_english(&words(&["“Hello”", "everyone", "uh"])));
        assert!(!reads_as_english(&words(&["“Hello”", "er"])));
    }

    #[test]
    fn display_keeps_phrase_quotes_when_hiding_fillers() {
        for (tokens, expected) in [
            (&["“Um,", "hello!”"][..], "“hello!”"),
            (&["“Hello!", "uh”"], "“Hello!”"),
            (&["„Um,", "hello", "world!“"], "„hello world!“"),
            (&["Say", "«uh,", "hello!", "um»", "now"], "Say «hello!» now"),
            (&["\"Um,", "uh,", "hello!\""], "\"hello!\""),
            (&["Say", "“um”", "again"], "Say again"),
            (&["Say", "“um"], "Say"),
            (&["„We", "said", "“um”", "again.“"], "„We said again.“"),
            (&["the", "demo", "\"", "uh"], "the demo\""),
            (&["the", "demo", "\"", "uh", "um"], "the demo\""),
            (&["Say", "\"", "uh", "\""], "Say"),
            (&["Say", "\"", "um", "hello", "\""], "Say \"hello\""),
            (&["Say", "um", "“”"], "Say"),
            (&["Say", "(“um”)", "again"], "Say again"),
            (&["Say", "“‘um’”", "again"], "Say again"),
            (&["Say", "“", "um", "”", "again"], "Say again"),
            (&["Say", "“um", "”", "again"], "Say again"),
            (&["Say", "“", "um”", "again"], "Say again"),
            (&["Say", "“um", "uh”", "again"], "Say again"),
        ] {
            let text = tokens.join(" ");
            let mut segment = track(&text, &[]);
            let shown = caption_display_segment(&segment, true).unwrap();
            assert_eq!(shown.text, expected);
            segment.words = words(tokens);
            segment.end = tokens.len() as f64;
            let shown = caption_display_segment(&segment, true).unwrap();
            assert_eq!(shown.text, expected);
            assert_eq!(caption_text_from_words(&shown.words), expected);
            assert_eq!(segment.text, text);
        }
    }

    #[test]
    fn closing_fillers_stay_with_the_quoted_caption_at_a_chunk_boundary() {
        for closing in [&["uh”"][..], &["uh", "”"]] {
            let mut tokens = vec!["“Um,", "we", "should", "record", "a", "quick", "demo"];
            tokens.extend_from_slice(closing);
            tokens.extend(["Then", "continue", "with", "the", "next", "slide."]);
            let source = normalize_caption_words(words(&tokens));
            let chunks = caption_word_chunks_skipping_fillers(&source);
            assert_eq!(
                chunks
                    .iter()
                    .flat_map(|chunk| chunk.iter().map(|word| word.text.as_str()))
                    .collect::<Vec<_>>(),
                tokens
            );
            let shown: Vec<_> = chunks
                .iter()
                .map(|chunk| {
                    let mut segment = track(&caption_text_from_words(*chunk), &[]);
                    segment.words = chunk.to_vec();
                    segment.end = f64::from(chunk.last().unwrap().end);
                    let display = caption_display_segment(&segment, true).unwrap();
                    assert_eq!(display.text, caption_text_from_words(&display.words));
                    display.text.clone()
                })
                .collect();
            assert_eq!(
                shown,
                [
                    "“we should record a quick demo”",
                    "Then continue with the next slide."
                ]
            );
        }
    }

    #[test]
    fn a_standalone_quote_can_close_speech_from_a_previous_cue() {
        let segment = track(
            "the demo uh \"",
            &[
                ("the", 0., 0.25),
                ("demo", 0.25, 1.),
                ("uh", 1., 1.25),
                ("\"", 1.25, 1.5),
            ],
        );
        let shown = caption_display_segment(&segment, true).unwrap();
        assert_eq!(shown.text, "the demo\"");
        assert_eq!(shown.words[1].text, "demo\"");
        assert_eq!(shown.end, 1.);
    }

    #[test]
    fn standalone_quotes_around_only_fillers_disappear() {
        for tokens in [
            &["“", "um", "”"][..],
            &["“um", "”"],
            &["“", "um”"],
            &["\"", "uh", "um", "\""],
        ] {
            let mut segment = track(&tokens.join(" "), &[]);
            assert!(
                caption_display_segment(&segment, true).is_none(),
                "{tokens:?}"
            );
            segment.words = normalize_caption_words(words(tokens));
            assert!(
                caption_display_segment(&segment, true).is_none(),
                "{tokens:?}"
            );
        }
    }

    #[test]
    fn edited_punctuation_replaces_quotes_on_highlighted_words() {
        let segment = track(
            "hello! uh",
            &[("hello", 0., 0.5), ("uh", 0.5, 1.), ("\"", 1., 1.25)],
        );
        let shown = caption_display_segment(&segment, true).unwrap();
        assert_eq!(shown.text, "hello!");
        assert_eq!(shown.words[0].text, "hello!");
        assert_eq!((shown.start, shown.end), (0., 0.5));
        assert_eq!(segment.words[0].text, "hello");
    }

    #[test]
    fn edited_quotes_do_not_break_word_highlights() {
        let segment = track(
            "Um, hello uh",
            &[("“Um,", 1., 1.25), ("hello", 1.5, 2.), ("uh”", 2., 2.25)],
        );
        let shown = caption_display_segment(&segment, true).unwrap();
        assert_eq!(shown.text, "hello");
        assert_eq!(shown.words.len(), 1);
        assert_eq!(shown.words[0].text, "hello");
        assert_eq!((shown.start, shown.end), (1.5, 2.));
    }

    #[test]
    fn a_second_hesitation_can_supply_the_pause_in_a_quoted_greeting() {
        assert!(reads_as_english(&words(&["“Um", "uh,", "hello!”"])));
        assert!(!reads_as_english(&words(&["“Um", "Hello", "World.”"])));
    }

    #[test]
    fn edited_quotes_follow_the_visible_words_without_changing_source_timings() {
        let segment = track(
            "“Uh, good morning!”",
            &[("„Um,", 1.0, 1.2), ("hello", 1.5, 2.0), ("uh“", 2.1, 2.5)],
        );
        let shown = caption_display_segment(&segment, true).unwrap();
        assert_eq!(shown.text, "“good morning!”");
        assert_eq!(shown.words.len(), 1);
        assert_eq!(shown.words[0].text, "„hello“");
        assert_eq!((shown.start, shown.end), (1.5, 2.0));
        assert_eq!(segment.words[1].text, "hello");
    }

    #[test]
    fn short_english_greetings_allow_hesitations_without_matching_quoted_hello() {
        for greeting in [
            &["Um,", "hello"][..],
            &["Um,", "Hello", "World!"],
            &["Hello,", "um,", "everyone!"],
            &["“Hello,", "um,", "everyone!”"],
            &["\"", "Hello,", "um,", "everyone!", "\""],
            &["„Um,", "hello", "world!“"],
            &["„", "Um", ",", "hello", "world!", "“"],
            &["«Hello,", "uh,", "there»."],
            &["Uh,", "hello", "there."],
            &["Hello", "everybody,", "uh..."],
            &["Umm", "hello,", "uh", "folks."],
        ] {
            assert!(reads_as_english(&words(greeting)), "{greeting:?}");
        }
        for mixed in [
            &["Er", "sagt", "hello."][..],
            &["Hello,", "er", "kommt."],
            &["Um", "acht", "hello."],
            &["Um", "„Hello", "World“."],
            &["Um", "“Hello", "World”."],
            &["“Um”", "Hello", "World."],
            &["“Hello,", "um,", "everyone!"],
            &["“Hello,", "um,", "everyone!»"],
            &["“Um", "„Hello", "World“.”"],
            &["Um", "»Hello", "World«."],
            &["Um", "\"", "Hello", "World", "\"."],
            &["Hello", "um", "acht."],
            &["Um", "uh"],
            &["Er", "hello."],
        ] {
            assert!(!reads_as_english(&words(mixed)), "{mixed:?}");
        }
    }

    #[test]
    fn english_detection_needs_common_words_and_plain_letters() {
        let english = words(&[
            "so",
            "I",
            "think",
            "we",
            "should",
            "start",
            "with",
            "the",
            "dashboard",
        ]);
        assert!(reads_as_english(&english));
        assert!(reads_as_english(&words(&[
            "We",
            "said",
            "“hello",
            "world”."
        ])));
        let german = words(&["Er", "kommt", "um", "acht", "und", "bleibt", "bis", "zehn"]);
        assert!(!reads_as_english(&german));
        let accented = words(&["the", "café"]);
        assert!(!reads_as_english(&accented));
        assert!(!reads_as_english(&[]));
    }
}
