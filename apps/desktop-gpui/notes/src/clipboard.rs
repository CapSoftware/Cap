use std::ops::Range;

use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::edit::normalize_newlines;
use crate::editor::{Change, Editor};
use crate::model::{Block, BlockKind, Document, Mark, Origin, Pos, Selection, Span};
use crate::unicode::{is_grapheme_boundary, next_grapheme, prev_grapheme};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Match {
    pub block: usize,
    pub range: Range<usize>,
}

fn single_url(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let scheme = ["https://", "http://", "mailto:"]
        .iter()
        .find(|scheme| lower.starts_with(*scheme))?;
    (trimmed.len() > scheme.len() && !trimmed.contains(char::is_whitespace)).then_some(trimmed)
}

fn slice_block(block: &Block, range: Range<usize>) -> Block {
    let mut copy = block.clone();
    copy.split_off_at(range.end);
    let (text, spans) = copy.split_off_at(range.start);
    copy.text = text;
    copy.spans = spans;
    copy.normalize();
    copy
}

fn fold(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len() + 1);
    for (index, c) in text.char_indices() {
        let start = folded.len();
        folded.extend(c.to_lowercase());
        map.extend(std::iter::repeat_n(index, folded.len() - start));
    }
    map.push(text.len());
    (folded, map)
}

impl Editor {
    pub fn selected_fragment(&self) -> Document {
        let (start, end) = self.ordered();
        if start == end {
            return Document::new();
        }
        let mut blocks = Vec::new();
        if start.block == end.block {
            let block = self.block(start.block);
            let whole = start.offset == 0 && end.offset == block.len();
            let mut piece = slice_block(block, start.offset..end.offset);
            if !whole && !piece.kind.is_code() {
                piece.kind = BlockKind::Paragraph;
                piece.indent = 0;
                piece.start = None;
            }
            blocks.push(piece);
        } else {
            for (index, range) in self.selected_ranges() {
                if index == end.block && range.is_empty() {
                    continue;
                }
                blocks.push(slice_block(self.block(index), range));
            }
        }
        let min_indent = blocks
            .iter()
            .filter(|block| block.kind.is_list())
            .map(|block| block.indent)
            .min()
            .unwrap_or(0);
        for block in &mut blocks {
            if block.kind.is_list() {
                block.indent -= min_indent;
            }
        }
        let mut doc = Document::from_blocks(blocks);
        doc.schema = self.doc.schema;
        doc.kind = self.doc.kind.clone();
        doc
    }

    pub fn selected_markdown(&self) -> String {
        let fragment = self.selected_fragment();
        match fragment.blocks.as_slice() {
            [only] if only.kind.is_code() && !self.selection_covers_block() => only.text.clone(),
            _ => fragment.to_markdown(),
        }
    }

    fn selection_covers_block(&self) -> bool {
        let (start, end) = self.ordered();
        start.block == end.block && start.offset == 0 && end.offset == self.block(end.block).len()
    }

    pub fn selected_plain_text(&self) -> String {
        let (start, end) = self.ordered();
        if start.block == end.block {
            let block = self.block(start.block);
            return block
                .text
                .get(start.offset..end.offset)
                .unwrap_or_default()
                .to_string();
        }
        self.selected_fragment().to_plain_text()
    }

    pub fn selected_html(&self) -> String {
        self.selected_fragment().to_html()
    }

    pub fn paste_markdown(&mut self, markdown: &str) -> Change {
        if let Some(url) = single_url(markdown)
            && !self.selection.is_collapsed()
        {
            return self.set_link(Some(url.to_string()));
        }
        let (start, end) = self.ordered();
        if self.block(start.block).kind.is_code() && start.block == end.block {
            return self.paste_plain(markdown);
        }
        let parsed = Document::from_markdown(markdown);
        let mut blocks = parsed.blocks;
        if blocks.len() == 1 && blocks[0].kind.is_paragraph_like() && blocks[0].text.is_empty() {
            return self.delete_selection();
        }
        for block in &mut blocks {
            block.id = self.fresh_id();
            block.origin = Origin::Author;
        }
        self.pending = None;
        self.begin();
        let at = self.remove_for_insert(start, end);
        let caret = self.insert_fragment(at, blocks, true);
        self.selection = Selection::caret(caret);
        self.commit(false, false)
    }

