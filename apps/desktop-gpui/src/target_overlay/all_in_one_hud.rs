use super::*;
use crate::all_in_one::{
    self, BUTTON_WIDTH, DIVIDER_WIDTH, HudDevice, HudEscape, HudKey, HudMode, MODE_PICKER_INSET,
    MODE_PICKER_WIDTH, MODE_SEGMENT_WIDTH, ModeLook, PILL_PADDING, Pick, RememberedArea, SizeEdit,
    SizeField,
};

const BUTTON_HEIGHT: f32 = 48.;
const PILL_HEIGHT: f32 = BUTTON_HEIGHT + PILL_PADDING * 2.;
const PILL_RADIUS: f32 = 16.;
const PILL_FILL: u32 = 0x28292b;
const CURRENT_FILL: f32 = 0.14;
const PILL_GAP: f32 = 12.;
const PICKER_RADIUS: f32 = PILL_RADIUS - PILL_PADDING;
const SEGMENT_RADIUS: f32 = PICKER_RADIUS - MODE_PICKER_INSET;
const FIELD_WIDTH: f32 = 42.;
const FIELD_HEIGHT: f32 = 24.;
const HELP_HEIGHT: f32 = 32.;
const HELP_BOTTOM: f32 = 24.;

#[derive(Default)]
pub(super) struct Hud {
    pub(super) ratio: Option<(u32, u32)>,
    edit: Option<SizeEdit>,
    ratio_menu: Option<crate::ui::MenuState>,
    before_fullscreen: Option<AreaRect>,
    closing_menu: Option<(crate::ui::MenuState, Instant)>,
    handed_off: bool,
    area: Option<AreaRect>,
    /// Where a press on the dim went down, while it is still a click.
    press: Option<(f32, f32)>,
    over_bar: bool,
    /// The bar is near the foot of the screen: its hints go above it.
    hints_above: bool,
}

fn mode_id(mode: HudMode) -> &'static str {
    match mode {
        HudMode::Area => "aio-area",
        HudMode::Fullscreen => "aio-fullscreen",
        HudMode::Window => "aio-window",
        HudMode::Scrolling => "aio-scrolling",
        HudMode::Timer => "aio-timer",
        HudMode::Text => "aio-text",
    }
}

fn mode_icon(mode: HudMode) -> &'static str {
    match mode {
        HudMode::Area => "icons/area.svg",
        HudMode::Fullscreen => "icons/monitor-outline.svg",
        HudMode::Window => "icons/app-window-mac.svg",
        HudMode::Scrolling => "icons/arrow-down.svg",
        HudMode::Timer => "icons/timer.svg",
        HudMode::Text => "icons/type.svg",
    }
}

fn mode_label(mode: HudMode) -> &'static str {
    match mode {
        HudMode::Area => tr::all_in_one::mode::area(),
        HudMode::Fullscreen => tr::all_in_one::mode::fullscreen(),
        HudMode::Window => tr::all_in_one::mode::window(),
        HudMode::Scrolling => tr::all_in_one::mode::scrolling(),
        HudMode::Timer => tr::all_in_one::mode::timer(),
        HudMode::Text => tr::all_in_one::mode::text_capture(),
    }
}

fn mode_hint(mode: HudMode) -> String {
    tr::all_in_one::hint::with_key(mode_title(mode), mode.hint_keys())
}

fn mode_title(mode: HudMode) -> &'static str {
    match mode {
        HudMode::Area => tr::all_in_one::hint::area(),
        HudMode::Fullscreen => tr::all_in_one::hint::fullscreen(),
        HudMode::Window => tr::all_in_one::hint::window(),
        HudMode::Scrolling => tr::all_in_one::hint::scrolling(),
        HudMode::Timer => tr::all_in_one::hint::timer(),
        HudMode::Text => tr::all_in_one::hint::text_capture(),
    }
}

fn device_id(device: HudDevice) -> &'static str {
    match device {
        HudDevice::Camera => "aio-camera",
        HudDevice::Microphone => "aio-microphone",
    }
}

fn device_label(device: HudDevice) -> &'static str {
    match device {
        HudDevice::Camera => tr::all_in_one::device::camera(),
        HudDevice::Microphone => tr::all_in_one::device::microphone(),
    }
}

fn device_title(device: HudDevice) -> &'static str {
    match device {
        HudDevice::Camera => tr::main::device::camera(),
        HudDevice::Microphone => tr::main::device::microphone(),
    }
}

fn level_meter(fill: f32) -> gpui::Div {
    crate::ui::MicrophoneLevel::snapshot(fill, Theme::dark().blue_9.into())
}

fn capture_mode_id(mode: Mode) -> &'static str {
    match mode {
        Mode::Screenshot => "aio-mode-screenshot",
        Mode::Studio => "aio-mode-studio",
        Mode::Instant => "aio-mode-instant",
    }
}

fn capture_mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::Screenshot => tr::all_in_one::capture_mode::screenshot(),
        Mode::Studio => tr::all_in_one::capture_mode::studio(),
        Mode::Instant => tr::all_in_one::capture_mode::instant(),
    }
}

fn capture_mode_hint(mode: Mode) -> &'static str {
    match mode {
        Mode::Screenshot => tr::all_in_one::capture_mode::hint::screenshot(),
        Mode::Studio => tr::all_in_one::capture_mode::hint::studio(),
        Mode::Instant => tr::all_in_one::capture_mode::hint::instant(),
    }
}

fn ratio_label(ratio: Option<(u32, u32)>) -> String {
    match ratio {
        Some(ratio) => all_in_one::ratio_text(ratio, tr::all_in_one::ratio::square()),
        None => tr::all_in_one::ratio::freeform().to_string(),
    }
}

/// Whether `screen` is the display a remembered selection was made on. The
/// UUID decides when both sides have one, as it does for a locked area.
fn screen_owns(screen: &AreaScreen, saved: &RememberedArea) -> bool {
    match (saved.screen_uuid.as_deref(), screen.uuid.as_deref()) {
        (Some(saved), Some(current)) => saved == current,
        _ => saved.screen_id == screen.id,
    }
}

