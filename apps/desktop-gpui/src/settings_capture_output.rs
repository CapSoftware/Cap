use gpui::{
    AnyElement, Context, Hsla, InteractiveElement as _, IntoElement, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Point, StatefulInteractiveElement as _,
    Styled as _, div, px,
};
use serde_json::Value;

use crate::{
    capture_wallpaper::{self, Kind, Source},
    desktop_icons,
    i18n::tr,
    settings_window::SettingsWindow,
    store, ui,
    window_shot::{self, Background},
};

pub struct CaptureOutputState {
    window: window_shot::Settings,
    wallpaper: capture_wallpaper::Settings,
    hide_while_capturing: bool,
    padding_track: ui::SliderTrack,
    padding_draft: Option<u32>,
}

impl Default for CaptureOutputState {
    fn default() -> Self {
        Self {
            window: window_shot::Settings::default(),
            wallpaper: capture_wallpaper::Settings::default(),
            hide_while_capturing: false,
            padding_track: Default::default(),
            padding_draft: None,
        }
    }
}

impl CaptureOutputState {
    pub fn load() -> Self {
        Self {
            window: window_shot::Settings::load(),
            wallpaper: capture_wallpaper::Settings::load(),
            hide_while_capturing: desktop_icons::hide_while_capturing(),
            padding_track: Default::default(),
            padding_draft: None,
        }
    }
}

fn swatch_rgb(color: [u8; 3]) -> u32 {
    (u32::from(color[0]) << 16) | (u32::from(color[1]) << 8) | u32::from(color[2])
}

impl SettingsWindow {
    pub(crate) fn render_capture_output(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut sections = vec![
            self.render_window_shots(cx).into_any_element(),
            self.render_capture_wallpaper(cx).into_any_element(),
        ];
        if desktop_icons::SUPPORTED {
            sections.push(self.render_desktop_icons(cx).into_any_element());
        }
        sections
    }

    fn render_window_shots(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let shots = self.capture_output.window;
        let reset = self
            .button(
                "window-shots-reset",
                (ui::ButtonVariant::Gray, None),
                tr::capture_output::reset(),
                shots == window_shot::Settings::default(),
                cx,
                |this, _, cx| {
                    for (key, value) in window_shot::Settings::default_entries() {
                        this.write(key, value, cx);
                    }
                    this.capture_output.window = window_shot::Settings::default();
                    cx.notify();
                },
            )
            .into_any_element();

        let background = ui::SegmentedControl::settings(
            &self.theme,
            "window-shot-background",
            vec![
                ui::SegmentOption::new(
                    tr::capture_output::with_wallpaper(),
                    shots.background == Background::Wallpaper,
                ),
                ui::SegmentOption::new(
                    tr::capture_output::transparent(),
                    shots.background == Background::Transparent,
                ),
            ],
        )
        .on_select(cx.listener(|this, index: &usize, _, cx| {
            let background = if *index == 0 {
                Background::Wallpaper
            } else {
                Background::Transparent
            };
            this.capture_output.window.background = background;
            this.write(
                window_shot::BACKGROUND_KEY,
                Value::from(background.as_json()),
                cx,
            );
        }));

        let shadow = self.toggle(
            "window-shot-shadow",
            tr::capture_output::shadow(),
            shots.shadow,
            cx,
            |this, cx| {
                let shadow = !this.capture_output.window.shadow;
                this.capture_output.window.shadow = shadow;
                this.write(window_shot::SHADOW_KEY, Value::from(shadow), cx);
            },
        );

        // Linux has no way to read held keys outside an event, so the
        // Shift and Alt shortcuts are not offered there.
        let description = if cfg!(target_os = "macos") {
            Some(tr::capture_output::window_description_mac())
        } else if cfg!(target_os = "windows") {
            Some(tr::capture_output::window_description())
        } else {
            None
        };
        self.section(
            tr::capture_output::window_title(),
            None,
            None,
            vec![
                self.rows(vec![
                    self.setting_row(
                        tr::capture_output::background(),
                        description,
                        background.into_any_element(),
                    ),
                    self.setting_row(
                        tr::capture_output::padding(),
                        None,
                        self.render_padding_slider(cx),
                    ),
                    self.setting_row(
                        tr::capture_output::shadow(),
                        None,
                        shadow.into_any_element(),
                    ),
                ])
                .into_any_element(),
                div().flex().justify_end().child(reset).into_any_element(),
            ],
        )
    }

