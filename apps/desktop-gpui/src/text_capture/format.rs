/// Boxes are in pixels of the captured image, origin at the top-left, so
/// horizontal and vertical distances compare on one scale.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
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

    fn center_y(&self) -> f32 {
        self.y + self.height / 2.
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Code {
    pub payload: String,
}

impl Code {
    pub fn new(payload: impl Into<String>) -> Self {
        Self {
            payload: payload.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recognized {
    pub lines: Vec<TextLine>,
    pub codes: Vec<Code>,
    /// The lines are Live Text's transcript, already laid out (it joins a
    /// paragraph's lines itself), so each is copied as a line of its own.
    #[serde(default)]
    pub transcript: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Clip {
    Text(String),
    Link(String),
    CodeLink(String),
}

impl Clip {
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::Link(text) | Self::CodeLink(text) => text,
        }
    }
}

/// Words as a reader counts them for "Copied 42 words": runs between spaces
/// that hold a letter or digit, with each Chinese or Japanese character a word
/// of its own, since those scripts put no spaces between words.
pub fn word_count(text: &str) -> usize {
    fn unspaced(c: char) -> bool {
        matches!(c as u32, 0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
    }
    text.split_whitespace()
        .map(|run| {
            let characters = run.chars().filter(|c| unspaced(*c)).count();
            let spaced = run.chars().any(|c| c.is_alphanumeric() && !unspaced(c));
            characters + usize::from(spaced)
        })
        .sum()
}

/// Text wins over codes: a QR code with a caption copies the caption. A code's
/// payload is copied as decoded, never trimmed of punctuation.
pub fn clip_for(found: &Recognized, keep_line_breaks: bool, detect_links: bool) -> Option<Clip> {
    let text = if found.transcript {
        transcript_text(&found.lines)
    } else {
        format_lines(&found.lines, keep_line_breaks)
    };
    if !text.trim().is_empty() {
        if detect_links && let Some(link) = single_link(&text) {
            return Some(Clip::Link(link));
        }
        return Some(Clip::Text(text));
    }
    let payloads: Vec<&str> = found
        .codes
        .iter()
        .map(|code| code.payload.trim())
        .filter(|payload| !payload.is_empty())
        .collect();
    match payloads.as_slice() {
        [] => None,
        [payload] if is_code_link(payload) => Some(Clip::CodeLink(payload.to_string())),
        [payload] => Some(Clip::Text(payload.to_string())),
        many => Some(Clip::Text(many.join("\n"))),
    }
}

/// An empty line in a transcript is the blank line between two paragraphs.
fn transcript_text(lines: &[TextLine]) -> String {
    lines
        .iter()
        .map(|line| line.text.trim())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Only an explicit http(s) URL in a code is offered to open: `WIFI:` payloads
/// and bare `name.tld` strings are data.
fn is_code_link(payload: &str) -> bool {
    let lower = payload.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return false;
    };
    !payload.chars().any(char::is_whitespace) && valid_host(host_of(rest), true)
}

pub fn format_lines(lines: &[TextLine], keep_line_breaks: bool) -> String {
    let rows = rows(lines);
    if rows.is_empty() {
        return String::new();
    }
    let pitches = line_pitches(&rows);
    let mut paragraphs: Vec<Vec<&Row>> = vec![vec![&rows[0]]];
    for pair in rows.windows(2) {
        let (previous, next) = (&pair[0], &pair[1]);
        if starts_paragraph(previous, next, &pitches) {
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

/// Text size is judged from width per character, not box height: the
/// recogniser's box heights for one font swing by a third from line to line
/// (18 vs 24 px for the same 16 px text), while width per character holds.
#[derive(Debug)]
struct Row {
    text: String,
    left: f32,
    center: f32,
    height: f32,
    /// The text size: row width over its weighted character count.
    em: f32,
    /// Weighted character count; too few characters make `em` unreliable.
    weight: f32,
}

/// Roughly how many ems a character takes: half for Latin-like letters, a
/// whole one for CJK, a little for spaces.
fn char_weight(c: char) -> f32 {
    if c.is_whitespace() {
        0.3
    } else if is_cjk(c) {
        1.
    } else {
        0.5
    }
}

/// Below this many weighted characters (about five Latin letters) a row's
/// width says too little about its text size.
const MIN_WEIGHT: f32 = 2.5;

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
            let weight: f32 = row
                .iter()
                .map(|line| line.text.trim().chars().map(char_weight).sum::<f32>())
                .sum();
            let width: f32 = row.iter().map(|line| line.width.max(0.)).sum();
            let height = row.iter().map(|line| line.height).fold(f32::MIN, f32::max);
            Row {
                text,
                left: row.iter().map(|line| line.x).fold(f32::MAX, f32::min),
                center: row.iter().map(|line| line.center_y()).sum::<f32>() / row.len() as f32,
                height,
                em: if weight > 0. { width / weight } else { height },
                weight,
            }
        })
        .collect()
}

fn measurable(row: &Row) -> bool {
    row.weight >= MIN_WEIGHT && row.em > 0.
}

fn size_ratio(a: &Row, b: &Row) -> f32 {
    a.em.max(b.em) / a.em.min(b.em).max(f32::EPSILON)
}

fn same_size(a: &Row, b: &Row) -> bool {
    !(measurable(a) && measurable(b)) || size_ratio(a, b) <= 1.3
}

/// The text size two neighbouring rows are judged at.
fn pair_em(previous: &Row, next: &Row) -> f32 {
    match (measurable(previous), measurable(next)) {
        (true, true) => previous.em.min(next.em),
        (true, false) => previous.em,
        (false, true) => next.em,
        (false, false) => previous.height.max(next.height) * 0.8,
    }
    .max(f32::EPSILON)
}

struct LinePitch {
    step: f32,
    em: f32,
}

fn line_pitches(rows: &[Row]) -> Vec<LinePitch> {
    let mut pitches: Vec<_> = rows
        .windows(2)
        .filter(|pair| same_size(&pair[0], &pair[1]))
        .map(|pair| LinePitch {
            step: pair[1].center - pair[0].center,
            em: pair_em(&pair[0], &pair[1]),
        })
        .filter(|pitch| pitch.step > 0.)
        .collect();
    pitches.sort_unstable_by(|a, b| a.step.total_cmp(&b.step));
    pitches
}

/// A paragraph starts at a change of text size (a heading), at a step clearly
/// wider than the text's line spacing or wider than 2.2 ems outright, or at a
/// line that starts more than 2 ems right of the one above (an indent).
fn starts_paragraph(previous: &Row, next: &Row, pitches: &[LinePitch]) -> bool {
    if !same_size(previous, next) {
        return true;
    }
    let em = pair_em(previous, next);
    let pitch = next.center - previous.center;
    let indent = next.left - previous.left;
    pitch > em * 2.2
        || indent > em * 2.
        || pitches
            .iter()
            .take_while(|line| pitch > line.step * 1.35)
            .any(|line| line.em.max(em) / line.em.min(em).max(f32::EPSILON) <= 1.3)
}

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
    matches!(
        c as u32,
        0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
    )
}

/// A bare `name.tld` is a link only for these endings, so `notes.txt` and
/// `v1.2` stay text. A scheme or `www.` makes any ending a link.
const BARE_LINK_TLDS: &[&str] = &[
    "ai", "app", "au", "be", "biz", "ca", "ch", "cn", "co", "com", "de", "dev", "edu", "es", "eu",
    "fr", "gg", "gov", "in", "info", "io", "it", "jp", "kr", "link", "me", "net", "nl", "org",
    "page", "se", "sh", "site", "so", "tech", "to", "tv", "uk", "us", "xyz",
];

pub fn single_link(text: &str) -> Option<String> {
    let trimmed = without_trailing_punctuation(text.trim());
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

/// Sentence punctuation after a link is not part of it, but a closing bracket
/// that balances one inside the link is (`/wiki/Mercury_(planet)`).
fn without_trailing_punctuation(text: &str) -> &str {
    let mut end = text.len();
    while let Some(last) = text[..end].chars().next_back() {
        let unbalanced_close = last == ')'
            && text[..end].matches(')').count() > text[..end].matches('(').count();
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '"' | '\'') || unbalanced_close {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    &text[..end]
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
