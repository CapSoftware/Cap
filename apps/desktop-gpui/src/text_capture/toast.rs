//! The bubble Copy Text from Screen answers with, next to the selection it
//! read: what went on the clipboard (with a switch between paragraphs and
//! kept lines, and Undo), a link found in a code (Open, Copy), that nothing
//! was found there, or that recognition is getting ready.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use cap_recording::sources::screen_capture::ScreenCaptureTarget;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, Bounds, ClipboardItem, Context, Global, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Point, Render, Size, StatefulInteractiveElement as _,
    Styled as _, Task, Window, WindowBounds, WindowHandle, WindowKind, WindowOptions, div, point,
    px, size, svg,
};

use super::Found;
use crate::theme::{LocaleFont as _, Theme, UI_FONT};
use crate::{app_windows, i18n::tr, platform};

const PILL_HEIGHT: f32 = 40.;
/// Room around the pill for its shadow.
const MARGIN: f32 = 8.;
const PAD_X: f32 = 14.;
const ICON: f32 = 16.;
const GAP: f32 = 8.;
const FONT_SIZE: f32 = 14.;
const CONTROL_FONT_SIZE: f32 = 13.;
const CONTROL_HEIGHT: f32 = 26.;
const CONTROL_PAD_X: f32 = 8.;
/// Inset of the switch's two options inside its track.
const TRACK_PAD: f32 = 2.;
const MAX_TEXT_WIDTH: f32 = 520.;
/// A found link longer than this is cut short with an ellipsis.
const MAX_LINK_WIDTH: f32 = 240.;
/// Room for the longest install command in the Tesseract hint, whole.
#[cfg(target_os = "linux")]
const MAX_COMMAND_WIDTH: f32 = 560.;
/// Between the selection and the pill.
const SELECTION_GAP: f32 = 10.;
/// From the bottom of the work area, when there is no selection to sit by.
const BOTTOM_OFFSET: f32 = 96.;
/// How often a hovered bubble checks whether the pointer has left.
const HOVER_POLL: Duration = Duration::from_millis(400);

struct ToastWindow {
    handle: WindowHandle<Toast>,
    generation: u64,
}
impl Global for ToastWindow {}

