use serde_json::json;

use super::format::{Code, Recognized, TextLine, format_lines, single_link};
use super::*;

/// A line at row `row` of a page set in 16 px type (20 px boxes) with 30 px
/// leading, as wide as its text at that size.
fn line(text: &str, x: f32, row: f32) -> TextLine {
    let ems: f32 = text
        .chars()
        .map(|c| {
            if c.is_whitespace() {
                0.3
            } else if c.len_utf8() > 2 {
                1.
            } else {
                0.5
            }
        })
        .sum();
    TextLine::new(text, x, row * 30., ems * 16., 20.)
}

fn paragraphs() -> Vec<TextLine> {
    vec![
        line("Cap records your screen and", 40., 0.),
        line("keeps every frame sharp.", 40., 1.),
        line("Screenshots copy in one", 40., 3.),
        line("click.", 40., 4.),
    ]
}

#[test]
fn line_breaks_are_kept_and_paragraphs_are_separated() {
    assert_eq!(
        format_lines(&paragraphs(), true),
        "Cap records your screen and\nkeeps every frame sharp.\n\nScreenshots copy in one\nclick."
    );
}

#[test]
fn without_line_breaks_each_paragraph_is_one_line() {
    assert_eq!(
        format_lines(&paragraphs(), false),
        "Cap records your screen and keeps every frame sharp.\n\nScreenshots copy in one click."
    );
}

#[test]
fn reading_order_comes_from_position_not_from_the_recogniser() {
    let mut lines = paragraphs();
    lines.reverse();
    assert_eq!(
        format_lines(&lines, true),
        format_lines(&paragraphs(), true)
    );
}

#[test]
fn indented_lines_are_left_aligned() {
    let lines = vec![line("first line", 40., 0.), line("second line", 40., 1.)];
    let indented = vec![line("first line", 40., 0.), line("second line", 52., 1.)];
    assert_eq!(format_lines(&indented, true), format_lines(&lines, true));
    assert!(!format_lines(&indented, true).contains("  "));
}

#[test]
fn pieces_on_one_baseline_join_left_to_right() {
    let lines = vec![
        TextLine::new("Total", 600., 100., 100., 20.),
        TextLine::new("Price", 100., 101., 100., 20.),
    ];
    assert_eq!(format_lines(&lines, true), "Price Total");
}

/// The indent is judged against the text size in pixels, whatever the
/// selection's shape: a narrow, tall capture once broke paragraphs on a few
/// pixels of jitter, and a wide one missed real indents.
#[test]
fn an_indent_is_measured_against_the_text_size() {
    for (shift, breaks) in [(8., false), (16., false), (40., true)] {
        let lines = vec![line("first line", 40., 0.), line("second line", 40. + shift, 1.)];
        assert_eq!(
            format_lines(&lines, false).contains("\n\n"),
            breaks,
            "shift {shift}"
        );
    }
}

/// Vision's boxes for the parity page's "Sample text" card on an M4 mini,
/// macOS 27 (`proof/E`): the two body lines are the same 16 px font, but their
/// boxes are 24.4 and 18 px tall.
#[test]
fn a_heading_and_a_wrapped_paragraph_from_real_vision_boxes() {
    let selection_into_the_next_card = vec![
        TextLine::new("Sample text", 17.8, 37.0, 140.3, 26.0),
        TextLine::new(
            "The quick brown fox jumps over the lazy dog. Pack my box with five",
            20.6,
            81.2,
            483.3,
            24.4,
        ),
        TextLine::new(
            "dozen liquor jugs. Sphinx of black quartz, judge my vow.",
            18.0,
            110.0,
            402.0,
            18.0,
        ),
        TextLine::new("S", 600.0, 38.0, 18.0, 20.0),
    ];
    assert_eq!(
        format_lines(&selection_into_the_next_card, false),
        "Sample text S\n\nThe quick brown fox jumps over the lazy dog. Pack my box with five dozen liquor jugs. Sphinx of black quartz, judge my vow."
    );
    let card_only = vec![
        TextLine::new("Sample text", 17.8, 44.3, 140.4, 26.6),
        TextLine::new(
            "The quick brown fox jumps over the lazy dog. Pack my box with five",
            20.0,
            92.0,
            480.0,
            18.0,
        ),
        TextLine::new(
            "dozen liquor jugs. Sphinx of black quartz, judge my vow.",
            18.0,
            116.0,
            402.0,
            20.0,
        ),
    ];
    assert_eq!(
        format_lines(&card_only, false),
        "Sample text\n\nThe quick brown fox jumps over the lazy dog. Pack my box with five dozen liquor jugs. Sphinx of black quartz, judge my vow."
    );
    assert_eq!(
        format_lines(&card_only, true),
        "Sample text\n\nThe quick brown fox jumps over the lazy dog. Pack my box with five\ndozen liquor jugs. Sphinx of black quartz, judge my vow."
    );
}

