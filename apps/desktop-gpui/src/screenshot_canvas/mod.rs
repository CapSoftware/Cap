//! The screenshot editor's canvas and output layer: Crop & Resize mode, the
//! background tool panel, combining images, zoom, the bottom bar (Drag Me,
//! Share, Pin, Copy, Upload), Save and Save as, and the editor window
//! settings. Kept beside `screenshot_editor.rs` so that file only carries the
//! hooks.

mod apply;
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
#[cfg(target_os = "macos")]
mod share_mac;
pub mod window;

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};

use cap_project::ProjectConfiguration;
use gpui::{Bounds, Context, Pixels, Window};

use crate::screenshot_editor::ScreenshotEditorWindow;
use crate::ui;
use model::{Affine, CanvasEdit};

pub(crate) type BoundsCell = Rc<Cell<Option<Bounds<Pixels>>>>;

// ---------------------------------------------------------------------------
// The source hook
// ---------------------------------------------------------------------------

/// What the last source load of a bundle did: the sizes it started from and
/// where the original's pixels ended up.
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

/// The info [`apply_canvas`] recorded for `bundle`.
pub fn canvas_info(bundle: &Path) -> Option<CanvasInfo> {
    infos()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(bundle)
        .cloned()
}

/// Called by `screenshot_editor::load_source` on the decoded `original.png`:
/// run the bundle's canvas edit and the background inset. A bundle with no
/// `canvas-edit.json` and no inset gets its image back untouched.
pub fn apply_canvas(
    bundle: &Path,
    image: image::DynamicImage,
    config: &ProjectConfiguration,
) -> Result<image::DynamicImage, String> {
    let mut edit = CanvasEdit::load(bundle);
    let inset = config.background.inset.min(background::MAX_INSET);
    let original = (image.width(), image.height());

    if edit.is_identity() && inset == 0 {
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

    // An added image that has gone missing is dropped rather than failing
    // the whole screenshot.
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
    let out = model::render(image.into_rgba8(), &layers, &edit, inset)?;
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

// ---------------------------------------------------------------------------
// Window state
// ---------------------------------------------------------------------------

/// The canvas layer's own menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CanvasMenu {
    Zoom,
    AddScreenshot,
    SaveAs,
    CropRatio,
    CropFill,
    Presets,
    BackgroundRatio,
    MoveImage,
}

/// Where the canvas layer's menus and popovers hang from.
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
    Share,
    MoveImage,
}

impl CanvasAnchor {
    const ALL: [CanvasAnchor; 10] = [
        CanvasAnchor::Zoom,
        CanvasAnchor::AddScreenshot,
        CanvasAnchor::SaveAs,
        CanvasAnchor::CropRatio,
        CanvasAnchor::CropFill,
        CanvasAnchor::ImageSize,
        CanvasAnchor::Presets,
        CanvasAnchor::BackgroundRatio,
        CanvasAnchor::Share,
        CanvasAnchor::MoveImage,
    ];
}

/// Everything the canvas layer keeps on the editor window.
pub struct CanvasUi {
    /// The edit and sizes behind the source the renderer has now.
    pub(crate) info: Option<CanvasInfo>,
    pub(crate) crop: Option<crop_mode::CropMode>,
    pub(crate) background_open: bool,
    pub(crate) gradients_expanded: bool,
    pub(crate) panel: background_panel::PanelState,
    pub(crate) menu: Option<(CanvasMenu, ui::MenuState)>,
    pub(crate) anchors: HashMap<CanvasAnchor, BoundsCell>,
    /// Space is down: a press on the preview pans instead of drawing.
    pub(crate) space_held: bool,
    /// A source reload is running; canvas actions wait for it.
    pub(crate) reloading: bool,
    pub(crate) reload_task: Option<gpui::Task<()>>,
    /// Bumped by every renderer start; an older frame pump stops.
    pub(crate) renderer_generation: u64,
    /// The annotation list the auto-expand check last saw.
    pub(crate) expand_checked: Option<u64>,
    pub(crate) output: output::OutputState,
    pub(crate) settings: settings::EditorSettings,
    pub(crate) presets: background::Presets,
    /// The pinch of last-applied window settings, so a settings change only
    /// touches what moved.
    pub(crate) applied_on_top: Option<bool>,
}

