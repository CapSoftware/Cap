use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use cap_notes::{
    Block, BlockId, Document, Editor, Pos, Selection, clamp_to_grapheme, is_grapheme_boundary,
    next_grapheme, next_word, prev_grapheme, prev_word, word_range_at,
};

use crate::support::{caret, check, texts, type_text};

const FAMILY: &str = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
const FLAG: &str = "\u{1F1EF}\u{1F1F5}";
const ACCENT: &str = "e\u{301}";

#[test]
fn grapheme_steps_over_clusters() {
    let text = format!("a{FAMILY}{FLAG}{ACCENT}中");
    let mut offsets = vec![0];
    while *offsets.last().unwrap() < text.len() {
        let next = next_grapheme(&text, *offsets.last().unwrap());
        offsets.push(next);
    }
    assert_eq!(
        offsets,
        vec![
            0,
            1,
            1 + FAMILY.len(),
            1 + FAMILY.len() + 8,
            1 + FAMILY.len() + 11,
            text.len()
        ]
    );
    let mut back = vec![text.len()];
    while *back.last().unwrap() > 0 {
        let prev = prev_grapheme(&text, *back.last().unwrap());
        back.push(prev);
    }
    back.reverse();
    assert_eq!(back, offsets);
    assert_eq!(next_grapheme(&text, text.len()), text.len());
    assert_eq!(prev_grapheme(&text, 0), 0);
}

#[test]
fn clamping_handles_every_byte_offset() {
    let text = format!("x{FAMILY}y{ACCENT}{FLAG}");
    for offset in 0..text.len() + 5 {
        let clamped = clamp_to_grapheme(&text, offset);
        assert!(is_grapheme_boundary(&text, clamped), "{offset}");
        assert!(clamped <= offset.min(text.len()));
        let next = next_grapheme(&text, offset);
        let prev = prev_grapheme(&text, offset);
        assert!(is_grapheme_boundary(&text, next) && is_grapheme_boundary(&text, prev));
    }
    assert!(!is_grapheme_boundary(&text, 2));
    assert!(!is_grapheme_boundary(&text, 999));
}

#[test]
fn words_in_latin_cjk_and_rtl() {
    let text = "hello, wörld  中文 שלום";
    assert_eq!(next_word(text, 0), 5);
    assert_eq!(next_word(text, 5), 13);
    assert_eq!(prev_word(text, 13), 7);
    assert_eq!(prev_word(text, 7), 0);
    assert_eq!(word_range_at(text, 8), 7..13);
    let hebrew = text.find('ש').unwrap();
    assert_eq!(next_word(text, hebrew), text.len());
    assert_eq!(prev_word(text, text.len()), hebrew);
    assert_eq!(word_range_at("", 3), 0..0);
}

#[test]
fn editing_around_emoji_and_combining_marks() {
    let mut editor = Editor::default();
    type_text(&mut editor, &format!("{FAMILY}{ACCENT}"));
    assert_eq!(texts(&editor), vec![format!("{FAMILY}{ACCENT}")]);
    editor.move_left(false);
    assert_eq!(caret(&editor), (0, FAMILY.len()));
    editor.move_left(false);
    assert_eq!(caret(&editor), (0, 0));
    editor.delete_forward();
    assert_eq!(texts(&editor), vec![ACCENT.to_string()]);
    editor.move_right(true);
    assert_eq!(editor.selected_plain_text(), ACCENT);
    type_text(&mut editor, FLAG);
    assert_eq!(texts(&editor), vec![FLAG.to_string()]);
    check(&editor).unwrap();
}

#[test]
fn offsets_inside_clusters_are_clamped_by_every_entry_point() {
    let text = format!("{FAMILY}x");
    let mut editor = Editor::new(Document::from_blocks(vec![Block::paragraph(
        BlockId(1),
        text.clone(),
    )]));
    editor.set_selection(Selection::new(Pos::new(0, 3), Pos::new(0, 6)));
    check(&editor).unwrap();
    assert_eq!(editor.selection().anchor.offset, 0);
    editor.delete_range(Pos::new(0, 5), Pos::new(0, 9));
    check(&editor).unwrap();
    assert_eq!(texts(&editor), vec![text.clone()]);
    editor.select_word_at(Pos::new(0, 13));
    check(&editor).unwrap();
    editor.select_block_at(Pos::new(4, 4));
    assert_eq!(editor.selected_plain_text(), text);
    assert!(editor.link_at(Pos::new(0, 1)).is_none());
}

