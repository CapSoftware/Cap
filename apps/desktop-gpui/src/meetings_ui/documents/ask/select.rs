use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::{AnswerLine, AnswerLinks, marked_lines, sentence_ranges};

/// Sits between a sentence and the time it links to. Never copied.
pub const STAMP_GAP: char = '\u{2002}';

/// One shown line of an answer: list markers and bold markers taken off,
/// each linked sentence followed by its time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: AnswerLine,
    pub text: String,
    pub bold: Vec<Range<usize>>,
    pub stamps: Vec<Range<usize>>,
    pub targets: Vec<Vec<String>>,
    /// A blank line came before it, so copied text keeps the paragraph break.
    pub gap_before: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnswerDoc {
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub block: usize,
    pub offset: usize,
}

impl Pos {
    pub fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

fn bold_spans(line: &str) -> (String, Vec<Range<usize>>) {
    let mut out = String::with_capacity(line.len());
    let mut bold = Vec::new();
    for (i, part) in line.split("**").enumerate() {
        if i % 2 == 1 && !part.is_empty() {
            bold.push(out.len()..out.len() + part.len());
        }
        out.push_str(part);
    }
    (out, bold)
}

pub fn answer_doc(text: &str, links: Option<&AnswerLinks>) -> AnswerDoc {
    let mut blocks = Vec::new();
    let mut sentence_ix = 0;
    for (kind, marked, gap_before) in marked_lines(text) {
        let (line, line_bold) = bold_spans(&marked);
        let mut shown = String::with_capacity(line.len());
        let mut bold = Vec::new();
        let mut stamps = Vec::new();
        let mut targets = Vec::new();
        for range in sentence_ranges(&line) {
            if !shown.is_empty() {
                shown.push(' ');
            }
            let at = shown.len();
            for span in &line_bold {
                let start = span.start.max(range.start);
                let end = span.end.min(range.end);
                if start < end {
                    bold.push(at + start - range.start..at + end - range.start);
                }
            }
            shown.push_str(&line[range]);
            if let Some(Some((label, ids))) = links.and_then(|links| links.get(sentence_ix)) {
                shown.push(STAMP_GAP);
                let start = shown.len();
                shown.push_str(label);
                stamps.push(start..shown.len());
                targets.push(ids.clone());
            }
            sentence_ix += 1;
        }
        blocks.push(Block {
            kind,
            text: shown,
            bold,
            stamps,
            targets,
            gap_before,
        });
    }
    AnswerDoc { blocks }
}

fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

impl AnswerDoc {
    pub fn start(&self) -> Pos {
        Pos::default()
    }

    pub fn end(&self) -> Pos {
        self.blocks
            .last()
            .map(|block| Pos::new(self.blocks.len() - 1, block.text.len()))
            .unwrap_or_default()
    }

    /// A position kept inside the answer as it now reads, which a streaming
    /// answer can shorten under a selection.
    pub fn clamp(&self, pos: Pos) -> Pos {
        let Some(last) = self.blocks.len().checked_sub(1) else {
            return Pos::default();
        };
        if pos.block > last {
            return self.end();
        }
        Pos::new(
            pos.block,
            floor_boundary(&self.blocks[pos.block].text, pos.offset),
        )
    }

    pub fn ordered(&self, a: Pos, b: Pos) -> Range<Pos> {
        let (a, b) = (self.clamp(a), self.clamp(b));
        a.min(b)..a.max(b)
    }

    pub fn block_range(&self, block: usize) -> Range<Pos> {
        let len = self.blocks.get(block).map_or(0, |b| b.text.len());
        Pos::new(block, 0)..Pos::new(block, len)
    }

    /// The word under a double click; a time selects whole.
    pub fn word_at(&self, pos: Pos) -> Range<Pos> {
        let pos = self.clamp(pos);
        let Some(block) = self.blocks.get(pos.block) else {
            return pos..pos;
        };
        if let Some(stamp) = block
            .stamps
            .iter()
            .find(|r| r.start <= pos.offset && pos.offset < r.end)
        {
            return Pos::new(pos.block, stamp.start)..Pos::new(pos.block, stamp.end);
        }
        let len = block.text.len();
        let found = block
            .text
            .split_word_bound_indices()
            .map(|(start, word)| start..start + word.len())
            .find(|r| pos.offset < r.end || r.end == len);
        match found {
            Some(range) => Pos::new(pos.block, range.start)..Pos::new(pos.block, range.end),
            None => pos..pos,
        }
    }

    /// The lines a click on the time under `pos` shows.
    pub fn stamp_at(&self, pos: Pos) -> Option<&[String]> {
        let block = self.blocks.get(pos.block)?;
        let ix = block
            .stamps
            .iter()
            .position(|r| r.start <= pos.offset && pos.offset < r.end)?;
        block.targets.get(ix).map(Vec::as_slice)
    }

    /// The part of `block` inside `range`, as byte offsets in its text.
    pub fn span_in(&self, block: usize, range: &Range<Pos>) -> Option<Range<usize>> {
        let len = self.blocks.get(block)?.text.len();
        if block < range.start.block || block > range.end.block {
            return None;
        }
        let from = if block == range.start.block {
            range.start.offset
        } else {
            0
        };
        let to = if block == range.end.block {
            range.end.offset
        } else {
            len
        };
        (from < to).then_some(from..to)
    }

    /// What a selection copies: the words as shown, list items as "- "
    /// lines and paragraphs kept apart, with the linked times left out so a
    /// drafted email pastes clean.
    pub fn text(&self, range: Range<Pos>) -> String {
        let range = self.ordered(range.start, range.end);
        let mut out = String::new();
        for ix in range.start.block..=range.end.block {
            let Some(block) = self.blocks.get(ix) else {
                break;
            };
            if ix > range.start.block {
                out.push_str(if block.gap_before { "\n\n" } else { "\n" });
            }
            let Some(span) = self.span_in(ix, &range) else {
                continue;
            };
            let whole_line = span.start == 0
                && (range.start.block != range.end.block || span.end == block.text.len());
            if let (AnswerLine::Bullet(indent), true) = (block.kind, whole_line) {
                out.push_str(&"  ".repeat(indent));
                out.push_str("- ");
            }
            let mut at = span.start;
            for stamp in &block.stamps {
                let cut = stamp.start - STAMP_GAP.len_utf8()..stamp.end;
                if cut.end <= at {
                    continue;
                }
                if cut.start >= span.end {
                    break;
                }
                if cut.start > at {
                    out.push_str(&block.text[at..cut.start]);
                }
                at = cut.end.min(span.end);
            }
            if at < span.end {
                out.push_str(&block.text[at..span.end]);
            }
        }
        out
    }

    pub fn plain(&self) -> String {
        self.text(self.start()..self.end())
    }
}