static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub enum Kind {
    /// Recognition is still running a moment after the capture.
    Reading,
    /// A capture waiting for Vision's model to compile (macOS 12, which has
    /// no Live Text to read in its place).
    Initializing,
    /// Recognition ran and found no text in the selection.
    NothingFound,
    /// The capture or the recognition itself failed.
    Failed,
    /// Linux, the first time recognition needs Tesseract and it is missing:
    /// how to install it, with the distribution's command when Cap knows it.
    #[cfg(target_os = "linux")]
    NeedsTesseract { command: Option<String> },
    /// Linux: the install command was copied.
    #[cfg(target_os = "linux")]
    CommandCopied,
    /// The clipboard would not take the result.
    ClipboardFailed,
    Copied(Copied),
    CopiedLink {
        before: Option<ClipboardItem>,
    },
    /// A link read from a code, not copied until the user picks Copy.
    FoundLink {
        link: String,
    },
    /// The display a screenshot was waiting on was unplugged.
    DisplayDisconnected,
    /// Linux: the desktop gave no screenshot, or not one Cap could cut.
    #[cfg(target_os = "linux")]
    ScreenshotFailed,
    /// Linux: the picker could not open on one of the displays.
    #[cfg(target_os = "linux")]
    PickerUnavailable,
    Link(LinkNotice),
    ImageOpenFailed(String),
    LinkOpening(String),
    ServicesLimit(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkNotice {
    Screenshot,
    Image,
}

/// Text that went on the clipboard: what was read and how it is laid out, and
/// what the clipboard held before, for the switch and Undo.
#[derive(Clone, Debug)]
pub struct Copied {
    pub found: Found,
    pub before: Option<ClipboardItem>,
}

impl Copied {
    fn words(&self) -> usize {
        self.found
            .clip()
            .map_or(0, |clip| super::format::word_count(clip.text()))
    }

    /// Whether the two layouts copy different text, so the switch means
    /// something: one line reads the same either way.
    pub(super) fn can_switch(&self) -> bool {
        let layout = |keep_line_breaks| {
            Found {
                keep_line_breaks,
                ..self.found.clone()
            }
            .clip()
        };
        layout(true) != layout(false)
    }
}

impl Kind {
    fn shown_for(&self) -> Duration {
        match self {
            // Until the result replaces it.
            Self::Reading => Duration::from_secs(60),
            Self::Initializing => Duration::from_secs(3),
            Self::NothingFound | Self::Failed | Self::ClipboardFailed => {
                Duration::from_millis(1800)
            }
            Self::DisplayDisconnected => Duration::from_secs(3),
            // Long enough to read the command and copy it.
            #[cfg(target_os = "linux")]
            Self::NeedsTesseract { .. } => Duration::from_secs(10),
            #[cfg(target_os = "linux")]
            Self::CommandCopied => Duration::from_secs(2),
            #[cfg(target_os = "linux")]
            Self::ScreenshotFailed | Self::PickerUnavailable => Duration::from_secs(4),
            Self::Copied(_) => Duration::from_secs(4),
            Self::CopiedLink { .. } => Duration::from_secs(3),
            Self::FoundLink { .. } => Duration::from_secs(6),
            Self::Link(_)
            | Self::ImageOpenFailed(_)
            | Self::LinkOpening(_)
            | Self::ServicesLimit(_) => Duration::from_secs(4),
        }
    }

    fn message(&self) -> String {
        match self {
            Self::Reading => tr::text_capture::toast::reading().to_string(),
            Self::Initializing => tr::text_capture::toast::initializing().to_string(),
            Self::NothingFound => tr::text_capture::toast::failed().to_string(),
            Self::Failed => tr::text_capture::toast::unreadable().to_string(),
            #[cfg(target_os = "linux")]
            Self::NeedsTesseract { command: Some(_) } => {
                tr::text_capture::toast::needs_tesseract_command().to_string()
            }
            #[cfg(target_os = "linux")]
            Self::NeedsTesseract { command: None } => {
                tr::text_capture::toast::needs_tesseract().to_string()
            }
            #[cfg(target_os = "linux")]
            Self::CommandCopied => tr::common::copied().to_string(),
            Self::ClipboardFailed => tr::dialog::clipboard::unavailable().to_string(),
            Self::Copied(copied) => tr::text_capture::toast::copied_words(copied.words()),
            Self::CopiedLink { .. } => tr::text_capture::toast::copied_link().to_string(),
            Self::FoundLink { .. } => tr::text_capture::link::title().to_string(),
            Self::DisplayDisconnected => {
                tr::capture_overlay::timer::display_disconnected().to_string()
            }
            #[cfg(target_os = "linux")]
            Self::ScreenshotFailed => tr::capture_overlay::timer::screenshot_failed().to_string(),
            #[cfg(target_os = "linux")]
            Self::PickerUnavailable => tr::capture_overlay::timer::picker_unavailable().to_string(),
            Self::Link(LinkNotice::Screenshot) => tr::url_api::notice::screenshot().to_string(),
            Self::Link(LinkNotice::Image) => tr::url_api::notice::image().to_string(),
            Self::ImageOpenFailed(reason) => tr::url_api::notice::open_failed(reason),
            Self::LinkOpening(name) => tr::url_api::notice::opening(name),
            Self::ServicesLimit(opened) => tr::url_api::notice::first_images(opened),
        }
    }

    fn icon(&self, theme: &Theme) -> (&'static str, Hsla) {
        match self {
            Self::Reading | Self::Initializing | Self::NothingFound => {
                ("icons/scan-text.svg", theme.gray_11.into())
            }
            Self::Failed | Self::ClipboardFailed => ("icons/x.svg", theme.red_11.into()),
            #[cfg(target_os = "linux")]
            Self::NeedsTesseract { .. } => ("icons/scan-text.svg", theme.gray_11.into()),
            #[cfg(target_os = "linux")]
            Self::CommandCopied => ("icons/check.svg", theme.blue_9.into()),
            Self::Copied(_) => ("icons/check.svg", theme.blue_9.into()),
            Self::CopiedLink { .. } | Self::FoundLink { .. } => {
                ("icons/link.svg", theme.blue_9.into())
            }
            Self::DisplayDisconnected => ("icons/unplug.svg", theme.gray_11.into()),
            #[cfg(target_os = "linux")]
            Self::ScreenshotFailed | Self::PickerUnavailable => {
                ("icons/x.svg", theme.red_11.into())
            }
            Self::Link(_) => ("icons/link.svg", theme.gray_11.into()),
            Self::ImageOpenFailed(_) => ("icons/x.svg", theme.red_11.into()),
            Self::LinkOpening(_) => ("icons/link.svg", theme.gray_11.into()),
            Self::ServicesLimit(_) => ("icons/image.svg", theme.gray_11.into()),
        }
    }

    fn interactive(&self) -> bool {
        // Linux: the Tesseract hint's Copy button takes the click.
        #[cfg(target_os = "linux")]
        if matches!(self, Self::NeedsTesseract { command: Some(_) }) {
            return true;
        }
        matches!(
            self,
            Self::Copied(_) | Self::CopiedLink { .. } | Self::FoundLink { .. } | Self::Link(_)
        )
    }

    fn before(&self) -> Option<Option<ClipboardItem>> {
        match self {
            Self::Copied(copied) => Some(copied.before.clone()),
            Self::CopiedLink { before } => Some(before.clone()),
            _ => None,
        }
    }
}

/// Lays the copied text out again with or without its line breaks and puts
/// that on the clipboard.
pub(super) fn switch_layout(copied: &mut Copied, keep_line_breaks: bool, cx: &mut App) {
    if copied.found.keep_line_breaks == keep_line_breaks {
        return;
    }
    copied.found.keep_line_breaks = keep_line_breaks;
    if let Some(clip) = copied.found.clip()
        && let Err(error) = super::write_clip(&clip, cx)
    {
        tracing::warn!("re-copying the recognised text failed: {error}");
    }
    tracing::info!(keep_line_breaks, "text capture layout switched");
}

/// Puts back what the clipboard held before the capture (nothing, if it was
/// empty).
pub(super) fn put_back(before: Option<ClipboardItem>, cx: &mut App) {
    let item = before.unwrap_or_else(|| ClipboardItem::new_string(String::new()));
    // Wayland: through data control when no window of Cap's has the keyboard.
    #[cfg(target_os = "linux")]
    if cap_recording::screenshot::uses_wayland_portal() {
        match crate::wayland_clipboard::write(item, cx) {
            Ok(()) => tracing::info!("text capture undone"),
            Err(error) => tracing::warn!("putting the clipboard back failed: {error:#}"),
        }
        return;
    }
    cx.write_to_clipboard(item);
    tracing::info!("text capture undone");
}

/// Where the selection was, so the bubble shows up where the user looked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    selection: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
}

impl Anchor {
    pub fn for_target(target: &ScreenCaptureTarget, cx: &App) -> Option<Self> {
        let ScreenCaptureTarget::Area { screen, .. } = target else {
            return None;
        };
        let display = scap_targets::Display::from_id(screen)?;
        let display_id = app_windows::gpui_display_id(Some(&display), cx);
        #[cfg(target_os = "linux")]
        let display_id = display_id.or_else(|| crate::wayland_placement::output(&display, cx));
        Some(Self {
            selection: app_windows::area_selection_bounds(target, cx)?,
            work_area: app_windows::display_work_area(Some(&display), cx)?,
            display_id,
        })
    }
}

/// The pill's top-left: centred under the selection, above it when there is
/// no room below, inside its bottom edge when it fills the screen, and always
/// inside the work area.
pub(super) fn place(
    selection: Bounds<Pixels>,
    work_area: Bounds<Pixels>,
    pill: Size<Pixels>,
) -> Point<Pixels> {
    let (width, height) = (f32::from(pill.width), f32::from(pill.height));
    let (top, bottom) = (f32::from(work_area.top()), f32::from(work_area.bottom()));
    let (left, right) = (f32::from(work_area.left()), f32::from(work_area.right()));
    let below = f32::from(selection.bottom()) + SELECTION_GAP;
    let above = f32::from(selection.top()) - SELECTION_GAP - height;
    let y = if below + height <= bottom {
        below
    } else if above >= top {
        above
    } else {
        f32::from(selection.bottom()) - SELECTION_GAP - height
    };
    let y = y.clamp(top, (bottom - height).max(top));
    let x = f32::from(selection.center().x) - width / 2.;
    let x = x.clamp(left, (right - width).max(left));
    point(px(x), px(y))
}

/// The width the text is drawn at: shaped the way the bubble draws it, with
/// kerning and font fallback (summing glyph advances came out about a fifth
/// short of the drawn text).
fn text_width(text: &str, font_size: f32, cx: &App) -> f32 {
    let mut font = gpui::font(UI_FONT);
    font.fallbacks = crate::theme::locale_font_fallbacks(crate::i18n::current());
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = gpui::WindowTextSystem::new(cx.text_system().clone()).layout_line(
        text,
        px(font_size),
        &[run],
        None,
    );
    f32::from(layout.width).ceil()
}

#[cfg(target_os = "linux")]
fn mono_width(text: &str, cx: &App) -> f32 {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::font(crate::screenshot_tools::MONO_FONT),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = gpui::WindowTextSystem::new(cx.text_system().clone()).layout_line(
        text,
        px(CONTROL_FONT_SIZE),
        &[run],
        None,
    );
    f32::from(layout.width).ceil()
}

fn control_width(label: &str, cx: &App) -> f32 {
    text_width(label, CONTROL_FONT_SIZE, cx) + CONTROL_PAD_X * 2.
}

fn pill_size(kind: &Kind, cx: &App) -> Size<Pixels> {
    let mut width = PAD_X * 2.
        + ICON
        + GAP
        + text_width(&kind.message(), FONT_SIZE, cx).min(MAX_TEXT_WIDTH)
        + 2.;
    if let Kind::Copied(copied) = kind
        && copied.can_switch()
    {
        width += GAP
            + TRACK_PAD * 2.
            + control_width(tr::text_capture::toast::paragraphs(), cx)
            + control_width(tr::text_capture::toast::keep_lines(), cx);
    }
    if kind.before().is_some() {
        width += GAP + control_width(tr::text_capture::toast::undo(), cx);
    }
    if let Kind::Link(_) = kind {
        width += GAP + control_width(tr::url_api::notice::settings(), cx);
    }
    #[cfg(target_os = "linux")]
    if let Kind::NeedsTesseract {
        command: Some(command),
    } = kind
    {
        width += GAP
            + mono_width(command, cx).min(MAX_COMMAND_WIDTH)
            + GAP
            + control_width(tr::text_capture::link::copy(), cx);
    }
    if let Kind::FoundLink { link } = kind {
        width += GAP
            + text_width(link, CONTROL_FONT_SIZE, cx).min(MAX_LINK_WIDTH)
            + GAP
            + control_width(tr::text_capture::link::open(), cx)
            + GAP
            + control_width(tr::text_capture::link::copy(), cx);
    }
    size(px(width), px(PILL_HEIGHT))
}

struct Toast {
    kind: Kind,
    anchor: Option<Anchor>,
    generation: u64,
    theme: Theme,
    hovered: bool,
    dismiss: Task<()>,
}

impl Toast {
    fn new(
        kind: Kind,
        anchor: Option<Anchor>,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::theme::bind_window(window, cx);
        let mut toast = Self {
            kind,
            anchor,
            generation,
            theme: Theme::for_window(window, cx, false),
            hovered: false,
            dismiss: Task::ready(()),
        };
        toast.schedule_dismiss(cx);
        toast
    }

    /// Closes the bubble after its time, or once the pointer leaves it if it
    /// is over it then. A newer bubble replaces this one and runs its own.
    fn schedule_dismiss(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        let shown_for = self.kind.shown_for();
        self.dismiss = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(shown_for).await;
            while this.update(cx, |toast, _| toast.hovered).unwrap_or(false) {
                cx.background_executor().timer(HOVER_POLL).await;
            }
            cx.update(|cx| close_generation(generation, cx));
        });
    }

    fn set_layout(&mut self, keep_line_breaks: bool, cx: &mut Context<Self>) {
        if let Kind::Copied(copied) = &mut self.kind {
            switch_layout(copied, keep_line_breaks, cx);
            self.schedule_dismiss(cx);
            cx.notify();
        }
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(before) = self.kind.before() {
            put_back(before, cx);
        }
        let generation = self.generation;
        cx.defer(move |cx| close_generation(generation, cx));
    }

    fn open_link(&mut self, cx: &mut Context<Self>) {
        if let Kind::FoundLink { link } = &self.kind {
            tracing::info!("text capture link opened");
            cx.open_url(link);
        }
        let generation = self.generation;
        cx.defer(move |cx| close_generation(generation, cx));
    }

    /// Copies the found link, then says so in a bubble of its own size.
    fn copy_link(&mut self, cx: &mut Context<Self>) {
        let Kind::FoundLink { link } = &self.kind else {
            return;
        };
        let before = cx.read_from_clipboard();
        let kind = match super::write_clip(&super::Clip::CodeLink(link.clone()), cx) {
            Ok(()) => Kind::CopiedLink { before },
            Err(error) => {
                tracing::error!("copying the found link failed: {error}");
                Kind::ClipboardFailed
            }
        };
        let anchor = self.anchor;
        cx.defer(move |cx| show(kind, anchor, cx));
    }

    fn control(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex_shrink_0()
            .h(px(CONTROL_HEIGHT - TRACK_PAD * 2.))
            .px(px(CONTROL_PAD_X))
            .flex()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(CONTROL_FONT_SIZE))
            .text_color(if active { theme.gray_12 } else { theme.gray_11 })
            .when(active, |control| control.bg(theme.gray_1))
            .when(!active, |control| {
                control.hover(|style| style.text_color(theme.gray_12))
            })
            .child(label)
    }

    fn layout_switch(&self, keep: bool, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(CONTROL_HEIGHT))
            .p(px(TRACK_PAD))
            .rounded(px(8.))
            .bg(self.theme.gray_4)
            .child(
                self.control(
                    "text-capture-paragraphs",
                    tr::text_capture::toast::paragraphs(),
                    !keep,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_layout(false, cx))),
            )
            .child(
                self.control(
                    "text-capture-keep-lines",
                    tr::text_capture::toast::keep_lines(),
                    keep,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_layout(true, cx))),
            )
    }

    fn found_link(&self, link: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(GAP))
            .child(
                div()
                    .max_w(px(MAX_LINK_WIDTH))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(px(CONTROL_FONT_SIZE))
                    .text_color(theme.gray_11)
                    .child(link.to_string()),
            )
            .child(
                self.button("text-capture-open-link", tr::text_capture::link::open())
                    .on_click(cx.listener(|this, _, _, cx| this.open_link(cx))),
            )
            .child(
                self.button("text-capture-copy-link", tr::text_capture::link::copy())
                    .on_click(cx.listener(|this, _, _, cx| this.copy_link(cx))),
            )
    }

    #[cfg(target_os = "linux")]
    fn install_command(&self, command: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(GAP))
            .child(
                div()
                    .max_w(px(MAX_COMMAND_WIDTH))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(crate::screenshot_tools::MONO_FONT)
                    .text_size(px(CONTROL_FONT_SIZE))
                    .text_color(theme.gray_11)
                    .child(command.to_string()),
            )
            .child(
                self.button("text-capture-copy-command", tr::text_capture::link::copy())
                    .on_click(cx.listener(|this, _, _, cx| this.copy_command(cx))),
            )
    }

    #[cfg(target_os = "linux")]
    fn copy_command(&mut self, cx: &mut Context<Self>) {
        let Kind::NeedsTesseract {
            command: Some(command),
        } = &self.kind
        else {
            return;
        };
        let kind = match crate::wayland_clipboard::write(ClipboardItem::new_string(command.clone()), cx)
        {
            Ok(()) => {
                tracing::info!("tesseract install command copied");
                Kind::CommandCopied
            }
            Err(error) => {
                tracing::error!("copying the install command failed: {error}");
                Kind::ClipboardFailed
            }
        };
        let anchor = self.anchor;
        cx.defer(move |cx| show(kind, anchor, cx));
    }

    fn button(&self, id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        let theme = self.theme;
        div()
            .id(id)
            .flex_shrink_0()
            .h(px(CONTROL_HEIGHT))
            .px(px(CONTROL_PAD_X))
            .flex()
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(CONTROL_FONT_SIZE))
            .text_color(theme.blue_9)
            .hover(|style| style.bg(theme.gray_3))
            .child(label)
    }

    fn link_settings_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.button("link-notice-settings", tr::url_api::notice::settings())
            .on_click(cx.listener(|this, _, _, cx| {
                let generation = this.generation;
                cx.defer(move |cx| {
                    close_generation(generation, cx);
                    app_windows::open_settings(crate::settings_window::Page::General, cx);
                });
            }))
    }

    fn undo_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        self.button("text-capture-undo", tr::text_capture::toast::undo())
            .on_click(cx.listener(|this, _, _, cx| this.undo(cx)))
    }
}

