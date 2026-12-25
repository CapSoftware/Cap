//! Drawing the card stack and turning pointer input into card actions.

use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Subscription, Window, div, img,
    prelude::FluentBuilder as _, px, svg,
};

use super::{
    Card, CardState, Job, Key, Stack, Then, anim, layout,
    native::{self, MenuRow},
    settings::{self, SaveButton},
};
use crate::{
    i18n::tr,
    screenshot_canvas::turn::Change,
    theme::{LocaleFont as _, Theme},
    ui,
};

const RADIUS: f32 = 10.;
const CORNER_BUTTON: f32 = 22.;

fn corner_glyph(icon: &str) -> f32 {
    match icon {
        "icons/x.svg" => 8.,
        "icons/cloud-upload.svg" => 12.,
        _ => 10.,
    }
}
const CORNER_INSET: f32 = 6.;
const CORNER_GAP: f32 = 4.;
const STRIP_HEIGHT: f32 = 30.;
const STRIP_TEXT: f32 = 12.;
const STRIP_ICON: f32 = 14.;
const MORE_WIDTH: f32 = 32.;
const CELL_PAD: f32 = 8.;
const DIVIDER: f32 = 1.;
/// A pressed control's fill and icon shrink to this; words stay put.
const PRESS_SCALE: f32 = 0.97;

fn press_inset(length: f32) -> f32 {
    length * (1. - PRESS_SCALE) / 2.
}

/// A control's fill under its content: it fades with the pointer
/// (`level`, from [`ui::hover_fade`]) and shrinks while `group` is pressed.
/// `size` is the control's size, or its height alone when its width follows
/// its content.
fn control_face(
    id: impl Into<gpui::ElementId>,
    group: &SharedString,
    size: (Option<f32>, f32),
    fill: (Hsla, Hsla, Hsla),
    level: f32,
) -> gpui::Stateful<gpui::Div> {
    let (rest, hover, pressed) = fill;
    let (width, height) = size;
    let (x, y) = (press_inset(width.unwrap_or(height)), press_inset(height));
    div()
        .id(id)
        // A group of its own gives the face the hitbox gpui needs to track
        // its control's press, without a pointer cursor.
        .group(SharedString::from(format!("{group}-face")))
        .absolute()
        .inset_0()
        .bg(ui::hover_blend(rest, hover, level))
        .group_active(group.clone(), move |style| {
            style
                .top(px(y))
                .bottom(px(y))
                .left(px(x))
                .right(px(x))
                .bg(pressed)
        })
}

fn control_icon(
    id: impl Into<gpui::ElementId>,
    group: &SharedString,
    icon: &'static str,
    size: f32,
    color: impl Into<Hsla>,
) -> impl IntoElement {
    // The box keeps its size, so a control sized by its content (the Get link
    // chip) does not narrow while the glyph shrinks.
    div()
        .size(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(icon)
                .id(id)
                .group(SharedString::from(format!("{group}-icon")))
                .size(px(size))
                .text_color(color.into())
                .group_active(group.clone(), move |style| {
                    style.size(px(size * PRESS_SCALE))
                }),
        )
}

fn strip_face(
    group: &SharedString,
    width: Option<f32>,
    level: f32,
    theme: &Theme,
) -> gpui::Stateful<gpui::Div> {
    control_face(
        "face",
        group,
        (width, STRIP_HEIGHT),
        {
            let hover = Hsla::from(theme.gray_3);
            (hover.opacity(0.), hover, theme.gray_4.into())
        },
        level,
    )
}

fn control_lift() -> Vec<gpui::BoxShadow> {
    vec![
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.10),
            offset: gpui::point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(0.5),
            inset: false,
        },
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.14),
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        },
        gpui::BoxShadow {
            color: gpui::hsla(0., 0., 0., 0.10),
            offset: gpui::point(px(0.), px(4.)),
            blur_radius: px(10.),
            spread_radius: px(-2.),
            inset: false,
        },
    ]
}
/// The upload ring: its size, line, the arc that goes round while the
/// upload runs, and how long one turn takes.
const RING: f32 = 30.;
const RING_STROKE: f32 = 3.;
const RING_ARC: f32 = std::f32::consts::FRAC_PI_2;
const RING_TURN: f32 = 0.9;
const DRAG_THRESHOLD: f32 = 4.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StripAction {
    Copy,
    Save,
    GetLink,
    Edit,
    Pin,
}

/// Whether the card has its ⋯ menu. Where it has none, the strip carries
/// what ⋯ would add: Save on Pro, and Pin.
fn menu_opens() -> bool {
    #[cfg(target_os = "linux")]
    {
        // X11 opens it at the pointer; Wayland as a popup of the card, at the
        // press (`linux_menu::place`).
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

impl StripAction {
    /// Pro trades Save for Get link, and Save moves into ⋯. Without the
    /// menu, Save and Pin stay in the strip.
    fn row(pro: bool, menu: bool, pin: bool) -> Vec<Self> {
        let mut row = vec![Self::Copy, if pro { Self::GetLink } else { Self::Save }];
        if pro && !menu {
            row.push(Self::Save);
        }
        row.push(Self::Edit);
        if pin && !menu {
            row.push(Self::Pin);
        }
        row
    }

    fn here(pro: bool) -> Vec<Self> {
        Self::row(pro, menu_opens(), settings::pin_available())
    }

    fn label(self) -> &'static str {
        match self {
            Self::Copy => tr::screenshot_card::copy(),
            Self::Save => tr::screenshot_card::save(),
            Self::GetLink => tr::screenshot_card::upload_tooltip(),
            Self::Edit => tr::screenshot_card::annotate_tooltip(),
            Self::Pin => tr::screenshot_card::menu::pin(),
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Self::Copy => tr::screenshot_card::copy_tooltip(),
            Self::Save => tr::screenshot_card::save_tooltip(),
            Self::GetLink => tr::screenshot_card::upload_tooltip(),
            Self::Edit => tr::screenshot_card::annotate_tooltip(),
            Self::Pin => tr::screenshot_card::menu::pin(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Copy => "icons/copy.svg",
            Self::Save => "icons/download.svg",
            Self::GetLink => "icons/link.svg",
            Self::Edit => "icons/pencil.svg",
            Self::Pin => "icons/pin.svg",
        }
    }

    fn key(self) -> Option<Key> {
        match self {
            Self::Copy => Some(Key::Copy),
            Self::Save => Some(Key::Save),
            Self::GetLink => Some(Key::Upload),
            Self::Edit => Some(Key::Annotate),
            Self::Pin => None,
        }
    }

    fn job(self) -> Option<Job> {
        match self {
            Self::Copy => Some(Job::Copy),
            Self::Save => Some(Job::Save),
            Self::GetLink | Self::Edit | Self::Pin => None,
        }
    }

    fn primary(self, pro: bool) -> bool {
        match self {
            Self::GetLink => true,
            Self::Copy => !pro,
            Self::Save | Self::Edit | Self::Pin => false,
        }
    }

    fn element_id(self) -> &'static str {
        match self {
            Self::Copy => "screenshot-card-copy",
            Self::Save => "screenshot-card-save",
            Self::GetLink => "screenshot-card-get-link",
            Self::Edit => "screenshot-card-annotate",
            Self::Pin => "screenshot-card-pin",
        }
    }
}

/// Whether the strip names its actions in words: when every label, with its
/// padding and dividers, fits on a card `card_width` wide, beside ⋯ when
/// `more`. Otherwise the actions show as icons and name themselves in their
/// tooltips.
fn strip_words(card_width: f32, label_widths: &[f32], more: bool) -> bool {
    let cells = label_widths.len() + usize::from(more);
    let needed: f32 = label_widths
        .iter()
        .map(|width| width + CELL_PAD * 2.)
        .sum::<f32>()
        + DIVIDER * cells.saturating_sub(1) as f32
        + if more { MORE_WIDTH } else { 0. };
    needed <= card_width
}

fn strip_text_width(text: &str, window: &Window) -> f32 {
    let mut font = gpui::font(crate::theme::UI_FONT);
    font.weight = FontWeight::MEDIUM;
    font.fallbacks = crate::theme::locale_font_fallbacks(crate::i18n::current());
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.to_string().into(), px(STRIP_TEXT), &[run], None)
            .width,
    )
    .ceil()
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MenuAction {
    Save,
    SaveAs,
    Annotate,
    Pin,
    ExtractText,
    Upload,
    LinkOptions,
    Preview,
    Reveal,
    Hide,
    Close,
    Change(Change),
    /// macOS: open in the app at this path.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    OpenIn(std::path::PathBuf),
    /// Windows: the system's Open with chooser.
    #[cfg_attr(not(windows), allow(dead_code))]
    ChooseApp,
    Share,
    Email,
    Print,
    Trash,
}

