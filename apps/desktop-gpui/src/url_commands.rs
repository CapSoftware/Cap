use std::collections::BTreeMap;
use std::path::PathBuf;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::App;
use reqwest::Url;
use scap_targets::bounds::{LogicalBounds, LogicalPosition, LogicalSize};

use crate::image_open::Then as FileThen;
use crate::screenshot_entry::{self, LinkStep, ShotAction};
use crate::settings_window::Page;

const MAX_COORDINATE: u32 = 100_000;
const MAX_DISPLAY: u32 = 16;
const MAX_URL_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// 1 is the main display.
    pub display: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lines {
    Keep,
    Paragraphs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconsSet {
    Toggle,
    Hide,
    Show,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Area {
        rect: Option<Rect>,
        then: Option<LinkStep>,
    },
    Window {
        then: LinkStep,
    },
    Fullscreen {
        display: Option<u32>,
        then: Option<LinkStep>,
    },
    Scrolling {
        rect: Rect,
        start: bool,
    },
    Text {
        lines: Lines,
    },
    DesktopIcons(IconsSet),
    BringBack,
    OpenClipboard,
    File {
        then: FileThen,
        path: PathBuf,
    },
    Settings(Option<Page>),
    NewEditor,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Invalid;

type Params = BTreeMap<String, String>;

fn params(url: &Url) -> Result<Params, Invalid> {
    let mut params = Params::new();
    for (key, value) in url.query_pairs() {
        if value.is_empty()
            || params
                .insert(key.into_owned(), value.into_owned())
                .is_some()
        {
            return Err(Invalid);
        }
    }
    Ok(params)
}

fn only(params: &Params, allowed: &[&str], required: bool) -> Result<(), Invalid> {
    if params.keys().any(|key| !allowed.contains(&key.as_str())) || (required && params.is_empty())
    {
        return Err(Invalid);
    }
    Ok(())
}

fn number(value: &str, max: u32) -> Result<u32, Invalid> {
    if value.is_empty() || value.len() > 6 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Invalid);
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|number| *number <= max)
        .ok_or(Invalid)
}

fn display(params: &Params) -> Result<Option<u32>, Invalid> {
    params
        .get("display")
        .map(|value| {
            number(value, MAX_DISPLAY).and_then(|n| if n == 0 { Err(Invalid) } else { Ok(n) })
        })
        .transpose()
}

fn rect(params: &Params) -> Result<Option<Rect>, Invalid> {
    let keys = ["x", "y", "width", "height"];
    let given = keys.iter().filter(|key| params.contains_key(**key)).count();
    if given == 0 {
        return if params.contains_key("display") {
            Err(Invalid)
        } else {
            Ok(None)
        };
    }
    if given != keys.len() {
        return Err(Invalid);
    }
    let value = |key: &str| number(&params[key], MAX_COORDINATE);
    let rect = Rect {
        x: value("x")?,
        y: value("y")?,
        width: value("width")?,
        height: value("height")?,
        display: display(params)?.unwrap_or(1),
    };
    if rect.width == 0 || rect.height == 0 {
        return Err(Invalid);
    }
    Ok(Some(rect))
}

fn then(params: &Params) -> Result<Option<LinkStep>, Invalid> {
    params
        .get("then")
        .map(|value| match value.as_str() {
            "copy" => Ok(LinkStep::Copy),
            "save" => Ok(LinkStep::Save),
            "edit" => Ok(LinkStep::Annotate),
            "pin" => Ok(LinkStep::Pin),
            _ => Err(Invalid),
        })
        .transpose()
}

fn then_name(step: LinkStep) -> &'static str {
    match step {
        LinkStep::Copy => "copy",
        LinkStep::Save => "save",
        LinkStep::Annotate => "edit",
        LinkStep::Pin => "pin",
    }
}

fn file(params: &Params) -> Result<PathBuf, Invalid> {
    let path = PathBuf::from(params.get("file").ok_or(Invalid)?);
    crate::image_open::check_path(&path).map_err(|_| Invalid)?;
    Ok(path)
}