impl Render for Toast {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let (icon, color) = self.kind.icon(&theme);
        let switch = match &self.kind {
            Kind::Copied(copied) if copied.can_switch() => Some(copied.found.keep_line_breaks),
            _ => None,
        };
        let undoable = self.kind.before().is_some();
        let link = match &self.kind {
            Kind::FoundLink { link } => Some(link.clone()),
            _ => None,
        };
        let from_link = matches!(self.kind, Kind::Link(_));
        #[cfg(target_os = "linux")]
        let command_control = match &self.kind {
            Kind::NeedsTesseract {
                command: Some(command),
            } => Some(self.install_command(command, cx).into_any_element()),
            _ => None,
        };
        #[cfg(not(target_os = "linux"))]
        let command_control: Option<gpui::AnyElement> = None;
        div()
            .size_full()
            .p(px(MARGIN))
            .font_family(UI_FONT)
            .locale_font()
            .child(
                div()
                    .id("text-capture-toast")
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(GAP))
                    .px(px(PAD_X))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.gray_200_legacy)
                    .bg(theme.gray_1)
                    .shadow(vec![gpui::BoxShadow {
                        color: Theme::with_alpha(gpui::rgb(0x000000), 0.12),
                        offset: point(px(0.), px(4.)),
                        blur_radius: px(MARGIN),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .text_size(px(FONT_SIZE))
                    .text_color(theme.gray_12)
                    .on_hover(cx.listener(|this, hovered: &bool, _, _| this.hovered = *hovered))
                    .child(
                        svg()
                            .path(icon)
                            .text_color(color)
                            .size(px(ICON))
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(self.kind.message()),
                    )
                    .when_some(switch, |pill, keep| {
                        pill.child(self.layout_switch(keep, cx))
                    })
                    .when_some(link, |pill, link| pill.child(self.found_link(&link, cx)))
                    .children(command_control)
                    .when(from_link, |pill| pill.child(self.link_settings_button(cx)))
                    .when(undoable, |pill| pill.child(self.undo_button(cx))),
            )
    }
}

