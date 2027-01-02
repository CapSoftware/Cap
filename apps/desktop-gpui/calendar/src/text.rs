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

fn tag_end(tag: &str) -> usize {
    enum State {
        TagName,
        BeforeAttribute,
        AttributeName,
        BeforeValue,
        Unquoted,
        Quoted(u8),
    }
    use State::*;

    let mut state = TagName;
    for (i, b) in tag.bytes().enumerate() {
        state = match (state, b) {
            (Quoted(q), _) if b == q => BeforeAttribute,
            (Quoted(q), _) => Quoted(q),
            (_, b'>') => return i + 1,
            (BeforeValue, b'\'' | b'"') => Quoted(b),
            (AttributeName, b'=') => BeforeValue,
            (pending @ (AttributeName | BeforeValue), _) if b.is_ascii_whitespace() => pending,
            (_, _) if b.is_ascii_whitespace() => BeforeAttribute,
            (BeforeValue | Unquoted, _) => Unquoted,
            (_, b'/') => BeforeAttribute,
            (TagName, _) => TagName,
            _ => AttributeName,
        };
    }
    tag.len()
}

fn comment_end(body: &str) -> usize {
    for (i, _) in body.match_indices('>') {
        let prefix = &body[..i];
        if matches!(prefix, "" | "-") || prefix.ends_with("--") || prefix.ends_with("--!") {
            return i + 1;
        }
    }
    body.len()
}

pub(crate) fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len() / 2);
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(body) = html[i..].strip_prefix("<!--") {
                i += 4 + comment_end(body);
                continue;
            }
            if !bytes
                .get(i + 1)
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'/' | b'!' | b'?'))
            {
                out.push('<');
                i += 1;
                continue;
            }
            let skip_block = ["style", "script", "head"].into_iter().find(|tag| {
                lower[i + 1..].starts_with(tag)
                    && lower[i + 1 + tag.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c == '>' || c.is_whitespace())
            });
            if let Some(tag) = skip_block {
                let close = format!("</{tag}");
                i = match lower[i..].find(&close) {
                    Some(pos) => i + pos + close.len(),
                    None => bytes.len(),
                };
                if let Some(gt) = lower[i..].find('>') {
                    i += gt + 1;
                }
                continue;
            }
            let end = i + tag_end(&html[i..]);
            let tag = &lower[i..end];
            if tag.starts_with("<br")
                || tag.starts_with("<p")
                || tag.starts_with("</p")
                || tag.starts_with("<div")
                || tag.starts_with("</div")
                || tag.starts_with("<li")
                || tag.starts_with("<tr")
            {
                out.push('\n');
            }
            i = end;
            continue;
        }
        let next = lower[i..].find('<').map_or(bytes.len(), |p| i + p);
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
    let lower = text.to_ascii_lowercase();
    [
        "<html", "<body", "<div", "<p>", "<p ", "<br", "<a ", "<span", "<table",
    ]
    .iter()
    .any(|t| lower.contains(t))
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

#[cfg(test)]
mod tests {
    use super::html_to_text;

    #[test]
    fn keeps_comparisons_and_skips_quoted_attributes_and_outlook_comments() {
        assert_eq!(
            html_to_text(
                r#"<p title="a > b" data-label='私 > you'>Join &amp; discuss 2 < 3</p><!-- <b>hidden</b> --><div>Next</div>"#
            ),
            "Join & discuss 2 < 3\n\nNext"
        );
        assert_eq!(
            html_to_text("<b>Budget</b> < 500 &amp; tax"),
            "Budget < 500 & tax"
        );
    }

    #[test]
    fn only_quotes_at_the_start_of_an_attribute_value_protect_angle_brackets() {
        for tag in [
            "<p title=O'Reilly>",
            r#"<p title=6"wide>"#,
            r#"<p title=O'Reilly data-info = 'x > y'>"#,
            r#"<p data-url=example.com/?q='abc title = "a > b">"#,
        ] {
            assert_eq!(
                html_to_text(&format!("{tag}Join here</p>")),
                "Join here",
                "{tag}"
            );
        }
    }

    #[test]
    fn invitation_text_resumes_after_the_first_comment_terminator() {
        for comment in ["<!-- note --!>", "<!-->", "<!--->", "<!-- <b>私</b> -->"] {
            let body = format!("{comment}<p>Join here</p><!-- later -->");
            assert_eq!(html_to_text(&body), "Join here", "{comment}");
        }
        assert_eq!(
            html_to_text("Visible<!-- a > b <p>still hidden</p>"),
            "Visible"
        );
    }
}
