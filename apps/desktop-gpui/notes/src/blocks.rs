use crate::editor::{Change, Editor};
use crate::model::{Block, BlockKind, MAX_INDENT, Pos, Selection, max_indent_after};

impl Editor {
    pub fn set_kind(&mut self, kind: BlockKind) -> Change {
        if kind.is_rule() {
            return self.insert_rule();
        }
        let range = self.block_range();
        let selection = self.clamp_selection(self.selection);
        let originals: Vec<Block> = self.doc.blocks[range.clone()].to_vec();
        if let BlockKind::Code { language } = &kind {
            if originals.iter().all(|block| block.kind.is_code()) {
                let updated: Vec<Block> = originals
                    .iter()
                    .map(|block| {
                        let mut block = block.clone();
                        block.kind = BlockKind::Code {
                            language: language.clone(),
                        };
                        block
                    })
                    .collect();
                return self.replace_range_keeping_selection(range, updated, selection);
            }
            let textual: Vec<(usize, &Block)> = originals
                .iter()
                .enumerate()
                .filter(|(_, block)| !block.kind.is_rule())
                .collect();
            let Some((_, first)) = textual.first() else {
                return Change::default();
            };
            let mut code = (*first).clone();
            code.kind = kind.clone();
            code.indent = 0;
            code.start = None;
            code.spans.clear();
            code.text.clear();
            let mut starts = vec![None; originals.len()];
            for (position, (index, block)) in textual.iter().enumerate() {
                if position > 0 {
                    code.text.push('\n');
                }
                starts[*index] = Some(code.text.len());
                code.text.push_str(&block.text);
            }
            let map = |pos: Pos| {
                let local = pos.block - range.start;
                let offset = starts
                    .get(local)
                    .copied()
                    .flatten()
                    .map_or(0, |s| s + pos.offset);
                Pos::new(range.start, offset)
            };
            let new_selection = Selection::new(map(selection.anchor), map(selection.head));
            let kept: Vec<Block> = originals
                .iter()
                .filter(|block| block.kind.is_rule())
                .cloned()
                .collect();
            let mut blocks = vec![code];
            blocks.extend(kept);
            self.begin();
            self.splice(range, blocks);
            self.selection = new_selection;
            return self.commit(false, false);
        }
        let mut blocks: Vec<Block> = Vec::with_capacity(originals.len());
        let mut index_map: Vec<(usize, Vec<usize>)> = Vec::with_capacity(originals.len());
        for block in &originals {
            let first_index = blocks.len();
            if block.kind.is_rule() {
                blocks.push(block.clone());
                index_map.push((first_index, vec![0]));
                continue;
            }
            let pieces = if block.kind.is_code() {
                self.code_to_paragraphs(block)
            } else {
                vec![block.clone()]
            };
            let mut line_starts = Vec::with_capacity(pieces.len());
            let mut offset = 0;
            for mut piece in pieces {
                line_starts.push(offset);
                offset += piece.text.len() + 1;
                let was_list = piece.kind.is_list();
                piece.kind = kind.clone();
                piece.start = None;
                if !kind.is_list() || !was_list {
                    piece.indent = 0;
                }
                piece.normalize();
                blocks.push(piece);
            }
            index_map.push((first_index, line_starts));
        }
        let map = |pos: Pos| {
            let local = pos.block - range.start;
            let Some((first, starts)) = index_map.get(local) else {
                return pos;
            };
            let line = starts
                .iter()
                .rposition(|start| *start <= pos.offset)
                .unwrap_or(0);
            let start = starts.get(line).copied().unwrap_or(0);
            Pos::new(range.start + first + line, pos.offset - start)
        };
        let new_selection = Selection::new(map(selection.anchor), map(selection.head));
        if blocks == originals {
            return self.commit_noop();
        }
        self.begin();
        self.splice(range, blocks);
        self.selection = new_selection;
        self.commit(false, false)
    }

    fn replace_range_keeping_selection(
        &mut self,
        range: std::ops::Range<usize>,
        blocks: Vec<Block>,
        selection: Selection,
    ) -> Change {
        if blocks.as_slice() == &self.doc.blocks[range.clone()] {
            return self.commit_noop();
        }
        self.begin();
        self.splice(range, blocks);
        self.selection = selection;
        self.commit(false, false)
    }

