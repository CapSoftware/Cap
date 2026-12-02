//! Turning what the recogniser saw into the text Capture Text copies: lines in
//! reading order, grouped into left-aligned paragraphs, with or without their
//! line breaks; a lone link copied as a link; and a QR or barcode's payload in
//! place of the text around it.

/// One line of recognised text. The box is normalised to the image, with
/// its origin at the top-left (0..1 on both axes).
#[derive(Clone, Debug, PartialEq)]
pub struct TextLine {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl TextLine {
    pub fn new(text: impl Into<String>, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            text: text.into(),
            x,
            y,
            width,
            height,
        }
    }

    fn bottom(&self) -> f32 {
        self.y + self.height
    }

    fn center_y(&self) -> f32 {
        self.y + self.height / 2.
    }
}

/// A decoded QR code or barcode, with the same normalised box as [`TextLine`].
#[derive(Clone, Debug, PartialEq)]
pub struct Code {
    pub payload: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Code {
    pub fn new(payload: impl Into<String>, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            payload: payload.into(),
            x,
            y,
            width,
            height,
        }
    }

    fn area(&self) -> f32 {
        self.width.max(0.) * self.height.max(0.)
    }
}

/// Everything one recognition pass found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recognized {
    pub lines: Vec<TextLine>,
    pub codes: Vec<Code>,
}

/// What goes on the clipboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    /// A link, copied so apps that take links paste it as one.
    Link(String),
}

impl Clip {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Link(text) => text,
        }
    }
}

/// A code that fills at least this share of the selection is what the user
/// meant to read, so its payload is copied instead of the text around it
/// (a "Scan me" caption, say).
const CODE_COVERAGE: f32 = 0.2;

/// Decide what to copy. `None` when nothing readable was found.
pub fn clip_for(found: &Recognized, keep_line_breaks: bool, detect_links: bool) -> Option<Clip> {
    let payloads: Vec<&str> = found
        .codes
        .iter()
        .map(|code| code.payload.trim())
        .filter(|payload| !payload.is_empty())
        .collect();
    let text = format_lines(&found.lines, keep_line_breaks);
    let code_area: f32 = found.codes.iter().map(Code::area).sum();

    let combined = if !payloads.is_empty() && (text.is_empty() || code_area >= CODE_COVERAGE) {
        payloads.join("\n")
    } else if payloads.is_empty() {
        text
    } else {
        format!("{text}\n\n{}", payloads.join("\n"))
    };
    if combined.trim().is_empty() {
        return None;
    }
    if detect_links && let Some(link) = single_link(&combined) {
        return Some(Clip::Link(link));
    }
    Some(Clip::Text(combined))
}