    fn render_padding_slider(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let state = &self.capture_output;
        let padding = state.padding_draft.unwrap_or(state.window.padding);
        let fraction = padding as f32 / window_shot::PADDING_MAX as f32;
        let slider = ui::Slider::new("window-shot-padding", fraction, state.padding_track.clone())
            .flex()
            .track(px(5.), theme.settings_fill())
            .fill(Hsla::from(theme.blue_9))
            .thumb(
                px(16.),
                if theme.is_dark() {
                    Hsla::from(theme.gray_12)
                } else {
                    Hsla::from(theme.gray_1)
                },
                Some(theme.settings_border()),
            )
            .thumb_top(px(-6.))
            .on_drag_start(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.set_padding_from(event.position, cx);
            }));
        let stops = window_shot::PADDING_MAX / window_shot::PADDING_STEP + 1;
        let ticks = div().flex().justify_between().px(px(6.)).children(
            (0..stops).map(|_| div().size(px(3.)).rounded_full().bg(theme.settings_muted())),
        );
        div()
            .id("window-shot-padding-row")
            .w(px(170.))
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(div().flex().items_center().child(slider))
            .child(ticks)
            .into_any_element()
    }

    fn set_padding_from(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(value) = ui::slider_value_at(
            &self.capture_output.padding_track,
            position,
            0.,
            window_shot::PADDING_MAX as f32,
            window_shot::PADDING_STEP as f32,
        ) else {
            return;
        };
        let padding = window_shot::clamp_padding(value.round() as u32);
        if self.capture_output.padding_draft != Some(padding) {
            self.capture_output.padding_draft = Some(padding);
            cx.notify();
        }
    }

    pub(crate) fn render_capture_output_drag_layer(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.capture_output.padding_draft?;
        Some(
            ui::Slider::drag_layer(
                "window-shot-padding-drag",
                cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    this.set_padding_from(event.position, cx);
                }),
                cx.listener(|this, _, _, cx| {
                    if let Some(padding) = this.capture_output.padding_draft.take() {
                        this.capture_output.window.padding = padding;
                        this.write(window_shot::PADDING_KEY, Value::from(padding), cx);
                    }
                }),
            )
            .into_any_element(),
        )
    }

    fn render_capture_wallpaper(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let wallpaper = &self.capture_output.wallpaper;
        let kind = wallpaper.source.kind();
        let picker = ui::SegmentedControl::settings(
            &self.theme,
            "capture-wallpaper-kind",
            Kind::ALL
                .iter()
                .map(|option| {
                    let label = match option {
                        Kind::Desktop => tr::capture_output::desktop(),
                        Kind::Image => tr::capture_output::image(),
                        Kind::Color => tr::capture_output::color(),
                    };
                    ui::SegmentOption::new(label, *option == kind)
                })
                .collect(),
        )
        .on_select(cx.listener(|this, index: &usize, _, cx| {
            let Some(kind) = Kind::ALL.get(*index).copied() else {
                return;
            };
            let section = store::store_section(store::GENERAL_SETTINGS);
            this.capture_output.wallpaper.source = match kind {
                Kind::Desktop => Source::Desktop,
                Kind::Image => Source::Image(capture_wallpaper::Settings::stored_image(&section)),
                Kind::Color => Source::Color(capture_wallpaper::Settings::stored_color(&section)),
            };
            this.write(capture_wallpaper::KIND_KEY, Value::from(kind.as_json()), cx);
            cx.defer(desktop_icons::wallpaper_changed);
        }));

        let mut rows = vec![self.setting_row(
            tr::capture_output::wallpaper(),
            None,
            picker.into_any_element(),
        )];
        match &wallpaper.source {
            Source::Image(path) => rows.push(self.render_wallpaper_image_row(path.as_deref(), cx)),
            Source::Color(color) => rows.push(self.render_wallpaper_color_row(*color, cx)),
            Source::Desktop => {}
        }
        if cfg!(target_os = "macos") {
            rows.push(
                self.setting_row(
                    tr::capture_output::follow_spaces(),
                    None,
                    self.toggle(
                        "capture-wallpaper-follows-spaces",
                        tr::capture_output::follow_spaces(),
                        wallpaper.follows_spaces,
                        cx,
                        |this, cx| {
                            let follows = !this.capture_output.wallpaper.follows_spaces;
                            this.capture_output.wallpaper.follows_spaces = follows;
                            this.write(
                                capture_wallpaper::FOLLOWS_SPACES_KEY,
                                Value::from(follows),
                                cx,
                            );
                        },
                    )
                    .into_any_element(),
                ),
            );
        }

        self.section(
            tr::capture_output::wallpaper_title(),
            Some(tr::capture_output::wallpaper_description()),
            None,
            vec![self.rows(rows).into_any_element()],
        )
    }

    fn render_wallpaper_image_row(
        &self,
        path: Option<&std::path::Path>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let name = path
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        let choose = self.button(
            "capture-wallpaper-choose",
            (ui::ButtonVariant::Gray, None),
            tr::capture_output::choose_image(),
            false,
            cx,
            |_, window, cx| {
                cx.spawn_in(window, async move |this, cx| {
                    let extensions: &[&str] = if cfg!(target_os = "macos") {
                        &["png", "jpg", "jpeg", "webp", "heic", "heif"]
                    } else {
                        &["png", "jpg", "jpeg", "webp"]
                    };
                    let Some(path) = crate::import::pick_import_file(
                        &[(tr::import::filter::image(), extensions)],
                        cx,
                    )
                    .await
                    else {
                        return;
                    };
                    this.update(cx, |this, cx| {
                        let text = path.to_string_lossy().into_owned();
                        this.capture_output.wallpaper.source = Source::Image(Some(path));
                        this.write(capture_wallpaper::IMAGE_KEY, Value::from(text), cx);
                        this.write(
                            capture_wallpaper::KIND_KEY,
                            Value::from(Kind::Image.as_json()),
                            cx,
                        );
                        cx.defer(desktop_icons::wallpaper_changed);
                    })
                    .ok();
                })
                .detach();
            },
        );
        let control = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(name.map(|name| {
                div()
                    .max_w(px(180.))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.settings_muted())
                    .child(name)
            }))
            .child(choose)
            .into_any_element();
        self.setting_row(
            tr::capture_output::image(),
            path.is_none().then(tr::capture_output::no_image),
            control,
        )
    }

    fn render_wallpaper_color_row(&self, current: [u8; 3], cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let swatches = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .children(
                capture_wallpaper::SWATCHES
                    .iter()
                    .enumerate()
                    .map(|(index, color)| {
                        let color = *color;
                        let selected = color == current;
                        div()
                            .id(("capture-wallpaper-swatch", index))
                            .size(px(20.))
                            .rounded_full()
                            .bg(gpui::rgb(swatch_rgb(color)))
                            .border_2()
                            .border_color(if selected {
                                Hsla::from(theme.blue_9)
                            } else {
                                theme.settings_border()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.capture_output.wallpaper.source = Source::Color(color);
                                this.write(
                                    capture_wallpaper::COLOR_KEY,
                                    Value::from(capture_wallpaper::to_hex(color)),
                                    cx,
                                );
                                cx.defer(desktop_icons::wallpaper_changed);
                            }))
                    }),
            )
            .into_any_element();
        self.setting_row(tr::capture_output::color(), None, swatches)
    }

    fn render_desktop_icons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = desktop_icons::hidden_by_user(cx);
        let while_capturing = self.toggle(
            "hide-desktop-icons-while-capturing",
            tr::capture_output::hide_while_capturing(),
            self.capture_output.hide_while_capturing,
            cx,
            |this, cx| {
                let hide = !this.capture_output.hide_while_capturing;
                this.capture_output.hide_while_capturing = hide;
                this.write(desktop_icons::WHILE_CAPTURING_KEY, Value::from(hide), cx);
            },
        );
        let now = self.toggle(
            "hide-desktop-icons-now",
            tr::capture_output::hide_now(),
            hidden,
            cx,
            move |_, cx| {
                cx.defer(move |cx: &mut gpui::App| desktop_icons::set_hidden(!hidden, cx));
                cx.notify();
            },
        );
        self.section(
            tr::capture_output::icons_title(),
            None,
            None,
            vec![
                self.rows(vec![
                    self.setting_row(
                        tr::capture_output::hide_while_capturing(),
                        Some(tr::capture_output::hide_while_capturing_description()),
                        while_capturing.into_any_element(),
                    ),
                    self.setting_row(
                        tr::capture_output::hide_now(),
                        cfg!(target_os = "macos")
                            .then(tr::capture_output::hide_now_description_mac),
                        now.into_any_element(),
                    ),
                ])
                .into_any_element(),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swatches_pack_to_rgb() {
        assert_eq!(swatch_rgb([0x12, 0x34, 0x56]), 0x12_34_56);
        assert_eq!(swatch_rgb([0xFF, 0, 0]), 0xFF_00_00);
    }
}
