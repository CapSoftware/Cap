//! The background tool (B): a left panel with presets, None, gradients,
//! wallpapers, blurred, plain colours, then padding, inset (+ auto-balance),
//! shadow, corners, a 3 x 3 alignment grid and the output ratio. It edits the
//! project's own background config; inset and auto-balance go through the
//! canvas pipeline.

use std::sync::Arc;

use cap_project::{BackgroundSource, ProjectConfiguration, XY};
use cap_rendering::{ProjectUniforms, RenderOptions};
use gpui::{
    AnyElement, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, img,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
};

use super::background::{self, Alignment, BackgroundPreset};
use super::{CanvasAnchor, CanvasMenu};
use crate::editor_sidebar::{self, GRADIENT_PRESETS, color_to_hsla};
use crate::i18n::tr;
use crate::screenshot_editor::{Anchor, Popover, ScreenshotEditorWindow, StyleSlider};
use crate::ui;

pub(crate) const PANEL_WIDTH: f32 = 250.;
const SWATCH: f32 = 36.;
/// The angle the editor's gradient tab starts a preset at.
const GRADIENT_ANGLE: u16 = 90;
const PANEL_WALLPAPERS: [&str; 4] = [
    "macOS/tahoe-day-min",
    "macOS/tahoe-dusk-min",
    "macOS/sequoia-light",
    "macOS/sequoia-dark",
];

/// Where the last alignment put the content, so a frame resize (padding or
/// ratio) can move the annotations with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AlignState {
    frame: (f32, f32),
    delta: (f64, f64),
    content: (f64, f64),
}

/// The panel's own state on the canvas layer.
#[derive(Default)]
pub(crate) struct PanelState {
    pub(crate) wallpapers: std::collections::HashMap<&'static str, Arc<RenderImage>>,
    wallpaper_task: Option<gpui::Task<()>>,
    pub(crate) alignment: Alignment,
    pub(crate) align_state: Option<AlignState>,
    inset_track: ui::SliderTrack,
    pub(crate) inset_drag: Option<u32>,
}

/// The frame-space move the annotations need after a resize: where the
/// content's offset is now, minus where the resize carried them.
pub fn alignment_shift(
    delta_old: (f64, f64),
    content_old: (f64, f64),
    content_new: (f64, f64),
    delta_new: (f64, f64),
) -> (f64, f64) {
    let sx = content_new.0 / content_old.0.max(f64::EPSILON);
    let sy = content_new.1 / content_old.1.max(f64::EPSILON);
    (delta_new.0 - delta_old.0 * sx, delta_new.1 - delta_old.1 * sy)
}

fn rgb(value: [u8; 3]) -> Hsla {
    Hsla::from(gpui::Rgba {
        r: f32::from(value[0]) / 255.,
        g: f32::from(value[1]) / 255.,
        b: f32::from(value[2]) / 255.,
        a: 1.,
    })
}