#[derive(Clone, Debug)]
enum MenuEntry {
    Row(MenuAction, &'static str, Option<Key>),
    Sub(&'static str, Vec<(MenuAction, String)>),
    Separator,
}

#[derive(Default)]
struct MenuState {
    /// Opened from the strip's ⋯ rather than a right-click: the strip
    /// already shows Edit.
    more: bool,
    /// Save left the strip for Get link, so the menu offers it.
    pro: bool,
    extract_text: bool,
    /// An editor is open on the capture: turns and sizes are made there.
    editing: bool,
    can_trash: bool,
    /// macOS: the apps that open the capture, the default first.
    apps: Vec<(String, std::path::PathBuf)>,
}

/// The right-click menu, and the strip's ⋯: Cap's own actions first, then
/// turning and size, then handing the capture to the system, then where it
/// lives.
fn menu(state: &MenuState) -> Vec<MenuEntry> {
    let offered = super::actions::OFFERED;
    #[cfg(target_os = "linux")]
    let offered = super::actions::Offered {
        open_with: offered.open_with && crate::linux_hand_off::open_with_available(),
        email: offered.email && crate::linux_hand_off::email_available(),
        print: offered.print && crate::linux_hand_off::print_available(),
        ..offered
    };
    let mut rows = Vec::new();
    if !state.more {
        rows.push(MenuEntry::Row(
            MenuAction::Annotate,
            tr::screenshot_card::menu::open_editor(),
            Some(Key::Annotate),
        ));
    }
    if state.pro {
        rows.push(MenuEntry::Row(
            MenuAction::Save,
            tr::screenshot_card::save(),
            Some(Key::Save),
        ));
    }
    if settings::pin_available() {
        rows.push(MenuEntry::Row(MenuAction::Pin, tr::screenshot_card::menu::pin(), None));
    }
    if state.extract_text {
        rows.push(MenuEntry::Row(
            MenuAction::ExtractText,
            tr::screenshot_card::menu::extract_text(),
            None,
        ));
    }
    rows.extend([
        MenuEntry::Separator,
        MenuEntry::Row(
            MenuAction::Upload,
            if state.pro {
                tr::screenshot_card::menu::upload()
            } else {
                tr::screenshot_card::menu::upload_pro()
            },
            Some(Key::Upload),
        ),
        MenuEntry::Row(
            MenuAction::LinkOptions,
            tr::screenshot_card::menu::upload_with_options(),
            Some(Key::LinkOptions),
        ),
        MenuEntry::Row(MenuAction::Preview, tr::screenshot_card::menu::quick_look(), Some(Key::QuickLook)),
        MenuEntry::Row(MenuAction::SaveAs, tr::screenshot_card::menu::save_as(), None),
    ]);
    if !state.editing {
        rows.extend([
            MenuEntry::Separator,
            MenuEntry::Sub(
                tr::screenshot_card::menu::turn(),
                [
                    (Change::TurnLeft, tr::screenshot_card::menu::turn_left()),
                    (Change::TurnRight, tr::screenshot_card::menu::turn_right()),
                    (
                        Change::FlipHorizontal,
                        tr::screenshot_card::menu::flip_horizontal(),
                    ),
                    (
                        Change::FlipVertical,
                        tr::screenshot_card::menu::flip_vertical(),
                    ),
                ]
                .into_iter()
                .map(|(change, text)| (MenuAction::Change(change), text.to_string()))
                .collect(),
            ),
            MenuEntry::Sub(
                tr::screenshot_card::menu::resize(),
                [75, 50, 25]
                    .into_iter()
                    .map(|percent| {
                        (
                            MenuAction::Change(Change::Scale(percent)),
                            format!("{percent}%"),
                        )
                    })
                    .chain([(
                        MenuAction::Annotate,
                        tr::screenshot_card::menu::resize_other().to_string(),
                    )])
                    .collect(),
            ),
        ]);
    }
    let mut hand_off = Vec::new();
    if offered.open_with {
        if cfg!(any(windows, target_os = "linux")) {
            hand_off.push(MenuEntry::Row(
                MenuAction::ChooseApp,
                tr::screenshot_card::menu::open_with_choose(),
                None,
            ));
        } else if !state.apps.is_empty() {
            hand_off.push(MenuEntry::Sub(
                tr::screenshot_card::menu::open_with(),
                state
                    .apps
                    .iter()
                    .map(|(name, app)| (MenuAction::OpenIn(app.clone()), name.clone()))
                    .collect(),
            ));
        }
    }
    if offered.share {
        hand_off.push(MenuEntry::Row(
            MenuAction::Share,
            tr::screenshot_card::menu::share(),
            None,
        ));
    }
    if offered.email {
        hand_off.push(MenuEntry::Row(
            MenuAction::Email,
            tr::screenshot_card::menu::email(),
            None,
        ));
    }
    if offered.print {
        hand_off.push(MenuEntry::Row(
            MenuAction::Print,
            tr::screenshot_card::menu::print(),
            None,
        ));
    }
    if !hand_off.is_empty() {
        rows.push(MenuEntry::Separator);
        rows.extend(hand_off);
    }
    rows.extend([
        MenuEntry::Separator,
        MenuEntry::Row(MenuAction::Reveal, reveal_label(), None),
    ]);
    if state.can_trash {
        rows.push(MenuEntry::Row(MenuAction::Trash, trash_label(), None));
    }
    rows.extend([
        MenuEntry::Separator,
        MenuEntry::Row(MenuAction::Hide, tr::screenshot_card::menu::hide(), None),
        MenuEntry::Row(
            MenuAction::Close,
            tr::screenshot_card::menu::close(),
            Some(Key::Close),
        ),
    ]);
    // A group left empty leaves no separator behind.
    rows.dedup_by(|next, kept| {
        matches!((next, kept), (MenuEntry::Separator, MenuEntry::Separator))
    });
    if matches!(rows.first(), Some(MenuEntry::Separator)) {
        rows.remove(0);
    }
    rows
}

fn menu_rows(entries: &[MenuEntry]) -> Vec<MenuRow> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Row(_, label, key) => MenuRow::Item(label.to_string(), *key),
            MenuEntry::Sub(label, items) => MenuRow::Sub(
                label.to_string(),
                items.iter().map(|(_, text)| text.clone()).collect(),
            ),
            MenuEntry::Separator => MenuRow::Separator,
        })
        .collect()
}

fn picked_action(entries: &[MenuEntry], (row, sub): native::Picked) -> Option<MenuAction> {
    match (entries.get(row)?, sub) {
        (MenuEntry::Row(action, _, _), None) => Some(action.clone()),
        (MenuEntry::Sub(_, items), Some(sub)) => items.get(sub).map(|(action, _)| action.clone()),
        _ => None,
    }
}

fn trash_label() -> &'static str {
    if cfg!(windows) {
        tr::screenshot_card::menu::move_to_recycle_bin()
    } else {
        tr::screenshot_card::menu::move_to_trash()
    }
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr::screenshot_card::menu::show_in_finder()
    } else if cfg!(windows) {
        tr::screenshot_card::menu::show_in_explorer()
    } else {
        tr::screenshot_card::menu::show_in_folder()
    }
}

pub struct CardView {
    model: Entity<Stack>,
    theme: Theme,
    /// Where the left button went down on a card, until it moves far enough
    /// to become a file drag or comes back up.
    press: Option<(u64, Point<Pixels>)>,
    /// Set by a pill or corner button on mouse-down, before the card sees
    /// it: a press that starts on a control never becomes a file drag.
    control_pressed: std::rc::Rc<std::cell::Cell<bool>>,
    /// The card the left button is held on. gpui reports a pressed element
    /// as not hovered once the pointer moves, but the card keeps its hover
    /// (and a pressed control stays pressed) until the button comes up.
    held: Option<u64>,
    /// The card a two-finger swipe started on. The card slides away under
    /// the pointer as it goes, so the rest of the gesture is followed from
    /// the window, not the card.
    swiping: Option<u64>,
    /// Wakes the view when a steady phase ends (see `anim::redraw_while`).
    ticker: Option<gpui::Task<()>>,
    /// Replaced by a new window (stack to tab or back): keeps its last frame
    /// until it closes.
    retired: bool,
    /// Keyed by card width, plan and language.
    strip_words: Option<((u32, bool, u8), bool)>,
    /// Takes the card keys once a click gives the window the keyboard (see
    /// `super::wayland_keys`).
    #[cfg(target_os = "linux")]
    focus: gpui::FocusHandle,
    _observe: Subscription,
}

fn card_tip(
    control: gpui::Stateful<gpui::Div>,
    theme: Theme,
    label: &'static str,
    chips: &'static [&'static str],
) -> gpui::Stateful<gpui::Div> {
    #[cfg(target_os = "linux")]
    if crate::app_windows::uses_wayland() {
        return control
            .tooltip(move |_, cx| {
                ui::Tooltip::new(&theme, super::tooltip_text(label, chips))
                    .style(ui::TooltipStyle::Light)
                    .view(cx)
            })
            .tooltip_show_delay(anim::TOOLTIP_DELAY);
    }
    let _ = (theme, label, chips);
    control
}

impl CardView {
    pub fn new(model: Entity<Stack>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::bind_window(window, cx);
        let theme = Theme::for_window(window, cx, false);
        let observe = cx.observe(&model, |this: &mut Self, _, cx| {
            if !this.retired {
                cx.notify();
            }
        });
        #[cfg(target_os = "linux")]
        let focus = cx.focus_handle();
        #[cfg(target_os = "linux")]
        if super::wayland_keys::active() {
            window.focus(&focus, cx);
        }
        Self {
            model,
            theme,
            press: None,
            control_pressed: Default::default(),
            held: None,
            swiping: None,
            ticker: None,
            retired: false,
            strip_words: None,
            #[cfg(target_os = "linux")]
            focus,
            _observe: observe,
        }
    }

    /// Stops drawing: the window keeps showing its last frame until it is
    /// closed, while its replacement opens.
    pub fn retire(&mut self) {
        self.retired = true;
        self.ticker = None;
    }