    pub fn paste_plain(&mut self, text: &str) -> Change {
        if let Some(url) = single_url(text)
            && !self.selection.is_collapsed()
        {
            return self.set_link(Some(url.to_string()));
        }
        let text = normalize_newlines(text);
        if text.is_empty() {
            return self.delete_selection();
        }
        let (start, end) = self.ordered();
        self.begin();
        let at = self.remove_for_insert(start, end);
        let pending = self.pending.take();
        let marks = pending.unwrap_or_else(|| self.block(at.block).insertion_marks(at.offset));
        let caret = self.insert_lines(at, &text, &marks);
        self.selection = Selection::caret(caret);
        self.commit(false, false)
    }

    pub fn find(&self, query: &str, case_sensitive: bool) -> Vec<Match> {
        if query.is_empty() {
            return Vec::new();
        }
        let folded_query = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        let mut matches = Vec::new();
        for (index, block) in self.doc.blocks.iter().enumerate() {
            let (haystack, map) = if case_sensitive {
                (block.text.clone(), Vec::new())
            } else {
                fold(&block.text)
            };
            let to_original = |folded: usize| -> Option<usize> {
                if case_sensitive {
                    return Some(folded);
                }
                let original = *map.get(folded)?;
                let starts_char = folded == 0 || map.get(folded - 1) != Some(&original);
                starts_char.then_some(original)
            };
            let mut from = 0;
            while let Some(found) = haystack
                .get(from..)
                .and_then(|rest| rest.find(&folded_query))
            {
                let start = from + found;
                let end = start + folded_query.len();
                from = end;
                let (Some(original_start), Some(original_end)) =
                    (to_original(start), to_original(end))
                else {
                    continue;
                };
                if original_end > original_start
                    && is_grapheme_boundary(&block.text, original_start)
                    && is_grapheme_boundary(&block.text, original_end)
                {
                    matches.push(Match {
                        block: index,
                        range: original_start..original_end,
                    });
                }
            }
        }
        matches
    }

    fn valid_match(&self, found: &Match) -> bool {
        self.doc.blocks.get(found.block).is_some_and(|block| {
            found.range.start < found.range.end
                && found.range.end <= block.len()
                && is_grapheme_boundary(&block.text, found.range.start)
                && is_grapheme_boundary(&block.text, found.range.end)
        })
    }

    fn replace_in_block(block: &mut Block, range: Range<usize>, replacement: &str) {
        let marks = block.marks_at(range.start);
        block.replace_text(range, replacement, &marks);
        block.origin = Origin::Author;
    }

    pub fn replace_match(&mut self, found: &Match, replacement: &str) -> Change {
        if !self.valid_match(found) || self.block(found.block).kind.is_rule() {
            return Change::default();
        }
        let mut block = self.block(found.block).clone();
        let replacement = normalize_newlines(replacement);
        Self::replace_in_block(&mut block, found.range.clone(), &replacement);
        let end = (found.range.start + replacement.len()).min(block.len());
        self.begin();
        self.replace_block(found.block, block);
        self.selection = Selection::new(
            Pos::new(found.block, found.range.start),
            Pos::new(found.block, end),
        );
        self.commit(false, false)
    }

