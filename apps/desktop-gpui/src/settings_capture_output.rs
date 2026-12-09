use gpui::{
    AnyElement, Context, HighlightStyle, Hsla, InteractiveElement as _, InteractiveText,
    IntoElement, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point, ScrollAnchor,
    ScrollHandle, StatefulInteractiveElement as _, Styled as _, StyledText, Window, div, px,
};
use serde_json::Value;

use crate::{
    capture_wallpaper::{self, Kind, Source},
    desktop_icons,
    i18n::tr,
    notch_crop,
    settings_window::{Page, SettingsWindow},
    store, ui,
    window_shot::{self, Background},
};

pub struct CaptureOutputState {
    window: window_shot::Settings,
    wallpaper: capture_wallpaper::Settings,
    hide_while_capturing: bool,
    crop_notch: bool,
    padding_track: ui::SliderTrack,
    padding_draft: Option<u32>,
    wallpaper_anchor: Option<ScrollAnchor>,
    scroll_to_wallpaper: bool,
}

impl Default for CaptureOutputState {
    fn default() -> Self {
        Self {
            window: window_shot::Settings::default(),
            wallpaper: capture_wallpaper::Settings::default(),
            hide_while_capturing: false,
            crop_notch: false,
            padding_track: Default::default(),
            padding_draft: None,
            wallpaper_anchor: None,
            scroll_to_wallpaper: false,
        }
    }
}

impl CaptureOutputState {
    pub fn load(page_scroll: &ScrollHandle) -> Self {
        Self {
            window: window_shot::Settings::load(),
            wallpaper: capture_wallpaper::Settings::load(),
            hide_while_capturing: desktop_icons::hide_while_capturing(),
            crop_notch: notch_crop::enabled(),
            wallpaper_anchor: Some(ScrollAnchor::for_handle(page_scroll.clone())),
            ..Self::default()
        }
    }

    /// The page's scroll handle was replaced on a page change.
    pub fn anchor_to(&mut self, page_scroll: &ScrollHandle) {
        self.wallpaper_anchor = Some(ScrollAnchor::for_handle(page_scroll.clone()));
    }

    /// A wallpaper link was followed and the page is ready to scroll to the
    /// Wallpaper section.
    pub fn take_wallpaper_scroll(&mut self) -> Option<ScrollAnchor> {
        if std::mem::take(&mut self.scroll_to_wallpaper) {
            self.wallpaper_anchor.clone()
        } else {
            None
        }
    }

    pub(crate) fn clear_wallpaper_scroll(&mut self) {
        self.scroll_to_wallpaper = false;
    }

    #[cfg(test)]
    pub(crate) fn request_wallpaper_scroll(&mut self) {
        self.scroll_to_wallpaper = true;
    }

    #[cfg(test)]
    pub(crate) fn wallpaper_scroll_requested(&self) -> bool {
        self.scroll_to_wallpaper
    }
}

/// The byte range of `link` inside `text`, which every locale keeps whole.
pub fn link_range(text: &str, link: &str) -> Option<std::ops::Range<usize>> {
    text.find(link).map(|start| start..start + link.len())
}

fn swatch_rgb(color: [u8; 3]) -> u32 {
    (u32::from(color[0]) << 16) | (u32::from(color[1]) << 8) | u32::from(color[2])
}

