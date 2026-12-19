
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use super::zoom::ZoomTarget;
use super::{CanvasAnchor, CanvasMenu};
use crate::i18n::tr;
use crate::screenshot_editor::{ExportStatus, ScreenshotEditorWindow};
use crate::theme::Theme;
use crate::ui;

pub(crate) const BOTTOM_BAR_HEIGHT: f32 = 52.;

pub const ZOOM_PRESETS: [f32; 4] = [0.5, 1., 2., 4.];
fn shortcut(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}

pub fn zoom_menu_items() -> Vec<ui::MenuItem> {
    let mut items = vec![
        ui::MenuItem::new(
            format!(
                "{}    {}",
                tr::screenshot_editor::zoom_in(),
                shortcut("⌘+", "Ctrl++")
            ),
            false,
        ),
        ui::MenuItem::new(
            format!(
                "{}    {}",
                tr::screenshot_editor::zoom_out(),
                shortcut("⌘−", "Ctrl+−")
            ),
            false,
        ),
        ui::MenuItem::new(
            format!(
                "{}    {}",
                tr::screenshot_canvas::zoom::fit(),
                shortcut("⌘1", "Ctrl+1")
            ),
            false,
        ),
    ];
    for preset in ZOOM_PRESETS {
        let label = if preset == 1. {
            format!("100%    {}", shortcut("⌘0", "Ctrl+0"))
        } else {
            format!("{}%", (preset * 100.).round() as i32)
        };
        items.push(ui::MenuItem::new(label, false));
    }
    items
}

/// A bottom-bar button whose tooltip shows above the bar. A pointer-anchored
/// tooltip near the window's bottom edge is pushed up onto the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarTip {
    Copy,
    Save,
    Upload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoreAction {
    Share,
    Pin,
    SaveHdrOriginal,
}

fn hdr_original(bundle: &std::path::Path) -> Option<std::path::PathBuf> {
    let png = bundle.join("original.png");
    if !png.is_file() {
        return None;
    }
    crate::screenshot::hdr_original_path(&png)
}

fn more_actions(bundle: &std::path::Path, can_pin: bool) -> Vec<MoreAction> {
    let mut actions = Vec::new();
    if cfg!(target_os = "macos") {
        actions.push(MoreAction::Share);
    }
    if can_pin {
        actions.push(MoreAction::Pin);
    }
    if hdr_original(bundle).is_some() {
        actions.push(MoreAction::SaveHdrOriginal);
    }
    actions
}

pub(crate) fn more_menu_items(actions: &[MoreAction]) -> Vec<ui::MenuItem> {
    actions
        .iter()
        .map(|action| {
            let label = match action {
                MoreAction::Share => tr::screenshot_canvas::bottom::share(),
                MoreAction::Pin => tr::screenshot_canvas::bottom::pin(),
                MoreAction::SaveHdrOriginal => tr::settings::screenshots::save_hdr_original(),
            };
            ui::MenuItem::new(label, false)
        })
        .collect()
}

pub fn actual_percent(zoom: f32, fit_scale: f32, scale_factor: f32) -> i32 {
    (zoom * fit_scale * scale_factor * 100.).round() as i32
}

