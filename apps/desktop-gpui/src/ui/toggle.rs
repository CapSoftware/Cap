//! `Toggle` -- `apps/desktop/src/components/Toggle.tsx`, a Kobalte `Switch`.
//!
//! The `.cap-toggle` / `.cap-toggle-thumb` class names exist in the Solid app
//! *solely* so the macOS material layer can re-skin the track, which is why
//! this has one constructor per surface rather than one palette.

use std::time::{Duration, Instant};

use gpui::{
    App, ClickEvent, ElementId, Hsla, InteractiveElement, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};

use super::keyboard_nav;
use crate::theme::Theme;

/// `cva` sizes. `lg` is `w-14 h-7 p-0.75` with a `size-6` thumb; no window
/// here uses it yet, but the scale is transcribed whole for the same reason
/// `Theme` carries the unused Radix steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleSize {
    /// `w-9 h-5 p-0.5`, `size-4` thumb.
    Sm,
    /// `w-11 h-6 p-0.5`, `size-5` thumb -- the `cva` default.
    Md,
    /// `w-14 h-7 p-0.75`, `size-6` thumb.
    Lg,
    /// The system's mini switch, measured from macOS's own in a grouped
    /// settings form (`scripts/glass-reference/gallery.swift`): a 36 x 16
    /// track and a 22 x 14 capsule knob.
    Mini,
}

impl ToggleSize {
    fn track(self) -> (Pixels, Pixels, Pixels) {
        match self {
            ToggleSize::Sm => (px(34.), px(20.), px(2.)),
            ToggleSize::Md => (px(44.), px(24.), px(2.)),
            ToggleSize::Lg => (px(56.), px(28.), px(3.)),
            ToggleSize::Mini => (px(36.), px(16.), px(1.)),
        }
    }

    fn thumb(self) -> (Pixels, Pixels) {
        match self {
            ToggleSize::Sm => (px(16.), px(16.)),
            ToggleSize::Md => (px(20.), px(20.)),
            ToggleSize::Lg => (px(24.), px(24.)),
            ToggleSize::Mini => (px(22.), px(14.)),
        }
    }
}

#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    checked: bool,
    size: ToggleSize,
    /// `bg-gray-6`, or whatever the surface remaps it to.
    off_fill: Hsla,
    /// `data-checked:bg-blue-500`, or `--macos-settings-accent`.
    on_fill: Hsla,
    /// `bg-white` -- the thumb is white on every surface.
    thumb: Hsla,
    ring: Hsla,
    disabled: bool,
    label: Option<SharedString>,
    on_click: Option<crate::ui::button::ClickHandler>,
}