    /// Rename a name everywhere it stands as a whole word: "Person 2"
    /// becomes "Kristen" in "Person 2's plan" but not in "Person 20". The
    /// blocks keep who wrote them and their marks, so a renamed summary is
    /// still Cap's summary. One undoable step; None when nothing matched.
    pub fn rename_token(&mut self, from: &str, to: &str) -> Change {
        let to = normalize_newlines(to);
        if from.is_empty() || from == to {
            return Change::default();
        }
        let hits: Vec<(usize, Vec<Range<usize>>)> = self
            .doc
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| !b.kind.is_rule())
            .map(|(i, b)| (i, b.speaker_ranges(from)))
            .filter(|(_, ranges)| !ranges.is_empty())
            .collect();
        if hits.is_empty() {
            return Change::default();
        }
        self.begin();
        for (index, ranges) in hits {
            let mut block = self.block(index).clone();
            for range in ranges.into_iter().rev() {
                if to.is_empty() {
                    block.delete_text(range);
                    continue;
                }
                let mut marks = block.marks_at(range.start);
                if touches_prose(&block.text, &range) {
                    marks.insert(Mark::Speaker { name: to.clone() });
                }
                block.replace_marked_text(range, &to, &marks);
            }
            self.replace_block(index, block);
        }
        self.selection = self.clamp_selection(self.selection);
        self.commit(false, false)
    }

    /// Puts back every block that differs from `before` at the same place,
    /// as one undoable step, so the edits made before it can still be
    /// undone. Nothing when the blocks were added or removed since.
    pub fn restore_blocks(&mut self, before: &Document) -> Change {
        if before.blocks.len() != self.doc.blocks.len() {
            return Change::default();
        }
        let changed: Vec<usize> = (0..before.blocks.len())
            .filter(|&index| self.doc.blocks[index] != before.blocks[index])
            .collect();
        if changed.is_empty() {
            return Change::default();
        }
        self.begin();
        for index in changed {
            self.replace_block(index, before.blocks[index].clone());
        }
        self.selection = self.clamp_selection(self.selection);
        self.commit(false, false)
    }

    pub fn replace_all(&mut self, query: &str, case_sensitive: bool, replacement: &str) -> Change {
        let found = self.find(query, case_sensitive);
        if found.is_empty() {
            return Change::default();
        }
        let replacement = normalize_newlines(replacement);
        self.begin();
        let mut index = found.len();
        while index > 0 {
            let block_index = found[index - 1].block;
            let mut block = self.block(block_index).clone();
            while index > 0 && found[index - 1].block == block_index {
                Self::replace_in_block(&mut block, found[index - 1].range.clone(), &replacement);
                index -= 1;
            }
            self.replace_block(block_index, block);
        }
        self.selection = self.clamp_selection(self.selection);
        self.commit(false, false)
    }
}

fn is_name_delimiter(c: char) -> bool {
    matches!(
        c.general_category(),
        GeneralCategory::OpenPunctuation
            | GeneralCategory::ClosePunctuation
            | GeneralCategory::InitialPunctuation
            | GeneralCategory::FinalPunctuation
    )
}

fn touches_prose(text: &str, range: &Range<usize>) -> bool {
    text[prev_grapheme(text, range.start)..range.start]
        .chars()
        .chain(text[range.end..next_grapheme(text, range.end)].chars())
        .any(|c| c.is_alphanumeric() || c == '_' || is_name_delimiter(c))
}

fn name_boundary(neighbor: &str, delimited: bool) -> bool {
    neighbor
        .chars()
        .all(|c| c != '_' && !c.is_numeric() && (delimited || !c.is_alphabetic()))
}

impl Block {
    pub fn speaker_ranges(&self, name: &str) -> Vec<Range<usize>> {
        if name.trim().is_empty() {
            return Vec::new();
        }
        matching_ranges(&self.text, name, &self.spans)
    }
}

pub fn token_ranges(text: &str, token: &str) -> Vec<Range<usize>> {
    matching_ranges(text, token, &[])
}

