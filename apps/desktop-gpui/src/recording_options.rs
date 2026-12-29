//! System audio's switch and settings cog, and the small popover of recording
//! settings the cog opens. The main window and the record overlay both draw
//! these from here, so the two never drift.
//!
//! The popover only shows settings that already exist under Settings >
//! General > Recording, saved to the same store keys; its last row opens that
//! section for the rest.

use std::{cell::Cell, rc::Rc};

use gpui::{
    Anchor, App, Bounds, ClickEvent, ElementId, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px, svg,
};
use serde_json::Value;

use crate::{i18n::tr, store, theme::Theme, ui};

/// Where a cog was last painted, so the popover opens against it.
pub type CogBounds = Rc<Cell<Option<Bounds<Pixels>>>>;

const ROW_HEIGHT: f32 = 36.;
const ROW_GAP: f32 = 2.;
const COUNTDOWN_HEIGHT: f32 = 66.;
const MORE_HEIGHT: f32 = 32.;
const COG_GAP: f32 = 6.;
const WINDOW_MARGIN: f32 = 8.;
const POPOVER_INSETS: f32 = 2. * (4. + 1.);
const INLINE_SWITCH_WIDTH: f32 = 180.;

pub struct PickerLayout {
    pub area: crate::target_overlay::AreaRect,
    pub allow_side: bool,
    pub outside_press: Option<Rc<Cell<bool>>>,
    pub camera: Option<Bounds<Pixels>>,
}

fn popover_bounds(
    cog: Bounds<Pixels>,
    width: f32,
    picker: Option<PickerLayout>,
    show_icons: bool,
) -> (f32, f32, f32, f32) {
    let toggles = if show_icons { 4. } else { 3. };
    let rows = COUNTDOWN_HEIGHT + toggles * ROW_HEIGHT + MORE_HEIGHT;
    let padding_and_divider = POPOVER_INSETS + 5.;
    let height = rows + padding_and_divider + (toggles + 2.) * ROW_GAP;
    let right = f32::from(cog.right());
    let above = f32::from(cog.top()) - COG_GAP;
    let below = f32::from(cog.bottom()) + COG_GAP;
    let Some(PickerLayout {
        area,
        allow_side,
        camera,
        ..
    }) = picker
    else {
        let top = if above - height >= WINDOW_MARGIN {
            above - height
        } else {
            below
        };
        return (right, top, height, width);
    };
    let top = area.y + WINDOW_MARGIN;
    let bottom = area.y + area.height - WINDOW_MARGIN;
    let side_y = (above + below - height) / 2.;
    let left_edge = f32::from(cog.left()) - COG_GAP;
    let right_edge = right + COG_GAP + width;
    let left_margin = area.x + WINDOW_MARGIN;
    let right_margin = area.x + area.width - WINDOW_MARGIN;
    let candidates = [
        Some((right, below.max(top), bottom, below)),
        Some((right, top, above.min(bottom), above - height)),
        (allow_side && right_edge <= right_margin).then_some((right_edge, top, bottom, side_y)),
        (allow_side && left_edge - width >= left_margin)
            .then_some((left_edge, top, bottom, side_y)),
    ];
    let mut best = (right, below, 0., width);
    for (x, start, end, preferred) in candidates.into_iter().flatten() {
        let mut fit = |low: f32, high: f32| {
            let available = height.min(high - low);
            if available > best.2 {
                best = (
                    x,
                    preferred.clamp(low, (high - available).max(low)),
                    available,
                    width,
                );
            }
        };
        let left = (x - width).max(WINDOW_MARGIN);
        if let Some(camera) = camera
            && left < f32::from(camera.right())
            && left + width > f32::from(camera.left())
            && start < f32::from(camera.bottom())
            && end > f32::from(camera.top())
        {
            if allow_side || start >= below {
                fit(start, f32::from(camera.top()) - COG_GAP);
            }
            if allow_side || end <= above {
                fit(f32::from(camera.bottom()) + COG_GAP, end);
            }
        } else {
            fit(start, end);
        }
    }
    let Some(camera) = camera else {
        return best;
    };
    let min_height = COUNTDOWN_HEIGHT + POPOVER_INSETS;
    if best.2 >= height || (!allow_side && best.2 >= min_height) {
        return best;
    }

    let left_limit = f32::from(camera.left()) - COG_GAP;
    let right_limit = f32::from(camera.right()) + COG_GAP;
    let rank = |h: f32, w: f32| {
        let usable_height = if w < INLINE_SWITCH_WIDTH {
            h
        } else {
            h.min(height)
        };
        (
            h >= min_height && w >= INLINE_SWITCH_WIDTH,
            h.min(min_height).min(w),
            h.min(height),
            usable_height * w,
        )
    };
    let left_width = (left_limit - left_margin).min(width);
    let right_width = (right_margin - right_limit).min(width);
    for (x, space) in [
        (left_margin + left_width, left_width),
        (right_margin, right_width),
    ] {
        if space <= 0. {
            continue;
        }
        let beside = allow_side && (x <= left_edge || x - space >= right + COG_GAP);
        let (start, end, preferred) = if beside {
            (top, bottom, side_y)
        } else if bottom - below >= above - top {
            (below.max(top), bottom, below)
        } else {
            (top, above.min(bottom), above - height)
        };
        let h = if space < width {
            end - start
        } else {
            height.min(end - start)
        };
        if rank(h, space) > rank(best.2, best.3) {
            best = (x, preferred.clamp(start, (end - h).max(start)), h, space);
        }
    }
    best
}