pub fn show(kind: Kind, anchor: Option<Anchor>, cx: &mut App) {
    tracing::info!(
        kind = kind_name(&kind),
        anchored = anchor.is_some(),
        "text capture notice"
    );
    close(cx);
    let pill = pill_size(&kind, cx);
    let (origin, display_id) = match anchor {
        Some(anchor) => (
            Some(place(anchor.selection, anchor.work_area, pill)),
            anchor.display_id,
        ),
        None => {
            let display = scap_targets::Display::get_containing_cursor();
            // Wayland cannot read the pointer: the display of the last capture.
            #[cfg(target_os = "linux")]
            let display = display.or_else(|| crate::wayland_placement::display(cx));
            let origin = app_windows::display_work_area(display.as_ref(), cx).map(|area| {
                point(
                    area.center().x - pill.width / 2.,
                    area.bottom() - px(BOTTOM_OFFSET) - pill.height,
                )
            });
            let display_id = app_windows::gpui_display_id(display.as_ref(), cx);
            #[cfg(target_os = "linux")]
            let display_id = display_id.or_else(|| {
                display
                    .as_ref()
                    .and_then(|display| crate::wayland_placement::output(display, cx))
            });
            (origin, display_id)
        }
    };
    let window_size = size(pill.width + px(MARGIN * 2.), pill.height + px(MARGIN * 2.));
    let bounds = match origin {
        Some(origin) => Bounds {
            origin: point(origin.x - px(MARGIN), origin.y - px(MARGIN)),
            size: window_size,
        },
        None => Bounds::centered(display_id, window_size, cx),
    };
    let interactive = kind.interactive();
    if recordable() {
        log_controls(&kind, bounds, pill, cx);
    }
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(target_os = "linux")]
    let layer = wayland_layer(
        &kind,
        anchor,
        bounds,
        display_id,
        interactive,
        generation,
        cx,
    );
    #[cfg(not(target_os = "linux"))]
    let layer: Option<WindowHandle<Toast>> = None;
    let opened = match layer {
        Some(handle) => Ok(handle),
        None => cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: true,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                display_id,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| Toast::new(kind, anchor, generation, window, cx)),
        ),
    };
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!("text capture toast failed to open: {error:#}");
            return;
        }
    };
    cx.set_global(ToastWindow { handle, generation });
    #[cfg(target_os = "linux")]
    handle
        .update(cx, |_, window, _| {
            platform::set_x11_click_through(window, !interactive)
        })
        .ok();
    if let Ok(Some(native)) = handle.update(cx, |_, window, _| platform::native_window(window)) {
        platform::set_window_click_through(&native, !interactive);
        platform::set_window_capture_hidden(&native, !recordable());
    }
}

