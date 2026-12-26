
use std::sync::Arc;

use cap_project::{BackgroundSource, ProjectConfiguration, XY};
use cap_rendering::{ProjectUniforms, RenderOptions};
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, img,
    linear_color_stop, linear_gradient, prelude::FluentBuilder as _, px,
};

use super::background::{self, Alignment, BackgroundPreset};
use super::{CanvasAnchor, CanvasMenu};
use crate::editor_sidebar::{self, color_to_hsla};
use crate::i18n::tr;
use crate::screenshot_editor::{Anchor, MenuKind, ScreenshotEditorWindow, StyleSlider};
use crate::ui;

pub(crate) const PANEL_WIDTH: f32 = 250.;
const PANEL_LEFT: f32 = 15.;
const PANEL_RIGHT: f32 = 14.;
const PANEL_CONTENT: f32 = PANEL_WIDTH - PANEL_LEFT - PANEL_RIGHT - 1.;
const PRESET_BUTTON: f32 = 24.;
const PRESET_GAP: f32 = 4.;

fn preset_width(active: bool, modified: bool) -> f32 {
    let buttons = 1 + usize::from(active) + usize::from(active && modified);
    PANEL_CONTENT - buttons as f32 * (PRESET_BUTTON + PRESET_GAP)
}

fn preset_button(
    theme: &crate::theme::Theme,
    id: &'static str,
    icon: &'static str,
) -> ui::EditorButton {
    ui::EditorButton::plain(theme, id)
        .left_icon(icon)
        .icon_size(px(14.))
        .width(px(PRESET_BUTTON))
        .height(px(PRESET_BUTTON))
        .padding_x(px(0.))
}

/// The reference's panel close: 239 ms on cubic-bezier(0, 0.407, 0.739, 1).
/// Run 13 ms longer here: the shared motion tool reads this collapse ~15 ms
/// short of the reference across four runs (the last pixels of the clipped
/// panel move too little to register).
const PANEL_CLOSE: std::time::Duration = std::time::Duration::from_millis(252);
const PANEL_CLOSE_CURVE: (f64, f64, f64, f64) = (0., 0.407, 0.739, 1.);

/// The reference's first pick on a bare image: about 88 pt a side for a
/// 600 x 300 shot (padding is a share of the longer side x 0.4), with a low
/// shadow and small corners.
/// Even padding: every side gets this share of the shorter side, so a
/// 600 x 300 shot gets 88 pt all round (776 x 476), as in the reference.
const FIRST_PICK_PADDING: f64 = 29.34;
const FIRST_PICK_SHADOW: f32 = 28.;
const FIRST_PICK_ROUNDING: f64 = 8.;

fn seed_first_background(project: &mut ProjectConfiguration) {
    let background = &mut project.background;
    if background.padding == 0. {
        background.padding = FIRST_PICK_PADDING;
        background.padding_mode = cap_project::PaddingMode::Even;
        if background.shadow == 0. {
            background.shadow = FIRST_PICK_SHADOW;
        }
        if background.rounding == 0. {
            background.rounding = FIRST_PICK_ROUNDING;
        }
    }
}

/// A CSS cubic-bezier timing function at `x` in 0..1.
pub fn cubic_bezier(curve: (f64, f64, f64, f64), x: f64) -> f64 {
    let (x1, y1, x2, y2) = curve;
    let x = x.clamp(0., 1.);
    let sample = |a: f64, b: f64, t: f64| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    let (mut lo, mut hi) = (0., 1.);
    let mut t = x;
    for _ in 0..40 {
        let current = sample(x1, x2, t);
        if (current - x).abs() < 1e-6 {
            break;
        }
        if current < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.;
    }
    sample(y1, y2, t)
}

/// On open the image starts where it sat in the full-width canvas and eases
/// into the narrower one: fitted to the reference clip (RMSE 0.4 px).
const PANEL_SLIDE: std::time::Duration = std::time::Duration::from_millis(290);
const PANEL_SLIDE_CURVE: (f64, f64, f64, f64) = (0.4, 0.8, 0.6, 1.);

/// How far left of its resting place the image still is, `elapsed` into
/// the slide.
pub fn panel_slide_offset(elapsed: std::time::Duration) -> f32 {
    let x = elapsed.as_secs_f64() / PANEL_SLIDE.as_secs_f64();
    if x >= 1. {
        return 0.;
    }
    -(PANEL_WIDTH / 2.) * (1. - cubic_bezier(PANEL_SLIDE_CURVE, x)) as f32
}

/// How much of the panel is still showing while it closes, 1 to 0.
pub fn panel_close_remaining(elapsed: std::time::Duration) -> f32 {
    let x = elapsed.as_secs_f64() / PANEL_CLOSE.as_secs_f64();
    (1. - cubic_bezier(PANEL_CLOSE_CURVE, x)) as f32
}
const SWATCH: f32 = 36.;
/// The slider block sits tighter than the swatch sections, so the whole
/// panel down to the alignment grid fits the 875 pt window.
const SLIDER_LABEL_GAP: f32 = 4.;
const SLIDER_SECTION_GAP: f32 = 8.;
const COLOR_DOT: f32 = 16.;
const COLOR_GAP: f32 = 9.5;
const GRADIENT_ANGLE: u16 = 90;
const PANEL_WALLPAPERS: [&str; 4] = [
    "macOS/tahoe-day-min",
    "macOS/tahoe-dusk-min",
    "macOS/sequoia-light",
    "macOS/sequoia-dark",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AlignState {
    frame: (f32, f32),
    delta: (f64, f64),
    content: (f64, f64),
}

#[derive(Default)]
pub(crate) struct PanelState {
    pub(crate) wallpapers: std::collections::HashMap<&'static str, Arc<RenderImage>>,
    wallpaper_task: Option<gpui::Task<()>>,
    pub(crate) alignment: Alignment,
    pub(crate) align_state: Option<AlignState>,
    inset_track: ui::SliderTrack,
    pub(crate) inset_drag: Option<u32>,
    blurred: Vec<Arc<RenderImage>>,
    blurred_task: Option<gpui::Task<()>>,
    /// The slider whose value box shows (pointer over it), and the one being
    /// typed into.
    pub(crate) hovered_value: Option<PanelSlider>,
    pub(crate) editing_value: Option<PanelSlider>,
    value_input: Option<gpui::Entity<ui::TextInputState>>,
    value_subscription: Option<gpui::Subscription>,
    /// The value a value box held before its last single press, so the second
    /// press of a double-click can put it back before typing starts.
    value_press: Option<(PanelSlider, f32)>,
    /// The preset last applied or saved; its name shows in the popup.
    pub(crate) active_preset: Option<String>,
    /// Linux: "Save as preset" asks for the name in a field that takes the
    /// preset row's place (macOS asks in a dialog).
    #[cfg(target_os = "linux")]
    pub(crate) naming_preset: bool,
    #[cfg(target_os = "linux")]
    preset_name: Option<gpui::Entity<ui::TextInputState>>,
    #[cfg(target_os = "linux")]
    preset_name_subscription: Option<gpui::Subscription>,
    /// The tab picked while the panel is open; unset, the panel shows the
    /// current background's tab.
    pub(crate) tab: Option<PanelTab>,
}

/// The panel's source tabs, as the video editor shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelTab {
    Wallpaper,
    Gradient,
    Color,
    Image,
}