    pub fn toggle_kind(&mut self, kind: BlockKind) -> Change {
        let range = self.block_range();
        let all = self.doc.blocks[range]
            .iter()
            .filter(|block| !block.kind.is_rule())
            .all(|block| block.kind.same_type(&kind));
        if all && !kind.is_paragraph_like() {
            self.set_kind(BlockKind::Paragraph)
        } else {
            self.set_kind(kind)
        }
    }

    pub fn toggle_task_checked(&mut self, index: usize) -> Change {
        let Some(block) = self.doc.blocks.get(index) else {
            return Change::default();
        };
        let BlockKind::Task { checked } = block.kind else {
            return Change::default();
        };
        let mut block = block.clone();
        block.kind = BlockKind::Task { checked: !checked };
        let selection = self.selection;
        self.replace_range_keeping_selection(index..index + 1, vec![block], selection)
    }

    pub fn indent(&mut self) -> Change {
        self.shift_indent(true)
    }

    pub fn outdent(&mut self) -> Change {
        self.shift_indent(false)
    }

    fn shift_indent(&mut self, deeper: bool) -> Change {
        let range = self.block_range();
        let has_list = self.doc.blocks[range.clone()]
            .iter()
            .any(|block| block.kind.is_list());
        if !has_list {
            return self.shift_text_indent(deeper);
        }
        let selected: Vec<usize> = range
            .clone()
            .filter(|index| self.doc.blocks[*index].kind.is_list())
            .collect();
        let Some(&first) = selected.first() else {
            return Change::default();
        };
        let min_indent = selected
            .iter()
            .map(|index| self.doc.blocks[*index].indent)
            .min()
            .unwrap_or(0);
        let mut end = range.end;
        while end < self.doc.blocks.len()
            && self.doc.blocks[end].kind.is_list()
            && self.doc.blocks[end].indent > min_indent
        {
            end += 1;
        }
        let first_block = &self.doc.blocks[first];
        if deeper {
            let limit = max_indent_after(first.checked_sub(1).map(|i| &self.doc.blocks[i]));
            if first_block.indent >= limit || first_block.indent >= MAX_INDENT {
                return self.commit_noop();
            }
        } else if selected
            .iter()
            .all(|index| self.doc.blocks[*index].indent == 0)
        {
            return self.commit_noop();
        }
        let blocks: Vec<Block> = (range.start..end)
            .map(|index| {
                let mut block = self.doc.blocks[index].clone();
                if block.kind.is_list() {
                    block.indent = if deeper {
                        block.indent.saturating_add(1).min(MAX_INDENT)
                    } else {
                        block.indent.saturating_sub(1)
                    };
                }
                block
            })
            .collect();
        let selection = self.clamp_selection(self.selection);
        self.replace_range_keeping_selection(range.start..end, blocks, selection)
    }

    fn shift_text_indent(&mut self, deeper: bool) -> Change {
        let (start, end) = self.ordered();
        if start.block != end.block {
            return self.commit_noop();
        }
        let block = self.block(start.block).clone();
        if block.kind.is_rule() {
            return self.commit_noop();
        }
        if block.kind.is_code() && block.text[start.offset..end.offset].contains('\n') {
            return self.shift_code_lines(start, end, deeper);
        }
        if deeper {
            self.begin();
            let at = self.delete_between(start, end);
            let marks = self.block(at.block).insertion_marks(at.offset);
            let caret = self.insert_inline(at, "\t", &marks);
            self.selection = Selection::caret(caret);
            return self.commit(false, false);
        }
        let caret = self.clamp_pos(self.selection.head);
        let target = if block.text[..caret.offset].ends_with('\t') {
            Some(caret.offset - 1)
        } else if block.kind.is_code() {
            let line_start = block.text[..caret.offset].rfind('\n').map_or(0, |i| i + 1);
            block.text[line_start..]
                .starts_with('\t')
                .then_some(line_start)
        } else {
            block.text.starts_with('\t').then_some(0)
        };
        let Some(offset) = target else {
            return self.commit_noop();
        };
        let mut updated = block;
        updated.delete_text(offset..offset + 1);
        let shift = |pos: Pos| {
            if pos.block == caret.block && pos.offset > offset {
                Pos::new(pos.block, pos.offset - 1)
            } else {
                pos
            }
        };
        let selection = Selection::new(shift(self.selection.anchor), shift(self.selection.head));
        self.replace_range_keeping_selection(caret.block..caret.block + 1, vec![updated], selection)
    }