fn name(url: &Url) -> Result<&str, Invalid> {
    if url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.as_str().len() > MAX_URL_BYTES
    {
        return Err(Invalid);
    }
    let path = url.path().strip_prefix('/').unwrap_or(url.path());
    let path = path.strip_suffix('/').unwrap_or(path);
    if path.contains('/') {
        return Err(Invalid);
    }
    Ok(path)
}

pub fn parse_screenshot(url: &Url) -> Result<Command, Invalid> {
    let name = name(url)?;
    // A `?` with nothing after it is not a bare name, and not a command.
    if url.query() == Some("") {
        return Err(Invalid);
    }
    let params = params(url)?;
    match name {
        "area" => {
            only(
                &params,
                &["x", "y", "width", "height", "display", "then"],
                true,
            )?;
            Ok(Command::Area {
                rect: rect(&params)?,
                then: then(&params)?,
            })
        }
        "window" => {
            only(&params, &["then"], true)?;
            Ok(Command::Window {
                then: then(&params)?.ok_or(Invalid)?,
            })
        }
        "fullscreen" => {
            only(&params, &["display", "then"], true)?;
            Ok(Command::Fullscreen {
                display: display(&params)?,
                then: then(&params)?,
            })
        }
        "scrolling" => {
            only(
                &params,
                &["x", "y", "width", "height", "display", "start"],
                true,
            )?;
            let start = match params.get("start").map(String::as_str) {
                None | Some("false") => false,
                Some("true") => true,
                Some(_) => return Err(Invalid),
            };
            Ok(Command::Scrolling {
                rect: rect(&params)?.ok_or(Invalid)?,
                start,
            })
        }
        "text" => {
            only(&params, &["lines"], true)?;
            Ok(Command::Text {
                lines: match params["lines"].as_str() {
                    "keep" => Lines::Keep,
                    "paragraphs" => Lines::Paragraphs,
                    _ => return Err(Invalid),
                },
            })
        }
        "desktop-icons" => {
            only(&params, &["set"], false)?;
            Ok(Command::DesktopIcons(
                match params.get("set").map(String::as_str) {
                    None => IconsSet::Toggle,
                    Some("hide") => IconsSet::Hide,
                    Some("show") => IconsSet::Show,
                    Some(_) => return Err(Invalid),
                },
            ))
        }
        "bring-back" => {
            only(&params, &[], false)?;
            Ok(Command::BringBack)
        }
        "open-clipboard" => {
            only(&params, &[], false)?;
            Ok(Command::OpenClipboard)
        }
        "edit" | "pin" | "card" => {
            only(&params, &["file"], true)?;
            Ok(Command::File {
                then: match name {
                    "edit" => FileThen::Edit,
                    "pin" => FileThen::Pin,
                    _ => FileThen::Card,
                },
                path: file(&params)?,
            })
        }
        _ => Err(Invalid),
    }
}

pub fn parse_settings(url: &Url) -> Result<Command, Invalid> {
    let name = name(url)?;
    if url.query().is_some() {
        return Err(Invalid);
    }
    if name.is_empty() {
        return Ok(Command::Settings(None));
    }
    Page::from_slug(name)
        .map(|page| Command::Settings(Some(page)))
        .ok_or(Invalid)
}

pub fn parse_editor(url: &Url) -> Result<Command, Invalid> {
    if url.path() != "/new"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.as_str().len() > MAX_URL_BYTES
    {
        return Err(Invalid);
    }
    Ok(Command::NewEditor)
}