impl PanelTab {
    pub(crate) const ALL: [PanelTab; 4] = [Self::Wallpaper, Self::Gradient, Self::Color, Self::Image];

    fn label(self) -> &'static str {
        match self {
            Self::Wallpaper => tr::editor::sidebar::source::wallpaper(),
            Self::Gradient => tr::editor::sidebar::source::gradient(),
            Self::Color => tr::editor::sidebar::source::color(),
            Self::Image => tr::editor::sidebar::source::image(),
        }
    }

    /// The tab that holds a background; no background starts on Wallpaper.
    pub(crate) fn for_source(source: &BackgroundSource) -> Self {
        match source {
            BackgroundSource::Gradient { .. } | BackgroundSource::AnimatedGradient { .. } => Self::Gradient,
            BackgroundSource::Color { alpha, .. } if *alpha > 0 => Self::Color,
            BackgroundSource::Image { .. } => Self::Image,
            _ => Self::Wallpaper,
        }
    }
}

/// The panel's sliders that show a typed value on hover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelSlider {
    Padding,
    Inset,
    Shadow,
    Corners,
}

/// Thumbnails for the Blurred row: the screenshot, cover-fitted to a tile
/// and blurred at each strength.
fn blurred_thumbnails(path: &std::path::Path) -> Option<Vec<Arc<RenderImage>>> {
    let image = cap_gpui_kernels::codec::open_image(path).ok()?;
    let tile = blurred_tile(&image);
    Some(
        [2.0f32, 4.0, 8.0]
            .into_iter()
            .map(|sigma| crate::library::rgba_to_render_image(image::imageops::blur(&tile, sigma)))
            .collect(),
    )
}

const BLURRED_TILE: (u32, u32) = (88, 80);

/// Shrinks at least this large box sample. Box sampling a shrink that isn't a
/// whole number weighs source pixels unevenly, which a blur hides from about
/// 7x down (stripes stay within 4/255 of the Triangle fill) but not at 2.5x,
/// where they came out up to 19/255 off.
const BLURRED_TILE_MIN_BOX_SHRINK: f64 = 8.;