impl ScreenshotEditorWindow {
    pub(crate) fn ensure_panel_wallpapers(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<&'static str> = PANEL_WALLPAPERS
            .into_iter()
            .filter(|id| !self.canvas.panel.wallpapers.contains_key(id))
            .collect();
        if wanted.is_empty() || self.canvas.panel.wallpaper_task.is_some() {
            return;
        }
        self.canvas.panel.wallpaper_task = Some(cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    wanted
                        .into_iter()
                        .filter_map(|id| editor_sidebar::decode_wallpaper_thumbnail(id).map(|image| (id, image)))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.canvas.panel.wallpaper_task = None;
                for (id, image) in decoded {
                    this.canvas.panel.wallpapers.insert(id, image);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn pick_source(&mut self, source: BackgroundSource, blur: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_project(
            move |project| {
                project.background.source = source;
                if let Some(blur) = blur {
                    project.background.blur = blur;
                }
                Self::ensure_padding_for_background(project);
                true
            },
            window,
            cx,
        );
    }

    fn pick_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_project(
            |project| {
                let background = &mut project.background;
                background.source = BackgroundSource::Color {
                    value: [255, 255, 255],
                    alpha: 0,
                };
                background.padding = 0.;
                background.shadow = 0.;
                background.rounding = 0.;
                background.display_position = None;
                project.aspect_ratio = None;
                true
            },
            window,
            cx,
        );
        self.canvas.panel.alignment = Alignment::CENTER;
    }

    fn is_none_background(&self) -> bool {
        crate::screenshot_editor::has_no_visible_background(&self.project.background.source)
            && self.project.background.padding == 0.
    }

    fn pick_custom_color(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let start = match &self.project.background.source {
            BackgroundSource::Color { value, .. } => value.map(|c| c.min(255) as u8),
            _ => [255, 255, 255],
        };
        cx.spawn_in(window, async move |this, cx| {
            let executor = cx.background_executor().clone();
            let Some(rgb) = super::output::pick_color(start, executor).await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.pick_source(
                    BackgroundSource::Color {
                        value: rgb.map(u16::from),
                        alpha: 255,
                    },
                    None,
                    window,
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    // -- Presets ------------------------------------------------------------

    pub(crate) fn preset_menu_items(&self) -> Vec<ui::MenuItem> {
        let mut items: Vec<ui::MenuItem> = self
            .canvas
            .presets
            .presets
            .iter()
            .map(|preset| {
                ui::MenuItem::new(
                    preset.name.clone(),
                    self.canvas.presets.default.as_deref() == Some(preset.name.as_str()),
                )
            })
            .collect();
        items.push(ui::MenuItem::new(tr::screenshot_canvas::background::add_preset(), false));
        if !self.canvas.presets.presets.is_empty() {
            items.push(ui::MenuItem::new(tr::screenshot_canvas::background::remove_presets(), false));
        }
        items
    }

    pub(crate) fn commit_preset_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.canvas.presets.presets.len();
        if index < count {
            let preset = self.canvas.presets.presets[index].clone();
            self.apply_preset(&preset, window, cx);
        } else if index == count {
            self.add_preset(cx);
        } else {
            self.canvas.presets = background::Presets::default();
            let presets = self.canvas.presets.clone();
            cx.background_executor().spawn(async move { presets.save() }).detach();
        }
    }

    fn apply_preset(&mut self, preset: &BackgroundPreset, window: &mut Window, cx: &mut Context<Self>) {
        let preset = preset.clone();
        let alignment = preset.alignment;
        self.edit_project(
            move |project| {
                preset.apply(project);
                true
            },
            window,
            cx,
        );
        self.canvas.panel.alignment = alignment;
        self.canvas.panel.align_state = None;
    }

    pub(crate) fn add_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.canvas.presets.next_name(tr::screenshot_canvas::background::preset_base());
        let mut preset = BackgroundPreset::capture(name, &self.project);
        preset.alignment = self.canvas.panel.alignment;
        self.canvas.presets.upsert(preset);
        let presets = self.canvas.presets.clone();
        cx.background_executor().spawn(async move { presets.save() }).detach();
        cx.notify();
    }

    // -- Ratio and alignment -------------------------------------------------

    pub(crate) fn background_ratio_menu_items(&self) -> Vec<ui::MenuItem> {
        let current = background::ratio_index(&self.project.aspect_ratio);
        background::RATIOS
            .iter()
            .enumerate()
            .map(|(index, ratio)| ui::MenuItem::new(background::ratio_label(ratio), index == current))
            .collect()
    }

    pub(crate) fn commit_background_ratio(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ratio) = background::RATIOS.get(index).cloned() else {
            return;
        };
        self.edit_project(
            move |project| {
                if background::ratio_index(&project.aspect_ratio) == background::ratio_index(&ratio) {
                    return false;
                }
                project.aspect_ratio = ratio;
                true
            },
            window,
            cx,
        );
    }

    /// The centred layout of the preview frame: output size, content offset
    /// and content size, from the renderer's own maths.
    fn centred_layout(&self) -> Option<((f64, f64), (f64, f64), (f64, f64))> {
        let (w, h) = self.image_size?;
        let options = RenderOptions {
            camera_size: None,
            screen_size: XY::new(w, h),
            preserve_screen_alpha: true,
        };
        let mut centred: ProjectConfiguration = self.project.clone();
        centred.background.display_position = None;
        let (base_w, base_h) = ProjectUniforms::get_base_size(&options, &centred);
        let base = XY::new(base_w, base_h);
        let output = ProjectUniforms::get_output_size(&options, &centred, base);
        let offset = ProjectUniforms::display_offset(&options, &centred, base).coord;
        let size = ProjectUniforms::display_size(&options, &centred, base).coord;
        Some((
            (f64::from(output.0), f64::from(output.1)),
            (offset.x, offset.y),
            (size.x, size.y),
        ))
    }

    fn current_delta(&self, output: (f64, f64)) -> (f64, f64) {
        self.project
            .background
            .display_position
            .map(|p| ((p.x.clamp(0., 1.) - 0.5) * output.0, (p.y.clamp(0., 1.) - 0.5) * output.1))
            .unwrap_or((0., 0.))
    }

    /// Put the content where the alignment says, carrying the annotations.
    pub(crate) fn realign_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((output, offset, content)) = self.centred_layout() else {
            return;
        };
        let position = self.canvas.panel.alignment.display_position(output, offset);
        let delta_new = position
            .map(|p| ((p.x - 0.5) * output.0, (p.y - 0.5) * output.1))
            .unwrap_or((0., 0.));
        let shift = match self.canvas.panel.align_state {
            Some(state) => alignment_shift(state.delta, state.content, content, delta_new),
            None => {
                let current = self.current_delta(output);
                (delta_new.0 - current.0, delta_new.1 - current.1)
            }
        };
        self.canvas.panel.align_state = Some(AlignState {
            frame: self.frame_size,
            delta: delta_new,
            content,
        });
        let moved = shift.0.abs() > 0.01 || shift.1.abs() > 0.01;
        let position_changed = self.project.background.display_position != position;
        if !moved && !position_changed {
            return;
        }
        self.edit_project(
            move |project| {
                project.background.display_position = position;
                for annotation in &mut project.annotations {
                    annotation.x += shift.0;
                    annotation.y += shift.1;
                }
                true
            },
            window,
            cx,
        );
    }

    fn set_alignment(&mut self, alignment: Alignment, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.panel.alignment = alignment;
        self.realign_background(window, cx);
        cx.notify();
    }

    /// Run from `render`: follow-ups that need a window -- re-aligning after
    /// the frame changed size, and reloading the source after an undo
    /// changed the inset.
    pub(crate) fn canvas_render_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.frame.is_none() || self.canvas.reloading || self.canvas.crop.is_some() {
            return;
        }
        let aligned = self.canvas.panel.alignment != Alignment::CENTER
            || self.project.background.display_position.is_some();
        let realign = aligned
            && self
                .canvas
                .panel
                .align_state
                .is_none_or(|state| state.frame != self.frame_size);
        let inset_stale = self.canvas.panel.inset_drag.is_none()
            && self
                .canvas
                .info
                .as_ref()
                .is_some_and(|info| info.inset != self.project.background.inset.min(background::MAX_INSET));
        if realign {
            cx.defer_in(window, |this, window, cx| this.realign_background(window, cx));
        }
        if !realign && !inset_stale && self.canvas.settings.auto_expand_canvas {
            cx.defer_in(window, |this, window, cx| this.auto_expand_canvas(window, cx));
        }
        if inset_stale {
            cx.defer_in(window, |this, window, cx| {
                if let Some(info) = this.canvas.info.clone() {
                    this.apply_canvas_edit(info.edit, true, window, cx);
                }
            });
        }
    }

    // -- Inset ---------------------------------------------------------------

    fn begin_inset_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        self.canvas.panel.inset_drag = Some(self.project.background.inset);
        self.move_inset_drag(event.position, cx);
    }

