
pub(crate) mod apply;
pub mod background;
mod background_panel;
mod bottom_bar;
pub mod combine;
mod crop_mode;
mod expand;
mod harness;
pub mod model;
pub mod output;
pub mod settings;
pub mod stale_edit;
#[cfg(target_os = "macos")]
pub(crate) mod share_mac;
pub mod turn;
pub mod window;
pub mod window_shot;
mod zoom;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use gpui::{Bounds, Context, Pixels, Window};

use crate::screenshot_editor::ScreenshotEditorWindow;
use crate::ui;
use model::{Affine, CanvasEdit};

pub(crate) fn chrome_bg(theme: &crate::theme::Theme) -> gpui::Hsla {
    theme.editor.window.into()
}

pub(crate) fn chrome_line(theme: &crate::theme::Theme) -> gpui::Hsla {
    theme.editor.line.into()
}

fn checkbox(theme: &crate::theme::Theme, checked: bool) -> gpui::Div {
    use gpui::{
        InteractiveElement as _, ParentElement as _, Styled as _, div, prelude::FluentBuilder as _,
        px, svg,
    };

    div()
        .debug_selector(|| "screenshot-checkbox".into())
        .size(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(if checked { theme.blue_9 } else { theme.gray_7 })
        .when(checked, |this| {
            this.bg(theme.blue_9).child(
                svg()
                    .debug_selector(|| "screenshot-checkmark".into())
                    .path("icons/check.svg")
                    .size(px(10.))
                    .flex_shrink_0()
                    .text_color(gpui::white()),
            )
        })
}

pub(crate) fn canvas_color(theme: &crate::theme::Theme) -> gpui::Rgba {
    if theme.is_dark() {
        gpui::rgb(0x121316)
    } else {
        gpui::rgb(0xf2f2f4)
    }
}

/// The image the canvas edit starts from: a flattened base, else the capture.
/// The editor's keyboard hints, with the Mac's key glyphs on macOS and key
/// names (Ctrl, Shift) elsewhere.
pub(crate) struct EditorHints {
    /// Crop mode: the key that turns snapping off while held.
    pub(crate) snap: &'static str,
    pub(crate) done: &'static str,
    pub(crate) export: &'static str,
}

pub(crate) fn editor_hints(mac: bool) -> EditorHints {
    if mac {
        EditorHints {
            snap: crate::i18n::tr::screenshot_canvas::crop::snap_hint_mac(),
            done: crate::i18n::tr::screenshot_canvas::save::done_tooltip_mac(),
            export: crate::i18n::tr::screenshot_canvas::save::save_as_tooltip_mac(),
        }
    } else {
        EditorHints {
            snap: crate::i18n::tr::screenshot_canvas::crop::snap_hint(),
            done: crate::i18n::tr::screenshot_canvas::save::done_tooltip(),
            export: crate::i18n::tr::screenshot_canvas::save::save_as_tooltip(),
        }
    }
}

pub fn source_image_path(bundle: &Path) -> Option<std::path::PathBuf> {
    CanvasEdit::load(bundle)
        .base
        .map(|base| bundle.join(base))
        .filter(|path| path.is_file())
        .or_else(|| crate::screenshot_editor::bundle_image_path(bundle))
}

pub(crate) type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;


#[derive(Clone, Debug)]
pub struct CanvasInfo {
    pub edit: CanvasEdit,
    pub inset: u32,
    pub original: (u32, u32),
    pub layer_sizes: Vec<(u32, u32)>,
    pub transform: Affine,
}

fn infos() -> &'static Mutex<HashMap<PathBuf, CanvasInfo>> {
    static INFOS: OnceLock<Mutex<HashMap<PathBuf, CanvasInfo>>> = OnceLock::new();
    INFOS.get_or_init(Default::default)
}

pub fn canvas_info(bundle: &Path) -> Option<CanvasInfo> {
    infos()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(bundle)
        .cloned()
}

/// The largest side a texture may have on the screenshot renderer's device,
/// once it has reported one; 0 until then.
static GPU_TEXTURE_LIMIT: AtomicU32 = AtomicU32::new(0);