impl Command {
    pub fn url(&self) -> String {
        let (path, pairs): (String, Vec<(&str, String)>) = match self {
            Self::Area { rect, then } => {
                let mut pairs = rect.map(rect_pairs).unwrap_or_default();
                pairs.extend(then.map(|step| ("then", then_name(step).to_string())));
                ("screenshot/area".into(), pairs)
            }
            Self::Window { then } => (
                "screenshot/window".into(),
                vec![("then", then_name(*then).to_string())],
            ),
            Self::Fullscreen { display, then } => {
                let mut pairs: Vec<(&str, String)> = display
                    .map(|display| ("display", display.to_string()))
                    .into_iter()
                    .collect();
                pairs.extend(then.map(|step| ("then", then_name(step).to_string())));
                ("screenshot/fullscreen".into(), pairs)
            }
            Self::Scrolling { rect, start } => {
                let mut pairs = rect_pairs(*rect);
                if *start {
                    pairs.push(("start", "true".into()));
                }
                ("screenshot/scrolling".into(), pairs)
            }
            Self::Text { lines } => (
                "screenshot/text".into(),
                vec![(
                    "lines",
                    match lines {
                        Lines::Keep => "keep",
                        Lines::Paragraphs => "paragraphs",
                    }
                    .into(),
                )],
            ),
            Self::DesktopIcons(set) => (
                "screenshot/desktop-icons".into(),
                match set {
                    IconsSet::Toggle => Vec::new(),
                    IconsSet::Hide => vec![("set", "hide".into())],
                    IconsSet::Show => vec![("set", "show".into())],
                },
            ),
            Self::BringBack => ("screenshot/bring-back".into(), Vec::new()),
            Self::OpenClipboard => ("screenshot/open-clipboard".into(), Vec::new()),
            Self::File { then, path } => (
                format!("screenshot/{}", then.name()),
                vec![("file", path.to_string_lossy().into_owned())],
            ),
            Self::Settings(page) => (
                page.map_or_else(
                    || "settings".into(),
                    |page| format!("settings/{}", page.slug()),
                ),
                Vec::new(),
            ),
            Self::NewEditor => ("editor/new".into(), Vec::new()),
        };
        let mut url = format!("cap-desktop://{path}");
        for (index, (key, value)) in pairs.iter().enumerate() {
            url.push(if index == 0 { '?' } else { '&' });
            url.push_str(key);
            url.push('=');
            url.push_str(&readable_query_value(value));
        }
        url
    }

    pub fn execute(self, cx: &mut App) {
        match self {
            Self::Area { rect: None, then } => screenshot_entry::run_for_link(
                then,
                true,
                |cx| screenshot_entry::run(ShotAction::Area, cx),
                cx,
            ),
            Self::Area {
                rect: Some(rect),
                then,
            } => {
                let Some(target) = area_target(rect, cx) else {
                    return;
                };
                screenshot_entry::run_for_link(
                    then,
                    false,
                    move |cx| crate::screenshot::take_screenshot(target, cx),
                    cx,
                );
            }
            Self::Window { then } => screenshot_entry::run_for_link(
                Some(then),
                true,
                |cx| screenshot_entry::run(ShotAction::Window, cx),
                cx,
            ),
            Self::Fullscreen { display, then } => {
                let display = match display {
                    Some(number) => match display_number(number) {
                        Some(display) => display,
                        None => {
                            tracing::warn!(number, "link names a display that is not connected");
                            return;
                        }
                    },
                    None => scap_targets::Display::get_containing_cursor()
                        .unwrap_or_else(scap_targets::Display::primary),
                };
                let target = ScreenCaptureTarget::Display { id: display.id() };
                screenshot_entry::run_for_link(
                    then,
                    false,
                    move |cx| crate::screenshot::take_screenshot(target, cx),
                    cx,
                );
            }
            Self::Scrolling { rect, start } => {
                if let Some(target) = area_target(rect, cx) {
                    crate::scrolling_capture::begin_for_link(target, start, cx);
                }
            }
            Self::Text { lines } => {
                if !crate::text_capture::SUPPORTED {
                    tracing::info!("Copy Text from Screen is not in this build");
                    return;
                }
                crate::text_capture::start(
                    match lines {
                        Lines::Keep => crate::text_capture::LineBreaks::Keep,
                        Lines::Paragraphs => crate::text_capture::LineBreaks::Remove,
                    },
                    cx,
                );
            }
            Self::DesktopIcons(set) => {
                if !crate::desktop_icons::SUPPORTED {
                    tracing::info!("desktop icons cannot be hidden on this platform");
                    return;
                }
                match set {
                    IconsSet::Toggle => crate::desktop_icons::toggle(cx),
                    IconsSet::Hide => crate::desktop_icons::set_hidden(true, cx),
                    IconsSet::Show => crate::desktop_icons::set_hidden(false, cx),
                }
            }
            Self::BringBack => screenshot_entry::run(ShotAction::RestoreLastCapture, cx),
            Self::OpenClipboard => screenshot_entry::run(ShotAction::OpenFromClipboard, cx),
            Self::File { then, path } => {
                if then == FileThen::Pin && !crate::pinned_screenshots::available() {
                    tracing::info!("pinned screenshots are not available on this platform");
                    return;
                }
                crate::image_open::open(path, then, true, cx);
            }
            Self::Settings(page) => {
                crate::app_windows::open_settings(page.unwrap_or(Page::General), cx)
            }
            Self::NewEditor => crate::audio_project::open_blank_in_editor(cx),
        }
    }
}