    fn shift_code_lines(&mut self, start: Pos, end: Pos, deeper: bool) -> Change {
        let block = self.block(start.block);
        let first_line = block.text[..start.offset].rfind('\n').map_or(0, |i| i + 1);
        let mut line_starts: Vec<usize> = vec![first_line];
        for (i, b) in block.text.as_bytes()[first_line..end.offset]
            .iter()
            .enumerate()
        {
            if *b == b'\n' {
                line_starts.push(first_line + i + 1);
            }
        }

        let src = block.text.as_str();
        let anchor_offset = self.selection.anchor.offset;
        let head_offset = self.selection.head.offset;
        let mut new_anchor = anchor_offset as isize;
        let mut new_head = head_offset as isize;

        let new_text = if deeper {
            let mut out = String::with_capacity(src.len() + line_starts.len());
            let mut cursor = 0;
            for &line in &line_starts {
                out.push_str(&src[cursor..line]);
                out.push('\t');
                cursor = line;
                if line <= anchor_offset {
                    new_anchor += 1;
                }
                if line <= head_offset {
                    new_head += 1;
                }
            }
            out.push_str(&src[cursor..]);
            out
        } else {
            let indent_remove = |line: usize| -> usize {
                let rest = &src.as_bytes()[line..];
                if rest.first() == Some(&b'\t') {
                    1
                } else {
                    rest.iter().take(4).take_while(|b| **b == b' ').count()
                }
            };
            let total_removed: usize = line_starts.iter().map(|&line| indent_remove(line)).sum();
            if total_removed == 0 {
                return self.commit_noop();
            }
            let mut out = String::with_capacity(src.len() - total_removed);
            let mut cursor = 0;
            for &line in &line_starts {
                out.push_str(&src[cursor..line]);
                let remove = indent_remove(line);
                cursor = line + remove;
                if remove > 0 {
                    if anchor_offset >= line + remove {
                        new_anchor -= remove as isize;
                    } else if anchor_offset > line {
                        new_anchor -= (anchor_offset - line) as isize;
                    }
                    if head_offset >= line + remove {
                        new_head -= remove as isize;
                    } else if head_offset > line {
                        new_head -= (head_offset - line) as isize;
                    }
                }
            }
            out.push_str(&src[cursor..]);
            out
        };

        let selection = Selection::new(
            Pos::new(self.selection.anchor.block, new_anchor.max(0) as usize),
            Pos::new(self.selection.head.block, new_head.max(0) as usize),
        );
        let updated = Block {
            id: block.id,
            kind: block.kind.clone(),
            indent: block.indent,
            text: new_text,
            spans: block.spans.clone(),
            origin: block.origin,
            start: block.start,
            attrs: block.attrs.clone(),
        };
        self.replace_range_keeping_selection(start.block..start.block + 1, vec![updated], selection)
    }