/// The countdown choices, the same four the Settings select offers.
const COUNTDOWNS: [(u32, fn() -> &'static str); 4] = [
    (0, tr::settings::general::recording::countdown::off),
    (3, tr::settings::general::recording::countdown::seconds_3),
    (5, tr::settings::general::recording::countdown::seconds_5),
    (10, tr::settings::general::recording::countdown::seconds_10),
];

/// What the popover shows, read when it opens and kept in step with each
/// change made from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub countdown: u32,
    pub studio_sound: bool,
    pub auto_zoom: bool,
    pub capture_keyboard: bool,
    pub hide_desktop_icons: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Countdown(u32),
    StudioSound(bool),
    AutoZoom(bool),
    CaptureKeyboard(bool),
    HideDesktopIcons(bool),
}

impl Options {
    pub fn load() -> Self {
        let settings = store::GeneralSettings::load();
        Self {
            countdown: settings.recording_countdown.unwrap_or(0),
            studio_sound: settings.studio_sound_by_default,
            auto_zoom: settings.auto_zoom_on_clicks,
            capture_keyboard: settings.capture_keyboard_events,
            hide_desktop_icons: settings.hide_desktop_icons,
        }
    }

    /// Saves `change` to the key Settings uses for it. The snapshot follows
    /// only when the store took the write, so the popover never shows a
    /// value that is not on disk.
    pub fn apply(&mut self, change: Change, cx: &mut App) {
        let saved = match change {
            Change::Countdown(seconds) => store::set_store_setting(
                store::GENERAL_SETTINGS,
                "recordingCountdown",
                Value::from(seconds),
            ),
            Change::StudioSound(on) => store::set_studio_sound_by_default(on),
            Change::AutoZoom(on) => store::set_store_setting(
                store::GENERAL_SETTINGS,
                "autoZoomOnClicks",
                Value::Bool(on),
            ),
            Change::HideDesktopIcons(on) => store::set_store_setting(
                store::GENERAL_SETTINGS,
                store::HIDE_DESKTOP_ICONS_KEY,
                Value::Bool(on),
            ),
            Change::CaptureKeyboard(on) => store::set_store_setting(
                store::GENERAL_SETTINGS,
                "captureKeyboardEvents",
                Value::Bool(on),
            ),
        };
        if !saved {
            tracing::warn!(?change, "could not save a recording setting");
            *self = Self::load();
            return;
        }
        self.set(change);
        // An open Settings window shows the same rows.
        crate::app_windows::reload_open_settings(cx);
    }

    fn set(&mut self, change: Change) {
        match change {
            Change::Countdown(seconds) => self.countdown = seconds,
            Change::StudioSound(on) => self.studio_sound = on,
            Change::AutoZoom(on) => self.auto_zoom = on,
            Change::CaptureKeyboard(on) => self.capture_keyboard = on,
            Change::HideDesktopIcons(on) => self.hide_desktop_icons = on,
        }
    }
}

pub fn system_audio_label() -> &'static str {
    tr::recording_options::system_audio()
}