/// The largest canvas the renderer can take as one texture. Before a device
/// has reported its limit this is the limit `cap_rendering` asks wgpu for
/// (the defaults), which is what its devices then report.
pub fn gpu_texture_limit() -> u32 {
    match GPU_TEXTURE_LIMIT.load(Ordering::Relaxed) {
        0 => wgpu::Limits::default().max_texture_dimension_2d,
        limit => limit,
    }
}

pub fn note_gpu_texture_limit(limit: u32) {
    if limit > 0 {
        GPU_TEXTURE_LIMIT.store(limit, Ordering::Relaxed);
    }
}

/// The source image with the canvas edit applied, scaled down to fit the
/// renderer's texture limit when the edit grew it past that.
pub fn apply_canvas(
    bundle: &Path,
    image: image::DynamicImage,
    inset: u32,
) -> Result<image::DynamicImage, String> {
    apply_canvas_within(bundle, image, inset, gpu_texture_limit())
}

fn apply_canvas_within(
    bundle: &Path,
    image: image::DynamicImage,
    inset: u32,
    max_side: u32,
) -> Result<image::DynamicImage, String> {
    let mut edit = CanvasEdit::load(bundle);
    let inset = inset.min(background::MAX_INSET);
    let image = match edit.base.as_deref() {
        Some(base) => match cap_gpui_kernels::codec::open_image(&bundle.join(base)) {
            Ok(flattened) => flattened,
            Err(error) => {
                tracing::warn!(file = base, "the flattened image could not be read: {error}");
                edit.base = None;
                image
            }
        },
        None => image,
    };
    let original = (image.width(), image.height());

    if edit.is_identity() && inset == 0 {
        if model::fitted_size(original, max_side) == original {
            record(
                bundle,
                CanvasInfo {
                    edit,
                    inset,
                    original,
                    layer_sizes: Vec::new(),
                    transform: Affine::IDENTITY,
                },
            );
            return Ok(image);
        }
        let out = model::fit_within(
            model::CanvasOutput {
                image: image.into_rgba8(),
                transform: Affine::IDENTITY,
            },
            max_side,
        );
        record(
            bundle,
            CanvasInfo {
                edit,
                inset,
                original,
                layer_sizes: Vec::new(),
                transform: out.transform,
            },
        );
        return Ok(image::DynamicImage::ImageRgba8(out.image));
    }

    let mut layers = Vec::new();
    edit.layers.retain(|layer| {
        match cap_gpui_kernels::codec::open_image(&bundle.join(&layer.file)) {
            Ok(decoded) => {
                layers.push((decoded.into_rgba8(), layer.x, layer.y));
                true
            }
            Err(error) => {
                tracing::warn!(file = %layer.file, "a combined image could not be read: {error}");
                false
            }
        }
    });
    let layer_sizes = layers.iter().map(|(image, _, _)| image.dimensions()).collect();
    let out = model::fit_within(
        model::render(image.into_rgba8(), &layers, &edit, inset)?,
        max_side,
    );
    record(
        bundle,
        CanvasInfo {
            edit,
            inset,
            original,
            layer_sizes,
            transform: out.transform,
        },
    );
    Ok(image::DynamicImage::ImageRgba8(out.image))
}

