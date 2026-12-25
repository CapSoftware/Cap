use gpui::{
    Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder, px, rgb, rgba, svg,
};

use crate::{i18n::tr, theme::Theme};

pub fn needs_client_caption_controls(window: &gpui::Window) -> bool {
    #[cfg(target_os = "windows")]
    {
        let _ = window;
        true
    }
    #[cfg(target_os = "linux")]
    {
        matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = window;
        false
    }
}

#[cfg(target_os = "linux")]
thread_local! {
    // Wait for pointer motion before starting a Wayland window move so the
    // compositor grab does not swallow the second click of a double-click.
    static TITLEBAR_MOVE_ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn attach_client_titlebar_drag(el: Div, allow_zoom: bool) -> Div {
    #[cfg(target_os = "linux")]
    {
        el.on_mouse_down(gpui::MouseButton::Left, move |event, window, _| {
            if !allow_zoom {
                window.start_window_move();
                return;
            }
            TITLEBAR_MOVE_ARMED.set(event.click_count == 1);
            if event.click_count == 2 {
                window.zoom_window();
            }
        })
        .on_mouse_move(|event, window, _| {
            if event.pressed_button == Some(gpui::MouseButton::Left)
                && TITLEBAR_MOVE_ARMED.replace(false)
            {
                window.start_window_move();
            }
        })
        .on_mouse_up(gpui::MouseButton::Left, |_, _, _| {
            TITLEBAR_MOVE_ARMED.set(false);
        })
        .on_mouse_up_out(gpui::MouseButton::Left, |_, _, _| {
            TITLEBAR_MOVE_ARMED.set(false);
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = allow_zoom;
        el
    }
}

pub fn windows_caption_controls(
    theme: Theme,
    active: bool,
    maximized: bool,
    minimizable: bool,
    resizable: bool,
) -> Div {
    windows_caption_controls_with_focus(theme, active, maximized, minimizable, resizable, None)
}

pub(crate) fn windows_caption_controls_with_focus(
    theme: Theme,
    active: bool,
    maximized: bool,
    minimizable: bool,
    resizable: bool,
    minimize_focus: Option<&gpui::FocusHandle>,
) -> Div {
    let dark = theme.is_dark();
    let hover = rgba(if dark { 0xffffff0d } else { 0x0000000d });
    let pressed = rgba(if dark { 0xe9e9e908 } else { 0x00000008 });
    let button =
        |id: &'static str, label: &'static str, icon: &'static str, height: f32, enabled: bool| {
            let foreground = Theme::with_alpha(
                rgb(if dark { 0xffffff } else { 0x12161f }),
                if active && enabled { 0.8 } else { 0.4 },
            );

            div()
                .id(id)
                .debug_selector(|| id.to_string())
                .group(id)
                .when(enabled, |button| button.tab_index(0))
                .role(gpui::Role::Button)
                .aria_label(label)
                .w(px(46.))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_default()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .when(enabled, |button| {
                    button
                        .hover(move |style| {
                            style.bg(if id == "caption-close" {
                                rgb(0xc42b1c)
                            } else {
                                hover
                            })
                        })
                        .active(move |style| {
                            style.bg(if id == "caption-close" {
                                rgba(0xc42b1ce6)
                            } else {
                                pressed
                            })
                        })
                })
                .child(
                    svg()
                        .path(icon)
                        .id("caption-glyph")
                        .w(px(10.))
                        .h(px(height))
                        .text_color(foreground)
                        .when(id == "caption-close", |icon| {
                            icon.group_hover("caption-close", |style| {
                                style.text_color(gpui::white())
                            })
                            .group_active("caption-close", |style| style.text_color(gpui::white()))
                        }),
                )
        };

    div()
        .flex()
        .h_full()
        .flex_shrink_0()
        .occlude()
        .child(
            button(
                "caption-minimize",
                tr::ui::caption::minimize(),
                "icons/caption-minimize-windows.svg",
                1.,
                minimizable,
            )
            .when_some(minimize_focus, |button, focus| button.track_focus(focus))
            .when(minimizable, |button| {
                button.on_click(|_, window, _| window.minimize_window())
            }),
        )
        .when(resizable, |row| {
            row.child(
                button(
                    "caption-maximize",
                    if maximized {
                        tr::ui::caption::restore()
                    } else {
                        tr::ui::caption::maximize()
                    },
                    if maximized {
                        "icons/caption-restore-windows.svg"
                    } else {
                        "icons/caption-maximize-windows.svg"
                    },
                    if maximized { 11. } else { 10. },
                    true,
                )
                .on_click(|_, window, _| {
                    #[cfg(target_os = "windows")]
                    if let Some(native) = crate::platform::native_window(window) {
                        crate::platform::zoom_native(&native);
                    }
                    #[cfg(not(target_os = "windows"))]
                    window.zoom_window();
                }),
            )
        })
        .child(
            button(
                "caption-close",
                tr::ui::caption::close(),
                "icons/caption-close-windows.svg",
                10.,
                true,
            )
            .on_click(|_, window, cx| {
                crate::menus::close_window_by_handle(window.window_handle(), cx);
            }),
        )
}
