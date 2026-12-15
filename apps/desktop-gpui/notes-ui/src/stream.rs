use cap_notes::BlockKind;

#[derive(Clone, Debug, Default)]
pub(crate) struct SettledScanner {
    fence: Option<(char, usize)>,
    scanned: usize,
    settled: usize,
}

impl SettledScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance(&mut self, markdown: &str) -> usize {
        let mut offset = self.scanned.min(markdown.len());
        for line in markdown[offset..].split_inclusive('\n') {
            if !line.ends_with('\n') {
                break;
            }
            let content = line.trim_end_matches('\n');
            offset += line.len();
            match self.fence {
                Some((ch, len)) => {
                    if let Some((close, run)) = fence_marker(content)
                        && close == ch
                        && run >= len
                        && content
                            .trim_start()
                            .chars()
                            .skip(run)
                            .all(char::is_whitespace)
                    {
                        self.fence = None;
                        self.settled = offset;
                    }
                }
                None => {
                    if let Some(marker) = fence_marker(content) {
                        self.fence = Some(marker);
                    } else if closes_block(content) {
                        self.settled = offset;
                    }
                }
            }
        }
        self.scanned = offset;
        self.settled.min(markdown.len())
    }

    pub fn drained(&mut self, prefix: usize) {
        self.scanned = self.scanned.saturating_sub(prefix);
        self.settled = 0;
    }

    pub fn fence(&self) -> Option<(char, usize)> {
        self.fence
    }
}

fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let run = trimmed.chars().take_while(|c| *c == ch).count();
    (run >= 3).then_some((ch, run))
}

fn closes_block(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && trimmed[hashes..].starts_with(' ') {
        return true;
    }
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|marker| compact.chars().all(|c| c == *marker))
}

/// The length of the longest prefix of streamed markdown that ends on a block
/// boundary no later chunk can change: after a blank line, a heading, a rule
/// or a closed code fence, outside any open fence.
#[cfg(test)]
pub(crate) fn settled_prefix(markdown: &str) -> usize {
    let mut fence: Option<(char, usize)> = None;
    let mut settled = 0;
    let mut offset = 0;
    for line in markdown.split_inclusive('\n') {
        let complete = line.ends_with('\n');
        let content = line.trim_end_matches('\n');
        offset += line.len();
        if !complete {
            break;
        }
        match fence {
            Some((ch, len)) => {
                if let Some((close, run)) = fence_marker(content)
                    && close == ch
                    && run >= len
                    && content
                        .trim_start()
                        .chars()
                        .skip(run)
                        .all(char::is_whitespace)
                {
                    fence = None;
                    settled = offset;
                }
            }
            None => {
                if let Some(marker) = fence_marker(content) {
                    fence = Some(marker);
                } else if closes_block(content) {
                    settled = offset;
                }
            }
        }
    }
    settled
}

fn is_plain_chunk(chunk: &str) -> bool {
    if chunk.is_empty() || chunk.contains(['\n', '\r']) {
        return false;
    }
    chunk.bytes().all(|b| {
        if b >= 0x80 {
            return true;
        }
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b' ' | b'\t'
                    | b'.'
                    | b','
                    | b'!'
                    | b'?'
                    | b'\''
                    | b'"'
                    | b'-'
                    | b'+'
                    | b'/'
                    | b'$'
                    | b'%'
                    | b'^'
                    | b'{'
                    | b'}'
                    | b'@'
                    | b'|'
            )
    })
}

fn trailing_token_is_url_start(raw: &str) -> bool {
    let token = raw.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
    if token.is_empty() {
        return false;
    }
    let lower = token.to_ascii_lowercase();
    lower.contains("://")
        || lower.contains("mailto:")
        || "https://".starts_with(&lower)
        || "http://".starts_with(&lower)
        || "mailto:".starts_with(&lower)
}