    pub fn insert_rule(&mut self) -> Change {
        self.begin();
        let (start, end) = self.ordered();
        let at = self.delete_between(start, end);
        let block = self.block(at.block).clone();
        let mut rule = self.new_block(BlockKind::Rule, 0);
        if block.text.is_empty() && !block.kind.is_code() && !block.kind.is_rule() {
            rule.id = block.id;
            rule.attrs = block.attrs.clone();
            let paragraph = self.empty_paragraph();
            self.splice(at.block..at.block + 1, vec![rule, paragraph]);
            self.selection = Selection::caret(Pos::new(at.block + 1, 0));
        } else if at.offset == 0 && !block.kind.is_rule() {
            self.splice(at.block..at.block, vec![rule]);
            self.selection = Selection::caret(Pos::new(at.block + 1, 0));
        } else if at.offset >= block.len() {
            let paragraph = self.empty_paragraph();
            self.splice(at.block + 1..at.block + 1, vec![rule, paragraph]);
            self.selection = Selection::caret(Pos::new(at.block + 2, 0));
        } else {
            let mut first = block;
            let (tail, spans) = first.split_off_at(at.offset);
            let mut second = self.new_block(first.kind.clone(), first.indent);
            if second.kind.is_code() {
                second.text = tail;
            } else {
                second.append(&tail, &spans);
            }
            self.splice(at.block..at.block + 1, vec![first, rule, second]);
            self.selection = Selection::caret(Pos::new(at.block + 2, 0));
        }
        self.commit(false, false)
    }

    pub fn move_block_up(&mut self) -> Change {
        let range = self.block_range();
        if range.start == 0 {
            return self.commit_noop();
        }
        let mut blocks: Vec<Block> = self.doc.blocks[range.clone()].to_vec();
        blocks.push(self.doc.blocks[range.start - 1].clone());
        let selection = self.clamp_selection(self.selection);
        let shift = |pos: Pos| Pos::new(pos.block - 1, pos.offset);
        self.begin();
        self.splice(range.start - 1..range.end, blocks);
        self.selection = Selection::new(shift(selection.anchor), shift(selection.head));
        self.commit(false, false)
    }

    pub fn move_block_down(&mut self) -> Change {
        let range = self.block_range();
        if range.end >= self.doc.blocks.len() {
            return self.commit_noop();
        }
        let mut blocks = vec![self.doc.blocks[range.end].clone()];
        blocks.extend(self.doc.blocks[range.clone()].iter().cloned());
        let selection = self.clamp_selection(self.selection);
        let shift = |pos: Pos| Pos::new(pos.block + 1, pos.offset);
        self.begin();
        self.splice(range.start..range.end + 1, blocks);
        self.selection = Selection::new(shift(selection.anchor), shift(selection.head));
        self.commit(false, false)
    }
}

#[cfg(test)]
mod code_indent_tests {
    use crate::{Block, BlockId, BlockKind, Document, Editor, Pos, Selection};

    fn code_editor(text: &str) -> Editor {
        Editor::new(Document::from_blocks(vec![Block::new(
            BlockId(1),
            BlockKind::Code {
                language: "rust".to_string(),
            },
            text,
        )]))
    }

    #[test]
    fn multiline_code_indent_and_outdent_preserve_selection_and_mixed_whitespace() {
        let mut ed = code_editor("alpha\n    beta\n  gamma\n\tdelta\nepsilon");
        // Reversed selection spanning lines 2..=4 (starting mid-indent on line 2).
        ed.set_selection(Selection::new(Pos::new(0, 25), Pos::new(0, 8)));

        let change = ed.indent();
        assert!(change.changed());
        assert_eq!(
            ed.document().blocks[0].text,
            "alpha\n\t    beta\n\t  gamma\n\t\tdelta\nepsilon"
        );
        assert_eq!(
            ed.selection(),
            Selection::new(Pos::new(0, 28), Pos::new(0, 9))
        );

        let change = ed.outdent();
        assert!(change.changed());
        assert_eq!(
            ed.document().blocks[0].text,
            "alpha\n    beta\n  gamma\n\tdelta\nepsilon"
        );
        assert_eq!(
            ed.selection(),
            Selection::new(Pos::new(0, 25), Pos::new(0, 8))
        );

        // Second outdent strips 4 spaces, 2 spaces, and 1 tab; anchor mid-4-spaces clamps to line start.
        let change = ed.outdent();
        assert!(change.changed());
        assert_eq!(
            ed.document().blocks[0].text,
            "alpha\nbeta\ngamma\ndelta\nepsilon"
        );
        assert_eq!(
            ed.selection(),
            Selection::new(Pos::new(0, 18), Pos::new(0, 6))
        );

        // Third outdent is a no-op because no selected line has leading whitespace.
        let noop = ed.outdent();
        assert!(!noop.changed());
    }
}