#[test]
fn rtl_and_cjk_round_trip_through_markdown_and_edits() {
    let mut editor = Editor::default();
    type_text(&mut editor, "## עברית **מודגש** 中文 *斜体*");
    assert_eq!(
        editor.document().to_markdown(),
        "## עברית **מודגש** 中文 *斜体*\n"
    );
    editor.move_word_left(false);
    editor.move_word_left(true);
    check(&editor).unwrap();
}

fn check_all_offsets(text: &str) {
    // Compute the original full-paragraph boundaries once, independently
    // of the window. All three operations use the clamped byte offset.
    let ranges: Vec<_> = text
        .split_word_bound_indices()
        .map(|(start, segment)| start..start + segment.len())
        .collect();
    let wordlike = |range: &Range<usize>| text[range.clone()].chars().any(char::is_alphanumeric);
    for byte in 0..=text.len() + 1 {
        let at = clamp_to_grapheme(text, byte);
        let prev = ranges
            .iter()
            .take_while(|r| r.start < at)
            .filter(|r| wordlike(r))
            .last()
            .map_or(0, |r| r.start);
        let next = ranges
            .iter()
            .filter(|r| wordlike(r))
            .find(|r| r.end > at)
            .map_or(text.len(), |r| r.end);
        let i = ranges.partition_point(|r| r.end <= at);
        let selected = match ranges.get(i) {
            Some(r) if r.start == at && !wordlike(r) && i > 0 && wordlike(&ranges[i - 1]) => {
                ranges[i - 1].clone()
            }
            Some(r) => r.clone(),
            None => ranges.last().cloned().unwrap_or(at..at),
        };
        assert_eq!(
            (
                prev_word(text, byte),
                next_word(text, byte),
                word_range_at(text, byte)
            ),
            (prev, next, selected),
            "byte {byte} in {text:?}"
        );
    }
}

#[test]
fn word_navigation_matches_full_scan() {
    for text in [
        "",
        "   ",
        "  first   second   ",
        "let foo_bar = 1,234.56; don't it's O'Connor",
        "see https://example.com/a_b?q=42 now",
        "start 中文 日本語 العربية אב\"ג א' end",
        "a e\u{301}  \u{301}b \u{200d}c \u{200e}d\u{200b}e\u{a0}f\u{2003}g",
        "a 👨‍👩‍👧‍👦 b 🇺🇸🇺🇸🇺🇸 🇺🇸🇺🇸🇺 c",
        "a\r\nb\nc\rd\u{85}e\u{2028}f\u{2029}g",
    ] {
        check_all_offsets(text);
    }
    for len in [10, 100, 500] {
        check_all_offsets(&"word ".repeat(len / 5));
    }
    check_all_offsets(&format!("first {} last", "x".repeat(1024)));
}

#[test]
fn word_navigation_around_restart_boundaries() {
    let neighbors = [
        " ", "\r\n", "\u{301}", "\u{200d}", "\u{200e}", "🇺", "🇺🇸", "'", ".", "א", "a", "1",
    ];
    for left in neighbors {
        for right in neighbors {
            for middle in [" a", " 1", " \u{301}", "\u{a0}"] {
                check_all_offsets(&format!("x{left}{middle}{right}z"));
            }
        }
    }
    for len in 125..=130 {
        check_all_offsets(&format!("🇺🇸 a{}!", ".".repeat(len)));
    }
}

#[test]
fn randomized_word_navigation_matches_full_scan() {
    let tokens = [
        " a", " 9", " ", "Z", "0", "'", ".", ",", "_", "\r", "\n", "\u{85}", "\u{301}", "\u{200d}",
        "\u{200e}", "🇺", "👩", "🏽", "א", "ش", "中", "カ", "\u{2029}", "\u{2003}",
    ];
    let mut seed = 0x1234_5678_u32;
    for _ in 0..1024 {
        let mut text = String::new();
        for _ in 0..48 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            text.push_str(tokens[(seed >> 16) as usize % tokens.len()]);
        }
        check_all_offsets(&text);
    }
}
