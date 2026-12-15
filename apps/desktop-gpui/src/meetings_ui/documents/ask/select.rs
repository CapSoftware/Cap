use std::{ops::Range, rc::Rc};

use unicode_segmentation::UnicodeSegmentation;

use super::{AnswerLine, AnswerLinks, marked_lines, sentence_ranges};

pub const STAMP_GAP: char = '\u{2002}';

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub kind: AnswerLine,
    pub text: String,
    pub bold: Vec<Range<usize>>,
    pub stamps: Vec<Range<usize>>,
    pub targets: Vec<Vec<String>>,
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

struct ParsedLine {
    block: Block,
    sentences: usize,
}

fn parse_marked_line(
    kind: AnswerLine,
    marked: &str,
    gap_before: bool,
    sentence_ix: &mut usize,
    links: Option<&AnswerLinks>,
) -> ParsedLine {
    #[cfg(test)]
    super::stats::line_parsed();
    let (line, line_bold) = bold_spans(marked);
    let mut shown = String::with_capacity(line.len());
    let mut bold = Vec::new();
    let mut stamps = Vec::new();
    let mut targets = Vec::new();
    let mut sentences = 0;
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
        if let Some(Some((label, ids))) = links.and_then(|links| links.get(*sentence_ix)) {
            shown.push(STAMP_GAP);
            let start = shown.len();
            shown.push_str(label);
            stamps.push(start..shown.len());
            targets.push(ids.clone());
        }
        *sentence_ix += 1;
        sentences += 1;
    }
    ParsedLine {
        block: Block {
            kind,
            text: shown,
            bold,
            stamps,
            targets,
            gap_before,
        },
        sentences,
    }
}

pub fn answer_doc(text: &str, links: Option<&AnswerLinks>) -> AnswerDoc {
    #[cfg(test)]
    super::stats::answer_doc_call();
    let mut blocks = Vec::new();
    let mut sentence_ix = 0;
    for (kind, marked, gap_before) in marked_lines(text) {
        let parsed = parse_marked_line(kind, &marked, gap_before, &mut sentence_ix, links);
        blocks.push(parsed.block);
    }
    AnswerDoc { blocks }
}

pub(super) fn classify_line(line: &str) -> Option<(AnswerLine, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let indent = (line.len() - line.trim_start().len()) / 2;
    let (kind, rest) = if let Some(rest) = trimmed
        .strip_prefix("- [ ] ")
        .or_else(|| trimmed.strip_prefix("- "))
        .or_else(|| trimmed.strip_prefix("* "))
    {
        (AnswerLine::Bullet(indent), rest)
    } else if let Some(rest) = trimmed.strip_prefix('#') {
        (AnswerLine::Heading, rest.trim_start_matches('#').trim())
    } else {
        (AnswerLine::Text, trimmed)
    };
    Some((kind, rest.to_string()))
}

/// Incrementally maintained `answer_doc` for an answer whose links have not
/// arrived yet. Only the open last line changes while a delta appends; lines
/// completed by a newline are kept without being parsed again.
#[derive(Clone, Debug, Default)]
pub struct IncrementalDoc {
    doc: Rc<AnswerDoc>,
    committed_len: usize,
    gap_pending: bool,
    sentence_ix: usize,
    open_raw: String,
    open_sentences: usize,
}

impl IncrementalDoc {
    pub fn from_text(text: &str) -> Self {
        let mut doc = Self::default();
        if !text.is_empty() {
            doc.push(text);
        }
        doc
    }

    pub fn doc(&self) -> &AnswerDoc {
        &self.doc
    }

    pub fn doc_rc(&self) -> Rc<AnswerDoc> {
        self.doc.clone()
    }

    pub fn push(&mut self, delta: &str) -> usize {
        if delta.is_empty() {
            return self.doc.blocks.len();
        }
        if !delta.contains('\n')
            && let Some(changed) = self.try_extend_open(delta)
        {
            return if changed == usize::MAX {
                self.doc.blocks.len()
            } else {
                changed.min(self.doc.blocks.len())
            };
        }
        let mut changed_from = usize::MAX;
        let mut remainder = delta;
        let mut saw_newline = false;
        while let Some(pos) = remainder.find('\n') {
            saw_newline = true;
            let before = &remainder[..pos];
            let after = &remainder[pos + 1..];
            changed_from = changed_from.min(self.commit_line(before));
            remainder = after;
        }
        if !remainder.is_empty() || !saw_newline {
            self.open_raw.push_str(remainder);
            changed_from = changed_from.min(self.refresh_open());
        }
        if changed_from == usize::MAX {
            self.doc.blocks.len()
        } else {
            changed_from.min(self.doc.blocks.len())
        }
    }