/// Footnotes set small and tight under body text keep their own spacing: the
/// body lines are judged against body spacing, not the footnotes'.
#[test]
fn tightly_set_footnotes_do_not_split_body_paragraphs() {
    let footnote = |text: &str, y: f32| {
        let ems: f32 = text
            .chars()
            .map(|c| if c.is_whitespace() { 0.3 } else { 0.5 })
            .sum();
        TextLine::new(text, 40., y, ems * 10., 12.)
    };
    let lines = vec![
        line("Cap records your screen and", 40., 0.),
        line("keeps every frame sharp when", 40., 1.),
        line("you export or share it.", 40., 2.),
        footnote("1. Measured on an M4 mini.", 120.),
        footnote("2. Exports use the GPU.", 132.),
    ];
    assert_eq!(
        format_lines(&lines, false),
        "Cap records your screen and keeps every frame sharp when you export or share it.\n\n1. Measured on an M4 mini. 2. Exports use the GPU."
    );
}

#[test]
fn a_word_hyphenated_across_lines_is_mended_when_joined() {
    let lines = vec![line("screen re-", 40., 0.), line("cording", 40., 1.)];
    assert_eq!(format_lines(&lines, false), "screen recording");
    assert_eq!(format_lines(&lines, true), "screen re-\ncording");
    let compound = vec![line("well-", 40., 0.), line("Known", 40., 1.)];
    assert_eq!(format_lines(&compound, false), "well- Known");
}

#[test]
fn cjk_lines_join_without_a_space() {
    let lines = vec![line("画面を録画して", 40., 0.), line("共有します", 40., 1.)];
    assert_eq!(format_lines(&lines, false), "画面を録画して共有します");
}

#[test]
fn a_heading_starts_its_own_paragraph() {
    let lines = vec![
        TextLine::new("Release notes", 40., 0., 500., 40.),
        line("Faster exports.", 40., 1.6),
        line("Sharper text.", 40., 2.6),
    ];
    assert_eq!(
        format_lines(&lines, false),
        "Release notes\n\nFaster exports. Sharper text."
    );
}

#[test]
fn blank_and_empty_input_gives_nothing() {
    assert_eq!(format_lines(&[], true), "");
    assert_eq!(format_lines(&[line("   ", 40., 0.)], true), "");
    assert_eq!(clip_for(&Recognized::default(), true, true), None);
}

#[test]
fn links_are_detected_only_when_the_text_is_one_link() {
    assert_eq!(
        single_link("https://cap.so/download"),
        Some("https://cap.so/download".into())
    );
    assert_eq!(
        single_link("  http://localhost:3000/a?b=c#d  "),
        Some("http://localhost:3000/a?b=c#d".into())
    );
    assert_eq!(single_link("cap.so"), Some("https://cap.so".into()));
    assert_eq!(
        single_link("www.example.org/pricing."),
        Some("https://www.example.org/pricing".into())
    );
    assert_eq!(
        single_link("mailto:hello@cap.so"),
        Some("mailto:hello@cap.so".into())
    );
    assert_eq!(
        single_link("https://en.wikipedia.org/wiki/Mercury_(planet)"),
        Some("https://en.wikipedia.org/wiki/Mercury_(planet)".into())
    );
    assert_eq!(
        single_link("https://en.wikipedia.org/wiki/Mercury_(planet))."),
        Some("https://en.wikipedia.org/wiki/Mercury_(planet)".into())
    );
    assert_eq!(single_link("cap.so)"), Some("https://cap.so".into()));
    assert_eq!(single_link("notes.txt"), None);
    assert_eq!(single_link("v1.2"), None);
    assert_eq!(single_link("visit cap.so today"), None);
    assert_eq!(single_link("https://"), None);
    assert_eq!(single_link("cap.so\nhttps://x.com"), None);
    assert_eq!(single_link(""), None);
}

#[test]
fn a_lone_link_is_copied_as_a_link_only_when_detect_links_is_on() {
    let found = Recognized {
        lines: vec![line("https://cap.so", 40., 0.)],
        codes: Vec::new(),
        transcript: false,
    };
    assert_eq!(
        clip_for(&found, true, true),
        Some(Clip::Link("https://cap.so".into()))
    );
    assert_eq!(
        clip_for(&found, true, false),
        Some(Clip::Text("https://cap.so".into()))
    );
}