/// Wayland: the bubble as a layer surface on its display's output at its
/// place (under the selection), where the desktop has layer shell (KDE,
/// wlroots). `None` elsewhere, where it opens as a window the desktop places.
#[cfg(target_os = "linux")]
fn wayland_layer(
    kind: &Kind,
    anchor: Option<Anchor>,
    bounds: Bounds<Pixels>,
    display_id: Option<gpui::DisplayId>,
    interactive: bool,
    generation: u64,
    cx: &mut App,
) -> Option<WindowHandle<Toast>> {
    if !app_windows::uses_wayland() {
        return None;
    }
    let output = display_id?;
    let display = crate::wayland_placement::display_bounds(cx)
        .into_iter()
        .find(|display| display.contains(&bounds.center()))?;
    let kind = kind.clone();
    let opened = cx.open_window(
        WindowOptions {
            app_id: Some(app_windows::app_id().into()),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: crate::wayland_placement::overlay_kind("cap-text", bounds, display, false),
            focus: false,
            show: true,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            display_id: Some(output),
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Toast::new(kind, anchor, generation, window, cx)),
    );
    match opened {
        Ok(handle) => {
            // As on macOS: the pointer goes through a notice with nothing to
            // press.
            if !interactive {
                handle
                    .update(cx, |_, window, _| {
                        crate::linux_input::set_click_through(window, true)
                    })
                    .ok();
            }
            Some(handle)
        }
        Err(error) => {
            tracing::info!(
                "text capture notice opens as a window here (no layer shell): {error:#}"
            );
            None
        }
    }
}