    fn strip_words(&mut self, card_width: f32, pro: bool, window: &Window) -> bool {
        let at = (card_width.to_bits(), pro, crate::i18n::current() as u8);
        if let Some((measured, words)) = self.strip_words
            && measured == at
        {
            return words;
        }
        // Get link reads Update link on a card whose link shows an earlier
        // version: the longer of the two decides, so every card agrees.
        let widths: Vec<f32> = StripAction::here(pro)
            .iter()
            .map(|action| match action {
                StripAction::GetLink => strip_text_width(action.label(), window)
                    .max(strip_text_width(tr::screenshot_card::update_link(), window)),
                _ => strip_text_width(action.label(), window),
            })
            .collect();
        let words = strip_words(card_width, &widths, menu_opens());
        self.strip_words = Some((at, words));
        words
    }

    fn update_stack(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Stack, &mut Context<Stack>)) {
        self.model.update(cx, f);
    }

    /// Save: to the export location, or a chosen file when the setting asks
    /// for one or ⌥ is held.
    pub fn save(&mut self, id: u64, alt: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ask = alt ^ (self.model.read(cx).save_button() == SaveButton::Ask);
        if !ask {
            self.update_stack(cx, |stack, cx| {
                stack.save_to_export_location(id, Then::Close, cx)
            });
            return;
        }
        self.save_as(id, window, cx);
    }

    fn save_as(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some((bundle, stem)) = self
            .model
            .read(cx)
            .card(id)
            .map(|card| (card.bundle.clone(), card.stem.clone()))
        else {
            return;
        };
        // Starts where Save writes, with the name Save would give it.
        let (dir, name) = match super::hooks(cx).save_as {
            Some(defaults) => defaults(&bundle),
            None => (settings::export_dir(), format!("{stem}.png")),
        };
        let extension = std::path::Path::new(&name)
            .extension()
            .map(|extension| extension.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png".into());
        self.update_stack(cx, |stack, cx| stack.set_choosing(id, true, cx));
        let model = self.model.clone();
        cx.spawn_in(window, async move |_, cx| {
            let chosen = native::choose_save_path_in(&dir, &name, &extension, cx).await;
            let card_open = model.update(cx, |stack, cx| {
                stack.set_choosing(id, false, cx);
                stack.card(id).is_some()
            });
            match chosen {
                Ok(Some(file)) if card_open => {
                    model.update(cx, |stack, cx| stack.save_to_file(id, file, cx));
                }
                // Closed while the panel was up: the save was still asked for.
                Ok(Some(file)) => {
                    let Ok(saved) = cx.update(|_, cx| {
                        crate::screenshot_output::save_bundle_to(bundle, file, cx)
                    }) else {
                        return;
                    };
                    match saved.await {
                        Ok(file) => tracing::info!(path = %file.display(), "screenshot saved"),
                        Err(error) => tracing::error!("saving the screenshot failed: {error}"),
                    }
                }
                Ok(None) => {}
                Err(error) => tracing::warn!("save panel failed: {error}"),
            }
        })
        .detach();
    }

    /// Get link; with ⌥ held, its options first.
    fn get_link(&mut self, id: u64, options: bool, window: &mut Window, cx: &mut Context<Self>) {
        if options {
            self.link_options(id, window, cx);
        } else {
            self.update_stack(cx, |stack, cx| stack.upload(id, cx));
        }
    }

    /// Opens the options for a new link beside the card. A capture that
    /// already has a link keeps it, and Get link copies it as usual.
    pub fn link_options(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let (has_link, name) = {
            let stack = self.model.read(cx);
            (stack.has_link(id), stack.link_name(id))
        };
        if has_link {
            self.update_stack(cx, |stack, cx| stack.upload(id, cx));
            return;
        }
        let organizations = crate::store::auth_snapshot()
            .organizations
            .into_iter()
            .map(|organization| (organization.id, organization.name))
            .collect();
        let near = window.bounds();
        let work_area = window
            .display(cx)
            .map(|display| display.visible_bounds())
            .unwrap_or(near);
        // The card stays while its options are open.
        self.update_stack(cx, |stack, cx| stack.set_choosing(id, true, cx));
        let model = self.model.clone();
        let opened = super::link_options::open(
            super::link_options::Request {
                name: name.unwrap_or_default(),
                organizations,
                near,
            },
            work_area,
            move |choice, cx| {
                model.update(cx, |stack, cx| {
                    stack.set_choosing(id, false, cx);
                    if let Some(options) = choice {
                        stack.upload_with(id, options, cx);
                    }
                });
            },
            cx,
        );
        if !opened {
            self.update_stack(cx, |stack, cx| stack.set_choosing(id, false, cx));
        }
    }

    fn context_menu(&mut self, id: u64, more: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The card's tooltip and key row sit above menus, so they go first.
        self.update_stack(cx, |stack, cx| stack.close_tip_now(cx));
        let state = {
            let stack = self.model.read(cx);
            MenuState {
                more,
                pro: stack.pro,
                extract_text: super::hooks(cx).extract_text.is_some(),
                editing: stack.editing(id, cx),
                can_trash: stack.can_trash(id),
                #[cfg(target_os = "macos")]
                apps: stack
                    .hand_off(id)
                    .map(|file| super::actions::apps_to_open(&file))
                    .unwrap_or_default(),
                #[cfg(not(target_os = "macos"))]
                apps: Vec::new(),
            }
        };
        let entries = menu(&state);
        let rows = menu_rows(&entries);
        #[cfg(windows)]
        let hwnd = native::hwnd(window);
        #[cfg(target_os = "macos")]
        let stack_window = crate::platform::native_window(window);
        #[cfg(target_os = "linux")]
        let place = crate::linux_menu::place(window);
        cx.spawn_in(window, async move |this, cx| {
            // The menu runs its own event loop: nothing of the app may be
            // borrowed while it is up, so it runs here between updates.
            // The card sits above pop-up menus, so it steps under them while
            // its own menu is up, or it would cover the menu.
            #[cfg(target_os = "macos")]
            let picked = {
                if let Some(native) = &stack_window {
                    crate::platform::set_panel_level(native, super::POP_UP_MENU_LEVEL - 1);
                }
                let picked = native::context_menu(&rows);
                if let Some(native) = &stack_window {
                    crate::platform::set_panel_level(native, super::overlay_level());
                }
                picked
            };
            #[cfg(windows)]
            let picked = hwnd.and_then(|hwnd| native::context_menu_for(hwnd, &rows));
            #[cfg(target_os = "linux")]
            let picked = match place {
                Some(place) => {
                    // A row with its own menu shows as a heading over its rows.
                    let mut index = Vec::new();
                    let mut entries = Vec::new();
                    for (row, entry) in rows.iter().enumerate() {
                        match entry {
                            MenuRow::Item(label, key) => {
                                index.push(Some((row, None)));
                                entries.push(crate::linux_menu::Entry::Item {
                                    label: label.clone().into(),
                                    keys: key.filter(|key| !key.chips().is_empty()).map(|key| {
                                        key.chips()
                                            .iter()
                                            .map(|chip| match *chip {
                                                "ctrl" => "Ctrl",
                                                chip => chip,
                                            })
                                            .collect::<Vec<_>>()
                                            .join("+")
                                            .into()
                                    }),
                                    checked: false,
                                });
                            }
                            MenuRow::Separator => {
                                index.push(None);
                                entries.push(crate::linux_menu::Entry::Separator);
                            }
                            MenuRow::Sub(label, items) => {
                                index.push(None);
                                entries.push(crate::linux_menu::Entry::Header(label.clone().into()));
                                for (sub, item) in items.iter().enumerate() {
                                    index.push(Some((row, Some(sub))));
                                    entries.push(crate::linux_menu::Entry::Item {
                                        label: item.clone().into(),
                                        keys: None,
                                        checked: false,
                                    });
                                }
                            }
                        }
                    }
                    // The card stays while its menu is open. Held and
                    // released through the live stack, not this view, which a
                    // new capture can replace while the menu is up.
                    let app: &mut gpui::AsyncApp = cx;
                    app.update(|cx| super::set_menu_open(id, true, cx));
                    let picked = crate::linux_menu::choose(entries, place, app).await;
                    app.update(|cx| super::set_menu_open(id, false, cx));
                    picked.and_then(|picked| index.get(picked).copied().flatten())
                }
                None => None,
            };
            #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
            let picked: Option<native::Picked> = {
                let _ = &rows;
                None
            };
            let Some(action) = picked.and_then(|picked| picked_action(&entries, picked)) else {
                return;
            };
            this.update_in(cx, |view, window, cx| view.menu_action(id, action, window, cx))
                .ok();
        })
        .detach();
    }

    fn menu_action(
        &mut self,
        id: u64,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            MenuAction::Save => self.save(id, false, window, cx),
            MenuAction::SaveAs => self.save_as(id, window, cx),
            MenuAction::Annotate => self.update_stack(cx, |stack, cx| stack.annotate(id, cx)),
            MenuAction::Pin => self.update_stack(cx, |stack, cx| stack.pin(id, cx)),
            MenuAction::ExtractText => self.update_stack(cx, |stack, cx| {
                // Read from the capture as last edited, after an older edit
                // is drawn again.
                if !stack.wait_on_stack(id, cx, move |stack, cx| extract_text(stack, id, cx)) {
                    extract_text(stack, id, cx);
                }
            }),
            MenuAction::Upload => self.update_stack(cx, |stack, cx| stack.upload(id, cx)),
            MenuAction::LinkOptions => self.link_options(id, window, cx),
            MenuAction::Preview => self.update_stack(cx, |stack, cx| stack.toggle_preview(id, cx)),
            MenuAction::Reveal => self.update_stack(cx, |stack, cx| stack.reveal(id, cx)),
            MenuAction::Hide => self.update_stack(cx, |stack, cx| stack.set_folded(true, cx)),
            MenuAction::Close => self.update_stack(cx, |stack, cx| stack.close(id, cx)),
            MenuAction::Change(change) => {
                self.update_stack(cx, |stack, cx| stack.change(id, change, cx))
            }
            MenuAction::Trash => self.update_stack(cx, |stack, cx| stack.trash(id, cx)),
            MenuAction::OpenIn(_)
            | MenuAction::ChooseApp
            | MenuAction::Share
            | MenuAction::Email
            | MenuAction::Print => self.hand_off(id, action, window, cx),
        }
    }

    /// Gives the capture to another app, email, the printer or the share
    /// panel, the platform's own way.
    fn hand_off(
        &mut self,
        id: u64,
        action: MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // An older edit is drawn again first; the hand-off then goes on.
        let (handle, view, again) = (window.window_handle(), cx.weak_entity(), action.clone());
        let waits = self.model.update(cx, |stack, cx| {
            stack.wait_for_edit(id, cx, move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.hand_off(id, again, window, cx))
                        .ok();
                });
            })
        });
        if waits {
            return;
        }
        let Some(file) = self.model.read(cx).hand_off(id) else {
            return;
        };
        tracing::info!(?action, "screenshot card hands off its capture");
        #[cfg(target_os = "macos")]
        {
            let stack_window = crate::platform::native_window(window);
            match action {
                MenuAction::OpenIn(app) => {
                    super::actions::open_in(&file, &app);
                }
                MenuAction::Email => {
                    if !super::actions::email(&file) {
                        tracing::warn!("no email service to hand the screenshot to");
                    }
                }
                MenuAction::Share => {
                    // The picker's menu opens from the card, which sits over
                    // menus: it steps under them while the picker is up.
                    if let Some(native) = &stack_window {
                        crate::platform::set_panel_level(native, super::POP_UP_MENU_LEVEL - 1);
                    }
                    let at = window.mouse_position();
                    let anchor = gpui::Bounds::new(at, gpui::size(px(1.), px(1.)));
                    crate::screenshot_canvas::share_mac::show_share_picker(
                        window,
                        &file,
                        Some(anchor),
                    );
                    if let Some(native) = &stack_window {
                        crate::platform::set_panel_level(native, super::overlay_level());
                    }
                }
                MenuAction::Print => {
                    let ns = crate::platform::ns_window(window);
                    cx.spawn_in(window, async move |_, _| {
                        if let Some(ns) = ns {
                            crate::screenshot_canvas::share_mac::print_image(&ns, &file);
                        }
                    })
                    .detach();
                }
                _ => {}
            }
        }
        #[cfg(windows)]
        {
            let _ = &cx;
            let Some(hwnd) = native::hwnd(window) else {
                return;
            };
            let done = match action {
                MenuAction::ChooseApp => super::actions::choose_app(hwnd, &file),
                MenuAction::Print => super::actions::print(hwnd, &file),
                MenuAction::Share => {
                    let title = file
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    super::actions::share(hwnd, &file, &title)
                        .map_err(|error| tracing::warn!(error, "the share panel did not open"))
                        .is_ok()
                }
                _ => true,
            };
            if !done {
                tracing::warn!(?action, "the system did not take the screenshot");
            }
        }
        #[cfg(target_os = "linux")]
        {
            let parent = crate::platform::LinuxFileDialogParent::from_window(window);
            let task = match action {
                MenuAction::ChooseApp => crate::linux_hand_off::open_with(cx, parent, file),
                MenuAction::Email => crate::linux_hand_off::email(cx, parent, file),
                MenuAction::Print => crate::linux_hand_off::print(cx, parent, file),
                _ => return,
            };
            cx.spawn(async move |_, _| {
                if let Err(error) = task.await {
                    tracing::warn!(?action, error, "the desktop did not take the screenshot");
                }
            })
            .detach();
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        let _ = (file, window, cx);
    }

    /// Dark and see-through, so it reads on any capture.
    fn corner_button(
        &self,
        id: impl Into<gpui::ElementId>,
        icon: &'static str,
        label: &'static str,
        key: Option<Key>,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let id: gpui::ElementId = id.into();
        let chips: &'static [&'static str] = key.map_or(&[], |key| key.chips());
        let group: SharedString = format!("{id:?}").into();
        self.with_tip(
            div()
                .id(id.clone())
                .size(px(CORNER_BUTTON))
                .flex()
                .items_center()
                .justify_center(),
            vec![
                control_icon(
                    "icon",
                    &group,
                    icon,
                    corner_glyph(icon),
                    gpui::white(),
                )
                .into_any_element(),
            ],
            (Some(CORNER_BUTTON), CORNER_BUTTON),
            &id,
            label,
            chips,
            on_click,
            window,
            cx,
        )
    }

    /// Get link without Pro: the cloud and its Pro marker, so the upgrade
    /// stays in sight on every hovered card.
    fn pro_link_button(
        &self,
        id: u64,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let id: gpui::ElementId = ("screenshot-card-upload", id).into();
        let group: SharedString = format!("{id:?}").into();
        self.with_tip(
            div()
                .id(id.clone())
                .h(px(CORNER_BUTTON))
                .pl(px(7.))
                .pr(px(4.))
                .flex()
                .items_center()
                .gap(px(5.)),
            vec![
                control_icon(
                    "icon",
                    &group,
                    "icons/cloud-upload.svg",
                    corner_glyph("icons/cloud-upload.svg"),
                    gpui::white(),
                )
                .into_any_element(),
                div()
                    .h(px(14.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(self.theme.blue_9)
                    .text_color(gpui::white())
                    .text_size(px(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr::pro_link::badge())
                    .into_any_element(),
            ],
            (None, CORNER_BUTTON),
            &id,
            tr::pro_link::tooltip(),
            Key::Upload.chips(),
            on_click,
            window,
            cx,
        )
    }

    /// A round control over the capture: `content` sits on a face that
    /// carries its fill and lift. `size` is as [`control_face`] takes it.
    #[allow(clippy::too_many_arguments)]
    fn with_tip(
        &self,
        control: gpui::Stateful<gpui::Div>,
        content: Vec<AnyElement>,
        size: (Option<f32>, f32),
        id: &gpui::ElementId,
        label: &'static str,
        chips: &'static [&'static str],
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let theme = self.theme;
        let owner: SharedString = format!("{id:?}").into();
        let (fade, level) = ui::hover_fade(window, cx, SharedString::from(format!("{owner}-fade")));
        let fill = (
            gpui::black().opacity(0.5),
            gpui::black().opacity(0.64),
            gpui::black().opacity(0.76),
        );
        control
            .group(owner.clone())
            .relative()
            .flex_shrink_0()
            .child(
                control_face("face", &owner, size, fill, level)
                    .rounded_full()
                    .shadow(control_lift()),
            )
            .children(content)
            .on_mouse_down(MouseButton::Left, {
                let pressed = self.control_pressed.clone();
                move |_, _, _| pressed.set(true)
            })
            .map(|control| card_tip(control, theme, label, chips))
            .on_hover({
                let model = self.model.clone();
                move |hovered: &bool, _, cx| {
                    let hovered = *hovered;
                    fade.update(cx, |fade, cx| {
                        fade.set_hovered(hovered);
                        cx.notify();
                    });
                    model.update(cx, |stack, cx| {
                        stack.tip_hover(owner.clone(), (theme, label, chips), hovered, cx)
                    });
                }
            })
            .on_click(on_click)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn strip_cell(
        &self,
        id: gpui::ElementId,
        label: &'static str,
        tooltip: &'static str,
        icon: &'static str,
        words: bool,
        done: bool,
        primary: bool,
        key: Option<Key>,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let theme = self.theme;
        let chips: &'static [&'static str] = key.map_or(&[], |key| key.chips());
        let ink = if primary {
            theme.blue_11
        } else {
            theme.gray_12
        };
        let owner: SharedString = format!("{id:?}").into();
        let (fade, level) = ui::hover_fade(window, cx, SharedString::from(format!("{owner}-fade")));
        div()
            .id(id)
            .group(owner.clone())
            .relative()
            .h_full()
            .min_w_0()
            .map(|this| {
                if words {
                    this.flex_grow(1.)
                } else {
                    this.flex_1()
                }
            })
            .px(px(CELL_PAD))
            .flex()
            .items_center()
            .justify_center()
            .text_color(ink)
            .child(strip_face(&owner, None, level, &theme))
            .on_mouse_down(MouseButton::Left, {
                let pressed = self.control_pressed.clone();
                move |_, _, _| pressed.set(true)
            })
            .map(|this| {
                if done {
                    this.child(control_icon("icon", &owner, "icons/check.svg", STRIP_ICON, ink))
                } else if words {
                    this.whitespace_nowrap().child(label)
                } else {
                    this.child(control_icon("icon", &owner, icon, STRIP_ICON, ink))
                }
            })
            .map(|control| card_tip(control, theme, tooltip, chips))
            .on_hover({
                let model = self.model.clone();
                move |hovered: &bool, _, cx| {
                    let hovered = *hovered;
                    fade.update(cx, |fade, cx| {
                        fade.set_hovered(hovered);
                        cx.notify();
                    });
                    model.update(cx, |stack, cx| {
                        stack.tip_hover(owner.clone(), (theme, tooltip, chips), hovered, cx)
                    });
                }
            })
            .on_click(on_click)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn strip(
        &self,
        id: u64,
        pro: bool,
        link_earlier: bool,
        words: bool,
        done: impl Fn(Job) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let divider = || {
            div()
                .w(px(DIVIDER))
                .h(px(14.))
                .flex_shrink_0()
                .bg(theme.gray_5)
        };
        let mut strip = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(STRIP_HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            // The card's clip is square, so the strip rounds its own corners.
            .rounded_b(px(RADIUS))
            .overflow_hidden()
            .bg(theme.gray_1)
            .border_t_1()
            .border_color(theme.gray_5)
            .text_size(px(STRIP_TEXT))
            .font_weight(FontWeight::MEDIUM);
        for (index, action) in StripAction::here(pro).into_iter().enumerate() {
            if index > 0 {
                strip = strip.child(divider());
            }
            let on_click = cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                let alt = event.modifiers().alt;
                match action {
                    StripAction::Copy => this.update_stack(cx, |stack, cx| stack.copy(id, alt, cx)),
                    StripAction::Save => this.save(id, alt, window, cx),
                    StripAction::GetLink => this.get_link(id, alt, window, cx),
                    StripAction::Edit => this.update_stack(cx, |stack, cx| stack.annotate(id, cx)),
                    StripAction::Pin => this.update_stack(cx, |stack, cx| stack.pin(id, cx)),
                }
            });
            let (label, tooltip) = match action {
                StripAction::GetLink if link_earlier => (
                    tr::screenshot_card::update_link(),
                    tr::screenshot_card::update_link(),
                ),
                _ => (action.label(), action.tooltip()),
            };
            strip = strip.child(self.strip_cell(
                (action.element_id(), id).into(),
                label,
                tooltip,
                action.icon(),
                words,
                action.job().is_some_and(&done),
                action.primary(pro),
                action.key(),
                on_click,
                window,
                cx,
            ));
        }
        if !menu_opens() {
            return strip.into_any_element();
        }
        let more: gpui::ElementId = ("screenshot-card-more", id).into();
        let owner: SharedString = format!("{more:?}").into();
        let (fade, level) = ui::hover_fade(window, cx, SharedString::from(format!("{owner}-fade")));
        strip
            .child(divider())
            .child(
                div()
                    .id(more)
                    .group(owner.clone())
                    .relative()
                    .h_full()
                    .w(px(MORE_WIDTH))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(strip_face(&owner, Some(MORE_WIDTH), level, &theme))
                    .on_mouse_down(MouseButton::Left, {
                        let pressed = self.control_pressed.clone();
                        move |_, _, _| pressed.set(true)
                    })
                    .child(control_icon(
                        "icon",
                        &owner,
                        "icons/more-horizontal.svg",
                        STRIP_ICON + 2.,
                        theme.gray_11,
                    ))
                    .map(|control| card_tip(control, theme, tr::screenshot_card::more(), &[]))
                    .on_hover({
                        let model = self.model.clone();
                        move |hovered: &bool, _, cx| {
                            let hovered = *hovered;
                            fade.update(cx, |fade, cx| {
                                fade.set_hovered(hovered);
                                cx.notify();
                            });
                            model.update(cx, |stack, cx| {
                                stack.tip_hover(
                                    owner.clone(),
                                    (theme, tr::screenshot_card::more(), &[]),
                                    hovered,
                                    cx,
                                )
                            });
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.context_menu(id, true, window, cx);
                    })),
            )
            .into_any_element()
    }

    fn undo_pill(&self, id: u64, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(("screenshot-card-undo", id))
            .h(px(24.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(5.))
            .rounded_full()
            .bg(gpui::white().opacity(0.18))
            .active(|style| style.bg(gpui::white().opacity(0.3)))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(gpui::white())
            .on_mouse_down(MouseButton::Left, {
                let pressed = self.control_pressed.clone();
                move |_, _, _| pressed.set(true)
            })
            .child(
                svg()
                    .path("icons/undo.svg")
                    .size(px(11.))
                    .text_color(gpui::white()),
            )
            .child(tr::screenshot_card::undo())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.update_stack(cx, |stack, cx| stack.undo_trash(id, cx));
            }))
            .into_any_element()
    }

    fn render_preparing(
        &self,
        row: &super::preparing::Preparing,
        layout: (f32, f32, settings::Side),
        motion: Motion,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.id;
        let title = if row.failed {
            tr::capture_overlay::timer::screenshot_failed()
        } else {
            tr::recordings_overlay::progress::saving_image()
        };
        let spin = ring_angle(
            motion.now.saturating_duration_since(row.started),
            motion.reduce,
        );
        let close: SharedString = format!("screenshot-saving-close-{id}").into();
        let group: SharedString = format!("screenshot-saving-{id}").into();
        div()
            .id(("screenshot-saving", id))
            .debug_selector(move || format!("screenshot-saving-{id}"))
            .group(group.clone())
            .relative()
            .flex_shrink_0()
            .w(px(layout.0))
            .h(px(layout.1))
            .top(px(motion.stack_y))
            .rounded(px(RADIUS))
            .bg(gpui::rgb(0x28292b))
            .shadow_lg()
            .aria_label(title)
            .when_some(row.image.as_ref(), |this, image| {
                this.child(
                    img(image.read(cx).clone())
                        .absolute()
                        .inset_0()
                        .size_full()
                        .rounded(px(RADIUS))
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .when(row.image.is_some(), |this| {
                        this.bg(gpui::black().opacity(0.68))
                    })
                    .border_1()
                    .border_color(gpui::white().opacity(0.12))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .text_color(gpui::white())
                    .when(!row.failed, |this| {
                        this.child(upload_ring(Some(spin), gpui::white()))
                    })
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_center()
                            .child(title),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(CORNER_INSET))
                    .left(px(CORNER_INSET))
                    .invisible()
                    .group_hover(group, |style| style.visible())
                    .child(
                        div()
                            .id(("screenshot-saving-close", id))
                            .group(close.clone())
                            .role(gpui::Role::Button)
                            .aria_label(tr::screenshot_card::close_tooltip())
                            .size(px(CORNER_BUTTON))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(gpui::black().opacity(0.5))
                            .hover(|this| this.bg(gpui::black().opacity(0.72)))
                            .child(control_icon(
                                "icon",
                                &close,
                                "icons/x.svg",
                                corner_glyph("icons/x.svg"),
                                gpui::white(),
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.update_stack(cx, |stack, cx| {
                                    stack.dismiss_preparing(id, cx);
                                });
                            })),
                    ),
            )
            .into_any_element()
    }

    /// One card at `now`. Returns it and whether anything on it is still
    /// moving, so the window keeps drawing frames until it settles.
    #[allow(clippy::too_many_arguments)]
    fn render_card(
        &self,
        card: &CardSnapshot,
        newest: bool,
        bottom: bool,
        layout: (f32, f32, settings::Side),
        motion: Motion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (AnyElement, bool) {
        let (width, height, side) = layout;
        let Motion {
            now,
            reduce,
            stack_y,
            leave_distance,
            below,
            veil,
            words,
        } = motion;
        let id = card.id;
        let group: SharedString = format!("screenshot-card-{id}").into();
        let idle = card.state == CardState::Idle;
        let (shown_hovered, pro, saved) = {
            let stack = self.model.read(cx);
            (stack.shown_hovered == Some(id), stack.pro, card.saved)
        };
        let mut animating = false;

        let appear = anim::progress(card.added, now, anim::APPEAR);
        animating |= appear < 1.;
        let appear = if reduce || card.initial.is_some() {
            1.
        } else {
            anim::EASE_IN_OUT.at(appear)
        };

        let since_added = now.saturating_duration_since(card.added);
        let outline = if newest && !reduce {
            animating |= anim::outline_changing(since_added);
            anim::outline(since_added)
        } else {
            0.
        };

        animating |= !reduce && !card.hover.settled(now);
        let hover = if shown_hovered && card.leaving.is_none() {
            1.
        } else if reduce {
            // Straight to where it is going.
            card.hover.level(now + anim::HOVER_IN)
        } else {
            card.hover.level(now)
        };

        let offset = match card.leaving {
            Some((since, from)) => {
                let p = anim::progress(since, now, card.exit.length());
                animating |= p < 1.;
                from + (leave_distance - from) * card.exit.curve().at(p)
            }
            None => layout::swipe_offset(card.swipe_dx, side),
        };

        let drop = match card.drop {
            Some((since, from)) if !reduce => {
                let elapsed = now.saturating_duration_since(since);
                animating |= elapsed < anim::DROP_SETTLE;
                if elapsed < anim::DROP_SETTLE {
                    from * anim::damped(elapsed, anim::DROP_OMEGA, anim::DROP_ZETA)
                } else {
                    0.
                }
            }
            _ => 0.,
        };

        let opacity = if reduce {
            card.dim.map_or(1., |(_, _, to, _, _)| to)
        } else {
            super::dim_opacity(card.dim, now)
        };
        if let Some((since, _, _, length, spring)) = card.dim
            && !reduce
        {
            let length = if spring { length * 2 } else { length };
            animating |= now.saturating_duration_since(since) < length;
        }
        let checked = |job: Job| card.check.is_some_and(|(done, _)| done == job);
        let thumbnail = card
            .sharp
            .clone()
            .or_else(|| card.initial.is_none().then(|| card.shown.clone()).flatten());

        let image = thumbnail.map(|thumbnail| {
            img(thumbnail)
                .absolute()
                .inset_0()
                .size_full()
                .rounded(px(RADIUS))
                .object_fit(ObjectFit::Cover)
        });

        let top_right = div()
            .absolute()
            .top(px(CORNER_INSET))
            .right(px(CORNER_INSET))
            .flex()
            .flex_row()
            .gap(px(CORNER_GAP))
            // Once the capture is saved as a file, it can go straight to the
            // Trash from here; the library keeps it.
            .when(saved, |this| {
                this.child(self.corner_button(
                    ("screenshot-card-trash", id),
                    "icons/trash.svg",
                    trash_label(),
                    None,
                    cx.listener(move |this, _, _, cx| {
                        this.update_stack(cx, |stack, cx| stack.trash(id, cx));
                    }),
                    window,
                    cx,
                ))
            })
            .when(!pro, |this| {
                this.child(self.pro_link_button(
                    id,
                    cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        this.get_link(id, event.modifiers().alt, window, cx);
                    }),
                    window,
                    cx,
                ))
            });
        let controls = div()
            .absolute()
            .inset_0()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .opacity(if idle { hover } else { 0. })
            .child(
                div()
                    .absolute()
                    .top(px(CORNER_INSET))
                    .left(px(CORNER_INSET))
                    .child(self.corner_button(
                        ("screenshot-card-close", id),
                        "icons/x.svg",
                        tr::screenshot_card::close_tooltip(),
                        Some(Key::Close),
                        cx.listener(move |this, _, _, cx| {
                            this.update_stack(cx, |stack, cx| stack.close(id, cx));
                        }),
                        window,
                        cx,
                    )),
            )
            .child(top_right)
            .child(self.strip(id, pro, card.link_earlier, words, checked, window, cx));

        animating |= !reduce && card.state == CardState::Busy(Job::Upload);
        // Copy and Save answer in their strip cell; only Upload and failures
        // take over the card.
        let quiet = matches!(
            card.state,
            CardState::Busy(Job::Copy | Job::Save | Job::Change | Job::Trash)
        );
        let trashed = card.state == CardState::Done(Job::Trash);
        // An upload that left the copied image on the clipboard says so.
        let title = match card.state {
            CardState::Done(Job::Upload) if !card.link_copied => {
                Some(tr::screenshot_card::uploaded())
            }
            _ => card.state.title(),
        };
        let status = title.filter(|_| !quiet).map(|title| {
            let failed = match &card.state {
                CardState::Failed(_, message) => Some(crate::i18n::messages::localize(message)),
                _ => None,
            };
            // An upload shows its ring instead of the bar: going round while
            // it runs (how far along is not known), whole once it is done.
            let ring = match &card.state {
                CardState::Busy(Job::Upload) => Some(Some(ring_angle(since_added, reduce))),
                CardState::Done(Job::Upload) => Some(None),
                _ => None,
            };
            let progress = match &card.state {
                CardState::Busy(Job::Upload) | CardState::Done(Job::Upload | Job::Trash) => None,
                CardState::Busy(_) => Some(0.5),
                CardState::Done(_) => Some(1.),
                _ => None,
            };
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .px(px(14.))
                .rounded(px(RADIUS))
                .bg(gpui::black().opacity(0.78))
                .text_color(gpui::white())
                .when_some(ring, |this, spin| {
                    this.child(upload_ring(spin, Hsla::from(self.theme.blue_9)))
                })
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .child(title),
                )
                .when_some(progress, |this, progress| {
                    this.child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(gpui::white().opacity(0.2))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(self.theme.blue_9)
                                    .w(gpui::relative(progress)),
                            ),
                    )
                })
                .when_some(failed, |this, message| {
                    this.child(
                        div()
                            .text_size(px(11.))
                            .text_center()
                            .text_color(gpui::white().opacity(0.8))
                            .line_clamp(2)
                            .child(message),
                    )
                })
                .when(trashed, |this| this.child(self.undo_pill(id, cx)))
        });

        let card_element = div()
            .id(("screenshot-card", id))
            .debug_selector(move || format!("screenshot-card-{id}"))
            .group(group)
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h(px(height))
            .left(px(offset))
            .top(px(stack_y + drop))
            .rounded(px(RADIUS))
            .bg(self.theme.gray_12)
            .shadow_lg()
            .opacity(appear * opacity)
            .when_some(card.initial.as_ref(), |this, image| {
                this.child(
                    img(image.read(cx).clone())
                        .absolute()
                        .inset_0()
                        .size_full()
                        .rounded(px(RADIUS))
                        .object_fit(ObjectFit::Cover),
                )
            })
            .children(image)
            .when(card.link_earlier && idle, |this| {
                this.child(earlier_link_chip(1. - hover))
            })
            .child(controls)
            .when_some(status, |this, status| this.child(status))
            // The edge is drawn over the image, never over the card's own
            // dark backing, so it reads as ~20% black on what the capture
            // shows there: white -> 204, as measured on the reference. The
            // image's own edge pixels already darken it a little, hence 17%.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(RADIUS))
                    .border_1()
                    .border_color(gpui::black().opacity(0.17)),
            )
            .when(outline > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(RADIUS))
                        .border_2()
                        .border_color(Hsla::from(gpui::rgb(0x5990e6)).opacity(outline)),
                )
            })
            // Going into the tab: the cards frost over, and the bottom one
            // shows the tab's chevron where the tab will be.
            .when(veil > 0., |this| {
                this.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(RADIUS))
                        .bg(gpui::white().opacity(0.45 * veil)),
                )
                .when(bottom, |this| {
                    this.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(layout::TAB_TUCK))
                            .h(px(layout::TAB_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(veil)
                            .child(
                                svg()
                                    .path("icons/chevron-up.svg")
                                    .size(px(18.))
                                    .text_color(gpui::black()),
                            ),
                    )
                })
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let hovered = *hovered;
                if !hovered && this.held == Some(id) {
                    return;
                }
                this.update_stack(cx, |stack, cx| stack.set_hovered(id, hovered, cx));
            }))
            .capture_any_mouse_up(cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                if this.held.take() == Some(id) {
                    this.update_stack(cx, |stack, cx| stack.set_hovered(id, true, cx));
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    if this.held.take() == Some(id) {
                        this.update_stack(cx, |stack, cx| stack.set_hovered(id, false, cx));
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.held = Some(id);
                    if this.control_pressed.replace(false) {
                        this.press = None;
                        return;
                    }
                    this.press = Some((id, event.position));
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.press = None),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                let Some((pressed, origin)) = this.press else {
                    return;
                };
                if pressed != id || event.pressed_button != Some(MouseButton::Left) {
                    return;
                }
                let moved = event.position - origin;
                if f32::from(moved.x).hypot(f32::from(moved.y)) < DRAG_THRESHOLD {
                    return;
                }
                // An editor open on the capture is still writing its edits:
                // the drag starts on a later move, once the file has them.
                if this.model.read(cx).committing(id) {
                    // One that failed tries again.
                    this.model
                        .update(cx, |stack, cx| stack.take_open_edits_for_drag(id, cx));
                    return;
                }
                this.press = None;
                let Some((file, image, size)) = this.model.update(cx, |stack, _| stack.drag_file(id))
                else {
                    return;
                };
                if native::begin_file_drag(window, id, &file, &image, size) {
                    tracing::info!("screenshot card drag started");
                    this.held = None;
                    this.update_stack(cx, |stack, cx| {
                        stack.set_hovered(id, false, cx);
                        stack.drag_started(id, cx);
                    });
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| this.context_menu(id, false, window, cx)),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.update_stack(cx, |stack, cx| stack.annotate(id, cx));
                }
            }))
            .on_scroll_wheel(cx.listener(move |this, event: &ScrollWheelEvent, _, cx| {
                if event.touch_phase != gpui::TouchPhase::Started
                    || !matches!(event.delta, ScrollDelta::Pixels(_))
                {
                    return;
                }
                this.swiping = Some(id);
                // The first event already carries movement: count it, so a
                // swipe down hides on the gesture's first frame.
                let ScrollDelta::Pixels(delta) = event.delta else {
                    return;
                };
                let sign = if native::scroll_inverted() { -1. } else { 1. };
                let (dx, dy) = (f32::from(delta.x) * sign, f32::from(delta.y) * sign);
                this.update_stack(cx, |stack, cx| {
                    stack.swipe(id, gpui::TouchPhase::Started, 0., 0., cx);
                    stack.swipe(id, gpui::TouchPhase::Moved, dx, dy, cx);
                });
            }));

        // A leaving card no longer holds a slot: it stays where it was,
        // over the cards dropping into its place.
        let element = match card.slot_bottom {
            Some(bottom) => {
                let holder = div().absolute().bottom(px(bottom + below)).child(card_element);
                match side {
                    settings::Side::Left => holder.left(px(layout::EDGE)),
                    settings::Side::Right => holder.right(px(layout::EDGE)),
                }
                .into_any_element()
            }
            None => card_element.into_any_element(),
        };
        (element, animating)
    }

    /// The folded stack: a strip at the bottom edge, a frosted look at the
    /// newest card with a chevron to bring them back.
    fn render_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let newest = self
            .model
            .read(cx)
            .visible_cards()
            .next()
            .and_then(|card| card.blurred.clone().or_else(|| card.sharp.clone()));
        div()
            .id("screenshot-card-tab")
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded_t(px(RADIUS))
            .overflow_hidden()
            .border_1()
            .border_color(gpui::black().opacity(0.2))
            .bg(theme.gray_3)
            .cursor_pointer()
            .when_some(newest, |this, image| {
                this.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(gpui::white().opacity(0.45)),
            )
            .child(
                svg()
                    .path("icons/chevron-up.svg")
                    .size(px(18.))
                    .text_color(gpui::black()),
            )
            .tooltip(move |_, cx| ui::Tooltip::new(&theme, tr::screenshot_card::show_tooltip()).view(cx))
            .on_click(cx.listener(|this, _, _, cx| {
                this.update_stack(cx, |stack, cx| stack.set_folded(false, cx));
            }))
            .into_any_element()
    }
}