impl ScreenshotEditorWindow {
    /// `button` with its tooltip shown above the bar, right-aligned to it,
    /// after the usual hover delay.
    fn with_bar_tip(
        &self,
        tip: BarTip,
        label: gpui::SharedString,
        button: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self
            .canvas
            .bar_tip
            .as_ref()
            .filter(|(shown, _)| *shown == tip && !self.canvas_tooltips_hidden())
            .map(|(_, view)| view.clone());
        div()
            .id(match tip {
                BarTip::Copy => "screenshot-canvas-copy-tip",
                BarTip::Save => "screenshot-canvas-save-tip",
                BarTip::Upload => "screenshot-canvas-upload-tip",
            })
            .relative()
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.hover_bar_tip(tip, *hovered, label.clone(), window, cx);
            }))
            .child(button)
            .children(shown.map(|view| div().absolute().bottom_full().right_0().mb(px(8.)).child(view)))
            .into_any_element()
    }

    fn hover_bar_tip(
        &mut self,
        tip: BarTip,
        hovered: bool,
        label: gpui::SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self.canvas.bar_tip.as_ref().is_some_and(|(shown, _)| *shown == tip) {
                self.canvas.bar_tip = None;
                cx.notify();
            }
            self.canvas.bar_tip_task = None;
            return;
        }
        let theme = self.theme;
        self.canvas.bar_tip_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(ui::TOOLTIP_SHOW_DELAY).await;
            this.update(cx, |this, cx| {
                this.canvas.bar_tip = Some((tip, ui::Tooltip::new(&theme, label).view(cx)));
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn commit_more_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.canvas.more_actions.get(index) {
            Some(MoreAction::Share) => self.share_output(window, cx),
            Some(MoreAction::Pin) => self.pin_output(window, cx),
            Some(MoreAction::SaveHdrOriginal) => {
                if !self.project_unavailable()
                    && let Some(original) = hdr_original(&self.bundle)
                {
                    crate::screenshot::save_original(original, self.output_name(), window, cx);
                } else {
                    self.toast_error(tr::screenshot_editor::project_lost(), window, cx);
                }
            }
            None => {}
        }
    }

    pub(crate) fn commit_zoom_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match index {
            0 | 1 => {
                let current = match self.canvas.zoom_target() {
                    Some(ZoomTarget::Actual(actual)) => actual,
                    _ => self.displayed_zoom(window).unwrap_or(1.),
                };
                let next = super::zoom::step_actual(current, index == 0);
                self.zoom_to(ZoomTarget::Actual(next), None, window, cx);
            }
            2 => self.zoom_to(ZoomTarget::Fit, None, window, cx),
            other => {
                if let Some(preset) = ZOOM_PRESETS.get(other - 3) {
                    self.zoom_to(ZoomTarget::Actual(*preset), None, window, cx);
                }
            }
        }
    }

    pub(crate) fn render_bottom_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let percent = self
            .preview_geometry()
            .map(|geometry| actual_percent(self.zoom, geometry.fit_scale, window.scale_factor()))
            .unwrap_or(100);
        let zoom_cell = self.canvas.anchor(CanvasAnchor::Zoom);
        let zoom_button = super::anchored(
            zoom_cell,
            super::pill(&theme, ui::EditorButton::plain(&theme, "screenshot-canvas-zoom")
                .label(format!("{percent}%"))
                .right_icon("icons/chevron-down.svg")
                .right_icon_end(true)
                .icon_size(px(12.))
                .width(px(72.))
                .height(px(28.))
                .pressed(self.canvas.menu.as_ref().is_some_and(|(menu, _)| *menu == CanvasMenu::Zoom))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_canvas_menu(CanvasMenu::Zoom, CanvasAnchor::Zoom, window, cx);
                }))),
        );

        let (left_extra, middle, right) = match self.render_crop_bottom(cx) {
            Some((snap, revert)) => (Some(snap), None, revert.into_iter().collect::<Vec<_>>()),
            None => (
                None,
                cfg!(any(target_os = "macos", target_os = "linux"))
                    .then(|| self.render_drag_me(cx)),
                self.render_output_buttons(cx),
            ),
        };

        div()
            .id("screenshot-canvas-bottom-bar")
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(BOTTOM_BAR_HEIGHT))
            .px(px(12.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .child(
                div()
                    .id("screenshot-canvas-bottom-drag")
                    .absolute()
                    .inset_0()
                    .when(cfg!(target_os = "windows"), |this| {
                        this.window_control_area(gpui::WindowControlArea::Drag)
                    })
                    .on_mouse_down(MouseButton::Left, |_event: &MouseDownEvent, window, _cx| {
                        if !cfg!(target_os = "windows") {
                            window.start_window_move();
                        }
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(20.))
                    .occlude()
                    .child(zoom_button)
                    .when(self.canvas.crop.is_none(), |bar| {
                        bar.child(super::pill(
                            &theme,
                            ui::EditorButton::plain(&theme, "measure")
                                .label(tr::screenshot_editor::measure())
                                .height(px(28.))
                                .pressed(self.ruler.active)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.toggle_ruler(window, cx);
                                })),
                        ))
                    })
                    .children(left_extra),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(0.))
                    .right(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(middle.map(|middle| div().occlude().child(middle))),
            )
            .child(
                div()
                    .occlude()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .children(right),
            )
            .into_any_element()
    }

    fn render_drag_me(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let ready = self.drag_file_ready();
        let grip = || {
            gpui::svg()
                .path("icons/grip-vertical.svg")
                .size(px(12.))
                .text_color(theme.gray_9)
        };
        div()
            .id("screenshot-canvas-drag-me")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .px(px(12.))
            .h(px(33.))
            .w(px(117.))
            .rounded_full()
            .border_1()
            .border_color(gpui::Hsla::from(theme.editor.line_strong))
            .bg(gpui::Hsla::from(theme.editor.ctl))
            .when(ready, |pill| {
                pill.hover(|style| style.bg(gpui::Hsla::from(theme.editor.ctl_hover)))
            })
            .cursor(if ready {
                gpui::CursorStyle::OpenHand
            } else {
                gpui::CursorStyle::Arrow
            })
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                if *hovered {
                    this.prepare_drag_file(window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.start_drag_out(window, cx);
                }),
            )
            .child(grip())
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if ready { theme.gray_12 } else { theme.gray_11 })
                    .child(tr::screenshot_canvas::bottom::drag_me()),
            )
            .child(grip())
            .into_any_element()
    }

    fn render_output_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let busy = self.exporting || self.canvas.output.busy || self.canvas.reloading;
        let upload_tooltip: gpui::SharedString = match self.export_status {
            ExportStatus::Rendering => tr::screenshot_editor::share::rendering().into(),
            ExportStatus::Encoding => tr::screenshot_editor::share::preparing().into(),
            ExportStatus::Uploading => tr::screenshot_editor::share::uploading().into(),
            ExportStatus::Idle => format!(
                "{} ({})",
                tr::screenshot_canvas::bottom::upload(),
                shortcut("⌘U", "Ctrl+U")
            )
            .into(),
        };
        let hide_tips = self.canvas_tooltips_hidden();
        let button = |id: &'static str, icon: &'static str, tooltip: gpui::SharedString| {
            ui::EditorButton::plain(&theme, id)
                .left_icon(icon)
                .icon_size(px(16.))
                .width(px(38.))
                .height(px(28.))
                .disabled(busy)
                .when(!hide_tips, |button| button.tooltip(&theme, tooltip))
        };
        let mut buttons = Vec::new();
        if self
            .canvas
            .info
            .as_ref()
            .is_some_and(|info| !info.edit.layers.is_empty())
        {
            let cell = self.canvas.anchor(CanvasAnchor::MoveImage);
            buttons.push(super::anchored(
                cell,
                super::pill(&theme, button(
                    "screenshot-canvas-move-image",
                    "icons/move.svg",
                    tr::screenshot_canvas::add::move_image().into(),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_canvas_menu(CanvasMenu::MoveImage, CanvasAnchor::MoveImage, window, cx);
                }))),
            ));
        }
        buttons.push(self.with_bar_tip(
            BarTip::Copy,
            format!("{} ({})", tr::screenshot_canvas::bottom::copy(), shortcut("⇧⌘C", "Ctrl+Shift+C")).into(),
            super::pill(
                &theme,
                ui::EditorButton::plain(&theme, "screenshot-canvas-copy")
                    .left_icon("icons/copy.svg")
                    .icon_size(px(14.))
                    .label(tr::screenshot_canvas::bottom::copy())
                    .padding_x(px(10.))
                    .height(px(28.))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.copy_output(window, cx);
                    })),
            ),
            cx,
        ));
        let upload_label: gpui::SharedString = match self.export_status {
            ExportStatus::Idle => tr::screenshot_canvas::bottom::upload().into(),
            _ => upload_tooltip.clone(),
        };
        if crate::store::auth_snapshot().is_upgraded() {
            buttons.push(
                self.with_bar_tip(
                    BarTip::Upload,
                    upload_tooltip,
                    ui::Button::plain(
                        &theme,
                        "screenshot-canvas-upload",
                        ui::ButtonVariant::Blue,
                        ui::ButtonSize::Sm,
                    )
                    .label(upload_label)
                    .height(px(28.))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.upload_output(window, cx);
                    }))
                    .into_any_element(),
                    cx,
                ),
            );
        } else {
            let save_tooltip: gpui::SharedString = if cfg!(target_os = "macos") {
                format!(
                    "{} (\u{2325}\u{21e7}\u{2318}S)",
                    tr::screenshot_canvas::bottom::save()
                )
                .into()
            } else {
                tr::screenshot_canvas::bottom::save().into()
            };
            buttons.push(
                self.with_bar_tip(
                    BarTip::Save,
                    save_tooltip,
                    ui::Button::plain(
                        &theme,
                        "screenshot-canvas-save",
                        ui::ButtonVariant::Blue,
                        ui::ButtonSize::Sm,
                    )
                    .label(tr::screenshot_canvas::bottom::save())
                    .height(px(28.))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.save_as_quick(super::output::SaveFormat::Png, window, cx);
                    }))
                    .into_any_element(),
                    cx,
                ),
            );
            buttons.push(
                self.with_bar_tip(
                    BarTip::Upload,
                    tr::pro_link::tooltip().into(),
                    super::pill(
                        &theme,
                        div()
                            .id("screenshot-canvas-upload")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .h(px(28.))
                            .px(px(10.))
                            .rounded(px(8.))
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.gray_12)
                            .hover(|style| style.bg(theme.gray_4))
                            .child(upload_label)
                            .child(
                                div()
                                    .px(px(4.))
                                    .rounded(px(4.))
                                    .bg(theme.blue_4)
                                    .text_color(theme.blue_11)
                                    .text_size(px(10.))
                                    .child(tr::pro_link::badge()),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.upload_output(window, cx);
                            })),
                    ),
                    cx,
                ),
            );
        }
        if cfg!(target_os = "macos") || super::output::pin_hook(cx).is_some() {
            let cell = self.canvas.anchor(CanvasAnchor::More);
            buttons.push(super::anchored(
                cell,
                ui::EditorButton::plain(&theme, "screenshot-canvas-more")
                    .left_icon("icons/more-horizontal.svg")
                    .icon_size(px(16.))
                    .width(px(28.))
                    .height(px(28.))
                    .disabled(busy)
                    .pressed(self.canvas_menu_open(CanvasMenu::More))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.canvas.more_actions =
                            more_actions(&this.bundle, super::output::pin_hook(cx).is_some());
                        this.toggle_canvas_menu(CanvasMenu::More, CanvasAnchor::More, window, cx);
                    })),
            ));
        }
        buttons
    }

    pub(crate) fn render_canvas_header_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let cell = self.canvas.anchor(CanvasAnchor::AddScreenshot);
        let add_open = self.canvas_menu_open(CanvasMenu::AddScreenshot);
        let hide_tips = self.canvas_tooltips_hidden();
        vec![
            super::anchored(
                cell,
                ui::EditorButton::plain(&theme, "screenshot-canvas-add")
                    .left_icon("icons/circle-plus.svg")
                    .icon_size(px(16.))
                    .disabled(self.canvas.reloading)
                    .pressed(add_open)
                    .when(!hide_tips, |button| {
                        button.tooltip(&theme, tr::screenshot_canvas::header::add_screenshot())
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_canvas_menu(CanvasMenu::AddScreenshot, CanvasAnchor::AddScreenshot, window, cx);
                    })),
            ),
            ui::EditorButton::plain(&theme, "screenshot-canvas-background")
                .left_icon("icons/image.svg")
                .icon_size(px(16.))
                .pressed(self.canvas.background_open)
                .accent(&theme)
                .when(!hide_tips, |button| button.tooltip(&theme, tr::screenshot_canvas::header::background()))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_background_panel(window, cx);
                }))
                .into_any_element(),
        ]
    }

    pub(crate) fn render_save_buttons(&self, exporting: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = self.theme;
        let busy = exporting || self.canvas.output.busy;
        let cell = self.canvas.anchor(CanvasAnchor::SaveAs);
        let hide_tips = self.canvas_tooltips_hidden();
        let mut buttons = vec![
            super::anchored(
                cell,
                super::pill(&theme, ui::EditorButton::plain(&theme, "screenshot-canvas-save-as")
                    .label(tr::screenshot_canvas::save::save_as())
                    .padding_x(px(12.))
                    .height(px(28.))
                    .disabled(busy)
                    .when(!hide_tips, |button| {
                        button.tooltip(&theme, super::editor_hints(cfg!(target_os = "macos")).export)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_save_as(window, cx);
                    }))),
            ),
        ];
        if !self.canvas.save_in_place {
            return buttons;
        }
        buttons.push(
            div()
                .id("screenshot-canvas-done-tip")
                .when(!hide_tips, |tip| {
                    tip.tooltip(move |_window, cx| {
                        ui::Tooltip::new(&theme, super::editor_hints(cfg!(target_os = "macos")).done).view(cx)
                    })
                })
                .child(
                    ui::Button::plain(&theme, "screenshot-canvas-done", ui::ButtonVariant::Blue, ui::ButtonSize::Sm)
                        .label(tr::screenshot_editor::annotation::done())
                        .height(px(28.))
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.save_and_close(window, cx);
                        })),
                )
                .into_any_element(),
        );
        buttons
    }

    /// "Place on the top / bottom / left / right" while a file is dragged
    /// over the canvas; the one under the pointer is highlighted.
    fn render_drop_zones(&self) -> Option<AnyElement> {
        let point = self.canvas.file_drag?;
        let area = self.preview_area.get()?;
        let theme = self.theme;
        let hot = self.drop_side_at(point);
        let (x, y) = (f32::from(area.origin.x), f32::from(area.origin.y));
        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
        let band = super::combine::DROP_BAND;
        let gap = 8.;
        let zones = super::model::Side::ALL.map(|side| {
            let (zx, zy, zw, zh) = match side {
                super::model::Side::Top => (x, y, w, h * band),
                super::model::Side::Bottom => (x, y + h * (1. - band), w, h * band),
                super::model::Side::Left => (x, y + h * band, w * band, h * (1. - 2. * band)),
                super::model::Side::Right => (x + w * (1. - band), y + h * band, w * band, h * (1. - 2. * band)),
            };
            let active = hot == Some(side);
            div()
                .absolute()
                .left(px(zx + gap))
                .top(px(zy + gap))
                .w(px((zw - gap * 2.).max(0.)))
                .h(px((zh - gap * 2.).max(0.)))
                .rounded(px(10.))
                .border_2()
                .border_color(if active {
                    gpui::Hsla::from(theme.blue_9)
                } else {
                    Theme::with_alpha(gpui::rgb(0x808080), 0.35).into()
                })
                .bg(if active {
                    Theme::with_alpha(theme.blue_9, 0.18)
                } else {
                    Theme::with_alpha(gpui::rgb(0x808080), 0.08)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active { theme.blue_11 } else { theme.gray_11 })
                .child(super::combine::drop_zone_label(side))
                .into_any_element()
        });
        Some(div().absolute().inset_0().children(zones).into_any_element())
    }

    pub(crate) fn render_canvas_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut overlays = self.render_crop_overlays(cx);
        overlays.extend(self.render_drop_zones());
        overlays.extend(self.render_inset_drag_layer(cx));
        if self.canvas.reloading {
            overlays.push(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(Theme::with_alpha(gpui::rgb(0x000000), 0.15))
                    .into_any_element(),
            );
        }
        overlays
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_only_offers_the_unedited_hdr_original_for_a_paired_capture() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path();
        let png = bundle.join("original.png");
        let heic = bundle.join("original.heic");
        std::fs::write(&png, b"standard").unwrap();
        let standard = more_actions(bundle, true);
        assert_eq!(standard.last(), Some(&MoreAction::Pin));
        std::fs::write(&heic, b"").unwrap();
        assert_eq!(more_actions(bundle, true), standard);
        std::fs::write(&heic, b"original").unwrap();
        let hdr = more_actions(bundle, true);
        assert_eq!(
            hdr.strip_suffix(&[MoreAction::SaveHdrOriginal]),
            Some(standard.as_slice())
        );
        assert_eq!(
            more_menu_items(&hdr).last(),
            Some(&ui::MenuItem::new(
                tr::settings::screenshots::save_hdr_original(),
                false,
            ))
        );
        std::fs::remove_file(png).unwrap();
        assert_eq!(more_actions(bundle, true), standard);
    }

    #[test]
    fn the_zoom_menu_matches_the_reference_rows() {
        let items = zoom_menu_items();
        assert_eq!(items.len(), 3 + ZOOM_PRESETS.len());
        assert!(items[3].label.starts_with("50%"));
        assert_eq!(
            items[4].label.as_ref(),
            if cfg!(target_os = "macos") {
                "100%    ⌘0"
            } else {
                "100%    Ctrl+0"
            }
        );
        assert!(items[6].label.starts_with("400%"));
    }
}