fn record(bundle: &Path, info: CanvasInfo) {
    infos()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(bundle.to_path_buf(), info);
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanvasMenu {
    Zoom,
    AddScreenshot,
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    SaveAs,
    CropRatio,
    CropFill,
    Presets,
    DefaultPreset,
    BackgroundRatio,
    MoveImage,
    SizeUnit,
    More,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CanvasAnchor {
    Zoom,
    AddScreenshot,
    SaveAs,
    CropRatio,
    CropFill,
    ImageSize,
    Presets,
    BackgroundRatio,
    More,
    MoveImage,
    SizeUnit,
    /// The header's tool row, for layout checks.
    Tools,
}

impl CanvasAnchor {
    const ALL: [CanvasAnchor; 12] = [
        CanvasAnchor::Zoom,
        CanvasAnchor::AddScreenshot,
        CanvasAnchor::SaveAs,
        CanvasAnchor::CropRatio,
        CanvasAnchor::CropFill,
        CanvasAnchor::ImageSize,
        CanvasAnchor::Presets,
        CanvasAnchor::BackgroundRatio,
        CanvasAnchor::More,
        CanvasAnchor::MoveImage,
        CanvasAnchor::SizeUnit,
        CanvasAnchor::Tools,
    ];
}

pub struct CanvasUi {
    pub(crate) info: Option<CanvasInfo>,
    pub(crate) crop: Option<crop_mode::CropMode>,
    pub(crate) background_open: bool,
    /// The panel's close animation: when it started.
    pub(crate) panel_closing: Option<std::time::Instant>,
    pub(crate) panel_close_task: Option<gpui::Task<()>>,
    pub(crate) gradients_expanded: bool,
    pub(crate) panel: background_panel::PanelState,
    pub(crate) menu: Option<(CanvasMenu, ui::MenuState)>,
    pub(crate) anchors: HashMap<CanvasAnchor, BoundsCell>,
    pub(crate) space_held: bool,
    pub(crate) reloading: bool,
    pub(crate) importing: bool,
    /// The combine the next canvas reload completes.
    pub(crate) pending_combine: Option<combine::PendingCombine>,
    pub(crate) reload_task: Option<gpui::Task<()>>,
    pub(crate) renderer_generation: u64,
    pub(crate) renderer_pixels: (u64, std::sync::Weak<Vec<u8>>),
    pub(crate) expand_checked: Option<u64>,
    pub(crate) history: apply::CanvasHistory,
    /// The project and canvas edit as opened, for "any changes?".
    pub(crate) opened: Option<(u64, CanvasEdit)>,
    pub(crate) pending_preset: Option<background::BackgroundPreset>,
    pub(crate) output: output::OutputState,
    pub(crate) settings: settings::EditorSettings,
    pub(crate) presets: background::Presets,
    pub(crate) applied_on_top: Option<bool>,
    pub(crate) zoom: zoom::ZoomState,
    /// Done saves back into the capture; off when no card holds it.
    pub(crate) save_in_place: bool,
    pub(crate) revealed: bool,
    /// When the background panel opened, while the image still slides.
    pub(crate) panel_slide: Option<std::time::Instant>,
    /// The panel opens once the window has grown for it.
    pub(crate) panel_growing: bool,
    /// Flatten once the renderer has the latest canvas edit.
    pub(crate) flatten_after_restart: bool,
    /// Close (saving the edits) once the renderer has the latest crop or
    /// inset, so the saved image includes it.
    pub(crate) close_after_reload: bool,
    /// What the bottom bar's ⋯ menu offered when it opened.
    pub(crate) more_actions: Vec<bottom_bar::MoreAction>,
    /// The bottom-bar tooltip showing above the bar, and its hover delay.
    pub(crate) bar_tip: Option<(bottom_bar::BarTip, gpui::AnyView)>,
    pub(crate) bar_tip_task: Option<gpui::Task<()>>,
    /// Where a file being dragged over the window is, for the drop zones.
    pub(crate) file_drag: Option<gpui::Point<gpui::Pixels>>,
    pub(crate) reveal_scheduled: bool,
}

impl CanvasUi {
    pub fn new() -> Self {
        let settings = settings::EditorSettings::load();
        Self {
            info: None,
            crop: None,
            background_open: settings.opens_background_tool(),
            panel_closing: None,
            panel_close_task: None,
            gradients_expanded: true,
            panel: background_panel::PanelState::default(),
            menu: None,
            anchors: CanvasAnchor::ALL
                .into_iter()
                .map(|anchor| (anchor, BoundsCell::default()))
                .collect(),
            space_held: false,
            reloading: false,
            importing: false,
            pending_combine: None,
            reload_task: None,
            renderer_generation: 0,
            renderer_pixels: Default::default(),
            expand_checked: None,
            history: apply::CanvasHistory::default(),
            opened: None,
            pending_preset: None,
            output: output::OutputState::default(),
            settings,
            presets: background::Presets::load(),
            applied_on_top: None,
            zoom: zoom::ZoomState::default(),
            save_in_place: true,
            revealed: true,
            panel_slide: None,
            panel_growing: false,
            flatten_after_restart: false,
            close_after_reload: false,
            more_actions: Vec::new(),
            bar_tip: None,
            bar_tip_task: None,
            file_drag: None,
            reveal_scheduled: false,
        }
    }

    pub(crate) fn anchor(&self, anchor: CanvasAnchor) -> BoundsCell {
        self.anchors.get(&anchor).cloned().unwrap_or_default()
    }

    pub(crate) fn anchor_bounds(&self, anchor: CanvasAnchor) -> Option<Bounds<Pixels>> {
        self.anchors.get(&anchor).and_then(|cell| cell.get())
    }
}

impl Default for CanvasUi {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn anchored(cell: BoundsCell, child: impl gpui::IntoElement) -> gpui::AnyElement {
    use gpui::{IntoElement as _, ParentElement as _, Styled as _, canvas, div};
    div()
        .relative()
        .flex_shrink_0()
        .child(
            canvas(move |bounds, _window, _cx| cell.set(Some(bounds)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .child(child)
        .into_any_element()
}

/// The filled, rounded chrome the reference puts behind its dropdowns and
/// icon buttons.
pub(crate) fn pill(theme: &crate::theme::Theme, child: impl gpui::IntoElement) -> gpui::AnyElement {
    use gpui::{IntoElement as _, ParentElement as _, Styled as _, div, px};
    div()
        .flex_shrink_0()
        .rounded(px(7.))
        .bg(gpui::Hsla::from(theme.editor.ctl_hover))
        .child(child)
        .into_any_element()
}

/// A filled dropdown trigger: label on the left, chevron on the right.
pub(crate) fn dropdown(
    theme: &crate::theme::Theme,
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    size: (f32, f32),
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::AnyElement {
    use gpui::{
        InteractiveElement as _, IntoElement as _, ParentElement as _,
        StatefulInteractiveElement as _, Styled as _, div, px, svg,
    };
    let hover = theme.gray_4;
    div()
        .id(id)
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .gap(px(6.))
        .w(px(size.0))
        .h(px(size.1))
        .px(px(9.))
        .rounded(px(7.))
        .bg(theme.gray_3)
        .hover(move |style| style.bg(hover))
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.gray_12)
        .child(div().truncate().child(label.into()))
        .child(
            svg()
                .path("icons/chevron-down.svg")
                .size(px(10.))
                .flex_shrink_0()
                .text_color(theme.gray_10),
        )
        .on_click(on_click)
        .into_any_element()
}

impl ScreenshotEditorWindow {
    pub(crate) fn canvas_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.info = canvas_info(&self.bundle);
        self.canvas.history.clear();
        self.remember_canvas_state();
        self.canvas.opened = self
            .canvas
            .info
            .as_ref()
            .map(|info| (apply::state_key(&self.project), info.edit.clone()));
        self.canvas.panel.alignment =
            background::Alignment::from_position(self.project.background.display_position.as_ref());
        self.canvas.panel.align_state = None;
        if self.canvas.background_open {
            self.ensure_panel_wallpapers(cx);
        }
        window::apply_to_window(self, window, cx);
        self.start_canvas_harness(window, cx);
    }

    pub(crate) fn canvas_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.platform || modifiers.control;

        if self.canvas.output.prompt_open {
            return true;
        }

        if let Some((_, state)) = self.canvas.menu.as_mut() {
            match state.on_key(key) {
                ui::MenuKey::Moved => {
                    cx.notify();
                    return true;
                }
                ui::MenuKey::Commit(index) => {
                    self.commit_canvas_menu(index, window, cx);
                    return true;
                }
                ui::MenuKey::Dismiss => {
                    self.canvas.menu = None;
                    cx.notify();
                    return true;
                }
                ui::MenuKey::Ignored => {}
            }
        }

        if self.canvas.crop.is_some() {
            // Crop & Resize is modal: undo, delete or save underneath it would
            // act on the committed image the user cannot see.
            self.crop_mode_key_down(key, modifiers, window, cx);
            return true;
        }

        if key == "space" && !command && self.menu.is_none() {
            if !self.canvas.space_held {
                self.canvas.space_held = true;
                cx.notify();
            }
            return true;
        }

        if command {
            match (key, modifiers.shift, modifiers.alt) {
                ("s", true, alt) => {
                    if alt {
                        self.save_as_quick(output::SaveFormat::Png, window, cx);
                    } else {
                        self.open_save_as(window, cx);
                    }
                    true
                }
                ("s", false, _) => {
                    if self.canvas.save_in_place {
                        self.save_and_close(window, cx);
                    } else {
                        self.open_save_as(window, cx);
                    }
                    true
                }
                ("c", true, _) => {
                    self.copy_output(window, cx);
                    true
                }
                ("p", false, _) => {
                    self.print_output(window, cx);
                    true
                }
                ("u", false, _) => {
                    self.upload_output(window, cx);
                    true
                }
                ("i", false, _) => {
                    self.add_image_from_file(window, cx);
                    true
                }
                ("i", true, _) => {
                    self.add_image_from_capture(window, cx);
                    true
                }
                ("1", false, _) => {
                    self.zoom_to(zoom::ZoomTarget::Fit, None, window, cx);
                    true
                }
                ("0", false, _) => {
                    self.zoom_to(zoom::ZoomTarget::Actual(1.), None, window, cx);
                    true
                }
                ("=" | "+", _, false) => {
                    self.zoom_step(true, window, cx);
                    true
                }
                ("-", false, false) => {
                    self.zoom_step(false, window, cx);
                    true
                }
                _ => false,
            }
        } else if modifiers.shift || modifiers.alt {
            false
        } else {
            match key {
                "k" => {
                    self.enter_crop_mode(window, cx);
                    true
                }
                "b" => {
                    self.toggle_background_panel(window, cx);
                    true
                }
                "escape" => self.escape_to_close(window, cx),
                _ => false,
            }
        }
    }

    pub(crate) fn canvas_key_up(&mut self, event: &gpui::KeyUpEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "space" && self.canvas.space_held {
            self.canvas.space_held = false;
            cx.notify();
        }
    }

    /// Tooltips stay away while any header menu or popover is open.
    pub(crate) fn canvas_tooltips_hidden(&self) -> bool {
        self.canvas.menu.is_some()
            || self.menu.is_some()
            || self.active_popover.is_some()
            || self.tool_popover_open()
            || self.canvas.output.prompt_open
            || self.canvas.crop.as_ref().is_some_and(|mode| mode.image_size_is_open())
    }

    pub(crate) fn canvas_menu_open(&self, menu: CanvasMenu) -> bool {
        self.canvas.menu.as_ref().is_some_and(|(open, _)| *open == menu)
    }

    pub(crate) fn canvas_has_changes(&self) -> bool {
        let canvas_changed = match (&self.canvas.opened, &self.canvas.info) {
            (Some((_, edit)), Some(info)) => *edit != info.edit,
            _ => false,
        };
        canvas_changed || self.history.can_undo() || self.annotation_state.gesture_active()
    }

    pub(crate) fn canvas_has_transparent_gaps(&self) -> bool {
        self.canvas.info.as_ref().is_some_and(|info| {
            let expanded = info.edit.fill == model::CanvasFill::Transparent
                && info.edit.crop.is_some_and(|crop| {
                    crop.expands(model::turned_size(info.original, info.edit.quarter_turns))
                });
            !info.edit.layers.is_empty() || expanded
        })
    }

    pub(crate) fn canvas_wants_pan(&self, event: &gpui::MouseDownEvent) -> bool {
        self.canvas.space_held && event.button == gpui::MouseButton::Left
    }

    pub(crate) fn toggle_background_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A second press while the window is still growing: it stays shut.
        if std::mem::take(&mut self.canvas.panel_growing) {
            return;
        }
        let open = !self.canvas.background_open;
        // A key press is drawn straight after the event, so a panel opened
        // before the window grows shows stretched for a frame. The panel opens
        // in the task that grows the window, just before `setFrame:`, whose
        // own redraw shows both in one frame. `setFrame:` re-enters gpui's
        // window callbacks, so it runs with no app borrow held.
        #[cfg(target_os = "macos")]
        if open && let Some((native, (x, y, width, height))) = window::panel_growth(window) {
            self.dismiss_chrome_popups();
            self.canvas.menu = None;
            self.canvas.panel_growing = true;
            cx.spawn_in(window, async move |this, cx| {
                let grow = this
                    .update_in(cx, |this, window, cx| {
                        let pending = std::mem::take(&mut this.canvas.panel_growing);
                        if pending {
                            this.set_background_panel(true, window, cx);
                        }
                        pending
                    })
                    .unwrap_or(false);
                if grow {
                    crate::platform::set_window_frame(&native, x, y, width, height);
                }
            })
            .detach();
            return;
        }
        self.set_background_panel(open, window, cx);
        #[cfg(not(target_os = "macos"))]
        if open {
            window::grow_for_panel(window);
        }
    }

    fn set_background_panel(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.background_open = open;
        self.dismiss_chrome_popups();
        self.canvas.menu = None;
        if open {
            self.canvas.panel_slide = Some(std::time::Instant::now());
            self.canvas.panel_closing = None;
            self.canvas.panel_close_task = None;
            self.canvas.panel.tab = None;
            self.ensure_panel_wallpapers(cx);
        } else {
            self.canvas.panel_slide = None;
            self.start_panel_close(window, cx);
        }
        settings::update(move |settings| settings.background_tool_open = open, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }


    pub(crate) fn toggle_canvas_menu(
        &mut self,
        menu: CanvasMenu,
        anchor: CanvasAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.menu.as_ref().is_some_and(|(open, _)| *open == menu) {
            self.canvas.menu = None;
            cx.notify();
            return;
        }
        self.dismiss_chrome_popups();
        let items = self.canvas_menu_items(menu);
        let state = match self.canvas.anchor_bounds(anchor) {
            Some(bounds) => {
                let mut state = ui::MenuState::anchored(bounds, &items);
                if matches!(menu, CanvasMenu::Zoom | CanvasMenu::MoveImage | CanvasMenu::More) {
                    let height = gpui::px(items.len() as f32 * 24. + 10.);
                    state.origin = gpui::point(bounds.origin.x, bounds.origin.y - height - gpui::px(4.));
                } else {
                    state.origin.y += gpui::px(4.);
                }
                state
            }
            None => ui::MenuState::new(gpui::point(gpui::px(16.), gpui::px(64.)), &items),
        };
        self.canvas.menu = Some((menu, state));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn canvas_menu_items(&self, menu: CanvasMenu) -> Vec<ui::MenuItem> {
        match menu {
            CanvasMenu::Zoom => bottom_bar::zoom_menu_items(),
            CanvasMenu::AddScreenshot => combine::add_menu_items(),
            CanvasMenu::SaveAs => output::save_as_menu_items(),
            CanvasMenu::CropRatio => self.crop_ratio_menu_items(),
            CanvasMenu::CropFill => self.crop_fill_menu_items(),
            CanvasMenu::SizeUnit => self.size_unit_menu_items(),
            CanvasMenu::Presets => self.preset_menu_items(),
            CanvasMenu::DefaultPreset => self.default_preset_menu_items(),
            CanvasMenu::BackgroundRatio => self.background_ratio_menu_items(),
            CanvasMenu::MoveImage => combine::move_menu_items(),
            CanvasMenu::More => bottom_bar::more_menu_items(&self.canvas.more_actions),
        }
    }

    pub(crate) fn commit_canvas_menu(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((menu, _)) = self.canvas.menu.take() else {
            return;
        };
        match menu {
            CanvasMenu::Zoom => self.commit_zoom_menu(index, window, cx),
            CanvasMenu::AddScreenshot => self.commit_add_menu(index, window, cx),
            CanvasMenu::SaveAs => self.commit_save_as_menu(index, window, cx),
            CanvasMenu::CropRatio => self.commit_crop_ratio(index, cx),
            CanvasMenu::CropFill => self.commit_crop_fill(index, window, cx),
            CanvasMenu::SizeUnit => self.commit_size_unit(index, cx),
            CanvasMenu::Presets => self.commit_preset_menu(index, window, cx),
            CanvasMenu::DefaultPreset => self.commit_default_preset(index, cx),
            CanvasMenu::BackgroundRatio => self.commit_background_ratio(index, window, cx),
            CanvasMenu::MoveImage => self.commit_move_menu(index, window, cx),
            CanvasMenu::More => self.commit_more_menu(index, window, cx),
        }
        cx.notify();
    }

    pub(crate) fn render_canvas_menu(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        use gpui::IntoElement as _;
        let (menu, state) = self.canvas.menu.as_ref()?;
        let items = self.canvas_menu_items(*menu);
        Some(
            ui::Menu::plain(&self.theme, "screenshot-canvas-menu", items, state)
                .min_width(gpui::px(200.))
                .on_select(cx.listener(|this, index: &usize, window, cx| {
                    this.commit_canvas_menu(*index, window, cx);
                }))
                .on_dismiss(cx.listener(|this, _, _window, cx| {
                    this.canvas.menu = None;
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::CanvasLayer;

    #[gpui::test]
    fn screenshot_checkbox_centers_its_mark_in_a_narrow_row(cx: &mut gpui::TestAppContext) {
        use gpui::{ParentElement as _, Styled as _, div, px, size};

        struct CheckRow(bool);

        impl gpui::Render for CheckRow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
                div()
                    .flex()
                    .w(px(100.))
                    .items_center()
                    .gap(px(6.))
                    .child(checkbox(&crate::theme::Theme::light(), self.0))
                    .child(div().flex_1().min_w_0().child("Automatisch ausgleichen"))
            }
        }

        let (row, cx) = cx.add_window_view(|_, _| CheckRow(true));
        cx.simulate_resize(size(px(100.), px(80.)));
        cx.run_until_parked();
        let square = cx.debug_bounds("screenshot-checkbox").unwrap();
        let mark = cx.debug_bounds("screenshot-checkmark").unwrap();
        assert_eq!(square.size, size(px(14.), px(14.)));
        assert_eq!(mark.size, size(px(10.), px(10.)));
        assert_eq!(mark.center(), square.center());

        row.update(cx, |row, cx| {
            row.0 = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("screenshot-checkbox"), Some(square));
        assert!(cx.debug_bounds("screenshot-checkmark").is_none());
    }

    fn stacked_bundle(layers: u32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let mut edit = CanvasEdit::default();
        let mut y = 1964;
        for index in 1..=layers {
            let file = format!("layer-{index}.png");
            image::RgbaImage::from_pixel(100, 3020, image::Rgba([0, 0, 255, 255]))
                .save(dir.path().join(&file))
                .unwrap();
            edit.layers.push(CanvasLayer { file, x: 0, y });
            y += 3020;
        }
        edit.save(dir.path()).unwrap();
        dir
    }

    fn original() -> image::DynamicImage {
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            100,
            1964,
            image::Rgba([255, 0, 0, 255]),
        ))
    }

    /// Three images stacked under a Retina display shot make an 11024 px
    /// tall canvas, past the renderer's 8192 px texture limit: it comes out
    /// scaled down to fit, aspect kept, and its transform says so.
    #[test]
    fn a_canvas_past_the_texture_limit_is_scaled_to_fit() {
        let limit = gpu_texture_limit();
        assert_eq!(limit, 8192, "the limit the renderer's devices report");
        let bundle = stacked_bundle(3);
        let out = apply_canvas(bundle.path(), original(), 0).unwrap();
        assert_eq!(
            (out.width(), out.height()),
            model::fitted_size((100, 11024), limit)
        );
        assert!(out.height() <= limit && out.width() <= limit);

        let info = canvas_info(bundle.path()).unwrap();
        let (_, bottom) = info.transform.apply((0., 11024.));
        assert!(
            (bottom - f64::from(out.height())).abs() < 0.5,
            "bottom edge maps to {bottom}"
        );
    }

    #[test]
    fn a_canvas_within_the_limit_is_not_resampled() {
        let bundle = stacked_bundle(1);
        let out = apply_canvas(bundle.path(), original(), 0).unwrap();
        assert_eq!((out.width(), out.height()), (100, 1964 + 3020));
        assert_eq!(out.to_rgba8().get_pixel(0, 1964).0, [0, 0, 255, 255]);
        let info = canvas_info(bundle.path()).unwrap();
        let (x, y) = info.transform.apply((0., 0.));
        assert!(x.abs() < 1e-9 && y.abs() < 1e-9);
    }

    #[test]
    fn an_oversized_capture_with_no_canvas_edit_is_fitted_too() {
        let dir = tempfile::tempdir().unwrap();
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(40, 200));
        let out = apply_canvas_within(dir.path(), image, 0, 64).unwrap();
        assert_eq!((out.width(), out.height()), (13, 64));
        let info = canvas_info(dir.path()).unwrap();
        let (_, y) = info.transform.apply((0., 200.));
        assert!((y - 64.).abs() < 1e-9);
    }
}