/// Paths stay readable in the consent prompt: only what would change how
/// the query parses, or would not show, is escaped.
fn readable_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            'A'..='Z'
            | 'a'..='z'
            | '0'..='9'
            | '-'
            | '.'
            | '_'
            | '~'
            | '/'
            | ':'
            | '('
            | ')'
            | ','
            | '@'
            | '!'
            | '\''
            | '*'
            | '$'
            | ';' => out.push(character),
            character if !character.is_ascii() && !character.is_control() => out.push(character),
            character => {
                let mut bytes = [0; 4];
                for byte in character.encode_utf8(&mut bytes).bytes() {
                    out.push_str(&format!("%{byte:02X}"));
                }
            }
        }
    }
    out
}

fn rect_pairs(rect: Rect) -> Vec<(&'static str, String)> {
    let mut pairs = vec![
        ("x", rect.x.to_string()),
        ("y", rect.y.to_string()),
        ("width", rect.width.to_string()),
        ("height", rect.height.to_string()),
    ];
    if rect.display != 1 {
        pairs.push(("display", rect.display.to_string()));
    }
    pairs
}

/// Display 1 is the main display; the rest follow in the system's order.
fn display_number(number: u32) -> Option<scap_targets::Display> {
    let index = number.checked_sub(1)? as usize;
    let primary = scap_targets::Display::primary();
    let primary_id = primary.id();
    std::iter::once(primary)
        .chain(
            scap_targets::Display::list()
                .into_iter()
                .filter(|display| display.id() != primary_id),
        )
        .nth(index)
}

pub fn fits(rect: Rect, size: (f64, f64)) -> bool {
    let (width, height) = size;
    width.is_finite()
        && height.is_finite()
        && f64::from(rect.x) + f64::from(rect.width) <= width.round()
        && f64::from(rect.y) + f64::from(rect.height) <= height.round()
}

/// `size` is in capture units: on X11 those are pixels, `scale` per point.
fn fits_scaled(rect: Rect, size: (f64, f64), scale: f64) -> bool {
    scale.is_finite() && scale > 0. && fits(rect, (size.0 / scale, size.1 / scale))
}

fn area_target(rect: Rect, cx: &mut App) -> Option<ScreenCaptureTarget> {
    let Some(display) = display_number(rect.display) else {
        tracing::warn!(rect.display, "link names a display that is not connected");
        return None;
    };
    let size = display.logical_size()?;
    let scale = capture_scale(cx);
    if !fits_scaled(rect, (size.width(), size.height()), scale) {
        tracing::warn!(
            display = rect.display,
            width = size.width(),
            height = size.height(),
            "link's area is not inside its display"
        );
        return None;
    }
    Some(ScreenCaptureTarget::Area {
        screen: display.id(),
        bounds: LogicalBounds::new(
            LogicalPosition::new(f64::from(rect.x) * scale, f64::from(rect.y) * scale),
            LogicalSize::new(
                f64::from(rect.width) * scale,
                f64::from(rect.height) * scale,
            ),
        ),
    })
}

