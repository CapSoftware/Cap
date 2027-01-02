use std::ops::Range;

pub(crate) use cap_notes::{next_grapheme, prev_grapheme};

pub(crate) fn word_start(text: &str, offset: usize) -> usize {
    cap_notes::prev_word(text, offset.min(text.len()))
}

pub(crate) fn word_end(text: &str, offset: usize) -> usize {
    cap_notes::next_word(text, offset.min(text.len()))
}

fn utf16_position(text: &str, offset: usize) -> (usize, usize) {
    let mut utf8 = 0;
    let mut utf16 = 0;
    for ch in text.chars() {
        if utf16 >= offset {
            break;
        }
        utf16 += ch.len_utf16();
        utf8 += ch.len_utf8();
    }
    (utf8, utf16)
}

pub(crate) fn offset_from_utf16(text: &str, offset: usize) -> usize {
    utf16_position(text, offset).0
}

pub(crate) fn text_for_utf16_range(
    text: &str,
    range: Range<usize>,
    adjusted: &mut Option<Range<usize>>,
) -> String {
    let (start, start_utf16) = utf16_position(text, range.start);
    let rest = &text[start..];
    let (len, len_utf16) = utf16_position(rest, range.end.saturating_sub(start_utf16));
    *adjusted = Some(start_utf16..start_utf16 + len_utf16);
    rest[..len].to_owned()
}

pub(crate) fn offset_to_utf16(text: &str, offset: usize) -> usize {
    let mut utf16 = 0;
    let mut utf8 = 0;
    for ch in text.chars() {
        if utf8 >= offset {
            break;
        }
        utf8 += ch.len_utf8();
        utf16 += ch.len_utf16();
    }
    utf16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_ranges_round_up_surrogate_pairs_and_clamp_to_the_text() {
        let text = "é🚀東京";
        for (start, end, expected, actual) in [
            (0, 2, "é🚀", 0..3),
            (2, 4, "東", 3..4),
            (2, 2, "", 3..3),
            (4, 1, "", 4..4),
            (3, usize::MAX, "東京", 3..5),
            (8, 9, "", 5..5),
        ] {
            let mut adjusted = None;
            assert_eq!(
                text_for_utf16_range(text, start..end, &mut adjusted),
                expected
            );
            assert_eq!(adjusted, Some(actual));
        }
    }

    #[test]
    fn utf16_offsets_round_trip_through_astral_characters() {
        let text = "a😀b";
        assert_eq!(offset_to_utf16(text, 5), 3);
        assert_eq!(offset_from_utf16(text, 3), 5);
        assert_eq!(offset_from_utf16(text, 4), 6);
        assert_eq!(offset_to_utf16(text, 6), 4);
    }
}
