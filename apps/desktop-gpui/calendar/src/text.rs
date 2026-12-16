use std::borrow::Cow;

pub(crate) fn decode_entities(text: &str) -> Cow<'_, str> {
    if !text.contains('&') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 1..];
        let end = after
            .char_indices()
            .take(12)
            .find(|(_, c)| *c == ';')
            .map(|(i, _)| i);
        let decoded = end.and_then(|end| decode_entity(&after[..end]).map(|c| (c, end)));
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &after[end + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn decode_entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse::<u32>().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '-',
        "hellip" => '…',
        _ => return None,
    })
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn find_closing_tag(haystack: &[u8], from: usize, tag: &[u8]) -> Option<usize> {
    let mut i = from;
    while let Some(rel) = haystack[i..].iter().position(|&b| b == b'<') {
        let pos = i + rel;
        if haystack.get(pos + 1) == Some(&b'/')
            && starts_with_ignore_ascii_case(&haystack[pos + 2..], tag)
        {
            return Some(pos + 2 + tag.len());
        }
        i = pos + 1;
    }
    None
}

pub(crate) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let after_lt = &bytes[i + 1..];
            let skip_block = [
                b"style".as_slice(),
                b"script".as_slice(),
                b"head".as_slice(),
            ]
            .into_iter()
            .find(|tag| {
                starts_with_ignore_ascii_case(after_lt, tag)
                    && html[i + 1 + tag.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c == '>' || c.is_whitespace())
            });
            if let Some(tag) = skip_block {
                i = match find_closing_tag(bytes, i + 1 + tag.len(), tag) {
                    Some(pos) => pos,
                    None => bytes.len(),
                };
                if let Some(gt) = bytes[i..].iter().position(|&b| b == b'>') {
                    i += gt + 1;
                }
                continue;
            }
            let end = bytes[i..]
                .iter()
                .position(|&b| b == b'>')
                .map_or(bytes.len(), |p| i + p + 1);
            let tag = &bytes[i..end];
            if starts_with_ignore_ascii_case(tag, b"<br")
                || starts_with_ignore_ascii_case(tag, b"<p")
                || starts_with_ignore_ascii_case(tag, b"</p")
                || starts_with_ignore_ascii_case(tag, b"<div")
                || starts_with_ignore_ascii_case(tag, b"</div")
                || starts_with_ignore_ascii_case(tag, b"<li")
                || starts_with_ignore_ascii_case(tag, b"<tr")
            {
                out.push('\n');
            }
            i = end;
            continue;
        }
        let next = bytes[i..]
            .iter()
            .position(|&b| b == b'<')
            .map_or(bytes.len(), |p| i + p);
        out.push_str(&html[i..next]);
        i = next;
    }
    let decoded = decode_entities(&out).replace('\u{a0}', " ");
    let mut lines: Vec<&str> = Vec::new();
    for line in decoded.lines().map(str::trim_end) {
        if line.trim().is_empty() && lines.last().is_none_or(|l| l.trim().is_empty()) {
            continue;
        }
        lines.push(line);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

pub(crate) fn looks_like_html(text: &str) -> bool {
    const TAGS: [&[u8]; 9] = [
        b"<html", b"<body", b"<div", b"<p>", b"<p ", b"<br", b"<a ", b"<span", b"<table",
    ];
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        let pos = i + rel;
        let rest = &bytes[pos..];
        if TAGS
            .iter()
            .any(|tag| starts_with_ignore_ascii_case(rest, tag))
        {
            return true;
        }
        i = pos + 1;
    }
    false
}

pub(crate) fn normalize_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut space = false;
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        } else {
            space = true;
        }
    }
    out
}

pub(crate) fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}