#[test]
fn a_qr_code_alone_copies_its_link_and_offers_to_open_it() {
    let found = Recognized {
        lines: Vec::new(),
        codes: vec![Code::new("https://cap.so/s/abc")],
        transcript: false,
    };
    let clip = clip_for(&found, false, true).unwrap();
    assert_eq!(clip, Clip::CodeLink("https://cap.so/s/abc".into()));
    assert_eq!(
        clip_for(&found, false, false),
        Some(Clip::CodeLink("https://cap.so/s/abc".into()))
    );
}

#[test]
fn a_code_payload_is_copied_exactly_as_decoded() {
    for payload in ["https://cap.so/a?b=c.", "https://cap.so/s/(abc)!"] {
        let found = Recognized {
            lines: Vec::new(),
            codes: vec![Code::new(payload)],
            transcript: false,
        };
        assert_eq!(
            clip_for(&found, false, true),
            Some(Clip::CodeLink(payload.into())),
            "{payload}"
        );
    }
}

#[test]
fn text_in_the_selection_wins_over_a_code() {
    let found = Recognized {
        lines: vec![line("QR code", 40., 0.)],
        codes: vec![Code::new("https://cap.so/s/abc")],
        transcript: false,
    };
    assert_eq!(
        clip_for(&found, false, true),
        Some(Clip::Text("QR code".into()))
    );
}

#[test]
fn a_code_that_is_not_a_link_copies_as_text() {
    for payload in ["4006381333931", "WIFI:S:cap;T:WPA;P:secret;;", "cap.so"] {
        let found = Recognized {
            lines: Vec::new(),
            codes: vec![Code::new(payload)],
            transcript: false,
        };
        assert_eq!(
            clip_for(&found, false, true),
            Some(Clip::Text(payload.into())),
            "{payload}"
        );
    }
    let two = Recognized {
        lines: Vec::new(),
        codes: vec![Code::new("one"), Code::new("https://two.com")],
        transcript: false,
    };
    assert_eq!(
        clip_for(&two, false, true),
        Some(Clip::Text("one\nhttps://two.com".into()))
    );
}

#[test]
fn a_language_the_locale_database_cannot_name_falls_back_to_its_language() {
    let echoes_the_code = |code: &str| match code {
        "vi" => Some("Vietnamese".to_string()),
        other => Some(other.to_string()),
    };
    assert_eq!(
        resolve_language_name("vi-VT", echoes_the_code),
        "Vietnamese"
    );

    let keeps_the_bare_region = |code: &str| match code {
        "vi" => Some("Vietnamese".to_string()),
        _ => Some("Vietnamese (VT)".to_string()),
    };
    assert_eq!(
        resolve_language_name("vi-VT", keeps_the_bare_region),
        "Vietnamese"
    );

    assert_eq!(resolve_language_name("vi-VT", |_| None), "Vietnamese");
    assert_eq!(
        resolve_language_name("zh-Hant", |_| Some(String::new())),
        "Chinese"
    );
}

#[test]
fn a_language_the_locale_database_names_keeps_that_name() {
    let names = |code: &str| match code {
        "en-US" => Some("English (United States)".to_string()),
        "zh-Hans" => Some("Chinese, Simplified".to_string()),
        "ars-SA" => Some("Arabic, Najdi (Saudi Arabia)".to_string()),
        _ => None,
    };
    assert_eq!(
        resolve_language_name("en-US", names),
        "English (United States)"
    );
    assert_eq!(
        resolve_language_name("zh-Hans", names),
        "Chinese, Simplified"
    );
    assert_eq!(
        resolve_language_name("ars-SA", names),
        "Arabic, Najdi (Saudi Arabia)"
    );
}

/// Every code Vision's accurate recognizer has listed, on macOS 15 and 27.
const KNOWN_VISION_LANGUAGES: &[&str] = &[
    "en-US", "fr-FR", "it-IT", "de-DE", "es-ES", "pt-BR", "zh-Hans", "zh-Hant", "yue-Hans",
    "yue-Hant", "ko-KR", "ja-JP", "ru-RU", "uk-UA", "th-TH", "vi-VT", "ar-SA", "ars-SA", "tr-TR",
    "id-ID", "cs-CZ", "da-DK", "nl-NL", "no-NO", "nn-NO", "nb-NO", "ms-MY", "pl-PL", "ro-RO",
    "sv-SE", "fi-FI", "hi-IN", "mr-IN",
];

#[test]
fn every_known_recognition_language_has_a_name_without_the_locale_database() {
    for code in KNOWN_VISION_LANGUAGES {
        let name = resolve_language_name(code, |_| None);
        assert!(names_the_code(code, &name), "{code} falls back to {name:?}");
    }
}