fn matching_ranges(text: &str, token: &str, spans: &[Span]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if token.is_empty() {
        return out;
    }
    let first = token[..next_grapheme(token, 0)]
        .chars()
        .any(is_name_delimiter);
    let last = token[prev_grapheme(token, token.len())..]
        .chars()
        .any(is_name_delimiter);
    let mut speakers = spans
        .iter()
        .filter(|span| matches!(span.mark, Mark::Speaker { .. }))
        .peekable();
    let mut from = 0;
    while let Some(found) = text[from..].find(token) {
        let start = from + found;
        let end = start + token.len();
        while speakers.next_if(|span| span.range.end <= start).is_some() {}
        let whole_name = match speakers.peek() {
            Some(span) if span.range.start < end => span.range == (start..end),
            _ => {
                name_boundary(&text[prev_grapheme(text, start)..start], first)
                    && name_boundary(&text[end..next_grapheme(text, end)], last)
            }
        };
        if whole_name && is_grapheme_boundary(text, start) && is_grapheme_boundary(text, end) {
            out.push(start..end);
            from = end;
        } else {
            from = start + token.chars().next().map_or(1, char::len_utf8);
        }
    }
    out
}

#[cfg(test)]
mod rename_tests {

    #[test]
    fn rename_token_renames_whole_names_keeps_origin_and_undoes_in_one_step() {
        let mut doc = crate::Document::from_markdown(
            "### Action items\n\n- Person 2: send the deck\n- Person 20 owns pricing\n- Ask **Person 2** about Person 2's plan\n",
        );
        for block in &mut doc.blocks {
            block.origin = crate::Origin::Generated;
        }
        let mut editor = crate::Editor::new(doc);
        let change = editor.rename_token("Person 2", "Kristen");
        assert!(change.changed());
        let md = editor.document().to_markdown();
        assert!(md.contains("Kristen: send the deck"), "{md}");
        assert!(md.contains("Person 20 owns pricing"), "{md}");
        assert!(md.contains("Ask **Kristen** about Kristen's plan"), "{md}");
        assert!(
            editor
                .document()
                .blocks
                .iter()
                .all(|b| b.origin == crate::Origin::Generated),
            "the summary is still Cap's"
        );
        editor.undo();
        assert!(
            editor
                .document()
                .to_markdown()
                .contains("Person 2: send the deck")
        );
        assert!(!editor.rename_token("Nobody", "X").changed());
    }

    #[test]
    fn restoring_blocks_keeps_the_edits_before_it_undoable() {
        let doc = crate::Document::from_markdown(
            "### Decisions\n\n- Person 2 proposed it\n- Kristen approved it\n",
        );
        let mut editor = crate::Editor::new(doc);
        assert!(editor.rename_token("approved", "signed off").changed());
        let typed = editor.document().clone();
        assert!(editor.rename_token("Person 2", "Kristen").changed());
        assert!(editor.restore_blocks(&typed).changed());
        assert_eq!(*editor.document(), typed, "both names as they were");
        editor.undo();
        assert!(
            editor
                .document()
                .to_markdown()
                .contains("Kristen proposed it"),
            "the restore is its own step"
        );
        editor.undo();
        editor.undo();
        assert!(
            editor
                .document()
                .to_markdown()
                .contains("Kristen approved it"),
            "the edit before it still undoes"
        );
        let same = editor.document().clone();
        assert!(!editor.restore_blocks(&same).changed());
    }

    #[test]
    fn speaker_renames_leave_combining_marks_with_their_names() {
        let mut editor = crate::Editor::new(crate::Document::from_markdown(
            "Jose\u{301} and Jose met Rene\u{301}Jose.",
        ));
        editor.rename_token("Jose", "Jo");
        assert_eq!(
            editor.document().blocks[0].text,
            "Jose\u{301} and Jo met Rene\u{301}Jose."
        );
        editor.undo();
        assert_eq!(
            editor.document().blocks[0].text,
            "Jose\u{301} and Jose met Rene\u{301}Jose."
        );
        assert!(crate::token_ranges("Jose\u{301}ph", "Jose\u{301}").is_empty());
        assert!(crate::token_ranges("👩‍💻", "👩").is_empty());
    }

    #[test]
    fn speaker_renames_check_the_entire_grapheme_on_both_sides() {
        let number = "\u{600}١";
        for text in [format!("{number}Jose"), format!("Jose{number}")] {
            assert!(crate::token_ranges(&text, "Jose").is_empty());
            assert!(crate::token_ranges(&text, number).is_empty());
        }
        let mut editor = crate::Editor::new(crate::Document::from_markdown(
            "\u{600}١Jose and Jose met Jose\u{600}١.",
        ));
        editor.rename_token("Jose", "Jo");
        assert_eq!(
            editor.document().blocks[0].text,
            "\u{600}١Jose and Jo met Jose\u{600}١."
        );
    }