/// The bubble stays out of screen captures, so it never lands in a
/// screenshot. Debug builds can keep it in them for recorded proof
/// (`CAP_GPUI_TEXT_CAPTURE_TOAST_RECORDABLE=1`).
fn recordable() -> bool {
    cfg!(debug_assertions) && std::env::var_os("CAP_GPUI_TEXT_CAPTURE_TOAST_RECORDABLE").is_some()
}

/// For recorded proof: where each control sits on screen, laid out from the
/// right edge the way the pill lays them out, so a harness can click them.
fn log_controls(kind: &Kind, bounds: Bounds<Pixels>, pill: Size<Pixels>, cx: &App) {
    let y = f32::from(bounds.origin.y) + MARGIN + PILL_HEIGHT / 2.;
    let mut right = f32::from(bounds.origin.x) + MARGIN + f32::from(pill.width) - PAD_X;
    let mut controls = Vec::new();
    let mut take = |right: &mut f32, name: &str, label: &str, gap: f32| {
        let width = control_width(label, cx);
        controls.push(format!("{name}={:.0},{y:.0}", *right - width / 2.));
        *right -= width + gap;
    };
    if kind.before().is_some() {
        take(&mut right, "undo", tr::text_capture::toast::undo(), GAP);
    }
    if let Kind::Copied(copied) = kind
        && copied.can_switch()
    {
        right -= TRACK_PAD;
        take(
            &mut right,
            "keep_lines",
            tr::text_capture::toast::keep_lines(),
            0.,
        );
        take(
            &mut right,
            "paragraphs",
            tr::text_capture::toast::paragraphs(),
            0.,
        );
    }
    if let Kind::Link(_) = kind {
        take(&mut right, "settings", tr::url_api::notice::settings(), GAP);
    }
    if let Kind::FoundLink { .. } = kind {
        take(&mut right, "copy", tr::text_capture::link::copy(), GAP);
        take(&mut right, "open", tr::text_capture::link::open(), 0.);
    }
    #[cfg(target_os = "linux")]
    if let Kind::NeedsTesseract { command: Some(_) } = kind {
        take(&mut right, "copy_command", tr::text_capture::link::copy(), GAP);
    }
    tracing::info!(controls = %controls.join(" "), "text capture toast controls");
}