impl OverlayWindow {
    pub(super) fn seed_all_in_one(&mut self, cx: &App) {
        if !all_in_one::active(cx) {
            return;
        }
        self.area_locked = false;
        self.hud.ratio = all_in_one::stored_ratio();
        // A reopen after a display change brings back the selection it had,
        // even with Remember last selection off.
        self.crop = all_in_one::seed_selection(cx)
            .filter(|saved| screen_owns(&self.area_screen, saved))
            .map(|saved| saved.bounds.clamped(self.display_size))
            .and_then(all_in_one::usable_selection);
        // A recording bar opens with the camera already in its selection, as
        // a moved selection would put it.
        self.area_camera_pending = self.crop.is_some();
        self.hints.set_native(Some(all_in_one::HINT_DELAY));
    }

    pub(super) fn render_all_in_one_selection(
        &self,
        crop: AreaRect,
        interactive: bool,
    ) -> impl IntoElement {
        let moving = matches!(self.drag, Some(AreaDrag::Move { .. }));
        let mut region = div()
            .absolute()
            .left(px(crop.x))
            .top(px(crop.y))
            .w(px(crop.width))
            .h(px(crop.height));
        if !interactive {
            return region;
        }
        region = region.cursor(if moving {
            gpui::CursorStyle::ClosedHand
        } else {
            gpui::CursorStyle::OpenHand
        });
        let bars = all_in_one::handle_bars(crop);
        let bar = |(x, y, width, height): (f32, f32, f32, f32), inset: f32| {
            div()
                .absolute()
                .left(px(x - crop.x + inset))
                .top(px(y - crop.y + inset))
                .w(px(width - inset * 2.))
                .h(px(height - inset * 2.))
                .rounded(px(all_in_one::HANDLE_THICKNESS / 2. - inset))
        };
        region = region
            .children(
                bars.iter()
                    .map(|&b| bar(b, 0.).bg(gpui::hsla(0., 0., 0., 0.25))),
            )
            .children(bars.iter().map(|&b| bar(b, 1.).bg(gpui::white())));
        region.children(AreaHandle::ALL.into_iter().map(area_handle_zone))
    }

    /// The selection as the session would keep it, for a reopen.
    pub(crate) fn all_in_one_selection(&self, cx: &App) -> Option<RememberedArea> {
        let crop = self.crop.and_then(all_in_one::usable_selection)?;
        self.all_in_one_shown(cx).then(|| RememberedArea {
            screen_id: self.area_screen.id.clone(),
            screen_uuid: self.area_screen.uuid.clone(),
            bounds: crop,
        })
    }

    /// One selection and one bar across the displays: the overlay with the
    /// selection holds the bar, and a selection drawn on another display
    /// takes both from it.
    pub(super) fn sync_all_in_one_owner(&mut self, cx: &mut Context<Self>) {
        if !self.all_in_one_shown(cx) || self.hud.handed_off {
            return;
        }
        let owner = all_in_one::selection_display(cx);
        match all_in_one::ownership(&self.display_id, owner.as_ref(), self.crop.is_some()) {
            all_in_one::Ownership::Keep => {}
            all_in_one::Ownership::Claim => {
                let display = self.display_id.clone();
                cx.defer(move |cx| all_in_one::claim_selection(&display, cx));
            }
            all_in_one::Ownership::Yield if self.drag.is_none() => {
                self.crop = None;
                self.reshape = None;
                self.area_snapped = None;
                self.hud.edit = None;
                self.hud.ratio_menu = None;
                self.hud.closing_menu = None;
                self.hud.before_fullscreen = None;
                self.device_menu = None;
            }
            all_in_one::Ownership::Yield => {}
            all_in_one::Ownership::Release => {
                let display = self.display_id.clone();
                cx.defer(move |cx| all_in_one::release_selection(&display, cx));
            }
        }
    }

    /// A drag that starts drawing here takes the selection from any other
    /// display at once, so the bar never shows on two.
    pub(super) fn hud_claim(&mut self, cx: &mut Context<Self>) {
        if self.all_in_one_shown(cx)
            && all_in_one::selection_display(cx).as_ref() != Some(&self.display_id)
        {
            let display = self.display_id.clone();
            cx.defer(move |cx| all_in_one::claim_selection(&display, cx));
        }
    }

    pub(super) fn hud_elsewhere(&self, cx: &App) -> Option<DisplayId> {
        all_in_one::selection_display(cx).filter(|owner| *owner != self.display_id)
    }

    /// Keeps this display's overlay up while the pointer is on another one:
    /// its selection and bar stay where they are.
    pub(super) fn hud_holds_selection(&self, cx: &App) -> bool {
        self.crop.is_some()
            && self.all_in_one_shown(cx)
            && all_in_one::selection_display(cx).as_ref() == Some(&self.display_id)
    }

    pub(super) fn hud_press(&mut self, point: Option<(f32, f32)>) {
        self.hud.press = point;
    }

    /// A press on the dim draws nothing until it moves past the click slop.
    pub(super) fn hud_holds_click(&mut self, point: (f32, f32)) -> bool {
        match self.hud.press {
            Some(anchor) if crate::capture_overlay::is_click(anchor, point) => true,
            Some(_) => {
                self.hud.press = None;
                false
            }
            None => false,
        }
    }

    /// Whether the press that just ended was a click. A click on a window
    /// takes it in the bar's mode; on the desktop it does nothing.
    pub(super) fn hud_click(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(press) = self.hud.press.take() else {
            return false;
        };
        // The Area picker's lookup; its window list is macOS-only, so the
        // other platforms look up the window under the pointer.
        let window = if cfg!(target_os = "macos") {
            self.window_under(press, cx)
        } else {
            crate::devices::topmost_foreign_window_at_cursor()
                .as_ref()
                .and_then(HoveredWindow::from_window)
        };
        if let Some(window) = window {
            self.hints.dismiss();
            let target = ScreenCaptureTarget::Window {
                id: window.id.clone(),
            };
            match all_in_one::window_click(self.hud_capture_mode(cx)) {
                Pick::Record => self.hud_record(target, cx),
                _ => {
                    self.select
                        .update(cx, |select, cx| select.set_pinned(window, cx));
                    self.capture_screenshot(target, self.pointer_modifiers, cx);
                }
            }
        }
        true
    }