#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
#[test]
fn every_recognition_language_shows_a_name_in_alphabetical_order() {
    let options = language_options();
    for (code, name) in &options {
        assert!(names_the_code(code, name), "{code} is listed as {name:?}");
    }
    for pair in options.windows(2) {
        assert_ne!(
            compare_names(&pair[0].1, &pair[1].1),
            std::cmp::Ordering::Greater,
            "{:?} is listed before {:?}",
            pair[0].1,
            pair[1].1
        );
    }
    let mut codes: Vec<&str> = options.iter().map(|(code, _)| code.as_str()).collect();
    codes.sort_unstable();
    let mut listed: Vec<&str> = language_codes().iter().map(String::as_str).collect();
    listed.sort_unstable();
    assert_eq!(codes, listed);
}

#[test]
fn settings_default_to_joined_lines_detected_links_and_any_language() {
    let defaults = Settings::default();
    assert!(!defaults.keep_line_breaks);
    assert!(defaults.detect_links);
    assert_eq!(defaults.language, None);
    // Nothing stored yet: an update changes nothing for existing users.
    assert_eq!(Settings::from_map(&serde_json::Map::new()), defaults);
}

#[test]
fn settings_read_back_what_was_stored() {
    let stored = json!({
        KEEP_LINE_BREAKS_KEY: true,
        DETECT_LINKS_KEY: false,
        LANGUAGE_KEY: "fr-FR",
    });
    let settings = Settings::from_map(stored.as_object().unwrap());
    assert_eq!(
        settings,
        Settings {
            keep_line_breaks: true,
            detect_links: false,
            language: Some("fr-FR".into()),
        }
    );
    let cleared = json!({ LANGUAGE_KEY: null, KEEP_LINE_BREAKS_KEY: "yes", DETECT_LINKS_KEY: 1 });
    assert_eq!(
        Settings::from_map(cleared.as_object().unwrap()),
        Settings::default()
    );
    let blank = json!({ LANGUAGE_KEY: "  " });
    assert_eq!(Settings::from_map(blank.as_object().unwrap()).language, None);
}

#[test]
fn the_line_break_shortcuts_override_the_setting() {
    let off = Settings::default();
    let on = Settings {
        keep_line_breaks: true,
        ..Settings::default()
    };
    assert!(!LineBreaks::FromSettings.keep(&off));
    assert!(LineBreaks::FromSettings.keep(&on));
    assert!(LineBreaks::Keep.keep(&off));
    assert!(!LineBreaks::Remove.keep(&on));
}

#[test]
fn a_pending_capture_is_handed_out_once_and_can_be_cancelled() {
    set_pending(None);
    set_pending(Some(LineBreaks::Remove));
    assert!(is_pending());
    assert_eq!(take_pending(), Some(LineBreaks::Remove));
    assert!(!is_pending());
    assert_eq!(take_pending(), None);
    set_pending(Some(LineBreaks::Keep));
    cancel_pending();
    assert_eq!(take_pending(), None);
}

/// Real Vision on the CI Mac: text drawn by the screenshot exporter comes back
/// as text, in reading order, with the settings applied.
#[cfg(target_os = "macos")]
#[test]
fn vision_reads_rendered_text_from_an_image_file() {
    use cap_project::{Annotation, AnnotationType, ProjectConfiguration};

    let (width, height) = (1200u32, 400u32);
    let text = |id: &str, y: f64, words: &str| Annotation {
        id: id.into(),
        annotation_type: AnnotationType::Text,
        x: 40.,
        y,
        width: 1100.,
        height: 48.,
        stroke_color: "#000000".into(),
        stroke_width: 0.,
        fill_color: "transparent".into(),
        opacity: 1.,
        rotation: 0.,
        text: Some(words.into()),
        mask_type: None,
        mask_level: None,
        points: None,
        style: None,
    };
    let config = ProjectConfiguration {
        annotations: vec![
            text("a", 40., "Cap records your screen"),
            text("b", 100., "and keeps every frame sharp"),
            text("c", 260., "https://cap.so"),
        ],
        ..ProjectConfiguration::default()
    };
    let raw = crate::screenshot_export::RawFrame {
        rgba: vec![255; (width * height * 4) as usize],
        width,
        height,
        base_width: width,
        base_height: height,
    };
    let out = crate::screenshot_export::composite(&raw, &config);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("text.png");
    image::RgbaImage::from_raw(out.width, out.height, out.rgba)
        .unwrap()
        .save(&path)
        .unwrap();

    let settings = Settings {
        keep_line_breaks: true,
        ..Settings::default()
    };
    let clip = clip_from_file_with(&path, &settings).unwrap().unwrap().clip;
    let copied = clip.text().to_lowercase();
    assert!(copied.contains("records your screen"), "{copied:?}");
    assert!(copied.contains("every frame sharp"), "{copied:?}");
    assert!(copied.contains("cap.so"), "{copied:?}");
    let first = copied.find("records").unwrap();
    let second = copied.find("frame").unwrap();
    assert!(first < second, "{copied:?}");

    let joined = clip_from_file_with(
        &path,
        &Settings {
            keep_line_breaks: false,
            ..settings
        },
    )
    .unwrap()
    .unwrap()
    .clip;
    assert!(
        joined.text().lines().count() < clip.text().lines().count(),
        "{:?} vs {:?}",
        joined.text(),
        clip.text()
    );
}

