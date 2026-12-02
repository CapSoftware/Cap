//! File name templates for saved screenshots.
//!
//! A template is plain text with `%` codes, for example
//! `Cap %y-%m-%d at %H.%M.%S`. `%%` is a literal percent sign, and an unknown
//! code is kept as written so a typo shows up in the preview.

use chrono::{DateTime, Datelike, FixedOffset, Timelike};

pub const DEFAULT_TEMPLATE: &str = "Cap %y-%m-%d at %H.%M.%S";

/// Longest name we write, in bytes, before the suffix and extension. Leaves
/// room under the 255-byte file name limit every supported file system has.
const MAX_NAME_BYTES: usize = 200;

/// Length of the `%r` run.
pub const RANDOM_LEN: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Year,
    Month,
    MonthName,
    Day,
    Weekday,
    Hour,
    Minutes,
    Seconds,
    AmPm,
    Random,
    WindowTitle,
    AppName,
    Increment,
}

impl Token {
    /// Chip order in the editor: the date and time, then the rest.
    pub const ALL: [Self; 13] = [
        Self::Year,
        Self::Month,
        Self::MonthName,
        Self::Day,
        Self::Weekday,
        Self::Hour,
        Self::Minutes,
        Self::Seconds,
        Self::AmPm,
        Self::Random,
        Self::WindowTitle,
        Self::AppName,
        Self::Increment,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Year => "%y",
            Self::Month => "%m",
            Self::MonthName => "%n",
            Self::Day => "%d",
            Self::Weekday => "%w",
            Self::Hour => "%H",
            Self::Minutes => "%M",
            Self::Seconds => "%S",
            Self::AmPm => "%p",
            Self::Random => "%r",
            Self::WindowTitle => "%t",
            Self::AppName => "%a",
            Self::Increment => "%i",
        }
    }

    fn from_char(c: char) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|token| c.is_ascii() && token.code().as_bytes()[1] == c as u8)
    }
}

/// Everything a name can draw on besides the template itself.
#[derive(Clone, Debug)]
pub struct NameInputs<'a> {
    /// Capture time, already in the zone the name is written in.
    pub time: DateTime<FixedOffset>,
    pub window_title: &'a str,
    pub app_name: &'a str,
    pub increment: u64,
    pub random: &'a str,
}

pub fn uses_token(template: &str, token: Token) -> bool {
    let mut chars = template.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            match chars.next() {
                Some(next) if Token::from_char(next) == Some(token) => return true,
                _ => {}
            }
        }
    }
    false
}

/// The template with every code filled in. Not yet a valid file name: see
/// [`file_stem`].
pub fn expand(template: &str, inputs: &NameInputs<'_>) -> String {
    let twelve_hour = uses_token(template, Token::AmPm);
    let time = inputs.time;
    let mut out = String::with_capacity(template.len() + 16);
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(&next) = chars.peek() else {
            out.push('%');
            continue;
        };
        if next == '%' {
            chars.next();
            out.push('%');
            continue;
        }
        let Some(token) = Token::from_char(next) else {
            out.push('%');
            continue;
        };
        chars.next();
        match token {
            Token::Year => out.push_str(&format!("{:04}", time.year())),
            Token::Month => out.push_str(&format!("{:02}", time.month())),
            Token::MonthName => out.push_str(&time.format("%B").to_string()),
            Token::Day => out.push_str(&format!("{:02}", time.day())),
            Token::Weekday => out.push_str(&time.format("%A").to_string()),
            Token::Hour => {
                let hour = if twelve_hour {
                    time.hour12().1
                } else {
                    time.hour()
                };
                out.push_str(&format!("{hour:02}"));
            }
            Token::Minutes => out.push_str(&format!("{:02}", time.minute())),
            Token::Seconds => out.push_str(&format!("{:02}", time.second())),
            Token::AmPm => out.push_str(if time.hour12().0 { "PM" } else { "AM" }),
            Token::Random => out.push_str(inputs.random),
            Token::WindowTitle => out.push_str(inputs.window_title),
            Token::AppName => out.push_str(inputs.app_name),
            Token::Increment => out.push_str(&inputs.increment.to_string()),
        }
    }
    out
}

/// Characters no supported file system takes, or that break a path on one of
/// them.
fn is_illegal(c: char) -> bool {
    matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
}

/// What can never be in a name, whatever the setting says.
fn is_never_allowed(c: char) -> bool {
    c == '/' || c == '\\' || c == '\0' || c.is_control()
}

/// A file name stem from an expanded template. With `remove_illegal` every
/// character a file system rejects is dropped; without it only path
/// separators and control characters are, swapped for `-`. Either way the
/// result is trimmed, length-capped and never empty.
pub fn file_stem(expanded: &str, remove_illegal: bool) -> String {
    let mut name = String::with_capacity(expanded.len());
    for c in expanded.chars() {
        if remove_illegal {
            if !is_illegal(c) {
                name.push(c);
            }
        } else if is_never_allowed(c) {
            name.push('-');
        } else {
            name.push(c);
        }
    }
    if remove_illegal {
        name = collapse_spaces(&name);
    }
    // Windows drops trailing dots and spaces, and a leading dot hides the
    // file on macOS and Linux.
    let mut name = name
        .trim_matches(|c: char| c.is_whitespace() || c == '.')
        .to_string();
    truncate_to_bytes(&mut name, MAX_NAME_BYTES);
    let name = name.trim_end_matches(|c: char| c.is_whitespace() || c == '.');
    if name.is_empty() || is_reserved_windows_name(name) {
        format!("Cap {name}").trim().to_string()
    } else {
        name.to_string()
    }
}

fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = false;
    for c in text.chars() {
        if c == ' ' {
            if !last_space {
                out.push(c);
            }
            last_space = true;
        } else {
            out.push(c);
            last_space = false;
        }
    }
    out
}

fn truncate_to_bytes(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn is_reserved_windows_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit())
}

/// `@2x` for a capture taken at twice the screen's point size (or `@3x`),
/// nothing at 1x or when the image was scaled back down.
pub fn retina_suffix(scale: f64, add_suffix: bool, scaled_to_1x: bool) -> String {
    if !add_suffix || scaled_to_1x {
        return String::new();
    }
    let factor = scale.round();
    if factor >= 2. {
        format!("@{}x", factor as u32)
    } else {
        String::new()
    }
}

/// Six letters and digits for `%r`.
pub fn random_characters() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; RANDOM_LEN];
    if getrandom::getrandom(&mut bytes).is_err() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = (seed >> (i * 8)) as u8;
        }
    }
    bytes
        .iter()
        .map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn inputs(hour: u32) -> NameInputs<'static> {
        NameInputs {
            time: FixedOffset::east_opt(0)
                .unwrap()
                .with_ymd_and_hms(2026, 8, 4, hour, 5, 9)
                .unwrap(),
            window_title: "Inbox: Mail",
            app_name: "Mail",
            increment: 7,
            random: "aB3dE9",
        }
    }

    #[test]
    fn default_template_matches_the_reference_shape() {
        assert_eq!(
            expand(DEFAULT_TEMPLATE, &inputs(13)),
            "Cap 2026-08-04 at 13.05.09"
        );
    }

    #[test]
    fn every_token_expands() {
        let all: String = Token::ALL.iter().map(|t| t.code()).collect::<Vec<_>>().join(" ");
        assert_eq!(
            expand(&all, &inputs(13)),
            "2026 08 August 04 Tuesday 01 05 09 PM aB3dE9 Inbox: Mail Mail 7"
        );
    }

    #[test]
    fn hour_is_24h_unless_am_pm_is_in_the_template() {
        assert_eq!(expand("%H", &inputs(0)), "00");
        assert_eq!(expand("%H", &inputs(23)), "23");
        assert_eq!(expand("%H %p", &inputs(0)), "12 AM");
        assert_eq!(expand("%H %p", &inputs(12)), "12 PM");
        assert_eq!(expand("%H%p", &inputs(23)), "11PM");
    }

    #[test]
    fn literal_percent_and_unknown_codes_stay() {
        assert_eq!(expand("100%% %q %", &inputs(1)), "100% %q %");
        assert!(!uses_token("%%p", Token::AmPm));
        assert!(uses_token("x %p", Token::AmPm));
        assert!(uses_token("%i", Token::Increment));
    }

    #[test]
    fn utc_and_local_differ_by_the_offset() {
        let utc = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 23, 30, 0).unwrap();
        let plus_two = utc.with_timezone(&FixedOffset::east_opt(2 * 3600).unwrap());
        let mut local = inputs(0);
        local.time = plus_two;
        assert_eq!(expand(DEFAULT_TEMPLATE, &local), "Cap 2026-01-02 at 01.30.00");
        local.time = utc.fixed_offset();
        assert_eq!(expand(DEFAULT_TEMPLATE, &local), "Cap 2026-01-01 at 23.30.00");
    }

    #[test]
    fn illegal_characters_are_removed_when_asked() {
        assert_eq!(file_stem("a/b\\c:d*e?f\"g<h>i|j", true), "abcdefghij");
        assert_eq!(file_stem("Inbox: Mail  (2)", true), "Inbox Mail (2)");
        assert_eq!(file_stem("tab\there", true), "tabhere");
    }

    #[test]
    fn without_removal_only_separators_and_controls_change() {
        assert_eq!(file_stem("Inbox: Mail/Work", false), "Inbox: Mail-Work");
        assert_eq!(file_stem("a\\b?", false), "a-b?");
    }

    #[test]
    fn names_are_trimmed_capped_and_never_empty() {
        assert_eq!(file_stem("  ..hidden. ", true), "hidden");
        assert_eq!(file_stem("///", true), "Cap");
        assert_eq!(file_stem("", false), "Cap");
        assert_eq!(file_stem("CON", true), "Cap CON");
        assert_eq!(file_stem("com1", true), "Cap com1");
        assert_eq!(file_stem("Console", true), "Console");
        let long = "é".repeat(300);
        let stem = file_stem(&long, true);
        assert!(stem.len() <= MAX_NAME_BYTES);
        assert!(stem.chars().all(|c| c == 'é'));
    }

    #[test]
    fn retina_suffix_follows_scale_and_settings() {
        assert_eq!(retina_suffix(2.0, true, false), "@2x");
        assert_eq!(retina_suffix(3.0, true, false), "@3x");
        assert_eq!(retina_suffix(1.0, true, false), "");
        assert_eq!(retina_suffix(1.25, true, false), "");
        assert_eq!(retina_suffix(2.0, false, false), "");
        assert_eq!(retina_suffix(2.0, true, true), "");
    }

    #[test]
    fn random_characters_are_alphanumeric() {
        let random = random_characters();
        assert_eq!(random.len(), RANDOM_LEN);
        assert!(random.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