    #[test]
    fn bracketed_speakers_can_touch_surrounding_prose() {
        for name in ["（Ana）", "「Ana」", "(Ana)", "“Ana”"] {
            let summary = format!("{name}が担当します。担当は{name}です。");
            let mut editor = crate::Editor::new(crate::Document::from_markdown(&summary));
            assert!(editor.rename_token(name, "花子").changed());
            assert_eq!(
                editor.document().blocks[0].text,
                "花子が担当します。担当は花子です。"
            );
            assert!(editor.rename_token("花子", "Jo").changed());
            assert_eq!(
                editor.document().blocks[0].text,
                "Joが担当します。担当はJoです。"
            );
            editor.undo();
            assert_eq!(
                editor.document().blocks[0].text,
                "花子が担当します。担当は花子です。"
            );
            editor.undo();
            assert_eq!(editor.document().blocks[0].text, summary);
        }
    }

    #[test]
    fn bracketed_speakers_survive_renames_in_korean_prose() {
        let mut editor = crate::Editor::new(crate::Document::from_markdown("담당자는(Ana)입니다."));
        assert!(editor.rename_token("(Ana)", "Jo").changed());
        let saved = editor.document().to_json();
        let mut reopened = crate::Editor::new(crate::Document::from_json(&saved).unwrap());
        assert_eq!(reopened.document().blocks[0].text, "담당자는Jo입니다.");
        assert!(reopened.rename_token("Jo", "이슬").changed());
        assert_eq!(reopened.document().blocks[0].text, "담당자는이슬입니다.");
    }

    #[test]
    fn a_script_change_inside_a_name_is_not_a_speaker_boundary() {
        let summary = "あや香が担当します。香 and (Ana)が話します。";
        let mut editor = crate::Editor::new(crate::Document::from_markdown(summary));
        assert!(crate::token_ranges("あや香が担当します。", "香").is_empty());
        assert!(editor.rename_token("(Ana)", "香").changed());
        assert!(editor.rename_token("香", "Jo").changed());
        assert_eq!(
            editor.document().blocks[0].text,
            "あや香が担当します。Jo and Joが話します。"
        );
    }

    #[test]
    fn speaker_boundaries_follow_only_the_renamed_text() {
        let mut editor =
            crate::Editor::new(crate::Document::from_markdown("（Ana）（Ana）が話す。"));
        assert!(editor.rename_token("（Ana）", "Jo").changed());
        let doc = editor.document();
        assert_eq!(doc.blocks[0].speaker_ranges("Jo"), vec![0..2, 2..4]);
        assert_eq!(doc.to_markdown().trim(), "JoJoが話す。");
        assert_eq!(doc.to_html().trim(), "<p>JoJoが話す。</p>");

        editor.set_selection(crate::Selection::caret(crate::Pos::new(0, 1)));
        editor.insert_text("a");
        assert!(editor.rename_token("Jo", "Lee").changed());
        assert_eq!(editor.document().blocks[0].text, "JaoLeeが話す。");
        assert!(!editor.rename_token("Jao", "Jane").changed());
    }

    #[test]
    fn extending_a_renamed_speaker_by_hand_removes_the_boundary() {
        let mut editor = crate::Editor::new(crate::Document::from_markdown("(Ana)が話す。"));
        assert!(editor.rename_token("(Ana)", "Jo").changed());
        editor.set_selection(crate::Selection::caret(crate::Pos::new(0, 2)));
        editor.insert_text("anne");
        assert!(!editor.rename_token("Jo", "Lee").changed());
        assert_eq!(editor.document().blocks[0].text, "Joanneが話す。");
    }