/// The switch at the end of a system audio row. Its click does not reach the
/// row under it.
pub fn switch(
    theme: &Theme,
    id: &'static str,
    checked: bool,
    disabled: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("{id}-switch")))
        .flex_shrink_0()
        .px(px(4.))
        .py(px(4.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            ui::Toggle::glass(
                theme,
                ElementId::from(SharedString::from(format!("{id}-toggle"))),
                checked,
            )
            .label(system_audio_label())
            .disabled(theme, disabled)
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_toggle(event, window, cx);
            }),
        )
}

/// The recording settings button beside the system audio row: a control of
/// its own, so it never reads as a setting of system audio. `surface` gives it
/// the fill, edge, radius and size of the controls around it.
pub fn cog_button(
    theme: &Theme,
    id: &'static str,
    open: bool,
    cog: CogBounds,
    surface: impl FnOnce(gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = *theme;
    let label = tr::recording_options::settings();
    surface(div().id(SharedString::from(format!("{id}-cog"))))
        .map(ui::keyboard_nav::stop)
        .role(gpui::Role::Button)
        .aria_label(label)
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .tooltip(move |_, cx| ui::Tooltip::new(&theme, label).view(cx))
        .child(
            svg()
                .path("icons/gear.svg")
                .size(px(16.))
                .text_color(if open { theme.gray(12) } else { theme.gray(11) }),
        )
        .child(
            gpui::canvas(move |bounds, _, _| cog.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx);
        })
}