#[test]
fn words_are_counted_the_way_a_reader_counts_them() {
    use super::format::word_count;
    assert_eq!(word_count(""), 0);
    assert_eq!(word_count("The quick brown fox."), 4);
    assert_eq!(word_count("well-known  don't\n\n42 — https://cap.so"), 4);
    assert_eq!(word_count("日本語のテキスト"), 8);
    assert_eq!(word_count("中文 text"), 3);
    assert_eq!(word_count("한국어 문장"), 2);
}

fn found(lines: Vec<TextLine>, keep_line_breaks: bool) -> super::Found {
    super::Found {
        recognized: Recognized {
            lines,
            codes: Vec::new(),
            transcript: false,
        },
        keep_line_breaks,
        detect_links: true,
    }
}

fn clipboard_text(cx: &mut gpui::TestAppContext) -> Option<String> {
    cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

#[test]
fn a_link_from_a_code_is_offered_unless_asking_is_off() {
    let code = Clip::CodeLink("https://cap.so/download".into());
    assert_eq!(offered_link(&code, false), Some("https://cap.so/download"));
    assert_eq!(offered_link(&code, true), None);
    let typed = Clip::Link("https://cap.so".into());
    assert_eq!(offered_link(&typed, false), None);
    assert_eq!(offered_link(&Clip::Text("cap.so".into()), false), None);
}

#[test]
fn the_layout_switch_shows_only_when_the_layouts_differ() {
    use super::toast::Copied;
    let wrapped = Copied {
        found: found(
            vec![line("first line", 0., 0.), line("second line", 0., 1.)],
            false,
        ),
        before: None,
    };
    assert!(wrapped.can_switch());
    let single = Copied {
        found: found(vec![line("one line only", 0., 0.)], false),
        before: None,
    };
    assert!(!single.can_switch());
}

#[gpui::test]
fn the_switch_recopies_the_text_and_undo_puts_back_the_clipboard(cx: &mut gpui::TestAppContext) {
    use super::toast::{Copied, put_back, switch_layout};
    cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into())));
    let before = cx.update(|cx| cx.read_from_clipboard());
    let mut copied = Copied {
        found: found(
            vec![line("first line", 0., 0.), line("second line", 0., 1.)],
            false,
        ),
        before,
    };
    cx.update(|cx| super::write_clip(&copied.found.clip().unwrap(), cx).unwrap());
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("first line second line")
    );

    cx.update(|cx| switch_layout(&mut copied, true, cx).unwrap());
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("first line\nsecond line")
    );
    cx.update(|cx| switch_layout(&mut copied, false, cx).unwrap());
    assert_eq!(
        clipboard_text(cx).as_deref(),
        Some("first line second line")
    );

    cx.update(|cx| put_back(copied.before.clone(), cx));
    assert_eq!(clipboard_text(cx).as_deref(), Some("before"));
    cx.update(|cx| put_back(None, cx));
    assert_eq!(clipboard_text(cx).unwrap_or_default(), "");
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds {
        origin: gpui::point(gpui::px(x), gpui::px(y)),
        size: gpui::size(gpui::px(width), gpui::px(height)),
    }
}

#[test]
fn the_toast_sits_by_the_selection_and_stays_on_screen() {
    use super::toast::place;
    let screen = rect(0., 25., 1920., 1055.);
    let pill = gpui::size(gpui::px(200.), gpui::px(40.));
    let at = |selection| {
        let point = place(selection, screen, pill);
        (f32::from(point.x), f32::from(point.y))
    };
    // Centred under the selection.
    assert_eq!(at(rect(500., 300., 400., 100.)), (600., 410.));
    // No room below: above it.
    assert_eq!(at(rect(500., 980., 400., 90.)), (600., 930.));
    // Fills the screen: inside its bottom edge.
    assert_eq!(at(rect(0., 25., 1920., 1055.)), (860., 1030.));
    // Never past either side.
    assert_eq!(at(rect(0., 300., 60., 40.)), (0., 350.));
    assert_eq!(at(rect(1880., 300., 40., 40.)), (1720., 350.));
    // Larger than the work area: pinned to its top-left, never a panic.
    let huge = place(
        rect(500., 300., 400., 100.),
        screen,
        gpui::size(gpui::px(3000.), gpui::px(2000.)),
    );
    assert_eq!((f32::from(huge.x), f32::from(huge.y)), (0., 25.));
}

