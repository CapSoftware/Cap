/// Boxes are in pixels of the captured image, origin at the top-left, so
/// horizontal and vertical distances compare on one scale.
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

#[derive(Clone, Debug, PartialEq)]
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recognized {
    pub lines: Vec<TextLine>,
    pub codes: Vec<Code>,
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

    pub fn is_link(&self) -> bool {
        matches!(self, Self::Link(_) | Self::CodeLink(_))
    }
}

/// Text wins over codes: a QR code with a caption copies the caption. A code's
/// payload is copied as decoded, never trimmed of punctuation.
pub fn clip_for(found: &Recognized, keep_line_breaks: bool, detect_links: bool) -> Option<Clip> {
    let text = format_lines(&found.lines, keep_line_breaks);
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