#[allow(clippy::too_many_arguments)]
pub fn popover(
    theme: &Theme,
    id: &'static str,
    options: Options,
    cog: &CogBounds,
    width: f32,
    picker: Option<PickerLayout>,
    on_change: impl Fn(&Change, &mut Window, &mut App) + 'static,
    on_more: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_dismiss: impl Fn(&(), &mut Window, &mut App) + 'static,
) -> Option<impl IntoElement> {
    let anchor = cog.get()?;
    let theme = *theme;
    let on_change = Rc::new(on_change);
    let outside_press = picker
        .as_ref()
        .and_then(|layout| layout.outside_press.clone());
    let (right, top, height, width) =
        popover_bounds(anchor, width, picker, crate::desktop_icons::SUPPORTED);

    let (corner, y) = if top + height <= f32::from(anchor.top()) {
        (Anchor::BottomRight, top + height)
    } else if top >= f32::from(anchor.bottom()) {
        (Anchor::TopRight, top)
    } else {
        (Anchor::RightCenter, top + height / 2.)
    };
    let compact = width < INLINE_SWITCH_WIDTH;
    let toggle_row =
        |key: &'static str, label: &'static str, checked: bool, change: fn(bool) -> Change| {
            let on_change = on_change.clone();
            let on_switch = on_change.clone();
            div()
                .id(SharedString::from(format!("{id}-{key}")))
                .min_h(px(ROW_HEIGHT))
                .flex_shrink_0()
                .px(px(if compact { 4. } else { 10. }))
                .flex()
                .when(compact, |row| row.flex_col().py(px(4.)))
                .when(!compact, |row| row.flex_row())
                .items_center()
                .justify_between()
                .gap(px(if compact { 4. } else { 12. }))
                .rounded(px(8.))
                .cursor_pointer()
                .hover(move |style| style.bg(Theme::with_alpha(theme.gray_12, 0.05)))
                .child(
                    div()
                        .when(!compact, |text| text.flex_1())
                        .min_w_0()
                        .whitespace_normal()
                        .line_height(px(16.))
                        .text_size(px(13.))
                        .text_color(theme.gray(12))
                        .child(label),
                )
                .child(
                    ui::Toggle::glass(
                        &theme,
                        ElementId::from(SharedString::from(format!("{id}-{key}-toggle"))),
                        checked,
                    )
                    .label(label)
                    // The switch is the row's keyboard stop.
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_switch(&change(!checked), window, cx);
                    }),
                )
                .tooltip(move |_, cx| {
                    if key == "hide-desktop-icons" {
                        use tr::settings::general::recording::hide_desktop_icons;
                        let description = if cfg!(windows) {
                            hide_desktop_icons::description_windows()
                        } else {
                            hide_desktop_icons::description()
                        };
                        ui::Tooltip::new(&theme, format!("{label}\n{description}")).view(cx)
                    } else {
                        ui::Tooltip::new(&theme, label).view(cx)
                    }
                })
                .on_click(move |_, window, cx| on_change(&change(!checked), window, cx))
        };

    let countdown = {
        let on_change = on_change.clone();
        let numeric = width < 360.;
        let label = tr::settings::general::recording::countdown::label();
        let title = if numeric {
            format!(
                "{label} ({})",
                tr::editor::window::transition::seconds_unit()
            )
        } else {
            label.to_owned()
        };
        div()
            .px(px(if compact { 2. } else { 10. }))
            .min_h(px(COUNTDOWN_HEIGHT))
            .flex_shrink_0()
            .pt(px(8.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .whitespace_normal()
                    .text_size(px(13.))
                    .text_color(theme.gray(12))
                    .line_height(px(18.))
                    .child(title),
            )
            .child(
                ui::SegmentedControl::settings(
                    &theme,
                    SharedString::from(format!("{id}-countdown")),
                    COUNTDOWNS
                        .iter()
                        .map(|(seconds, label)| {
                            let selected = *seconds == options.countdown;
                            if numeric {
                                ui::SegmentOption::new(seconds.to_string(), selected)
                                    .tooltip(label(), &[])
                            } else {
                                ui::SegmentOption::new(label(), selected)
                            }
                        })
                        .collect(),
                )
                .item_padding(px(if compact { 1. } else { 6. }), px(0.))
                .fill()
                .tab_stops()
                .on_select(move |index, window, cx| {
                    if let Some((seconds, _)) = COUNTDOWNS.get(*index) {
                        on_change(&Change::Countdown(*seconds), window, cx);
                    }
                }),
            )
    };

    let more = div()
        .id(SharedString::from(format!("{id}-more")))
        .map(ui::keyboard_nav::stop)
        .role(gpui::Role::Button)
        .aria_label(tr::recording_options::more())
        .min_h(px(MORE_HEIGHT))
        .flex_shrink_0()
        .px(px(10.))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(13.))
        .text_color(theme.gray(11))
        .hover(move |style| {
            style
                .bg(Theme::with_alpha(theme.gray_12, 0.05))
                .text_color(theme.gray(12))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(tr::recording_options::more()),
        )
        .child(
            svg()
                .path("icons/chevron-right.svg")
                .size(px(12.))
                .text_color(theme.gray(10)),
        )
        .on_click(on_more);

    Some(
        gpui::deferred(
            gpui::anchored()
                .anchor(corner)
                .position(gpui::point(px(right), px(y)))
                .snap_to_window_with_margin(px(WINDOW_MARGIN))
                .child(
                    ui::Popover::plain(&theme)
                        .relative()
                        .id(id)
                        .occlude()
                        .w(px(width))
                        .max_h(px(height))
                        .overflow_y_scroll()
                        .p(px(4.))
                        .gap(px(ROW_GAP))
                        .child(countdown)
                        .when(crate::desktop_icons::SUPPORTED, |popover| {
                            popover.child(toggle_row(
                                "hide-desktop-icons",
                                tr::shot_entry::menu::hide_desktop_icons(),
                                options.hide_desktop_icons,
                                Change::HideDesktopIcons,
                            ))
                        })
                        .child(toggle_row(
                            "studio-sound",
                            tr::settings::general::recording::studio_sound::label(),
                            options.studio_sound,
                            Change::StudioSound,
                        ))
                        .child(toggle_row(
                            "auto-zoom",
                            tr::settings::general::recording::auto_zoom::label(),
                            options.auto_zoom,
                            Change::AutoZoom,
                        ))
                        .child(toggle_row(
                            "capture-keyboard",
                            tr::settings::general::recording::capture_keyboard::label(),
                            options.capture_keyboard,
                            Change::CaptureKeyboard,
                        ))
                        .child(div().mx(px(10.)).my(px(2.)).h(px(1.)).bg(theme.gray(4)))
                        .child(more)
                        .map(|menu| dismiss_outside(menu, anchor, outside_press, on_dismiss)),
                ),
        )
        .with_priority(1),
    )
}