impl Render for CardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.theme.refresh(window, cx, false);
        let (emptied, folded, pro, card_layout) = {
            let stack = self.model.read(cx);
            (
                stack.emptied_for_screenshot,
                stack.folded,
                stack.pro,
                (
                    stack.prefs.card_width(),
                    stack.prefs.card_height(),
                    stack.prefs.side,
                ),
            )
        };
        if emptied {
            self.ticker = None;
            return div().size_full().into_any_element();
        }
        // A retired window keeps drawing what it showed before its
        // replacement: the tab while the stack comes back, or the stack slid
        // all the way down while the tab takes over.
        let frozen_down = self.retired && folded;
        if (folded && !self.retired) || (self.retired && !folded) {
            self.ticker = None;
            return self.render_tab(cx);
        }
        let now = std::time::Instant::now();
        let reduce = cx.reduce_motion();
        let (preparing, cards, fold_anim, leave_distance, distance, top_anchor, extend, placed) = {
            let stack = self.model.read(cx);
            (
                stack
                    .preparing
                    .iter()
                    .take(if stack.limit == 0 {
                        usize::MAX
                    } else {
                        stack.limit
                    })
                    .cloned()
                    .collect::<Vec<_>>(),
                stack
                    .displayed_cards()
                    .map(CardSnapshot::from)
                    .collect::<Vec<_>>(),
                stack.fold_anim,
                stack.leave_distance(),
                stack.fold_distance,
                stack.top_anchor || frozen_down,
                stack.extend,
                stack.placed,
            )
        };
        // Once the slide into the tab has run, this window draws the tab
        // itself, so it is at rest the moment the slide ends instead of when
        // the tab's own window first draws.
        let hiding_since = match fold_anim {
            Some((since, true)) => Some(since),
            _ => None,
        };
        let slid_in = frozen_down
            || hiding_since
                .is_some_and(|since| reduce || anim::progress(since, now, anim::HIDE) >= 1.);
        // From this window's own place: once the tab's window has opened, the
        // stack's stored placement is the tab's, not this window's.
        let here = window.bounds().origin;
        let tab_here = slid_in.then_some(placed).flatten().map(|placed| {
            let tab = layout::tab_bounds(placed.work_area, card_layout.2, card_layout.0);
            (tab.origin - here, tab.size)
        });
        let veil = match hiding_since {
            Some(since) if !reduce => {
                anim::EASE_OUT.at(anim::progress(since, now, anim::HIDE_VEIL))
            }
            Some(_) => 1.,
            None if frozen_down => 1.,
            None => 0.,
        };
        // Sliding into the tab, or back out of it.
        let mut animating = false;
        let stack_y = match fold_anim {
            Some((since, hiding)) => {
                let p = if reduce {
                    1.
                } else {
                    anim::progress(
                        since,
                        now,
                        if hiding { anim::HIDE } else { anim::RESTORE_TIME },
                    )
                };
                animating |= p < 1.;
                if hiding {
                    distance * anim::EASE_OUT.at(p)
                } else {
                    distance * (1. - anim::RESTORE.at(p))
                }
            }
            None if frozen_down => distance,
            None => 0.,
        };
        let words = self.strip_words(card_layout.0, pro, window);
        let motion = Motion {
            now,
            reduce,
            stack_y,
            leave_distance,
            below: if top_anchor { extend } else { 0. },
            veil,
            words,
        };
        let last = cards.len().saturating_sub(1);
        let mut pending = Vec::new();
        if tab_here.is_none() {
            for row in &preparing {
                animating |= !reduce && !row.failed;
                pending.push(self.render_preparing(row, card_layout, motion, cx));
            }
        }
        let elements: Vec<AnyElement> = cards
            .iter()
            .enumerate()
            .filter(|_| tab_here.is_none())
            .map(|(index, card)| {
                let (element, moving) = self.render_card(
                    card,
                    index == 0 && preparing.is_empty(),
                    index == last,
                    card_layout,
                    motion,
                    window,
                    cx,
                );
                animating |= moving;
                element
            })
            .collect();
        // The newest card's outline holds steady for a while: no frames then,
        // just a wake when it starts to fade.
        let wake_at = cards
            .first()
            .filter(|_| !reduce)
            .and_then(|card| anim::outline_hold_left(now.saturating_duration_since(card.added)))
            .map(|left| now + left);
        anim::redraw_while(animating, wake_at, &mut self.ticker, cx);
        let (inset_left, inset_right) = match card_layout.2 {
            settings::Side::Left => (layout::EDGE, layout::PADDING),
            settings::Side::Right => (layout::PADDING, layout::EDGE),
        };
        let root = div()
            .id("screenshot-card-stack")
            .size_full()
            // A press anywhere on the stack is a click outside the preview.
            .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                // On Wayland the desktop leaves the card's menu up for a press
                // on the stack; it closes here instead.
                #[cfg(target_os = "linux")]
                crate::linux_menu::close_open(cx);
                this.update_stack(cx, |stack, cx| stack.close_preview(cx));
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let at = window.bounds().origin + event.position;
                this.model.update(cx, |stack, _| stack.pointer_moved(at));
            }))
            .flex()
            .flex_col()
            .justify_end()
            .gap(px(layout::GAP))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let Some(id) = this.swiping else {
                    return;
                };
                let phase = event.touch_phase;
                if phase == gpui::TouchPhase::Started {
                    return;
                }
                let (dx, dy) = match event.delta {
                    ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
                    ScrollDelta::Lines(_) => (0., 0.),
                };
                let sign = if native::scroll_inverted() { -1. } else { 1. };
                let (dx, dy) = (dx * sign, dy * sign);
                if matches!(phase, gpui::TouchPhase::Ended | gpui::TouchPhase::Cancelled) {
                    this.swiping = None;
                }
                this.update_stack(cx, |stack, cx| stack.swipe(id, phase, dx, dy, cx));
            }))
            .pt(px(layout::PADDING))
            .pb(px(layout::PADDING))
            // While a fold has the window grown below the stack, the cards
            // hang from the top so the resize moves nothing.
            .when(top_anchor, |this| this.justify_start())
            .pl(px(inset_left))
            .pr(px(inset_right))
            .font_family(crate::theme::UI_FONT)
            .locale_font()
            .font_weight(FontWeight::MEDIUM)
            .children(pending)
            .children(elements)
            .when_some(tab_here, |this, (at, size)| {
                this.child(
                    div()
                        .absolute()
                        .left(at.x)
                        .top(at.y)
                        .w(size.width)
                        .h(size.height)
                        .child(self.render_tab(cx)),
                )
            });
        #[cfg(target_os = "linux")]
        let root = root.when(super::wayland_keys::active(), |root| {
            root.track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event, window, cx| {
                    let model = this.model.clone();
                    super::wayland_keys::key_down(this, model, event, window, cx);
                }))
        });
        root.into_any_element()
    }
}