/// The screenshot cover-fitted to a Blurred tile. A screenshot is usually tens
/// of times the tile's size, where a Triangle filter weighs a wide window of
/// source pixels for every tile pixel; box sampling, as the library's
/// thumbnails use for big ratios, gets there in one pass, and the blur hides
/// the difference.
fn blurred_tile(image: &image::DynamicImage) -> image::RgbaImage {
    let (tile_width, tile_height) = BLURRED_TILE;
    let (source_width, source_height) = (image.width().max(1), image.height().max(1));
    // `resize_to_fill`'s own f64 cover size, so the crop lands where it did.
    let ratio = f64::max(
        f64::from(tile_width) / f64::from(source_width),
        f64::from(tile_height) / f64::from(source_height),
    );
    if ratio > 1. / BLURRED_TILE_MIN_BOX_SHRINK {
        return image
            .resize_to_fill(
                tile_width,
                tile_height,
                image::imageops::FilterType::Triangle,
            )
            .into_rgba8();
    }
    let width = ((f64::from(source_width) * ratio).round() as u32).max(tile_width);
    let height = ((f64::from(source_height) * ratio).round() as u32).max(tile_height);
    let covered = image.thumbnail_exact(width, height).into_rgba8();
    let (x, y) = ((width - tile_width) / 2, (height - tile_height) / 2);
    image::imageops::crop_imm(&covered, x, y, tile_width, tile_height).to_image()
}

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
    fn ensure_blurred_thumbnails(&mut self, cx: &mut Context<Self>) {
        if !self.canvas.panel.blurred.is_empty() || self.canvas.panel.blurred_task.is_some() {
            return;
        }
        let Some(path) = super::source_image_path(&self.bundle) else {
            return;
        };
        self.canvas.panel.blurred_task = Some(cx.spawn(async move |this, cx| {
            let thumbs = cx
                .background_executor()
                .spawn(async move { blurred_thumbnails(&path) })
                .await;
            this.update(cx, |this, cx| {
                this.canvas.panel.blurred_task = None;
                if let Some(thumbs) = thumbs {
                    this.canvas.panel.blurred = thumbs;
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn ensure_panel_wallpapers(&mut self, cx: &mut Context<Self>) {
        self.ensure_blurred_thumbnails(cx);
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

    pub(crate) fn pick_source(&mut self, source: BackgroundSource, blur: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_project(
            move |project| {
                project.background.source = source;
                if let Some(blur) = blur {
                    project.background.blur = blur;
                }
                seed_first_background(project);
                Self::ensure_padding_for_background(project);
                true
            },
            window,
            cx,
        );
    }

    fn pick_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Centred in the same step, so the edit places the capture once.
        self.canvas.panel.alignment = Alignment::CENTER;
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
    }

    /// Nothing shows around the image: no padding, and either no visible
    /// source or no ratio letterbox for one to fill.
    fn is_none_background(&self) -> bool {
        self.project.background.padding == 0.
            && (crate::screenshot_editor::has_no_visible_background(&self.project.background.source)
                || self.project.aspect_ratio.is_none())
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


    pub(crate) fn preset_menu_items(&self) -> Vec<ui::MenuItem> {
        let active = self.canvas.panel.active_preset.as_deref();
        let mut items: Vec<ui::MenuItem> = self
            .canvas
            .presets
            .presets
            .iter()
            .map(|preset| ui::MenuItem::new(preset.name.clone(), active == Some(preset.name.as_str())))
            .collect();
        items.push(ui::MenuItem::new(
            format!("{}  ›", tr::screenshot_canvas::background::default_preset()),
            false,
        ));
        items.push(ui::MenuItem::new(tr::screenshot_canvas::background::add_preset(), false));
        items
    }

    pub(crate) fn commit_preset_menu(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.canvas.presets.presets.len();
        if index < count {
            let preset = self.canvas.presets.presets[index].clone();
            self.apply_preset(&preset, window, cx);
        } else if index == count {
            self.toggle_canvas_menu(CanvasMenu::DefaultPreset, CanvasAnchor::Presets, window, cx);
        } else if index == count + 1 {
            self.add_preset(window, cx);
        }
    }

    /// The preset new captures get: each saved preset, then None.
    pub(crate) fn default_preset_menu_items(&self) -> Vec<ui::MenuItem> {
        let presets = &self.canvas.presets;
        presets
            .presets
            .iter()
            .map(|preset| {
                ui::MenuItem::new(
                    preset.name.clone(),
                    presets.default.as_deref() == Some(preset.name.as_str()),
                )
            })
            .chain(std::iter::once(ui::MenuItem::new(
                tr::screenshot_canvas::background::none(),
                presets.default.is_none(),
            )))
            .collect()
    }

    pub(crate) fn commit_default_preset(&mut self, index: usize, cx: &mut Context<Self>) {
        let count = self.canvas.presets.presets.len();
        let default = match self.canvas.presets.presets.get(index) {
            Some(preset) => Some(preset.name.clone()),
            None if index == count => None,
            None => return,
        };
        self.canvas.presets.default = default;
        self.save_presets(cx);
    }

    fn save_presets(&self, cx: &mut Context<Self>) {
        let presets = self.canvas.presets.clone();
        cx.background_executor().spawn(async move { presets.save() }).detach();
    }

    /// The background no longer matches the active preset as saved.
    pub(crate) fn active_preset_modified(&self) -> bool {
        let Some(name) = self.canvas.panel.active_preset.as_deref() else {
            return false;
        };
        let Some(saved) = self.canvas.presets.find(name) else {
            return false;
        };
        let mut now = BackgroundPreset::capture(name, &self.project);
        now.alignment = self.canvas.panel.alignment;
        serde_json::to_value(&now).ok() != serde_json::to_value(saved).ok()
    }

    /// ✓: the active preset takes the current background, no prompt.
    fn save_active_preset(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.canvas.panel.active_preset.clone() else {
            return;
        };
        self.save_preset_named(name, cx);
    }

    /// Trash: confirm, then delete the active preset (and its default role).
    fn delete_active_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.canvas.panel.active_preset.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = crate::platform::confirm_dialog(
                &tr::screenshot_canvas::background::delete_preset_title(&name),
                tr::screenshot_canvas::background::delete_preset_detail(),
                tr::screenshot_canvas::background::delete(),
                tr::common::cancel(),
                true,
            );
            if !confirmed {
                return;
            }
            this.update(cx, |this, cx| {
                this.canvas.presets.remove(&name);
                if this.canvas.presets.default.as_deref() == Some(name.as_str()) {
                    this.canvas.presets.default = None;
                }
                this.canvas.panel.active_preset = None;
                this.save_presets(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn apply_preset(&mut self, preset: &BackgroundPreset, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.reloading {
            return;
        }
        self.canvas.panel.active_preset = Some(preset.name.clone());
        self.canvas.panel.alignment = preset.alignment;
        self.canvas.panel.align_state = None;
        let inset_changes = self
            .canvas
            .info
            .as_ref()
            .is_some_and(|info| info.inset != preset.inset.min(background::MAX_INSET));
        if inset_changes {
            // The inset rebuilds the source; the rest of the preset lands in
            // the same reload so annotations map once and undo is one step.
            self.canvas.pending_preset = Some(preset.clone());
            self.apply_canvas_inset(preset.inset, window, cx);
            return;
        }
        let preset = preset.clone();
        self.edit_project(
            move |project| {
                preset.apply(project);
                true
            },
            window,
            cx,
        );
    }

    /// "+" / Add New Preset…: asks for a name (macOS dialog, Linux field),
    /// then saves the current background under it.
    pub(crate) fn add_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggested = self
            .canvas
            .presets
            .unused_name(&tr::screenshot_canvas::background::preset_default_name().to_string());
        #[cfg(target_os = "macos")]
        {
            self.canvas.menu = None;
            cx.spawn_in(window, async move |this, cx| {
                let Some(name) = super::share_mac::prompt_text(
                    tr::screenshot_canvas::background::preset_name_prompt(),
                    &suggested,
                    tr::common::ok(),
                    tr::common::cancel(),
                ) else {
                    return;
                };
                if name.trim().is_empty() {
                    return;
                }
                this.update(cx, |this, cx| {
                    let name = this.canvas.presets.unused_name(&name);
                    this.save_preset_named(name, cx);
                })
                .ok();
            })
            .detach();
        }
        #[cfg(target_os = "linux")]
        {
            self.canvas.menu = None;
            self.start_preset_name(suggested, window, cx);
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = window;
            self.save_preset_named(suggested, cx);
        }
    }

    #[cfg(target_os = "linux")]
    fn start_preset_name(&mut self, suggested: String, window: &mut Window, cx: &mut Context<Self>) {
        let input = match self.canvas.panel.preset_name.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| {
                    let mut input = ui::TextInputState::single_line(window, cx);
                    input.set_placeholder(tr::screenshot_canvas::background::preset_name_prompt());
                    input
                });
                self.canvas.panel.preset_name_subscription = Some(cx.subscribe_in(
                    &input,
                    window,
                    |this, _input, event: &ui::TextInputEvent, _window, cx| match event {
                        ui::TextInputEvent::Confirmed => this.commit_preset_name(cx),
                        ui::TextInputEvent::Cancelled => {
                            this.canvas.panel.naming_preset = false;
                            cx.notify();
                        }
                        ui::TextInputEvent::Blurred | ui::TextInputEvent::Changed => {}
                    },
                ));
                self.canvas.panel.preset_name = Some(input.clone());
                input
            }
        };
        self.canvas.panel.naming_preset = true;
        input.update(cx, |input, cx| {
            input.set_text(suggested, cx);
            input.select_all_text(cx);
        });
        let focus = input.read(cx).focus_handle();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Return or the check button: saves under the typed name; an empty name
    /// saves nothing, as on macOS.
    #[cfg(target_os = "linux")]
    pub(crate) fn commit_preset_name(&mut self, cx: &mut Context<Self>) {
        if !self.canvas.panel.naming_preset {
            return;
        }
        self.canvas.panel.naming_preset = false;
        cx.notify();
        let Some(input) = self.canvas.panel.preset_name.clone() else {
            return;
        };
        let name = input.read(cx).text().to_string();
        if name.trim().is_empty() {
            return;
        }
        let name = self.canvas.presets.unused_name(&name);
        self.save_preset_named(name, cx);
    }

    #[cfg(target_os = "linux")]
    fn preset_name_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.canvas.panel.naming_preset {
            return None;
        }
        let input = self.canvas.panel.preset_name.clone()?;
        let theme = self.theme;
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(PRESET_GAP))
                .child(
                    ui::TextInput::plain(&theme, "screenshot-canvas-preset-name", &input)
                        .width(px(preset_width(false, false)))
                        .height(px(24.))
                        .padding_x(px(8.))
                        .radius(px(6.))
                        .text_size(px(12.))
                        .bg(Hsla::from(theme.gray_4))
                        .border(Hsla::from(theme.blue_9)),
                )
                .child(
                    preset_button(&theme, "screenshot-canvas-name-preset", "icons/check.svg")
                        .tooltip(&theme, tr::screenshot_canvas::background::add_preset_tooltip())
                        .on_click(cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.commit_preset_name(cx);
                        })),
                ),
        )
    }

    fn save_preset_named(&mut self, name: String, cx: &mut Context<Self>) {
        let mut preset = BackgroundPreset::capture(name.clone(), &self.project);
        preset.alignment = self.canvas.panel.alignment;
        self.canvas.presets.upsert(preset);
        self.canvas.panel.active_preset = Some(name);
        self.save_presets(cx);
        cx.notify();
    }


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

    /// The panel's alignment places the capture for the project as it is
    /// now; `edit_project` runs it in the step that changes the layout.
    pub(crate) fn align_display(&mut self) {
        let alignment = self.canvas.panel.alignment;
        if alignment == Alignment::CENTER && self.project.background.display_position.is_none() {
            return;
        }
        let Some((output, offset, _)) = self.centred_layout() else {
            return;
        };
        self.project.background.display_position = alignment.display_position(output, offset);
    }

    pub(crate) fn sync_alignment(&mut self) {
        self.canvas.panel.alignment =
            Alignment::from_position(self.project.background.display_position.as_ref());
        self.canvas.panel.align_state = None;
    }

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
        // `edit_project` moves the annotations with the capture.
        self.edit_project(
            move |project| {
                if project.background.display_position == position {
                    return false;
                }
                project.background.display_position = position;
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

    /// The image's offset while it slides beside a newly opened panel.
    pub(crate) fn canvas_slide_offset(&self) -> f32 {
        self.canvas
            .panel_slide
            .map_or(0., |start| panel_slide_offset(start.elapsed()))
    }

    pub(crate) fn canvas_render_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_after_first_frame(window, cx);
        if self.canvas.file_drag.is_some() && !cx.has_active_drag() {
            self.canvas.file_drag = None;
        }
        if let Some(start) = self.canvas.panel_slide {
            if start.elapsed() >= PANEL_SLIDE {
                self.canvas.panel_slide = None;
            } else {
                window.request_animation_frame();
            }
        }
        if self.canvas.crop.is_none() {
            self.zoom_tick(window);
        }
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
        if realign {
            cx.defer_in(window, |this, window, cx| this.realign_background(window, cx));
        }
        if !realign && self.canvas.settings.auto_expand_canvas {
            cx.defer_in(window, |this, window, cx| this.auto_expand_canvas(window, cx));
        }
    }


    /// What the value box shows: padding in pixels of the image's shorter
    /// side, inset in pixels, shadow and corners on their own scale.
    pub(crate) fn panel_value(&self, slider: PanelSlider) -> f64 {
        match slider {
            PanelSlider::Padding => {
                let shorter = self.shorter_side();
                (shorter * self.project.background.padding / 100.).round()
            }
            PanelSlider::Inset => f64::from(self.canvas.panel.inset_drag.unwrap_or(self.project.background.inset)),
            PanelSlider::Shadow => f64::from(self.style_slider_value(StyleSlider::Shadow)).round(),
            PanelSlider::Corners => f64::from(self.style_slider_value(StyleSlider::Rounding)).round(),
        }
    }

    fn shorter_side(&self) -> f64 {
        self.image_size
            .map(|(w, h)| f64::from(w.min(h)))
            .filter(|side| *side > 0.)
            .unwrap_or(100.)
    }

    /// A typed value, clamped to what the slider allows.
    pub(crate) fn set_panel_value(&mut self, slider: PanelSlider, value: f64, window: &mut Window, cx: &mut Context<Self>) {
        match slider {
            PanelSlider::Padding => {
                let percent = (value / self.shorter_side() * 100.) as f32;
                self.set_style_value(StyleSlider::Padding, percent, window, cx);
            }
            PanelSlider::Inset => {
                let inset = value.round().clamp(0., f64::from(background::MAX_INSET)) as u32;
                self.apply_canvas_inset(inset, window, cx);
            }
            PanelSlider::Shadow => self.set_style_value(StyleSlider::Shadow, value as f32, window, cx),
            PanelSlider::Corners => self.set_style_value(StyleSlider::Rounding, value as f32, window, cx),
        }
    }

    fn start_value_edit(&mut self, slider: PanelSlider, window: &mut Window, cx: &mut Context<Self>) {
        let input = match self.canvas.panel.value_input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| ui::TextInputState::single_line(window, cx));
                self.canvas.panel.value_subscription = Some(cx.subscribe_in(
                    &input,
                    window,
                    |this, _input, event: &ui::TextInputEvent, window, cx| match event {
                        ui::TextInputEvent::Confirmed => this.commit_value_edit(window, cx),
                        ui::TextInputEvent::Cancelled | ui::TextInputEvent::Blurred => {
                            this.canvas.panel.editing_value = None;
                            cx.notify();
                        }
                        ui::TextInputEvent::Changed => {}
                    },
                ));
                self.canvas.panel.value_input = Some(input.clone());
                input
            }
        };
        self.canvas.panel.editing_value = Some(slider);
        let text = format!("{}", self.panel_value(slider) as i64);
        input.update(cx, |input, cx| {
            input.set_text(text, cx);
            input.select_all_text(cx);
        });
        let focus = input.read(cx).focus_handle();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Return: a number applies (clamped) and the text stays selected; anything
    /// else keeps the value.
    fn commit_value_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(slider), Some(input)) = (self.canvas.panel.editing_value, self.canvas.panel.value_input.clone()) else {
            return;
        };
        if let Some(value) = parse_value(&input.read(cx).text()) {
            self.set_panel_value(slider, value, window, cx);
        }
        self.refresh_value_text(cx);
    }

    fn step_value(&mut self, delta: f64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(slider) = self.canvas.panel.editing_value else {
            return;
        };
        let next = self.panel_value(slider) + delta;
        self.set_panel_value(slider, next.max(0.), window, cx);
        self.refresh_value_text(cx);
    }

    fn refresh_value_text(&mut self, cx: &mut Context<Self>) {
        let (Some(slider), Some(input)) = (self.canvas.panel.editing_value, self.canvas.panel.value_input.clone()) else {
            return;
        };
        let text = format!("{}", self.panel_value(slider) as i64);
        input.update(cx, |input, cx| {
            input.set_text(text, cx);
            input.select_all_text(cx);
        });
        cx.notify();
    }

    /// The value box at the right of a slider's label: shown while the pointer
    /// is over that slider or while it is typed into. One click drives the
    /// slider at that spot; a double-click types.
    fn render_value_box(&self, slider: PanelSlider, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = self.theme;
        let panel = &self.canvas.panel;
        if panel.editing_value == Some(slider) {
            let input = panel.value_input.clone()?;
            return Some(
                div()
                    .id(SharedString::from(format!("screenshot-canvas-value-edit-{slider:?}")))
                    .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        let delta = match event.keystroke.key.as_str() {
                            "up" => 1.,
                            "down" => -1.,
                            _ => return,
                        };
                        cx.stop_propagation();
                        this.step_value(delta, window, cx);
                    }))
                    .child(
                        ui::TextInput::plain(&theme, SharedString::from(format!("screenshot-canvas-value-{slider:?}")), &input)
                            .width(px(40.))
                            .padding_x(px(4.))
                            .height(px(18.))
                            .radius(px(4.))
                            .text_size(px(11.))
                            .bg(Hsla::from(theme.gray_4))
                            .border(Hsla::from(theme.blue_9)),
                    )
                    .into_any_element(),
            );
        }
        if panel.hovered_value != Some(slider) {
            return None;
        }
        Some(
            div()
                .id(SharedString::from(format!("screenshot-canvas-value-{slider:?}")))
                .min_w(px(28.))
                .h(px(18.))
                .px(px(5.))
                .rounded(px(4.))
                .bg(theme.gray_4)
                .flex()
                .items_center()
                .justify_end()
                .text_size(px(11.))
                .text_color(theme.gray_12)
                .child(format!("{}", self.panel_value(slider) as i64))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if event.click_count >= 2 {
                            if let Some((pressed, value)) = this.canvas.panel.value_press.take()
                                && pressed == slider
                            {
                                this.restore_raw_value(slider, value, window, cx);
                            }
                            this.start_value_edit(slider, window, cx);
                            return;
                        }
                        this.canvas.panel.value_press = Some((slider, this.raw_value(slider)));
                        match slider {
                            PanelSlider::Inset => this.begin_inset_drag(event, cx),
                            PanelSlider::Padding => this.begin_slider(StyleSlider::Padding, event.position, window, cx),
                            PanelSlider::Shadow => this.begin_slider(StyleSlider::Shadow, event.position, window, cx),
                            PanelSlider::Corners => this.begin_slider(StyleSlider::Rounding, event.position, window, cx),
                        }
                    }),
                )
                .into_any_element(),
        )
    }

    /// The slider's stored value, before any rounding for display.
    fn raw_value(&self, slider: PanelSlider) -> f32 {
        match slider {
            PanelSlider::Inset => self.project.background.inset as f32,
            PanelSlider::Padding => self.style_slider_value(StyleSlider::Padding),
            PanelSlider::Shadow => self.style_slider_value(StyleSlider::Shadow),
            PanelSlider::Corners => self.style_slider_value(StyleSlider::Rounding),
        }
    }

    fn restore_raw_value(&mut self, slider: PanelSlider, value: f32, window: &mut Window, cx: &mut Context<Self>) {
        if self.raw_value(slider) == value {
            return;
        }
        match slider {
            PanelSlider::Inset => self.apply_canvas_inset(value as u32, window, cx),
            PanelSlider::Padding => self.set_style_value(StyleSlider::Padding, value, window, cx),
            PanelSlider::Shadow => self.set_style_value(StyleSlider::Shadow, value, window, cx),
            PanelSlider::Corners => self.set_style_value(StyleSlider::Rounding, value, window, cx),
        }
    }

    fn set_hovered_value(&mut self, slider: PanelSlider, hovered: bool, cx: &mut Context<Self>) {
        let panel = &mut self.canvas.panel;
        let next = if hovered {
            Some(slider)
        } else if panel.hovered_value == Some(slider) {
            None
        } else {
            return;
        };
        if panel.hovered_value != next {
            panel.hovered_value = next;
            cx.notify();
        }
    }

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
        self.apply_canvas_inset(value, window, cx);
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


    pub(crate) fn start_panel_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.panel_closing = Some(std::time::Instant::now());
        self.canvas.panel_close_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(8)).await;
                let done = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.canvas
                            .panel_closing
                            .is_none_or(|start| start.elapsed() >= PANEL_CLOSE)
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
            this.update(cx, |this, cx| {
                this.canvas.panel_closing = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The panel while it collapses shut, clipped to its shrinking width.
    pub(crate) fn render_closing_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let start = self.canvas.panel_closing?;
        let remaining = panel_close_remaining(start.elapsed());
        if remaining <= 0. {
            return None;
        }
        Some(
            div()
                .flex_shrink_0()
                .h_full()
                .w(px(PANEL_WIDTH * remaining))
                .overflow_hidden()
                .child(self.render_background_panel(cx))
                .into_any_element(),
        )
    }

    pub(crate) fn render_background_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let heading = |text: &'static str| {
            div()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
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
        let none_selected = self.is_none_background();
        // With None on, no other tile shows as picked.
        let source = if none_selected {
            BackgroundSource::Color {
                value: [0, 0, 0],
                alpha: 0,
            }
        } else {
            self.project.background.source.clone()
        };

        let presets_cell = self.canvas.anchor(CanvasAnchor::Presets);
        let active = self.canvas.panel.active_preset.clone();
        let modified = self.active_preset_modified();
        let presets_label: SharedString = match &active {
            Some(name) if modified => format!("{name}*").into(),
            Some(name) => name.clone().into(),
            None => tr::screenshot_canvas::background::presets().into(),
        };
        let presets = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(PRESET_GAP))
            .child(super::anchored(
                presets_cell,
                super::dropdown(
                    &theme,
                    "screenshot-canvas-presets",
                    presets_label,
                    (preset_width(active.is_some(), modified), PRESET_BUTTON),
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_canvas_menu(CanvasMenu::Presets, CanvasAnchor::Presets, window, cx);
                    }),
                ),
            ))
            .when(active.is_some(), |row| {
                row.child(
                    preset_button(&theme, "screenshot-canvas-delete-preset", "icons/trash.svg")
                        .tooltip(&theme, tr::screenshot_canvas::background::delete_preset())
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.delete_active_preset(window, cx);
                        })),
                )
            })
            .when(active.is_some() && modified, |row| {
                row.child(
                    preset_button(&theme, "screenshot-canvas-save-preset", "icons/check.svg")
                        .tooltip(&theme, tr::screenshot_canvas::background::save_preset())
                        .on_click(cx.listener(|this, _, _window, cx| {
                            cx.stop_propagation();
                            this.save_active_preset(cx);
                        })),
                )
            })
            .child(
                preset_button(&theme, "screenshot-canvas-add-preset", "icons/plus.svg")
                    .tooltip(&theme, tr::screenshot_canvas::background::add_preset_tooltip())
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.add_preset(window, cx);
                    })),
            );
        #[cfg(target_os = "linux")]
        let presets = self.preset_name_row(cx).unwrap_or(presets);

        let none = ring(none_selected)(
            div()
                .id("screenshot-canvas-bg-none")
                .h(px(34.))
                .w_full()
                .rounded(px(8.))
                .bg(theme.gray_4)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.gray_12)
                .child(tr::screenshot_canvas::background::none()),
        )
        .on_click(cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.pick_none(window, cx);
        }));

        let shown = if self.canvas.gradients_expanded {
            background::GRADIENTS.len()
        } else {
            background::GRADIENTS_COLLAPSED.min(background::GRADIENTS.len())
        };
        let current_gradient = match &source {
            BackgroundSource::Gradient { from, to, .. } => Some((*from, *to)),
            _ => None,
        };
        let gradients = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(10.))
            .children(background::GRADIENTS.iter().take(shown).enumerate().map(|(index, (from, to))| {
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

        let current_wallpaper = match &source {
            BackgroundSource::Wallpaper { path: Some(path) } => editor_sidebar::wallpaper_id_for_path(path),
            _ => None,
        };
        let wallpapers = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(10.))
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
            }));
        let image_add = div().flex().flex_row().flex_wrap().gap(px(10.)).child(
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
            .gap(px(10.))
            .children(background::BLUR_LEVELS.iter().enumerate().map(|(index, level)| {
                let level = *level;
                let path = original.to_string_lossy().into_owned();
                ring(blurred_current.is_some_and(|blur| (blur - level).abs() < 0.5))(
                    div()
                        .id(("screenshot-canvas-blurred", index))
                        .w(px(SWATCH))
                        .h(px(34.))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .cursor_pointer()
                        .bg(theme.gray_5)
                        .flex()
                        .items_center()
                        .justify_center(),
                )
                .when_some(self.canvas.panel.blurred.get(index).cloned(), |tile, thumb| {
                    tile.child(img(thumb).size_full())
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.pick_source(BackgroundSource::Image { path: Some(path.clone()) }, Some(level), window, cx);
                }))
            }));

        let current_color = match &source {
            BackgroundSource::Color { value, alpha } if *alpha > 0 => Some(value.map(|c| c.min(255) as u8)),
            _ => None,
        };
        let color_tile = |index: usize, value: [u8; 3]| {
            ring(current_color == Some(value))(
                div()
                    .id(("screenshot-canvas-color", index))
                    .size(px(COLOR_DOT))
                    .rounded_full()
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
                .flex()
                .items_center()
                .justify_center()
                .size(px(COLOR_DOT))
                .rounded_full()
                .border_1()
                .border_color(theme.gray_7)
                .cursor_pointer()
                .child(gpui::svg().path("icons/slash.svg").size(px(14.)).text_color(theme.red_9))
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
                    .size(px(COLOR_DOT))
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
            .gap(px(8.))
            .child(div().flex().flex_row().gap(px(COLOR_GAP)).children(row_one))
            .child(div().flex().flex_row().gap(px(COLOR_GAP)).children(row_two));

        let inset_value = self
            .canvas
            .panel
            .inset_drag
            .unwrap_or(self.project.background.inset);
        let inset_fraction = inset_value as f32 / background::MAX_INSET as f32;
        let auto_balance = self.canvas.info.as_ref().is_some_and(|info| info.edit.auto_balance);
        let auto_balance_toggle = div()
            .id("screenshot-canvas-auto-balance")
            .flex()
            .flex_row()
            .items_start()
            .w(px(100.))
            .gap(px(6.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.toggle_auto_balance(window, cx);
            }))
            .child(
                div()
                    .pt(px(1.))
                    .flex_shrink_0()
                    .child(super::checkbox(&theme, auto_balance)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(theme.gray_12)
                    .child(tr::screenshot_canvas::background::auto_balance()),
            );
        let value_label = |label: &'static str, value: Option<AnyElement>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(18.))
                .child(heading(label))
                .children(value)
                .into_any_element()
        };
        let hover_row = |id: &'static str, kind: PanelSlider, cx: &mut Context<Self>| {
            div()
                .id(id)
                .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                    this.set_hovered_value(kind, *hovered, cx);
                }))
        };
        let inset = hover_row("screenshot-canvas-inset-row", PanelSlider::Inset, cx)
            .flex()
            .flex_col()
            .gap(px(SLIDER_LABEL_GAP))
            .child(div().w(px(98.)).child(value_label(
                tr::screenshot_canvas::background::inset(),
                self.render_value_box(PanelSlider::Inset, cx),
            )))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(22.))
                    .child(
                        div().w(px(98.)).child(
                            ui::Slider::new("screenshot-canvas-inset", inset_fraction, self.canvas.panel.inset_track.clone())
                                .flex()
                                .track(px(4.), theme.gray_4.into())
                                .fill(theme.blue_9.into())
                                .thumb(px(14.), gpui::white(), Some(theme.gray_6.into()))
                                .on_drag_start(cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                    this.begin_inset_drag(event, cx);
                                })),
                        ),
                    )
                    .child(auto_balance_toggle),
            );

        let labelled = |id: &'static str, label: &'static str, kind: PanelSlider, slider: AnyElement, cx: &mut Context<Self>| {
            let value = self.render_value_box(kind, cx);
            hover_row(id, kind, cx)
                .flex()
                .flex_col()
                .gap(px(SLIDER_LABEL_GAP))
                .child(value_label(label, value))
                .child(slider)
        };
        let padding_slider = self.slider(StyleSlider::Padding, None, cx).into_any_element();
        let padding_row = labelled(
            "screenshot-canvas-padding-row",
            tr::screenshot_editor::style::padding(),
            PanelSlider::Padding,
            padding_slider,
            cx,
        );
        let shadow_slider = self.slider(StyleSlider::Shadow, None, cx).into_any_element();
        let shadow_row = labelled(
            "screenshot-canvas-shadow-row",
            tr::screenshot_editor::style::shadow(),
            PanelSlider::Shadow,
            shadow_slider,
            cx,
        );
        let corners_slider = self.slider(StyleSlider::Rounding, None, cx).into_any_element();
        let corners_row = labelled(
            "screenshot-canvas-corners-row",
            tr::screenshot_canvas::background::corners(),
            PanelSlider::Corners,
            corners_slider,
            cx,
        );
        let shadow_corners = div()
            .flex()
            .flex_row()
            .gap(px(22.))
            .child(div().w(px(98.)).child(shadow_row))
            .child(div().w(px(98.)).child(corners_row));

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
                        .w(px(20.))
                        .h(px(13.))
                        .rounded(px(3.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(if selected { theme.gray_12 } else { theme.gray_7 })
                        .when(selected, |cell| cell.border_2())
                        .hover(|style| style.bg(theme.gray_5))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_alignment(cell, window, cx);
                        }))
                        .into_any_element(),
                );
            }
            grid_rows.push(div().flex().flex_row().gap(px(7.)).children(cells).into_any_element());
        }
        let grid = div().flex().flex_col().gap(px(10.)).children(grid_rows);
        let ratio_cell = self.canvas.anchor(CanvasAnchor::BackgroundRatio);
        let ratio = super::anchored(
            ratio_cell,
            super::dropdown(
                &theme,
                "screenshot-canvas-bg-ratio",
                background::ratio_label(&self.project.aspect_ratio),
                (100., 24.),
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.toggle_canvas_menu(CanvasMenu::BackgroundRatio, CanvasAnchor::BackgroundRatio, window, cx);
                }),
            ),
        );
        let align_ratio = div()
            .flex()
            .flex_row()
            .gap(px(22.))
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

        let more_options = super::anchored(
            self.anchor(Anchor::Style),
            super::pill(
                &theme,
                ui::EditorButton::plain(&theme, "screenshot-canvas-style-options")
                    .label(tr::screenshot_output::output::more_options())
                    .right_icon("icons/chevron-down.svg")
                    .right_icon_end(true)
                    .width(px(PANEL_CONTENT))
                    .padding_x(px(9.))
                    .text_size(px(12.))
                    .pressed(
                        self.menu
                            .as_ref()
                            .is_some_and(|(kind, _)| *kind == MenuKind::Style),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.toggle_menu(MenuKind::Style, Anchor::Style, window, cx);
                    })),
            ),
        );

        let tab = self
            .canvas
            .panel
            .tab
            .unwrap_or_else(|| PanelTab::for_source(&source));
        let tabs = ui::SegmentedControl::editor(
            &theme,
            "screenshot-canvas-bg-source",
            PanelTab::ALL
                .into_iter()
                .map(|item| ui::SegmentOption::new(item.label(), tab == item))
                .collect(),
        )
        .fill()
        .text_size(px(11.))
        .item_height(px(28.))
        .item_padding(px(2.), px(0.))
        .tab_stops()
        .on_select(cx.listener(|this, index: &usize, _window, cx| {
            if let Some(item) = ui::option_at(&PanelTab::ALL, *index) {
                this.canvas.panel.tab = Some(item);
                cx.notify();
            }
        }));
        let section = |title: Option<AnyElement>, gap: f32, body: AnyElement| {
            div().flex().flex_col().gap(px(gap)).children(title).child(body).into_any_element()
        };
        let pane = match tab {
            PanelTab::Wallpaper => section(None, 5., wallpapers.into_any_element()),
            PanelTab::Gradient => section(
                Some(div().flex().flex_row().justify_end().child(more).into_any_element()),
                8.,
                gradients.into_any_element(),
            ),
            PanelTab::Color => section(None, 8., colors.into_any_element()),
            PanelTab::Image => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(section(None, 5., image_add.into_any_element()))
                .child(section(
                    Some(heading(tr::screenshot_canvas::background::blurred()).into_any_element()),
                    5.,
                    blurred.into_any_element(),
                ))
                .into_any_element(),
        };

        div()
            .id("screenshot-canvas-background-panel")
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(PANEL_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(crate::screenshot_canvas::chrome_line(&theme))
            .bg(crate::screenshot_canvas::chrome_bg(&theme))
            .pl(px(PANEL_LEFT))
            .pr(px(PANEL_RIGHT))
            .py(px(12.))
            .gap(px(14.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(presets)
            .child(none)
            .child(tabs)
            .child(pane)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SLIDER_SECTION_GAP))
                    .child(div().h(px(1.)).w_full().mb(px(4.)).bg(theme.gray_4))
                    .child(padding_row)
                    .child(inset)
                    .child(shadow_corners)
                    .child(align_ratio),
            )
            .child(more_options)
            .into_any_element()
    }
}