impl Toggle {
    /// The editor track: `ed-ctl-active` off, `ed-accent` on, white knob.
    pub fn plain(theme: &Theme, id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            size: ToggleSize::Sm,
            off_fill: Hsla::from(theme.editor.track),
            on_fill: Hsla::from(theme.editor.accent),
            thumb: gpui::white(),
            ring: Hsla::from(theme.editor.line),
            disabled: false,
            label: None,
            on_click: None,
        }
    }

    /// The settings window: `[data-macos-native-material="settings"]
    /// .cap-toggle { background: var(--macos-settings-control-fill) }`, checked
    /// `var(--macos-settings-accent)`. The `inset 0 1px 2px rgba(0,0,0,.16)`
    /// bevel the same rule adds has no gpui equivalent (README deviation).
    pub fn settings(theme: &Theme, id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            size: ToggleSize::Mini,
            // The material's control fill is near-white in light mode, so an
            // off toggle read as a blank pill on the white settings cards.
            off_fill: if theme.is_dark() {
                gpui::hsla(0., 0., 1., 0.16)
            } else {
                gpui::hsla(0., 0., 0., 0.13)
            },
            on_fill: gpui::rgb(Theme::SETTINGS_ACCENT).into(),
            ..Self::plain(theme, id, checked)
        }
    }

    /// The teleprompter's settings popover: bare glass, so the track is a
    /// `gray-12/10` wash rather than a material token.
    pub fn glass(theme: &Theme, id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            size: ToggleSize::Sm,
            off_fill: Theme::with_alpha(theme.gray_12, 0.10),
            on_fill: gpui::rgb(Theme::SETTINGS_ACCENT).into(),
            ..Self::plain(theme, id, checked)
        }
    }

    pub fn size(mut self, size: ToggleSize) -> Self {
        self.size = size;
        self
    }

    pub fn disabled(mut self, theme: &Theme, disabled: bool) -> Self {
        self.disabled = disabled;
        if disabled && !self.checked {
            self.off_fill = Hsla::from(theme.editor.ctl);
        }
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

struct Travel {
    checked: bool,
    from: f32,
    since: Option<Instant>,
}

impl Travel {
    fn level_at(&self, now: Instant) -> (f32, bool) {
        let target = if self.checked { 1. } else { 0. };
        let Some(since) = self.since else {
            return (target, false);
        };
        let t = (now.saturating_duration_since(since).as_secs_f32() / TRAVEL.as_secs_f32())
            .clamp(0., 1.);
        let eased = 1. - (1. - t).powi(3);
        (self.from + (target - self.from) * eased, t < 1.)
    }
}

const TRAVEL: Duration = Duration::from_millis(160);
const PRESS_STRETCH: f32 = 4.;

impl RenderOnce for Toggle {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Toggle {
            id,
            checked,
            size,
            off_fill,
            on_fill,
            thumb,
            ring,
            disabled,
            label,
            on_click,
        } = self;
        let (width, height, padding) = size.track();
        let (thumb_width, thumb_height) = size.thumb();

        let travel = window.use_keyed_state(
            ElementId::Name(format!("{id}-travel").into()),
            cx,
            |_, _| Travel {
                checked,
                from: if checked { 1. } else { 0. },
                since: None,
            },
        );
        let now = Instant::now();
        if travel.read(cx).checked != checked {
            travel.update(cx, |travel, _| {
                travel.from = travel.level_at(now).0;
                travel.checked = checked;
                travel.since = Some(now);
            });
        }
        let (level, moving) = if cx.reduce_motion() {
            (if checked { 1. } else { 0. }, false)
        } else {
            travel.read(cx).level_at(now)
        };
        if moving {
            window.request_animation_frame();
        }

        let span = width - padding * 2. - thumb_width;
        let left = padding + span * level;
        let group: SharedString = format!("{id}-group").into();
        let stretch = px(PRESS_STRETCH);
        let ring = Hsla {
            a: ring.a * (1. - level),
            ..ring
        };

        div()
            .id(id)
            .group(group.clone())
            .when(
                keyboard_nav::active(window, cx) && !disabled,
                keyboard_nav::stop,
            )
            .role(gpui::Role::Switch)
            .aria_toggled(if checked {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .when_some(label, |this, label| this.aria_label(label))
            .relative()
            .w(width)
            .h(height)
            .flex_shrink_0()
            .rounded_full()
            .when(!disabled, |this| this.cursor_pointer())
            .bg(super::hover_fade::blend(off_fill, on_fill, level))
            .when(ring.a > 0., |this| {
                this.shadow(vec![gpui::BoxShadow {
                    color: ring,
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: true,
                }])
            })
            .child(
                div()
                    .id("thumb")
                    .absolute()
                    .top(padding)
                    .left(left)
                    .w(thumb_width)
                    .h(thumb_height)
                    .rounded_full()
                    .bg(thumb)
                    .shadow(vec![
                        gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.16),
                            offset: gpui::point(px(0.), px(0.5)),
                            blur_radius: px(1.5),
                            spread_radius: px(0.),
                            inset: false,
                        },
                        gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.06),
                            offset: gpui::point(px(0.), px(2.)),
                            blur_radius: px(4.),
                            spread_radius: px(0.),
                            inset: false,
                        },
                    ])
                    // gpui only tracks a group's press for elements with a
                    // hitbox, and a cursor is what gives the thumb one.
                    .when(!disabled, |this| {
                        this.cursor_pointer().group_active(group, move |style| {
                            if checked {
                                style.left(left - stretch).w(thumb_width + stretch)
                            } else {
                                style.w(thumb_width + stretch)
                            }
                        })
                    }),
            )
            .when_some(on_click.filter(|_| !disabled), |this, handler| {
                this.on_click(move |event, window, cx| handler(event, window, cx))
            })
    }
}