/// For the log: which bubble, without the text it carries.
fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Reading => "reading",
        Kind::Initializing => "initializing",
        Kind::NothingFound => "nothing found",
        Kind::Failed => "failed",
        #[cfg(target_os = "linux")]
        Kind::NeedsTesseract { .. } => "needs tesseract",
        #[cfg(target_os = "linux")]
        Kind::CommandCopied => "command copied",
        Kind::ClipboardFailed => "clipboard failed",
        Kind::Copied(_) => "copied",
        Kind::CopiedLink { .. } => "copied link",
        Kind::FoundLink { .. } => "found link",
        Kind::DisplayDisconnected => "display disconnected",
        #[cfg(target_os = "linux")]
        Kind::ScreenshotFailed => "screenshot failed",
        #[cfg(target_os = "linux")]
        Kind::PickerUnavailable => "picker unavailable",
        Kind::Link(LinkNotice::Screenshot) => "link screenshot",
        Kind::Link(LinkNotice::Image) => "link image",
        Kind::ImageOpenFailed(_) => "image open failed",
        Kind::LinkOpening(_) => "link opening",
        Kind::ServicesLimit(_) => "services limit",
    }
}

fn close_generation(generation: u64, cx: &mut App) {
    if cx
        .try_global::<ToastWindow>()
        .is_some_and(|toast| toast.generation == generation)
    {
        close(cx);
    }
}