/// A typed slider value: a finite number, else nothing (the value stays).
fn parse_value(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|value| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screenshot_like(width: u32, height: u32) -> image::DynamicImage {
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, y| {
            let block = (x / 97 + y / 61) % 3 == 0;
            let base = [(x * 255 / width) as u8, (y * 255 / height) as u8, 128, 255];
            if block {
                image::Rgba([240, 240, 240, 255])
            } else {
                image::Rgba(base)
            }
        }))
    }

    #[test]
    fn blurred_tiles_match_the_triangle_fill_once_blurred() {
        for (width, height) in [
            (5120, 2880),
            (2880, 5120),
            (1000, 1000),
            (1081, 736),
            (220, 200),
            (90, 82),
            (40, 30),
        ] {
            let image = screenshot_like(width, height);
            let tile = super::blurred_tile(&image);
            assert_eq!(tile.dimensions(), super::BLURRED_TILE, "{width}x{height}");
            let reference = image
                .resize_to_fill(88, 80, image::imageops::FilterType::Triangle)
                .into_rgba8();
            let (blurred, reference) = (
                image::imageops::blur(&tile, 2.0),
                image::imageops::blur(&reference, 2.0),
            );
            let total: u64 = blurred
                .as_raw()
                .iter()
                .zip(reference.as_raw())
                .map(|(a, b)| u64::from(a.abs_diff(*b)))
                .sum();
            let mean = total as f64 / blurred.as_raw().len() as f64;
            assert!(
                mean < 4.0,
                "{width}x{height}: mean difference {mean:.2} of 255"
            );
        }
    }

    #[test]
    fn striped_sources_keep_their_brightness_in_blurred_tiles() {
        for (width, height) in [(220, 200), (308, 280), (396, 360), (704, 640), (1232, 1120)] {
            for (period, on) in [(5, 3), (3, 2), (7, 4), (2, 1), (9, 5), (13, 6)] {
                let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(
                    width,
                    height,
                    |x, _| {
                        if x % period < on {
                            image::Rgba([255; 4])
                        } else {
                            image::Rgba([0, 0, 0, 255])
                        }
                    },
                ));
                let tile = image::imageops::blur(&super::blurred_tile(&image), 2.0);
                let reference = image::imageops::blur(
                    &image
                        .resize_to_fill(88, 80, image::imageops::FilterType::Triangle)
                        .into_rgba8(),
                    2.0,
                );
                let total: u64 = tile
                    .as_raw()
                    .iter()
                    .zip(reference.as_raw())
                    .map(|(a, b)| u64::from(a.abs_diff(*b)))
                    .sum();
                let mean = total as f64 / tile.as_raw().len() as f64;
                assert!(
                    mean < 5.0,
                    "{width}x{height}, {on} of every {period} columns lit: mean difference {mean:.2} of 255"
                );
            }
        }
    }

    /// From `apps/desktop-gpui` (its own workspace):
    /// `CAP_BLURRED_BENCH_IMAGE=shot.png cargo test --bin cap-gpui benchmark_blurred_thumbnails -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark: builds the Blurred tiles for CAP_BLURRED_BENCH_IMAGE"]
    fn benchmark_blurred_thumbnails() {
        let path = std::path::PathBuf::from(
            std::env::var("CAP_BLURRED_BENCH_IMAGE")
                .expect("CAP_BLURRED_BENCH_IMAGE must name an image"),
        );
        let image = cap_gpui_kernels::codec::open_image(&path).unwrap();
        let median = |run: &dyn Fn()| {
            let mut times: Vec<f64> = (0..9)
                .map(|_| {
                    let started = std::time::Instant::now();
                    run();
                    started.elapsed().as_secs_f64() * 1000.
                })
                .collect();
            times.sort_by(f64::total_cmp);
            times[4]
        };
        let triangle = median(&|| {
            std::hint::black_box(
                image
                    .resize_to_fill(88, 80, image::imageops::FilterType::Triangle)
                    .into_rgba8(),
            );
        });
        let tile = median(&|| {
            std::hint::black_box(super::blurred_tile(&image));
        });
        let whole = median(&|| {
            std::hint::black_box(super::blurred_thumbnails(&path));
        });
        println!(
            "{}x{}: Triangle fill {triangle:.2} ms, blurred_tile {tile:.2} ms, blurred_thumbnails (decode + tile + 3 blurs) {whole:.2} ms",
            image.width(),
            image.height()
        );
    }

    #[test]
    fn typed_values_take_numbers_only() {
        assert_eq!(parse_value(" 88 "), Some(88.));
        assert_eq!(parse_value("999"), Some(999.));
        assert_eq!(parse_value("abc"), None);
        assert_eq!(parse_value("NaN"), None);
    }

    #[test]
    fn the_image_slides_half_a_panel_into_place() {
        use std::time::Duration;
        assert_eq!(panel_slide_offset(Duration::ZERO), -PANEL_WIDTH / 2.);
        let mid = panel_slide_offset(Duration::from_millis(83));
        assert!((mid / -(PANEL_WIDTH / 2.) - 0.48).abs() < 0.02, "{mid}");
        assert_eq!(panel_slide_offset(Duration::from_millis(290)), 0.);
    }

    #[test]
    fn a_first_pick_pads_a_600_by_300_shot_about_88_points() {
        let mut project = ProjectConfiguration::default();
        project.background.padding = 0.;
        project.background.shadow = 0.;
        project.background.rounding = 0.;
        seed_first_background(&mut project);
        assert_eq!(project.background.padding_mode, cap_project::PaddingMode::Even);
        let options = RenderOptions {
            screen_size: XY::new(600, 300),
            camera_size: None,
            preserve_screen_alpha: true,
        };
        let (width, height) = ProjectUniforms::get_base_size(&options, &project);
        assert!(width.abs_diff(776) <= 2 && height.abs_diff(476) <= 2, "{width} x {height}");
        assert!(project.background.shadow > 0. && project.background.shadow < 40.);
        let mut padded = project.clone();
        padded.background.padding = 12.;
        seed_first_background(&mut padded);
        assert_eq!(padded.background.padding, 12.);
    }

    #[test]
    fn the_panel_closes_on_the_reference_curve() {
        assert_eq!(panel_close_remaining(std::time::Duration::ZERO), 1.);
        assert!(panel_close_remaining(PANEL_CLOSE) <= 1e-4);
        let half = panel_close_remaining(PANEL_CLOSE / 2);
        // cubic-bezier(0, 0.407, 0.739, 1) is past half way at t = 0.5.
        assert!(half < 0.5 && half > 0.2, "{half}");
        assert!((cubic_bezier((0.25, 0.1, 0.25, 1.), 0.5) - 0.8024).abs() < 0.01);
    }

    #[test]
    fn a_resize_moves_annotations_with_the_aligned_content() {
        let shift = alignment_shift((-150., 0.), (300., 200.), (600., 400.), (-200., 0.));
        assert_eq!(shift, (100., 0.));
        assert_eq!(alignment_shift((-150., 20.), (300., 200.), (300., 200.), (-150., 20.)), (0., 0.));
    }

    struct PanelShell(gpui::Entity<ScreenshotEditorWindow>);

    impl gpui::Render for PanelShell {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[test]
    fn preset_actions_fit_the_panel_in_every_state() {
        for (active, modified, actions) in [(false, false, 1.), (true, false, 2.), (true, true, 3.)]
        {
            let width = preset_width(active, modified);
            assert!(width >= 120.);
            assert_eq!(
                width + actions * (PRESET_BUTTON + PRESET_GAP),
                PANEL_CONTENT
            );
        }
    }

    #[gpui::test]
    fn more_options_opens_each_style_editor_without_changing_the_image(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::screenshot_editor::Popover;

        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            PanelShell(cx.new(|cx| ScreenshotEditorWindow::new(bundle.clone(), window, cx)))
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());
        let before = editor.update(cx, |editor, cx| {
            editor.ready = true;
            editor.canvas.background_open = true;
            editor.project.background.source = BackgroundSource::Color {
                value: [32, 64, 96],
                alpha: 255,
            };
            editor.project.background.padding = 10.;
            cx.notify();
            serde_json::to_value(&editor.project).unwrap()
        });
        cx.simulate_resize(gpui::size(px(990.), px(875.)));
        cx.run_until_parked();
        let trigger = editor.read_with(cx, |editor, _| editor.anchor(Anchor::Style).get().unwrap());
        assert_eq!(trigger.size.width, px(PANEL_CONTENT));
        assert!(trigger.right() < px(PANEL_WIDTH));
        for (keys, expected) in [
            ("home enter", Popover::Background),
            ("home down enter", Popover::Shadow),
            ("end up enter", Popover::Rounding),
            ("end space", Popover::Border),
        ] {
            cx.simulate_click(trigger.center(), gpui::Modifiers::none());
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(matches!(editor.menu, Some((MenuKind::Style, _))));
            });
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert_eq!(editor.active_popover, Some(expected));
                assert!(editor.menu.is_none());
                assert_eq!(serde_json::to_value(&editor.project).unwrap(), before);
            });
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            editor.read_with(cx, |editor, _| {
                assert!(editor.active_popover.is_none());
                assert!(editor.canvas.background_open);
            });
        }
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn save_as_preset_asks_for_a_name_before_saving(cx: &mut gpui::TestAppContext) {
        let project = tempfile::tempdir().unwrap();
        let bundle = project.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(move |window, cx| {
            PanelShell(cx.new(|cx| ScreenshotEditorWindow::new(bundle.clone(), window, cx)))
        });
        let editor = shell.read_with(cx, |shell, _| shell.0.clone());
        editor.update_in(cx, |editor, window, cx| {
            let before = editor.canvas.presets.presets.len();
            editor.add_preset(window, cx);
            assert!(editor.canvas.panel.naming_preset);
            assert_eq!(editor.canvas.presets.presets.len(), before, "nothing saved before a name");
            let input = editor.canvas.panel.preset_name.clone().unwrap();
            assert!(!input.read(cx).text().is_empty(), "the field starts with a suggested name");

            input.update(cx, |input, cx| input.set_text("   ", cx));
            editor.commit_preset_name(cx);
            assert!(!editor.canvas.panel.naming_preset);
            assert_eq!(editor.canvas.presets.presets.len(), before, "an empty name saves nothing");

            editor.add_preset(window, cx);
            input.update(cx, |input, cx| input.set_text("Named on Linux", cx));
            editor.commit_preset_name(cx);
            assert!(!editor.canvas.panel.naming_preset);
            assert_eq!(editor.canvas.presets.presets.len(), before + 1);
            let active = editor.canvas.panel.active_preset.clone().unwrap();
            assert!(active.starts_with("Named on Linux"), "{active}");
            assert!(editor.canvas.presets.find(&active).is_some());
        });
    }
}