fn dismiss_outside(
    menu: gpui::Stateful<gpui::Div>,
    anchor: Bounds<Pixels>,
    outside_press: Option<Rc<Cell<bool>>>,
    on_dismiss: impl Fn(&(), &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let on_dismiss = Rc::new(on_dismiss);
    let menu = menu.on_mouse_down_out({
        let on_dismiss = on_dismiss.clone();
        let outside_press = outside_press.clone();
        move |event, window, cx| {
            let on_cog = anchor.contains(&event.position);
            if event.button == MouseButton::Left
                && let Some(pressed) = &outside_press
            {
                pressed.set(!on_cog);
            } else if !on_cog {
                on_dismiss(&(), window, cx);
            }
        }
    });
    let Some(pressed) = outside_press else {
        return menu;
    };
    let menu = menu
        .capture_any_mouse_down({
            let pressed = pressed.clone();
            move |event, _, _| {
                if event.button == MouseButton::Left {
                    pressed.set(false);
                }
            }
        })
        .child(
            gpui::canvas(|_, _, _| {}, {
                let pressed = pressed.clone();
                let on_dismiss = on_dismiss.clone();
                move |_, _, window, _| {
                    window.on_mouse_event(
                        move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.pressed_button.is_none()
                                && pressed.replace(false)
                            {
                                on_dismiss(&(), window, cx);
                            }
                        },
                    );
                }
            })
            .absolute()
            .inset_0(),
        );
    // GPUI fires clicks during mouse-up bubbling. Keep the highlighted window
    // until Start or the size chip has resolved its target.
    let finish = move |event: &gpui::MouseUpEvent, window: &mut Window, cx: &mut App| {
        if event.button == MouseButton::Left && pressed.replace(false) {
            let on_dismiss = on_dismiss.clone();
            window.defer(cx, move |window, cx| on_dismiss(&(), window, cx));
        }
    };
    menu.capture_any_mouse_up(finish.clone())
        .on_mouse_up_out(MouseButton::Left, finish)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Picker {
        pressed: Rc<Cell<bool>>,
        held: bool,
        clicked: Option<bool>,
    }

    impl gpui::Render for Picker {
        fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
            let cog = Bounds::new(gpui::point(px(150.), px(0.)), gpui::size(px(40.), px(40.)));
            div()
                .size_full()
                .child(
                    div()
                        .id("start")
                        .size(px(100.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clicked = Some(this.held);
                            cx.stop_propagation();
                        })),
                )
                .child(dismiss_outside(
                    div()
                        .id("menu")
                        .absolute()
                        .left(px(200.))
                        .top_0()
                        .size(px(100.)),
                    cog,
                    Some(self.pressed.clone()),
                    cx.listener(|this, _, _, _| this.held = false),
                ))
        }
    }

    fn picker(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::Entity<Picker>, &mut gpui::VisualTestContext) {
        cx.add_window_view(|_, _| Picker {
            pressed: Default::default(),
            held: true,
            clicked: None,
        })
    }

    #[gpui::test]
    fn a_missed_release_ends_on_unpressed_motion_anywhere_in_the_picker(
        cx: &mut gpui::TestAppContext,
    ) {
        for x in [40., 240.] {
            let (view, cx) = picker(cx);
            let point = gpui::point(px(40.), px(40.));
            let modifiers = gpui::Modifiers::default();
            cx.simulate_mouse_down(point, MouseButton::Left, modifiers);
            cx.simulate_mouse_move(point, MouseButton::Left, modifiers);
            cx.update(|_, cx| assert!(view.read(cx).held));
            cx.simulate_mouse_move(gpui::point(px(x), px(45.)), None, modifiers);
            cx.update(|_, cx| {
                assert!(!view.read(cx).held);
                assert!(!view.read(cx).pressed.get());
                assert_eq!(view.read(cx).clicked, None);
            });
        }
    }

    #[gpui::test]
    fn another_button_inside_the_menu_preserves_an_outside_left_press(
        cx: &mut gpui::TestAppContext,
    ) {
        for button in [MouseButton::Right, MouseButton::Middle] {
            let (view, cx) = picker(cx);
            let outside = gpui::point(px(120.), px(40.));
            let inside = gpui::point(px(240.), px(40.));
            let modifiers = gpui::Modifiers::default();
            cx.simulate_mouse_down(outside, MouseButton::Left, modifiers);
            cx.simulate_mouse_down(inside, button, modifiers);
            cx.simulate_mouse_up(inside, button, modifiers);
            cx.update(|_, cx| assert!(view.read(cx).held));
            cx.simulate_mouse_up(outside, MouseButton::Left, modifiers);
            cx.update(|_, cx| {
                assert!(!view.read(cx).held);
                assert!(!view.read(cx).pressed.get());
            });
        }
    }

    #[gpui::test]
    fn a_later_menu_press_does_not_inherit_a_missed_release(cx: &mut gpui::TestAppContext) {
        let (view, cx) = picker(cx);
        let modifiers = gpui::Modifiers::default();
        cx.simulate_mouse_down(gpui::point(px(40.), px(40.)), MouseButton::Left, modifiers);
        cx.simulate_click(gpui::point(px(240.), px(40.)), modifiers);
        cx.update(|_, cx| {
            assert!(view.read(cx).held);
            assert!(!view.read(cx).pressed.get());
        });
    }

    #[gpui::test]
    fn outside_click_uses_the_highlighted_window_before_releasing_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = picker(cx);
        let start = gpui::point(px(40.), px(40.));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|window, cx| {
            assert!(view.read(cx).held);
            window.refresh();
            window.draw(cx).clear();
        });
        cx.simulate_mouse_up(start, MouseButton::Left, gpui::Modifiers::default());
        cx.update(|_, cx| {
            assert_eq!(view.read(cx).clicked, Some(true));
            assert!(!view.read(cx).held);
        });
    }

    #[test]
    fn a_change_moves_only_its_own_field() {
        let mut options = Options {
            countdown: 0,
            studio_sound: true,
            auto_zoom: false,
            capture_keyboard: false,
            hide_desktop_icons: false,
        };
        options.set(Change::Countdown(5));
        options.set(Change::AutoZoom(true));
        assert_eq!(
            options,
            Options {
                countdown: 5,
                studio_sound: true,
                auto_zoom: true,
                capture_keyboard: false,
                hide_desktop_icons: false,
            }
        );
        let before = options;
        options.set(Change::HideDesktopIcons(true));
        assert_eq!(
            options,
            Options {
                hide_desktop_icons: true,
                ..before
            }
        );
        options.set(Change::HideDesktopIcons(false));
        assert_eq!(options, before);
        options.set(Change::StudioSound(false));
        options.set(Change::CaptureKeyboard(true));
        assert!(!options.studio_sound && options.capture_keyboard);
    }

    #[test]
    fn the_picker_respects_both_edges_of_the_work_area() {
        for (top, bottom, area, icons, expected) in [
            (320., 360., Some(0.0..650.), true, (366., 269.)),
            (290., 330., Some(0.0..590.), true, (15., 269.)),
            (290., 330., Some(0.0..590.), false, (336., 231.)),
            (283., 323., Some(38.0..540.), true, (46., 231.)),
            (240., 280., Some(38.0..540.), true, (286., 246.)),
            (290., 330., None, true, (15., 269.)),
        ] {
            let cog = Bounds::from_corners(
                gpui::point(px(360.), px(top)),
                gpui::point(px(400.), px(bottom)),
            );
            let area = area.map(|range| crate::target_overlay::AreaRect {
                x: 0.,
                y: range.start,
                width: 480.,
                height: range.end - range.start,
            });
            let (right, y, height, _) = popover_bounds(
                cog,
                392.,
                area.map(|area| PickerLayout {
                    outside_press: None,
                    area,
                    allow_side: true,
                    camera: None,
                }),
                icons,
            );
            assert_eq!(right, 400.);
            assert_eq!((y, height), expected);
            assert!(y + height <= top - COG_GAP || y >= bottom + COG_GAP);
        }
    }

    #[test]
    fn a_short_display_uses_space_beside_the_cog_before_scrolling() {
        let area = crate::target_overlay::AreaRect {
            x: 0.,
            y: 38.,
            width: 900.,
            height: 414.,
        };
        for (left, expected_right) in [(300., 740.), (600., 594.)] {
            let cog = Bounds::from_corners(
                gpui::point(px(left), px(235.)),
                gpui::point(px(left + 42.), px(277.)),
            );
            let placement = |allow_side| {
                popover_bounds(
                    cog,
                    392.,
                    Some(PickerLayout {
                        outside_press: None,
                        area,
                        allow_side,
                        camera: None,
                    }),
                    true,
                )
            };
            assert_eq!(placement(false), (left + 42., 46., 183., 392.));
            let (right, y, height, _) = placement(true);
            assert_eq!((right, height), (expected_right, 269.));
            assert!(y >= 46. && y + height <= 444.);
        }
    }

    #[test]
    fn a_floating_camera_only_rules_out_positions_it_covers() {
        let area = crate::target_overlay::AreaRect {
            x: 0.,
            y: 38.,
            width: 900.,
            height: 414.,
        };
        let place = |left: f32, x, y, width, height| {
            let cog = Bounds::new(
                gpui::point(px(left), px(235.)),
                gpui::size(px(42.), px(42.)),
            );
            let camera = Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(width), px(height)));
            let picker = PickerLayout {
                outside_press: None,
                area,
                allow_side: true,
                camera: Some(camera),
            };
            popover_bounds(cog, 392., Some(picker), true)
        };
        assert_eq!(place(600., 600., 0., 230., 230.), (594., 121.5, 269., 392.));
        assert_eq!(
            place(600., 490., 175., 130., 155.),
            (400., 121.5, 269., 392.)
        );
        assert_eq!(
            place(410., 500., 100., 150., 200.),
            (404., 121.5, 269., 392.)
        );
        assert_eq!(
            place(410., -300., 100., 200., 200.),
            (850., 121.5, 269., 392.)
        );
        assert_eq!(place(600., 420., 0., 160., 500.), (400., 121.5, 269., 392.));
        assert_eq!(place(600., 330., 175., 290., 155.), (324., 46., 398., 316.));
    }

    #[test]
    fn the_menu_can_move_past_the_camera_before_it_needs_to_scroll() {
        let cog = Bounds::new(
            gpui::point(px(380.), px(235.)),
            gpui::size(px(42.), px(42.)),
        );
        let place = |height, y, h, allow_side| {
            let picker = PickerLayout {
                outside_press: None,
                area: crate::target_overlay::AreaRect {
                    x: 0.,
                    y: 0.,
                    width: 600.,
                    height,
                },
                allow_side,
                camera: Some(Bounds::new(
                    gpui::point(px(250.), px(y)),
                    gpui::size(px(250.), px(h)),
                )),
            };
            popover_bounds(cog, 392., Some(picker), true)
        };
        assert_eq!(place(820., 285., 215., true), (422., 506., 269., 392.));
        assert_eq!(place(820., 285., 215., false), (422., 8., 221., 392.));
        assert_eq!(place(414., 38., 350., true), (244., 8., 398., 236.));
    }

    #[test]
    fn a_tall_preview_leaves_the_switches_in_a_usable_column() {
        let cog = Bounds::new(
            gpui::point(px(500.), px(235.)),
            gpui::size(px(42.), px(42.)),
        );
        for allow_side in [true, false] {
            let picker = PickerLayout {
                outside_press: None,
                area: crate::target_overlay::AreaRect {
                    x: 0.,
                    y: 0.,
                    width: 600.,
                    height: 414.,
                },
                allow_side,
                camera: Some(Bounds::new(
                    gpui::point(px(90.), px(19.)),
                    gpui::size(px(310.), px(387.)),
                )),
            };
            assert_eq!(
                popover_bounds(cog, 392., Some(picker), true),
                (592., 8., 221., 186.)
            );
        }
    }

    #[test]
    fn camera_columns_prioritise_visible_controls_and_never_expand_into_the_preview() {
        let place = |width, height, x, y, (left, top, right, bottom), allow_side| {
            let cog = Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(42.), px(42.)));
            let picker = PickerLayout {
                outside_press: None,
                area: crate::target_overlay::AreaRect {
                    x: 0.,
                    y: 0.,
                    width,
                    height,
                },
                allow_side,
                camera: Some(Bounds::from_corners(
                    gpui::point(px(left), px(top)),
                    gpui::point(px(right), px(bottom)),
                )),
            };
            popover_bounds(cog, 392., Some(picker), true)
        };
        assert_eq!(
            place(600., 500., 100., 285., (124., 70., 480., 426.), true),
            (592., 8., 484., 106.)
        );
        assert_eq!(
            place(600., 650., 500., 235., (90., 19., 400., 630.), false),
            (592., 283., 359., 186.)
        );
        assert_eq!(
            place(900., 414., 300., 235., (330., 19., 580., 406.), true),
            (892., 8., 398., 306.)
        );
        assert_eq!(
            place(600., 414., 500., 235., (120., 19., 490., 406.), true),
            (114., 8., 398., 106.)
        );
        assert_eq!(
            place(700., 650., 128., 46., (224., 149., 664., 326.), false),
            (218., 94., 548., 210.)
        );
    }

    #[test]
    fn countdowns_match_the_settings_select() {
        assert_eq!(
            COUNTDOWNS.map(|(seconds, _)| seconds),
            [0, 3, 5, 10],
            "the popover offers what Settings offers"
        );
    }
}