#[test]
fn english_strings_read_as_written() {
    use crate::i18n::tr::text_capture as t;
    for (actual, expected) in [
        (t::overlay_pill(), "Copy text"),
        (t::link::title(), "Found a link"),
        (t::link::open(), "Open"),
        (t::link::copy(), "Copy"),
        (t::toast::failed(), "No text found there"),
        (t::toast::copied_link(), "Copied a link"),
        (t::toast::unreadable(), "Couldn't read that area"),
        (
            t::settings::ask_before_opening_links(),
            "Ask before opening links",
        ),
        (
            t::settings::ask_before_opening_links_description(),
            "A link in a QR code offers Open and Copy. When off, the link is copied right away.",
        ),
        (t::toast::paragraphs(), "Paragraphs"),
        (t::toast::keep_lines(), "Keep lines"),
        (t::toast::undo(), "Undo"),
        (t::toast::reading(), "Reading text…"),
        (
            t::toast::initializing(),
            "Getting text recognition ready. This happens after an install or macOS update.",
        ),
        (t::settings::title(), "Copy text from screen"),
        (
            t::settings::description(),
            "How Copy Text from Screen reads a selection. Recognition runs on this device.",
        ),
        (t::settings::language(), "Language"),
        (t::settings::automatic_language(), "Detect language"),
        (t::settings::keep_line_breaks(), "Keep line breaks"),
        (
            t::settings::keep_line_breaks_description(),
            "Copy each line as it appears. When off, lines join into paragraphs.",
        ),
        (t::settings::detect_links(), "Detect links"),
        (
            t::settings::detect_links_description(),
            "When the text is a single link, copy it as a link.",
        ),
        (t::shortcuts::with_line_breaks(), "Copy text, keep lines"),
        (
            t::shortcuts::without_line_breaks(),
            "Copy text as paragraphs",
        ),
        (
            t::shortcuts::with_line_breaks_effect(),
            "copy the text in an area, keeping its line breaks",
        ),
        (
            t::shortcuts::with_line_breaks_sentence(),
            "Copy the text in an area, keeping its line breaks.",
        ),
        (
            t::shortcuts::without_line_breaks_effect(),
            "copy the text in an area as joined paragraphs",
        ),
        (
            t::shortcuts::without_line_breaks_sentence(),
            "Copy the text in an area as joined paragraphs.",
        ),
    ] {
        assert_eq!(actual, expected);
    }
    assert_eq!(t::toast::copied_words(1), "Copied 1 word");
    assert_eq!(t::toast::copied_words(42), "Copied 42 words");
}

/// Live Text joins a paragraph's lines itself, so its transcript is copied
/// line for line in both layouts: joining again would merge paragraphs.
#[cfg(target_os = "macos")]
#[test]
fn a_live_text_transcript_is_copied_as_laid_out() {
    let found = super::live_text::from_transcript(
        "\nRelease notes say exports are faster\n\n\n  Second part  \n- one\n- two\n\n",
    );
    assert!(found.transcript);
    let expected = "Release notes say exports are faster\n\nSecond part\n- one\n- two";
    for keep_line_breaks in [true, false] {
        assert_eq!(
            clip_for(&found, keep_line_breaks, true),
            Some(Clip::Text(expected.into()))
        );
    }
    assert!(super::live_text::from_transcript("").lines.is_empty());
    let link = super::live_text::from_transcript("https://cap.so");
    assert_eq!(
        clip_for(&link, false, true),
        Some(Clip::Link("https://cap.so".into()))
    );
}

#[test]
fn a_transcript_survives_the_trip_from_the_recognition_process() {
    let json = r#"{"lines":[],"codes":[]}"#;
    assert!(!serde_json::from_str::<Recognized>(json).unwrap().transcript);
}

#[cfg(target_os = "macos")]
#[test]
fn vision_reads_the_bundled_text_fixture() {
    let (reader, _writer) = std::io::pipe().unwrap();
    warm_up(reader).unwrap();
    let file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
    std::fs::write(file.path(), include_bytes!("warmup.png")).unwrap();
    let found = engine::recognize_file(file.path(), None).unwrap();
    assert!(
        found
            .lines
            .iter()
            .any(|line| line.text.to_lowercase().contains("quick brown fox")),
        "{found:?}"
    );
}