    fn hud_capture_mode(&self, cx: &App) -> Mode {
        self.select.read(cx).recording_mode
    }

    /// Instant mode needs an account before it can record: the picker steps
    /// aside for the main window's sign-in, as its Start button does.
    fn hud_needs_sign_in(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.needs_sign_in(self.hud_capture_mode(cx), cx) {
            return false;
        }
        self.signed_in = crate::store::auth_snapshot().signed_in();
        if self.signed_in {
            return false;
        }
        self.start_sign_in(cx);
        true
    }

    fn hud_record(&mut self, target: ScreenCaptureTarget, cx: &mut Context<Self>) {
        if self.hud_needs_sign_in(cx) {
            return;
        }
        if !all_in_one::record_target_available(&target, |id| {
            scap_targets::Window::from_id(id).is_some()
        }) {
            tracing::warn!(target = ?target.kind_str(), "refusing unavailable window target");
            cx.defer(app_windows::reject_unavailable_window);
            return;
        }
        if matches!(target, ScreenCaptureTarget::Area { .. }) {
            self.hud_remember();
        }
        tracing::info!(target = ?target.kind_str(), "Quick Capture records");
        self.hud.handed_off = true;
        self.hud.edit = None;
        self.hints.set_native(None);
        crate::capture_overlay::cursors::release();
        all_in_one::stop_display_watch(cx);
        cx.defer(move |cx: &mut App| {
            all_in_one::end(cx);
            app_windows::start_recording_from_overlay(target, cx);
        });
        cx.notify();
    }