/// X11 capture bounds are physical pixels, at the scale the pickers read
/// from the main window. 1 elsewhere.
fn capture_scale(cx: &mut App) -> f64 {
    #[cfg(target_os = "linux")]
    {
        let main = cx.global::<crate::app_windows::AppWindows>().main;
        main.update(cx, |_, window, _| {
            f64::from(crate::target_overlay::capture_scale_factor(window))
        })
        .unwrap_or(1.)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = cx;
        1.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> Result<Command, Invalid> {
        let url = Url::parse(raw).unwrap();
        match url.domain() {
            Some("screenshot") => parse_screenshot(&url),
            Some("settings") => parse_settings(&url),
            Some("editor") => parse_editor(&url),
            _ => Err(Invalid),
        }
    }

    fn rect(x: u32, y: u32, width: u32, height: u32, display: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
            display,
        }
    }

    fn root() -> &'static str {
        if cfg!(windows) { "C:/Shots" } else { "/Shots" }
    }

    #[test]
    fn every_command_parses_and_prints_back_the_same() {
        let file = format!("{}/My%20Shot.png", root());
        let cases: Vec<(String, Command)> = vec![
            (
                "cap-desktop://screenshot/area?x=10&y=20&width=300&height=200".into(),
                Command::Area {
                    rect: Some(rect(10, 20, 300, 200, 1)),
                    then: None,
                },
            ),
            (
                "cap-desktop://screenshot/area?x=0&y=0&width=1&height=1&display=2&then=copy".into(),
                Command::Area {
                    rect: Some(rect(0, 0, 1, 1, 2)),
                    then: Some(LinkStep::Copy),
                },
            ),
            (
                "cap-desktop://screenshot/area?then=edit".into(),
                Command::Area {
                    rect: None,
                    then: Some(LinkStep::Annotate),
                },
            ),
            (
                "cap-desktop://screenshot/window?then=pin".into(),
                Command::Window {
                    then: LinkStep::Pin,
                },
            ),
            (
                "cap-desktop://screenshot/fullscreen?display=1&then=save".into(),
                Command::Fullscreen {
                    display: Some(1),
                    then: Some(LinkStep::Save),
                },
            ),
            (
                "cap-desktop://screenshot/fullscreen?then=copy".into(),
                Command::Fullscreen {
                    display: None,
                    then: Some(LinkStep::Copy),
                },
            ),
            (
                "cap-desktop://screenshot/scrolling?x=5&y=6&width=700&height=400&start=true".into(),
                Command::Scrolling {
                    rect: rect(5, 6, 700, 400, 1),
                    start: true,
                },
            ),
            (
                "cap-desktop://screenshot/text?lines=paragraphs".into(),
                Command::Text {
                    lines: Lines::Paragraphs,
                },
            ),
            (
                "cap-desktop://screenshot/text?lines=keep".into(),
                Command::Text { lines: Lines::Keep },
            ),
            (
                "cap-desktop://screenshot/desktop-icons".into(),
                Command::DesktopIcons(IconsSet::Toggle),
            ),
            (
                "cap-desktop://screenshot/desktop-icons?set=hide".into(),
                Command::DesktopIcons(IconsSet::Hide),
            ),
            (
                "cap-desktop://screenshot/desktop-icons?set=show".into(),
                Command::DesktopIcons(IconsSet::Show),
            ),
            (
                "cap-desktop://screenshot/bring-back".into(),
                Command::BringBack,
            ),
            (
                "cap-desktop://screenshot/open-clipboard".into(),
                Command::OpenClipboard,
            ),
            (
                format!("cap-desktop://screenshot/edit?file={file}"),
                Command::File {
                    then: FileThen::Edit,
                    path: format!("{}/My Shot.png", root()).into(),
                },
            ),
            (
                format!("cap-desktop://screenshot/pin?file={file}"),
                Command::File {
                    then: FileThen::Pin,
                    path: format!("{}/My Shot.png", root()).into(),
                },
            ),
            (
                format!("cap-desktop://screenshot/card?file={file}"),
                Command::File {
                    then: FileThen::Card,
                    path: format!("{}/My Shot.png", root()).into(),
                },
            ),
            ("cap-desktop://settings".into(), Command::Settings(None)),
            (
                "cap-desktop://settings/screenshots".into(),
                Command::Settings(Some(Page::Screenshots)),
            ),
            (
                "cap-desktop://settings/hotkeys/".into(),
                Command::Settings(Some(Page::Shortcuts)),
            ),
            ("cap-desktop://editor/new".into(), Command::NewEditor),
        ];
        for (raw, expected) in cases {
            let parsed = parse(&raw).unwrap_or_else(|_| panic!("{raw}"));
            assert_eq!(parsed, expected, "{raw}");
            // What the prompt shows parses back to the same command.
            assert_eq!(parse(&parsed.url()), Ok(expected), "{}", parsed.url());
            let cap = raw.replacen("cap-desktop://", "cap://", 1);
            assert!(parse(&cap).is_ok(), "{cap}");
        }
    }

    #[test]
    fn the_prompt_shows_paths_as_paths() {
        let raw = format!(
            "cap-desktop://screenshot/edit?file={}/My%20Shot%20%231%26.png",
            root()
        );
        let command = parse(&raw).unwrap();
        let shown = command.url();
        assert_eq!(
            shown,
            format!(
                "cap-desktop://screenshot/edit?file={}/My%20Shot%20%231%26.png",
                root()
            )
        );
        assert_eq!(parse(&shown), Ok(command));
        let accented = parse("cap-desktop://screenshot/pin?file=/Bilder/%C3%9Cbersicht.png");
        if !cfg!(windows) {
            assert_eq!(
                accented.unwrap().url(),
                "cap-desktop://screenshot/pin?file=/Bilder/Übersicht.png"
            );
        }
    }

    #[test]
    fn bad_input_is_dropped() {
        for raw in [
            // Empty, unknown, repeated and misspelled keys.
            "cap-desktop://screenshot/area?",
            "cap-desktop://screenshot/area?x=",
            "cap-desktop://screenshot/area?zoom=2",
            "cap-desktop://screenshot/area?then=copy&then=save",
            "cap-desktop://screenshot/area?x=1&y=1&width=2&height=2&x=3",
            "cap-desktop://screenshot/area?value=1",
            // Half a rect, or a display without one.
            "cap-desktop://screenshot/area?x=1&y=1&width=2",
            "cap-desktop://screenshot/area?display=2",
            "cap-desktop://screenshot/area?display=2&then=copy",
            // Numbers: signs, fractions, spaces, zero sizes, huge values.
            "cap-desktop://screenshot/area?x=-1&y=0&width=2&height=2",
            "cap-desktop://screenshot/area?x=1.5&y=0&width=2&height=2",
            "cap-desktop://screenshot/area?x=%201&y=0&width=2&height=2",
            "cap-desktop://screenshot/area?x=0&y=0&width=0&height=2",
            "cap-desktop://screenshot/area?x=0&y=0&width=100001&height=2",
            "cap-desktop://screenshot/area?x=0&y=0&width=99999999999&height=2",
            "cap-desktop://screenshot/area?x=0x1&y=0&width=2&height=2",
            "cap-desktop://screenshot/fullscreen?display=0",
            "cap-desktop://screenshot/fullscreen?display=17",
            "cap-desktop://screenshot/fullscreen?display=main",
            // Steps: uploading is not one, and names are exact.
            "cap-desktop://screenshot/area?then=upload",
            "cap-desktop://screenshot/fullscreen?then=link",
            "cap-desktop://screenshot/window?then=Copy",
            "cap-desktop://screenshot/window",
            // Keys that belong to another command.
            "cap-desktop://screenshot/window?display=1&then=copy",
            "cap-desktop://screenshot/text?lines=keep&then=copy",
            "cap-desktop://screenshot/scrolling?start=true",
            "cap-desktop://screenshot/scrolling?x=1&y=1&width=2&height=2&start=yes",
            "cap-desktop://screenshot/scrolling?x=1&y=1&width=2&height=2&then=copy",
            "cap-desktop://screenshot/text?lines=wrap",
            "cap-desktop://screenshot/desktop-icons?set=toggle",
            "cap-desktop://screenshot/bring-back?x=1",
            "cap-desktop://screenshot/open-clipboard?then=edit",
            // Names: unknown, nested, with decorations.
            "cap-desktop://screenshot/upload",
            "cap-desktop://screenshot/area/copy?then=copy",
            "cap-desktop://screenshot/area?then=copy#x",
            "cap-desktop://user@screenshot/area?then=copy",
            "cap-desktop://screenshot:9/area?then=copy",
            // Files: missing, relative, with `..`, not an image name.
            "cap-desktop://screenshot/edit",
            "cap-desktop://screenshot/edit?file=",
            "cap-desktop://screenshot/edit?file=shot.png",
            "cap-desktop://screenshot/edit?file=/Shots/../etc/shot.png",
            "cap-desktop://screenshot/pin?file=/Shots/notes.txt",
            "cap-desktop://screenshot/card?file=/Shots/folder",
            "cap-desktop://screenshot/edit?file=/Shots/a.png&then=copy",
            // Settings: unknown page, queries, nesting.
            "cap-desktop://settings/nowhere",
            "cap-desktop://settings/general?x=1",
            "cap-desktop://settings/general/more",
            // Editor: only the exact `/new` route.
            "cap-desktop://editor",
            "cap-desktop://editor/",
            "cap-desktop://editor/new/",
            "cap-desktop://editor/new//",
            "cap-desktop://editor/new?x=1",
            "cap-desktop://editor/new?",
            "cap-desktop://editor/blank",
            "cap-desktop://editor/new/more",
            "cap-desktop://editor/new#x",
            "cap-desktop://editor/%6eew",
            "cap-desktop://editor/new%2f",
        ] {
            assert_eq!(parse(raw), Err(Invalid), "{raw}");
        }
        let long = format!(
            "cap-desktop://screenshot/edit?file=/{}.png",
            "a".repeat(MAX_URL_BYTES)
        );
        assert_eq!(parse(&long), Err(Invalid));
    }

    #[test]
    fn a_rect_must_lie_inside_its_display() {
        let display = (1512., 982.);
        assert!(fits(rect(0, 0, 1512, 982, 1), display));
        assert!(fits(rect(12, 0, 1500, 982, 1), display));
        assert!(!fits(rect(13, 0, 1500, 982, 1), display));
        assert!(!fits(rect(0, 1, 1512, 982, 1), display));
        assert!(!fits(rect(100_000, 0, 1, 1, 1), display));
        assert!(!fits(rect(0, 0, 1, 1, 1), (f64::NAN, 10.)));
        assert!(fits_scaled(rect(900, 0, 60, 10, 1), (1920., 1080.), 2.));
        assert!(!fits_scaled(rect(1000, 0, 100, 10, 1), (1920., 1080.), 2.));
        assert!(fits_scaled(rect(1000, 0, 100, 10, 1), (1920., 1080.), 1.));
        assert!(!fits_scaled(rect(0, 0, 1, 1, 1), (1920., 1080.), 0.));
    }

    #[test]
    fn displays_count_from_one() {
        assert!(display_number(0).is_none());
    }
}