#[test]
fn recognised_text_survives_the_trip_from_the_recognition_process() {
    let found = Recognized {
        lines: vec![line("Sample text", 40., 0.), line("Second line", 40., 1.)],
        codes: vec![Code::new("https://cap.so/s/abc")],
        transcript: false,
    };
    let json = serde_json::to_string(&found).unwrap();
    assert_eq!(serde_json::from_str::<Recognized>(&json).unwrap(), found);
}

struct Blank;

impl gpui::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

/// Wayland: a read that ends after a new picker opened closes the picker it
/// held and leaves the new one up.
#[gpui::test]
fn a_held_read_closes_only_its_own_picker(cx: &mut gpui::TestAppContext) {
    let held = cx.add_window(|_, _| Blank);
    let newer = cx.add_window(|_, _| Blank);
    let result: anyhow::Result<Found> = Err(anyhow::anyhow!("nothing read"));
    cx.update(|cx| {
        assert!(finish_held_read(Some(&result), vec![held.into()], cx).is_none());
    });
    cx.run_until_parked();
    let open: Vec<_> = cx.update(|cx| cx.windows().iter().map(|w| w.window_id()).collect());
    assert!(!open.contains(&held.window_id()), "the held picker closes");
    assert!(
        open.contains(&newer.window_id()),
        "the newer picker stays up"
    );
}

#[gpui::test]
fn stale_wayland_text_drops_its_picker_without_writing(cx: &mut gpui::TestAppContext) {
    let held = cx.add_window(|_, _| Blank);
    let newer = cx.add_window(|_, _| Blank);
    cx.update(|cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("newer copy".into()));
        assert!(finish_held_read(None, vec![held.into()], cx).is_none());
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("newer copy")
        );
    });
    cx.run_until_parked();
    let open: Vec<_> = cx.update(|cx| cx.windows().iter().map(|w| w.window_id()).collect());
    assert!(!open.contains(&held.window_id()));
    assert!(open.contains(&newer.window_id()));
}

fn sample_frozen_crop(
    rect: crate::capture_overlay::PixelRect,
) -> crate::capture_overlay::FrozenCrop {
    let mut bytes = Vec::new();
    for index in 0..6u8 {
        bytes.extend_from_slice(&[index, 80, 160, 255]);
    }
    let frame = image::RgbaImage::from_raw(3, 2, bytes).unwrap();
    let render = std::sync::Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(frame)
    ]));
    crate::capture_overlay::FrozenCrop {
        image: render,
        rect,
    }
}

#[test]
fn frozen_crop_is_used_without_settle_or_live_grab() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    assert!(!should_settle(true, true));
    assert!(should_settle(true, false));
    assert!(!should_settle(false, true));
    assert!(!should_settle(false, false));

    let crop = sample_frozen_crop(crate::capture_overlay::PixelRect {
        x: 1,
        y: 1,
        width: 2,
        height: 1,
    });

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let live_called = Arc::new(AtomicBool::new(false));
    let called = live_called.clone();
    let frozen_img = rt
        .block_on(grab_image(Some(crop), move || async move {
            called.store(true, Ordering::SeqCst);
            Ok(image::DynamicImage::new_rgb8(1, 1))
        }))
        .unwrap()
        .into_rgb8();
    assert!(!live_called.load(Ordering::SeqCst));
    assert_eq!(frozen_img.dimensions(), (2, 1));
    assert_eq!(frozen_img.get_pixel(0, 0).0, [160, 80, 4]);
    assert_eq!(frozen_img.get_pixel(1, 0).0, [160, 80, 5]);

    let live_called_none = Arc::new(AtomicBool::new(false));
    let called_none = live_called_none.clone();
    let live_img = rt
        .block_on(grab_image(None, move || async move {
            called_none.store(true, Ordering::SeqCst);
            Ok(image::DynamicImage::new_rgb8(4, 3))
        }))
        .unwrap();
    assert!(live_called_none.load(Ordering::SeqCst));
    assert_eq!((live_img.width(), live_img.height()), (4, 3));
}

#[test]
fn usable_frozen_drops_window_targets_and_keeps_area_and_display() {
    use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

    let crop = sample_frozen_crop(crate::capture_overlay::PixelRect {
        x: 0,
        y: 0,
        width: 3,
        height: 2,
    });

    let window = ScreenCaptureTarget::Window {
        id: "42".parse().unwrap(),
    };
    assert!(usable_frozen(&window, Some(crop.clone())).is_none());

    let area = ScreenCaptureTarget::Area {
        screen: "7".parse().unwrap(),
        bounds: LogicalBounds::new(LogicalPosition::new(0., 0.), LogicalSize::new(640., 400.)),
    };
    assert!(usable_frozen(&area, Some(crop.clone())).is_some());

    let display = ScreenCaptureTarget::Display {
        id: "7".parse().unwrap(),
    };
    assert!(usable_frozen(&display, Some(crop)).is_some());
    assert!(usable_frozen(&display, None).is_none());
}