/// Linux: closes the notice when it is a capture failure, which the next
/// capture would otherwise take in.
#[cfg(target_os = "linux")]
pub(super) fn close_failure(cx: &mut App) {
    let failure = cx.try_global::<ToastWindow>().is_some_and(|toast| {
        toast
            .handle
            .read(cx)
            .is_ok_and(|toast| is_failure(&toast.kind))
    });
    if failure {
        close(cx);
    }
}

#[cfg(target_os = "linux")]
fn is_failure(kind: &Kind) -> bool {
    matches!(kind, Kind::ScreenshotFailed | Kind::PickerUnavailable)
}

pub(super) fn close(cx: &mut App) {
    if let Some(toast) = cx.try_global::<ToastWindow>() {
        let handle = toast.handle;
        cx.remove_global::<ToastWindow>();
        handle
            .update(cx, |_, window, _| window.remove_window())
            .ok();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tesseract_hint_tests {
    use super::Kind;

    #[test]
    fn the_hint_with_a_command_takes_clicks() {
        // Its Copy button needs the click; without a command it has no
        // control and stays click-through like the other notices.
        assert!(
            Kind::NeedsTesseract {
                command: Some("sudo apt install tesseract-ocr".into())
            }
            .interactive()
        );
        assert!(!Kind::NeedsTesseract { command: None }.interactive());
        assert!(!Kind::Failed.interactive());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod failure_notice_tests {
    use super::{Kind, is_failure};

    #[test]
    fn only_failure_notices_close_before_a_capture() {
        assert!(is_failure(&Kind::ScreenshotFailed));
        assert!(is_failure(&Kind::PickerUnavailable));
        assert!(!is_failure(&Kind::DisplayDisconnected));
        assert!(!is_failure(&Kind::NothingFound));
        assert!(!is_failure(&Kind::Reading));
    }
}
