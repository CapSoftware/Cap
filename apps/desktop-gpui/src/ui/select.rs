//! `Select`'s trigger -- the closed half of the control [`crate::ui::Menu`]
//! opens. `KSelect.Trigger` in the Solid app is `flex h-8 rounded-lg bg-gray-3
//! px-2` plus a chevron that rotates on `data-expanded`; the settings window's
//! `SelectSettingItem` is the same shape at `px-2.5 py-1.5` with a border.
//!
//! The chevron does not rotate: this gpui rev has no transform (the same gap
//! that leaves the camera bubble's mirror button disabled).

use gpui::{
    App, Bounds, ClickEvent, ElementId, FontWeight, Hsla, InteractiveElement, IntoElement,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px, svg,
};

use super::{keyboard_nav, menu::OpenHandler};
use crate::theme::Theme;

/// How far the label sits from the trigger's leading edge. A pop-up menu
/// opened over the trigger lines its rows' text up with it.
pub(crate) const SETTINGS_LABEL_INSET: f32 = if cfg!(target_os = "macos") { 13. } else { 10. };

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    label: SharedString,
    padding_left: Pixels,
    padding_right: Pixels,
    height: Pixels,
    min_width: Pixels,
    radius: Pixels,
    text_size: Pixels,
    /// The two triggers disagree: `SelectSettingItem`'s button names no
    /// `font-*` class and so inherits `body`'s Medium, while the editor's
    /// `KSelect.Value` says `font-normal` explicitly (`ConfigSidebar.tsx:740`
    /// and friends) and drops back to Regular.
    weight: FontWeight,
    bg: Hsla,
    hover_bg: Hsla,
    active_bg: Hsla,
    border: Option<Hsla>,
    text: Hsla,
    chevron: Hsla,
    chevron_icon: &'static str,
    chevron_size: Pixels,
    gap: Pixels,
    stretch: bool,
    disabled: bool,
    on_click: Option<crate::ui::button::ClickHandler>,
    on_open: Option<OpenHandler>,
}

impl Select {
    /// A settings row's pop-up. On macOS it is `NSPopUpButton` at the large
    /// control size (`scripts/glass-reference/popups.swift`): a 28pt capsule
    /// with a soft fill, the value, and an up-down chevron. Elsewhere it is the
    /// combo box those platforms draw: a bordered rounded rectangle with a down
    /// chevron.
    pub fn settings(
        theme: &Theme,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        let dark = theme.is_dark();
        let ink = |light: f32, dark_alpha: f32| {
            if dark {
                gpui::hsla(0., 0., 1., dark_alpha)
            } else {
                gpui::hsla(0., 0., 0., light)
            }
        };
        let mac = cfg!(target_os = "macos");
        let mut chevron = theme.settings_text();
        chevron.a *= if mac { 0.85 } else { 0.7 };
        Self {
            id: id.into(),
            label: label.into(),
            padding_left: px(SETTINGS_LABEL_INSET),
            padding_right: px(if mac { 10. } else { 9. }),
            height: px(if mac { 28. } else { 32. }),
            min_width: px(if mac { 96. } else { 112. }),
            radius: px(if mac { 14. } else { 6. }),
            text_size: px(13.),
            weight: FontWeight::NORMAL,
            bg: if mac {
                ink(0.075, 0.1)
            } else {
                ink(0.03, 0.06)
            },
            hover_bg: if mac { ink(0.11, 0.14) } else { ink(0.06, 0.1) },
            active_bg: if mac { ink(0.16, 0.2) } else { ink(0.09, 0.14) },
            border: (!mac).then(|| ink(0.16, 0.16)),
            text: theme.settings_text(),
            chevron,
            chevron_icon: if mac {
                "icons/chevrons-up-down.svg"
            } else {
                "icons/chevron-down.svg"
            },
            chevron_size: px(if mac { 13. } else { 14. }),
            gap: px(8.),
            stretch: false,
            disabled: false,
            on_click: None,
            on_open: None,
        }
    }

    /// The editor's `KSelect.Trigger`: a borderless `ed-ctl` pill.
    pub fn plain(theme: &Theme, id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            padding_left: px(10.),
            padding_right: px(10.),
            height: px(30.),
            min_width: px(0.),
            radius: px(7.),
            text_size: px(13.),
            // `KSelect.Value` is `text-sm ... font-normal`, which opts out of
            // `body`'s Medium (`ConfigSidebar.tsx:740`, `:3121`, `:3173`,
            // `:3369`, `:5283`, `:5380`).
            weight: FontWeight::NORMAL,
            bg: Hsla::from(theme.editor.ctl),
            hover_bg: Hsla::from(theme.editor.ctl_hover),
            active_bg: Hsla::from(theme.editor.ctl_active),
            border: None,
            text: Hsla::from(theme.editor.text_1),
            chevron: Hsla::from(theme.editor.text_3),
            chevron_icon: "icons/chevron-down.svg",
            chevron_size: px(12.),
            gap: px(8.),
            ..Self::settings(theme, id, label)
        }
    }

    /// The label takes the remaining width and the chevron is pushed to the
    /// end -- `EditorButton`'s `rightIconEnd`.
    pub fn stretch_label(mut self) -> Self {
        self.stretch = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    pub fn on_open(
        mut self,
        handler: impl Fn(&Bounds<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for Select {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Select {
            id,
            label,
            padding_left,
            padding_right,
            height,
            min_width,
            radius,
            text_size,
            weight,
            bg,
            hover_bg,
            active_bg,
            border,
            text,
            chevron,
            chevron_icon,
            chevron_size,
            gap,
            stretch,
            disabled,
            on_click,
            on_open,
        } = self;

        let interactive = !disabled && (on_click.is_some() || on_open.is_some());
        div()
            .id(id)
            .role(gpui::Role::ComboBox)
            .aria_label(label.clone())
            .when(
                interactive && keyboard_nav::active(window, cx),
                keyboard_nav::stop,
            )
            .flex()
            .flex_row()
            .items_center()
            .gap(gap)
            .pl(padding_left)
            .pr(padding_right)
            .h(height)
            .min_w(min_width)
            .rounded(radius)
            .when_some(border, |this, border| this.border_1().border_color(border))
            .bg(bg)
            .text_size(text_size)
            .font_weight(weight)
            .text_color(text)
            .when(disabled, |this| this.opacity(0.45))
            .when(interactive, |this| {
                this.cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .active(move |style| style.bg(active_bg))
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(stretch, |this| this.flex_1())
                    .child(label),
            )
            .when(!stretch, |this| this.child(div().flex_1()))
            .child(
                svg()
                    .path(chevron_icon)
                    .size(chevron_size)
                    .flex_shrink_0()
                    .text_color(chevron),
            )
            .when_some(on_click.filter(|_| !disabled), |this, handler| {
                this.on_click(move |event, window, cx| handler(event, window, cx))
            })
            .when_some(on_open.filter(|_| !disabled), crate::ui::Menu::trigger)
    }
}