    fn try_extend_open(&mut self, delta: &str) -> Option<usize> {
        if delta.contains('\r')
            || delta.contains('*')
            || self.open_raw.contains('\r')
            || self.open_raw.contains('*')
            || self.committed_len + 1 != self.doc.blocks.len()
        {
            return None;
        }
        let old = &self.doc.blocks[self.committed_len];
        if old.kind != AnswerLine::Text
            || !old.bold.is_empty()
            || !old.stamps.is_empty()
            || !old.targets.is_empty()
        {
            return None;
        }
        if self.open_raw.trim().is_empty() {
            return None;
        }
        let first = self.open_raw.trim_start().chars().next()?;
        if matches!(first, '-' | '*' | '#') {
            return None;
        }
        let delta_end = delta.trim_end().len();
        if delta_end == 0 {
            self.open_raw.push_str(delta);
            return Some(usize::MAX);
        }
        let old_end = self.open_raw.trim_end().len();
        let mut suffix = String::with_capacity(self.open_raw.len() - old_end + delta_end);
        suffix.push_str(&self.open_raw[old_end..]);
        suffix.push_str(&delta[..delta_end]);
        let old_trimmed = self.open_raw.trim();
        if old_trimmed
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, '.' | '?' | '!'))
            && let Some(first) = suffix.chars().next()
            && first.is_whitespace()
            && !(first == ' '
                && suffix[1..]
                    .chars()
                    .next()
                    .is_some_and(|next| !next.is_whitespace()))
        {
            return None;
        }
        if suffix.char_indices().any(|(i, c)| {
            matches!(c, '.' | '?' | '!')
                && suffix[i + c.len_utf8()..]
                    .chars()
                    .next()
                    .is_some_and(|next| {
                        next.is_whitespace()
                            && !(next == ' '
                                && suffix[i + c.len_utf8() + 1..]
                                    .chars()
                                    .next()
                                    .is_some_and(|after| !after.is_whitespace()))
                    })
        }) {
            return None;
        }
        self.open_raw.push_str(delta);
        Rc::make_mut(&mut self.doc).blocks[self.committed_len]
            .text
            .push_str(&suffix);
        Some(self.committed_len)
    }

    fn commit_line(&mut self, segment: &str) -> usize {
        let old_open = std::mem::take(&mut self.open_raw);
        let old_had_open = self.doc.blocks.len() > self.committed_len;
        let old_open_ended_cr = old_open.ends_with('\r');
        let mut line = old_open;
        line.push_str(segment);
        if line.ends_with('\r') {
            line.pop();
        }
        let old_index = self.committed_len;
        if line.trim().is_empty() {
            Rc::make_mut(&mut self.doc)
                .blocks
                .truncate(self.committed_len);
            self.gap_pending = self.committed_len > 0;
            self.open_sentences = 0;
            return if old_had_open { old_index } else { usize::MAX };
        }
        if old_had_open && segment.is_empty() && !old_open_ended_cr {
            self.committed_len += 1;
            self.gap_pending = false;
            self.sentence_ix += self.open_sentences;
            self.open_sentences = 0;
            return usize::MAX;
        }
        let Some((kind, marked)) = classify_line(&line) else {
            Rc::make_mut(&mut self.doc)
                .blocks
                .truncate(self.committed_len);
            self.gap_pending = self.committed_len > 0;
            self.open_sentences = 0;
            return old_index;
        };
        let gap_before = self.gap_pending;
        let mut sentence_ix = self.sentence_ix;
        let parsed = parse_marked_line(kind, &marked, gap_before, &mut sentence_ix, None);
        let blocks = &mut Rc::make_mut(&mut self.doc).blocks;
        blocks.truncate(old_index);
        blocks.push(parsed.block);
        self.committed_len += 1;
        self.sentence_ix = sentence_ix;
        self.gap_pending = false;
        self.open_sentences = 0;
        old_index
    }

    fn refresh_open(&mut self) -> usize {
        if self.open_raw.trim().is_empty() {
            Rc::make_mut(&mut self.doc)
                .blocks
                .truncate(self.committed_len);
            self.open_sentences = 0;
            return self.committed_len;
        }
        let Some((kind, marked)) = classify_line(&self.open_raw) else {
            Rc::make_mut(&mut self.doc)
                .blocks
                .truncate(self.committed_len);
            self.open_sentences = 0;
            return self.committed_len;
        };
        let gap_before = self.gap_pending;
        let mut sentence_ix = self.sentence_ix;
        let parsed = parse_marked_line(kind, &marked, gap_before, &mut sentence_ix, None);
        self.open_sentences = parsed.sentences;
        let blocks = &mut Rc::make_mut(&mut self.doc).blocks;
        blocks.truncate(self.committed_len);
        blocks.push(parsed.block);
        self.committed_len
    }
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

    pub fn stamp_at(&self, pos: Pos) -> Option<&[String]> {
        let block = self.blocks.get(pos.block)?;
        let ix = block
            .stamps
            .iter()
            .position(|r| r.start <= pos.offset && pos.offset < r.end)?;
        block.targets.get(ix).map(Vec::as_slice)
    }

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