impl CanvasUi {
    pub fn new() -> Self {
        let settings = settings::EditorSettings::load();
        Self {
            info: None,
            crop: None,
            background_open: settings.opens_background_tool(),
            gradients_expanded: false,
            panel: background_panel::PanelState::default(),
            menu: None,
            anchors: CanvasAnchor::ALL
                .into_iter()
                .map(|anchor| (anchor, BoundsCell::default()))
                .collect(),
            space_held: false,
            reloading: false,
            reload_task: None,
            renderer_generation: 0,
            expand_checked: None,
            output: output::OutputState::default(),
            settings,
            presets: background::Presets::load(),
            applied_on_top: None,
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

/// A trigger wrapped so its painted bounds land in `cell` -- what menus and
/// popovers anchor against.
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

impl ScreenshotEditorWindow {
    /// `set_loaded`'s hook: pick up what the source load did.
    pub(crate) fn canvas_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.info = canvas_info(&self.bundle);
        self.canvas.panel.alignment =
            background::Alignment::from_position(self.project.background.display_position.as_ref());
        self.canvas.panel.align_state = None;
        if self.canvas.background_open {
            self.ensure_panel_wallpapers(cx);
        }
        window::apply_to_window(self, window, cx);
        self.start_canvas_harness(window, cx);
    }

    /// Keys the canvas layer owns. Runs before the editor's own handler;
    /// true means handled.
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
            return self.crop_mode_key_down(key, modifiers, window, cx);
        }

        if key == "space" && !command {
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
                        self.toggle_canvas_menu(CanvasMenu::SaveAs, CanvasAnchor::SaveAs, window, cx);
                    }
                    true
                }
                ("s", false, _) => {
                    self.save_and_close(window, cx);
                    true
                }
                ("c", true, _) => {
                    self.copy_output(window, cx);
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
                    self.zoom_to_fit(cx);
                    true
                }
                ("0", false, _) => {
                    self.zoom_to_actual(1., window, cx);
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

    /// The canvas edit leaves see-through areas (combined images, or a crop
    /// expanded with a transparent fill).
    pub(crate) fn canvas_has_transparent_gaps(&self) -> bool {
        self.canvas.info.as_ref().is_some_and(|info| {
            let expanded = info.edit.fill == model::CanvasFill::Transparent
                && info.edit.crop.is_some_and(|crop| {
                    crop.expands(model::turned_size(info.original, info.edit.quarter_turns))
                });
            !info.edit.layers.is_empty() || expanded
        })
    }

    /// The preview's press hook: with Space held, a left press pans.
    pub(crate) fn canvas_wants_pan(&self, event: &gpui::MouseDownEvent) -> bool {
        self.canvas.space_held && event.button == gpui::MouseButton::Left
    }

    pub(crate) fn toggle_background_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.background_open = !self.canvas.background_open;
        self.dismiss_chrome_popups();
        self.canvas.menu = None;
        let open = self.canvas.background_open;
        if open {
            self.ensure_panel_wallpapers(cx);
        }
        settings::update(move |settings| settings.background_tool_open = open, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    // -- Menus ------------------------------------------------------------------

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
                // Menus on the bottom bar open upward.
                if matches!(menu, CanvasMenu::Zoom | CanvasMenu::MoveImage) {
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
            CanvasMenu::Presets => self.preset_menu_items(),
            CanvasMenu::BackgroundRatio => self.background_ratio_menu_items(),
            CanvasMenu::MoveImage => combine::move_menu_items(),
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
            CanvasMenu::Presets => self.commit_preset_menu(index, window, cx),
            CanvasMenu::BackgroundRatio => self.commit_background_ratio(index, window, cx),
            CanvasMenu::MoveImage => self.commit_move_menu(index, window, cx),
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