/// The parts of a [`Card`] the view draws, copied out so drawing does not
/// hold the stack borrowed.
/// What every card on screen needs to know about this frame.
#[derive(Clone, Copy)]
struct Motion {
    now: std::time::Instant,
    reduce: bool,
    /// The whole stack's slide into or out of the tab.
    stack_y: f32,
    /// Where a leaving card ends up, past the screen edge.
    leave_distance: f32,
    /// Room the window has grown below the stack for a fold.
    below: f32,
    /// How far the cards have frosted over on their way into the tab.
    veil: f32,
    words: bool,
}

/// Where the upload ring's arc starts, `since` into the card's life: one
/// turn every [`RING_TURN`] seconds from twelve o'clock; still, at twelve,
/// when motion is reduced.
fn ring_angle(since: Duration, reduce: bool) -> f32 {
    let turns = if reduce {
        0.
    } else {
        (since.as_secs_f32() / RING_TURN).fract()
    };
    turns * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2
}

/// The upload's ring: a faint track with `color`'s arc going round from
/// `spin`, or with `spin` at `None` the whole ring in `color` and a ✓.
fn upload_ring(spin: Option<f32>, color: Hsla) -> impl IntoElement {
    let ring = gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let stroke = px(RING_STROKE);
            let center = bounds.center();
            let side = if bounds.size.width < bounds.size.height {
                bounds.size.width
            } else {
                bounds.size.height
            };
            let radius = side / 2. - stroke;
            let radii = gpui::point(radius, radius);
            let at = |angle: f32| {
                gpui::point(
                    center.x + radius * angle.cos(),
                    center.y + radius * angle.sin(),
                )
            };
            let mut track = gpui::PathBuilder::stroke(stroke);
            track.move_to(at(0.));
            track.arc_to(radii, px(0.), false, true, at(std::f32::consts::PI));
            track.arc_to(radii, px(0.), false, true, at(0.));
            let track_color = if spin.is_some() {
                gpui::white().opacity(0.22)
            } else {
                color
            };
            if let Ok(path) = track.build() {
                window.paint_path(path, track_color);
            }
            if let Some(start) = spin {
                let mut arc = gpui::PathBuilder::stroke(stroke);
                arc.move_to(at(start));
                arc.arc_to(radii, px(0.), false, true, at(start + RING_ARC));
                if let Ok(path) = arc.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();
    div()
        .relative()
        .flex_shrink_0()
        .size(px(RING))
        .flex()
        .items_center()
        .justify_center()
        .child(ring)
        .when(spin.is_none(), |this| {
            this.child(
                svg()
                    .path("icons/check.svg")
                    .size(px(14.))
                    .text_color(gpui::white()),
            )
        })
}

/// Copy Text: the text in the card's capture as last edited.
fn extract_text(stack: &mut Stack, id: u64, cx: &mut Context<Stack>) {
    let recognize = super::hooks(cx).extract_text;
    let image = stack
        .card(id)
        .and_then(|card| card.ready_content());
    if let (Some(recognize), Some(image)) = (recognize, image) {
        cx.defer(move |cx| recognize(image, cx));
    }
}

fn earlier_link_chip(opacity: f32) -> impl IntoElement {
    div()
        .absolute()
        .left(px(6.))
        .right(px(6.))
        .bottom(px(6.))
        .flex()
        .opacity(opacity)
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(5.))
                .min_w(px(0.))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .bg(gpui::black().opacity(0.72))
                .text_color(gpui::white())
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .child(
                    svg()
                        .path("icons/link.svg")
                        .size(px(11.))
                        .mt(px(2.))
                        .flex_shrink_0()
                        .text_color(gpui::white()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .line_clamp(2)
                        .child(tr::screenshot_card::link_earlier()),
                ),
        )
}