fn simple_line_content<'a>(raw: &'a str, kind: &BlockKind) -> Option<&'a str> {
    let skip = raw
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    let rest = &raw[skip..];
    match kind {
        BlockKind::Paragraph => Some(rest),
        BlockKind::Heading(_) => {
            let hashes = rest.bytes().take_while(|b| *b == b'#').count();
            if !(1..=6).contains(&hashes)
                || !rest
                    .as_bytes()
                    .get(hashes)
                    .is_none_or(|b| matches!(b, b' ' | b'\t'))
            {
                return None;
            }
            let content = &rest[hashes..];
            if content.contains('#') {
                return None;
            }
            Some(content)
        }
        BlockKind::Quote => {
            let after = rest.strip_prefix('>')?;
            Some(after.strip_prefix([' ', '\t']).unwrap_or(after))
        }
        BlockKind::Bullet => {
            let bytes = rest.as_bytes();
            let first = *bytes.first()?;
            if matches!(first, b'-' | b'*' | b'+')
                && bytes.get(1).is_none_or(|b| matches!(b, b' ' | b'\t'))
            {
                Some(&rest[1..])
            } else {
                None
            }
        }
        BlockKind::Task { .. } => {
            let bytes = rest.as_bytes();
            let first = *bytes.first()?;
            if !matches!(first, b'-' | b'*' | b'+')
                || !bytes.get(1).is_none_or(|b| matches!(b, b' ' | b'\t'))
            {
                return None;
            }
            let after = rest[1..].trim_start_matches([' ', '\t']);
            let prefix = ["[ ]", "[x]", "[X]"]
                .iter()
                .find(|prefix| after.starts_with(*prefix))?;
            let rest_after = &after[prefix.len()..];
            if rest_after
                .as_bytes()
                .first()
                .is_some_and(|b| !matches!(b, b' ' | b'\t'))
            {
                return None;
            }
            Some(rest_after.trim_start_matches([' ', '\t']))
        }
        BlockKind::Ordered => {
            let bytes = rest.as_bytes();
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if !(1..=9).contains(&digits)
                || !matches!(bytes.get(digits), Some(b'.' | b')'))
                || bytes
                    .get(digits + 1)
                    .is_some_and(|b| !matches!(b, b' ' | b'\t'))
            {
                return None;
            }
            Some(&rest[digits + 1..])
        }
        _ => None,
    }
}

pub(crate) fn plain_append_delta(raw: &str, chunk: &str, kind: &BlockKind) -> Option<String> {
    if !is_plain_chunk(chunk) || raw.contains(['\n', '\r']) || raw.is_empty() {
        return None;
    }
    let last = *raw.as_bytes().last()?;
    if matches!(
        last,
        b'\\' | b'&' | b'*' | b'_' | b'~' | b'=' | b'`' | b'<' | b'['
    ) {
        return None;
    }
    if trailing_token_is_url_start(raw) {
        return None;
    }
    let untrimmed = simple_line_content(raw, kind)?;
    let trimmed_start = untrimmed.trim_start_matches([' ', '\t']);
    let old_content = trimmed_start.trim_end_matches([' ', '\t']);
    if old_content.is_empty() {
        return None;
    }
    let chunk_trimmed = chunk.trim_end_matches([' ', '\t']);
    if chunk_trimmed.is_empty() {
        return Some(String::new());
    }
    let mut suffix =
        String::with_capacity(trimmed_start.len() - old_content.len() + chunk_trimmed.len());
    suffix.push_str(&trimmed_start[old_content.len()..]);
    suffix.push_str(chunk_trimmed);
    Some(suffix)
}

fn leading_fence(raw: &str) -> Option<(char, usize, usize)> {
    let (line, _) = raw.split_once('\n')?;
    if line.contains('\r')
        || !line
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .all(|b| b == b' ')
    {
        return None;
    }
    let skip = line.bytes().take_while(|b| *b == b' ').count();
    if skip > 3 {
        return None;
    }
    let rest = &line[skip..];
    for ch in ['`', '~'] {
        let run = rest.bytes().take_while(|b| *b == ch as u8).count();
        if run >= 3 {
            let info = rest[run..].trim_matches([' ', '\t']);
            if ch == '~' || !info.contains('`') {
                return Some((ch, run, skip));
            }
        }
    }
    None
}

fn closes_fence_marker(line: &str, ch: char, len: usize) -> bool {
    lines_fence_marker(line).is_some_and(|(close, run)| {
        close == ch && run >= len && line.trim_start().chars().skip(run).all(char::is_whitespace)
    })
}

fn lines_fence_marker(line: &str) -> Option<(char, usize)> {
    fence_marker(line)
}

fn is_closing_candidate(line: &str, ch: char) -> bool {
    let mut spaces = 0usize;
    for c in line.chars() {
        if c == ' ' && spaces < 3 {
            spaces += 1;
        } else {
            return c == ch;
        }
    }
    true
}

fn strip_fence_indent(line: &str, indent: usize) -> &str {
    let spaces = line.bytes().take(indent).take_while(|b| *b == b' ').count();
    &line[spaces..]
}