#[test]
fn grab_image_errors_on_out_of_bounds_frozen_crop_without_live_grab() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let out_of_bounds = sample_frozen_crop(crate::capture_overlay::PixelRect {
        x: 2,
        y: 0,
        width: 2,
        height: 1,
    });

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let live_called = Arc::new(AtomicBool::new(false));
    let called = live_called.clone();
    let result = rt.block_on(grab_image(Some(out_of_bounds), move || async move {
        called.store(true, Ordering::SeqCst);
        Ok(image::DynamicImage::new_rgb8(1, 1))
    }));
    assert!(result.is_err());
    assert!(!live_called.load(Ordering::SeqCst));
}

#[cfg(target_os = "linux")]
#[test]
fn install_command_follows_the_distribution() {
    let command = |release: &str| engine::install_command_for(release);
    assert_eq!(
        command("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"26.04\"\n"),
        Some("sudo apt install tesseract-ocr tesseract-ocr-eng")
    );
    assert_eq!(
        command("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
        Some("sudo apt install tesseract-ocr tesseract-ocr-eng")
    );
    assert_eq!(
        command("ID=fedora\nVERSION_ID=43\n"),
        Some("sudo dnf install tesseract tesseract-langpack-eng")
    );
    assert_eq!(
        command("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n"),
        Some("sudo zypper install tesseract-ocr tesseract-ocr-traineddata-english")
    );
    assert_eq!(
        command("ID=endeavouros\nID_LIKE=arch\n"),
        Some("sudo pacman -S tesseract tesseract-data-eng")
    );
    assert_eq!(command("ID=nixos\n"), None);
    assert_eq!(command(""), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_tesseract_hint_shows_once() {
    let missing = anyhow::anyhow!(engine::MISSING.to_string());
    assert!(engine::needs_tesseract(&missing));
    assert!(!engine::needs_tesseract(&anyhow::anyhow!("capturing the selection: denied")));

    let (first, remember) = tesseract_hint(false, Some("sudo apt install tesseract-ocr"));
    assert!(remember);
    assert!(matches!(
        first,
        toast::Kind::NeedsTesseract { command: Some(ref command) } if command == "sudo apt install tesseract-ocr"
    ));
    let (unknown, _) = tesseract_hint(false, None);
    assert!(matches!(unknown, toast::Kind::NeedsTesseract { command: None }));
    let (later, remember) = tesseract_hint(true, Some("sudo apt install tesseract-ocr"));
    assert!(!remember);
    assert!(matches!(later, toast::Kind::Failed));
}

#[test]
fn a_late_recognition_cannot_replace_a_newer_copy() {
    let reads = AtomicU64::new(1);
    let current = reads.fetch_add(1, Ordering::Relaxed) + 1;
    assert!(!finish_current_read(&reads, 1));
    assert!(finish_current_read(&reads, current));
    assert!(!finish_current_read(&reads, 1));
    assert!(!finish_current_read(&reads, current));
}

#[gpui::test]
fn a_new_picker_invalidates_a_pending_file_read(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        let file = begin_read(None, None, cx);
        close_reading(cx);
        assert!(!finish_current_read(&READS, file));
    });
}

#[cfg(target_os = "macos")]
#[test]
fn live_copy_needs_the_picker_ids_and_an_area_target() {
    let id: scap_targets::DisplayId = "1".parse().unwrap();
    let area = ScreenCaptureTarget::Area {
        screen: id.clone(),
        bounds: scap_targets::bounds::LogicalBounds::new(
            scap_targets::bounds::LogicalPosition::new(1., 2.),
            scap_targets::bounds::LogicalSize::new(8., 8.),
        ),
    };
    assert!(live_area_without_picker(&area, &[]).is_none());
    assert!(live_area_without_picker(&ScreenCaptureTarget::Display { id }, &[12]).is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn a_newer_clipboard_write_or_request_supersedes_slow_recognition() {
    let pending = PendingCopy {
        order: 1,
        change: Some(3),
    };
    assert!(pending.unchanged(true, Some(3)));
    assert!(!pending.unchanged(false, Some(3)));
    assert!(!pending.unchanged(true, Some(4)));
    assert!(!pending.unchanged(true, None));
    let missing = PendingCopy {
        order: 2,
        change: None,
    };
    assert!(!missing.unchanged(true, None));
}