    #[test]
    fn adjacent_speakers_do_not_form_one_longer_name() {
        let mut editor =
            crate::Editor::new(crate::Document::from_markdown("（Ana）（Ana） attended."));
        assert!(editor.rename_token("（Ana）", "Jo").changed());
        assert!(
            editor.document().blocks[0]
                .speaker_ranges("JoJo")
                .is_empty()
        );
        assert!(!editor.rename_token("JoJo", "Other").changed());
        assert!(editor.rename_token("Jo", "Lee").changed());
        assert_eq!(editor.document().blocks[0].text, "LeeLee attended.");
        assert_eq!(
            editor.document().blocks[0].speaker_ranges("Lee"),
            vec![0..3, 3..6]
        );
    }

    #[test]
    fn neighboring_speaker_names_remain_independently_editable() {
        let mut editor = crate::Editor::new(crate::Document::from_markdown("(Ana)(Bo) attended."));
        assert!(editor.rename_token("(Ana)", "Jo Lee").changed());
        assert!(editor.rename_token("(Bo)", "Person 2").changed());
        assert!(!editor.rename_token("Jo", "Other").changed());
        assert!(editor.rename_token("Jo Lee", "Person 1").changed());
        assert!(editor.rename_token("Person 2", "Pat").changed());
        assert!(editor.rename_token("Pat", "Bo").changed());
        assert_eq!(editor.document().blocks[0].text, "Person 1Bo attended.");
    }

    #[test]
    fn replacing_a_separator_checks_the_final_speaker_boundary() {
        for edit in 0..5 {
            let mut editor =
                crate::Editor::new(crate::Document::from_markdown("Lee (Ana)が話す。"));
            assert!(editor.rename_token("(Ana)", "Jo").changed());
            editor.set_selection(crate::Selection::new(
                crate::Pos::new(0, 3),
                crate::Pos::new(0, 4),
            ));
            let change = match edit {
                0 => editor.replace_all(" ", true, ", "),
                1 => editor.replace_match(&editor.find(" ", true)[0], ", "),
                2 => editor.insert_text(", "),
                3 => editor.paste_plain(", "),
                _ => editor.paste_markdown("**x**,"),
            };
            assert!(change.changed());
            assert!(editor.rename_token("Jo", "Pat").changed(), "edit {edit}");
            assert!(editor.document().blocks[0].text.ends_with("Patが話す。"));
        }
    }

    #[test]
    fn replacing_a_space_keeps_the_insertion_point_between_joinable_emoji() {
        let prefix = "👩\u{200d}";
        for action in ["paste", "type", "markdown", "multiline"] {
            let mut editor =
                crate::Editor::new(crate::Document::from_markdown(&format!("{prefix} (Ana))")));
            assert!(editor.rename_token("(Ana)", "💻").changed());
            editor.set_selection(crate::Selection::new(
                crate::Pos::new(0, prefix.len()),
                crate::Pos::new(0, prefix.len() + 1),
            ));
            let (change, separator) = match action {
                "paste" => (editor.paste_plain(", "), ", "),
                "type" => (editor.insert_text(", "), ", "),
                "markdown" => (editor.paste_markdown("**,**"), ","),
                _ => (editor.paste_plain(",\n"), ",\n"),
            };
            assert!(change.changed());
            assert_eq!(
                editor.document().to_plain_text(),
                format!("{prefix}{separator}💻)"),
                "{action}"
            );
            assert!(editor.rename_token("💻", "Jo").changed());
            assert_eq!(
                editor.document().to_plain_text(),
                format!("{prefix}{separator}Jo)")
            );
            editor.undo();
            editor.undo();
            assert_eq!(editor.document().to_plain_text(), format!("{prefix} 💻)"));
            editor.delete_selection();
            assert!(editor.rename_token("👩‍💻", "Sam").changed());
            assert_eq!(editor.document().to_plain_text(), "Sam)");
        }
    }