#[cfg(test)]
mod strip_tests {
    use super::*;

    fn rows(state: &MenuState) -> Vec<(MenuAction, &'static str, Option<Key>)> {
        menu(state)
            .into_iter()
            .filter_map(|entry| match entry {
                MenuEntry::Row(action, label, key) => Some((action, label, key)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn pro_trades_save_for_get_link_and_one_action_takes_the_accent() {
        for pin in [false, true] {
            assert_eq!(
                StripAction::row(false, true, pin),
                [StripAction::Copy, StripAction::Save, StripAction::Edit]
            );
            assert_eq!(
                StripAction::row(true, true, pin),
                [StripAction::Copy, StripAction::GetLink, StripAction::Edit]
            );
        }
        for pro in [false, true] {
            let primary: Vec<_> = StripAction::row(pro, true, true)
                .into_iter()
                .filter(|action| action.primary(pro))
                .collect();
            let expected = if pro {
                StripAction::GetLink
            } else {
                StripAction::Copy
            };
            assert_eq!(primary, [expected]);
        }
    }

    #[test]
    fn every_strip_action_keeps_its_shortcut() {
        let keys: Vec<Option<Key>> = [
            StripAction::Copy,
            StripAction::Save,
            StripAction::GetLink,
            StripAction::Edit,
            StripAction::Pin,
        ]
        .into_iter()
        .map(StripAction::key)
        .collect();
        assert_eq!(
            keys,
            [
                Some(Key::Copy),
                Some(Key::Save),
                Some(Key::Upload),
                Some(Key::Annotate),
                None
            ]
        );
        assert_eq!(StripAction::Copy.job(), Some(Job::Copy));
        assert_eq!(StripAction::Save.job(), Some(Job::Save));
        assert_eq!(StripAction::GetLink.job(), None);
    }

    #[test]
    fn the_strip_falls_back_to_icons_when_its_words_do_not_fit() {
        assert!(strip_words(210., &[28., 46., 22.], true));
        assert!(!strip_words(210., &[52., 52., 64.], true));
        assert!(strip_words(350., &[52., 52., 64.], true));
        assert!(!strip_words(140., &[28., 27., 22.], true));
        let exact = 30. + 20. + 10. + CELL_PAD * 6. + DIVIDER * 3. + MORE_WIDTH;
        assert!(strip_words(exact, &[30., 20., 10.], true));
        assert!(!strip_words(exact - 1., &[30., 20., 10.], true));
        let bare = 30. + 20. + 10. + CELL_PAD * 6. + DIVIDER * 2.;
        assert!(strip_words(bare, &[30., 20., 10.], false));
        assert!(!strip_words(bare - 1., &[30., 20., 10.], false));
    }

    #[test]
    fn without_the_menu_save_and_pin_stay_in_the_strip() {
        assert_eq!(
            StripAction::row(true, false, true),
            [
                StripAction::Copy,
                StripAction::GetLink,
                StripAction::Save,
                StripAction::Edit,
                StripAction::Pin
            ]
        );
        assert_eq!(
            StripAction::row(false, false, true),
            [
                StripAction::Copy,
                StripAction::Save,
                StripAction::Edit,
                StripAction::Pin
            ]
        );
        assert_eq!(
            StripAction::row(true, false, false),
            [
                StripAction::Copy,
                StripAction::GetLink,
                StripAction::Save,
                StripAction::Edit
            ]
        );
    }

    /// Wayland opens the menu as a popup of the card, so the card has ⋯ on
    /// every Linux desktop and Save and Pin sit in it, as on X11 and macOS.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_card_has_its_menu_on_wayland_too() {
        assert!(menu_opens());
        assert_eq!(
            StripAction::row(false, menu_opens(), true),
            [StripAction::Copy, StripAction::Save, StripAction::Edit]
        );
    }

    #[test]
    fn more_leaves_out_edit_and_pro_brings_save_into_the_menu() {
        let right_click = rows(&MenuState::default());
        assert_eq!(right_click[0].0, MenuAction::Annotate);
        assert!(!right_click.iter().any(|row| row.0 == MenuAction::Save));

        let more = rows(&MenuState {
            more: true,
            ..Default::default()
        });
        assert!(!more.iter().any(|row| row.0 == MenuAction::Annotate));
        assert!(!more.iter().any(|row| row.0 == MenuAction::Save));

        let more_pro = rows(&MenuState {
            more: true,
            pro: true,
            ..Default::default()
        });
        assert_eq!(
            more_pro[0],
            (
                MenuAction::Save,
                tr::screenshot_card::save(),
                Some(Key::Save)
            )
        );
        assert!(!more_pro.iter().any(|row| row.0 == MenuAction::Annotate));
    }

    #[test]
    fn get_link_carries_its_pro_marker_without_pro() {
        let label = |pro| {
            rows(&MenuState {
                more: true,
                pro,
                ..Default::default()
            })
            .into_iter()
            .find(|row| row.0 == MenuAction::Upload)
            .map(|row| (row.1, row.2))
        };
        assert_eq!(
            label(false),
            Some((tr::screenshot_card::menu::upload_pro(), Some(Key::Upload)))
        );
        assert_eq!(
            label(true),
            Some((tr::screenshot_card::menu::upload(), Some(Key::Upload)))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_hands_off_through_the_desktop_portals() {
        let actions: Vec<MenuAction> = rows(&MenuState::default())
            .into_iter()
            .map(|(action, ..)| action)
            .collect();
        for wanted in [MenuAction::ChooseApp, MenuAction::Email, MenuAction::Print] {
            assert!(actions.contains(&wanted), "{wanted:?} is not offered");
        }
        assert!(!actions.contains(&MenuAction::Share));
    }

    #[test]
    fn no_menu_starts_with_or_doubles_a_separator() {
        for bits in 0..32u8 {
            let state = MenuState {
                more: bits & 1 != 0,
                pro: bits & 2 != 0,
                extract_text: bits & 4 != 0,
                editing: bits & 8 != 0,
                can_trash: bits & 16 != 0,
                apps: Vec::new(),
            };
            let entries = menu(&state);
            assert!(
                !matches!(entries.first(), Some(MenuEntry::Separator)),
                "{bits}"
            );
            assert!(
                !matches!(entries.last(), Some(MenuEntry::Separator)),
                "{bits}"
            );
            assert!(
                !entries
                    .windows(2)
                    .any(|pair| matches!(pair, [MenuEntry::Separator, MenuEntry::Separator])),
                "{bits}"
            );
        }
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn the_ring_turns_once_per_turn_time_and_rests_when_motion_is_reduced() {
        let top = -std::f32::consts::FRAC_PI_2;
        assert!((ring_angle(Duration::ZERO, false) - top).abs() < 1e-5);
        let half = Duration::from_secs_f32(RING_TURN / 2.);
        assert!((ring_angle(half, false) - (std::f32::consts::PI + top)).abs() < 1e-3);
        let whole = Duration::from_secs_f32(RING_TURN * 3.);
        let turned = ring_angle(whole, false);
        assert!((turned - top).abs() < 1e-3 || (turned - (std::f32::consts::TAU + top)).abs() < 1e-3);
        assert_eq!(ring_angle(half, true), top);
    }
}

struct CardSnapshot {
    hover: anim::Toggle,
    leaving: Option<(std::time::Instant, f32)>,
    exit: anim::Exit,
    slot_bottom: Option<f32>,
    drop: Option<(std::time::Instant, f32)>,
    check: Option<(Job, std::time::Instant)>,
    dim: Option<(std::time::Instant, f32, f32, Duration, bool)>,
    id: u64,
    /// What the card shows before its thumbnail is made: the capture as
    /// last edited, or nothing while an older edit is drawn again.
    shown: Option<std::path::PathBuf>,
    initial: Option<Entity<std::sync::Arc<gpui::RenderImage>>>,
    sharp: Option<std::path::PathBuf>,
    link_earlier: bool,
    state: CardState,
    link_copied: bool,
    /// Its capture is saved as a file, which the card can move to the Trash.
    saved: bool,
    added: std::time::Instant,
    swipe_dx: f32,
}

impl From<&Card> for CardSnapshot {
    fn from(card: &Card) -> Self {
        let shown = card.ready_content();
        let initial = (card.edits == 0 && shown.as_ref() == Some(&card.png))
            .then(|| card.initial.clone())
            .flatten();
        Self {
            hover: card.hover,
            leaving: card.leaving,
            exit: card.exit,
            slot_bottom: card.slot_bottom,
            drop: card.drop,
            check: card.check,
            dim: card.dim,
            id: card.id,
            shown,
            initial,
            sharp: card.sharp.clone(),
            link_earlier: card.link_earlier,
            state: card.state.clone(),
            link_copied: card.link_copied,
            saved: card.has_saved_file(),
            added: card.added,
            swipe_dx: card.swipe_dx,
        }
    }
}