/// Lines in reading order, left-aligned, grouped into paragraphs separated by
/// a blank line. Within a paragraph the lines stay on their own lines when
/// `keep_line_breaks` is set, and are joined into one otherwise.
pub fn format_lines(lines: &[TextLine], keep_line_breaks: bool) -> String {
    let rows = rows(lines);
    if rows.is_empty() {
        return String::new();
    }
    let line_gap = median_gap(&rows);
    let mut paragraphs: Vec<Vec<&Row>> = vec![vec![&rows[0]]];
    for pair in rows.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        if starts_paragraph(previous, next, line_gap) {
            paragraphs.push(Vec::new());
        }
        if let Some(paragraph) = paragraphs.last_mut() {
            paragraph.push(next);
        }
    }
    paragraphs
        .iter()
        .map(|paragraph| {
            if keep_line_breaks {
                paragraph
                    .iter()
                    .map(|row| row.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                paragraph
                    .iter()
                    .fold(String::new(), |joined, row| join_line(joined, &row.text))
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One visual line: every recognised piece that shares its baseline, left to
/// right.
#[derive(Debug)]
struct Row {
    text: String,
    left: f32,
    top: f32,
    bottom: f32,
    height: f32,
}

fn rows(lines: &[TextLine]) -> Vec<Row> {
    let mut pieces: Vec<&TextLine> = lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    pieces.sort_by(|a, b| a.center_y().total_cmp(&b.center_y()));

    let mut grouped: Vec<Vec<&TextLine>> = Vec::new();
    for piece in pieces {
        let joins = grouped.last().is_some_and(|row| {
            let height = row.iter().map(|line| line.height).fold(f32::MAX, f32::min);
            let center = row.iter().map(|line| line.center_y()).sum::<f32>() / row.len() as f32;
            (piece.center_y() - center).abs() < height.min(piece.height) * 0.5
        });
        if joins && let Some(row) = grouped.last_mut() {
            row.push(piece);
        } else {
            grouped.push(vec![piece]);
        }
    }

    grouped
        .into_iter()
        .map(|mut row| {
            row.sort_by(|a, b| a.x.total_cmp(&b.x));
            let text = row
                .iter()
                .map(|line| line.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            Row {
                text,
                left: row.iter().map(|line| line.x).fold(f32::MAX, f32::min),
                top: row.iter().map(|line| line.y).fold(f32::MAX, f32::min),
                bottom: row.iter().map(|line| line.bottom()).fold(f32::MIN, f32::max),
                height: row.iter().map(|line| line.height).fold(f32::MIN, f32::max),
            }
        })
        .collect()
}

/// The usual gap between lines of this text, which a paragraph break is
/// measured against.
fn median_gap(rows: &[Row]) -> f32 {
    let mut gaps: Vec<f32> = rows
        .windows(2)
        .map(|pair| pair[1].top - pair[0].bottom)
        .collect();
    if gaps.is_empty() {
        return 0.;
    }
    gaps.sort_by(f32::total_cmp);
    gaps[gaps.len() / 2]
}

/// A paragraph starts at a blank line's worth of gap, at a gap clearly wider
/// than the text's usual line gap, at a change of text size (a heading), or at
/// a line that starts well right of the one above (an indent).
fn starts_paragraph(previous: &Row, next: &Row, line_gap: f32) -> bool {
    let height = previous.height.min(next.height).max(f32::EPSILON);
    let gap = next.top - previous.bottom;
    let size_change = previous.height.max(next.height) / height;
    let indent = next.left - previous.left;
    gap > height * 1.25
        || (gap > height * 0.75 && gap > line_gap * 1.5)
        || size_change > 1.35
        || indent > height * 1.5
}

/// Join a wrapped line onto the paragraph so far: a word hyphenated across the
/// break is mended, CJK runs join without a space, everything else with one.
fn join_line(mut joined: String, line: &str) -> String {
    if joined.is_empty() {
        joined.push_str(line);
        return joined;
    }
    let next = line.chars().next();
    let mut tail = joined.chars().rev();
    let last = tail.next();
    let before_last = tail.next();
    if last == Some('-')
        && before_last.is_some_and(char::is_alphabetic)
        && next.is_some_and(char::is_lowercase)
    {
        joined.pop();
    } else if !(last.is_some_and(is_cjk) && next.is_some_and(is_cjk)) {
        joined.push(' ');
    }
    joined.push_str(line);
    joined
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3000..=0x30FF   // CJK punctuation, Hiragana, Katakana
        | 0x3400..=0x4DBF // CJK Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xAC00..=0xD7AF // Hangul syllables
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0xFF00..=0xFFEF // Full-width forms
    )
}

/// Top-level domains a bare `name.tld` is read as a link for. Anything with a
/// scheme or a `www.` prefix is a link whatever its ending, but `notes.txt` or
/// `v1.2` is not.
const BARE_LINK_TLDS: &[&str] = &[
    "ai", "app", "au", "be", "biz", "ca", "ch", "cn", "co", "com", "de", "dev", "edu", "es", "eu",
    "fr", "gg", "gov", "in", "info", "io", "it", "jp", "kr", "link", "me", "net", "nl", "org",
    "page", "se", "sh", "site", "so", "tech", "to", "tv", "uk", "us", "xyz",
];

/// The text as a link, when the whole of it is one. Bare domains get
/// `https://`; trailing sentence punctuation is dropped.
pub fn single_link(text: &str) -> Option<String> {
    let trimmed = text
        .trim()
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '"', '\'']);
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        return valid_host(host_of(rest), true).then(|| trimmed.to_string());
    }
    if let Some(address) = lower.strip_prefix("mailto:") {
        return looks_like_email(address).then(|| trimmed.to_string());
    }
    if lower.starts_with("www.") {
        return valid_host(host_of(&lower), true).then(|| format!("https://{trimmed}"));
    }
    valid_host(host_of(&lower), false).then(|| format!("https://{trimmed}"))
}

fn host_of(rest: &str) -> &str {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    let host = host.rsplit('@').next().unwrap_or(host);
    host.split(':').next().unwrap_or(host)
}

fn valid_host(host: &str, any_tld: bool) -> bool {
    if host == "localhost" {
        return any_tld;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok = |label: &&str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_alphanumeric() || c == '-')
    };
    if !labels.iter().all(label_ok) {
        return false;
    }
    let tld = labels[labels.len() - 1];
    if labels.iter().all(|label| label.chars().all(|c| c.is_ascii_digit())) {
        // An IPv4 address.
        return any_tld && labels.len() == 4;
    }
    if !tld.chars().all(char::is_alphabetic) || tld.chars().count() < 2 {
        return false;
    }
    any_tld || BARE_LINK_TLDS.contains(&tld)
}

fn looks_like_email(address: &str) -> bool {
    let address = address.split('?').next().unwrap_or(address);
    match address.split_once('@') {
        Some((user, host)) => !user.is_empty() && valid_host(host, true),
        None => false,
    }
}