    #[test]
    fn deleting_a_separator_keeps_both_marked_speakers() {
        let mut editor = crate::Editor::new(crate::Document::from_markdown("話者は(Ana) (Bo)です"));
        assert!(editor.rename_token("(Ana)", "Jo").changed());
        assert!(editor.rename_token("(Bo)", "Lee").changed());
        let at = "話者はJo".len();
        editor.delete_range(crate::Pos::new(0, at), crate::Pos::new(0, at + 1));
        assert!(!editor.rename_token("JoLee", "Other").changed());
        assert!(editor.rename_token("Jo", "Pat").changed());
        assert!(editor.rename_token("Lee", "Sam").changed());
        assert_eq!(editor.document().blocks[0].text, "話者はPatSamです");
    }

    #[test]
    fn pasting_or_deleting_into_a_word_clears_the_speaker_boundary() {
        for paste in [true, false] {
            let mut editor = crate::Editor::new(crate::Document::from_markdown("(Ana)が anne"));
            assert!(editor.rename_token("(Ana)", "Jo").changed());
            let at = crate::Pos::new(0, 2);
            if paste {
                editor.set_selection(crate::Selection::caret(at));
                editor.paste_markdown("**anne**");
            } else {
                editor.delete_range(at, crate::Pos::new(0, "Joが ".len()));
            }
            assert!(editor.document().blocks[0].text.starts_with("Joanne"));
            assert!(!editor.rename_token("Jo", "Lee").changed());
            editor.undo();
            assert!(editor.rename_token("Jo", "Lee").changed());
            assert_eq!(editor.document().blocks[0].text, "Leeが anne");
        }
    }

    #[test]
    fn accented_prefixes_clear_speaker_boundaries_on_insert_and_paste() {
        for paste in [true, false] {
            let mut editor = crate::Editor::new(crate::Document::from_markdown("(Ana)가"));
            assert!(editor.rename_token("(Ana)", "Jo").changed());
            editor.set_selection(crate::Selection::caret(crate::Pos::new(0, 0)));
            if paste {
                editor.paste_markdown("e\u{301}");
            } else {
                editor.insert_text("e\u{301}");
            }
            assert_eq!(editor.document().blocks[0].text, "e\u{301}Jo가");
            assert!(!editor.rename_token("Jo", "Lee").changed());
        }
    }

    #[test]
    fn bracketed_speakers_do_not_match_longer_labels() {
        let summary = "(Ana)2 approved it, ３(Ana) and (Ana)_ agreed with (Ana).";
        let mut editor = crate::Editor::new(crate::Document::from_markdown(summary));
        assert!(editor.rename_token("(Ana)", "Jo").changed());
        assert_eq!(
            editor.document().blocks[0].text,
            "(Ana)2 approved it, ３(Ana) and (Ana)_ agreed with Jo."
        );
        assert!(crate::token_ranges("花子郎", "花子").is_empty());
        assert!(crate::token_ranges("はなこ", "はな").is_empty());
        assert!(crate::token_ranges("花子タロウ", "花子").is_empty());
        assert!(crate::token_ranges("チーム@Ana.com", "@Ana").is_empty());
        assert!(crate::token_ranges("あい@Ana.com", "@Ana").is_empty());
    }

    #[test]
    fn speaker_renames_leave_punctuated_labels_inside_words_alone() {
        let original = "Email team@Ana.com about C++17. Ask @Ana and C++.";
        let mut editor = crate::Editor::new(crate::Document::from_markdown(original));
        editor.rename_token("@Ana", "Ana");
        editor.rename_token("C++", "Chris");
        assert_eq!(
            editor.document().blocks[0].text,
            "Email team@Ana.com about C++17. Ask Ana and Chris."
        );
        editor.undo();
        editor.undo();
        assert_eq!(editor.document().blocks[0].text, original);
    }

    #[test]
    fn token_ranges_respect_word_edges() {
        assert_eq!(crate::token_ranges("You and Youssef", "You"), vec![0..3]);
        assert_eq!(
            crate::token_ranges("ask Ana, then Ana.", "Ana"),
            vec![4..7, 14..17]
        );
        assert!(crate::token_ranges("Banana", "Ana").is_empty());
        assert_eq!(crate::token_ranges("(Person 1)", "Person 1"), vec![1..9]);
    }
}