pub(crate) fn fence_append_delta(
    raw: &str,
    chunk: &str,
    kind: &BlockKind,
    fence: Option<(char, usize)>,
) -> Option<String> {
    if !matches!(kind, BlockKind::Code { .. })
        || chunk.is_empty()
        || raw.contains('\r')
        || chunk.contains('\r')
    {
        return None;
    }
    let open_fence = fence?;
    let (ch, len, indent) = leading_fence(raw)?;
    if (ch, len) != open_fence {
        return None;
    }
    let current_line = raw.rsplit('\n').next().unwrap_or("");
    if closes_fence_marker(current_line, ch, len) {
        return None;
    }
    let segments: Vec<&str> = chunk.split('\n').collect();
    if is_closing_candidate(current_line, ch) {
        let first = segments[0];
        let mut combined = String::with_capacity(current_line.len() + first.len());
        combined.push_str(current_line);
        combined.push_str(first);
        if closes_fence_marker(&combined, ch, len) {
            return None;
        }
    }
    for segment in segments.iter().skip(1) {
        if closes_fence_marker(segment, ch, len) {
            return None;
        }
    }
    let old_stripped = strip_fence_indent(current_line, indent);
    let mut delta = String::with_capacity(chunk.len() + 8);
    if old_stripped.is_empty() && current_line.len() < indent {
        let first = segments[0];
        let leading = first.bytes().take_while(|b| *b == b' ').count();
        let skip = leading.min(indent - current_line.len());
        delta.push_str(&first[skip..]);
    } else {
        delta.push_str(segments[0]);
    }
    for segment in segments.iter().skip(1) {
        delta.push('\n');
        delta.push_str(strip_fence_indent(segment, indent));
    }
    Some(delta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cap_notes::Document;

    #[test]
    fn incremental_settled_scanner_matches_full_scan_for_every_prefix() {
        let corpus = [
            "Hello world\n\nSecond para\nmore\n# Heading\ntext\n---\n",
            "```rust\nfn main() {}\n\nlet x = 1;\n```\nafter\n\n",
            "~~~\na\n~~~~\nb\n```\nstill text\n",
            "one\n\ntwo\nthree\n> quote\n\n",
        ];
        let mut seed = 17u64;
        for text in corpus {
            let mut scanner = SettledScanner::new();
            let mut buffer = String::new();
            let mut offset = 0;
            while offset < text.len() {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let mut end = (offset + 1 + (seed >> 33) as usize % 11).min(text.len());
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                if end == offset {
                    end = offset + 1;
                }
                buffer.push_str(&text[offset..end]);
                offset = end;
                let incremental = scanner.advance(&buffer);
                let full = settled_prefix(&buffer);
                assert_eq!(incremental, full, "buffer {buffer:?}");
                if incremental > 0 {
                    buffer.drain(..incremental);
                    scanner.drained(incremental);
                }
            }
        }
    }

    fn block_shape(markdown: &str) -> Vec<(BlockKind, String, Vec<cap_notes::Span>)> {
        let doc = Document::from_markdown(markdown);
        doc.blocks
            .into_iter()
            .map(|b| (b.kind, b.text, b.spans))
            .collect()
    }

    #[test]
    fn plain_append_delta_matches_from_markdown_for_structural_kinds_and_inline_marks() {
        let cases = [
            ("Hello", BlockKind::Paragraph, " world"),
            ("Hello ", BlockKind::Paragraph, "world"),
            ("**bold** x", BlockKind::Paragraph, " and plain"),
            ("a *b* c", BlockKind::Paragraph, "  d"),
            ("see [link](https://x.y) and", BlockKind::Paragraph, " more"),
            ("> quote", BlockKind::Quote, " more"),
            ("# Title", BlockKind::Heading(1), " more"),
            ("### Heading", BlockKind::Heading(3), " words"),
            ("- item", BlockKind::Bullet, " more"),
            ("1. first", BlockKind::Ordered, " item"),
            ("- [ ] task", BlockKind::Task { checked: false }, " done"),
            ("- [x] done", BlockKind::Task { checked: true }, " now"),
            ("café", BlockKind::Paragraph, " 日本語"),
        ];
        for (raw, kind, chunk) in cases {
            let before = Document::from_markdown(raw);
            let block = before.blocks.first().unwrap();
            assert_eq!(block.kind, kind, "{raw:?}");
            let delta = plain_append_delta(raw, chunk, &kind).expect("fast path");
            let mut text = block.text.clone();
            text.push_str(&delta);
            let after = block_shape(&format!("{raw}{chunk}"));
            assert_eq!(after.len(), 1, "{raw:?}+{chunk:?}");
            assert_eq!(after[0].1, text, "{raw:?}+{chunk:?}");
            assert_eq!(after[0].2, block.spans, "{raw:?}+{chunk:?} spans");
        }
        let unsafe_cases = [
            ("hello", "\nnext", BlockKind::Paragraph),
            ("hello", " **bold**", BlockKind::Paragraph),
            ("hello", " [x]", BlockKind::Paragraph),
            ("hello", ")", BlockKind::Paragraph),
            ("hello", " (link)", BlockKind::Paragraph),
            ("hello ", "http://x", BlockKind::Paragraph),
            ("https://x.y", " more", BlockKind::Paragraph),
            ("see [link](https://x.y)", " now", BlockKind::Paragraph),
            ("- [ ]", "x", BlockKind::Task { checked: false }),
            ("### C#", " more", BlockKind::Heading(3)),
            ("`code`", " tail", BlockKind::Paragraph),
            ("hello\\", " x", BlockKind::Paragraph),
            (
                "```\ncode",
                " more",
                BlockKind::Code {
                    language: String::new(),
                },
            ),
        ];
        for (raw, chunk, kind) in unsafe_cases {
            assert!(
                plain_append_delta(raw, chunk, &kind).is_none(),
                "{raw:?}+{chunk:?} should take the structural path"
            );
        }
    }

    #[test]
    fn fence_append_delta_matches_from_markdown_including_indent_and_unfinished_close() {
        let cases = [
            ("```rust\n", "let x = 1;\n"),
            ("```rust\nlet x = 1;\n", "let y = 2;\n"),
            ("```\ncode", " more"),
            ("   ```\n  indented\n", "  next\n"),
            ("   ```\n", "  one\ntwo\n"),
            ("~~~\nbody", "\nmore\n"),
            ("```\n```not close\n", "ok\n"),
            ("```\nco", "de\n``"),
        ];
        for (raw, chunk) in cases {
            let before = Document::from_markdown(raw);
            let block = before.blocks.last().unwrap();
            assert!(matches!(block.kind, BlockKind::Code { .. }));
            let scanner = {
                let mut scanner = SettledScanner::new();
                scanner.advance(raw);
                scanner
            };
            let fence = scanner.fence();
            let delta =
                fence_append_delta(raw, chunk, &block.kind, fence).expect("fence fast path");
            let mut text = block.text.clone();
            text.push_str(&delta);
            let after = block_shape(&format!("{raw}{chunk}"));
            assert_eq!(after.len(), 1, "{raw:?}+{chunk:?}");
            assert_eq!(after[0].1, text, "{raw:?}+{chunk:?}");
        }
        let closing = [
            ("```\ncode", "\n```"),
            ("```\ncode\n", "```"),
            ("```\nco", "de\n```\n"),
            ("  ```\ncode\n", "  ```"),
            ("```\ncode\n", "```x"),
        ];
        for (raw, chunk) in closing {
            let before = Document::from_markdown(raw);
            let block = before.blocks.last().unwrap();
            let mut scanner = SettledScanner::new();
            scanner.advance(raw);
            if chunk == "```x" {
                assert!(fence_append_delta(raw, chunk, &block.kind, scanner.fence()).is_some());
            } else {
                assert!(
                    fence_append_delta(raw, chunk, &block.kind, scanner.fence()).is_none(),
                    "{raw:?}+{chunk:?} closes or may close a fence"
                );
            }
        }
    }

    #[test]
    fn an_unfinished_paragraph_is_never_settled() {
        assert_eq!(settled_prefix("Hello wor"), 0);
        assert_eq!(settled_prefix("Hello world\n"), 0);
        assert_eq!(settled_prefix("Hello world\nmore"), 0);
    }

    #[test]
    fn a_blank_line_settles_everything_before_it() {
        let md = "First paragraph\n\nSecond";
        assert_eq!(settled_prefix(md), "First paragraph\n\n".len());
    }

    #[test]
    fn headings_and_rules_settle_on_their_newline() {
        assert_eq!(settled_prefix("# Title\nBody"), "# Title\n".len());
        assert_eq!(settled_prefix("text\n---\nmore"), "text\n---\n".len());
    }

    #[test]
    fn nothing_inside_an_open_fence_settles() {
        let md = "```rust\nfn main() {}\n\nlet x = 1;\n";
        assert_eq!(settled_prefix(md), 0);
        let closed = "```rust\nfn main() {}\n```\nafter";
        assert_eq!(settled_prefix(closed), "```rust\nfn main() {}\n```\n".len());
    }
}