impl SettingsWindow {
    pub(crate) fn render_capture_output(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            self.render_window_shots(cx).into_any_element(),
            div()
                .id("capture-wallpaper-section")
                .debug_selector(|| "capture-wallpaper-section".into())
                .anchor_scroll(self.capture_output.wallpaper_anchor.clone())
                .child(self.render_capture_wallpaper(cx))
                .into_any_element(),
        ]
    }

    /// Opens the Wallpaper section, from this page or from General.
    pub(crate) fn open_wallpaper_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page != Page::General {
            self.set_page(Page::General, window, cx);
        }
        self.capture_output.scroll_to_wallpaper = true;
        cx.notify();
    }

    /// A setting row whose help text links the word "wallpaper" to the
    /// Wallpaper section.
    fn wallpaper_link_row(
        &self,
        id: &'static str,
        label: &'static str,
        text: &'static str,
        control: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme;
        let Some(range) = link_range(text, tr::capture_output::wallpaper_link()) else {
            return self.setting_row(label, Some(text), control);
        };
        let style = HighlightStyle {
            color: Some(Hsla::from(theme.blue_9)),
            ..Default::default()
        };
        let styled = StyledText::new(text).with_highlights(vec![(range.clone(), style)]);
        let this = cx.entity().downgrade();
        let help = InteractiveText::new(id, styled).on_click(vec![range], move |_, window, cx| {
            this.update(cx, |this, cx| this.open_wallpaper_settings(window, cx))
                .ok();
        });
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .min_h(px(46.))
            .p(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(div().text_size(px(13.)).child(label))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme.settings_muted())
                            .child(help),
                    ),
            )
            .child(div().flex().items_center().flex_shrink_0().child(control))
            .into_any_element()
    }

    /// General › Capture: hide desktop icons while capturing.
    fn desktop_icons_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !desktop_icons::supported() {
            return None;
        }
        let toggle = self.toggle(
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
        if cfg!(target_os = "linux") {
            // Linux turns the desktop's own icons off, so no wallpaper is used.
            return Some(self.setting_row(
                tr::capture_output::hide_while_capturing(),
                None,
                toggle.into_any_element(),
            ));
        }
        Some(self.wallpaper_link_row(
            "hide-desktop-icons-help",
            tr::capture_output::hide_while_capturing(),
            tr::capture_output::hide_while_capturing_description(),
            toggle.into_any_element(),
            cx,
        ))
    }

    fn notch_crop_row(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !notch_crop::SUPPORTED {
            return None;
        }
        let toggle = self.toggle(
            "crop-notch-band",
            tr::screenshot_output::notch_crop::label(),
            self.capture_output.crop_notch,
            cx,
            |this, cx| {
                let crop = !this.capture_output.crop_notch;
                this.capture_output.crop_notch = crop;
                this.write(notch_crop::KEY, Value::from(crop), cx);
            },
        );
        Some(self.setting_row(
            tr::screenshot_output::notch_crop::label(),
            Some(tr::screenshot_output::notch_crop::description()),
            toggle.into_any_element(),
        ))
    }

    fn wallpaper_kind_label(kind: Kind) -> &'static str {
        match kind {
            Kind::Desktop => tr::capture_output::desktop(),
            Kind::Image => tr::capture_output::image(),
            Kind::Color => tr::capture_output::color(),
        }
    }

    pub(crate) fn capture_wallpaper_menu_items(&self) -> Vec<ui::MenuItem> {
        let current = self.capture_output.wallpaper.source.kind();
        Kind::ALL
            .iter()
            .map(|kind| ui::MenuItem::new(Self::wallpaper_kind_label(*kind), *kind == current))
            .collect()
    }

    pub(crate) fn choose_capture_wallpaper(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(kind) = Kind::ALL.get(index).copied() else {
            return;
        };
        let section = store::store_section(store::GENERAL_SETTINGS);
        self.capture_output.wallpaper.source = match kind {
            Kind::Desktop => Source::Desktop,
            Kind::Image => Source::Image(capture_wallpaper::Settings::stored_image(&section)),
            Kind::Color => Source::Color(capture_wallpaper::Settings::stored_color(&section)),
        };
        self.write(capture_wallpaper::KIND_KEY, Value::from(kind.as_json()), cx);
        cx.defer(desktop_icons::wallpaper_changed);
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
        let background_row = self.setting_row(
            tr::capture_output::background(),
            description,
            background.into_any_element(),
        );
        let desktop_rows: Vec<AnyElement> = self
            .desktop_icons_row(cx)
            .into_iter()
            .chain(self.notch_crop_row(cx))
            .collect();
        self.section(
            tr::capture_output::window_title(),
            None,
            None,
            vec![
                self.rows(vec![
                    background_row,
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
            ]
            .into_iter()
            .chain((!desktop_rows.is_empty()).then(|| self.rows(desktop_rows).into_any_element()))
            .collect(),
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
        let picker = self.select(
            "capture-wallpaper-kind",
            Self::wallpaper_kind_label(kind),
            crate::settings_window::MenuKind::CaptureWallpaper,
            cx,
        );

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_range_finds_the_link_word_only_when_present() {
        assert_eq!(
            link_range("Uses the wallpaper below to cover them.", "wallpaper"),
            Some(9..18)
        );
        assert_eq!(
            link_range("Hold ⇧ for a transparent background.", "wallpaper"),
            None
        );
    }

    #[test]
    fn the_hide_icons_help_links_its_wallpaper_word_in_every_language() {
        const CHILD: &str = "CAP_GPUI_TEST_WALLPAPER_LINK";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "settings_capture_output::tests::the_hide_icons_help_links_its_wallpaper_word_in_every_language",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove(crate::i18n::LOCALE_ENV)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        for locale in crate::i18n::Locale::ALL {
            if locale.code() == "pseudo" {
                continue;
            }
            crate::i18n::init(Some(locale.code()));
            let text = tr::capture_output::hide_while_capturing_description();
            assert!(
                link_range(text, tr::capture_output::wallpaper_link()).is_some(),
                "{}: {text}",
                locale.code()
            );
        }
        crate::i18n::init(Some(crate::i18n::Locale::En.code()));
    }

    #[test]
    fn swatches_pack_to_rgb() {
        assert_eq!(swatch_rgb([0x12, 0x34, 0x56]), 0x12_34_56);
        assert_eq!(swatch_rgb([0xFF, 0, 0]), 0xFF_00_00);
    }
}