    fn hud_switch_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.hud_capture_mode(cx) == mode {
            return;
        }
        self.hints.dismiss();
        self.hud.ratio_menu = None;
        self.device_menu = None;
        self.hud_commit_edit(cx);
        cx.defer(move |cx: &mut App| all_in_one::switch_mode(mode, cx));
        cx.notify();
    }

    /// The picker switched to a recording mode in place: the camera follows
    /// the selection on the next frame, as it does while one is drawn.
    pub(crate) fn follow_area_with_camera(&mut self, cx: &mut Context<Self>) {
        if self.crop.is_some() {
            self.area_camera_pending = true;
            cx.notify();
        }
    }

    pub(super) fn hud_track(&mut self, point: (f32, f32), cx: &mut Context<Self>) {
        let over = self.over_all_in_one_hud(point, cx);
        if over != self.hud.over_bar {
            self.hud.over_bar = over;
            cx.notify();
        }
    }

    pub(super) fn render_all_in_one_window(&self, cx: &App) -> Option<gpui::AnyElement> {
        if !all_in_one::shows_window_outline(
            self.drag.is_some(),
            self.crop.is_some(),
            self.area_hover.is_some() || self.hud.over_bar,
            self.hud.handed_off,
        ) {
            return None;
        }
        let bounds = self
            .select
            .read(cx)
            .hovered_window
            .as_ref()
            .filter(|window| window.display_id == self.display_id)?
            .bounds
            .scaled(1. / self.capture_scale)
            .intersected(self.display_size)?;
        Some(
            div()
                .absolute()
                .left(px(bounds.x))
                .top(px(bounds.y))
                .w(px(bounds.width))
                .h(px(bounds.height))
                .rounded(px(8.))
                .border_2()
                .border_color(rgb(Theme::TARGET_HIGHLIGHT))
                .bg(Theme::with_alpha(rgb(Theme::TARGET_HIGHLIGHT), 0.12))
                .into_any_element(),
        )
    }

    fn hud_too_small(&self, cx: &App) -> bool {
        let capture = self.hud_capture_mode(cx);
        let selection = self.crop.map(|crop| (crop.width, crop.height));
        all_in_one::too_small_to_record(capture, selection, area_min_size(capture))
    }

    pub(super) fn render_all_in_one_help(&self, cx: &App) -> Option<gpui::AnyElement> {
        if self.hud.handed_off || self.hud_elsewhere(cx).is_some() {
            return None;
        }
        let capture = self.hud_capture_mode(cx);
        let help = all_in_one::help_line(
            self.drag.is_some(),
            self.crop.is_some(),
            self.hud_too_small(cx),
        )?;
        if !all_in_one::help_visible(help, all_in_one::help_shown(cx)) {
            return None;
        }
        let too_small = help == all_in_one::HelpLine::TooSmall;
        let line: SharedString = match all_in_one::help_text(help, capture) {
            Some(text) => text.into(),
            None => {
                let min = area_min_size(capture) as u32;
                tr::overlay::area::minimum_size(min, min).into()
            }
        };
        let work = self.hud_work_area.clamped(self.display_size);
        let height = if work.width < 640. {
            HELP_HEIGHT + 36.
        } else {
            HELP_HEIGHT
        };
        let top = all_in_one::help_top(work, height, HELP_BOTTOM, self.hud.area)?;
        let above = top < work.y + work.height * 0.5;
        Some(
            div()
                .absolute()
                .left(px(work.x))
                .w(px(work.width))
                .when(above, |hint| hint.top(px(top)))
                .when(!above, |hint| {
                    hint.bottom(px(self.display_size.1 - work.y - work.height + HELP_BOTTOM))
                })
                .flex()
                .justify_center()
                .child(
                    crate::capture_overlay::picker_tip(
                        self.theme.is_dark(),
                        work.width,
                        "icons/area.svg",
                        line,
                    )
                    .when(too_small, |pill| {
                        pill.border_color(Theme::with_alpha(self.theme.red_9, 0.7))
                    }),
                )
                .into_any_element(),
        )
    }

    /// Whether `point` is on the HUD as last drawn: the picker shows the arrow
    /// there instead of its crosshair.
    pub(super) fn over_all_in_one_hud(&self, point: (f32, f32), cx: &App) -> bool {
        self.all_in_one_shown(cx)
            && self.hud.area.is_some_and(|area| {
                point.0 >= area.x
                    && point.0 < area.right()
                    && point.1 >= area.y
                    && point.1 < area.bottom()
            })
    }

    pub(super) fn all_in_one_shown(&self, cx: &App) -> bool {
        !self.recording_area
            && all_in_one::active(cx)
            && self.select.read(cx).mode == Some(TargetType::Area)
    }

    fn hud_remember(&self) {
        if let Some(crop) = self.crop.and_then(all_in_one::usable_selection) {
            all_in_one::save_selection(&RememberedArea {
                screen_id: self.area_screen.id.clone(),
                screen_uuid: self.area_screen.uuid.clone(),
                bounds: crop,
            });
        }
    }

    fn hud_mode_enabled(&self, mode: HudMode, cx: &App) -> bool {
        match mode {
            HudMode::Text => all_in_one::text_hook(cx).is_some(),
            _ => !mode.uses_hook() || all_in_one::hook(mode, cx).is_some(),
        }
    }

    /// `modifiers` are the keys held with the click or key that picked:
    /// ⌃ copies and ⇧ skips the background preset, as in the area picker.
    fn hud_pick(&mut self, mode: HudMode, modifiers: gpui::Modifiers, cx: &mut Context<Self>) {
        self.hints.dismiss();
        self.hud.ratio_menu = None;
        self.hud_commit_edit(cx);
        let area = self.target(cx);
        let capture = self.hud_capture_mode(cx);
        if capture != Mode::Screenshot {
            self.hud_pick_recording(mode, area, capture, cx);
            return;
        }
        match mode {
            // The picker's own capture path: held keys, the frozen frame,
            // and Capture Previous Area for an area.
            HudMode::Area => {
                let Some(target) = area else { return };
                self.hud_remember();
                self.capture_screenshot(target, modifiers, cx);
            }
            HudMode::Fullscreen => {
                let target = ScreenCaptureTarget::Display {
                    id: self.display_id.clone(),
                };
                self.capture_screenshot(target, modifiers, cx);
            }
            HudMode::Window => cx.defer(all_in_one::open_window_picker),
            HudMode::Scrolling if area.is_none() => return,
            HudMode::Scrolling | HudMode::Timer => {
                let Some(hook) = all_in_one::hook(mode, cx) else {
                    return;
                };
                if area.is_some() {
                    self.hud_remember();
                }
                let target = area.unwrap_or_else(|| ScreenCaptureTarget::Display {
                    id: self.display_id.clone(),
                });
                self.hud.handed_off = true;
                self.hud.edit = None;
                all_in_one::stop_display_watch(cx);
                cx.defer(move |cx: &mut App| hook(target, cx));
            }
            HudMode::Text => {
                let Some(hook) = all_in_one::text_hook(cx) else {
                    return;
                };
                if area.is_some() {
                    self.hud_remember();
                }
                let target = area.unwrap_or_else(|| ScreenCaptureTarget::Display {
                    id: self.display_id.clone(),
                });
                let frozen = self.frozen_crop(&target, cx);
                self.hud.handed_off = true;
                self.hud.edit = None;
                all_in_one::stop_display_watch(cx);
                cx.defer(move |cx: &mut App| hook(target, frozen, cx));
            }
        }
        cx.notify();
    }

    /// The bar in Studio or Instant: Area and Display record at once, and
    /// Window opens the window picker in the same mode.
    fn hud_pick_recording(
        &mut self,
        mode: HudMode,
        area: Option<ScreenCaptureTarget>,
        capture: Mode,
        cx: &mut Context<Self>,
    ) {
        match all_in_one::pick(mode, capture) {
            Some(Pick::Record) if mode == HudMode::Area => {
                if let Some(target) = area {
                    self.hud_record(target, cx);
                }
            }
            Some(Pick::Record) => {
                let target = ScreenCaptureTarget::Display {
                    id: self.display_id.clone(),
                };
                self.hud_record(target, cx);
            }
            Some(Pick::WindowPicker) => {
                self.hud_remember();
                self.hints.set_native(None);
                crate::capture_overlay::cursors::release();
                cx.defer(move |cx: &mut App| {
                    all_in_one::end(cx);
                    app_windows::arm_picker(TargetType::Window, capture, cx);
                });
            }
            Some(Pick::Screenshot | Pick::HandOff) | None => {}
        }
        cx.notify();
    }

    fn hud_copy(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target(cx) else {
            return;
        };
        self.hud_remember();
        cx.defer(move |cx: &mut App| all_in_one::copy_to_clipboard(target, cx));
    }

    fn hud_start_edit(&mut self, field: SizeField, cx: &mut Context<Self>) {
        self.hud.ratio_menu = None;
        self.hud_commit_edit(cx);
        let Some(crop) = self.crop else { return };
        let current = match field {
            SizeField::Width => crop.width,
            SizeField::Height => crop.height,
        };
        self.hud.edit = Some(SizeEdit::new(field, current));
        cx.notify();
    }

    fn hud_commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.hud.edit.take() else {
            return;
        };
        if let (Some(value), Some(crop)) = (edit.value(), self.crop) {
            let resized =
                all_in_one::resize(crop, edit.field, value, self.hud.ratio, self.display_size);
            if resized != crop {
                self.hud_jump(resized, cx);
            }
        }
        cx.notify();
    }

    fn hud_toggle_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.hud.ratio_menu = None;
        self.hud_commit_edit(cx);
        let (to, before) =
            all_in_one::toggle_fullscreen(self.crop, self.hud.before_fullscreen, self.display_size);
        self.hud.before_fullscreen = before;
        self.hud_jump(to, cx);
    }

    fn hud_open_ratio_menu(&mut self, button: gpui::Bounds<Pixels>, cx: &mut Context<Self>) {
        self.hud_commit_edit(cx);
        let items = self.hud_ratio_items();
        self.hints.dismiss();
        self.hud.closing_menu = None;
        // Measured: the menu drops 5 pt below the pill and 4 pt left of the
        // button, which is 14 pt further down than the button's own bottom.
        let anchor = gpui::Bounds::new(
            gpui::point(button.origin.x - px(4.), button.origin.y),
            gpui::size(button.size.width + px(4.), button.size.height + px(14.)),
        );
        self.hud.ratio_menu = Some(crate::ui::MenuState::anchored(anchor, &items));
        cx.notify();
    }

    pub(super) fn hud_menu(
        &self,
        id: &'static str,
        items: Vec<crate::ui::MenuItem>,
        state: &crate::ui::MenuState,
    ) -> crate::ui::Menu {
        crate::ui::Menu::settings(&Theme::dark(), id, items, state)
            .min_width(px(125.))
            .max_height(px(420.))
            .surface(
                gpui::hsla(0., 0., 0., 0.06),
                gpui::hsla(0., 0., 0., 0.5),
                px(8.),
            )
    }

    fn hud_ratio_items(&self) -> Vec<crate::ui::MenuItem> {
        all_in_one::RATIOS
            .iter()
            .map(|ratio| crate::ui::MenuItem::new(ratio_label(*ratio), self.hud.ratio == *ratio))
            .collect()
    }

    fn hud_jump(&mut self, to: AreaRect, cx: &mut Context<Self>) {
        self.reshape = None;
        self.crop = all_in_one::usable_selection(to.clamped(self.display_size));
        self.area_snapped = None;
        cx.notify();
    }

    fn hud_close_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.hud.ratio_menu.take() {
            self.hud.closing_menu = Some((menu, Instant::now()));
        }
        cx.notify();
    }

    pub(crate) fn all_in_one_escape(&mut self, cx: &mut Context<Self>) -> bool {
        match all_in_one::hud_escape(
            self.device_menu.is_some(),
            self.hud.ratio_menu.is_some(),
            self.hud.edit.is_some(),
        ) {
            HudEscape::DeviceMenu => self.device_menu = None,
            HudEscape::RatioMenu => {
                self.hud_close_menu(cx);
                return true;
            }
            HudEscape::SizeEdit => self.hud.edit = None,
            HudEscape::Picker => return false,
        }
        cx.notify();
        true
    }

    fn hud_choose_ratio(&mut self, index: usize, cx: &mut Context<Self>) {
        self.hud_close_menu(cx);
        let Some(ratio) = all_in_one::RATIOS.get(index).copied() else {
            cx.notify();
            return;
        };
        self.hud.ratio = ratio;
        self.area_snapped = None;
        all_in_one::store_ratio(ratio);
        match (ratio, self.crop) {
            (Some(ratio), Some(crop)) => {
                self.hud_jump(all_in_one::apply_ratio(crop, ratio, self.display_size), cx)
            }
            _ => cx.notify(),
        }
    }

    pub(super) fn all_in_one_key(
        &mut self,
        keystroke: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.all_in_one_shown(cx) {
            return false;
        }
        if self.hud.handed_off {
            return true;
        }
        // The keys go where the bar is: the display with the selection.
        if let Some(owner) = self.hud_elsewhere(cx)
            && self.hud.edit.is_none()
            && self.hud.ratio_menu.is_none()
            && self.drag.is_none()
            && self.hud_key(keystroke).is_some()
            && let Some(handle) = all_in_one::overlay_on(&owner, cx)
        {
            let keystroke = keystroke.clone();
            cx.defer(move |cx| {
                handle
                    .update(cx, |view, _, cx| view.all_in_one_key(&keystroke, cx))
                    .ok();
            });
            return true;
        }
        let key = keystroke.key.as_str();
        if let Some(menu) = &mut self.hud.ratio_menu {
            match menu.on_key(key) {
                crate::ui::MenuKey::Commit(index) => self.hud_choose_ratio(index, cx),
                crate::ui::MenuKey::Dismiss => self.hud_close_menu(cx),
                crate::ui::MenuKey::Moved => cx.notify(),
                crate::ui::MenuKey::Ignored => {}
            }
            return true;
        }
        if let Some(edit) = &mut self.hud.edit {
            match key {
                "escape" => self.hud.edit = None,
                "enter" => self.hud_commit_edit(cx),
                "tab" => {
                    let next = edit.field.other();
                    self.hud_start_edit(next, cx);
                }
                "backspace" => edit.backspace(),
                _ => {
                    let mut chars = key.chars();
                    if let (Some(digit), None) = (chars.next(), chars.next()) {
                        edit.push(digit);
                    } else {
                        return true;
                    }
                }
            }
            cx.notify();
            return true;
        }
        // Mid-drag keys belong to the picker (Escape puts the area back,
        // Space moves a selection being drawn).
        if self.drag.is_some() {
            return false;
        }
        let modifiers = &keystroke.modifiers;
        match self.hud_key(keystroke) {
            Some(HudKey::CopySelection) => self.hud_copy(cx),
            Some(HudKey::Capture) => self.hud_pick(HudMode::Area, *modifiers, cx),
            Some(HudKey::Mode(mode)) => {
                if self.hud_mode_enabled(mode, cx) {
                    self.hud_pick(mode, *modifiers, cx);
                }
            }
            None => return false,
        }
        true
    }

    fn hud_key(&self, keystroke: &gpui::Keystroke) -> Option<HudKey> {
        let modifiers = &keystroke.modifiers;
        let other = modifiers.alt
            || modifiers.shift
            || modifiers.function
            || if cfg!(target_os = "macos") {
                modifiers.control
            } else {
                modifiers.platform
            };
        all_in_one::key_action(keystroke.key.as_str(), modifiers.secondary(), other)
    }

    pub(super) fn render_all_in_one_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if let Some(state) = self.hud.ratio_menu.as_ref() {
            return Some(
                self.hud_menu("aio-ratio-menu", self.hud_ratio_items(), state)
                    .on_select(cx.listener(|this, index: &usize, _, cx| {
                        this.hud_choose_ratio(*index, cx);
                    }))
                    .on_dismiss(cx.listener(|this, _, _, cx| this.hud_close_menu(cx)))
                    .into_any_element(),
            );
        }
        let (state, closed_at) = self.hud.closing_menu.as_ref()?;
        let opacity = all_in_one::menu_fade_opacity(closed_at.elapsed());
        if opacity <= 0. {
            self.hud.closing_menu = None;
            return None;
        }
        window.request_animation_frame();
        self.frames.keep_moving(cx);
        Some(
            div()
                .absolute()
                .inset_0()
                .opacity(opacity)
                .child(
                    self.hud_menu("aio-ratio-menu-closing", self.hud_ratio_items(), state)
                        .passive(),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_all_in_one(
        &mut self,
        shown: Option<AreaRect>,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // The bar is up from the first frame: at the top until there is a
        // selection, then under it (or above, or inside), following it in
        // the same frame as it is drawn, moved or resized. A fresh selection
        // being drawn closes the size edit and the menus.
        let drawing = match &self.drag {
            Some(AreaDrag::Draw { previous, .. }) => self.crop != *previous,
            Some(AreaDrag::Move { start, .. } | AreaDrag::Resize { start, .. }) => {
                self.crop != Some(*start)
            }
            Some(
                AreaDrag::DesktopDraw { .. }
                | AreaDrag::DesktopMove { .. }
                | AreaDrag::DesktopResize { .. },
            )
            | None => false,
        };
        self.hud.area = None;
        if drawing || self.hud.handed_off {
            self.hud.edit = None;
            self.hud.ratio_menu = None;
            self.hud.closing_menu = None;
            self.device_menu = None;
        }
        if self.hud.handed_off || self.hud_elsewhere(cx).is_some() {
            return None;
        }
        let selected = shown.is_some();
        let work = self.hud_work_area.clamped(self.display_size);
        let capture = self.hud_capture_mode(cx);
        // A work area too narrow for the whole bar puts size, ratio and the
        // primary button in a second pill under the modes.
        let layout = all_in_one::hud_layout(capture, selected, work.width, PILL_HEIGHT, PILL_GAP);
        let size = layout.size;
        let (x, y) = match shown {
            Some(selection) => all_in_one::follow_origin(selection, layout.frame, work, scale).0,
            None => all_in_one::bar_origin(work, layout.frame.0, layout.frame.0),
        };
        let area = AreaRect {
            x,
            y,
            width: size.0,
            height: size.1,
        };
        self.hud.area = Some(area);
        self.hud.hints_above = all_in_one::hints_above(area, work);
        let modes_width = all_in_one::modes_width(capture);
        let modes = self.mode_buttons(self.hud_pill(), cx);
        let bar = if layout.stacked {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(PILL_GAP))
                .child(modes.w(px(modes_width)))
                .when(selected, |bar| {
                    bar.child(
                        self.selection_controls(self.hud_pill(), cx)
                            .w(px(all_in_one::controls_pill_width(capture))),
                    )
                })
        } else if selected {
            div().child(
                self.selection_controls(modes.child(Self::hud_divider()), cx)
                    .w(px(all_in_one::full_width(capture))),
            )
        } else {
            div().child(modes.w(px(modes_width)))
        };
        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(size.0))
                .h(px(size.1))
                // Not while a drag runs: the pointer passing over the bar must
                // keep reaching the picker under it.
                .when(self.drag.is_none(), |hud| hud.occlude())
                .text_color(gpui::white())
                .child(bar)
                .into_any_element(),
        )
    }

    /// A solid pill rather than glass over the desktop still: the still
    /// painted around a glass pane shows as a lighter box on light pages.
    fn hud_pill(&self) -> gpui::Div {
        div()
            .relative()
            .rounded(px(PILL_RADIUS))
            .bg(gpui::rgb(PILL_FILL))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(PILL_RADIUS))
                    .border_1()
                    .border_color(gpui::hsla(0., 0., 0., 0.28)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(1.))
                    .right(px(1.))
                    .bottom(px(1.))
                    .rounded(px(PILL_RADIUS - 1.))
                    .border_1()
                    .border_color(gpui::hsla(0., 0., 1., 0.14)),
            )
            .h(px(PILL_HEIGHT))
            .p(px(PILL_PADDING))
            .flex()
            .items_center()
    }

    /// Below the bar, or above all of it when the bar is at the foot of the
    /// screen, whichever control or pill the hint belongs to.
    fn hud_hint(&self, hint: Hint) -> Hint {
        match self.hud.area.filter(|_| self.hud.hints_above) {
            Some(bar) => hint.pinned(crate::ui::HintSide::Above).clear_of(px(bar.y)),
            None => hint.pinned(crate::ui::HintSide::Below),
        }
    }

    fn hud_divider() -> gpui::Div {
        div()
            .w(px(DIVIDER_WIDTH))
            .h(px(BUTTON_HEIGHT - 16.))
            .flex_shrink_0()
            .flex()
            .justify_center()
            .child(div().w(px(1.)).h_full().bg(gpui::hsla(0., 0., 1., 0.14)))
    }

    /// Screenshot, Studio and Instant as one segmented control: the mode
    /// the bar captures in sits raised in its track.
    fn mode_picker(&self, cx: &mut Context<Self>) -> gpui::Div {
        let capture = self.hud_capture_mode(cx);
        let mut track = div()
            .w(px(MODE_PICKER_WIDTH))
            .h(px(BUTTON_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .p(px(MODE_PICKER_INSET))
            .rounded(px(PICKER_RADIUS))
            .bg(gpui::hsla(0., 0., 1., 0.06));
        for mode in all_in_one::CAPTURE_MODES {
            let id = capture_mode_id(mode);
            let current = mode == capture;
            let ink = gpui::hsla(0., 0., 1., if current { 0.95 } else { 0.55 });
            let weight = if current {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            };
            let segment = div()
                .id(id)
                .group(id)
                .relative()
                .w(px(MODE_SEGMENT_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(2.))
                .rounded(px(SEGMENT_RADIUS))
                .when(current, |segment| {
                    segment
                        .bg(gpui::hsla(0., 0., 1., CURRENT_FILL + 0.02))
                        .shadow(crate::theme::raised_pill_shadow())
                })
                .when(!current, |segment| {
                    segment
                        .hover(|style| style.bg(gpui::hsla(0., 0., 1., 0.05)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hud_switch_mode(mode, cx);
                        }))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(svg().path(mode.icon()).size(px(16.)).text_color(ink))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(weight)
                        .text_color(ink)
                        .whitespace_nowrap()
                        .child(capture_mode_label(mode)),
                );
            let hint = self.hud_hint(Hint::new(capture_mode_hint(mode)));
            track = track.child(self.hinted(segment, id, hint, cx));
        }
        track
    }

    fn mode_buttons(&self, bar: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let has_area = self.target(cx).is_some();
        let capture = self.hud_capture_mode(cx);
        let mut bar = bar.child(self.mode_picker(cx)).child(Self::hud_divider());
        for mode in HudMode::bar(capture) {
            if mode.divider_before() {
                bar = bar.child(Self::hud_divider());
            }
            let enabled = self.hud_mode_enabled(mode, cx);
            let look = mode.look(enabled, has_area);
            let current = look == ModeLook::Current;
            let clickable = match look {
                ModeLook::Current => has_area,
                ModeLook::Ready => true,
                ModeLook::Unavailable => false,
            };
            let id = mode_id(mode);
            let hint = if enabled {
                self.hud_hint(Hint::new(mode_hint(mode)))
            } else {
                self.hud_hint(Hint::new(mode_hint(mode)))
                    .body(tr::all_in_one::hint::not_available())
            };
            let button = div()
                .id(id)
                .group(id)
                .relative()
                .w(px(BUTTON_WIDTH))
                .h(px(BUTTON_HEIGHT))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .pt(px(4.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(current || clickable, |button| {
                    button.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(1.))
                            .w(px(BUTTON_WIDTH - 3.))
                            .h(px(BUTTON_HEIGHT - 2.))
                            .rounded(px(12.))
                            .when(current, |thumb| {
                                thumb
                                    .bg(gpui::hsla(0., 0., 1., CURRENT_FILL))
                                    .shadow(crate::theme::raised_pill_shadow())
                            })
                            .when(clickable, |thumb| {
                                thumb.group_hover(id, move |style| {
                                    style.bg(gpui::hsla(
                                        0.,
                                        0.,
                                        1.,
                                        if current { CURRENT_FILL + 0.04 } else { 0.05 },
                                    ))
                                })
                            }),
                    )
                })
                .when(clickable, |button| {
                    button.on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.hud_pick(mode, event.modifiers(), cx);
                    }))
                })
                .when(look == ModeLook::Unavailable, |button| button.opacity(0.35))
                .child(
                    svg()
                        .path(mode_icon(mode))
                        .size(px(18.))
                        .text_color(gpui::hsla(0., 0., 1., 0.92)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(gpui::hsla(0., 0., 1., if current { 0.92 } else { 0.65 }))
                        .whitespace_nowrap()
                        .child(mode_label(mode)),
                );
            bar = bar.child(self.hinted(button, id, hint, cx));
        }
        let devices = HudDevice::bar(capture);
        if !devices.is_empty() {
            bar = bar.child(Self::hud_divider());
        }
        for &device in devices {
            bar = bar.child(self.hud_device(device, cx));
        }
        bar
    }

    fn hud_device(&self, device: HudDevice, cx: &mut Context<Self>) -> impl IntoElement {
        let camera = device.is_camera();
        let permission = if camera {
            crate::permissions::OSPermission::Camera
        } else {
            crate::permissions::OSPermission::Microphone
        };
        let main = cx.global::<app_windows::AppWindows>().main;
        let (selected, picture, enumerating) = match main.read(cx) {
            Ok(view) => {
                let picture = camera && view.camera_picture_selected(cx);
                let selected = if picture {
                    Some(tr::main::device::picture::label().to_string())
                } else if camera {
                    view.camera_selection()
                        .map(|camera| crate::main_window::camera_label(&camera.label))
                } else {
                    view.microphone_selection().map(|mic| mic.name.clone())
                };
                (selected, picture, view.is_enumerating_devices())
            }
            Err(_) => (None, false, true),
        };
        let disabled = enumerating || !recording_devices_available(cx);
        let access = crate::media_access::MediaAccess::global(cx);
        let access = access.read(cx);
        let lit = selected.is_some();
        let blocked = lit && !picture && !access.allowed(permission);
        let denied = access.status(permission) == crate::permissions::OSPermissionStatus::Denied;
        let access_text = match (camera, denied) {
            (true, true) => tr::main::device::access::camera_denied(),
            (true, false) => tr::main::device::access::camera_needed(),
            (false, true) => tr::main::device::access::microphone_denied(),
            (false, false) => tr::main::device::access::microphone_needed(),
        };
        let open = self
            .device_menu
            .as_ref()
            .is_some_and(|menu| menu.hud == Some(device));
        let metered = !camera && lit && !disabled;
        let level = metered.then(|| self.select.read(cx).microphone_fill);
        if let Some(fill) = level {
            self.drawn_microphone_fill.set(Some(fill));
        }
        let id = device_id(device);
        let icon = match device {
            HudDevice::Camera => "icons/camera.svg",
            HudDevice::Microphone if lit => "icons/microphone.svg",
            HudDevice::Microphone => "icons/mic-off.svg",
        };
        let body: SharedString = match selected {
            _ if blocked => access_text.into(),
            Some(name) => name.into(),
            None if camera => tr::main::device::no_camera().into(),
            None => tr::main::device::no_microphone().into(),
        };
        let ink = gpui::hsla(0., 0., 1., if lit { 0.92 } else { 0.55 });
        let rest = if lit || open { 0.08 } else { 0. };
        let hover = gpui::hsla(0., 0., 1., rest + 0.05);
        let dot = if blocked {
            Theme::dark().amber_11
        } else {
            Theme::dark().blue_9
        };
        let button = div()
            .id(id)
            .group(id)
            .relative()
            .w(px(BUTTON_WIDTH))
            .h(px(BUTTON_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .pt(px(4.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(disabled, |button| button.opacity(0.35))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(1.))
                    .w(px(BUTTON_WIDTH - 3.))
                    .h(px(BUTTON_HEIGHT - 2.))
                    .rounded(px(12.))
                    .overflow_hidden()
                    .bg(gpui::hsla(0., 0., 1., rest))
                    .when(!disabled, |thumb| {
                        thumb.group_hover(id, move |style| style.bg(hover))
                    })
                    .children(level.map(level_meter)),
            )
            .child(
                div()
                    .relative()
                    .child(svg().path(icon).size(px(18.)).text_color(ink))
                    .when(lit, |glyph| {
                        glyph.child(
                            div()
                                .absolute()
                                .top(px(-1.))
                                .right(px(-3.))
                                .size(px(6.))
                                .rounded_full()
                                .bg(dot),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(ink)
                    .whitespace_nowrap()
                    .child(device_label(device)),
            );
        let overlay = cx.entity().downgrade();
        let button = crate::ui::Menu::trigger(button, move |bounds, _, cx| {
            let bounds = *bounds;
            overlay
                .update(cx, |this, cx| this.hud_device_menu(device, bounds, cx))
                .ok();
        });
        let hint = self.hud_hint(Hint::new(device_title(device)).body(body));
        self.hinted(button, id, hint, cx)
    }

    fn hud_device_menu(
        &mut self,
        device: HudDevice,
        button: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.hints.dismiss();
        self.hud.ratio_menu = None;
        self.hud_commit_edit(cx);
        self.open_device_menu_with(
            device.is_camera(),
            Some(device),
            |items| crate::ui::MenuState::anchored(button, items),
            cx,
        );
    }

    fn render_size_field(&self, field: SizeField, cx: &mut Context<Self>) -> impl IntoElement {
        let value = self.crop.map(|crop| match field {
            SizeField::Width => crop.width,
            SizeField::Height => crop.height,
        });
        let edit = self.hud.edit.as_ref().filter(|edit| edit.field == field);
        let text = match (edit, value) {
            (Some(edit), _) => edit.text.clone(),
            (None, Some(value)) => format!("{}", value.round() as u32),
            (None, None) => "-".to_string(),
        };
        let id = match field {
            SizeField::Width => "aio-width",
            SizeField::Height => "aio-height",
        };
        div()
            .id(id)
            .w(px(FIELD_WIDTH))
            .h(px(FIELD_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .bg(gpui::hsla(0., 0., 1., 0.08))
            .border_1()
            .border_color(if edit.is_some() {
                gpui::hsla(0., 0., 1., 0.55)
            } else {
                gpui::hsla(0., 0., 1., 0.)
            })
            .text_size(px(13.))
            .font_weight(FontWeight::NORMAL)
            .text_color(if value.is_some() {
                gpui::hsla(0., 0., 1., 0.95)
            } else {
                gpui::hsla(0., 0., 1., 0.4)
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .when(value.is_some(), |field_box| {
                field_box
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.hud_start_edit(field, cx);
                    }))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .when(edit.is_some_and(|edit| edit.replace), |text_box| {
                        text_box
                            .bg(gpui::hsla(0.6, 0.8, 0.55, 0.45))
                            .rounded(px(3.))
                    })
                    .child(text),
            )
            .when(edit.is_some_and(|edit| !edit.replace), |field_box| {
                field_box.child(div().ml(px(1.)).w(px(1.5)).h(px(14.)).bg(gpui::white()))
            })
    }

    /// Capture in Screenshot; Record, with a record dot, in Studio and
    /// Instant; Sign in when Instant has no account yet.
    fn render_capture_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.target(cx).is_some();
        let capture = self.hud_capture_mode(cx);
        let sign_in = self.needs_sign_in(capture, cx);
        let label = match capture {
            Mode::Screenshot => tr::all_in_one::capture(),
            Mode::Instant if sign_in => tr::main::sign_in::sign_in(),
            Mode::Studio | Mode::Instant => tr::all_in_one::record(),
        };
        let button = if capture == Mode::Screenshot || sign_in {
            crate::ui::hud::primary_button("aio-capture", label, ready, true)
        } else {
            crate::ui::hud::record_button("aio-capture", label, ready)
        };
        div()
            .w(px(all_in_one::primary_width(capture)))
            .h(px(BUTTON_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                button
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(ready, |button| {
                        button.on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.hud_pick(HudMode::Area, event.modifiers(), cx);
                        }))
                    }),
            )
    }

    fn selection_controls(&self, bar: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let locked = self.hud.ratio.is_some();
        let menu_lit = self.hud.ratio_menu.is_some()
            || self
                .hud
                .closing_menu
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() < all_in_one::MENU_FADE_HOLD);
        let toggle = div()
            .id("aio-fullscreen-toggle")
            .size(px(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .hover(|style| style.bg(gpui::hsla(0., 0., 1., 0.1)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.hud_toggle_fullscreen(cx);
            }))
            .child(
                svg()
                    .path("icons/enlarge.svg")
                    .size(px(14.))
                    .text_color(gpui::hsla(0., 0., 1., 0.85)),
            );
        let ratio = div()
            .id("aio-ratio")
            .h(px(28.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(8.))
            .when(locked || menu_lit, |button| {
                button.bg(gpui::hsla(0., 0., 1., 0.1))
            })
            .hover(|style| style.bg(gpui::hsla(0., 0., 1., 0.1)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                svg()
                    .path("icons/crop.svg")
                    .size(px(16.))
                    .text_color(gpui::hsla(0., 0., 1., 0.92)),
            )
            .child(
                svg()
                    .path("icons/chevron-down.svg")
                    .size(px(10.))
                    .text_color(gpui::hsla(0., 0., 1., 0.7)),
            );
        let overlay = cx.entity().downgrade();
        let ratio = crate::ui::Menu::trigger(ratio, move |bounds, _, cx| {
            let bounds = *bounds;
            overlay
                .update(cx, |this, cx| this.hud_open_ratio_menu(bounds, cx))
                .ok();
        });
        let size = div()
            .w(px(all_in_one::SIZE_SECTION_WIDTH))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .child(self.render_size_field(SizeField::Width, cx))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(gpui::hsla(0., 0., 1., 0.55))
                    .child("×"),
            )
            .child(self.render_size_field(SizeField::Height, cx))
            .child(self.hinted(
                toggle,
                "aio-fullscreen-toggle",
                self.hud_hint(Hint::new(tr::all_in_one::hint::toggle_fullscreen())),
                cx,
            ))
            .child(Self::hud_divider())
            .child(self.hinted(
                ratio,
                "aio-ratio",
                self.hud_hint(Hint::new(tr::all_in_one::ratio::title())),
                cx,
            ));
        bar.child(size)
            .child(Self::hud_divider())
            .child(self.render_capture_button(cx))
    }
}