    fn move_inset_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(value) = ui::slider_value_at(
            &self.canvas.panel.inset_track,
            position,
            0.,
            background::MAX_INSET as f32,
            1.,
        ) {
            self.canvas.panel.inset_drag = Some(value.round() as u32);
            cx.notify();
        }
    }

    fn end_inset_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(value) = self.canvas.panel.inset_drag.take() else {
            return;
        };
        self.edit_project(
            move |project| {
                if project.background.inset == value {
                    return false;
                }
                project.background.inset = value;
                true
            },
            window,
            cx,
        );
        if let Some(info) = self.canvas.info.clone() {
            self.apply_canvas_edit(info.edit, true, window, cx);
        }
        cx.notify();
    }

    fn toggle_auto_balance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.canvas.info.clone() else {
            return;
        };
        let mut next = info.edit.clone();
        next.auto_balance = !next.auto_balance;
        self.apply_canvas_edit(next, true, window, cx);
    }

    pub(crate) fn render_inset_drag_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.canvas.panel.inset_drag?;
        Some(
            ui::Slider::drag_layer(
                "screenshot-canvas-inset-drag",
                cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                    this.move_inset_drag(event.position, cx);
                }),
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    this.end_inset_drag(window, cx);
                }),
            )
            .into_any_element(),
        )
    }

    // -- Rendering ----------------------------------------------------------

    pub(crate) fn render_background_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let heading = |text: &'static str| {
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.gray_11)
                .child(text)
        };
        let ring = |selected: bool| {
            move |tile: gpui::Stateful<gpui::Div>| {
                if selected {
                    tile.border_2().border_color(theme.blue_9)
                } else {
                    tile.border_2().border_color(gpui::transparent_black())
                }
            }
        };
        let source = self.project.background.source.clone();

        // Presets row.
        let presets_cell = self.canvas.anchor(CanvasAnchor::Presets);
        let presets = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(super::anchored(
                presets_cell,
                ui::EditorButton::plain(&theme, "screenshot-canvas-presets")
                    .label(tr::screenshot_canvas::background::presets())
                    .right_icon("icons/chevron-down.svg")
                    .icon_size(px(14.))
                    .width(px(PANEL_WIDTH - 32. - 40.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_canvas_menu(CanvasMenu::Presets, CanvasAnchor::Presets, window, cx);
                    })),
            ))
            .child(
                ui::EditorButton::plain(&theme, "screenshot-canvas-add-preset")
                    .left_icon("icons/plus.svg")
                    .icon_size(px(14.))
                    .tooltip(&theme, tr::screenshot_canvas::background::add_preset())
                    .on_click(cx.listener(|this, _, _window, cx| {
                        cx.stop_propagation();
                        this.add_preset(cx);
                    })),
            );

        // None.
        let none_selected = self.is_none_background();
        let none = ring(none_selected)(
            div()
                .id("screenshot-canvas-bg-none")
                .h(px(30.))
                .w_full()
                .rounded(px(8.))
                .bg(theme.gray_3)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(theme.gray_12)
                .child(tr::screenshot_canvas::background::none()),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.pick_none(window, cx);
        }));

        // Gradients.
        let shown = if self.canvas.gradients_expanded {
            GRADIENT_PRESETS.len()
        } else {
            background::GRADIENTS_COLLAPSED.min(GRADIENT_PRESETS.len())
        };
        let current_gradient = match &source {
            BackgroundSource::Gradient { from, to, .. } => Some((*from, *to)),
            _ => None,
        };
        let gradients = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(GRADIENT_PRESETS.iter().take(shown).enumerate().map(|(index, (from, to))| {
                let (from, to) = (*from, *to);
                ring(current_gradient == Some((from, to)))(
                    div()
                        .id(("screenshot-canvas-gradient", index))
                        .size(px(SWATCH))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(linear_gradient(
                            f32::from(GRADIENT_ANGLE),
                            linear_color_stop(color_to_hsla(from), 0.),
                            linear_color_stop(color_to_hsla(to), 1.),
                        )),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.pick_source(
                        BackgroundSource::Gradient {
                            from,
                            to,
                            angle: GRADIENT_ANGLE,
                            noise_intensity: None,
                            noise_scale: None,
                            animated: None,
                            animation_speed: None,
                        },
                        None,
                        window,
                        cx,
                    );
                }))
            }));
        let more = div()
            .id("screenshot-canvas-gradients-more")
            .text_size(px(11.))
            .text_color(theme.blue_11)
            .cursor_pointer()
            .child(if self.canvas.gradients_expanded {
                tr::screenshot_canvas::background::show_less()
            } else {
                tr::screenshot_canvas::background::show_more()
            })
            .on_click(cx.listener(|this, _, _window, cx| {
                this.canvas.gradients_expanded = !this.canvas.gradients_expanded;
                cx.notify();
            }));

        // Wallpapers + add your own.
        let current_wallpaper = match &source {
            BackgroundSource::Wallpaper { path: Some(path) } => editor_sidebar::wallpaper_id_for_path(path),
            _ => None,
        };
        let wallpapers = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(8.))
            .children(PANEL_WALLPAPERS.iter().enumerate().map(|(index, id)| {
                let id = *id;
                let thumb = self.canvas.panel.wallpapers.get(id).cloned();
                ring(current_wallpaper == Some(id))(
                    div()
                        .id(("screenshot-canvas-wallpaper", index))
                        .size(px(SWATCH))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(theme.gray_4),
                )
                .when_some(thumb, |tile, thumb| tile.child(img(thumb).size_full()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    let Some(path) = editor_sidebar::wallpaper_path(id) else {
                        return;
                    };
                    this.pick_source(
                        BackgroundSource::Wallpaper {
                            path: Some(path.to_string_lossy().into_owned()),
                        },
                        None,
                        window,
                        cx,
                    );
                }))
            }))
            .child(
                div()
                    .id("screenshot-canvas-wallpaper-add")
                    .size(px(SWATCH))
                    .rounded(px(8.))
                    .border_1()
                    .border_dashed()
                    .border_color(theme.gray_7)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .child(gpui::svg().path("icons/plus.svg").size(px(14.)).text_color(theme.gray_10))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_background_image(window, cx);
                    })),
            );

        // Blurred: the screenshot itself, blurred, behind it.
        let original = self.bundle.join("original.png");
        let blurred_current = match &source {
            BackgroundSource::Image { path: Some(path) } if std::path::Path::new(path) == original => {
                Some(self.project.background.blur)
            }
            _ => None,
        };
        let blurred = div()
            .flex()
            .flex_row()
            .gap(px(8.))
            .children(background::BLUR_LEVELS.iter().enumerate().map(|(index, level)| {
                let level = *level;
                let path = original.to_string_lossy().into_owned();
                ring(blurred_current.is_some_and(|blur| (blur - level).abs() < 0.5))(
                    div()
                        .id(("screenshot-canvas-blurred", index))
                        .size(px(SWATCH))
                        .rounded(px(8.))
                        .cursor_pointer()
                        .bg(theme.gray_5)
                        .flex()
                        .items_center()
                        .justify_center(),
                )
                .child(
                    gpui::svg()
                        .path("icons/bg-blur.svg")
                        .size(px(12. + 4. * index as f32))
                        .text_color(theme.gray_11),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.pick_source(BackgroundSource::Image { path: Some(path.clone()) }, Some(level), window, cx);
                }))
            }));

        // Plain colours: 2 rows of 9.
        let current_color = match &source {
            BackgroundSource::Color { value, alpha } if *alpha > 0 => Some(value.map(|c| c.min(255) as u8)),
            _ => None,
        };
        let color_tile = |index: usize, value: [u8; 3]| {
            ring(current_color == Some(value))(
                div()
                    .id(("screenshot-canvas-color", index))
                    .size(px(20.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .bg(rgb(value)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.pick_source(
                    BackgroundSource::Color {
                        value: value.map(u16::from),
                        alpha: 255,
                    },
                    None,
                    window,
                    cx,
                );
            }))
            .into_any_element()
        };
        let mut row_one: Vec<AnyElement> = background::PLAIN_COLORS[..8]
            .iter()
            .enumerate()
            .map(|(i, c)| color_tile(i, *c))
            .collect();
        let mut row_two: Vec<AnyElement> = background::PLAIN_COLORS[8..]
            .iter()
            .enumerate()
            .map(|(i, c)| color_tile(i + 8, *c))
            .collect();
        row_one.push(
            div()
                .id("screenshot-canvas-color-transparent")
                .size(px(20.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme.gray_7)
                .cursor_pointer()
                .child(gpui::svg().path("icons/slash.svg").size(px(18.)).text_color(theme.red_9))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.pick_source(
                        BackgroundSource::Color {
                            value: [255, 255, 255],
                            alpha: 0,
                        },
                        None,
                        window,
                        cx,
                    );
                }))
                .into_any_element(),
        );
        if cfg!(target_os = "macos") {
            row_two.push(
                div()
                    .id("screenshot-canvas-color-custom")
                    .size(px(20.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(linear_gradient(
                        90.,
                        linear_color_stop(rgb([255, 80, 80]), 0.),
                        linear_color_stop(rgb([80, 120, 255]), 1.),
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.pick_custom_color(window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let colors = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().flex_row().gap(px(5.)).children(row_one))
            .child(div().flex().flex_row().gap(px(5.)).children(row_two));

        // Sliders.
        let inset_value = self
            .canvas
            .panel
            .inset_drag
            .unwrap_or(self.project.background.inset);
        let inset_fraction = inset_value as f32 / background::MAX_INSET as f32;
        let auto_balance = self.canvas.info.as_ref().is_some_and(|info| info.edit.auto_balance);
        let inset = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .text_size(px(12.))
                    .text_color(theme.gray_11)
                    .child(tr::screenshot_canvas::background::inset())
                    .child(format!("{inset_value}")),
            )
            .child(
                ui::Slider::new("screenshot-canvas-inset", inset_fraction, self.canvas.panel.inset_track.clone())
                    .flex()
                    .track(px(4.), theme.gray_4.into())
                    .fill(theme.blue_9.into())
                    .thumb(px(14.), gpui::white(), Some(theme.gray_6.into()))
                    .on_drag_start(cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                        this.begin_inset_drag(event, cx);
                    })),
            )
            .child(
                div()
                    .id("screenshot-canvas-auto-balance")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_auto_balance(window, cx);
                    }))
                    .child(
                        div()
                            .size(px(14.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(if auto_balance { theme.blue_9 } else { theme.gray_7 })
                            .when(auto_balance, |this| {
                                this.bg(theme.blue_9).child(
                                    gpui::svg().path("icons/check.svg").size(px(10.)).text_color(gpui::white()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.gray_11)
                            .child(tr::screenshot_canvas::background::auto_balance()),
                    ),
            );

        let half = |child: AnyElement| div().flex_1().min_w_0().child(child);
        let shadow_corners = div()
            .flex()
            .flex_row()
            .gap(px(12.))
            .child(half(
                self.slider_row(tr::screenshot_editor::style::shadow(), StyleSlider::Shadow, "", cx)
                    .into_any_element(),
            ))
            .child(half(
                self.slider_row(tr::screenshot_canvas::background::corners(), StyleSlider::Rounding, "", cx)
                    .into_any_element(),
            ));

        // Alignment and ratio.
        let alignment = self.canvas.panel.alignment;
        let mut grid_rows: Vec<AnyElement> = Vec::new();
        for row in 0..3u8 {
            let mut cells: Vec<AnyElement> = Vec::new();
            for col in 0..3u8 {
                let cell = Alignment { col, row };
                let selected = cell == alignment;
                cells.push(
                    div()
                        .id(SharedString::from(format!("screenshot-canvas-align-{col}-{row}")))
                        .size(px(16.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .bg(if selected { theme.blue_9 } else { theme.gray_4 })
                        .hover(|style| style.bg(theme.gray_6))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_alignment(cell, window, cx);
                        }))
                        .into_any_element(),
                );
            }
            grid_rows.push(div().flex().flex_row().gap(px(3.)).children(cells).into_any_element());
        }
        let grid = div().flex().flex_col().gap(px(3.)).children(grid_rows);
        let ratio_cell = self.canvas.anchor(CanvasAnchor::BackgroundRatio);
        let ratio = super::anchored(
            ratio_cell,
            ui::EditorButton::plain(&theme, "screenshot-canvas-bg-ratio")
                .label(background::ratio_label(&self.project.aspect_ratio))
                .right_icon("icons/chevron-down.svg")
                .icon_size(px(14.))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_canvas_menu(CanvasMenu::BackgroundRatio, CanvasAnchor::BackgroundRatio, window, cx);
                })),
        );
        let align_ratio = div()
            .flex()
            .flex_row()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(heading(tr::screenshot_canvas::background::alignment()))
                    .child(grid),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(heading(tr::screenshot_canvas::background::ratio()))
                    .child(ratio),
            );

        // Cap's finer controls, in their existing popovers.
        let more_button = |popover: Popover, anchor: Anchor, id: &'static str, icon: &'static str, tooltip: &'static str| {
            super::anchored(
                self.anchor(anchor),
                ui::EditorButton::plain(&theme, id)
                    .left_icon(icon)
                    .icon_size(px(16.))
                    .pressed(self.active_popover == Some(popover))
                    .tooltip(&theme, tooltip)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_popover(popover, window, cx);
                    })),
            )
        };
        let more_options = div()
            .flex()
            .flex_row()
            .gap(px(4.))
            .child(more_button(
                Popover::Background,
                Anchor::Background,
                "screenshot-canvas-more-background",
                "icons/palette.svg",
                tr::screenshot_editor::style::background(),
            ))
            .child(more_button(
                Popover::Shadow,
                Anchor::Shadow,
                "screenshot-canvas-more-shadow",
                "icons/shadow.svg",
                tr::screenshot_editor::style::shadow(),
            ))
            .child(more_button(
                Popover::Rounding,
                Anchor::Rounding,
                "screenshot-canvas-more-corners",
                "icons/corners.svg",
                tr::screenshot_editor::style::corner_rounding(),
            ));

        div()
            .id("screenshot-canvas-background-panel")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(PANEL_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.gray_3)
            .bg(if theme.is_dark() { theme.gray_2 } else { theme.gray_1 })
            .p(px(16.))
            .gap(px(14.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(presets)
            .child(none)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .items_center()
                            .child(heading(tr::screenshot_canvas::background::gradients()))
                            .child(more),
                    )
                    .child(gradients),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(heading(tr::screenshot_canvas::background::wallpapers()))
                    .child(wallpapers),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(heading(tr::screenshot_canvas::background::blurred()))
                    .child(blurred),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(heading(tr::screenshot_canvas::background::plain_color()))
                    .child(colors),
            )
            .child(div().h(px(1.)).w_full().bg(theme.gray_4))
            .child(self.slider_row(tr::screenshot_editor::style::padding(), StyleSlider::Padding, "", cx))
            .child(inset)
            .child(shadow_corners)
            .child(align_ratio)
            .child(more_options)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resize_moves_annotations_with_the_aligned_content() {
        // Content was 150 px left of centre at 300 px wide; it is now 600 px
        // wide (the resize doubled the content-relative offset) and the new
        // alignment puts it 200 px left.
        let shift = alignment_shift((-150., 0.), (300., 200.), (600., 400.), (-200., 0.));
        assert_eq!(shift, (100., 0.));
        // Unchanged size and alignment: nothing moves.
        assert_eq!(alignment_shift((-150., 20.), (300., 200.), (300., 200.), (-150., 20.)), (0., 0.));
    }
}
